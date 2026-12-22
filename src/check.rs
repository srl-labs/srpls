//! What is wrong with a document.

use std::collections::{HashMap, HashSet};

use rustyang::{BaseType, Node, NodeKind, Type, ValueError};

use crate::classic;
use crate::lang::{config_child, indent, key_tokens, names_first_key, schema_path, span, unquoted, Format, Line, Nos};
use crate::lint;
use crate::srlinux;
use crate::tree::Tree;

/// A problem with bytes `start..end` of a line.
pub struct Diag {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub warning: bool,
    pub message: String,
}

/// The problems of a document. Those of its structure come alone: until the blocks are right, the
/// paths of its lines are not known. Without a schema only the structure is checked.
// ponytail: checked whole on every change, as that takes well under a millisecond for a config
// of some thousand lines. Check on another thread, after a pause in typing, if that ever lags.
pub fn document(nos: Nos, text: &str, root: Option<Node>) -> Vec<Diag> {
    let format = nos.format(text);
    if format == Format::Classic {
        return classic(nos, text, &nos.version(text));
    }
    let found = structure(nos, text, format);
    let Some(root) = root.filter(|_| found.is_empty()) else { return found };
    let platform = nos.platform(text);
    let found = nos.parse(text, Some(root)).iter().filter_map(|line| check_line(nos, root, line, platform)).collect();
    with_warnings(found, &Tree::new(nos, text, Some(root)), text)
}

/// The problems of a document in the classic CLI, by the commands of a release.
pub fn classic(nos: Nos, text: &str, version: &str) -> Vec<Diag> {
    with_warnings(classic::check(nos, text, version), &Tree::new(nos, text, None), text)
}

/// Adds what is wrong with the document as a whole, but not where a line is wrong already.
fn with_warnings(mut found: Vec<Diag>, tree: &Tree, text: &str) -> Vec<Diag> {
    let told: HashSet<(usize, usize)> = found.iter().map(|diag| (diag.line, diag.start)).collect();
    found.extend(lint::check(tree, text).into_iter().filter(|diag| !told.contains(&(diag.line, diag.start))));
    found.sort_by_key(|diag| (diag.line, diag.start));
    found
}

/// Lines of the other format, and braces that do not match.
fn structure(nos: Nos, text: &str, format: Format) -> Vec<Diag> {
    let lines: Vec<&str> = text.split('\n').collect();
    let error = |line: usize, start: usize, end: usize, message: String| Diag { line, start, end, warning: false, message };
    let mut out = Vec::new();
    // The braces that are open: where they are, how far their line is indented and what it says.
    let mut open: Vec<(usize, usize, usize, &str)> = Vec::new();
    let (mut skipping, mut in_string) = (0isize, false);
    // The last line at each indentation that opens and closes nothing, kept from the first
    // unmatched brace on.
    let mut plain: Option<HashMap<usize, &str>> = None;
    let is_plain = |line: &str| {
        let trimmed = line.trim();
        !(trimmed.is_empty() || nos.is_comment(trimmed) || trimmed.contains(['{', '}']))
    };
    // The indentations that a closing brace found no open brace at. None is at them until one
    // opens there, so the open braces are not searched for them again.
    let mut unopened: HashSet<usize> = HashSet::new();
    for (number, line) in lines.iter().enumerate() {
        if let Some(plain) = plain.as_mut().filter(|_| is_plain(line)) {
            plain.insert(indent(line), line);
        }
        let trimmed = line.trim();
        // A string that runs over lines ends at the next line with a quote.
        if in_string {
            in_string = !line.contains('"');
            continue;
        }
        if trimmed.is_empty() || nos.is_comment(trimmed) {
            continue;
        }
        // Braces inside a string are text.
        let mut quoted = false;
        let braces: Vec<(usize, u8)> = (line.bytes().enumerate())
            .filter(|&(_, byte)| {
                quoted ^= byte == b'"';
                !quoted && (byte == b'{' || byte == b'}')
            })
            .collect();
        in_string = quoted;
        let opens = braces.iter().filter(|brace| brace.1 == b'{').count();
        if format == Format::Flat {
            // SR OS prints an entry with nothing in it as `/configure { lag "x" port 1/1/c1/1 }`.
            if 2 * opens != braces.len() {
                out.push(error(number, 0, line.len(), "Brace-style syntax not allowed in flat-format file".to_owned()));
            }
            continue;
        }
        if trimmed.starts_with('/') {
            out.push(error(number, 0, line.len(), "Flat-style path not allowed in brace-format file".to_owned()));
        }
        if skipping > 0 {
            skipping += 2 * opens as isize - braces.len() as isize;
            continue;
        }
        if opens > 0 && nos.format(trimmed) == Format::Brace && nos.brace(trimmed, &mut skipping).is_none() {
            continue;
        }
        let indent = indent(line);
        for (at, brace) in braces {
            if brace == b'{' {
                if !unopened.is_empty() {
                    unopened.remove(&indent);
                }
                open.push((number, at, indent, trimmed.trim_end_matches('{').trim_end()));
                continue;
            }
            // A closing brace is indented as the line of the brace it closes.
            let matching = if unopened.contains(&indent) { None } else { open.iter().rposition(|brace| brace.2 == indent) };
            match matching {
                Some(matching) => {
                    for &(line, at, _, label) in open[matching + 1..].iter().rev() {
                        out.push(error(line, at, at + 1, format!("Missing closing '}}' for '{label}'")));
                    }
                    open.truncate(matching);
                }
                None => {
                    unopened.insert(indent);
                    // A line above, indented the same, that opens nothing may have lost its brace.
                    let plain = plain.get_or_insert_with(|| lines[..number].iter().filter(|line| is_plain(line)).map(|line| (self::indent(line), *line)).collect());
                    let message = match plain.get(&indent) {
                        Some(line) => format!("Unmatched '}}' — did '{}' lose its opening '{{'?", line.trim()),
                        None => "Unmatched closing brace '}'".to_owned(),
                    };
                    out.push(error(number, at, at + 1, message));
                }
            }
        }
    }
    out.extend(open.iter().map(|&(line, at, _, label)| error(line, at, at + 1, format!("Missing closing '}}' for '{label}'"))));
    out
}

