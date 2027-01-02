//! Guest capture only: destination policy belongs to the upstream and the kind.
use crate::streams::Outward;
use crate::{ByteStream, CA_PATH, Egress, PROXY_PORT, invalid};
use hickory_proto::{
    op::{Message, MessageType, ResponseCode},
    rr::{RData, Record, RecordType, rdata::A},
};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
};

const CAPTURE_PORT: u16 = 15001;
const DNS_PORT: u16 = 1053;
pub(crate) const SOCKET_MARK: u32 = 0x647279;
const TTL: u32 = 30;
const LEASE_SECONDS: u64 = 60;
const FIRST: u32 = u32::from_be_bytes([198, 18, 0, 0]);
const CAPACITY: u32 = 1 << 17;
const MAX_CONNECTIONS: usize = 128;

/// The ports capture listens on. A vessel's redirects deliver to the fixed
/// defaults; a stand-in vessel, whose guest is the test host, takes ports
/// that are free there instead, so agents beside each other can capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapturePorts {
    /// Where redirected TCP arrives, on both families.
    pub capture: u16,
    /// The explicit proxy on 127.0.0.1, as `HTTPS_PROXY` names it.
    pub proxy: u16,
    /// Where redirected DNS arrives, over TCP and UDP.
    pub dns: u16,
}
impl Default for CapturePorts {
    fn default() -> Self {
        Self { capture: CAPTURE_PORT, proxy: PROXY_PORT, dns: DNS_PORT }
    }
}
impl CapturePorts {
    /// Whether an outward forward on `port` would take one of these.
    pub(crate) fn reserves(&self, port: u16) -> bool {
        [self.dns, self.capture, self.proxy].contains(&port)
    }
}
/// Three distinct ports of this host that are nobody else's while this lives,
/// for a stand-in vessel's agent.
///
/// Each is held by a TCP socket that never listens. It has `SO_REUSEADDR`, as the
/// agent's own listeners do, which Linux lets bind beside it; the OS gives the
/// port to no one who asks for any, and another claim is refused it. UDP has no
/// such sharing, so the ports are outside the range the OS gives out from.
#[derive(Debug)]
pub struct ClaimedPorts {
    pub ports: CapturePorts,
    _held: [socket2::Socket; 3],
}
impl ClaimedPorts {
    pub fn new() -> io::Result<Self> {
        let mut candidates = unassigned_ports();
        let mut next = |udp: bool| {
            for port in candidates.by_ref() {
                match claim(port, udp) {
                    Ok(held) => return Ok((port, held)),
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(io::ErrorKind::AddrInUse, "every port to claim is in use"))
        };
        let (capture, held_capture) = next(false)?;
        let (proxy, held_proxy) = next(false)?;
        let (dns, held_dns) = next(true)?;
        Ok(Self { ports: CapturePorts { capture, proxy, dns }, _held: [held_capture, held_proxy, held_dns] })
    }
}

/// The ports below those the OS gives to sockets that ask for any, each once, starting
/// anywhere, so that one just let go is seldom the next taken.
fn unassigned_ports() -> impl Iterator<Item = u16> {
    const FIRST_PORT: u16 = 10_000;
    let range = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").unwrap_or_default();
    let assigned = range.split_whitespace().next().and_then(|first| first.parse().ok()).unwrap_or(32_768);
    // A host that gives out nearly all of them leaves none to choose.
    let end = if assigned > FIRST_PORT + 1_000 { assigned } else { u16::MAX };
    let start = FIRST_PORT + (getrandom::u32().unwrap_or_else(|_| std::process::id()) % u32::from(end - FIRST_PORT)) as u16;
    (start..end).chain(FIRST_PORT..start)
}

/// Holds `port` over TCP on every address, once nothing has it there nor, where asked, over UDP.
fn claim(port: u16, udp: bool) -> io::Result<socket2::Socket> {
    use socket2::{Domain, Socket, Type};
    let bound = |kind: Type| -> io::Result<Socket> {
        let (socket, address) = match Socket::new(Domain::IPV6, kind, None) {
            Ok(socket) => {
                socket.set_only_v6(false)?;
                (socket, SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)))
            }
            Err(error) if without_ipv6(&error) => (Socket::new(Domain::IPV4, kind, None)?, SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))),
            Err(error) => return Err(error),
        };
        socket.bind(&address.into())?;
        Ok(socket)
    };
    let held = bound(Type::STREAM)?;
    // Only now: a socket that binds with it is let in beside another claim.
    held.set_reuse_address(true)?;
    if udp {
        bound(Type::DGRAM)?;
    }
    Ok(held)
}

/// How long an upstream may take to answer a CONNECT before the connection fails.
const CONNECT_RESPONSE_DEADLINE: Duration = Duration::from_secs(30);
const MAX_DNS_QUERY: usize = 4096;
/// The tools layer's nft first, then the image's own.
const NFT: [&str; 4] = ["/opt/drydock/bin/nft", "/usr/sbin/nft", "/sbin/nft", "/usr/bin/nft"];

/// Bounded fake IPv4 pool. A live lease is stable; expired slots are reusable.
/// Expiry is checked on reverse lookup too, so stale addresses never name a new
/// destination until explicitly allocated again by DNS.
#[derive(Default)]
struct FakeDns {
    names: HashMap<String, Ipv4Addr>,
    leases: HashMap<Ipv4Addr, (String, Instant)>,
    next: u32,
    expiries: BTreeSet<(Instant, Ipv4Addr)>,
}
impl FakeDns {
    fn allocate(&mut self, name: &str, now: Instant) -> io::Result<Ipv4Addr> {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        // DNS permits arbitrary label octets; CONNECT authorities do not. Keep
        // common private/service names, but reject URL delimiters and escapes.
        if name.is_empty()
            || name.len() > 253
            || name.split('.').any(|label| {
                label.is_empty() || label.len() > 63 || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        {
            return Err(invalid("DNS name is not a CONNECT hostname"));
        }
        let expires = now + Duration::from_secs(LEASE_SECONDS);
        if let Some(&address) = self.names.get(&name) {
            let lease = self.leases.get_mut(&address).unwrap();
            self.expiries.remove(&(lease.1, address));
            lease.1 = expires;
            self.expiries.insert((expires, address));
            return Ok(address);
        }
        // The index contains one entry per lease, even after renewals. Looking
        // at its first entry avoids scanning the entire pool while holding the
        // shared DNS mutex. Allocation, renewal and exhaustion inspect/update
        // the ordered index in O(log pool size), rather than walking all leases.
        let address = if let Some(&(expiry, address)) = self.expiries.first().filter(|(expiry, _)| *expiry <= now) {
            self.expiries.remove(&(expiry, address));
            let (old, _) = self.leases.remove(&address).unwrap();
            self.names.remove(&old);
            address
        } else if self.leases.len() < CAPACITY as usize {
            let address = Ipv4Addr::from(FIRST + self.next);
            self.next = (self.next + 1) % CAPACITY;
            address
        } else {
            return Err(io::Error::new(io::ErrorKind::AddrNotAvailable, "fake DNS pool exhausted"));
        };
        self.names.insert(name.clone(), address);
        self.leases.insert(address, (name, expires));
        self.expiries.insert((expires, address));
        Ok(address)
    }
    fn reverse(&self, address: Ipv4Addr, now: Instant) -> Option<&str> {
        self.leases.get(&address).filter(|(_, expiry)| *expiry > now).map(|(name, _)| name.as_str())
    }
    fn answer(&mut self, bytes: &[u8], now: Instant) -> io::Result<Vec<u8>> {
        let request = Message::from_vec(bytes).map_err(invalid)?;
        if request.message_type() != MessageType::Query || request.queries().len() != 1 {
            return Err(invalid("expected one DNS question"));
        }
        let mut reply = Message::new();
        reply
            .set_id(request.id())
            .set_message_type(MessageType::Response)
            .set_op_code(request.op_code())
            .set_recursion_desired(request.recursion_desired())
            .set_recursion_available(true);
        let query = &request.queries()[0];
        reply.add_query(query.clone());
        // IPv6-only clients get NODATA, never a real address or a bypass. Other
        // records (including HTTPS/SVCB hints) likewise cannot reveal real IPs.
        if query.query_type() == RecordType::A {
            match self.allocate(&query.name().to_ascii(), now) {
                Ok(address) => {
                    reply.add_answer(Record::from_rdata(query.name().clone(), TTL, RData::A(A(address))));
                }
                Err(_) => {
                    reply.set_response_code(ResponseCode::ServFail);
                }
            }
        }
        reply.to_vec().map_err(invalid)
    }
    fn authority(&self, destination: SocketAddr, now: Instant) -> io::Result<String> {
        let host = match destination.ip() {
            IpAddr::V4(ip) if u32::from(ip).wrapping_sub(FIRST) < CAPACITY => {
                self.reverse(ip, now).ok_or_else(|| invalid("unknown or expired fake address"))?.to_owned()
            }
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        Ok(format!("{host}:{}", destination.port()))
    }
}

/// A connection to the egress upstream: an outward connection drydockd
/// claims, closed if it is not claimed within the claim deadline.
pub(crate) async fn upstream(outward: &Outward, id: String) -> io::Result<ByteStream> {
    outward.open(&id).await
}

/// Why an upstream refused a CONNECT: its status line, and its
/// `Proxy-Status` (RFC 9209) when it gave one, which names the policy.
#[derive(Debug)]
pub(crate) struct Refused {
    pub status: String,
    pub proxy_status: Option<String>,
}
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "upstream refused CONNECT: {}", self.status)?;
        if let Some(reason) = &self.proxy_status {
            write!(f, " (Proxy-Status: {reason})")?;
        }
        Ok(())
    }
}
impl std::error::Error for Refused {}

