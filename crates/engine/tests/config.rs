//! Every way to get the configuration wrong, and what the error says.

mod common;

use std::time::Instant;

use common::Device;
use meshnet_connectivity::{ClientTls, Fingerprint};
use meshnet_engine::{Config, ConfigError, Engine, KeyFileError, PeerId};

fn refusal(text: &str) -> String {
    text.parse::<Config>().unwrap_err().to_string()
}

#[test]
fn the_annotated_example_is_valid() {
    let config: Config = include_str!("../examples/laptop.toml").parse().unwrap();
    assert_eq!(config.device().name, "laptop");
    assert_eq!(config.connection().listen.port(), 41000);
    assert_eq!(
        config.connection().relay.as_ref().unwrap().name,
        "relay.example"
    );
    assert_eq!(config.peers()[0].static_addresses.len(), 1);
    assert_eq!(
        config.peers()[1].publishes,
        ["192.168.10.0/24".parse().unwrap()]
    );
    assert_eq!(config.rules().len(), 3);
}

#[test]
fn the_router_is_asked_only_if_the_file_says_so() {
    let example = include_str!("../examples/laptop.toml");
    let asks = |text: &str| text.parse::<Config>().unwrap().connection().map_port;
    assert!(!asks(example));
    assert!(asks(
        &example.replace("# map_port = true", "map_port = true")
    ));
    let (without, _) = example.split_once("[connection]").unwrap();
    assert!(!asks(without));
}

