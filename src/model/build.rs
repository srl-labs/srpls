//! Makes the model of a document from its tree.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::lang::{Format, Nos};
use crate::policy;
use crate::tree::{Block, Leaf, Tree};

/// What is in a router and is no protocol.
const NO_PROTOCOLS: [&str; 7] = ["interface", "subscriber-interface", "sap", "spoke-sdp", "mesh-sdp", "policy-options", "customer"];

pub fn model(tree: &Tree) -> Model {
    let empty = Model {
        nos: tree.nos.name(),
        format: tree.format.name(),
        modelled: tree.modelled,
        system: None,
        sfm: tree.root().named("sfm").find_map(|sfm| first(sfm, "sfm-type")),
        cards: BTreeMap::new(),
        xioms: BTreeMap::new(),
        mdas: BTreeMap::new(),
        ports: BTreeMap::new(),
        lags: BTreeMap::new(),
        pxcs: BTreeMap::new(),
        routers: BTreeMap::new(),
        services: BTreeMap::new(),
        interfaces: BTreeMap::new(),
        saps: BTreeMap::new(),
        sdps: BTreeMap::new(),
        sdp_bindings: BTreeMap::new(),
        bgp_groups: BTreeMap::new(),
        bgp_neighbors: BTreeMap::new(),
        protocols: BTreeMap::new(),
        locators: BTreeMap::new(),
        usid_blocks: BTreeMap::new(),
        policies: BTreeMap::new(),
        filters: BTreeMap::new(),
        lists: BTreeMap::new(),
        qos: BTreeMap::new(),
        others: BTreeMap::new(),
        references: Vec::new(),
        undefined: Vec::new(),
        lines: Vec::new(),
    };
    let mut builder = Builder { tree, model: empty, of: HashMap::new(), vpls: HashMap::new() };
    builder.definitions();
    // Of SR Linux only the policies and the filters are read.
    if tree.nos == Nos::Sros {
        builder.sros();
        builder.others();
        builder.references();
        // The targets of settings can be anything, so these come when all else is there.
        builder.sections();
        builder.model.system = system::system(tree);
    }
    builder.lines();
    builder.model
}

/// The first value of a setting.
pub fn first(block: Block, name: &str) -> Option<String> {
    block.leaf(name).map(|leaf| leaf.first().to_owned()).filter(|value| !value.is_empty())
}

pub fn base(block: Block) -> Base {
    Base { description: block.value("description"), state: block.state(), config_path: block.config_path(), range: block.range() }
}

fn router_name(router: Block<'_>) -> &str {
    if router.key().is_empty() { "Base" } else { router.key() }
}

/// The name of a service. MD-CLI has it as the key and the number as a setting, and the classic
/// CLI the other way around.
fn service_name(service: Block) -> String {
    let key = || service.key().to_owned();
    if service.leaf("service-id").is_some() { key() } else { service.value("name").unwrap_or_else(key) }
}

/// The addresses of an interface, its primary one first. MD-CLI has an address and the length of
/// its prefix apart; the classic CLI has them together.
fn addresses(interface: Block) -> Vec<String> {
    let apart = |block: Block, address: &str| match block.value("prefix-length") {
        Some(length) => format!("{address}/{length}"),
        None => address.to_owned(),
    };
    let mut out = Vec::new();
    out.extend(interface.leaf("address").map(|leaf| leaf.first().to_owned()));
    out.extend(interface.named("address").map(|entry| entry.key().to_owned()));
    for family in ["ipv4", "ipv6"].iter().filter_map(|family| interface.child(family)) {
        out.extend(family.child("primary").and_then(|primary| Some(apart(primary, &primary.value("address")?))));
        out.extend(family.leaves().iter().filter(|leaf| leaf.name == "address" && !leaf.no).map(|leaf| leaf.first().to_owned()));
        out.extend(family.children().filter(|entry| matches!(entry.kw(), "address" | "secondary")).map(|entry| apart(entry, entry.key())));
    }
    out.retain(|address| !address.is_empty());
    out
}

