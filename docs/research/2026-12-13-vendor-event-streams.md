# Sandbox lifecycle events without polling, by vendor

2026-12-13

## Scope and how to read

This note records how a client can learn that a sandbox, VM or container was created, started, stopped, paused, resumed, destroyed or failed without polling for it. It covers the cloud sandbox vendors flotilla has drydock modules for or has surveyed, and three local runtimes (Docker Engine, Hyper-V and Firecracker).

Each mechanism is classed as one of:

| Class | Meaning |
| --- | --- |
| FEED | A long-lived stream the client opens (SSE, NDJSON over HTTP, WebSocket, gRPC stream, Docker-style `/events`). Scope is account, org or project wide, or per sandbox. |
| WEBHOOK | The vendor POSTs events to a URL the client registers. |
| NONE | Polling only. |

Long-poll calls (a GET that blocks until the state changes or a timeout passes) are recorded but are not counted as feeds. Per-sandbox log or process-output streams are left out unless they also carry lifecycle state.

Only vendor API references, official docs and official SDK or server source on GitHub were used. Every source was read on 2026-12-13. Each fact carries a tag such as [D1], and each section's source list maps tags to URLs. Source links are pinned to a commit where the repository allowed it. **UNDOCUMENTED** marks a mechanism or detail found in SDK, spec or server source but absent from the published docs. "Not stated" means the sources do not say, and nothing has been inferred unless the text says so.

## Daytona

The public repository `daytonaio/daytona` is archived; its README says core development "moved to a private codebase" in June 2026 [D1]. The last public server source is tag `v0.190.0`. Current SDKs and API contracts live in `daytona/clients` [D2]. Server-source claims below therefore describe v0.190.0, not necessarily what runs today.

Daytona has two feeds and webhooks.

### FEED: v0 Socket.IO notification gateway (org scope)

The SDK docs say the `v0` SDK "streams sandbox state changes over a WebSocket (Socket.IO) connection by default", one connection per client, with "a sparse polling safety net" alongside and polling as the fallback [D3][D4]. The docs give no endpoint, event names or protocol.

UNDOCUMENTED, from v0.190.0 server source [D5][D6]:

- **Endpoint:** path `/api/socket.io/`, websocket transport only. Auth is `handshake.auth.token` (JWT or API key). An `organizationId` query parameter joins the org room after a membership check.
- **Scope:** the organization. A Redis adapter fans events out across API nodes. A user removed from the org is evicted from the room.
- **Events:** `sandbox.created` (full `SandboxDto`), `sandbox.state.updated` (`{sandbox, oldState, newState}`), `sandbox.desired-state.updated` (`{sandbox, oldDesiredState, newDesiredState}`). Snapshot, volume and runner events share the socket.
- **States** (22): creating, restoring, destroyed, destroying, started, stopped, starting, stopping, error, build_failed, pending_build, building_snapshot, unknown, pulling_snapshot, archived, archiving, resizing, snapshotting, forking, pausing, paused, resuming [D7].
- **Follow-up GET:** not needed; each event carries the full sandbox record.
- **Resume:** none. No replay or Socket.IO connection-state recovery is configured, so events emitted while disconnected are lost. No sequence numbers.
- **Heartbeat:** Socket.IO's own ping only.
- **Ordering, limits:** not stated.

The current SDK changelog says `.v0` now subscribes only while a call is waiting, and only for that sandbox [D8].

### FEED: v2 sandbox events WebSocket (per-sandbox subscriptions, many per socket)

UNDOCUMENTED on the docs site: the published `openapi.json` is the v1 API and has no `/events`, and `llms.txt` lists no page for it [D9][D10]. It is specified in the clients repository's contract files and implemented in the v2 SDKs [D11][D12][D13][D14].

- **Endpoint:** `POST /events/{region}/ticket` (needs `read:sandboxes`) returns `{ticket, expires_in_ms: 30000, subprotocol}`. Then `GET /events/{region}` with a WebSocket upgrade and `Sec-WebSocket-Protocol: daytona.events.v1, daytona.ticket.<ticket>`. One socket per regional endpoint, keyed by the `X-Daytona-Cell` response header [D11][D12].
- **Scope:** per sandbox. The client sends `{"type":"subscribe","ids":[{id,known}]}`, up to 1,000 ids per frame and 20,000 per socket. There is no account-wide subscription, so sandboxes created by another client are not seen [D12].
- **Frames:** `snapshot` (current state on subscribe) and `event` (a change), both `{id, status, version, error}`; `error` with `NOT_FOUND` (with `was_known`), `LIMIT` or `MALFORMED` [D12].
- **Statuses:** queued, pending, assigned, booting (in progress); running, stopping, deleting, pausing (live); stopped, paused (at rest); deleted, failed, lost (terminal) [D12].
- **Resume:** no cursor and no history. On reconnect the client re-subscribes and gets a fresh `snapshot`; "intermediate states may be omitted in favor of the latest state". The contract tells clients to re-subscribe every 60 s to reconcile [D12].
- **Ordering:** per id by `version`: apply a frame whose version is at least the one held, drop a lower one. A later frame at the same version may correct a provisional status. Order between ids is not stated [D12].
- **Terminal states:** SDKs confirm a reported terminal status with one HTTP GET, because a terminal status may be provisional until the platform commits it [D12].
- **Heartbeat:** the server pings about every 30 s with a 10 s pong deadline; the client pings after 5 s of silence. Close code 1001 means reconnect, 4401 means the credential is invalid [D12].
- **Limits:** 64 KiB per frame; 100 inbound frames/s; 8,000 subscribe ids/s per socket; 200,000 subscriptions per project; 1,024 sockets per credential and 4,096 per project; ticket mints 120/min with burst 1,024; a 60 s authorization lease [D12].
- **Follow-up GET:** needed for anything beyond status (name, labels, resources).

A long-poll fallback, `GET /sandboxes/batch-wait?ids=…&wait=|wait_exact=&timeout_ms=`, takes at most 200 ids [D11].

### WEBHOOK (Svix)

