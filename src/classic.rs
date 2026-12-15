//! The SR OS classic CLI: the commands of each release, and what a document says that they do
//! not have.

use flate2::read::GzDecoder;
use std::cell::Cell;
use std::io::Read;
use std::sync::{LazyLock, OnceLock};

use crate::check::Diag;
use crate::classic_md::Rule;
use crate::lang::{indent, span, tokens, Nos};

/// For each release, the classic commands and how they read in MD-CLI. Written by
/// `classic-convert/pack.py`, which describes the format.
static PACKED: &[u8] = include_bytes!("../sros/classic.bin.gz");

/// The most steps taken to match a line against one syntax form. A line that takes more is
/// accepted.
const MAX_STEPS: usize = 20_000;

/// A piece of the packed data: a text and the nodes under it, which other nodes may share. In the
/// `tree` part of a release it is a classic command: its keyword, then its syntax forms, a line
/// each. In the `map` and `any` parts it is a rule that says how a statement reads in MD-CLI.
pub struct Node {
    pub text: &'static str,
    kids: Vec<u32>,
    /// The text as a rule, read when first used.
    pub rule: OnceLock<Rule>,
}

/// The nodes, each after those under it: the last is the root, with a node for each release,
/// the oldest first.
static NODES: LazyLock<Vec<Node>> = LazyLock::new(|| decode().expect("classic.bin.gz is read at build time and tested"));

fn uvarint(data: &[u8], at: &mut usize) -> Option<usize> {
    let (mut value, mut shift) = (0usize, 0u32);
    loop {
        let byte = *data.get(*at)?;
        *at += 1;
        value |= ((byte & 0x7f) as usize).checked_shl(shift)?;
        if byte < 0x80 {
            return Some(value);
        }
        shift += 7;
    }
}

fn decode() -> Option<Vec<Node>> {
    let mut data = Vec::new();
    GzDecoder::new(PACKED).read_to_end(&mut data).ok()?;
    let data: &'static [u8] = data.leak();
    let mut at = 0;
    let size = uvarint(data, &mut at)?;
    let texts: Vec<&'static str> = std::str::from_utf8(data.get(at..at.checked_add(size)?)?).ok()?.split('\0').collect();
    at += size;
    let count = uvarint(data, &mut at)?;
    let (mut nodes, mut unused) = (Vec::with_capacity(count.min(data.len())), 0);
    for number in 0..count {
        // A text that no node before has is the next of the texts; another is named by its place.
        let text = match uvarint(data, &mut at)? {
            0 => {
                unused += 1;
                *texts.get(unused - 1)?
            }
            place => *texts.get(place - 1)?,
        };
        let count = uvarint(data, &mut at)?;
        let kid = |_| Some(number.checked_sub(uvarint(data, &mut at)?).filter(|&kid| kid < number)? as u32);
        let kids = (0..count).map(kid).collect::<Option<Vec<u32>>>()?;
        nodes.push(Node { text, kids, rule: OnceLock::new() });
    }
    nodes.last().is_some_and(|root| !root.kids.is_empty()).then_some(nodes)
}

/// The newest release that is no newer than `version`, which `26.3.R2` is of `26.3`: the oldest
/// for an earlier version, the newest when the version is not known.
pub fn release(version: &str) -> &'static Node {
    let root = &NODES[NODES.len() - 1];
    let number = |text: &str| {
        let mut parts = text.split('.').map(|part| part.parse::<u32>().unwrap_or(0));
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
    };
    let fits = root.kids().rev().find(|release| version.is_empty() || number(release.text) <= number(version));
    fits.or_else(|| root.kids().next()).unwrap_or(root)
}

/// The keyword of a statement: what follows `no`, or its first token.
pub fn keyword<'a>(tokens: &[&'a str]) -> &'a str {
    match tokens {
        ["no", keyword, ..] => keyword,
        _ => tokens.first().copied().unwrap_or(""),
    }
}

impl Node {
    pub fn kids(&self) -> impl DoubleEndedIterator<Item = &'static Node> + '_ {
        self.kids.iter().map(|&kid| &NODES[kid as usize])
    }

    pub fn has_kids(&self) -> bool {
        !self.kids.is_empty()
    }