/// What a block of the policies, the filters or the QoS defines: where it goes and its type there.
/// The classic CLI has the policies in a router.
pub fn definition(block: Block) -> Option<(Ref, String)> {
    let path = block.path();
    let at = path.iter().position(|block| matches!(block.kw(), "policy-options" | "routing-policy" | "filter" | "acl" | "qos")).filter(|&at| at == 0 || (at == 1 && path[0].kw() == "router"))?;
    if !block.is_list() || path.len() < at + 2 || path[at + 1..path.len() - 1].iter().any(|around| around.is_list()) {
        return None;
    }
    let ty = path[at + 1..].iter().map(|block| block.kw()).collect::<Vec<_>>().join(" ");
    Some((defined(path[at].kw(), &ty, block.key())?, ty))
}

/// Where something of that type and that name in a section of the config goes.
fn defined(section: &str, ty: &str, name: &str) -> Option<Ref> {
    let collection = match (section, policy::is_rules(section, ty)) {
        ("policy-options" | "routing-policy", true) => return Some(Ref { collection: Collection::Policies, key: name.to_owned(), part: None }),
        ("filter" | "acl", true) => Collection::Filters,
        // `acl interface ethernet-1/1.0` defines nothing: it applies filters.
        ("filter" | "acl", _) if matches!(ty, "interface" | "subinterface") => return None,
        ("policy-options" | "routing-policy" | "filter" | "acl", _) => Collection::Lists,
        _ => Collection::Qos,
    };
    Some(Ref { collection, key: format!("{ty} {name}"), part: None })
}

/// Something that a list holds. Each format writes the lengths of a prefix in its own way:
/// `10.0.0.0/24 type longer`, `10.0.0.0/24 through 32`, `10.0.0.0/24 mask-length-range 24..32`, or
/// with the numbers in the block that it is the key of.
fn member(text: &str, block: Option<Block>, line: usize) -> Member {
    let mut words = text.split_whitespace();
    let prefix = words.next().unwrap_or("");
    let words: Vec<&str> = words.collect();
    let parsed = prefix.split_once('/').and_then(|(address, length)| Some((address.parse::<std::net::IpAddr>().ok()?, length.parse::<u32>().ok()?)));
    // What has no range of lengths, as `address-mask`, stays as it is written.
    let (Some((address, length)), false) = (parsed, words.iter().any(|word| matches!(*word, "to" | "address-mask"))) else {
        return Member { value: text.to_owned(), lengths: None, exclude: None, line };
    };
    let width = if address.is_ipv4() { 32 } else { 128 };
    let given = |name: &str| words.iter().position(|word| *word == name).and_then(|at| words.get(at + 1)).map(|word| (*word).to_owned()).or_else(|| block?.value(name));
    let lengths = if words.contains(&"longer") {
        Some("longer".to_owned())
    } else if let Some(through) = given("through").or_else(|| given("through-length")) {
        Some(format!("{length}..{through}"))
    } else if let Some(range) = given("mask-length-range").or_else(|| given("prefix-length-range")) {
        Some(range.replace('-', "..")).filter(|range| range != "exact")
    } else {
        given("start-length").map(|start| format!("{start}..{}", given("end-length").unwrap_or_else(|| width.to_string())))
    };
    Member { value: prefix.to_owned(), lengths, exclude: None, line }
}

/// What a list holds.
fn members(list: Block) -> Vec<Member> {
    let leaves = list.leaves().iter().filter(|leaf| matches!(leaf.name, "member" | "members" | "expression" | "prefix" | "prefix-exclude"));
    let marked = |kw: &str, member: Member| Member { exclude: (kw == "prefix-exclude").then_some(true), ..member };
    // SR Linux has plain prefixes in a leaf-list, and classic one to a line with its type.
    let each = |leaf: &Leaf| if leaf.name == "prefix" && !leaf.values.iter().all(|value| value.contains('/')) { vec![member(&leaf.text(), None, leaf.line)] } else { leaf.values.iter().map(|value| marked(leaf.name, member(value, None, leaf.line))).collect() };
    list.children().filter(|child| !child.key().is_empty()).map(|child| marked(child.kw(), member(child.key(), Some(child), child.line()))).chain(leaves.flat_map(each)).collect()
}

