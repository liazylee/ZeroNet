//! Accepts connections, and ends those that only cost us something. Anybody who can reach
//! the server can open one, long before we know who it is.

use std::{io, sync::Arc, time::Duration};

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use meshnet_tls::{Acceptor, Stream};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};

/// For a client's bytes that wait to be understood, so the head of a request must be shorter.
/// Ours have a few hundred bytes. hyper would take 400 kB, and that from everybody at once.
const LARGEST_HEAD: usize = 16 * 1024;

/// How much of the server one client can use, and for how long.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Connections at the same time. Each member holds one while its question is open.
    pub connections: usize,
    /// How long a client may take for the TLS handshake. The same again for the head of its
    /// request, and for the body.
    pub patience: Duration,
    /// How long a device's question may stay open.
    pub question: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            // A process may often have 1024 files open. The database needs some of them.
            connections: 900,
            patience: Duration::from_secs(5),
            // Proxies often give up after a minute.
            question: Duration::from_secs(25),
        }
    }
}

impl Limits {
    /// For everything together, also for a client that never reads its answer. The fourth
    /// part is for our own work and for sending.
    fn longest_connection(&self) -> Duration {
        self.patience * 4 + self.question
    }
}

/// Where clients come from.
pub enum Listener {
    /// The network, or this computer's own. With TLS, or without.
    Tcp(TcpListener, Acceptor),
    /// A file on this computer. See [`socket`](crate::socket).
    #[cfg(unix)]
    Socket(tokio::net::UnixListener),
}

/// Somebody who has just connected, and has not said anything yet.
enum Client {
    Tcp(TcpStream, Acceptor),
    #[cfg(unix)]
    Socket(tokio::net::UnixStream),
}

impl Listener {
    async fn accept(&self) -> io::Result<Client> {
        Ok(match self {
            Self::Tcp(listener, acceptor) => {
                Client::Tcp(listener.accept().await?.0, acceptor.clone())
            }
            #[cfg(unix)]
            Self::Socket(listener) => Client::Socket(listener.accept().await?.0),
        })
    }
}

impl Client {
    /// Waits for the client's half of the TLS handshake, for ever if need be.
    async fn stream(self) -> io::Result<Stream> {
        match self {
            Self::Tcp(tcp, acceptor) => {
                let _ = tcp.set_nodelay(true);
                acceptor.accept(tcp).await
            }
            #[cfg(unix)]
            Self::Socket(stream) => Ok(Box::new(stream)),
        }
    }
}

/// Never ends.
pub(crate) async fn serve(listener: Listener, router: Router, limits: Limits) -> ! {
    let places = Arc::new(Semaphore::new(limits.connections));
    loop {
        let client = match listener.accept().await {
            Ok(client) => client,
            // For example, too many open files: wait for some to close.
            Err(_) => {
                sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        // When all are taken, hang up at once instead of making clients wait.
        let Ok(place) = Arc::clone(&places).try_acquire_owned() else {
            continue;
        };
        let answer = answer(client, router.clone(), limits.patience);
        tokio::spawn(async move {
            let _place = place;
            let _ = timeout(limits.longest_connection(), answer).await;
        });
    }
}

/// One request, one answer. Whatever goes wrong here is the client's own problem.
async fn answer(client: Client, router: Router, patience: Duration) {
    let Ok(Ok(stream)) = timeout(patience, client.stream()).await else {
        return;
    };
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(patience)
        .max_buf_size(LARGEST_HEAD)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, time::Instant};

    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    const PATIENCE: Duration = Duration::from_millis(100);
    const LIMITS: Limits = Limits {
        connections: 1,
        patience: PATIENCE,
        question: Duration::from_secs(1),
    };

    /// A server with a single place. Its pages are as bad as a page can be.
    async fn start() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new()
            .route("/huge", get(async || vec![b'x'; 50_000_000]))
            .route(
                "/late",
                get(async || {
                    sleep(LIMITS.question).await;
                    "news"
                }),
            );
        let listener = Listener::Tcp(listener, Acceptor::plain());
        tokio::spawn(serve(listener, router, LIMITS));
        address
    }

    async fn ask(server: SocketAddr, page: &str) -> TcpStream {
        let mut stream = TcpStream::connect(server).await.unwrap();
        let request = format!("GET {page} HTTP/1.1\r\nhost: x\r\n\r\n");
        let _ = stream.write_all(request.as_bytes()).await;
        stream
    }

    async fn answer_to(server: SocketAddr, page: &str) -> String {
        let mut answer = Vec::new();
        let _ = ask(server, page).await.read_to_end(&mut answer).await;
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// It is not silent, and it is not slow with its request. Only the limit for everything
    /// together ends it.
    #[tokio::test]
    async fn whoever_never_reads_the_answer_loses_the_place() {
        let server = start().await;
        let began = Instant::now();
        let _greedy = ask(server, "/huge").await;
        sleep(PATIENCE).await;
        assert_eq!(answer_to(server, "/none").await, "", "there is one place");
        while !answer_to(server, "/none").await.contains("404") {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "it keeps the place"
            );
            sleep(Duration::from_millis(10)).await;
        }
        assert!(began.elapsed() >= LIMITS.longest_connection() - PATIENCE);
    }

    #[tokio::test]
    async fn a_question_may_take_all_the_time_it_is_given() {
        let answer = answer_to(start().await, "/late").await;
        assert!(answer.ends_with("news"), "{answer:?}");
    }

    /// The contract for devices and the page of the control server name these numbers.
    #[test]
    fn the_limits_are_the_documented_ones() {
        let limits = Limits::default();
        assert_eq!(limits.connections, 900);
        assert_eq!(limits.patience, Duration::from_secs(5));
        assert_eq!(limits.question, Duration::from_secs(25));
        assert_eq!(limits.longest_connection(), Duration::from_secs(45));
    }
}
