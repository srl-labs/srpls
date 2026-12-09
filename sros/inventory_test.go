package sros

import (
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
)

func render(nodes []*core.InventoryNode, depth int, b *strings.Builder) {
	for _, n := range nodes {
		b.WriteString(strings.Repeat("  ", depth) + n.Label)
		if n.State != "" {
			b.WriteString(" [" + n.State + "]")
		}
		if n.Detail != "" {
			b.WriteString(" (" + n.Detail + ")")
		}
		b.WriteString("\n")
		render(n.Children, depth+1, b)
	}
}

// Shapes taken from srsim 26.7 `admin display-config`, `admin show configuration` and `info flat`.
func TestInventory(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)

	classic := `configure
    card 1
        card-type iom-1
        mda 1
            mda-type me6-100gb-qsfp28
        exit
    exit
    port 1/1/c1
        connector
            breakout c1-100g
        exit
        no shutdown
    exit
    port 1/1/c1/1
        description "to-p1"
        no shutdown
    exit
    port 1/x1/1/c2/1
        shutdown
    exit
    port A/1
        shutdown
    exit
    lag 1
        port 1/1/c1/1
        no shutdown
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            port 1/1/c1/1
        exit
        isis 0
            interface "to-p1"
            exit
        exit
    exit
    service
        customer 100 name "cust-a" create
        exit
        sdp 10 mpls create
            far-end 10.0.0.2
            no shutdown
        exit
        vprn 100 name "cust-a-l3" customer 100 create
            interface "to-ce" create
                sap lag-1:100 create
                exit
            exit
        exit
    exit
exit all`

	brace := `configure {
    card 1 {
        card-type iom-1
        mda 1 {
            mda-type me6-100gb-qsfp28
        }
    }
    lag "lag-1" {
        admin-state enable
        port 1/1/c1/1 {
        }
    }
    port 1/1/c1 {
        admin-state enable
        connector {
            breakout c1-100g
        }
    }
    port 1/1/c1/1 {
        admin-state enable
        description "to-p1"
    }
    port 1/x1/1/c2/1 {
    }
    port A/1 {
    }
    router "Base" {
        interface "to-p1" {
            port 1/1/c1/1
            ipv4 {
                primary {
                    address 10.1.1.0
                    prefix-length 31
                }
            }
        }
        isis 0 {
            interface "to-p1" {
            }
        }
    }
    service {
        customer "cust-a" {
            customer-id 100
        }
        sdp 10 {
            admin-state enable
            delivery-type mpls
            far-end {
                ip-address 10.0.0.2
            }
        }
        vprn "cust-a-l3" {
            service-id 100
            customer "cust-a"
            interface "to-ce" {
                sap lag-1:100 {
                }
            }
        }
    }
}`

	flat := `/configure card 1 card-type iom-1
/configure card 1 mda 1 mda-type me6-100gb-qsfp28
/configure { lag "lag-1" port 1/1/c1/1 }
/configure lag "lag-1" admin-state enable
/configure port 1/1/c1 admin-state enable
/configure port 1/1/c1 connector breakout c1-100g
/configure port 1/1/c1/1 admin-state enable
/configure port 1/1/c1/1 description "to-p1"
/configure { port 1/x1/1/c2/1 }
/configure { port A/1 }
/configure router "Base" interface "to-p1" port 1/1/c1/1
/configure router "Base" interface "to-p1" ipv4 primary address 10.1.1.0
/configure router "Base" interface "to-p1" ipv4 primary prefix-length 31
/configure router "Base" isis 0 interface "to-p1"
/configure service sdp 10 admin-state enable
/configure service sdp 10 delivery-type mpls
/configure service sdp 10 far-end ip-address 10.0.0.2
/configure service vprn "cust-a-l3" service-id 100
/configure service vprn "cust-a-l3" customer "cust-a"
/configure { service vprn "cust-a-l3" interface "to-ce" sap lag-1:100 }`

	want := `Hardware
  Card 1: iom-1 [up]
    MDA 1: me6-100gb-qsfp28 [up]
      1/1/c1 [up] (c1-100g)
        1/1/c1/1 [up] (to-p1)
    XIOM x1
      MDA 1
        1/x1/1/c2/1 [down]
  A/1 [down]
LAGs
  LAG 1 [up]
    1/1/c1/1 [up] (to-p1)
Routing Instances
  Base
    Interfaces
      to-p1 [up]
        1/1/c1/1 [up] (to-p1)
Services
  VPRN
    100: cust-a-l3 [down]
      Interfaces
        to-ce [up]
          SAP lag-1:100 [up]
  SDPs
    10 (MPLS) [up]
`
	for name, cfg := range map[string]string{"classic": classic, "brace": brace, "flat": flat} {
		var b strings.Builder
		inv := s.Inventory(cfg)
		render(inv, 0, &b)
		if b.String() != want {
			t.Errorf("%s:\n%s\nwant:\n%s", name, b.String(), want)
		}
		if bo := inv[0].Children[0].Children[0].Children[0].Attrs["breakout"]; bo != "c1-100g" {
			t.Errorf("%s: connector breakout = %q", name, bo)
		}
		port := inv[0].Children[0].Children[0].Children[0].Children[0] // Hardware › Card 1 › MDA 1 › 1/1/c1 › 1/1/c1/1
		member := inv[1].Children[0].Children[0]                       // LAGs › LAG 1 › 1/1/c1/1
		if member.Line != port.Line {
			t.Errorf("%s: LAG member line = %d, want port line %d", name, member.Line, port.Line)
		}
	}
}

