//! Other firewalls on the same computer.
//!
//! In the kernel, an "accept" only ends one chain; a "drop" anywhere is final. So Docker or
//! ufw, which drop every forwarded packet they do not know, stop ours whatever our own
//! rules say. The way out is a rule in *their* chain. We name it and do not add it: their
//! rules are theirs, and are rewritten whenever they restart.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

use crate::ruleset::{CardName, Lan};

/// A chain that drops our packets unless told otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub family: String,
    pub table: String,
    pub chain: String,
    pub owner: Owner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Ufw,
    Docker,
    Unknown,
}

/// What the rules of this computer say about us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Our own table is there.
    pub own_table: bool,
    pub blockers: Vec<Blocker>,
}

/// The output of `nft --json list ruleset`. Unknown parts are skipped.
#[derive(Deserialize)]
struct Listing {
    nftables: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    table: Option<Table>,
    chain: Option<Chain>,
    rule: Option<Rule>,
}

#[derive(Deserialize)]
struct Table {
    family: String,
    name: String,
}

#[derive(Deserialize)]
struct Chain {
    family: String,
    table: String,
    name: String,
    hook: Option<String>,
    policy: Option<String>,
}

#[derive(Deserialize)]
struct Rule {
    family: String,
    table: String,
    expr: Vec<Value>,
}

pub(crate) fn read(listing: &str, mesh: &CardName) -> Result<Seen, serde_json::Error> {
    let items = serde_json::from_str::<Listing>(listing)?.nftables;
    let own_table = items
        .iter()
        .filter_map(|item| item.table.as_ref())
        .any(|table| (table.family.as_str(), table.name.as_str()) == ("ip", "meshnet"));
    let chains = || items.iter().filter_map(|item| item.chain.as_ref());
    let blockers = chains()
        .filter(|chain| {
            ["ip", "inet"].contains(&chain.family.as_str())
                && chain.hook.as_deref() == Some("forward")
                && chain.policy.as_deref() == Some("drop")
        })
        .map(|chain| {
            let in_table = |starts: &str| {
                chains().any(|other| {
                    (&other.family, &other.table) == (&chain.family, &chain.table)
                        && other.name.starts_with(starts)
                })
            };
            Blocker {
                family: chain.family.clone(),
                table: chain.table.clone(),
                chain: chain.name.clone(),
                owner: if in_table("ufw-user-forward") {
                    Owner::Ufw
                } else if in_table("DOCKER-USER") {
                    Owner::Docker
                } else {
                    Owner::Unknown
                },
            }
        })
        .filter(|blocker| {
            let accepts = |direction| {
                items
                    .iter()
                    .filter_map(|item| item.rule.as_ref())
                    .filter(|rule| (&rule.family, &rule.table) == (&blocker.family, &blocker.table))
                    .any(|rule| accepts(&rule.expr, direction, mesh))
            };
            // ufw lets answers through by itself.
            let settled = accepts("iifname") && (blocker.owner == Owner::Ufw || accepts("oifname"));
            !settled
        })
        .collect();
    Ok(Seen {
        own_table,
        blockers,
    })
}

/// Whether a rule accepts packets that come in from (`iifname`) or go out to (`oifname`)
/// the mesh. Somebody followed our advice then, or knew it already.
fn accepts(expressions: &[Value], direction: &str, mesh: &CardName) -> bool {
    let is_accept = |e: &Value| e.get("accept").is_some();
    let is_ours = |e: &Value| {
        let test = &e["match"];
        // One name, or a set of names.
        let names = test["right"].to_string();
        test["left"]["meta"]["key"] == direction && names.contains(&format!("\"{mesh}\""))
    };
    expressions.iter().any(is_accept) && expressions.iter().any(is_ours)
}

impl Blocker {
    /// The commands that let our packets through, for a person to read and run as root.
    pub fn fix(&self, mesh: &CardName, lans: &[Lan]) -> Vec<String> {
        let Self {
            family,
            table,
            chain,
            ..
        } = self;
        match self.owner {
            Owner::Ufw => {
                let mut cards: Vec<_> = lans.iter().map(|lan| &lan.card).collect();
                cards.dedup();
                let allow = |card| format!("ufw route allow in on {mesh} out on {card}");
                cards.into_iter().map(allow).collect()
            }
            Owner::Docker => vec![
                format!("iptables -I DOCKER-USER -i {mesh} -j ACCEPT"),
                format!(
                    "iptables -I DOCKER-USER -o {mesh} -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
                ),
            ],
            Owner::Unknown => vec![
                format!("nft insert rule {family} {table} {chain} iifname {mesh} accept"),
                format!(
                    "nft insert rule {family} {table} {chain} oifname {mesh} ct state established,related accept"
                ),
            ],
        }
    }
}

