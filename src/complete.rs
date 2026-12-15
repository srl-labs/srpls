//! What can be typed at a position of a document, and what is known of the word at one.

use rustyang::{BaseType, Node, NodeKind, Type};
use serde_json::{json, Value};

use crate::lang::{config_child, is_leaf, key_tokens, line_at, schema_path, span, Format, Nos};
use crate::srlinux;

// The kinds of completion item of the protocol that are used.
const CLASS: u8 = 7;
const MODULE: u8 = 9;
const PROPERTY: u8 = 10;
const VALUE: u8 = 12;
const KEYWORD: u8 = 14;
const SNIPPET: u8 = 15;
const ENUM_MEMBER: u8 = 20;

const MAX_NUMBERS: i128 = 10_000;

/// The most numbers that one answer has. The client asks again as more of the number is typed.
const MAX_LISTED: usize = 256;
const OPERATOR: u8 = 24;

/// Where a path of tokens leads from a node: the node whose children can follow, which is none
/// after a leaf or among the keys of a list entry, and the last node that a token names.
fn walk<'a>(start: Node<'a>, tokens: &[&str]) -> (Option<Node<'a>>, Option<Node<'a>>) {
    let (mut current, mut last, mut i) = (start, None, 0);
    while i < tokens.len() {
        let Some(entry) = config_child(current, tokens[i]) else { break };
        last = Some(entry);
        i += 1;
        match entry.kind() {
            NodeKind::List if i + key_tokens(entry) > tokens.len() => return (None, last),
            NodeKind::List => i += key_tokens(entry),
            NodeKind::Leaf | NodeKind::LeafList => return (None, last),
            _ => {}
        }
        current = entry;
    }
    (Some(current), last)
}

fn is_string(ty: Type) -> bool {
    ty.base() == BaseType::String || ty.members().any(|member| member.base() == BaseType::String)
}