- **Registration:** the docs describe the dashboard only (Webhooks, Add Endpoint, HTTPS URL, event filter), and say to contact support if the page is missing [D15]. The API can initialise the org's webhook application and return a Svix consumer portal URL: v1 `POST /webhooks/organizations/{organizationId}/initialize` and `/app-portal-access` [D16]; v2 `/orgs/{org_id}/webhooks/{initialize,portal-access,refresh-endpoints}` [D11].
- **v1 events (docs site):** `sandbox.created` `{event, timestamp, id, organizationId, state, sandboxClass, createdAt}` and `sandbox.state.updated` `{event, timestamp, id, organizationId, oldState, newState, updatedAt}`, plus snapshot and volume events [D15][D17][D18]. Destruction is a state update to `destroyed`; there is no separate event.
- **v2 events (UNDOCUMENTED on the docs site, in the clients OpenAPI `webhooks` section):** `v2.sandbox.created`, `v2.sandbox.status_changed`, plus `v2.volume.*`, `v2.image.*`, `v2.snapshot.*` and `v2.wallet.{low_balance,depleted}`. Payload `{type, timestamp, organization_id, project_id, occurred_at, from_status?, sandbox: {id, name, status, class, region_id, labels, created_at, error}}` [D11].
- **Signing (v2 OpenAPI text):** Svix headers `svix-id`, `svix-timestamp`, `svix-signature`, verified with the endpoint's `whsec_` secret; reject timestamps more than 5 minutes off; deduplicate on `svix-id` [D11].
- **Ordering:** "Deliveries are not ordered"; order one resource's events by `occurred_at` [D11].
- **Retries:** not stated by Daytona. Svix's documented default is immediately, then 5 s, 5 min, 30 min, 2 h, 5 h, 10 h, 10 h; success is a 2xx within 30 s; an endpoint failing for 5 days is disabled [D19]. Whether Daytona keeps that default is not stated.

Sources, all accessed 2026-12-13:
- [D1] https://github.com/daytonaio/daytona/blob/main/README.md
- [D2] https://github.com/daytona/clients
- [D3] https://www.daytona.io/docs/en/typescript-sdk.md
- [D4] https://www.daytona.io/docs/en/python-sdk.md
- [D5] https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/notification/gateways/notification.gateway.ts
- [D6] https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/notification/services/notification.service.ts
- [D7] https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/sandbox/enums/sandbox-state.enum.ts
- [D8] https://github.com/daytona/clients/blob/main/changelog.d/723-v0-event-waits.changed.md
- [D9] https://www.daytona.io/docs/openapi.json
- [D10] https://www.daytona.io/docs/llms.txt
- [D11] https://github.com/daytona/clients/blob/main/contract/api-openapi.json
- [D12] https://github.com/daytona/clients/blob/main/contract/sandbox-events-protocol.json
- [D13] https://github.com/daytona/clients/blob/main/sdk-typescript/src/v2/events.ts
- [D14] https://github.com/daytona/clients/tree/main/sdk-go/internal/events
- [D15] https://www.daytona.io/docs/en/webhooks.md
- [D16] https://www.daytona.io/docs/en/tools/api.md
- [D17] https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/webhook/constants/webhook-events.constants.ts
- [D18] https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/webhook/dto/webhook-event-payloads.dto.ts
- [D19] https://docs.svix.com/retries

## E2B

E2B has webhooks and a REST event history. It has no feed.

### Event history API (polling, not a feed)

`GET /events/sandboxes` (team scope) and `GET /events/sandboxes/{sandboxID}`, with `offset`, `limit` (at most 100), `orderAsc` and repeatable `types` [E1][E2]. Paging is by offset; there is no since-id or cursor, though each event's `id` and `timestamp` allow deduplication. Retention is 7 days "by default"; source has `DefaultEventsTTLDays = 7` and `MaxEventsTTLDays = 365` [E3]. The public OpenAPI has no SSE, NDJSON or WebSocket lifecycle operation [E2], and the SDK repository has no lifecycle stream [E4]. Internally events travel on a Redis stream `sandbox.events.stream` [E5], which clients cannot reach.

### WEBHOOK

- **Registration:** by API, per project: `POST /events/webhooks` with `{name, url, enabled, events[], signatureSecret}`; GET, PATCH and DELETE on `/events/webhooks/{id}`; `/deliveries` (cursor-paged attempt log) and `/stats` [E6][E2].
- **Events:** `sandbox.lifecycle.created`, `.killed`, `.updated`, `.paused`, `.resumed`, `.checkpointed` [E6][E3]. There is no failed event: failure arrives as `killed` with `kill_reason` (request, timeout, admin, orphaned, base_template_missing, seal_failed, resume_failed, unknown) [E3].
- **Payload:** `{id, version: "v2", type, timestamp, event_category, event_label, event_data: {sandbox_metadata, execution: {started_at, vcpu_count, memory_mb, execution_time}, kill_reason | pause_mode | resume_mode | set_timeout}, sandbox_id, sandbox_execution_id, sandbox_template_id, sandbox_build_id, sandbox_team_id, events_ttl_days}` [E6]. Enough to track state; not the full sandbox record.
- **Signing:** `e2b-signature` = base64 of SHA-256 over secret + raw body, padding stripped; `e2b-signature-version: v1` [E6]. It is a keyed hash rather than an HMAC, and no timestamp is signed, so replay protection is not provided by the signature (my reading; the docs do not discuss replay). Other headers: `e2b-webhook-id`, and `e2b-delivery-id`, which changes on each retry [E6].
- **Delivery:** at most 3 attempts; 4xx, 5xx, timeout and network errors all count as failure; deliveries can repeat, so deduplicate on the payload `id` [E6]. The sender is a gRPC backend outside the public repository [E7].
- **Ordering:** not stated.

Sources, all accessed 2026-12-13:
- [E1] https://docs.e2b.dev/sandbox/lifecycle-events-api.md
- [E2] https://github.com/e2b-dev/infra/blob/main/spec/openapi.yml
- [E3] https://github.com/e2b-dev/infra/blob/main/packages/shared/pkg/events/sandbox.go
- [E4] https://github.com/e2b-dev/E2B
- [E5] https://github.com/e2b-dev/infra/blob/main/packages/shared/pkg/events/delivery_redis_streams.go
- [E6] https://docs.e2b.dev/sandbox/lifecycle-events-webhooks.md
- [E7] https://github.com/e2b-dev/infra/blob/main/packages/api/internal/handlers/webhooks_backend.go

## Runtime (withruntime.com)

Runtime has webhooks and an OpenTelemetry log export, both push. It has no feed.

