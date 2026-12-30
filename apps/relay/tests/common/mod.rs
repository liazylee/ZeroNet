//! A relay on this computer, and clients that can misbehave.
#![allow(dead_code)] // each test program uses a part of this

use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use meshnet_connectivity::{
    Identity, PeerId,
    relay_protocol::{WELCOME, decode_datagram, encode_datagram, encode_login},
};
use meshnet_relay::{Config, Relay};
use meshnet_tls::{Acceptor, ConnectError, Connector, Stream};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

pub const NAME: &str = "test-relay";
pub type Client = WebSocketStream<Stream>;

pub async fn start(config: Config, acceptor: Acceptor) -> (Relay, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let relay = Relay::new(config);
    let server = relay.clone();
    tokio::spawn(async move { server.serve(listener, acceptor).await });
    (relay, address)
}

/// Connects without TLS and without any help from the real client, so tests can
/// misbehave. Returns `None` if the relay does not welcome us.
pub async fn login(relay: SocketAddr, identity: &Identity, name: &str) -> Option<Client> {
    let tcp = TcpStream::connect(relay).await.ok()?;
    login_over(Box::new(tcp), identity, name).await
}

pub async fn login_over(stream: Stream, identity: &Identity, name: &str) -> Option<Client> {
    let (mut client, _) = client_async("ws://relay/", stream).await.ok()?;
    let challenge = client.next().await?.ok()?.into_data();
    let login = encode_login(identity, name, challenge.as_ref().try_into().unwrap());
    client.send(Message::binary(login)).await.ok()?;
    (client.next().await?.ok()?.into_data() == WELCOME).then_some(client)
}

/// Logs in through TLS with a connector that may have been used before.
pub async fn login_tls(
    relay: SocketAddr,
    connector: &Connector,
    identity: &Identity,
) -> Result<Client, ConnectError> {
    let tcp = TcpStream::connect(relay).await.unwrap();
    let stream = connector.connect("127.0.0.1", tcp).await?;
    Ok(login_over(stream, identity, NAME).await.expect("welcome"))
}

pub async fn receive(client: &mut Client) -> Option<(PeerId, Vec<u8>)> {
    let message = timeout(Duration::from_secs(5), client.next())
        .await
        .expect("in time")?
        .ok()?;
    let (source, payload) = decode_datagram(&message.into_data())?;
    Some((source, payload.to_vec()))
}

pub async fn send(client: &mut Client, to: &Identity, payload: &[u8]) {
    client
        .send(Message::Binary(encode_datagram(&to.id(), payload)))
        .await
        .unwrap();
}

pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let waiting = async {
        while !condition() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap_or_else(|_| panic!("never happened: {what}"));
}

pub async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(10), future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

pub fn people<const N: usize>() -> [Identity; N] {
    std::array::from_fn(|_| Identity::generate())
}

/// A folder of this test's own. Removed at the end, also when the test fails.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("rt8-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        Self(folder)
    }
}

impl std::ops::Deref for Folder {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
