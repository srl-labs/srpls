//! The two network operating systems and their config documents: the format of a document, its
//! lines as paths into the schema, and the blocks it is made of.
//!
//! Offsets into a line are bytes. Tokens and values are slices of the document, so where they are
//! in a line is known without searching for them.

use regex::{NoExpand, Regex};
use rustyang::{BaseType, Node, NodeKind};
use std::sync::LazyLock;

use crate::srlinux;

static VERSION_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)version\s*=\s*(\S+)").unwrap());
static PLATFORM_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)platform\s*=\s*(\S+)").unwrap());
/// The banner of an SR OS config: `# TiMOS-B-26.7.R1 both/x86_64 ...`.
static TIMOS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"TiMOS-[A-Z]-(\d+\.\d+\.\S+)").unwrap());

/// The longest path of a line, in tokens, and the deepest block that is followed. Configs stay
/// far below it. It bounds the memory and the recursion a document of endless nesting takes.
pub const MAX_DEPTH: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
pub enum Nos {
    Sros,
    Srlinux,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Brace,
    Flat,
    /// The SR OS classic CLI: blocks by indentation, closed with `exit`. No model describes it.
    Classic,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Brace => "brace",
            Format::Flat => "flat",
            Format::Classic => "classic",
        }
    }
}

/// One line of a document that says something about the configuration.
pub struct Line<'a> {
    pub number: usize,
    pub text: &'a str,
    /// The path from the root: node names, with the key values of lists after their names.
    pub tokens: Vec<&'a str>,
    /// How many of the tokens come from the blocks around the line.
    pub parent_depth: usize,
    /// The leaf the line sets, when it is known to be one.
    pub leaf_name: &'a str,
    /// What follows the name of the leaf.
    pub leaf_value: &'a str,
}

/// The line with that number, of lines in document order.
pub fn line_at<'l, 'a>(lines: &'l [Line<'a>], number: usize) -> Option<&'l Line<'a>> {
    lines.binary_search_by_key(&number, |line| line.number).ok().map(|at| &lines[at])
}

/// A block of a document, for its outline.
pub struct Block<'a> {
    /// The line that opens it, without its brace.
    pub name: &'a str,
    pub start: usize,
    pub end: usize,
    pub children: Vec<Block<'a>>,
    /// The leaves directly in it: line, name and value.
    pub leaves: Vec<(usize, &'a str, &'a str)>,
}

impl<'a> Block<'a> {
    fn new(name: &'a str, line: usize) -> Block<'a> {
        Block { name, start: line, end: line, children: Vec::new(), leaves: Vec::new() }
    }

    /// Puts a finished block in the innermost open one.
    fn attach(self, open: &mut [Block<'a>], roots: &mut Vec<Block<'a>>) {
        match open.last_mut() {
            Some(parent) => parent.children.push(self),
            None => roots.push(self),
        }
    }
}

/// What a line of a document in braces does.
pub enum Brace<'a> {
    /// Opens a block: what is written before the brace.
    Open(&'a str),
    /// Opens a block and closes it, as in `member "x" { }`.
    Inline(&'a str),
    /// Closes this many blocks.
    Close(usize),
    /// Names a leaf-list whose values follow, a line each, to a line that is `]`.
    List(&'a str),
    /// Starts a string that runs on to the next line with a quote.
    Text,
    Leaf,
}

/// Where a cursor is in a document, for completion.
pub struct Context<'a> {
    /// The path of the blocks around the cursor.
    pub parents: Vec<&'a str>,
    /// The whole tokens before the cursor on its line.
    pub tokens: Vec<&'a str>,
    /// The token the cursor is at the end of.
    pub prefix: &'a str,
    pub format: Format,
    pub indent: &'a str,
    /// Whether a flat line has its leading `/`.
    pub leader: bool,
}

/// The next token of `s`, which starts with it, and what follows with its spaces trimmed. A token
/// in quotes runs to the closing quote.
pub fn next_token(s: &str) -> (&str, &str) {
    let end = match s.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map_or(s.len(), |end| end + 2),
        None => s.find([' ', '\t']).unwrap_or(s.len()),
    };
    (&s[..end], s[end..].trim())
}

pub fn tokens(s: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), s.trim());
    while !rest.is_empty() {
        let (token, after) = next_token(rest);
        out.push(token);
        rest = after;
    }
    out
}

