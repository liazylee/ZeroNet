//! One device in the lab demo (Linux only). Sends a numbered packet to its peer every
//! 20 ms, and reports every path change and every gap in what it receives.
//!
//! The payload is NOT encrypted here; that is the tunnel's job. The two sides
//! are told each other's identity, but not each other's address.

use std::{
    collections::HashMap,
    error::Error,
    fs,
    time::{Duration, Instant},
};

use meshnet_connectivity::{
    ClientTls, Endpoint, EndpointConfig, Identity, PathConfig, PeerId, RelayConfig, Route,
};
use tokio::time::{interval, sleep};

const SEND_EVERY: Duration = Duration::from_millis(20);
/// Receiving nothing for this long is reported as an interruption.
const GAP: Duration = Duration::from_millis(200);

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::main]
async fn main() -> Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    match &arguments[..] {
        [command, file] if command == "keygen" => {
            let identity = Identity::generate();
            let secret: String = identity
                .to_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            fs::write(file, secret)?;
            println!("{}", identity.id());
            Ok(())
        }
        [command, options @ ..] if command == "run" && options.len().is_multiple_of(2) => {
            run(options
                .chunks(2)
                .map(|pair| (pair[0].as_str(), pair[1].as_str()))
                .collect())
            .await
        }
        _ => Err("usage: peer keygen FILE | peer run --name N --key FILE --peer ID ...".into()),
    }
}

async fn run(options: HashMap<&str, &str>) -> Result<()> {
    let option = |name: &str| {
        options
            .get(name)
            .copied()
            .ok_or(format!("{name} is missing"))
    };
    let name = option("--name")?;
    let peer: PeerId = option("--peer")?.parse()?;
    // Every process in the demo prints times on the same clock.
    let started: f64 = option("--started")?.parse()?;
    let begin = (Instant::now(), uptime()?);
    let say = |text: String| {
        let elapsed = begin.1 - started + begin.0.elapsed().as_secs_f64();
        println!("[{elapsed:6.2}s] {name}: {text}");
    };

    // The file has the same format as a PeerId: 64 hexadecimal digits.
    let secret: PeerId = fs::read_to_string(option("--key")?)?.parse()?;
    let identity = Identity::from_bytes(secret.0);
    let mut endpoint = Endpoint::bind(EndpointConfig {
        bind: option("--bind")?.parse()?,
        identity,
        stun_server: Some(option("--stun")?.parse()?),
        relay: Some(RelayConfig {
            address: option("--relay")?.into(),
            name: option("--relay-name")?.into(),
            tls: match option("--relay-tls")? {
                "none" => ClientTls::None,
                fingerprint => ClientTls::Pinned(vec![fingerprint.parse()?]),
            },
        }),
        path: PathConfig::default(),
        exclude: Vec::new(),
    })
    .await?;
    if let Some(outside) = options.get("--forwarded") {
        let forwarded = endpoint.forwarded().ok_or("there is no IPv4")?;
        forwarded.set(Some(outside.parse()?)).await?;
    }
    let pair_key = fs::read_to_string(option("--pair-key")?)?.parse()?;
    let mut status = endpoint.add_peer(peer, pair_key).await?;
    let mut public_address = endpoint.public_address();
    let mut offered = endpoint.offered_addresses();

    let finish = sleep(Duration::from_secs(option("--seconds")?.parse()?));
    tokio::pin!(finish);
    let mut send = interval(SEND_EVERY);
    let mut shown = None;
    let mut sent = 0u64;
    let mut log = ReceiveLog::default();
    loop {
        tokio::select! {
            () = &mut finish => break,
            _ = send.tick() => {
                if endpoint.send(peer, sent.to_be_bytes().to_vec()).is_ok() {
                    sent += 1;
                }
            }
            changed = public_address.changed() => {
                changed?;
                if let Some(public) = *public_address.borrow_and_update() {
                    say(format!("STUN says I look like {public}"));
                }
            }
            changed = offered.changed() => {
                changed?;
                let list: Vec<_> = offered.borrow_and_update().iter().map(|a| a.to_string()).collect();
                say(format!("telling my peer to try {}", list.join(" or ")));
            }
            changed = status.changed() => {
                changed?;
                let now = *status.borrow_and_update();
                // Wait for the first round trip, then report route changes only.
                if let Some(rtt) = now.rtt && shown != Some(now.route) {
                    shown = Some(now.route);
                    let rtt = rtt.as_secs_f64() * 1000.0;
                    say(format!("path is {} ({}), round trip {rtt:.1} ms", now.route, now.reason));
                }
            }
            packet = endpoint.recv() => {
                let packet = packet.ok_or("endpoint stopped")?;
                if let Some(gap) = log.record(&packet.payload, packet.via) {
                    say(format!("received nothing for {} ms", gap.as_millis()));
                }
            }
        }
    }
    say(format!(
        "finished on {}. received {} by relay + {} direct, {} lost, longest gap {} ms",
        status.borrow().route,
        log.by_relay,
        log.direct,
        log.lost(),
        log.longest_gap.as_millis()
    ));
    Ok(())
}

/// Seconds since the (Linux) machine started.
fn uptime() -> Result<f64> {
    let text = fs::read_to_string("/proc/uptime")?;
    Ok(text.split(' ').next().unwrap_or_default().parse()?)
}

#[derive(Default)]
struct ReceiveLog {
    by_relay: u64,
    direct: u64,
    numbers: Option<(u64, u64)>,
    last: Option<Instant>,
    longest_gap: Duration,
}

impl ReceiveLog {
    /// Returns the gap before this packet if it was long enough to report.
    fn record(&mut self, payload: &[u8], via: Route) -> Option<Duration> {
        let number = u64::from_be_bytes(payload.try_into().ok()?);
        match via {
            Route::Relay => self.by_relay += 1,
            Route::Direct(_) => self.direct += 1,
        }
        self.numbers = Some(match self.numbers {
            None => (number, number),
            Some((first, last)) => (first.min(number), last.max(number)),
        });
        let now = Instant::now();
        let gap = now - self.last.replace(now)?;
        self.longest_gap = self.longest_gap.max(gap);
        (gap >= GAP).then_some(gap)
    }

    /// Numbers missing between the first and last packet received.
    fn lost(&self) -> u64 {
        let expected = self.numbers.map_or(0, |(first, last)| last - first + 1);
        expected.saturating_sub(self.by_relay + self.direct)
    }
}
