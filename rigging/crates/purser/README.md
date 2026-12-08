# purser

An HTTP `CONNECT` proxy that sits between a harness and the services it
calls, and writes credentials onto the harness's requests so the harness
never holds them. Unix only.

## Running

```sh
purser ca --dir ~/.config/purser          # ca.pem (give to harnesses) and ca.key (0600); makes the directory 0700
purser serve --config purser.toml
```

```toml
listen = "0.0.0.0:3128"                                 # either listen or proxy_socket may be absent, not both
proxy_socket = "/run/user/1000/purser/proxy.sock"       # CONNECT over a Unix socket, mode 0600
control_socket = "/run/user/1000/purser/control.sock"   # directory 0700, owned by this user
ca_certificate = "/home/me/.config/purser/ca.pem"
ca_key = "/home/me/.config/purser/ca.key"
# upstream_roots = "extra-roots.pem"   # CA certificates trusted beside the Mozilla roots; a self-signed
                                       # leaf is not accepted as its own root, so give its CA
# lease_seconds = 3600                 # how long a client outlives its controller's stream, when its put names none
# grace_seconds = 30
# allow_loopback = false               # tests and single-host labs only
```

## Clients and destinations

A harness sends `CONNECT host:port`, over TCP or the Unix socket alike, with `Proxy-Authorization: Basic
base64(<client id>:<client secret>)`, which is what an `HTTPS_PROXY` URL with
userinfo produces. The proxy keeps only the SHA-256 of the secret.

Each destination a client names has an action:

- `tunnel`: connected, then spliced as bytes. Nothing the client sends is
  read first, so protocols where the server speaks first (SSH) work.
- `terminate`: connected and TLS completed with it (its certificate checked),
  then the client's TLS is ended under a leaf the proxy's CA mints for the
  name the client asks for. Every request is checked again: its Host (or
  `:authority`) and the client's SNI must name the CONNECT's destination
  (else 421), and the client must still name the destination as `terminate`
  (else 403).
  The destination is offered HTTP/2 and HTTP/1.1; the client is offered
  HTTP/2 only when the destination chose it, and requests are carried across
  if the two sides differ. Bodies stream both ways as they arrive. An
  HTTP/1.1 upgrade (a WebSocket) gets an upstream connection of its own and,
  once both sides switch, is spliced as bytes.
- `deny`: refused.

A destination the client does not name is refused, unless the client has
`"unnamed": { "action": "tunnel", "ports": [443] }` (ports default to 443;
`tunnel` is the only action allowed). Then it is tunnelled when its port is
listed, still under the private-address rules below, so any public HTTPS host
is reachable without being listed while named destinations keep their own
action and bound credentials. Such a client is no longer limited to its
named destinations: it may tunnel to any public host on those ports, each
CONNECT logged with its destination. A named destination, `deny` included,
is matched on host and port together, so a host denied on one port is still
tunnelled on another port `unnamed` lists.

Either way the upstream is connected before the `CONNECT` is answered, so a
failure is a status, not a dropped connection. Every upstream connection goes
through one connector: resolve the name, check each address, connect to
exactly an address that passed. Private addresses (RFC 1918, CGNAT,
link-local, `192.0.0.0/24`, `198.18.0.0/15`, IPv6 ULA and link-local,
local-use NAT64) are allowed only for destinations in the
client's `private` list. The metadata address (`169.254.169.254`,
`fd00:ec2::254`), unspecified, `0/8`, `240/4` and multicast addresses, and
this host's loopback are never reached; NAT64 (`64:ff9b::/96`) and 6to4
addresses are judged by the IPv4 address inside them; `allow_loopback` lets loopback count as private,
for tests and single-host labs.

Refusals carry `Proxy-Status` (RFC 9209):

| Status | When |
| --- | --- |
| 400 | The CONNECT authority is not `host:port`, or the host cannot be a TLS name |
| 407 | Missing or unknown client credential, or a lapsed lease |
| 403 | Destination not named, denied, or resolving only to addresses the client may not reach |
| 421 | Host, SNI and CONNECT authority disagree on a terminated connection |
| 502 | Resolving, connecting or completing TLS with the destination failed |

