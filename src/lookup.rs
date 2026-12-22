//! What the models say of a path of the configuration, for the command line: what it is, what it
//! takes and what can be in it.

use rustyang::{BaseType, Node, NodeKind, Type};
use serde::Serialize;
use std::fmt::Write;

use crate::check::{lengths, names, ranges};
use crate::lang::{config_child, is_leaf, names_first_key, tokens, Nos};

/// The most names of an enumeration that are printed where a leaf is one of many.
const MAX_NAMES: usize = 12;

/// What is known of a node.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry<'a> {
    name: &'a str,
    /// `container`, `list`, `leaf` or `leaf-list`.
    kind: &'static str,
    /// The names of the keys of a list, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    keys: Vec<&'a str>,
    /// What a leaf takes. A union has several.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    types: Vec<Takes<'a>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    mandatory: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    default: Vec<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    units: &'a str,
    /// What can be in its place, and not next to it: the other cases of its choice.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    instead_of: Vec<&'a str>,
    /// The conditions under which it can be configured, in XPath.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    when: Vec<&'a str>,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
}

#[derive(Serialize, PartialEq)]
struct Takes<'a> {
    #[serde(rename = "type")]
    name: &'a str,
    /// Every name that it takes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    values: Vec<&'a str>,
    #[serde(skip_serializing_if = "String::is_empty")]
    range: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    length: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    patterns: Vec<&'a str>,
    /// The path of what a reference is the name of.
    #[serde(skip_serializing_if = "Option::is_none")]
    names: Option<String>,
}

/// A path, what it leads to and what can be in that.
#[derive(Serialize)]
pub struct Found<'a> {
    path: String,
    #[serde(flatten)]
    entry: Entry<'a>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Entry<'a>>,
}

fn takes<'a>(ty: Type<'a>, target: Option<Node<'a>>) -> Takes<'a> {
    let name = if ty.name().is_empty() { ty.base().name() } else { ty.name() };
    let text = matches!(ty.base(), BaseType::String | BaseType::Binary);
    Takes {
        name,
        values: if ty.base() == BaseType::Boolean { vec!["true", "false"] } else { names(ty) },
        range: ranges(ty),
        length: if text { lengths(ty) } else { String::new() },
        patterns: ty.patterns().collect(),
        names: target.filter(|_| ty.base() == BaseType::LeafRef).map(|target| target.path()),
    }
}

/// The names of the data nodes that a choice or a case is made of.
fn parts<'a>(node: Node<'a>, out: &mut Vec<&'a str>) {
    match node.kind() {
        NodeKind::Choice | NodeKind::Case => node.schema_children().for_each(|child| parts(child, out)),
        _ if node.is_config() => out.push(node.name()),
        _ => {}
    }
}

