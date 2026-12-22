mod configs;

use configs::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use ts_rs::{Config, TypeVisitor, TS};

use crate::lang::Nos;
use crate::testing;
use crate::tree::Tree;

fn model(nos: Nos, text: &str) -> Value {
    json!(super::model(&Tree::new(nos, text, None)))
}

/// Without where things are in the document.
fn anywhere(mut value: Value) -> Value {
    fn strip(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                ["range", "line", "lines", "format", "configPath"].iter().for_each(|place| drop(fields.remove(*place)));
                fields.values_mut().for_each(strip);
            }
            Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut value);
    value
}

/// A config means the same in every format.
#[test]
fn formats_have_one_model() {
    for (classic, brace, flat) in [(HARDWARE_CLASSIC, HARDWARE_BRACE, HARDWARE_FLAT), (SERVICES_CLASSIC, SERVICES_BRACE, SERVICES_FLAT)] {
        let [mut classic, brace, flat] = [classic, brace, flat].map(|text| anywhere(model(Nos::Sros, text)));
        // The classic CLI has customers by their number.
        for (name, service) in classic["services"].as_object_mut().unwrap() {
            service.as_object_mut().unwrap().remove("customer");
            service.as_object_mut().unwrap().extend(brace["services"][name].get("customer").map(|customer| ("customer".to_owned(), customer.clone())));
        }
        for (collection, want) in brace.as_object().unwrap() {
            // The protocols have what is in them as it is written.
            if collection != "protocols" {
                assert_eq!(&classic[collection], want, "classic {collection}");
                // Without a schema a flat config does not tell what is in a protocol.
                if collection != "references" {
                    assert_eq!(&flat[collection], want, "flat {collection}");
                }
            }
        }
    }
}

/// A thing has the path that a flat config has for it, with what the document has in quotes. The
/// classic CLI has none.
#[test]
fn things_have_their_config_path() {
    let path = |text: &str, collection: &str, key: &str| model(Nos::Sros, text)[collection][key]["configPath"].clone();
    for text in [HARDWARE_BRACE, HARDWARE_FLAT] {
        assert_eq!(path(text, "ports", "1/1/c1/1"), "/configure port 1/1/c1/1");
        assert_eq!(path(text, "mdas", "1/1"), "/configure card 1 mda 1");
    }
    let named = "configure {\n    service {\n        vprn \"a b\" {\n            interface \"to ce\" {\n                sap 1/1/1:5 {\n                }\n            }\n        }\n    }\n}\n";
    assert_eq!(path(named, "saps", "1/1/1:5"), "/configure service vprn \"a b\" interface \"to ce\" sap 1/1/1:5");
    assert_eq!(path(HARDWARE_CLASSIC, "ports", "1/1/c1/1"), Value::Null);
}

#[test]
fn hardware_is_where_the_ports_say() {
    let found = model(Nos::Sros, HARDWARE_BRACE);
    let ports = &found["ports"];
    assert_eq!((&ports["1/1/c1"]["isConnector"], &ports["1/1/c1"]["breakout"]), (&json!(true), &json!("c1-100g")));
    assert_eq!((&ports["1/1/c1/1"]["mda"], &ports["1/1/c1/1"]["connector"]), (&json!("1/1"), &json!("1/1/c1")));
    assert_eq!((&ports["1/x1/1/c2/1"]["xiom"], &ports["1/x1/1/c2/1"]["mda"], &ports["1/x1/1/c2/1"]["state"]), (&json!("1/x1"), &json!("1/x1/1"), &json!("down")));
    assert_eq!(ports["A/1"]["card"], Value::Null);
    assert_eq!(found["mdas"].as_object().unwrap().keys().collect::<Vec<_>>(), ["1/1"]);
    assert_eq!(anywhere(found["lags"].clone()), json!({"lag-1": {"state": "up", "ports": ["1/1/c1/1"]}}));
    assert_eq!(anywhere(found["sdps"].clone()), json!({"10": {"state": "up", "farEnd": "10.0.0.2", "deliveryType": "mpls", "lsps": []}}));
}

/// A plain locator and one of micro-segments may have one name.
#[test]
fn locators_of_one_name_are_two() {
    let text = "configure {\n    router \"Base\" {\n        segment-routing {\n            segment-routing-v6 {\n                locator \"L1\" {\n                }\n                micro-segment-locator \"L1\" {\n                }\n            }\n        }\n    }\n}\n";
    let found = model(Nos::Sros, text);
    let kinds = ["L1", "micro-segment-locator L1"].map(|key| (found["locators"][key]["name"].clone(), found["locators"][key]["microSegment"].clone()));
    assert_eq!(kinds, [(json!("L1"), json!(false)), (json!("L1"), json!(true))]);
}

