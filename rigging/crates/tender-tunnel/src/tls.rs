//! Both ends of the TLS connection, each proving its Tender key in it.

use std::{
    error::Error as StdError,
    fmt::{self, Display, Formatter},
    io,
    sync::Arc,
};

use rigging_stream::ByteStream;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, OtherError, ServerConfig, SignatureAlgorithm,
    SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key},
    pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime, alg_id},
    server::{
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    sign::{CertifiedKey, Signer, SigningKey, public_key_to_spki},
    version::TLS13,
};
use tender_protocol::Key;
use tender_types::{Fingerprint, PublicKey};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

/// What both ends say they speak inside. Another number is another protocol,
/// which neither end takes for this one.
const PROTOCOL: &[u8] = b"tender-tunnel/1";
/// TLS's client must name the server. It isn't sent: the key says who answers.
const UNSENT_NAME: &str = "tender.invalid";

/// What answered did not prove the key expected of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotProven {
    /// The key it gave as its own; `None` when that was the right one, and it
    /// did not prove that it holds it.
    pub answered: Option<Fingerprint>,
}

impl NotProven {
    /// From an error of [`connect`]; `None` for any other failure.
    pub fn from_io(error: &io::Error) -> Option<Self> {
        match error.get_ref()?.downcast_ref()? {
            Error::InvalidCertificate(CertificateError::Other(OtherError(cause))) => cause.downcast_ref().cloned(),
            Error::InvalidCertificate(CertificateError::BadSignature) => Some(Self { answered: None }),
            _ => None,
        }
    }
}

impl Display for NotProven {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match &self.answered {
            Some(answered) => write!(f, "another instance answered: {}", answered.0),
            None => f.write_str("the far end did not prove its key"),
        }
    }
}

impl StdError for NotProven {}

/// The calling end, over `stream`: only `host`'s key may answer.
pub(crate) async fn connect(key: &Key, host: &Fingerprint, stream: ByteStream) -> io::Result<TlsStream<ByteStream>> {
    let name = ServerName::try_from(UNSENT_NAME).map_err(io::Error::other)?;
    let config = client(key, host).map_err(io::Error::other)?;
    let stream = TlsConnector::from(Arc::new(config)).connect(name, stream).await?;
    agreed(stream.get_ref().1.alpn_protocol())?;
    Ok(stream.into())
}

/// The machine's end, and the caller's key, which is proven. Whether it is
/// trusted is for whoever asks for it to decide.
pub(crate) async fn accept(key: &Key, stream: ByteStream) -> io::Result<(TlsStream<ByteStream>, Fingerprint)> {
    let config = server(key).map_err(io::Error::other)?;
    let stream = TlsAcceptor::from(Arc::new(config)).accept(stream).await?;
    let connection = stream.get_ref().1;
    agreed(connection.alpn_protocol())?;
    let caller = connection.peer_certificates().and_then(|keys| keys.first()).ok_or(Error::NoCertificatesPresented);
    let caller = caller.and_then(fingerprint).map_err(io::Error::other)?;
    Ok((stream.into(), caller))
}

/// TLS lets an end name no protocol at all, which isn't this one.
fn agreed(protocol: Option<&[u8]>) -> io::Result<()> {
    match protocol {
        Some(PROTOCOL) => Ok(()),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "the far end speaks another protocol")),
    }
}

// The workspace keeps to ring, which has no post-quantum key exchange and is deprecated for it.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn client(key: &Key, host: &Fingerprint) -> Result<ClientConfig, Error> {
    let provider = provider();
    let verifier = Proven { expected: Some(host.clone()), algorithms: provider.signature_verification_algorithms };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(certified(key))));
    config.alpn_protocols = vec![PROTOCOL.to_vec()];
    config.enable_sni = false;
    // Each connection proves both keys afresh.
    config.resumption = Resumption::disabled();
    Ok(config)
}

fn server(key: &Key) -> Result<ServerConfig, Error> {
    let provider = provider();
    let verifier = Proven { expected: None, algorithms: provider.signature_verification_algorithms };
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(certified(key))));
    config.alpn_protocols = vec![PROTOCOL.to_vec()];
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(config)
}

fn encoded(key: &[u8; 32]) -> SubjectPublicKeyInfoDer<'static> {
    public_key_to_spki(&alg_id::ED25519, key)
}

