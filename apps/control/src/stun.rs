//! The STUN server by name. Devices always get an address, as installed agents expect, so we
//! look the name up for them, and again from time to time.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs},
    thread,
    time::{Duration, SystemTime},
};

use meshnet_control_domain::join::is_host_and_port;
use tokio::{sync::oneshot, time::sleep};

use crate::{
    folder::check_prefix,
    server::{COMPLAINTS, Network, Shared},
};

/// How often to look. If the server moves, devices without a path to each other need at most
/// this long to hear of it.
pub const LOOK_EVERY: Duration = Duration::from_secs(5 * 60);

/// `stun.example.org:3478`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunName(String);

impl StunName {
    /// `None` if this is an address, or nothing that can be looked up.
    pub fn new(text: &str) -> Option<Self> {
        let is_name = text.parse::<SocketAddr>().is_err() && is_host_and_port(text);
        is_name.then(|| Self(text.to_owned()))
    }

    fn port(&self) -> u16 {
        let port = self.0.rsplit_once(':').map(|(_, port)| port.parse());
        port.and_then(Result::ok).expect("`new` made sure")
    }

    /// The address in use before anybody has looked: the last one, also from before a restart.
    pub fn before_looking(&self, last: Option<SocketAddr>) -> Option<SocketAddr> {
        match last?.ip() {
            IpAddr::V4(ip) if is_public(ip) => Some((ip, self.port()).into()),
            _ => None,
        }
    }

    /// On a thread of its own, which nobody waits for. A name server that does not answer keeps
    /// it for a long time, and the server must be able to start and to stop meanwhile.
    async fn look_up(&self) -> io::Result<Vec<IpAddr>> {
        let (tell, answer) = oneshot::channel();
        let name = self.0.clone();
        thread::Builder::new().spawn(move || {
            let found = name.to_socket_addrs();
            let _ = tell.send(found.map(|all| all.map(|address| address.ip()).collect()));
        })?;
        answer.await.map_err(io::Error::other)?
    }
}

/// Looks the name up now and every five minutes, and tells the devices of each space if the
/// address is another one. Never ends.
pub async fn keep(server: Shared, name: StunName) {
    let mut complaint = None;
    loop {
        let found = name.look_up().await;
        let public: Vec<_> = found.iter().flatten().filter_map(as_public).collect();
        let problem = match &found {
            _ if !public.is_empty() => use_in_all(&server, &public, name.port()).await.err(),
            Ok(others) => Some(format!("only {others:?}, and no public IPv4 address")),
            Err(error) => Some(error.to_string()),
        };
        if let Some(problem) = problem.as_ref().filter(|_| problem != complaint) {
            COMPLAINTS.say(format!(
                "the STUN server {}: {problem}. Devices keep the address that they have, if any",
                name.0
            ));
        }
        complaint = problem;
        sleep(LOOK_EVERY).await;
    }
}

async fn use_in_all(server: &Shared, public: &[Ipv4Addr], port: u16) -> Result<(), String> {
    let mut result = Ok(());
    for network in server.networks() {
        // A space that is deleted at this moment needs none.
        if let Err(problem) = use_in(&network, public.to_vec(), port).await {
            result = Err(format!("not used in {}: {problem}", network.name));
        }
    }
    result
}

async fn use_in(
    network: &std::sync::Arc<Network>,
    public: Vec<Ipv4Addr>,
    port: u16,
) -> Result<(), String> {
    let work = move |store: &mut meshnet_storage::Store| {
        let now = SystemTime::now();
        let overview = store.overview(now)?;
        let mut settings = overview.settings;
        settings.stun_server = choose(settings.stun_server, &public, port);
        // The same question that an address in control.toml has to answer.
        if let Err(problem) = check_prefix(overview.prefix, &settings) {
            return Ok(Err(problem));
        }
        store.apply_settings(&settings, now).map(|_| Ok(()))
    };
    match network.store(work).await {
        Ok(result) => result,
        Err(failure) if failure.is_gone() => Ok(()),
        Err(_) => Err("the database has a problem".into()),
    }
}

/// A name can have several addresses, in another order each time. Changing between them would
/// make every device begin anew, so the one in use stays as long as it is among them.
fn choose(in_use: Option<SocketAddr>, answers: &[Ipv4Addr], port: u16) -> Option<SocketAddr> {
    let same = answers
        .iter()
        .find(|answer| in_use.is_some_and(|address| address.ip() == **answer));
    let ip = same.or(answers.first())?;
    Some((*ip, port).into())
}

