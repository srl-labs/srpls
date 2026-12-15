//! What an SR OS document configures, as a tree: its hardware, LAGs, routers and services.

use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

use crate::lang::{line_at, tokens, Format, Nos};

const GROUPS: [&str; 5] = ["Hardware", "LAGs", "Routing Instances", "SRv6", "Services"];

/// The keywords of a path that name an item, the token after each being its key. With each: the
/// group the item is in when it is in no other item, the name of its kind, and its admin state
/// when the config leaves that out, as both CLIs do with a default. A port is down by default
/// in MD-CLI; the classic CLI always prints its state, except for the ports of a CPM, which
/// are up. The SRv6 ones are items only under `router X segment-routing segment-routing-v6`.
const OBJECTS: [(&str, &str, &str, &str); 22] = [
    ("card", "Hardware", "Card", "up"),
    ("xiom", "Hardware", "XIOM", "up"),
    ("mda", "Hardware", "MDA", "up"),
    ("port", "Hardware", "", "down"),
    ("lag", "LAGs", "LAG", "down"),
    ("router", "Routing Instances", "Router", ""),
    ("interface", "Routing Instances", "Interface", "up"),
    ("vprn", "Services", "VPRN", "down"),
    ("vpls", "Services", "VPLS", "down"),
    ("epipe", "Services", "Epipe", "down"),
    ("ies", "Services", "IES", "down"),
    ("ipipe", "Services", "Ipipe", "down"),
    ("sdp", "Services", "SDP", "down"),
    ("mirror-dest", "Services", "Mirror", "down"),
    ("sap", "Services", "SAP", "up"),
    ("spoke-sdp", "Services", "Spoke-SDP", "up"),
    ("mesh-sdp", "Services", "Mesh-SDP", "up"),
    ("subscriber-interface", "Services", "Subscriber Interface", "up"),
    ("group-interface", "Services", "Group Interface", "up"),
    ("locator", "SRv6", "Locator", "down"),
    ("micro-segment-locator", "SRv6", "uSID Locator", "down"),
    ("block", "SRv6", "uSID Block", "down"),
];

/// The kinds that are services: they have a flavour, and an R-VPLS binding resolves to one.
const SERVICES: [&str; 6] = ["vprn", "vpls", "epipe", "ies", "ipipe", "mirror-dest"];

/// The leaves right under an item that are kept, for its label and its tooltip.
const ATTRS: [&str; 17] = [
    "description",
    "customer",
    "service-id",
    "address",
    "prefix-length",
    "far-end",
    "mode",
    "encap-type",
    "mtu",
    "breakout",
    "card-type",
    "mda-type",
    "xiom-type",
    "delivery-type",
    "ip-prefix",
    "algorithm",
    "block",
];

/// A folder: its title, the kinds of the items in it, and its own kind, which the client gives
/// an icon by.
type Folder = (&'static str, &'static [&'static str], &'static str);

/// The folders of what is in a router or a service, of the services, and of the SRv6 items.
const IN_ITEM: [Folder; 4] =
    [("Interfaces", &["interface"], ""), ("Subscriber Interfaces", &["subscriber-interface"], ""), ("SAPs", &["sap"], "folder-sap"), ("SDPs", &["spoke-sdp", "mesh-sdp"], "folder-sdp")];
const OF_SERVICES: [Folder; 7] = [
    ("VPRN", &["vprn"], "folder-l3"),
    ("VPLS", &["vpls"], "folder-l2"),
    ("IES", &["ies"], "folder-l3"),
    ("Epipe", &["epipe"], "folder-l2"),
    ("Ipipe", &["ipipe"], "folder-l2"),
    ("Mirror", &["mirror-dest"], ""),
    ("SDPs", &["sdp"], "folder-sdp"),
];
const OF_SRV6: [Folder; 3] = [("Locators", &["locator"], ""), ("uSID Blocks", &["block"], ""), ("uSID Locators", &["micro-segment-locator"], "")];

/// The type of a service by the leaf or the container in it, in both CLIs: MD has
/// `bgp-evpn mpls 1`, classic has `bgp-evpn` with `mpls bgp 1` in it, or
/// `vpls 1 customer 1 b-vpls create`.
fn flavour(words: &str) -> Option<&'static str> {
    Some(match words {
        "bgp-evpn mpls" => "EVPN-MPLS",
        "bgp-evpn vxlan" => "EVPN-VXLAN",
        "bgp-evpn segment-routing-v6" => "EVPN-SRv6",
        "bgp-ipvpn mpls" => "IPVPN-MPLS",
        "bgp-ipvpn segment-routing-v6" => "IPVPN-SRv6",
        "pbb-type b-vpls" | "b-vpls" => "B-VPLS",
        "pbb-type i-vpls" | "i-vpls" => "I-VPLS",
        "m-vpls" => "M-VPLS",
        "routed-vpls" | "allow-ip-int-bind" => "R-VPLS",
        _ => return None,
    })
}

