package core

import (
	"slices"
	"strings"

	goyang "github.com/openconfig/goyang/pkg/yang"
)

// linkModel turns every leafref (leaf or list key) that resolves inside the document into a reference.
func (b *BlockBuilder) linkModel() {
	for _, n := range b.all {
		if n.entry == nil {
			continue
		}
		if n.entry.IsList() {
			for i, k := range strings.Fields(n.entry.Key) {
				if kl := n.entry.Dir[k]; kl != nil && kl.Type != nil && n.keyValue(i) != "" {
					b.linkType(n, kl.Type, n.Keyword, n.keyValue(i), n.Line, true)
				}
			}
		}
		for _, l := range n.Leaves {
			if l.entry == nil || l.entry.Type == nil {
				continue
			}
			for _, v := range l.values {
				b.linkType(n, l.entry.Type, l.Name, v, l.Line, false)
			}
		}
	}
}

func (b *BlockBuilder) linkType(n *Block, t *goyang.YangType, leaf, value string, line int, byKey bool) {
	var paths []string
	var collect func(t *goyang.YangType)
	collect = func(t *goyang.YangType) {
		switch t.Kind {
		case goyang.Yleafref:
			paths = append(paths, t.Path)
		case goyang.Yunion:
			for _, m := range t.Type {
				collect(m)
			}
		}
	}
	collect(t)

	target := ""
	for _, p := range paths {
		to, kind := b.resolve(n, p, value)
		if to != nil {
			b.Ref(n, to, leaf, value, line, byKey)
			return
		}
		target = kind
	}
	// A union may hold a value that is no reference at all, so only a plain leafref can be missing.
	if t.Kind == goyang.Yleafref && target != "" {
		b.Missing(n, leaf, value, target, line)
	}
}

type xpred struct {
	key  string
	path []string // relative to current(): `..` steps, then names
}

type xstep struct {
	name  string // ".." or a node name without its prefix
	preds []xpred
}

// parseLeafrefPath splits a leafref path into steps, dropping module prefixes.
// Predicates other than `[key = current()/...]` are ignored.
func parseLeafrefPath(p string) (abs bool, steps []xstep) {
	p = strings.TrimSpace(p)
	abs = strings.HasPrefix(p, "/")
	depth, start := 0, 0
	var parts []string
	for i, c := range p {
		switch c {
		case '[':
			depth++
		case ']':
			depth--
		case '/':
			if depth == 0 {
				parts = append(parts, p[start:i])
				start = i + 1
			}
		}
	}
	parts = append(parts, p[start:])

	local := func(s string) string {
		s = strings.TrimSpace(s)
		if i := strings.LastIndex(s, ":"); i >= 0 {
			s = s[i+1:]
		}
		return s
	}
	for _, part := range parts {
		part = strings.TrimSpace(part)
		if part == "" {
			continue
		}
		name, rest, _ := strings.Cut(part, "[")
		st := xstep{name: local(name)}
		for rest != "" {
			var pred string
			pred, rest, _ = strings.Cut(rest, "]")
			rest = strings.TrimPrefix(strings.TrimSpace(rest), "[")
			key, expr, ok := strings.Cut(pred, "=")
			expr = strings.TrimSpace(expr)
			if !ok || !strings.HasPrefix(expr, "current()") {
				continue
			}
			xp := xpred{key: local(key)}
			for _, s := range strings.Split(strings.TrimPrefix(expr, "current()"), "/") {
				if s = local(s); s != "" {
					xp.path = append(xp.path, s)
				}
			}
			st.preds = append(st.preds, xp)
		}
		steps = append(steps, st)
	}
	return abs, steps
}

