//! A small schema for the tests.

use rustyang::{Modules, Schema};
use std::path::PathBuf;
use std::sync::LazyLock;

pub const MODULE: &str = r#"module srl_nokia-test {
  namespace "urn:test";
  prefix t;
  list interface {
    key "name";
    leaf name { type string; description "The name of the interface"; }
    leaf admin-state {
      type enumeration { enum enable; enum disable; }
      description "Whether the interface is up";
    }
    leaf mtu { type uint16 { range "1500..9500"; } }
    leaf oper-state { config false; type string; }
    leaf description { type string { pattern ".*\\S.*"; } }
    leaf ratio { type decimal64 { fraction-digits 2; } }
    leaf flag { type boolean; }
    container ethernet {
      leaf port-speed { type string; }
      leaf-list lanes { type uint8; }
    }
    list subinterface {
      key "index vlan";
      leaf index { type uint32; }
      leaf vlan { type uint16 { range "1..4094"; } }
      leaf in-packets { config false; type uint64; }
    }
  }
}"#;

pub fn schema() -> Schema {
    Modules::from_sources(&[("srl_nokia-test.yang", MODULE)]).compile(|_| true)
}

/// The state of SR OS, by the newest models on this machine. `None` without any: the tests of
/// the state are then left out.
pub fn sros_state() -> Option<&'static Schema> {
    static STATE: LazyLock<Option<Schema>> = LazyLock::new(|| {
        let yang = PathBuf::from(std::env::var_os("HOME")?).join(".srpls/sros/yang");
        let newest = std::fs::read_dir(yang).ok()?.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).max()?;
        Some(Modules::load_dir(newest, &["nokia-submodule"]).ok()?.compile(|module| module.starts_with("nokia-state")))
    });
    STATE.as_ref()
}
