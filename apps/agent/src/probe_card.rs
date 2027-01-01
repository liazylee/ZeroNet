//! Ping inside the virtual network without creating a system network card.
//! Both the requests and the answers come out of `recv`, so the engine still
//! checks the rules and encrypts every packet.

use std::{
    collections::BTreeMap,
    io,
    net::Ipv4Addr,
    ops::Bound::{Excluded, Unbounded},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use meshnet_control_domain::Nonce;
use meshnet_engine::TUN_MTU;
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, mpsc},
    time::{Instant, sleep_until},
};

use crate::card::Card;

const ROUND: Duration = Duration::from_secs(3);
const QUEUE: usize = 32;
const REQUEST: u8 = 8;
const REPLY: u8 = 0;

pub struct ProbeCard {
    address: Ipv4Addr,
    peers: Mutex<Peers>,
    peers_changed: Notify,
    answers: mpsc::Sender<Vec<u8>>,
    reader: AsyncMutex<Reader>,
    say: Box<dyn Fn(String) + Send + Sync>,
}

// At most the last question per peer. A reply must echo the identifier,
// sequence number and fresh random payload, even across a restart.
type Peers = BTreeMap<Ipv4Addr, Option<Vec<u8>>>;

// Only the card reader ever takes the async lock. Writing never waits for it.
struct Reader {
    answers: mpsc::Receiver<Vec<u8>>,
    next: Instant,
    last: Ipv4Addr,
    sequence: u16,
}

impl ProbeCard {
    /// Probe the virtual addresses of peers in turn. The reporter must not block.
    pub fn new(
        address: Ipv4Addr,
        peers: Vec<Ipv4Addr>,
        say: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let (answers, incoming) = mpsc::channel(QUEUE);
        let card = Self {
            address,
            peers: Mutex::default(),
            peers_changed: Notify::new(),
            answers,
            reader: AsyncMutex::new(Reader {
                answers: incoming,
                next: Instant::now(),
                last: address,
                sequence: 0,
            }),
            say: Box::new(say),
        };
        card.set_peers(peers);
        card
    }

    /// From now on these. A question to one that stays can still be answered.
    pub fn set_peers(&self, peers: impl IntoIterator<Item = Ipv4Addr>) {
        let mut current = self.peers();
        let mut old = std::mem::take(&mut *current);
        *current = peers
            .into_iter()
            .filter(|&ip| {
                ip != self.address
                    && !ip.is_multicast()
                    && !ip.is_unspecified()
                    && !ip.is_broadcast()
            })
            .map(|ip| (ip, old.remove(&ip).flatten()))
            .collect();
        drop(current);
        self.peers_changed.notify_one();
    }

    /// Held only for a moment, by anybody.
    fn peers(&self) -> MutexGuard<'_, Peers> {
        self.peers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Card for ProbeCard {
    async fn recv(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut reader = self.reader.lock().await;
        let packet = loop {
            let nobody = self.peers().is_empty();
            let next = reader.next;
            tokio::select! {
                Some(answer) = reader.answers.recv() => break answer,
                _ = self.peers_changed.notified() => continue,
                _ = sleep_until(next), if !nobody => {}
            }
            let mut peers = self.peers();
            let count = peers.len() as u32;
            // The next one after the last, or the first again.
            let after = peers.range((Excluded(reader.last), Unbounded)).next();
            let Some((&peer, _)) = after.or_else(|| peers.first_key_value()) else {
                continue; // The last one has just gone.
            };
            reader.last = peer;
            // Space the requests out. Don't catch up by sending a burst after sleep.
            reader.next = Instant::now() + (ROUND / count).max(Duration::from_millis(1));
            reader.sequence = reader.sequence.wrapping_add(1);
            let mut echo = b"MN".to_vec();
            echo.extend(reader.sequence.to_be_bytes());
            echo.extend(Nonce::random().to_string().bytes());
            let request = packet(self.address, peer, REQUEST, &echo);
            if request.len() <= buffer.len() {
                peers.insert(peer, Some(echo));
            }
            break request;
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
        let echo = &bytes[24..];
        let mut peers = self.peers();
        let Some(waiting) = peers.get_mut(&source) else {
            return Ok(());
        };
        match bytes[20] {
            REQUEST => {
                drop(peers);
                let slot = self
                    .answers
                    .try_reserve()
                    .map_err(|_| io::ErrorKind::WouldBlock)?;
                slot.send(packet(self.address, source, REPLY, echo));
            }
            REPLY if waiting.as_deref() == Some(echo) => {
                *waiting = None;
                drop(peers);
                (self.say)(format!("ping reply from {source}"));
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

    /// An engine that goes on with other peers has the same card.
    #[tokio::test]
    async fn a_new_peer_is_asked_and_an_old_one_no_more() {
        let (log, mut lines) = mpsc::unbounded_channel();
        let card = ProbeCard::new(A, vec![], move |line| log.send(line).unwrap());
        let mut bytes = [0; 100];
        let mut waiting = Box::pin(card.recv(&mut bytes));
        let nothing = timeout(Duration::from_millis(50), &mut waiting).await;
        assert!(nothing.is_err());
        card.set_peers([B]);
        let length = timeout(Duration::from_secs(1), waiting).await;
        let length = length.expect("nobody noticed").unwrap();
        assert_eq!(&bytes[16..20], &B.octets());
        let reply = packet(B, A, REPLY, &bytes[24..length]);
        // The question to one that stays is still open.
        card.set_peers([C, B]);
        card.reader.lock().await.next = Instant::now();
        assert_eq!(&read(&card).await[16..20], &C.octets());
        card.try_send(&reply).unwrap();
        assert_eq!(lines.try_recv().unwrap(), format!("ping reply from {B}"));
        card.set_peers([C]);
        card.try_send(&packet(B, A, REQUEST, b"abcd")).unwrap();
        assert_eq!(card.answers.capacity(), QUEUE);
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
        assert!(card.peers()[&B].is_none());
        let empty = ProbeCard::new(A, vec![], |_| {});
        assert!(
            timeout(Duration::from_millis(10), empty.recv(&mut [0; 64]))
                .await
                .is_err()
        );
    }
}
