//! What a document says that is right line by line and cannot work as a whole: references to what is
//! not configured, and blocks without a setting that they need.

use rustyang::{Node, NodeKind};
use std::collections::HashMap;
use std::rc::Rc;

use crate::check::Diag;
use crate::lang::{is_leaf, Nos};
use crate::refs;
use crate::tree::{Block, Tree, ROOT};

/// The services of SR OS that have a number next to their name.
const NUMBERED: [&str; 6] = ["vprn", "vpls", "epipe", "ies", "ipipe", "cpipe"];

/// A setting that a block must have.
enum Need<'a> {
    Setting(&'a str),
    /// One of several.
    OneOf(Vec<&'a str>),
}

/// The warnings of a document, in the order of its lines.
pub fn check(tree: &Tree, text: &str) -> Vec<Diag> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.bytes().enumerate().filter(|byte| byte.1 == b'\n').map(|(at, _)| at + 1)).collect();
    // A slice of the document as its place, up to the end of its line. A line if there is none.
    let place = |part: Option<&str>, line: usize, message: String| {
        let at = part.filter(|part| !part.is_empty()).and_then(|part| (part.as_ptr() as usize).checked_sub(text.as_ptr() as usize).filter(|&at| at < text.len()).map(|at| (at, part)));
        let (line, start, length) = match at {
            Some((at, part)) => {
                let line = starts.partition_point(|&start| start <= at) - 1;
                (line, at - starts[line], part.lines().next().unwrap_or("").len())
            }
            None => {
                let said = text[starts[line.min(starts.len() - 1)]..].lines().next().unwrap_or("");
                (line, said.len() - said.trim_start().len(), said.trim().len())
            }
        };
        Diag { line, start, end: start + length, warning: true, message }
    };
    let mut out: Vec<Diag> = Vec::new();
    for missing in &tree.missing {
        let message = format!("No {} \"{}\" is configured", missing.target.join(" "), missing.value);
        out.push(place(missing.written, tree.block(missing.from).line(), message));
    }
    for (block, message) in lacking(tree) {
        out.push(place(Some(block.written()), block.line(), message));
    }
    out.sort_by_key(|diag| (diag.line, diag.start));
    out
}

/// The blocks that lack a setting, and what to say of it.
fn lacking<'t>(tree: &'t Tree<'t>) -> Vec<(Block<'t>, String)> {
    let mut out = Vec::new();
    if tree.schema().is_none() {
        return out;
    }
    // What a block gets from a configuration group is not in it.
    let mut elsewhere = refs::grouped(tree);
    let numbers_itself = tree.find(&[("service", ""), ("md-auto-id", ""), ("service-id-range", "")]).is_some();
    let mut needs: HashMap<u32, Rc<Vec<Need>>> = HashMap::new();
    for id in ROOT..tree.blocks.len() {
        let block = tree.block(id);
        let applies = tree.nos == Nos::Sros && block.leaves().iter().any(|leaf| leaf.name == "apply-groups");
        elsewhere[id] = elsewhere[id] || applies || elsewhere[tree.blocks[id].parent];
        let Some(schema) = block.schema().filter(|_| id != ROOT && !elsewhere[id]) else { continue };
        for need in needs.entry(schema.id()).or_insert_with(|| Rc::new(needed(schema))).clone().iter() {
            match need {
                Need::Setting(name) if !block.has(name) => out.push((block, format!("{} has no {name}", title(block)))),
                Need::OneOf(names) if !names.iter().any(|name| block.has(name)) => out.push((block, format!("{} needs one of: {}", title(block), names.join(", ")))),
                _ => {}
            }
        }
        // The models do not say that a service needs its number: it can be given by the system.
        let service = block.parent().is_some_and(|parent| parent.kw() == "service" && parent.parent().is_none()) && NUMBERED.contains(&block.kw());
        if tree.nos == Nos::Sros && service && !numbers_itself && !block.has("service-id") {
            out.push((block, format!("{} has no service-id", title(block))));
        }
    }
    out
}

fn title(block: Block) -> String {
    if block.key().is_empty() { block.kw().to_owned() } else { format!("{} \"{}\"", block.kw(), block.key()) }
}

