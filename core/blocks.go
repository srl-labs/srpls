package core

import (
	"fmt"
	"slices"
	"strings"

	"github.com/srl-labs/srpls/utils"
	"github.com/srl-labs/srpls/yang"

	goyang "github.com/openconfig/goyang/pkg/yang"
)

// CommandBlocks returns the document as a tree of config blocks, whatever format it is written in,
// plus the references between them.
const CommandBlocks = "srpls.blocks"

// BlockLeaf is one `name value` line directly inside a block.
type BlockLeaf struct {
	Name  string `json:"name"`
	Value string `json:"value,omitempty"` // quotes stripped; leaf-list values joined by a space
	Line  int    `json:"line"`

	values []string
	entry  *goyang.Entry
}

// Values returns the leaf's values one by one (a leaf-list has several).
func (l *BlockLeaf) Values() []string { return l.values }

// Block is a container, or a list entry with its key.
type Block struct {
	ID       int          `json:"id"`
	Keyword  string       `json:"kw"`
	Key      string       `json:"key,omitempty"`
	List     bool         `json:"list,omitempty"`
	State    string       `json:"state,omitempty"`   // "up" or "down" when the block has an admin state
	Implied  bool         `json:"implied,omitempty"` // State is the model's default, not written in the config
	Line     int          `json:"line"`
	EndLine  int          `json:"endLine"`
	Leaves   []*BlockLeaf `json:"leaves,omitempty"`
	Children []*Block     `json:"children,omitempty"`

	parent *Block
	entry  *goyang.Entry // nil without a model, and below anything the model does not know
	keys   []string
	index  map[string]*Block
}

// Parent returns the enclosing block, nil for a top-level one.
func (n *Block) Parent() *Block {
	if n.parent == nil || n.parent.parent == nil {
		return nil
	}
	return n.parent
}

// Child returns the direct child block `kw key`.
func (n *Block) Child(kw, key string) *Block { return n.index[kw+"\x00"+key] }

// Leaf returns the first leaf called name.
func (n *Block) Leaf(name string) *BlockLeaf {
	for _, l := range n.Leaves {
		if l.Name == name {
			return l
		}
	}
	return nil
}

// Up returns the nearest enclosing block (n included) with one of the keywords.
func (n *Block) Up(kws ...string) *Block {
	for c := n; c != nil && c.parent != nil; c = c.parent {
		if slices.Contains(kws, c.Keyword) {
			return c
		}
	}
	return nil
}

// BlockRef says the block From points at the block To through Leaf.
type BlockRef struct {
	From  int    `json:"from"`
	To    int    `json:"to"`
	Leaf  string `json:"leaf"`
	Value string `json:"value,omitempty"`
	Line  int    `json:"line"`
	ByKey bool   `json:"byKey,omitempty"` // the reference is From's own list key, not a leaf inside it
}

// BlockMissing is a reference whose target is not in the document.
type BlockMissing struct {
	From   int    `json:"from"`
	Leaf   string `json:"leaf"`
	Value  string `json:"value"`
	Target string `json:"target"` // what it should point at, e.g. "routing-policy policy"
	Line   int    `json:"line"`
}

type Blocks struct {
	Format  string          `json:"format"`
	Model   bool            `json:"model"` // false: split by structure alone, without YANG
	Nodes   []*Block        `json:"nodes"`
	Refs    []*BlockRef     `json:"refs"`
	Missing []*BlockMissing `json:"missing"`
}

type BlockProvider interface {
	Blocks(content string, ym *yang.Model) *Blocks
}

// BlockLinker adds the references a language writes as plain names rather than YANG leafrefs.
type BlockLinker interface {
	LinkBlocks(b *BlockBuilder)
}

func handleBlocks(args []any) (any, error) {
	if len(args) < 2 {
		return nil, fmt.Errorf("blocks requires [uri, content]")
	}
	uri, _ := args[0].(string)
	content, _ := args[1].(string)
	l := documentLangs[uri]
	if langID, _ := args[len(args)-1].(string); l == nil && len(args) > 2 {
		l = GetLanguage(langID) // the request can arrive before didOpen registers the document
	}
	bp, ok := l.(BlockProvider)
	if !ok {
		return nil, nil
	}
	return bp.Blocks(content, GetYangModel(l, DocumentVersions[uri])), nil
}

// BlockBuilder grows the block tree and collects the references between blocks.
type BlockBuilder struct {
	root    *Block // virtual parent of the top-level blocks
	all     []*Block
	refs    []*BlockRef
	missing []*BlockMissing
	seen    map[string]bool
	dirs    map[*goyang.Entry]map[string]*goyang.Entry
	roots   map[string]*goyang.Entry
}

