package sros

import (
	"cmp"
	"slices"
	"strings"

	"github.com/srl-labs/srpls/core"
)

// objects are path keywords that name an inventory item; the token after each is its key.
// The value is the top-level group it lands in when not nested under another object.
// Top-level ports are re-homed under their card/MDA (see placePort).
var objects = map[string]string{
	"card":        "Hardware",
	"xiom":        "Hardware",
	"mda":         "Hardware",
	"port":        "Hardware",
	"lag":         "LAGs",
	"router":      "Routing Instances",
	"interface":   "Routing Instances",
	"vprn":        "Services",
	"vpls":        "Services",
	"epipe":       "Services",
	"ies":         "Services",
	"ipipe":       "Services",
	"sdp":         "Services",
	"mirror-dest": "Services",
	"sap":         "Services",
	"spoke-sdp":   "Services",
	"mesh-sdp":    "Services",
	// BNG: VPRN/IES › subscriber-interface › group-interface › SAPs
	"subscriber-interface": "Services",
	"group-interface":      "Services",
}

// srv6Objects are only objects under `router X segment-routing segment-routing-v6`
// (and its `micro-segment`); they always land in the SRv6 group, not under the router.
var srv6Objects = map[string]bool{
	"locator":               true,
	"micro-segment-locator": true,
	"block":                 true,
}

var groupOrder = []string{
	"Hardware",
	"LAGs",
	"Routing Instances",
	"SRv6",
	"Services",
}

// groupIcon is the Kind given to a top-level group node, so the client can give it an icon.
var groupIcon = map[string]string{
	"Routing Instances": "folder-routers",
}

var kindName = map[string]string{
	"card":                  "Card",
	"xiom":                  "XIOM",
	"mda":                   "MDA",
	"lag":                   "LAG",
	"router":                "Router",
	"interface":             "Interface",
	"vprn":                  "VPRN",
	"vpls":                  "VPLS",
	"epipe":                 "Epipe",
	"ies":                   "IES",
	"ipipe":                 "Ipipe",
	"sdp":                   "SDP",
	"sap":                   "SAP",
	"spoke-sdp":             "Spoke-SDP",
	"mesh-sdp":              "Mesh-SDP",
	"mirror-dest":           "Mirror",
	"locator":               "Locator",
	"micro-segment-locator": "uSID Locator",
	"block":                 "uSID Block",
	"subscriber-interface":  "Subscriber Interface",
	"group-interface":       "Group Interface",
}

// services are the kinds that get a flavour (EVPN-MPLS, B-VPLS, ...) and R-VPLS bindings resolve to.
var services = map[string]bool{
	"vprn":        true,
	"vpls":        true,
	"epipe":       true,
	"ies":         true,
	"ipipe":       true,
	"mirror-dest": true,
}

// flavours name a service's type from the leaf/container after it, both CLIs:
// MD `bgp-evpn mpls 1`, classic `bgp-evpn` › `mpls bgp 1`; classic `vpls 1 customer 1 b-vpls create`.
var flavours = map[string]string{
	"bgp-evpn mpls":                "EVPN-MPLS",
	"bgp-evpn vxlan":               "EVPN-VXLAN",
	"bgp-evpn segment-routing-v6":  "EVPN-SRv6",
	"bgp-ipvpn mpls":               "IPVPN-MPLS",
	"bgp-ipvpn segment-routing-v6": "IPVPN-SRv6",
	"pbb-type b-vpls":              "B-VPLS",
	"pbb-type i-vpls":              "I-VPLS",
	"b-vpls":                       "B-VPLS",
	"i-vpls":                       "I-VPLS",
	"m-vpls":                       "M-VPLS",
	"routed-vpls":                  "R-VPLS",
	"allow-ip-int-bind":            "R-VPLS",
}

// attrs are leaves directly under an object that are kept for labels and tooltips.
var attrs = map[string]bool{
	"description":   true,
	"customer":      true,
	"service-id":    true,
	"address":       true,
	"prefix-length": true,
	"far-end":       true,
	"mode":          true,
	"encap-type":    true,
	"mtu":           true,
	"breakout":      true,
	"card-type":     true,
	"mda-type":      true,
	"xiom-type":     true,
	"delivery-type": true,
	// SRv6 locators and blocks
	"ip-prefix": true,
	"algorithm": true,
	"block":     true,
}

