//! The one line that a device needs before its first contact.

use std::{fmt, net::SocketAddr, str::FromStr};

use meshnet_connectivity::{ClientTls, PeerId};
use thiserror::Error;

/// Where the control server is, and how to recognise it:
///
/// - `https://host:port#<server key>,sha256:<fingerprint>`: exactly this certificate. There
///   can be several, each after a comma.
/// - `https://host:port#<server key>`: a public authority must confirm the certificate.
/// - `http://host:port#<server key>`: no encryption.
///
/// Somebody will copy it by hand and lose the end. What is left then asks for a public
/// authority, which never confirms a certificate that the server made itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    /// `host:port`
    pub address: String,
    /// Signs the snapshots. TLS alone does not make a snapshot genuine.
    pub server: PeerId,
    pub tls: ClientTls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error(
    "this is not a whole join line. It looks like https://host:port#<server key>,sha256:<fingerprint>, \
     and the control server prints it when it starts"
)]
pub struct InvalidJoin;

impl Join {
    /// The part of the address that a certificate is about.
    pub fn host(&self) -> &str {
        let (host, _) = self.address.rsplit_once(':').unwrap_or_default();
        host.trim_matches(['[', ']']) // as in [2001:db8::1]:8070
    }
}

impl fmt::Display for Join {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (scheme, pins) = match &self.tls {
            ClientTls::None => ("http", &[][..]),
            ClientTls::PublicCa => ("https", &[][..]),
            ClientTls::Pinned(pins) => ("https", &pins[..]),
        };
        write!(f, "{scheme}://{}#{}", self.address, self.server)?;
        pins.iter().try_for_each(|pin| write!(f, ",{pin}"))
    }
}

impl FromStr for Join {
    type Err = InvalidJoin;

    fn from_str(text: &str) -> Result<Self, InvalidJoin> {
        let (place, proofs) = text.trim().split_once('#').ok_or(InvalidJoin)?;
        let (scheme, address) = place.split_once("://").ok_or(InvalidJoin)?;
        let mut proofs = proofs.split(',');
        let server = proofs.next().and_then(|key| key.parse().ok());
        let pins = proofs
            .map(|pin| pin.parse().map_err(|_| InvalidJoin))
            .collect::<Result<Vec<_>, _>>()?;
        let tls = match (scheme, pins.is_empty()) {
            ("http", true) => ClientTls::None,
            ("https", true) => ClientTls::PublicCa,
            ("https", false) => ClientTls::Pinned(pins),
            _ => return Err(InvalidJoin),
        };
        if !is_host_and_port(address) {
            return Err(InvalidJoin);
        }
        Ok(Self {
            address: address.to_owned(),
            server: server.ok_or(InvalidJoin)?,
            tls,
        })
    }
}

fn is_host_and_port(text: &str) -> bool {
    if let Ok(address) = text.parse::<SocketAddr>() {
        return address.port() != 0 && !address.ip().is_unspecified();
    }
    text.rsplit_once(':').is_some_and(|(host, port)| {
        let in_name = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_';
        // Four numbers that are not an address are not a name either.
        let is_name = host.bytes().all(in_name) && host.bytes().any(|b| b.is_ascii_alphabetic());
        let is_port = port.bytes().all(|b| b.is_ascii_digit());
        is_name && is_port && port.parse::<u16>().is_ok_and(|port| port != 0)
    })
}

#[cfg(test)]
mod tests {
    use meshnet_connectivity::{Fingerprint, Identity};

    use super::*;

    #[test]
    fn each_way_to_recognise_a_server_survives_text() {
        let server = Identity::generate().id();
        let (a, b) = (Fingerprint::of(b"a"), Fingerprint::of(b"b"));
        for (tls, expected) in [
            (ClientTls::None, format!("http://x.example:1#{server}")),
            (ClientTls::PublicCa, format!("https://x.example:1#{server}")),
            (
                ClientTls::Pinned(vec![a]),
                format!("https://x.example:1#{server},{a}"),
            ),
            (
                ClientTls::Pinned(vec![a, b]),
                format!("https://x.example:1#{server},{a},{b}"),
            ),
        ] {
            let join = Join {
                address: "x.example:1".into(),
                server,
                tls,
            };
            assert_eq!(join.to_string(), expected);
            assert_eq!(format!(" {expected}\n").parse(), Ok(join));
        }
    }

    /// Wherever the line is cut off, what is left must not work without protection, or with
    /// another check than the admin meant, unless that check fails.
    #[test]
    fn a_line_that_lost_its_end_never_asks_for_less() {
        let server = Identity::generate().id();
        let line = format!("https://h:1#{server},{}", Fingerprint::of(b"a"));
        for end in 0..line.len() {
            match line[..end].parse::<Join>() {
                Err(InvalidJoin) => {}
                Ok(join) => assert_eq!((join.server, join.tls), (server, ClientTls::PublicCa)),
            }
        }
    }

    #[test]
    fn anything_unclear_is_refused() {
        let key = Identity::generate().id();
        let pin = Fingerprint::of(b"a");
        for bad in [
            String::new(),
            format!("h:1#{key}"),
            format!("ftp://h:1#{key}"),
            format!("HTTP://h:1#{key}"),
            // Whoever gives a fingerprint wants it to be checked.
            format!("http://h:1#{key},{pin}"),
            format!("https://h:1#{key},"),
            format!("https://h:1#{key},{pin},"),
            format!("https://h:1#{key},public-ca"),
            format!("https://h:1#{key} {pin}"),
            format!("https://h:1#{pin}"),
            "https://h:1".into(),
            format!("https://h:1/#{key}"),
            format!("https://h#{key}"),
            format!("https://h:0#{key}"),
            format!("https://h:+1#{key}"),
            format!("https://h:65536#{key}"),
            format!("https://:1#{key}"),
            format!("https://user@h:1#{key}"),
            format!("https://1.2.3:1#{key}"),
            format!("https://0.0.0.0:1#{key}"),
            format!("https://[::]:1#{key}"),
            // The server does not know its own address, and says so in the line.
            format!("https://<address of this computer>:1#{key}"),
        ] {
            assert_eq!(bad.parse::<Join>(), Err(InvalidJoin), "{bad}");
        }
    }

    #[test]
    fn a_certificate_is_about_the_host_alone() {
        let key = Identity::generate().id();
        for (address, host) in [
            ("control.example.com:443", "control.example.com"),
            ("203.0.113.1:8070", "203.0.113.1"),
            ("[2001:db8::1]:8070", "2001:db8::1"),
        ] {
            let join: Join = format!("https://{address}#{key}").parse().unwrap();
            assert_eq!((join.address.as_str(), join.host()), (address, host));
        }
    }
}
