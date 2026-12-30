//! The server's side: makes a certificate, keeps it in a folder, and notices when the
//! files there are replaced.

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use thiserror::Error;
use tokio::{net::TcpStream, time::sleep};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::{ClientHello, ResolvesServerCert},
        sign::CertifiedKey,
    },
};

use crate::{Fingerprint, Stream, VERSIONS, provider};

pub const KEY_FILE: &str = "tls.key";
pub const CERTIFICATE_FILE: &str = "tls.crt";
/// How often [`Certificate::watch`] looks. Reading two small files costs nothing, and
/// works the same on every operating system.
pub const LOOK_EVERY: Duration = Duration::from_secs(1);

/// No message repeats what is in the key file.
#[derive(Debug, Error)]
pub enum CertificateError {
    #[error(
        "{present} exists, but {missing} does not. Nothing was changed: a new pair would lock out \
         every device that knows the old one. Bring the missing file back from a backup, or, if no \
         device uses this certificate yet, delete {present}"
    )]
    HalfMissing { present: PathBuf, missing: PathBuf },
    #[error("{0} already exists; nothing was changed")]
    AlreadyExists(PathBuf),
    #[error("cannot read {0}: {1}")]
    Unreadable(PathBuf, io::Error),
    #[error("cannot write {0}: {1}")]
    Unwritable(PathBuf, io::Error),
    #[error("{0} does not contain a private key that can be used (PEM format)")]
    BadKey(PathBuf),
    #[error("{0} does not contain a certificate (PEM format)")]
    BadCertificate(PathBuf),
    #[error("{0} and {1} do not belong together")]
    Mismatch(PathBuf, PathBuf),
}

/// The certificate a server shows, with its key. Clones share it, and a replaced one is
/// used by all of them.
#[derive(Clone)]
pub struct Certificate {
    folder: PathBuf,
    /// What [`Self::load`] read, to notice a change from it.
    loaded: Files,
    current: Arc<Current>,
}

impl Certificate {
    /// Makes a new certificate in `folder`, which is created if needed. Existing files
    /// are never replaced.
    pub fn make(folder: &Path) -> Result<Self, CertificateError> {
        let made = rcgen::generate_simple_self_signed(["meshnet".to_owned()])
            .expect("a fixed name and the default algorithm always work");
        create_folder(folder).map_err(|e| CertificateError::Unwritable(folder.to_owned(), e))?;
        let (key_file, certificate_file) = paths(folder);
        write_new(&key_file, &made.signing_key.serialize_pem())?;
        if let Err(error) = write_new(&certificate_file, &made.cert.pem()) {
            // Ours, made a moment ago: half a pair is of no use to anyone.
            let _ = fs::remove_file(&key_file);
            return Err(error);
        }
        Self::load(folder)
    }

    /// Reads and checks both files.
    pub fn load(folder: &Path) -> Result<Self, CertificateError> {
        let (key_file, certificate_file) = paths(folder);
        let read =
            |file: PathBuf| fs::read(&file).map_err(|e| CertificateError::Unreadable(file, e));
        let files = Files {
            key: read(key_file)?,
            certificate: read(certificate_file)?,
        };
        Ok(Self {
            folder: folder.to_owned(),
            current: Arc::new(Current(RwLock::new(files.check(folder)?))),
            loaded: files,
        })
    }

    /// For the start of a server: makes a certificate the first time, and loads it from
    /// then on.
    pub fn load_or_make(folder: &Path) -> Result<Self, CertificateError> {
        let (key_file, certificate_file) = paths(folder);
        let exists = |file: &Path| {
            file.try_exists()
                .map_err(|e| CertificateError::Unreadable(file.to_owned(), e))
        };
        match (exists(&key_file)?, exists(&certificate_file)?) {
            (true, true) => Self::load(folder),
            (false, false) => Self::make(folder),
            (true, false) => Err(CertificateError::HalfMissing {
                present: key_file,
                missing: certificate_file,
            }),
            (false, true) => Err(CertificateError::HalfMissing {
                present: certificate_file,
                missing: key_file,
            }),
        }
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.current.get().cert[0])
    }

    /// Whether the file also holds the certificate of an authority, so that this one
    /// will probably be renewed before long.
    pub fn has_issuer(&self) -> bool {
        self.current.get().cert.len() > 1
    }

    /// Looks at the files again and again. A new pair is used for connections from then
    /// on; open ones stay. If something is wrong with it, the old one stays in use.
    /// `say` gets a line for people in both cases.
    ///
    /// Two files cannot be replaced at the same moment. So a change counts only once two
    /// looks in a row saw the same.
    pub async fn watch(&self, every: Duration, say: impl Fn(String)) {
        let mut handled = Ok(self.loaded.clone());
        let mut previous = handled.clone();
        loop {
            sleep(every).await;
            let seen = Files::read(&self.folder).await;
            if seen == previous && seen != handled {
                handled = seen.clone();
                let checked = seen.as_ref().map_err(String::clone).and_then(|files| {
                    let checked = files.check(&self.folder);
                    checked.map_err(|error| error.to_string())
                });
                match checked {
                    Ok(certificate) => {
                        self.current.set(certificate);
                        say(format!(
                            "new connections now get the certificate {}",
                            self.fingerprint()
                        ));
                    }
                    Err(why) => say(format!(
                        "the changed certificate is not used, the old one stays: {why}"
                    )),
                }
            }
            previous = seen;
        }
    }
}