/// The items of a completion at byte `at` of line `number`, or null when nothing can be said.
pub fn complete(nos: Nos, text: &str, root: Node, number: usize, at: usize) -> Value {
    let context = nos.context(text, number, at);
    let line = text.split('\n').nth(number).unwrap_or("");
    let prefix = context.prefix;
    // An item takes the place of what is typed of it.
    let start = span(line, prefix).filter(|_| !prefix.is_empty()).map_or(at, |(start, _)| start);
    let range = crate::range(line, number, start, at.max(start));
    let item = |label: &str, kind: u8, insert: String| json!({"label": label, "kind": kind, "textEdit": {"range": range, "newText": insert}});

    let (Some(children), parent) = walk(root, &context.parents) else { return Value::Null };
    if parent.is_some_and(is_leaf) {
        return Value::Null;
    }
    let (after, last) = walk(children, &context.tokens);
    if context.format == Format::Flat && !context.leader && context.tokens.is_empty() && prefix.is_empty() {
        return json!([item("/", OPERATOR, "/".to_owned())]);
    }

    // The values of a type: the names of an enumeration or of identities, the numbers of a
    // range that is not too long, or else a hint of what the type is.
    fn of_type(ty: Type, prefix: &str, item: &dyn Fn(&str, u8, String) -> Value, out: &mut Vec<Value>) {
        let names = |names: &mut dyn Iterator<Item = &str>, kind: u8, out: &mut Vec<Value>| {
            out.extend(names.filter(|name| name.starts_with(prefix)).map(|name| item(name, kind, name.to_owned())));
        };
        match ty.base() {
            BaseType::Enumeration | BaseType::IdentityRef if ty.names().next().is_some() => return names(&mut crate::check::names(ty).into_iter(), ENUM_MEMBER, out),
            BaseType::Boolean => return names(&mut ["true", "false"].into_iter(), VALUE, out),
            BaseType::Union => return ty.members().for_each(|member| of_type(member, prefix, item, out)),
            _ => {}
        }
        use BaseType::*;
        let named = ty.name() != ty.base().name() || matches!(ty.base(), String | Int8 | Int16 | Int32 | Int64 | Uint8 | Uint16 | Uint32 | Uint64 | Decimal64 | Binary | LeafRef | Empty);
        let label = format!("<{}>", ty.name());
        if named && label.starts_with(prefix) {
            let mut hint = item(&label, SNIPPET, if is_string(ty) { "\"\" ".to_owned() } else { std::string::String::new() });
            (hint["detail"], hint["filterText"], hint["sortText"]) = (json!(format!("Type: {}", ty.name())), json!(label), json!("0"));
            if !ty.range().is_empty() {
                hint["detail"] = json!(format!("Type: {}, {}", ty.name(), crate::check::ranges(ty)));
            }
            out.push(hint);
        }
        let count: i128 = ty.range().iter().map(|(low, high)| high - low + 1).sum();
        if ty.base() != Decimal64 && count <= MAX_NUMBERS {
            let numbers = ty.range().iter().flat_map(|&(low, high)| low..=high).map(|number| number.to_string());
            for (place, number) in numbers.enumerate().filter(|(_, number)| number.starts_with(prefix)).take(MAX_LISTED) {
                let mut value = item(&number, VALUE, number.clone());
                // Clients sort by text, which puts 10 before 9.
                value["sortText"] = json!(format!("{place:05}"));
                out.push(value);
            }
        }
    }
    // The values of a leaf, those that the schema does not list first.
    let values = |leaf: Option<Node>, hints: &[&str], detail: &str, quoted: bool| {
        let mut out = Vec::new();
        for (place, hint) in hints.iter().enumerate().filter(|(_, hint)| hint.starts_with(prefix) || format!("\"{hint}").starts_with(prefix)) {
            let mut value = item(hint, VALUE, if quoted { format!("\"{hint}\" ") } else { format!("{hint} ") });
            value["sortText"] = json!(format!("0{place}"));
            if !detail.is_empty() {
                value["detail"] = json!(detail);
            }
            if let Some(description) = leaf.map(|leaf| leaf.description()).filter(|description| !description.is_empty()) {
                value["documentation"] = json!({"kind": "markdown", "value": description});
            }
            out.push(value);
        }
        if let Some(ty) = leaf.and_then(|leaf| leaf.ty()) {
            of_type(ty, prefix, &item, &mut out);
            // A type of a union may come twice.
            let mut seen = std::collections::HashSet::new();
            out.retain(|value| seen.insert(value["label"].as_str().unwrap_or("").to_owned()));
        }
        out
    };
    let keywords = |node: Node| {
        let mut out: Vec<Value> = (node.children().filter(|child| child.is_config() && child.name().starts_with(prefix)))
            .map(|child| {
                let name = child.name();
                let mut keyword = match child.kind() {
                    NodeKind::List => item(name, CLASS, format!("{name} ")),
                    NodeKind::Leaf | NodeKind::LeafList => item(name, PROPERTY, format!("{name} ")),
                    _ if context.format == Format::Flat => item(name, MODULE, format!("{name} ")),
                    _ => {
                        let mut block = item(name, MODULE, format!("{name} {{\n{0}\t$0\n{0}}}", context.indent));
                        block["insertTextFormat"] = json!(2);
                        block
                    }
                };
                if !child.description().is_empty() {
                    keyword["detail"] = json!(child.description());
                }
                keyword
            })
            .collect();
        out.sort_by(|a, b| a["label"].as_str().cmp(&b["label"].as_str()));
        out.dedup_by(|a, b| a["label"] == b["label"]);
        out
    };

    let path = last.map(schema_path).unwrap_or_default();
    let (hints, detail) = (nos.hints(&path, text), nos.hint_detail(&path, text));
    let items = match (last, after) {
        (Some(leaf), _) if is_leaf(leaf) => values(Some(leaf), &hints, detail, leaf.ty().is_some_and(is_string)),
        (Some(list), None) if list.kind() == NodeKind::List => {
            // The key that is being typed: the value of the first, then the name and the value
            // of each other one.
            let typed = context.tokens.iter().position(|token| *token == list.name()).map_or(0, |at| context.tokens.len() - at - 1);
            let (place, on_name) = (typed.div_ceil(2), typed > 0 && typed % 2 == 1);
            let key = list.keys().nth(place);
            let name = key.map_or("key", |key| key.name());
            if list.keys().next().is_some() && key.is_none() {
                return Value::Null;
            }
            if on_name {
                return json!(if name.starts_with(prefix) { vec![item(name, KEYWORD, format!("{name} "))] } else { vec![] });
            }
            let quoted = nos.quotes_keys() && key.and_then(|key| key.ty()).is_some_and(is_string);
            let mut out = if place == 0 { values(key, &hints, detail, quoted) } else { values(key, &[], "", quoted) };
            let label = format!("<{name}>");
            if label.starts_with(prefix) {
                let mut hint = item(&label, SNIPPET, if quoted { "\"\" ".to_owned() } else { String::new() });
                let described = key.map(|key| key.description()).filter(|description| !description.is_empty());
                (hint["detail"], hint["filterText"], hint["sortText"]) = (json!(described.map_or(format!("List key: {name}"), str::to_owned)), json!(label), json!("1"));
                out.push(hint);
            }
            out
        }
        (_, after) => keywords(after.unwrap_or(children)),
    };
    match items.len() {
        0..MAX_LISTED => Value::Array(items),
        _ => json!({"isIncomplete": true, "items": items}),
    }
}

