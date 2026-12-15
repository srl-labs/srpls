//! A document in braces as a flat one, and back.

use rustyang::{Node, NodeKind};
use std::collections::HashMap;

use crate::lang::{config_child, key_tokens, names_first_key, next_token, tokens, Brace, Nos, MAX_DEPTH};

/// The comments and blank lines a document starts with, and the rest of it.
fn preamble(nos: Nos, text: &str) -> (&str, &str) {
    let blank = |line: &&str| line.trim().is_empty() || nos.is_comment(line.trim());
    text.split_at(text.split_inclusive('\n').take_while(blank).map(str::len).sum())
}

/// The bytes of `text` that are outside of strings in quotes, with where they are.
fn unquoted(text: &str) -> impl Iterator<Item = (usize, u8)> + '_ {
    let mut quoted = false;
    text.bytes().enumerate().filter(move |&(_, byte)| {
        quoted ^= byte == b'"';
        !quoted && byte != b'"'
    })
}

/// A document in braces as a flat one: a line for each leaf, with the path of its blocks.
pub fn flatten(nos: Nos, text: &str) -> String {
    let (preamble, body) = preamble(nos, text);
    let lines: Vec<&str> = body.split('\n').collect();
    let (mut out, mut path, mut skipping, mut next) = (preamble.to_owned(), Vec::<&str>::new(), 0, 0);
    // For each open block, how long the path was before it and whether a line is in it.
    let mut blocks: Vec<(usize, bool)> = Vec::new();
    let mut emit = |path: &[&str], rest: &str| {
        out += nos.flat_prefix();
        path.iter().for_each(|token| out += &format!("{token} "));
        out += rest;
        out += "\n";
    };
    while next < lines.len() {
        let trimmed = lines[next].trim();
        next += 1;
        let Some(kind) = nos.brace(trimmed, &mut skipping) else { continue };
        if let Brace::Close(closed) = kind {
            for _ in 0..closed {
                let Some((depth, filled)) = blocks.pop() else { break };
                // A block with nothing in it is a line of its own.
                if let (false, Some((last, before))) = (filled, path.split_last()) {
                    emit(before, last);
                }
                path.truncate(depth);
            }
            continue;
        }
        if let Some(block) = blocks.last_mut() {
            block.1 = true;
        }
        match kind {
            Brace::List(leaf) => {
                let mut values = Vec::new();
                while next < lines.len() && lines[next].trim() != "]" {
                    values.extend(Some(lines[next].trim()).filter(|value| !value.is_empty()));
                    next += 1;
                }
                // The line that closes the list.
                next += 1;
                if !leaf.is_empty() && !values.is_empty() {
                    emit(&path, &format!("{leaf} [ {} ]", values.join(" ")));
                }
            }
            Brace::Text => {
                // The string runs to the next line with a quote.
                let mut whole = trimmed.to_owned();
                while next < lines.len() {
                    whole += "\n";
                    whole += lines[next];
                    next += 1;
                    if lines[next - 1].contains('"') {
                        break;
                    }
                }
                let (leaf, value) = next_token(&whole);
                if !value.is_empty() {
                    emit(&path, &format!("{leaf} {value}"));
                }
            }
            Brace::Inline(block) if !block.is_empty() => emit(&path, block),
            Brace::Open(block) if !block.is_empty() => {
                blocks.push((path.len(), false));
                let own = tokens(block);
                if path.len() + own.len() <= MAX_DEPTH {
                    path.extend(own);
                }
            }
            Brace::Leaf => emit(&path, trimmed),
            _ => {}
        }
    }
    out
}

/// What a flat line goes through, each block a name with the keys of its entry, and what it
/// sets there. With a schema the blocks are those it has, and what it does not know is taken
/// to be set; without one the last two tokens are, or what is in brackets and the name before.
fn split(body: &str, root: Option<Node>) -> (Vec<String>, String) {
    let Some(mut current) = root else {
        let bracket = unquoted(body).find(|&(_, byte)| byte == b'[').map_or(body.len(), |(at, _)| at);
        let (mut path, list) = (tokens(&body[..bracket]), &body[bracket..]);
        let set = path.split_off(path.len().saturating_sub(if list.is_empty() { 2 } else { 1 }).min(MAX_DEPTH));
        let blocks = path.iter().map(|token| (*token).to_owned()).collect();
        return (blocks, set.into_iter().chain(Some(list).filter(|list| !list.is_empty())).collect::<Vec<_>>().join(" "));
    };
    let (mut blocks, mut rest) = (Vec::new(), body.trim());
    while !rest.is_empty() {
        let (token, after) = next_token(rest);
        if matches!(token, "{" | "}") {
            rest = after;
            continue;
        }
        let Some(entry) = config_child(current, token) else { break };
        match entry.kind() {
            NodeKind::List => {
                let named = names_first_key(entry, next_token(after).0) as usize;
                let mut entry_tokens = vec![token];
                rest = after;
                for _ in 0..key_tokens(entry) + named {
                    if rest.is_empty() {
                        break;
                    }
                    let (key, after) = next_token(rest);
                    entry_tokens.push(key);
                    rest = after;
                }
                blocks.push(entry_tokens.join(" "));
            }
            NodeKind::Leaf | NodeKind::LeafList => return (blocks, if after.is_empty() { token.to_owned() } else { format!("{token} {after}") }),
            _ => {
                blocks.push(token.to_owned());
                rest = after;
            }
        }
        current = entry;
    }
    (blocks, rest.to_owned())
}

