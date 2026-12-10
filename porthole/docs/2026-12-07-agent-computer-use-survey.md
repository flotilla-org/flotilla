# Computer use through porthole: gaps and options

Status: research, with the operator's direction recorded under
[Direction](#direction-operator-2026-12-07). Surveyed on 2026-12-07 from a
Wheelhouse session on Windows; recorded here on 2026-12-10.

The goal: an agent anywhere — a cloud agent or a local crew — is handed a
connection to a portholed machine or app and drives it. The interaction can be
watched, and taken over, in Wheelhouse or another viewer. This works in both
directions: a cloud agent testing on a local Windows box, or a local agent
using a cloud Mac, Windows or Linux machine.

This note surveys where porthole stands against that goal. It compares
porthole with other computer-use systems and lays out the choices to make. It
is a survey, not a design.

## Where porthole stands

**Interface.**
- HTTP/1.1 over a local socket: a Unix socket, or the named pipe
  `\\.\pipe\porthole-<user>` on Windows.
- There is no TCP listener, and no MCP server, OpenAPI document or JSON Schema.
  MCP and OpenAPI appear only as "later" items (roadmap, design spec).
- The wire types live in `porthole-protocol`.

**Operations.**
- Launch a process or artifact, search, track, attach.
- Screenshot (PNG plus bounds and scale), key, text, click, scroll, pointer
  move, pointer down/up (porthole#200), wait, place, replace, close, focus,
  content rect.
- Capture sessions, and an `/events` SSE stream.

**Permissions.**
- Agents have identities and bearer tokens.
- There are four action classes (Observe, Drive, Manage, Record), target
  selectors, durations, and a request → approve → retry flow.
- **But the operator routes are unauthenticated:** any local caller can create
  an identity and approve its own requests (ADR-0006, issues #65 and #90).
- `launched_by_agent` grants are not enforced on surface routes. Every window
  needs its own grant.

**Remote reach.**
- `porthole publications attach --host` forwards the remote porthole socket
  over `ssh -L`, waits for a remote approval, then exports and republishes the
  video and input.
- The encode/decode bridge is macOS-only, and exports are Unix-only.
- An agent with a forwarded socket and token could call `/launches` and drive
  the app ad hoc, but no command does this.
- Tender is not used yet: "Tender will replace the SSH forwarding".

**Perception.**
- Pixels only. Accessibility is used for content rect on macOS, and nothing
  else.
- No element targeting, text read-back, OCR, clipboard, or file-dialog
  handling.

**Platform gaps.**
- **Windows:** no displays, placement, stable/dirty waits, content rect,
  physical units, `key_stroke`, attention, artifact launch, or recording.
- **KWin:** no `button` or `key_stroke`, so no drag and no Jackstay key
  transitions. Stable/dirty waits time out instead of being rejected.

## The neighbouring pieces

**Jackstay affordances** (shipped, ADR-0002):
- The producer publishes full snapshots of a few domains: Media, Navigation,
  Cursor, Scroll and Window. The host publishes Presentation and sends a small
  closed set of verbs.
- It deliberately carries no widget tree, roles, names or bounds, and has no
  request/reply. Hosts cannot tell whether a verb ran.
- `TrackType::AccessibilityEvents` is reserved but unused.
- Wheelhouse's [foreign subtrees](https://github.com/flotilla-org/wheelhouse/blob/main/docs/research/foreign-subtrees.md) research proposes one message shape for
  accessibility trees, carried by Luchs, a toolkit plugin and porthole alike.
  It notes that affordances "can't carry a tree as they stand".

**Jackstay input** (shipped):
- Press identity, typing modes, per-operation statuses (executed, rejected,
  unsupported, partial, uncertain), one controller per target, and
  heartbeats/epochs.
- It is relayed byte-for-byte by porthole's bridge, so it already works
  across hosts.
- The executor is Unix-only, and the consumer-side socket has no token (#142).

**Tender:**
- Publications are opaque byte streams. porthole's HTTP API can be published
  as-is (`tender publish … --endpoint`), the way flotillad publishes
  `flotilla/http`.
- The audience is set by instance fingerprint, within the Trusted Group.
- The transport is SSH only, and the dialled end must be Unix. A Windows box
  can still be reached when it dials out, because links work in both
  directions once up.
- Tender knows instances, not agents. There is no per-agent scoping and no
  per-publication expiry in practice.
- API-made publications don't survive a Tender restart.

**Wheelhouse:**
- Shows Jackstay video, and sends input as a controller.
- Shows the Window and Navigation affordances.
- Never shows input coming from someone else.
- Its own Automation Endpoint (semantic tree, commands, intents) is local and
  unauthenticated, and is not published through Tender.

## How others do it

| | Agent interface | Targeting | Connection model | Watching / takeover |
| --- | --- | --- | --- | --- |
| **Claude API** computer toolset | One toolset with 17 member tools; batches fail partway | Pixels in the returned screenshot's space; `zoom` | App runs the loop; VM recommended | Not covered |
| **Codex** (its own account) | Desktop app plugin; cloud Desktop panel; MCP for others | Screenshots plus accessibility data (demo; not exposed in the CLI) | Per-app approval with "always allow"; Windows foreground only; paired remote desktop hosts | Cloud "Take over" / "Return control" |
| **OpenAI** computer tool | `computer_call` with an `actions` array; DOM refs on the browser path | Pixels, or element refs | "Your application owns the session"; hosted partners | Not covered |
| **Peekaboo** (macOS) | CLI plus stdio MCP; a bridge socket to a host that holds the permissions | `see` gives element IDs, annotated screenshots, OCR (marked non-actionable); ID / query / coordinates | Local, or attach to a bridge host | Visualizer overlay |
| **cua** | Driver over MCP or a socket daemon; gRPC `cua-spacesd` in sandboxes | Ladder: element → pixel → CDP → foreground; `effect` / `verified` | Relay through cua.ai, no port forwarding; bearer tokens; layered permissions with expiring manifests | Live stream; one cursor per agent; human can step in |
| **xa11y** | Rust library; Python and JS bindings; stdio MCP (17 tools) | AX / UIA / AT-SPI2 trees, CSS-like selectors, re-resolving locators, typed stale handles | Local subprocess | None |

Ideas that recur:
- **Element-first, pixels as fallback,** with annotated screenshots whose tags
  map to selectors (Peekaboo, xa11y, cua).
- **Honest results.**
  - "Accepted" is not "done": cua's `verified`, xa11y's `ok`, Peekaboo's
    `retry_safe` and `mutation_dispatched`.
  - Pixel coordinates are tied to the capture they came from, and refused
    once stale: cua's `capture_id`, with a 60-second limit.
  - Coordinate receipts: Peekaboo's `coordinate_context`.
- **The runtime owns sessions and permissions; the agent only holds a handle.**
  - Permission layers can only narrow access.
  - Manifests expire.
  - Session labels are not credentials.
- **Background input by default where the platform allows it** (Peekaboo on
  macOS). Windows is foreground-only, even for Codex.
- **Make the agent visible:** cua gives each agent its own cursor, and both
  Codex cloud and cua let a human take over.

## Code mode and executor.sh

- **Code mode:** the agent writes code against typed APIs generated from tool
  schemas, in a sandbox. Big results, such as screenshots, stay out of the
  model's context unless asked for. Loops and waits run as code.
- **executor.sh** (open source; MIT) wraps remote MCP servers, OpenAPI
  documents (by URL) or GraphQL.
  - It exposes `search`, `describe`, `call` and `execute` over MCP.
  - Binary responses come back as base64 and content type, and image blocks
    are lifted out.
  - Each `execute` is limited to 100 calls and 5 minutes, and a run is lost on
    restart.

So porthole needs typed schemas in a form those tools take:
- either an MCP server over HTTP (or stdio),
- or an OpenAPI document plus an HTTP endpoint the tool can reach.

A named pipe or Unix socket is not reachable from a hosted executor. Long waits
and live sessions belong outside a single `execute`: porthole's surface handles
already fit that.

## Gaps, ranked by what blocks the goal

1. **Authenticated approval.** Self-approval is fine locally but disqualifying
   remotely. Approvals must come from the machine's operator, for example
   surfaced in Wheelhouse from porthole's `/events`. Agent tokens must be the
   real per-agent boundary, since Tender only knows instances.
2. **A schema'd agent interface.**
   - JSON Schema generated from `porthole-protocol`.
   - From that, an MCP server (stdio for local agents, HTTP for remote) and an
     OpenAPI document for executor-style code mode.
   - Screenshots as image content.
3. **A reachable control plane.** Publish porthole's HTTP API through Tender
   (per instance, for example `porthole/http`), instead of `ssh -L`. Issues:
   - the far end must be Unix unless the Windows box dials out;
   - the publication has to be republished after a Tender restart;
   - there is no per-agent audience.
4. **Getting the thing under test onto the machine.**
   - `POST /launches` takes a local path; URLs are rejected.
   - A cloud agent testing its own build needs the artifact delivered: a
     flotilla vessel placed on that host, or a transfer step. That is outside
     porthole today.
   - `launched_by_agent` grants need enforcing, so a launch carries its drive
     grant.
5. **Element-level perception and targeting.**
   - An accessibility tree, element refs, annotated screenshots, and text
     read-back.
   - xa11y already covers AX, UIA and AT-SPI2 in Rust under MIT. Using it
     inside the adapters could avoid writing three backends.
6. **Honest action results.**
   - Tie each action to the capture whose coordinates it used.
   - Report executed / uncertain / verified. Jackstay input's statuses already
     have this vocabulary.
7. **Watching and takeover.**
   - Wheelhouse doesn't show another controller's input or cursor.
   - Jackstay admits one controller per target, which gives the handoff
     semantics for take over / return.
   - The bridge, and therefore remote viewing, is macOS-only.
8. **Platform parity:** the Windows and KWin lists above, and the Windows
   input executor (Unix-only today).

## Where the affordances channel fits

The goal splits into three planes:

- **Control:** create an identity, request and grant access, launch, search
  and track, screenshot on demand. This is request/reply and belongs to the
  machine, so it fits porthole's HTTP API, reached through a Tender Binding.
  Jackstay has no request/reply, and ADR-0002 keeps it that way.
- **Session:** one Jackstay publication per driven surface, carrying video,
  input with statuses, and affordances. The agent and Wheelhouse attach to the
  same publication, so whatever the agent does is what the human sees, and
  taking over is a change of controller.
- **Semantics:** an accessibility tree with element refs and actions. This is
  where "keep it as similar as possible" bites:
  - Affordances, by decision, can't carry it.
  - The reserved `AccessibilityEvents` track, with the shared message shape
    from `foreign-subtrees.md`, would let porthole-captured apps, Luchs,
    toolkit plugins and Wheelhouse's own semantic tree all speak one form.
  - The other option is porthole HTTP routes only. That is simpler, but local
    to porthole's view, and it doesn't reach viewers.

An agent-facing MCP or code-mode API would then be a facade over two
connections:
- the control plane, for launch and grants;
- the session publication, for frames, input and the element tree.

Handing an agent "a connection" would mean handing it:
- a Binding to porthole's control API;
- an agent token;
- and, once the agent is granted, the session's publication name.

## Direction (operator, 2026-12-07)

- **Semantics travel on Jackstay's accessibility track,** not on affordances.
  That is the reserved `AccessibilityEvents` track, with one shape for every
  producer.
- **xa11y is the starting point for element access.**
  - xa11y has no JavaScript of its own beyond `xa11y-js`, a napi-rs Node
    binding: no embedded runtime, script language, browser extension or CDP
    bridge.
  - Its macOS-only `enable-web-accessibility` flips Chromium/Electron's native
    switch.
  - `agent-desktop` (crowecawcaw/agent-desktop) is a separate CLI and MCP
    built on it.
  - xa11y's MCP has about 21 tools and none of them evaluates code.
- **Permissions become stack-wide, not porthole-specific.**
  - Wheelhouse is the likely place to see and answer requests.
  - Rules must be able to auto-allow, for example on dedicated or spun-up
    machines.
  - Another agent must be able to decide.
  - cua's layering is a reference: hard invariants, then risk map, managed
    policy, user policy, launch mode, and expiring manifests (`expires_after`,
    `idle_timeout`), each able only to narrow, with a host callback for what's
    left.
  - Unlike cua, our layers need a way to *grant* through policy or a delegate
    agent, not only to narrow.
- **Builds reach the machine by treating it as a Vessel.**
  - A dedicated machine or VM runs drydock's vessel agent, which already takes
    artifacts by digest, either fetched by URL or pushed, and links them into
    place (`flotilla-drydock/src/agent.rs`; Vessel Delivery and Lowering in
    flotilla's CONTEXT).
  - That needs exposing to the driving agent.
  - This revives the pre-drydock "Portholed Vessel" (porthole CONTEXT.md:139):
    a vessel whose terminal, cleat daemon and agent porthole launches inside a
    logged-in GUI session.
- **MCP and OpenAPI both come from one schema** (2026-12-10), generated from
  `porthole-protocol`.

## Cua Driver in more detail

- **Licence.**
  - The repo root is MIT, and the driver is MIT by inference: no separate
    LICENSE row. Confirm `libs/cua-driver`'s own LICENSE before taking code.
  - FSL-1.1-MIT: Spaces, `cua-spacesd`, the cua.ai relay, the streaming
    crates and the bench.
  - `cua-perception` bundles an AGPL detector.
  - The root README says the streaming wire protocol is MIT, which contradicts
    `LICENSING.md`.
- **Shape.**
  - It is a Rust workspace: `cua-driver` (CLI/MCP daemon), `cua-driver-core`,
    `platform-macos`, `platform-windows`, `platform-linux`, `cua-driver-uia`,
    and `cursor-overlay` (plus a separate MIT `cua-cursor-motion`).
  - Python and TypeScript SDKs are generated over a C ABI and UniFFI.
  - It has its own accessibility layer per platform. There is no xa11y.
- **Background input on Windows** goes as window messages to the target HWND,
  plus UIA Invoke. That is a different route from our `SendInput`, which needs
  the foreground. UIPI blocks elevated targets. On Wayland, background input is
  refused.
- **Results.**
  - `effect` is `confirmed`, `unverifiable`, `suspected_noop`, `partial` or
    `refused`. `verified` comes only from accessibility read-back.
  - Electron and web writes are `unverifiable`.
  - `escalation.recommended` is `px`, `page` or `foreground`.
- **Sessions.**
  - One implicit session per MCP connection, with a 5-minute idle expiry.
  - Labels are not credentials, and a label held by another live connection is
    refused.
  - All sessions share one input queue, and each has its own badged cursor
    overlay.
  - Human takeover is a Spaces feature, not a driver feature.
- **Worth taking** (subject to the licence check): `cursor-overlay`,
  `cua-cursor-motion`, and possibly the YAML/Rego policy evaluator.
- **Worth reading for ideas:** the Windows HWND-message input path and the
  target/effect vocabulary.

## Tables and verbs as the stack's agent API (asked gov and binnacle, 2026-12-07)

Operator's lean: API first, with consistent MCP access across the stack.
Idea: services publish binnacle tables plus rigging verbs, discovered through
Tender. Wheelhouse and later clients then get inspection for free, and one
MCP/code-mode adapter covers every publisher.

**Answer: workable. Only the client side is generic today.**

- **Generic now**
  - rigging-verbs (rigging#77): wire types, catalogue from `verbs` and
    `verbs_params` rows, `when` through rigging-condition, confirm text. It has
    no I/O and builds for wasm.
  - rigging-http-wire and rigging-http-serve.
  - binnacle-described: it needs `GET /tables` plus `GET /tables/{t}/rows`.
    `rows` streams `table` (a Frictionless schema with roles, keys, subject and
    facets), then rows, synced, upsert, delete, resync, count and progress.
    - Transport belongs to the host (`HostRequest`).
    - Flotilla conventions are a mandatory `namespace`, rigging-condition
      `where` and `scope` (the client filters again), ADR 0066 subject address
      kinds, and a `progress` heartbeat. A non-flotilla server can meet all of
      these trivially.
- **Flotilla only**
  - The producer side: VerbDeclaration, `#[derive(Verb)]`, VerbRegistry,
    table describe and serving (flotilla-schema `Describe`), and
    `POST /verbs/{name}` (flotilla-daemon `server/http/verb_api.rs`,
    `server/verbs/invoke.rs`).
  - Caller policy: only callers acting as the user may invoke (flotilla#4182).
  - Moving these into rigging would give every service the same producer
    side.
- **Built since:** binnacle-described reads verbs through rigging-verbs
  (binnacle#435, merged in binnacle#448 on 2026-12-09).
- **Answering 202 and continuing as a command: ruled, not built** (checked
  2026-12-10).
  - flotilla#4217's ruling: subjects run with a concurrency cap. Past a
    response deadline the route answers `202 {"invocation", "command"}`, and
    the outcomes are read from `/v1/commands/{id}`.
  - rigging-verbs has the `Accepted` wire type, tested without a captured
    server answer.
  - flotilla's `POST /verbs/{name}` answers only 200, 400, 404 or 409, and
    flotilla#4217 is open.
- **Record**
  - Mission: flotilla#4105, flotilla views as generic described tables. Its open
    question is that verbs are resolved by the service that owns the subject.
  - MCP: flotilla#4201 (verbs as MCP tools), flotilla#4248 (MCP shape under
    harness code mode), flotilla#4262 (a flotilla-mcp binary).
    - Operator direction in flotilla#4248: support the harnesses' own code mode, not
      build one.
  - Neighbouring: binnacle#281, binnacle#293, binnacle#289 ruling 11, drydock#147 (vessel agent
    as MCP), cleat#57, flotilla#1183 (verbs routed over the mesh).
  - Nothing covers other services publishing tables and verbs, or Tender's
    Publications as a table. Binnacle knows nothing of Tender; the host hands
    it a base URL.
- **Where it gets messy**
  - **Streams and binary.** Tables are snapshots plus deltas. Screenshots, input
    and terminal bytes should be Facets or stream handles, not cells.
    - A verb returns a subject or handle to a stream endpoint, as flotilla#4537
      does for a terminal session.
    - `Wire::Bytes` only goes over CBOR, and rows are held whole.
  - **Results.** `done` is opaque JSON with no typed result schema (ruling 7).
    Large results should be a table or an artifact reference.
  - **Collisions.** Kind and verb names must not collide across services, and a
    client holds one catalogue per server.
  - **Permissions.** The format has none: `when` is a hint (flotilla#4267
    ruling 4), and the server refuses per subject.
    - Tender knows the caller out of band, so identity can be stack-wide.
      Grants need a shared principal model. This is the real design work, and
      it lines up with the stack-wide permissions direction above.
- **Fit for porthole**
  - Table: surfaces and grants.
  - Verbs: launch, focus, click, key and similar.
  - Facets: screenshot url recipe, accessibility tree, input stream.
- **MCP mapping**
  - Tables become one read tool taking a `where` clause.
  - Each verb becomes a tool, with its inputSchema from `verbs_params` and a
    `subjects` list.
  - That mapping belongs beside rigging-verbs, so one adapter covers every
    publisher.
- **Planner and code mode.** The vessel-delivery planner is pure, and one
  executor runs its plan. The direction for the general planner is goal →
  ways → a DAG of steps.
  - Proposed: one bounded executor (budget, concurrency, approvals) runs typed
    verb calls, whether a planner emitted them or an agent wrote them as a
    script.
  - Under harness code mode, the harness owns the script and the executor
    enforces limits.

## Sources

- **Repo surveys** of porthole (`main` plus porthole#200), Jackstay, rigging
  (Tender), flotilla and wheelhouse.
- **Web:**
  - https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
  - https://developers.openai.com/api/docs/guides/tools-computer-use
  - https://github.com/openclaw/Peekaboo
  - https://cua.ai/docs
  - https://github.com/xa11y/xa11y and https://xa11y.dev
  - https://executor.sh/docs
  - https://blog.cloudflare.com/code-mode/
  - https://www.anthropic.com/engineering/code-execution-with-mcp
- **Codex:** Codex CLI 0.160 answered about its own computer use in a Cleat
  session, citing learn.chatgpt.com/docs/computer-use, /browser and
  /remote-connections.
