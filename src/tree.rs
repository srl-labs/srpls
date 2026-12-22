//! A document as a tree of config blocks, the same for every format it may be written in: what it
//! configures, and not how it is written. Everything that is said about the meaning of a config
//! (its model, its policies) is read from here.
//!
//! `configure`, which SR OS has around a whole config, is left out: `port 1/1/1` is at the top.

use rustyang::{Node, NodeKind};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::HashMap;

use crate::lang::{self, config_child, is_leaf, names_first_key, next_token, unquoted, Brace, Format, Nos, MAX_DEPTH};
use crate::refs;

/// The block that stands for the document.
pub const ROOT: usize = 0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "lowercase")]
pub enum State {
    Up,
    Down,
}

/// Lines of the document, counted from 0, for an editor to show.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Range {
    pub line: usize,
    pub end_line: usize,
}

impl Range {
    pub fn line(line: usize) -> Range {
        Range { line, end_line: line }
    }
}

/// A setting in a block.
pub struct Leaf<'a> {
    pub name: &'a str,
    /// Whether it is taken away: classic `no shutdown`.
    pub no: bool,
    /// Its values without quotes: several for a leaf-list, and for the arguments of a classic line.
    pub values: Vec<Cow<'a, str>>,
    pub line: usize,
    pub schema: Option<Node<'a>>,
}

impl Leaf<'_> {
    pub fn text(&self) -> String {
        self.values.join(" ")
    }

    /// The first value, or nothing.
    pub fn first(&self) -> &str {
        self.values.first().map_or("", |value| value)
    }

    /// The value after a word of a classic line: `1 address 10.0.0.1 port 1812`.
    pub fn after(&self, word: &str) -> Option<&str> {
        let at = self.values.iter().position(|value| value == word)?;
        self.values.get(at + 1).map(|value| &**value)
    }

    /// The name as it is written.
    pub fn written(&self) -> String {
        if self.no { format!("no {}", self.name) } else { self.name.to_owned() }
    }
}

/// A container, or an entry of a list.
pub struct Data<'a> {
    pub kw: &'a str,
    /// The key as it is written, without quotes: `10.0.0.0/24 type longer`.
    pub key: Cow<'a, str>,
    /// The keyword and the key as the document has them, quotes and all. Empty for a classic one.
    written: &'a str,
    /// The values of the keys, in the order of the schema.
    pub keys: Vec<&'a str>,
    pub list: bool,
    /// The admin state: as configured, or else the default.
    pub state: Option<State>,
    pub line: usize,
    pub end: usize,
    pub leaves: Vec<Leaf<'a>>,
    pub parent: usize,
    pub children: Vec<usize>,
    pub schema: Option<Node<'a>>,
    depth: usize,
}

/// One block points at another, by a leaf or by its own key.
pub struct Ref<'a> {
    pub from: usize,
    pub to: usize,
    pub leaf: &'a str,
    pub value: String,
    pub by_key: bool,
}

/// A reference to something that is not in the document.
pub struct Missing<'a> {
    pub from: usize,
    pub leaf: &'a str,
    pub value: String,
    /// The value as a slice of the document. `None` for one that runs over lines.
    pub written: Option<&'a str>,
    /// The path of what it should point at: `policy-options`, `policy-statement`.
    pub target: Vec<&'a str>,
}

pub struct Tree<'a> {
    pub nos: Nos,
    pub format: Format,
    /// Whether the document is read with a schema.
    pub modelled: bool,
    pub blocks: Vec<Data<'a>>,
    pub refs: Vec<Ref<'a>>,
    pub missing: Vec<Missing<'a>>,
    /// The references that leave a block, as places in `refs`.
    pub leaving: Vec<Vec<usize>>,
    /// The innermost block of each line that says something, in order.
    lines: Vec<(usize, usize)>,
    index: HashMap<(usize, &'a str, Cow<'a, str>), usize>,
    /// The schema that the document starts in. For SR OS this is `configure`.
    schema: Option<Node<'a>>,
}

