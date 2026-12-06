package core

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/srl-labs/srpls/yang"
)

// renderBlocks prints a block tree one block per line: `kw key [state] @first-last  leaf=value ...`.
// A state followed by `?` is the model's default.
func renderBlocks(nodes []*Block, depth int, b *strings.Builder) {
	for _, n := range nodes {
		b.WriteString(strings.Repeat("  ", depth) + n.Keyword)
		if n.Key != "" {
			b.WriteString(" " + n.Key)
		}
		if n.State != "" {
			state := n.State
			if n.Implied {
				state += "?"
			}
			b.WriteString(" [" + state + "]")
		}
		fmt.Fprintf(b, " @%03d-%03d", n.Line, n.EndLine)
		for _, l := range n.Leaves {
			b.WriteString("  " + l.Name + "=" + l.Value)
		}
		b.WriteString("\n")
		renderBlocks(n.Children, depth+1, b)
	}
}

func checkBlocks(t *testing.T, got *Blocks, want string) {
	t.Helper()
	var b strings.Builder
	renderBlocks(got.Nodes, 0, &b)
	if strings.TrimSpace(b.String()) != strings.TrimSpace(want) {
		t.Errorf("got:\n%s\nwant:\n%s", b.String(), want)
	}
}

func TestBlocksBrace(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}, SkipBlockPrefixes: []string{"persistent-indices"}}
	got := d.Blocks(`# a comment
interface ethernet-1/1 {
    description "uplink { not a block }"
    admin-state enable
    subinterface 0 {
        ipv4 {
            address 10.0.0.1/31 {
            }
        }
    }
}
network-instance default {
    protocols bgp {
        export-policy [
            a
            b
        ]
        import-policy ["c" "d"]
    }
    interface ethernet-1/1.0 { }
    description "two
        lines"
}
persistent-indices {
    port 1 { }
}
lag "lag-1" { admin-state disable }`, nil)

	if got.Format != "brace" || got.Model {
		t.Errorf("format %q model %v", got.Format, got.Model)
	}
	checkBlocks(t, got, `
interface ethernet-1/1 [up] @001-010  description=uplink { not a block }  admin-state=enable
  subinterface 0 @004-009
    ipv4 @005-008
      address 10.0.0.1/31 @006-007
network-instance default @011-022  description=two…
  protocols bgp @012-018  export-policy=a b  import-policy=c d
  interface ethernet-1/1.0 @019-019
lag lag-1 [down] @026-026  admin-state=disable`)
}

// Shapes taken from srsim `admin display-config`.
func TestBlocksClassic(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}, ClassicCLI: true}
	got := d.Blocks(`configure
    port 1/1/c1/1
        description "to-p1"
        no shutdown
    exit
    service
        sdp 10 mpls create
            far-end 10.0.0.2
            shutdown
        exit
        vprn 100 name "cust-a" customer 1 create
            interface "to-ce" create
                sap lag-1:100 create
                exit
            exit
        exit
    exit
exit all`, nil)

	if got.Format != "classic" {
		t.Errorf("format %q", got.Format)
	}
	checkBlocks(t, got, `
configure @000-017
  port 1/1/c1/1 [up] @001-004  description=to-p1  no shutdown=
  service @005-016
    sdp 10 [down] @006-009  mpls=  far-end=10.0.0.2  shutdown=
    vprn 100 @010-015  name=cust-a  customer=1
      interface to-ce @011-014
        sap lag-1:100 @012-013`)
}

const miniModel = `module mini {
  namespace "urn:mini";
  prefix mini;
  container configure {
    list port {
      key "port-id";
      leaf port-id { type string; }
      leaf admin-state { type enumeration { enum enable; enum disable; } default disable; }
      leaf description { type string; }
      container ethernet {
        leaf mode { type string; }
      }
    }
    list route {
      key "prefix route-type";
      leaf prefix { type string; }
      leaf route-type { type string; }
      leaf-list tag { type string; }
    }
    container policy-options {
      list policy-statement {
        key "name";
        leaf name { type string; }
      }
    }
    list router {
      key "router-name";
      leaf router-name { type string; }
      container bgp {
        list group {
          key "group-name";
          leaf group-name { type string; }
          leaf-list export { type leafref { path "../../../../policy-options/policy-statement/name"; } }
        }
        list neighbor {
          key "ip-address";
          leaf ip-address { type string; }
          leaf group { type leafref { path "../../group/group-name"; } }
        }
      }
    }
  }
}`