/// A block of the document that is written: its name, the blocks in it and what is set in it.
#[derive(Default)]
struct Tree {
    name: String,
    blocks: Vec<usize>,
    leaves: Vec<String>,
}

/// A flat document as one in braces. The schema tells the keys of a list entry from what is in
/// it; without one the path of a line is taken to be all containers.
pub fn unflatten(nos: Nos, text: &str, root: Option<Node>) -> String {
    let (preamble, body) = preamble(nos, text);
    let lines: Vec<&str> = body.split('\n').collect();
    // The blocks, the first of them the document, and where each is by its parent and its name.
    let (mut trees, mut places) = (vec![Tree::default()], HashMap::<(usize, String), usize>::new());
    let mut next = 0;
    while next < lines.len() {
        let trimmed = lines[next].trim();
        next += 1;
        if trimmed.is_empty() || nos.is_comment(trimmed) {
            continue;
        }
        let Some(body) = nos.flat_body(trimmed) else { continue };
        // A string may run over the next lines, to the one with the closing quote.
        let mut body = body.trim().to_owned();
        if body.matches('"').count() % 2 != 0 {
            while next < lines.len() {
                body += "\n";
                body += lines[next];
                next += 1;
                if lines[next - 1].contains('"') {
                    break;
                }
            }
        }
        let (blocks, leaf) = split(&body, root);
        let mut at = 0;
        for name in blocks {
            at = *places.entry((at, name.clone())).or_insert_with(|| {
                trees.push(Tree { name, ..Tree::default() });
                let block = trees.len() - 1;
                trees[at].blocks.push(block);
                block
            });
        }
        if !leaf.is_empty() {
            trees[at].leaves.push(leaf);
        }
    }

    fn write(trees: &[Tree], at: usize, indent: &str, out: &mut String) {
        for &block in &trees[at].blocks {
            let (tree, inner) = (&trees[block], format!("{indent}    "));
            *out += &format!("{indent}{} {{\n", tree.name);
            for leaf in &tree.leaves {
                // The values of a leaf-list are a line each.
                let bracket = |mark: u8| unquoted(leaf).filter(move |&(_, byte)| byte == mark).map(|(at, _)| at);
                match (bracket(b'[').next(), bracket(b']').last()) {
                    (Some(open), Some(close)) if open < close => {
                        *out += &format!("{inner}{} [\n", leaf[..open].trim());
                        tokens(&leaf[open + 1..close]).iter().for_each(|value| *out += &format!("{inner}    {value}\n"));
                        *out += &format!("{inner}]\n");
                    }
                    _ => *out += &format!("{inner}{leaf}\n"),
                }
            }
            write(trees, block, &inner, out);
            *out += &format!("{indent}}}\n");
        }
    }
    let mut out = preamble.to_owned();
    write(&trees, 0, "", &mut out);
    // What is in no block is kept as it is.
    trees[0].leaves.iter().for_each(|leaf| out += &format!("{leaf}\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::schema;

    const BRACE: &str = "# version=1.0.0\n\ninterface ethernet-1/1 {\n    admin-state enable\n    description \"a { b\n  c\"\n    ethernet {\n        lanes [\n            1\n            2\n        ]\n    }\n    subinterface 1 vlan 2 {\n    }\n}\ninterface ethernet-1/2 {\n    mtu 9000\n}\n";
    const FLAT: &str = "# version=1.0.0\n\nset / interface ethernet-1/1 admin-state enable\nset / interface ethernet-1/1 description \"a { b\n  c\"\nset / interface ethernet-1/1 ethernet lanes [ 1 2 ]\nset / interface ethernet-1/1 subinterface 1 vlan 2\nset / interface ethernet-1/2 mtu 9000\n";

    #[test]
    fn a_document_is_flattened_and_back() {
        assert_eq!(flatten(Nos::Srlinux, BRACE), FLAT);
        assert_eq!(unflatten(Nos::Srlinux, FLAT, Some(schema().root())), BRACE);
        assert_eq!(unflatten(Nos::Sros, "/{ interface x }\n", Some(schema().root())), "interface x {\n}\n");
        assert_eq!(flatten(Nos::Sros, "a {\n    b \"x\" { }\n    persistent-indices {\n        c {\n        }\n    }\n}\n"), "/a b \"x\"\n");
        assert_eq!(flatten(Nos::Sros, "# only\n"), "# only\n");
    }

    #[test]
    fn without_a_schema_the_last_two_tokens_are_set() {
        let flat = "/configure router \"Base\" interface \"a\" port 1/1/1\n/configure router \"Base\" bgp family [ipv4 ipv6]\n/configure\n";
        let want = "configure {\n    router {\n        \"Base\" {\n            interface {\n                \"a\" {\n                    port 1/1/1\n                }\n            }\n            bgp {\n                family [\n                    ipv4\n                    ipv6\n                ]\n            }\n        }\n    }\n}\nconfigure\n";
        assert_eq!(unflatten(Nos::Sros, flat, None), want);
        // What the schema does not know is set where it stops.
        assert_eq!(unflatten(Nos::Srlinux, "/interface x bogus 1 2\n/bogus", Some(schema().root())), "interface x {\n    bogus 1 2\n}\nbogus\n");
    }
}