pub fn unquoted(s: &str) -> &str {
    let s = s.strip_prefix('"').unwrap_or(s);
    s.strip_suffix('"').unwrap_or(s)
}

/// How far a line is indented, in bytes.
pub fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Where `part` is in `line`, in bytes, if it is a slice of it. A part that runs past the end of
/// the line ends with it.
pub fn span(line: &str, part: &str) -> Option<(usize, usize)> {
    let start = (part.as_ptr() as usize).wrapping_sub(line.as_ptr() as usize);
    (start <= line.len()).then(|| (start, (start + part.len()).min(line.len())))
}

/// The line after the first of `lines` from `from` on that `closes` what runs over lines.
pub fn past(lines: &[&str], from: usize, closes: impl Fn(&str) -> bool) -> usize {
    let from = from.min(lines.len());
    lines[from..].iter().position(|line| closes(line)).map_or(lines.len(), |at| from + at + 1)
}

/// The configuration child of that name: state is not in a config.
pub fn config_child<'a>(node: Node<'a>, name: &str) -> Option<Node<'a>> {
    node.child(name).filter(|child| child.is_config())
}

pub fn is_leaf(node: Node) -> bool {
    matches!(node.kind(), NodeKind::Leaf | NodeKind::LeafList)
}

/// How many tokens the keys of a list entry take: the value of the first key, then the name and
/// the value of each other key.
pub fn key_tokens(list: Node) -> usize {
    1 + list.keys().count().saturating_sub(1) * 2
}

/// Whether `token`, right after the name of a list, is the name of its first key and not its
/// value: some entries have it, as in `mep md-admin-name "a" ma-admin-name "b"`. A lone string
/// key may have that name as its value.
pub fn names_first_key(list: Node, token: &str) -> bool {
    let mut keys = list.keys();
    let Some(first) = keys.next().filter(|key| key.name() == token) else { return false };
    keys.next().is_some() || first.ty().is_some_and(|ty| ty.base() != BaseType::String)
}

/// The path of a node as hints are keyed by: `configure/router`.
pub fn schema_path(node: Node) -> String {
    node.path().trim_start_matches('/').to_owned()
}