fn object(keyword: &str) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    OBJECTS.iter().find(|object| object.0 == keyword)
}

/// One item of the tree. A group or a folder has no line.
#[derive(Default)]
struct Item {
    label: String,
    detail: String,
    /// The keyword of the item (`port`, `sap`), or what the icon of a folder is.
    kind: &'static str,
    /// `up` or `down`, when the admin state is known.
    state: &'static str,
    /// Where its id and the leaves that are kept are, in the attributes of the inventory. An
    /// item that refers to another one has those of that one.
    attrs: Option<usize>,
    line: Option<usize>,
    children: Vec<usize>,
}

#[derive(Default)]
struct Inventory {
    items: Vec<Item>,
    attrs: Vec<BTreeMap<String, String>>,
    groups: HashMap<&'static str, usize>,
    /// The items by their path: for each item on it a NUL, its keyword and its key.
    seen: HashMap<String, usize>,
}

impl Inventory {
    fn group(&mut self, name: &'static str) -> usize {
        if let Some(&group) = self.groups.get(name) {
            return group;
        }
        let kind = if name == "Routing Instances" { "folder-routers" } else { "" };
        self.items.push(Item { label: name.to_owned(), kind, ..Item::default() });
        self.groups.insert(name, self.items.len() - 1);
        self.items.len() - 1
    }

    /// An item that is in nothing yet.
    fn add(&mut self, key: &str, kind: &'static str, id: &str, line: Option<usize>) -> usize {
        self.attrs.push(BTreeMap::from([("id".to_owned(), id.to_owned())]));
        self.items.push(Item { kind, line, attrs: Some(self.attrs.len() - 1), ..Item::default() });
        self.seen.insert(key.to_owned(), self.items.len() - 1);
        self.items.len() - 1
    }

    /// The item of that path, which is made in `parent`, or else in a group, if it is not there.
    fn item(&mut self, key: &str, kind: &'static str, id: &str, group: &'static str, line: Option<usize>, parent: Option<usize>) -> usize {
        if let Some(&item) = self.seen.get(key) {
            return item;
        }
        let item = self.add(key, kind, id, line);
        let parent = parent.unwrap_or_else(|| self.group(group));
        self.items[parent].children.push(item);
        item
    }

    fn attr(&self, item: usize, name: &str) -> &str {
        self.items[item].attrs.and_then(|attrs| self.attrs[attrs].get(name)).map_or("", String::as_str)
    }

    fn set(&mut self, item: usize, name: &str, value: String) {
        if let Some(attrs) = self.items[item].attrs {
            self.attrs[attrs].insert(name.to_owned(), value);
        }
    }

    /// Makes `item` stand for `target`: selecting it opens the config of the target, and its
    /// tooltip has the settings of the target.
    fn refer(&mut self, item: usize, target: usize) {
        let (state, line, attrs) = (self.items[target].state, self.items[target].line, self.items[target].attrs);
        (self.items[item].state, self.items[item].line, self.items[item].attrs) = (state, line, attrs);
    }

