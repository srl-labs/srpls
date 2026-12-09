package sros

import (
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
)

func TestValidateClassic(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	cfg := `# TiMOS-B-26.7.R1
exit all
configure
    system
        name "pe1"
        chassis-mode d
    exit
    lag 1
        lacp active administrative-key 32768
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            shutdown now
        exit
        isis 0
            level-capability level-3
        exit
        bgp
            group "rr"
                family vpn-ipv4 evpn
                neighbor 10.0.0.2
                exit
            exit
        exit
        policy-options
            community "c" members "65000:1"
        exit
    exit
    service
        customer 100 name "a" create
        exit
        sdp 10 mpls create
            far-end
        exit
        vprn 100 name "l3" customer 100 create
            bogus 1
                route-distinguisher 1:1
            exit
        exit
        epipe 1 name "e" customer 100 create
            bgp 1
                route-target export target:1:1 import target:1:1
            exit
        exit
    exit
exit all
`
	var got []string
	lines := strings.Split(cfg, "\n")
	for _, d := range s.ValidateDocument(cfg) {
		got = append(got, strings.TrimSpace(lines[d.Range.Start.Line])+" | "+strings.SplitN(d.Message, "\n", 2)[0])
	}
	want := []string{
		"chassis-mode d | Unknown classic command: chassis-mode",
		"shutdown now | Doesn't match the syntax:",
		"level-capability level-3 | Doesn't match the syntax:",
		"far-end | Doesn't match the syntax:",
		"bogus 1 | Unknown classic command: bogus",
	}
	if strings.Join(got, "\n") != strings.Join(want, "\n") {
		t.Errorf("got:\n%s\nwant:\n%s", strings.Join(got, "\n"), strings.Join(want, "\n"))
	}
	if d := s.ValidateDocument("configure {\n    bogus\n}\n"); len(d) != 0 {
		t.Errorf("MD-CLI document: %v", d)
	}
	if d := s.ValidateDocument("configure {\n    system {\n}\n"); len(d) == 0 {
		t.Error("MD-CLI document with a missing brace: no diagnostics")
	}
}

// The tree follows the config's release: the newest no newer than it, 25.7 for anything older.
func TestValidateClassicVersions(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	cfg := `configure
    system
        bluetooth
        exit
    exit
    router Base
        evpn-neighbor-synchronization
        exit
    exit
exit all
`
	for version, want := range map[string]string{
		"":         "bluetooth", // newest tree: gone in 26.7
		"26.7.R1":  "bluetooth",
		"26.10.R1": "bluetooth",
		"26.3.R1":  "", // has both
		"25.10.R2": "evpn-neighbor-synchronization",
		"25.7.R1":  "evpn-neighbor-synchronization",
		"23.10.R1": "evpn-neighbor-synchronization",
	} {
		doc := cfg
		if version != "" {
			doc = "# TiMOS-B-" + version + " both/x86_64 Nokia 7750 SR\n" + cfg
		}
		var got []string
		for _, d := range s.ValidateDocument(doc) {
			got = append(got, strings.TrimPrefix(d.Message, "Unknown classic command: "))
		}
		if strings.Join(got, ",") != want {
			t.Errorf("%q: got %v, want %s", version, got, want)
		}
	}
}