- **Event list (polling):** `GET /v2/events?cursor=&limit=&type=&resourceId=`, `limit` at most 200, returns the organization's events from the last 14 days, newest first. Event shape `{id: "evt_…", object: "event", type, resourceId, state?, reason?, exitCode?, pausedAt?, createdAt}` [R1]. The `next` cursor pages backwards; nothing documents tailing new events with it.
- **Long poll (per sandbox):** `GET /v2/sandboxes/{id}?wait=<≤60>&ifState=<last state>` answers when the state differs or the wait ends. States: `starting`, `running`, `paused`, `deleted`, `error` [R2][R3].
- **WEBHOOK:** registered by API, `POST /v2/webhooks {url, events[]}` with at most 32 event types, default `["*"]`; the `whsec_` secret is returned once; list and delete exist [R4]. A webhook is sent for every event "with the same `id` and `type`"; header names appear only in field descriptions: `runtime-webhook-id` (the event `id`) and `runtime-event-type` [R4]. Event names seen in the docs: `sandbox.created`, `sandbox.paused`, `sandbox.stopped`, `sandbox.still_paused` (every 30 days paused), `<kind>.start_ended`, `<kind>.start_given_up` [R5][R2]. Signing scheme, retries, ordering and body schema are not stated.
- **OTel export:** `POST /v2/otel {endpoint, headers, events}` sends events as OTLP logs to `<endpoint>/v1/logs` [R6]. This is a second push path into a collector the client runs.
- **SDKs:** the public repository holds only generated clients (TypeScript, Python, Go, Java, Ruby). Its `EventStream` is NDJSON exec and run output, not lifecycle [R7].

Sources, all accessed 2026-12-13:
- [R1] https://withruntime.com/docs/reference/events.md
- [R2] https://withruntime.com/docs/reference/sandboxes.md
- [R3] https://api.withruntime.com/v2/openapi.json
- [R4] https://withruntime.com/docs/reference/webhooks.md
- [R5] https://withruntime.com/changelog.md
- [R6] https://withruntime.com/docs/reference/otel.md
- [R7] https://github.com/withruntime/runtime

## Tensorlake

Tensorlake has project-scoped webhooks. It has no feed.

- **Registration:** dashboard only (Project, Webhooks, Create webhook): a name, an HTTPS URL without embedded credentials and at least one event type. Org or project admins only. Delivery can be paused, and "Test webhook" sends a signed synthetic event [T1][T2][T3]. The public OpenAPI has no sandbox webhook endpoints; its only webhook path, `/documents/v1/webhooks`, belongs to Document AI [T4][T5].
- **Signing:** Svix headers `svix-id`, `svix-timestamp`, `svix-signature`, secret prefixed `whsec_`, verified over the raw body [T6].
- **Delivery:** "at least once and is not ordered". Deduplicate on `event_id`, which is stable across retries. To order, compare `source_revision` numerically, then `source_ordinal`, within one `source_id`. "Svix retries failed endpoint attempts"; no schedule is given [T1][T7].
- **Events:** `tensorlake.sandbox.created`, `.running`, `.suspended`, `.resumed` (the new generation starts as `pending`), `.terminated` (no failure) and `.failed`; application and request events besides [T7].
- **Payload:** envelope `event_id, event_type, event_version (1), occurred_at, project_id, source_id, source_revision (decimal string), source_ordinal, data`; `data` holds `previous_status` and a `sandbox` object with `id, name, type, image, generation_id, status, outcome, outcome_reason` (allowlisted, e.g. `out_of_memory`, `timeout`), `snapshot_id, created_at, resources` [T7]. That is a full record, so a follow-up GET is rarely needed.
- **No feed:** the only SSE endpoints are per-process output (`/api/v1/processes/{pid}/output|stdout|stderr/follow`) [T4].
- **Blocking waits:** `POST /sandboxes` blocks until running unless `wait: false`, which returns 202 with advice to "Poll `GET /sandboxes/{id}`". Resume takes `wait_ms` up to 30,000 [T4]. The Rust SDK caps lifecycle waits at 30 s and otherwise polls every 2 s [T8].

Sources, all accessed 2026-12-13:
- [T1] https://docs.tensorlake.ai/platform/webhooks/overview.md
- [T2] https://docs.tensorlake.ai/platform/webhooks/configuration.md
- [T3] https://docs.tensorlake.ai/platform/webhooks/testing.md
- [T4] https://docs.tensorlake.ai/api-reference/openapi.yaml
- [T5] https://github.com/tensorlakeai/tensorlake/blob/main/openapi.yaml
- [T6] https://docs.tensorlake.ai/platform/webhooks/signature-verification.md
- [T7] https://docs.tensorlake.ai/platform/webhooks/events.md
- [T8] https://github.com/tensorlakeai/tensorlake/blob/main/crates/cloud-sdk/src/sandboxes/mod.rs

## Modal

Modal has no lifecycle feed and no webhook. It has per-sandbox long polls.

- **No webhook:** Modal's alerts go to Slack and cover functions, budgets and limits, not sandboxes [M1]. The `modal.Sandbox` reference documents no events or callbacks; its only watch is `filesystem.watch` [M2].
- **Server streams:** the only streaming RPCs touching sandboxes are `AppGetLogs` and `SandboxGetLogs`, returning `stream TaskLogsBatch` [M3]. They are bounded by a `timeout` and resumed by `last_entry_id`; the Python SDK reopens them every 55 s [M4]. UNDOCUMENTED: `TaskLogs.task_state` (CREATED, QUEUED, WORKER_ASSIGNED, LOADING_IMAGE, ACTIVE, COMPLETED, IDLE, PREEMPTED and others) and `TaskLogsBatch.app_done`, `eof`, `sandbox_id` sit in the log messages [M3]. `AppGetLogs` is app-scoped and could therefore carry task state for many sandboxes in one app. That is unverified: no SDK code reads `task_state` for sandboxes, and the docs present these RPCs as log streams only.
- **UNDOCUMENTED `SandboxGetEvents`:** a unary call returning exec, TCP and HTTP activity records (not lifecycle), by tail (1–1,000) or by `since`/`until` range with a page token, oldest first [M3][M5].
- **Per-sandbox long polls:** `SandboxWait`/`SandboxWaitV2` returns a result once the sandbox terminates; the SDK loops 10 s long polls [M6][M7]. The docs say only "Wait for the Sandbox to finish running" [M2]. `SandboxWaitUntilReady` (documented as `wait_until_ready(timeout=300)`), `SandboxGetTaskId`, `SandboxGetTunnels`, `SandboxSnapshotWait` and `SandboxGetExitSnapshot` also take timeouts [M3].
- **UNDOCUMENTED status detail:** `SandboxStatus` has states CREATED, SCHEDULED, STARTING, READY, TERMINATING, TERMINATED, a `TerminationReason` (EXITED, FAILED, START_FAILED, USER_TERMINATED, PREEMPTED, MEMORY_*, TIMEOUT, IDLE_TIMEOUT, SPEND_LIMIT, SCHEDULING_TIMEOUT and others), `exit_code`, `since` and `deadline` [M3]. It is read by the unary `SandboxGetStatus`.
- **Persistent sandboxes:** pause and resume are unary RPCs (`SxSandboxPause`, `SxSandboxResume`, `SxSandboxGet`) the SDK calls experimental; their `wait()` polls every 1 s [M3][M8].
- **Listing:** `SandboxList` (by app, environment, tags, `include_finished`, `before_timestamp`) is polling only [M3].