// Blocks parses a brace, flat or classic document into the same tree: `interface ethernet-1/1`
// is a block with key ethernet-1/1 in all of them. With a model every token is classified by the
// schema, and a block without `admin-state` gets the model's default. Flat lines cannot be split
// into blocks without a model, so flat yields no nodes until one is loaded.
//
// Every YANG leafref (leaf or list key) whose target is in the document becomes a reference,
// and the language adds the ones it writes as plain names.
func (d *DefaultLanguage) Blocks(content string, ym *yang.Model) *Blocks {
	format := d.DetectFormat(content)
	if format == FormatClassic {
		ym = nil
	}
	b := &BlockBuilder{root: &Block{ID: -1}, seen: map[string]bool{}, dirs: map[*goyang.Entry]map[string]*goyang.Entry{}}
	if ym != nil {
		b.roots = yang.FlattenChoices(ym.Root)
	}

	switch format {
	case FormatFlat:
		if ym != nil {
			b.flat(d, content)
		}
	case FormatClassic:
		b.classic(d, content)
	default:
		b.brace(d, content)
	}
	b.root.setState()
	b.linkModel()
	if l, ok := d.Owner.(BlockLinker); ok {
		l.LinkBlocks(b)
	}

	return &Blocks{
		Format:  formatName(format),
		Model:   ym != nil,
		Nodes:   append([]*Block{}, b.root.Children...),
		Refs:    append([]*BlockRef{}, b.refs...),
		Missing: append([]*BlockMissing{}, b.missing...),
	}
}

// Walk calls fn for every block in document order.
func (b *BlockBuilder) Walk(fn func(n *Block)) {
	for _, n := range b.all {
		fn(n)
	}
}

// Find returns the block at a path of `keyword, key` pairs from the top: Find("interface", "lo0", "subinterface", "0").
// Use "" as the key of a container. A leading `configure` wrapper is looked through.
func (b *BlockBuilder) Find(path ...string) *Block {
	for _, start := range []*Block{b.root, b.root.Child("configure", "")} {
		n := start
		for i := 0; n != nil && i+1 < len(path); i += 2 {
			n = n.Child(path[i], path[i+1])
		}
		if n != nil && n != start {
			return n
		}
	}
	return nil
}

// Ref records that from points at to. References to itself, to a block around it or inside it
// say nothing the nesting does not, and are dropped.
func (b *BlockBuilder) Ref(from, to *Block, leaf, value string, line int, byKey bool) {
	if from == nil || to == nil || from == to || from.inside(to) || to.inside(from) {
		return
	}
	b.seen[linkID(from, leaf, value)] = true
	id := fmt.Sprintf("%d>%d %s", from.ID, to.ID, leaf)
	if byKey {
		id = fmt.Sprintf("%d>%d", from.ID, to.ID) // the model and a linker may name a key differently
	}
	if b.seen[id] {
		return
	}
	b.seen[id] = true
	b.refs = append(b.refs, &BlockRef{From: from.ID, To: to.ID, Leaf: leaf, Value: value, Line: line, ByKey: byKey})
}

// Linked reports whether the value of this leaf of from already points somewhere.
func (b *BlockBuilder) Linked(from *Block, leaf, value string) bool {
	return b.seen[linkID(from, leaf, value)]
}

func linkID(from *Block, leaf, value string) string {
	return fmt.Sprintf("%d %s=%s", from.ID, leaf, value)
}

// Missing records a reference to something the document does not define.
func (b *BlockBuilder) Missing(from *Block, leaf, value, target string, line int) {
	id := fmt.Sprintf("%d>? %s %s", from.ID, leaf, value)
	if b.seen[id] {
		return
	}
	b.seen[id] = true
	b.missing = append(b.missing, &BlockMissing{From: from.ID, Leaf: leaf, Value: value, Target: target, Line: line})
}

func (n *Block) inside(other *Block) bool {
	for p := n.parent; p != nil; p = p.parent {
		if p == other {
			return true
		}
	}
	return false
}

// setState reads the admin state of a block and everything in it: MD-CLI and SR Linux
// `admin-state`, classic `(no) shutdown`, else the model's default for the block.
func (n *Block) setState() {
	for _, l := range n.Leaves {
		switch {
		case l.Name == "admin-state" && l.Value == "enable", l.Name == "no shutdown":
			n.State = "up"
		case l.Name == "admin-state" && l.Value == "disable", l.Name == "shutdown":
			n.State = "down"
		}
	}
	if n.State == "" && n.entry != nil {
		if a := n.entry.Dir["admin-state"]; a != nil && len(a.Default) == 1 {
			n.State, n.Implied = map[string]string{"enable": "up", "disable": "down"}[a.Default[0]], true
		}
	}
	for _, c := range n.Children {
		c.setState()
	}
}