// defaultState is the admin state when the config leaves it out (both CLIs omit defaults).
// Ports: MD-CLI defaults to disable; classic always prints (no) shutdown except on CPM ports, which are up.
var defaultState = map[string]string{
	"card":                  "up",
	"xiom":                  "up",
	"mda":                   "up",
	"port":                  "down",
	"lag":                   "down",
	"interface":             "up",
	"subscriber-interface":  "up",
	"group-interface":       "up",
	"sap":                   "up",
	"spoke-sdp":             "up",
	"mesh-sdp":              "up",
	"vprn":                  "down",
	"vpls":                  "down",
	"epipe":                 "down",
	"ies":                   "down",
	"ipipe":                 "down",
	"sdp":                   "down",
	"mirror-dest":           "down",
	"locator":               "down",
	"micro-segment-locator": "down",
	"block":                 "down",
}

type inventory struct {
	groups map[string]*core.InventoryNode
	seen   map[string]*core.InventoryNode // keyed by "\x00kw key" chain
}

// node finds or creates the item at key under parent (a group when parent is nil).
func (inv *inventory) node(key, kind, id, group string, line int, parent *core.InventoryNode) *core.InventoryNode {
	if n := inv.seen[key]; n != nil {
		return n
	}
	n := &core.InventoryNode{Kind: kind, Line: line, Attrs: map[string]string{"id": id}}
	inv.seen[key] = n
	if parent == nil {
		parent = inv.group(group)
	}
	parent.Children = append(parent.Children, n)
	return n
}

// group finds or creates a top-level group.
func (inv *inventory) group(name string) *core.InventoryNode {
	if inv.groups[name] == nil {
		inv.groups[name] = &core.InventoryNode{Label: name, Kind: groupIcon[name], Line: -1}
	}
	return inv.groups[name]
}

