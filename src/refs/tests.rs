//! Trees and the references in them, which need the same documents and models.

use crate::lang::Nos;
use crate::tree::{Block, State, Tree};
use rustyang::{Modules, Schema};

/// One block to a line: `kw key [state] @first-last name=value`.
fn blocks(tree: &Tree) -> String {
    fn render(block: Block, depth: usize, out: &mut String) {
        let state = match block.state() {
            Some(State::Up) => " [up]",
            Some(State::Down) => " [down]",
            None => "",
        };
        *out += &format!("{}{}{state} @{}-{}", "  ".repeat(depth), block.label(), block.line(), block.tree.blocks[block.id].end);
        block.leaves().iter().for_each(|leaf| *out += &format!(" {}={}", leaf.written(), leaf.text()));
        *out += "\n";
        block.children().for_each(|child| render(child, depth + 1, out));
    }
    let mut out = String::new();
    tree.root().children().for_each(|block| render(block, 0, &mut out));
    out
}

/// One reference to a line, and then what is missing.
fn refs(tree: &Tree) -> String {
    let links = tree.refs.iter().map(|link| format!("{} --{}={}--> {}\n", tree.block(link.from).id(), link.leaf, link.value, tree.block(link.to).id()));
    let missing = tree.missing.iter().map(|missing| format!("{} --{}={}--> ?{}\n", tree.block(missing.from).id(), missing.leaf, missing.value, missing.target.join("/")));
    links.chain(missing).collect()
}

fn sros() -> Schema {
    let module = r#"module nokia-conf {
  namespace "urn:mini"; prefix c;
  container configure {
    list port {
      key "port-id";
      leaf port-id { type string; }
      leaf admin-state { type enumeration { enum enable; enum disable; } default disable; }
      leaf description { type string; }
      container ethernet { leaf mode { type string; } }
    }
    list route {
      key "prefix route-type";
      leaf prefix { type string; }
      leaf route-type { type string; }
      leaf-list tag { type string; }
    }
    container policy-options {
      list policy-statement { key "name"; leaf name { type string; } }
    }
    list router {
      key "router-name";
      leaf router-name { type string; }
      container bgp {
        list group {
          key "group-name";
          leaf group-name { type string; }
          leaf-list export { type leafref { path "../../../../policy-options/policy-statement/name"; } }
        }
        list neighbor {
          key "ip-address";
          leaf ip-address { type string; }
          leaf group { type union { type enumeration { enum none; } type leafref { path "../../group/group-name"; } } }
          leaf peer { type leafref { path "../../neighbor/ip-address"; } }
        }
      }
    }
  }
}"#;
    Modules::from_sources(&[("nokia-conf.yang", module)]).compile(|_| true)
}

fn interfaces() -> Schema {
    let module = r#"module mini {
  namespace "urn:mini"; prefix m;
  container configure {
  list interface {
    key "name";
    leaf name { type string; }
    list subinterface { key "index"; leaf index { type uint32; } }
  }
  list binding {
    key "id";
    leaf id { type string; }
    leaf interface { type leafref { path "/configure/interface/name"; } }
    leaf subinterface { type leafref { path "/m:configure/m:interface[m:name = current()/../m:interface]/m:subinterface/m:index"; } }
  }
  }
}"#;
    Modules::from_sources(&[("nokia-conf.yang", module)]).compile(|_| true)
}