// schema returns the schema children of a block, nil where the model does not reach.
func (b *BlockBuilder) schema(n *Block) map[string]*goyang.Entry {
	if n == b.root {
		return b.roots
	}
	if n.entry == nil || n.entry.Dir == nil {
		return nil
	}
	dir, ok := b.dirs[n.entry]
	if !ok {
		dir = yang.FlattenChoices(n.entry.Dir)
		b.dirs[n.entry] = dir
	}
	return dir
}

// walk follows tokens down from parent, entering (or creating) the blocks they name, and returns
// the innermost one. With a model every token is classified by the schema. Without one a block
// header is `keyword key...` and any other line is a leaf.
func (b *BlockBuilder) walk(parent *Block, tokens []string, line int, header bool) *Block {
	n := parent
	for i := 0; i < len(tokens); {
		tok := tokens[i]
		e := b.schema(n)[tok]
		if e == nil && n == b.root {
			// A snippet without its root container (SR OS `configure`): look inside it.
			for name, r := range b.roots {
				if r.Kind == goyang.DirectoryEntry && !r.IsList() && b.schema(&Block{entry: r})[tok] != nil {
					n = b.child(n, name, nil, r, line)
					e = b.schema(n)[tok]
					break
				}
			}
		}
		switch {
		case e == nil && header:
			return b.child(n, tok, tokens[i+1:], nil, line)
		case e == nil:
			b.leaf(n, tok, tokens[i+1:], nil, line)
			return n
		case e.Kind == goyang.DirectoryEntry && e.IsList():
			k := min(listKeyTokenCount(e), len(tokens)-i-1)
			n = b.child(n, tok, tokens[i+1:i+1+k], e, line)
			i += 1 + k
		case e.Kind == goyang.DirectoryEntry:
			n = b.child(n, tok, nil, e, line)
			i++
		default:
			b.leaf(n, tok, tokens[i+1:], e, line)
			return n
		}
	}
	return n
}

// child finds or creates the block `kw key` under parent. A block can be written in several
// places (always so in flat format): it starts at the first and ends at the last.
func (b *BlockBuilder) child(parent *Block, kw string, keyTokens []string, e *goyang.Entry, line int) *Block {
	keys := make([]string, len(keyTokens))
	for i, k := range keyTokens {
		keys[i] = utils.StripQuotes(k)
	}
	key := strings.Join(keys, " ")
	id := kw + "\x00" + key
	parent.EndLine = max(parent.EndLine, line)
	if n := parent.index[id]; n != nil {
		n.EndLine = max(n.EndLine, line)
		return n
	}
	n := &Block{
		ID: len(b.all), Keyword: kw, Key: key, Line: line, EndLine: line,
		List:   len(keys) > 0 || (e != nil && e.IsList()),
		parent: parent, entry: e, keys: keys,
	}
	b.all = append(b.all, n)
	if parent.index == nil {
		parent.index = map[string]*Block{}
	}
	parent.index[id] = n
	parent.Children = append(parent.Children, n)
	return n
}

func (b *BlockBuilder) leaf(n *Block, name string, valueTokens []string, e *goyang.Entry, line int) {
	n.EndLine = max(n.EndLine, line)
	if n == b.root {
		return
	}
	// Leaf-lists come as `[a b]`, `["a" "b"]` or one value per line; a plain leaf is a single token.
	s := strings.TrimSpace(strings.Join(valueTokens, " "))
	if strings.HasPrefix(s, "[") {
		s = strings.TrimSuffix(strings.TrimPrefix(s, "["), "]")
	}
	values := TokenizeLine(s)
	for i, v := range values {
		values[i] = utils.StripQuotes(v)
	}
	n.Leaves = append(n.Leaves, &BlockLeaf{Name: name, Value: strings.Join(values, " "), Line: line, values: values, entry: e})
}