// Inventory walks every parsed path (brace, flat or classic) and builds a tree of
// consecutive object/key pairs. A non-object token ends the chain, so e.g.
// `router Base isis 0 interface "x"` yields only the router, not the IS-IS interface.
func (s *SROS) Inventory(content string) []*core.InventoryNode {
	inv := &inventory{groups: map[string]*core.InventoryNode{}, seen: map[string]*core.InventoryNode{}}
	var ports []*core.InventoryNode // top-level, placed under hardware at the end
	var refs []*core.InventoryNode  // ports referenced elsewhere (LAG members, interface bindings)
	var rvpls []*core.InventoryNode // VPLS bound to a VPRN/IES interface (R-VPLS)

	format := s.DetectFormat(content)
	parsed := s.ParseDocument(content)
	for line, text := range strings.Split(content, "\n") {
		var toks []string
		t := strings.TrimSpace(text)
		if (format == core.FormatFlat && strings.HasPrefix(t, "/")) ||
			(format != core.FormatClassic && strings.HasPrefix(t, "configure ") && !strings.HasSuffix(t, "{")) {
			// Raw tokens: the model-free flat parser cuts lines at the first quote.
			// `info flat` prints childless entries as `/configure { lag "x" port 1/1/c1/1 }`;
			// `admin show configuration flat` drops the leading slash.
			toks = slices.DeleteFunc(core.TokenizeLine(strings.TrimPrefix(t, "/")), func(s string) bool { return s == "{" || s == "}" })
		} else if pl, ok := parsed[line]; ok && format != core.FormatFlat {
			// Leaf values matter: classic `lag 1` / `port 1/1/c3/1`, `interface "x"` / `port 1/1/c1/1`.
			toks = slices.Concat(pl.PathTokens, core.TokenizeLine(pl.LeafValue))
		}
		i := 0
		for i < len(toks) && (toks[i] == "configure" || toks[i] == "service" || toks[i] == "mirror") {
			i++
		}

		var parent *core.InventoryNode
		key := ""
		srv6 := false
		for i+1 < len(toks) {
			if parent != nil && parent.Kind == "router" && toks[i] == "segment-routing" && toks[i+1] == "segment-routing-v6" {
				srv6, i = true, i+2
				continue
			}
			if srv6 && toks[i] == "micro-segment" {
				i++
				continue
			}
			group, ok := objects[toks[i]]
			if srv6 { // `block` is also a uSID locator leaf: an object only right under micro-segment
				group, ok = "SRv6", srv6Objects[toks[i]] && (toks[i] != "block" || toks[i-1] == "micro-segment")
			}
			if !ok {
				break
			}
			kw, id := toks[i], strings.Trim(toks[i+1], `"`)
			key += "\x00" + kw + " " + id
			i += 2

			switch {
			case kw == "vpls" && parent != nil && parent.Kind == "interface": // R-VPLS: resolved to the service below
				isNew := inv.seen[key] == nil
				parent = inv.node(key, kw, id, group, line, parent)
				if isNew {
					rvpls = append(rvpls, parent)
				}
			case kw == "port" && parent == nil:
				if inv.seen[key] == nil {
					n := &core.InventoryNode{Kind: kw, Line: line, State: defaultState[kw], Attrs: map[string]string{"id": id}}
					if format == core.FormatClassic {
						n.State = "up"
					}
					inv.seen[key] = n
					ports = append(ports, n)
				}
				parent = inv.seen[key]
			case kw == "port":
				isNew := inv.seen[key] == nil
				parent = inv.node(key, kw, id, group, line, parent)
				if isNew {
					refs = append(refs, parent)
				}
			default:
				if srv6 {
					parent = nil // SRv6 objects sit in their own group, not under the router
				}
				isNew := inv.seen[key] == nil
				parent = inv.node(key, kw, id, group, line, parent)
				if isNew {
					parent.State = defaultState[kw]
				}
			}

			// Leaves right after the object's key: classic block args
			// (`vprn 100 name "x" customer 1 create`), attrs and admin state.
			for i < len(toks) {
				t, next := toks[i], ""
				if i+1 < len(toks) {
					next = strings.Trim(toks[i+1], `"`)
				}
				if next == "ip-address" && i+2 < len(toks) { // MD `far-end ip-address 10.0.0.2`
					next = toks[i+2]
				}
				if f := cmp.Or(flavours[t+" "+next], flavours[t]); f != "" && services[parent.Kind] {
					if !slices.Contains(strings.Split(parent.Attrs["flavour"], ", "), f) {
						parent.Attrs["flavour"] = strings.TrimPrefix(parent.Attrs["flavour"]+", "+f, ", ")
					}
					i++ // classic block args go on (`b-vpls create`); others end here anyway
					continue
				}
				switch {
				case t == "create":
					i++
					continue
				case (t == "mpls" || t == "gre") && parent.Kind == "sdp": // classic `sdp 10 mpls create`
					parent.Attrs["delivery-type"] = t
					i++
					continue
				case t == "ethernet" || t == "ipv4" || t == "primary" || t == "connector" || t == "prefix": // containers holding attrs
					i++
					continue
				case t == "name" || t == "customer": // classic block args
					parent.Attrs[t] = next
					i += 2
					continue
				case attrs[t] && next != "":
					parent.Attrs[t] = next
				case t == "admin-state":
					parent.State = map[string]string{"enable": "up", "disable": "down"}[next]
				case t == "shutdown":
					parent.State = "down"
				case t == "no":
					if next == "shutdown" {
						parent.State = "up"
					}
				}
				break
			}
		}
	}

	for _, p := range ports {
		inv.placePort(p)
	}
	for _, r := range refs {
		if p := inv.seen["\x00port "+r.Attrs["id"]]; p != nil {
			r.State, r.Line = p.State, p.Line // clicking a port ref opens the port's own config
			r.Attrs = p.Attrs                 // and its tooltip shows the port's settings
		}
	}
	for _, r := range rvpls {
		// Only the services themselves (top-level, in config order), never another binding.
		for _, s := range inv.group("Services").Children {
			if s.Kind == "vpls" && (s.Attrs["id"] == r.Attrs["id"] || s.Attrs["name"] == r.Attrs["id"]) {
				r.State, r.Line, r.Attrs = s.State, s.Line, s.Attrs // classic binds by name, the service is keyed by id
				break
			}
		}
	}
	for _, n := range inv.seen {
		label(n)
	}
	for _, n := range inv.seen {
		if n.Kind == "router" || services[n.Kind] {
			folder(n, childFolders)
		}
	}
	if g := inv.groups["Services"]; g != nil {
		folder(g, serviceFolders)
	}
	if g := inv.groups["SRv6"]; g != nil {
		folder(g, srv6Folders)
	}

	var out []*core.InventoryNode
	for _, g := range groupOrder {
		if inv.groups[g] != nil {
			out = append(out, inv.groups[g])
		}
	}
	return out
}

// placePort attaches a port under its hardware, derived from the port id:
// 1/1/c1/1 → Card 1 › MDA 1 › 1/1/c1 › 1/1/c1/1, and 1/x1/1/c1/1 via XIOM x1.
// Ids that don't follow card/mda numbering (A/1, esat-1/1/1, pxc-1.a) sit at the Hardware root.
func (inv *inventory) placePort(n *core.InventoryNode) {
	parts := strings.Split(n.Attrs["id"], "/")
	var parent *core.InventoryNode
	if len(parts) >= 3 && parts[0] != "" && strings.Trim(parts[0], "0123456789") == "" {
		key := "\x00card " + parts[0]
		parent = inv.node(key, "card", parts[0], "Hardware", -1, nil)
		rest := parts[1:]
		if strings.HasPrefix(rest[0], "x") {
			key += "\x00xiom " + rest[0]
			parent = inv.node(key, "xiom", rest[0], "", -1, parent)
			rest = rest[1:]
		}
		if len(rest) > 0 {
			key += "\x00mda " + rest[0]
			parent = inv.node(key, "mda", rest[0], "", -1, parent)
			rest = rest[1:]
		}
		// Breakout port: nest under its connector port (id minus the last part).
		if len(rest) == 2 && strings.HasPrefix(rest[0], "c") {
			if c := inv.seen["\x00port "+strings.Join(parts[:len(parts)-1], "/")]; c != nil {
				parent = c
			}
		}
	}
	if parent == nil {
		parent = inv.group("Hardware")
	}
	parent.Children = append(parent.Children, n)
}

