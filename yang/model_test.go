package yang

import (
	"os"
	"path/filepath"
	"testing"
)

// SR Linux 26.10 puts a `must` in an action's input, which goyang rejects for the whole module.
// The module must still load, and a module that goyang cannot turn into a schema must not panic.
func TestLoadToleratesMustInInput(t *testing.T) {
	dir := t.TempDir()
	module := `module tolerant {
  yang-version 1.1;
  namespace "urn:tolerant";
  prefix t;
  list interface {
    key "name";
    leaf name { type string; }
    action simulate-removal {
      input {
        must "starts-with(../name, 'ethernet')" {
          error-message "a { brace } and a ; in a string";
        }
        // a comment with a } in it
        must 'true()';
        leaf enable { type boolean; }
      }
    }
    leaf description { type string; }
  }
}`
	if err := os.WriteFile(filepath.Join(dir, "tolerant.yang"), []byte(module), 0o600); err != nil {
		t.Fatal(err)
	}
	ym, err := Load(dir, nil, []string{"tolerant"})
	if err != nil {
		t.Fatal(err)
	}
	iface := ym.Root["interface"]
	if iface == nil || iface.Dir["description"] == nil {
		t.Fatalf("interface list missing from the schema: %v", ym.Root)
	}
}
