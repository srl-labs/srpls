package sros

import (
	"errors"
	"fmt"
	"maps"
	"regexp"
	"slices"
	"strings"

	"github.com/srl-labs/srpls/core"
	"github.com/srl-labs/srpls/utils"
)

// CommandClassicToMD is the LSP executeCommand name for converting classic CLI to MD-CLI.
const CommandClassicToMD = "srpls.classicToMd"

const mdRoot = "/configure"

var (
	lagRe      = regexp.MustCompile(`^lag-(\d+)(:.*)?$`)
	bareWordRe = regexp.MustCompile(`^[a-z][a-z0-9-]*$`)

	// A secret and how it's hashed are one value in MD.
	secretRe = regexp.MustCompile(`^"?([^\s"]*[A-Z0-9][^\s"]*)"?$`)
	hashRe   = regexp.MustCompile(`^(hash2?|hash3)$`)
	// MD has MAC addresses with colons.
	dashedMACRe = regexp.MustCompile(`^[0-9a-fA-F]{2}(-[0-9a-fA-F]{2}){5}$`)
)

// classicConversion is the result of CommandClassicToMD.
type classicConversion struct {
	Content     string `json:"content"`
	Unconverted int    `json:"unconverted"`
	Flat        bool   `json:"flat"`
}

// Commands are the ones only SR OS has.
func (s *SROS) Commands() map[string]func(args []any) (any, error) {
	return map[string]func(args []any) (any, error){
		CommandClassicToMD: s.handleClassicToMD,
		CommandStatePaths:  s.handleStatePaths,
		CommandStateLeaf:   s.handleStateLeaf,
	}
}

func (s *SROS) handleClassicToMD(args []any) (any, error) {
	if len(args) < 1 {
		return nil, errors.New("classicToMd requires [content]")
	}
	content, ok := args[0].(string)
	if !ok {
		return nil, errors.New("first argument must be content string")
	}
	if s.DetectFormat(content) != core.FormatClassic {
		return nil, errors.New("not a classic CLI config")
	}
	md, unconverted := s.ConvertClassic(content)
	// Without a model there's no telling list keys from what's under them: it's left flat.
	ym := core.NearestYangModel(s, s.DetectVersion(content))
	if ym != nil {
		md = s.UnflattenWithModel(md, ym)
	}
	return classicConversion{
		Content:     md,
		Unconverted: unconverted,
		Flat:        ym == nil,
	}, nil
}

// ConvertClassic turns classic config into MD-CLI flat, following the map; a statement with no
// rule is taken to read the same in MD. Statements it can't convert are listed as comments right
// before the first line of config, and counted. The result is for review: YANG validation points
// at what MD-CLI won't accept.
func (s *SROS) ConvertClassic(content string) (string, int) {
	stmts := s.classicStatements(content)
	c := newClassicConverter(classicRelease(s.DetectVersion(content)), stmts)
	for _, st := range stmts {
		c.add(st)
	}

	var sb strings.Builder
	for line := range strings.Lines(content) { // the header comments: they carry the version
		if t := strings.TrimSpace(line); t != "" && !s.IsComment(t) {
			break
		}
		sb.WriteString(line)
	}
	if len(c.failed) > 0 {
		fmt.Fprintf(&sb, "\n# %d classic statements not converted:\n", len(c.failed))
		for _, f := range c.failed {
			sb.WriteString("# " + f + "\n")
		}
	}
	for _, l := range c.md.result() {
		sb.WriteString(l + "\n")
	}
	return sb.String(), len(c.failed)
}

// classicStmt is a classic statement; block when others are nested in it.
type classicStmt struct {
	indent int
	text   string
	toks   []string
	block  bool
}

var namedServices = []string{"vprn", "vpls", "epipe", "ipipe", "cpipe", "ies"}

// Named by id the same way when they have no name.
var namedPolicies = []string{"sap-ingress", "sap-egress", "ip-filter", "ipv6-filter", "mac-filter"}

