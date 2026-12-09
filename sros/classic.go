package sros

import (
	"bytes"
	"cmp"
	"compress/gzip"
	_ "embed"
	"encoding/binary"
	"io"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"

	"github.com/srl-labs/srpls/core"
	"github.com/srl-labs/srpls/utils"
	protocol "github.com/tliron/glsp/protocol_3_16"
)

// classic.bin.gz has, for each release, the classic commands and how they read in MD-CLI. It's written
// by classic-convert/pack.py, which describes the format.
//
//go:embed classic.bin.gz
var classicBin []byte

// node is a piece of classic.bin.gz: a text and the nodes under it, maybe shared with other nodes. In the
// `tree` part it's a classic command: its keyword, then its syntax forms, a line each.
type node struct {
	text string
	kids []*node
	rule atomic.Pointer[mapRule]
}

var loadClassic = sync.OnceValue(decodeClassic)

func decodeClassic() *node {
	r, err := gzip.NewReader(bytes.NewReader(classicBin))
	if err != nil {
		panic(err)
	}
	b, err := io.ReadAll(r)
	if err != nil {
		panic(err)
	}
	next := func() int {
		v, n := binary.Uvarint(b)
		b = b[n:]
		return int(v)
	}
	size := next()
	texts := strings.Split(string(b[:size]), "\x00")
	b = b[size:]
	nodes := make([]node, next())
	used := 0
	for i := range nodes {
		n := &nodes[i]
		if t := next(); t > 0 {
			n.text = texts[t-1]
		} else {
			n.text = texts[used]
			used++
		}
		n.kids = make([]*node, next())
		for k := range n.kids {
			n.kids[k] = &nodes[i-next()]
		}
	}
	return &nodes[len(nodes)-1]
}

// classicRelease is the newest release no newer than version (26.3.R2 -> 26.3): the oldest for
// earlier ones, the newest when the version is unknown.
func classicRelease(version string) *node {
	rels := loadClassic().kids // oldest first
	rel := rels[len(rels)-1]
	if version != "" {
		rel = rels[0]
		for _, r := range rels {
			if cmpRelease(r.text, version) <= 0 {
				rel = r
			}
		}
	}
	return rel
}

func (n *node) kid(text string) *node {
	for _, k := range n.kids {
		if k.text == text {
			return k
		}
	}
	return nil
}

// command is the command kw under n, nil if there's none.
func (n *node) command(kw string) *node {
	i, ok := slices.BinarySearchFunc(n.kids, kw, func(k *node, kw string) int {
		have, _, _ := strings.Cut(k.text, "\n")
		return strings.Compare(have, kw)
	})
	if !ok {
		return nil
	}
	return n.kids[i]
}

// forms are a command's syntax forms, `no` forms included.
func (n *node) forms() []string {
	_, forms, _ := strings.Cut(n.text, "\n")
	return strings.Split(forms, "\n")
}

// cmpRelease orders releases by major.minor: "25.10" after "25.7"; "26.3.R1" is 26.3.
func cmpRelease(a, b string) int {
	num := func(s string) (int, int) {
		f := strings.SplitN(s, ".", 3)
		maj, _ := strconv.Atoi(f[0])
		minor := 0
		if len(f) > 1 {
			minor, _ = strconv.Atoi(f[1])
		}
		return maj, minor
	}
	am, an := num(a)
	bm, bn := num(b)
	return cmp.Or(cmp.Compare(am, bm), cmp.Compare(an, bn))
}

func keyword(toks []string) string {
	if len(toks) > 1 && toks[0] == "no" {
		return toks[1]
	}
	return toks[0]
}