// Read exactly the CONNECT response head, leaving any coalesced tunnel bytes
// in the stream. Never send application bytes until the upstream accepts.
// A CONNECT upstream must send its final 2xx response directly; interim 1xx
// replies are deliberately rejected rather than treated as tunnel acceptance.
// A refusal is ConnectionRefused carrying [`Refused`].
pub(crate) async fn connect(remote: &mut ByteStream, authority: &str, credential: Option<&Credential>) -> io::Result<()> {
    if authority.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) {
        return Err(invalid("invalid CONNECT authority"));
    }
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(credential) = credential {
        request.push_str(&credential.header());
    }
    request.push_str("\r\n");
    remote.write_all(request.as_bytes()).await?;
    let head = tokio::time::timeout(CONNECT_RESPONSE_DEADLINE, read_head(remote, "CONNECT response"))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "CONNECT response timed out"))??;
    let mut lines = head.split(|b| *b == b'\n').map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    let line = lines.next().unwrap_or_default();
    let mut fields = line.split(|b| *b == b' ');
    let version = fields.next().unwrap_or_default();
    let status = fields.next().unwrap_or_default();
    if !matches!(version, b"HTTP/1.0" | b"HTTP/1.1") || status.len() != 3 || status[0] != b'2' || !status.iter().all(u8::is_ascii_digit) {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).chars().filter(|c| !c.is_control()).take(512).collect::<String>();
        let proxy_status = lines.find_map(|line| {
            let (name, value) = line.split_at(line.iter().position(|b| *b == b':')?);
            name.eq_ignore_ascii_case(b"proxy-status").then(|| text(&value[1..]).trim().to_owned())
        });
        let status = text(line.splitn(2, |b| *b == b' ').nth(1).unwrap_or(line));
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, Refused { status, proxy_status }));
    }
    Ok(())
}

/// A message head, byte by byte so nothing after it is consumed.
async fn read_head(stream: &mut (impl tokio::io::AsyncRead + Unpin), what: &str) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() == 16384 {
            return Err(invalid(format!("oversized {what}")));
        }
        head.push(stream.read_u8().await?);
    }
    Ok(head)
}

/// The upstream's client credential, as `user:secret`.
pub(crate) struct Credential(String);
impl Credential {
    /// Read for each connection, so a replaced file applies to the next one.
    pub(crate) async fn read(path: &std::path::Path) -> io::Result<Self> {
        let text = tokio::fs::read_to_string(path)
            .await
            .map_err(|e| io::Error::new(e.kind(), format!("read the upstream credential {}: {e}", path.display())))?;
        Self::parse(&text, path)
    }
    fn parse(text: &str, path: &std::path::Path) -> io::Result<Self> {
        let text = text.trim_end_matches(['\r', '\n']);
        if !drydock_protocol::is_proxy_credential(text) {
            return Err(invalid(format!("the upstream credential {} is not one user:secret line", path.display())));
        }
        Ok(Self(text.to_owned()))
    }
    fn header(&self) -> String {
        use base64::Engine as _;
        format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

/// An explicit-proxy client's CONNECT head with its own Proxy-Authorization
/// replaced by `credential`. Only CONNECT is accepted, so every request the
/// upstream sees carries the credential. A refusal is its status and body.
fn authorized(head: &[u8], credential: &Credential) -> Result<Vec<u8>, (&'static str, &'static str)> {
    let lines: Vec<&[u8]> =
        head.strip_suffix(b"\r\n\r\n").unwrap_or(head).split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l)).collect();
    // An upstream that ends a line at a lone CR would find a header hidden
    // after one, the client's own credential among them.
    if lines.iter().any(|line| line.contains(&b'\r') || line.contains(&0)) {
        return Err(("400 Bad Request", "a request head may not hold a bare CR or NUL\n"));
    }
    let mut lines = lines.into_iter();
    let request = lines.next().unwrap_or_default();
    // Methods are case-sensitive (RFC 9110), so only this exact form passes.
    if !request.starts_with(b"CONNECT ") {
        return Err(("405 Method Not Allowed", "drydock's egress proxy carries CONNECT only\n"));
    }
    let mut out = Vec::with_capacity(head.len() + 64);
    out.extend_from_slice(request);
    out.extend_from_slice(b"\r\n");
    let mut dropping = false;
    for line in lines {
        // A line led by whitespace continues the header before it (obs-fold),
        // so it goes wherever that header went.
        if line.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            if dropping {
                continue;
            }
        } else {
            let name = line.split(|b| *b == b':').next().unwrap_or_default();
            dropping = name.trim_ascii().eq_ignore_ascii_case(b"proxy-authorization");
            if dropping {
                continue;
            }
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(credential.header().as_bytes());
    out.extend_from_slice(b"\r\n");
    Ok(out)
}

/// Relay an explicit-proxy client to the upstream, its CONNECT head
/// rewritten when there is a credential; the upstream answers it directly.
async fn explicit(mut stream: ByteStream, mut remote: ByteStream, credential: Option<&Credential>) -> io::Result<()> {
    if let Some(credential) = credential {
        let head = read_head(&mut stream, "proxy request").await?;
        match authorized(&head, credential) {
            Ok(head) => remote.write_all(&head).await?,
            Err((status, body)) => {
                let reply =
                    format!("HTTP/1.1 {status}\r\nAllow: CONNECT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                return stream.write_all(reply.as_bytes()).await;
            }
        }
    }
    tokio::io::copy_bidirectional(&mut stream, &mut remote).await?;
    Ok(())
}

async fn bridge(mut stream: ByteStream, mut remote: ByteStream, authority: &str, credential: Option<&Credential>) -> io::Result<()> {
    connect(&mut remote, authority, credential).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut remote).await?;
    Ok(())
}

#[derive(Clone)]
struct CaptureState {
    outward: Arc<Outward>,
    upstream: Arc<Mutex<Egress>>,
    map: Arc<Mutex<FakeDns>>,
    slots: Arc<tokio::sync::Semaphore>,
    rejected: Arc<std::sync::atomic::AtomicU64>,
}
impl CaptureState {
    fn try_slot(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self.slots.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(_) => {
                let count = self.rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1);
                // Log the first refusal and powers of two: saturation remains
                // observable without producing one warning per connection.
                if count.is_power_of_two() {
                    tracing::warn!(rejected_connections = count, "egress connection budget exhausted");
                }
                None
            }
        }
    }
}