Sources, all accessed 2026-12-13:
- [M1] https://modal.com/docs/guide/slack-notifications
- [M2] https://modal.com/docs/reference/modal.Sandbox
- [M3] https://github.com/modal-labs/modal-client/blob/367e2c1528d421cc8508eacc1864093d1205df05/modal_proto/api.proto
- [M4] https://github.com/modal-labs/modal-client/blob/main/py/modal/_logs_manager.py
- [M5] https://github.com/modal-labs/modal-client/blob/main/py/modal/sandbox/_events.py
- [M6] https://github.com/modal-labs/modal-client/blob/main/py/modal/sandbox/_common.py
- [M7] https://github.com/modal-labs/modal-client/blob/main/py/modal/sandbox/_impl_v1.py
- [M8] https://github.com/modal-labs/modal-client/blob/main/py/modal/sandbox/_impl_persistent.py

## Namespace (instances and devboxes)

Namespace has a per-instance HTTP callback set at create time, a per-instance gRPC stream that ends at RUNNING, and a latest-event-per-instance list. It has no account-wide feed. Proto references are to the Buf module at commit f9ce1505 (2026-12-10).

- **WEBHOOK (per instance):** `CreateInstanceRequest.http_event_callback` (`HttpCallbackEndpoint`): "We'll HTTP POST on this URL whenever the instance changes state", with the JSON-serialised `InstanceEventMetadata` as the body [N1]. Devboxes take `instanceEventCallback` at create, which "receives lifecycle events, as JSON, for every compute instance backing the Devbox" and "cannot be changed after creation" [N2]. The namespace.so prose docs never mention the instance callback; it is documented in published proto comments and the TypeScript SDK reference only.
- **Payload:** `InstanceEventMetadata {emitted_at, tenant_id, instance_id, status, labels}`, with status one of PENDING, CREATING, RUNNING, DESTROYING, DESTROYED, SUSPENDING, SUSPENDED, ERROR [N1]. No previous status, event id or failure detail; `DescribeInstance` is needed for more.
- **Signing:** the shared callback type in `namespace/stdlib/callback.proto` can sign with a secret: `X-Namespace-Signature: ts=<timestamp>,sha256=<hmac>`, HMAC-SHA256 over `<timestamp>,<body>`; headers can be static or resolved from a secret [N3]. The changelog introduced authenticated callbacks on 2026-05-06 for reservation updates [N4]. Whether signing applies to instance callbacks is not stated.
- **Delivery and retries:** not stated. `ListInstanceNotificationsRequest.only_pending_events` ("only pending events that have not yet been delivered") suggests the server tracks delivery [N1].
- **`ListInstanceNotifications` (unary, polling):** "Each instance has at most one event … representing its most recent state change", most recent first, filterable by `instance_ids`, with a `limit` "always capped to an internal number" [N1]. The permission is described as "List recent lifecycle events" [N5]. Latest state only, no history, no cursor.
- **FEED, per instance, startup only: `WaitInstance`** returns `stream WaitInstanceResponse`, each message carrying the full `InstanceMetadata` plus container status. "When the instance reaches the RUNNING state, the server terminates the stream." `destroyed_ok` lets destruction during the wait succeed; a failed creation returns `Internal` [N1]. No resume, heartbeat or ordering statement. Streaming RPCs use Connect streaming framing [N6]. `WaitInstanceSync` is the unary form.
- **No account-wide feed:** `ListInstances` (cursor, `not_older_than`, labels) is polling. `AuditService.StreamListEntries` is "a finite, resumable snapshot" of user-initiated audit entries with a `resume_cursor`, not a live tail [N7]. The devbox SDK says `info` "is not a live subscription to server-side changes" [N2].
- **UNDOCUMENTED, private package:** `namespace.private.devbox.v1beta.DevBoxService.StreamActivate` (activation progress) and in-guest agent RPCs `WatchBoot` and `StreamQueryState` appear in the module's `private/devbox/` files [N1]. None is a client lifecycle feed.

Sources, all accessed 2026-12-13:
- [N1] https://buf.build/namespace/cloud/file/main:namespace/cloud/compute/v1beta/compute.proto
- [N2] https://namespace.so/docs/reference/typescript-sdk/devboxes
- [N3] https://buf.build/namespace/cloud/file/main:namespace/stdlib/callback.proto
- [N4] https://namespace.so/changelog
- [N5] https://namespace.so/docs/security/permissions
- [N6] https://namespace.so/docs/reference/api
- [N7] https://buf.build/namespace/cloud/file/main:namespace/cloud/audit/v1beta/audit.proto

## Docker Sandboxes

### Cloud: NONE published

