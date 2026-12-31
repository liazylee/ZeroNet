//! Ping inside the virtual network without creating a system network card.
//! Both the requests and the answers come out of `recv`, so the engine still
//! checks the rules and encrypts every packet.

use std::{collections::HashMap, io, net::Ipv4Addr, sync::Mutex, time::Duration};

use meshnet_control_domain::Nonce;
use meshnet_engine::TUN_MTU;
use tokio::{
    sync::{Mutex as AsyncMutex, mpsc},
    time::{Instant, sleep_until},
};

use crate::card::Card;

const ROUND: Duration = Duration::from_secs(3);
const QUEUE: usize = 32;
const REQUEST: u8 = 8;
const REPLY: u8 = 0;

pub struct ProbeCard {
    address: Ipv4Addr,
    peers: Vec<Ipv4Addr>,
    // At most the last question per peer. A reply must echo the identifier,
    // sequence number and fresh random payload, even across a restart.
    waiting: HashMap<Ipv4Addr, Mutex<Option<Vec<u8>>>>,
    answers: mpsc::Sender<Vec<u8>>,
    reader: AsyncMutex<Reader>,
    say: Box<dyn Fn(String) + Send + Sync>,
}

// Only the card reader ever takes the async lock. Writing never waits for it.
struct Reader {
    answers: mpsc::Receiver<Vec<u8>>,
    next: Instant,
    index: usize,
    sequence: u16,
}

impl ProbeCard {
    /// Probe the virtual addresses of peers in turn. The reporter must not block.
    pub fn new(
        address: Ipv4Addr,
        mut peers: Vec<Ipv4Addr>,
        say: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let mut waiting = HashMap::new();
        peers.retain(|&ip| {
            ip != address
                && !ip.is_multicast()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && waiting.insert(ip, Mutex::new(None)).is_none()
        });
        let (answers, incoming) = mpsc::channel(QUEUE);
        Self {
            address,
            peers,
            waiting,
            answers,
            reader: AsyncMutex::new(Reader {
                answers: incoming,
                next: Instant::now(),
                index: 0,
                sequence: 0,
            }),
            say: Box::new(say),
        }
    }
}

impl Card for ProbeCard {
    async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut reader = self.reader.lock().await;
        let next = reader.next;
        let packet = tokio::select! {
            Some(answer) = reader.answers.recv() => answer,
            _ = sleep_until(next), if !self.peers.is_empty() => {
                let peer = self.peers[reader.index];
                reader.index = (reader.index + 1) % self.peers.len();
                // Space the requests out. Don't catch up by sending a burst after sleep.
                let gap = ROUND / self.peers.len() as u32;
                reader.next = Instant::now() + gap.max(Duration::from_millis(1));
                reader.sequence = reader.sequence.wrapping_add(1);
                let mut echo = b"MN".to_vec();
                echo.extend(reader.sequence.to_be_bytes());
                echo.extend(Nonce::random().to_string().bytes());
                let request = packet(self.address, peer, REQUEST, &echo);
                if request.len() <= buffer.len() {
                    *self.waiting[&peer].lock().unwrap() = Some(echo);
                }
                request
            }
        };
        let dest = buffer
            .get_mut(..packet.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        dest.copy_from_slice(&packet);
        Ok(packet.len())
    }

