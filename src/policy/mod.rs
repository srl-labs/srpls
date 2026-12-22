//! Policies and filters as rules: each entry tests its conditions (`prefix-list = loopbacks`,
//! `protocol = direct`). When all of them hold, its actions apply in order (`local-preference =
//! 200`), and it ends (accept, reject) or goes on to the next entry. When none matched, the default
//! action decides.

use serde::Serialize;
use std::collections::HashMap;

use crate::lang::{Format, Nos};
use crate::model::{base, definition, wire, Base, Collection, Ref};
use crate::tree::{Block, Tree};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    Policy,
    Filter,
}

/// How an entry ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Accept,
    Reject,
    /// Goes on to the next entry.
    Next,
    NextPolicy,
    Other,
    /// No action says.
    None,
}

/// What makes a block a policy or a filter.
struct Kind {
    ty: Type,
    nos: Nos,
    lists: &'static [&'static str],
    /// What the list is in: SR Linux has an ACL of the name `ipv4-filter` too.
    parent: &'static str,
    entries: &'static [&'static str],
    conditions: &'static [&'static str],
}

const KINDS: [Kind; 4] = [
    Kind { ty: Type::Policy, nos: Nos::Sros, lists: &["policy-statement"], parent: "policy-options", entries: &["entry", "named-entry"], conditions: &["from", "to", "conditional-expression"] },
    Kind { ty: Type::Filter, nos: Nos::Sros, lists: &["ip-filter", "ipv6-filter", "mac-filter"], parent: "filter", entries: &["entry"], conditions: &["match"] },
    Kind { ty: Type::Policy, nos: Nos::Srlinux, lists: &["policy"], parent: "routing-policy", entries: &["statement"], conditions: &["match"] },
    Kind { ty: Type::Filter, nos: Nos::Srlinux, lists: &["acl-filter", "ipv4-filter", "ipv6-filter", "mac-filter"], parent: "acl", entries: &["entry"], conditions: &["match"] },
];

/// The lists that a name may be of, by the end of the setting that has the name.
const NAMED: [(&str, &[&str]); 7] = [
    ("standard-community", &["standard-community-set"]),
    ("extended-community", &["extended-community-set"]),
    ("prefix-list", &["prefix-list", "ip-prefix-list", "ipv4-prefix-list", "ipv6-prefix-list"]),
    ("prefix-set", &["prefix-set"]),
    ("community", &["community", "community-set"]),
    ("communities", &["community", "community-set"]),
    ("as-path", &["as-path", "as-path-set"]),
];

wire! {
/// A condition or an action: `protocol = tcp`.
pub struct Term {
    /// What it is of: `src-ip`, `ip-prefix-list`.
    pub path: Vec<String>,
    /// `=`, `<`, `>`, `<=` or `>=`.
    pub operator: &'static str,
    /// Empty if there is nothing to say but the path.
    pub value: String,
    pub line: usize,
    /// The lists that the value names, in order. Empty if it names none that the config has.
    pub targets: Vec<Ref>,
}

/// An entry of a policy or a filter. When all its conditions hold, its actions apply in order, and
/// it ends or goes on to the next.
pub struct Entry {
    #[serde(flatten)]
    pub base: Base,
    /// What tells it from the others: `entry 10`.
    pub part: String,
    /// Its key. Empty for the default action.
    pub name: String,
    /// An entry without any takes everything.
    pub conditions: Vec<Term>,
    pub actions: Vec<Term>,
    /// The action that says how it ends, as it is written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verb: Option<String>,
    pub outcome: Outcome,
}

/// A routing policy or a filter.
pub struct RuleSet {
    #[serde(flatten)]
    pub base: Base,
    /// `policy-statement`, `ip-filter`, `acl-filter`.
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
    /// The name that the classic CLI gives a filter beside its number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// In the order that they are tried in.
    pub entries: Vec<Entry>,
    /// What applies when no entry matched.
    pub default_action: Entry,
}
}

/// Whether the things of a type in a section of the config are policies or filters.
pub fn is_rules(section: &str, ty: &str) -> bool {
    KINDS.iter().any(|kind| kind.parent == section && kind.lists.contains(&ty))
}

pub fn is_entry(block: Block) -> bool {
    block.parent().and_then(kind_of).is_some_and(|kind| kind.entries.contains(&block.kw()))
}

