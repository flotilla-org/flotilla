//! Every upstream connection starts here: resolve the name, check each
//! address, and connect to exactly an address that passed, so a name cannot
//! be resolved once for the check and again for the connection.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use tokio::{
    net::TcpStream,
    time::{Instant, timeout},
};

use crate::{proxy::Refusal, registry::Target};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// However many addresses a name has, trying them all stops after this.
const OVERALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Cloud instance metadata, which is never reachable through the proxy.
const METADATA: [IpAddr; 2] =
    [IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254))];

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The client names the destination in its `private` list.
    pub private: bool,
    /// The proxy's configuration lets loopback count as private.
    pub loopback: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Class {
    Public,
    Private,
    Loopback,
    Never,
}

fn classify(address: IpAddr) -> Class {
    let address = address.to_canonical();
    if let Some(embedded) = embedded_v4(address) {
        return classify(IpAddr::V4(embedded));
    }
    if METADATA.contains(&address) || address.is_unspecified() || address.is_multicast() {
        return Class::Never;
    }
    if address.is_loopback() {
        return Class::Loopback;
    }
    let private = match address {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            // "This network" and the reserved 240/4 (with broadcast) are never addresses of a server.
            if a == 0 || a >= 240 {
                return Class::Never;
            }
            v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
        }
        IpAddr::V6(v6) => {
            let segments = v6.segments();
            (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                // Local-use NAT64 (RFC 8215) translates to whatever the site routes.
                || (segments[0] == 0x0064 && segments[1] == 0xff9b && segments[2] == 0x0001)
                // Deprecated site-local, and Teredo, which tunnels to an IPv4 host.
                || (segments[0] & 0xffc0) == 0xfec0
                || (segments[0] == 0x2001 && segments[1] == 0)
        }
    };
    if private { Class::Private } else { Class::Public }
}

/// The IPv4 address inside a well-known NAT64 (`64:ff9b::/96`) or a 6to4
/// (`2002::/16`) address, which reaches that IPv4 host.
fn embedded_v4(address: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(v6) = address else { return None };
    let segments = v6.segments();
    let pair = |high: u16, low: u16| Ipv4Addr::new((high >> 8) as u8, high as u8, (low >> 8) as u8, low as u8);
    if segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
        return Some(pair(segments[6], segments[7]));
    }
    (segments[0] == 0x2002).then(|| pair(segments[1], segments[2]))
}

fn allowed(address: IpAddr, rules: Rules) -> bool {
    match classify(address) {
        Class::Public => true,
        Class::Private => rules.private,
        Class::Loopback => rules.loopback && rules.private,
        Class::Never => false,
    }
}

/// Connects to the first address of `target` that the rules allow and that
/// answers.
pub async fn connect(target: &Target, rules: Rules) -> Result<TcpStream, Refusal> {
    let host = bare(&target.0);
    let resolved: Vec<SocketAddr> = match timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, target.1))).await {
        Ok(Ok(addresses)) => addresses.collect(),
        Ok(Err(_)) => return Err(Refusal::Upstream("dns_error")),
        Err(_) => return Err(Refusal::Upstream("dns_timeout")),
    };
    let candidates: Vec<SocketAddr> = resolved.iter().copied().filter(|address| allowed(address.ip(), rules)).collect();
    if candidates.is_empty() {
        return Err(if resolved.is_empty() { Refusal::Upstream("dns_error") } else { Refusal::Prohibited });
    }
    let mut failure = "destination_unavailable";
    let deadline = Instant::now() + OVERALL_TIMEOUT;
    for address in candidates {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            failure = "connection_timeout";
            break;
        }
        match timeout(CONNECT_TIMEOUT.min(remaining), TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => failure = connect_error(&error),
            Err(_) => failure = "connection_timeout",
        }
    }
    Err(Refusal::Upstream(failure))
}

fn connect_error(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection_refused",
        io::ErrorKind::TimedOut => "connection_timeout",
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => "destination_ip_unroutable",
        _ => "destination_unavailable",
    }
}

/// An IPv6 literal without its brackets.
pub fn bare(host: &str) -> &str {
    host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_classed_by_what_they_reach() {
        for (address, class) in [
            ("8.8.8.8", Class::Public),
            ("2606:4700::1111", Class::Public),
            ("10.1.2.3", Class::Private),
            ("172.20.0.1", Class::Private),
            ("192.168.1.1", Class::Private),
            ("100.100.1.1", Class::Private),
            ("169.254.1.1", Class::Private),
            ("fd12::1", Class::Private),
            ("fe80::1", Class::Private),
            ("127.0.0.1", Class::Loopback),
            ("::1", Class::Loopback),
            ("::ffff:127.0.0.1", Class::Loopback),
            ("169.254.169.254", Class::Never),
            ("::ffff:169.254.169.254", Class::Never),
            ("fd00:ec2::254", Class::Never),
            ("0.0.0.0", Class::Never),
            ("0.1.2.3", Class::Never),
            ("240.0.0.1", Class::Never),
            ("255.255.255.255", Class::Never),
            ("192.0.0.8", Class::Private),
            ("198.18.0.1", Class::Private),
            ("64:ff9b::a01:203", Class::Private),
            ("64:ff9b::808:808", Class::Public),
            ("64:ff9b:1::1", Class::Private),
            ("2002:a9fe:a9fe::1", Class::Never),
            ("2002:808:808::1", Class::Public),
            ("fec0::1", Class::Private),
            ("2001:0:4136:e378::1", Class::Private),
            ("2001:db9::1", Class::Public),
            ("100.63.255.255", Class::Public),
            ("100.64.0.0", Class::Private),
            ("100.127.255.255", Class::Private),
            ("100.128.0.0", Class::Public),
            ("198.17.255.255", Class::Public),
            ("198.19.255.255", Class::Private),
            ("198.20.0.0", Class::Public),
            ("::ffff:10.0.0.1", Class::Private),
            ("64:ff9b::a9fe:a9fe", Class::Never),
        ] {
            assert_eq!(classify(address.parse().expect("address")), class, "{address}");
        }
    }
}