## Control API

JSON over the Unix socket (mode 0600). Objects are put whole; ids are opaque
path segments. `purser-types` has the bodies and a client.

```
GET    /v1/status               -> { "boot_id", "version", "ca_pem" }
GET    /v1/events?controller={id}   held JSON Lines stream; first event { "boot_id" }
PUT    /v1/controllers/{id}/clients { "clients": ["<id>", …] }   the controller's others are deleted
PUT    /v1/clients/{id}         { "controller", "group"?, "credential_sha256", "destinations": [{ "host", "port", "action" }],
                                  "private"?: ["host:port"], "unnamed"?: { "action": "tunnel", "ports"?: [443] },
                                  "lease_seconds"? }
PUT    /v1/credentials/{id}     { "destinations": ["host:port"], "header": { "name", "form": "bearer" | "basic" (+ "username") | "raw" },
                                  "material", "generation", "expires_at"? }
PUT    /v1/bindings/{id}        { "client", "credential" }
DELETE /v1/{clients,credentials,bindings}/{id}
```

`boot_id` changes at every start, and a start forgets every object. `ca_pem`
is the CA certificate harnesses trust.

Every client belongs to a controller, which keeps it by holding
`GET /v1/events?controller={id}` open. A client put is refused (409) while
its controller has no stream open. While one is open the controller's
clients do not expire; when the last closes, each client's lease starts
(`lease_seconds`), and a stream opened again before it lapses cancels it.
On every (re)connect a controller puts its objects again and then its full
set of clients, and purser deletes that controller's clients the set leaves
out. The stream ends when the proxy stops. Client ids are global: a put of
an id another controller's client holds is refused (409). Deleting a client
never deletes a credential.

Once a lease lapses the client's new connections are refused (407), and its
open ones (tunnels, terminated connections, upgrades) close after
`grace_seconds`, as they do when the client is deleted or the proxy stops.
During that grace a lapsed client's requests still pass (its controller may
only be late), while a deleted client's are refused (403) at once, and a
client put again under the same id is a new client to them. A client is
forgotten once its connections' grace has passed. A credential put must be identical to the one held (a no-op) or of a
newer generation, else 409; the next request uses the newest. An open
stream keeps the header it was sent with.

On a terminated destination a request gets a credential's header when its
client is bound to the credential, the credential names the destination and
has not expired. Any header of that name the client sent is replaced.
Material never appears in a response, log line or span, and a body that
fails to decode as a credential is refused without quoting it.

## Driver

`purser drive --config drive.toml [--env-file harness.env] [-- command…]`
puts one client (with a fresh random secret), one credential and their
binding, then runs the command with `HTTPS_PROXY`, `https_proxy` and the CA
variables set; without a command it waits for a signal. `--env-file` writes
the same variables (mode 0600) for a harness started elsewhere. It is the
client's controller (`controller`, the client's id by default): it holds the
event stream open, and when the stream ends it connects again at once and
puts everything again (with the same client secret) and its full set. There
is no pause between attempts, so after `reconnect_limit` (3) failures in a
row, which a purser restart can cause, it gives up and stops the harness.
On SIGHUP, and on every reconnect, it reads the material file and puts the
credential with a newer generation (milliseconds since the epoch) if it
changed. The objects are deleted when it ends.

```toml
control_socket = "/run/user/1000/purser/control.sock"
proxy = "purser.internal:3128"        # as the harness reaches it
ca_certificate = "/etc/purser/ca.pem" # as the harness sees it
client = "claude"
group = "lab"

[[destination]]
host = "api.anthropic.com"
port = 443
action = "terminate"

[credential]
id = "claude-oauth"
destinations = ["api.anthropic.com:443"]
header = { name = "authorization", form = "bearer" }
material_file = "/run/user/1000/purser/claude-token"

[harness.env]
CLAUDE_CODE_OAUTH_TOKEN = "placeholder"
# [harness] ca_env defaults to ["NODE_EXTRA_CA_CERTS"]
```

Parts of the leaf certificate settings and the TLS accept step come from
[hudsucker](https://github.com/omjadas/hudsucker) 0.25.0 (MIT); its notice is
in `src/authority.rs`.