#[test]
fn braces_are_blocks() {
    let text = r#"# a comment
interface ethernet-1/1 {
    description "uplink { not a block }"
    admin-state enable
    subinterface 0 {
        ipv4 {
            address 10.0.0.1/31 {
            }
        }
    }
}
network-instance default {
    protocols bgp {
        export-policy [
            a
            "b c"
        ]
        import-policy ["c" "d"]
    }
    interface ethernet-1/1.0 { }
    description "two
        lines"
}
lag "lag-1" { admin-state disable }
open {"#;
    let want = "interface ethernet-1/1 [up] @1-10 description=uplink { not a block } admin-state=enable
  subinterface 0 @4-9
    ipv4 @5-8
      address 10.0.0.1/31 @6-7
network-instance default @11-22 description=two lines
  protocols bgp @12-18 export-policy=a b c import-policy=c d
  interface ethernet-1/1.0 @19-19
lag lag-1 [down] @23-23 admin-state=disable
open @24-24
";
    let tree = Tree::new(Nos::Srlinux, text, None);
    assert_eq!(blocks(&tree), want);
    assert_eq!(tree.block(tree.find(&[("network-instance", "default"), ("protocols", "bgp")]).unwrap()).leaves()[0].values, ["a", "b c"]);
}

#[test]
fn classic_arguments_are_settings() {
    let text = r#"configure
    port 1/1/c1/1
        description "to-p1"
        no shutdown
    exit
    service
        sdp 10 mpls create
            far-end 10.0.0.2
            shutdown
        exit
        vprn 100 name "cust-a" customer 1 create
            interface "to-ce" create
                sap lag-1:100 create
                exit
            exit
        exit
    exit
exit all"#;
    let want = "port 1/1/c1/1 [up] @1-4 description=to-p1 no shutdown=
service @5-16
  sdp 10 [down] @6-9 mpls= far-end=10.0.0.2 shutdown=
  vprn 100 [down] @10-15 name=cust-a customer=1
    interface to-ce [up] @11-14
      sap lag-1:100 [up] @12-13
";
    assert_eq!(blocks(&Tree::new(Nos::Sros, text, None)), want);
}

/// With a schema a flat document has the blocks that it has in braces, keys are told from
/// keywords, and the admin state has the default of the schema.
#[test]
fn the_schema_splits_lines() {
    let schema = sros();
    let flat = r#"# flat
/configure port 1/1/c1/1 description "to p1"
/configure port 1/1/c1/1 ethernet mode network
/configure port 1/1/c2/1 admin-state enable
/configure route 10.0.0.0/8 route-type unicast tag [a b]
/configure { port 1/1/c1/1 }
configure port 1/1/c1/1 admin-state enable"#;
    let want = "port 1/1/c1/1 [up] @1-6 description=to p1 admin-state=enable
  ethernet @2-2 mode=network
port 1/1/c2/1 [up] @3-3 admin-state=enable
route 10.0.0.0/8 route-type unicast @4-4 tag=a b
";
    let tree = Tree::new(Nos::Sros, flat, Some(schema.root()));
    assert_eq!((blocks(&tree).as_str(), tree.modelled, tree.needs_model()), (want, true, false));
    assert!(Tree::new(Nos::Srlinux, "/ bogus 1", None).needs_model());

    // One header opens two blocks, and `configure` may be missing.
    let brace = "port 1/1/c1/1 ethernet {\n    mode network\n}\nport 1/1/c2/1 { }";
    assert_eq!(blocks(&Tree::new(Nos::Sros, brace, Some(schema.root()))), "port 1/1/c1/1 [down] @0-2\n  ethernet @0-2 mode=network\nport 1/1/c2/1 [down] @3-3\n");
}

/// A leafref goes no further than its path: both routers have a group `ibgp`, and only one has
/// `ebgp`.
#[test]
fn leafrefs_stay_in_their_scope() {
    let schema = sros();
    let text = r#"configure {
    policy-options {
        policy-statement "export-a" {
        }
    }
    router "Base" {
        bgp {
            group "ibgp" {
                export ["export-a" "nope"]
            }
            group "ebgp" {
            }
            neighbor "10.0.0.2" {
                group "ibgp"
            }
        }
    }
    router "management" {
        bgp {
            group "ibgp" {
            }
            neighbor "192.0.2.2" {
                group "ibgp"
            }
            neighbor "192.0.2.3" {
                group "ebgp"
                peer "10.0.0.2"
            }
        }
    }
}"#;
    let want = "router Base/bgp/group ibgp --export=export-a--> policy-options/policy-statement export-a
router Base/bgp/neighbor 10.0.0.2 --group=ibgp--> router Base/bgp/group ibgp
router management/bgp/neighbor 192.0.2.2 --group=ibgp--> router management/bgp/group ibgp
router Base/bgp/group ibgp --export=nope--> ?policy-options/policy-statement
router management/bgp/neighbor 192.0.2.3 --peer=10.0.0.2--> ?router/bgp/neighbor
";
    assert_eq!(refs(&Tree::new(Nos::Sros, text, Some(schema.root()))), want);
}

