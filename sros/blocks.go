package sros

import (
	"strings"

	"github.com/srl-labs/srpls/core"
)

// policyLeaves hold route policy names in MD-CLI (`import { policy ["a"] }`) and classic (`export "a" "b"`).
var policyLeaves = map[string]bool{
	"policy": true, "import": true, "export": true, "import-policy": true, "export-policy": true,
	"vrf-import": true, "vrf-export": true,
}

// policyObjects are the policy-options lists a policy-statement entry matches on or sets, by leaf name.
var policyObjects = map[string]string{
	"prefix-list": "prefix-list",
	"community":   "community",
	"as-path":     "as-path",
}

// policyObjectLeaves name such a list inside its own container: MD-CLI `community { name "x" }`, `community { add ["x"] }`.
var policyObjectLeaves = map[string]bool{"name": true, "add": true, "remove": true, "replace": true}

// LinkBlocks adds what SR OS writes as plain ids rather than leafrefs, in MD-CLI and classic alike:
// a SAP sits on a port or LAG, a spoke-SDP uses an SDP, a protocol interface is a router interface,
// a breakout port hangs off its connector, and policies are referenced by name.
func (s *SROS) LinkBlocks(b *core.BlockBuilder) {
	top := func(n *core.Block) bool {
		p := n.Parent()
		return p == nil || (p.Keyword == "configure" && p.Parent() == nil)
	}
	// port resolves `1/1/c1/1:100`, `lag-1:100` and classic `lag 1` to the port or LAG block.
	port := func(id string) *core.Block {
		id, _, _ = strings.Cut(id, ":")
		if num, ok := strings.CutPrefix(id, "lag-"); ok {
			if n := b.Find("lag", id); n != nil {
				return n
			}
			return b.Find("lag", num)
		}
		return b.Find("port", id)
	}
	// onPort links what sits on a port, or reports the port as not configured.
	onPort := func(n *core.Block, leaf, value string, line int, byKey bool) {
		if to := port(value); to != nil {
			b.Ref(n, to, leaf, value, line, byKey)
		} else if id, _, _ := strings.Cut(value, ":"); id != "" {
			kind := "port"
			if strings.HasPrefix(id, "lag-") {
				kind = "lag"
			}
			b.Missing(n, leaf, id, kind, line)
		}
	}
	// policy-options is top-level in MD-CLI and under `router` in classic.
	policyOptions := func(kind, name string) *core.Block {
		if n := b.Find("policy-options", "", kind, name); n != nil {
			return n
		}
		return b.Find("router", "Base", "policy-options", "", kind, name)
	}
	// service finds a service by its key, or by name where classic keys it by id.
	service := func(kind, id string) *core.Block {
		svc := b.Find("service", "")
		if svc == nil {
			return nil
		}
		if n := svc.Child(kind, id); n != nil {
			return n
		}
		for _, c := range svc.Children {
			if l := c.Leaf("name"); c.Keyword == kind && l != nil && l.Value == id {
				return c
			}
		}
		return nil
	}

	b.Walk(func(n *core.Block) {
		p := n.Parent()
		switch {
		case n.Keyword == "port" && top(n):
			linkHardware(b, n)
		case n.Keyword == "sap" || n.Keyword == "port":
			onPort(n, n.Keyword, n.Key, n.Line, true)
		case n.Keyword == "spoke-sdp" || n.Keyword == "mesh-sdp":
			id, _, _ := strings.Cut(n.Key, ":")
			if to := b.Find("service", "", "sdp", id); to != nil {
				b.Ref(n, to, n.Keyword, n.Key, n.Line, true)
			} else {
				b.Missing(n, n.Keyword, id, "service sdp", n.Line)
			}
		case n.Keyword == "lsp" && p != nil && p.Keyword == "sdp":
			b.Ref(n, b.Find("router", "Base", "mpls", "", "lsp", n.Key), n.Keyword, n.Key, n.Line, true)
		case n.Keyword == "vpls" && p != nil && p.Keyword == "interface": // R-VPLS binding
			b.Ref(n, service("vpls", n.Key), n.Keyword, n.Key, n.Line, true)
		case n.Keyword == "interface" && p != nil:
			// `isis 0 interface "x"`, `mpls interface "x"`: the interface of the routing instance around it.
			if ri := p.Up("router", "vprn", "ies"); ri != nil && ri != p {
				b.Ref(n, ri.Child("interface", n.Key), n.Keyword, n.Key, n.Line, true)
			}
		}

		for _, l := range n.Leaves {
			for _, v := range l.Values() {
				if b.Linked(n, l.Name, v) {
					continue
				}
				switch {
				case l.Name == "port" || l.Name == "sap":
					onPort(n, l.Name, v, l.Line, false)
				case policyLeaves[l.Name]:
					b.Ref(n, policyOptions("policy-statement", v), l.Name, v, l.Line, false)
				case policyObjects[l.Name] != "":
					b.Ref(n, policyOptions(policyObjects[l.Name], v), l.Name, v, l.Line, false)
				case policyObjectLeaves[l.Name] && policyObjects[n.Keyword] != "":
					b.Ref(n, policyOptions(policyObjects[n.Keyword], v), l.Name, v, l.Line, false)
				case l.Name == "customer":
					b.Ref(n, b.Find("service", "", "customer", v), l.Name, v, l.Line, false)
				case l.Name == "lsp" && n.Keyword == "sdp":
					b.Ref(n, b.Find("router", "Base", "mpls", "", "lsp", v), l.Name, v, l.Line, false)
				}
			}
		}
	})
}

// linkHardware ties a port to what it plugs into: a breakout port (1/1/c1/1) to its connector (1/1/c1),
// any other to its MDA, XIOM or card, whichever is configured.
func linkHardware(b *core.BlockBuilder, n *core.Block) {
	parts := strings.Split(n.Key, "/")
	if len(parts) < 3 || parts[0] == "" || strings.Trim(parts[0], "0123456789") != "" {
		return // A/1, esat-1/1/1, pxc-1.a: not on a card
	}
	if len(parts) >= 4 && strings.HasPrefix(parts[len(parts)-2], "c") {
		if c := b.Find("port", strings.Join(parts[:len(parts)-1], "/")); c != nil {
			b.Ref(n, c, "connector", c.Key, n.Line, true)
			return
		}
	}
	slot := b.Find("card", parts[0])
	if slot == nil {
		return
	}
	for _, part := range parts[1:3] {
		kind := "mda"
		if strings.HasPrefix(part, "x") {
			kind = "xiom"
		}
		next := slot.Child(kind, part)
		if next == nil {
			break
		}
		slot = next
		if kind == "mda" {
			break
		}
	}
	b.Ref(n, slot, slot.Keyword, slot.Key, n.Line, true)
}