    /// Puts a port under its hardware, which its id tells: `1/1/c1/1` is in card 1, MDA 1 and
    /// the connector `1/1/c1`, and `1/x1/1/c1/1` is in XIOM x1 between. A port whose id is not
    /// numbered so (`A/1`, `esat-1/1/1`, `pxc-1.a`) is right in the hardware.
    fn place_port(&mut self, port: usize) {
        let id = self.attr(port, "id").to_owned();
        let parts: Vec<&str> = id.split('/').collect();
        let mut parent = None;
        if parts.len() >= 3 && !parts[0].is_empty() && parts[0].bytes().all(|byte| byte.is_ascii_digit()) {
            let mut key = format!("\0card {}", parts[0]);
            let mut inner = self.item(&key, "card", parts[0], "Hardware", None, None);
            let mut rest = &parts[1..];
            for (kind, in_id) in [("xiom", rest[0].starts_with('x')), ("mda", true)] {
                if let Some((&part, after)) = rest.split_first().filter(|_| in_id) {
                    key += &format!("\0{kind} {part}");
                    (inner, rest) = (self.item(&key, kind, part, "", None, Some(inner)), after);
                }
            }
            // A port of a breakout is in its connector, whose id is its own less the last part.
            let connector = || self.seen.get(&format!("\0port {}", parts[..parts.len() - 1].join("/"))).copied();
            parent = Some(if rest.len() == 2 && rest[0].starts_with('c') { connector().unwrap_or(inner) } else { inner });
        }
        let parent = parent.unwrap_or_else(|| self.group("Hardware"));
        self.items[parent].children.push(port);
    }

    /// Sets the label, as the kind, the id and what the item is, the same for both CLIs:
    /// `Card 1: iom-1`, `VPRN 100: cust-a-l3`, `SDP 10 (MPLS)`. A port has its id alone. The
    /// description goes in the detail.
    fn label(&mut self, item: usize) {
        // MD has the address of an interface and the length of its prefix apart.
        let (address, length) = (self.attr(item, "address").to_owned(), self.attr(item, "prefix-length").to_owned());
        if !length.is_empty() && !address.contains('/') {
            self.set(item, "address", format!("{address}/{length}"));
        }
        if let Some(attrs) = self.items[item].attrs {
            self.attrs[attrs].remove("prefix-length");
        }
        let detail: Vec<&str> = ["description", "breakout", "flavour"].into_iter().map(|name| self.attr(item, name)).filter(|value| !value.is_empty()).collect();
        self.items[item].detail = detail.join(" · ");

        let kind = self.items[item].kind;
        let (mut id, mut name) = (self.attr(item, "id").to_owned(), self.attr(item, "name").to_owned());
        if kind == "port" {
            self.set(item, "title", format!("Port {id}"));
            self.items[item].label = id;
            return;
        }
        // `lag 1` of classic is `lag "lag-1"` in MD.
        if kind == "lag" {
            id = id.strip_prefix("lag-").unwrap_or(&id).to_owned();
        }
        // A service of MD has its name as its key.
        let number = self.attr(item, "service-id").to_owned();
        if !number.is_empty() {
            (name, id) = (self.attr(item, "id").to_owned(), number);
            self.set(item, "name", name.clone());
        }
        let mut label = format!("{} {id}", object(kind).map_or("", |object| object.2));
        // The heading of the tooltip, which stays when the label is cut for a folder.
        self.set(item, "title", label.clone());
        if kind == "router" {
            label.clone_from(&id);
        }
        let what = [name.as_str(), self.attr(item, "card-type"), self.attr(item, "mda-type"), self.attr(item, "xiom-type"), self.attr(item, "ip-prefix")];
        if let Some(what) = what.into_iter().find(|what| !what.is_empty()).filter(|what| *what != id) {
            label += &format!(": {what}");
        }
        if kind == "sdp" {
            // The default in both CLIs.
            let delivery = Some(self.attr(item, "delivery-type")).filter(|delivery| !delivery.is_empty()).unwrap_or("gre").to_owned();
            label += &format!(" ({})", delivery.to_uppercase());
            self.set(item, "delivery-type", delivery);
        }
        self.items[item].label = label;
    }

    /// Puts what is in an item into folders by kind, as in `VPRN 100`, `SAPs`, `1/1/c2/1:100`.
    /// The kind is then left out of the labels.
    fn folder(&mut self, item: usize, folders: &[Folder]) {
        let children = std::mem::take(&mut self.items[item].children);
        let mut out = Vec::new();
        for &(title, kinds, icon) in folders {
            let inside: Vec<usize> = children.iter().copied().filter(|&child| kinds.contains(&self.items[child].kind)).collect();
            for &child in &inside {
                let kind = self.items[child].kind;
                let name = format!("{} ", object(kind).map_or("", |object| object.2));
                let label = &mut self.items[child].label;
                *label = label.strip_prefix(&name).unwrap_or(label).to_owned();
                // The bindings of SDPs are in one folder.
                match kind {
                    "spoke-sdp" => *label += " (Spoke)",
                    "mesh-sdp" => *label += " (Mesh)",
                    _ => {}
                }
            }
            if !inside.is_empty() {
                self.items.push(Item { label: title.to_owned(), kind: icon, children: inside, ..Item::default() });
                out.push(self.items.len() - 1);
            }
        }
        let in_folder = |child: &usize| folders.iter().any(|folder| folder.1.contains(&self.items[*child].kind));
        out.extend(children.into_iter().filter(|child| !in_folder(child)));
        self.items[item].children = out;
    }