/// `1/1/c1/1:100.10` is the port and the VLAN of a SAP.
fn on(id: &str) -> (Option<String>, Option<String>, Option<String>) {
    let (port, encap) = id.split_once(':').map_or((id, None), |(port, encap)| (port, Some(encap.to_owned())));
    let port = Some(port.to_owned()).filter(|port| !port.is_empty());
    if id.starts_with("lag-") { (None, port, encap) } else { (port, None, encap) }
}

struct Builder<'t> {
    tree: &'t Tree<'t>,
    model: Model,
    /// What in the model a block is.
    of: HashMap<usize, Ref>,
    /// The name of each VPLS by what it may be called.
    vpls: HashMap<&'t str, String>,
}

impl<'t> Builder<'t> {
    /// Puts a thing in its collection. The first of a name stays.
    fn put<T>(&mut self, collection: Collection, at: fn(&mut Model) -> &mut BTreeMap<String, T>, key: &str, block: Block<'t>, thing: T) {
        at(&mut self.model).entry(key.to_owned()).or_insert(thing);
        self.of.entry(block.id).or_insert_with(|| Ref { collection, key: key.to_owned(), part: None });
    }

    /// What a block is, or else what the nearest one around it is.
    fn find(&self, block: Block) -> Option<&Ref> {
        block.around().find_map(|block| self.of.get(&block.id))
    }

    /// The policies, the filters, the QoS, and the lists that they are made of.
    fn definitions(&mut self) {
        let tree = self.tree;
        for block in tree.all() {
            let Some((to, ty)) = definition(block) else { continue };
            let name = block.key().to_owned();
            match to.collection {
                Collection::Policies | Collection::Filters => {
                    for entry in block.children().filter(|child| child.kw() == "default-action" || policy::is_entry(*child)) {
                        let part = if entry.kw() == "default-action" { "default-action".to_owned() } else { entry.label() };
                        self.of.insert(entry.id, Ref { part: Some(part), ..to.clone() });
                    }
                    self.of.insert(block.id, to);
                }
                Collection::Lists => {
                    let filters = policy::is_filters(block);
                    let section = if filters { Collection::Filters } else { Collection::Policies };
                    self.put(to.collection, |model| &mut model.lists, &to.key, block, List { base: base(block), ty, name, section, members: members(block) });
                }
                _ => {
                    self.put(to.collection, |model| &mut model.qos, &to.key, block, Definition { base: base(block), ty, name, settings: Vec::new(), sections: Vec::new() });
                    self.parts(block, &to);
                }
            }
        }
        for (block, rules) in policy::rules(tree) {
            // What looks like a policy in another part of the config is none.
            let Some(to) = self.of.get(&block.id) else { continue };
            let rule_sets = if to.collection == Collection::Policies { &mut self.model.policies } else { &mut self.model.filters };
            rule_sets.entry(to.key.clone()).or_insert(rules);
        }
    }

    /// The BGP groups and neighbors of a router or a service. The neighbors are next to the groups
    /// in MD-CLI, and in them in the classic CLI.
    fn bgp(&mut self, key: &str, owner: &Owner, bgp: Option<Block<'t>>) {
        let Some(bgp) = bgp else { return };
        let group_of = |block: Block| block.value("group").map(|name| format!("{key}/{name}"));
        for group in bgp.named("group") {
            let name = group.key().to_owned();
            let full = format!("{key}/{name}");
            for neighbor in group.named("neighbor") {
                self.neighbor(key, owner, neighbor, Some(full.clone()));
            }
            self.put(Collection::BgpGroups, |model| &mut model.bgp_groups, &full, group, BgpGroup { base: base(group), owner: owner.clone(), name, peer_as: group.value("peer-as") });
        }
        for neighbor in bgp.named("neighbor") {
            self.neighbor(key, owner, neighbor, group_of(neighbor));
        }
    }