async fn serve_connection(stream: TcpStream, passthrough: bool, state: CaptureState) -> io::Result<()> {
    let authority =
        if passthrough { None } else { Some(state.map.lock().unwrap().authority(original_destination(&stream)?, Instant::now())?) };
    let egress = state.upstream.lock().unwrap().clone();
    forward(Box::new(stream), authority, egress, &state.outward).await
}

/// One guest connection to the upstream: a captured one to `authority`, or
/// an explicit-proxy client's without one.
async fn forward(stream: ByteStream, authority: Option<String>, egress: Egress, outward: &Outward) -> io::Result<()> {
    let credential = match &egress.authorization {
        Some(path) => Some(Credential::read(path).await?),
        None => None,
    };
    let remote = upstream(outward, egress.upstream).await?;
    match authority {
        Some(authority) => bridge(stream, remote, &authority, credential.as_ref()).await,
        None => explicit(stream, remote, credential.as_ref()).await,
    }
}

async fn serve_capture(listener: TcpListener, passthrough: bool, state: CaptureState) {
    let mut streams = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            Some(_) = streams.join_next(), if !streams.is_empty() => continue,
            accepted = listener.accept() => accepted,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "egress accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Accept and immediately close overflow rather than retaining more
        // sockets or blocking the listener on a permit. All TCP listeners share
        // this budget, leaving descriptor headroom for the control path.
        let Some(permit) = state.try_slot() else {
            continue;
        };
        let state = state.clone();
        streams.spawn(async move {
            let _permit = permit;
            if let Err(error) = serve_connection(stream, passthrough, state).await {
                tracing::warn!(%error, "egress stream failed");
            }
        });
    }
}

async fn dns_exchange(stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin), map: &Mutex<FakeDns>) -> io::Result<()> {
    let length = stream.read_u16().await?;
    if usize::from(length) > MAX_DNS_QUERY {
        return Err(invalid("oversized DNS query"));
    }
    let mut bytes = vec![0; length.into()];
    stream.read_exact(&mut bytes).await?;
    let answer = map.lock().unwrap().answer(&bytes, Instant::now())?;
    stream.write_u16(answer.len() as u16).await?;
    stream.write_all(&answer).await
}

async fn dns_connection(
    mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    map: Arc<Mutex<FakeDns>>,
    idle: Duration,
) -> io::Result<()> {
    loop {
        tokio::time::timeout(idle, dns_exchange(&mut stream, &map))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DNS TCP query timed out"))??;
    }
}

async fn serve_dns_tcp(listener: TcpListener, state: CaptureState) {
    let mut streams = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            Some(_) = streams.join_next(), if !streams.is_empty() => continue,
            accepted = listener.accept() => accepted,
        };
        let stream = match accepted {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "fake DNS TCP accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Some(permit) = state.try_slot() else {
            continue;
        };
        let map = state.map.clone();
        streams.spawn(async move {
            let _permit = permit;
            let _ = dns_connection(stream, map, Duration::from_secs(30)).await;
        });
    }
}

async fn serve_dns_udp(socket: UdpSocket, map: Arc<Mutex<FakeDns>>) {
    let mut buffer = [0; MAX_DNS_QUERY];
    loop {
        match socket.recv_from(&mut buffer).await {
            Ok((n, peer)) => {
                let answer = map.lock().unwrap().answer(&buffer[..n], Instant::now());
                if let Ok(answer) = answer {
                    let _ = socket.send_to(&answer, peer).await;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "fake DNS receive failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

pub(crate) struct Capture {
    tasks: JoinSet<()>,
    upstream: Arc<Mutex<Egress>>,
    #[cfg(all(test, target_os = "linux"))]
    dns_address: SocketAddr,
    #[cfg(all(test, target_os = "linux"))]
    proxy_address: SocketAddr,
    #[cfg(all(test, target_os = "linux"))]
    capture_address: SocketAddr,
    #[cfg(all(test, target_os = "linux"))]
    slots: Arc<tokio::sync::Semaphore>,
}
impl Capture {
    /// Bind all listeners before changing global guest state. Dropping a refused
    /// preparation releases every listener and connection task.
    pub(crate) async fn prepare(outward: Arc<Outward>, egress: Egress, ports: CapturePorts) -> io::Result<Self> {
        let CapturePorts { capture: capture_port, proxy: proxy_port, dns: dns_port } = ports;
        if !cfg!(target_os = "linux") {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "egress capture is Linux-only"));
        }
        let tcp = dual_listener(capture_port)?;
        #[cfg(all(test, target_os = "linux"))]
        let capture_address = SocketAddr::from((Ipv4Addr::LOCALHOST, tcp.local_addr()?.port()));
        let explicit = TcpListener::bind((Ipv4Addr::LOCALHOST, proxy_port)).await?;
        let dns_tcp = dual_listener(dns_port)?;
        let dns_port = dns_tcp.local_addr()?.port();
        #[cfg(all(test, target_os = "linux"))]
        let proxy_address = explicit.local_addr()?;
        // Bound where the output hook's redirect delivers (each family's
        // loopback), not to the wildcard: a UDP reply leaves from the bound
        // address, and only one from the address the query was redirected to
        // is mapped back to the resolver the client asked. A reply from the
        // vessel's own address is dropped by a connected socket, as glibc's
        // is. A vessel without IPv6 (disabled, or a kernel built without it)
        // has no ::1 to bind, nor IPv6 queries.
        let mut dns_udp = vec![UdpSocket::bind((Ipv4Addr::LOCALHOST, dns_port)).await?];
        match UdpSocket::bind((std::net::Ipv6Addr::LOCALHOST, dns_port)).await {
            Ok(socket) => dns_udp.push(socket),
            Err(error) if error.kind() == io::ErrorKind::AddrNotAvailable || without_ipv6(&error) => {}
            Err(error) => return Err(error),
        }
        let map = Arc::new(Mutex::new(FakeDns::default()));
        let upstream = Arc::new(Mutex::new(egress));
        let state = CaptureState {
            outward,
            upstream: upstream.clone(),
            map: map.clone(),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS)),
            rejected: Arc::default(),
        };
        let mut tasks = JoinSet::new();
        tasks.spawn(serve_capture(tcp, false, state.clone()));
        tasks.spawn(serve_capture(explicit, true, state.clone()));
        tasks.spawn(serve_dns_tcp(dns_tcp, state.clone()));
        for socket in dns_udp {
            tasks.spawn(serve_dns_udp(socket, map.clone()));
        }
        Ok(Self {
            tasks,
            upstream,
            #[cfg(all(test, target_os = "linux"))]
            dns_address: (Ipv4Addr::LOCALHOST, dns_port).into(),
            #[cfg(all(test, target_os = "linux"))]
            proxy_address,
            #[cfg(all(test, target_os = "linux"))]
            capture_address,
            #[cfg(all(test, target_os = "linux"))]
            slots: state.slots,
        })
    }
    pub(crate) async fn stop(mut self) {
        self.tasks.shutdown().await;
    }
    pub(crate) fn set_upstream(&self, egress: Egress) {
        *self.upstream.lock().unwrap() = egress;
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.tasks.abort_all();
    }
}

/// A kernel built without IPv6 refuses IPv6 sockets outright.
fn without_ipv6(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::EAFNOSUPPORT)
}

fn dual_listener(port: u16) -> io::Result<TcpListener> {
    let socket = match tokio::net::TcpSocket::new_v6() {
        Err(error) if without_ipv6(&error) => {
            let socket = tokio::net::TcpSocket::new_v4()?;
            socket.set_reuseaddr(true)?;
            socket.bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
            return socket.listen(128);
        }
        socket => socket?,
    };
    socket.set_reuseaddr(true)?;
    // Linux's default is dual-stack; explicitly set it for hosts overriding
    // bindv6only, so IPv4 redirected SYNs also reach this listener.
    socket2::SockRef::from(&socket).set_only_v6(false)?;
    socket.bind(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)))?;
    socket.listen(128)
}