// ValidateDocument checks classic config against the classic command tree: commands that
// don't exist where they are used, and parameters no syntax form accepts.
func (s *SROS) ValidateDocument(content string) []protocol.Diagnostic {
	if s.DetectFormat(content) != core.FormatClassic {
		return s.DefaultLanguage.ValidateDocument(content)
	}
	diags := []protocol.Diagnostic{}
	sev, src := protocol.DiagnosticSeverityWarning, core.AppName
	type frame struct {
		indent int
		c      *node // nil below an unknown command: nothing to check against
	}
	var stack []frame
	tree := classicRelease(s.DetectVersion(content)).kid("tree")
	for i, line := range strings.Split(content, "\n") {
		t := strings.TrimSpace(line)
		if t == "" || s.IsComment(t) || strings.HasPrefix(t, "echo ") || t == "exit" || t == "exit all" {
			continue
		}
		indent := utils.LineIndent(line)
		for len(stack) > 0 && stack[len(stack)-1].indent >= indent {
			stack = stack[:len(stack)-1]
		}
		if len(stack) == 0 {
			if t == "configure" {
				stack = append(stack, frame{indent, tree})
			}
			continue
		}
		parent := stack[len(stack)-1].c
		if parent == nil {
			stack = append(stack, frame{indent, nil})
			continue
		}
		toks := core.TokenizeLine(t)
		kw := keyword(toks)
		c := parent.command(kw)
		end := uint32(indent + len(t))
		if c == nil {
			at := uint32(indent + strings.Index(t, kw))
			diags = append(diags, protocol.Diagnostic{
				Range: utils.DiagRange(uint32(i), at, at+uint32(len(kw))), Severity: &sev, Source: &src,
				Message: "Unknown classic command: " + kw,
			})
		} else if !c.accepts(toks) {
			diags = append(diags, protocol.Diagnostic{
				Range: utils.DiagRange(uint32(i), uint32(indent), end), Severity: &sev, Source: &src,
				Message: "Doesn't match the syntax:\n" + strings.Join(c.formsFor(toks[0] == "no"), "\n"),
			})
		}
		stack = append(stack, frame{indent, c})
	}
	return diags
}

func (c *node) formsFor(no bool) []string {
	var out []string
	for _, f := range c.forms() {
		if strings.HasPrefix(f, "no ") == no {
			out = append(out, f)
		}
	}
	return out
}

// accepts: toks fit one of c's forms, and whatever follows is a subcommand of c on the
// same line (display-config writes `community "x" members "y"`; `members` is a subcommand).
func (c *node) accepts(toks []string) bool {
	forms := c.formsFor(toks[0] == "no")
	if len(forms) == 0 {
		return true // only the other polarity is listed: nothing to check against
	}
	rest := func(i int) bool {
		if i == len(toks) {
			return true
		}
		kid := c.command(keyword(toks[i:]))
		return kid != nil && kid.accepts(toks[i:])
	}
	for _, f := range forms {
		g, ok := parseForm(f)
		if !ok {
			return true // a form we can't read: don't guess
		}
		m := matcher{toks: toks}
		if m.seq(g, 0, 0, 0, rest) || m.steps > maxSteps {
			return true
		}
	}
	return false
}

// placeholders are the `[word]`s the 26.7 tree prints for a value, not a keyword: `lacp [mode]`
// takes `lacp active`. Values as the router lists them when one is wrong; nil takes any.
var placeholders = map[string][]string{
	"delivery-type":   {"gre", "mpls", "l2tpv3", "gre-eth-bridged"},
	"mode":            {"active", "passive"},
	"type":            nil,
	"direction":       nil,
	"queue-type":      nil,
	"session-id-type": nil,
	"ip-address":      nil, // server [...] {ip-address| ipv6-address}
	"ipv6-address":    nil,
}

// placeholder swaps a lone word that names a value for what it stands for.
func placeholder(g []elem) []elem {
	if len(g) != 1 || g[0].kind != 'w' {
		return g
	}
	vals, ok := placeholders[g[0].word]
	if !ok {
		return g
	}
	if vals == nil {
		return []elem{{kind: 's'}}
	}
	c := elem{kind: 'c'}
	for _, v := range vals {
		c.alts = append(c.alts, []elem{{kind: 'w', word: v}})
	}
	return []elem{c}
}

// elem is one piece of a syntax form: a literal word, a <slot> (any one token),
// an [optional group] or a {choice | of | sequences}; repeat after `...`.
type elem struct {
	kind   byte // 'w', 's', 'o', 'c'
	word   string
	seq    []elem
	alts   [][]elem
	repeat bool
}