// resolve evaluates a leafref path for a leaf (or key) of holder against the block tree and
// returns the block whose key or leaf equals value. kind names what the path points at
// ("routing-policy policy"), for reporting a target that is not there.
func (b *BlockBuilder) resolve(holder *Block, path, value string) (to *Block, kind string) {
	abs, steps := parseLeafrefPath(path)
	if len(steps) < 2 || strings.Contains(path, "(") && !strings.Contains(path, "current()") {
		return nil, ""
	}
	var set []*Block
	atLeaf := !abs // a relative path starts at the leaf itself: its first `..` is the holding block
	if abs {
		set = []*Block{b.root}
	}
	var names []string
	for _, st := range steps[:len(steps)-1] {
		switch {
		case st.name == ".." && atLeaf:
			set, atLeaf = []*Block{holder}, false
		case st.name == "..":
			for i, n := range set {
				if n.parent != nil {
					set[i] = n.parent
				}
			}
		case atLeaf:
			return nil, ""
		default:
			var next []*Block
			for _, n := range set {
				for _, c := range n.Children {
					if c.Keyword == st.name && predsMatch(c, st.preds, holder) {
						next = append(next, c)
					}
				}
			}
			set = next
			names = append(names, st.name)
		}
	}
	if atLeaf || len(names) == 0 {
		return nil, ""
	}
	// Several blocks can satisfy an unscoped path (`/network-instance/protocols/bgp-vpn/bgp-instance/id`
	// matches instance 1 of every network-instance): the one closest to the holder is meant.
	last, best := steps[len(steps)-1].name, -1
	for _, n := range set {
		if n.has(last, value) {
			if shared := sharedDepth(holder, n); shared > best {
				to, best = n, shared
			}
		}
	}
	if to != nil {
		return to, ""
	}
	return nil, strings.Join(names, " ")
}

// sharedDepth counts the enclosing blocks a and b have in common.
func sharedDepth(a, b *Block) int {
	chain := func(n *Block) []*Block {
		var out []*Block
		for ; n != nil; n = n.parent {
			out = append(out, n)
		}
		slices.Reverse(out)
		return out
	}
	ca, cb := chain(a), chain(b)
	i := 0
	for i < len(ca) && i < len(cb) && ca[i] == cb[i] {
		i++
	}
	return i
}

// predsMatch checks `[key = current()/../leaf]` predicates: n's key must equal the value
// the path reaches from the referencing leaf. A predicate that cannot be evaluated passes.
func predsMatch(n *Block, preds []xpred, holder *Block) bool {
	for _, p := range preds {
		cur, i := holder, 0
		for ; i < len(p.path) && p.path[i] == ".."; i++ {
			if i > 0 && cur != nil {
				cur = cur.parent
			}
		}
		for ; cur != nil && i < len(p.path)-1; i++ {
			var next *Block
			for _, c := range cur.Children {
				if c.Keyword == p.path[i] {
					next = c
					break
				}
			}
			cur = next
		}
		if cur == nil || i >= len(p.path) {
			continue
		}
		want := ""
		if l := cur.Leaf(p.path[i]); l != nil && len(l.values) > 0 {
			want = l.values[0]
		} else if k := cur.keyNamed(p.path[i]); k != "" {
			want = k
		}
		if want != "" && !n.has(p.key, want) {
			return false
		}
	}
	return true
}

// keyValue returns the i-th key: the first is positional, later ones are written `name value`.
func (n *Block) keyValue(i int) string {
	if i == 0 {
		if len(n.keys) > 0 {
			return n.keys[0]
		}
		return ""
	}
	if 2*i < len(n.keys) {
		return n.keys[2*i]
	}
	return ""
}

func (n *Block) keyNamed(name string) string {
	if n.entry == nil || !n.entry.IsList() {
		return ""
	}
	if i := slices.Index(strings.Fields(n.entry.Key), name); i >= 0 {
		return n.keyValue(i)
	}
	return ""
}

// has reports whether the block's key or leaf `name` equals value.
func (n *Block) has(name, value string) bool {
	if k := n.keyNamed(name); k != "" && k == value {
		return true
	}
	for _, l := range n.Leaves {
		if l.Name == name && slices.Contains(l.values, value) {
			return true
		}
	}
	return false
}
