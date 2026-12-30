//! Making, checking and pinning certificates, against real sockets on this machine.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use meshnet_tls::{
    Acceptor, CERTIFICATE_FILE, Certificate, CertificateError, ClientTls, ConnectError, Connector,
    Fingerprint, KEY_FILE, Stream,
};
use rcgen::{CertificateParams, KeyPair, date_time_ymd};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::ring,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::{ClientHello, ResolvesServerCert},
        sign::CertifiedKey,
    },
};

/// A folder of this test's own. Removed at the end, also when the test fails.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("rt8-tls-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        Self(folder)
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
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
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pinned(fingerprints: &[Fingerprint]) -> Connector {
    Connector::new(&ClientTls::Pinned(fingerprints.to_vec()))
}

/// Both ends of one connection, or why there is none.
async fn meet(
    connector: &Connector,
    acceptor: &Acceptor,
) -> (Result<Stream, ConnectError>, std::io::Result<Stream>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let client = async {
        let tcp = TcpStream::connect(address).await.unwrap();
        connector.connect("127.0.0.1", tcp).await
    };
    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        acceptor.accept(tcp).await
    };
    tokio::join!(client, server)
}

#[tokio::test]
async fn a_pinned_server_is_recognised_and_both_can_talk() {
    let (folder, other) = (Folder::new("talk"), Folder::new("talk-other"));
    let certificate = Certificate::make(&folder).unwrap();
    let other = Certificate::make(&other).unwrap().fingerprint();
    let acceptor = Acceptor::tls(&certificate);
    // The right one may be first or second in the list.
    for pins in [
        [certificate.fingerprint(), other],
        [other, certificate.fingerprint()],
    ] {
        let (client, server) = meet(&pinned(&pins), &acceptor).await;
        let (mut client, mut server) = (client.unwrap(), server.unwrap());
        client.write_all(b"hello").await.unwrap();
        server.write_all(b"hi").await.unwrap();
        let (mut hello, mut hi) = ([0; 5], [0; 2]);
        server.read_exact(&mut hello).await.unwrap();
        client.read_exact(&mut hi).await.unwrap();
        assert_eq!((&hello, &hi), (b"hello", b"hi"));
    }

    let (client, server) = meet(&pinned(&[other]), &acceptor).await;
    assert!(matches!(client, Err(ConnectError::UnknownCertificate)));
    assert!(server.is_err());
    // An empty list trusts nobody, rather than everybody.
    let (client, _) = meet(&pinned(&[]), &acceptor).await;
    assert!(matches!(client, Err(ConnectError::UnknownCertificate)));
}

/// Shows a certificate without caring whether it has the key for it.
struct Impostor(Arc<CertifiedKey>);

impl std::fmt::Debug for Impostor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Impostor")
    }
}

impl ResolvesServerCert for Impostor {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

/// The classic mistake: comparing the certificate, but not asking for a proof that the
/// server owns it. Certificates are public; anyone can copy one.
#[tokio::test]
async fn a_copied_certificate_without_its_key_is_refused() {
    let folder = Folder::new("copied");
    let genuine = Certificate::make(&folder).unwrap().fingerprint();
    let copy = CertificateDer::from_pem_slice(folder.read(CERTIFICATE_FILE).as_bytes()).unwrap();
    let own_key = KeyPair::generate().unwrap().serialize_der();

    #[allow(deprecated)] // see `meshnet_tls::provider`
    let provider = Arc::new(ring::default_provider());
    let own_key = PrivateKeyDer::try_from(own_key).unwrap();
    let own_key = provider.key_provider.load_private_key(own_key).unwrap();
    let pair = CertifiedKey::new(vec![copy.into_owned()], own_key);
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Impostor(Arc::new(pair))));
    let impostor = TlsAcceptor::from(Arc::new(config));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let connector = pinned(&[genuine]);
    let client = async {
        let tcp = TcpStream::connect(address).await.unwrap();
        connector.connect("127.0.0.1", tcp).await
    };
    let server = async {
        let (tcp, _) = listener.accept().await.unwrap();
        impostor.accept(tcp).await
    };
    let (client, server) = tokio::join!(client, server);
    assert!(matches!(client, Err(ConnectError::KeyNotProven)));
    assert!(server.is_err(), "the impostor got a working connection");
}

/// So a pinned relay does not stop working on some day in the future, and a device
/// with a wrong clock can connect.
#[tokio::test]
async fn name_and_dates_of_a_pinned_certificate_do_not_matter() {
    let folder = Folder::new("expired");
    let mut params = CertificateParams::new(["somebody.example".to_owned()]).unwrap();
    params.not_before = date_time_ymd(1980, 1, 1);
    params.not_after = date_time_ymd(1981, 1, 1);
    let key = KeyPair::generate().unwrap();
    let expired = params.self_signed(&key).unwrap();
    fs::create_dir_all(&*folder).unwrap();
    fs::write(folder.join(KEY_FILE), key.serialize_pem()).unwrap();
    fs::write(folder.join(CERTIFICATE_FILE), expired.pem()).unwrap();

    let certificate = Certificate::load(&folder).unwrap();
    let connector = pinned(&[certificate.fingerprint()]);
    let (client, server) = meet(&connector, &Acceptor::tls(&certificate)).await;
    assert!(client.is_ok() && server.is_ok());
}

