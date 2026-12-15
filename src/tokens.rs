//! Semantic tokens: what each word of a document is in the schema.

use rustyang::{Node, NodeKind};

use crate::lang::{config_child, key_tokens, line_at, span, Format, Line, Nos};

/// The types of token, as the client is told them at the start. The server counts them from 0:
/// a container, a list, a leaf, a key of a list entry, a value, a string that runs over lines
/// and a comment.
pub const TYPES: [&str; 7] = ["keyword", "type", "property", "string", "number", "string", "comment"];

const CONTAINER: u32 = 0;
const LIST: u32 = 1;
const LEAF: u32 = 2;
const KEY: u32 = 3;
const VALUE: u32 = 4;
const STRING: u32 = 5;
const COMMENT: u32 = 6;

/// Tokens as the protocol has them: five numbers each, with the line and the start as the
/// distance from the token before.
#[derive(Default)]
struct Encoder {
    data: Vec<u32>,
    line: usize,
    start: usize,
}

impl Encoder {
    /// Adds `part` of line `number`, which is `line`.
    fn add(&mut self, number: usize, line: &str, part: &str, kind: u32) {
        let Some((start, end)) = span(line, part).filter(|(start, end)| start < end) else { return };
        // The protocol counts in UTF-16.
        let units = |from: usize, to: usize| if line.is_ascii() { to - from } else { line[from..to].encode_utf16().count() };
        let (start, length) = (units(0, start), units(start, end));
        let from = if number == self.line { self.start } else { 0 };
        self.data.extend([number.saturating_sub(self.line) as u32, start.saturating_sub(from) as u32, length as u32, kind, 0]);
        (self.line, self.start) = (number, start);
    }

    /// The names, keys and values of the first `limit` words of `rest`, which is part of `line`,
    /// from `current` down. The value of a leaf is all that follows it.
    fn path(&mut self, number: usize, line: &str, mut rest: &str, mut current: Node, mut limit: usize) {
        fn next<'a>(rest: &mut &'a str, limit: &mut usize) -> Option<&'a str> {
            *rest = rest.trim_start_matches([' ', '\t']);
            let token = word(rest).filter(|token| !token.is_empty() && *limit > 0)?;
            (*rest, *limit) = (&rest[token.len()..], *limit - 1);
            Some(token)
        }
        while let Some(token) = next(&mut rest, &mut limit) {
            if matches!(token, "{" | "}") {
                continue;
            }
            let Some(entry) = config_child(current, token) else {
                self.add(number, line, token, VALUE);
                continue;
            };
            match entry.kind() {
                NodeKind::List => {
                    self.add(number, line, token, LIST);
                    for _ in 0..key_tokens(entry) {
                        let Some(key) = next(&mut rest, &mut limit) else { break };
                        self.add(number, line, key, KEY);
                    }
                }
                NodeKind::Leaf | NodeKind::LeafList => {
                    self.add(number, line, token, LEAF);
                    let value = rest.trim();
                    return self.add(number, line, value.strip_suffix('{').unwrap_or(value).trim_end(), VALUE);
                }
                _ => self.add(number, line, token, CONTAINER),
            }
            current = entry;
        }
    }

    /// A flat line up to byte `end`: its path from the root.
    fn flat(&mut self, nos: Nos, number: usize, line: &str, end: usize, root: Node) {
        let Some(body) = nos.flat_body(line.trim_start()) else { return };
        let body = &body[..body.len().saturating_sub(line.len() - end)];
        self.path(number, line, body, root, usize::MAX);
    }

    /// A line of a document in braces up to byte `end`: what it has after the blocks around it.
    fn brace(&mut self, number: usize, line: &Line, end: usize, root: Node) {
        let (mut current, mut i) = (root, 0);
        while i < line.parent_depth {
            let Some(entry) = line.tokens.get(i).and_then(|token| config_child(current, token)) else { break };
            i += 1;
            match entry.kind() {
                NodeKind::List => i += key_tokens(entry),
                NodeKind::Leaf | NodeKind::LeafList => continue,
                _ => {}
            }
            current = entry;
        }
        let text = &line.text[..end];
        let own = text.trim().strip_suffix('{').unwrap_or(text.trim());
        self.path(number, line.text, own, current, line.tokens.len().saturating_sub(line.parent_depth));
    }
}

/// The word that `rest` starts with: to the next space, or in quotes to the closing quote, which
/// has to be there.
fn word(rest: &str) -> Option<&str> {
    match rest.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map(|end| &rest[..end + 2]),
        None => Some(&rest[..rest.find([' ', '\t']).unwrap_or(rest.len())]),
    }
}