    fn try_send(&self, bytes: &[u8]) -> io::Result<()> {
        // Only complete IPv4 echo messages without options or fragments.
        if !(28..=usize::from(TUN_MTU)).contains(&bytes.len())
            || bytes[0] != 0x45
            || bytes[2..4] != (bytes.len() as u16).to_be_bytes()
            || bytes[6] & !0x40 != 0
            || bytes[7] != 0
            || bytes[8] == 0
            || bytes[9] != 1
            || bytes[16..20] != self.address.octets()
            || bytes[21] != 0
            || checksum(&bytes[..20]) != 0
            || checksum(&bytes[20..]) != 0
        {
            return Ok(());
        }
        let source = Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]);
        let Some(waiting) = self.waiting.get(&source) else {
            return Ok(());
        };
        let echo = &bytes[24..];
        match bytes[20] {
            REQUEST => {
                let slot = self
                    .answers
                    .try_reserve()
                    .map_err(|_| io::ErrorKind::WouldBlock)?;
                slot.send(packet(self.address, source, REPLY, echo));
            }
            REPLY => {
                let mut last = waiting.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
                if last.as_deref() == Some(echo) {
                    *last = None;
                    drop(last);
                    (self.say)(format!("ping reply from {source}"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn packet(source: Ipv4Addr, destination: Ipv4Addr, kind: u8, echo: &[u8]) -> Vec<u8> {
    let len = 24 + echo.len();
    let mut bytes = vec![0; len];
    bytes[0] = 0x45;
    bytes[2..4].copy_from_slice(&(len as u16).to_be_bytes());
    bytes[6] = 0x40; // don't fragment
    bytes[8] = 64;
    bytes[9] = 1; // ICMP
    bytes[12..16].copy_from_slice(&source.octets());
    bytes[16..20].copy_from_slice(&destination.octets());
    let ip = checksum(&bytes[..20]);
    bytes[10..12].copy_from_slice(&ip.to_be_bytes());
    bytes[20] = kind;
    bytes[24..].copy_from_slice(echo);
    let icmp = checksum(&bytes[20..]);
    bytes[22..24].copy_from_slice(&icmp.to_be_bytes());
    bytes
}

/// One's complement over big-endian words, padding an odd last byte on the right.
fn checksum(bytes: &[u8]) -> u16 {
    let (words, tail) = bytes.as_chunks::<2>();
    let mut sum = words
        .iter()
        .map(|&word| u32::from(u16::from_be_bytes(word)))
        .sum::<u32>();
    if let [last] = tail {
        sum += u32::from(*last) << 8;
    }
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    const A: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 2);
    const B: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 3);
    const C: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 4);

    async fn read(card: &ProbeCard) -> Vec<u8> {
        let mut bytes = vec![0; usize::from(TUN_MTU)];
        let size = timeout(Duration::from_secs(1), card.recv(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        bytes.truncate(size);
        bytes
    }

    #[tokio::test]
    async fn only_the_last_ping_to_each_peer_can_be_answered_once() {
        let (log, mut lines) = mpsc::unbounded_channel();
        let a = ProbeCard::new(A, vec![A, B, B, C], move |line| log.send(line).unwrap());
        let b = ProbeCard::new(B, vec![A], |_| panic!("unexpected reply"));
        let first = read(&a).await;
        assert_eq!(&first[12..16], &A.octets());
        assert_eq!(&first[16..20], &B.octets());
        assert_eq!(first[20], REQUEST);
        a.reader.lock().await.next = Instant::now();
        assert_eq!(&read(&a).await[16..20], &C.octets());
        a.reader.lock().await.next = Instant::now();
        let latest = read(&a).await;

        // Forward a real request and collect its response from the card reader.
        b.reader.lock().await.next = Instant::now() + ROUND;
        b.try_send(&latest).unwrap();
        let reply = read(&b).await;
        assert_eq!(reply, packet(B, A, REPLY, &latest[24..]));
        a.try_send(&packet(B, A, REPLY, &first[24..])).unwrap();
        a.try_send(&packet(C, A, REPLY, &latest[24..])).unwrap();
        for offset in [0, 2, 4] {
            let mut changed = latest[24..].to_vec();
            changed[offset] ^= 1;
            a.try_send(&packet(B, A, REPLY, &changed)).unwrap();
        }
        assert!(lines.try_recv().is_err());
        a.try_send(&reply).unwrap();
        a.try_send(&reply).unwrap();
        assert_eq!(lines.try_recv().unwrap(), format!("ping reply from {B}"));
        assert!(lines.try_recv().is_err());
    }

    #[tokio::test]
    async fn only_intact_local_echo_requests_take_space_in_the_bounded_queue() {
        let card = ProbeCard::new(A, vec![B], |_| panic!("unexpected reply"));
        let echo = [0x12, 0x34, 0, 1, b'A'];
        let request = packet(B, A, REQUEST, &echo);
        assert_eq!(&request[22..24], &[0xa4, 0xca]); // Odd length, last byte on the left.
        assert_eq!(checksum(&[0, 1, 0xf2, 3, 0xf4, 0xf5, 0xf6, 0xf7]), 0x220d);
        for size in 0..request.len() {
            card.try_send(&request[..size]).unwrap();
        }
        for other in [
            packet(C, A, REQUEST, &echo),
            packet(B, C, REQUEST, &echo),
            packet(B, A, REPLY, &echo),
            packet(B, A, 3, &echo),
            packet(B, A, REQUEST, &vec![0; usize::from(TUN_MTU)]),
        ] {
            card.try_send(&other).unwrap();
        }
        for (offset, value) in [
            (0, 0x46),
            (6, 0x20),
            (7, 1),
            (8, 0),
            (9, 17),
            (21, 1),
            (10, 42),
            (22, 42),
        ] {
            let mut bad = request.clone();
            bad[offset] = value;
            if offset != 10 && offset != 22 {
                let (start, end, at) = if offset < 20 {
                    (0, 20, 10)
                } else {
                    (20, bad.len(), 22)
                };
                bad[at..at + 2].fill(0);
                let check = checksum(&bad[start..end]);
                bad[at..at + 2].copy_from_slice(&check.to_be_bytes());
            }
            card.try_send(&bad).unwrap();
        }
        assert_eq!(card.answers.capacity(), QUEUE);
        for _ in 0..QUEUE {
            card.try_send(&request).unwrap();
        }
        assert_eq!(
            card.try_send(&request).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        card.reader.lock().await.next = Instant::now() + ROUND;
        assert_eq!(read(&card).await, packet(A, B, REPLY, &echo));
    }

    #[tokio::test]
    async fn short_buffers_and_empty_peer_lists() {
        let card = ProbeCard::new(A, vec![B], |_| {});
        let err = card.recv(&mut [0; 8]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(card.waiting[&B].lock().unwrap().is_none());
        let empty = ProbeCard::new(A, vec![], |_| {});
        assert!(
            timeout(Duration::from_millis(10), empty.recv(&mut [0; 64]))
                .await
                .is_err()
        );
    }
}