impl Nos {
    pub fn name(self) -> &'static str {
        match self {
            Nos::Sros => "sros",
            Nos::Srlinux => "srlinux",
        }
    }

    /// The directory of its models under `~/.srpls`, and what the directory of one version
    /// starts with there; the version follows.
    pub fn models(self) -> (&'static str, &'static str) {
        match self {
            Nos::Sros => ("sros", "latest_sros_"),
            Nos::Srlinux => ("srlinux", "srlinux_"),
        }
    }

    /// Directories of models that are not read.
    pub fn skip_dirs(self) -> &'static [&'static str] {
        match self {
            Nos::Sros => &["nokia-submodule"],
            Nos::Srlinux => &[],
        }
    }

    /// Whether a module holds configuration that documents are written against.
    pub fn is_root(self, module: &str) -> bool {
        match self {
            Nos::Sros => module.starts_with("nokia-conf"),
            // The tools modules have top-level nodes of the same names as the configuration.
            Nos::Srlinux => module.starts_with("srl_nokia") && !module.starts_with("srl_nokia-tools"),
        }
    }

    fn comments(self) -> &'static [&'static str] {
        match self {
            Nos::Sros => &["#"],
            Nos::Srlinux => &["#", "//", "!"],
        }
    }

    /// Blocks that hold no configuration: they are skipped whole.
    fn skip_blocks(self) -> &'static [&'static str] {
        match self {
            Nos::Sros => &["persistent-indices"],
            Nos::Srlinux => &[],
        }
    }

    /// What a flat line starts with, before its path.
    pub fn flat_prefix(self) -> &'static str {
        match self {
            Nos::Sros => "/",
            Nos::Srlinux => "set / ",
        }
    }

    /// Whether the string keys of a list entry are written in quotes.
    pub fn quotes_keys(self) -> bool {
        self == Nos::Sros
    }

    pub fn is_comment(self, trimmed: &str) -> bool {
        self.comments().iter().any(|prefix| trimmed.starts_with(prefix))
    }

    /// The values to suggest for the node at a schema path, which the schema does not list.
    pub fn hints(self, path: &str, text: &str) -> Vec<&'static str> {
        match (self, path) {
            (Nos::Sros, "configure/router") => vec!["Base"],
            (Nos::Srlinux, "interface") => srlinux::interfaces(srlinux::platform(text)).iter().map(String::as_str).collect(),
            (Nos::Srlinux, "network-instance") => vec!["default", "mgmt"],
            (Nos::Srlinux, "interface/subinterface") => vec!["0"],
            _ => Vec::new(),
        }
    }

    /// What is shown next to the hints of a path: the platform that the interfaces are of.
    pub fn hint_detail(self, path: &str, text: &str) -> &'static str {
        match (self, path) {
            (Nos::Srlinux, "interface") => srlinux::platform(text),
            _ => "",
        }
    }

    /// The platform a document is for, where that matters.
    pub fn platform(self, text: &str) -> &'static str {
        match self {
            Nos::Sros => "",
            Nos::Srlinux => srlinux::platform(text),
        }
    }

    /// The version a document says it is of, or nothing: `version=<version>` on its first line,
    /// or for SR OS the banner in its first ten.
    pub fn version(self, text: &str) -> String {
        let key = VERSION_KEY.captures(text.split('\n').next().unwrap_or("")).map(|found| found[1].to_owned());
        match self {
            Nos::Srlinux => key.unwrap_or_default(),
            Nos::Sros => {
                let banner = || text.split('\n').take(10).find_map(|line| Some(TIMOS.captures(line)?[1].to_owned()));
                key.or_else(banner).unwrap_or_default().to_uppercase()
            }
        }
    }

    /// The document with `key=value` on its first line, where `key` is `version` or `platform`.
    pub fn with_directive(self, text: &str, key: &str, value: &str) -> String {
        let (first, rest) = text.split_once('\n').map_or((text, None), |(first, rest)| (first, Some(rest)));
        let pattern = if key == "version" { &VERSION_KEY } else { &PLATFORM_KEY };
        let directive = format!("{key}={value}");
        let first = if pattern.is_match(first) {
            pattern.replace_all(first, NoExpand(&directive)).into_owned()
        } else if self == Nos::Srlinux && self.is_comment(first.trim()) {
            format!("{first} {directive}")
        } else {
            format!("# {directive}\n{first}")
        };
        match rest {
            Some(rest) => format!("{first}\n{rest}"),
            None => first,
        }
    }

    /// The path of a flat line: what it has after `/` or `set / `. SR OS prints the lines of
    /// `admin show configuration flat` with neither, from `configure` on.
    pub fn flat_body(self, line: &str) -> Option<&str> {
        line.strip_prefix("set / ").or_else(|| line.strip_prefix('/')).or_else(|| Some(line).filter(|line| self == Nos::Sros && line.starts_with("configure ")))
    }

    pub fn format(self, text: &str) -> Format {
        let Some(first) = text.split('\n').map(str::trim).find(|line| !line.is_empty() && !self.is_comment(line)) else {
            return Format::Flat;
        };
        if first.starts_with('/') || first.starts_with("set /") {
            Format::Flat
        } else if self == Nos::Sros && self.is_classic(text) {
            Format::Classic
        } else if self.flat_body(first).is_some() && !first.ends_with('{') {
            Format::Flat
        } else {
            Format::Brace
        }
    }

    /// Whether the document closes its blocks with `exit` and opens none with a brace. Output of
    /// `info flat` without its leading `/` has neither, so it is not classic.
    fn is_classic(self, text: &str) -> bool {
        let mut exits = false;
        for line in text.split('\n').map(str::trim) {
            if self.is_skipped(line) {
                continue;
            }
            if line.ends_with('{') {
                return false;
            }
            exits |= line == "exit" || line == "exit all";
        }
        exits
    }

    /// Whether a line of a classic document says nothing about the configuration.
    pub fn is_skipped(self, trimmed: &str) -> bool {
        trimmed.is_empty() || self.is_comment(trimmed) || trimmed.starts_with("echo ")
    }

    /// The lines of a document that name configuration, in order. The schema tells the tokens of a
    /// flat line apart; without one such a line is cut at its first quote or bracket.
    pub fn parse<'a>(self, text: &'a str, root: Option<Node>) -> Vec<Line<'a>> {
        match self.format(text) {
            Format::Brace => self.brace_lines(text, usize::MAX, true).0,
            Format::Flat => self.flat(text, root),
            Format::Classic => self.classic(text).1,
        }
    }

    /// What a trimmed line of a document in braces does. `None` for one that says nothing: a blank,
    /// a comment, `exit`, or a line of a block that holds no configuration, which `skipping`
    /// counts the depth in. Braces inside a string are text.
    pub fn brace<'a>(self, trimmed: &'a str, skipping: &mut isize) -> Option<Brace<'a>> {
        if trimmed.is_empty() || self.is_comment(trimmed) {
            return None;
        }
        let (mut opens, mut closes, mut first_open, mut quoted) = (0, 0, None, false);
        for (at, byte) in trimmed.bytes().enumerate() {
            match byte {
                b'"' => quoted = !quoted,
                b'{' if !quoted => {
                    opens += 1;
                    first_open.get_or_insert(at);
                }
                b'}' if !quoted => closes += 1,
                _ => {}
            }
        }
        if *skipping > 0 {
            *skipping += opens - closes;
            return None;
        }
        if opens > 0 && self.skip_blocks().iter().any(|prefix| trimmed.starts_with(prefix)) {
            *skipping = 1;
            return None;
        }
        if trimmed == "exit" || trimmed == "exit all" {
            return None;
        }
        let before = |end: usize| trimmed[..end].trim_end();
        // `quoted` here is a string left open at the end of the line.
        Some(if !quoted && trimmed.ends_with('[') {
            Brace::List(before(trimmed.len() - 1))
        } else if quoted {
            Brace::Text
        } else if opens > 0 && opens == closes {
            Brace::Inline(before(first_open.unwrap_or(0)))
        } else if trimmed.ends_with('{') {
            Brace::Open(before(trimmed.len() - 1))
        } else if closes > 0 {
            Brace::Close(closes as usize)
        } else {
            Brace::Leaf
        })
    }

    /// The lines of a document in braces before line `stop`, if they are to be kept, and the path
    /// of the blocks that are open there.
    fn brace_lines<'a>(self, text: &'a str, stop: usize, keep: bool) -> (Vec<Line<'a>>, Vec<&'a str>) {
        let lines: Vec<&'a str> = text.split('\n').take(stop.saturating_add(1)).collect();
        let lines_before = &lines[..lines.len().min(stop)];
        let (mut out, mut stack, mut depths, mut skipping) = (Vec::new(), Vec::<&'a str>::new(), Vec::<usize>::new(), 0);
        let mut next = 0;
        while next < lines_before.len() {
            let (number, text) = (next, lines_before[next]);
            next += 1;
            let trimmed = text.trim();
            let Some(kind) = self.brace(trimmed, &mut skipping) else { continue };
            let mut push = |tokens: &[&'a str], leaf_name: &'a str, leaf_value: &'a str| {
                if keep {
                    out.push(Line { number, text, tokens: stack.iter().chain(tokens).copied().collect(), parent_depth: stack.len(), leaf_name, leaf_value });
                }
            };
            match kind {
                Brace::List(leaf) => {
                    if !leaf.is_empty() {
                        push(&[leaf], leaf, "");
                    }
                    next = past(lines_before, next, |line| line.trim() == "]");
                }
                Brace::Text => {
                    let leaf = next_token(trimmed).0;
                    push(&[leaf], leaf, "");
                    next = past(lines_before, next, |line| line.contains('"'));
                }
                Brace::Open(block) => {
                    let tokens = tokens(block);
                    if !tokens.is_empty() {
                        push(&tokens, "", "");
                        depths.push(stack.len());
                        if stack.len() + tokens.len() <= MAX_DEPTH {
                            stack.extend(tokens);
                        }
                    }
                }
                Brace::Inline(block) => {
                    let tokens = tokens(block);
                    if !tokens.is_empty() {
                        push(&tokens, "", "");
                    }
                }
                Brace::Close(count) => {
                    for _ in 0..count {
                        if let Some(depth) = depths.pop() {
                            stack.truncate(depth);
                        }
                    }
                }
                Brace::Leaf => {
                    let (leaf, value) = next_token(trimmed);
                    push(&[leaf], leaf, value);
                }
            }
        }
        // On the line that closes a block, what can be typed is what its parent takes.
        if lines.get(stop).is_some_and(|line| line.trim() == "}") {
            stack.truncate(depths.pop().unwrap_or(stack.len()));
        }
        (out, stack)
    }

    /// The lines of a flat document: each is a whole path from the root. SR OS prints an entry
    /// with nothing in it in braces, `/configure { lag "x" port 1/1/c1/1 }`: they are not of the path.
    fn flat<'a>(self, text: &'a str, root: Option<Node>) -> Vec<Line<'a>> {
        // Each line with the byte it starts at.
        let mut at = 0;
        let lines: Vec<(usize, &'a str)> = text
            .split('\n')
            .map(|line| {
                at += line.len() + 1;
                (at - line.len() - 1, line)
            })
            .collect();
        let (mut out, mut next) = (Vec::new(), 0);
        while next < lines.len() {
            let (number, (start, line)) = (next, lines[next]);
            next += 1;
            let trimmed = line.trim();
            if trimmed.is_empty() || self.is_comment(trimmed) {
                continue;
            }
            let Some(mut body) = self.flat_body(trimmed) else { continue };
            // A string may run over the next lines, to the one with the closing quote.
            if body.matches('"').count() % 2 != 0 {
                let from = start + (line.len() - line.trim_start().len()) + (trimmed.len() - body.len());
                let mut to = start + line.len();
                while next < lines.len() {
                    let (start, line) = lines[next];
                    next += 1;
                    to = start + line.len();
                    if line.contains('"') {
                        break;
                    }
                }
                if root.is_some() {
                    body = &text[from..to];
                }
            }
            let Some(root) = root else {
                let cut = body.find(" [").into_iter().chain(body.find('"')).min().unwrap_or(body.len());
                let mut tokens = tokens(&body[..cut]);
                tokens.retain(|token| !matches!(*token, "{" | "}"));
                if !tokens.is_empty() {
                    out.push(Line { number, text: line, tokens, parent_depth: 0, leaf_name: "", leaf_value: "" });
                }
                continue;
            };
            let (mut current, mut tokens, mut leaf_name, mut leaf_value, mut rest) = (root, Vec::new(), "", "", body.trim());
            while !rest.is_empty() {
                let (token, after) = next_token(rest);
                if token == "[" {
                    leaf_value = rest;
                    break;
                }
                rest = after;
                if matches!(token, "{" | "}") {
                    continue;
                }
                tokens.push(token);
                let Some(entry) = config_child(current, token) else {
                    leaf_value = rest;
                    break;
                };
                match entry.kind() {
                    NodeKind::List => {
                        for _ in 0..key_tokens(entry) {
                            if rest.is_empty() {
                                break;
                            }
                            let (key, after) = next_token(rest);
                            tokens.push(key);
                            rest = after;
                        }
                    }
                    NodeKind::Leaf | NodeKind::LeafList => {
                        (leaf_name, leaf_value) = (token, rest);
                        break;
                    }
                    _ => {}
                }
                current = entry;
            }
            out.push(Line { number, text: line, tokens, parent_depth: 0, leaf_name, leaf_value });
        }
        out
    }

    /// The blocks and the lines of a classic document. A block that is not closed with `exit`
    /// ends where the indentation returns to its own.
    pub fn classic<'a>(self, text: &'a str) -> (Vec<Block<'a>>, Vec<Line<'a>>) {
        /// An open block: its indentation and how long the path was before it.
        struct Frame<'a>(Block<'a>, usize, usize);
        let lines: Vec<&'a str> = text.split('\n').collect();
        let (mut roots, mut parsed, mut stack, mut path) = (Vec::new(), Vec::new(), Vec::<Frame>::new(), Vec::<&'a str>::new());
        let mut last = 0;
        let mut close = |stack: &mut Vec<Frame<'a>>, path: &mut Vec<&'a str>, end: usize| {
            if let Some(Frame(mut block, _, depth)) = stack.pop() {
                block.end = end;
                path.truncate(depth);
                match stack.last_mut() {
                    Some(parent) => parent.0.children.push(block),
                    None => roots.push(block),
                }
            }
        };
        for (number, &line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if self.is_skipped(trimmed) {
                continue;
            }
            let indent = indent(line);
            while stack.last().is_some_and(|frame| frame.1 > indent) {
                close(&mut stack, &mut path, last);
            }
            if trimmed == "exit all" {
                while !stack.is_empty() {
                    close(&mut stack, &mut path, number);
                }
            } else if trimmed == "exit" {
                close(&mut stack, &mut path, number);
            }
            if trimmed == "exit" || trimmed == "exit all" {
                last = number;
                continue;
            }
            if stack.last().is_some_and(|frame| frame.1 == indent) {
                close(&mut stack, &mut path, last);
            }
            last = number;

            // A block is followed by deeper lines, or by an `exit` at its own indentation.
            let following = lines[number + 1..].iter().find(|line| !self.is_skipped(line.trim()));
            let is_block = following.is_some_and(|next| self::indent(next) > indent || (next.trim() == "exit" && self::indent(next) == indent));
            let (first, value) = next_token(trimmed);
            if is_block && stack.len() < MAX_DEPTH {
                let (depth, own) = (path.len(), tokens(trimmed));
                if depth + own.len() <= MAX_DEPTH {
                    path.extend(own);
                }
                parsed.push(Line { number, text: line, tokens: path.clone(), parent_depth: depth, leaf_name: "", leaf_value: "" });
                stack.push(Frame(Block::new(trimmed, number), indent, depth));
                continue;
            }
            let tokens = path.iter().copied().chain([first]).collect();
            parsed.push(Line { number, text: line, tokens, parent_depth: path.len(), leaf_name: first, leaf_value: value });
            if let Some(parent) = stack.last_mut() {
                parent.0.leaves.push((number, first, value));
            }
        }
        while !stack.is_empty() {
            close(&mut stack, &mut path, last);
        }
        (roots, parsed)
    }

    /// The blocks of a document that is not flat.
    pub fn blocks<'a>(self, text: &'a str) -> Vec<Block<'a>> {
        if self.format(text) == Format::Classic {
            return self.classic(text).0;
        }
        let lines: Vec<&'a str> = text.split('\n').collect();
        let (mut roots, mut open, mut skipping, mut next) = (Vec::new(), Vec::<Block>::new(), 0, 0);
        // How many blocks are open that are too deep to follow.
        let mut beyond = 0usize;
        while next < lines.len() {
            let number = next;
            next += 1;
            let trimmed = lines[number].trim();
            let Some(kind) = self.brace(trimmed, &mut skipping) else { continue };
            match kind {
                Brace::Open(_) if open.len() >= MAX_DEPTH => beyond += 1,
                Brace::Open(name) => open.push(Block::new(if name.is_empty() { "{}" } else { name }, number)),
                Brace::Inline(_) => {}
                Brace::Close(count) => {
                    for _ in 0..count {
                        if beyond > 0 {
                            beyond -= 1;
                        } else if let Some(mut block) = open.pop() {
                            block.end = number;
                            block.attach(&mut open, &mut roots);
                        }
                    }
                }
                Brace::List(_) => next = past(&lines, next, |line| line.trim() == "]"),
                Brace::Text => next = past(&lines, next, |line| line.contains('"')),
                Brace::Leaf => {
                    if let Some(parent) = open.last_mut().filter(|_| beyond == 0) {
                        let (name, value) = next_token(trimmed);
                        parent.leaves.push((number, name, value));
                    }
                }
            }
        }
        // A block that is never closed is the line that opens it.
        while let Some(block) = open.pop() {
            block.attach(&mut open, &mut roots);
        }
        roots
    }

    /// Where the cursor at byte `at` of line `number` is.
    pub fn context<'a>(self, text: &'a str, number: usize, at: usize) -> Context<'a> {
        let format = if self.format(text) == Format::Flat { Format::Flat } else { Format::Brace };
        let full = text.split('\n').nth(number).unwrap_or("");
        let before = full.get(..at).unwrap_or(full).trim_start_matches([' ', '\t']);
        let mut context = Context { parents: Vec::new(), tokens: Vec::new(), prefix: "", format, indent: "", leader: false };
        let mut typed = before;
        if format == Format::Flat {
            if self.is_comment(before) {
                return context;
            }
            context.leader = before.starts_with('/') || before.starts_with("set /");
            typed = before.strip_prefix("set / ").unwrap_or_else(|| before.strip_prefix('/').unwrap_or(before));
        } else {
            context.parents = self.brace_lines(text, number, false).1;
            context.indent = &full[..indent(full)];
            if self.is_comment(before) {
                return context;
            }
        }
        context.tokens = tokens(typed);
        if !typed.ends_with([' ', '\t']) {
            context.prefix = context.tokens.pop().unwrap_or("");
        }
        // The values of a leaf-list are completed in its brackets. Nothing follows the brackets,
        // and no value starts with one.
        context.prefix = context.prefix.strip_prefix('[').unwrap_or(context.prefix);
        if context.tokens.iter().any(|token| token.ends_with(']')) {
            context.prefix = "]";
        }
        context
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASSIC: &str = r#"# TiMOS-B-26.7.R1
exit all
configure
#--------------------------------------------------
echo "System Configuration"
#--------------------------------------------------
    system
        name "sr1"
        snmp
            packet-size 9216
        exit
    exit
    log
    exit
    router Base
        interface "lo1"
            description "test {brace} desc"
            no shutdown
        interface "system"
            no shutdown
        exit
    exit
