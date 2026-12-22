use super::{rules, Term};
use crate::lang::Nos;
use crate::tree::Tree;
use serde_json::json;

const MD: &str = r#"configure {
    filter {
        ip-filter "cpm" {
            default-action accept
            entry 20 {
                match {
                    protocol icmp
                }
                action {
                    drop
                }
            }
            entry 10 {
                match {
                    protocol tcp
                    dst-port {
                        lt 1024
                    }
                    src-ip {
                        ip-prefix-list "mgmt"
                    }
                }
                action {
                    accept
                }
            }
        }
        match-list {
            ip-prefix-list "mgmt" {
                prefix 10.255.0.0/16 {
                }
            }
        }
    }
    policy-options {
        community "cust" {
            member "65000:100" {
            }
        }
        prefix-list "loopbacks" {
            prefix 10.0.0.0/24 type longer {
            }
        }
        policy-statement "export" {
            entry 10 {
                from {
                    prefix-list ["loopbacks"]
                    protocol {
                        name [direct]
                    }
                }
                action {
                    action-type accept
                    local-preference 200
                    community {
                        add ["cust"]
                    }
                }
            }
            entry 20 {
                from {
                    community {
                        name "cust"
                    }
                }
                action {
                    action-type next-entry
                }
            }
            entry 30 {
                from {
                    as-path {
                        name "x"
                    }
                }
                action {
                    action-type reject
                }
            }
        }
    }
}"#;

const CLASSIC: &str = r#"configure
    filter
        ip-filter 10 name "edge" create
            entry 10 create
                match protocol tcp
                    dst-port eq 22
                exit
                action
                    drop
                exit
            exit
        exit
    exit
    router Base
        policy-options
            begin
            prefix-list "lo"
                prefix 10.0.0.0/24 longer
            exit
            policy-statement "out"
                entry 10
                    from
                        prefix-list "lo"
                    exit
                    action accept
                    exit
                exit
                default-action drop
                exit
            exit
            commit
        exit
    exit
exit all"#;

const SRLINUX: &str = r#"acl {
    acl-filter cpm type ipv4 {
        entry 10 {
            match {
                ipv4 {
                    protocol tcp
                    destination-port {
                        value 22
                    }
                }
            }
            action {
                accept {
                }
            }
        }
        entry 20 {
            action {
                drop {
                    log true
                }
            }
        }
    }
}"#;

/// Each entry as `part: conditions -> actions, verb (outcome)`.
fn rendered(nos: Nos, text: &str) -> String {
    let tree = Tree::new(nos, text, None);
    let texts = |terms: &[Term]| terms.iter().map(|term| format!("{} {} {}", term.path.join(" "), term.operator, term.value)).collect::<Vec<_>>().join(", ");
    let mut out = String::new();
    for (_, rules) in rules(&tree) {
        out += &format!("{} {}{}\n", rules.ty, rules.name, rules.alias.map(|alias| format!(" ({alias})")).unwrap_or_default());
        for entry in rules.entries.iter().chain([&rules.default_action]) {
            out += &format!("  {}: [{}] -> [{}] {} ({})\n", entry.part, texts(&entry.conditions), texts(&entry.actions), entry.verb.as_deref().unwrap_or("-"), json!(entry.outcome).as_str().unwrap());
        }
    }
    out
}

#[test]
fn policies_are_rules_in_every_format() {
    assert_eq!(
        rendered(Nos::Sros, MD),
        "ip-filter cpm
  entry 10: [protocol = tcp, dst-port < 1024, src-ip ip-prefix-list = mgmt] -> [] accept (accept)
  entry 20: [protocol = icmp] -> [] drop (reject)
  default-action: [] -> [] accept (accept)
policy-statement export
  entry 10: [prefix-list = loopbacks, protocol = direct] -> [local-preference = 200, community add = cust] accept (accept)
  entry 20: [community = cust] -> [] next-entry (next)
  entry 30: [as-path = x] -> [] reject (reject)
  default-action: [] -> [] - (none)
"
    );
    assert_eq!(
        rendered(Nos::Sros, CLASSIC),
        "ip-filter 10 (edge)
  entry 10: [protocol = tcp, dst-port = 22] -> [] drop (reject)
  default-action: [] -> [] drop (reject)
policy-statement out
  entry 10: [prefix-list = lo] -> [] accept (accept)
  default-action: [] -> [] drop (reject)
"
    );
    assert_eq!(
        rendered(Nos::Srlinux, SRLINUX),
        "acl-filter cpm type ipv4
  entry 10: [protocol = tcp, destination-port = 22] -> [] accept (accept)
  entry 20: [] -> [log = true] drop (reject)
  default-action: [] -> [] - (none)
"
    );
}