func (s *SROS) classicStatements(content string) []classicStmt {
	var out []classicStmt
	for line := range strings.Lines(content) {
		t := strings.TrimSpace(line)
		if t == "" || s.IsComment(t) || strings.HasPrefix(t, "echo ") {
			continue
		}
		indent := utils.LineIndent(line)
		if len(out) > 0 {
			last := &out[len(out)-1]
			last.block = last.block || indent > last.indent || t == "exit" && indent == last.indent
		}
		toks := slices.DeleteFunc(mapTokenRe.FindAllString(t, -1), func(t string) bool { return t == "create" })
		// Before services had names: MD names them by id, as the router does.
		if len(toks) > 2 && slices.Contains(namedServices, toks[0]) && toks[2] == "customer" {
			name := `"` + toks[1] + `"`
			if i := slices.Index(toks, "name"); i > 0 && i+1 < len(toks) {
				name = toks[i+1]
				toks = slices.Delete(toks, i, i+2)
			}
			toks = slices.Insert(toks, 2, "name", name)
		}
		if len(toks) == 2 && slices.Contains(namedPolicies, toks[0]) {
			toks = append(toks, "name", `"`+toks[1]+`"`)
		}
		out = append(out, classicStmt{indent: indent, text: t, toks: toks})
	}
	return slices.DeleteFunc(out, func(st classicStmt) bool {
		return st.text == "exit" || st.text == "exit all" || len(st.toks) == 0
	})
}

// classicNames maps ids to the names MD refers by instead: "customer 100" to customer 100's name.
func classicNames(stmts []classicStmt) map[string]string {
	names := map[string]string{
		"sap-ingress 1": "default",
		"sap-egress 1":  "default",
	}
	cfmDomain := "" // the eth-cfm domain last seen
	diameter := ""  // the diameter-application-policy being read
	for _, st := range stmts {
		if len(st.toks) > 3 && st.toks[2] == "name" {
			// An id without a name may be a reference to one that has it.
			key := st.toks[0] + " " + st.toks[1]
			if names[key] == "" || unquote(st.toks[3]) != st.toks[1] {
				names[key] = st.toks[3]
			}
		}
		// Eth-cfm's ids are scoped: an association's is its domain's and its own.
		if len(st.toks) > 1 && st.toks[0] == "domain" {
			cfmDomain = st.toks[1]
		}
		if i := slices.Index(st.toks, "admin-name"); i > 1 && i+1 < len(st.toks) {
			switch st.toks[0] {
			case "domain":
				names["domain "+cfmDomain] = st.toks[i+1]
			case "association":
				names["association "+cfmDomain+" "+st.toks[1]] = st.toks[i+1]
			}
		}
		// MD has a list of Diameter policies per application, which classic only says inside one.
		switch {
		case len(st.toks) != 2:
		case st.toks[0] == "diameter-application-policy":
			diameter = unquote(st.toks[1])
		case st.toks[0] == "application" && diameter != "" && slices.Contains([]string{"gx", "gy", "nasreq"}, st.toks[1]):
			names["diameter-application "+diameter] = st.toks[1]
		}
	}
	return names
}

// classicBlock is a classic statement that others may be nested in.
type classicBlock struct {
	indent  int
	rules   []*node // for what's in it
	path    string  // in MD; "" when it isn't converted
	caps    captures
	command *node  // in the classic tree, nil when it's not there
	text    string // classic path, for what can't be converted
}

type classicConverter struct {
	anywhere []*node // rules that apply in any block
	events   *node
	names    map[string]string
	top      classicBlock   // `configure`
	stack    []classicBlock // the open blocks
	md       mdLines
	failed   []string
}

func newClassicConverter(release *node, stmts []classicStmt) *classicConverter {
	top := classicBlock{
		indent:  -1,
		rules:   release.kid("map").kids,
		path:    mdRoot,
		caps:    captures{},
		command: release.kid("tree"),
		text:    "configure",
	}
	base := top
	if slices.ContainsFunc(stmts, func(st classicStmt) bool { return st.text == "configure" }) {
		base.path = "" // only what's in it is config; a fragment without it all is
	}
	return &classicConverter{
		anywhere: release.kid("any").kids,
		events:   release.kid("events"),
		names:    classicNames(stmts),
		top:      top,
		stack:    []classicBlock{base},
		md: mdLines{
			entry:   map[string]bool{},
			dropped: map[string]bool{},
		},
	}
}

// add converts the next statement.
func (c *classicConverter) add(st classicStmt) {
	for len(c.stack) > 1 && c.stack[len(c.stack)-1].indent >= st.indent {
		c.stack = c.stack[:len(c.stack)-1]
	}
	if st.text == "configure" && len(c.stack) == 1 {
		block := c.top
		block.indent = st.indent
		c.stack = append(c.stack, block)
		return
	}
	c.resolveNames(st.toks)
	c.stack = append(c.stack, c.convert(st))
}