func loadMini(t *testing.T) *yang.Model {
	t.Helper()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "mini.yang"), []byte(miniModel), 0o600); err != nil {
		t.Fatal(err)
	}
	ym, err := yang.Load(dir, nil, []string{"mini"})
	if err != nil {
		t.Fatal(err)
	}
	return ym
}

// With a model, flat lines split into the same blocks, list keys are told from
// keywords, and a block without admin-state takes the model's default.
func TestBlocksModel(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}}
	ym := loadMini(t)

	flat := `# flat
/configure port 1/1/c1/1 description "to p1"
/configure port 1/1/c1/1 ethernet mode network
/configure port 1/1/c2/1 admin-state enable
/configure route 10.0.0.0/8 route-type unicast tag [a b]
/configure port 1/1/c1/1 admin-state enable`
	want := `
configure @001-005
  port 1/1/c1/1 [up] @001-005  description=to p1  admin-state=enable
    ethernet @002-002  mode=network
  port 1/1/c2/1 [up] @003-003  admin-state=enable
  route 10.0.0.0/8 route-type unicast @004-004  tag=a b`
	got := d.Blocks(flat, ym)
	if got.Format != "flat" || !got.Model {
		t.Errorf("format %q model %v", got.Format, got.Model)
	}
	checkBlocks(t, got, want)

	if got := d.Blocks(flat, nil); len(got.Nodes) != 0 {
		t.Errorf("flat without a model: got %d nodes, want none", len(got.Nodes))
	}

	// The same in braces, one header opening two blocks, and without the `configure` wrapper.
	checkBlocks(t, d.Blocks(`port 1/1/c1/1 ethernet {
    mode network
}
port 1/1/c2/1 { }`, ym), `
configure @000-003
  port 1/1/c1/1 [down?] @000-002
    ethernet @000-002  mode=network
  port 1/1/c2/1 [down?] @003-003`)
}

// renderRefs prints every reference as `from --leaf=value--> to`, and what points nowhere as `--> ?target`.
func renderRefs(b *Blocks) string {
	paths := map[int]string{}
	var walk func(nodes []*Block, prefix string)
	walk = func(nodes []*Block, prefix string) {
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

// Leafrefs become references: an absolute-style path up to the policies, and a relative one that
// must stay inside its own router although both routers have a group of that name.
func TestBlocksLeafrefs(t *testing.T) {
	d := &DefaultLanguage{CommentPrefixes: []string{"#"}}
	got := renderRefs(d.Blocks(`configure {
    policy-options {
        policy-statement "export-a" {
        }
    }
    router "Base" {
        bgp {
            group "ibgp" {
                export ["export-a" "nope"]
            }
            neighbor "10.0.0.2" {
                group "ibgp"
            }
        }
    }
    router "management" {
        bgp {
            group "ibgp" {
            }
            neighbor "192.0.2.2" {
                group "ibgp"
            }
            neighbor "192.0.2.3" {
                group "ebgp"
            }
        }
    }
}`, loadMini(t)))
	want := `/configure/router[Base]/bgp/group[ibgp] --export=export-a--> /configure/policy-options/policy-statement[export-a]
/configure/router[Base]/bgp/neighbor[10.0.0.2] --group=ibgp--> /configure/router[Base]/bgp/group[ibgp]
/configure/router[management]/bgp/neighbor[192.0.2.2] --group=ibgp--> /configure/router[management]/bgp/group[ibgp]
/configure/router[Base]/bgp/group[ibgp] --export=nope--> ?policy-options policy-statement
/configure/router[management]/bgp/neighbor[192.0.2.3] --group=ebgp--> ?group
`
	if got != want {
		t.Errorf("got:\n%s\nwant:\n%s", got, want)
	}
}
