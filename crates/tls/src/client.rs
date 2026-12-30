//! The device's side: opens connections and checks who answers.

use std::{io, mem::discriminant, sync::Arc};

use thiserror::Error;
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    rustls::{
        self, CertificateError, ClientConfig, DigitallySignedStruct, PeerIncompatible,
        RootCertStore, SignatureScheme,
        client::{
            Resumption,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature},
        pki_types::{CertificateDer, ServerName, UnixTime},
    },
};

use crate::{ClientTls, Fingerprint, Stream, VERSIONS, provider};

/// Opens connections the way a [`ClientTls`] says.
#[derive(Clone)]
pub struct Connector(Option<TlsConnector>);

/// Why there is no connection, in words for the person who wrote the config.
#[derive(Debug, Clone, Error)]
pub enum ConnectError {
    #[error("{0:?} is not a host name or an IP address")]
    BadHost(String),
    /// The shown fingerprint is left out on purpose: in an attack it is the
    /// attacker's, and people would copy it.
    #[error(
        "it shows a certificate that is not in `tls`. Either it was given a new one, or something \
         on the way pretends to be it. Compare with the line that the server itself prints when it \
         starts"
    )]
    UnknownCertificate,
    #[error(
        "it shows the right certificate but does not have the key for it: something on the way \
         pretends to be the server"
    )]
    KeyNotProven,
    #[error("no public authority confirms its certificate: {0}")]
    NotConfirmed(CertificateError),
    #[error("it does not speak TLS")]
    NotTls,
    #[error("it hung up when TLS began. Perhaps it runs without TLS, or is full")]
    HungUp,
    #[error("the TLS handshake failed: {0}")]
    Failed(String),
}

impl ConnectError {
    /// Whether both have the same cause. Details such as the time do not count.
    pub fn same_kind(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::NotConfirmed(one), Self::NotConfirmed(two)) => {
                discriminant(one) == discriminant(two)
            }
            _ => discriminant(self) == discriminant(other),
        }
    }
}

impl Connector {
    pub fn new(tls: &ClientTls) -> Self {
        let config = match tls {
            ClientTls::None => return Self(None),
            ClientTls::Pinned(pins) => pinned(pins.clone()),
            ClientTls::PublicCa => confirmed_by(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            }),
        };
        Self::from_config(config)
    }

    fn from_config(mut config: ClientConfig) -> Self {
        // A resumed session skips the certificate. Ours last for hours, so nothing is
        // gained by that, and every single connection should be checked.
        config.resumption = Resumption::disabled();
        Self(Some(TlsConnector::from(Arc::new(config))))
    }

    /// Returns only once the server is known to be the right one, so nothing the
    /// caller writes can reach anybody else. Sets no time limit. `host` is the name or
    /// IP address that `tcp` was opened to.
    pub async fn connect(&self, host: &str, tcp: TcpStream) -> Result<Stream, ConnectError> {
        let Some(connector) = &self.0 else {
            return Ok(Box::new(tcp));
        };
        // In fe80::1%eth0, the end names a network card of this computer. It is not part
        // of the server's address.
        let address = host.split_once('%').map_or(host, |(address, _)| address);
        let name = ServerName::try_from(address.to_owned())
            .map_err(|_| ConnectError::BadHost(host.to_owned()))?;
        match connector.connect(name, tcp).await {
            Ok(tls) => Ok(Box::new(tls)),
            Err(error) => Err(explain(error)),
        }
    }
}

fn explain(error: io::Error) -> ConnectError {
    let cause = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    match cause {
        Some(rustls::Error::InvalidCertificate(why)) => match why {
            CertificateError::ApplicationVerificationFailure => ConnectError::UnknownCertificate,
            CertificateError::BadSignature => ConnectError::KeyNotProven,
            why => ConnectError::NotConfirmed(why.clone()),
        },
        Some(rustls::Error::InvalidMessage(_)) => ConnectError::NotTls,
        None if error.kind() == io::ErrorKind::UnexpectedEof => ConnectError::HungUp,
        _ => ConnectError::Failed(error.to_string()),
    }
}

fn pinned(pins: Vec<Fingerprint>) -> ClientConfig {
    let provider = provider();
    let algorithms = provider.signature_verification_algorithms;
    ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(VERSIONS)
        .expect("ring supports TLS 1.3")
        .dangerous() // rustls's word for "I check the certificate myself"
        .with_custom_certificate_verifier(Arc::new(Pinned { pins, algorithms }))
        .with_no_client_auth()
}

/// The usual check of browsers: name, dates, and a chain to one of `roots`.
fn confirmed_by(roots: RootCertStore) -> ClientConfig {
    ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(VERSIONS)
        .expect("ring supports TLS 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

#[derive(Debug)]
struct Pinned {
    pins: Vec<Fingerprint>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    /// Is it exactly the certificate we expect? Its name and dates would add nothing.
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.pins.contains(&Fingerprint::of(certificate)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    /// Does the server have the certificate's secret key? The certificate itself is
    /// public, so without this check anybody could show a copy of it.
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signature, &self.algorithms)
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(PeerIncompatible::Tls12NotOffered.into())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, date_time_ymd,
    };
    use tokio::net::TcpListener;
    use tokio_rustls::{TlsAcceptor, rustls::ServerConfig, rustls::pki_types::PrivateKeyDer};

    use super::*;

    /// Connects as `ClientTls::PublicCa` does, but trusting an authority of our own: we
    /// cannot get a certificate from a real one. `host` is what the config says, `name`
    /// what the certificate says.
    async fn visit(host: &str, name: &str, until: i32) -> Result<(), ConnectError> {
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let authority = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new([name.to_owned()]).unwrap();
        params.not_after = date_time_ymd(until, 1, 1);
        let certificate = params.signed_by(&key, &authority).unwrap();
        let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(VERSIONS)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], key)
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = TcpStream::connect(listener.local_addr().unwrap());
        let mut roots = RootCertStore::empty();
        roots.add(authority.der().clone()).unwrap();
        let connector = Connector::from_config(confirmed_by(roots));
        let client = async { connector.connect(host, tcp.await.unwrap()).await };
        let server = async {
            let (tcp, _) = listener.accept().await.unwrap();
            TlsAcceptor::from(Arc::new(config)).accept(tcp).await
        };
        let (client, _) = tokio::join!(client, server);
        client.map(drop)
    }

    #[tokio::test]
    async fn a_public_certificate_needs_the_right_name_and_date() {
        visit("relay.example", "relay.example", 4000).await.unwrap();
        visit("192.0.2.1", "192.0.2.1", 4000).await.unwrap();
        visit("2001:db8::1", "2001:db8::1", 4000).await.unwrap();
        visit("fe80::1%eth0", "fe80::1", 4000).await.unwrap();

        let refusal = async |host, name, until| visit(host, name, until).await.unwrap_err();
        let wrong_name = refusal("relay.example", "other.example", 4000).await;
        let expired = refusal("relay.example", "relay.example", 2001).await;
        assert!(matches!(
            wrong_name,
            ConnectError::NotConfirmed(CertificateError::NotValidForNameContext { .. })
        ));
        assert!(matches!(
            expired,
            ConnectError::NotConfirmed(CertificateError::ExpiredContext { .. })
        ));
        // Somebody whose certificate has expired should still hear of an attacker's.
        assert!(!expired.same_kind(&wrong_name));
        let expired_earlier = refusal("relay.example", "relay.example", 2000).await;
        assert!(expired.same_kind(&expired_earlier));
    }
}