/// The semantic tokens of a document. A document in braces or a flat one has none without a
/// schema; a classic one is told from how it reads alone.
pub fn tokens(nos: Nos, text: &str, root: Option<Node>) -> Vec<u32> {
    let format = nos.format(text);
    if format == Format::Classic {
        return classic(nos, text);
    }
    let Some(root) = root else { return Vec::new() };
    let lines: Vec<&str> = text.split('\n').collect();
    let parsed = if format == Format::Brace { nos.parse(text, Some(root)) } else { Vec::new() };
    let (mut encoder, mut next) = (Encoder::default(), 0);
    while next < lines.len() {
        let (number, line) = (next, lines[next]);
        next += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "}" || trimmed == "]" {
            continue;
        }
        if nos.is_comment(trimmed) {
            encoder.add(number, line, trimmed, COMMENT);
            continue;
        }
        // The path of a line that starts a string ends at the quote.
        let open = line.find('"').filter(|_| trimmed.matches('"').count() % 2 != 0);
        let end = open.unwrap_or(line.len());
        if open.is_none() && format == Format::Brace && trimmed.ends_with('[') {
            // The values of a leaf-list follow, a line each.
            encoder.add(number, line, trimmed[..trimmed.len() - 1].trim_end(), LEAF);
            while next < lines.len() && lines[next].trim() != "]" {
                encoder.add(next, lines[next], lines[next].trim(), VALUE);
                next += 1;
            }
            continue;
        }
        match line_at(&parsed, number) {
            _ if format == Format::Flat => encoder.flat(nos, number, line, end, root),
            Some(parsed) => encoder.brace(number, parsed, end, root),
            None => {}
        }
        if open.is_some() {
            encoder.add(number, line, &line[end..], STRING);
            // The string runs to the next line with a quote.
            while next < lines.len() {
                let line = lines[next];
                encoder.add(next, line, line.trim_end_matches([' ', '\t']), STRING);
                next += 1;
                if line.contains('"') {
                    break;
                }
            }
        }
    }
    encoder.data
}

/// The tokens of a classic document: the first word of a block is a container and that of
/// another statement a leaf, and what is in quotes is a string.
fn classic(nos: Nos, text: &str) -> Vec<u32> {
    let (_, parsed) = nos.classic(text);
    let mut encoder = Encoder::default();
    for (number, line) in text.split('\n').enumerate() {
        let trimmed = line.trim();
        if nos.is_skipped(trimmed) {
            encoder.add(number, line, trimmed, COMMENT);
            continue;
        }
        let leaf = line_at(&parsed, number).is_some_and(|line| !line.leaf_name.is_empty());
        let (first, rest) = if leaf { (LEAF, VALUE) } else { (CONTAINER, KEY) };
        for (place, token) in crate::lang::tokens(trimmed).into_iter().enumerate() {
            let kind = if place == 0 { first } else if token.starts_with('"') { STRING } else { rest };
            encoder.add(number, line, token, kind);
        }
    }
    encoder.data
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::schema;

    /// Each token as its line, its text and its type.
    fn read(text: &str, data: &[u32]) -> Vec<(usize, String, u32)> {
        let lines: Vec<&str> = text.split('\n').collect();
        let (mut number, mut start) = (0, 0);
        let token = |token: &[u32]| {
            start = if token[0] == 0 { start + token[1] as usize } else { token[1] as usize };
            number += token[0] as usize;
            let units: Vec<u16> = lines[number].encode_utf16().skip(start).take(token[2] as usize).collect();
            (number, String::from_utf16(&units).unwrap(), token[3])
        };
        data.chunks(5).map(token).collect()
    }

    fn told(nos: Nos, text: &str) -> Vec<(usize, String, u32)> {
        read(text, &tokens(nos, text, Some(schema().root())))
    }

    #[test]
    fn a_document_in_braces_is_told_by_the_schema() {
        let text = "# é\ninterface \"é\" {\n    admin-state enable\n    bogus 1\n    subinterface 1 vlan 2 {\n    }\n    ethernet {\n        lanes [\n            1\n        ]\n    }\n    description \"a\n  b\n c\" \n}\n";
        let want = [
            (0, "# é", COMMENT),
            (1, "interface", LIST),
            (1, "\"é\"", KEY),
            (2, "admin-state", LEAF),
            (2, "enable", VALUE),
            (3, "bogus", VALUE),
            (4, "subinterface", LIST),
            (4, "1", KEY),
            (4, "vlan", KEY),
            (4, "2", KEY),
            (6, "ethernet", CONTAINER),
            (7, "lanes", LEAF),
            (8, "1", VALUE),
            (11, "description", LEAF),
            (11, "\"a", STRING),
            (12, "  b", STRING),
            (13, " c\"", STRING),
        ];
        assert_eq!(told(Nos::Srlinux, text), want.map(|(number, text, kind)| (number, text.to_owned(), kind)));
        assert_eq!(tokens(Nos::Srlinux, text, None), [] as [u32; 0]);
    }

    #[test]
    fn a_flat_document_is_told_by_the_schema() {
        let text = "set / interface x ethernet lanes [ 1 2 ]\n/interface x description \"a\nb\"\n/bogus";
        let want = [
            (0, "interface", LIST),
            (0, "x", KEY),
            (0, "ethernet", CONTAINER),
            (0, "lanes", LEAF),
            (0, "[ 1 2 ]", VALUE),
            (1, "interface", LIST),
            (1, "x", KEY),
            (1, "description", LEAF),
            (1, "\"a", STRING),
            (2, "b\"", STRING),
            (3, "bogus", VALUE),
        ];
        assert_eq!(told(Nos::Srlinux, text), want.map(|(number, text, kind)| (number, text.to_owned(), kind)));
    }

    #[test]
    fn a_classic_document_is_told_by_how_it_reads() {
        let text = "# c\nconfigure\n    router Base\n        interface \"a b\"\n            no shutdown\n        exit\n    exit\nexit all\n";
        let want = [
            (0, "# c", COMMENT),
            (1, "configure", CONTAINER),
            (2, "router", CONTAINER),
            (2, "Base", KEY),
            (3, "interface", CONTAINER),
            (3, "\"a b\"", STRING),
            (4, "no", LEAF),
            (4, "shutdown", VALUE),
            (5, "exit", CONTAINER),
            (6, "exit", CONTAINER),
            (7, "exit", CONTAINER),
            (7, "all", KEY),
        ];
        assert_eq!(told(Nos::Sros, text), want.map(|(number, text, kind)| (number, text.to_owned(), kind)));
    }
}