// resolveNames replaces ids in toks, where the map can't, with MD's names for them.
func (c *classicConverter) resolveNames(toks []string) {
	if len(toks) > 2 && (toks[0] == "event-control" || toks[0] == "event") {
		if n := eventName(c.events, unquote(toks[1]), toks[2]); n != "" {
			toks[1], toks[2] = unquote(toks[1]), n
		}
	}
	for i, t := range toks { // a named lag: MD has its name in SAPs too
		if m := lagRe.FindStringSubmatch(t); m != nil {
			if n := unquote(c.names["lag "+m[1]]); n != "" {
				toks[i] = n + m[2]
			}
		}
	}
	if i := slices.Index(toks, "association"); i > 1 && i+1 < len(toks) && toks[i-2] == "domain" {
		d, a := toks[i-1], toks[i+1]
		if n := c.names["domain "+d]; n != "" {
			toks[i-1] = n
		}
		if n := c.names["association "+d+" "+a]; n != "" {
			toks[i+1] = n
		}
	}
}

// eventName is MD's name for an event classic has a number for, "" if there's none.
func eventName(events *node, app, number string) string {
	for _, a := range events.kids {
		if a.text != app {
			continue
		}
		for _, e := range a.kids {
			if name, ok := strings.CutPrefix(e.text, number+" "); ok {
				return name
			}
		}
	}
	return ""
}

// convert writes st's MD lines, and returns it as a block for what's nested in it.
func (c *classicConverter) convert(st classicStmt) classicBlock {
	parent := c.stack[len(c.stack)-1]
	block := classicBlock{
		indent: st.indent,
		caps:   parent.caps,
		text:   parent.text + " " + st.text,
	}
	if parent.command != nil {
		block.command = parent.command.command(keyword(strings.Fields(st.text)))
	}
	if parent.path == "" {
		c.failed = append(c.failed, block.text)
		return block
	}

	var rule *mapRule
	rule, block.caps, block.rules = c.findRule(st.toks, parent)
	outs, ok := mdTemplates(st, rule, block.command)
	if !ok {
		c.failed = append(c.failed, block.text)
		return block
	}
	if st.block && len(st.toks) == 1 && (rule == nil || rule.outs == nil) { // a container: in MD if something in it is
		block.path = parent.path + " " + outs[0]
		return block
	}
	for i, tpl := range outs {
		first := i == 0
		c.write(tpl, first, first && (st.block || len(outs) > 1), &block)
	}
	return block
}

// findRule returns the first rule that says how toks reads in MD, nil if none does. The captures and the
// rules for what's nested are those of all that fit.
func (c *classicConverter) findRule(toks []string, parent classicBlock) (rule *mapRule, caps captures, nested []*node) {
	caps = parent.caps
	for _, n := range slices.Concat(parent.rules, c.anywhere) {
		if !n.mayMatch(toks[0]) {
			continue
		}
		r := n.asRule()
		got, ok := r.match(toks, parent.caps)
		if !ok {
			continue
		}
		if rule == nil && (r.outs != nil || !r.pat[len(r.pat)-1].any) {
			rule = r
			caps, got = got, caps
		} else {
			caps = maps.Clone(caps) // it may be the parent's
		}
		for k, v := range got {
			if caps[k] == nil {
				caps[k] = v
			}
		}
		nested = append(nested, n.kids...)
	}
	return rule, caps, nested
}

// mdTemplates is how st reads in MD by rule, or without one: none when MD doesn't have it, not ok when
// it can't be converted.
func mdTemplates(st classicStmt, rule *mapRule, command *node) (outs []string, ok bool) {
	same := strings.Join(st.toks, " ")
	switch {
	case rule != nil && rule.outs != nil:
		switch rule.outs[0] {
		case "?":
			return nil, false
		case "-":
			return nil, true
		}
		return rule.outs, true
	case rule != nil:
		return []string{same}, true
	case st.toks[0] == "no": // `no x` is `x false` in MD if x is a plain flag
		if len(st.toks) != 2 || command == nil || len(command.kids) > 0 || !slices.Contains(command.forms(), st.toks[1]) {
			return nil, false
		}
		return []string{st.toks[1] + " false"}, true
	case len(st.toks) == 1 && !st.block && bareWordRe.MatchString(same):
		return []string{same + " true"}, true
	}
	return []string{same}, true
}