/// The nodes of the other cases of each choice that a node is in.
fn alternatives<'a>(node: Node<'a>) -> Vec<&'a str> {
    let (mut at, mut out) = (node, Vec::new());
    while let Some(parent) = at.parent().filter(|parent| matches!(parent.kind(), NodeKind::Choice | NodeKind::Case)) {
        if parent.kind() == NodeKind::Choice {
            parent.schema_children().filter(|case| case.id() != at.id()).for_each(|case| parts(case, &mut out));
        }
        at = parent;
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn entry(node: Node) -> Entry {
    let ty = node.ty();
    let mut types: Vec<Takes> = Vec::new();
    for ty in ty.filter(|ty| ty.base() != BaseType::Union).into_iter().chain(ty.into_iter().flat_map(|ty| ty.members())) {
        let one = takes(ty, node.leafref_target());
        if !types.contains(&one) {
            types.push(one);
        }
    }
    Entry {
        name: node.name(),
        kind: match node.kind() {
            NodeKind::List => "list",
            NodeKind::Leaf => "leaf",
            NodeKind::LeafList => "leaf-list",
            _ => "container",
        },
        keys: node.keys().map(|key| key.name()).collect(),
        types,
        mandatory: node.is_mandatory(),
        default: node.defaults().collect(),
        units: node.units(),
        instead_of: alternatives(node),
        when: node.statement("when").collect(),
        description: node.description().split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// Follows the words of a path from the one at `at`, down from a node. The value of a leaf is left.
/// Gives the place of the word that leads nowhere if one does, as far along as any reading gets.
fn follow<'a>(node: Node<'a>, words: &[&str], at: usize) -> Result<Node<'a>, usize> {
    if at >= words.len() || is_leaf(node) {
        return Ok(node);
    }
    let child = config_child(node, words[at]).ok_or(at)?;
    let at = at + 1;
    if child.kind() != NodeKind::List || at >= words.len() {
        return follow(child, words, at);
    }
    // The next word is the key, or what is in the list if the key is left out. It may be either:
    // `afi-safi ipv4-unicast admin-state` has the key, and an `afi-safi` has an `ipv4-unicast`.
    let named = names_first_key(child, words[at]) && at + 1 < words.len();
    let without = if named { Err(at) } else { follow(child, words, at) };
    without.or_else(|furthest| {
        let mut past = at + usize::from(named) + 1;
        // The name and the value of each other key, as far as they are given.
        for key in child.keys().skip(1) {
            if words.get(past) == Some(&key.name()) && past + 1 < words.len() {
                past += 2;
            }
        }
        follow(child, words, past).map_err(|with| with.max(furthest))
    })
}

/// Follows a path as a config has it, or without the keys of its lists: `router "Base" bgp` and
/// `router bgp` lead to the same.
pub fn find<'a>(nos: Nos, root: Node<'a>, path: &str) -> Result<Found<'a>, String> {
    let path = path.trim().trim_start_matches('/');
    let mut words = tokens(path);
    let mut node = root;
    if nos == Nos::Sros {
        node = root.child("configure").ok_or("the models have no configuration")?;
        if words.first() == Some(&"configure") {
            words.remove(0);
        }
    }
    let node = follow(node, &words, 0).map_err(|at| {
        let place = if at == 0 { "the top".to_owned() } else { format!("'{}'", words[..at].join(" ")) };
        format!("there is no '{}' in {place}", words[at])
    })?;
    let keys: Vec<u32> = node.keys().map(|key| key.id()).collect();
    let mut children: Vec<Node> = node.children().filter(|child| child.is_config()).collect();
    // The keys come first, in their order.
    children.sort_by_key(|child| keys.iter().position(|key| *key == child.id()).unwrap_or(keys.len()));
    Ok(Found { path: written(node), entry: entry(node), children: children.into_iter().map(entry).collect() })
}

/// The path of a node as a config has it, with the names of the keys for their values.
fn written(node: Node) -> String {
    let mut steps = Vec::new();
    let mut next = Some(node);
    while let Some(at) = next {
        if at.kind().is_data() && at.parent().is_some() {
            let mut step = at.name().to_owned();
            for (place, key) in at.keys().enumerate() {
                let _ = if place == 0 { write!(step, " <{}>", key.name()) } else { write!(step, " {0} <{0}>", key.name()) };
            }
            steps.push(step);
        }
        next = at.parent();
    }
    steps.reverse();
    format!("/{}", steps.join(" "))
}

impl Takes<'_> {
    fn text(&self, most: usize) -> String {
        if let Some(names) = &self.names {
            return format!("name from {names}");
        }
        if !self.values.is_empty() {
            let more = self.values.len().saturating_sub(most);
            let shown = self.values[..self.values.len() - more].join("|");
            return if more > 0 { format!("{shown}|... {more} more") } else { shown };
        }
        let mut text = self.name.to_owned();
        for (what, limit) in [("", &self.range), ("length ", &self.length)] {
            if !limit.is_empty() {
                let _ = write!(text, " ({what}{limit})");
            }
        }
        text
    }
}

impl Entry<'_> {
    /// What it is and takes, in a line.
    fn text(&self, most: usize) -> String {
        let types: Vec<String> = self.types.iter().map(|one| one.text(most)).collect();
        let mut text = match self.kind {
            "leaf" => types.join(" or "),
            "leaf-list" => format!("[{}]", types.join(" or ")),
            kind => kind.to_owned(),
        };
        if self.mandatory {
            text += ", mandatory";
        }
        if !self.default.is_empty() {
            let _ = write!(text, ", default {}", self.default.join(" "));
        }
        if !self.units.is_empty() {
            let _ = write!(text, ", in {}", self.units);
        }
        text
    }
}