/// A raw public key goes where TLS has a certificate.
fn certified(key: &Key) -> Arc<CertifiedKey> {
    let public = CertificateDer::from(encoded(&key.public_bytes()).to_vec());
    Arc::new(CertifiedKey::new(vec![public], Arc::new(TenderKey(key.clone()))))
}

/// Whose key the far end gave, if it is one that Tender has.
fn fingerprint(given: &CertificateDer<'_>) -> Result<Fingerprint, Error> {
    let bad = Error::InvalidCertificate(CertificateError::BadEncoding);
    let Some(key) = given.last_chunk::<32>() else { return Err(bad) };
    if encoded(key).as_ref() != given.as_ref() {
        return Err(bad);
    }
    PublicKey::from_bytes(key).fingerprint().ok_or(bad)
}

/// Signs for TLS without the secret leaving [`Key`]. What TLS 1.3 has signed
/// starts with 64 spaces (RFC 8446, section 4.4.3), which nothing else that a
/// Tender key signs does, so neither signature stands for the other.
#[derive(Clone, Debug)]
struct TenderKey(Key);

impl SigningKey for TenderKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered.contains(&SignatureScheme::ED25519).then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }

    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        Some(encoded(&self.0.public_bytes()))
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ED25519
    }
}

impl Signer for TenderKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        if !message.starts_with(&[b' '; 64]) {
            return Err(Error::General("not a TLS 1.3 handshake".into()));
        }
        Ok(self.0.sign(message).to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

/// Takes a raw Ed25519 key that signed this handshake, and with `expected` no
/// key but that one.
#[derive(Debug)]
struct Proven {
    expected: Option<Fingerprint>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Proven {
    fn key(&self, given: &CertificateDer<'_>) -> Result<(), Error> {
        let answered = fingerprint(given)?;
        match &self.expected {
            Some(expected) if expected != &answered => {
                let cause = NotProven { answered: Some(answered) };
                Err(Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(cause)))))
            }
            _ => Ok(()),
        }
    }

    fn signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(key.as_ref()), signed, &self.algorithms)
    }
}

fn no_older_tls() -> Error {
    Error::General("only TLS 1.3 is spoken".into())
}

impl ServerCertVerifier for Proven {
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.key(key).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_older_tls())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signature(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Proven {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(&self, key: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: UnixTime) -> Result<ClientCertVerified, Error> {
        self.key(key).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(no_older_tls())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signature(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex},
        join,
    };

    use super::*;

    const CALLER: [u8; 32] = [2; 32];
    const HOST: [u8; 32] = [1; 32];

    type Ends = (io::Result<TlsStream<ByteStream>>, io::Result<(TlsStream<ByteStream>, Fingerprint)>);

    async fn ends(expected: [u8; 32]) -> Ends {
        let (near, far) = duplex(64 * 1024);
        let (caller, host) = (Key::from_secret(CALLER), Key::from_secret(HOST));
        let expected = Key::from_secret(expected).fingerprint();
        join!(connect(&caller, &expected, Box::new(near)), accept(&host, Box::new(far)))
    }

    // Tender's own Ed25519 keys at both ends, with no certificate.
    #[tokio::test]
    async fn each_end_proves_its_bare_tender_key() {
        let (near, far) = ends(HOST).await;
        let (mut near, (mut far, caller)) = (near.expect("connected"), far.expect("accepted"));
        assert_eq!(caller, Key::from_secret(CALLER).fingerprint());
        near.write_all(b"hello").await.expect("written");
        near.flush().await.expect("flushed");
        let mut came = [0; 5];
        far.read_exact(&mut came).await.expect("read");
        assert_eq!(&came, b"hello");
    }

    #[tokio::test]
    async fn another_key_than_the_one_expected_is_named_and_refused() {
        let (near, far) = ends([9; 32]).await;
        let error = near.err().expect("refused");
        assert_eq!(NotProven::from_io(&error), Some(NotProven { answered: Some(Key::from_secret(HOST).fingerprint()) }));
        assert!(far.is_err());
    }

    // The key signs only what TLS 1.3 signs, never a greeting of Tender's.
    #[test]
    fn nothing_but_a_tls_handshake_is_signed() {
        let key = TenderKey(Key::from_secret(HOST));
        for message in [&b"tender-ssh-v1"[..], b"callertender-ssh-v1", b"DSSEv1 ", b""] {
            key.sign(message).expect_err("not signed");
        }
    }
}