#[cfg(target_os = "linux")]
fn original_destination(stream: &TcpStream) -> io::Result<SocketAddr> {
    let socket = socket2::SockRef::from(stream);
    // IPv4 connections on the dual-stack listener use SOL_IP; native IPv6 uses
    // SOL_IPV6. Both conntrack families use original-destination option 80.
    let address = if stream.peer_addr()?.ip().to_canonical().is_ipv4() { socket.original_dst_v4()? } else { socket.original_dst_v6()? };
    address.as_socket().ok_or_else(|| invalid("invalid original destination family"))
}
#[cfg(not(target_os = "linux"))]
fn original_destination(_: &TcpStream) -> io::Result<SocketAddr> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "egress capture is Linux-only"))
}

/// The capture table for this state: empty without egress, else redirects
/// with exemptions for agent sockets, the proxy, loopback forward listeners
/// and, after DNS, all loopback.
pub(crate) fn rules(egress: bool, exempt: &[SocketAddr], ports: CapturePorts) -> String {
    // add is idempotent, flush + rebuild are a single nft transaction. Agent
    // sockets carry SO_MARK; a child with the same uid receives no exemption.
    let mut rules = String::from("add table inet drydock_egress\nflush table inet drydock_egress\n");
    if !egress {
        return rules;
    }
    rules.push_str(concat!("add chain inet drydock_egress output { ", "type nat hook output priority -100; policy accept; }\n",));
    rules.push_str(&format!("add rule inet drydock_egress output meta mark {SOCKET_MARK} return\n"));
    rules.push_str(&format!("add rule inet drydock_egress output ip daddr 127.0.0.1 tcp dport {} return\n", ports.proxy));
    for addr in exempt {
        let family = if addr.is_ipv4() { "ip" } else { "ip6" };
        rules.push_str(&format!("add rule inet drydock_egress output {family} daddr {} tcp dport {} return\n", addr.ip(), addr.port()));
    }
    rules.push_str(&format!(
        concat!(
            "add rule inet drydock_egress output udp dport 53 redirect to :{dns_port}\n",
            "add rule inet drydock_egress output tcp dport 53 redirect to :{dns_port}\n",
            // Loopback never leaves the vessel, so a local server is reached
            // directly; DNS, above, is still the agent's whatever resolver
            // address (127.0.0.11, 127.0.0.53) a vessel names.
            "add rule inet drydock_egress output ip daddr 127.0.0.0/8 return\n",
            "add rule inet drydock_egress output ip6 daddr ::1 return\n",
            "add rule inet drydock_egress output meta l4proto tcp redirect to :{capture_port}\n",
        ),
        dns_port = ports.dns,
        capture_port = ports.capture,
    ));
    rules
}

/// The roots the vessel trusts without capture: its own system store, or the
/// bundled public roots where it has none. Capture's CA is added to these,
/// never put in their place: an upstream that tunnels a destination instead
/// of terminating it passes on that destination's own certificate.
pub(crate) fn public_roots() -> Vec<rustls::pki_types::CertificateDer<'static>> {
    let native = rustls_native_certs::load_native_certs().certs;
    let (usable, _) = rustls::RootCertStore::empty().add_parsable_certificates(native.iter().cloned());
    if usable == 0 { webpki_root_certs::TLS_SERVER_ROOT_CERTS.to_vec() } else { native }
}

/// The CA file for guest processes: `ca`, then the vessel's public roots.
pub(crate) fn trust_bundle(ca: &str) -> String {
    use base64::Engine as _;
    let mut bundle = ca.trim_end().to_owned();
    for root in public_roots() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(root.as_ref());
        bundle.push_str("\n-----BEGIN CERTIFICATE-----\n");
        for line in encoded.as_bytes().chunks(64) {
            bundle.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
            bundle.push('\n');
        }
        bundle.push_str("-----END CERTIFICATE-----");
    }
    bundle.push('\n');
    bundle
}