/// A PXC has the port that it takes, and its sides have the PXC. It is down by default.
#[test]
fn pxcs_have_their_ports() {
    let classic = "configure\n    port-xc\n        pxc 1 create\n            port 1/1/c4/1\n            no shutdown\n        exit\n        pxc 2 create\n        exit\n    exit\n    port pxc-1.a\n        no shutdown\n    exit\nexit all\n";
    let brace = "configure {\n    port pxc-1.a {\n        admin-state enable\n    }\n    port-xc {\n        pxc 1 {\n            admin-state enable\n            port-id 1/1/c4/1\n        }\n        pxc 2 {\n        }\n    }\n}\n";
    let flat = "/configure port pxc-1.a admin-state enable\n/configure port-xc pxc 1 admin-state enable\n/configure port-xc pxc 1 port-id 1/1/c4/1\n/configure { port-xc pxc 2 }\n";
    for text in [classic, brace, flat] {
        let found = anywhere(model(Nos::Sros, text));
        assert_eq!(found["pxcs"], json!({"1": {"state": "up", "port": "1/1/c4/1"}, "2": {"state": "down"}}), "{text}");
        assert_eq!(found["ports"]["pxc-1.a"]["pxc"], "1");
    }
}

#[test]
fn services_name_what_they_are_on() {
    let found = anywhere(model(Nos::Sros, SERVICES_CLASSIC));
    assert_eq!(found["services"]["evpn"], json!({"state": "up", "name": "evpn", "type": "vpls", "serviceId": "200", "customer": "1", "evi": "200", "evpn": ["mpls"], "ipvpn": [], "variants": []}));
    let variants = |name: &str| found["services"][name]["variants"].clone();
    assert_eq!((variants("rvpls"), variants("bv")), (json!(["r-vpls"]), json!(["b-vpls"])));
    assert_eq!(found["interfaces"]["l3/irb"]["vpls"], "rvpls");
    assert_eq!(found["locators"]["uL1"], json!({"state": "up", "router": "Base", "name": "uL1", "microSegment": true, "block": "B1"}));
    assert_eq!(found["usidBlocks"]["B1"]["prefix"], "fc00::/32");
    // A mirror and a VPRN of one name are two services.
    let both = ["m", "mirror-dest m"].map(|key| (found["services"][key]["name"].clone(), found["services"][key]["type"].clone(), found["services"][key]["serviceId"].clone()));
    assert_eq!(both, [(json!("m"), json!("vprn"), json!("102")), (json!("m"), json!("mirror-dest"), json!("700"))]);

    let found = anywhere(model(Nos::Sros, CLASSIC));
    assert_eq!(found["saps"]["lag-1:100"], json!({"state": "up", "service": "red", "interface": "red/to-ce", "lag": "lag-1", "encap": "100"}));
    assert_eq!(found["sdpBindings"]["bridge/11:20"], json!({"state": "up", "service": "bridge", "type": "spoke-sdp", "sdp": "11", "vcId": "20"}));
    assert_eq!((&found["sdps"]["10"]["deliveryType"], &found["sdps"]["11"]), (&json!("mpls"), &Value::Null));
    assert_eq!(found["interfaces"]["Base/system"], json!({"state": "up", "router": "Base", "type": "interface", "name": "system", "addresses": ["10.0.0.1/32"]}));
}

#[test]
fn subscriber_interfaces_have_group_interfaces() {
    for text in [SUBSCRIBERS_MD, SUBSCRIBERS_CLASSIC] {
        let found = anywhere(model(Nos::Sros, text));
        let interfaces = &found["interfaces"];
        assert_eq!((&interfaces["bng/sub-1"]["type"], &interfaces["bng/sub-1"]["addresses"]), (&json!("subscriber-interface"), &json!(["100.64.0.1/22"])));
        assert_eq!((&interfaces["bng/grp-1"]["parent"], &found["saps"]["1/1/c1/1:100.10"]["interface"]), (&json!("bng/sub-1"), &json!("bng/grp-1")));
    }
}

