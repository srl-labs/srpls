//! SR OS classic config as MD-CLI, by the rules that are packed with the classic command tree.
//!
//! A rule is `<classic statement> [-> <md> ; <md> ...]`:
//!
//! - Without `->` the statement reads the same in MD. `-> -`: it is not in MD. `-> ?`: it cannot
//!   be converted. A statement with no rule at all is copied as written, with a bare flag `x` as
//!   `x true` and `no x` as `x false`. `create` is ignored.
//! - The first MD item is where the statement lives, and what is nested in it goes under it; the
//!   other items are relative to it. `.` is where the parent lives, `/x` is from `/configure`,
//!   `//x` is outside it, and each `../` climbs one classic level.
//! - `<x>` is one token, `<ip>/<len>` splits one, and `<x...>` is the rest: an MD line for each,
//!   or all in one as `[<x>]`, in quotes as `["<x>"]`. Slots carry down to nested statements.
//!   `<c:customer>` is the name of customer `<c>`; [`slot_value`] has the other conversions.
//!   Quotes are kept, except inside an MD token that is in quotes.
//! - `x [y <a>] [z]` is `x` with any of these options, in any order. MD items with `<a>` in them
//!   are left out when `y` is not there, and so are those written `?z ...` when `z` is not.
//! - `x ...` is `x` with any arguments or none, for the rules under it: it does not say how `x`
//!   itself reads.
//! - `x {}` is a list entry or a container with nothing set. `!x` takes back a line that is
//!   already written.

use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::LazyLock;

use crate::classic::{keyword, release, Node};
use crate::lang::{indent, Nos};

const MD_ROOT: &str = "/configure";

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a pattern that is written here")
}