- **Published API:** OpenAPI 3.2 at base `https://connect.docker.com/sandboxes`, with no events, watch, SSE or webhook path. The introduction says "A 202 response means work is still in progress; read the resource until it reaches the expected state" [K1]. Yet eight 202 responses say "read it or follow its events until completion" without an events endpoint to follow [K1].
- **Statuses:** creating, starting, running, stopping, stopped, deleting, degraded, failed [K2].
- **TS SDK** (`@docker/sandboxes` 0.54.0 on npm; its source repository is not public): `waitUntilRunning`, `waitUntilStopped`, `waitUntilDeleted` poll a conditional GET with an ETag (`dist/sandboxes-client.js` in the published package) [K3].
- **UNDOCUMENTED per-operation SSE:** the Go SDK's generated `/v0` models describe an operation event feed: `operation.progress`, `operation.completed`, `operation.failed`, and `heartbeat` "every 15 seconds"; the SSE `id:` is the operation etag and `Last-Event-ID` resumes ("A value that is not an id the feed issued is ignored"); gated by feature flag `operation.get_events` [K2]. It covers one operation, not the account, and the path is absent from the models. The SDK's own `Wait` polls `GET /v0/operations/{id}` [K4].
- **UNDOCUMENTED hint:** `GET /v1/composition` returns `CoreCapabilities.eventTypes?: string[]` in the TS SDK's type definitions (`dist/routes.d.ts`) [K3]. It is absent from the published spec and its meaning is not stated.
- **No webhook.** AI Governance SIEM forwarding pushes audit records, but its "session lifecycle" records mark the start and end of each daemon run, not sandboxes, and cover local sandboxes only [K5][K6].

### Local sandboxd: FEED, effectively UNDOCUMENTED