/// The things that SR OS configures, right at the top, in `service` or in each other, with their
/// admin state when the config leaves it out. Both CLIs leave out a default.
pub const OBJECTS: [(&str, Option<State>); 23] = [
    ("card", Some(State::Up)),
    ("xiom", Some(State::Up)),
    ("mda", Some(State::Up)),
    ("port", Some(State::Down)),
    ("lag", Some(State::Down)),
    ("pxc", Some(State::Down)),
    ("router", None),
    ("interface", Some(State::Up)),
    ("vprn", Some(State::Down)),
    ("vpls", Some(State::Down)),
    ("epipe", Some(State::Down)),
    ("ies", Some(State::Down)),
    ("ipipe", Some(State::Down)),
    ("sdp", Some(State::Down)),
    ("mirror-dest", Some(State::Down)),
    ("sap", Some(State::Up)),
    ("spoke-sdp", Some(State::Up)),
    ("mesh-sdp", Some(State::Up)),
    ("subscriber-interface", Some(State::Up)),
    ("group-interface", Some(State::Up)),
    ("locator", Some(State::Down)),
    ("micro-segment-locator", Some(State::Down)),
    ("block", Some(State::Down)),
];

/// The containers of SR OS that a flat line is followed through when there is no schema to tell.
const CONTAINERS: [&str; 14] =
    ["service", "mirror", "port-xc", "segment-routing", "segment-routing-v6", "micro-segment", "ethernet", "ipv4", "primary", "connector", "prefix", "far-end", "bgp-evpn", "bgp-ipvpn"];

/// The words after the key of a classic block that have no value.
const FLAGS: [&str; 10] = ["create", "m-vpls", "b-vpls", "i-vpls", "etree", "vc-switching", "test", "flexible-cross-connect", "mpls", "gre"];

/// The values of a setting: `"a b"`, `[a b]`, or a word each, over as many lines as they take.
fn values(text: &str) -> Vec<Cow<'_, str>> {
    let text = text.trim();
    let mut rest = text.strip_prefix('[').map_or(text, |inner| inner.strip_suffix(']').unwrap_or(inner)).trim_start();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let end = match rest.strip_prefix('"') {
            Some(quoted) => quoted.find('"').map_or(rest.len(), |end| end + 2),
            None => rest.find(char::is_whitespace).unwrap_or(rest.len()),
        };
        let value = unquoted(&rest[..end]);
        out.push(if value.contains('\n') { Cow::Owned(value.split_whitespace().collect::<Vec<_>>().join(" ")) } else { Cow::Borrowed(value) });
        rest = rest[end..].trim_start();
    }
    out
}