func (b *BlockBuilder) brace(d *DefaultLanguage, content string) {
	lines := strings.Split(content, "\n")
	// One frame per `{`. A header can open several blocks at once (`protocols bgp {`):
	// all of them, from inner up to but not including outer, close with its `}`.
	type frame struct{ outer, inner *Block }
	var stack []frame
	cur := func() *Block {
		if len(stack) == 0 {
			return b.root
		}
		return stack[len(stack)-1].inner
	}
	closeBlock := func(line int) {
		if len(stack) == 0 {
			return
		}
		f := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		for n := f.inner; n != nil && n != f.outer; n = n.parent {
			n.EndLine = max(n.EndLine, line)
		}
	}
	noBraces := func(s string) bool { return s == "{" || s == "}" }

	skip := 0
	for i := 0; i < len(lines); i++ {
		t := strings.TrimSpace(lines[i])
		if t == "" || d.IsComment(t) {
			continue
		}
		m := maskQuoted(t) // braces and brackets inside strings are text
		opens, closes := strings.Count(m, "{"), strings.Count(m, "}")
		if skip > 0 || d.IsSkipBlock(t) {
			skip += opens - closes
			continue
		}

		switch {
		case strings.HasSuffix(m, "[") && opens == 0: // leaf-list, one value per line up to `]`
			start, toks := i, TokenizeLine(strings.TrimSuffix(t, "["))
			for i++; i < len(lines); i++ {
				v := strings.TrimSpace(lines[i])
				if v == "]" {
					break
				}
				toks = append(toks, TokenizeLine(v)...)
			}
			b.walk(cur(), toks, start, false)
		case strings.Count(t, `"`)%2 != 0: // multi-line string: its first line stands for it
			start := i
			for i++; i < len(lines); i++ {
				if strings.Contains(lines[i], `"`) {
					break
				}
			}
			b.walk(cur(), TokenizeLine(t+`…"`), start, false)
		case opens > 0 && strings.HasSuffix(m, "{"):
			f := frame{cur(), cur()}
			if toks := TokenizeLine(t[:len(t)-1]); len(toks) > 0 {
				f.inner = b.walk(f.outer, toks, i, true)
			}
			stack = append(stack, f)
		case opens > 0 && opens == closes: // inline block: `port 1/1/c1/1 { }`, `configure { lag "x" port 1/1/c1/1 }`
			open := strings.Index(m, "{")
			inner := b.walk(cur(), TokenizeLine(t[:open]), i, true)
			if body := slices.DeleteFunc(TokenizeLine(t[open+1:strings.LastIndex(m, "}")]), noBraces); len(body) > 0 {
				b.walk(inner, body, i, false)
			}
		case opens > 0 || closes > 0:
			for range closes {
				closeBlock(i)
			}
			for range opens {
				stack = append(stack, frame{cur(), cur()})
			}
		case t == "exit" || t == "exit all":
		default:
			b.walk(cur(), TokenizeLine(t), i, false)
		}
	}
	for len(stack) > 0 {
		closeBlock(len(lines) - 1)
	}
}

func (b *BlockBuilder) flat(d *DefaultLanguage, content string) {
	lines := strings.Split(content, "\n")
	for i := 0; i < len(lines); i++ {
		t := strings.TrimSpace(lines[i])
		if t == "" || d.IsComment(t) {
			continue
		}
		body, ok := strings.CutPrefix(t, "set /")
		if !ok {
			body, ok = strings.CutPrefix(t, "/")
		}
		if !ok {
			continue
		}
		start := i
		if strings.Count(body, `"`)%2 != 0 {
			for i++; i < len(lines); i++ {
				if strings.Contains(lines[i], `"`) {
					break
				}
			}
			body += `…"`
		}
		// `info flat` prints childless entries as `/configure { lag "x" port 1/1/c1/1 }`.
		toks := slices.DeleteFunc(TokenizeLine(body), func(s string) bool { return s == "{" || s == "}" })
		b.walk(b.root, toks, start, false)
	}
}

// classic has no model: `vprn 100 name "x" customer 1 create` is block `vprn 100`
// with its remaining arguments kept as leaves.
func (b *BlockBuilder) classic(d *DefaultLanguage, content string) {
	roots, _ := d.parseClassic(content)
	var add func(parent *Block, br *blockRange)
	add = func(parent *Block, br *blockRange) {
		toks := TokenizeLine(br.name)
		if len(toks) == 0 {
			return
		}
		args := toks[1:]
		if len(args) > 0 && args[len(args)-1] == "create" {
			args = args[:len(args)-1]
		}
		n := b.child(parent, toks[0], args[:min(1, len(args))], nil, br.startLine)
		n.EndLine = max(n.EndLine, br.endLine)
		for i := 1; i < len(args); i += 2 {
			b.leaf(n, args[i], args[min(i+1, len(args)):min(i+2, len(args))], nil, br.startLine)
		}
		for _, l := range br.leaves {
			name, value := l.name, l.value
			if name == "no" && value != "" { // `no shutdown`
				first, rest, _ := strings.Cut(value, " ")
				name, value = "no "+first, rest
			}
			b.leaf(n, name, []string{value}, nil, l.line)
		}
		for _, c := range br.children {
			add(n, c)
		}
	}
	for _, br := range roots {
		add(b.root, br)
	}
}
