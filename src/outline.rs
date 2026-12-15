//! The outline of a document, what of it folds, and how it is laid out.

use serde_json::{json, Value};

use crate::character;
use crate::lang::{span, Block, Brace, Format, Nos, MAX_DEPTH};

// The kinds of symbol of the protocol that are used.
const PROPERTY: u8 = 7;
const STRUCT: u8 = 23;

/// The blocks of a document and the leaves in them as symbols of the protocol, in JSON. A flat
/// document has no outline. The JSON is written as it is found: a long document has tens of
/// thousands of symbols, and each would be seven maps to build first.
pub fn symbols(nos: Nos, text: &str) -> String {
    if nos.format(text) == Format::Flat {
        return "null".to_owned();
    }
    let lines: Vec<&str> = text.split('\n').collect();
    fn symbol(block: &Block, lines: &[&str], out: &mut String) {
        let line = |number: usize| lines.get(number).copied().unwrap_or("");
        let part = |number: usize, part: &str| {
            let (line, (start, end)) = (line(number), span(line(number), part).unwrap_or((0, 0)));
            format!(r#"{{"start":{{"line":{number},"character":{}}},"end":{{"line":{number},"character":{}}}}}"#, character(line, start), character(line, end))
        };
        let (start, end, last) = (block.start, block.end, line(block.end));
        const CHILDREN: &str = r#","children":["#;
        *out += &format!(
            r#"{{"name":{},"kind":{STRUCT},"range":{{"start":{{"line":{start},"character":0}},"end":{{"line":{end},"character":{}}}}},"selectionRange":{}{CHILDREN}"#,
            json!(block.name),
            character(last, last.len()),
            part(start, block.name)
        );
        let before = out.len();
        for child in &block.children {
            symbol(child, lines, out);
            out.push(',');
        }
        for &(number, name, value) in &block.leaves {
            let (name, value, range, selection) = (json!(name), json!(value), part(number, line(number).trim()), part(number, name));
            *out += &format!(r#"{{"name":{name},"detail":{value},"kind":{PROPERTY},"range":{range},"selectionRange":{selection}}},"#);
        }
        // The comma after the last child goes, or with no child the list of them.
        if out.len() > before {
            out.pop();
            *out += "]}";
        } else {
            out.truncate(before - CHILDREN.len());
            out.push('}');
        }
    }
    let mut out = "[".to_owned();
    for block in nos.blocks(text) {
        symbol(&block, &lines, &mut out);
        out.push(',');
    }
    if out.len() > 1 {
        out.pop();
    }
    out + "]"
}

/// The blocks and the runs of comments of a document that are longer than a line. A flat
/// document does not fold.
pub fn folding(nos: Nos, text: &str) -> Value {
    if nos.format(text) == Format::Flat {
        return Value::Null;
    }
    fn fold(blocks: &[Block], out: &mut Vec<Value>) {
        for block in blocks {
            if block.end > block.start {
                out.push(json!({"startLine": block.start, "endLine": block.end}));
            }
            fold(&block.children, out);
        }
    }
    let mut out = Vec::new();
    fold(&nos.blocks(text), &mut out);
    // The line each run of comments starts at.
    let mut start = None;
    for (number, line) in text.split('\n').chain([""]).enumerate() {
        match (nos.is_comment(line.trim()), start) {
            (true, None) => start = Some(number),
            (false, Some(first)) => {
                if number - 1 > first {
                    out.push(json!({"startLine": first, "endLine": number - 1, "kind": "comment"}));
                }
                start = None;
            }
            _ => {}
        }
    }
    json!(out)
}

/// The edits that lay a document out: one that replaces all of it, or null when it is laid out
/// already. A document in braces is indented by its blocks, with `options` of the protocol; of
/// another only the spaces at the ends of lines go.
pub fn format(nos: Nos, text: &str, options: &Value) -> Value {
    let lines: Vec<&str> = text.split('\n').collect();
    // A line ending of Windows stays.
    let ending = |line: &str| if line.ends_with('\r') { "\r" } else { "" };
    let laid_out: Vec<String> = if nos.format(text) == Format::Brace {
        let size = options["tabSize"].as_u64().map_or(4, |size| size.min(64) as usize);
        let unit = if options["insertSpaces"].as_bool().unwrap_or(true) { " ".repeat(size) } else { "\t".to_owned() };
        let (mut depth, mut skipping, mut in_text, mut in_list) = (0usize, 0, false, false);
        let indented = |line: &str| {
            let (trimmed, end) = (line.trim(), ending(line));
            // The text of a string that runs over lines is kept as it is.
            if in_text {
                in_text = !line.contains('"');
                return line.to_owned();
            }
            // A block that holds no configuration is kept as it is, after its first line.
            let skipped = skipping > 0;
            let kind = nos.brace(trimmed, &mut skipping);
            // A list runs to its `]`. One that is left open ends at the next line that opens or
            // closes a block or a list.
            if in_list && trimmed != "]" && skipping == 0 && matches!(kind, None | Some(Brace::Leaf | Brace::Text)) {
                return if trimmed.is_empty() { end.to_owned() } else { unit.repeat((depth + 1).min(MAX_DEPTH)) + trimmed + end };
            }
            in_list = false;
            if skipped {
                return line.to_owned();
            }
            if trimmed.is_empty() {
                return end.to_owned();
            }
            if let Some(Brace::Close(closed)) = kind {
                depth = depth.saturating_sub(closed);
            }
            // A string that runs over lines keeps what its first line ends with.
            let own = if matches!(kind, Some(Brace::Text)) { line.trim_start() } else { trimmed };
            let out = unit.repeat(depth.min(MAX_DEPTH)) + own + if own.ends_with('\r') { "" } else { end };
            match kind {
                Some(Brace::Open(_)) => depth += 1,
                Some(Brace::Text) => in_text = true,
                Some(Brace::List(_)) => in_list = true,
                _ => {}
            }
            out
        };
        lines.iter().copied().map(indented).collect()
    } else {
        lines.iter().map(|line| line.trim_end().to_owned() + ending(line)).collect()
    };
    if laid_out == lines {
        return Value::Null;
    }
    let (last, end) = (lines.len() - 1, lines[lines.len() - 1]);
    json!([{"range": {"start": {"line": 0, "character": 0}, "end": crate::range(end, last, 0, end.len())["end"]}, "newText": laid_out.join("\n")}])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# a\n# b\na {\n  b \"x\" {\n      c 1\n  }\n d \"y\" { }\n    e [\n  1\n  ]\n  f \"two\n   lines\"\n}\n# c";

    #[test]
    fn blocks_are_symbols_and_fold() {
        let symbols: Value = serde_json::from_str(&symbols(Nos::Sros, TEXT)).unwrap();
        let a = &symbols[0];
        assert_eq!((&a["name"], &a["kind"], &a["range"]), (&json!("a"), &json!(23), &json!({"start": {"line": 2, "character": 0}, "end": {"line": 12, "character": 1}})));
        let names: Vec<&str> = a["children"].as_array().unwrap().iter().map(|child| child["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["b \"x\""]);
        let c = &a["children"][0]["children"][0];
        assert_eq!((&c["name"], &c["detail"], &c["kind"]), (&json!("c"), &json!("1"), &json!(7)));
        assert_eq!(c["selectionRange"], json!({"start": {"line": 4, "character": 6}, "end": {"line": 4, "character": 7}}));
        assert_eq!(a["children"][0]["range"], json!({"start": {"line": 3, "character": 0}, "end": {"line": 5, "character": 3}}));
        assert_eq!(folding(Nos::Sros, TEXT), json!([{"startLine": 2, "endLine": 12}, {"startLine": 3, "endLine": 5}, {"startLine": 0, "endLine": 1, "kind": "comment"}]));
        assert_eq!((symbols.as_array().unwrap().len(), super::symbols(Nos::Sros, "/a b").as_str(), folding(Nos::Sros, "/a b")), (1, "null", Value::Null));
        // A block with nothing in it has no children, and a document without blocks no symbols.
        assert_eq!(super::symbols(Nos::Sros, "a 1\nb {\n}"), r#"[{"name":"b","kind":23,"range":{"start":{"line":1,"character":0},"end":{"line":2,"character":1}},"selectionRange":{"start":{"line":1,"character":0},"end":{"line":1,"character":1}}}]"#);
        assert_eq!(super::symbols(Nos::Sros, "a 1"), "[]");
    }

    #[test]
    fn a_document_is_laid_out_by_its_blocks() {
        let edits = format(Nos::Sros, TEXT, &json!({"tabSize": 2}));
        let want = "# a\n# b\na {\n  b \"x\" {\n    c 1\n  }\n  d \"y\" { }\n  e [\n    1\n  ]\n  f \"two\n   lines\"\n}\n# c";
        assert_eq!(edits, json!([{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 13, "character": 3}}, "newText": want}]));
        assert_eq!(format(Nos::Sros, want, &json!({"tabSize": 2})), Value::Null);
        assert_eq!(format(Nos::Sros, "a {\nb 1  \n}", &json!({"insertSpaces": false}))[0]["newText"], "a {\n\tb 1\n}");
        // A list that is left open ends where its block closes, and a blank line in it stays blank.
        let open_list = format(Nos::Sros, "a {\nb {\nc [\n\n1\n}\nd {\ne 2\n}\n}", &json!({"tabSize": 2}));
        assert_eq!(open_list[0]["newText"], "a {\n  b {\n    c [\n\n      1\n  }\n  d {\n    e 2\n  }\n}");
        // The line endings of Windows stay, and the text of a string that runs over lines.
        assert_eq!(format(Nos::Sros, "a {\r\n  b \"x \r\n y\"\r\n\r\n}\r\n", &json!({"tabSize": 2})), Value::Null);
        assert_eq!(format(Nos::Sros, "a {\r\n b 1 \r\n}", &json!({"tabSize": 2}))[0]["newText"], "a {\r\n  b 1\r\n}");
        // Of a flat document and a classic one only the ends of the lines change.
        assert_eq!(format(Nos::Sros, "/a b \t\n  /c d", &json!({}))[0]["newText"], "/a b\n  /c d");
        assert_eq!(format(Nos::Sros, "configure\n  a\nexit", &json!({})), Value::Null);
    }
}