/// What is wrong with a line, if anything: the first thing on it that the schema refuses.
fn check_line(nos: Nos, root: Node, line: &Line, platform: &str) -> Option<Diag> {
    let at = |part: &str, warning: bool, message: String| {
        let (start, end) = span(line.text, part).unwrap_or((0, line.text.len()));
        Some(Diag { line: line.number, start, end, warning, message })
    };
    let (tokens, mut current, mut i) = (&line.tokens, root, 0);
    while i < tokens.len() {
        let token = tokens[i];
        let Some(entry) = config_child(current, token) else {
            // The blocks around the line are reported on their own lines.
            return if i >= line.parent_depth { at(token, false, format!("Unknown path element '{token}'")) } else { None };
        };
        i += 1;
        match entry.kind() {
            NodeKind::List => {
                if i >= tokens.len() {
                    break;
                }
                if names_first_key(entry, tokens[i]) && i + 1 < tokens.len() {
                    i += 1;
                }
                if i > line.parent_depth {
                    let mut value_at = i;
                    for (k, key) in entry.keys().enumerate() {
                        // The name of every key but the first comes before its value.
                        let Some(&value) = tokens.get(value_at + (k > 0) as usize) else { break };
                        if let Some(why) = refusal(key, value) {
                            return at(value, false, why);
                        }
                        let ports = k == 0 && nos == Nos::Srlinux && entry.name() == "interface" && schema_path(entry) == "interface";
                        if ports && srlinux::lacks(platform, value) {
                            return at(value, true, format!("Unknown interface '{value}' for platform {platform}"));
                        }
                        value_at += if k == 0 { 1 } else { 2 };
                    }
                }
                i += key_tokens(entry);
                current = entry;
            }
            NodeKind::Leaf | NodeKind::LeafList => {
                let value = if line.leaf_value.is_empty() { tokens.get(i).copied().unwrap_or("") } else { line.leaf_value };
                // The values of a leaf-list in brackets are not checked.
                if value.is_empty() || value.starts_with('[') {
                    return None;
                }
                return refusal(entry, value).and_then(|why| at(value, false, why));
            }
            _ => current = entry,
        }
    }
    None
}

