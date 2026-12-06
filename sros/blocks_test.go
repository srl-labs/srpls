package sros

import (
	"fmt"
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
)

func checkRefs(t *testing.T, content, want string) {
	t.Helper()
	s := core.GetLanguage("sros").(*SROS)
	got := renderRefs(s.Blocks(content, nil))
	if strings.TrimSpace(got) != strings.TrimSpace(want) {
		t.Errorf("got:\n%s\nwant:\n%s", got, want)
	}
}

// What SR OS writes as plain ids, without a model to say they are references.
func TestLinkBlocks(t *testing.T) {
	checkRefs(t, `configure {
    card 1 {
        mda 1 {
        }
    }
    lag "lag-1" {
        port 1/1/c1/1 {
        }
    }
    policy-options {
        prefix-list "loopbacks" {
        }
        policy-statement "export-a" {
            entry 10 {
                from {
                    prefix-list ["loopbacks"]
                }
            }
        }
    }
    port 1/1/c1 {
    }
    port 1/1/c1/1 {
    }
    router "Base" {
        interface "to-p1" {
            port 1/1/c1/1:10
        }
        bgp {
            group "ibgp" {
                export {
                    policy ["export-a"]
                }
            }
        }
        isis 0 {
            interface "to-p1" {
            }
        }
    }
    service {
        sdp 12 {
        }
        epipe "p2p" {
            spoke-sdp 12:200 {
            }
            spoke-sdp 99:200 {
            }
            sap lag-1:200 {
            }
            sap 1/1/c9/1:200 {
            }
        }
    }
}`, `
/configure/lag[lag-1]/port[1/1/c1/1] --port=1/1/c1/1--> /configure/port[1/1/c1/1]
/configure/policy-options/policy-statement[export-a]/entry[10]/from --prefix-list=loopbacks--> /configure/policy-options/prefix-list[loopbacks]
/configure/port[1/1/c1] --mda=1--> /configure/card[1]/mda[1]
/configure/port[1/1/c1/1] --connector=1/1/c1--> /configure/port[1/1/c1]
/configure/router[Base]/interface[to-p1] --port=1/1/c1/1:10--> /configure/port[1/1/c1/1]
/configure/router[Base]/bgp/group[ibgp]/export --policy=export-a--> /configure/policy-options/policy-statement[export-a]
/configure/router[Base]/isis[0]/interface[to-p1] --interface=to-p1--> /configure/router[Base]/interface[to-p1]
/configure/service/epipe[p2p]/spoke-sdp[12:200] --spoke-sdp=12:200--> /configure/service/sdp[12]
/configure/service/epipe[p2p]/sap[lag-1:200] --sap=lag-1:200--> /configure/lag[lag-1]
/configure/service/epipe[p2p]/spoke-sdp[99:200] --spoke-sdp=99--> ?service sdp
/configure/service/epipe[p2p]/sap[1/1/c9/1:200] --sap=1/1/c9/1--> ?port`)

	// Classic: `lag 1` is what a SAP calls lag-1, policies live under the router, services are bound by name.
	checkRefs(t, `configure
    port 1/1/1
    exit
    lag 1
        port 1/1/1
    exit
    router Base
        policy-options
            policy-statement "export-a"
            exit
        exit
        bgp
            group "ibgp"
                export "export-a"
            exit
        exit
    exit
    service
        vpls 20 name "l2" customer 1 create
            sap lag-1:20 create
            exit
        exit
        vprn 100 name "l3" customer 1 create
            interface "irb" create
                vpls "l2"
                exit
            exit
        exit
    exit
exit all`, `
/configure/lag[1] --port=1/1/1--> /configure/port[1/1/1]
/configure/router[Base]/bgp/group[ibgp] --export=export-a--> /configure/router[Base]/policy-options/policy-statement[export-a]
/configure/service/vpls[20]/sap[lag-1:20] --sap=lag-1:20--> /configure/lag[1]
/configure/service/vprn[100]/interface[irb]/vpls[l2] --vpls=l2--> /configure/service/vpls[20]`)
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