// formTokens splits a syntax form into words, slots and the [ ] { } | ... marks.
// `(up to 8 max)` notes after `...` are dropped.
func formTokens(f string) []string {
	var out []string
	for i := 0; i < len(f); {
		switch c := f[i]; {
		case c == ' ':
			i++
		case strings.HasPrefix(f[i:], "..."):
			out = append(out, "...")
			i += 3
			if i < len(f) && f[i] == '(' {
				if j := strings.IndexByte(f[i:], ')'); j >= 0 {
					i += j + 1
				}
			}
		case strings.IndexByte("[]{}|", c) >= 0:
			out = append(out, string(c))
			i++
		default: // a word, or a slot: <...> may nest brackets, as in <sdp-id[:vc-id]>
			j, depth := i, 0
			for ; j < len(f); j++ {
				if f[j] == '<' {
					depth++
				} else if f[j] == '>' {
					depth--
				} else if depth == 0 && (f[j] == ' ' || strings.IndexByte("[]{}|", f[j]) >= 0 || strings.HasPrefix(f[j:], "...")) {
					break
				}
			}
			out = append(out, f[i:j])
			i = j
		}
	}
	return out
}

func parseForm(f string) ([]elem, bool) {
	toks := formTokens(f)
	pos := 0
	var seq func(stop string) ([]elem, bool)
	seq = func(stop string) ([]elem, bool) {
		var out []elem
		for pos < len(toks) {
			t := toks[pos]
			pos++
			switch t {
			case "]", "}", "|":
				if !strings.Contains(stop, t) {
					return nil, false
				}
				pos--
				return out, true
			case "...":
				if len(out) > 0 {
					out[len(out)-1].repeat = true
				}
			case "[": // [a b], or [a|b] for an optional choice
				var alts [][]elem
				for {
					g, ok := seq("|]")
					if !ok || pos >= len(toks) {
						return nil, false
					}
					alts = append(alts, g)
					pos++
					if toks[pos-1] == "]" {
						break
					}
				}
				g := placeholder(alts[0])
				if len(alts) > 1 {
					g = []elem{{kind: 'c', alts: alts}}
				}
				out = append(out, elem{kind: 'o', seq: g})
			case "{":
				e := elem{kind: 'c'}
				for {
					g, ok := seq("|}")
					if !ok || pos >= len(toks) {
						return nil, false
					}
					e.alts = append(e.alts, placeholder(g))
					pos++
					if toks[pos-1] == "}" {
						break
					}
				}
				// Keyword choices may combine: route-target {<rt>|export <rt>|import <rt>}
				// takes `route-target export x import y`.
				words := 0
				for _, alt := range e.alts {
					if len(alt) > 0 && alt[0].kind == 'w' {
						words++
					}
				}
				e.repeat = words > 1
				out = append(out, e)
			default:
				if strings.Contains(t, "<") {
					out = append(out, elem{kind: 's'})
				} else {
					out = append(out, elem{kind: 'w', word: t})
				}
			}
		}
		return out, stop == ""
	}
	g, ok := seq("")
	return g, ok
}

const maxSteps = 20000

// matcher matches statement tokens against a form. Required pieces go in order;
// optional groups may come anywhere, once each (classic accepts `name "x" create`
// where the form says `[create] [name <name>]`).
type matcher struct {
	toks  []string
	steps int
}

func (m *matcher) seq(es []elem, used uint64, req, i int, k func(int) bool) bool {
	if m.steps++; m.steps > maxSteps {
		return false
	}
	for req < len(es) && es[req].kind == 'o' {
		req++
	}
	if req == len(es) && k(i) {
		return true
	}
	if req < len(es) {
		e := es[req]
		if m.one(e, i, func(j int) bool {
			return m.seq(es, used, req+1, j, k) || e.repeat && j > i && m.seq(es, used, req, j, k)
		}) {
			return true
		}
	}
	for o, e := range es {
		if e.kind != 'o' || o >= 64 || used&(1<<o) != 0 && !e.repeat {
			continue
		}
		if m.seq(e.seq, 0, 0, i, func(j int) bool { return j > i && m.seq(es, used|1<<o, req, j, k) }) {
			return true
		}
	}
	return false
}

func (m *matcher) one(e elem, i int, k func(int) bool) bool {
	switch e.kind {
	case 'w':
		return i < len(m.toks) && m.toks[i] == e.word && k(i+1)
	case 's':
		return i < len(m.toks) && k(i+1)
	case 'c':
		for _, alt := range e.alts {
			if m.seq(alt, 0, 0, i, k) {
				return true
			}
		}
	}
	return false
}