    fn neighbor(&mut self, key: &str, owner: &Owner, block: Block<'t>, group: Option<String>) {
        let address = block.key().to_owned();
        let full = format!("{key}/{address}");
        let neighbor = BgpNeighbor { base: base(block), owner: owner.clone(), address, group, peer_as: block.value("peer-as") };
        self.put(Collection::BgpNeighbors, |model| &mut model.bgp_neighbors, &full, block, neighbor);
    }

    /// The protocols of a router or a service. What is in them comes later.
    fn protocols(&mut self, key: &str, owner: &Owner, block: Block<'t>) {
        for protocol in block.children().filter(|child| !NO_PROTOCOLS.contains(&child.kw())) {
            if protocol.kw() == "bgp" {
                self.bgp(key, owner, Some(protocol));
            }
            let instance = Some(protocol.key().to_owned()).filter(|key| !key.is_empty());
            let full = format!("{key}/{}", protocol.label());
            self.put(Collection::Protocols, |model| &mut model.protocols, &full, protocol, Protocol { base: base(protocol), owner: owner.clone(), ty: protocol.kw().to_owned(), instance, settings: Vec::new(), sections: Vec::new() });
            self.parts(protocol, &Ref { collection: Collection::Protocols, key: full, part: None });
        }
    }

    /// Has the blocks in one be its parts, less those that are something themselves.
    fn parts(&mut self, block: Block<'t>, of: &Ref) {
        for child in block.children() {
            let part = of.part.as_ref().map_or_else(|| child.label(), |around| format!("{around}/{}", child.label()));
            let of = Ref { part: Some(part), ..of.clone() };
            if let Entry::Vacant(free) = self.of.entry(child.id) {
                free.insert(of.clone());
                self.parts(child, &of);
            }
        }
    }

    /// What is in a block, less the groups and the neighbors of BGP.
    fn sections_of(&self, block: Block, around: &str) -> Vec<Section> {
        let typed = |child: &Block| self.of.get(&child.id).is_some_and(|of| matches!(of.collection, Collection::BgpGroups | Collection::BgpNeighbors));
        let says = |child: &Block| child.is_list() || !child.leaves().is_empty() || child.children().next().is_some();
        let section = |child: Block| {
            let part = if around.is_empty() { child.label() } else { format!("{around}/{}", child.label()) };
            let name = Some(child.key().to_owned()).filter(|key| !key.is_empty());
            Section { base: base(child), sections: self.sections_of(child, &part), part, ty: child.kw().to_owned(), name, settings: self.settings(child) }
        };
        block.children().filter(|child| !typed(child) && says(child)).map(section).collect()
    }

    /// The settings of a block, less those that its base says.
    fn settings(&self, block: Block) -> Vec<Setting> {
        let target = |leaf: &Leaf, value: &str| {
            let link = block.refs().find(|link| !link.by_key && link.leaf == leaf.name && link.value == value)?;
            let to = self.tree.block(link.to);
            Some(Target { value: value.to_owned(), range: to.range(), to: self.find(to).cloned() })
        };
        let said = |leaf: &&Leaf| !matches!(leaf.name, "admin-state" | "description" | "shutdown");
        let setting = |leaf: &Leaf| Setting {
            name: leaf.written(),
            values: leaf.values.iter().map(|value| value.to_string()).collect(),
            line: leaf.line,
            targets: leaf.values.iter().filter_map(|value| target(leaf, value)).collect(),
        };
        block.leaves().iter().filter(said).map(setting).collect()
    }

    /// Fills in the sections of what has them.
    fn sections(&mut self) {
        let mut found = Vec::new();
        for block in self.tree.all() {
            if let Some(of) = self.of.get(&block.id).filter(|of| of.part.is_none() && matches!(of.collection, Collection::Protocols | Collection::Qos | Collection::Others)) {
                found.push((of.clone(), self.settings(block), self.sections_of(block, "")));
            }
        }
        for (of, settings, sections) in found {
            let held = match of.collection {
                Collection::Protocols => self.model.protocols.get_mut(&of.key).map(|thing| (&mut thing.settings, &mut thing.sections)),
                Collection::Qos => self.model.qos.get_mut(&of.key).map(|thing| (&mut thing.settings, &mut thing.sections)),
                _ => self.model.others.get_mut(&of.key).map(|thing| (&mut thing.settings, &mut thing.sections)),
            };
            if let Some(held) = held {
                (*held.0, *held.1) = (settings, sections);
            }
        }
    }

