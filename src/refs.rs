//! What points at what in a config: the leafrefs of the models, and what is written as a plain
//! name.

use rustyang::{BaseType, Node, NodeKind, Type};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::lang::{is_leaf, Format, Nos};
use crate::tree::{Missing, Ref, Tree, ROOT};

/// `[key=current()/../a/b]` on a step of a leafref path.
struct Predicate<'a> {
    key: &'a str,
    /// How many times it goes up from the leaf, and what it then follows down.
    up: usize,
    down: Vec<&'a str>,
}

/// Where a leafref may point.
struct Path<'a> {
    /// The leaf it points at.
    target: Node<'a>,
    /// How many times it goes up from the leaf. `None` if it starts at the top.
    up: Option<usize>,
    /// How many blocks it then goes down, to that of the target.
    down: usize,
    /// The predicates, each with how far up from the block of the target its block is.
    predicates: Vec<(usize, Predicate<'a>)>,
}

/// What SR OS has without it being configured: the kind of block, and its key.
const BUILT_IN: [(&str, &str); 12] = [
    ("customer", "1"),
    ("interface", "system"),
    ("log-id", "99"),
    ("log-id", "100"),
    ("log-id", "101"),
    // The log of filters.
    ("log", "101"),
    ("router", "Base"),
    ("router", "management"),
    ("router", "vpls-management"),
    // Every QoS policy of a SAP has these queues.
    ("queue", "1"),
    ("queue", "11"),
    ("profile", "default"),
];

/// Whether a device has something without it being configured. `target` is the path of its block.
fn built_in(nos: Nos, target: &[&str], name: &str) -> bool {
    let kind = target.last().copied().unwrap_or("");
    let numbered = || name.trim_end_matches(|last: char| last.is_ascii_digit());
    // Both have a `default` of most QoS policies.
    (name == "default" && target.contains(&"qos"))
        || match nos {
            Nos::Sros => BUILT_IN.contains(&(kind, name)) || name.starts_with('_'),
            // The names that the models call reserved.
            Nos::Srlinux => match kind {
                "bin-group" => name == "default",
                "forwarding-class" => numbered() == "fc",
                "queue" => matches!(numbered(), "unicast-" | "multicast-" | "unicast-queue" | "multicast-queue" | "queue-"),
                _ => false,
            },
        }
}

