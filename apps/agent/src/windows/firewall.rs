//! One rule in the Windows firewall, for as long as there is a card, and a second one only
//! while the router is asked to pass on a port ([`PathDoor`]).
//!
//! Windows drops what arrives on a new network card. The rules of the space have already
//! refused what is not allowed, so everything from the virtual network to our own address there
//! may come in. Windows does not take a packet for that address on another card.

use std::{path::Path, time::Duration};

use meshnet_engine::Device;

use super::run;

pub(crate) const RULE: &str = "MeshNet network";
const RULE_FOR_PATHS: &str = "MeshNet direct paths";
/// Of an installation from before there was a service.
pub(crate) const RULE_FROM_BEFORE: &str = "MeshNet ping";

/// For one answer of the firewall. No packet passes meanwhile, and the service does not stop.
const PATIENCE: Duration = Duration::from_secs(10);

/// Closes when it is dropped.
pub(crate) struct Door(());

impl Door {
    /// Carrying traffic outwards matters too, so without the door we go on, and say so.
    pub(crate) fn open(own: &Device, say: impl Fn(String)) -> Option<Self> {
        // One that a killed run has left behind may be for another address, or not wanted.
        remove_all();
        match run("netsh.exe", &rule_for(own), PATIENCE) {
            Ok(()) => Some(Self(())),
            Err(why) => {
                say(format!(
                    "the Windows firewall may keep others out of this computer: {why}"
                ));
                None
            }
        }
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        remove(RULE);
    }
}

/// Windows also drops what comes from an address that nothing was sent to. That is where a peer
/// comes from that reaches us through the port of the router, if its own router uses another
/// port towards everybody. So this program may receive UDP then. It answers only who proves to be
/// a peer.
pub(crate) struct PathDoor(());

impl PathDoor {
    /// An error says why it stays shut.
    pub(crate) fn open() -> Result<Self, String> {
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        run("netsh.exe", &rule_for_paths(&program), PATIENCE)?;
        Ok(Self(()))
    }
}

impl Drop for PathDoor {
    fn drop(&mut self) {
        remove(RULE_FOR_PATHS);
    }
}

fn rule_for(own: &Device) -> Vec<String> {
    let to = format!("localip={}", own.address);
    let from = format!("remoteip={}", own.network);
    new_rule(RULE, ["protocol=any", &to, &from])
}

fn rule_for_paths(program: &Path) -> Vec<String> {
    let program = format!("program={}", program.display());
    new_rule(RULE_FOR_PATHS, ["protocol=udp", &program])
}

fn new_rule<const N: usize>(name: &str, limits: [&str; N]) -> Vec<String> {
    let name = format!("name={name}");
    let rule = [
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &name,
        "dir=in",
        "action=allow",
        "profile=any",
    ];
    rule.into_iter().chain(limits).map(String::from).collect()
}

pub(crate) fn remove_all() {
    remove(RULE);
    remove(RULE_FOR_PATHS);
}

/// It is no mistake if there is none.
pub(crate) fn remove(rule: &str) {
    let name = format!("name={rule}");
    let _ = run(
        "netsh.exe",
        &["advfirewall", "firewall", "delete", "rule", &name],
        PATIENCE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Anything wider would open this computer to other networks, or other programs to this one.
    #[test]
    fn the_doors_are_for_the_virtual_network_and_for_this_program() {
        let config = "[device]\nname = \"desk\"\nid = 1\naddress = \"10.77.0.2\"\n\
                      network = \"10.77.0.0/24\"\ntunnel_key_file = \"t\"\npath_key_file = \"p\"\n";
        let config: meshnet_engine::Config = config.parse().unwrap();
        let rule = rule_for(config.device()).join(" ");
        assert!(
            rule.ends_with(
                "name=MeshNet network dir=in action=allow profile=any protocol=any \
                 localip=10.77.0.2 remoteip=10.77.0.0/24"
            ),
            "{rule}"
        );
        let program = Path::new(r"C:\Program Files\MeshNet\meshnet-agent.exe");
        let rule = rule_for_paths(program).join(" ");
        assert!(
            rule.ends_with(
                r"name=MeshNet direct paths dir=in action=allow profile=any protocol=udp program=C:\Program Files\MeshNet\meshnet-agent.exe"
            ),
            "{rule}"
        );
        assert!(crate::windows::system_program("netsh.exe").is_file());
    }
}