// write fills in one of block's MD templates. The first one sets block's path, which the others are under.
func (c *classicConverter) write(tpl string, first, isEntry bool, block *classicBlock) {
	if strings.HasPrefix(tpl, "?") { // only with this option
		option, rest, _ := strings.Cut(tpl, " ")
		if len(block.caps[option]) == 0 {
			return
		}
		tpl = rest
	}
	if missing(tpl, block.caps) {
		return
	}
	parent := c.stack[len(c.stack)-1].path
	base := parent
	if !first {
		base = block.path
	}
	for _, item := range fillTemplate(tpl, block.caps, c.names) {
		item, remove := strings.CutPrefix(item, "!")
		path, empty := c.resolvePath(item, base)
		if remove {
			c.md.remove(path)
			block.path = parent
			continue
		}
		if first {
			block.path = path
		}
		c.md.add(path, isEntry || empty)
	}
}

// resolvePath is the MD path of an item relative to base, and if it's an entry with nothing set.
func (c *classicConverter) resolvePath(item, base string) (path string, isEntry bool) {
	item, isEntry = strings.CutSuffix(item, " {}")
	for up := len(c.stack) - 2; strings.HasPrefix(item, "../") && up >= 0; up-- {
		item, base = item[len("../"):], c.stack[up].path
	}
	switch {
	case item == ".":
		return base, true
	case strings.HasPrefix(item, "//"): // MD has it outside of /configure
		return item[1:], isEntry
	case strings.HasPrefix(item, "/"):
		return mdRoot + " " + item[1:], isEntry
	}
	return base + " " + item, isEntry
}

// mdLines collects MD-CLI flat lines.
type mdLines struct {
	lines   []string
	entry   map[string]bool // line -> it only creates a list entry or container
	dropped map[string]bool
}

// opposites: the last one set wins, as blocks can be printed twice, first shut down.
var opposites = map[string]string{
	" enable":  " disable",
	" disable": " enable",
	" true":    " false",
	" false":   " true",
}

func (m *mdLines) add(line string, isEntry bool) {
	line = mdValues(line)
	if was, ok := m.entry[line]; ok {
		m.entry[line] = was && isEntry
	} else {
		m.lines = append(m.lines, line)
		m.entry[line] = isEntry
	}
	delete(m.dropped, line)
	for value, opposite := range opposites {
		if at, ok := strings.CutSuffix(line, value); ok {
			m.remove(at + opposite)
		}
	}
}

// mdValues rewrites classic values in a line's tokens to their MD form: `"secret" hash2` becomes
// `"secret hash2"`, 00-11-22-33-44-55 becomes 00:11:22:33:44:55. Text inside quotes is left alone.
func mdValues(line string) string {
	locs := mapTokenRe.FindAllStringIndex(line, -1)
	tok := func(i int) string { return line[locs[i][0]:locs[i][1]] }
	var b strings.Builder
	last := 0 // the end of what's written
	for i := 0; i < len(locs); i++ {
		start, t := locs[i][0], tok(i)
		if m := secretRe.FindStringSubmatch(t); m != nil && i > 0 && i+1 < len(locs) && hashRe.MatchString(tok(i+1)) {
			i++
			t = `"` + m[1] + " " + tok(i) + `"`
		} else if dashedMACRe.MatchString(t) {
			t = strings.ReplaceAll(t, "-", ":")
		} else {
			continue
		}
		b.WriteString(line[last:start] + t)
		last = locs[i][1]
	}
	return b.String() + line[last:]
}

func (m *mdLines) remove(line string) {
	m.dropped[line] = true
}

// result is the lines as in `info flat`: without entries that another line goes through, and with a
// leaf-list in one line.
func (m *mdLines) result() []string {
	implied := map[string]bool{}
	for _, l := range m.lines {
		if m.dropped[l] { // a removed line doesn't keep its entry
			continue
		}
		for i := range l {
			if l[i] == ' ' {
				implied[l[:i]] = true
			}
		}
	}
	var out []string
	lists := map[string]int{} // leaf-list -> its line in out
	for _, l := range m.lines {
		if m.dropped[l] || m.entry[l] && implied[l] {
			continue
		}
		if at, vals, ok := strings.Cut(strings.TrimSuffix(l, "]"), " ["); ok && strings.HasSuffix(l, "]") {
			if i, seen := lists[at]; seen {
				out[i] = strings.TrimSuffix(out[i], "]") + " " + vals + "]"
				continue
			}
			lists[at] = len(out)
		}
		out = append(out, l)
	}
	return out
}
