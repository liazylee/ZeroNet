//! The rules, as text for the program `nft`. Everything in the text comes from checked
//! types, so nothing else can get into it.

use std::{fmt, fmt::Write, net::Ipv4Addr, str::FromStr};

use meshnet_ipam::Prefix;
use thiserror::Error;

/// The name of a network card that can stand in a rule and in a file path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CardName(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a network card with the name {0:?} cannot be used")]
pub struct UnusualName(String);

impl FromStr for CardName {
    type Err = UnusualName;

    fn from_str(name: &str) -> Result<Self, UnusualName> {
        // The kernel allows more, but at the end of a name `*` would mean "anything".
        let usual = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        let fits = (1..=15).contains(&name.len()) && name.chars().all(usual);
        if fits && !name.starts_with('.') {
            Ok(Self(name.to_owned()))
        } else {
            Err(UnusualName(name.to_owned()))
        }
    }
}

impl fmt::Display for CardName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The virtual network, and the card that leads to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mesh {
    pub card: CardName,
    pub network: Prefix,
    /// This computer's own address in there.
    pub address: Ipv4Addr,
}

/// A network of real machines, and the card that leads to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lan {
    pub card: CardName,
    pub prefix: Prefix,
}

/// Creates the table if it is missing, so that deleting it never fails. `destroy table`
/// would do the same in one line, but the kernel of our lab (5.15) does not know it.
const EMPTY: &str = "table ip meshnet\ndelete table ip meshnet\n";

/// Removes everything that [`render`] made.
pub fn removal() -> &'static str {
    EMPTY
}

/// The whole table, replacing an older one in a single step.
///
/// `guarded` are cards that forward only because we switched it on. Machines there could
/// now use this computer as a router, which they could not before: into its other networks,
/// but also out by the same card, under its name and past whatever stops them there.
/// So whatever comes from there goes into the mesh as an answer, or nowhere.
///
/// The exception is a bridge. The kernel may show us what its own ports say to each other,
/// which is nothing that we have made possible. We do not tell that from routing by the same
/// card, so on a bridge that stays open. The rule must name what is allowed:
/// `iifkind != "bridge"` is never true for a real network card, as that has no kind at all.
pub fn render(mesh: &Mesh, lans: &[Lan], guarded: &[&CardName]) -> String {
    let Mesh {
        card,
        network,
        address,
    } = mesh;
    let mut accept = String::new();
    let mut hide = String::new();
    for Lan { card: lan, prefix } in lans {
        let way = format!(r#"oifname "{lan}" ip saddr {network} ip daddr {prefix} counter"#);
        let _ = writeln!(accept, r#"        iifname "{card}" {way} accept"#);
        let _ = writeln!(hide, "        {way} masquerade");
    }
    let mut guard = String::new();
    for lan in guarded {
        let _ = writeln!(
            guard,
            r#"        iifname "{lan}" meta iifkind "bridge" oifname "{lan}" counter accept
        iifname "{lan}" counter drop"#
        );
    }
    // Virtual addresses come out of the mesh card, where the engine has checked them, or from
    // this computer itself. Anybody else only claims to have one. This is decided first of
    // all, so it protects what we forward, and also the programs on this computer.
    //
    // What was sent to this computer's own virtual address can still be forwarded: Docker
    // gives it to a container. The engine has allowed exactly that address and port, and
    // Docker's own rules decide about the rest.
    //
    // The policies must be "accept": the chains see all packets of this computer, not only
    // ours. `forward` runs before the usual ones (priority 0), so that its counters also show
    // packets that another firewall drops afterwards.
    format!(
        r#"{EMPTY}table ip meshnet {{
    chain prerouting {{
        type filter hook prerouting priority raw; policy accept;
        iifname != {{ "{card}", "lo" }} ip saddr {network} counter drop
    }}
    chain forward {{
        type filter hook forward priority filter - 5; policy accept;
{accept}        iifname "{card}" ct status dnat ct original ip daddr {address} counter accept
        oifname "{card}" ct state established,related counter accept
        iifname "{card}" counter drop
        oifname "{card}" counter drop
{guard}    }}
    chain postrouting {{
        type nat hook postrouting priority srcnat; policy accept;
{hide}    }}
}}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_exactly_this() {
        let mesh = Mesh {
            card: "meshnet0".parse().unwrap(),
            network: "10.77.0.0/24".parse().unwrap(),
            address: "10.77.0.10".parse().unwrap(),
        };
        let lan = |card: &str, prefix: &str| Lan {
            card: card.parse().unwrap(),
            prefix: prefix.parse().unwrap(),
        };
        let lans = [
            lan("eth0", "192.168.10.0/24"),
            lan("eth1.7", "172.16.5.8/32"),
        ];
        let expected = r#"table ip meshnet
delete table ip meshnet
table ip meshnet {
    chain prerouting {
        type filter hook prerouting priority raw; policy accept;
        iifname != { "meshnet0", "lo" } ip saddr 10.77.0.0/24 counter drop
    }
    chain forward {
        type filter hook forward priority filter - 5; policy accept;
        iifname "meshnet0" oifname "eth0" ip saddr 10.77.0.0/24 ip daddr 192.168.10.0/24 counter accept
        iifname "meshnet0" oifname "eth1.7" ip saddr 10.77.0.0/24 ip daddr 172.16.5.8/32 counter accept
        iifname "meshnet0" ct status dnat ct original ip daddr 10.77.0.10 counter accept
        oifname "meshnet0" ct state established,related counter accept
        iifname "meshnet0" counter drop
        oifname "meshnet0" counter drop
        iifname "eth0" meta iifkind "bridge" oifname "eth0" counter accept
        iifname "eth0" counter drop
    }
    chain postrouting {
        type nat hook postrouting priority srcnat; policy accept;
        oifname "eth0" ip saddr 10.77.0.0/24 ip daddr 192.168.10.0/24 counter masquerade
        oifname "eth1.7" ip saddr 10.77.0.0/24 ip daddr 172.16.5.8/32 counter masquerade
    }
}
"#;
        assert_eq!(render(&mesh, &lans, &[&lans[0].card]), expected);
    }

    #[test]
    fn a_card_name_cannot_smuggle_anything_into_the_text() {
        for good in ["eth0", "enp0s31f6", "wlan0.100", "br-0a1b2c3d4e5f", "a"] {
            assert_eq!(good.parse::<CardName>().unwrap().to_string(), good);
        }
        for bad in [
            "",
            "eth0\" accept",
            "eth*",
            "eth0\n",
            "eth0;",
            "../eth0",
            ".",
            "..",
            "a/b",
            "sixteen-letters-",
            "ëth0",
        ] {
            assert!(bad.parse::<CardName>().is_err(), "{bad:?}");
        }
    }
}