#[test]
fn errors_name_the_entry() {
    let (me, a, b) = (
        Device::new("me", 1),
        Device::new("a", 2),
        Device::new("b", 3),
    );
    let rules = [("me", "a", "ping"), ("me", "b", "tcp/443")];
    let good = me.config_text(&[&a, &b], &rules);
    good.parse::<Config>().unwrap();

    let a_key = a.tunnel.public_key().to_string();
    let b_key = b.tunnel.public_key().to_string();
    let (a_path, b_path) = (a.path_id().to_string(), b.path_id().to_string());
    let reserved = "is reserved: the first and last address and the gateway cannot be used";
    let cases = [
        ("name = \"b\"", "name = \"a\"", r#"peer "a": the name is already used by peer "a""#.into()),
        ("name = \"b\"", "name = \"\"", r#"peer "": the name is empty"#.into()),
        ("name = \"b\"", r#"name = "b\u001b[2J\n""#, r#"peer "b\u{1b}[2J\n": a name must not contain control characters, such as a line end"#.into()),
        ("name = \"me\"", r#"name = "me\u009b""#, "this device: a name must not contain control characters, such as a line end".into()),
        ("id = 3", "id = 2", r#"peer "b": the device id is already used by peer "a""#.into()),
        ("id = 3", "id = 1", r#"peer "b": the device id is already used by this device"#.into()),
        (b_key.as_str(), a_key.as_str(), r#"peer "b": the tunnel key is already used by peer "a""#.into()),
        (&b_path, &a_path, r#"peer "b": the path id is already used by peer "a""#.into()),
        ("10.77.0.13", "10.77.0.12", r#"peer "b": the virtual address is already used by peer "a""#.into()),
        ("10.77.0.13", "10.77.0.11", r#"peer "b": the virtual address is already used by this device"#.into()),
        ("10.77.0.13", "10.78.0.13", r#"peer "b": 10.78.0.13 is outside the network 10.77.0.0/24"#.into()),
        ("10.77.0.13", "10.77.0.0", format!(r#"peer "b": 10.77.0.0 {reserved}"#)),
        ("10.77.0.13", "10.77.0.1", format!(r#"peer "b": 10.77.0.1 {reserved}"#)),
        ("10.77.0.11", "10.77.0.255", format!("this device: 10.77.0.255 {reserved}")),
        ("10.77.0.13\"", "10.77.0.13/32\"", r#"peer "b": address must be one IPv4 address; a network behind this device goes into publishes"#.into()),
        ("10.77.0.0/24", "127.0.0.0/8", "this device: 127.0.0.0/8 cannot be the virtual network: computers keep these addresses for other purposes. Take a private block, for example 10.77.0.0/24".into()),
        ("10.77.0.0/24", "0.0.0.0/0", "this device: 0.0.0.0/0 is broader than /8, the largest private network".into()),
        (&b_key, "AAAA", r#"peer "b": tunnel_key must be 32 bytes in base64"#.into()),
        (&b_path, "abcd", r#"peer "b": path_id must be 64 hexadecimal digits"#.into()),
        ("destination = \"b\"", "destination = \"c\"", r#"rule 2: no device is named "c""#.into()),
        ("destination = \"b\"", "destination = \"192.168.1.0/24\"", "rule 2: 192.168.1.0/24 is neither a device nor inside a network that a device publishes".into()),
        ("destination = \"b\"", "destination = \"me\"", "rule 2: source and destination are the same device".into()),
        ("tcp/443", "tcp/0", "rule 2: port 0 does not exist".into()),
        ("tcp/443", "ping/443", "rule 2: ping has no ports".into()),
        ("destination = \"b\"\nservice = \"tcp/443\"", "destination = \"a\"\nservice = \"ping\"", "rule 2: says the same as rule 1".into()),
        ("id = 3", "id = 3\nsubnets = []", "line 17: unknown field `subnets`, expected one of `name`, `id`, `tunnel_key`, `path_id`, `address`, `static_addresses`, `publishes`".into()),
        ("10.77.0.13\"", "10.77.0.13\"\nstatic_addresses = [\"10.77.0.12:1\"]", r#"peer "b": 10.77.0.12:1 lies inside the virtual network, so it cannot be the way to reach it"#.into()),
        ("10.77.0.13\"", "10.77.0.13\"\nstatic_addresses = [\"192.0.2.1:0\"]", r#"peer "b": nothing can be sent to 192.0.2.1:0"#.into()),
    ];
    for (from, to, expected) in cases {
        let last = good.rfind(from).expect(from);
        let mut bad = good.clone();
        bad.replace_range(last..last + from.len(), to);
        assert_eq!(refusal(&bad), expected, "{from} -> {to}");
    }
}

#[test]
fn a_relay_address_that_cannot_work_is_an_error() {
    let me = Device::new("me", 1).config_text(&[], &[]);
    let with_relay = |address: &str| {
        format!(
            "{me}[connection]\nrelay = {{ address = \"{address}\", name = \"r\", tls = \"none\" }}\n"
        )
    };
    for good in ["203.0.113.1:8080", "relay.example:8080", "[2001:db8::1]:1"] {
        with_relay(good).parse::<Config>().unwrap();
    }
    let form =
        "[connection]: the relay address must look like host:port, for example 203.0.113.1:8080";
    for (bad, expected) in [
        ("relay.example", form),
        ("relay.example:0", form),
        (":8080", form),
        ("ws://relay.example:8080", form),
        (r"relay\u001b[2J.example:8080", form),
        (
            "203.0.113.1:0",
            "[connection]: nothing can be sent to 203.0.113.1:0",
        ),
        (
            "10.77.0.5:8080",
            "[connection]: 10.77.0.5:8080 lies inside the virtual network, so it cannot be the way to reach it",
        ),
    ] {
        assert_eq!(refusal(&with_relay(bad)), expected);
    }
}

/// Going without TLS must be somebody's decision. It never follows from a gap or a
/// typing mistake.
#[test]
fn the_config_must_say_how_the_relay_is_protected() {
    let me = Device::new("me", 1).config_text(&[], &[]);
    let read = |tls: &str| {
        format!("{me}[connection]\nrelay = {{ address = \"192.0.2.1:1\", name = \"r\"{tls} }}\n")
            .parse::<Config>()
            .map(|config| config.connection().relay.clone().unwrap().tls)
            .map_err(|error| error.to_string())
    };
    let pin = Fingerprint::of(b"a certificate");
    assert_eq!(
        read(&format!(", tls = [\"{pin}\"]")),
        Ok(ClientTls::Pinned(vec![pin]))
    );
    assert_eq!(read(", tls = \"none\""), Ok(ClientTls::None));
    assert_eq!(read(", tls = \"public-ca\""), Ok(ClientTls::PublicCa));

    let missing = read("").unwrap_err();
    assert!(
        missing.starts_with("line 9: the relay needs a `tls` entry"),
        "{missing}"
    );
    assert!(missing.contains("tls = [\"sha256:...\"]"), "{missing}");
    assert_eq!(
        read(&format!(", tls = \"{pin}\"")),
        Err(
            "line 9: invalid value, expected [\"sha256:...\"] with the fingerprint that the \
             server prints, \"public-ca\", or \"none\""
                .into()
        )
    );
    assert_eq!(
        read(", tls = [\"sha256:12\"]"),
        Err(
            "line 9: a certificate's fingerprint is \"sha256:\" followed by 64 hexadecimal digits"
                .into()
        )
    );
}

#[test]
fn small_networks_have_the_right_reserved_addresses() {
    let me = Device::new("me", 1);
    let accepts = |network: &str, address: &str| {
        me.config_text(&[], &[])
            .replace("10.77.0.0/24", network)
            .replace("10.77.0.11", address)
            .parse::<Config>()
            .is_ok()
    };
    let usable = |network: &str| -> Vec<u8> {
        (0..5)
            .filter(|last| accepts(network, &format!("10.0.0.{last}")))
            .collect()
    };
    assert_eq!(usable("10.0.0.0/30"), [2]);
    assert_eq!(usable("10.0.0.0/31"), [1]);
    assert!(usable("10.0.0.0/32").is_empty());
}

/// No agent could work in them. Everything else is allowed, also public addresses.
#[test]
fn reserved_blocks_cannot_be_the_virtual_network() {
    let me = Device::new("me", 1);
    for (network, address, good) in [
        ("0.0.0.0/8", "0.0.0.11", false),
        ("127.0.0.0/8", "127.0.0.11", false),
        ("169.254.0.0/16", "169.254.0.11", false),
        ("224.0.0.0/8", "224.0.0.11", false),
        ("240.0.0.0/8", "240.0.0.11", false),
        ("255.255.255.0/24", "255.255.255.11", false),
        ("100.64.0.0/10", "100.64.0.11", true),
        ("8.8.8.0/24", "8.8.8.11", true),
    ] {
        let text = me
            .config_text(&[], &[])
            .replace("10.77.0.0/24", network)
            .replace("10.77.0.11", address);
        match text.parse::<Config>() {
            Ok(_) => assert!(good, "{network}"),
            Err(error) => {
                assert!(!good, "{error}");
                let expected = format!("this device: {network} cannot be the virtual network");
                assert!(error.to_string().starts_with(&expected), "{error}");
            }
        }
    }
}

#[test]
fn own_keys_and_worthless_keys_are_refused_as_peers() {
    let (me, a) = (Device::new("me", 1), Device::new("a", 2));
    let refusal = |peer: &Device, replace: (&str, &str)| {
        let text = me.config_text(&[peer], &[]).replace(replace.0, replace.1);
        let config = text.parse().unwrap();
        Engine::new(config, me.tunnel.clone(), me.path_id(), Instant::now())
            .unwrap_err()
            .to_string()
    };
    let same_key = Device {
        tunnel: me.tunnel.clone(),
        ..a.clone()
    };
    let same_path = Device {
        path: me.path.clone(),
        ..a.clone()
    };
    let nothing = ("", "");
    assert_eq!(
        refusal(&same_key, nothing),
        r#"peer "a": the tunnel key is already used by this device"#
    );
    assert_eq!(
        refusal(&same_path, nothing),
        r#"peer "a": the path id is already used by this device"#
    );
    let zero = format!("{}=", "A".repeat(43));
    assert_eq!(
        refusal(&a, (&a.tunnel.public_key().to_string(), &zero)),
        r#"peer "a": tunnel_key is one of a few values that give no secrecy"#
    );
}

/// A private key pasted into any wrong place must not come back in the error.
#[test]
fn errors_never_repeat_a_misplaced_secret() {
    let (me, a) = (Device::new("me", 1), Device::new("a", 2));
    let secret = me.tunnel.expose_base64();
    let good = me.config_text(&[&a], &[]);
    let bad = [
        good.replace("id = 2", &format!("id = {secret:?}")),
        good.replace(
            "id = 2",
            &format!("id = 2\ntunnel_private_key = {secret:?}"),
        ),
        good.replace("id = 2", &format!("id = 2\n{secret}")),
        good.replace(&a.ip.to_string(), &secret),
        good.replace(&a.path_id().to_string(), &secret),
        good.replace("tunnel_key = \"", &format!("tunnel_key = \"{secret}")),
        good.replace(
            "id = 2",
            &format!("id = 2\nstatic_addresses = [{secret:?}]"),
        ),
        good.replace(
            "[[peers]]",
            &format!("[connection]\nlisten = {secret:?}\n[[peers]]"),
        ),
        good.replace("[[peers]]", &format!("connection = {secret:?}\n[[peers]]")),
    ];
    for text in bad {
        let error = text.parse::<Config>().unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(&secret[..20]), "{shown}");
        assert!(matches!(
            error,
            ConfigError::Invalid { .. } | ConfigError::Syntax { line: 2.., .. }
        ));
    }

    // Now every line of a config that uses every field, with each kind of private key.
    let gateway = a.publishing(&["192.168.5.0/24"]);
    let full = me.publishing(&["192.168.6.0/24"]).config_text(
        &[&gateway],
        &[("me", "a", "tcp/443"), ("me", "192.168.5.7", "tcp/443")],
    ) + "[connection]\nlisten = \"0.0.0.0:1\"\nstun_server = \"192.0.2.1:1\"\n\
         relay = { address = \"192.0.2.1:2\", name = \"r\", tls = \"none\" }\n";
    full.parse::<Config>().unwrap();
    let path_secret = PeerId(me.path.to_bytes()).to_string();
    let lines: Vec<&str> = full.lines().collect();
    let mut tried = 0;
    // A double click in a terminal often leaves out the last character.
    let unpadded = secret.trim_end_matches('=').to_owned();
    for secret in [&secret, &unpadded, &path_secret] {
        for (at, line) in lines.iter().enumerate() {
            let mut wrong = vec![
                format!("{secret:?} = 1"),
                format!("[{secret:?}]"),
                format!("{secret} = 1"),
                secret.clone(),
            ];
            for text in line.split('"').skip(1).step_by(2) {
                for with_key in [
                    secret.clone(),
                    format!("tcp/{secret}"),
                    format!("{secret}/443"),
                    format!("192.168.5.0/{secret}"),
                ] {
                    wrong.push(line.replacen(&format!("{text:?}"), &format!("{with_key:?}"), 1));
                }
            }
            for wrong in wrong {
                let mut changed = lines.clone();
                changed[at] = &wrong;
                // These two are fields for a key, and a private one looks like a public one.
                let looks_right = wrong == format!("tunnel_key = {secret:?}")
                    || wrong == format!("path_id = {secret:?}");
                // Only what is a key as a whole is refused as the name of a file.
                let is_whole = wrong.ends_with(&format!("= {secret:?}"));
                let is_file = wrong.contains("_key_file = ") && !is_whole;
                match changed.join("\n").parse::<Config>() {
                    Ok(_) => assert!(looks_right || is_file, "accepted: {wrong}"),
                    Err(error) => {
                        let shown = format!("{error} {error:?}");
                        for part in [&secret[..20], &secret[secret.len() - 20..]] {
                            assert!(!shown.contains(part), "{wrong}: {shown}");
                        }
                        tried += 1;
                    }
                }
            }
        }
    }
    assert!(tried > 200, "{tried}");
}

/// Docker, for example, names folders like that.
#[test]
fn a_key_file_may_lie_in_a_folder_named_after_a_hash() {
    let folder = format!("/var/lib/docker/volumes/{}/_data/", "0a".repeat(32));
    let text = Device::new("me", 1)
        .config_text(&[], &[])
        .replace("tunnel.key", &format!("{folder}tunnel.key"));
    text.parse::<Config>().unwrap();
}

#[test]
fn key_files_are_read_but_never_shown() {
    let folder = std::env::temp_dir().join(format!("tun1-keys-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let me = Device::new("me", 1);
    let config = me.config(&[], &[]);
    let (tunnel, path) = (folder.join("tunnel.key"), folder.join("path.key"));
    let hex: String = me
        .path
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    std::fs::write(&tunnel, me.tunnel.expose_base64() + "\n").unwrap();
    std::fs::write(&path, &hex).unwrap();
    let keys = config.load_keys(&folder).unwrap();
    assert_eq!(keys.tunnel.public_key(), me.tunnel.public_key());
    assert_eq!(keys.path.id(), me.path_id());
    let shown = format!("{keys:?}");
    assert!(!shown.contains(&me.tunnel.expose_base64()) && !shown.contains(&hex));

    std::fs::write(&path, &hex[1..]).unwrap();
    let error = config.load_keys(&folder).unwrap_err();
    let shown = format!("{error} {error:?}");
    assert!(shown.contains("path.key") && !shown.contains(&hex[1..]));
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(matches!(
        config.load_keys(&folder),
        Err(KeyFileError::Unreadable { .. })
    ));
}