/// Numbers order an `entry`. What is `ordered-by user` stays as it is written.
#[test]
fn entries_are_in_the_order_that_they_are_tried_in() {
    let parts = |nos: Nos, text: &str| {
        let tree = Tree::new(nos, text, None);
        rules(&tree)[0].1.entries.iter().map(|entry| entry.part.clone()).collect::<Vec<_>>()
    };
    let sros = |kw: &str| format!("configure {{\npolicy-options {{\npolicy-statement \"p\" {{\n{kw} 20 {{\n}}\n{kw} 10 {{\n}}\n}}\n}}\n}}\n");
    assert_eq!(parts(Nos::Sros, &sros("entry")), ["entry 10", "entry 20"]);
    assert_eq!(parts(Nos::Sros, &sros("named-entry")), ["named-entry 20", "named-entry 10"]);
    let srlinux = "routing-policy {\npolicy p {\nstatement 20 {\n}\nstatement 10 {\n}\n}\n}\n";
    assert_eq!(parts(Nos::Srlinux, srlinux), ["statement 20", "statement 10"]);
}

/// The ends of a range are one condition, and so are an operator and its value.
#[test]
fn ports_are_one_condition() {
    let sros = "configure {\nfilter {\nip-filter \"f\" {\nentry 10 {\nmatch {\ndst-port {\nrange {\nstart 1\nend 5\n}\n}\n}\n}\n}\n}\n}\n";
    assert!(rendered(Nos::Sros, sros).contains("[dst-port = 1..5]"), "{}", rendered(Nos::Sros, sros));
    let srlinux = "acl {\nacl-filter f type ipv4 {\nentry 10 {\nmatch {\ntransport {\nsource-port {\nrange {\nstart 1\nend 5\n}\n}\ndestination-port {\noperator ge\nvalue 1024\n}\n}\n}\n}\n}\n}\n";
    assert!(rendered(Nos::Srlinux, srlinux).contains("[transport source-port = 1..5, transport destination-port >= 1024]"), "{}", rendered(Nos::Srlinux, srlinux));
}

#[test]
fn a_condition_has_all_the_lists_that_it_names() {
    let text = "configure {\npolicy-options {\nprefix-list \"a b\" {\n}\nprefix-list \"c\" {\n}\npolicy-statement \"p\" {\nentry 10 {\nfrom {\nprefix-list [\"a b\" \"c\" \"none\"]\n}\n}\nentry 20 {\nfrom {\nprefix-list [\"none\"]\n}\n}\n}\n}\n}\n";
    let tree = Tree::new(Nos::Sros, text, None);
    let entries = &rules(&tree)[0].1.entries;
    let keys = |entry: usize| entries[entry].conditions[0].targets.iter().map(|to| to.key.as_str()).collect::<Vec<_>>();
    assert_eq!(keys(0), ["prefix-list a b", "prefix-list c", "prefix-list none"]);
    assert!(keys(1).is_empty());
}

#[test]
fn an_address_has_its_mask() {
    let sros = "configure {\nfilter {\nip-filter \"f\" {\nentry 10 {\nmatch {\nsrc-ip {\naddress 10.0.0.0\nmask 255.255.255.0\n}\n}\naction {\nignore-match\n}\n}\n}\n}\n}\n";
    assert!(rendered(Nos::Sros, sros).contains("entry 10: [src-ip address = 10.0.0.0 mask 255.255.255.0] -> [] ignore-match (next)"), "{}", rendered(Nos::Sros, sros));
}
