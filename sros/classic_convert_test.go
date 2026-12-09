package sros

import (
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
	"github.com/srl-labs/srpls/yang"

	goyang "github.com/openconfig/goyang/pkg/yang"
	protocol "github.com/tliron/glsp/protocol_3_16"
)

// The expected MD is what a mixed-mode srsim 26.7 shows for the same classic config
// (plus admin-states that are the default).
func TestConvertClassic(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	got, failed := s.ConvertClassic(`# TiMOS-B-26.7.R1 both/x86_64 Nokia 7750 SR
exit all
configure
    log
        log-id 10 name "10"
            shutdown
        exit
        log-id 10 name "10"
            from main security
            no shutdown
        exit
    exit
    filter
        ip-filter 10 name "edge" create
            default-action forward
        exit
    exit
    lag 1
        port 1/1/c1/1
        lacp active administrative-key 32768
    exit
    port 1/1/c2
        ethernet
        exit
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            ingress
                filter ip 10
            exit
            no local-proxy-arp
            no description
        exit
        policy-options
            begin
            community "c" members "65000:1" "65000:2"
            commit
        exit
        bgp
            group "rr"
                family vpn-ipv4 evpn
                export "a" "b"
                neighbor 10.0.0.2
                    peer-as 65001
                exit
            exit
        exit
    exit
    service
        customer 100 name "cust-a" create
        exit
        vprn 101 customer 1 create
        exit
        vprn 100 name "l3" customer 100 create
            route-distinguisher 65000:100
            bgp
                ebgp-default-reject-policy import
                group "ce"
                exit
            exit
            no shutdown
        exit
    exit
exit all
`)
	want := `# TiMOS-B-26.7.R1 both/x86_64 Nokia 7750 SR

# 1 classic statements not converted:
# configure router Base interface "to-p1" no description
/configure log log-id "10" source main true
/configure log log-id "10" source security true
/configure log log-id "10" admin-state enable
/configure filter ip-filter "edge" filter-id 10
/configure filter ip-filter "edge" default-action accept
/configure lag "lag-1" port 1/1/c1/1
/configure lag "lag-1" lacp mode active
/configure lag "lag-1" lacp administrative-key 32768
/configure port 1/1/c2
/configure router "Base" interface "to-p1" ipv4 primary address 10.1.1.0
/configure router "Base" interface "to-p1" ipv4 primary prefix-length 31
/configure router "Base" interface "to-p1" ingress filter ip "edge"
/configure router "Base" interface "to-p1" local-proxy-arp false
/configure policy-options community "c" member "65000:1"
/configure policy-options community "c" member "65000:2"
/configure router "Base" bgp ebgp-default-reject-policy import false
/configure router "Base" bgp ebgp-default-reject-policy export false
/configure router "Base" bgp group "rr" family vpn-ipv4 true
/configure router "Base" bgp group "rr" family evpn true
/configure router "Base" bgp group "rr" export policy ["a" "b"]
/configure router "Base" bgp neighbor "10.0.0.2" group "rr"
/configure router "Base" bgp neighbor "10.0.0.2" peer-as 65001
/configure service customer "cust-a" customer-id 100
/configure service vprn "101" service-id 101
/configure service vprn "101" customer "1"
/configure service vprn "l3" service-id 100
/configure service vprn "l3" customer "cust-a"
/configure service vprn "l3" bgp-ipvpn mpls route-distinguisher "65000:100"
/configure service vprn "l3" bgp-ipvpn mpls admin-state enable
/configure service vprn "l3" bgp ebgp-default-reject-policy export false
/configure service vprn "l3" bgp group "ce"
/configure service vprn "l3" admin-state enable
`
	if got != want || failed != 1 {
		t.Errorf("failed %d, got:\n%s\nwant:\n%s", failed, got, want)
	}
	if f := s.DetectFormat(got); f != core.FormatFlat {
		t.Errorf("result detected as format %d, want flat", f)
	}
}

// Rules written from the crawl: units, blocks with other arguments than the crawl's, header options.
func TestConvertClassicCrawled(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	got, _ := s.ConvertClassic(`configure
    qos
        sap-egress 8 name "out" create
            queue 2 expedite create
                port-parent level 8 weight 10 cir-level 7
            exit
        exit
    exit
    lag 40
        port 1/1/c3/1 1/1/c4/1 priority 100 sub-group 2
    exit
    router Base
        static-route-entry 10.0.0.0/8
            next-hop "to-p1"
                no shutdown
            exit
        exit
        dhcp
            local-dhcp-server "d" create
                pool "p" create
                    max-lease-time hrs 1 min 30
                exit
            exit
        exit
        ldp
            interface-parameters
                interface "to-p1" dual-stack
                    ipv4
                        hello 15 3
                    exit
                exit
            exit
        exit
    exit
    service
        vpls 5 name "l2" customer 1 create
            spoke-sdp 60:5 vc-type vlan create
                vlan-vc-tag 7
            exit
        exit
    exit
`)
	for _, want := range []string{
		`/configure qos sap-egress "out" queue 2 port-parent weight 10`,
		`/configure qos sap-egress "out" queue 2 port-parent cir-level 7`,
		`/configure lag "lag-40" port 1/1/c3/1 priority 100`,
		`/configure lag "lag-40" port 1/1/c4/1 sub-group 2`,
		`/configure router "Base" static-routes route 10.0.0.0/8 route-type unicast interface "to-p1" admin-state enable`,
		`/configure router "Base" dhcp-server dhcpv4 "d" pool "p" max-lease-time 5400`,
		`/configure router "Base" ldp interface-parameters interface "to-p1" ipv4 hello timeout 15`,
		`/configure service vpls "l2" spoke-sdp 60:5 vc-type vlan`,
		`/configure service vpls "l2" spoke-sdp 60:5 vlan-vc-tag 7`,
	} {
		if !strings.Contains(got, want+"\n") {
			t.Errorf("no %s in\n%s", want, got)
		}
	}
}