fn as_public(ip: &IpAddr) -> Option<Ipv4Addr> {
    match ip {
        IpAddr::V4(ip) if is_public(*ip) => Some(*ip),
        _ => None,
    }
}

/// Whether a device anywhere on the internet can mean the same computer by it. Many systems call
/// their own name 127.0.1.1, and a name server at home may answer with an address at home.
fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let reserved = a == 0
        || a >= 224
        || (a, b & 0xc0) == (100, 64) // behind a provider's own router
        || (a, b, c) == (192, 0, 0)
        || (a, b & 0xfe) == (198, 18);
    !(reserved || ip.is_private() || ip.is_loopback() || ip.is_link_local())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT: u16 = 3478;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn the_address_in_use_stays_while_it_is_among_the_answers() {
        let [a, b, c] = ["192.0.2.1", "192.0.2.2", "192.0.2.3"].map(ip);
        let address = |ip: Ipv4Addr| Some(SocketAddr::from((ip, PORT)));
        assert_eq!(choose(None, &[a, b], PORT), address(a));
        assert_eq!(choose(address(a), &[b, a], PORT), address(a));
        assert_eq!(choose(address(a), &[b, c], PORT), address(b));
        // The port is what control.toml says now.
        assert_eq!(choose(Some((a, 1).into()), &[b, a], PORT), address(a));
    }

    #[test]
    fn only_public_addresses_count() {
        for not in [
            "127.0.1.1",
            "10.1.2.3",
            "172.31.0.1",
            "192.168.1.5",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "192.0.0.8",
            "198.19.0.1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!is_public(ip(not)), "{not}");
        }
        for public in [
            "1.1.1.1",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.2.1",
            "223.255.255.1",
        ] {
            assert!(is_public(ip(public)), "{public}");
        }
        assert_eq!(as_public(&"2001:db8::1".parse().unwrap()), None);
    }

    #[test]
    fn a_name_is_told_from_an_address() {
        let name = StunName::new("relay.example.org:23478").unwrap();
        assert_eq!(name.port(), 23478);
        for other in [
            "203.0.113.1:3478",
            "[::1]:3478",
            "relay.example.org",
            "relay:0",
            ":1",
            "a b:1",
        ] {
            assert_eq!(StunName::new(other), None, "{other}");
        }
        // After a restart, and after control.toml named another port or an address at home.
        let last = |text: &str| Some(text.parse().unwrap());
        assert_eq!(
            name.before_looking(last("192.0.2.1:1")),
            last("192.0.2.1:23478")
        );
        assert_eq!(name.before_looking(last("192.168.1.5:23478")), None);
        assert_eq!(name.before_looking(None), None);
    }

    /// The server moves, and all spaces hear of it. If nothing has changed, no device is asked to
    /// begin anew.
    #[tokio::test]
    async fn every_space_hears_of_a_new_address_once() {
        let entrance = crate::folder::Entrance {
            address: "mesh.example.org:443".into(),
            tls: meshnet_control_domain::ClientTls::PublicCa,
        };
        let (path, server) = crate::server::tests::server("stun", entrance);
        let prefix = "10.78.0.0/24".parse().unwrap();
        let access = meshnet_storage::Access::default();
        let added = server
            .add(
                "lab".parse().unwrap(),
                prefix,
                access,
                &crate::caller::Caller::holder_of_token([0; 32]),
            )
            .await;
        drop(added.unwrap());
        let mut before = 0;
        for (answers, expected, is_new) in [
            (["192.0.2.1", "192.0.2.2"], "192.0.2.1:3478", true),
            (["192.0.2.2", "192.0.2.1"], "192.0.2.1:3478", false),
            (["192.0.2.2", "192.0.2.3"], "192.0.2.2:3478", true),
        ] {
            use_in_all(&server, &answers.map(ip), PORT).await.unwrap();
            let mut versions = 0;
            for network in server.networks() {
                let look = |store: &mut meshnet_storage::Store| store.overview(SystemTime::now());
                let overview = network.store(look).await.unwrap();
                assert_eq!(
                    overview.settings.stun_server,
                    Some(expected.parse().unwrap())
                );
                versions += overview.position.version;
            }
            assert_eq!(versions - before != 0, is_new, "{answers:?}");
            before = versions;
        }
        drop(server);
        crate::server::tests::remove(&path).await;
    }

    #[tokio::test]
    async fn what_this_computer_calls_itself_is_found_and_not_used() {
        let found = StunName::new("localhost:3478").unwrap().look_up().await;
        let found = found.unwrap();
        assert!(!found.is_empty());
        assert_eq!(found.iter().filter_map(as_public).count(), 0);
    }
}
