//! The basics of what is under `system`, the same from both of its CLIs, which have the
//! same settings in different places and shapes: `security user-params local-user user X` with
//! `access { console true }` is `security user X` with `access console netconf`.

use super::build::first;
use super::wire;
use crate::tree::{Block, Leaf, Range, State, Tree};

wire! {
/// A setting that is known by what it is.
pub struct Value {
    pub value: String,
    pub line: usize,
}

pub struct User {
    pub name: String,
    /// `console`, `netconf`, `grpc`.
    pub access: Vec<String>,
    pub profiles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    pub range: Range,
}

pub struct AaaServer {
    /// `radius`, `tacplus`.
    #[serde(rename = "type")]
    pub ty: &'static str,
    pub index: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    pub range: Range,
}

/// An SNMP community without its name, which is a secret.
pub struct SnmpCommunity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    pub range: Range,
}

pub struct NtpServer {
    /// As the config has it, which in the classic CLI may be with more than the address.
    pub address: String,
    pub prefer: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<State>,
    pub range: Range,
}

/// A way to manage the router. Where the config has nothing of it, its state is the default and
/// its range that of `system`.
pub struct Access {
    /// `grpc`, `netconf`, `snmp`, `ssh`, `telnet`, `ftp`.
    #[serde(rename = "type")]
    pub ty: &'static str,
    pub state: State,
    pub range: Range,
    /// gRPC: the TLS profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_profile: Option<String>,
    /// gRPC: whether connections without TLS are taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsecured: Option<bool>,
    /// SNMP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub packet_size: Option<String>,
}

pub struct System {
    pub range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contact: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinates: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clli_code: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_banner: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_of_the_day: Option<Value>,
    /// Minutes, or `none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_timeout: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<Value>,
    pub users: Vec<User>,
    pub aaa_servers: Vec<AaaServer>,
    pub access: Vec<Access>,
    pub snmp_communities: Vec<SnmpCommunity>,
    pub ntp_servers: Vec<NtpServer>,
}
}

pub fn system(tree: &Tree) -> Option<System> {
    let system = tree.root().child("system")?;
    let mut out = System {
        range: system.range(),
        name: None,
        contact: None,
        location: None,
        coordinates: None,
        clli_code: None,
        login_banner: None,
        message_of_the_day: None,
        idle_timeout: None,
        time_zone: None,
        users: Vec::new(),
        aaa_servers: Vec::new(),
        access: Vec::new(),
        snmp_communities: Vec::new(),
        ntp_servers: Vec::new(),
    };
    sros(system, &mut out);
    Some(out)
}

fn value(leaf: Option<&Leaf>) -> Option<Value> {
    leaf.filter(|leaf| !leaf.first().is_empty()).map(|leaf| Value { value: leaf.text(), line: leaf.line })
}

/// RADIUS or TACACS+ servers: blocks under `aaa remote-servers` in MD-CLI, and a line each in the
/// classic CLI, `server 1 address 10.0.0.1 secret …`. They are on by default.
fn servers(ty: &'static str, security: Block) -> Vec<AaaServer> {
    if let Some(remote) = security.dig(&["aaa", "remote-servers", ty]) {
        let state = remote.state().or(Some(State::Up));
        return remote.named("server").map(|server| AaaServer { ty, index: server.key().to_owned(), address: server.value("address"), port: server.value("port"), state, range: server.range() }).collect();
    }
    let Some(classic) = security.child(ty) else { return Vec::new() };
    let state = classic.state().or(Some(State::Up));
    let after = |leaf: &Leaf, word: &str| leaf.after(word).map(str::to_owned);
    let of = |leaf: &Leaf| AaaServer { ty, index: leaf.first().to_owned(), address: after(leaf, "address"), port: after(leaf, "port"), state, range: Range::line(leaf.line) };
    classic.leaves().iter().filter(|leaf| leaf.name == "server").map(of).collect()
}

fn users(security: Block) -> Vec<User> {
    let local = security.dig(&["user-params", "local-user"]);
    let of = |user: Block| {
        let access = match local {
            Some(_) => user.child("access").into_iter().flat_map(Block::leaves).filter(|leaf| leaf.first() == "true").map(|leaf| leaf.name.to_owned()).collect(),
            None => user.leaf("access").into_iter().flat_map(|leaf| &leaf.values).map(|value| value.to_string()).collect(),
        };
        let members = || user.child("console").into_iter().flat_map(Block::leaves).filter(|leaf| leaf.name == "member");
        let mut profiles: Vec<String> = members().filter(|leaf| !leaf.no).flat_map(|leaf| &leaf.values).map(|value| value.to_string()).collect();
        // The classic CLI gives a new user the profile `default` and does not say so. `no member
        // "default"` takes it away.
        if local.is_none() && members().next().is_none() {
            profiles.push("default".to_owned());
        }
        User { name: user.key().to_owned(), access, profiles, state: user.state(), range: user.range() }
    };
    local.unwrap_or(security).named("user").map(of).collect()
}