/// A token of a statement or of a rule: a string in quotes, or what stands between spaces.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| regex(r#""(?:[^"\\]|\\.)*"|[^\t\n\f\r ]+"#));
/// `<name>`, `<name:kind>` or `<name...>`.
static SLOT: LazyLock<Regex> = LazyLock::new(|| regex(r"<([0-9A-Za-z_]+)(?::([0-9A-Za-z_-]+))?(\.\.\.)?>"));
static OPTION: LazyLock<Regex> = LazyLock::new(|| regex(r" \[[a-z][^\]]*\]"));
static LAG: LazyLock<Regex> = LazyLock::new(|| regex(r"^lag-([0-9]+)(:.*)?$"));
static BARE_WORD: LazyLock<Regex> = LazyLock::new(|| regex(r"^[a-z][a-z0-9-]*$"));
/// A secret, which with how it is hashed is one value in MD.
static SECRET: LazyLock<Regex> = LazyLock::new(|| regex(r#"^"?([^\t\n\f\r "]*[A-Z0-9][^\t\n\f\r "]*)"?$"#));
static HASH: LazyLock<Regex> = LazyLock::new(|| regex(r"^(hash2?|hash3)$"));
/// MD has MAC addresses with colons.
static DASHED_MAC: LazyLock<Regex> = LazyLock::new(|| regex(r"^[0-9a-fA-F]{2}(-[0-9a-fA-F]{2}){5}$"));

/// What the slots matched, as written in classic, quotes kept. An option that is not there has
/// its slots, and itself as `?keyword`, with no values.
type Captures = HashMap<String, Vec<String>>;

/// A rule, read from its text.
pub struct Rule {
    pattern: Vec<Pat>,
    /// The MD items. None when the statement reads the same in MD.
    outs: Option<Vec<&'static str>>,
}

/// Matches one classic token, or the rest of them.
enum Pat {
    Word(String),
    /// A slot that is a whole token.
    Slot(String),
    /// A token with slots in it: what it looks like, with a group for each slot, and their names.
    Slots(Regex, Vec<String>),
    /// `<name...>`: all of the tokens but those of what the pattern has after it.
    Rest(String),
    /// `...`: the rest, if there is any.
    Any,
    /// Groups that may be there, in any order. The last of a pattern.
    Options(Vec<Group>),
}

struct Group {
    /// The keyword the group starts with.
    word: String,
    pattern: Vec<Pat>,
}

impl Group {
    fn key(&self) -> String {
        format!("?{}", self.word)
    }
}

impl Node {
    fn as_rule(&self) -> &Rule {
        self.rule.get_or_init(|| {
            let (pattern, outs) = self.text.split_once(" -> ").map_or((self.text, None), |(pattern, outs)| (pattern, Some(outs)));
            Rule { pattern: parse_pattern(pattern), outs: outs.map(|outs| outs.split(" ; ").collect()) }
        })
    }

    /// A look at the first word, before the rule is read.
    fn may_match(&self, word: &str) -> bool {
        let first = self.text.split(' ').next().unwrap_or("");
        first == word || first.contains('<')
    }
}

fn parse_pattern(text: &str) -> Vec<Pat> {
    let groups: Vec<Group> = (OPTION.find_iter(text))
        .map(|found| {
            let pattern = parse_pattern(&found.as_str()[2..found.len() - 1]);
            let word = match pattern.first() {
                Some(Pat::Word(word)) => word.clone(),
                _ => String::new(),
            };
            Group { word, pattern }
        })
        .collect();
    let text = OPTION.replace_all(text, "");
    let mut out: Vec<Pat> = (TOKEN.find_iter(&text))
        .map(|token| {
            let token = token.as_str();
            let slots: Vec<regex::Captures> = SLOT.captures_iter(token).collect();
            let Some(first) = slots.first() else {
                return if token == "..." { Pat::Any } else { Pat::Word(token.to_owned()) };
            };
            if first.get(3).is_some() {
                return Pat::Rest(first[1].to_owned());
            }
            if first[0].len() == token.len() {
                return Pat::Slot(first[1].to_owned());
            }
            let (mut pattern, mut at) = ("^".to_owned(), 0);
            for slot in &slots {
                let whole = slot.get(0).map_or(0..0, |whole| whole.range());
                pattern += &regex::escape(&token[at..whole.start]);
                pattern += "(.+)";
                at = whole.end;
            }
            pattern += &regex::escape(&token[at..]);
            pattern += "$";
            match Regex::new(&pattern) {
                Ok(pattern) => Pat::Slots(pattern, slots.iter().map(|slot| slot[1].to_owned()).collect()),
                Err(_) => Pat::Word(token.to_owned()),
            }
        })
        .collect();
    if !groups.is_empty() {
        out.push(Pat::Options(groups));
    }
    out
}

/// What the tokens put in the slots of a pattern, on top of the captures of the statements around,
/// if they fit it.
fn matches(pattern: &[Pat], tokens: &[String], captures: &Captures) -> Option<Captures> {
    let mut got = captures.clone();
    for (i, pat) in pattern.iter().enumerate() {
        match pat {
            Pat::Any => return Some(got),
            Pat::Options(groups) => return match_options(groups, &tokens[i.min(tokens.len())..], got),
            _ => {}
        }
        let token = tokens.get(i)?;
        match pat {
            Pat::Rest(name) => {
                let after = &pattern[i + 1..];
                let end = tokens.len().checked_sub(after.len()).filter(|&end| end > i)?;
                got.insert(name.clone(), tokens[i..end].to_vec());
                return matches(after, &tokens[end..], &got);
            }
            Pat::Word(word) if word != token => return None,
            Pat::Slot(name) => {
                got.insert(name.clone(), vec![token.clone()]);
            }
            Pat::Slots(pattern, names) => {
                let found = pattern.captures(token)?;
                for (name, value) in names.iter().zip(found.iter().skip(1)) {
                    got.insert(name.clone(), vec![value.map_or("", |value| value.as_str()).to_owned()]);
                }
            }
            _ => {}
        }
    }
    (tokens.len() == pattern.len()).then_some(got)
}

/// Takes the tokens as any of the groups, each at most once.
fn match_options(groups: &[Group], mut tokens: &[String], mut got: Captures) -> Option<Captures> {
    // A group that is not there empties its slots, so that what a statement around has in them
    // is not used.
    for group in groups {
        got.insert(group.key(), Vec::new());
        for pat in &group.pattern {
            match pat {
                Pat::Slot(name) => drop(got.insert(name.clone(), Vec::new())),
                Pat::Slots(_, names) => names.iter().for_each(|name| drop(got.insert(name.clone(), Vec::new()))),
                _ => {}
            }
        }
    }
    'tokens: while !tokens.is_empty() {
        for group in groups {
            let size = group.pattern.len();
            if size == 0 || size > tokens.len() || got.get(&group.key()).is_some_and(|taken| !taken.is_empty()) {
                continue;
            }
            if let Some(mut captures) = matches(&group.pattern, &tokens[..size], &got) {
                captures.insert(group.key(), vec![group.word.clone()]);
                (got, tokens) = (captures, &tokens[size..]);
                continue 'tokens;
            }
        }
        return None;
    }
    Some(got)
}

/// Whether an MD template is about an option that is not there.
fn missing(template: &str, captures: &Captures) -> bool {
    SLOT.captures_iter(template).any(|slot| captures.get(&slot[1]).is_some_and(Vec::is_empty))
}

/// An MD template with the captures in it: a line for each value of a `<x...>` slot, or all of
/// them in one line inside brackets.
fn fill(template: &str, captures: &Captures, names: &HashMap<String, String>) -> Vec<String> {
    for slot in SLOT.captures_iter(template) {
        let (whole, name, kind) = (&slot[0], &slot[1], slot.get(2).map_or("", |kind| kind.as_str()));
        let Some(values) = captures.get(name).filter(|values| !values.is_empty()) else { continue };
        // Each value in quotes.
        let quoted = format!(r#"["{whole}"]"#);
        if template.contains(&quoted) {
            let list: Vec<String> = values.iter().map(|value| format!(r#""{}""#, unquote(value))).collect();
            let list = format!("[{}]", list.join(" "));
            let filled = fill(&template.replacen(&quoted, "\0", 1), captures, names);
            return filled.iter().map(|line| line.replacen('\0', &list, 1)).collect();
        }
        if values.len() < 2 || matches!(kind, "units" | "minutes" | "hex") {
            continue;
        }
        let with = |value: String| {
            let mut captures = captures.clone();
            captures.insert(name.to_owned(), vec![value]);
            captures
        };
        if template.contains(&format!("[{whole}]")) {
            return fill(template, &with(values.join(" ")), names);
        }
        let pairs = kind == "pairs" && values.len() % 2 == 0;
        let values: Vec<String> = if pairs { values.chunks(2).map(|pair| pair.join(" ")).collect() } else { values.clone() };
        return values.into_iter().flat_map(|value| fill(template, &with(value), names)).collect();
    }
    let token = |token: regex::Match| {
        let token = token.as_str();
        let value = |slot: &regex::Captures| {
            let (name, kind) = (&slot[1], slot.get(2).map_or("", |kind| kind.as_str()));
            let Some(values) = captures.get(name).filter(|values| !values.is_empty()) else { return slot[0].to_owned() };
            let mut value = slot_value(values, kind, captures);
            if let Some(named) = names.get(&format!("{kind} {}", unquote(&value))).filter(|named| !kind.is_empty() && !named.is_empty()) {
                value = named.clone();
            }
            if token.starts_with('"') {
                value = unquote(&value).to_owned();
            }
            value
        };
        SLOT.replace_all(token, value).into_owned()
    };
    vec![TOKEN.find_iter(template).map(token).collect::<Vec<_>>().join(" ")]
}

/// What a slot of that kind holds, as MD has it.
fn slot_value(values: &[String], kind: &str, captures: &Captures) -> String {
    let value = &values[0];
    let number = |text: &str| text.parse::<i64>().ok();
    let converted = match kind {
        "units" => Some(sum_units(values)),
        "minutes" => {
            let sum = sum_units(values);
            Some(number(&sum).map_or(sum, |seconds| (seconds / 60).to_string()))
        }
        "kb" => number(value).map(|kb| kb.wrapping_mul(1024).to_string()),
        "bare" => Some(unquote(value).to_owned()),
        "dec" => based(value).map(|number| number.to_string()),
        "lower" => Some(value.to_lowercase()),
        "hex" => Some(hex(values)),
        // A mask is ones and then zeros.
        "masklen" => (value.parse::<Ipv4Addr>().ok().map(u32::from))
            .filter(|mask| mask.checked_shl(mask.leading_ones()).unwrap_or(0) == 0)
            .map(|mask| mask.leading_ones().to_string()),
        // `last-<slot>`: the last of a count of numbers that start at what the slot holds.
        _ => (kind.strip_prefix("last-").and_then(|slot| captures.get(slot)?.first())).and_then(|start| {
            let count = number(value)?;
            Some(number(start).unwrap_or(0).wrapping_add(count).wrapping_sub(1).to_string())
        }),
    };
    converted.unwrap_or_else(|| value.clone())
}

/// A whole number with its base in how it starts: `0x` for 16, `0b` for 2, `0o` or `0` for 8.
fn based(text: &str) -> Option<i64> {
    let (negative, digits) = text.strip_prefix('-').map_or((false, text.strip_prefix('+').unwrap_or(text)), |digits| (true, digits));
    let lower = digits.to_ascii_lowercase();
    let (radix, digits) = match lower.as_bytes() {
        [b'0', b'x', ..] => (16, &lower[2..]),
        [b'0', b'b', ..] => (2, &lower[2..]),
        [b'0', b'o', ..] => (8, &lower[2..]),
        [b'0', _, ..] => (8, &lower[1..]),
        _ => (10, lower.as_str()),
    };
    let number = i64::from_str_radix(digits, radix).ok().filter(|_| digits.starts_with(|digit: char| digit.is_ascii_alphanumeric()))?;
    Some(if negative { number.wrapping_neg() } else { number })
}

/// `hrs 1 min 30` added up: MD has plain seconds, or kbps. Anything else is left as it is.
fn sum_units(values: &[String]) -> String {
    let unit = |name: &str| {
        Some(match name {
            "days" => 86_400i64,
            "hrs" => 3600,
            "min" => 60,
            "sec" | "kbps" => 1,
            "tbps" => 1_000_000_000,
            "gbps" => 1_000_000,
            "mbps" => 1000,
            _ => return None,
        })
    };
    let amount = |pair: &[String]| Some(unit(&pair[0])?.wrapping_mul(pair.get(1)?.parse::<i64>().ok()?));
    let amounts: Option<Vec<i64>> = values.chunks(2).map(amount).collect();
    amounts.map_or_else(|| values.join(" "), |amounts| amounts.iter().fold(0i64, |sum, amount| sum.wrapping_add(*amount)).to_string())
}

/// IP addresses as one hex string, or a number in hex. Anything else is left as it is.
fn hex(values: &[String]) -> String {
    let one = |value: &String| match value.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => Some(address.octets().iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
        Ok(IpAddr::V6(address)) => Some(address.octets().iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
        Err(_) => value.parse::<i64>().ok().map(|number| format!("{}{:x}", if number < 0 { "-" } else { "" }, number.unsigned_abs())),
    };
    let parts: Option<Vec<String>> = values.iter().map(one).collect();
    parts.map_or_else(|| values.join(" "), |parts| format!("0x{}", parts.concat()))
}

fn unquote(text: &str) -> &str {
    text.strip_prefix('"').and_then(|text| text.strip_suffix('"')).unwrap_or(text)
}

/// A classic statement.
struct Statement<'a> {
    indent: usize,
    text: &'a str,
    tokens: Vec<String>,
    /// Whether others are nested in it.
    block: bool,
}

fn statements(nos: Nos, text: &str) -> Vec<Statement<'_>> {
    const SERVICES: [&str; 6] = ["vprn", "vpls", "epipe", "ipipe", "cpipe", "ies"];
    // Named by their number when they have no name, as services are.
    const POLICIES: [&str; 5] = ["sap-ingress", "sap-egress", "ip-filter", "ipv6-filter", "mac-filter"];
    let mut out: Vec<Statement> = Vec::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if nos.is_skipped(trimmed) {
            continue;
        }
        let indent = indent(line);
        if let Some(last) = out.last_mut() {
            last.block |= indent > last.indent || (trimmed == "exit" && indent == last.indent);
        }
        let mut tokens: Vec<String> = TOKEN.find_iter(trimmed).map(|token| token.as_str().to_owned()).filter(|token| token != "create").collect();
        // A service of before they had names: MD names it by its number, as the router does.
        if tokens.len() > 2 && SERVICES.contains(&tokens[0].as_str()) && tokens[2] == "customer" {
            let mut name = format!(r#""{}""#, tokens[1]);
            if let Some(at) = tokens.iter().position(|token| token == "name").filter(|&at| at > 0 && at + 1 < tokens.len()) {
                name = tokens[at + 1].clone();
                tokens.drain(at..at + 2);
            }
            tokens.splice(2..2, ["name".to_owned(), name]);
        }
        if tokens.len() == 2 && POLICIES.contains(&tokens[0].as_str()) {
            let name = format!(r#""{}""#, tokens[1]);
            tokens.extend(["name".to_owned(), name]);
        }
        out.push(Statement { indent, text: trimmed, tokens, block: false });
    }
    out.retain(|statement| statement.text != "exit" && statement.text != "exit all" && !statement.tokens.is_empty());
    out
}

/// The names that MD refers by in place of numbers: `customer 100` to the name of customer 100.
fn names(statements: &[Statement]) -> HashMap<String, String> {
    let mut names: HashMap<String, String> = HashMap::new();
    for policy in ["sap-ingress 1", "sap-egress 1"] {
        names.insert(policy.to_owned(), "default".to_owned());
    }
    // The eth-cfm domain last seen, and the diameter-application-policy that is being read.
    let (mut domain, mut diameter) = ("", "");
    for statement in statements {
        let tokens = &statement.tokens;
        if tokens.len() > 3 && tokens[2] == "name" {
            // A number without a name may refer to one that has it.
            let name = names.entry(format!("{} {}", tokens[0], tokens[1])).or_default();
            if name.is_empty() || unquote(&tokens[3]) != tokens[1] {
                name.clone_from(&tokens[3]);
            }
        }
        // The numbers of eth-cfm are scoped: that of an association is in its domain.
        if tokens.len() > 1 && tokens[0] == "domain" {
            domain = &tokens[1];
        }
        if let Some(at) = tokens.iter().position(|token| token == "admin-name").filter(|&at| at > 1 && at + 1 < tokens.len()) {
            match tokens[0].as_str() {
                "domain" => drop(names.insert(format!("domain {domain}"), tokens[at + 1].clone())),
                "association" => drop(names.insert(format!("association {domain} {}", tokens[1]), tokens[at + 1].clone())),
                _ => {}
            }
        }
        // MD has a list of Diameter policies for each application, which classic says inside one.
        if let [first, second] = tokens.as_slice() {
            if first == "diameter-application-policy" {
                diameter = unquote(second);
            } else if first == "application" && !diameter.is_empty() && ["gx", "gy", "nasreq"].contains(&second.as_str()) {
                names.insert(format!("diameter-application {diameter}"), second.clone());
            }
        }
    }
    names
}

/// A classic statement that others may be nested in.
#[derive(Clone)]
struct Block {
    indent: usize,
    /// The rules for what is in it.
    rules: Vec<&'static Node>,
    /// Where it lives in MD. Empty when it is not converted.
    path: String,
    captures: Captures,
    /// Its command in the classic tree, if it is there.
    command: Option<&'static Node>,
    /// Its classic path, to say what cannot be converted.
    text: String,
}

struct Converter {
    /// The rules that apply in any block.
    anywhere: Vec<&'static Node>,
    events: Option<&'static Node>,
    names: HashMap<String, String>,
    /// `configure`.
    top: Block,
    /// The open blocks, under one that stands for the document and stays.
    stack: Vec<Block>,
    md: MdLines,
    failed: Vec<String>,
}

impl Converter {
    fn new(release: &'static Node, statements: &[Statement]) -> Converter {
        let kids = |part: &str| release.kid(part).map_or_else(Vec::new, |part| part.kids().collect());
        let top = Block { indent: 0, rules: kids("map"), path: MD_ROOT.to_owned(), captures: Captures::new(), command: release.kid("tree"), text: "configure".to_owned() };
        let mut base = top.clone();
        // With a `configure`, only what is in it is config; a fragment without one all is.
        if statements.iter().any(|statement| statement.text == "configure") {
            base.path.clear();
        }
        Converter { anywhere: kids("any"), events: release.kid("events"), names: names(statements), top, stack: vec![base], md: MdLines::default(), failed: Vec::new() }
    }

    fn add(&mut self, statement: &mut Statement) {
        while self.stack.len() > 1 && self.stack[self.stack.len() - 1].indent >= statement.indent {
            self.stack.pop();
        }
        if statement.text == "configure" && self.stack.len() == 1 {
            self.stack.push(Block { indent: statement.indent, ..self.top.clone() });
            return;
        }
        self.resolve_names(&mut statement.tokens);
        let block = self.convert(statement);
        self.stack.push(block);
    }

    /// Puts the names that MD has in place of numbers, where the rules cannot.
    fn resolve_names(&self, tokens: &mut [String]) {
        if tokens.len() > 2 && (tokens[0] == "event-control" || tokens[0] == "event") {
            let application = unquote(&tokens[1]).to_owned();
            // An event is `<number> <name>` under its application.
            let events = self.events.into_iter().flat_map(Node::kids).filter(|kid| kid.text == application).flat_map(Node::kids);
            let number = format!("{} ", tokens[2]);
            if let Some(name) = events.filter_map(|event| event.text.strip_prefix(&number)).find(|name| !name.is_empty()) {
                (tokens[1], tokens[2]) = (application, name.to_owned());
            }
        }
        // A lag with a name: MD has its name in SAPs too.
        for token in tokens.iter_mut() {
            let named = LAG.captures(token).and_then(|lag| {
                let name = unquote(self.names.get(&format!("lag {}", &lag[1]))?);
                (!name.is_empty()).then(|| format!("{name}{}", lag.get(2).map_or("", |sap| sap.as_str())))
            });
            if let Some(named) = named {
                *token = named;
            }
        }
        if let Some(at) = tokens.iter().position(|token| token == "association").filter(|&at| at > 1 && at + 1 < tokens.len() && tokens[at - 2] == "domain") {
            let (domain, association) = (tokens[at - 1].clone(), tokens[at + 1].clone());
            let name = |key: String| self.names.get(&key).filter(|name| !name.is_empty()).cloned();
            if let Some(name) = name(format!("domain {domain}")) {
                tokens[at - 1] = name;
            }
            if let Some(name) = name(format!("association {domain} {association}")) {
                tokens[at + 1] = name;
            }
        }
    }

    /// Writes the MD lines of a statement, and gives it as a block for what is nested in it.
    fn convert(&mut self, statement: &Statement) -> Block {
        let parent = &self.stack[self.stack.len() - 1];
        let words: Vec<&str> = statement.text.split_whitespace().collect();
        let mut block = Block {
            indent: statement.indent,
            rules: Vec::new(),
            path: String::new(),
            captures: parent.captures.clone(),
            command: parent.command.and_then(|command| command.command(keyword(&words))),
            text: format!("{} {}", parent.text, statement.text),
        };
        if parent.path.is_empty() {
            self.failed.push(block.text.clone());
            return block;
        }
        let rule;
        (rule, block.captures, block.rules) = self.find_rule(&statement.tokens, parent);
        let Some(outs) = templates(statement, rule, block.command) else {
            self.failed.push(block.text.clone());
            return block;
        };
        // A container: it is in MD if something in it is.
        if let (true, [_], true, Some(same)) = (statement.block, statement.tokens.as_slice(), rule.is_none_or(|rule| rule.outs.is_none()), outs.first()) {
            block.path = format!("{} {same}", parent.path);
            return block;
        }
        for (i, template) in outs.iter().enumerate() {
            self.write(template, i == 0, i == 0 && (statement.block || outs.len() > 1), &mut block);
        }
        block
    }

    /// The first rule that says how the tokens read in MD, if one does. The captures, and the
    /// rules for what is nested, are those of all the rules that fit.
    fn find_rule(&self, tokens: &[String], parent: &Block) -> (Option<&'static Rule>, Captures, Vec<&'static Node>) {
        let (mut rule, mut captures, mut nested) = (None, parent.captures.clone(), Vec::new());
        for &node in parent.rules.iter().chain(&self.anywhere) {
            if !node.may_match(&tokens[0]) {
                continue;
            }
            let read = node.as_rule();
            let Some(mut got) = matches(&read.pattern, tokens, &parent.captures) else { continue };
            if rule.is_none() && (read.outs.is_some() || !matches!(read.pattern.last(), Some(Pat::Any))) {
                rule = Some(read);
                std::mem::swap(&mut captures, &mut got);
            }
            for (name, values) in got {
                captures.entry(name).or_insert(values);
            }
            nested.extend(node.kids());
        }
        (rule, captures, nested)
    }

    /// Fills in one of the MD templates of a block. The first sets where the block lives, which
    /// the others are under.
    fn write(&mut self, template: &str, first: bool, is_entry: bool, block: &mut Block) {
        let mut template = template;
        if template.starts_with('?') {
            let (option, rest) = template.split_once(' ').unwrap_or((template, ""));
            if block.captures.get(option).is_none_or(Vec::is_empty) {
                return;
            }
            template = rest;
        }
        if missing(template, &block.captures) {
            return;
        }
        let parent = self.stack[self.stack.len() - 1].path.clone();
        let base = if first { parent.clone() } else { block.path.clone() };
        for item in fill(template, &block.captures, &self.names) {
            let (item, remove) = item.strip_prefix('!').map_or((item.as_str(), false), |item| (item, true));
            let (path, empty) = self.resolve(item, &base);
            if remove {
                self.md.dropped.insert(path);
                block.path.clone_from(&parent);
                continue;
            }
            if first {
                block.path.clone_from(&path);
            }
            self.md.add(&path, is_entry || empty);
        }
    }

    /// The MD path of an item relative to `base`, and whether it is an entry with nothing set.
    fn resolve<'a>(&'a self, item: &str, mut base: &'a str) -> (String, bool) {
        let (mut item, is_entry) = item.strip_suffix(" {}").map_or((item, false), |item| (item, true));
        let mut up = self.stack.len().checked_sub(2);
        while let (Some(rest), Some(level)) = (item.strip_prefix("../"), up) {
            (item, base, up) = (rest, &self.stack[level].path, level.checked_sub(1));
        }
        if item == "." {
            (base.to_owned(), true)
        } else if let Some(outside) = item.strip_prefix("//") {
            (format!("/{outside}"), is_entry)
        } else if let Some(rooted) = item.strip_prefix('/') {
            (format!("{MD_ROOT} {rooted}"), is_entry)
        } else {
            (format!("{base} {item}"), is_entry)
        }
    }
}

/// How a statement reads in MD, by its rule or without one: nothing when MD does not have it,
/// and `None` when it cannot be converted.
fn templates(statement: &Statement, rule: Option<&Rule>, command: Option<&Node>) -> Option<Vec<String>> {
    let tokens = &statement.tokens;
    let same = tokens.join(" ");
    Some(match rule {
        Some(Rule { outs: Some(outs), .. }) => match outs.first() {
            Some(&"?") => return None,
            Some(&"-") => Vec::new(),
            _ => outs.iter().map(|out| (*out).to_owned()).collect(),
        },
        Some(_) => vec![same],
        // `no x` is `x false` in MD if `x` is a plain flag.
        None if tokens[0] == "no" => {
            command.filter(|command| tokens.len() == 2 && !command.has_kids() && command.forms().any(|form| form == tokens[1]))?;
            vec![format!("{} false", tokens[1])]
        }
        None if tokens.len() == 1 && !statement.block && BARE_WORD.is_match(&same) => vec![format!("{same} true")],
        None => vec![same],
    })
}

/// MD-CLI flat lines, in the order they are written.
#[derive(Default)]
struct MdLines {
    lines: Vec<String>,
    /// For each line, whether it only makes a list entry or a container.
    entry: HashMap<String, bool>,
    dropped: HashSet<String>,
}

impl MdLines {
    fn add(&mut self, line: &str, is_entry: bool) {
        let line = md_values(line);
        match self.entry.get_mut(&line) {
            Some(entry) => *entry &= is_entry,
            None => {
                self.lines.push(line.clone());
                self.entry.insert(line.clone(), is_entry);
            }
        }
        self.dropped.remove(&line);
        // The last one set wins: a block may be printed twice, the first time shut down.
        for (value, opposite) in [(" enable", " disable"), (" disable", " enable"), (" true", " false"), (" false", " true")] {
            if let Some(leaf) = line.strip_suffix(value) {
                self.dropped.insert(format!("{leaf}{opposite}"));
            }
        }
    }

    /// The lines as `info flat` has them: without the entries that another line goes through, and
    /// with a leaf-list in one line.
    fn result(&self) -> Vec<String> {
        let kept = || self.lines.iter().filter(|line| !self.dropped.contains(*line));
        // A line that is taken back does not keep its entry.
        let implied: HashSet<&str> = kept().flat_map(|line| line.match_indices(' ').map(move |(at, _)| &line[..at])).collect();
        let (mut out, mut lists) = (Vec::<String>::new(), HashMap::<&str, usize>::new());
        for line in kept().filter(|line| !(self.entry.get(*line) == Some(&true) && implied.contains(line.as_str()))) {
            if let Some((leaf, values)) = line.strip_suffix(']').and_then(|line| line.split_once(" [")) {
                if let Some(&at) = lists.get(leaf) {
                    out[at].pop();
                    out[at] += &format!(" {values}]");
                    continue;
                }
                lists.insert(leaf, out.len());
            }
            out.push(line.clone());
        }
        out
    }
}

/// A line with the classic values in its tokens as MD has them: `"secret" hash2` is
/// `"secret hash2"`, and `00-11-22-33-44-55` is `00:11:22:33:44:55`. What is in quotes is kept.
fn md_values(line: &str) -> String {
    let tokens: Vec<regex::Match> = TOKEN.find_iter(line).collect();
    let (mut out, mut written, mut i) = (String::new(), 0, 0);
    while i < tokens.len() {
        let (start, token) = (tokens[i].start(), tokens[i].as_str());
        let hashed = tokens.get(i + 1).filter(|next| i > 0 && HASH.is_match(next.as_str()));
        let value = if let (Some(secret), Some(hash)) = (SECRET.captures(token), hashed) {
            i += 1;
            format!(r#""{} {}""#, &secret[1], hash.as_str())
        } else if DASHED_MAC.is_match(token) {
            token.replace('-', ":")
        } else {
            i += 1;
            continue;
        };
        out += &line[written..start];
        out += &value;
        written = tokens[i].end();
        i += 1;
    }
    out + &line[written..]
}

/// A classic document as flat MD-CLI, and how many of its statements could not be converted:
/// those are listed as comments before the first line of config. A statement without a rule is
/// taken to read the same in MD. The result is for review: checking it against the schema shows
/// what MD-CLI does not take.
pub fn convert(nos: Nos, text: &str) -> (String, usize) {
    let mut statements = statements(nos, text);
    let mut converter = Converter::new(release(&nos.version(text)), &statements);
    for statement in &mut statements {
        converter.add(statement);
    }
    // The comments at the top stay: the version is in them.
    let is_header = |line: &&str| line.trim().is_empty() || nos.is_comment(line.trim());
    let mut out: String = text.split_inclusive('\n').take_while(is_header).collect();
    if !converter.failed.is_empty() {
        out += &format!("\n# {} classic statements not converted:\n", converter.failed.len());
        converter.failed.iter().for_each(|failed| out += &format!("# {failed}\n"));
    }
    converter.md.result().iter().for_each(|line| out += &format!("{line}\n"));
    (out, converter.failed.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::Format;

    /// The MD is what a mixed-mode SR OS 26.7 shows for the same classic config, with the
    /// admin-states that are the default.
    #[test]
    fn classic_reads_as_md() {
        let (got, failed) = convert(
            Nos::Sros,
            r#"# TiMOS-B-26.7.R1 both/x86_64 Nokia 7750 SR
exit all
configure
    log
        log-id 10 name "10"
            shutdown
        exit
        log-id 10 name "10"
            from main security
            no shutdown
        exit
    exit
    filter
        ip-filter 10 name "edge" create
            default-action forward
        exit
    exit
    lag 1
        port 1/1/c1/1
        lacp active administrative-key 32768
    exit
    port 1/1/c2
        ethernet
        exit
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            ingress
                filter ip 10
            exit
            no local-proxy-arp
            no description
        exit
        policy-options
            begin
            community "c" members "65000:1" "65000:2"
            commit
        exit
        bgp
            group "rr"
                family vpn-ipv4 evpn
                export "a" "b"
                neighbor 10.0.0.2
                    peer-as 65001
                exit
            exit
        exit
    exit
    service
        customer 100 name "cust-a" create
        exit
        vprn 101 customer 1 create
        exit
        vprn 100 name "l3" customer 100 create
            route-distinguisher 65000:100
            bgp
                ebgp-default-reject-policy import
                group "ce"
                exit
            exit
            no shutdown
        exit
    exit
exit all
"#,
        );
        let want = r#"# TiMOS-B-26.7.R1 both/x86_64 Nokia 7750 SR

# 1 classic statements not converted:
# configure router Base interface "to-p1" no description
/configure log log-id "10" source main true
/configure log log-id "10" source security true
/configure log log-id "10" admin-state enable
/configure filter ip-filter "edge" filter-id 10
/configure filter ip-filter "edge" default-action accept
/configure lag "lag-1" port 1/1/c1/1
/configure lag "lag-1" lacp mode active
/configure lag "lag-1" lacp administrative-key 32768
/configure port 1/1/c2
/configure router "Base" interface "to-p1" ipv4 primary address 10.1.1.0
/configure router "Base" interface "to-p1" ipv4 primary prefix-length 31
/configure router "Base" interface "to-p1" ingress filter ip "edge"
/configure router "Base" interface "to-p1" local-proxy-arp false
/configure policy-options community "c" member "65000:1"
/configure policy-options community "c" member "65000:2"
/configure router "Base" bgp ebgp-default-reject-policy import false
/configure router "Base" bgp ebgp-default-reject-policy export false
/configure router "Base" bgp group "rr" family vpn-ipv4 true
/configure router "Base" bgp group "rr" family evpn true
/configure router "Base" bgp group "rr" export policy ["a" "b"]
/configure router "Base" bgp neighbor "10.0.0.2" group "rr"
/configure router "Base" bgp neighbor "10.0.0.2" peer-as 65001
/configure service customer "cust-a" customer-id 100
/configure service vprn "101" service-id 101
/configure service vprn "101" customer "1"
/configure service vprn "l3" service-id 100
/configure service vprn "l3" customer "cust-a"
/configure service vprn "l3" bgp-ipvpn mpls route-distinguisher "65000:100"
/configure service vprn "l3" bgp-ipvpn mpls admin-state enable
/configure service vprn "l3" bgp ebgp-default-reject-policy export false
/configure service vprn "l3" bgp group "ce"
/configure service vprn "l3" admin-state enable
"#;
        assert_eq!((got.as_str(), failed), (want, 1));
        assert_eq!(Nos::Sros.format(&got), Format::Flat);
    }

    /// Rules for units, for blocks with other arguments, and for options of a statement.
    #[test]
    fn rules_convert_values_and_options() {
        let (got, _) = convert(
            Nos::Sros,
            r#"configure
    qos
        sap-egress 8 name "out" create
            queue 2 expedite create
                port-parent level 8 weight 10 cir-level 7
            exit
        exit
    exit
    lag 40
        port 1/1/c3/1 1/1/c4/1 priority 100 sub-group 2
    exit
    router Base
        static-route-entry 10.0.0.0/8
            next-hop "to-p1"
                no shutdown
            exit
        exit
        dhcp
            local-dhcp-server "d" create
                pool "p" create
                    max-lease-time hrs 1 min 30
                exit
            exit
        exit
        ldp
            interface-parameters
                interface "to-p1" dual-stack
                    ipv4
                        hello 15 3
                    exit
                exit
            exit
        exit
    exit
    service
        vpls 5 name "l2" customer 1 create
            spoke-sdp 60:5 vc-type vlan create
                vlan-vc-tag 7
            exit
        exit
    exit
"#,
        );
        for want in [
            r#"/configure qos sap-egress "out" queue 2 port-parent weight 10"#,
            r#"/configure qos sap-egress "out" queue 2 port-parent cir-level 7"#,
            r#"/configure lag "lag-40" port 1/1/c3/1 priority 100"#,
            r#"/configure lag "lag-40" port 1/1/c4/1 sub-group 2"#,
            r#"/configure router "Base" static-routes route 10.0.0.0/8 route-type unicast interface "to-p1" admin-state enable"#,
            r#"/configure router "Base" dhcp-server dhcpv4 "d" pool "p" max-lease-time 5400"#,
            r#"/configure router "Base" ldp interface-parameters interface "to-p1" ipv4 hello timeout 15"#,
            r#"/configure service vpls "l2" spoke-sdp 60:5 vc-type vlan"#,
            r#"/configure service vpls "l2" spoke-sdp 60:5 vlan-vc-tag 7"#,
        ] {
            assert!(got.contains(&format!("{want}\n")), "no {want} in\n{got}");
        }
    }

    /// What MD shows for the same classic config differs by release.
    #[test]
    fn the_rules_follow_the_release() {
        let wanted: [(&str, &[&str]); 2] = [
            (
                "25.7.R1",
                &[
                    r#"/configure filter ip-filter "f" entry 10 match dst-port port-list "web""#,
                    "/configure ipsec ike-policy 1 ike-version-2",
                    "/configure ipsec ike-policy 1 pfs dh-group group-14",
                ],
            ),
            ("26.7.R1", &[r#"/configure filter ip-filter "f" entry 10 match dst-port port-list ["web"]"#, "/configure ipsec ike-policy 1 pfs"]),
        ];
        for (version, lines) in wanted {
            let text = format!(
                r#"# version={version}
configure
    filter
        ip-filter 1 name "f" create
            entry 10 create
                match protocol tcp
                    dst-port port-list "web"
                exit
            exit
        exit
    exit
    ipsec
        ike-policy 1 create
            ike-version 2
            auth-method psk
            pfs dh-group 14
        exit
    exit
"#
            );
            let (got, _) = convert(Nos::Sros, &text);
            for want in lines {
                assert!(got.contains(&format!("{want}\n")), "{version}: no {want} in\n{got}");
            }
            assert!(!got.contains("ike-version-1"), "{version}: IKEv2 is IKEv1 in\n{got}");
        }
    }

    /// A line that is taken back does not hide the entry it went through.
    #[test]
    fn a_dropped_line_keeps_its_entry() {
        let mut md = MdLines::default();
        md.add(r#"/configure router "Base" interface "x""#, true);
        md.add(r#"/configure router "Base" interface "x" admin-state disable"#, false);
        md.add(r#"/configure router "Base" interface "x" admin-state enable"#, false);
        md.dropped.insert(r#"/configure router "Base" interface "x" admin-state enable"#.to_owned());
        assert_eq!(md.result(), [r#"/configure router "Base" interface "x""#]);
    }

    #[test]
    fn classic_values_are_written_as_md_has_them() {
        for (line, want) in [
            (r#"/configure system security user "a" password "AbC1" hash2"#, r#"/configure system security user "a" password "AbC1 hash2""#),
            ("/configure x authentication-key AbC1 hash", r#"/configure x authentication-key "AbC1 hash""#),
            ("/configure x mac 00-11-22-aa-bb-cc", "/configure x mac 00:11:22:aa:bb:cc"),
            (r#"/configure x description "uplink 00-11-22-33-44-55 to core""#, r#"/configure x description "uplink 00-11-22-33-44-55 to core""#),
            (r#"/configure x description "VLAN100 hash2 table""#, r#"/configure x description "VLAN100 hash2 table""#),
            (
                r#"/configure x description "say \"hi\" 00-11-22-33-44-55" mac 00-11-22-33-44-55"#,
                r#"/configure x description "say \"hi\" 00-11-22-33-44-55" mac 00:11:22:33:44:55"#,
            ),
        ] {
            assert_eq!(md_values(line), want);
        }
    }

    #[test]
    fn slots_are_converted_by_kind() {
        let values = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>();
        let start = Captures::from([("first".to_owned(), values(&["10"]))]);
        for (kind, given, want) in [
            ("units", &["hrs", "1", "min", "30"][..], "5400"),
            ("units", &["hrs", "x"], "hrs x"),
            ("minutes", &["hrs", "2"], "120"),
            ("kb", &["2"], "2048"),
            ("bare", &["\"a\""], "a"),
            ("dec", &["0x8100"], "33024"),
            ("dec", &["010"], "8"),
            ("lower", &["AB"], "ab"),
            ("hex", &["10.0.0.1", "255"], "0x0a000001ff"),
            ("masklen", &["255.255.254.0"], "23"),
            ("masklen", &["255.0.255.0"], "255.0.255.0"),
            ("last-first", &["5"], "14"),
            ("", &["x"], "x"),
        ] {
            assert_eq!(slot_value(&values(given), kind, &start), want, "{kind} {given:?}");
        }
    }
}