pub(crate) struct System {
    pub(crate) nft: std::path::PathBuf,
    pub(crate) ca: std::path::PathBuf,
    pub(crate) ports: CapturePorts,
}
impl Default for System {
    fn default() -> Self {
        let nft = NFT.iter().map(std::path::Path::new).find(|path| path.exists()).unwrap_or(std::path::Path::new(NFT[0]));
        Self { nft: nft.into(), ca: CA_PATH.into(), ports: CapturePorts::default() }
    }
}
impl System {
    pub(crate) async fn install(&self, egress: bool, exempt: &[SocketAddr]) -> io::Result<()> {
        self.transaction(&rules(egress, exempt, self.ports)).await
    }
    /// Whether a capture table is installed, as an earlier agent process may
    /// have left it. Without the nft executable no agent can have installed one.
    pub(crate) async fn installed(&self) -> bool {
        use std::process::Stdio;
        if !self.nft.exists() {
            return false;
        }
        let mut command = tokio::process::Command::new(&self.nft);
        command.args(["list", "table", "inet", "drydock_egress"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        command.kill_on_drop(true).status().await.is_ok_and(|status| status.success())
    }
    async fn transaction(&self, rules: &str) -> io::Result<()> {
        use std::process::Stdio;
        let mut command = tokio::process::Command::new(&self.nft);
        command.args(["-f", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = command.kill_on_drop(true).spawn().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(e.kind(), format!("capture needs nft, at one of {}", NFT.join(", ")))
            } else {
                e
            }
        })?;
        child.stdin.take().unwrap().write_all(rules.as_bytes()).await?;
        let result = child.wait_with_output().await?;
        if result.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("install guest egress redirect: {}", String::from_utf8_lossy(&result.stderr))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;
    use hickory_proto::{op::Query, rr::Name};

    /// Each listener on a port the OS chooses, so these tests bind none of a
    /// vessel's fixed ports on the test host.
    #[cfg(target_os = "linux")]
    const UNUSED: CapturePorts = CapturePorts { capture: 0, proxy: 0, dns: 0 };

    // ADR 0069: live fake leases are unique, repeat lookups preserve identity,
    // expiry invalidates reverse lookup, and the bounded pool reuses old slots.
    #[hegel::test]
    fn fake_leases_allocate_expire_and_reuse(tc: hegel::TestCase) {
        // Span both /16 halves and both pool boundaries. The clock samples the
        // instant before expiry, exact expiry, and instants after expiry.
        let slot = tc.draw(gs::integers::<u32>().min_value(0).max_value(CAPACITY - 1));
        let advance = tc.draw(gs::integers::<u64>().min_value(LEASE_SECONDS - 1).max_value(LEASE_SECONDS + 1));
        let now = Instant::now();
        let mut dns = FakeDns { next: slot, ..FakeDns::default() };
        let a = dns.allocate("One.Example.", now).unwrap();
        assert_eq!(a, Ipv4Addr::from(FIRST + slot));
        assert_eq!(dns.allocate("one.example", now).unwrap(), a);
        assert_eq!(dns.reverse(a, now), Some("one.example"));
        let b = dns.allocate("two.example", now).unwrap();
        assert_ne!(a, b);
        let later = now + Duration::from_secs(advance);
        assert_eq!(dns.reverse(a, later).is_some(), advance < LEASE_SECONDS);
        assert_eq!(dns.reverse(b, now), Some("two.example"));
        let c = dns.allocate("three.example", later).unwrap();
        assert_eq!([a, b].contains(&c), advance >= LEASE_SECONDS);
        assert_eq!(dns.reverse(c, later), Some("three.example"));
        assert_eq!(dns.expiries.len(), dns.leases.len(), "renewals must not grow the expiry index");
    }

    // Renewed leases cannot be recycled using stale expiry-index entries, and
    // repeated lookups must not grow the bounded index independently of leases.
    #[hegel::test]
    fn renewed_leases_remain_reserved(tc: hegel::TestCase) {
        let mut dns = FakeDns::default();
        let mut now = Instant::now();
        let address = dns.allocate("retained.example", now).unwrap();
        // Draw time advances below the lease duration, crossing old expiries
        // over the generated sequence while continually renewing one name.
        let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
        for index in 0..steps {
            now += Duration::from_secs(tc.draw(gs::integers::<u64>().min_value(0).max_value(LEASE_SECONDS - 1)));
            assert_eq!(dns.allocate("retained.example", now).unwrap(), address);
            let other = dns.allocate(&format!("other{index}.example"), now).unwrap();
            assert_ne!(other, address);
            assert_eq!(dns.reverse(address, now), Some("retained.example"));
            assert_eq!(dns.expiries.len(), dns.leases.len());
        }
    }

    // ADR 0069: DNS wire replies preserve the question/ID and give fake A
    // answers with a short TTL; all other types return no real addresses.
    #[hegel::test]
    fn dns_wire_answers(tc: hegel::TestCase) {
        let id = tc.draw(gs::integers::<u16>());
        let kind = [RecordType::A, RecordType::AAAA, RecordType::HTTPS, RecordType::MX]
            [tc.draw(gs::integers::<usize>().min_value(0).max_value(3))];
        let mut query = Message::new();
        query.set_id(id).add_query(Query::query(Name::from_ascii("example.org.").unwrap(), kind));
        let mut dns = FakeDns::default();
        let reply = Message::from_vec(&dns.answer(&query.to_vec().unwrap(), Instant::now()).unwrap()).unwrap();
        assert_eq!(reply.id(), id);
        assert_eq!(reply.queries(), query.queries());
        assert_eq!(reply.message_type(), MessageType::Response);
        assert_eq!(reply.answers().len(), usize::from(kind == RecordType::A));
        if let Some(record) = reply.answers().first() {
            assert_eq!(record.ttl(), TTL);
            assert_eq!(record.data(), &RData::A(A(Ipv4Addr::new(198, 18, 0, 0))));
        }
        assert!(dns.answer(&[], Instant::now()).is_err());
    }

    // Exhaustion must fail rather than alias a live name; expired leases allow
    // progress again, including at the last address in the /15 range.
    #[test]
    fn exhausted_pool_never_reassigns_live_addresses() {
        let now = Instant::now();
        let mut dns = FakeDns::default();
        for slot in 0..CAPACITY {
            assert_eq!(dns.allocate(&format!("host{slot}.example"), now).unwrap(), Ipv4Addr::from(FIRST + slot));
        }
        assert_eq!(dns.allocate("overflow.example", now).unwrap_err().kind(), io::ErrorKind::AddrNotAvailable);
        assert_eq!(dns.reverse(Ipv4Addr::new(198, 19, 255, 255), now), Some(format!("host{}.example", CAPACITY - 1).as_str()));
        assert_eq!(dns.allocate("reused.example", now + Duration::from_secs(LEASE_SECONDS)).unwrap(), Ipv4Addr::new(198, 18, 0, 0));
        assert_eq!(dns.reverse(Ipv4Addr::new(198, 18, 0, 0), now + Duration::from_secs(LEASE_SECONDS)), Some("reused.example"));
    }

    // Only mapped fake destinations may become hostnames; numeric destinations
    // remain numeric, including IPv6's bracketed CONNECT authority syntax.
    #[test]
    fn authorities_reject_unknown_fake_addresses() {
        let now = Instant::now();
        let mut dns = FakeDns::default();
        assert!(dns.authority("198.18.0.0:443".parse().unwrap(), now).is_err());
        assert!(dns.authority("198.19.255.255:443".parse().unwrap(), now).is_err());
        let ip = dns.allocate("example.org", now).unwrap();
        assert_eq!(dns.authority((ip, 8443).into(), now).unwrap(), "example.org:8443");
        assert!(dns.authority((ip, 8443).into(), now + Duration::from_secs(LEASE_SECONDS)).is_err());
        assert_eq!(dns.authority("198.20.0.0:80".parse().unwrap(), now).unwrap(), "198.20.0.0:80");
        assert_eq!(dns.authority("[2001:db8::1]:443".parse().unwrap(), now).unwrap(), "[2001:db8::1]:443");
    }

    // Socket-boundary proxy stand-in: enforce CONNECT before permitting tunnel
    // bytes. Exercise the real vessel-scoped forward and its opening handshake.
    // Tunnel bytes pass through byte-for-byte, without nesting. With a
    // credential file, every CONNECT carries it, replacing an explicit-proxy
    // client's own; without one, the explicit client's head passes unchanged.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn redirected_and_explicit_proxy_use_vessel_forward() {
        use crate::{Agent, Client, Endpoint};
        let (dialer, listener) = drydock_transport::memory();
        let dir = tempfile::tempdir().unwrap();
        let agent = Agent::new(listener, "test".into(), dir.path().join("agent"));
        // The agent's own outward connections, which the client below claims.
        let outward = agent.shared.outward.clone();
        let agent = tokio::spawn(agent.run());
        let client = Client::connect(dialer.connect().await.unwrap(), "test").await.unwrap();
        let proxy = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        client.register_host_endpoint("egress".into(), Endpoint::Tcp(proxy.local_addr().unwrap())).unwrap();
        let credential = dir.path().join("proxy-authorization");
        std::fs::write(&credential, "client-id:s3cret\n").unwrap();
        let capture = Capture::prepare(outward.clone(), Egress { upstream: "egress".into(), authorization: None }, UNUSED).await.unwrap();
        let mut query = Message::new();
        query.set_id(123).add_query(Query::query(Name::from_ascii("original.example.").unwrap(), RecordType::A));
        let query_bytes = query.to_vec().unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        udp.send_to(&query_bytes, capture.dns_address).await.unwrap();
        let mut buffer = [0; 4096];
        let n = udp.recv(&mut buffer).await.unwrap();
        let answer = Message::from_vec(&buffer[..n]).unwrap();
        let RData::A(A(fake)) = answer.answers()[0].data() else {
            panic!("expected fake IPv4 answer");
        };
        assert_eq!(*fake, Ipv4Addr::new(198, 18, 0, 0));
        let mut dns_tcp = TcpStream::connect(capture.dns_address).await.unwrap();
        dns_tcp.write_u16(query_bytes.len() as u16).await.unwrap();
        dns_tcp.write_all(&query_bytes).await.unwrap();
        let n = dns_tcp.read_u16().await.unwrap();
        dns_tcp.read_exact(&mut buffer[..n as usize]).await.unwrap();
        assert_eq!(Message::from_vec(&buffer[..n as usize]).unwrap().answers(), answer.answers());
        // The unprivileged suite injects only the kernel's original-destination
        // result. The ignored netns test below exercises that kernel boundary.
        let mut dns = FakeDns::default();
        let now = Instant::now();
        assert_eq!(dns.allocate("original.example", now).unwrap(), *fake);
        let authority = dns.authority((*fake, 8443).into(), now).unwrap();
        const OWN: &[u8] =
            b"CONNECT original.example:8443 HTTP/1.1\r\nHost: original.example:8443\r\nPROXY-authorization: Basic\r\n b3du\r\nX-Kept: a\r\n b\r\n\r\n";
        const GIVEN: &str = "Proxy-Authorization: Basic Y2xpZW50LWlkOnMzY3JldA==\r\n";
        for authorization in [None, Some(credential.clone())] {
            capture.set_upstream(Egress { upstream: "egress".into(), authorization: authorization.clone() });
            for explicit in [false, true] {
                let expected = match (explicit, authorization.is_some()) {
                    (true, false) => OWN.to_vec(),
                    // The client's folded credential is dropped whole; its
                    // other folded header is kept whole.
                    (true, true) => {
                        format!("CONNECT original.example:8443 HTTP/1.1\r\nHost: original.example:8443\r\nX-Kept: a\r\n b\r\n{GIVEN}\r\n")
                            .into_bytes()
                    }
                    (false, credentialed) => {
                        let given = if credentialed { GIVEN } else { "" };
                        format!("CONNECT original.example:8443 HTTP/1.1\r\nHost: original.example:8443\r\n{given}\r\n").into_bytes()
                    }
                };
                let proxy_task = tokio::spawn({
                    let proxy = proxy.clone();
                    // The stand-in receives only a normal HTTP CONNECT on its TCP socket.
                    async move {
                        let (mut stream, _) = proxy.accept().await.unwrap();
                        let mut head = Vec::new();
                        while !head.ends_with(b"\r\n\r\n") {
                            head.push(stream.read_u8().await.unwrap());
                        }
                        assert_eq!(String::from_utf8_lossy(&head), String::from_utf8_lossy(&expected));
                        // Coalesced response/tunnel bytes must survive head parsing.
                        stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nwelcome").await.unwrap();
                        let mut bytes = Vec::new();
                        stream.read_to_end(&mut bytes).await.unwrap();
                        assert_eq!(bytes, b"payload\0\xff");
                        stream.write_all(&bytes).await.unwrap();
                        stream.shutdown().await.unwrap();
                    }
                });
                let (mut tool, bridge_task): (ByteStream, Option<tokio::task::JoinHandle<()>>) = if explicit {
                    (Box::new(TcpStream::connect(capture.proxy_address).await.unwrap()), None)
                } else {
                    let (tool, agent_stream) = tokio::io::duplex(4096);
                    let (authority, egress, outward) = (authority.clone(), capture.upstream.lock().unwrap().clone(), outward.clone());
                    (
                        Box::new(tool),
                        Some(tokio::spawn(async move {
                            forward(Box::new(agent_stream), Some(authority), egress, &outward).await.unwrap();
                        })),
                    )
                };
                if explicit {
                    tool.write_all(OWN).await.unwrap();
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(tool.read_u8().await.unwrap());
                    }
                    assert_eq!(head, b"HTTP/1.1 200 Connection established\r\n\r\n");
                }
                let mut welcome = [0; 7];
                tool.read_exact(&mut welcome).await.unwrap();
                assert_eq!(&welcome, b"welcome");
                tool.write_all(b"payload\0\xff").await.unwrap();
                tool.shutdown().await.unwrap();
                let mut bytes = Vec::new();
                tool.read_to_end(&mut bytes).await.unwrap();
                assert_eq!(bytes, b"payload\0\xff");
                if let Some(task) = bridge_task {
                    task.await.unwrap();
                }
                proxy_task.await.unwrap();
            }
        }
        capture.stop().await;
        agent.abort();
    }