    /// Takes in what is referred to and has no collection of its own.
    fn others(&mut self) {
        let tree = self.tree;
        for link in &tree.refs {
            let to = tree.block(link.to);
            if self.find(to).is_some() {
                continue;
            }
            // A service has its customer as a field.
            let Some(owner) = to.around().find(|block| block.is_list()).filter(|owner| owner.kw() != "customer") else { continue };
            let ty = owner.path().iter().map(|block| block.kw()).collect::<Vec<_>>().join(" ");
            let name = owner.key().to_owned();
            let key = format!("{ty} {name}");
            self.put(Collection::Others, |model| &mut model.others, &key, owner, Definition { base: base(owner), ty, name, settings: Vec::new(), sections: Vec::new() });
            self.parts(owner, &Ref { collection: Collection::Others, key, part: None });
        }
    }

    fn reference(&self, from: Block, leaf: Option<&str>, to: Ref) -> Reference {
        let path = from.path();
        // `service vprn "x"` is an object, and `service` is not.
        let top = usize::from(!path[0].is_list() && path.len() > 1);
        let named = path[top + 1..].iter().rev().find(|block| block.is_list()).copied().unwrap_or(from);
        let place = |block: &Block| Place { ty: block.kw().to_owned(), name: Some(block.key().to_owned()).filter(|key| !key.is_empty()) };
        Reference { from: self.find(from).cloned(), path: path.iter().map(place).collect(), via: leaf.map(str::to_owned), to, base: base(named) }
    }

    fn references(&mut self) {
        let tree = self.tree;
        for link in &tree.refs {
            let from = tree.block(link.from);
            let Some(to) = self.find(tree.block(link.to)) else { continue };
            let source = self.find(from);
            if source.is_some_and(|source| (source.collection, &source.key) == (to.collection, &to.key)) {
                continue;
            }
            let protocol = source.is_some_and(|source| source.collection == Collection::Protocols);
            let to = match to.collection {
                Collection::Policies | Collection::Filters | Collection::Lists | Collection::Qos | Collection::Others | Collection::Locators => to.clone(),
                Collection::Interfaces if protocol => to.clone(),
                _ => continue,
            };
            let reference = self.reference(from, (!link.by_key).then_some(link.leaf), to);
            self.model.references.push(reference);
        }
        for missing in &tree.missing {
            // At the top or in a router, as `definition` has it: `log filter` is no packet filter.
            let section = missing.target.iter().position(|kw| matches!(*kw, "policy-options" | "filter" | "qos"));
            let Some(at) = section.filter(|&at| at == 0 || (at == 1 && missing.target[0] == "router")) else { continue };
            let ty = if missing.target.len() > at + 1 { missing.target[at + 1..].join(" ") } else { missing.target[at].to_owned() };
            let Some(to) = defined(missing.target[at], &ty, &missing.value) else { continue };
            let reference = self.reference(tree.block(missing.from), Some(missing.leaf), to.clone());
            self.model.references.push(reference);
            if !self.model.undefined.iter().any(|known| known.to == to) {
                self.model.undefined.push(Undefined { to, ty, name: missing.value.clone() });
            }
        }
    }

    fn lines(&mut self) {
        let mut out: Vec<LineOf> = Vec::new();
        for (line, block) in self.tree.lines() {
            let of = self.find(block);
            // Of the blocks on one line, the last is the innermost.
            if out.last().is_some_and(|last| last.line == line) {
                out.pop();
            }
            if out.last().map_or(of.is_some(), |last| last.of.as_ref() != of) {
                out.push(LineOf { line, of: of.cloned() });
            }
        }
        self.model.lines = out;
    }