// SRv6 locators, service flavours, R-VPLS bindings and mirrors, shaped like srsim 26.7
// `admin display-config` and `admin show configuration [flat]` (flat has no leading slash).
func TestInventoryServices(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)

	classic := `configure
    router Base
        segment-routing
            segment-routing-v6
                locator "L1"
                    prefix
                        ip-prefix 2001:db8:aaaa:1::/64
                    exit
                    no shutdown
                exit
                micro-segment
                    block "B1"
                        prefix
                            ip-prefix fc00::/32
                        exit
                        no shutdown
                    exit
                exit
                micro-segment-locator "uL1"
                    block "B1"
                    no shutdown
                exit
            exit
        exit
    exit
    service
        vpls 150 name "rvpls" customer 1 create
            allow-ip-int-bind
            exit
            no shutdown
        exit
        vpls 300 name "bv" customer 1 b-vpls create
            sap 1/1/c2/1:300 create
            exit
            no shutdown
        exit
        vpls 200 name "evpn" customer 1 create
            bgp-evpn
                evi 200
                mpls bgp 1
                    no shutdown
                exit
            exit
            no shutdown
        exit
        vprn 100 name "l3" customer 1 create
            interface "irb" create
                vpls "rvpls"
                exit
            exit
            interface "irb2" create
                vpls "rvpls"
                exit
            exit
            bgp-ipvpn
                segment-routing-v6 bgp 1
                    no shutdown
                exit
            exit
            no shutdown
        exit
        vprn 102 name "m" customer 1 create
            bgp-ipvpn
                mpls
                    no shutdown
                exit
            exit
            shutdown
        exit
    exit
    mirror
        mirror-dest 700 name "m" create
            no shutdown
        exit
    exit
exit all`

	brace := `configure {
    mirror {
        mirror-dest "m" {
            admin-state enable
            service-id 700
        }
    }
    router "Base" {
        segment-routing {
            segment-routing-v6 {
                locator "L1" {
                    admin-state enable
                    prefix {
                        ip-prefix 2001:db8:aaaa:1::/64
                    }
                }
                micro-segment {
                    block "B1" {
                        admin-state enable
                        prefix {
                            ip-prefix fc00::/32
                        }
                    }
                }
                micro-segment-locator "uL1" {
                    admin-state enable
                    block "B1"
                }
            }
        }
    }
    service {
        vpls "rvpls" {
            admin-state enable
            service-id 150
            routed-vpls {
            }
        }
        vpls "bv" {
            admin-state enable
            service-id 300
            pbb-type b-vpls
            sap 1/1/c2/1:300 {
            }
        }
        vpls "evpn" {
            admin-state enable
            service-id 200
            bgp-evpn {
                evi 200
                mpls 1 {
                    admin-state enable
                }
            }
        }
        vprn "l3" {
            admin-state enable
            service-id 100
            bgp-ipvpn {
                segment-routing-v6 1 {
                    admin-state enable
                }
            }
            interface "irb" {
                vpls "rvpls" {
                }
            }
            interface "irb2" {
                vpls "rvpls" {
                }
            }
        }
        vprn "m" {
            admin-state disable
            service-id 102
            bgp-ipvpn {
                mpls {
                    admin-state enable
                }
            }
        }
    }
}`

	flat := `    configure mirror mirror-dest "m" admin-state enable
    configure mirror mirror-dest "m" service-id 700
    configure router "Base" segment-routing segment-routing-v6 locator "L1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 locator "L1" prefix ip-prefix 2001:db8:aaaa:1::/64
    configure router "Base" segment-routing segment-routing-v6 micro-segment block "B1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 micro-segment block "B1" prefix ip-prefix fc00::/32
    configure router "Base" segment-routing segment-routing-v6 micro-segment-locator "uL1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 micro-segment-locator "uL1" block "B1"
    configure service vpls "rvpls" admin-state enable
    configure service vpls "rvpls" service-id 150
    configure { service vpls "rvpls" routed-vpls }
    configure service vpls "bv" admin-state enable
    configure service vpls "bv" service-id 300
    configure service vpls "bv" pbb-type b-vpls
    configure { service vpls "bv" sap 1/1/c2/1:300 }
    configure service vpls "evpn" admin-state enable
    configure service vpls "evpn" service-id 200
    configure service vpls "evpn" bgp-evpn evi 200
    configure service vpls "evpn" bgp-evpn mpls 1 admin-state enable
    configure service vprn "l3" admin-state enable
    configure service vprn "l3" service-id 100
    configure service vprn "l3" bgp-ipvpn segment-routing-v6 1 admin-state enable
    configure { service vprn "l3" interface "irb" vpls "rvpls" }
    configure { service vprn "l3" interface "irb2" vpls "rvpls" }
    configure service vprn "m" admin-state disable
    configure service vprn "m" service-id 102
    configure service vprn "m" bgp-ipvpn mpls admin-state enable`

	want := `Routing Instances
  Base
SRv6
  Locators
    L1: 2001:db8:aaaa:1::/64 [up]
  uSID Blocks
    B1: fc00::/32 [up]
  uSID Locators
    uL1 [up]
Services
  VPRN
    100: l3 [up] (IPVPN-SRv6)
      Interfaces
        irb [up]
          VPLS 150: rvpls [up] (R-VPLS)
        irb2 [up]
          VPLS 150: rvpls [up] (R-VPLS)
    102: m [down] (IPVPN-MPLS)
  VPLS
    150: rvpls [up] (R-VPLS)
    300: bv [up] (B-VPLS)
      SAPs
        1/1/c2/1:300 [up]
    200: evpn [up] (EVPN-MPLS)
  Mirror
    700: m [up]
`
	for name, cfg := range map[string]string{"classic": classic, "brace": brace, "flat": flat} {
		var b strings.Builder
		inv := s.Inventory(cfg)
		render(inv, 0, &b)
		if got := b.String(); got != want {
			t.Errorf("%s:\n%s\nwant:\n%s", name, got, want)
		}
		vprn := inv[2].Children[0].Children[0]          // Services › VPRN › 100: l3
		vpls := inv[2].Children[1].Children[0]          // Services › VPLS › 150: rvpls
		for _, irb := range vprn.Children[0].Children { // Interfaces › irb, irb2
			if l := irb.Children[0].Line; l != vpls.Line {
				t.Errorf("%s: %s binding line = %d, want VPLS line %d", name, irb.Label, l, vpls.Line)
			}
		}
	}
}

