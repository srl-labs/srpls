package srlinux

import "testing"

func TestValidateHintChecksOnlyFrontPanelPorts(t *testing.T) {
	s := &SRLinux{}
	content := "# version=26.3.1 platform=7220-IXR-D3L\n"
	cases := []struct {
		name    string
		unknown bool
	}{
		{"ethernet-1/1", false},
		{"ethernet-1/34", false},
		{"mgmt0", false},
		// Logical interfaces exist on every platform.
		{"system0", false},
		{"lo0", false},
		{"irb0", false},
		{"lag1", false},
		// Breakout ports of a connector the platform has.
		{"ethernet-1/3/1", false},
		{"ethernet-1/3/4", false},
		{"ethernet-1/35", true},
		{"ethernet-1/99", true},
		{"ethernet-2/1", true},
		{"ethernet-1/35/1", true},
	}
	for _, c := range cases {
		diag := s.ValidateHint("interface", c.name, content, 1, 14, uint32(14+len(c.name)))
		if got := diag != nil; got != c.unknown {
			t.Errorf("%s: unknown = %v, want %v", c.name, got, c.unknown)
		}
	}
	if diag := s.ValidateHint("interface", "ethernet-1/99", content, 1, 14, 27); diag == nil || diag.Message != "Unknown interface 'ethernet-1/99' for platform 7220-IXR-D3L" {
		t.Errorf("unexpected diagnostic: %+v", diag)
	}
}