exit all"#;

    #[test]
    fn formats_are_told_apart() {
        assert_eq!(Nos::Sros.format(CLASSIC), Format::Classic);
        // Output of `info flat` starts each line at `configure`.
        assert_eq!(Nos::Sros.format("configure card 1 card-type iom-1\nconfigure { lag \"lag-1\" port 1/1/c3/1 }"), Format::Flat);
        assert_eq!(Nos::Sros.format("configure {\n    system {\n    }\n}"), Format::Brace);
        // A comment or an echo that ends in a brace opens no block.
        let commented = "# TiMOS-B-26.7.R1\n#--- section {\nconfigure\n    echo \"System {\"\n    system\n    exit\nexit all\n";
        assert_eq!(Nos::Sros.format(commented), Format::Classic);
        assert_eq!(Nos::Sros.format("# only a comment\n"), Format::Flat);
        assert_eq!(Nos::Srlinux.format("set / interface ethernet-1/1\n"), Format::Flat);
        assert_eq!(Nos::Srlinux.format("configure\n    system\n    exit\n"), Format::Brace);
    }

    #[test]
    fn classic_is_blocks_by_indentation() {
        let (roots, parsed) = Nos::Sros.classic(CLASSIC);
        assert_eq!((roots.len(), roots[0].name, roots[0].end), (1, "configure", 22));
        let configure = &roots[0].children;
        assert_eq!((configure.len(), configure[1].name, configure[1].end), (3, "log", 13));
        // The first interface has no `exit`: it ends where the next one starts.
        let interfaces = &configure[2].children;
        assert_eq!((interfaces.len(), interfaces[0].end, interfaces[1].end), (2, 17, 20));

        let path = |number| line_at(&parsed, number).unwrap().tokens.join(" ");
        assert_eq!(path(7), "configure system name");
        assert_eq!(path(9), "configure system snmp packet-size");
        assert_eq!(path(16), r#"configure router Base interface "lo1" description"#);
        assert_eq!(path(19), r#"configure router Base interface "system" no"#);
        assert_eq!(line_at(&parsed, 16).unwrap().leaf_value, r#""test {brace} desc""#);
    }

    #[test]
    fn nesting_is_followed_to_a_depth() {
        let text = "a {\n".repeat(1000) + "b 1\n" + &"}\n".repeat(1000) + "c {\n}\n";
        let lines = Nos::Sros.parse(&text, None);
        assert_eq!(lines.iter().map(|line| line.tokens.len()).max(), Some(MAX_DEPTH + 1));
        let blocks = Nos::Sros.blocks(&text);
        let depth = std::iter::successors(Some(&blocks[0]), |block| block.children.first()).count();
        assert_eq!((blocks.len(), depth, blocks[1].name), (2, MAX_DEPTH, "c"));
    }

    #[test]
    fn braces_in_strings_are_text() {
        let text = "a {\n    description \"} {\"\n    b {\n        c 1\n    }\n    d \"x\" { }\n    e 2\n}\nf 3\n";
        let lines = Nos::Sros.parse(text, None);
        let paths: Vec<String> = lines.iter().map(|line| line.tokens.join(" ")).collect();
        assert_eq!(paths, ["a", "a description", "a b", "a b c", "a d \"x\"", "a e", "f"]);
        // A block that opens and closes on one line is none: it holds nothing.
        let blocks = Nos::Sros.blocks(text);
        assert_eq!((blocks.len(), blocks[0].end, blocks[0].children.len(), blocks[0].leaves.len()), (1, 7, 1, 2));
    }

    #[test]
    fn a_context_is_the_blocks_and_the_tokens_before_the_cursor() {
        let text = "a {\n    b \"x\" {\n        c d\n    }\n}\n";
        let context = Nos::Sros.context(text, 2, 11);
        assert_eq!((context.parents, context.tokens, context.prefix, context.indent), (vec!["a", "b", "\"x\""], vec!["c"], "d", "        "));
        // On the line that closes a block, what its parent takes.
        assert_eq!(Nos::Sros.context(text, 3, 4).parents, ["a"]);
        let flat = Nos::Srlinux.context("set / interface ethernet-1/1 admin", 0, 34);
        assert_eq!((flat.tokens, flat.prefix, flat.leader, flat.format), (vec!["interface", "ethernet-1/1"], "admin", true, Format::Flat));
    }

    #[test]
    fn directives_go_on_the_first_line() {
        assert_eq!(Nos::Sros.with_directive("# version=1 x\na", "version", "26.7.R1"), "# version=26.7.R1 x\na");
        assert_eq!(Nos::Sros.with_directive("# hello\na", "version", "26.7.R1"), "# version=26.7.R1\n# hello\na");
        assert_eq!(Nos::Srlinux.with_directive("# hello\na", "platform", "7220-IXR-D3"), "# hello platform=7220-IXR-D3\na");
        assert_eq!(Nos::Srlinux.with_directive("a", "version", "$1"), "# version=$1\na");
        assert_eq!(Nos::Sros.version("# TiMOS-B-26.7.r1 both/x86_64\n"), "26.7.R1");
        assert_eq!(Nos::Sros.version("# Version = 25.10.r2\n# TiMOS-B-26.7.R1\n"), "25.10.R2");
        assert_eq!(Nos::Srlinux.version("# platform=ixr-d3 version=26.10.1\n"), "26.10.1");
    }
}