    fn sros(&mut self) {
        let root = self.tree.root();
        self.hardware();
        for sdp in root.named("service").flat_map(|services| services.named("sdp")) {
            let far_end = sdp.child("far-end").and_then(|far| far.value("ip-address")).or_else(|| first(sdp, "far-end"));
            // Classic has `sdp 10 mpls create`, and the default of both CLIs is GRE.
            let delivery_type = sdp.value("delivery-type").unwrap_or_else(|| if sdp.leaf("mpls").is_some() { "mpls" } else { "gre" }.to_owned());
            let lsps = sdp.named("lsp").map(|lsp| Section { base: base(lsp), part: lsp.label(), ty: "lsp".to_owned(), name: Some(lsp.key().to_owned()), settings: self.settings(lsp), sections: Vec::new() }).collect();
            self.put(Collection::Sdps, |model| &mut model.sdps, sdp.key(), sdp, Sdp { base: base(sdp), far_end, delivery_type, lsps });
        }
        let services: Vec<Block> = root
            .named("service")
            .flat_map(|services| services.children().filter(|child| matches!(child.kw(), "vprn" | "ies" | "vpls" | "epipe" | "ipipe")))
            .chain(root.named("mirror").flat_map(|mirror| mirror.named("mirror-dest")))
            .collect();
        // Services of two types may have one name, as a mirror and a VPRN. The later has its type in its key,
        // and so has a service with the name of a router: the keys of what is in them start with theirs.
        let mut types: BTreeMap<String, &str> = root.named("router").map(|router| (router_name(router).to_owned(), "router")).collect();
        let services: Vec<(String, Block)> = services
            .into_iter()
            .map(|service| {
                let name = service_name(service);
                let ty = *types.entry(name.clone()).or_insert(service.kw());
                (if ty == service.kw() { name } else { format!("{} {name}", service.kw()) }, service)
            })
            .collect();
        let vpls = || services.iter().filter(|(_, service)| service.kw() == "vpls");
        for (key, service) in vpls() {
            self.vpls.entry(service.key()).or_insert_with(|| key.clone());
        }
        // A classic VPLS may be named by its name too, which comes before the number of another.
        for (key, leaf) in vpls().filter(|(_, service)| service.leaf("service-id").is_none()).filter_map(|(key, service)| Some((key, service.leaf("name")?))) {
            if let Some(std::borrow::Cow::Borrowed(name)) = leaf.values.first() {
                self.vpls.insert(name, key.clone());
            }
        }
        for router in root.named("router") {
            let key = router_name(router);
            let of = Router { base: base(router), autonomous_system: router.value("autonomous-system"), router_id: router.value("router-id") };
            self.put(Collection::Routers, |model| &mut model.routers, key, router, of);
            let owner = Owner { router: Some(key.to_owned()), service: None };
            self.inside(key, &owner, router, None);
            self.segment_routing(key, router);
            self.protocols(key, &owner, router);
        }
        for (key, service) in services {
            self.put(Collection::Services, |model| &mut model.services, &key, service, sros_service(service));
            let owner = Owner { router: None, service: Some(key.clone()) };
            self.inside(&key, &owner, service, None);
            if matches!(service.kw(), "vprn" | "ies") {
                self.protocols(&key, &owner, service);
            }
        }
    }