/// What uses a policy, and the interfaces that a protocol runs on.
#[test]
fn references_are_by_key() {
    let found = anywhere(model(Nos::Sros, CLASSIC));
    assert_eq!(
        found["references"],
        json!([
            {
                "from": {"collection": "protocols", "key": "Base/isis 0"},
                "path": [{"type": "router", "name": "Base"}, {"type": "isis", "name": "0"}],
                "via": "export",
                "to": {"collection": "policies", "key": "out"},
            },
            {
                "from": {"collection": "protocols", "key": "Base/isis 0", "part": "interface system"},
                "path": [{"type": "router", "name": "Base"}, {"type": "isis", "name": "0"}, {"type": "interface", "name": "system"}],
                "to": {"collection": "interfaces", "key": "Base/system"},
            },
        ])
    );
    assert_eq!(found["protocols"]["Base/isis 0"]["sections"][0]["part"], "interface system");
    assert_eq!(found["protocols"]["Base/isis 0"]["settings"][0]["name"], "export");
    assert_eq!(found["policies"]["out"]["entries"][0]["outcome"], "accept");
}

/// Of SR Linux there are the policies and the filters, with their lists.
#[test]
fn srlinux_has_policies_only() {
    let found = anywhere(model(Nos::Srlinux, SRLINUX));
    let said = |value: &Value| value.as_object().is_some_and(|things| !things.is_empty()) || value.as_array().is_some_and(|things| !things.is_empty());
    let collections: Vec<&String> = found.as_object().unwrap().iter().filter(|(_, value)| said(value)).map(|(name, _)| name).collect();
    assert_eq!(collections, ["filters", "lists", "policies"]);
    let entry = &found["policies"]["out"]["entries"][0];
    assert_eq!((&entry["outcome"], &entry["conditions"][0]["targets"]), (&json!("accept"), &json!([{"collection": "lists", "key": "prefix-set loopbacks"}])));
    assert_eq!(found["lists"]["prefix-set loopbacks"]["members"], json!([{"value": "10.0.0.0/24", "lengths": "24..32"}]));
}

#[test]
fn the_system_is_the_same_from_both_clis() {
    let system = anywhere(model(Nos::Sros, CLASSIC)["system"].clone());
    assert_eq!(system["users"], json!([{"name": "admin", "access": ["console", "netconf"], "profiles": ["default"]}]));
    let access: Vec<String> = system["access"].as_array().unwrap().iter().map(|access| format!("{} {}", access["type"], access["state"]).replace('"', "")).collect();
    assert_eq!(access, ["grpc down", "netconf down", "snmp up", "ssh up", "telnet down", "ftp down"]);
    assert_eq!((&system["name"]["value"], &system["idleTimeout"]["value"]), (&json!("PE 1"), &json!("30")));
}

/// Each line has the innermost thing that it is in.
#[test]
fn lines_are_of_things() {
    let found = model(Nos::Sros, CLASSIC);
    let at = |text: &str| {
        let line = CLASSIC.lines().position(|line| line.contains(text)).unwrap() as u64;
        found["lines"].as_array().unwrap().iter().rfind(|entry| entry["line"].as_u64().unwrap() <= line).map(|entry| entry["of"].clone()).unwrap_or_default()
    };
    assert_eq!(at("sap lag-1:100"), json!({"collection": "saps", "key": "lag-1:100"}));
    assert_eq!(at("far-end"), json!({"collection": "sdps", "key": "10"}));
    assert_eq!(at("action accept"), json!({"collection": "policies", "key": "out", "part": "entry 10"}));
    assert_eq!(at("access console"), Value::Null);
}

/// A key that says whose something is has that thing in the model. Other keys may be of what the
/// config does not define.
#[test]
fn owners_are_in_the_model() {
    let texts = [(Nos::Sros, HARDWARE_FLAT), (Nos::Sros, SERVICES_BRACE), (Nos::Sros, SUBSCRIBERS_CLASSIC), (Nos::Sros, CLASSIC), (Nos::Srlinux, SRLINUX)];
    for (nos, text) in texts {
        let found = model(nos, text);
        for (field, collection) in [("router", "routers"), ("service", "services"), ("parent", "interfaces"), ("interface", "interfaces"), ("connector", "ports"), ("group", "bgpGroups")] {
            for (name, things) in found.as_object().unwrap() {
                for (key, thing) in things.as_object().filter(|_| name != "system").into_iter().flatten() {
                    if let Some(owner) = thing.get(field).and_then(Value::as_str) {
                        assert!(found[collection].get(owner).is_some(), "{name} {key}: no {collection} {owner}");
                    }
                }
            }
        }
        let refs = found["references"].as_array().unwrap().iter().flat_map(|link| [link.get("from"), link.get("to")]).chain(found["lines"].as_array().unwrap().iter().map(|line| line.get("of")));
        let undefined: Vec<&Value> = found["undefined"].as_array().unwrap().iter().map(|undefined| &undefined["to"]).collect();
        for to in refs.flatten() {
            let there = found[to["collection"].as_str().unwrap()].get(to["key"].as_str().unwrap()).is_some();
            assert!(there || undefined.contains(&to), "nothing at {to}");
        }
    }
}

