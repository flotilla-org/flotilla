//! The CA that mints a leaf for each terminated destination, and the
//! read-the-ClientHello-then-finish-the-handshake step.
//!
//! The leaf certificate settings and the handshake step follow hudsucker
//! 0.25.0 (https://github.com/omjadas/hudsucker), used under its MIT licence:
//!
//! Copyright (c) 2021 Omja Das
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use std::{
    collections::HashMap,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    net::IpAddr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    SanType, SerialNumber, string::Ia5String,
};
use rustls::{
    ServerConfig,
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::{Acceptor, ClientHello},
    sign::{CertifiedKey, SingleCertAndKey},
};
use time::OffsetDateTime;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{LazyConfigAcceptor, server::TlsStream};

const LEAF_DAYS: i64 = 365;
/// Leaves are minted again after half their life.
const LEAF_REUSE: Duration = Duration::from_secs(LEAF_DAYS as u64 * 24 * 60 * 60 / 2);
/// Tolerates a client clock a little behind the proxy's.
const NOT_BEFORE_OFFSET: time::Duration = time::Duration::seconds(60);

pub struct Authority {
    issuer: Issuer<'static, KeyPair>,
    /// One key for every leaf, made at start and never written down.
    leaf_key: KeyPair,
    provider: Arc<CryptoProvider>,
    leaves: Mutex<HashMap<String, (Instant, CertifiedKey)>>,
}

impl Authority {
    pub fn load(certificate: &Path, key: &Path, provider: Arc<CryptoProvider>) -> io::Result<Self> {
        let key = KeyPair::from_pem(&fs::read_to_string(key)?).map_err(|_| io::Error::other("the CA key is not a PEM private key"))?;
        let issuer = Issuer::from_ca_cert_pem(&fs::read_to_string(certificate)?, key)
            .map_err(|_| io::Error::other("the CA certificate is not a PEM certificate for its key"))?;
        let leaf_key = KeyPair::generate().map_err(io::Error::other)?;
        Ok(Self { issuer, leaf_key, provider, leaves: Mutex::default() })
    }

    /// A server configuration presenting a leaf for `host` and offering
    /// `alpn`. Only leaves for destinations a client named are kept, so
    /// names clients choose cannot grow the cache.
    pub fn server_config(&self, host: &str, keep: bool, alpn: Vec<Vec<u8>>) -> io::Result<Arc<ServerConfig>> {
        let leaf = if keep { self.leaf(host)? } else { self.certified(host)? };
        let mut config = ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(SingleCertAndKey::from(leaf)));
        config.alpn_protocols = alpn;
        Ok(Arc::new(config))
    }

    fn leaf(&self, host: &str) -> io::Result<CertifiedKey> {
        if let Some((minted, leaf)) = self.leaves.lock().expect("leaf cache").get(host)
            && minted.elapsed() < LEAF_REUSE
        {
            return Ok(leaf.clone());
        }
        // Minted without the lock held; two connections racing mint twice.
        let leaf = self.certified(host)?;
        self.leaves.lock().expect("leaf cache").insert(host.to_owned(), (Instant::now(), leaf.clone()));
        Ok(leaf)
    }

    fn certified(&self, host: &str) -> io::Result<CertifiedKey> {
        let certificate = self.mint(host)?;
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(self.leaf_key.serialize_der()));
        let key = self.provider.key_provider.load_private_key(key).map_err(io::Error::other)?;
        Ok(CertifiedKey::new(vec![certificate], key))
    }

    fn mint(&self, host: &str) -> io::Result<CertificateDer<'static>> {
        let mut params = CertificateParams::default();
        params.serial_number = Some(SerialNumber::from(random_u64()?));
        let not_before = OffsetDateTime::now_utc() - NOT_BEFORE_OFFSET;
        params.not_before = not_before;
        params.not_after = not_before + time::Duration::days(LEAF_DAYS);
        let mut name = DistinguishedName::new();
        name.push(DnType::CommonName, host);
        params.distinguished_name = name;
        let literal = host.trim_start_matches('[').trim_end_matches(']');
        params.subject_alt_names.push(match literal.parse::<IpAddr>() {
            Ok(address) => SanType::IpAddress(address),
            Err(_) => SanType::DnsName(Ia5String::try_from(host).map_err(|_| io::Error::other("host is not a DNS name"))?),
        });
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let certificate = params.signed_by(&self.leaf_key, &self.issuer).map_err(io::Error::other)?;
        Ok(certificate.into())
    }
}

/// Reads the client's hello, so the leaf can be chosen by the name it asks
/// for, then finishes the handshake with the configuration `choose` returns.
pub async fn accept<IO, F>(io: IO, choose: F) -> io::Result<TlsStream<IO>>
where
    IO: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(&ClientHello<'_>) -> io::Result<Arc<ServerConfig>>,
{
    let start = LazyConfigAcceptor::new(Acceptor::default(), io).await?;
    let config = choose(&start.client_hello())?;
    start.into_stream(config).await
}

/// Writes a new CA's certificate and key (mode 0600) into `directory`, as
/// `ca.pem` and `ca.key`, and returns their paths. A missing directory is
/// made with mode 0700.
pub fn generate(directory: &Path, name: &str) -> io::Result<(PathBuf, PathBuf)> {
    DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    let key = KeyPair::generate().map_err(io::Error::other)?;
    let mut params = CertificateParams::default();
    params.serial_number = Some(SerialNumber::from(random_u64()?));
    let mut subject = DistinguishedName::new();
    subject.push(DnType::CommonName, name);
    params.distinguished_name = subject;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    let not_before = OffsetDateTime::now_utc() - NOT_BEFORE_OFFSET;
    params.not_before = not_before;
    params.not_after = not_before + time::Duration::days(5 * 365);
    let certificate = params.self_signed(&key).map_err(io::Error::other)?;
    let (certificate_path, key_path) = (directory.join("ca.pem"), directory.join("ca.key"));
    fs::write(&certificate_path, certificate.pem())?;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&key_path)?;
    file.write_all(key.serialize_pem().as_bytes())?;
    Ok((certificate_path, key_path))
}

fn random_u64() -> io::Result<u64> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(u64::from_ne_bytes(bytes))
}