    /// The cards with what is in them, the ports, the LAGs and the PXCs.
    fn hardware(&mut self) {
        let root = self.tree.root();
        for card in root.named("card") {
            let slot = card.key();
            self.put(Collection::Cards, |model| &mut model.cards, slot, card, Card { base: base(card), ty: first(card, "card-type") });
            for xiom in card.named("xiom") {
                let key = format!("{slot}/{}", xiom.key());
                self.put(Collection::Xioms, |model| &mut model.xioms, &key, xiom, Xiom { base: base(xiom), card: slot.to_owned(), slot: xiom.key().to_owned(), ty: first(xiom, "xiom-type") });
                xiom.named("mda").for_each(|mda| self.mda(mda, slot, Some(&key)));
            }
            card.named("mda").for_each(|mda| self.mda(mda, slot, None));
        }
        for port in root.named("port") {
            let ids: Vec<&str> = port.key().split('/').collect();
            // Not on a card: `A/1`, `esat-1/1/1`, `pxc-1.a`.
            let on_card = ids.len() > 1 && !ids[0].is_empty() && ids[0].bytes().all(|byte| byte.is_ascii_digit());
            let in_xiom = on_card && ids.len() > 2 && ids[1].starts_with('x');
            let mda = if in_xiom { 3 } else { 2 };
            let connector = ids[..ids.len() - 1].join("/");
            let is_port_of = on_card && ids.len() == mda + 2 && ids[mda].starts_with('c') && root.entry("port", &connector).is_some();
            let ethernet = |name: &str| port.child("ethernet").and_then(|ethernet| ethernet.value(name));
            let of = Port {
                base: base(port),
                card: on_card.then(|| ids[0].to_owned()),
                xiom: in_xiom.then(|| ids[..2].join("/")),
                mda: on_card.then(|| ids[..mda].join("/")),
                pxc: port.key().strip_prefix("pxc-").and_then(|side| side.split_once('.')).map(|(pxc, _)| pxc.to_owned()),
                connector: is_port_of.then_some(connector),
                is_connector: port.child("connector").is_some(),
                breakout: port.child("connector").and_then(|connector| connector.value("breakout")),
                mode: ethernet("mode"),
                encap_type: ethernet("encap-type"),
                mtu: ethernet("mtu"),
            };
            self.put(Collection::Ports, |model| &mut model.ports, port.key(), port, of);
        }
        for lag in root.named("lag") {
            let key = if lag.key().starts_with("lag-") { lag.key().to_owned() } else { format!("lag-{}", lag.key()) };
            // The ports are blocks in MD-CLI and settings in the classic CLI.
            let leaves = lag.leaves().iter().filter(|leaf| leaf.name == "port" && !leaf.no).map(|leaf| leaf.first().to_owned());
            let setting = |name: &str| lag.value(name).or_else(|| lag.child("ethernet")?.value(name));
            let ports = lag.named("port").map(|port| port.key().to_owned()).chain(leaves).collect();
            self.put(Collection::Lags, |model| &mut model.lags, &key, lag, Lag { base: base(lag), name: lag.value("name"), mode: setting("mode"), encap_type: setting("encap-type"), ports });
        }
        for pxc in root.named("port-xc").flat_map(|pxcs| pxcs.named("pxc")) {
            // The classic CLI has `port`.
            let port = first(pxc, "port-id").or_else(|| first(pxc, "port"));
            self.put(Collection::Pxcs, |model| &mut model.pxcs, pxc.key(), pxc, Pxc { base: base(pxc), port });
        }
    }

    fn mda(&mut self, mda: Block<'t>, card: &str, xiom: Option<&str>) {
        let key = format!("{}/{}", xiom.unwrap_or(card), mda.key());
        let of = Mda { base: base(mda), card: card.to_owned(), xiom: xiom.map(str::to_owned), slot: mda.key().to_owned(), ty: first(mda, "mda-type") };
        self.put(Collection::Mdas, |model| &mut model.mdas, &key, mda, of);
    }

    /// The SRv6 locators and micro-segment blocks of a router.
    fn segment_routing(&mut self, router: &str, block: Block<'t>) {
        let Some(srv6) = block.dig(&["segment-routing", "segment-routing-v6"]) else { return };
        let prefix = |block: Block| block.child("prefix").and_then(|prefix| prefix.value("ip-prefix"));
        for locator in srv6.children().filter(|child| matches!(child.kw(), "locator" | "micro-segment-locator")) {
            let of = Locator {
                base: base(locator),
                router: router.to_owned(),
                name: locator.key().to_owned(),
                micro_segment: locator.kw() == "micro-segment-locator",
                prefix: prefix(locator),
                algorithm: locator.value("algorithm"),
                block: locator.value("block"),
            };
            let name = locator.key();
            let key = if self.model.locators.contains_key(name) { format!("{} {name}", locator.kw()) } else { name.to_owned() };
            self.put(Collection::Locators, |model| &mut model.locators, &key, locator, of);
        }
        for entry in srv6.named("micro-segment").flat_map(|segments| segments.named("block")) {
            self.put(Collection::UsidBlocks, |model| &mut model.usid_blocks, entry.key(), entry, UsidBlock { base: base(entry), router: router.to_owned(), prefix: prefix(entry) });
        }
    }

