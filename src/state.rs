//! The state that belongs to a part of the configuration. On SR OS the state tree has the shape of
//! the configuration tree, under `/state` in place of `/configure`. On SR Linux they are one tree.

use regex::Regex;
use rustyang::{BaseType, Node, NodeKind, Type};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

use crate::check::{lengths, names, ranges};
use crate::lang::Nos;

/// A step of a state path: its name, and then its keys in brackets, which may have slashes.
static STEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/([^/\[]+)(?:\[[^\]]*\])*").unwrap());

/// Follows the tokens of a config path (the name of a list, the values of its keys) down the state
/// tree, which is at `top`, as far as it goes. Gives the node it gets to, its path with the
/// values of the keys and with `*` for them, and how many tokens it took. `on_list` gets both
/// paths at each list entry.
fn resolve<'a>(state: Node<'a>, top: &str, tokens: &[&str], mut on_list: impl FnMut(&str, &str)) -> (Node<'a>, String, String, usize) {
    let (mut node, mut real, mut wild, mut i) = (state, top.to_owned(), top.to_owned(), 0);
    while i < tokens.len() {
        let name = tokens[i].strip_prefix('/').unwrap_or(tokens[i]);
        let Some(child) = node.child(name) else { break };
        node = child;
        real += &format!("/{name}");
        wild += &format!("/{name}");
        if node.kind() == NodeKind::List {
            // The keys are written `v1 k2 v2`, and some lists name the first one too, as in
            // `mep md-admin-name "d" ma-admin-name "a"`.
            let keys = node.keys().count();
            for (place, key) in node.keys().enumerate() {
                if tokens.get(i + 1) == Some(&key.name()) && (place > 0 || keys > 1) {
                    i += 1;
                }
                if i + 1 >= tokens.len() {
                    return (node, real, wild, tokens.len());
                }
                i += 1;
                real += &format!("[{}={}]", key.name(), tokens[i].trim_matches('"'));
                wild += &format!("[{}=*]", key.name());
            }
            on_list(&real, &wild);
        }
        i += 1;
    }
    (node, real, wild, i)
}

/// The state leaves under a node, each as its path and the name of its type, sorted by name at each
/// level. A list has `*` for its keys, and the type of a leaf-list ends in `[]`.
fn leaves(node: Node, prefix: &str, out: &mut Vec<(String, String)>) {
    let mut children: Vec<Node> = node.schema_children().collect();
    children.sort_by_key(|child| child.name());
    for child in children {
        let path = format!("{prefix}/{}", child.name());
        let type_name = child.ty().map_or("", |ty| ty.name());
        match child.kind() {
            // Choices and cases are not in the path of what is in them.
            NodeKind::Choice | NodeKind::Case => leaves(child, prefix, out),
            NodeKind::Leaf | NodeKind::LeafList if child.is_config() => {}
            NodeKind::Leaf => out.push((path, type_name.to_owned())),
            NodeKind::LeafList => out.push((path, format!("{type_name}[]"))),
            NodeKind::List => leaves(child, &child.keys().fold(path, |path, key| format!("{path}[{}=*]", key.name())), out),
            NodeKind::Container => leaves(child, &path, out),
            _ => {}
        }
    }
}