// label sets "Kind id: what-it-is", the same for MD-CLI and classic:
// Card 1: iom-1, VPRN 100: cust-a-l3, SDP 10 (MPLS), Interface system (address is tooltip-only).
// Ports show just their id. The description, if any, goes in Detail.
func label(n *core.InventoryNode) {
	a := n.Attrs
	if a["prefix-length"] != "" && !strings.Contains(a["address"], "/") {
		a["address"] += "/" + a["prefix-length"] // MD splits ipv4 primary address / prefix-length
	}
	delete(a, "prefix-length")
	n.Detail = strings.Join(slices.DeleteFunc([]string{a["description"], a["breakout"], a["flavour"]}, func(s string) bool { return s == "" }), " · ")

	id, name := a["id"], a["name"]
	if n.Kind == "port" {
		n.Label, a["title"] = id, "Port "+id
		return
	}
	if n.Kind == "lag" {
		id = strings.TrimPrefix(id, "lag-") // classic `lag 1` is MD `lag "lag-1"`
	}
	if sid := a["service-id"]; sid != "" { // MD services are keyed by name
		id, name = sid, a["id"]
		a["name"] = name
	}
	n.Label = kindName[n.Kind] + " " + id
	a["title"] = n.Label // tooltip heading, kept when folder() shortens the label
	if n.Kind == "router" {
		n.Label = id // already under "Routing Instances"
	}
	if s := cmp.Or(name, a["card-type"], a["mda-type"], a["xiom-type"], a["ip-prefix"]); s != "" && s != id {
		n.Label += ": " + s
	}
	if n.Kind == "sdp" {
		a["delivery-type"] = cmp.Or(a["delivery-type"], "gre") // the default in both CLIs
		n.Label += " (" + strings.ToUpper(a["delivery-type"]) + ")"
	}
}

type folderSpec struct {
	title string
	kinds []string
	icon  string // Kind for the folder node itself, so the client can give it an icon
}

// childFolders group a router's or service's children; serviceFolders group the Services list.
var (
	childFolders = []folderSpec{
		{"Interfaces", []string{"interface"}, ""},
		{"Subscriber Interfaces", []string{"subscriber-interface"}, ""},
		{"SAPs", []string{"sap"}, "folder-sap"},
		{"SDPs", []string{"spoke-sdp", "mesh-sdp"}, "folder-sdp"},
	}
	serviceFolders = []folderSpec{
		{"VPRN", []string{"vprn"}, "folder-l3"},
		{"VPLS", []string{"vpls"}, "folder-l2"},
		{"IES", []string{"ies"}, "folder-l3"},
		{"Epipe", []string{"epipe"}, "folder-l2"},
		{"Ipipe", []string{"ipipe"}, "folder-l2"},
		{"Mirror", []string{"mirror-dest"}, ""},
		{"SDPs", []string{"sdp"}, "folder-sdp"},
	}
	srv6Folders = []folderSpec{
		{"Locators", []string{"locator"}, ""},
		{"uSID Blocks", []string{"block"}, ""},
		{"uSID Locators", []string{"micro-segment-locator"}, ""},
	}
)

// sdpType tags SDP bindings, which share one folder: "10:200 (Spoke)".
var sdpType = map[string]string{
	"spoke-sdp": "Spoke",
	"mesh-sdp":  "Mesh",
}

// folder groups n's children by kind (VPRN 100 › SAPs › 1/1/c2/1:100),
// dropping the now-redundant kind prefix from their labels.
func folder(n *core.InventoryNode, folders []folderSpec) {
	var out []*core.InventoryNode
	grouped := map[*core.InventoryNode]bool{}
	for _, f := range folders {
		dir := &core.InventoryNode{Label: f.title, Kind: f.icon, Line: -1}
		for _, c := range n.Children {
			if slices.Contains(f.kinds, c.Kind) {
				c.Label = strings.TrimPrefix(c.Label, kindName[c.Kind]+" ")
				if t := sdpType[c.Kind]; t != "" {
					c.Label += " (" + t + ")"
				}
				dir.Children = append(dir.Children, c)
				grouped[c] = true
			}
		}
		if dir.Children != nil {
			out = append(out, dir)
		}
	}
	for _, c := range n.Children {
		if !grouped[c] {
			out = append(out, c)
		}
	}
	n.Children = out
}