    /// The interfaces, the SAPs and the SDPs of a router, a service or an interface in one.
    fn inside(&mut self, key: &str, owner: &Owner, block: Block<'t>, interface: Option<&str>) {
        for child in block.children() {
            match child.kw() {
                "interface" | "subscriber-interface" | "group-interface" => {
                    let full = format!("{key}/{}", child.key());
                    let (port, lag, encap) = first(child, "port").map_or((None, None, None), |port| on(&port));
                    let vpls = child.child("vpls").map(|bind| self.vpls.get(bind.key()).cloned().unwrap_or_else(|| bind.key().to_owned()));
                    let of = Interface {
                        base: base(child),
                        owner: owner.clone(),
                        ty: child.kw().to_owned(),
                        name: child.key().to_owned(),
                        parent: interface.map(str::to_owned),
                        addresses: addresses(child),
                        port,
                        lag,
                        encap,
                        vpls,
                    };
                    self.put(Collection::Interfaces, |model| &mut model.interfaces, &full, child, of);
                    self.inside(key, owner, child, Some(&full));
                }
                "sap" => {
                    let Some(service) = owner.service.clone() else { continue };
                    let (port, lag, encap) = on(child.key());
                    self.put(Collection::Saps, |model| &mut model.saps, child.key(), child, Sap { base: base(child), service, interface: interface.map(str::to_owned), port, lag, encap });
                }
                "spoke-sdp" | "mesh-sdp" => {
                    let (sdp, vc_id) = child.key().split_once(':').map_or((child.key(), None), |(sdp, vc)| (sdp, Some(vc.to_owned())));
                    let of = SdpBinding { base: base(child), owner: owner.clone(), ty: child.kw().to_owned(), interface: interface.map(str::to_owned), sdp: sdp.to_owned(), vc_id };
                    self.put(Collection::SdpBindings, |model| &mut model.sdp_bindings, &format!("{}/{}", interface.unwrap_or(key), child.key()), child, of);
                }
                _ => {}
            }
        }
    }
}

fn sros_service(service: Block) -> Service {
    let over = |kw: &str| -> Vec<Transport> {
        let Some(vpn) = service.child(kw) else { return Vec::new() };
        [("mpls", Transport::Mpls), ("vxlan", Transport::Vxlan), ("segment-routing-v6", Transport::Srv6)].into_iter().filter(|(kw, _)| vpn.has(kw)).map(|(_, transport)| transport).collect()
    };
    let ipvpn = service.child("bgp-ipvpn").and_then(|ipvpn| ipvpn.child("mpls").or_else(|| ipvpn.child("segment-routing-v6")));
    // Classic: `vpls 1 customer 1 b-vpls create`.
    let pbb = |kw: &str| service.has(kw) || service.value("pbb-type").as_deref() == Some(kw);
    let variants = [
        (pbb("b-vpls"), Variant::BVpls),
        (pbb("i-vpls"), Variant::IVpls),
        (service.has("m-vpls"), Variant::MVpls),
        (service.has("routed-vpls") || service.has("allow-ip-int-bind"), Variant::RVpls),
    ];
    Service {
        name: service_name(service),
        base: base(service),
        ty: service.kw().to_owned(),
        // The key is the number in the classic CLI, and the name in MD-CLI.
        service_id: service.value("service-id").or_else(|| (service.tree.format == Format::Classic).then(|| service.key().to_owned())),
        customer: service.value("customer"),
        autonomous_system: service.value("autonomous-system"),
        router_id: service.value("router-id"),
        route_distinguisher: ipvpn.and_then(|ipvpn| ipvpn.value("route-distinguisher")).or_else(|| service.value("route-distinguisher")),
        evi: service.child("bgp-evpn").and_then(|evpn| evpn.value("evi")),
        evpn: over("bgp-evpn"),
        ipvpn: over("bgp-ipvpn"),
        variants: variants.into_iter().filter(|(is, _)| *is).map(|(_, variant)| variant).collect(),
    }
}
