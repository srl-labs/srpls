package core

import (
	"context"
	"strings"
	"sync"
	"testing"

	goyang "github.com/openconfig/goyang/pkg/yang"
	"github.com/srl-labs/srpls/yang"
	"github.com/tliron/glsp"
)

func TestParseClassic(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}, ClassicCLI: true}
	content := `# TiMOS-B-26.7.R1
exit all
configure
#--------------------------------------------------
echo "System Configuration"
#--------------------------------------------------
    system
        name "sr1"
        snmp
            packet-size 9216
        exit
    exit
    log
    exit
    router Base
        interface "lo1"
            description "test {brace} desc"
            no shutdown
        interface "system"
            no shutdown
        exit
    exit
exit all`

	if f := d.DetectFormat(content); f != FormatClassic {
		t.Fatalf("format = %v, want classic", f)
	}
	if f := d.DetectFormat("configure card 1 card-type iom-1\nconfigure { lag \"lag-1\" port 1/1/c3/1 }"); f == FormatClassic {
		t.Fatal("`info flat` output detected as classic")
	}
	if f := d.DetectFormat("configure {\n    system {\n    }\n}"); f != FormatBrace {
		t.Fatalf("brace doc detected as %v", f)
	}

	roots, parsed := d.parseClassic(content)
	if len(roots) != 1 || roots[0].name != "configure" || roots[0].endLine != 22 {
		t.Fatalf("root = %+v", roots[0])
	}
	cfg := roots[0].children
	if len(cfg) != 3 || cfg[1].name != "log" || cfg[1].endLine != 13 {
		t.Fatalf("configure children wrong: %d, log=%+v", len(cfg), cfg[1])
	}
	ifs := cfg[2].children
	if len(ifs) != 2 || ifs[0].endLine != 17 || ifs[1].endLine != 20 {
		t.Fatalf("interfaces = %+v %+v", ifs[0], ifs[1])
	}

	want := map[int]string{
		7:  `configure system name`,
		9:  `configure system snmp packet-size`,
		16: `configure router Base interface "lo1" description`,
		19: `configure router Base interface "system" no`,
	}
	for line, path := range want {
		if got := strings.Join(parsed[line].PathTokens, " "); got != path {
			t.Errorf("line %d path = %q, want %q", line, got, path)
		}
	}
	if v := parsed[16].LeafValue; v != `"test {brace} desc"` {
		t.Errorf("leaf value = %q", v)
	}

	// An empty model flags every path as unknown unless classic skips YANG validation.
	ym := &yang.Model{Root: map[string]*goyang.Entry{}}
	if diags := validateDocument(context.Background(), content, d, ym); len(diags) != 0 {
		t.Errorf("classic doc got YANG diagnostics: %v", diags[0].Message)
	}
}

type noVersion struct{ *DefaultLanguage }

func (noVersion) DetectVersion(string) string { return "" }

// Classic needs no version: it is handled even when none resolves, and versionDetected
// goes out once per change, not on every keystroke.
func TestClassicVersionNotify(t *testing.T) {
	l := noVersion{&DefaultLanguage{CommentPrefixes: []string{"#"}, ClassicCLI: true}}
	var mu sync.Mutex
	var formats []any
	ctx := &glsp.Context{Notify: func(method string, params any) {
		mu.Lock()
		defer mu.Unlock()
		if method == "srpls/versionDetected" {
			formats = append(formats, params.(map[string]any)["format"])
		}
	}}
	const uri = "file:///c.cfg"
	DocumentVersions[uri] = "stale"
	defer delete(classicNotified, uri)
	for _, c := range []string{"configure\n    system\n    exit\nexit all", "configure\n    port 1/1/1\n    exit\nexit all"} {
		detectAndHandleVersion(ctx, uri, c, l)
	}
	scheduler.cancel(uri)
	mu.Lock()
	defer mu.Unlock()
	if len(formats) != 1 || formats[0] != "classic" {
		t.Errorf("versionDetected formats = %v, want [classic]", formats)
	}
	if _, ok := DocumentVersions[uri]; ok {
		t.Error("stale DocumentVersions entry kept")
	}
}

// A comment or echo ending in `{` doesn't make a classic config brace.
func TestDetectClassicCommentBrace(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}, ClassicCLI: true}
	content := "# TiMOS-B-26.7.R1\n#--- section {\nconfigure\n    echo \"System {\"\n    system\n    exit\nexit all\n"
	if f := d.DetectFormat(content); f != FormatClassic {
		t.Errorf("format = %v, want classic", f)
	}
}