fn paths(folder: &Path) -> (PathBuf, PathBuf) {
    (folder.join(KEY_FILE), folder.join(CERTIFICATE_FILE))
}

/// What the two files hold, not checked yet. No `Debug`: one of them is secret.
#[derive(Clone, PartialEq, Eq)]
struct Files {
    key: Vec<u8>,
    certificate: Vec<u8>,
}

impl Files {
    async fn read(folder: &Path) -> Result<Self, String> {
        let read = async |file: PathBuf| {
            let bytes = tokio::fs::read(&file).await;
            bytes.map_err(|error| CertificateError::Unreadable(file, error).to_string())
        };
        let (key_file, certificate_file) = paths(folder);
        Ok(Self {
            key: read(key_file).await?,
            certificate: read(certificate_file).await?,
        })
    }

    fn check(&self, folder: &Path) -> Result<Arc<CertifiedKey>, CertificateError> {
        let (key_file, certificate_file) = paths(folder);
        let bad_certificate = || CertificateError::BadCertificate(certificate_file.clone());
        let chain = CertificateDer::pem_slice_iter(&self.certificate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| bad_certificate())?;
        if chain.is_empty() {
            return Err(bad_certificate());
        }
        // The parser's own message can quote a line of the file.
        let bad_key = || CertificateError::BadKey(key_file.clone());
        let key = PrivateKeyDer::from_pem_slice(&self.key).map_err(|_| bad_key())?;
        let key = provider()
            .key_provider
            .load_private_key(key)
            .map_err(|_| bad_key())?;
        let certified = CertifiedKey::new(chain, key);
        match certified.keys_match() {
            Ok(()) => Ok(Arc::new(certified)),
            Err(_) => Err(CertificateError::Mismatch(key_file, certificate_file)),
        }
    }
}

struct Current(RwLock<Arc<CertifiedKey>>);

impl Current {
    // A single pointer is replaced, so it is intact even if somebody panicked meanwhile.
    fn get(&self) -> Arc<CertifiedKey> {
        Arc::clone(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn set(&self, certificate: Arc<CertifiedKey>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = certificate;
    }
}

impl fmt::Debug for Current {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Current(..)")
    }
}

impl ResolvesServerCert for Current {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.get())
    }
}

/// Answers new connections, with or without TLS.
#[derive(Clone)]
pub struct Acceptor(Option<TlsAcceptor>);

impl Acceptor {
    pub fn plain() -> Self {
        Self(None)
    }

    pub fn tls(certificate: &Certificate) -> Self {
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(VERSIONS)
            .expect("ring supports TLS 1.3")
            .with_no_client_auth()
            .with_cert_resolver(certificate.current.clone());
        // Our clients never resume a session; see `Connector`.
        config.send_tls13_tickets = 0;
        Self(Some(TlsAcceptor::from(Arc::new(config))))
    }

    /// Waits for the client's half of the handshake, for ever if need be: set a limit,
    /// and never call this in the loop that accepts connections.
    pub async fn accept(&self, tcp: TcpStream) -> io::Result<Stream> {
        match &self.0 {
            None => Ok(Box::new(tcp)),
            Some(acceptor) => Ok(Box::new(acceptor.accept(tcp).await?)),
        }
    }
}

fn write_new(path: &Path, text: &str) -> Result<(), CertificateError> {
    let mut file = create_private(path).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => CertificateError::AlreadyExists(path.to_owned()),
        _ => CertificateError::Unwritable(path.to_owned(), error),
    })?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|error| {
            let _ = fs::remove_file(path);
            CertificateError::Unwritable(path.to_owned(), error)
        })
}

/// Fails if the file exists. It is private from its first moment.
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn create_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}