/// The word at byte `at` of a line, without its quotes, and where it is. Spaces and braces
/// stand between words.
fn word_at(line: &str, at: usize) -> Option<(&str, usize, usize)> {
    let boundary = |byte: &u8| matches!(byte, b' ' | b'\t' | b'{' | b'}');
    let (bytes, at) = (line.as_bytes(), at.min(line.len()));
    let mut start = bytes[..at].iter().rposition(boundary).map_or(0, |found| found + 1);
    let mut end = bytes[at..].iter().position(boundary).map_or(line.len(), |found| at + found);
    if bytes.get(start) == Some(&b'"') {
        start += 1;
    }
    if end > start && bytes[end - 1] == b'"' {
        end -= 1;
    }
    (start < end).then(|| (&line[start..end], start, end))
}

/// What is known of the word at byte `at` of line `number`, as a hover of the protocol.
pub fn hover(nos: Nos, text: &str, root: Node, number: usize, at: usize) -> Option<Value> {
    let lines = nos.parse(text, Some(root));
    let line = line_at(&lines, number)?;
    let (word, start, end) = word_at(line.text, at)?;

    // The node that the word names, or is a key of; else the last one that the line names.
    let (mut current, mut found, mut i) = (root, None, 0);
    while let Some(entry) = line.tokens.get(i).and_then(|token| config_child(current, token)) {
        found = Some(entry);
        let keys = if entry.kind() == NodeKind::List { key_tokens(entry) } else { 0 };
        if line.tokens[i..].iter().take(1 + keys).any(|token| *token == word) || is_leaf(entry) {
            break;
        }
        (i, current) = (i + 1 + keys, entry);
    }
    let node = found?;
    let type_name = node.ty().map(|ty| ty.name());
    let mut parts = Vec::new();
    if let (true, true, Some(type_name)) = (is_leaf(node), line.leaf_value == word, type_name) {
        parts.extend([format!("Value for **{}**", node.name()), format!("Type: *{type_name}*")]);
    } else {
        let kind = match (node.kind(), type_name) {
            (NodeKind::List, _) => "list".to_owned(),
            (NodeKind::Leaf | NodeKind::LeafList, Some(type_name)) => format!("leaf ({type_name})"),
            (NodeKind::Leaf | NodeKind::LeafList, None) => "leaf".to_owned(),
            _ => "container".to_owned(),
        };
        parts.push(format!("**{}** — *{kind}*", node.name()));
    }
    if !node.description().is_empty() {
        parts.push(node.description().to_owned());
    }
    // An interface of SR Linux is shown on the front panel of its platform.
    if nos == Nos::Srlinux && node.kind() == NodeKind::List {
        parts.extend(srlinux::front_panel(word, text));
    }
    Some(json!({"contents": {"kind": "markdown", "value": parts.join("\n\n")}, "range": crate::range(line.text, number, start, end)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::schema;

    fn labels(nos: Nos, text: &str, number: usize, at: usize) -> Vec<String> {
        let items = complete(nos, text, schema().root(), number, at);
        items.get("items").unwrap_or(&items).as_array().map_or_else(Vec::new, |items| items.iter().map(|item| item["label"].as_str().unwrap().to_owned()).collect())
    }

    #[test]
    fn names_values_and_keys_are_completed() {
        let text = "interface ethernet-1/1 {\n    \n    admin-state en\n    ethernet {\n        \n    }\n    subinterface 1 \n    flag \n    mtu \n}\ninterface \ninterface x {\n    }\n";
        let nos = Nos::Srlinux;
        assert_eq!(labels(nos, text, 1, 4), ["admin-state", "description", "ethernet", "flag", "mtu", "name", "ratio", "subinterface"]);
        assert_eq!(labels(nos, text, 2, 18), ["enable"]);
        assert_eq!(labels(nos, text, 4, 8), ["lanes", "port-speed"]);
        // The name of the second key, then its value.
        assert_eq!(labels(nos, text, 6, 19), ["vlan"]);
        let vlans = labels(nos, "interface x {\n    subinterface 1 vlan \n", 1, 24);
        assert_eq!((vlans.len(), &vlans[..2], &vlans[256..]), (258, &["<uint16>".to_owned(), "1".to_owned()][..], &["256".to_owned(), "<vlan>".to_owned()][..]));
        // A longer range is not listed.
        assert_eq!(labels(nos, "interface x {\n    subinterface \n", 1, 17), ["0", "<uint32>", "<index>"]);
        assert_eq!(labels(nos, text, 7, 9), ["true", "false"]);
        // A long list is cut, and the rest of it comes as more is typed.
        let mtu = complete(nos, text, schema().root(), 8, 8);
        assert_eq!((&mtu["isIncomplete"], &mtu["items"][0]["detail"]), (&json!(true), &json!("Type: uint16, 1500..9500")));
        assert_eq!(labels(nos, "interface x {\n    mtu 950\n", 1, 11), ["9500"]);
        // The interfaces of the platform come before what the type of the key says.
        let keys = labels(nos, text, 10, 10);
        assert_eq!((&keys[1], &keys[keys.len() - 2..]), (&"ethernet-1/1".to_owned(), &["<string>".to_owned(), "<name>".to_owned()][..]));
        // On the line that closes a block, what its parent takes.
        assert_eq!(labels(nos, text, 12, 4), ["interface"]);

        let items = complete(nos, text, schema().root(), 1, 4);
        assert_eq!(items[2]["textEdit"], json!({"range": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 4}}, "newText": "ethernet {\n    \t$0\n    }"}));
        assert_eq!((&items[2]["insertTextFormat"], &items[0]["detail"]), (&json!(2), &json!("Whether the interface is up")));
        let edit = &complete(nos, text, schema().root(), 2, 18)[0]["textEdit"];
        assert_eq!(edit, &json!({"range": {"start": {"line": 2, "character": 16}, "end": {"line": 2, "character": 18}}, "newText": "enable"}));
    }

    #[test]
    fn flat_lines_are_completed_from_the_root() {
        let nos = Nos::Srlinux;
        assert_eq!(labels(nos, "/interface x\n", 1, 0), ["/"]);
        assert_eq!(labels(nos, "/interface x\n/", 1, 1), ["interface"]);
        assert_eq!(labels(nos, "set / interface ethernet-1/1 admin-state ", 0, 41), ["disable", "enable"]);
        assert_eq!(labels(nos, "/interface x m", 0, 14), ["mtu"]);
        // In the brackets of a leaf-list its values, and nothing after them.
        let list = "/interface x ethernet lanes [ 1 25 ] ";
        assert_eq!([30, 32, 34, 37].map(|at| labels(nos, list, 0, at).len()), [257, 257, 7, 0]);
        assert_eq!(complete(nos, list, schema().root(), 0, 34)[0]["textEdit"]["range"]["start"]["character"], 32);
        // A string key of SR OS is written in quotes.
        let name = &complete(Nos::Sros, "/interface ", schema().root(), 0, 11)[0];
        assert_eq!((&name["label"], &name["textEdit"]["newText"]), (&json!("<string>"), &json!("\"\" ")));
    }

    #[test]
    fn a_hover_says_what_a_word_is() {
        let text = "interface ethernet-1/1 {\n    admin-state enable\n    subinterface 1 vlan 2 {\n    }\n}\n";
        let said = |number, at| hover(Nos::Srlinux, text, schema().root(), number, at).map(|hover| (hover["contents"]["value"].as_str().unwrap().to_owned(), hover["range"]["start"]["character"].as_u64().unwrap()));
        assert_eq!(said(1, 6), Some(("**admin-state** — *leaf (enumeration)*\n\nWhether the interface is up".to_owned(), 4)));
        assert_eq!(said(1, 20), Some(("Value for **admin-state**\n\nType: *enumeration*\n\nWhether the interface is up".to_owned(), 16)));
        assert_eq!(said(2, 24), Some(("**subinterface** — *list*".to_owned(), 24)));
        assert_eq!(said(3, 4), None);
        let panel = said(0, 12).unwrap().0;
        assert!(panel.starts_with("**interface** — *list*\n\n![7220-IXR-D2L](data:image/svg+xml;base64,"), "{panel}");
        assert_eq!(word_at("a \"b c\" {", 4), Some(("b", 3, 4)));
    }
}