impl fmt::Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let owner = match self.owner {
            Owner::Ufw => "ufw",
            Owner::Docker => "Docker",
            Owner::Unknown => "another firewall",
        };
        let Self {
            family,
            table,
            chain,
            ..
        } = self;
        write!(f, "{owner} (table {family} {table}, chain {chain})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shortened from what nft 1.0.9 printed. Rules of ufw and iptables look the same here.
    fn listing(items: &[&str]) -> String {
        let start = r#"{"metainfo": {"version": "1.0.9", "json_schema_version": 1}}"#;
        let all: Vec<_> = [start].into_iter().chain(items.iter().copied()).collect();
        format!(r#"{{"nftables": [{}]}}"#, all.join(", "))
    }

    fn blockers(items: &[&str]) -> Vec<Blocker> {
        let seen = read(&listing(items), &"meshnet0".parse().unwrap()).unwrap();
        seen.blockers
    }

    fn fix(blocker: &Blocker) -> Vec<String> {
        let lan = |card: &str, prefix: &str| Lan {
            card: card.parse().unwrap(),
            prefix: prefix.parse().unwrap(),
        };
        let lans = [
            lan("eth0", "192.168.10.0/25"),
            lan("eth0", "192.168.10.128/25"),
        ];
        blocker.fix(&"meshnet0".parse().unwrap(), &lans)
    }

    const FORWARD: &str = r#"{"chain": {"family": "ip", "table": "filter", "name": "FORWARD", "handle": 1, "type": "filter", "hook": "forward", "prio": 0, "policy": "drop"}}"#;
    const UFW: &str = r#"{"chain": {"family": "ip", "table": "filter", "name": "ufw-user-forward", "handle": 84}}"#;
    const UFW_ALLOWS: &str = r#"{"rule": {"family": "ip", "table": "filter", "chain": "ufw-user-forward", "handle": 107, "expr": [{"match": {"op": "==", "left": {"meta": {"key": "iifname"}}, "right": "meshnet0"}}, {"match": {"op": "==", "left": {"meta": {"key": "oifname"}}, "right": "eth0"}}, {"counter": {"packets": 0, "bytes": 0}}, {"accept": null}]}}"#;
    const DOCKER: &str =
        r#"{"chain": {"family": "ip", "table": "filter", "name": "DOCKER-USER", "handle": 2}}"#;
    const DOCKER_ANSWERS: &str = r#"{"rule": {"family": "ip", "table": "filter", "chain": "DOCKER-USER", "handle": 5, "expr": [{"match": {"op": "==", "left": {"meta": {"key": "oifname"}}, "right": "meshnet0"}}, {"xt": {"type": "match", "name": "conntrack"}}, {"counter": {"packets": 0, "bytes": 0}}, {"accept": null}]}}"#;
    const DOCKER_REQUESTS: &str = r#"{"rule": {"family": "ip", "table": "filter", "chain": "DOCKER-USER", "handle": 4, "expr": [{"match": {"op": "==", "left": {"meta": {"key": "iifname"}}, "right": "meshnet0"}}, {"counter": {"packets": 0, "bytes": 0}}, {"accept": null}]}}"#;

    #[test]
    fn ufw_is_recognised_until_its_rule_is_there() {
        let found = blockers(&[FORWARD, UFW]);
        assert_eq!(found[0].to_string(), "ufw (table ip filter, chain FORWARD)");
        assert_eq!(
            fix(&found[0]),
            ["ufw route allow in on meshnet0 out on eth0"]
        );
        assert_eq!(blockers(&[FORWARD, UFW, UFW_ALLOWS]), []);
        // Both in one table, as on many servers. ufw keeps its rules, so its way is better.
        assert_eq!(blockers(&[FORWARD, DOCKER, UFW])[0].owner, Owner::Ufw);
    }

    #[test]
    fn docker_needs_a_rule_for_each_direction() {
        let found = blockers(&[FORWARD, DOCKER]);
        assert_eq!(
            found[0].to_string(),
            "Docker (table ip filter, chain FORWARD)"
        );
        assert_eq!(
            fix(&found[0]),
            [
                "iptables -I DOCKER-USER -i meshnet0 -j ACCEPT",
                "iptables -I DOCKER-USER -o meshnet0 -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
            ]
        );
        assert_eq!(blockers(&[FORWARD, DOCKER, DOCKER_REQUESTS]), found);
        assert_eq!(blockers(&[FORWARD, DOCKER, DOCKER_ANSWERS]), found);
        let both = [FORWARD, DOCKER, DOCKER_REQUESTS, DOCKER_ANSWERS];
        assert_eq!(blockers(&both), []);
    }

    #[test]
    fn any_other_firewall_is_named_by_its_table() {
        let own = FORWARD
            .replace(r#""ip""#, r#""inet""#)
            .replace("filter\", \"name", "mine\", \"name");
        let found = blockers(&[&own]);
        assert_eq!(
            found[0].to_string(),
            "another firewall (table inet mine, chain FORWARD)"
        );
        assert_eq!(
            fix(&found[0]),
            [
                "nft insert rule inet mine FORWARD iifname meshnet0 accept",
                "nft insert rule inet mine FORWARD oifname meshnet0 ct state established,related accept"
            ]
        );
        // A rule in another table does not help, nor one that drops, nor one for another card.
        for useless in [
            [DOCKER_REQUESTS, DOCKER_ANSWERS].map(str::to_owned),
            [DOCKER_REQUESTS, DOCKER_ANSWERS].map(|rule| {
                let here = rule.replace(
                    r#""family": "ip", "table": "filter""#,
                    r#""family": "inet", "table": "mine""#,
                );
                here.replace("accept", "drop")
            }),
            [DOCKER_REQUESTS, DOCKER_ANSWERS].map(|rule| {
                let here = rule.replace(
                    r#""family": "ip", "table": "filter""#,
                    r#""family": "inet", "table": "mine""#,
                );
                here.replace("meshnet0", "meshnet01")
            }),
        ] {
            assert_eq!(blockers(&[&own, &useless[0], &useless[1]]), found);
        }
    }

    #[test]
    fn harmless_chains_are_left_in_peace() {
        for (from, to) in [
            (r#""policy": "drop""#, r#""policy": "accept""#),
            (r#""hook": "forward""#, r#""hook": "input""#),
            (r#""family": "ip""#, r#""family": "ip6""#),
        ] {
            assert_eq!(blockers(&[&FORWARD.replace(from, to)]), []);
        }
        assert!(read("not JSON", &"meshnet0".parse().unwrap()).is_err());
    }
}
