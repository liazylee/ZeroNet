use meshnet_policy::{Packet, ParseError, Transport};

/// A valid header followed by `body`.
fn ipv4(protocol: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; 20];
    bytes[0] = 0x45;
    bytes[2..4].copy_from_slice(&(20 + body.len() as u16).to_be_bytes());
    bytes[8] = 64;
    bytes[9] = protocol;
    bytes[12..16].copy_from_slice(&[10, 10, 0, 3]);
    bytes[16..20].copy_from_slice(&[192, 168, 10, 50]);
    bytes.extend_from_slice(body);
    bytes
}

fn ports(length: usize) -> Vec<u8> {
    let mut body = vec![0; length];
    body[..4].copy_from_slice(&[0xC3, 0x50, 0x01, 0xBB]); // 50000 -> 443
    body
}

fn transport(bytes: &[u8]) -> Transport {
    Packet::parse(bytes).unwrap().transport
}

#[test]
fn reads_each_protocol() {
    let packet = Packet::parse(&ipv4(6, &ports(20))).unwrap();
    assert_eq!(
        packet.to_string(),
        "TCP 10.10.0.3:50000 -> 192.168.10.50:443"
    );
    let (source, destination) = (50000, 443);
    assert_eq!(
        packet.transport,
        Transport::Tcp {
            source,
            destination,
            opens: false
        }
    );
    assert_eq!(
        transport(&ipv4(17, &ports(8))),
        Transport::Udp {
            source,
            destination
        }
    );
    let ping = |kind| transport(&ipv4(1, &[kind, 0, 0, 0, 0x12, 0x34, 0, 1]));
    assert_eq!(ping(8), Transport::PingRequest { id: 0x1234 });
    assert_eq!(ping(0), Transport::PingReply { id: 0x1234 });
    assert_eq!(ping(3), Transport::OtherIcmp { kind: 3 });
    assert_eq!(transport(&ipv4(47, &[])), Transport::Other { protocol: 47 });
}

/// Every combination of the eight flags. Some systems start a connection for a SYN with
/// senseless company such as FIN, but none for a segment without SYN or with ACK.
#[test]
fn a_tcp_segment_opens_a_connection_if_it_has_syn_without_ack() {
    let (syn, ack) = (0x02, 0x10);
    for flags in 0..=u8::MAX {
        let mut body = ports(20);
        body[13] = flags;
        let expected = flags & syn != 0 && flags & ack == 0;
        // Also in the first piece of a split packet, which always holds the flags.
        for fragment in [0, 0x20] {
            let mut bytes = ipv4(6, &body);
            bytes[6] = fragment;
            let Transport::Tcp { opens, .. } = transport(&bytes) else {
                panic!("not TCP")
            };
            assert_eq!(opens, expected, "flags {flags:#04x}");
        }
    }
    // A segment too short to hold them is refused.
    assert_eq!(
        Packet::parse(&ipv4(6, &ports(13))),
        Err(ParseError::Truncated)
    );
}

/// Captured from a real `ping -c1 -s 8 127.0.0.1` on Linux, not built here.
#[test]
fn reads_a_captured_packet() {
    let bytes = [
        0x45, 0x00, 0x00, 0x24, 0x3b, 0x60, 0x40, 0x00, 0x40, 0x01, 0x01, 0x77, 0x7f, 0x00, 0x00,
        0x01, 0x7f, 0x00, 0x00, 0x01, 0x08, 0x00, 0xe2, 0x57, 0x09, 0x97, 0x00, 0x01, 0x00, 0x01,
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    ];
    assert_eq!(transport(&bytes), Transport::PingRequest { id: 0x0997 });
}

#[test]
fn fragments() {
    let mut bytes = ipv4(6, &ports(20));
    bytes[6] = 0x40; // "don't fragment"
    assert!(matches!(transport(&bytes), Transport::Tcp { .. }));
    bytes[6] = 0x20; // first fragment, more to come
    assert!(matches!(transport(&bytes), Transport::Tcp { .. }));
    // Later fragments start with data. It must not be read as ports.
    for offset in [[0x20, 0x01], [0x00, 0x01], [0x1F, 0x00], [0x1F, 0xFF]] {
        bytes[6..8].copy_from_slice(&offset);
        assert_eq!(transport(&bytes), Transport::LaterFragment { protocol: 6 });
    }
}

#[test]
fn refuses_malformed_packets() {
    let good = ipv4(6, &ports(20));
    let broken = |at: usize, value: u8| {
        let mut bytes = good.clone();
        bytes[at] = value;
        Packet::parse(&bytes)
    };
    assert_eq!(Packet::parse(&[]), Err(ParseError::Truncated));
    assert_eq!(broken(0, 0x65), Err(ParseError::NotIpv4));
    assert_eq!(broken(0, 0x44), Err(ParseError::BadLength));
    assert_eq!(broken(0, 0x46), Err(ParseError::HasOptions));
    assert_eq!(broken(3, 19), Err(ParseError::BadLength));
    assert_eq!(broken(3, 41), Err(ParseError::Truncated));
    // The stated length counts, not the bytes that happen to follow.
    assert_eq!(broken(3, 39), Err(ParseError::Truncated));
    for length in 0..good.len() {
        assert_eq!(Packet::parse(&good[..length]), Err(ParseError::Truncated));
    }
    let mut padded = good.clone();
    padded.extend([0; 6]);
    assert_eq!(Packet::parse(&padded), Packet::parse(&good));
}

/// Two million inputs: noise, and valid packets with a few bytes damaged.
#[test]
fn never_panics() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut parsed = 0;
    for round in 0..2_000_000 {
        let mut bytes = if round % 2 == 0 {
            (0..random() % 64).map(|_| random() as u8).collect()
        } else {
            ipv4([1, 6, 17, 47][random() as usize % 4], &ports(20))
        };
        for _ in 0..random() % 4 {
            if !bytes.is_empty() {
                let at = random() as usize % bytes.len();
                bytes[at] = random() as u8;
            }
        }
        bytes.truncate(random() as usize % 80);
        parsed += usize::from(Packet::parse(&bytes).is_ok());
    }
    assert!(
        parsed > 100_000,
        "too few valid inputs to mean much: {parsed}"
    );
}
