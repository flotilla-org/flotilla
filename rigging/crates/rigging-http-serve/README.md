# rigging-http-serve

Serve clones of one axum 0.8 router over Unix sockets and loopback TCP.
Routes extract `axum::Extension<Caller<C>>`; the listener installs the caller
before any route or fallback executes. `C` is a consumer-owned identity type.

```rust,no_run
use axum::{Extension, Router, routing::get};
# #[cfg(unix)]
use rigging_http_serve::{Caller, TcpServer, UnixServer};

# #[cfg(unix)]
# async fn example() -> std::io::Result<()> {
let app = Router::new().route("/", get(|Extension(caller): Extension<Caller>| async move {
    format!("{caller:?}")
}));
// The existing directory must be private (0700) and owned by the current user.
let unix = UnixServer::bind("/run/user/1000/my-service/http.sock", 0o600).await?;
let tcp = TcpServer::bind("127.0.0.1:0".parse().unwrap(), "/run/user/1000/my-service/token").await?;
println!("HTTP address: {}", tcp.local_addr()?);
// Use application-owned shutdown futures instead of pending() in production.
tokio::try_join!(
    unix.serve(app.clone(), Caller::<()>::Unix, std::future::pending()),
    tcp.serve::<(), _>(app, std::future::pending()),
)?;
# Ok(()) }
```

For an environment socket, replace `Caller::<()>::Unix` with a closure returning
`Caller::Custom(MyIdentity { ... })`, and extract `Caller<MyIdentity>` on both
transports. The closure receives kernel UID, GID and optional PID. It must be
cheap and synchronous. Applications enforce their own authorization using that
identity; Unix peers are not filtered by UID beyond filesystem permissions.

`TcpServer::serve` cannot infer the custom identity type from an untyped axum
router. Use `tcp.serve::<(), _>(...)` with the default `Caller`, or specify the
same custom type as the Unix router (`serve::<MyIdentity, _>`). TCP produces
bearer/cookie variants of that type; custom variants are mapped on Unix.

TCP accepts `Authorization: Bearer <token>` or `Cookie: rigging_token=<token>`.
The bearer scheme is ASCII case-insensitive; the token remains case-sensitive.
An Authorization header takes precedence: an invalid bearer cannot fall back to
a cookie. Duplicate credentials are refused. The token is 64 lowercase hex
characters with no newline, generated from 256 random bits. Its SHA-256 digest
is compared with `subtle` in constant time. Hashing time depends on submitted
length, not secret contents. Every successful TCP bind atomically replaces the
token file with a fresh 0600 file, including replacing a symlink rather than
following it. Use a distinct token path per listener; rotating a shared path does
not revoke an already running listener's in-memory token. If token replacement
fails, bind returns an error and drops the new listener; the previous token file
remains until a successful replacement.

By default Host must exactly match the bound numeric IP and port, including
brackets for IPv6. Missing, duplicate or unlisted Host values receive 421.
Origin, if present, must be exactly `http://<Host>`; mismatches and duplicate
Origins receive 403. Cookie-authenticated unsafe methods (anything other than
GET, HEAD, OPTIONS or TRACE) and upgrades require Origin, also returning 403
when absent. Ordinary cookie GET requests and bearer requests may omit Origin.
HTTPS origins and `null` are refused. The crate does not issue cookies, enable CORS, or provide
a login endpoint. A browser-facing consumer must deliver its cookie through a
trusted mechanism and should set HttpOnly, SameSite=Strict and Path=/.

All endpoint parents must already exist, be owned by the effective UID and have
no group/other permissions. Symlink parents are refused; ancestors must be
trusted. Concurrent pathname replacement by the owning user is outside the
threat model. No process-global umask is changed. Socket permissions are applied
before requests are served, protected during bind/chmod by the private parent.
`UnixServer::bind` holds an exclusive `flock` on `<path>.lock` (0600, beside the
socket) until the server is dropped or its process exits; a second bind of the
same path fails with `AddrInUse` while it is held. Dropping the server releases
the lock even while a child process being started still has a copy of its
descriptor. Under that lock, only
connection-refused socket files are reclaimed; live sockets, ordinary files,
symlinks and other connection errors are preserved. The lock file is never
removed, so an empty `<path>.lock` remains after shutdown. The name is reserved
for this lock: nothing else should write `<path>.lock`. `flock` is advisory and
needs a local filesystem; keep socket directories off NFS and similar mounts.
Cleanup checks device and inode so it preserves a replacement endpoint.
Shutdown futures stop new accepts and drain HTTP requests; applications manage
upgraded sessions and any shutdown deadline themselves.

