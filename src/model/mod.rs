//! What a config says, as the things that a router has: ports, services, SAPs, policies. It is the
//! answer to `srpls/model`, the same for every format that a config may be written in, and says
//! nothing of how to show it.
//!
//! Things are in flat collections and name each other by key, as a SAP its service. A key that is
//! not in its collection is of something that the config refers to and does not define. The
//! collections are not in the order of the document: the range of each thing tells where it is.
//!
//! Of SR Linux it has the policies and the filters with their lists, and nothing else.
//!
//! The TypeScript for it, `bindings/model.ts`, is made from these types by `cargo test`.

mod build;
mod system;

use serde::Serialize;
use std::collections::BTreeMap;

use crate::policy::RuleSet;
use crate::tree::{Range, State};

pub use build::{base, definition, model};
pub use system::System;

/// Derives what everything that is sent needs.
macro_rules! wire {
    ($($item:item)*) => {
        $(
            #[derive(Clone, Debug, serde::Serialize)]
            #[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts", optional_fields))]
            #[serde(rename_all = "camelCase")]
            $item
        )*
    };
}
pub(crate) use wire;

/// A collection of the model, by its name there.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "camelCase")]
pub enum Collection {
    Cards,
    Xioms,
    Mdas,
    Ports,
    Lags,
    Pxcs,
    Routers,
    Services,
    Interfaces,
    Saps,
    Sdps,
    SdpBindings,
    BgpGroups,
    BgpNeighbors,
    Protocols,
    Locators,
    UsidBlocks,
    Policies,
    Filters,
    Lists,
    Qos,
    Others,
}