    // A resolver queried from a connected UDP socket, as glibc queries it,
    // answers through the redirect: the reply comes back from the address the
    // query was sent to. The client's address is not loopback, as in a
    // container. Run only in the namespaces made by the test tool.
    #[tokio::test]
    #[ignore = "requires tools/test-agent-egress.sh (root, nftables and isolated namespaces)"]
    async fn a_connected_dns_query_through_the_redirect_is_answered() {
        use crate::{Agent, Client, EgressConfiguration, Endpoint};
        assert!(std::env::var_os("DRYDOCK_EGRESS_NETNS").is_some(), "use tools/test-agent-egress.sh");
        let (dialer, listener) = drydock_transport::memory();
        let dir = tempfile::tempdir().unwrap();
        let agent = tokio::spawn(Agent::new(listener, "test".into(), dir.path().join("agent")).run());
        let client = Client::connect(dialer.connect().await.unwrap(), "test").await.unwrap();
        let _proxy = tokio::net::UnixListener::bind(dir.path().join("proxy")).unwrap();
        client.register_host_endpoint("egress".into(), Endpoint::Unix(dir.path().join("proxy"))).unwrap();
        let part = EgressConfiguration { egress: Some(Egress { upstream: "egress".into(), authorization: None }), ca: String::new() };
        client.configure_egress(&part).await.unwrap();
        let udp = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        udp.connect("192.0.2.53:53").await.unwrap();
        assert!(!udp.local_addr().unwrap().ip().is_loopback(), "the test tool gives the client a non-loopback address");
        let mut query = Message::new();
        query.add_query(Query::query(Name::from_ascii("connected.example.").unwrap(), RecordType::A));
        udp.send(&query.to_vec().unwrap()).await.unwrap();
        let mut bytes = [0; 4096];
        let n = udp.recv(&mut bytes).await.unwrap();
        let reply = Message::from_vec(&bytes[..n]).unwrap();
        let RData::A(A(address)) = reply.answers()[0].data() else {
            panic!("expected A");
        };
        assert_eq!(address.octets()[..2], [198, 18]);
        agent.abort();
    }