/// The path of a leafref says which of the subinterfaces 0 is meant.
#[test]
fn leafrefs_keep_to_their_predicates() {
    let schema = interfaces();
    let text = r#"interface a {
    subinterface 0 {
    }
}
interface b {
    subinterface 0 {
    }
}
binding x {
    interface b
    subinterface 0
}
binding y {
    interface b
    subinterface 1
}"#;
    let want = "binding x --interface=b--> interface b
binding x --subinterface=0--> interface b/subinterface 0
binding y --interface=b--> interface b
binding y --subinterface=1--> ?interface/subinterface
";
    assert_eq!(refs(&Tree::new(Nos::Sros, text, Some(schema.root()))), want);
}

#[test]
fn sros_names_are_references() {
    let md = r#"configure {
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
}"#;
    let want = "lag lag-1/port 1/1/c1/1 --port=1/1/c1/1--> port 1/1/c1/1
policy-options/policy-statement export-a/entry 10/from --prefix-list=loopbacks--> policy-options/prefix-list loopbacks
port 1/1/c1 --mda=1--> card 1/mda 1
port 1/1/c1/1 --connector=1/1/c1--> port 1/1/c1
router Base/interface to-p1 --port=1/1/c1/1:10--> port 1/1/c1/1
router Base/isis 0/interface to-p1 --interface=to-p1--> router Base/interface to-p1
service/epipe p2p/spoke-sdp 12:200 --spoke-sdp=12:200--> service/sdp 12
service/epipe p2p/sap lag-1:200 --sap=lag-1:200--> lag lag-1
service/epipe p2p/spoke-sdp 99:200 --spoke-sdp=99--> ?service/sdp
service/epipe p2p/sap 1/1/c9/1:200 --sap=1/1/c9/1--> ?port
";
    assert_eq!(refs(&Tree::new(Nos::Sros, md, None)), want);

    // `lag 1` is the `lag-1` of a SAP, policies are in the router, and a VPLS is bound by name.
    let classic = r#"configure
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
exit all"#;
    let want = "lag 1 --port=1/1/1--> port 1/1/1
router Base/bgp/group ibgp --export=export-a--> router Base/policy-options/policy-statement export-a
service/vpls 20/sap lag-1:20 --sap=lag-1:20--> lag 1
service/vprn 100/interface irb/vpls l2 --vpls=l2--> service/vpls 20
";
    assert_eq!(refs(&Tree::new(Nos::Sros, classic, None)), want);
}

/// Classic filters warn of a list that is not there, and link one that is.
#[test]
fn classic_filters_name_their_lists() {
    let text = "configure\n    filter\n        match-list\n            ip-prefix-list \"a\" create\n            exit\n        exit\n        ip-filter 10 create\n            entry 10 create\n                match\n                    src-ip ip-prefix-list \"a\"\n                    dst-ip ip-prefix-list \"b\"\n                exit\n            exit\n        exit\n    exit\nexit all\n";
    let told = refs(&Tree::new(Nos::Sros, text, None));
    assert!(told.contains("--src-ip=a--> filter/match-list/ip-prefix-list a\n"), "{told}");
    assert!(told.contains("--dst-ip=b--> ?filter/match-list/ip-prefix-list\n"), "{told}");
}

/// An expression may run over lines.
#[test]
fn expressions_are_split() {
    use std::borrow::Cow;
    assert_eq!(super::policies(&Cow::Owned("[a] OR [zz]".to_owned()), false), ["a", "zz"]);
    assert_eq!(super::policies(&Cow::Borrowed("a and not b"), true), ["a", "b"]);
}
