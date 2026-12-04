package core

import (
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"github.com/srl-labs/srpls/yang"

	protocol "github.com/tliron/glsp/protocol_3_16"
)

// ParsedLine holds the parsed context for a single line in a config document.
type ParsedLine struct {
	PathTokens  []string
	ParentDepth int
	LeafName    string
	LeafValue   string
	LineText    string
}

// Language defines the contract for a network OS language.
type Language interface {
	Name() string
	SkipDirs() map[string]bool
	RootModules() []string
	IsComment(trimmed string) bool
	DetectFormat(content string) ConfigFormat
	ParseDocument(content string) map[int]ParsedLine
	ValidateLine(line ParsedLine, lineNum uint32, ym *yang.Model, content string) []protocol.Diagnostic
}

// ConfigFormat represents the syntax style of a config document.
type ConfigFormat int

const (
	FormatBrace ConfigFormat = iota
	FormatFlat
	FormatClassic // SR OS classic CLI: parsed for structure only, no YANG
)

// CompletionContext carries the parsed cursor context for completions.
type CompletionContext struct {
	ParentPath []string
	LineTokens []string
	Prefix     string
	Format     ConfigFormat
	Indent     string
	HasLeader  bool
}

type Completer interface {
	ContextAtCursor(content string, line, character uint32) CompletionContext
}

type ValueHinter interface {
	ValueHints(schemaPath string, content string) []string
	// HintDetail returns optional detail text shown alongside hint completions.
	HintDetail(schemaPath string, content string) string
}

type ListKeyQuoter interface {
	QuotesListKeys() bool
}

// HintValidator validates list key values against language-specific hints.
// Returns a diagnostic if the value is invalid, nil if valid or no validation applies.
type HintValidator interface {
	ValidateHint(schemaPath string, value string, content string, lineNum, start, end uint32) *protocol.Diagnostic
}

type DocumentValidator interface {
	ValidateDocument(content string) []protocol.Diagnostic
}

// SchemaAwareParser can parse documents using the YANG model to correctly
// identify path tokens, leaf names, and leaf values in flat-format config.
type SchemaAwareParser interface {
	ParseDocumentWithModel(content string, ym *yang.Model) map[int]ParsedLine
}

type VersionDetector interface {
	DetectVersion(content string) string
}

type SymbolProvider interface {
	DocumentSymbols(content string, ym *yang.Model) []protocol.DocumentSymbol
}

type FoldingProvider interface {
	FoldingRanges(content string) []protocol.FoldingRange
}

// FrontPanelRenderer generates a front panel image for hover.
type FrontPanelRenderer interface {
	// RenderFrontPanel returns a markdown image string (data URI) with the
	// given interface highlighted, or "" if not applicable.
	RenderFrontPanel(interfaceName string, content string) string
}

type Formatter interface {
	FormatDocument(content string, options protocol.FormattingOptions) []protocol.TextEdit
}

type ModelPathResolver interface {
	YangDirForVersion(version string) string
}

type PlatformProvider interface {
	KnownPlatforms() []string
}

// HeaderEditor can rewrite version/platform directives in a document's header.
type HeaderEditor interface {
	SetVersionDirective(content, version string) string
	SetPlatformDirective(content, platform string) string
}

type DefaultVersionProvider interface {
	GetDefaultVersion() string
}

type FallbackResolver interface {
	FindFallbackVersion(requestedVersion string) (fallbackVersion, fallbackDir string, ok bool)
}

type LatestVersionResolver interface {
	FindLatestVersion() (version, dir string, ok bool)
}

type DefaultLanguage struct {
	LangName          string
	LangSkipDirs      map[string]bool
	LangRootModules   []string
	CommentPrefixes   []string         // ["#"], ["#", "//"]
	SkipBlockPrefixes []string         // ["persistent-indices"] for sros
	FlatPrefix        string           // "set / " for SR Linux, "/" for SR OS
	VersionPatterns   []*regexp.Regexp // regexes with one capture group for version
	YangDirBase       string           // the subdir UNDER ~/.srpls
	YangDirFilePrefix string
	DefaultVersion    string // fallback version when we can't extract with versionpattern from the doc
	Hints             map[string][]string
	QuoteListKeys     bool // whether string list keys should be quoted (e.g. false for SR Linux)
	ClassicCLI        bool // whether brace-less documents are SR OS classic CLI

	// Owner points back to the embedding Language so DefaultLanguage methods
	// can check interfaces implemented on the outer type (e.g. HintValidator).
	Owner Language
}

func (d *DefaultLanguage) SetOwner(l Language)        { d.Owner = l }
func (d *DefaultLanguage) Name() string               { return d.LangName }
func (d *DefaultLanguage) SkipDirs() map[string]bool  { return d.LangSkipDirs }
func (d *DefaultLanguage) RootModules() []string      { return d.LangRootModules }
func (d *DefaultLanguage) GetDefaultVersion() string  { return d.DefaultVersion }
func (d *DefaultLanguage) SetDefaultVersion(v string) { d.DefaultVersion = v }

func (d *DefaultLanguage) FlatLinePrefix() string {
	if d.FlatPrefix != "" {
		return d.FlatPrefix
	}
	return "set / "
}

func (d *DefaultLanguage) YangDirForVersion(version string) string {
	home, _ := os.UserHomeDir()
	return filepath.Join(home, ".srpls", d.YangDirBase, "yang", d.YangDirFilePrefix+version)
}

func (d *DefaultLanguage) FindFallbackVersion(requested string) (string, string, bool) {
	home, _ := os.UserHomeDir()
	parentDir := filepath.Join(home, ".srpls", d.YangDirBase, "yang")
	ver, ok := findFallbackVersion(parentDir, d.YangDirFilePrefix, requested)
	if !ok {
		return "", "", false
	}
	return ver, filepath.Join(parentDir, d.YangDirFilePrefix+ver), true
}

func (d *DefaultLanguage) FindLatestVersion() (string, string, bool) {
	home, _ := os.UserHomeDir()
	parentDir := filepath.Join(home, ".srpls", d.YangDirBase, "yang")
	ver, ok := findLatestVersion(parentDir, d.YangDirFilePrefix)
	if !ok {
		return "", "", false
	}
	return ver, filepath.Join(parentDir, d.YangDirFilePrefix+ver), true
}

func (d *DefaultLanguage) DetectVersion(content string) string {
	lines := strings.SplitN(content, "\n", 11)
	if len(lines) > 10 {
		lines = lines[:10]
	}
	for _, line := range lines {
		for _, re := range d.VersionPatterns {
			if m := re.FindStringSubmatch(line); m != nil {
				return m[1]
			}
		}
	}
	return ""
}

func (d *DefaultLanguage) QuotesListKeys() bool { return d.QuoteListKeys }

func (d *DefaultLanguage) ValueHints(schemaPath string, _ string) []string {
	if d.Hints == nil {
		return nil
	}
	return d.Hints[schemaPath]
}

func (d *DefaultLanguage) HintDetail(_ string, _ string) string { return "" }

func (d *DefaultLanguage) IsComment(trimmed string) bool {
	for _, p := range d.CommentPrefixes {
		if strings.HasPrefix(trimmed, p) {
			return true
		}
	}
	return false
}

func (d *DefaultLanguage) IsSkipBlock(trimmed string) bool {
	for _, prefix := range d.SkipBlockPrefixes {
		if strings.HasPrefix(trimmed, prefix) && strings.Contains(trimmed, "{") {
			return true
		}
	}
	return false
}