    pub fn kid(&self, text: &str) -> Option<&'static Node> {
        self.kids().find(|kid| kid.text == text)
    }

    /// The command of that keyword under this one. Commands are sorted by keyword.
    pub fn command(&self, keyword: &str) -> Option<&'static Node> {
        let found = self.kids.binary_search_by(|&kid| NODES[kid as usize].text.split('\n').next().unwrap_or("").cmp(keyword));
        found.ok().map(|at| &NODES[self.kids[at] as usize])
    }

    /// The syntax forms of a command, those that start with `no` too.
    pub fn forms(&self) -> impl Iterator<Item = &'static str> {
        self.text.split('\n').skip(1)
    }

    /// Whether the tokens of a statement fit one of the forms, where what follows is a subcommand
    /// on the same line: a config has `community "x" members "y"`, and `members` is a subcommand.
    fn accepts(&self, tokens: &[&str]) -> bool {
        let no = tokens.first() == Some(&"no");
        let mut forms = self.forms().filter(|form| form.starts_with("no ") == no).peekable();
        // Only forms of the other kind are listed: there is nothing to check against.
        if forms.peek().is_none() {
            return true;
        }
        let rest = |i: usize| i == tokens.len() || (i > 0 && self.command(keyword(&tokens[i..])).is_some_and(|kid| kid.accepts(&tokens[i..])));
        forms.any(|form| {
            // A form that cannot be read refuses nothing.
            let Some(elems) = parse_form(form) else { return true };
            let matcher = Matcher { tokens, steps: Cell::new(0) };
            matcher.seq(&elems, 0, 0, 0, &rest) || matcher.steps.get() > MAX_STEPS
        })
    }
}

