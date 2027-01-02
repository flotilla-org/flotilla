use crate::kit::egress::private;
use drydock_network::HostNetwork;
use drydock_part::{Answer, Program, Reader, carry, crossed};
use drydock_provider::{Bytes, DialError, Network, Request};
use futures::future::BoxFuture;
use http::Response;
use std::{net::IpAddr, sync::Arc, time::Duration};
use url::{Host, Url};

/// What a loaded provider reaches through drydock-host.
#[derive(Clone)]
pub struct Reach(Arc<Inner>);
struct Inner {
    network: HostNetwork,
    allowed: Allowed,
    name: String,
}
enum Allowed {
    /// A native library could open its own sockets anyway.
    Any,
    Public,
    Hosts(Vec<String>),
}
impl Reach {
    pub fn anywhere(name: &str) -> Result<Self, String> {
        Self::new(name, Allowed::Any)
    }
    /// Only `hosts`, wherever they are; or, given none, any host with a public address.
    pub fn limited(name: &str, hosts: Option<Vec<String>>) -> Result<Self, String> {
        Self::new(name, hosts.map_or(Allowed::Public, Allowed::Hosts))
    }
    fn new(name: &str, allowed: Allowed) -> Result<Self, String> {
        Ok(Self(Arc::new(Inner { network: HostNetwork::new()?, allowed, name: name.into() })))
    }
    pub fn name(&self) -> &str {
        &self.0.name
    }
}
impl Inner {
    /// Names the host alone: a URL may hold a secret.
    async fn check(&self, url: &Url) -> Result<(), String> {
        let host = url.host_str().ok_or("a URL without a host")?;
        let refused = |why: &str| Err(format!("provider {} may not reach {host}: {why}", self.name));
        match &self.allowed {
            Allowed::Any => Ok(()),
            Allowed::Hosts(hosts) if hosts.iter().any(|allowed| allowed.eq_ignore_ascii_case(host)) => Ok(()),
            Allowed::Hosts(_) => refused("its settings do not name it"),
            Allowed::Public => {
                let addresses: Vec<IpAddr> = match url.host() {
                    Some(Host::Ipv4(ip)) => vec![ip.into()],
                    Some(Host::Ipv6(ip)) => vec![ip.into()],
                    _ => {
                        let port = url.port_or_known_default().unwrap_or(443);
                        let found = tokio::net::lookup_host((host, port)).await.map_err(|error| format!("looking up {host}: {error}"))?;
                        found.map(|address| address.ip()).collect()
                    }
                };
                match addresses.iter().any(|ip| private(*ip)) {
                    false => Ok(()),
                    true => refused("it has a private address, and its settings do not name it"),
                }
            }
        }
    }
}
type Headers = Vec<(String, Vec<u8>)>;
type Answered<T> = Result<(u16, Headers, T), String>;
fn request(method: &str, url: &str, headers: Headers, content: Option<Vec<u8>>, timeout: Option<u64>) -> Result<Request, String> {
    let url: Url = url.parse().map_err(|_| "not a URL".to_owned())?;
    let mut request = Request::new(method.parse().map_err(|_| "not an HTTP method".to_owned())?, url);
    *request.headers_mut() = crossed(headers)?;
    *request.body_mut() = content.map(Bytes::from);
    *request.timeout_mut() = timeout.map(Duration::from_millis);
    Ok(request)
}
fn answer<T, U>(response: Response<T>, content: impl FnOnce(T) -> U) -> (u16, Headers, U) {
    let headers = response.headers().iter().map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec())).collect();
    (response.status().as_u16(), headers, content(response.into_body()))
}
impl Program for Reach {
    fn fetch(
        &self,
        method: String,
        url: String,
        headers: Headers,
        content: Option<Vec<u8>>,
        timeout_ms: Option<u64>,
    ) -> Answer<Answered<Vec<u8>>> {
        let this = self.0.clone();
        answered(async move {
            let request = request(&method, &url, headers, content, timeout_ms)?;
            this.check(request.url()).await?;
            Ok(answer(this.network.fetch(request).await?, Vec::from))
        })
    }
    fn open(
        &self,
        method: String,
        url: String,
        headers: Headers,
        content: Option<Vec<u8>>,
        timeout_ms: Option<u64>,
    ) -> Answer<Answered<Reader>> {
        let this = self.0.clone();
        answered(async move {
            let request = request(&method, &url, headers, content, timeout_ms)?;
            this.check(request.url()).await?;
            Ok(answer(this.network.open(request).await?, |body| Box::pin(body) as Reader))
        })
    }
    fn websocket(&self, url: String, headers: Headers, outgoing: Reader) -> Answer<Result<Reader, (Option<u16>, String)>> {
        let this = self.0.clone();
        answered(async move {
            let io = |reason: String| (None, reason);
            let url: Url = url.parse().map_err(|_| io("not a URL".into()))?;
            this.check(&url).await.map_err(io)?;
            match this.network.websocket(&url, crossed(headers).map_err(io)?).await {
                Ok(socket) => Ok(carry(socket, outgoing)),
                Err(DialError::Refused { status, body }) => Err((Some(status), body)),
                Err(DialError::Io(reason)) => Err(io(reason)),
            }
        })
    }
}
fn answered<T: Send + 'static, E: Send + 'static>(answer: impl Future<Output = Result<T, E>> + Send + 'static) -> Answer<Result<T, E>> {
    let answer: BoxFuture<'static, _> = Box::pin(answer);
    Box::pin(async { Ok(answer.await) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_provider_reaches_public_addresses_or_the_hosts_its_settings_name() {
        let check = async |reach: &Reach, url: &str| reach.0.check(&url.parse().unwrap()).await;
        let public = Reach::limited("a", None).unwrap();
        check(&public, "https://1.1.1.1/x").await.unwrap();
        check(&public, "https://[2606:4700::1111]/").await.unwrap();
        for own in
            ["127.0.0.1", "10.0.0.1", "169.254.169.254", "100.64.0.1", "[::1]", "[fd00::1]", "[fe80::1]", "[::ffff:192.168.0.1]", "0.0.0.0"]
        {
            let error = check(&public, &format!("https://{own}/?token=secret")).await.unwrap_err();
            assert!(error.contains("private address") && !error.contains("secret"), "{error}");
        }
        assert!(check(&public, "https://localhost/").await.is_err());
        let named = Reach::limited("a", Some(vec!["10.0.0.1".into(), "Api.example".into()])).unwrap();
        check(&named, "https://10.0.0.1/").await.unwrap();
        check(&named, "wss://api.example/").await.unwrap();
        assert!(check(&named, "https://1.1.1.1/").await.unwrap_err().contains("do not name it"));
    }
}
