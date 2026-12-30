//! Other firewalls on the same computer.
//!
//! In the kernel, an "accept" only ends one chain; a "drop" anywhere is final. So Docker or
//! ufw, which drop every forwarded packet they do not know, stop ours whatever our own
//! rules say. The way out is a rule in *their* chain. We name it and do not add it: their
//! rules are theirs, and are rewritten whenever they restart.

use std::{collections::BTreeSet, fmt};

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
    chain: String,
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
            let rules: Vec<_> = items
                .iter()
                .filter_map(|item| item.rule.as_ref())
                .filter(|rule| (&rule.family, &rule.table) == (&blocker.family, &blocker.table))
                .collect();
            let passed = chains_from(&blocker.chain, &rules);
            let accepts = |direction| {
                rules
                    .iter()
                    .filter(|rule| passed.contains(rule.chain.as_str()))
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

/// The chain `start` and all chains that a packet can get to from there. Other chains of the
/// table are for other packets, such as those for this computer itself.
fn chains_from<'a>(start: &'a str, rules: &[&'a Rule]) -> BTreeSet<&'a str> {
    let mut found = BTreeSet::from([start]);
    let mut open = vec![start];
    while let Some(chain) = open.pop() {
        for rule in rules.iter().filter(|rule| rule.chain == chain) {
            let mut targets = Vec::new();
            rule.expr.iter().for_each(|e| jumps(e, &mut targets));
            open.extend(targets.into_iter().filter(|&target| found.insert(target)));
        }
    }
    found
}

/// Every `jump` and `goto` in an expression, also those inside a map.
fn jumps<'a>(expression: &'a Value, targets: &mut Vec<&'a str>) {
    match expression {
        Value::Object(parts) => {
            for (name, value) in parts {
                match value["target"].as_str() {
                    Some(target) if name == "jump" || name == "goto" => targets.push(target),
                    _ => jumps(value, targets),
                }
            }
        }
        Value::Array(parts) => parts.iter().for_each(|part| jumps(part, targets)),
        _ => {}
    }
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
                let cards: BTreeSet<_> = lans.iter().map(|lan| &lan.card).collect();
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
    const DOCKER: &str =
        r#"{"chain": {"family": "ip", "table": "filter", "name": "DOCKER-USER", "handle": 2}}"#;

    fn rule(chain: &str, expressions: &str) -> String {
        format!(
            r#"{{"rule": {{"family": "ip", "table": "filter", "chain": "{chain}", "handle": 107, "expr": [{expressions}]}}}}"#
        )
    }

    fn jump(from: &str, to: &str) -> String {
        let counter = r#"{"counter": {"packets": 0, "bytes": 0}}"#;
        rule(
            from,
            &format!(r#"{counter}, {{"jump": {{"target": "{to}"}}}}"#),
        )
    }

    /// `verdict` for packets that come in from or go out to `card`.
    fn about(chain: &str, direction: &str, card: &str, verdict: &str) -> String {
        rule(
            chain,
            &format!(
                r#"{{"match": {{"op": "==", "left": {{"meta": {{"key": "{direction}"}}}}, "right": {card}}}}}, {{"xt": {{"type": "match", "name": "conntrack"}}}}, {{"{verdict}": null}}"#
            ),
        )
    }

    fn accepts_from(chain: &str) -> String {
        about(chain, "iifname", r#""meshnet0""#, "accept")
    }

    fn accepts_to(chain: &str) -> String {
        about(chain, "oifname", r#""meshnet0""#, "accept")
    }

    #[test]
    fn ufw_is_recognised_until_its_rule_is_there() {
        let to_before = jump("FORWARD", "ufw-before-forward");
        let to_user = jump("ufw-before-forward", "ufw-user-forward");
        let ufw = [FORWARD, UFW, &to_before, &to_user];
        let and = |more: &str| blockers(&[&ufw[..], &[more]].concat());
        let found = blockers(&ufw);
        assert_eq!(found[0].to_string(), "ufw (table ip filter, chain FORWARD)");
        assert_eq!(
            fix(&found[0]),
            ["ufw route allow in on meshnet0 out on eth0"]
        );
        assert_eq!(and(&accepts_from("ufw-user-forward")), []);
        // "ufw allow in on meshnet0 to any port 22" is about this computer itself.
        assert_eq!(and(&accepts_from("ufw-user-input")), found);
        // Both in one table, as on many servers. ufw keeps its rules, so its way is better.
        assert_eq!(and(DOCKER)[0].owner, Owner::Ufw);
    }

    #[test]
    fn docker_needs_a_rule_for_each_direction() {
        let to_user = jump("FORWARD", "DOCKER-USER");
        let and = |more: &[&str]| blockers(&[&[FORWARD, DOCKER, &to_user], more].concat());
        let found = and(&[]);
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
        let (requests, answers) = (accepts_from("DOCKER-USER"), accepts_to("DOCKER-USER"));
        assert_eq!(and(&[&requests]), found);
        assert_eq!(and(&[&answers]), found);
        assert_eq!(and(&[&requests, &answers]), []);
    }

    #[test]
    fn any_other_firewall_is_named_by_its_table() {
        let there = |item: &str| {
            item.replace(
                r#""family": "ip", "table": "filter""#,
                r#""family": "inet", "table": "mine""#,
            )
        };
        let own = there(FORWARD);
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
        let both = |chain: &str, cards: &str, verdict: &str| {
            ["iifname", "oifname"].map(|direction| there(&about(chain, direction, cards, verdict)))
        };
        let with = |rules: &[String]| {
            let rules = rules.iter().map(String::as_str);
            blockers(&[own.as_str()].into_iter().chain(rules).collect::<Vec<_>>())
        };
        let ours = r#""meshnet0""#;
        assert_eq!(with(&both("FORWARD", ours, "accept")), []);
        let among_others = r#"{"set": ["eth7", "meshnet0"]}"#;
        assert_eq!(with(&both("FORWARD", among_others, "accept")), []);
        assert_eq!(with(&both("FORWARD", ours, "drop")), found);
        assert_eq!(with(&both("FORWARD", r#""meshnet01""#, "accept")), found);
        let other_table = [accepts_from("FORWARD"), accepts_to("FORWARD")];
        assert_eq!(with(&other_table), found);
        assert_eq!(with(&both("INPUT", ours, "accept")), found);

        // A chain counts from the moment when something leads to it, here through a map. Two
        // chains that lead to each other are not followed for ever.
        let map = r#"{"vmap": {"key": {"meta": {"key": "l4proto"}}, "data": {"set": [["tcp", {"goto": {"target": "INPUT"}}]]}}}"#;
        let mut rules = both("INPUT", ours, "accept").to_vec();
        rules.push(there(&jump("INPUT", "FORWARD")));
        assert_eq!(with(&rules), found);
        rules.push(there(&rule("FORWARD", map)));
        assert_eq!(with(&rules), []);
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