/// With a schema it is known that a policy is not there.
#[test]
fn undefined_lists_are_told() {
    let text = "interface ethernet-1/1 {\n    subinterface 1 vlan 10 {\n    }\n}\n";
    let schema = testing::schema();
    let tree = Tree::new(Nos::Srlinux, text, Some(schema.root()));
    let found = json!(super::model(&tree));
    assert_eq!((&found["modelled"], &found["undefined"]), (&json!(true), &json!([])));
}

/// Writes `bindings/model.ts`, which clients have a copy of. Fails when it was another one: commit the
/// new one.
#[test]
fn types_are_up_to_date() {
    struct Collect<'c>(&'c Config, BTreeMap<String, String>);
    impl TypeVisitor for Collect<'_> {
        fn visit<T: TS + 'static + ?Sized>(&mut self) {
            if T::output_path().is_none() || self.1.contains_key(&T::ident(self.0)) {
                return;
            }
            self.1.insert(T::ident(self.0), format!("{}export {}\n", T::docs().unwrap_or_default(), T::decl(self.0)));
            T::visit_dependencies(self);
        }
    }
    let config = Config::default();
    let mut found = Collect(&config, BTreeMap::new());
    found.visit::<super::Model>();
    let head = "// What srpls answers to `srpls/model`. Made by `cargo test` in srpls: do not edit.\n\n";
    let text = head.to_owned() + &found.1.into_values().collect::<Vec<_>>().join("\n");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bindings/model.ts");
    let written = std::fs::read_to_string(&path).map(|written| written.replace("\r\n", "\n"));
    if written.ok().as_deref() != Some(text.as_str()) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        panic!("{} was out of date and has been written again", path.display());
    }
}

/// Every way to write the lengths of a prefix reads the same.
#[test]
fn prefixes_have_lengths() {
    let md = "configure {\n policy-options {\n  prefix-list \"a\" {\n   prefix 10.0.0.0/24 type exact {\n   }\n   prefix 10.0.1.0/24 type longer {\n   }\n   prefix 10.0.2.0/24 type through {\n    through-length 30\n   }\n   prefix 2001:db8::/32 type range {\n    start-length 48\n   }\n   prefix 10.0.3.0/24 type to {\n   }\n  }\n }\n}";
    let classic = "configure\n    router Base\n        policy-options\n            prefix-list \"a\"\n                prefix 10.0.0.0/24 exact\n                prefix 10.0.2.0/24 through 30\n                prefix 10.0.4.0/24 prefix-length-range 25-28\n            exit\n        exit\n    exit\nexit all";
    let read = |text: &str| {
        let found = model(Nos::Sros, text);
        let members = found["lists"]["prefix-list a"]["members"].as_array().unwrap().clone();
        members.iter().map(|member| format!("{} {}", member["value"].as_str().unwrap(), member["lengths"].as_str().unwrap_or("-"))).collect::<Vec<_>>()
    };
    assert_eq!(read(md), ["10.0.0.0/24 -", "10.0.1.0/24 longer", "10.0.2.0/24 24..30", "2001:db8::/32 48..128", "10.0.3.0/24 type to -"]);
    assert_eq!(read(classic), ["10.0.0.0/24 -", "10.0.2.0/24 24..30", "10.0.4.0/24 25..28"]);
}

