//! Purser: an HTTP `CONNECT` proxy that ends TLS for the destinations a
//! client's policy names and writes bound credentials onto their requests, so
//! a harness never holds the secrets it uses.
#![cfg(unix)]

pub mod authority;
pub mod config;
mod connector;
mod control;
pub mod drive;
mod lifetime;
mod proxy;
mod registry;
mod terminate;

use std::{fs, io, net::SocketAddr, sync::Arc, time::Duration};

use rigging_http_serve::{Caller, UnixServer};
use rustls::{
    ClientConfig, RootCertStore,
    crypto::{CryptoProvider, ring},
    pki_types::CertificateDer,
    pki_types::pem::PemObject,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::Instant,
};
use uuid::Uuid;

use crate::{authority::Authority, config::Config, lifetime::Lifetime, proxy::Listener, registry::Registry};

/// What every connection shares.
pub(crate) struct Shared {
    pub boot_id: String,
    pub ca_pem: String,
    /// Set to the moment open connections must close once the proxy stops.
    pub stopping: watch::Receiver<Option<Instant>>,
    pub registry: Registry,
    pub authority: Authority,
    /// Offers HTTP/2 and HTTP/1.1.
    pub upstream_tls: Arc<ClientConfig>,
    /// Offers HTTP/1.1 alone, for upgrades.
    pub upstream_h1: Arc<ClientConfig>,
    pub allow_loopback: bool,
}

impl Shared {
    pub fn rules(&self, admission: &registry::Admission) -> connector::Rules {
        connector::Rules { private: admission.private, loopback: self.allow_loopback }
    }
}

/// A running proxy. Dropping it ends it at once; [`Running::stop`] gives open
/// connections the grace.
pub struct Running {
    address: Option<SocketAddr>,
    boot_id: String,
    grace: Duration,
    shutdown: watch::Sender<Option<Instant>>,
    drained: mpsc::Receiver<()>,
    tasks: Vec<JoinHandle<io::Result<()>>>,
}

impl Running {
    // rustls 0.23.48 deprecates ring's provider for lacking post-quantum key exchange; the
    // workspace selects ring and keeps aws-lc-rs out of the graph, so this use is deliberate.
    #[allow(deprecated)]
    pub async fn start(config: &Config) -> io::Result<Self> {
        if config.listen.is_none() && config.proxy_socket.is_none() {
            return Err(io::Error::other("the proxy needs listen, proxy_socket or both"));
        }
        let provider = Arc::new(ring::default_provider());
        let authority = Authority::load(&config.ca_certificate, &config.ca_key, provider.clone())?;
        let upstream = upstream_tls(config, provider)?;
        let upstream_tls = alpn(&upstream, &[b"h2", b"http/1.1"]);
        let upstream_h1 = alpn(&upstream, &[b"http/1.1"]);
        let boot_id = Uuid::new_v4().to_string();
        let (shutdown, stopping) = watch::channel(None);
        let shared = Arc::new(Shared {
            boot_id: boot_id.clone(),
            ca_pem: fs::read_to_string(&config.ca_certificate)?,
            stopping: stopping.clone(),
            registry: Registry::new(config.lease(), config.grace()),
            authority,
            upstream_tls,
            upstream_h1,
            allow_loopback: config.allow_loopback,
        });
        let mut listeners = Vec::new();
        let mut address = None;
        if let Some(listen) = config.listen {
            let listener = TcpListener::bind(listen).await?;
            address = Some(listener.local_addr()?);
            listeners.push(Listener::Tcp(listener));
        }
        if let Some(path) = &config.proxy_socket {
            listeners.push(Listener::Unix(UnixServer::bind(path, 0o600).await?));
        }
        let control = UnixServer::bind(&config.control_socket, 0o600).await?;
        let (drain, drained) = mpsc::channel(1);
        let router = control::router(shared.clone());
        let mut control_stopping = stopping.clone();
        let mut tasks = vec![tokio::spawn(control.serve(router, Caller::<()>::Unix, async move {
            let _ = control_stopping.wait_for(Option::is_some).await;
        }))];
        let lifetime = Lifetime::new(stopping, drain);
        for listener in listeners {
            tasks.push(tokio::spawn(proxy::serve(listener, shared.clone(), lifetime.clone())));
        }
        drop(lifetime);
        Ok(Self { address, boot_id, grace: config.grace(), shutdown, drained, tasks })
    }

    /// The TCP listener's address, when there is one.
    pub fn address(&self) -> Option<SocketAddr> {
        self.address
    }

    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Stops accepting and ends the control API, then waits for open
    /// connections to finish, closing those still open after the grace.
    pub async fn stop(mut self) -> io::Result<()> {
        self.shutdown.send_replace(Some(Instant::now() + self.grace));
        for task in self.tasks {
            task.await.map_err(io::Error::other)??;
        }
        // Every connection's task holds a sender; none is left once all have closed.
        let _ = self.drained.recv().await;
        Ok(())
    }
}

fn upstream_tls(config: &Config, provider: Arc<CryptoProvider>) -> io::Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &config.upstream_roots {
        for certificate in CertificateDer::pem_file_iter(path).map_err(io::Error::other)? {
            roots.add(certificate.map_err(io::Error::other)?).map_err(io::Error::other)?;
        }
    }
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(tls)
}

fn alpn(tls: &ClientConfig, protocols: &[&[u8]]) -> Arc<ClientConfig> {
    let mut tls = tls.clone();
    tls.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    Arc::new(tls)
}