- The docs carry one sentence: "`sbx events --json` emits newline-delimited JSON" [K7]. There is no CLI reference page for the command, and it is hidden from `sbx --help`.
- The installed `sbx` v0.48.0 help text says it subscribes "to the daemon event stream and print[s] events as they occur", filtered by event-type family (e.g. `sandbox.lifecycle`) with dot-boundary prefix matching, and runs until interrupted. (Read from the local binary's `--help`; not a web source.)
- **Scope:** all sandboxes on the local daemon. The SDK reaches the daemon over `sandboxd.sock` (macOS) or `\\.\pipe\docker_kaname_sandboxd` (Windows) [K8].
- The daemon-side endpoint, event names below `sandbox.lifecycle`, payload, resume, heartbeat and ordering are not documented. `sbx events` was not run for this note.

Sources, all accessed 2026-12-13:
- [K1] https://github.com/docker/docs/blob/79433868d4795f4a5a72c5d036f22ef3f191e856/content/reference/api/sandboxes/api.yaml
- [K2] https://github.com/docker/sandbox-sdk/blob/a6aa74e593baa183d840476c4b056c5fda63a4b9/go/internal/wire/models.gen.go
- [K3] https://www.npmjs.com/package/@docker/sandboxes (version 0.54.0, package contents)
- [K4] https://github.com/docker/sandbox-sdk/blob/a6aa74e593baa183d840476c4b056c5fda63a4b9/go/operation.go
- [K5] https://github.com/docker/docs/blob/79433868d4795f4a5a72c5d036f22ef3f191e856/content/manuals/ai/governance/reference/audit-records.md
- [K6] https://github.com/docker/docs/blob/79433868d4795f4a5a72c5d036f22ef3f191e856/content/manuals/ai/governance/organization/audit/_index.md
- [K7] https://github.com/docker/docs/blob/79433868d4795f4a5a72c5d036f22ef3f191e856/content/manuals/ai/sandboxes/workflows/automation.md
- [K8] https://github.com/docker/sandbox-sdk/blob/a6aa74e593baa183d840476c4b056c5fda63a4b9/go/local_daemon.go

## Archil

Archil has no sandbox lifecycle feed or webhook; polling only.

- The control plane OpenAPI has no stream, watch or webhook path for sandboxes [A1][A2]. `SandboxState`: pending, running, pausing, paused, stopping, stopped, exited, failed, deleting, deleted [A2].
- The docs tell clients to "poll [Get Sandbox] until it is `running`" [A3], and to poll image status [A4]. The Python SDK polls every 0.5 s (`_POLL_INTERVAL_SECONDS`) [A5].
- Pausing closes attached process WebSockets [A6]; that is a side effect, not an event.
- Archil's only webhook is for Git pushes: one HTTPS endpoint per account, event `push`, signed `X-Archil-Signature: t=<unix>,v1=<HMAC-SHA256 over "<t>.<body>">` with a 5-minute tolerance, at-least-once with backoff retries until a 2xx within 10 s, ordered per repo [A7]. It shows Archil has the delivery machinery, but it carries no sandbox events.

Sources, all accessed 2026-12-13:
- [A1] https://docs.archil.com/llms.txt
- [A2] https://docs.archil.com/api-reference/sandboxes/get-sandbox.md
- [A3] https://docs.archil.com/compute/sandboxes/introduction
- [A4] https://docs.archil.com/compute/sandboxes/images
- [A5] https://github.com/archil-data/archil-sdk/blob/172ceeadb59f258db2f861be19aec741459fa6c7/python/archil/_sandbox.py
- [A6] https://docs.archil.com/api-reference/sandboxes/pause-sandbox.md
- [A7] https://docs.archil.com/git/webhooks

## Fly Sprites (baseline)

The docs moved: docs.sprites.dev redirects to docs.fly.io/sprites, and the old `/api/v001-rc48/` pages return 404 [F1]. The changefeed belongs to the Sprites 2 beta API (version `2026-12-01`, header `Sprites-Api-Beta: 2026-12-01`) [F2][F3].

### FEED: changefeed (org scope, and per Sprite)

- **Endpoints:** `GET /v1/changefeed` covers every Sprite in the org, with `label` ("Only Sprites with this label.") and `timeout_ms` (at most 3,600,000). `GET /v1/sprites/{name}/changefeed` covers one Sprite and also sends `automations` on open and on change. Both return `application/x-ndjson` lines of `ChangefeedEvent | ErrorEvent` and need a full-access token [F2].
- **Contract (verbatim, org feed):** "A live NDJSON feed. Open it, then list Sprites so no change falls between the two; list again after reconnecting. Each change sends the whole record with the fields that `changed`. Keep records by `ref` and keep the newer `updated_at_ms`. Lasts at most an hour. Needs a full-access token." [F2]
- **Event types:** `changefeed_status` (`following`, then `timeout`); `sprite` (`{sprite, changed}`); `sprite_deleted` (`{ref, name}`); `automations` (`{ref, automations}`); `heartbeat` (`{at_ms}`, "every 15 seconds") [F2].
- **States:** `running`, `warm` ("stopped with its runtime kept"), `suspended` ("stopped with its memory in its disk"), `cold`, `error`, `deleting`; `stop_reason.reason` (only `spend_limit`), `last_error`, `last_error_message` [F2]. There is no explicit created event; a new Sprite presumably arrives as a `sprite` event.
- **Resume:** none. No cursor, offset or `Last-Event-ID`; the documented recovery is to list again after reconnecting [F2].
- **Ordering:** not stated beyond "keep the newer `updated_at_ms`" per `ref` [F2].
- **Limits:** one hour per connection, ended by `changefeed_status: timeout`. Errors after the stream starts arrive as an `ErrorEvent` while HTTP stays 200; before it, 400, 401, 403, 429 [F2].
- **Follow-up GET:** not needed; `sprite` events carry the whole record. The schema notes "Fields not described here are internal and may change." [F2]
- **Partly UNDOCUMENTED:** the rendered docs have no changefeed page; it appears only in the machine-readable beta spec that the Sprites 2 overview links [F2][F3]. The `ChangefeedEvent` schema lacks `ref`, `name`, `automations` and `at_ms` properties, which appear only in descriptions [F2]. None of the Go, JS or Python SDKs calls it [F4][F5][F6].

### FEED: streamed list (org scope, weaker)

`GET /v1/sprites` with `Accept: application/x-ndjson` returns `SpriteStreamEvent` lines: "A sprite's state, sent first for each sprite and again whenever its status or version changes, or a heartbeat, sent every 30 seconds without other events" [F7][F8]. Records are partial (`name`, `status`, `running_version`, `last_running_at`, `last_warming_at`, `stop_reason`, `org`). There is no delete event, resume, ordering or lifetime statement. The Sprites 2 spec says to "prefer `GET /v1/changefeed`" [F2]. The CLI's `sprite list --watch` offers live updates [F9]; whether it uses this stream cannot be checked, as the CLI source is not public.

No webhook: the docs mention webhooks only as inbound targets of a Sprite's URL. Per-Sprite `/ports/watch` and `/fs/watch` WebSockets carry ports and files, not lifecycle [F1][F10].

Sources, all accessed 2026-12-13:
- [F1] https://github.com/superfly/sprites-docs/blob/b58ad12b9a5c31ee5e85622cfac653b858faaa15/api/asyncapi.json
- [F2] https://api.sprites.dev/openapi.json?version=beta-2026-12-01
- [F3] https://github.com/superfly/sprites-docs/blob/b58ad12b9a5c31ee5e85622cfac653b858faaa15/sprites-2/overview.mdx
- [F4] https://github.com/superfly/sprites-go
- [F5] https://github.com/superfly/sprites-js
- [F6] https://github.com/superfly/sprites-py
- [F7] https://api.sprites.dev/openapi.json
- [F8] https://docs.fly.io/sprites/api/sprites/list-sprites
- [F9] https://github.com/superfly/sprites-docs/blob/b58ad12b9a5c31ee5e85622cfac653b858faaa15/cli/commands.mdx
- [F10] https://github.com/superfly/sprites-js/blob/fb640a0928b21d6462567502f1256da4792a7fd1/src/watch.ts

## Docker Engine API `/events`

FEED, daemon scope.

- **Endpoint:** `GET /events` (operation `SystemEvents`); the docs list API v1.57 as current [G1][G2]. Every event is stamped `scope: "local"`, or `swarm` for cluster events [G3].
- **Types:** builder, config, container, daemon, image, network, node, plugin, secret, service, volume [G4]. Container actions: attach, commit, copy, create, destroy, detach, die, exec_create, exec_detach, exec_start, exec_die, export, health_status, kill, oom, pause, rename, resize, restart, start, stop, top, unpause, update, prune [G2]. `health_status` and `exec_create` carry suffixes (`health_status: healthy`), which the `event` filter matches by prefix [G5].
- **Filters:** config, container, daemon, event, image, label, network, node, plugin, scope, secret, service, type, volume, as JSON `map[string][]string` [G2].
- **Format:** newline-delimited JSON. The server negotiates `application/jsonl`, `application/x-ndjson`, `application/json-seq` or `application/json` from `Accept`, defaulting to `jsonl` at API 1.52 and later [G2][G6]. Message: `{Type, Action, Actor: {ID, Attributes}, scope, time, timeNano}`.
- **Resume:** by time only, with `since` and `until`; no sequence number. The daemon keeps the last 256 events of all types in memory (`eventsLimit = 256`) [G3], so container events can be pushed out by image or network churn, and a daemon restart loses the buffer. `since` is inclusive, so resuming from the last `timeNano` re-delivers that event. Without `since` nothing is replayed [G3]. The 256 limit is documented only in the CLI reference ("Only the last 256 log events are returned") [G7][G8]; the Engine API reference says nothing about buffering.
- **Heartbeat:** none; the handler flushes after headers, then writes only on events [G6].
- **Limits (UNDOCUMENTED):** each subscriber has a 1,024-slot channel and a 100 ms send timeout; on timeout the event is dropped with no marker in the stream [G3][G9].
- **Ordering (UNDOCUMENTED, from reading the code):** events are appended to the ring under a lock but sent to subscribers from per-subscriber goroutines afterwards, so order across concurrent publishers is not guaranteed, and an event published as a subscriber joins can arrive twice (once in replay, once live) [G3][G9].
- **State in events:** container events carry `name`, `image` and all container labels [G10]. `die` carries `exitCode`, `execDuration` (whole seconds), and `restarting="true"` when a restart follows [G11]; `kill` carries `signal` [G12]; health appears only in the action string [G13]. `execDuration` and `restarting` are UNDOCUMENTED. Container labels are copied over the event attributes, so a label named `exitCode` or `signal` replaces the real value; `name` and `image` are set afterwards and are safe (UNDOCUMENTED, from source) [G10]. A full picture (OOM flag, timestamps) needs `GET /containers/{id}/json`.

Sources, all accessed 2026-12-13:
- [G1] https://docs.docker.com/reference/api/engine/version/v1.57/#tag/System/operation/SystemEvents
- [G2] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/api/swagger.yaml
- [G3] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/events/events.go
- [G4] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/api/types/events/events.go
- [G5] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/events/filter.go
- [G6] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/server/router/system/system_routes.go
- [G7] https://github.com/docker/cli/blob/master/docs/reference/commandline/system_events.md
- [G8] https://docs.docker.com/reference/cli/docker/system/events/
- [G9] https://github.com/moby/pubsub/blob/3688cf261f62a4cae3d17961593fcbda5c5cf7b3/publisher.go
- [G10] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/events.go
- [G11] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/monitor.go
- [G12] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/kill.go
- [G13] https://github.com/moby/moby/blob/b006e92f1dfd32a3e61dd444c71d451a7ae67d33/daemon/health.go

## Hyper-V on Windows

### WMI/CIM: FEED, host scope

- **Native intrinsic events:** the `Msvm_ComputerSystem` page (namespace `root\virtualization\v2`) says: "When a property of the Msvm_ComputerSystem class changes, the WMI provider indicates an __InstanceModificationEvent", with the previous state in `PreviousInstance` and the new one in `TargetInstance`. "This event is asynchronous; by the time [it] is processed, the TargetInstance property may not reflect the current state." [H1][H2] Because the provider raises the event, a `WITHIN` clause is not needed for modifications; WMI polls only where no event provider exists [H3].
- **State in events:** full `TargetInstance` and `PreviousInstance` objects, so no follow-up read is needed, subject to the staleness caveat [H1][H4]. `EnabledState` values include 2 Enabled, 3 Disabled, 4 Shutting Down, 10 Starting, 32768 Paused and 32769 Suspended; the last two are in the page text, not its value table [H1].
- **Extrinsic classes:** only `Msvm_StorageAlert`, raised on `OperationalStatus` changes of storage pools and logical disks [H5]. No VM-state extrinsic class is documented. `Msvm_VirtualSystemManagementCapabilities.IndicationsSupported` defines values for virtual-system state-change and job state-change indications without saying which Hyper-V reports [H6].
- **Client:** PowerShell `Register-CimIndicationEvent` with `-ClassName` or `-Query`, remote via `-ComputerName` [H7].
- **Resume, heartbeat:** none. A subscription sees events from the moment it is registered.

### HCS (Host Compute Service): FEED, one compute system per callback

- `HcsSetComputeSystemCallback` registers a callback on one compute-system handle [H8]. `HCS_EVENT_TYPE`: SystemExited, SystemCrashInitiated, SystemCrashReport, SystemRdpEnhancedModeStateChanged, SystemSiloJobCreated (reserved), SystemGuestConnectionClosed, ProcessExited, OperationCallback, ServiceDisconnect [H9]. There are no start or pause events; `HcsEventOptionEnableOperationCallbacks` adds operation-completion callbacks [H10].
- **State in events:** JSON `EventData`, e.g. `SystemExitStatus {Status, ExitType: None|GracefulExit|ForcedExit|UnexpectedExit|Unknown, Attribution}` or `ProcessStatus {ProcessId, Exited, ExitCode, LastWaitResult}`; enough for an exit [H11][H12].
- **Scope:** "A compute system represents a VM or container that was created through the API"; compute systems are ephemeral [H13]. No host-wide subscription exists: a client enumerates (`HcsEnumerateComputeSystems`), opens each and registers, and finds new systems only by enumerating again. `ServiceDisconnect` is the only liveness signal; no resume.
- **UNDOCUMENTED:** the legacy `vmcompute.dll` `HcsRegisterComputeSystemCallback` used by hcsshim has more notifications (create, start, pause, resume, save completed; shutdown failed and others) [H14].

### Windows event logs

`EvtSubscribe` pushes events and can resume from a bookmark (`EvtSubscribeStartAfterBookmark`; `EvtSubscribeStrict` fails on gaps) [H15][H16]. A search of Microsoft Learn found no page documenting the Hyper-V-VMMS or Hyper-V-Worker channels' event IDs for VM state, so using them would rest on undocumented IDs.

Sources, all accessed 2026-12-13:
- [H1] https://learn.microsoft.com/en-us/windows/win32/hyperv_v2/msvm-computersystem
- [H2] https://github.com/MicrosoftDocs/win32/blob/bc82a65f74ef2c4f2f44a3d7db5f7cfebfdc3583/desktop-src/HyperV_v2/msvm-computersystem.md
- [H3] https://learn.microsoft.com/en-us/windows/win32/wmisdk/within-clause
- [H4] https://learn.microsoft.com/en-us/windows/win32/wmisdk/--instancemodificationevent
- [H5] https://learn.microsoft.com/en-us/windows/win32/hyperv_v2/msvm-storagealert
- [H6] https://learn.microsoft.com/en-us/windows/win32/hyperv_v2/msvm-virtualsystemmanagementcapabilities
- [H7] https://learn.microsoft.com/en-us/powershell/module/cimcmdlets/register-cimindicationevent
- [H8] https://learn.microsoft.com/en-us/virtualization/api/hcs/reference/hcssetcomputesystemcallback
- [H9] https://learn.microsoft.com/en-us/virtualization/api/hcs/reference/hcs_event_type
- [H10] https://learn.microsoft.com/en-us/virtualization/api/hcs/reference/hcs_event_options
- [H11] https://learn.microsoft.com/en-us/virtualization/api/hcs/reference/hcs_event
- [H12] https://learn.microsoft.com/en-us/virtualization/api/hcs/schemareference
- [H13] https://learn.microsoft.com/en-us/virtualization/api/hcs/overview
- [H14] https://github.com/microsoft/hcsshim/blob/498e99600db76bff2a09ac53a8172c3f95babb31/internal/hcs/callback.go
- [H15] https://learn.microsoft.com/en-us/windows/win32/api/winevt/ne-winevt-evt_subscribe_flags
- [H16] https://learn.microsoft.com/en-us/windows/win32/wes/bookmarking-events

## Firecracker

NONE. The API has no stream, subscription or callback.

- The v1.18.0 swagger lists `/`, `/actions`, `/balloon*`, `/boot-source`, `/cpu-config`, `/drives`, `/logger`, `/machine-config`, `/metrics`, `/mmds*`, `/network-interfaces`, `/snapshot/*`, `/version`, `/vm`, `/vm/config`, `/vsock` and a few device paths; none streams [P1]. `GET /` returns `InstanceInfo.state`: `Not started`, `Running` or `Paused` [P1].
- **Process exit is the end-of-life signal.** A guest reboot shuts Firecracker down, since it has no guest power management [P2][P3]. Exit codes live in `FcExitCode` (0 OK, 1 generic, 2 unexpected, 148 bad syscall, 149–157 caught signals, 152 bad config, 153 argument parsing) [P4]; UNDOCUMENTED, no doc lists them.
- Metrics go to a file or FIFO, flushed every 60 s or on the `FlushMetrics` action [P5]. With `--new-pid-ns` the jailer writes the child PID to `<exec_file_name>.pid`; the supervisor watches that PID itself [P6].
- **firecracker-containerd** is archived ("As of November 10 2026, this project is no longer maintained") [P7]. It published containerd events `/firecracker-vm/start` and `/firecracker-vm/stop` with only a VM id, relayed by long poll because TTRPC does not stream [P8][P9].

Sources, all accessed 2026-12-13:
- [P1] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/firecracker/swagger/firecracker.yaml
- [P2] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/getting-started.md
- [P3] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/design.md
- [P4] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/lib.rs
- [P5] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/metrics.md
- [P6] https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/jailer.md
- [P7] https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/README.md
- [P8] https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/runtime/service.go
- [P9] https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/eventbridge/eventbridge.go

## Vendor by mechanism

"Resumable" means a feed can replay what a client missed while disconnected. "Re-list" means the documented recovery is to list current state again.

| Vendor | Feed | Webhook | Scope | Resumable | Heartbeat |
| --- | --- | --- | --- | --- | --- |
| Daytona | v0 Socket.IO (UNDOCUMENTED detail); v2 `/events/{region}` WebSocket (UNDOCUMENTED on docs site) | Yes, Svix; dashboard, API gives portal | v0 org; v2 per-sandbox subscriptions (20k per socket); webhook org | No; v2 snapshot on re-subscribe | v0 Socket.IO ping; v2 server ~30 s, client after 5 s idle |
| E2B | None (offset-paged history API, 7 days) | Yes, API-registered, keyed SHA-256, 3 attempts | Team / project | n/a (history API covers 7 days) | n/a |
| Runtime | None (cursor list, 14 days; per-sandbox long poll; OTel log export) | Yes, API-registered; signing and retries not stated | Organization | n/a | n/a |
| Tensorlake | None | Yes, Svix, dashboard only, at least once, unordered | Project | n/a | n/a |
| Modal | None for lifecycle (log streams carry UNDOCUMENTED `task_state`) | None | Per-sandbox long polls | n/a | n/a |
| Namespace | `WaitInstance` gRPC stream, until RUNNING only | Per-instance HTTP callback set at create, HMAC available | Per instance | No | Not stated |
| Docker Sandboxes | Cloud: none published (per-operation SSE UNDOCUMENTED). Local: `sbx events` NDJSON, UNDOCUMENTED | None | Cloud per operation; local daemon-wide | Cloud operation SSE: `Last-Event-ID`; local not stated | Operation SSE 15 s; local not stated |
| Archil | None | None for sandboxes (Git push only) | n/a | n/a | n/a |
| Fly Sprites | `/v1/changefeed` NDJSON (beta, spec only); streamed `GET /v1/sprites` | None | Org (label filter) or one Sprite | No; re-list, 1 h per connection | 15 s (changefeed), 30 s (list stream) |
| Docker Engine | `GET /events` NDJSON | n/a | Daemon | `since` by time, last 256 events of all types, in memory | None |
| Hyper-V | WMI `__InstanceModificationEvent` on `Msvm_ComputerSystem`; HCS callbacks | n/a | WMI host-wide; HCS per compute system | No | None (HCS `ServiceDisconnect`) |
| Firecracker | None | n/a | n/a | n/a | n/a |

Only two feeds carry a whole record per change and cover a whole account: Daytona's v0 Socket.IO gateway (undocumented in detail and being narrowed by its own SDK) and the Fly Sprites changefeed. Neither can resume. Every documented account-wide push path is a webhook (Daytona, E2B, Runtime, Tensorlake), and only Tensorlake gives a per-source ordering key.

## What the docs leave unclear

- **Daytona:** whether the v0 Socket.IO gateway still runs in the private server, and whether v2 `/events` is a supported public API, since the docs site omits it. Whether webhooks keep Svix's default retry policy. The docs' webhook page covers neither signing nor the v2 event names.
- **E2B:** retry spacing, request timeout, endpoint disabling and ordering. Retention conflicts: 7 days in the API page, `events_ttl_days: 30` in the payload example. Whether failed creates emit any event.
- **Runtime:** the full webhook event list (whether `sandbox.deleted`, `sandbox.resumed` or an error event exist), body schema, signature scheme (a `whsec_` secret hints at Standard Webhooks), retries and ordering; whether the events cursor can tail.
- **Tensorlake:** retry schedule and endpoint disabling; any replay of missed deliveries; whether a failed resume emits `failed`; what `source_id` identifies; any non-dashboard way to register.
- **Modal:** whether log streams emit `task_state` for sandboxes; the server's maximum wait timeout; whether pause and resume are observable other than by polling.
- **Namespace:** retries, ordering, event id for deduplication, which states fire a callback, whether instance callbacks are signed, the cap on `ListInstanceNotifications`, and `WaitInstance` keepalive.
- **Docker Sandboxes:** what "follow its events" refers to in the cloud API; whether `/v1` exposes the operation SSE; what `eventTypes` lists; the whole `sbx events` schema and whether a cloud equivalent exists.
- **Archil:** whether sandbox events are planned; polling rate limits; no change-since filter on List Sandboxes.
- **Fly Sprites:** whether create emits a `sprite` event and what `changed` holds for it; whether `label` filtering applies to deletes; concurrent-feed limits; when the beta becomes default. The lifecycle page says the warm-to-cold transition cannot be seen, while the feed carries both statuses.
- **Docker Engine:** buffer depth, drop behaviour, ordering, duplicates at the `since` boundary and the attribute keys per action are all absent from the Engine API reference.
- **Hyper-V:** which `Msvm_ComputerSystem` property changes raise events; whether creation and deletion need `WITHIN`; loss across WMI or VMMS restarts; whether VMs created in Hyper-V Manager are visible to HCS at all.
- **Firecracker:** exit codes per kind of guest shutdown or crash; whether the metrics or log FIFO blocks or drops when unread.