/// The state leaves of the object that a config path names, with their types:
/// `configure port 1/1/c1/1` has `/state/port[port-id=1/1/c1/1]/oper-state`. A list further
/// down has `*` for its keys, and comes again for each of its entries that the config has under
/// the object, which `below` are the paths of.
pub fn paths(nos: Nos, root: Node, tokens: &[&str], below: &[&[&str]]) -> Result<Value, String> {
    // The word `configure` stands for `/state`.
    let (state, top, skip) = match nos {
        Nos::Sros => (root.child("state").ok_or("no state model")?, "/state", 1),
        Nos::Srlinux => (root, "", 0),
    };
    let (node, real, wild, taken) = resolve(state, top, tokens.get(skip..).unwrap_or_default(), |_, _| {});
    let taken = taken + skip;
    if taken < tokens.len() {
        return Err(format!("/{} has no state", tokens[..=taken].join(" ")));
    }
    let mut found = Vec::new();
    leaves(node, &real, &mut found);

    // Each list entry under the object, as the path its leaves have with `*`, and as it is.
    let (mut entries, mut seen) = (Vec::new(), HashSet::new());
    for path in below {
        resolve(state, top, path.get(skip..).unwrap_or_default(), |entry, with_stars| {
            if entry.len() > real.len() && seen.insert(entry.to_owned()) {
                entries.push((format!("{real}{}", with_stars.get(wild.len()..).unwrap_or("")), entry.to_owned()));
            }
        });
    }
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    let of_entries: Vec<(String, &str)> = (entries.iter())
        .flat_map(|(with_stars, entry)| {
            let under = format!("{with_stars}/");
            found.iter().filter_map(move |(path, ty)| Some((format!("{entry}/{}", path.strip_prefix(&under)?), ty.as_str())))
        })
        .collect();
    let all = found.iter().map(|(path, ty)| (path.as_str(), ty.as_str())).chain(of_entries.iter().map(|(path, ty)| (path.as_str(), *ty)));
    Ok(all.map(|(path, ty)| json!({"path": path, "type": ty})).collect())
}

/// What values a type takes. A union has its types.
fn describe(ty: Type) -> Value {
    let mut out = json!({"name": ty.name(), "base": ty.base().name()});
    if !ranges(ty).is_empty() {
        out["range"] = json!(ranges(ty));
    }
    if !ty.length().is_empty() {
        out["length"] = json!(lengths(ty));
    }
    let lists: [(&str, Vec<Value>); 3] = [
        ("patterns", ty.patterns().map(Value::from).collect()),
        ("enums", names(ty).into_iter().filter(|_| matches!(ty.base(), BaseType::Enumeration | BaseType::Bits)).map(Value::from).collect()),
        ("union", ty.members().map(describe).collect()),
    ];
    for (name, values) in lists {
        if !values.is_empty() {
            out[name] = json!(values);
        }
    }
    if ty.fraction_digits() > 0 {
        out["fractionDigits"] = json!(ty.fraction_digits());
    }
    if let Some(path) = ty.leafref_path() {
        out["leafref"] = json!(path);
    }
    out
}