/// One thing of the model, or a part of it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts", optional_fields))]
#[serde(rename_all = "camelCase")]
pub struct Ref {
    pub collection: Collection,
    pub key: String,
    /// The `part` of an entry or a section in it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

wire! {
/// What is said of everything.
pub struct Base {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The admin state: as configured, or else the default. Absent if it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    /// Its config path, `/configure port 1/1/c1/1`. Absent in a classic config.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    pub range: Range,
}

/// Whose something is: one of these.
pub struct Owner {
    /// Key in `routers`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub router: Option<String>,
    /// Key in `services`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

pub struct Card {
    #[serde(flatten)]
    pub base: Base,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
}

/// Keyed by card and slot: `1/x1`.
pub struct Xiom {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `cards`.
    pub card: String,
    pub slot: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
}

/// Keyed by card, XIOM and slot: `1/1`, `1/x1/1`.
pub struct Mda {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `cards`.
    pub card: String,
    /// Key in `xioms`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xiom: Option<String>,
    pub slot: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
}

/// A port, or a connector that has ports.
pub struct Port {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `cards`, of the card that the name of the port tells of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// Key in `xioms`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xiom: Option<String>,
    /// Key in `mdas`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mda: Option<String>,
    /// Key in `pxcs`, of the one that it is a side of: `pxc-1.a`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pxc: Option<String>,
    /// Key in `ports`, of the connector that it is a port of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connector: Option<String>,
    /// Whether it is a connector, which only carries its ports.
    pub is_connector: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breakout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encap_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtu: Option<String>,
}

/// Keyed as a SAP names it: `lag-1`, also where the classic CLI has `lag 1`.
pub struct Lag {
    #[serde(flatten)]
    pub base: Base,
    /// The name that the classic CLI gives it beside its number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encap_type: Option<String>,
    /// Keys in `ports`.
    pub ports: Vec<String>,
}

/// A port that is looped to itself: what goes out of `pxc-1.a` comes in at `pxc-1.b`. Keyed by its
/// number.
pub struct Pxc {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `ports`, of the port that it takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
}

/// A router that is no service: `Base`, `management`.
pub struct Router {
    #[serde(flatten)]
    pub base: Base,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autonomous_system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub router_id: Option<String>,
}

/// Keyed by name, also where the classic CLI keys it by number. When a router or a service of another
/// type has the name already, the key is `mirror-dest red`.
pub struct Service {
    #[serde(flatten)]
    pub base: Base,
    pub name: String,
    /// `vprn`, `vpls`, `epipe`, `ies`, `ipipe`, `mirror-dest`.
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autonomous_system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub router_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_distinguisher: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evi: Option<String>,
    /// What its EVPN runs over.
    pub evpn: Vec<Transport>,
    /// What its IP VPN runs over.
    pub ipvpn: Vec<Transport>,
    pub variants: Vec<Variant>,
}

/// What is in a router or a service with an address, or is bound to it. Keyed by its owner and its
/// name: `red/to-ce`.
pub struct Interface {
    #[serde(flatten)]
    pub base: Base,
    #[serde(flatten)]
    pub owner: Owner,
    /// `interface`, `subscriber-interface`, `group-interface`.
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
    /// Key in `interfaces`, of the subscriber interface that a group interface is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub addresses: Vec<String>,
    /// Key in `ports`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// Key in `lags`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lag: Option<String>,
    /// The VLAN on its port: `100`, `100.10`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encap: Option<String>,
    /// Key in `services`, of the VPLS that it routes for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vpls: Option<String>,
}

/// Keyed by its id: `lag-1:100`.
pub struct Sap {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `services`.
    pub service: String,
    /// Key in `interfaces`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// Key in `ports`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    /// Key in `lags`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encap: Option<String>,
}

pub struct Sdp {
    #[serde(flatten)]
    pub base: Base,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub far_end: Option<String>,
    /// `gre`, `mpls`.
    pub delivery_type: String,
    pub lsps: Vec<Section>,
}

/// Keyed by what it is in and its id: `bridge/11:20`, `red/to-ce/11:20`.
pub struct SdpBinding {
    #[serde(flatten)]
    pub base: Base,
    #[serde(flatten)]
    pub owner: Owner,
    /// `spoke-sdp`, `mesh-sdp`.
    #[serde(rename = "type")]
    pub ty: String,
    /// Key in `interfaces`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// Key in `sdps`.
    pub sdp: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vc_id: Option<String>,
}

/// Keyed by its owner and its name: `Base/ibgp`.
pub struct BgpGroup {
    #[serde(flatten)]
    pub base: Base,
    #[serde(flatten)]
    pub owner: Owner,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_as: Option<String>,
}

/// Keyed by its owner and its address: `Base/10.0.0.2`.
pub struct BgpNeighbor {
    #[serde(flatten)]
    pub base: Base,
    #[serde(flatten)]
    pub owner: Owner,
    pub address: String,
    /// Key in `bgpGroups`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_as: Option<String>,
}

/// Keyed by its owner and what it is: `Base/isis 0`.
pub struct Protocol {
    #[serde(flatten)]
    pub base: Base,
    #[serde(flatten)]
    pub owner: Owner,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub settings: Vec<Setting>,
    /// What is in it, less the groups and the neighbors of BGP, which have collections.
    pub sections: Vec<Section>,
}

/// An SRv6 locator, plain or of micro-segments. Keyed by its name. When one of the other kind has the
/// name already, the key is `micro-segment-locator L1`.
pub struct Locator {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `routers`.
    pub router: String,
    pub name: String,
    pub micro_segment: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    /// Key in `usidBlocks`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
}

pub struct UsidBlock {
    #[serde(flatten)]
    pub base: Base,
    /// Key in `routers`.
    pub router: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
}

/// What policies and filters are made of: a prefix list, a community. Keyed by its type and its
/// name: `prefix-list loopbacks`.
pub struct List {
    #[serde(flatten)]
    pub base: Base,
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
    /// What it is for: `policies` or `filters`.
    pub section: Collection,
    pub members: Vec<Member>,
}

/// `10.0.0.0/24` and what is longer, a community.
pub struct Member {
    pub value: String,
    /// The lengths that a prefix in it may have: `longer`, `24..32`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lengths: Option<String>,
    /// `true` for a `prefix-exclude`: the list does not hold what is in it. Absent for the others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclude: Option<bool>,
    pub line: usize,
}

/// Something that has no type of its own here. Keyed by its type and its name.
pub struct Definition {
    #[serde(flatten)]
    pub base: Base,
    /// The keywords that lead to it: `sap-ingress`, `subscriber-mgmt sla-profile`.
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
    pub settings: Vec<Setting>,
    pub sections: Vec<Section>,
}

/// A block as the config has it, for what has no type of its own here.
pub struct Section {
    #[serde(flatten)]
    pub base: Base,
    /// What tells it from the others in the same thing: `interface to-p1/level 2`.
    pub part: String,
    #[serde(rename = "type")]
    pub ty: String,
    /// Absent for a container.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub settings: Vec<Setting>,
    pub sections: Vec<Section>,
}

pub struct Setting {
    /// As it is written: `mtu`, `no shutdown`.
    pub name: String,
    pub values: Vec<String>,
    pub line: usize,
    /// The values that name something else in the config.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<Target>,
}

pub struct Target {
    pub value: String,
    pub range: Range,
    /// Absent if it is in none of the collections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Ref>,
}

/// Something uses a policy, a filter, a list, QoS, a locator or one of `others`, or a protocol runs
/// on an interface.
pub struct Reference {
    /// The thing that does. Absent if it is in none of the collections.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Ref>,
    /// Where in the config it does, from the top.
    pub path: Vec<Place>,
    /// The setting that does, unless it is the block that has the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    pub to: Ref,
    /// The innermost named block of the path below the router, the service or the like at its top, or
    /// else its last block.
    #[serde(flatten)]
    pub base: Base,
}

pub struct Place {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a key of `policies`, `filters`, `lists` or `qos` stands for that is not there.
pub struct Undefined {
    pub to: Ref,
    #[serde(rename = "type")]
    pub ty: String,
    pub name: String,
}

/// What the lines from one on are of, up to the next of these.
pub struct LineOf {
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<Ref>,
}

pub struct Model {
    #[cfg_attr(test, ts(type = "\"sros\" | \"srlinux\""))]
    pub nos: &'static str,
    #[cfg_attr(test, ts(type = "\"brace\" | \"flat\" | \"classic\""))]
    pub format: &'static str,
    /// Whether the config was read with its YANG model. Without it there are references that are
    /// not known of, and of a flat config only the main things are found.
    pub modelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<System>,
    /// The type of the switch fabric modules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sfm: Option<String>,
    pub cards: BTreeMap<String, Card>,
    pub xioms: BTreeMap<String, Xiom>,
    pub mdas: BTreeMap<String, Mda>,
    pub ports: BTreeMap<String, Port>,
    pub lags: BTreeMap<String, Lag>,
    pub pxcs: BTreeMap<String, Pxc>,
    pub routers: BTreeMap<String, Router>,
    pub services: BTreeMap<String, Service>,
    pub interfaces: BTreeMap<String, Interface>,
    pub saps: BTreeMap<String, Sap>,
    pub sdps: BTreeMap<String, Sdp>,
    pub sdp_bindings: BTreeMap<String, SdpBinding>,
    pub bgp_groups: BTreeMap<String, BgpGroup>,
    pub bgp_neighbors: BTreeMap<String, BgpNeighbor>,
    pub protocols: BTreeMap<String, Protocol>,
    pub locators: BTreeMap<String, Locator>,
    pub usid_blocks: BTreeMap<String, UsidBlock>,
    pub policies: BTreeMap<String, RuleSet>,
    pub filters: BTreeMap<String, RuleSet>,
    pub lists: BTreeMap<String, List>,
    /// QoS policies and what they are made of.
    pub qos: BTreeMap<String, Definition>,
    /// What something refers to and none of the other collections has.
    pub others: BTreeMap<String, Definition>,
    pub references: Vec<Reference>,
    pub undefined: Vec<Undefined>,
    pub lines: Vec<LineOf>,
}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Mpls,
    Vxlan,
    Srv6,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export_to = "model.ts"))]
#[serde(rename_all = "kebab-case")]
#[allow(clippy::enum_variant_names)]
pub enum Variant {
    BVpls,
    IVpls,
    MVpls,
    /// Interfaces may route for it.
    RVpls,
}

#[cfg(test)]
mod tests;