// BNG: subscriber and group interfaces nest under the VPRN, SAPs under the group interface.
func TestInventoryBNG(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	md := `configure {
    service {
        vprn "bng" {
            admin-state enable
            service-id 100
            subscriber-interface "sub-1" {
                ipv4 {
                    address 100.64.0.1 {
                        prefix-length 22
                    }
                }
                group-interface "grp-1" {
                    sap 1/1/c1/1:100.10 {
                    }
                }
            }
        }
    }
}
`
	classic := `configure
    service
        vprn 100 name "bng" customer 1 create
            subscriber-interface "sub-1" create
                address 100.64.0.1/22
                group-interface "grp-1" create
                    sap 1/1/c1/1:100.10 create
                    exit
                exit
            exit
            no shutdown
        exit
    exit
exit all
`
	want := `Services
  VPRN
    100: bng [up]
      Subscriber Interfaces
        sub-1 [up]
          Group Interface grp-1 [up]
            SAP 1/1/c1/1:100.10 [up]
`
	for name, cfg := range map[string]string{"md": md, "classic": classic} {
		var b strings.Builder
		render(s.Inventory(cfg), 0, &b)
		if b.String() != want {
			t.Errorf("%s:\n%s\nwant:\n%s", name, b.String(), want)
		}
	}
}
