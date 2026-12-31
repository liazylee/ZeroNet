//! One rule in the Windows firewall, for as long as there is a card.
//!
//! Windows drops what arrives on a new network card. The rules of the space have already
//! refused what is not allowed, so everything from the virtual network to our own address there
//! may come in. Windows does not take a packet for that address on another card.

use std::time::Duration;

use meshnet_engine::Device;

use super::run;

pub(crate) const RULE: &str = "MeshNet network";
/// Of an installation from before there was a service.
pub(crate) const RULE_FROM_BEFORE: &str = "MeshNet ping";

/// For one answer of the firewall. No packet passes meanwhile, and the service does not stop.
const PATIENCE: Duration = Duration::from_secs(10);

/// Closes when it is dropped.
pub(crate) struct Door(());

impl Door {
    /// Carrying traffic outwards matters too, so without the door we go on, and say so.
    pub(crate) fn open(own: &Device, say: impl Fn(String)) -> Option<Self> {
        // One that a killed run has left behind may be for another address.
        remove(RULE);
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

fn rule_for(own: &Device) -> Vec<String> {
    [
        "advfirewall",
        "firewall",
        "add",
        "rule",
        &format!("name={RULE}"),
        "dir=in",
        "action=allow",
        "profile=any",
        "protocol=any",
        &format!("localip={}", own.address),
        &format!("remoteip={}", own.network),
    ]
    .map(String::from)
    .into()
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

    /// Anything wider would open this computer to other networks.
    #[test]
    fn the_door_is_for_the_virtual_network_and_our_address_there() {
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
        assert!(crate::windows::system_program("netsh.exe").is_file());
    }
}
