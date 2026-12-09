package sros

import (
	"slices"
	"strings"
	"testing"

	"github.com/srl-labs/srpls/core"
)

func TestStatePaths(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	if _, dir := core.NearestYangDir(s, ""); dir == "" {
		t.Skip("no SR OS models")
	}
	st, _, err := s.stateRoot("")
	if err != nil {
		t.Fatal(err)
	}
	for tokens, want := range map[*[]string]string{
		{"configure", "port", "1/1/c1/1"}:                                                                          "/state/port[port-id=1/1/c1/1]/oper-state",
		{"configure", "router", `"Base"`, "interface", `"to-r2"`}:                                                  "/state/router[router-name=Base]/interface[interface-name=to-r2]/oper-state",
		{"configure", "service", "vprn", `"bng"`, "subscriber-interface", `"sub-1"`, "group-interface", `"grp-1"`}: "/state/service/vprn[service-name=bng]/subscriber-interface[interface-name=sub-1]/group-interface[group-interface-name=grp-1]/oper-state",
		{"/configure", "service", "vprn", `"v1"`, "bgp", "neighbor", `"10.0.0.1"`}:                                 "/state/service/vprn[service-name=v1]/bgp/neighbor[ip-address=10.0.0.1]/statistics/session-state",
	} {
		got, err := statePaths(st, *tokens, nil)
		if err != nil || !slices.ContainsFunc(got, func(p statePath) bool { return p.Path == want }) {
			t.Errorf("%v: %d paths, err %v, missing %s", *tokens, len(got), err, want)
		}
	}
	flat := "/configure port 1/1/c1/1 admin-state enable\n"
	if got, err := s.handleStatePaths([]any{"file:///x.cfg", flat, float64(0)}); err != nil || !slices.Contains(got.([]statePath), statePath{"/state/port[port-id=1/1/c1/1]/oper-state", "port-oper-state"}) {
		t.Errorf("flat line: %v", err)
	}
	if _, err := statePaths(st, []string{"configure", "nope"}, nil); err == nil {
		t.Error("want an error for a path without state")
	}
}

// Lists below the object come with [key=*] and again for each entry the config has.
func TestStatePathsEntries(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	if _, dir := core.NearestYangDir(s, ""); dir == "" {
		t.Skip("no SR OS models")
	}
	cfg := `configure {
    service {
        vprn "bng" {
            subscriber-interface "sub-1" {
                group-interface "grp-1" {
                    sap 1/1/c1/1:100.10 {
                    }
                }
                group-interface "grp-2" {
                }
            }
        }
    }
}
`
	got, err := s.handleStatePaths([]any{"file:///x.cfg", cfg, float64(3)})
	if err != nil {
		t.Fatal(err)
	}
	paths := map[string]bool{}
	for _, p := range got.([]statePath) {
		paths[p.Path] = true
	}
	const sub = "/state/service/vprn[service-name=bng]/subscriber-interface[interface-name=sub-1]"
	for _, want := range []string{
		sub + "/group-interface[group-interface-name=*]/oper-state",
		sub + "/group-interface[group-interface-name=grp-1]/oper-state",
		sub + "/group-interface[group-interface-name=grp-2]/oper-state",
		sub + "/group-interface[group-interface-name=grp-1]/sap[sap-id=*]/oper-state",
		sub + "/group-interface[group-interface-name=grp-1]/sap[sap-id=1/1/c1/1:100.10]/oper-state",
	} {
		if !paths[want] {
			t.Errorf("missing %s", want)
		}
	}
	if paths[sub+"/group-interface[group-interface-name=grp-2]/sap[sap-id=1/1/c1/1:100.10]/oper-state"] {
		t.Error("grp-1's SAP shown under grp-2")
	}
}

func TestStateLeaf(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	if _, dir := core.NearestYangDir(s, ""); dir == "" {
		t.Skip("no SR OS models")
	}
	got, err := s.handleStateLeaf([]any{"file:///x.cfg", "/state/port[port-id=1/1/c1/1]/oper-state"})
	if err != nil {
		t.Fatal(err)
	}
	info := got.(leafInfo)
	if info.Type.Base != "enumeration" || !slices.Contains(info.Type.Enums, "up") || info.Description == "" {
		t.Errorf("oper-state: %+v", info)
	}
	if got, err := s.handleStateLeaf([]any{"file:///x.cfg", "/state/service/vprn[service-name=x]/bgp"}); err != nil || got.(leafInfo).Description == "" || got.(leafInfo).Type != nil {
		t.Errorf("bgp container: %+v %v", got, err)
	}
	if _, err := s.handleStateLeaf([]any{"file:///x.cfg", "/state/port[port-id=1/1/c1/1]/nope"}); err == nil {
		t.Error("want an error for an unknown leaf")
	}
}

// Compound keys come as `v1 k2 v2 ...`, and some lists name their first key too.
func TestStatePathsCompoundKey(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	if _, dir := core.NearestYangDir(s, ""); dir == "" {
		t.Skip("no SR OS models")
	}
	st, _, err := s.stateRoot("")
	if err != nil {
		t.Fatal(err)
	}
	tokens := []string{"configure", "service", "vpls", `"x"`, "sap", "1/1/c1/1:1", "eth-cfm",
		"mep", "md-admin-name", `"d"`, "ma-admin-name", `"a"`, "mep-id", "1"}
	got, err := statePaths(st, tokens, nil)
	want := "/state/service/vpls[service-name=x]/sap[sap-id=1/1/c1/1:1]/eth-cfm/mep[md-admin-name=d][ma-admin-name=a][mep-id=1]/"
	if err != nil || len(got) == 0 || !strings.HasPrefix(got[0].Path, want) {
		t.Fatalf("got %d paths, err %v, first %v; want prefix %s", len(got), err, got, want)
	}
}

func TestStateLeafBadPath(t *testing.T) {
	s := core.GetLanguage("sros").(*SROS)
	if _, dir := core.NearestYangDir(s, ""); dir == "" {
		t.Skip("no SR OS models")
	}
	for _, p := range []string{"", "nope", "/port/oper-state"} {
		if _, err := s.handleStateLeaf([]any{"file:///x.cfg", p}); err == nil {
			t.Errorf("%q: want an error", p)
		}
	}
}