impl<'a> Tree<'a> {
    /// Reads a document. The lines of a flat one are split into blocks by the schema: without it,
    /// only the objects of SR OS are found.
    pub fn new(nos: Nos, text: &'a str, root: Option<Node<'a>>) -> Tree<'a> {
        let format = nos.format(text);
        let root = root.filter(|_| format != Format::Classic);
        let schema = if nos == Nos::Sros { root.and_then(|root| root.child("configure")) } else { root };
        let document = Data {
            kw: "",
            key: Cow::Borrowed(""),
            written: "",
            keys: Vec::new(),
            list: false,
            state: None,
            line: 0,
            end: 0,
            leaves: Vec::new(),
            parent: ROOT,
            children: Vec::new(),
            schema,
            depth: 0,
        };
        let mut tree = Tree {
            nos,
            format,
            modelled: schema.is_some(),
            blocks: vec![document],
            refs: Vec::new(),
            missing: Vec::new(),
            leaving: Vec::new(),
            lines: Vec::new(),
            index: HashMap::new(),
            schema,
        };
        match format {
            Format::Classic => nos.classic(text).0.iter().for_each(|block| tree.classic(ROOT, block)),
            Format::Flat => tree.flat(text),
            Format::Brace => tree.brace(text),
        }
        tree.lines.sort_by_key(|&(line, _)| line);
        tree.states();
        refs::link(&mut tree);
        tree.leaving = vec![Vec::new(); tree.blocks.len()];
        for (at, link) in tree.refs.iter().enumerate() {
            tree.leaving[link.from].push(at);
        }
        tree
    }

    pub fn root(&self) -> Block<'_> {
        self.block(ROOT)
    }

    pub fn block(&self, id: usize) -> Block<'_> {
        Block { tree: self, id }
    }

    /// Every block of the document, each before what is in it.
    pub fn all(&self) -> impl Iterator<Item = Block<'_>> {
        (1..self.blocks.len()).map(|id| self.block(id))
    }

    /// The innermost block of each line, for the lines that have one.
    pub fn lines(&self) -> impl Iterator<Item = (usize, Block<'_>)> {
        self.lines.iter().map(|&(line, id)| (line, self.block(id)))
    }

    /// Whether the document has settings and none could be placed, for want of a schema.
    pub fn needs_model(&self) -> bool {
        self.format == Format::Flat && !self.modelled
    }

    fn schema_child(&self, block: usize, name: &str) -> Option<Node<'a>> {
        config_child(self.blocks[block].schema?, name)
    }

    /// Whether SR OS has an object of that name in a block: `port` is one at the top and in a LAG,
    /// and a setting of an interface.
    fn is_object(&self, parent: usize, kw: &str) -> bool {
        let around = self.blocks[parent].kw;
        let known = OBJECTS.iter().any(|object| object.0 == kw);
        match kw {
            "port" => parent == ROOT || around == "lag",
            "block" => around == "micro-segment",
            // A service has `segment-routing-v6` too, and what is in it only names a locator.
            "locator" | "micro-segment-locator" => around == "segment-routing-v6" && self.blocks[self.blocks[parent].parent].kw == "segment-routing",
            _ => known && (parent == ROOT || matches!(around, "service" | "mirror" | "port-xc") || OBJECTS.iter().any(|object| object.0 == around)),
        }
    }

    /// Follows a path down from a block, through the blocks that it names, which are made when they
    /// are not there. Gives the innermost. The schema tells what each word is; without it the
    /// header of a block is a keyword and its key, and any other line is a setting.
    fn walk(&mut self, parent: usize, mut rest: &'a str, line: usize, header: bool) -> usize {
        let mut at = parent;
        loop {
            let (token, after) = next_token(rest);
            if token.is_empty() {
                break;
            }
            // SR OS prints an entry with nothing in it as `/configure { lag "x" port 1/1/c1/1 }`.
            if matches!(token, "{" | "}") || (at == ROOT && token == "configure" && self.nos == Nos::Sros) {
                rest = after;
                continue;
            }
            let (around, from) = (at, rest);
            let schema = self.schema_child(at, token);
            let guess = schema.is_none() && !header && self.needs_model() && self.nos == Nos::Sros;
            match schema {
                Some(list) if list.kind() == NodeKind::List => {
                    let (keys, key, left) = Self::key(list, after);
                    at = self.child(at, token, key, keys, Some(list), line);
                    rest = left;
                }
                Some(leaf) if is_leaf(leaf) => {
                    self.leaf(at, token, after, schema, line);
                    break;
                }
                Some(_) => {
                    at = self.child(at, token, Cow::Borrowed(""), Vec::new(), schema, line);
                    rest = after;
                }
                None if guess && self.is_object(at, token) => {
                    let (key, left) = next_token(after);
                    let key = unquoted(key);
                    at = self.child(at, token, Cow::Borrowed(key), vec![key], None, line);
                    rest = left;
                }
                // `bgp-ipvpn segment-routing-v6 1` has a key, and the one of a router has none.
                None if guess && CONTAINERS.contains(&token) && !self.blocks[at].kw.starts_with("bgp-") => {
                    at = self.child(at, token, Cow::Borrowed(""), Vec::new(), None, line);
                    rest = after;
                }
                None if header => {
                    let keys: Vec<&str> = lang::tokens(after).into_iter().map(unquoted).collect();
                    let key = if keys.len() == 1 { Cow::Borrowed(keys[0]) } else { Cow::Owned(keys.join(" ")) };
                    at = self.child(at, token, key, keys, None, line);
                    rest = &after[after.len()..];
                }
                None => {
                    self.leaf(at, token, after, None, line);
                    break;
                }
            }
            // A flat document names a block on many lines: the first is its place.
            if at != around && self.blocks[at].written.is_empty() {
                self.blocks[at].written = from[..rest.as_ptr() as usize - from.as_ptr() as usize].trim();
            }
        }
        self.touch(at, line);
        self.lines.push((line, at));
        at
    }

    /// The key of a list entry: its values, how it is written, and what follows it. Each key but
    /// the first has its name before its value.
    fn key(list: Node<'a>, after: &'a str) -> (Vec<&'a str>, Cow<'a, str>, &'a str) {
        let (mut token, mut rest) = next_token(after);
        let mut written = String::new();
        if names_first_key(list, token) && !rest.is_empty() {
            written = format!("{token} ");
            (token, rest) = next_token(rest);
        }
        let first = unquoted(token);
        let mut keys = vec![first];
        written += first;
        for key in list.keys().skip(1) {
            let (name, value) = next_token(rest);
            if name != key.name() {
                break;
            }
            let (value, left) = next_token(value);
            keys.push(unquoted(value));
            written += &format!(" {name} {}", unquoted(value));
            rest = left;
        }
        let key = if written == first { Cow::Borrowed(first) } else { Cow::Owned(written) };
        (keys, key, rest)
    }

    /// The block `kw key` in another. One that is written in several places, as always in a flat
    /// document, starts at the first of them, but see `classic`.
    fn child(&mut self, parent: usize, kw: &'a str, key: Cow<'a, str>, keys: Vec<&'a str>, schema: Option<Node<'a>>, line: usize) -> usize {
        let path = (parent, kw, key);
        if let Some(&block) = self.index.get(&path) {
            return block;
        }
        let depth = self.blocks[parent].depth + 1;
        if depth > MAX_DEPTH {
            return parent;
        }
        let id = self.blocks.len();
        let list = !keys.is_empty() || schema.is_some_and(|schema| schema.kind() == NodeKind::List);
        self.blocks.push(Data { kw, key: path.2.clone(), written: "", keys, list, state: None, line, end: line, leaves: Vec::new(), parent, children: Vec::new(), schema, depth });
        self.blocks[parent].children.push(id);
        self.index.insert(path, id);
        id
    }

    /// Takes a setting into a block. One with a single value that is set again has the last.
    fn leaf(&mut self, block: usize, name: &'a str, value: &'a str, schema: Option<Node<'a>>, line: usize) {
        if schema.is_some_and(|schema| schema.kind() == NodeKind::Leaf) {
            self.blocks[block].leaves.retain(|leaf| leaf.name != name);
        }
        self.blocks[block].leaves.push(Leaf { name, no: false, values: values(value), line, schema });
    }

    /// Takes a line into a block and those around it.
    fn touch(&mut self, mut block: usize, line: usize) {
        while block != ROOT {
            self.blocks[block].end = self.blocks[block].end.max(line);
            block = self.blocks[block].parent;
        }
    }

    fn flat(&mut self, text: &'a str) {
        let lines: Vec<&'a str> = text.split('\n').collect();
        let mut next = 0;
        while next < lines.len() {
            let number = next;
            next += 1;
            let trimmed = lines[number].trim();
            if trimmed.is_empty() || self.nos.is_comment(trimmed) {
                continue;
            }
            let Some(body) = self.nos.flat_body(trimmed) else { continue };
            let mut last = number;
            if body.matches('"').count() % 2 != 0 {
                next = lang::past(&lines, next, |line| line.contains('"'));
                last = next - 1;
            }
            let at = self.walk(ROOT, between(text, body, lines[last]), number, false);
            self.lines.extend((number + 1..=last).map(|line| (line, at)));
        }
    }

    fn brace(&mut self, text: &'a str) {
        let lines: Vec<&'a str> = text.split('\n').collect();
        // For each open brace, the block that its line is in and the innermost one that it opens:
        // `protocols bgp {` opens two.
        let mut open: Vec<(usize, usize)> = Vec::new();
        let (mut skipping, mut next) = (0, 0);
        while next < lines.len() {
            let number = next;
            next += 1;
            let trimmed = lines[number].trim();
            let Some(kind) = self.nos.brace(trimmed, &mut skipping) else { continue };
            let at = open.last().map_or(ROOT, |frame| frame.1);
            match kind {
                Brace::Open(name) => {
                    let inner = if name.is_empty() { at } else { self.walk(at, name, number, true) };
                    open.push((at, inner));
                }
                Brace::Inline(name) => {
                    let inner = self.walk(at, name, number, true);
                    let body = trimmed[name.len()..].trim_start().trim_start_matches('{');
                    let body = body.rfind('}').map_or(body, |end| &body[..end]).trim();
                    if !body.is_empty() {
                        self.walk(inner, body, number, false);
                    }
                }
                Brace::Close(count) => {
                    for _ in 0..count {
                        if let Some((_, inner)) = open.pop() {
                            self.touch(inner, number);
                            self.lines.push((number, inner));
                        }
                    }
                }
                Brace::List(_) | Brace::Text => {
                    let list = matches!(kind, Brace::List(_));
                    next = lang::past(&lines, next, |line| if list { line.trim() == "]" } else { line.contains('"') });
                    let inner = self.walk(at, between(text, trimmed, lines[next - 1]), number, false);
                    self.lines.extend((number + 1..next).map(|line| (line, inner)));
                }
                Brace::Leaf => {
                    // A whole path may be among the blocks of some output.
                    let path = self.nos.flat_body(trimmed).filter(|_| at == ROOT).unwrap_or(trimmed);
                    self.walk(at, path, number, false);
                }
            }
        }
        // A block that is never closed runs to the end.
        for (_, inner) in open {
            self.touch(inner, lines.len() - 1);
        }
    }

    /// Takes a block of a classic document. Its first argument is its key, and the others are
    /// settings: `vprn 100 name "x" customer 1 create`.
    fn classic(&mut self, parent: usize, block: &lang::Block<'a>) {
        let words = lang::tokens(block.name);
        let Some((&kw, mut args)) = words.split_first() else { return };
        if args.last() == Some(&"create") {
            args = &args[..args.len() - 1];
        }
        let at = if parent == ROOT && kw == "configure" {
            ROOT
        } else {
            let keys: Vec<&str> = args.first().map(|key| unquoted(key)).into_iter().collect();
            self.child(parent, kw, Cow::Borrowed(keys.first().copied().unwrap_or("")), keys, None, block.start)
        };
        // The classic CLI prints a service first as a stub and later in full, with others between them:
        // its place is the longest.
        let place = &mut self.blocks[at];
        if at != ROOT && block.end.saturating_sub(block.start) > place.end - place.line {
            (place.line, place.end) = (block.start, block.end);
        }
        self.lines.extend([(block.start, at), (block.end, at)]);
        if at != ROOT {
            let mut words = args.iter().skip(1).copied();
            while let Some(name) = words.next() {
                let value = if FLAGS.contains(&name) { "" } else { words.next().unwrap_or("") };
                self.leaf(at, name, value, None, block.start);
            }
            for &(line, name, value) in &block.leaves {
                let (no, name, value) = match (name, next_token(value)) {
                    ("no", (name, value)) if !name.is_empty() => (true, name, value),
                    _ => (false, name, value),
                };
                self.blocks[at].leaves.push(Leaf { name, no, values: values(value), line, schema: None });
                self.lines.push((line, at));
            }
        }
        block.children.iter().for_each(|child| self.classic(at, child));
    }

    /// Finds the admin state of every block: `admin-state` of both systems, `shutdown` of the
    /// classic CLI, or else the default, by the schema or as SR OS has it.
    fn states(&mut self) {
        for id in 1..self.blocks.len() {
            let block = &self.blocks[id];
            let written = block.leaves.iter().rev().find_map(|leaf| match (leaf.name, leaf.first()) {
                ("admin-state", "enable") => Some(State::Up),
                ("admin-state", "disable") => Some(State::Down),
                ("shutdown", _) => Some(if leaf.no { State::Up } else { State::Down }),
                _ => None,
            });
            let default = || match block.schema.and_then(|schema| schema.child("admin-state")?.default()) {
                Some("enable") => Some(State::Up),
                Some("disable") => Some(State::Down),
                _ => None,
            };
            let usual = || {
                // The classic CLI prints the state of a port, unless it is one of a CPM, which is up.
                let up = block.kw == "port" && self.format == Format::Classic;
                let known = self.nos == Nos::Sros && self.is_object(block.parent, block.kw) && !(block.kw == "port" && block.parent != ROOT);
                OBJECTS.iter().find(|object| known && object.0 == block.kw).and_then(|object| if up { Some(State::Up) } else { object.1 })
            };
            self.blocks[id].state = written.or_else(default).or_else(usual);
        }
    }

    /// The block `kw key` in another.
    pub fn find_in(&self, parent: usize, kw: &str, key: &str) -> Option<usize> {
        // The lifetime of what is looked for is not that of the keys of the map.
        let index: &HashMap<(usize, &str, Cow<str>), usize> = &self.index;
        index.get(&(parent, kw, Cow::Borrowed(key))).copied()
    }

    /// The block at a path of keywords and keys from the top; the key of a container is "".
    pub fn find(&self, path: &[(&str, &str)]) -> Option<usize> {
        path.iter().try_fold(ROOT, |at, (kw, key)| self.find_in(at, kw, key))
    }

    pub fn schema(&self) -> Option<Node<'a>> {
        self.schema
    }
}

