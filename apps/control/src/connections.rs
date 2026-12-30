//! Accepts connections, and ends those that only cost us something. Anybody who can reach
//! the server can open one, long before we know who it is.

use std::{sync::Arc, time::Duration};

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use meshnet_tls::Acceptor;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::{sleep, timeout},
};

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

/// Never ends.
pub(crate) async fn serve(
    listener: TcpListener,
    acceptor: Acceptor,
    router: Router,
    limits: Limits,
) -> ! {
    let places = Arc::new(Semaphore::new(limits.connections));
    loop {
        let tcp = match listener.accept().await {
            Ok((tcp, _)) => tcp,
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
        let answer = answer(tcp, acceptor.clone(), router.clone(), limits.patience);
        tokio::spawn(async move {
            let _place = place;
            let _ = timeout(limits.longest_connection(), answer).await;
        });
    }
}

/// One request, one answer. Whatever goes wrong here is the client's own problem.
async fn answer(tcp: TcpStream, acceptor: Acceptor, router: Router, patience: Duration) {
    let _ = tcp.set_nodelay(true);
    let Ok(Ok(stream)) = timeout(patience, acceptor.accept(tcp)).await else {
        return;
    };
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(patience)
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
        .await;
}