/// Splits at each `/` that is not in brackets.
fn steps(path: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0, 0, Vec::new());
    for (at, byte) in path.bytes().enumerate() {
        match byte {
            b'[' => depth += 1,
            b']' => depth -= 1,
            b'/' if depth == 0 => {
                out.push(&path[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(&path[start..]);
    out.retain(|step| !step.is_empty());
    out
}

/// A name without its module.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The node around a node in the data tree, which has no choices.
fn data_parent(node: Node) -> Option<Node> {
    let mut node = node.parent()?;
    while matches!(node.kind(), NodeKind::Choice | NodeKind::Case) {
        node = node.parent()?;
    }
    Some(node)
}

impl<'a> Path<'a> {
    /// Reads the path of a leafref that a leaf has, alone or in a union.
    fn new(root: Node<'a>, leaf: Node<'a>, ty: Type<'a>) -> Option<Path<'a>> {
        let path = ty.leafref_path()?;
        // `deref()` is not followed.
        if path.replace("current()", "").contains('(') {
            return None;
        }
        let absolute = path.starts_with('/');
        let (mut node, mut up, mut found) = (if absolute { root } else { leaf }, 0, Vec::new());
        let steps = steps(path);
        let blocks = steps.iter().filter(|step| **step != "..").count().checked_sub(2);
        let mut down = 0;
        for step in steps {
            if step == ".." {
                up += 1;
                node = data_parent(node)?;
                continue;
            }
            let (name, rest) = step.split_once('[').unwrap_or((step, ""));
            node = node.child(name)?;
            for test in rest.trim_end_matches(']').split("][").filter(|test| !test.is_empty()) {
                let (key, value) = test.split_once('=')?;
                // Another kind of test is left out: what it would leave out is then a candidate.
                let Some(value) = value.trim().strip_prefix("current()") else { continue };
                let (ups, names): (Vec<&str>, Vec<&str>) = value.split('/').filter(|step| !step.is_empty()).map(local).partition(|step| *step == "..");
                found.push((blocks?.checked_sub(down)?, Predicate { key: local(key.trim()), up: ups.len(), down: names }));
            }
            down += 1;
        }
        is_leaf(node).then_some(Path { target: node, up: (!absolute).then_some(up), down: blocks.map_or(0, |blocks| blocks + 1), predicates: found })
    }
}

/// A key or a setting as it is written.
struct Written<'a> {
    from: usize,
    leaf: &'a str,
    value: Cow<'a, str>,
    by_key: bool,
    schema: Option<Node<'a>>,
}

/// Blocks by one that they are in.
type Within = HashMap<usize, Vec<usize>>;

struct Linker<'t, 'a> {
    tree: &'t mut Tree<'a>,
    /// The blocks by the schema node of a leaf of theirs, and its value.
    holders: HashMap<(u32, Cow<'a, str>), Vec<usize>>,
    /// The holders of a value by the block so many levels around each, made when first asked for.
    around: HashMap<(u32, Cow<'a, str>, usize), Within>,
    /// What is linked already: from, to, and the leaf unless it is the key.
    seen: HashSet<(usize, usize, &'a str)>,
    /// The values that are linked or known to be missing: block, leaf, value.
    told: HashSet<(usize, &'a str, String)>,
    /// What the configuration groups have, by keyword and key: a block that applies one gets it.
    grouped: HashSet<(&'a str, Cow<'a, str>)>,
}

/// Finds the references of a document.
pub fn link(tree: &mut Tree) {
    let groups = grouped(tree);
    let grouped = tree.blocks.iter().zip(&groups).filter(|(block, &grouped)| grouped && block.list).map(|(block, _)| (block.kw, block.key.clone())).collect();
    let mut linker = Linker { tree, holders: HashMap::new(), around: HashMap::new(), seen: HashSet::new(), told: HashSet::new(), grouped };
    if linker.tree.schema().is_some() {
        linker.leafrefs();
    }
    match linker.tree.nos {
        Nos::Sros => {
            linker.names();
            linker.classic_match_lists();
        }
        Nos::Srlinux => linker.subinterfaces(),
    }
    // The paths of a group are its own, and its keys may be patterns: what it lacks is not known.
    tree.missing.retain(|missing| !groups[missing.from]);
}

/// Whether each block is in the configuration groups of SR OS.
pub fn grouped(tree: &Tree) -> Vec<bool> {
    let mut out = vec![false; tree.blocks.len()];
    for (id, block) in tree.blocks.iter().enumerate().skip(1) {
        // A block comes after the one it is in.
        out[id] = out[block.parent] || (tree.nos == Nos::Sros && block.parent == ROOT && block.kw == "groups");
    }
    out
}

/// Whether a leaf takes the name of a routing policy or an expression of them, which the models of
/// SR OS have as plain text.
fn takes_policies(leaf: Node) -> bool {
    leaf.ty().is_some_and(|ty| ty.members().any(|member| member.name() == "policy-expr-string"))
}

/// Whether a leaf takes the name of a list that a policy matches or sets, or a parameter in it.
fn takes_parameters(leaf: Node) -> bool {
    leaf.ty().is_some_and(|ty| ty.members().any(|member| member.name().starts_with("param-midstring")))
}

/// The policies that a value names: `export-a`, or those of an expression, which the MD-CLI writes
/// as `[export-a] AND NOT [export-b]` and the classic CLI as `export-a and not export-b`.
fn policies<'a>(value: &Cow<'a, str>, classic: bool) -> Vec<Cow<'a, str>> {
    match value {
        Cow::Borrowed(text) => named_policies(text, classic).into_iter().map(Cow::Borrowed).collect(),
        Cow::Owned(text) => named_policies(text, classic).into_iter().map(|name| Cow::Owned(name.to_owned())).collect(),
    }
}

fn named_policies(text: &str, classic: bool) -> Vec<&str> {
    let word = |word: &&str| !word.is_empty() && !["and", "or", "not"].iter().any(|operator| word.eq_ignore_ascii_case(operator));
    if text.contains('[') {
        text.split('[').skip(1).filter_map(|part| part.split_once(']')).map(|(name, _)| name.trim()).collect()
    } else if classic && [" and ", " or ", "not "].iter().any(|operator| text.to_ascii_lowercase().contains(operator)) {
        text.split([' ', '(', ')']).filter(word).collect()
    } else {
        vec![text]
    }
}

/// What comes before the first `:` of a value: the port of a SAP, the SDP of a binding.
fn before_colon<'a>(value: &Cow<'a, str>) -> Cow<'a, str> {
    match value {
        Cow::Borrowed(text) => Cow::Borrowed(text.split(':').next().unwrap_or(text)),
        Cow::Owned(text) => Cow::Owned(text.split(':').next().unwrap_or(text).to_owned()),
    }
}

/// A block of the base router, whose name the classic CLI may leave out.
fn in_base(tree: &Tree, path: &[(&str, &str)]) -> Option<usize> {
    ["Base", ""].iter().find_map(|name| path.iter().try_fold(tree.find(&[("router", name)])?, |at, (kw, key)| tree.find_in(at, kw, key)))
}

/// Whether a port of that name is one to configure. Others come with what they are for:
/// `tunnel-1.public`, `pw-1`, `esat-1/1/1`.
fn is_port(id: &str) -> bool {
    id.starts_with("lag-") || id.starts_with("pxc-") || (id.contains('/') && id.starts_with(|first: char| first.is_ascii_digit()))
}

impl<'a> Linker<'_, 'a> {
    fn up(&self, block: usize, times: usize) -> usize {
        (0..times).fold(block, |at, _| self.tree.blocks[at].parent)
    }

    fn inside(&self, mut block: usize, other: usize) -> bool {
        while block != ROOT && block != other {
            block = self.tree.blocks[block].parent;
        }
        block == other
    }

    fn chain(&self, mut block: usize) -> Vec<usize> {
        let mut out = vec![block];
        while block != ROOT {
            block = self.tree.blocks[block].parent;
            out.push(block);
        }
        out.reverse();
        out
    }

    /// Links two blocks. That a block points at one around it or in it says nothing that their
    /// nesting does not.
    fn add(&mut self, from: usize, to: Option<usize>, leaf: &'a str, value: &str, by_key: bool) {
        let Some(to) = to.filter(|&to| !self.inside(from, to) && !self.inside(to, from)) else { return };
        self.told.insert((from, leaf, value.to_owned()));
        // The models and the names may call a key differently.
        if self.seen.insert((from, to, if by_key { "" } else { leaf })) {
            self.tree.refs.push(Ref { from, to, leaf, value: value.to_owned(), by_key });
        }
    }

    /// Tells that what a block points at is not there, unless it is without being configured.
    fn lacks(&mut self, from: usize, leaf: &'a str, value: Cow<'a, str>, target: Vec<&'a str>) {
        if !self.told.insert((from, leaf, value.to_string())) {
            return;
        }
        let kind = target.last().copied().unwrap_or("");
        if built_in(self.tree.nos, &target, &value) || self.grouped.contains(&(kind, value.clone())) {
            return;
        }
        let written = if let Cow::Borrowed(written) = value { Some(written) } else { None };
        self.tree.missing.push(Missing { from, leaf, value: value.into_owned(), written, target });
    }

    /// The value of a key or a leaf of a block.
    fn value(&self, block: usize, name: &str) -> Option<&str> {
        let data = &self.tree.blocks[block];
        let key = data.schema.filter(|schema| schema.kind() == NodeKind::List).and_then(|schema| schema.keys().position(|key| key.name() == name));
        let key = key.and_then(|at| data.keys.get(at).copied());
        key.or_else(|| data.leaves.iter().find(|leaf| leaf.name == name).map(|leaf| leaf.first()))
    }

    fn leafrefs(&mut self) {
        let Some(mut top) = self.tree.schema() else { return };
        while let Some(parent) = top.parent() {
            top = parent;
        }
        // Every value that the document gives to a key or a leaf: where, which, and by which leaf.
        let mut given: Vec<(usize, &'a str, Node<'a>, Cow<'a, str>, bool)> = Vec::new();
        for (id, block) in self.tree.blocks.iter().enumerate().skip(1) {
            if let Some(schema) = block.schema.filter(|schema| schema.kind() == NodeKind::List) {
                given.extend(schema.keys().zip(&block.keys).map(|(key, &value)| (id, block.kw, key, Cow::Borrowed(value), true)));
            }
            for leaf in &block.leaves {
                let Some(schema) = leaf.schema else { continue };
                given.extend(leaf.values.iter().map(|value| (id, leaf.name, schema, value.clone(), false)));
            }
        }
        for (id, _, schema, value, _) in &given {
            self.holders.entry((schema.id(), value.clone())).or_default().push(*id);
        }
        let mut paths: HashMap<u32, Rc<Vec<Path<'a>>>> = HashMap::new();
        for (from, name, schema, value, by_key) in given {
            let Some(ty) = schema.ty() else { continue };
            let read = || Rc::new(std::iter::once(ty).chain(ty.members()).filter(|ty| ty.base() == BaseType::LeafRef).filter_map(|ty| Path::new(top, schema, ty)).collect());
            let paths = paths.entry(schema.id()).or_insert_with(read).clone();
            if value.is_empty() || paths.is_empty() {
                continue;
            }
            match paths.iter().find_map(|path| self.resolve(from, path, value.clone())) {
                Some(to) => self.add(from, Some(to), name, &value, by_key),
                // The value of a union may be no reference at all, and state is not in a config.
                // A TLS profile of SR Linux need not be there (`require-instance false`).
                None if ty.base() == BaseType::LeafRef && paths[0].target.is_config() && name != "tls-profile" => {
                    let mut target = Vec::new();
                    let mut node = paths[0].target.parent();
                    while let Some(at) = node.filter(|node| Some(node.id()) != self.tree.schema().map(|schema| schema.id()) && !node.name().is_empty()) {
                        if at.kind().is_data() {
                            target.push(at.name());
                        }
                        node = at.parent();
                    }
                    target.reverse();
                    self.lacks(from, name, value, target);
                }
                None => {}
            }
        }
    }

    fn holders<'s>(&'s self, leaf: u32, value: &'s str) -> Option<&'s [usize]> {
        // The lifetime of what is looked for is not that of the keys of the map.
        let holders: &HashMap<(u32, Cow<str>), Vec<usize>> = &self.holders;
        holders.get(&(leaf, Cow::Borrowed(value))).map(Vec::as_slice)
    }

    /// What the block of a predicate must have as its key, if that is known.
    fn wanted(&self, from: usize, test: &Predicate<'a>) -> Option<&str> {
        let mut at = self.up(from, test.up.saturating_sub(1));
        let (leaf, names) = test.down.split_last()?;
        for name in names {
            at = self.tree.blocks[at].children.iter().copied().find(|&child| self.tree.blocks[child].kw == *name)?;
        }
        self.value(at, leaf)
    }

    /// The block that a leafref of `from` points at. When the path leaves several, as one to the
    /// BGP groups of every router does, it is the one closest to `from`.
    fn resolve(&mut self, from: usize, path: &Path<'a>, value: Cow<'a, str>) -> Option<usize> {
        let target = path.target.id();
        self.holders(target, &value)?;
        // The block that it is in, and how many levels up from it: where the path turns down, or the
        // only one that a predicate allows. A config has the same value in many others.
        let narrow = |(up, test): &(usize, Predicate<'a>)| {
            let entry = (0..=*up).try_fold(path.target, |node, _| data_parent(node))?;
            match self.holders(entry.child(test.key)?.id(), self.wanted(from, test)?)? {
                [only] => Some((*only, *up)),
                _ => None,
            }
        };
        // The first step up from a leaf is to its block.
        let turn = path.up.map(|up| (self.up(from, up.saturating_sub(1)), path.down));
        let (scope, levels) = turn.or_else(|| path.predicates.iter().find_map(narrow)).unwrap_or((ROOT, usize::MAX));
        let key = (target, value.clone(), levels);
        if levels != usize::MAX && !self.around.contains_key(&key) {
            let mut by = Within::new();
            for &holder in self.holders(target, &value)? {
                by.entry(self.up(holder, levels)).or_default().push(holder);
            }
            self.around.insert(key.clone(), by);
        }
        let near = if levels == usize::MAX { self.holders(target, &value)? } else { self.around[&key].get(&scope)? };
        // A test that cannot be made leaves nothing out.
        let holds = |block: usize, (up, test): &(usize, Predicate<'a>)| self.wanted(from, test).is_none_or(|wants| self.value(self.up(block, *up), test.key).is_none_or(|has| has == wants));
        let here = self.chain(from);
        let shared = |block: usize| self.chain(block).iter().zip(&here).take_while(|(a, b)| a == b).count();
        let fits = near.iter().copied().filter(|&block| path.predicates.iter().all(|test| holds(block, test)));
        // The first of those that are as close.
        fits.rev().max_by_key(|&block| shared(block))
    }

    /// The settings of every block, with its place, and its own key.
    fn written(&self) -> Vec<Written<'a>> {
        let mut out = Vec::new();
        for (id, block) in self.tree.blocks.iter().enumerate().skip(1) {
            if block.list && !block.key.is_empty() {
                out.push(Written { from: id, leaf: block.kw, value: block.key.clone(), by_key: true, schema: None });
            }
            out.extend(block.leaves.iter().filter(|leaf| !leaf.no).flat_map(|leaf| leaf.values.iter().map(move |value| Written { from: id, leaf: leaf.name, value: value.clone(), by_key: false, schema: leaf.schema })));
        }
        out
    }

    /// The port or the LAG that `1/1/c1/1:100`, `lag-1:100` and classic `lag 1` name.
    fn port(&self, id: &str) -> Option<usize> {
        let id = id.split(':').next().unwrap_or(id);
        match id.strip_prefix("lag-") {
            Some(number) => self.tree.find(&[("lag", id)]).or_else(|| self.tree.find(&[("lag", number)])),
            None => self.tree.find(&[("port", id)]),
        }
    }

    /// Links what is on a port, or tells that the port is not configured.
    fn on_port(&mut self, from: usize, leaf: &'a str, value: Cow<'a, str>, by_key: bool) {
        let id = before_colon(&value);
        match self.port(&id) {
            Some(to) => self.add(from, Some(to), leaf, &value, by_key),
            None if is_port(&id) => {
                let kind = if id.starts_with("lag-") { "lag" } else { "port" };
                self.lacks(from, leaf, id, vec![kind]);
            }
            None => {}
        }
    }

    /// The interface of that name that a protocol of a router or a service runs on. Those of an IES
    /// are in the base router.
    fn interface(&self, instance: usize, name: &str) -> Option<usize> {
        let named = |of: usize| {
            let children = |of: usize| self.tree.blocks[of].children.iter().copied();
            let is = |id: &usize| self.tree.blocks[*id].kw.ends_with("interface") && self.tree.blocks[*id].key == name;
            let subscribers = || children(of).filter(|&id| self.tree.blocks[id].kw == "subscriber-interface");
            self.tree.find_in(of, "interface", name).or_else(|| children(of).find(is)).or_else(|| subscribers().flat_map(children).find(is))
        };
        let router = &self.tree.blocks[instance];
        let services = || self.tree.find(&[("service", "")]).into_iter().flat_map(|id| self.tree.blocks[id].children.iter().copied());
        named(instance).or_else(|| {
            let base = router.kw == "router" && matches!(&*router.key, "" | "Base");
            services().filter(|&id| base && self.tree.blocks[id].kw == "ies").find_map(named)
        })
    }

    /// Something of `policy-options`, which is at the top, and in the router in the classic CLI.
    fn policy_options(&self, kind: &str, name: &str) -> Option<usize> {
        self.tree.find(&[("policy-options", ""), (kind, name)]).or_else(|| in_base(self.tree, &[("policy-options", ""), (kind, name)]))
    }

    /// A VPLS by its key, or by its name where the classic CLI has its number as its key.
    fn vpls(&self, name: &str) -> Option<usize> {
        let services = self.tree.find(&[("service", "")])?;
        let named = |id: &usize| {
            let block = &self.tree.blocks[*id];
            block.kw == "vpls" && block.leaves.iter().any(|leaf| leaf.name == "name" && leaf.first() == name)
        };
        self.tree.find_in(services, "vpls", name).or_else(|| self.tree.blocks[services].children.iter().copied().find(named))
    }

    /// SR OS writes plain names, in both of its CLIs: a SAP is on a port or a LAG, a spoke SDP uses
    /// an SDP, an interface of a protocol is one of the router, and policies go by their name.
    fn names(&mut self) {
        // Without a schema a name of the MD-CLI may be of anything: it is linked if it can be.
        let sure = self.tree.schema().is_some() || self.tree.format == Format::Classic;
        for Written { from, leaf, value, by_key, schema } in self.written() {
            let parent = self.tree.blocks[from].parent;
            let (kw, around) = (self.tree.blocks[from].kw, self.tree.blocks[parent].kw);
            let lsp = |tree: &Tree| in_base(tree, &[("mpls", ""), ("lsp", &value)]);
            if by_key {
                match kw {
                    "port" if parent == ROOT => self.hardware(from, &value),
                    // The ports of a satellite.
                    "port" if around == "port-template" => {}
                    "sap" | "port" => self.on_port(from, leaf, value, true),
                    "spoke-sdp" | "mesh-sdp" => {
                        let id = before_colon(&value);
                        match self.tree.find(&[("service", ""), ("sdp", &id)]) {
                            Some(to) => self.add(from, Some(to), leaf, &value, true),
                            None => self.lacks(from, leaf, id, vec!["service", "sdp"]),
                        }
                    }
                    "lsp" if around == "sdp" => self.add(from, lsp(self.tree), leaf, &value, true),
                    // An R-VPLS binding.
                    "vpls" if around == "interface" => match self.vpls(&value) {
                        None if sure => self.lacks(from, leaf, value, vec!["service", "vpls"]),
                        to => self.add(from, to, leaf, &value, true),
                    },
                    "interface" => {
                        let chain = self.chain(parent);
                        let instance = chain.into_iter().rev().find(|&at| matches!(self.tree.blocks[at].kw, "router" | "vprn" | "ies"));
                        if let Some(instance) = instance.filter(|&instance| instance != parent) {
                            match self.interface(instance, &value) {
                                Some(to) => self.add(from, Some(to), leaf, &value, true),
                                None if sure => self.lacks(from, leaf, value, vec![self.tree.blocks[instance].kw, "interface"]),
                                None => {}
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if self.told.contains(&(from, leaf, value.to_string())) {
                continue;
            }
            let classic = self.tree.format == Format::Classic;
            let named = match leaf {
                "import" | "export" => matches!(kw, "bgp" | "group" | "neighbor"),
                // That of `mvpn` may be `unicast`.
                "vrf-import" | "vrf-export" => value != "unicast",
                _ => false,
            };
            if schema.is_some_and(takes_policies) || (classic && named && !value.is_empty()) {
                for name in policies(&value, classic) {
                    match self.policy_options("policy-statement", &name) {
                        Some(to) => self.add(from, Some(to), leaf, &name, false),
                        None => self.lacks(from, leaf, name, vec!["policy-options", "policy-statement"]),
                    }
                }
                continue;
            }
            if matches!(leaf, "port" | "sap") {
                // Classic: `port 1/1/1 priority 1`.
                if value.contains('/') || value.starts_with("lag-") {
                    self.on_port(from, leaf, value, false);
                }
                continue;
            }
            // Of `policy-options`, by the kind of block.
            let kind = match leaf {
                "policy" | "import" | "export" | "import-policy" | "export-policy" | "vrf-import" | "vrf-export" => Some("policy-statement"),
                "prefix-list" | "community" | "as-path" => Some(leaf),
                // MD-CLI: `community { name "x" }`, `community { add ["x"] }`.
                "name" | "add" | "remove" | "replace" if matches!(kw, "prefix-list" | "community" | "as-path") => Some(kw),
                _ => None,
            };
            let to = match (leaf, kind) {
                (_, Some(kind)) => self.policy_options(kind, &value),
                ("customer", _) => self.tree.find(&[("service", ""), ("customer", &value)]),
                ("lsp", _) if kw == "sdp" => lsp(self.tree),
                _ => None,
            };
            // The classic CLI has other words after `community`. A name with `@x@` has a parameter.
            let names_list = schema.is_some_and(takes_parameters) || (classic && leaf == "prefix-list" && matches!(kw, "from" | "to"));
            match (to, kind) {
                (None, Some(kind)) if names_list && !value.contains('@') && !value.is_empty() => self.lacks(from, leaf, value, vec!["policy-options", kind]),
                (None, _) if classic && leaf == "customer" && around == "service" => self.lacks(from, leaf, value, vec!["service", "customer"]),
                (to, _) => self.add(from, to, leaf, &value, false),
            }
        }
    }

    /// Classic filters name a list after its kind: `src-ip ip-prefix-list "x"`.
    fn classic_match_lists(&mut self) {
        if self.tree.format != Format::Classic {
            return;
        }
        let mut found: Vec<(usize, &'a str, &'a str, Cow<'a, str>)> = Vec::new();
        for (id, block) in self.tree.blocks.iter().enumerate().skip(1) {
            for leaf in block.leaves.iter().filter(|leaf| !leaf.no && matches!(leaf.name, "src-ip" | "dst-ip")) {
                if let [Cow::Borrowed(kind @ ("ip-prefix-list" | "ipv6-prefix-list")), name, ..] = &leaf.values[..] {
                    found.push((id, leaf.name, kind, name.clone()));
                }
            }
        }
        for (from, leaf, kind, name) in found {
            match self.tree.find(&[("filter", ""), ("match-list", ""), (kind, &name)]) {
                Some(to) => self.add(from, Some(to), leaf, &name, false),
                None => self.lacks(from, leaf, name, vec!["filter", "match-list", kind]),
            }
        }
    }

    /// SR Linux names a subinterface as one word, `ethernet-1/1.0`, which is no leafref. Its type
    /// tells what it is.
    fn subinterfaces(&mut self) {
        let names_one = |leaf: Node| leaf.ty().is_some_and(|ty| ty.name() == "network-instance-subintf-name" || ty.name().starts_with("subinterface-"));
        let mut found: Vec<(usize, &'a str, Cow<'a, str>, bool)> = Vec::new();
        for (id, block) in self.tree.blocks.iter().enumerate().skip(1) {
            let vxlan = block.kw == "vxlan-interface" && self.tree.blocks[block.parent].kw == "network-instance";
            let key = block.schema.filter(|schema| schema.kind() == NodeKind::List).and_then(|schema| schema.keys().next());
            if let (Some(&name), true) = (block.keys.first(), vxlan || key.is_some_and(names_one)) {
                found.push((id, block.kw, Cow::Borrowed(name), true));
            }
            for leaf in block.leaves.iter().filter(|leaf| leaf.schema.is_some_and(names_one)) {
                found.extend(leaf.values.iter().map(|value| (id, leaf.name, value.clone(), false)));
            }
        }
        for (from, leaf, name, by_key) in found {
            let Cow::Borrowed(name) = name else { continue };
            let Some((base, index)) = name.rsplit_once('.') else { continue };
            // One of a network instance may have any name, with an `interface-ref` to what it is.
            let instance = self.chain(from).get(1).copied().filter(|&top| self.tree.blocks[top].kw == "network-instance");
            let own = instance.and_then(|instance| self.tree.find_in(instance, "interface", name));
            let refers = |id: usize| self.tree.blocks[id].children.iter().any(|&child| self.tree.blocks[child].kw == "interface-ref");
            if own.is_some_and(|own| own != from) || refers(from) {
                self.add(from, own, leaf, name, by_key);
                continue;
            }
            let (of, unit) = if base.starts_with("vxlan") { ("tunnel-interface", "vxlan-interface") } else { ("interface", "subinterface") };
            match self.tree.find(&[(of, base)]) {
                None => self.lacks(from, leaf, Cow::Borrowed(base), vec![of]),
                Some(on) => match self.tree.find_in(on, unit, index) {
                    Some(to) => self.add(from, Some(to), leaf, name, by_key),
                    None => self.lacks(from, leaf, Cow::Borrowed(name), vec![unit]),
                },
            }
        }
    }

    /// Ties a port to what it is in: one of a breakout (`1/1/c1/1`) to its connector (`1/1/c1`), any
    /// other to its MDA, its XIOM or its card, whichever is configured.
    fn hardware(&mut self, port: usize, id: &str) {
        let parts: Vec<&str> = id.split('/').collect();
        // Not on a card: `A/1`, `esat-1/1/1`, `pxc-1.a`.
        if parts.len() < 3 || parts[0].is_empty() || !parts[0].bytes().all(|byte| byte.is_ascii_digit()) {
            return;
        }
        if parts.len() >= 4 && parts[parts.len() - 2].starts_with('c') {
            let connector = parts[..parts.len() - 1].join("/");
            if let Some(to) = self.tree.find(&[("port", &connector)]) {
                return self.add(port, Some(to), "connector", &connector, true);
            }
        }
        let Some(mut slot) = self.tree.find(&[("card", parts[0])]) else { return };
        for part in &parts[1..3] {
            let kind = if part.starts_with('x') { "xiom" } else { "mda" };
            let Some(next) = self.tree.find_in(slot, kind, part) else { break };
            slot = next;
            if kind == "mda" {
                break;
            }
        }
        let (kw, key) = (self.tree.blocks[slot].kw, self.tree.blocks[slot].key.to_string());
        self.add(port, Some(slot), kw, &key, true);
    }
}

#[cfg(test)]
mod tests;