/// What the models say that a block must have. What it needs only under a condition is left out.
fn needed<'a>(schema: Node<'a>) -> Vec<Need<'a>> {
    let always = |node: &Node<'a>| node.is_config() && !node.statements().any(|(keyword, _)| keyword == "when" || keyword.ends_with("if-feature"));
    let needs = |node: Node<'a>| match node.kind() {
        NodeKind::Choice if node.is_mandatory() => {
            let mut names = Vec::new();
            options(node, &mut names);
            Some(Need::OneOf(names))
        }
        NodeKind::List | NodeKind::LeafList if node.min_elements() > 0 => Some(Need::Setting(node.name())),
        _ if is_leaf(node) && node.is_mandatory() && !node.is_key() => Some(Need::Setting(node.name())),
        _ => None,
    };
    schema.schema_children().filter(always).filter_map(needs).collect()
}

/// The names that a choice is made by.
fn options<'a>(choice: Node<'a>, out: &mut Vec<&'a str>) {
    for node in choice.schema_children() {
        match node.kind() {
            NodeKind::Choice | NodeKind::Case => options(node, out),
            _ if !out.contains(&node.name()) => out.push(node.name()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check;
    use rustyang::{Modules, Schema};

    /// The parts of the models of SR OS that the warnings are about, typed as they are there.
    const SROS: &str = r#"module nokia-conf {
  namespace "urn:mini"; prefix c;
  typedef policy-expr-string { type string { pattern ".*[\[].*"; } }
  typedef param-midstring { type string { pattern ".*@.+@.*"; } }
  grouping router {
    list interface { key "interface-name"; leaf interface-name { type string; } leaf port { type string; } }
    container isis { list interface { key "interface-name"; leaf interface-name { type string; } } }
    container bgp {
      leaf-list apply-groups { type leafref { path "../../../groups/group/name"; } }
      list group {
        key "group-name"; leaf group-name { type string; }
        container import { leaf-list policy { type union { type policy-expr-string; type string; } min-elements 1; } }
      }
      list neighbor {
        key "ip-address"; leaf ip-address { type string; }
        leaf-list apply-groups { type leafref { path "../../../../groups/group/name"; } }
        leaf group { type leafref { path "../../group/group-name"; } mandatory true; }
      }
    }
  }
  grouping config {
    list port { key "port-id"; leaf port-id { type string; } }
    container policy-options {
      list prefix-list { key "name"; leaf name { type string; } }
      list policy-statement {
        key "name"; leaf name { type string; }
        container from { leaf-list prefix-list { type union { type param-midstring; type string; } } }
      }
    }
    container filter {
      list ip-filter {
        key "filter-name"; leaf filter-name { type string; }
        leaf kind { type string; mandatory true; when "../filter-name = 'x'"; }
        container action { choice action { mandatory true; case a { leaf accept { type empty; } } case d { leaf drop { type empty; } } } }
        container limit { choice limit { case a { leaf-list at { type string; min-elements 1; } } } }
      }
    }
    list router { key "router-name"; leaf router-name { type string; } uses router; }
    container service {
      container md-auto-id { container service-id-range { presence "x"; leaf start { type uint32; } } }
      list customer { key "customer-name"; leaf customer-name { type string; } }
      list ies {
        key "service-name"; leaf service-name { type string; } leaf service-id { type uint32; }
        list interface { key "interface-name"; leaf interface-name { type string; } }
      }
      list vprn {
        key "service-name"; leaf service-name { type string; } leaf service-id { type uint32; }
        leaf customer { type leafref { path "../../customer/customer-name"; } mandatory true; }
        list interface {
          key "interface-name"; leaf interface-name { type string; }
          list sap { key "sap-id"; leaf sap-id { type string; } }
        }
      }
    }
  }
  container configure {
    leaf-list apply-groups { type leafref { path "../groups/group/name"; } }
    container groups { list group { key "name"; leaf name { type string; } uses config; } }
    uses config;
  }
}"#;

    fn sros() -> Schema {
        Modules::from_sources(&[("nokia-conf.yang", SROS)]).compile(|_| true)
    }

    /// Each warning as its line, what it underlines, and its message.
    fn warnings(nos: Nos, text: &str, schema: Option<&Schema>) -> Vec<String> {
        let lines: Vec<&str> = text.split('\n').collect();
        let found = check::document(nos, text, schema.map(|schema| schema.root()));
        assert!(found.iter().all(|diag| diag.warning), "{:?}", found.iter().map(|diag| &diag.message).collect::<Vec<_>>());
        found.iter().map(|diag| format!("{} {} | {}", diag.line, &lines[diag.line][diag.start..diag.end], diag.message)).collect()
    }

    #[test]
    fn what_is_not_configured_is_told() {
        let text = r#"configure {
    policy-options {
        policy-statement "a" {
            from {
                prefix-list ["p" "x@y@"]
            }
        }
    }
    router "Base" {
        interface "to-p1" {
            port 1/1/1:10
        }
        isis {
            interface "to-p1" {
            }
            interface "system" {
            }
            interface "in-ies" {
            }
            interface "nope" {
            }
        }
        bgp {
            group "core" {
                import {
                    policy [
                        "a"
                        "[a] AND NOT [b]"
                    ]
                }
            }
            neighbor "10.0.0.1" {
                group "ibgp"
            }
        }
    }
    service {
        customer "5" {
        }
        ies "i" {
            service-id 1
            interface "in-ies" {
            }
        }
        vprn "x" {
            customer "1"
            interface "a" {
                sap lag-1:5 {
                }
                sap tunnel-1.public:5 {
                }
            }
        }
        vprn "y" {
            service-id 2
        }
    }
}"#;
        let want = [
            "4 p | No policy-options prefix-list \"p\" is configured",
            "10 1/1/1 | No port \"1/1/1\" is configured",
            "19 nope | No router interface \"nope\" is configured",
            "27 b | No policy-options policy-statement \"b\" is configured",
            "32 ibgp | No router bgp group \"ibgp\" is configured",
            "44 vprn \"x\" | vprn \"x\" has no service-id",
            "47 lag-1 | No lag \"lag-1\" is configured",
            "53 vprn \"y\" | vprn \"y\" has no customer",
        ];
        assert_eq!(warnings(Nos::Sros, text, Some(&sros())), want);
        // Without models it is not known what a name is of.
        assert_eq!(warnings(Nos::Sros, text, None), [] as [&str; 0]);
    }

    /// A flat document has the block on its first line.
    #[test]
    fn flat_documents_are_told_the_same() {
        let text = "/configure router \"Base\" bgp neighbor \"10.0.0.1\" group \"g\"\n/configure service vprn \"x\" interface \"a\"\n/configure service vprn \"x\" service-id 5\n";
        assert_eq!(warnings(Nos::Sros, text, Some(&sros())), ["0 g | No router bgp group \"g\" is configured", "1 vprn \"x\" | vprn \"x\" has no customer"]);
    }

    /// A setting under a condition, and one of a choice that need not be made, may be left out.
    #[test]
    fn only_what_is_always_needed_is_told() {
        let text = "configure {\n    filter {\n        ip-filter \"f\" {\n            action {\n            }\n            limit {\n            }\n        }\n        ip-filter \"g\" {\n        }\n    }\n}";
        assert_eq!(warnings(Nos::Sros, text, Some(&sros())), ["3 action | action needs one of: accept, drop"]);
        let text = "configure {\n    service {\n        md-auto-id {\n            service-id-range {\n                start 5\n            }\n        }\n        ies \"i\" {\n        }\n    }\n}";
        assert_eq!(warnings(Nos::Sros, text, Some(&sros())), [] as [&str; 0]);
    }

    /// A configuration group gives settings and whole entries to the blocks that apply it.
    #[test]
    fn configuration_groups_are_taken_into_account() {
        let group = r#"    groups {
        group "g" {
            policy-options {
                policy-statement "from-group" {
                }
            }
            router "<.*>" {
                bgp {
                    neighbor "<10.*>" {
                        group "not-here"
                    }
                }
            }
        }
    }
    router "Base" {
        bgp {
            group "core" {
                import {
                    policy ["from-group"]
                }
            }
            neighbor "10.0.0.1" {
APPLIED
            }
        }
    }
}"#;
        let schema = sros();
        let with = |top: &str, applied: &str| warnings(Nos::Sros, &format!("configure {{\n{top}{}", group.replace("APPLIED", applied)), Some(&schema));
        assert_eq!(with("", ""), ["23 neighbor \"10.0.0.1\" | neighbor \"10.0.0.1\" has no group"]);
        assert_eq!(with("", "                apply-groups [\"g\"]"), [] as [&str; 0]);
        // At the top it is for everything.
        assert_eq!(with("    apply-groups [\"g\"]\n", ""), [] as [&str; 0]);
        assert_eq!(with("", "                apply-groups [\"h\"]"), ["24 h | No groups group \"h\" is configured"]);
    }

    #[test]
    fn the_classic_cli_is_told_by_name() {
        let text = r#"configure
    router
        policy-options
            policy-statement "in"
                entry 10
                    from
                        prefix-list "p"
                    exit
                exit
            exit
        exit
        interface "to-p1"
            port 1/1/1
        exit
        isis 0
            interface "nope"
            exit
        exit
        bgp
            group "g"
                import "in and not out"
                no export
            exit
        exit
    exit
    service
        vprn 100 name "l3" customer 7 create
            interface "irb" create
                vpls "l2"
                exit
                spoke-sdp 10:100 create
                exit
            exit
            mvpn
                vrf-import unicast
            exit
        exit
        vprn 101 name "l4" customer 1 create
        exit
    exit
exit all"#;
        let found = check(&Tree::new(Nos::Sros, text, None), text);
        let found: Vec<String> = found.iter().map(|diag| format!("{} {}", diag.line, diag.message)).collect();
        let want = [
            "6 No policy-options prefix-list \"p\" is configured",
            "12 No port \"1/1/1\" is configured",
            "15 No router interface \"nope\" is configured",
            "20 No policy-options policy-statement \"out\" is configured",
            "26 No service customer \"7\" is configured",
            "28 No service vpls \"l2\" is configured",
            "30 No service sdp \"10\" is configured",
        ];
        assert_eq!(found, want);
    }

    #[test]
    fn srlinux_names_subinterfaces_in_one_word() {
        let module = r#"module srl_nokia-mini {
  namespace "urn:mini"; prefix m;
  typedef subinterface-all { type string; }
  typedef network-instance-subintf-name { type string; }
  list interface { key "name"; leaf name { type string; } list subinterface { key "index"; leaf index { type uint32; } } }
  list tunnel-interface { key "name"; leaf name { type string; } list vxlan-interface { key "index"; leaf index { type uint32; } } }
  list network-instance {
    key "name"; leaf name { type string; }
    list interface {
      key "name"; leaf name { type network-instance-subintf-name; }
      container interface-ref { leaf interface { type leafref { path "/interface/name"; } } }
    }
    list vxlan-interface { key "name"; leaf name { type string; } }
    list ospf { key "interface-name"; leaf interface-name { type subinterface-all; } }
  }
  container qos { list map { key "id"; leaf id { type uint8; } leaf class { type leafref { path "/qos/forwarding-class/name"; } } } list forwarding-class { key "name"; leaf name { type string; } } }
}"#;
        let schema = Modules::from_sources(&[("srl_nokia-mini.yang", module)]).compile(|_| true);
        let text = r#"interface ethernet-1/1 {
    subinterface 0 {
    }
}
network-instance default {
    interface ethernet-1/1.0 {
    }
    interface ethernet-1/1.1 {
    }
    interface ethernet-1/2.0 {
    }
    interface free.name {
        interface-ref {
            interface ethernet-1/3
        }
    }
    vxlan-interface vxlan1.10 {
    }
    ospf ethernet-1/1.0 {
    }
    ospf free.name {
    }
    ospf lag1.0 {
    }
}
qos {
    map 1 {
        class fc3
    }
    map 2 {
        class gold
    }
}"#;
        let want = [
            "7 ethernet-1/1.1 | No subinterface \"ethernet-1/1.1\" is configured",
            "9 ethernet-1/2 | No interface \"ethernet-1/2\" is configured",
            "13 ethernet-1/3 | No interface \"ethernet-1/3\" is configured",
            "16 vxlan1 | No tunnel-interface \"vxlan1\" is configured",
            "22 lag1 | No interface \"lag1\" is configured",
            "30 gold | No qos forwarding-class \"gold\" is configured",
        ];
        assert_eq!(warnings(Nos::Srlinux, text, Some(&schema)), want);
    }
}