    fn json(&self, item: usize) -> Value {
        let Item { label, detail, kind, state, attrs, line, children } = &self.items[item];
        // A group or a folder is on line -1.
        let mut out = json!({"label": label, "line": line.map_or(-1, |line| line as i64)});
        for (name, value) in [("detail", detail.as_str()), ("kind", kind), ("state", state)] {
            if !value.is_empty() {
                out[name] = json!(value);
            }
        }
        if let Some(attrs) = attrs {
            out["attrs"] = json!(self.attrs[*attrs]);
        }
        if !children.is_empty() {
            out["children"] = children.iter().map(|&child| self.json(child)).collect();
        }
        out
    }
}

/// The tree of a document in any format: for each of its paths, the items that follow each
/// other on it from the start. Anything else ends them: `router Base isis 0 interface "x"`
/// gives the router and not an interface.
pub fn inventory(text: &str) -> Value {
    let nos = Nos::Sros;
    let mut inv = Inventory::default();
    // The ports of the document, the ports that something refers to (a LAG, an interface) and
    // the VPLS that are bound to an interface of a VPRN or an IES.
    let (mut ports, mut refs, mut bound) = (Vec::new(), Vec::new(), Vec::new());
    let (format, parsed) = (nos.format(text), nos.parse(text, None));
    for (number, line) in text.split('\n').enumerate() {
        let trimmed = line.trim();
        let tokens: Vec<&str> = if (format == Format::Flat && trimmed.starts_with('/')) || (format != Format::Classic && trimmed.starts_with("configure ") && !trimmed.ends_with('{')) {
            // A flat line is read whole: an entry with nothing in it is printed as
            // `/configure { lag "x" port 1/1/c1/1 }`, and some output has no slash at the start.
            tokens(trimmed.strip_prefix('/').unwrap_or(trimmed)).into_iter().filter(|token| !matches!(*token, "{" | "}")).collect()
        } else if let Some(line) = line_at(&parsed, number).filter(|_| format != Format::Flat) {
            // The value of a leaf may be an item: classic has `port 1/1/c3/1` in `lag 1`.
            line.tokens.iter().copied().chain(tokens(line.leaf_value)).collect()
        } else {
            continue;
        };
        let mut i = tokens.iter().take_while(|token| matches!(**token, "configure" | "service" | "mirror")).count();
        let (mut parent, mut key, mut srv6) = (None::<usize>, String::new(), false);
        while i + 1 < tokens.len() {
            let kind_of = |parent: Option<usize>| parent.map_or("", |parent| inv.items[parent].kind);
            if kind_of(parent) == "router" && tokens[i] == "segment-routing" && tokens[i + 1] == "segment-routing-v6" {
                (srv6, i) = (true, i + 2);
                continue;
            }
            if srv6 && tokens[i] == "micro-segment" {
                i += 1;
                continue;
            }
            // `block` is a leaf of a uSID locator too: it is an item only right under
            // `micro-segment`.
            let fits = |object: &&(&str, &str, &str, &str)| (object.1 == "SRv6") == srv6 && (!srv6 || object.0 != "block" || tokens[i - 1] == "micro-segment");
            let Some(&(keyword, group, _, default)) = object(tokens[i]).filter(fits) else { break };
            let id = tokens[i + 1].trim_matches('"');
            key += &format!("\0{keyword} {id}");
            i += 2;
            let is_new = !inv.seen.contains_key(&key);
            let item = match (keyword, parent) {
                // An R-VPLS binding, and a port that something refers to.
                ("vpls", Some(interface)) if inv.items[interface].kind == "interface" => {
                    let item = inv.item(&key, keyword, id, group, Some(number), parent);
                    bound.extend(is_new.then_some(item));
                    item
                }
                ("port", None) if is_new => {
                    let port = inv.add(&key, keyword, id, Some(number));
                    inv.items[port].state = if format == Format::Classic { "up" } else { default };
                    ports.push(port);
                    port
                }
                ("port", _) => {
                    let item = inv.item(&key, keyword, id, group, Some(number), parent);
                    refs.extend((is_new && parent.is_some()).then_some(item));
                    item
                }
                _ => {
                    // The SRv6 items are in a group of their own, not in the router.
                    let item = inv.item(&key, keyword, id, group, Some(number), parent.filter(|_| !srv6));
                    if is_new {
                        inv.items[item].state = default;
                    }
                    item
                }
            };
            parent = Some(item);

            // What follows the key: arguments of a classic block, as in
            // `vprn 100 name "x" customer 1 create`, leaves that are kept, and the admin state.
            while i < tokens.len() {
                let (token, kind) = (tokens[i], inv.items[item].kind);
                let mut next = tokens.get(i + 1).map_or("", |next| next.trim_matches('"'));
                // MD has `far-end ip-address 10.0.0.2`.
                if next == "ip-address" && i + 2 < tokens.len() {
                    next = tokens[i + 2];
                }
                if let Some(flavour) = flavour(&format!("{token} {next}")).or_else(|| flavour(token)).filter(|_| SERVICES.contains(&kind)) {
                    let had = inv.attr(item, "flavour").to_owned();
                    if !had.split(", ").any(|had| had == flavour) {
                        inv.set(item, "flavour", if had.is_empty() { flavour.to_owned() } else { format!("{had}, {flavour}") });
                    }
                    i += 1;
                    continue;
                }
                match token {
                    "create" => i += 1,
                    // Classic has `sdp 10 mpls create`.
                    "mpls" | "gre" if kind == "sdp" => {
                        inv.set(item, "delivery-type", token.to_owned());
                        i += 1;
                    }
                    // Containers with leaves that are kept.
                    "ethernet" | "ipv4" | "primary" | "connector" | "prefix" => i += 1,
                    "name" | "customer" => {
                        inv.set(item, token, next.to_owned());
                        i += 2;
                    }
                    _ => {
                        match (token, next) {
                            (_, value) if ATTRS.contains(&token) && !value.is_empty() => inv.set(item, token, value.to_owned()),
                            ("admin-state", "enable") | ("no", "shutdown") => inv.items[item].state = "up",
                            ("admin-state", "disable") | ("shutdown", _) => inv.items[item].state = "down",
                            ("admin-state", _) => inv.items[item].state = "",
                            _ => {}
                        }
                        break;
                    }
                }
            }
        }
    }

    ports.iter().for_each(|&port| inv.place_port(port));
    for item in refs {
        if let Some(&port) = inv.seen.get(&format!("\0port {}", inv.attr(item, "id"))) {
            inv.refer(item, port);
        }
    }
    for binding in bound {
        // Classic binds by the name of the service, which is known by its number.
        let services = inv.group("Services");
        let id = inv.attr(binding, "id");
        let is_bound = |service: &&usize| inv.items[**service].kind == "vpls" && (inv.attr(**service, "id") == id || inv.attr(**service, "name") == id);
        if let Some(&service) = inv.items[services].children.iter().find(is_bound) {
            inv.refer(binding, service);
        }
    }
    let named = inv.items.len();
    for item in 0..named {
        if inv.items[item].attrs.is_some() {
            inv.label(item);
        }
    }
    for item in 0..named {
        if inv.items[item].kind == "router" || SERVICES.contains(&inv.items[item].kind) {
            inv.folder(item, &IN_ITEM);
        }
    }
    for (group, folders) in [("Services", &OF_SERVICES[..]), ("SRv6", &OF_SRV6[..])] {
        if let Some(&group) = inv.groups.get(group) {
            inv.folder(group, folders);
        }
    }
    GROUPS.iter().filter_map(|group| inv.groups.get(group)).map(|&group| inv.json(group)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(items: &Value, depth: usize, out: &mut String) {
        for item in items.as_array().into_iter().flatten() {
            *out += &format!("{}{}", "  ".repeat(depth), item["label"].as_str().unwrap());
            if let Some(state) = item["state"].as_str() {
                *out += &format!(" [{state}]");
            }
            if let Some(detail) = item["detail"].as_str() {
                *out += &format!(" ({detail})");
            }
            *out += "\n";
            render(&item["children"], depth + 1, out);
        }
    }

    fn rendered(text: &str) -> String {
        let mut out = String::new();
        render(&inventory(text), 0, &mut out);
        out
    }

    /// The configs are as SR OS 26.7 prints them with `admin display-config`,
    /// `admin show configuration` and `info flat`.
    #[test]
    fn hardware_routers_and_services_are_found_in_every_format() {
        let classic = r#"configure
    card 1
        card-type iom-1
        mda 1
            mda-type me6-100gb-qsfp28
        exit
    exit
    port 1/1/c1
        connector
            breakout c1-100g
        exit
        no shutdown
    exit
    port 1/1/c1/1
        description "to-p1"
        no shutdown
    exit
    port 1/x1/1/c2/1
        shutdown
    exit
    port A/1
        shutdown
    exit
    lag 1
        port 1/1/c1/1
        no shutdown
    exit
    router Base
        interface "to-p1"
            address 10.1.1.0/31
            port 1/1/c1/1
        exit
        isis 0
            interface "to-p1"
            exit
        exit
    exit
    service
        customer 100 name "cust-a" create
        exit
        sdp 10 mpls create
            far-end 10.0.0.2
            no shutdown
        exit
        vprn 100 name "cust-a-l3" customer 100 create
            interface "to-ce" create
                sap lag-1:100 create
                exit
            exit
        exit
    exit
exit all"#;
        let brace = r#"configure {
    card 1 {
        card-type iom-1
        mda 1 {
            mda-type me6-100gb-qsfp28
        }
    }
    lag "lag-1" {
        admin-state enable
        port 1/1/c1/1 {
        }
    }
    port 1/1/c1 {
        admin-state enable
        connector {
            breakout c1-100g
        }
    }
    port 1/1/c1/1 {
        admin-state enable
        description "to-p1"
    }
    port 1/x1/1/c2/1 {
    }
    port A/1 {
    }
    router "Base" {
        interface "to-p1" {
            port 1/1/c1/1
            ipv4 {
                primary {
                    address 10.1.1.0
                    prefix-length 31
                }
            }
        }
        isis 0 {
            interface "to-p1" {
            }
        }
    }
    service {
        customer "cust-a" {
            customer-id 100
        }
        sdp 10 {
            admin-state enable
            delivery-type mpls
            far-end {
                ip-address 10.0.0.2
            }
        }
        vprn "cust-a-l3" {
            service-id 100
            customer "cust-a"
            interface "to-ce" {
                sap lag-1:100 {
                }
            }
        }
    }
}"#;
        let flat = r#"/configure card 1 card-type iom-1
/configure card 1 mda 1 mda-type me6-100gb-qsfp28
/configure { lag "lag-1" port 1/1/c1/1 }
/configure lag "lag-1" admin-state enable
/configure port 1/1/c1 admin-state enable
/configure port 1/1/c1 connector breakout c1-100g
/configure port 1/1/c1/1 admin-state enable
/configure port 1/1/c1/1 description "to-p1"
/configure { port 1/x1/1/c2/1 }
/configure { port A/1 }
/configure router "Base" interface "to-p1" port 1/1/c1/1
/configure router "Base" interface "to-p1" ipv4 primary address 10.1.1.0
/configure router "Base" interface "to-p1" ipv4 primary prefix-length 31
/configure router "Base" isis 0 interface "to-p1"
/configure service sdp 10 admin-state enable
/configure service sdp 10 delivery-type mpls
/configure service sdp 10 far-end ip-address 10.0.0.2
/configure service vprn "cust-a-l3" service-id 100
/configure service vprn "cust-a-l3" customer "cust-a"
/configure { service vprn "cust-a-l3" interface "to-ce" sap lag-1:100 }"#;
        let want = "Hardware
  Card 1: iom-1 [up]
    MDA 1: me6-100gb-qsfp28 [up]
      1/1/c1 [up] (c1-100g)
        1/1/c1/1 [up] (to-p1)
    XIOM x1
      MDA 1
        1/x1/1/c2/1 [down]
  A/1 [down]
LAGs
  LAG 1 [up]
    1/1/c1/1 [up] (to-p1)
Routing Instances
  Base
    Interfaces
      to-p1 [up]
        1/1/c1/1 [up] (to-p1)
Services
  VPRN
    100: cust-a-l3 [down]
      Interfaces
        to-ce [up]
          SAP lag-1:100 [up]
  SDPs
    10 (MPLS) [up]
";
        for (name, text) in [("classic", classic), ("brace", brace), ("flat", flat)] {
            assert_eq!(rendered(text), want, "{name}");
            let found = inventory(text);
            // The connector in MDA 1 of card 1, its port, and that port as a member of LAG 1.
            let connector = &found[0]["children"][0]["children"][0]["children"][0];
            let (port, member) = (&connector["children"][0], &found[1]["children"][0]["children"][0]);
            assert_eq!((&connector["attrs"]["breakout"], &member["line"]), (&json!("c1-100g"), &port["line"]), "{name}");
        }
    }

    /// SRv6 locators, the flavours of services, R-VPLS bindings and mirrors. The flat config
    /// has no slash at the start of its lines.
    #[test]
    fn services_have_flavours_and_bindings() {
        let classic = r#"configure
    router Base
        segment-routing
            segment-routing-v6
                locator "L1"
                    prefix
                        ip-prefix 2001:db8:aaaa:1::/64
                    exit
                    no shutdown
                exit
                micro-segment
                    block "B1"
                        prefix
                            ip-prefix fc00::/32
                        exit
                        no shutdown
                    exit
                exit
                micro-segment-locator "uL1"
                    block "B1"
                    no shutdown
                exit
            exit
        exit
    exit
    service
        vpls 150 name "rvpls" customer 1 create
            allow-ip-int-bind
            exit
            no shutdown
        exit
        vpls 300 name "bv" customer 1 b-vpls create
            sap 1/1/c2/1:300 create
            exit
            no shutdown
        exit
        vpls 200 name "evpn" customer 1 create
            bgp-evpn
                evi 200
                mpls bgp 1
                    no shutdown
                exit
            exit
            no shutdown
        exit
        vprn 100 name "l3" customer 1 create
            interface "irb" create
                vpls "rvpls"
                exit
            exit
            interface "irb2" create
                vpls "rvpls"
                exit
            exit
            bgp-ipvpn
                segment-routing-v6 bgp 1
                    no shutdown
                exit
            exit
            no shutdown
        exit
        vprn 102 name "m" customer 1 create
            bgp-ipvpn
                mpls
                    no shutdown
                exit
            exit
            shutdown
        exit
    exit
    mirror
        mirror-dest 700 name "m" create
            no shutdown
        exit
    exit
exit all"#;
        let brace = r#"configure {
    mirror {
        mirror-dest "m" {
            admin-state enable
            service-id 700
        }
    }
    router "Base" {
        segment-routing {
            segment-routing-v6 {
                locator "L1" {
                    admin-state enable
                    prefix {
                        ip-prefix 2001:db8:aaaa:1::/64
                    }
                }
                micro-segment {
                    block "B1" {
                        admin-state enable
                        prefix {
                            ip-prefix fc00::/32
                        }
                    }
                }
                micro-segment-locator "uL1" {
                    admin-state enable
                    block "B1"
                }
            }
        }
    }
    service {
        vpls "rvpls" {
            admin-state enable
            service-id 150
            routed-vpls {
            }
        }
        vpls "bv" {
            admin-state enable
            service-id 300
            pbb-type b-vpls
            sap 1/1/c2/1:300 {
            }
        }
        vpls "evpn" {
            admin-state enable
            service-id 200
            bgp-evpn {
                evi 200
                mpls 1 {
                    admin-state enable
                }
            }
        }
        vprn "l3" {
            admin-state enable
            service-id 100
            bgp-ipvpn {
                segment-routing-v6 1 {
                    admin-state enable
                }
            }
            interface "irb" {
                vpls "rvpls" {
                }
            }
            interface "irb2" {
                vpls "rvpls" {
                }
            }
        }
        vprn "m" {
            admin-state disable
            service-id 102
            bgp-ipvpn {
                mpls {
                    admin-state enable
                }
            }
        }
    }
}"#;
        let flat = r#"    configure mirror mirror-dest "m" admin-state enable
    configure mirror mirror-dest "m" service-id 700
    configure router "Base" segment-routing segment-routing-v6 locator "L1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 locator "L1" prefix ip-prefix 2001:db8:aaaa:1::/64
    configure router "Base" segment-routing segment-routing-v6 micro-segment block "B1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 micro-segment block "B1" prefix ip-prefix fc00::/32
    configure router "Base" segment-routing segment-routing-v6 micro-segment-locator "uL1" admin-state enable
    configure router "Base" segment-routing segment-routing-v6 micro-segment-locator "uL1" block "B1"
    configure service vpls "rvpls" admin-state enable
    configure service vpls "rvpls" service-id 150
    configure { service vpls "rvpls" routed-vpls }
    configure service vpls "bv" admin-state enable
    configure service vpls "bv" service-id 300
    configure service vpls "bv" pbb-type b-vpls
    configure { service vpls "bv" sap 1/1/c2/1:300 }
    configure service vpls "evpn" admin-state enable
    configure service vpls "evpn" service-id 200
    configure service vpls "evpn" bgp-evpn evi 200
    configure service vpls "evpn" bgp-evpn mpls 1 admin-state enable
    configure service vprn "l3" admin-state enable
    configure service vprn "l3" service-id 100
    configure service vprn "l3" bgp-ipvpn segment-routing-v6 1 admin-state enable
    configure { service vprn "l3" interface "irb" vpls "rvpls" }
    configure { service vprn "l3" interface "irb2" vpls "rvpls" }
    configure service vprn "m" admin-state disable
    configure service vprn "m" service-id 102
    configure service vprn "m" bgp-ipvpn mpls admin-state enable"#;
        let want = "Routing Instances
  Base
SRv6
  Locators
    L1: 2001:db8:aaaa:1::/64 [up]
  uSID Blocks
    B1: fc00::/32 [up]
  uSID Locators
    uL1 [up]
Services
  VPRN
    100: l3 [up] (IPVPN-SRv6)
      Interfaces
        irb [up]
          VPLS 150: rvpls [up] (R-VPLS)
        irb2 [up]
          VPLS 150: rvpls [up] (R-VPLS)
    102: m [down] (IPVPN-MPLS)
  VPLS
    150: rvpls [up] (R-VPLS)
    300: bv [up] (B-VPLS)
      SAPs
        1/1/c2/1:300 [up]
    200: evpn [up] (EVPN-MPLS)
  Mirror
    700: m [up]
";
        for (name, text) in [("classic", classic), ("brace", brace), ("flat", flat)] {
            assert_eq!(rendered(text), want, "{name}");
            let found = inventory(text);
            // Each binding opens the VPLS: the first in the folder of VPLS, bound to both
            // interfaces of the first VPRN.
            let (vprn, vpls) = (&found[2]["children"][0]["children"][0], &found[2]["children"][1]["children"][0]);
            for interface in vprn["children"][0]["children"].as_array().unwrap() {
                assert_eq!(interface["children"][0]["line"], vpls["line"], "{name} {}", interface["label"]);
            }
        }
    }

    /// Subscriber and group interfaces are in their VPRN, and SAPs in their group interface.
    #[test]
    fn subscriber_interfaces_are_in_their_service() {
        let md = r#"configure {
    service {
        vprn "bng" {
            admin-state enable
            service-id 100
            subscriber-interface "sub-1" {
                ipv4 {
                    address 100.64.0.1 {
                        prefix-length 22
                    }
                }
                group-interface "grp-1" {
                    sap 1/1/c1/1:100.10 {
                    }
                }
            }
        }
    }
}
"#;
        let classic = r#"configure
    service
        vprn 100 name "bng" customer 1 create
            subscriber-interface "sub-1" create
                address 100.64.0.1/22
                group-interface "grp-1" create
                    sap 1/1/c1/1:100.10 create
                    exit
                exit
            exit
            no shutdown
        exit
    exit
exit all
"#;
        let want = "Services
  VPRN
    100: bng [up]
      Subscriber Interfaces
        sub-1 [up]
          Group Interface grp-1 [up]
            SAP 1/1/c1/1:100.10 [up]
";
        assert_eq!((rendered(md).as_str(), rendered(classic).as_str()), (want, want));
    }
}
