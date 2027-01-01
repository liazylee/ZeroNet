//! The document as others see it.

use meshnet_telemetry::{
    Clash, LanState, MappingProtocol, Overlap, Path, PortMapping, RelayProblem, RelayProblemKind,
    RelayState, Session, Status,
};
use serde_json::{Value, json};

/// The example in the contract. Programs in other languages are written from that page.
fn example() -> Value {
    let page = include_str!("../../../contracts/local-ipc/README.md");
    let (_, rest) = page.split_once("```json").unwrap();
    let (example, _) = rest.split_once("```").unwrap();
    serde_json::from_str(example).unwrap()
}

fn read(document: &Value) -> Result<Status, String> {
    Status::from_json(&document.to_string())
}

#[test]
fn the_contract_describes_what_the_agent_writes() {
    let status = read(&example()).unwrap();
    let written: Value = serde_json::from_str(&status.to_json()).unwrap();
    assert_eq!(written, example());
}

#[test]
fn every_value_that_the_contract_names_is_understood() {
    let mut document = example();
    document["relay"] = json!({
        "address": "x:1", "state": "not_connected", "for_seconds": 3,
        "problem": {"kind": "not_proven", "text": "why"},
    });
    document["lans"] = json!([
        {"network": "192.168.10.0/24", "gateway": "factory", "state": "open"},
        {"network": "192.168.20.0/24", "gateway": null, "state": "failed", "why": "why"},
        {"network": "192.168.1.0/25", "gateway": "a", "state": "hidden", "behind": "192.168.1.0/24"},
    ]);
    let peer = &mut document["peers"][0];
    peer["path"] = json!({"kind": "direct", "address": "10.2.0.2:41000"});
    peer["session"] = json!({"state": "missing", "for_seconds": 4});
    document["clashes"] = json!([
        {"network": "10.77.0.0/16", "interface": "eth0", "overlap": "around_ours"},
        {"network": "10.77.0.0/24", "interface": null, "overlap": "same"},
        {"network": "10.77.0.0/25", "interface": "a", "overlap": "inside_ours"},
    ]);
    let status = read(&document).unwrap();
    assert_eq!(
        status.relay.unwrap().state,
        RelayState::NotConnected {
            for_seconds: 3,
            problem: Some(RelayProblem {
                kind: RelayProblemKind::NotProven,
                text: "why".into(),
            }),
        }
    );
    let lans = status.lans.into_iter().map(|lan| lan.state);
    assert!(lans.eq([
        LanState::Open,
        LanState::Failed { why: "why".into() },
        LanState::Hidden {
            behind: "192.168.1.0/24".into(),
        },
    ]));
    let direct = Path::Direct {
        address: "10.2.0.2:41000".parse().unwrap(),
    };
    assert_eq!(status.peers[0].path, Some(direct));
    assert_eq!(status.peers[0].session, Session::Missing { for_seconds: 4 });
    let overlaps = status.clashes.unwrap().into_iter().map(|c| c.overlap);
    assert!(overlaps.eq([Overlap::AroundOurs, Overlap::Same, Overlap::InsideOurs]));

    document["relay"] = json!({"address": "x:1", "state": "unknown"});
    document["clashes"] = Value::Null;
    document["peers"][0]["path"] = Value::Null;
    document["peers"][0]["last_answer_seconds"] = Value::Null;
    let status = read(&document).unwrap();
    assert_eq!(status.relay.unwrap().state, RelayState::Unknown);
    assert_eq!(status.clashes, None::<Vec<Clash>>);
    assert!(!status.peers[0].is_answering());
}

#[test]
fn every_state_of_the_port_at_the_router_is_understood() {
    let mut document = example();
    let open = |protocol| PortMapping::Open {
        address: "203.0.113.2:41000".parse().unwrap(),
        protocol,
    };
    for (written, meant) in [
        (json!({"state": "asking"}), PortMapping::Asking),
        (
            json!({"state": "open", "address": "203.0.113.2:41000", "protocol": "pcp"}),
            open(MappingProtocol::Pcp),
        ),
        (
            json!({"state": "open", "address": "203.0.113.2:41000", "protocol": "nat_pmp"}),
            open(MappingProtocol::NatPmp),
        ),
        (
            json!({"state": "failed", "why": "why"}),
            PortMapping::Failed { why: "why".into() },
        ),
    ] {
        document["device"]["port_mapping"] = written.clone();
        assert_eq!(read(&document).unwrap().device.port_mapping, Some(meant));
        let again = read(&document).unwrap().to_json();
        let again: Value = serde_json::from_str(&again).unwrap();
        assert_eq!(again["device"]["port_mapping"], written);
    }
    // An agent from before it has no such field.
    let device = document["device"].as_object_mut().unwrap();
    device.remove("port_mapping").unwrap();
    assert_eq!(read(&document), read(&example()));
}

#[test]
fn new_fields_are_ignored_and_another_version_is_refused() {
    let mut document = example();
    document["news"] = json!(1);
    document["peers"][0]["news"] = json!({"a": []});
    assert_eq!(read(&document), read(&example()));

    document["version"] = json!(2);
    let error = read(&document).unwrap_err();
    assert!(error.contains("version 2"), "{error}");
    assert!(error.contains("from the same release"), "{error}");
}