/// What is in a VPRN is not what is in the router of the same name.
#[test]
fn a_service_may_have_the_name_of_a_router() {
    let bgp = "bgp {\n    group \"g\" {\n    }\n    neighbor \"10.0.0.2\" {\n        group \"g\"\n    }\n}\n";
    let inside = |address: &str| format!("interface \"a\" {{\nipv4 {{\nprimary {{\naddress {address}\n}}\n}}\n}}\n{bgp}");
    let text = format!("configure {{\nrouter \"Base\" {{\n{}}}\nservice {{\nvprn \"Base\" {{\n{}}}\n}}\n}}\n", inside("10.0.0.1"), inside("10.0.0.9"));
    let found = anywhere(model(Nos::Sros, &text));
    assert_eq!((&found["services"]["vprn Base"]["name"], &found["services"]["Base"]), (&json!("Base"), &Value::Null));
    for (key, field, address) in [("Base", "router", "10.0.0.1"), ("vprn Base", "service", "10.0.0.9")] {
        let interface = &found["interfaces"][format!("{key}/a")];
        assert_eq!((&interface[field], &interface["addresses"]), (&json!(key), &json!([address])));
        for (collection, name) in [("protocols", "bgp"), ("bgpGroups", "g"), ("bgpNeighbors", "10.0.0.2")] {
            assert_eq!(found[collection][format!("{key}/{name}")][field], key, "{collection}");
        }
        assert_eq!(found["bgpNeighbors"][format!("{key}/10.0.0.2")]["group"], format!("{key}/g"));
    }
}

/// The classic CLI prints services as stubs before it prints them in full.
#[test]
fn a_classic_service_is_where_it_is_in_full() {
    let text = "configure
    service
        vprn 100 name \"red\" customer 1 create
            interface \"a\" create
            exit
        exit
        vpls 200 name \"blue\" customer 1 create
        exit
        vprn 100 name \"red\" customer 1 create
            interface \"a\" create
                address 10.0.0.1/24
            exit
            no shutdown
        exit
    exit
exit all
";
    let found = model(Nos::Sros, text);
    assert_eq!(found["services"]["red"]["range"], json!({"line": 8, "endLine": 13}));
    assert_eq!(found["interfaces"]["red/a"]["range"], json!({"line": 9, "endLine": 11}));
    assert_eq!(found["services"]["blue"]["range"], json!({"line": 6, "endLine": 7}));
    assert_eq!(found["interfaces"]["red/a"]["addresses"], json!(["10.0.0.1/24"]));
}

/// The last of several lines that set the same thing counts, also without a schema.
#[test]
fn the_last_setting_counts() {
    let found = model(Nos::Sros, "/configure router \"Base\" autonomous-system 1\n/configure router \"Base\" autonomous-system 2\n");
    assert_eq!(found["routers"]["Base"]["autonomousSystem"], "2");
}

#[test]
fn a_list_may_exclude_prefixes() {
    let md = "configure {\n filter {\n  match-list {\n   ip-prefix-list \"a\" {\n    prefix 10.0.0.0/8 {\n    }\n    prefix-exclude 10.1.0.0/16 {\n    }\n   }\n  }\n }\n}\n";
    let classic = "configure\n    filter\n        match-list\n            ip-prefix-list \"a\" create\n                prefix 10.0.0.0/8\n                prefix-exclude 10.1.0.0/16\n            exit\n        exit\n    exit\nexit all\n";
    for text in [md, classic] {
        let found = anywhere(model(Nos::Sros, text));
        assert_eq!(found["lists"]["match-list ip-prefix-list a"]["members"], json!([{"value": "10.0.0.0/8"}, {"value": "10.1.0.0/16", "exclude": true}]));
    }
}

/// MD-CLI keys a service by its name, which is no number for it.
#[test]
fn a_service_has_the_id_that_it_is_given() {
    let id = |text: &str, key: &str| model(Nos::Sros, text)["services"][key]["serviceId"].clone();
    assert_eq!(id("configure {\n service {\n  vprn \"x\" {\n   customer \"1\"\n  }\n }\n}\n", "x"), Value::Null);
    assert_eq!(id("configure\n    service\n        vprn 7 name \"x\" customer 1 create\n        exit\n    exit\nexit all\n", "x"), "7");
}

#[test]
fn classic_flags_have_no_value() {
    let found = model(Nos::Sros, "configure\n    service\n        vpls 300 customer 1 m-vpls b-vpls name \"bv\" create\n        exit\n    exit\nexit all\n");
    assert_eq!(found["services"]["bv"]["variants"], json!(["b-vpls", "m-vpls"]));
}

#[test]
fn classic_ntp_servers_have_an_address() {
    let found = anywhere(model(Nos::Sros, "configure\n    system\n        time\n            ntp\n                server 10.0.0.1 version 4 prefer\n                server router \"management\" 10.0.0.2\n                no shutdown\n            exit\n        exit\n    exit\nexit all\n"));
    assert_eq!(found["system"]["ntpServers"], json!([{"address": "10.0.0.1", "prefer": true, "state": "up"}, {"address": "10.0.0.2", "prefer": false, "state": "up"}]));
}
