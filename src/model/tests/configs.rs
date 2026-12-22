//! The configs of the tests of the model. Those in several formats are as SR OS 26.7 prints them with
//! `admin display-config`, `admin show configuration` and `info flat`.

pub const HARDWARE_CLASSIC: &str = r#"configure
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

pub const HARDWARE_BRACE: &str = r#"configure {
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

pub const HARDWARE_FLAT: &str = r#"/configure card 1 card-type iom-1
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

pub const SERVICES_CLASSIC: &str = r#"configure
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

pub const SERVICES_BRACE: &str = r#"configure {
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

pub const SERVICES_FLAT: &str = r#"    configure mirror mirror-dest "m" admin-state enable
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

pub const SUBSCRIBERS_MD: &str = r#"configure {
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

pub const SUBSCRIBERS_CLASSIC: &str = r#"configure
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

pub const CLASSIC: &str = r#"configure
    system
        name "PE 1"
        security
            user "admin"
                access console netconf
            exit
        exit
    exit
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
        no shutdown
    exit
    port 1/1/c2/1
        shutdown
    exit
    lag 1
        port 1/1/c1/1
        no shutdown
    exit
    router Base
        policy-options
            policy-statement "out"
                entry 10
                    action accept
                    exit
                exit
            exit
        exit
        interface "system"
            address 10.0.0.1/32
        exit
        isis 0
            interface "system"
            exit
            export "out"
        exit
    exit
    service
        sdp 10 mpls create
            far-end 10.0.0.2
            no shutdown
        exit
        vpls 20 name "bridge" customer 1 create
            sap 1/1/c2/1:20 create
            exit
            spoke-sdp 10:20 create
            exit
            spoke-sdp 11:20 create
            exit
            no shutdown
        exit
        vprn 100 name "red" customer 1 create
            interface "to-ce" create
                sap lag-1:100 create
                exit
            exit
            interface "irb" create
                vpls "bridge"
                exit
            exit
            no shutdown
        exit
    exit
exit all"#;

pub const SRLINUX: &str = r#"interface ethernet-1/1 {
    subinterface 0 {
    }
}
routing-policy {
    prefix-set loopbacks {
        prefix 10.0.0.0/24 mask-length-range 24..32 {
        }
    }
    policy out {
        statement 10 {
            match {
                prefix {
                    prefix-set loopbacks
                }
            }
            action {
                policy-result accept
            }
        }
    }
}
acl {
    acl-filter edge type ipv4 {
        entry 10 {
            action {
                drop {
                }
            }
        }
    }
}"#;