// What MD shows for the same classic config differs by release; as routers of each show it.
func TestConvertClassicReleases(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	for version, want := range map[string][]string{
		"25.7.R1": {
			`/configure filter ip-filter "f" entry 10 match dst-port port-list "web"`,
			`/configure ipsec ike-policy 1 ike-version-2`,
			`/configure ipsec ike-policy 1 pfs dh-group group-14`,
		},
		"26.7.R1": {
			`/configure filter ip-filter "f" entry 10 match dst-port port-list ["web"]`,
			`/configure ipsec ike-policy 1 pfs`,
		},
	} {
		got, _ := s.ConvertClassic("# version=" + version + `
configure
    filter
        ip-filter 1 name "f" create
            entry 10 create
                match protocol tcp
                    dst-port port-list "web"
                exit
            exit
        exit
    exit
    ipsec
        ike-policy 1 create
            ike-version 2
            auth-method psk
            pfs dh-group 14
        exit
    exit
`)
		for _, w := range want {
			if !strings.Contains(got, w+"\n") {
				t.Errorf("%s: no %s in\n%s", version, w, got)
			}
		}
		if strings.Contains(got, "ike-version-1") {
			t.Errorf("%s: IKEv2 became IKEv1:\n%s", version, got)
		}
	}
}

func TestClassicToMDCommand(t *testing.T) {
	registry := core.Registry
	defer func() { core.Registry = registry }()
	run := func(content string) (any, error) {
		return core.WorkspaceExecuteCommand(nil, &protocol.ExecuteCommandParams{
			Command:   CommandClassicToMD,
			Arguments: []any{content},
		})
	}
	const classic = "configure\n    system\n        name \"r1\"\n    exit\nexit all\n"

	t.Setenv("HOME", t.TempDir()) // no models: left flat
	got, err := run(classic)
	want := classicConversion{
		Content: "/configure system name \"r1\"\n",
		Flat:    true,
	}
	if err != nil || got != want {
		t.Errorf("got %#v, %v, want %#v", got, err, want)
	}
	core.SetYangModel("sros", "", &yang.Model{Root: map[string]*goyang.Entry{
		"configure": {
			Kind: goyang.DirectoryEntry,
			Dir: map[string]*goyang.Entry{
				"system": {
					Kind: goyang.DirectoryEntry,
					Dir:  map[string]*goyang.Entry{"name": {}},
				},
			},
		},
	}})
	defer delete(core.YangModels, "sros")
	got, err = run(classic)
	want = classicConversion{Content: "configure {\n    system {\n        name \"r1\"\n    }\n}\n"}
	if err != nil || got != want {
		t.Errorf("got %#v, %v, want %#v", got, err, want)
	}
	if _, err := run("/configure system name \"r1\"\n"); err == nil {
		t.Error("MD-CLI was converted")
	}
	core.Registry = []core.Language{&core.DefaultLanguage{LangName: "srlinux"}}
	if _, err := run(classic); err == nil {
		t.Error("converted without SR OS")
	}
}

// A removed line must not hide the entry it went through: the entry stays.
func TestMDLinesDroppedKeepsEntry(t *testing.T) {
	m := &mdLines{entry: map[string]bool{}, dropped: map[string]bool{}}
	m.add(`/configure router "Base" interface "x"`, true)
	m.add(`/configure router "Base" interface "x" admin-state disable`, false)
	m.add(`/configure router "Base" interface "x" admin-state enable`, false) // drops disable
	m.remove(`/configure router "Base" interface "x" admin-state enable`)
	got := m.result()
	if len(got) != 1 || got[0] != `/configure router "Base" interface "x"` {
		t.Errorf("got %q", got)
	}
}

func TestMDValues(t *testing.T) {
	for in, want := range map[string]string{
		`/configure system security user "a" password "AbC1" hash2`:                     `/configure system security user "a" password "AbC1 hash2"`,
		`/configure x authentication-key AbC1 hash`:                                     `/configure x authentication-key "AbC1 hash"`,
		`/configure x mac 00-11-22-aa-bb-cc`:                                            `/configure x mac 00:11:22:aa:bb:cc`,
		`/configure x description "uplink 00-11-22-33-44-55 to core"`:                   `/configure x description "uplink 00-11-22-33-44-55 to core"`,
		`/configure x description "VLAN100 hash2 table"`:                                `/configure x description "VLAN100 hash2 table"`,
		`/configure x description "say \"hi\" 00-11-22-33-44-55" mac 00-11-22-33-44-55`: `/configure x description "say \"hi\" 00-11-22-33-44-55" mac 00:11:22:33:44:55`,
	} {
		if got := mdValues(in); got != want {
			t.Errorf("%s:\n got %s\nwant %s", in, got, want)
		}
	}
}