/// Whether a block is in the part of the config that has the filters.
pub fn is_filters(block: Block) -> bool {
    block.around().any(|around| matches!(around.kw(), "filter" | "acl"))
}

fn kind_of(block: Block) -> Option<&'static Kind> {
    let parent = block.parent()?.kw();
    KINDS.iter().find(|kind| block.is_list() && kind.nos == block.tree.nos && kind.parent == parent && kind.lists.contains(&block.kw()))
}

/// Whether a classic action sends what matched somewhere else: `forward next-hop 10.0.0.1`.
fn redirects(action: Block) -> bool {
    action.leaves().iter().any(|leaf| leaf.name == "forward" && !leaf.first().is_empty()) || (action.key() == "forward" && !action.leaves().is_empty())
}

fn outcome(verb: Option<&str>, action: Option<Block>, format: Format) -> Outcome {
    match verb {
        // MD-CLI has `forward` for redirects only.
        Some("forward") if format == Format::Classic && !action.is_some_and(redirects) => Outcome::Accept,
        None => Outcome::None,
        Some("accept") => Outcome::Accept,
        Some("reject" | "drop") => Outcome::Reject,
        // SR OS leaves an entry with `ignore-match` out.
        Some("next-entry" | "next-statement" | "ignore-match") => Outcome::Next,
        Some("next-policy") => Outcome::NextPolicy,
        Some(_) => Outcome::Other,
    }
}

/// A setting: the containers that it is in with its name, its value and its line.
struct Setting {
    path: Vec<String>,
    value: String,
    /// Each value on its own, for those that are names.
    names: Vec<String>,
    line: usize,
    /// Whether it is in a container `ipv6`, which the path leaves out.
    ipv6: bool,
}

/// The settings in a block, less those that `skip` names.
fn settings(block: Block, path: &[String], skip: &dyn Fn(&str) -> bool) -> Vec<Setting> {
    let on = |name: &str| path.iter().cloned().chain([name.to_owned()]).collect::<Vec<_>>();
    let ipv6 = block.kw() == "ipv6" || block.parent().is_some_and(|parent| parent.kw() == "ipv6");
    let mut out = Vec::new();
    // What two settings say together is one: `operator ge` with `value 1024`, `address` with `mask`,
    // and `range { start 1 end 5 }`, which is `1..5`.
    let compared = block.leaf("operator").zip(block.leaf("value"));
    let masked = block.leaf("address").zip(block.leaf("mask"));
    let range = block.leaf("start").zip(block.leaf("end")).filter(|_| block.kw() == "range" && path.len() > 1);
    if let Some((operator, value)) = compared {
        out.push(Setting { path: on(operator.first()), value: value.text(), names: Vec::new(), line: value.line, ipv6 });
    }
    if let Some((address, mask)) = masked {
        out.push(Setting { path: on("address"), value: format!("{} mask {}", address.first(), mask.first()), names: Vec::new(), line: address.line, ipv6 });
    }
    if let Some((start, end)) = range {
        out.push(Setting { path: path[..path.len() - 1].to_vec(), value: format!("{}..{}", start.first(), end.first()), names: Vec::new(), line: start.line, ipv6 });
    }
    let taken = |name: &str| match name {
        "operator" | "value" => compared.is_some(),
        "address" | "mask" => masked.is_some(),
        "start" | "end" => range.is_some(),
        _ => false,
    };
    for leaf in block.leaves().iter().filter(|leaf| !skip(leaf.name) && !taken(leaf.name)) {
        // `protocol { name [bgp] }` is `protocol bgp`.
        let mut path = if matches!(leaf.name, "name" | "value") { path.to_vec() } else { on(&leaf.written()) };
        let mut names: Vec<String> = leaf.values.iter().map(|value| value.to_string()).collect();
        // Classic has what the names are of before them: `community add "x"`, `src-ip ip-prefix-list "x"`.
        let led = block.tree.format == Format::Classic && names.len() > 1 && matches!((leaf.name, names[0].as_str()), ("community", "add" | "remove" | "replace") | ("src-ip" | "dst-ip", "ip-prefix-list" | "ipv6-prefix-list"));
        if led {
            path.push(names.remove(0));
        }
        out.push(Setting { path, value: names.join(" "), names, line: leaf.line, ipv6 });
    }
    for child in block.children() {
        let skipped = skip(child.kw());
        // SR Linux has the verb as a container: `accept { }`.
        if skipped && child.leaves().is_empty() && child.children().next().is_none() {
            continue;
        }
        // `ipv4 { protocol tcp }` is `protocol tcp`.
        let at = if skipped || matches!(child.kw(), "ipv4" | "ipv6") { path.to_vec() } else { on(child.kw()) };
        let keyed = if child.key().is_empty() { at.clone() } else { at.iter().cloned().chain([child.key().to_owned()]).collect() };
        let inner = settings(child, &keyed, skip);
        if inner.is_empty() {
            out.push(Setting { path: at, value: child.key().to_owned(), names: vec![child.key().to_owned()], line: child.line(), ipv6 });
        }
        out.extend(inner);
    }
    out
}