/// What a state path is: its description, and for a leaf its units, its defaults and its type.
pub fn leaf(root: Node, path: &str) -> Result<Value, String> {
    let mut steps = STEP.captures_iter(path).map(|step| step.get(1).map_or("", |name| name.as_str()));
    let first = steps.next().and_then(|name| root.child(name));
    let node = first.and_then(|first| steps.try_fold(first, |node, name| node.child(name))).ok_or(format!("{path} is not in the state model"))?;
    let mut out = json!({});
    if !node.description().is_empty() {
        out["description"] = json!(node.description());
    }
    if let Some(ty) = node.ty() {
        out["type"] = describe(ty);
        if !node.units().is_empty() {
            out["units"] = json!(node.units());
        }
        if node.defaults().next().is_some() {
            out["default"] = node.defaults().collect();
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::sros_state;

    fn has(found: &Value, path: &str) -> bool {
        found.as_array().unwrap().iter().any(|leaf| leaf["path"] == path)
    }

    #[test]
    fn a_config_path_has_its_state() {
        let Some(schema) = sros_state() else { return };
        let root = schema.root();
        let wanted: [(&[&str], &str); 4] = [
            (&["configure", "port", "1/1/c1/1"], "/state/port[port-id=1/1/c1/1]/oper-state"),
            (&["configure", "router", "\"Base\"", "interface", "\"to-r2\""], "/state/router[router-name=Base]/interface[interface-name=to-r2]/oper-state"),
            (
                &["configure", "service", "vprn", "\"bng\"", "subscriber-interface", "\"sub-1\"", "group-interface", "\"grp-1\""],
                "/state/service/vprn[service-name=bng]/subscriber-interface[interface-name=sub-1]/group-interface[group-interface-name=grp-1]/oper-state",
            ),
            (&["configure", "service", "vprn", "\"v1\"", "bgp", "neighbor", "\"10.0.0.1\""], "/state/service/vprn[service-name=v1]/bgp/neighbor[ip-address=10.0.0.1]/statistics/session-state"),
        ];
        for (tokens, want) in wanted {
            assert!(has(&paths(Nos::Sros, root, tokens, &[]).unwrap(), want), "{tokens:?} has no {want}");
        }
        let port = paths(Nos::Sros, root, &["configure", "port", "1/1/c1/1"], &[]).unwrap();
        assert!(port.as_array().unwrap().contains(&json!({"path": "/state/port[port-id=1/1/c1/1]/oper-state", "type": "port-oper-state"})));
        assert_eq!(paths(Nos::Sros, root, &["configure", "nope"], &[]), Err("/configure nope has no state".to_owned()));

        // The keys of an entry are written `v1 k2 v2`, and some lists name the first one too.
        let mep = ["configure", "service", "vpls", "\"x\"", "sap", "1/1/c1/1:1", "eth-cfm", "mep", "md-admin-name", "\"d\"", "ma-admin-name", "\"a\"", "mep-id", "1"];
        let first = paths(Nos::Sros, root, &mep, &[]).unwrap()[0]["path"].as_str().unwrap().to_owned();
        assert!(first.starts_with("/state/service/vpls[service-name=x]/sap[sap-id=1/1/c1/1:1]/eth-cfm/mep[md-admin-name=d][ma-admin-name=a][mep-id=1]/"), "{first}");
    }

    /// A list under the object has `*` for its keys, and comes again for each entry that the
    /// config has.
    #[test]
    fn the_entries_of_the_config_have_their_state() {
        let Some(schema) = sros_state() else { return };
        let root = schema.root();
        let object = ["configure", "service", "vprn", "\"bng\"", "subscriber-interface", "\"sub-1\""];
        let group = |name: &'static str| object.iter().copied().chain(["group-interface", name]).collect::<Vec<_>>();
        let sap = group("\"grp-1\"").into_iter().chain(["sap", "1/1/c1/1:100.10"]).collect::<Vec<_>>();
        let found = paths(Nos::Sros, root, &object, &[&group("\"grp-1\""), &sap, &group("\"grp-2\"")]).unwrap();
        let sub = "/state/service/vprn[service-name=bng]/subscriber-interface[interface-name=sub-1]";
        for want in [
            "/group-interface[group-interface-name=*]/oper-state",
            "/group-interface[group-interface-name=grp-1]/oper-state",
            "/group-interface[group-interface-name=grp-2]/oper-state",
            "/group-interface[group-interface-name=grp-1]/sap[sap-id=*]/oper-state",
            "/group-interface[group-interface-name=grp-1]/sap[sap-id=1/1/c1/1:100.10]/oper-state",
        ] {
            assert!(has(&found, &format!("{sub}{want}")), "no {want}");
        }
        // The SAP of one entry is not in the other.
        assert!(!has(&found, &format!("{sub}/group-interface[group-interface-name=grp-2]/sap[sap-id=1/1/c1/1:100.10]/oper-state")));
    }

    #[test]
    fn a_state_path_is_described() {
        let Some(schema) = sros_state() else { return };
        let root = schema.root();
        let state = leaf(root, "/state/port[port-id=1/1/c1/1]/oper-state").unwrap();
        assert_eq!(state["type"]["base"], "enumeration");
        assert!(state["type"]["enums"].as_array().unwrap().contains(&json!("up")) && state["description"].is_string(), "{state}");
        let bgp = leaf(root, "/state/service/vprn[service-name=x]/bgp").unwrap();
        assert!(bgp["description"].is_string() && bgp.get("type").is_none(), "{bgp}");
        assert_eq!(leaf(root, "/state/port[port-id=1/1/c1/1]/nope"), Err("/state/port[port-id=1/1/c1/1]/nope is not in the state model".to_owned()));
        for path in ["", "nope", "/port/oper-state"] {
            assert_eq!(leaf(root, path), Err(format!("{path} is not in the state model")));
        }
    }
}