Linux uses tokio's SO_PEERCRED implementation. macOS uses its getpeereid
implementation; PID is optional and must never be assumed available. Blocking
runtimes, HTTP clients, and project-specific authorization remain outside this
crate.

On Windows, `PipeServer::bind(name)` creates a named pipe, such as
`\\.\pipe\my-service`, through `rigging_stream::local`: its access control
admits only the current account, and never a client on another machine. A
pipe name that already exists, whoever holds it, fails with `AddrInUse`; no
name is reclaimed, since a pipe ends with its process. `serve(router, caller,
shutdown)` gives every request the one `caller` supplied, because the pipe
admits nobody else. That holds for the server; a client that opens the name
without checking who owns the pipe, as reqwest's named-pipe connector does,
reaches whoever created the name first. `rigging_stream::local::connect`
checks. The Unix and TCP servers are Unix-only.

Connection timeouts and configurable HTTP header limits are not exposed by this
crate; it uses axum/hyper defaults. Consumers can add request/body limits in router
middleware. Router middleware cannot limit idle connections or header reads;
consumers needing transport-specific limits must currently supply their own
serving adapter. No connection deadline or admission limit is promised here.

## Accepted connections and policies

`serve_unix_connection(stream, router, identity, shutdown)` serves one accepted
Unix stream using the same kernel credential mapping as `UnixServer::serve`.
For protocol sniffing, capture `UnixConnectionPolicy::new(&stream, identity)`
first, then call its `serve_connection` with a buffered wrapper for that same
stream. For example, `tokio::io::BufStream` retains inspected bytes when using
`AsyncBufReadExt::fill_buf` without consuming them. Never discard sniffed bytes.

TCP policies are independent of listener ownership:

```rust,no_run
# #[cfg(unix)]
# use rigging_http_serve::TcpServer;
# #[cfg(unix)]
# async fn example(tcp: TcpServer, app: axum::Router) -> std::io::Result<()> {
let policy = tcp.bearer_only_policy::<()>().with_authorities([
    tcp.local_addr()?.to_string(),
    format!("localhost:{}", tcp.local_addr()?.port()),
]);
tcp.serve_with_policy(app, policy, std::future::pending()).await
# }
```

`tcp.policy::<C>()` instead keeps default token-or-cookie authentication.
Clone either policy to call `policy.serve_connection(stream, router, shutdown)`
for accepted TCP streams or buffered wrappers. Only supply connections accepted
from a loopback listener: this entry point does not enforce the socket's bind
address. Origin validation intentionally supports direct HTTP loopback serving
only; TLS termination and HTTPS origins are not supported. Both entry points enforce the
same checks on routes and fallbacks, preserve upgrades, and drain HTTP requests
on shutdown. Applications own upgraded sessions and shutdown deadlines.

For consumer-owned authentication, construct `TcpPolicy::new(authorities,
callback)`. The synchronous callback borrows the full `&axum::extract::Request` immutably
(method, URI, headers and extensions; it cannot consume the body) and
returns `Option<Authentication<C>>`: None yields 401; Some installs its `caller`.
Security-critical: set `uses_cookie: true` whenever admission depends on a browser cookie, even
when returning `Caller::Custom`. This flag enforces the Origin requirement; falsely reporting it bypasses that protection.
Host and any supplied Origin are checked before the callback runs. A login
exchange may explicitly admit its login URI and let the route validate the
one-time code and issue a session. The consumer owns session validation, expiry,
and cookie attributes. An empty authority list denies all requests.

Standalone policies can also use `TcpPolicy::token_or_cookie` or `bearer_only`
with the SHA-256 digest of a consumer-managed token; no token file or listener
binding is required. Authority comparison is exact and case-sensitive, with no
normalization or wildcard support.