impl Found<'_> {
    /// The same as text: the path and all that is known of it, then a line for each child.
    pub fn text(&self) -> String {
        let mut out = format!("{}\n{}\n", self.path, self.entry.text(usize::MAX));
        for pattern in self.entry.types.iter().flat_map(|one| &one.patterns) {
            let _ = writeln!(out, "pattern: {pattern}");
        }
        for when in &self.entry.when {
            let _ = writeln!(out, "only when: {when}");
        }
        if !self.entry.instead_of.is_empty() {
            let _ = writeln!(out, "not together with: {}", self.entry.instead_of.join(", "));
        }
        if !self.entry.description.is_empty() {
            let _ = writeln!(out, "{}", self.entry.description);
        }
        if !self.children.is_empty() {
            out.push('\n');
        }
        for child in &self.children {
            let key = if self.entry.keys.contains(&child.name) { "key, " } else { "" };
            let _ = write!(out, "{}: {key}{}", child.name, child.text(MAX_NAMES));
            if !child.instead_of.is_empty() {
                let _ = write!(out, ", not together with {}", child.instead_of.join(", "));
            }
            let _ = if child.description.is_empty() { writeln!(out) } else { writeln!(out, " - {}", child.description) };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::schema;
    use rustyang::Modules;

    #[test]
    fn a_path_is_told_with_what_is_in_it() {
        let schema = schema();
        let text = |path: &str| find(Nos::Srlinux, schema.root(), path).map(|found| found.text());
        let interface = text("interface").unwrap();
        assert!(interface.starts_with("/interface <name>\nlist\n\nname: key, string - The name of the interface\nadmin-state: disable|enable - Whether the interface is up\n"), "{interface}");
        assert!(interface.contains("\nmtu: uint16 (1500..9500)\n") && interface.contains("\nsubinterface: list\n"), "{interface}");
        // State is not configured.
        assert!(!interface.contains("oper-state"), "{interface}");
        // The keys may be given or left out, and so may the value.
        let vlan = "/interface <name> subinterface <index> vlan <vlan> vlan\nuint16 (1..4094)\n";
        for path in ["interface subinterface vlan", "/ interface ethernet-1/1 subinterface 1 vlan 2 vlan", "/interface \"a b\" subinterface vlan 5"] {
            assert_eq!(text(path).as_deref(), Ok(vlan), "{path}");
        }
        // A key may be called as something in the list is.
        assert_eq!(text("interface ethernet subinterface 1 vlan 2 vlan").as_deref(), Ok(vlan));
        assert_eq!(text("interface description").unwrap(), "/interface <name> description\nstring\npattern: .*\\S.*\n");
        assert_eq!(text("interface x bogus"), Err("there is no 'bogus' in 'interface x'".to_owned()));
        assert_eq!(text("bogus"), Err("there is no 'bogus' in the top".to_owned()));
        assert!(text("").unwrap().contains("interface: list"));
    }

    #[test]
    fn choices_conditions_and_references_are_told() {
        let module = r#"module nokia-conf {
  namespace "urn:mini"; prefix c;
  container configure {
    list group { key "name"; leaf name { type string; } }
    container x {
      leaf of { type leafref { path "../../group/name"; } mandatory true; }
      choice how { case a { leaf one { type union { type uint8; type enumeration { enum none; } } default "none"; } leaf two { when "../one = 1"; type empty; } } leaf three { type boolean; units "dB"; } }
    }
  }
}"#;
        let schema = Modules::from_sources(&[("nokia-conf.yang", module)]).compile(|_| true);
        let found = |path: &str| find(Nos::Sros, schema.root(), path).unwrap();
        let x = found("/configure x").text();
        assert_eq!(x, "/configure x\ncontainer\n\nof: name from /configure/group/name, mandatory\none: uint8 (0..255) or none, default none, not together with three\nthree: true|false, in dB, not together with one, two\ntwo: empty, not together with three\n");
        assert_eq!(found("x two").text(), "/configure x two\nempty\nonly when: ../one = 1\nnot together with: three\n");
        let json = serde_json::to_value(found("x of")).unwrap();
        assert_eq!(json, serde_json::json!({"path": "/configure x of", "name": "of", "kind": "leaf", "mandatory": true, "types": [{"type": "leafref", "names": "/configure/group/name"}]}));
    }
}