    // Through the installed redirect, a server on the vessel's loopback is
    // reached directly, while an outside address is still captured and sent to
    // the upstream. Run only in the namespaces made by the test tool.
    #[tokio::test]
    #[ignore = "requires tools/test-agent-egress.sh (root, nftables and isolated namespaces)"]
    async fn loopback_is_reached_directly_and_outside_is_captured() {
        use crate::{Agent, Client, EgressConfiguration, Endpoint};
        assert!(std::env::var_os("DRYDOCK_EGRESS_NETNS").is_some(), "use tools/test-agent-egress.sh");
        let (dialer, listener) = drydock_transport::memory();
        let dir = tempfile::tempdir().unwrap();
        let agent = tokio::spawn(Agent::new(listener, "test".into(), dir.path().join("agent")).run());
        let client = Client::connect(dialer.connect().await.unwrap(), "test").await.unwrap();
        let proxy = tokio::net::UnixListener::bind(dir.path().join("proxy")).unwrap();
        client.register_host_endpoint("egress".into(), Endpoint::Unix(dir.path().join("proxy"))).unwrap();
        let part = EgressConfiguration { egress: Some(Egress { upstream: "egress".into(), authorization: None }), ca: String::new() };
        client.configure_egress(&part).await.unwrap();
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut direct = TcpStream::connect(local.local_addr().unwrap()).await.unwrap();
        let (mut served, peer) = local.accept().await.unwrap();
        assert_eq!(peer, direct.local_addr().unwrap(), "the listener's own connection, not the capture's");
        direct.write_all(b"x").await.unwrap();
        assert_eq!(served.read_u8().await.unwrap(), b'x');
        let _outside = tokio::spawn(TcpStream::connect("192.0.2.10:80"));
        let (mut upstream, _) = proxy.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(upstream.read_u8().await.unwrap());
        }
        assert_eq!(head, b"CONNECT 192.0.2.10:80 HTTP/1.1\r\nHost: 192.0.2.10:80\r\n\r\n");
        agent.abort();
    }

    // ADR 0070: a same-UID process without proxy variables is still captured.
    // Run only in the disposable network+mount namespaces made by the test tool.
    #[tokio::test]
    #[ignore = "requires tools/test-agent-egress.sh (root, nftables and isolated namespaces)"]
    async fn kernel_redirect() {
        use crate::{Agent, Client, Configuration, Egress, Endpoint, Exec, InwardForward};
        assert!(std::env::var_os("DRYDOCK_EGRESS_NETNS").is_some(), "use tools/test-agent-egress.sh");
        assert_ne!(std::fs::read_link("/proc/self/ns/net").unwrap(), std::fs::read_link("/proc/1/ns/net").unwrap());
        let (dialer, listener) = drydock_transport::memory();
        let dir = tempfile::tempdir().unwrap();
        let agent = tokio::spawn(Agent::new(listener, "test".into(), dir.path().join("agent")).run());
        let client = Client::connect(dialer.connect().await.unwrap(), "test").await.unwrap();
        let proxy = tokio::net::UnixListener::bind(dir.path().join("proxy")).unwrap();
        client.register_host_endpoint("egress".into(), Endpoint::Unix(dir.path().join("proxy"))).unwrap();
        client
            .configure(Configuration {
                egress: Some(Egress { upstream: "egress".into(), authorization: None }),
                ca: "combined-test-trust-bundle".into(),
                ..Configuration::default()
            })
            .await
            .unwrap();
        assert!(std::fs::read_to_string(CA_PATH).unwrap().starts_with("combined-test-trust-bundle\n-----BEGIN CERTIFICATE-----\n"));
        let mut query = Message::new();
        query.add_query(Query::query(Name::from_ascii("kernel.example.").unwrap(), RecordType::A));
        let udp = UdpSocket::bind("0.0.0.0:0").await.unwrap();
        // Even a resolver named by the image, rather than localhost, is captured.
        udp.send_to(&query.to_vec().unwrap(), "192.0.2.53:53").await.unwrap();
        let mut bytes = [0; 4096];
        let n = udp.recv(&mut bytes).await.unwrap();
        let reply = Message::from_vec(&bytes[..n]).unwrap();
        let RData::A(A(fake)) = reply.answers()[0].data() else {
            panic!("expected A");
        };
        let fake = *fake;
        let stand_in = tokio::spawn(async move {
            let (mut stream, _) = proxy.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
            assert_eq!(head, b"CONNECT kernel.example:8443 HTTP/1.1\r\nHost: kernel.example:8443\r\n\r\n");
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
            let mut payload = [0; 5];
            stream.read_exact(&mut payload).await.unwrap();
            assert_eq!(&payload, b"hello");
            stream.write_all(b"world").await.unwrap();
        });
        // /usr/bin/python3 is a genuine launched child, with no proxy/CA env.
        let mut output = client
            .exec(Exec {
                program: "/usr/bin/python3".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "import os,socket; os.environ.clear(); s=socket.create_connection(('{fake}',8443),5); s.sendall(b'hello'); assert s.recv(5)==b'world'"
                    ),
                ],
                ..Exec::default()
            })
            .await
            .unwrap();
        let mut code = None;
        while let Some(event) = output.next().await.unwrap() {
            if let crate::ExecEvent::Exit(status) = event {
                code = status.code;
            }
        }
        assert_eq!(code, Some(0));
        stand_in.await.unwrap();
        // Agent-originated TCP sockets must escape capture, even though the
        // child's sockets (same process UID) did not.
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        client
            .put_inward_forward(InwardForward { id: "agent-tcp".into(), endpoint: Endpoint::Tcp(echo.local_addr().unwrap()) })
            .await
            .unwrap();
        let echo_task = tokio::spawn(async move {
            let (mut stream, _) = echo.accept().await.unwrap();
            let mut b = [0; 1];
            stream.read_exact(&mut b).await.unwrap();
            stream.write_all(&b).await.unwrap();
        });
        let mut stream = client.open_inward("agent-tcp").await.unwrap();
        stream.write_all(b"x").await.unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'x');
        echo_task.await.unwrap();
        // Egress stays enforced across an upgrade. After the re-exec, until
        // the controller configures the new agent, guest TCP is still
        // redirected, to capture ports nobody serves yet: it never reaches
        // its destination. Open egress, once configured, does. The
        // destination is the vessel's own non-loopback address: loopback is
        // never captured.
        let destination = TcpListener::bind("10.0.0.2:0").await.unwrap();
        let address = destination.local_addr().unwrap();
        std::fs::write(dir.path().join("agent"), b"current image").unwrap();
        let candidate = b"next image".to_vec();
        let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&candidate));
        client.upload(&digest, candidate.len() as u64, std::io::Cursor::new(candidate)).await.unwrap();
        client.activate_upgrade(&digest).await.unwrap();
        drop(client);
        agent.await.unwrap().unwrap();
        let (dialer, listener) = drydock_transport::memory();
        let agent = tokio::spawn(Agent::new(listener, "test".into(), dir.path().join("agent")).run());
        let client = Client::connect(dialer.connect().await.unwrap(), "test").await.unwrap();
        let _attempt = tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(address)).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(500), destination.accept()).await.is_err(),
            "guest TCP escaped capture while the new agent was unconfigured"
        );
        client.configure(Configuration::default()).await.unwrap();
        let _reached = tokio::net::TcpStream::connect(address).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), destination.accept()).await.unwrap().unwrap();
        agent.abort();
    }

    // Advertise a short DNS TTL but retain mappings through a setup grace
    // period, so using an answer near TTL expiry still recovers its hostname.
    #[test]
    fn dns_answer_to_connect_has_grace_then_requires_renewal() {
        let now = Instant::now();
        let mut dns = FakeDns::default();
        let mut query = Message::new();
        query.add_query(Query::query(Name::from_ascii("cached.example.").unwrap(), RecordType::A));
        let answer = Message::from_vec(&dns.answer(&query.to_vec().unwrap(), now).unwrap()).unwrap();
        assert_eq!(answer.answers()[0].ttl(), TTL);
        let RData::A(A(address)) = answer.answers()[0].data() else {
            panic!("expected A");
        };
        let destination = (*address, 443).into();
        for elapsed in [u64::from(TTL) - 1, TTL.into(), u64::from(TTL) + 1, LEASE_SECONDS - 1] {
            assert_eq!(dns.authority(destination, now + Duration::from_secs(elapsed)).unwrap(), "cached.example:443");
        }
        assert!(dns.authority(destination, now + Duration::from_secs(LEASE_SECONDS)).is_err());
        dns.answer(&query.to_vec().unwrap(), now + Duration::from_secs(LEASE_SECONDS)).unwrap();
        assert_eq!(dns.authority(destination, now + Duration::from_secs(LEASE_SECONDS)).unwrap(), "cached.example:443");
    }

    // URL delimiters and DNS label escapes may not alter a CONNECT authority.
    #[hegel::test]
    fn dns_names_must_be_connect_hostnames(tc: hegel::TestCase) {
        let mut dns = FakeDns::default();
        // Span controls, ASCII URL delimiters, allowed label punctuation, and
        // non-ASCII bytes; also straddle the label and whole-name size limits.
        let byte = tc.draw(gs::integers::<u8>());
        let name = format!("a{}b.example", char::from(byte));
        assert_eq!(dns.allocate(&name, Instant::now()).is_ok(), byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
        let label_len = tc.draw(gs::integers::<usize>().min_value(0).max_value(65));
        assert_eq!(dns.allocate(&format!("{}.example", "a".repeat(label_len)), Instant::now()).is_ok(), (1..=63).contains(&label_len));
        let final_len = tc.draw(gs::integers::<usize>().min_value(60).max_value(63));
        let name = format!("{}{}", format!("{}.", "a".repeat(63)).repeat(3), "b".repeat(final_len));
        assert_eq!(dns.allocate(&name, Instant::now()).is_ok(), name.len() <= 253);
        for name in ["a@b.example", "a/b.example", "a,b.example", "a:b.example", "a\\032b.example", "a..example", ""] {
            assert!(dns.allocate(name, Instant::now()).is_err(), "accepted {name}");
        }
        for name in ["localhost", "_service.example", "a-b.example", "xn--bcher-kva.example"] {
            let address = dns.allocate(name, Instant::now()).unwrap();
            assert_eq!(dns.reverse(address, Instant::now()), Some(name));
        }
    }

    // DNS TCP timeout applies to each exchange, allowing repeated queries over
    // a connection whose total lifetime exceeds the 30-second idle deadline.
    #[tokio::test(start_paused = true)]
    async fn dns_tcp_timeout_resets_after_each_query() {
        let (server, mut client) = tokio::io::duplex(4096);
        let task = tokio::spawn(dns_connection(server, Arc::new(Mutex::new(FakeDns::default())), Duration::from_secs(30)));
        let mut query = Message::new();
        query.add_query(Query::query(Name::from_ascii("idle.example.").unwrap(), RecordType::A));
        let bytes = query.to_vec().unwrap();
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(20)).await;
            client.write_u16(bytes.len() as u16).await.unwrap();
            client.write_all(&bytes).await.unwrap();
            let length = client.read_u16().await.unwrap();
            let mut answer = vec![0; length.into()];
            client.read_exact(&mut answer).await.unwrap();
            assert_eq!(Message::from_vec(&answer).unwrap().answers().len(), 1);
        }
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(task.await.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    // All three TCP listeners share the same bounded connection budget; holding
    // DNS sockets cannot grow an unbounded set of proxy or capture streams.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn capture_connection_budget_is_shared_and_released() {
        let events = Arc::new(crate::events::Events::new("test".into()));
        let outward = Arc::new(Outward::new(events, crate::CLAIM_DEADLINE));
        let capture = Capture::prepare(outward, Egress { upstream: "proxy".into(), authorization: None }, UNUSED).await.unwrap();
        let mut held = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            held.push(TcpStream::connect(capture.dns_address).await.unwrap());
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while capture.slots.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        for address in [capture.dns_address, capture.proxy_address, capture.capture_address] {
            let mut stream = TcpStream::connect(address).await.unwrap();
            let mut byte = [0];
            assert_eq!(tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte)).await.unwrap().unwrap(), 0);
        }
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), async {
            while capture.slots.available_permits() != MAX_CONNECTIONS {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // Released slots admit a new DNS exchange through the same listener.
        let mut stream = TcpStream::connect(capture.dns_address).await.unwrap();
        let mut query = Message::new();
        query.add_query(Query::query(Name::from_ascii("released.example.").unwrap(), RecordType::A));
        let bytes = query.to_vec().unwrap();
        stream.write_u16(bytes.len() as u16).await.unwrap();
        stream.write_all(&bytes).await.unwrap();
        let length = stream.read_u16().await.unwrap();
        let mut answer = vec![0; length.into()];
        stream.read_exact(&mut answer).await.unwrap();
        assert_eq!(Message::from_vec(&answer).unwrap().answers().len(), 1);
        capture.stop().await;
    }

    // Reject over-limit DNS frames from their length prefix, before allocating
    // or waiting for the payload. The exact limit still accepts a DNS question.
    #[hegel::test]
    fn dns_tcp_query_size_is_bounded(tc: hegel::TestCase) {
        let oversized = tc.draw(gs::integers::<u16>().min_value(MAX_DNS_QUERY as u16 + 1));
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let map = Mutex::new(FakeDns::default());
            let (mut server, mut client) = tokio::io::duplex(MAX_DNS_QUERY + 2);
            client.write_u16(oversized).await.unwrap();
            client.shutdown().await.unwrap();
            assert_eq!(dns_exchange(&mut server, &map).await.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            let mut query = Message::new();
            query.add_query(Query::query(Name::from_ascii("size.example.").unwrap(), RecordType::A));
            let mut bytes = query.to_vec().unwrap();
            bytes.resize(MAX_DNS_QUERY, 0);
            let (mut server, mut client) = tokio::io::duplex(MAX_DNS_QUERY + 2);
            client.write_u16(MAX_DNS_QUERY as u16).await.unwrap();
            client.write_all(&bytes).await.unwrap();
            dns_exchange(&mut server, &map).await.unwrap();
            assert!(client.read_u16().await.unwrap() > 0);
        });
    }

    // With a credential, an explicit-proxy request other than CONNECT is
    // answered 405 here and nothing reaches the upstream.
    #[tokio::test]
    async fn with_a_credential_the_explicit_proxy_carries_only_connect() {
        let credential = Credential::parse("client-id:s3cret", std::path::Path::new("test")).unwrap();
        let (mut client, agent_end) = tokio::io::duplex(4096);
        let (upstream_end, mut upstream) = tokio::io::duplex(4096);
        client.write_all(b"GET http://example.org/ HTTP/1.1\r\nHost: example.org\r\n\r\n").await.unwrap();
        explicit(Box::new(agent_end), Box::new(upstream_end), Some(&credential)).await.unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"), "{reply}");
        let mut forwarded = Vec::new();
        upstream.read_to_end(&mut forwarded).await.unwrap();
        assert!(forwarded.is_empty());
    }

    // A header hidden behind a bare CR, which some upstreams end a line at,
    // is refused rather than carried: it could be the client's own credential.
    #[tokio::test]
    async fn with_a_credential_a_bare_cr_in_the_head_is_refused() {
        let credential = Credential::parse("client-id:s3cret", std::path::Path::new("test")).unwrap();
        let (mut client, agent_end) = tokio::io::duplex(4096);
        let (upstream_end, mut upstream) = tokio::io::duplex(4096);
        client.write_all(b"CONNECT example.org:443 HTTP/1.1\r\nX: a\rProxy-Authorization: Basic b3du\r\n\r\n").await.unwrap();
        explicit(Box::new(agent_end), Box::new(upstream_end), Some(&credential)).await.unwrap();
        let mut reply = String::new();
        client.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{reply}");
        let mut forwarded = Vec::new();
        upstream.read_to_end(&mut forwarded).await.unwrap();
        assert!(forwarded.is_empty());
    }

    // A credential file must hold one user:secret line; anything else fails
    // the connection rather than send a malformed credential.
    #[test]
    fn a_credential_is_one_user_secret_line() {
        let path = std::path::Path::new("test");
        assert_eq!(Credential::parse("client-id:s3cret\n", path).unwrap().0, "client-id:s3cret");
        for bad in ["", "no-colon", "a:b\nc:d", "a:b\0"] {
            assert!(Credential::parse(bad, path).is_err(), "{bad:?}");
        }
    }

    // The HTTP boundary may reject, truncate, or oversize its CONNECT reply;
    // none of these responses may let application bytes enter the upstream.
    #[tokio::test]
    async fn connect_rejects_bad_responses() {
        for response in
            [b"HTTP/1.1 403 Denied\r\n\r\n".to_vec(), b"HTTP/1.1 200".to_vec(), vec![b'x'; 16385], b"HTTP/9 200 OK\r\n\r\n".to_vec()]
        {
            let (stream, mut proxy) = tokio::io::duplex(32768);
            let task = tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(proxy.read_u8().await.unwrap());
                }
                proxy.write_all(&response).await.unwrap();
                proxy.shutdown().await.unwrap();
            });
            assert!(connect(&mut (Box::new(stream) as ByteStream), "example.org:443", None).await.is_err());
            task.await.unwrap();
        }
    }

    // The redirect is capture, not policy: all TCP leaving the vessel is
    // redirected, DNS (to any resolver, loopback too) uses its own listener,
    // and only agent-marked sockets, local forwards and loopback bypass capture.
    #[test]
    fn nft_rules_cover_both_families_without_uid_exemption() {
        let text = rules(true, &["127.0.0.1:9000".parse().unwrap()], CapturePorts::default());
        assert!(text.contains("table inet drydock_egress"));
        assert!(text.contains(&format!("meta mark {SOCKET_MARK} return")));
        assert!(!text.contains("skuid"));
        assert!(text.contains("udp dport 53 redirect to :1053"));
        assert!(text.contains("tcp dport 53 redirect to :1053"));
        assert!(text.contains("meta l4proto tcp redirect to :15001"));
        let positions: Vec<_> = [
            "meta mark",
            "ip daddr 127.0.0.1 tcp dport 15002 return",
            "ip daddr 127.0.0.1 tcp dport 9000 return",
            "udp dport 53 redirect",
            "tcp dport 53 redirect",
            "ip daddr 127.0.0.0/8 return",
            "ip6 daddr ::1 return",
            "meta l4proto tcp redirect",
        ]
        .iter()
        .map(|rule| text.find(rule).unwrap())
        .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        let disabled = rules(false, &["127.0.0.1:9000".parse().unwrap()], CapturePorts::default());
        assert_eq!(disabled, "add table inet drydock_egress\nflush table inet drydock_egress\n");
        assert!(!disabled.contains("redirect"));
    }
}