/// A block in MD-CLI, and in the classic CLI `community "X" hash2 r version v2c`.
fn communities(security: Block) -> Vec<SnmpCommunity> {
    let Some(snmp) = security.child("snmp") else { return Vec::new() };
    let md = snmp.named("community").map(|block| SnmpCommunity { version: block.value("version"), access: block.value("access-permissions"), range: block.range() });
    let classic = snmp.leaves().iter().filter(|leaf| leaf.name == "community").map(|leaf| {
        let access = leaf.values.iter().skip(1).find(|word| matches!(&***word, "r" | "rw" | "rwa" | "mgmt" | "vpls-mgmt"));
        SnmpCommunity { version: leaf.after("version").map(str::to_owned), access: access.map(|word| word.to_string()), range: Range::line(leaf.line) }
    });
    md.chain(classic).collect()
}

/// The NTP servers, which MD-CLI keys by address and router. NTP is off by default.
fn ntp(ntp: Block) -> Vec<NtpServer> {
    let state = ntp.state().or(Some(State::Down));
    let md = ntp.named("server").map(|server| NtpServer {
        address: server.key().split(' ').next().unwrap_or("").to_owned(),
        prefer: server.value("prefer").as_deref() == Some("true"),
        state,
        range: server.range(),
    });
    // Classic: `server router "management" 10.0.0.1 version 4 prefer`.
    let classic = ntp.leaves().iter().filter(|leaf| leaf.name == "server").map(|leaf| {
        let at = if matches!(leaf.first(), "router" | "service-name") { 2 } else { 0 };
        let address = leaf.values.get(at).map(|value| value.to_string()).unwrap_or_default();
        NtpServer { address, prefer: leaf.values.iter().skip(at + 1).any(|value| value == "prefer"), state, range: Range::line(leaf.line) }
    });
    md.chain(classic).collect()
}

fn sros(system: Block, out: &mut System) {
    let (security, login, time) = (system.child("security"), system.child("login-control"), system.child("time"));
    // A setting that one CLI has in a block of its name, and the other right there.
    let login_text = |block: &str, name: &str| value(login.and_then(|login| login.child(block)?.leaf(name)).or_else(|| login?.leaf(block)));
    let setting = |name: &str| value(system.leaf(name));
    (out.name, out.contact, out.location) = (setting("name"), setting("contact"), setting("location"));
    (out.coordinates, out.clli_code) = (setting("coordinates"), setting("clli-code"));
    (out.login_banner, out.message_of_the_day) = (login_text("pre-login-message", "message"), login_text("motd", "text"));
    let idle = login.and_then(|login| login.leaf("idle-timeout"));
    out.idle_timeout = Some(Value {
        value: match idle.map_or("30", Leaf::first) {
            "disable" | "none" => "none".to_owned(),
            minutes => minutes.to_owned(),
        },
        line: idle.map_or_else(|| login.unwrap_or(system).line(), |leaf| leaf.line),
    });
    // MD-CLI `zone { standard { name utc } }`, classic `zone UTC`.
    let zone = ["standard", "non-standard"].iter().find_map(|kind| time?.dig(&["zone", kind])?.leaf("name")).or_else(|| time?.leaf("zone"));
    out.time_zone = zone.map(|leaf| Value { value: leaf.first().to_uppercase(), line: leaf.line });
    out.ntp_servers = time.and_then(|time| time.child("ntp")).map(ntp).unwrap_or_default();

    // Neither CLI says what is the default (as SR-SIM 26.7 has it).
    let access = |ty: &'static str, block: Option<Block>, state: Option<State>, default: State| Access {
        ty,
        state: state.unwrap_or(default),
        range: block.map_or(Range::line(system.line()), Block::range),
        tls_profile: None,
        unsecured: None,
        packet_size: None,
    };
    let management = |kw: &str| system.dig(&["management-interface", kw]).or_else(|| system.child(kw));
    let (grpc, netconf, snmp) = (system.child("grpc"), management("netconf"), management("snmp"));
    out.access = vec![
        Access {
            tls_profile: grpc.and_then(|grpc| grpc.value("tls-server-profile")),
            unsecured: Some(grpc.is_some_and(|grpc| grpc.leaf("allow-unsecure-connection").is_some())),
            ..access("grpc", grpc, grpc.and_then(Block::state), State::Down)
        },
        // NETCONF is on when it listens, which its own state does not tell.
        access("netconf", netconf, netconf.and_then(|netconf| netconf.child("listen")?.state()), State::Down),
        Access { packet_size: snmp.and_then(|snmp| first(snmp, "packet-size")), ..access("snmp", snmp, snmp.and_then(Block::state), State::Up) },
    ];
    let Some(security) = security else { return };
    out.users = users(security);
    out.aaa_servers = servers("radius", security).into_iter().chain(servers("tacplus", security)).collect();
    out.snmp_communities = communities(security);
    // SSH is on unless it is switched off.
    let ssh = security.child("ssh");
    let off = ssh.is_some_and(|ssh| ssh.value("server-admin-state").as_deref() == Some("disable") || ssh.leaf("server-shutdown").is_some());
    out.access.push(Access { range: ssh.map_or(Range::line(security.line()), Block::range), ..access("ssh", ssh, off.then_some(State::Down), State::Up) });
    // MD-CLI `telnet-server true`, classic `telnet-server`.
    for (ty, name) in [("telnet", "telnet-server"), ("ftp", "ftp-server")] {
        let leaf = security.leaf(name);
        let on = leaf.is_some_and(|leaf| leaf.first() != "false").then_some(State::Up);
        out.access.push(Access { range: Range::line(leaf.map_or(security.line(), |leaf| leaf.line)), ..access(ty, None, on, State::Down) });
    }
}