/// Why `value`, as written, cannot be given to `leaf`, if it cannot.
fn refusal(leaf: Node, value: &str) -> Option<String> {
    let value = unquoted(value);
    if value.trim().is_empty() {
        return Some("Value cannot be empty".to_owned());
    }
    // A string of several lines is checked as one, with a space for each line break: the
    // patterns of the models are written for one line, and a device takes the string.
    let one_line = value.contains('\n').then(|| value.replace("\r\n", " ").replace('\n', " "));
    let value = one_line.as_deref().unwrap_or(value);
    let why = leaf.validate(value).err()?;
    // A leafref takes what the leaf it points to takes.
    let mut leaf = leaf;
    for _ in 0..8 {
        match leaf.leafref_target() {
            Some(target) => leaf = target,
            None => break,
        }
    }
    let ty = leaf.ty()?;
    let (kind, listed) = (ty.base().name(), || names(ty).join(", "));
    Some(match why {
        ValueError::NotBoolean => format!("Invalid value '{value}'; expected 'true' or 'false'"),
        ValueError::NotInEnum => format!("Invalid value '{value}'; expected one of: {}", listed()),
        ValueError::UnknownBit => format!("Invalid bit '{value}'; expected one of: {}", listed()),
        ValueError::UnknownIdentity | ValueError::NoUnionMember => format!("Invalid value '{value}'"),
        ValueError::NotInteger if kind.starts_with('u') => format!("Invalid {kind} value '{value}': not a valid unsigned integer"),
        ValueError::NotInteger => format!("Invalid {kind} value '{value}': not a valid integer"),
        ValueError::NotDecimal => format!("Invalid decimal64 value '{value}': not a valid decimal number"),
        ValueError::NotBase64 => format!("Invalid binary value '{value}': not base64"),
        ValueError::OutOfRange => format!("Value '{value}' is out of range for {kind} ({})", ranges(ty)),
        ValueError::BadLength if ty.base() == BaseType::String => {
            format!("String length {} is out of allowed range ({})", value.chars().count(), lengths(ty))
        }
        ValueError::BadLength => format!("Length of '{value}' is out of allowed range ({})", lengths(ty)),
        ValueError::PatternMismatch => match (ty.patterns().next(), ty.patterns().nth(1)) {
            (Some(pattern), None) => format!("Value '{value}' does not match pattern '{pattern}'"),
            _ => format!("Value '{value}' does not match the patterns of '{}'", ty.name()),
        },
        ValueError::HasValue => format!("Type 'empty' cannot have a value, got '{value}'"),
    })
}

/// The names that a type takes, of an enumeration, of bits or of identities, sorted.
pub fn names<'a>(ty: Type<'a>) -> Vec<&'a str> {
    let mut names: Vec<&str> = ty.names().collect();
    names.sort_unstable();
    names
}

/// The range of a number type as YANG writes it: `1..10|20`.
pub fn ranges(ty: Type) -> String {
    let digits = if ty.base() == BaseType::Decimal64 { ty.fraction_digits() as usize } else { 0 };
    // A decimal64 without a range takes all that 64 bits hold.
    let whole = [(i128::from(i64::MIN), i128::from(i64::MAX))];
    let range = if digits > 0 && ty.range().is_empty() { &whole[..] } else { ty.range() };
    let number = |n: i128| match digits {
        0 => n.to_string(),
        _ => {
            let (sign, n, scale) = (if n < 0 { "-" } else { "" }, n.unsigned_abs(), 10u128.pow(digits as u32));
            format!("{sign}{}.{:0digits$}", n / scale, n % scale)
        }
    };
    let part = |&(low, high): &(i128, i128)| if low == high { number(low) } else { format!("{}..{}", number(low), number(high)) };
    range.iter().map(part).collect::<Vec<_>>().join("|")
}