/// The policies of a document are read with the lists that they name at hand.
struct Reader<'t> {
    lists: HashMap<(&'t str, &'t str), Block<'t>>,
}

impl<'t> Reader<'t> {
    fn new(tree: &'t Tree<'t>) -> Reader<'t> {
        let mut lists = HashMap::new();
        for block in tree.all().filter(|block| block.is_list() && NAMED.iter().any(|named| named.1.contains(&block.kw()))) {
            lists.entry((block.kw(), block.key())).or_insert(block);
        }
        Reader { lists }
    }

    /// The lists that a setting names. When the config has some of them, those that it does not
    /// have are there too, by a key that is in no collection.
    fn targets(&self, setting: &Setting) -> Vec<Ref> {
        let path = setting.path.join(" ");
        let path = [" add", " remove", " replace"].iter().find_map(|end| path.strip_suffix(end)).unwrap_or(&path);
        let path = path.strip_suffix("-set").filter(|path| !path.ends_with("prefix")).unwrap_or(path);
        let Some((_, kinds)) = NAMED.iter().find(|(end, _)| path.ends_with(end)) else { return Vec::new() };
        // Lists of the two address families may have one name.
        let other = |kind: &str| kind == if setting.ipv6 || path.ends_with("ipv6-prefix-list") { "ipv4-prefix-list" } else { "ipv6-prefix-list" };
        let kinds: Vec<&str> = kinds.iter().copied().filter(|kind| !other(kind) && !(*kind == "ip-prefix-list" && path.ends_with("ipv6-prefix-list"))).collect();
        let named = |name: &String| kinds.iter().find_map(|kind| definition(*self.lists.get(&(*kind, name.as_str()))?)).map(|(to, _)| to);
        let found: Vec<Option<Ref>> = setting.names.iter().map(named).collect();
        if found.iter().all(Option::is_none) {
            return Vec::new();
        }
        let missing = |name: &String| Ref { collection: Collection::Lists, key: format!("{} {name}", kinds[0]), part: None };
        found.into_iter().zip(&setting.names).map(|(to, name)| to.unwrap_or_else(|| missing(name))).collect()
    }

    fn term(&self, setting: Setting) -> Term {
        let targets = self.targets(&setting);
        let Setting { mut path, mut value, line, .. } = setting;
        // `dst-port { lt 1024 }` is `dst-port < 1024`.
        let operator = match path.last().map(String::as_str).filter(|_| path.len() > 1) {
            Some("eq" | "set") => Some("="),
            Some("lt") => Some("<"),
            Some("gt") => Some(">"),
            Some("le") => Some("<="),
            Some("ge") => Some(">="),
            _ => None,
        };
        if operator.is_some() {
            path.pop();
        }
        // Classic has it in the value: `dst-port eq 22`.
        let signed = value.split_once(' ').filter(|_| operator.is_none() && targets.is_empty());
        let signed = signed.and_then(|(word, rest)| [("eq", "="), ("lt", "<"), ("gt", ">")].iter().find(|sign| sign.0 == word).map(|sign| (sign.1, rest.to_owned())));
        let operator = operator.or(signed.as_ref().map(|signed| signed.0));
        value = signed.map_or(value, |signed| signed.1);
        Term { path, operator: operator.unwrap_or("="), value, line, targets }
    }

    fn entry(&self, block: Block<'t>, name: &str, action: Option<Block<'t>>, verb: Option<String>, conditions: Vec<Term>) -> Entry {
        // Where a redirect goes is told with the actions.
        let redirect = action.is_some_and(redirects);
        let skip = |name: &str| (Some(name) == verb.as_deref() && !redirect) || matches!(name, "action-type" | "policy-result");
        let actions = action.map(|action| settings(action, &[], &skip)).unwrap_or_default().into_iter().map(|setting| self.term(setting)).collect();
        Entry { base: base(block), part: block.label(), name: name.to_owned(), conditions, actions, outcome: outcome(verb.as_deref(), action, block.tree.format), verb }
    }

    fn conditions(&self, entry: Block<'t>, kind: &Kind) -> Vec<Term> {
        let mut out = Vec::new();
        for kw in kind.conditions {
            let base: Vec<String> = if matches!(*kw, "from" | "match") { Vec::new() } else { vec![(*kw).to_owned()] };
            for block in entry.children().filter(|child| child.kw() == *kw) {
                // Classic `match protocol tcp`: the key names what the word after it is of.
                let bare = |name: &str| !block.key().is_empty() && block.leaf(name).is_some_and(|leaf| leaf.first().is_empty());
                let named = block.leaves().iter().filter(|leaf| bare(leaf.name)).map(|leaf| Setting {
                    path: base.iter().cloned().chain([block.key().to_owned()]).collect(),
                    value: leaf.name.to_owned(),
                    names: vec![leaf.name.to_owned()],
                    line: leaf.line,
                    ipv6: false,
                });
                out.extend(named.chain(settings(block, &base, &bare)).map(|setting| self.term(setting)));
            }
        }
        out
    }

    fn rules(&self, block: Block<'t>) -> Option<RuleSet> {
        let kind = kind_of(block)?;
        let filter = kind.ty == Type::Filter;
        // An `entry` is tried by its number. A `statement` and a `named-entry` are tried in the order
        // of the document, also when their names are numbers.
        let number = |entry: &Block| if entry.kw() == "entry" { entry.key().parse().unwrap_or(u64::MAX) } else { u64::MAX };
        let mut entries: Vec<Block> = block.children().filter(|child| kind.entries.contains(&child.kw())).collect();
        entries.sort_by_key(number);
        let entries = entries.into_iter().map(|entry| {
            let action = entry.child("action");
            // The classic CLI may have the verb alone on the line: `action drop`.
            let verb = verb(action, filter).or_else(|| entry.value("action"));
            self.entry(entry, entry.key(), action, verb, self.conditions(entry, kind))
        });
        let entries = entries.collect();

        let default = block.child("default-action");
        let verb = default.map_or_else(|| block.value("default-action"), |default| verb(Some(default), true));
        // A filter of SR OS drops what no entry matched unless it says otherwise. What a policy
        // does is up to the protocol.
        let verb = verb.or_else(|| (filter && kind.nos == Nos::Sros).then(|| "drop".to_owned()));
        let fallback = self.entry(default.unwrap_or(block), "", default, verb, Vec::new());
        let default_action = Entry { base: Base { description: None, ..fallback.base }, part: "default-action".to_owned(), ..fallback };

        // Classic: `ip-filter 10 name "edge"`.
        let alias = block.value("name").filter(|name| name != block.key());
        Some(RuleSet { base: base(block), ty: block.kw().to_owned(), name: block.key().to_owned(), alias, entries, default_action })
    }
}

/// The verb of an action: `action-type accept`, `policy-result accept`, classic `action accept`, or
/// where nothing else can be there (`bare`) `drop { }`.
fn verb(action: Option<Block>, bare: bool) -> Option<String> {
    let action = action?;
    let key = || Some(action.key().to_owned()).filter(|key| !key.is_empty());
    let alone = || action.leaves().iter().find(|leaf| leaf.first().is_empty() || leaf.name == "forward").map(|leaf| leaf.name.to_owned()).or_else(|| Some(action.children().next()?.kw().to_owned()));
    action.value("action-type").or_else(|| action.value("policy-result")).or_else(key).or_else(|| alone().filter(|_| bare))
}

/// The policies and the filters of a document with their blocks.
pub fn rules<'t>(tree: &'t Tree<'t>) -> Vec<(Block<'t>, RuleSet)> {
    let reader = Reader::new(tree);
    tree.all().filter_map(|block| Some((block, reader.rules(block)?))).collect()
}

#[cfg(test)]
mod tests;
