package srlinux

import (
	"strings"

	"github.com/srl-labs/srpls/core"
)

// dotted are the bindings SR Linux writes as `parent.index` instead of a leafref:
// `ethernet-1/1.0` is subinterface 0 of interface ethernet-1/1,
// `vxlan1.100` is vxlan-interface 100 of tunnel-interface vxlan1.
var dotted = [][2]string{
	{"interface", "subinterface"},
	{"tunnel-interface", "vxlan-interface"},
}

// LinkBlocks resolves dotted names, wherever they are used as a list key or leaf value.
// A name only links when its parent is defined in the document, so addresses and versions never match.
func (s *SRLinux) LinkBlocks(b *core.BlockBuilder) {
	link := func(from *core.Block, leaf, value string, line int, byKey bool) {
		i := strings.LastIndex(value, ".")
		if i <= 0 || i == len(value)-1 || strings.Trim(value[i+1:], "0123456789") != "" || b.Linked(from, leaf, value) {
			return
		}
		for _, kind := range dotted {
			parent := b.Find(kind[0], value[:i])
			if parent == nil {
				continue
			}
			if sub := parent.Child(kind[1], value[i+1:]); sub != nil {
				b.Ref(from, sub, leaf, value, line, byKey)
			} else {
				b.Missing(from, leaf, value, kind[0]+" "+kind[1], line)
			}
			return
		}
	}
	b.Walk(func(n *core.Block) {
		if n.List && n.Parent() != nil {
			link(n, n.Keyword, n.Key, n.Line, true)
		}
		for _, l := range n.Leaves {
			for _, v := range l.Values() {
				link(n, l.Name, v, l.Line, false)
			}
		}
	})
}