/// What a classic document says that the command tree of the release of `version` does not
/// have: commands that do not exist where they are used, and parameters that no syntax form takes.
pub fn check(nos: Nos, text: &str, version: &str) -> Vec<Diag> {
    let tree = release(version).kid("tree");
    let mut out = Vec::new();
    // The open blocks: their indentation and their command, which under an unknown command is
    // not known either.
    let mut stack: Vec<(usize, Option<&'static Node>)> = Vec::new();
    for (number, line) in text.split('\n').enumerate() {
        let trimmed = line.trim();
        if nos.is_skipped(trimmed) || trimmed == "exit" || trimmed == "exit all" {
            continue;
        }
        let indent = indent(line);
        while stack.last().is_some_and(|block| block.0 >= indent) {
            stack.pop();
        }
        let Some(&(_, parent)) = stack.last() else {
            if trimmed == "configure" {
                stack.push((indent, tree));
            }
            continue;
        };
        let Some(parent) = parent else {
            stack.push((indent, None));
            continue;
        };
        let tokens = tokens(trimmed);
        let keyword = keyword(&tokens);
        let command = parent.command(keyword);
        let mut warn = |part: &str, message: String| {
            let (start, end) = span(line, part).unwrap_or((0, line.len()));
            out.push(Diag { line: number, start, end, warning: true, message });
        };
        match command {
            None => warn(keyword, format!("Unknown classic command: {keyword}")),
            Some(command) if !command.accepts(&tokens) => {
                let no = tokens.first() == Some(&"no");
                let forms: Vec<&str> = command.forms().filter(|form| form.starts_with("no ") == no).collect();
                warn(trimmed, format!("Doesn't match the syntax:\n{}", forms.join("\n")));
            }
            Some(_) => {}
        }
        stack.push((indent, command));
    }
    out
}

/// One piece of a syntax form.
struct Elem {
    kind: Kind,
    /// Written with `...` after it: it may come more than once.
    repeat: bool,
}

enum Kind {
    Word(&'static str),
    /// `<slot>`: any one token.
    Slot,
    /// `[group]`: a sequence that may be left out.
    Optional(Vec<Elem>),
    /// `{a | b}`: one of some sequences.
    Choice(Vec<Vec<Elem>>),
}

impl Kind {
    fn once(self) -> Elem {
        Elem { kind: self, repeat: false }
    }
}

/// The words, the slots and the marks `[ ] { } | ...` of a syntax form. A note in parentheses
/// after `...`, as in `(up to 8 max)`, is left out.
fn form_tokens(form: &str) -> Vec<&str> {
    const MARKS: &[u8] = b"[]{}|";
    let bytes = form.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if bytes[i] == b' ' {
            i += 1;
        } else if bytes[i..].starts_with(b"...") {
            out.push("...");
            i += 3;
            if bytes.get(i) == Some(&b'(') {
                i += bytes[i..].iter().position(|&byte| byte == b')').map_or(0, |end| end + 1);
            }
        } else if MARKS.contains(&bytes[i]) {
            out.push(&form[i..i + 1]);
            i += 1;
        } else {
            // A word, or a slot, which may have brackets in it: `<sdp-id[:vc-id]>`.
            let (mut end, mut depth) = (i, 0);
            while end < bytes.len() {
                match bytes[end] {
                    b'<' => depth += 1,
                    b'>' => depth -= 1,
                    byte if depth == 0 && (byte == b' ' || MARKS.contains(&byte) || bytes[end..].starts_with(b"...")) => break,
                    _ => {}
                }
                end += 1;
            }
            out.push(&form[i..end]);
            i = end;
        }
    }
    out
}

/// A syntax form as its pieces, if it can be read.
fn parse_form(form: &'static str) -> Option<Vec<Elem>> {
    sequence(&form_tokens(form), &mut 0, "")
}

/// The pieces from token `at` up to one of the marks in `stop`, which is left to be read; to the
/// end of the form when `stop` is empty.
fn sequence(tokens: &[&'static str], at: &mut usize, stop: &str) -> Option<Vec<Elem>> {
    let mut out: Vec<Elem> = Vec::new();
    while let Some(&token) = tokens.get(*at) {
        *at += 1;
        match token {
            "]" | "}" | "|" => {
                *at -= 1;
                return stop.contains(token).then_some(out);
            }
            "..." => {
                if let Some(last) = out.last_mut() {
                    last.repeat = true;
                }
            }
            "[" => {
                // `[a b]`, or `[a|b]` for a choice that may be left out.
                let mut choices = alternatives(tokens, at, "|]")?;
                let group = if choices.len() > 1 { vec![Kind::Choice(choices).once()] } else { placeholder(choices.swap_remove(0)) };
                out.push(Kind::Optional(group).once());
            }
            "{" => {
                let choices: Vec<Vec<Elem>> = alternatives(tokens, at, "|}")?.into_iter().map(placeholder).collect();
                // Choices of keywords may combine: `route-target {<rt>|export <rt>|import <rt>}`
                // takes `route-target export x import y`.
                let keywords = choices.iter().filter(|choice| matches!(choice.first(), Some(Elem { kind: Kind::Word(_), .. }))).count();
                out.push(Elem { kind: Kind::Choice(choices), repeat: keywords > 1 });
            }
            slot if slot.contains('<') => out.push(Kind::Slot.once()),
            word => out.push(Kind::Word(word).once()),
        }
    }
    stop.is_empty().then_some(out)
}

/// The sequences between `|` marks, up to the mark that closes their group.
fn alternatives(tokens: &[&'static str], at: &mut usize, stop: &str) -> Option<Vec<Vec<Elem>>> {
    let mut out = Vec::new();
    loop {
        out.push(sequence(tokens, at, stop)?);
        let mark = *tokens.get(*at)?;
        *at += 1;
        if mark != "|" {
            return Some(out);
        }
    }
}

/// A group of one word that names a value, as what it stands for: the 26.7 tree prints
/// `lacp [mode]` for what takes `lacp active`.
fn placeholder(group: Vec<Elem>) -> Vec<Elem> {
    let [Elem { kind: Kind::Word(word), .. }] = group.as_slice() else { return group };
    // The values as the router lists them when one is wrong; none where any value is taken.
    let values: &[&str] = match *word {
        "delivery-type" => &["gre", "mpls", "l2tpv3", "gre-eth-bridged"],
        "mode" => &["active", "passive"],
        "type" | "direction" | "queue-type" | "session-id-type" | "ip-address" | "ipv6-address" => &[],
        _ => return group,
    };
    if values.is_empty() {
        return vec![Kind::Slot.once()];
    }
    vec![Kind::Choice(values.iter().map(|value| vec![Kind::Word(value).once()]).collect()).once()]
}

/// Matches the tokens of a statement against a syntax form.
struct Matcher<'a> {
    tokens: &'a [&'a str],
    steps: Cell<usize>,
}

impl Matcher<'_> {
    /// Whether the tokens from `i` on fit `elems`, and `then` takes where they end. The required
    /// pieces go in order, from piece `required` on. Optional groups may come anywhere, each once
    /// (`used` has a bit for those that have): classic takes `name "x" create` where the form
    /// says `[create] [name <name>]`.
    fn seq(&self, elems: &[Elem], used: u64, mut required: usize, i: usize, then: &dyn Fn(usize) -> bool) -> bool {
        self.steps.set(self.steps.get() + 1);
        if self.steps.get() > MAX_STEPS {
            return false;
        }
        while elems.get(required).is_some_and(|elem| matches!(elem.kind, Kind::Optional(_))) {
            required += 1;
        }
        if required == elems.len() && then(i) {
            return true;
        }
        if let Some(elem) = elems.get(required) {
            let after = |j: usize| self.seq(elems, used, required + 1, j, then) || (elem.repeat && j > i && self.seq(elems, used, required, j, then));
            if self.one(elem, i, &after) {
                return true;
            }
        }
        elems.iter().enumerate().take(64).any(|(place, elem)| {
            let Kind::Optional(group) = &elem.kind else { return false };
            let free = used & (1 << place) == 0 || elem.repeat;
            free && self.seq(group, 0, 0, i, &|j| j > i && self.seq(elems, used | 1 << place, required, j, then))
        })
    }

    fn one(&self, elem: &Elem, i: usize, then: &dyn Fn(usize) -> bool) -> bool {
        match &elem.kind {
            Kind::Word(word) => self.tokens.get(i) == Some(word) && then(i + 1),
            Kind::Slot => i < self.tokens.len() && then(i + 1),
            Kind::Choice(choices) => choices.iter().any(|choice| self.seq(choice, 0, 0, i, then)),
            Kind::Optional(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each warning as the line it is on and the first line of its message.
    fn warnings(text: &str) -> Vec<String> {
        let lines: Vec<&str> = text.split('\n').collect();
        let found = crate::check::document(Nos::Sros, text, None);
        found.iter().map(|diag| format!("{} | {}", &lines[diag.line][diag.start..diag.end], diag.message.split('\n').next().unwrap())).collect()
    }

    #[test]
    fn classic_is_checked_against_the_command_tree() {
        let text = r#"# TiMOS-B-26.7.R1
exit all
configure
    system
        name "pe1"
        chassis-mode d
    exit
    lag 1
        lacp active administrative-key 32768
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            shutdown now
        exit
        isis 0
            level-capability level-3
        exit
        bgp
            group "rr"
                family vpn-ipv4 evpn
                neighbor 10.0.0.2
                exit
            exit
        exit
        policy-options
            community "c" members "65000:1"
        exit
    exit
    service
        customer 100 name "a" create
        exit
        sdp 10 mpls create
            far-end
        exit
        vprn 100 name "l3" customer 100 create
            bogus 1
                route-distinguisher 1:1
            exit
        exit
        epipe 1 name "e" customer 100 create
            bgp 1
                route-target export target:1:1 import target:1:1
            exit
        exit
    exit
exit all
"#;
        assert_eq!(
            warnings(text),
            [
                "chassis-mode | Unknown classic command: chassis-mode",
                "shutdown now | Doesn't match the syntax:",
                "level-capability level-3 | Doesn't match the syntax:",
                "far-end | Doesn't match the syntax:",
                "bogus | Unknown classic command: bogus",
            ]
        );
        assert_eq!(warnings("configure {\n    bogus\n}\n"), [] as [&str; 0]);
        assert_eq!(warnings("configure {\n    system {\n}\n").len(), 1);
    }

    /// The tree is that of the release of the config: the newest that is no newer, and the oldest
    /// for anything before it.
    #[test]
    fn the_tree_follows_the_release() {
        let text = "configure\n    system\n        bluetooth\n        exit\n    exit\n    router Base\n        evpn-neighbor-synchronization\n        exit\n    exit\nexit all\n";
        for (version, unknown) in [
            // The newest tree: the command is gone in 26.7.
            ("", vec!["bluetooth"]),
            ("26.7.R1", vec!["bluetooth"]),
            ("26.10.R1", vec!["bluetooth"]),
            ("26.3.R1", vec![]),
            ("25.10.R2", vec!["evpn-neighbor-synchronization"]),
            ("25.7.R1", vec!["evpn-neighbor-synchronization"]),
            ("23.10.R1", vec!["evpn-neighbor-synchronization"]),
        ] {
            let banner = if version.is_empty() { String::new() } else { format!("# TiMOS-B-{version} both/x86_64 Nokia 7750 SR\n") };
            let found: Vec<String> = crate::check::document(Nos::Sros, &format!("{banner}{text}"), None).iter().map(|diag| diag.message.replace("Unknown classic command: ", "")).collect();
            assert_eq!(found, unknown, "{version}");
        }
    }

    #[test]
    fn every_form_is_read_as_tokens() {
        assert_eq!(form_tokens("a [b <c[:d]>]...(up to 8 max) {e|f}"), ["a", "[", "b", "<c[:d]>", "]", "...", "{", "e", "|", "f", "}"]);
        assert!(parse_form("a [b").is_none() && parse_form("a ]").is_none() && parse_form("a {b|c} [d]...").is_some());
    }
}
