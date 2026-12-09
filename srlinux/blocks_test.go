package srlinux

import (
	"fmt"
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
)

// Dotted names resolve to the subinterface or VXLAN interface they stand for, and only to those.
func TestLinkBlocks(t *testing.T) {
	s := core.GetLanguage("srlinux").(*SRLinux)
	got := renderRefs(s.Blocks(`interface ethernet-1/1 {
    subinterface 0 {
        ipv4 {
            address 10.0.0.1/31 {
            }
        }
    }
}
tunnel-interface vxlan1 {
    vxlan-interface 100 {
    }
}
network-instance default {
    interface ethernet-1/1.0 {
    }
    interface ethernet-1/1.7 {
    }
    interface ethernet-1/9.0 {
    }
    vxlan-interface vxlan1.100 {
    }
    protocols {
        bgp {
            router-id 10.0.0.1
        }
    }
}`, nil))
	want := `/network-instance[default]/interface[ethernet-1/1.0] --interface=ethernet-1/1.0--> /interface[ethernet-1/1]/subinterface[0]
/network-instance[default]/vxlan-interface[vxlan1.100] --vxlan-interface=vxlan1.100--> /tunnel-interface[vxlan1]/vxlan-interface[100]
/network-instance[default]/interface[ethernet-1/1.7] --interface=ethernet-1/1.7--> ?interface subinterface
`
	if strings.TrimSpace(got) != strings.TrimSpace(want) {
		t.Errorf("got:\n%s\nwant:\n%s", got, want)
	}
}

// renderRefs prints every reference as `from --leaf=value--> to`, and what points nowhere as `--> ?target`.
func renderRefs(b *core.Blocks) string {
	paths := map[int]string{}
	var walk func(nodes []*core.Block, prefix string)
	walk = func(nodes []*core.Block, prefix string) {
		for _, n := range nodes {
			p := prefix + "/" + n.Keyword
			if n.Key != "" {
				p += "[" + n.Key + "]"
			}
			paths[n.ID] = p
			walk(n.Children, p)
		}
	}
	walk(b.Nodes, "")
	var out strings.Builder
	for _, r := range b.Refs {
		fmt.Fprintf(&out, "%s --%s=%s--> %s\n", paths[r.From], r.Leaf, r.Value, paths[r.To])
	}
	for _, m := range b.Missing {
		fmt.Fprintf(&out, "%s --%s=%s--> ?%s\n", paths[m.From], m.Leaf, m.Value, m.Target)
	}
	return out.String()
}