#[tokio::test]
async fn with_public_ca_a_home_made_certificate_is_refused() {
    let folder = Folder::new("home-made");
    let certificate = Certificate::make(&folder).unwrap();
    let connector = Connector::new(&ClientTls::PublicCa);
    let (client, server) = meet(&connector, &Acceptor::tls(&certificate)).await;
    assert!(matches!(client, Err(ConnectError::NotConfirmed(_))));
    assert!(server.is_err());
}

#[test]
fn the_certificate_is_made_once_and_never_replaced() {
    let folder = Folder::new("once");
    let made = Certificate::load_or_make(&folder).unwrap().fingerprint();
    let files = || (folder.read(KEY_FILE), folder.read(CERTIFICATE_FILE));
    let before = files();
    let again = Certificate::load_or_make(&folder).unwrap().fingerprint();
    assert_eq!((again, files()), (made, before.clone()));
    let error = Certificate::make(&folder).err().unwrap();
    assert!(matches!(error, CertificateError::AlreadyExists(_)));
    assert_eq!(files(), before);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join(KEY_FILE)), 0o600);
    }
}

/// A new pair would lock out every device, and hide what happened.
#[test]
fn if_one_of_the_two_files_is_missing_nothing_is_made() {
    for (missing, present) in [(KEY_FILE, CERTIFICATE_FILE), (CERTIFICATE_FILE, KEY_FILE)] {
        let folder = Folder::new(&format!("half-{missing}"));
        Certificate::make(&folder).unwrap();
        let before = folder.read(present);
        fs::remove_file(folder.join(missing)).unwrap();

        let error = Certificate::load_or_make(&folder).err().unwrap();
        assert!(matches!(error, CertificateError::HalfMissing { .. }));
        let error = error.to_string();
        assert!(
            error.contains(missing) && error.contains(present),
            "{error}"
        );
        // Not even the direct way leaves half a pair behind or touches the other file.
        assert!(Certificate::make(&folder).is_err());
        assert!(!folder.join(missing).exists());
        assert_eq!(folder.read(present), before);
    }
}

#[test]
fn unusable_files_are_refused_without_showing_the_key() {
    let (folder, other) = (Folder::new("unusable"), Folder::new("unusable-other"));
    Certificate::make(&folder).unwrap();
    Certificate::make(&other).unwrap();
    let (key, certificate) = (folder.read(KEY_FILE), folder.read(CERTIFICATE_FILE));
    let secret = key.lines().nth(1).unwrap();
    let refusal = |key: &str, certificate: &str| {
        fs::write(folder.join(KEY_FILE), key).unwrap();
        fs::write(folder.join(CERTIFICATE_FILE), certificate).unwrap();
        let error = Certificate::load(&folder).err().expect("refused");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(&secret[..16]), "{shown}");
        error
    };
    let bad_key = |e| matches!(e, CertificateError::BadKey(_));
    let bad_certificate = |e| matches!(e, CertificateError::BadCertificate(_));

    let mismatch = refusal(&other.read(KEY_FILE), &certificate);
    assert!(matches!(mismatch, CertificateError::Mismatch(..)));
    assert!(bad_key(refusal("", &certificate)));
    assert!(bad_key(refusal(&certificate, &certificate)));
    assert!(bad_key(refusal(&key[..key.len() / 2], &certificate)));
    assert!(bad_key(refusal(
        &key.replace("-----BEGIN", "-----BEGIN\n"),
        &certificate
    )));
    assert!(bad_certificate(refusal(&key, "")));
    assert!(bad_certificate(refusal(&key, &key)));
    assert!(bad_certificate(refusal(
        &key,
        &certificate[..certificate.len() / 2]
    )));
}

/// One TLS key may protect a limited number of records, about 17 million here. A busy
/// relay connection gets there within minutes, and must then change keys by itself.
/// Slow; run it with --release.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "takes a while"]
async fn a_connection_outlives_its_first_key() {
    const RECORDS: u64 = (1 << 24) + (1 << 20);
    let folder = Folder::new("many-records");
    let certificate = Certificate::make(&folder).unwrap();
    let connector = pinned(&[certificate.fingerprint()]);
    let (client, server) = meet(&connector, &Acceptor::tls(&certificate)).await;
    let (mut client, mut server) = (client.unwrap(), server.unwrap());
    let begin = Instant::now();
    let writer = tokio::spawn(async move {
        for number in 0..RECORDS {
            // Every write becomes a record of its own.
            client.write_all(&number.to_be_bytes()).await.unwrap();
        }
        client.flush().await.unwrap();
        client
    });
    let mut buffer = vec![0; 8 * 8192];
    let mut expected = 0;
    while expected < RECORDS {
        let mut filled = server.read(&mut buffer).await.unwrap();
        assert_ne!(filled, 0, "closed after {expected} records");
        while filled % 8 != 0 {
            filled += server.read(&mut buffer[filled..]).await.unwrap();
        }
        for number in buffer[..filled].as_chunks::<8>().0 {
            assert_eq!(u64::from_be_bytes(*number), expected);
            expected += 1;
        }
    }
    writer.await.unwrap();
    println!("{RECORDS} records in {:?}", begin.elapsed());
}