/// The text from the start of one part of it to the end of another.
fn between<'a>(text: &'a str, from: &'a str, to: &'a str) -> &'a str {
    let at = |part: &str| part.as_ptr() as usize - text.as_ptr() as usize;
    text[at(from)..(at(to) + to.len()).max(at(from) + from.len())].trim_end()
}

/// A block of a tree, to look around from.
#[derive(Clone, Copy)]
pub struct Block<'t> {
    pub tree: &'t Tree<'t>,
    pub id: usize,
}

impl PartialEq for Block<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<'t> Block<'t> {
    fn data(self) -> &'t Data<'t> {
        &self.tree.blocks[self.id]
    }

    pub fn kw(self) -> &'t str {
        self.data().kw
    }

    /// The key as it is written. Empty for a container.
    pub fn key(self) -> &'t str {
        &self.data().key
    }

    pub fn is_list(self) -> bool {
        self.data().list
    }

    pub fn state(self) -> Option<State> {
        self.data().state
    }

    pub fn leaves(self) -> &'t [Leaf<'t>] {
        &self.data().leaves
    }

    /// The lines that an editor shows for it. Those of a flat document need not follow each other:
    /// the first stands for them.
    pub fn range(self) -> Range {
        let Data { line, end, .. } = *self.data();
        Range { line, end_line: if self.tree.format == Format::Flat { line } else { end } }
    }

    pub fn line(self) -> usize {
        self.data().line
    }

    /// The keyword and the key as a slice of the document. Empty for a classic one.
    pub fn written(self) -> &'t str {
        self.data().written
    }

    pub fn schema(self) -> Option<Node<'t>> {
        self.data().schema
    }

    /// The block around it, unless it is at the top.
    pub fn parent(self) -> Option<Block<'t>> {
        Some(self.data().parent).filter(|&parent| parent != ROOT).map(|id| self.tree.block(id))
    }

    /// The block and those around it, from the inside out.
    pub fn around(self) -> impl Iterator<Item = Block<'t>> {
        std::iter::successors(Some(self), |block| block.parent())
    }

    /// The blocks from the top down to this one.
    pub fn path(self) -> Vec<Block<'t>> {
        let mut path: Vec<Block> = self.around().collect();
        path.reverse();
        path
    }

    /// The path as a line of a flat document has it: `/configure port 1/1/c1/1`. The classic CLI has
    /// paths of its own, which are none.
    pub fn config_path(self) -> Option<String> {
        if self.id == ROOT || self.tree.format == Format::Classic {
            return None;
        }
        let top = if self.tree.nos == Nos::Sros { Some("configure") } else { None };
        let words: Vec<&str> = top.into_iter().chain(self.path().into_iter().map(|block| block.data().written)).collect();
        Some(format!("/{}", words.join(" ")))
    }

    /// The labels of the path: `router Base/interface system`.
    #[cfg(test)]
    pub fn id(self) -> String {
        self.path().iter().map(|block| block.label()).collect::<Vec<_>>().join("/")
    }

    /// `kw key`.
    pub fn label(self) -> String {
        if self.key().is_empty() { self.kw().to_owned() } else { format!("{} {}", self.kw(), self.key()) }
    }

    pub fn children(self) -> impl DoubleEndedIterator<Item = Block<'t>> + Clone {
        self.data().children.iter().map(move |&id| self.tree.block(id))
    }

    pub fn named(self, kw: &'t str) -> impl DoubleEndedIterator<Item = Block<'t>> + Clone {
        self.children().filter(move |child| child.kw() == kw)
    }

    pub fn child(self, kw: &str) -> Option<Block<'t>> {
        self.children().find(|child| child.kw() == kw)
    }

    pub fn entry(self, kw: &str, key: &str) -> Option<Block<'t>> {
        self.tree.find_in(self.id, kw, key).map(|id| self.tree.block(id))
    }

    pub fn dig(self, path: &[&str]) -> Option<Block<'t>> {
        path.iter().try_fold(self, |at, kw| at.child(kw))
    }

    pub fn leaf(self, name: &str) -> Option<&'t Leaf<'t>> {
        let is = |leaf: &&Leaf| leaf.name == name && !leaf.no;
        // Without a schema a flat document may have it several times, and the last one counts.
        if self.tree.needs_model() { self.leaves().iter().rfind(is) } else { self.leaves().iter().find(is) }
    }

    /// The value of a setting, if it has one.
    pub fn value(self, name: &str) -> Option<String> {
        self.leaf(name).map(Leaf::text).filter(|text| !text.is_empty())
    }

    /// Whether it has a setting or a block of that name.
    pub fn has(self, name: &str) -> bool {
        self.leaf(name).is_some() || self.child(name).is_some()
    }

    pub fn refs(self) -> impl Iterator<Item = &'t Ref<'t>> {
        self.tree.leaving[self.id].iter().map(move |&at| &self.tree.refs[at])
    }
}