/// The lengths a type takes, written as a range is.
pub fn lengths(ty: Type) -> String {
    let part = |&(low, high): &(u64, u64)| if low == high { low.to_string() } else { format!("{low}..{high}") };
    ty.length().iter().map(part).collect::<Vec<_>>().join("|")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::schema;

    fn messages(nos: Nos, text: &str, root: Option<Node>) -> Vec<String> {
        document(nos, text, root).iter().map(|diag| format!("{}:{}-{} {}", diag.line, diag.start, diag.end, diag.message)).collect()
    }

    #[test]
    fn lines_are_checked_against_the_schema() {
        let schema = schema();
        let text = "# version=1.0.0
interface ethernet-1/1 {
    admin-state enabel
    mtu 100
    bogus 1
    oper-state up
    mtu 9000
    description \"\"
    ethernet {
        port-speed \"100G\"
        lanes [
            1
        ]
    }
    ratio 1.234
    flag yes
    subinterface 1 vlan 4095 {
    }
    subinterface x vlan 1 {
    }
}
interface ethernet-9/1 {
}
";
        assert_eq!(
            messages(Nos::Srlinux, text, Some(schema.root())),
            [
                "2:16-22 Invalid value 'enabel'; expected one of: disable, enable",
                "3:8-11 Value '100' is out of range for uint16 (1500..9500)",
                "4:4-9 Unknown path element 'bogus'",
                "5:4-14 Unknown path element 'oper-state'",
                "7:16-18 Value cannot be empty",
                "14:10-15 Invalid decimal64 value '1.234': not a valid decimal number",
                "15:9-12 Invalid value 'yes'; expected 'true' or 'false'",
                "16:24-28 Value '4095' is out of range for uint16 (1..4094)",
                "18:17-18 Invalid uint32 value 'x': not a valid unsigned integer",
                "21:10-22 Unknown interface 'ethernet-9/1' for platform 7220-IXR-D2L",
            ]
        );
        let flat = "/interface ethernet-1/1 mtu 9000\n/interface ethernet-1/2 mtu 70000\n/interface é1 nothing here\n/interface ethernet-1/1 description \"two\nlines\"\n";
        assert_eq!(
            messages(Nos::Srlinux, flat, Some(schema.root())),
            ["1:28-33 Value '70000' is out of range for uint16 (1500..9500)", "2:15-22 Unknown path element 'nothing'"]
        );
    }

    #[test]
    fn the_structure_is_checked_first() {
        let schema = schema();
        let root = Some(schema.root());
        assert_eq!(messages(Nos::Srlinux, "/interface x {\n}\n", root), ["0:0-14 Brace-style syntax not allowed in flat-format file", "1:0-1 Brace-style syntax not allowed in flat-format file"]);
        // An entry with nothing in it is in braces within its flat line, and is checked as any other.
        assert_eq!(messages(Nos::Sros, "/{ interface x }\n/{ interface x bogus }\n", root), ["1:15-20 Unknown path element 'bogus'"]);
        assert_eq!(messages(Nos::Srlinux, "interface ethernet-1/1 {\n/bogus\n}\n", root), ["1:0-6 Flat-style path not allowed in brace-format file"]);
        assert_eq!(messages(Nos::Srlinux, "interface ethernet-1/1 {\n    bogus {\n}\n", root), ["1:10-11 Missing closing '}' for 'bogus'"]);
        assert_eq!(messages(Nos::Srlinux, "interface ethernet-1/1 {\n    ethernet\n    }\n}\n", None), ["2:4-5 Unmatched '}' — did 'ethernet' lose its opening '{'?"]);
        assert_eq!(messages(Nos::Srlinux, "interface ethernet-1/1 {\n", None), ["0:23-24 Missing closing '}' for 'interface ethernet-1/1'"]);
        assert_eq!(messages(Nos::Srlinux, "}\n", None), ["0:0-1 Unmatched closing brace '}'"]);
        // Each unmatched brace is told the last plain line above it, and a block that opens after
        // them at their indentation is closed as any other.
        assert_eq!(
            messages(Nos::Srlinux, "a {\n    x\n    y\n    }\n    z\n    }\n    b {\n    }\n}\n", None),
            ["3:4-5 Unmatched '}' — did 'y' lose its opening '{'?", "5:4-5 Unmatched '}' — did 'z' lose its opening '{'?"]
        );
        // Braces in a string, and a block that holds no configuration, are not structure.
        let quiet = "interface ethernet-1/1 {\n    description \"a } b {\"\n    description \"more {\n    }}} lines\"\n}\n";
        assert_eq!(messages(Nos::Srlinux, quiet, root), [] as [&str; 0]);
        assert_eq!(messages(Nos::Sros, "configure {\n    persistent-indices {\n      x {\n    }\n   }\n}\n", None), [] as [&str; 0]);
        // Without a schema the lines are not checked.
        assert_eq!(messages(Nos::Srlinux, "bogus 1\n", None), [] as [&str; 0]);
    }
}
