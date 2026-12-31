# Runner demand signals: what each work queue shows before a worker exists

Date: 2026-12-31

Question: drydock should start a runner environment (for example a macOS VM
guest on an idle Mac) only when work for it is queued, and pick the image from
what the queued work asks for (Xcode version, OS, CPU arch). What does each
work queue expose to an outside watcher while no worker exists yet?

For each queue: (1) can an outside process see queued work no current worker
can take, and how (push or poll, auth); (2) what the pending item says about
its requirements; (3) how a newly started worker gets that item; (4) what
happens to queued work while no matching worker exists; (5) what happens when
a worker leaves mid-item; (6) existing autoscalers and where they get demand.

Sources are source code and first-party docs only. Source links are pinned to
the commit read:

| Repository | Commit |
|---|---|
| TraceMachina/nativelink | `4f69522030a2ca5633876a762c35e90f0ba426c4` (2026-12-31) |
| bazelbuild/remote-apis | `034bc9824afeab094f450f8696e9fb133881f918` |
| buildbarn/bb-remote-execution | `349ad1373da42775c61577871b7d4bd299e07a1a` |
| buildbarn/bb-autoscaler | `9fe7f7567ec2d9021f0eaa24ee2407fb067fa28c` |
| buildbuddy-io/buildbuddy | `1d0bce777e741f1c1929cf630b90dff286c00d81` |
| buildbuddy-io/buildbuddy-helm | `cfc5b531e93bfb60e6d431d3a2e33984c639b120` |
| actions/scaleset | `af394d86c0d5024225238b0209043c70193bcfe6` (v0.5.0, the version ARC pins) |
| actions/actions-runner-controller | `55e7030358c43b580418fb6a6d27863c0ef75f1d` |
| forgejo/forgejo (Codeberg, branch `forgejo`) | `38cd622e17cc1cb219827ba9ab8d02d74301e096` (2026-12-31) |
| forgejo/runner | `54b3d40a45f143a551d77349bcb57e120facb04e` |
| forgejo/actions-proto | `cd5270b4ddde05b36332f268db6739e7a1b60652` |
| buildkite/agent-stack-k8s | `84babe2b668642395b885cad42bdcd5e5c784f10` |
| buildkite/buildkite-agent-scaler | `5056fbc05ecf6030b1cc5f57aecafa6288a61227` |
| buildkite/stacksapi | `15b148ad5d9e1b142df8701a83cd5abdd63955eb` |


---

## 1. Bazel Remote Execution API (REAPI v2), the standard itself

**(1) Visibility.** The standard defines no queue listing. `Execute` and
`WaitExecution` return a stream of `google.longrunning.Operation` for one
operation the caller already knows
([remote_execution.proto L118-L138](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/remote_execution.proto#L118-L138)).
The proto says an operation "can also be queried using Operations API
GetOperation" and "The server NEED NOT implement other methods or
functionality of the Operations API"
([L74-L79](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/remote_execution.proto#L74-L79)),
so `ListOperations` is optional and in practice absent (NativeLink returns
`unimplemented`, see below). The worker side (how a scheduler hands work to
workers) is not part of REAPI at all; every implementation has its own worker
protocol.

**(2) Requirements.** `Platform` is a list of name/value properties "that are
required of the platform"; "The server is responsible for specifying the
property `name`s that it accepts" and their interpretation
([L928-L967](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/remote_execution.proto#L928-L967)).
The only standardised names are in the platform lexicon: `OSFamily` (exact
match; values include `macos`, `linux`, `windows`) and `ISA` (AND-ed; values
include `arm-a64`, `x86-64`)
([platform.md L11-L48](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/platform.md#L11-L48)).
There is no standard name for an image or an Xcode version; `container-image`
is a convention of individual servers (BuildBuddy below), not the lexicon.

**(3)/(5) Stages.** `ExecutionStage` has `QUEUED` ("awaiting a free machine
to execute") and `EXECUTING`, and "an operation MAY transition from the
EXECUTING stage back to QUEUED in case the hardware on which the operation
executes fails"
([L1700-L1730](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/remote_execution.proto#L1700-L1730)).

**(4) No worker.** The standard error list includes `FAILED_PRECONDITION` for
"no worker being available" and `UNAVAILABLE` for "all workers being occupied
(and the server does not support a queue)"
([L85-L96](https://github.com/bazelbuild/remote-apis/blob/034bc9824afeab094f450f8696e9fb133881f918/build/bazel/remote/execution/v2/remote_execution.proto#L85-L96)).
Whether an action with no matching worker waits or fails is left to the server.

---

## 2. NativeLink

**(1) Visibility: yes, by poll, with a per-action listing.** NativeLink has an
admin HTTP API (service `admin`, default path `/admin`,
[src/lib.rs L89](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/src/lib.rs#L89))
with three read-only routes and one write route
([src/lib.rs L585-L700](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/src/lib.rs#L585-L700)):

- `GET {admin}/scheduler/{name}/demand`: every queued action.
- `GET {admin}/scheduler/{name}/workers`: every connected worker, what it
  registered and what it has left.
- `GET {admin}/scheduler/{name}/hints`: measured per-action reservations.
- `POST {admin}/scheduler/{name}/set_drain_worker/{worker_id}/{0|1}`.

The module comment states the intent: "A provisioner sizes pods from the first
and drains through the second, instead of reading the scheduler's store behind
its back"
([nativelink-scheduler/src/admin.rs L15-L18](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-scheduler/src/admin.rs#L15-L18)).
The listing reads all `Queued` operations, highest priority first then oldest
([admin.rs L54-L97](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-scheduler/src/admin.rs#L54-L97)).
It landed as "Admin API: list connected workers and queued demand (#2804)"
([CHANGELOG.md L1074](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/CHANGELOG.md#L1074)).
The docs describe both listings
([scaling-workers.mdx L250-L267](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx#L250-L267)).
There is no push form; it is a poll.

Auth: "NativeLink has no user accounts, no password, no token check and no
authorization rules"; access control is mutual TLS on the listener plus the
network
([tls-and-auth.mdx L19-L24](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/how-to/tls-and-auth.mdx#L19-L24)).
The admin routes add no check of their own (see the router code above).

The standard `ListOperations` is not implemented:
`Err(Status::unimplemented("list_operations not implemented"))`
([nativelink-service/src/execution_server.rs L882-L887](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-service/src/execution_server.rs#L882-L887)).

Metrics as a second signal: `execution.active.count`, an up-down counter
attributed by `execution.stage`
([nativelink-util/src/metrics.rs L30, L639-L640](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-util/src/metrics.rs#L639-L640)),
and `scheduler.unsatisfiable.queued`, a gauge of queued actions no connected
worker could run even when idle
([metrics.rs L1317-L1318, L1610-L1612](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-util/src/metrics.rs#L1610-L1612)).
The source and docs disagree on the Redis backend: the config doc says
`enable_active_action_count_metric` makes the Redis backend count actions per
stage every 15 s
([nativelink-config/src/schedulers.rs L189-L203](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L189-L203)),
while two docs pages say the Redis backend emits no queue-depth series
([scaling-workers.mdx L165](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx#L165),
[autoscaling-reference.mdx L594-L597](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/autoscaling-reference.mdx#L594-L597)).
The `/demand` listing works on both backends because it goes through the
scheduler's `filter_operations`, so it does not depend on this.

**(2) Requirements.** Each `/demand` entry is `QueuedDemand {operation_id,
queued_since_ms, priority, platform_properties, client_last_seen_ms}`;
`platform_properties` is "The action's properties as the scheduler matches
them, reservations included"
([admin.rs L36-L52](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-scheduler/src/admin.rs#L36-L52)).
That is the REAPI `Platform` of the action after any `property_modifier`
scheduler has run, so whatever the client puts in `exec_properties` (for
example `OSFamily=macos`, `ISA=arm-a64`, or a site-chosen `xcode-version`) is
visible per action. Matching is configured per property as `minimum`, `exact`,
`priority` (informational) or `ignore`
([schedulers.rs L44-L66](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L44-L66));
properties not listed in `supported_platform_properties` are matched
dynamically: a worker that declares the key must match exactly, a worker that
does not declare it is not restricted
([schedulers.rs L117-L148](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L117-L148)).
`client_last_seen_ms` matters: "A queue entry no client has touched for longer
than the client timeout is one the scheduler will not dispatch"
(admin.rs L48-L51), with `client_action_timeout_s` default 60 s
([schedulers.rs L183-L187](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L183-L187)).

**(3) Getting the item: scheduler assignment, not targeted.** A worker dials
the scheduler with `ConnectWorker(stream UpdateForScheduler) returns (stream
UpdateForWorker)`; its first message declares its platform properties
([worker_api.proto L36-L41](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-proto/com/github/trace_machina/nativelink/remote_execution/worker_api.proto#L36-L41)).
A worker joining or gaining room wakes the matcher
([api_worker_scheduler.rs L1215-L1218](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-scheduler/src/api_worker_scheduler.rs#L1215-L1218)),
which pushes `StartAction(StartExecute)` down that worker's stream
([worker.rs L547](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-scheduler/src/worker.rs#L547)).
So the scheduler chooses which queued action the new worker gets among those
its properties match; an outside provisioner cannot reserve a specific
`operation_id` for a specific worker. Advertising narrow properties (only what
the started image provides) is the only way to steer.

**(4) No matching worker: waits by default, with opt-in fail timeouts.**
- `unsatisfiable_action_timeout_s` (default 0, never fail) fails an action
  with `FAILED_PRECONDITION` once no connected worker could take it even idle,
  but "neither is any action while no workers are connected at all", and the
  doc warns that for pools scaling from zero it must cover the whole cold
  start
  ([schedulers.rs L262-L320](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L262-L320)).
- `no_worker_action_timeout_s` (default 0) bounds the wait while no worker at
  all is connected
  ([schedulers.rs L322-L332](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L322-L332)).
- `expiring_requirements` lets an action drop a named property after
  `after_s`, and "the demand listing of the admin API keep[s] the property"
  ([schedulers.rs L150-L175](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L150-L175)).

**(5) Worker leaves mid-item.**
- `worker_timeout_s` (default 10 s): "Eviction requeues everything the worker
  held"
  ([schedulers.rs L205-L211](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L205-L211)).
- `max_worker_loss_retries` (default 10): requeues after a lost worker, not
  counted against `max_job_retries`
  ([schedulers.rs L346-L354](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L346-L354)).
- `max_job_retries` (default 3): internal errors or timeouts, then
  `FailedPrecondition`
  ([schedulers.rs L334-L344](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L334-L344));
  docs note a configured `0` falls back to 3
  ([scaling-workers.mdx](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx), "Setting `max_job_retries: 0` didn't stop retries").
- `max_action_executing_timeout_s` (default 0, off) for a live but stuck
  worker
  ([schedulers.rs L213-L221](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/nativelink-config/src/schedulers.rs#L213-L221)).
- Planned exits: `set_drain_worker` (above).

**(6) Autoscalers.** None ships: "No HorizontalPodAutoscaler, KEDA
`ScaledObject`, or VPA exists anywhere in the repository for NativeLink"
([scaling-workers.mdx L304-L312](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx#L304-L312)).
The docs recommend scaling on the `nativelink:queue_depth` recording rule
([L137](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx#L137))
and warn it groups by instance and priority, "not by which pool could serve
the work"
([L336-L342](https://github.com/TraceMachina/nativelink/blob/4f69522030a2ca5633876a762c35e90f0ba426c4/web/apps/docs/content/docs/operate/scaling-workers.mdx#L336-L342)).
For per-image decisions the `/demand` listing is the signal, not the metric.

---

## 3. Buildbarn (bb-scheduler)

**(1) Visibility: yes, by gRPC poll, but only for known platform queues.** The
`BuildQueueState` service, served on `build_queue_state_grpc_servers`
([bb_scheduler.proto L73](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/configuration/bb_scheduler/bb_scheduler.proto#L73)),
has `ListPlatformQueues`, `ListInvocationChildren`, `ListQueuedOperations`,
`ListOperations` and `ListWorkers`
([buildqueuestate.proto L17-L58](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/buildqueuestate/buildqueuestate.proto#L17-L58)).
Per-invocation state carries `queued_operations_count`,
`executing_workers_count` and `idle_workers_count`
([L245-L267](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/buildqueuestate/buildqueuestate.proto#L245-L267)).
The comment says it "is used by bb_scheduler's web UI"; it is not documented
as a stable integration API. Prometheus metrics include
`in_memory_build_queue_tasks_scheduled_total` and
`..._tasks_executing_duration_seconds` per platform and size class
([in_memory_build_queue.go L96-L130](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L96-L130)).
Authorizers exist for Execute, drains, kill and Synchronize
([bb_scheduler.proto L91-L168](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/configuration/bb_scheduler/bb_scheduler.proto#L91-L168));
I found none for the read listings, so they rely on the listener's own gRPC
server config.

**(2) Requirements.** A platform queue is identified by instance name prefix
plus the REAPI `Platform` message
([buildqueuestate.proto L33-L40, L98-L101](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/buildqueuestate/buildqueuestate.proto#L98-L101)).
Matching is by the whole platform: `platformQueuesTrie.GetLongestPrefix(platformKey)`
([in_memory_build_queue.go L518-L536](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L518-L536)).

**(3) Getting the item: worker pull.** Workers call `Synchronize()`; "The
scheduler responds with instructions", and an idle worker's call may "hang
until more work is available"
([remoteworker.proto L20-L37](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/remoteworker/remoteworker.proto#L20-L37)).
The worker takes the next task from its platform/size-class queue; there is
no targeting of a specific operation.

**(4) No matching worker: fails fast unless the queue is predeclared.** If no
platform queue matches, `Execute` returns `FAILED_PRECONDITION` "No workers
exist for instance name prefix ... platform ..." (only `UNAVAILABLE` during a
start-up grace window)
([in_memory_build_queue.go L518-L536](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L518-L536)).
Platform queues are created by workers and removed after
`platform_queue_with_no_workers_timeout` (recommended 900 s)
([bb_scheduler.proto L139-L144](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/configuration/bb_scheduler/bb_scheduler.proto#L139-L144)).
`predeclared_platform_queues` create queues that "remain present, regardless
of whether workers appear"
([bb_scheduler.proto L80](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/proto/configuration/bb_scheduler/bb_scheduler.proto#L80),
[in_memory_build_queue.go L366-L374](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L366-L374)),
so scale-from-zero needs every image/platform declared in scheduler config.

**(5) Worker leaves mid-item.** A worker that stops synchronizing for
`WorkerWithNoSynchronizationsTimeout` is removed and its task completes with
`UNAVAILABLE` "Worker ... disappeared while task was executing"
([in_memory_build_queue.go L1605-L1628](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L1605-L1628)).
The scheduler does not requeue it; the client (Bazel) retries. A worker that
keeps re-requesting the same task is capped by `WorkerTaskRetryCount`
([L220-L224, L3089](https://github.com/buildbarn/bb-remote-execution/blob/349ad1373da42775c61577871b7d4bd299e07a1a/pkg/scheduler/in_memory_build_queue.go#L3083-L3100)).

**(6) Autoscalers.** `bb_autoscaler` sets AWS ASG / EKS node group /
Kubernetes Deployment sizes from a Prometheus query; its documented example
is `tasks_scheduled_total - tasks_executing_duration_seconds_count` by
`instance_name_prefix, platform, size_class`
([bb_autoscaler.proto L30-L42](https://github.com/buildbarn/bb-autoscaler/blob/9fe7f7567ec2d9021f0eaa24ee2407fb067fa28c/pkg/proto/configuration/bb_autoscaler/bb_autoscaler.proto#L30-L42),
[README](https://github.com/buildbarn/bb-autoscaler/blob/9fe7f7567ec2d9021f0eaa24ee2407fb067fa28c/README.md)).
It sizes known groups; it does not pick an image.

---

## 4. BuildBuddy

**(1) Visibility: weak from outside, and none before executors exist.** The
queue-length metric `buildbuddy_remote_execution_queue_length` ("Number of
actions currently waiting in the executor queue", labelled by group)
([server/metrics/metrics.go L1790-L1798](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/server/metrics/metrics.go#L1790-L1798))
is set by the executor-side `priority_task_scheduler`
([priority_task_scheduler.go L223](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/priority_task_scheduler/priority_task_scheduler.go#L223)),
so it exists only while an executor exists. The app keeps per-pool sets of
unclaimed tasks in Redis (`remote_execution.unclaimed_tasks_*`, used "for
eager work assignments (when executors newly join a pool) and work-stealing")
([scheduler_server.go L77-L79](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L77-L79));
that is internal state, not an API. I found no public listing of queued
executions with their platform.

**(2) Requirements.** Platform property names include `Pool`, `OSFamily`,
`Arch`, `container-image`, `workload-isolation-type`
([server/util/platform/platform.go L74-L161](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/server/util/platform/platform.go#L74-L161)).
Executors are grouped into node pools keyed by pool, OS and arch.

**(3) Getting the item: app pushes reservations, executor leases.** Executors
open `RegisterAndStreamWork`; the app sends `EnqueueTaskReservationRequest`s
down it and the executor claims with `LeaseTask`
([proto/scheduler.proto L540-L573](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/proto/scheduler.proto#L540-L573)).
A newly joined executor is offered up to `tasksToEnqueueOnJoin = 20`
unclaimed tasks
([scheduler_server.go L122-L123](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L122-L123)).

**(4) No matching executor: fails fast.** Scheduling returns `UNAVAILABLE`
"No registered executors in pool %q with os %q with arch %q."
([scheduler_server.go L1198-L1209](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L1198-L1209),
[L3079-L3083](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L3079-L3083)),
and on re-enqueue the execution is marked failed
([L3748-L3754](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L3748-L3754)).
Work does not wait for a pool to be created.

**(5) Executor leaves mid-item.** Leases: `remote_execution.lease_duration`
(10 s) plus `remote_execution.lease_grace_period` (10 s), then re-enqueue
([L69-L71](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L69-L71)),
at most `maxTaskAttemptCount = 5` times
([L116](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L116),
[L3601](https://github.com/buildbuddy-io/buildbuddy/blob/1d0bce777e741f1c1929cf630b90dff286c00d81/enterprise/server/scheduling/scheduler_server/scheduler_server.go#L3601)).

**(6) Autoscalers.** The executor Helm chart ships an HPA on
`buildbuddy_remote_execution_queue_length` averaged per pod via the
Prometheus adapter, between `minReplicas` and `maxReplicas`
([templates/autoscaler.yaml L1-L32](https://github.com/buildbuddy-io/buildbuddy-helm/blob/cfc5b531e93bfb60e6d431d3a2e33984c639b120/charts/buildbuddy-executor/templates/autoscaler.yaml#L1-L32),
[values.yaml L58-L85](https://github.com/buildbuddy-io/buildbuddy-helm/blob/cfc5b531e93bfb60e6d431d3a2e33984c639b120/charts/buildbuddy-executor/values.yaml#L58-L85)).
It scales an existing pool; with the metric coming from executors it cannot
start a pool from zero.

---

## 5. GitHub Actions

### Runner scale sets (the protocol ARC's listener uses)

The protocol is in `github.com/actions/scaleset` (ARC pins v0.5.0,
[go.mod L9](https://github.com/actions/actions-runner-controller/blob/55e7030358c43b580418fb6a6d27863c0ef75f1d/go.mod#L9)).

**(1) Visibility: yes, long-poll push-like, but only for jobs routed to a
scale set you registered.** A client creates a scale set (name plus labels),
opens a message session, and long-polls the session's `MessageQueueURL` with
a bearer token, sending `X-ScaleSetMaxCapacity`; 202 means nothing new, 200
carries a message
([session_client.go L143-L195](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/session_client.go#L143-L195),
[client.go L37-L39](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/client.go#L37-L39)).
Each poll attempt times out after 2 minutes
([http_client.go L73](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/http_client.go#L73)).
Message types: `JobAvailable`, `JobAssigned`, `JobStarted`, `JobCompleted`,
plus `Statistics` (`TotalAvailableJobs`, `TotalAcquiredJobs`,
`TotalAssignedJobs`, `TotalRunningJobs`, runner counts)
([types.go L14-L19, L97-L141](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/types.go#L97-L141)).
Auth: GitHub App or PAT
([README L26-L35](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/README.md#L26-L35)).
"GitHub matches jobs to your scale set based on the label and runner group
policies"
([README L15-L20](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/README.md#L15-L20)),
so a job whose `runs-on` matches no scale set never reaches any listener.
Multiple labels per scale set work on github.com; on GHES 3.18+ they need a
feature flag, otherwise "the scale set name is used as the only label"
([README L189-L199](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/README.md#L189-L199)).

**(2) Requirements.** Every job message carries `RequestLabels []string`
(the job's `runs-on`), plus repository, owner, workflow ref, job id, run id,
event name and times
([types.go L47-L62](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/types.go#L47-L62)).
No other requirement data: image, Xcode version etc. must be encoded in labels.

**(3) Getting the item: acquire, then any idle runner.** The listener must
call `AcquireJobs` with the `RunnerRequestID`s it wants, "or the job stays
unassigned"
([listener/listener.go L111-L112](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/listener/listener.go#L111-L112),
[session_client.go L260](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/session_client.go#L260)).
Acquisition binds the job to the scale set, not to a runner: the client
starts runners with `GenerateJitRunnerConfig`, and "GitHub assigns a pending
job to any idle runner in the scale set"
([README L19-L35](https://github.com/actions/scaleset/blob/af394d86c0d5024225238b0209043c70193bcfe6/README.md#L19-L35)).
ARC's listener acquires every available job and sizes the runner count from
`TotalAssignedJobs`
([ghalistener/scaler/scaler.go L135-L180](https://github.com/actions/actions-runner-controller/blob/55e7030358c43b580418fb6a6d27863c0ef75f1d/cmd/ghalistener/scaler/scaler.go#L135-L180)).
So within one scale set, a runner started for job A may run job B. One scale
set per image (label set) keeps that harmless.

### `workflow_job` webhook and REST

**(1)** The `workflow_job` webhook fires with `action` `queued` ("A job in a
workflow run was created"), `waiting`, `in_progress`, `completed`; it is
available to repositories, organizations, businesses and GitHub Apps (Actions
read permission)
([webhook events: workflow_job](https://docs.github.com/en/webhooks/webhook-events-and-payloads#workflow_job)).
This is a true push and fires whether or not any runner matches. REST lists
jobs only per run (`GET /repos/{owner}/{repo}/actions/runs/{run_id}/jobs`);
there is no endpoint that lists queued jobs across a repository or
organization
([REST: workflow jobs](https://docs.github.com/en/rest/actions/workflow-jobs)).

**(2)** The job object has `status` (`queued`, `in_progress`, `completed`,
`waiting`, `requested`, `pending`), `labels` (array of string), and
nullable `runner_id`, `runner_name`, `runner_group_id`
([REST: workflow jobs](https://docs.github.com/en/rest/actions/workflow-jobs)).

**(3)** A watcher can register a just-in-time runner with arbitrary labels:
`POST /orgs/{org}/actions/runners/generate-jitconfig` (or the repo form) with
`name`, `runner_group_id`, `labels` (1 to 100); needs org/repo admin
([REST: self-hosted runners](https://docs.github.com/en/rest/actions/self-hosted-runners)).
GitHub still assigns whichever queued job's labels and groups match an idle
runner; "If the assigned runner doesn't pick up the job within 60 seconds, the
job is re-queued so that a new runner can accept it"
([self-hosted runners reference](https://docs.github.com/en/actions/reference/runners/self-hosted-runners)).
No API binds a runner to one job id.

**(4) No matching runner.** The job "will remain queued until a runner comes
online"
([self-hosted runners reference](https://docs.github.com/en/actions/reference/runners/self-hosted-runners));
"A job can be in the queue for 24 hours before it is automatically cancelled"
([Actions limits](https://docs.github.com/en/actions/reference/limits)).

**(5) Runner leaves mid-job.** Not documented on docs.github.com that I could
find. Users report the job failing with "The self-hosted runner ... lost
communication with the server"
([actions/runner#3539](https://github.com/actions/runner/issues/3539)); I
found no documented automatic retry. Unclear.

**(6) Autoscalers.** ARC runner scale sets (listener above). Legacy ARC also
scales on `workflow_job` webhooks: on `queued` it finds the
`HorizontalRunnerAutoscaler` whose runner labels match ("If it finds more
than one match, the event is ignored") and adds one replica with a
`capacityReservation` that expires after `duration`, because "event delivery
is not guaranteed"
([docs/automatically-scaling-runners.md L230-L290](https://github.com/actions/actions-runner-controller/blob/55e7030358c43b580418fb6a6d27863c0ef75f1d/docs/automatically-scaling-runners.md#L230-L290)).

---

## 6. Forgejo Actions

**(1) Visibility: yes, by poll and by webhook, including jobs no runner can
take.** `GET .../actions/runners/jobs` exists at repo, user, org and admin
scope
([routers/api/v1/api.go L571-L579](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/routers/api/v1/api.go#L571-L579),
[L1490-L1501](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/routers/api/v1/api.go#L1490-L1501)).
Auth is a token plus repo owner, org owner, the user themself, or site admin
([L736-L742, L871-L877, L1334-L1340, L1533](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/routers/api/v1/api.go#L1334-L1340)).
It returns jobs in status `waiting` or `running`; with a `labels` query it
keeps jobs whose `runs_on` labels are all in the given set, with no `labels`
it returns all
([routers/api/v1/shared/runners.go L52-L80](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/routers/api/v1/shared/runners.go#L52-L80),
[models/actions/run_job.go L144-L151](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/models/actions/run_job.go#L144-L151)).
The listing does not consult which runners exist. Push: webhook events
`workflow_job_waiting`, `_running`, `_success`, `_failure`, etc.
([modules/webhook/type.go L46-L52](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/modules/webhook/type.go#L46-L52)),
whose payload carries the same `ActionRunJob` object
([modules/structs/hook.go L556-L563](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/modules/structs/hook.go#L556-L563)).

**(2) Requirements.** `ActionRunJob` has `id`, `run_id`, `attempt`, `handle`
("Opaque identifier that uniquely identifies a single attempt of a job"),
`runs_on` labels, `needs`, `status`, repo/owner ids
([modules/structs/action.go L14-L43](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/modules/structs/action.go#L14-L43)).
Requirements are labels only.

**(3) Getting the item: targeted, by handle.** Runners poll with `FetchTask`
or `FetchSingleTask`
([actions-proto services.proto L7-L21](https://code.forgejo.org/forgejo/actions-proto/src/commit/cd5270b4ddde05b36332f268db6739e7a1b60652/proto/runner/v1/services.proto#L7-L21)).
`FetchSingleTaskRequest.handle` lets a runner "request a particular attempt by
providing its handle. If the attempt is not ready to be run or not suitable
for this runner, Forgejo will not return any task"
([messages.proto L50-L57](https://code.forgejo.org/forgejo/actions-proto/src/commit/cd5270b4ddde05b36332f268db6739e7a1b60652/proto/runner/v1/messages.proto#L50-L57)).
The server takes a job only if `IsRequestedByRunner(handle) &&
ItRunsOn(runner.AgentLabels)`
([models/actions/task.go L449-L467](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/models/actions/task.go#L449-L467),
[run_job.go L140-L142](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/models/actions/run_job.go#L140-L142)).
The runner exposes it as `forgejo-runner one-job --handle` ("request the job
attempt with the given handle (Forgejo >= 15)")
([internal/app/cmd/cmd.go L63-L79](https://code.forgejo.org/forgejo/runner/src/commit/54b3d40a45f143a551d77349bcb57e120facb04e/internal/app/cmd/cmd.go#L63-L79)).
Without a handle the daemon polls every `fetch_interval` (2 s in the example
config) and takes any job its labels match
([config.example.yaml L24-L48](https://code.forgejo.org/forgejo/runner/src/commit/54b3d40a45f143a551d77349bcb57e120facb04e/internal/pkg/config/config.example.yaml#L24-L48)).

**(4) No matching runner.** Waits, then `ABANDONED_JOB_TIMEOUT` (default
24 h) cancels "jobs which have waiting status, but haven't been picked by a
runner for a long time"
([modules/setting/actions.go L116](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/modules/setting/actions.go#L116),
[services/actions/clear_tasks.go L76-L100](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/services/actions/clear_tasks.go#L76-L100),
[app.example.ini L2892-L2897](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/custom/conf/app.example.ini#L2892-L2897)).

**(5) Runner leaves mid-job.** `ZOMBIE_TASK_TIMEOUT` (default 10 m, no
update) and `ENDLESS_TASK_TIMEOUT` (default 3 h) stop the task with status
failure
([actions.go L106-L113](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/modules/setting/actions.go#L106-L113),
[clear_tasks.go L21-L52](https://codeberg.org/forgejo/forgejo/src/commit/38cd622e17cc1cb219827ba9ab8d02d74301e096/services/actions/clear_tasks.go#L21-L52)).
I found no automatic retry; a new attempt is a re-run.

**(6) Autoscalers.** The runner repo's `examples/on-demand` polls
`/repos/{owner}/{repo}/actions/runners/jobs`, maps each waiting job's
`runs_on` labels to a container image, registers a fresh runner with labels
`label:image` and runs `forgejo-runner one-job`
([examples/on-demand/run.sh L85-L145](https://code.forgejo.org/forgejo/runner/src/commit/54b3d40a45f143a551d77349bcb57e120facb04e/examples/on-demand/run.sh#L85-L145)).
It is described as "a starting point for autoscaling runners" and warns
"Jobs may end up on any container or virtual machine with the same set of
labels"
([examples/on-demand/README.md L1-L11](https://code.forgejo.org/forgejo/runner/src/commit/54b3d40a45f143a551d77349bcb57e120facb04e/examples/on-demand/README.md#L1-L11));
the example predates `--handle`, which closes that gap on Forgejo 15+.

---

## 7. Buildkite

**(1) Visibility: two levels.**
- Aggregate: `GET https://agent.buildkite.com/v3/metrics` with an agent token
  returns agent counts and job counts (`scheduled`, `running`, `waiting`),
  overall and per queue; no per-job data
  ([Agent metrics API](https://buildkite.com/docs/apis/agent-api/metrics)).
  `buildkite-agent-scaler` reads `/v3/metrics/queue?name=<queue>`
  ([buildkite/buildkite.go L62-L120](https://github.com/buildkite/buildkite-agent-scaler/blob/5056fbc05ecf6030b1cc5f57aecafa6288a61227/buildkite/buildkite.go#L62-L120)).
- Per job: the Stacks API. `GET /v3/stacks/:key/scheduled-jobs?queue_key=`
  with a cluster agent token (`operate_stacks` scope) lists scheduled jobs
  oldest first; "Listing jobs doesn't claim them"
  ([Stacks API](https://buildkite.com/docs/apis/agent-api/stacks),
  [stacksapi scheduled_jobs.go L28-L80](https://github.com/buildkite/stacksapi/blob/15b148ad5d9e1b142df8701a83cd5abdd63955eb/scheduled_jobs.go#L28-L80)).
  Both are polls.

**(2) Requirements.** Each scheduled job has `id`, `priority`,
`agent_query_rules` ("The agent tags that must be matched to run the job"),
`runnable_at`, `scheduled_at`, pipeline, build, step
([scheduled_jobs.go L28-L38](https://github.com/buildkite/stacksapi/blob/15b148ad5d9e1b142df8701a83cd5abdd63955eb/scheduled_jobs.go#L28-L38)).
`GET /v3/stacks/:key/jobs/:id` returns the job's `env` and `command`
([get_job.go L9-L34](https://github.com/buildkite/stacksapi/blob/15b148ad5d9e1b142df8701a83cd5abdd63955eb/get_job.go#L9-L34)),
which includes `BUILDKITE_PLUGINS`; agent-stack-k8s reads its `kubernetes`
plugin from there to build the pod (image included)
([internal/controller/scheduler/scheduler.go L460-L480](https://github.com/buildkite/agent-stack-k8s/blob/84babe2b668642395b885cad42bdcd5e5c784f10/internal/controller/scheduler/scheduler.go#L460-L480)).
So requirements can be agent tags or arbitrary step config.

**(3) Getting the item: reserve, then a token for that one job.**
`PUT .../scheduled-jobs/batch-reserve` reserves jobs (default 900 s, max
3600 s; on expiry the job reappears in the list). `POST
.../job-acquisition-tokens` issues a short-lived token that "allows an agent
to acquire one specific job"; the agent runs with that token as
`BUILDKITE_AGENT_TOKEN` and `BUILDKITE_AGENT_ACQUIRE_JOB=<job uuid>`
([Stacks API](https://buildkite.com/docs/apis/agent-api/stacks),
[stacksapi scheduled_jobs.go L98-L129](https://github.com/buildkite/stacksapi/blob/15b148ad5d9e1b142df8701a83cd5abdd63955eb/scheduled_jobs.go#L98-L129),
[job_acquisition_tokens.go L10-L40](https://github.com/buildkite/stacksapi/blob/15b148ad5d9e1b142df8701a83cd5abdd63955eb/job_acquisition_tokens.go#L10-L40),
[agent-stack-k8s scheduler.go L865-L869](https://github.com/buildkite/agent-stack-k8s/blob/84babe2b668642395b885cad42bdcd5e5c784f10/internal/controller/scheduler/scheduler.go#L865-L869)).
A stack that cannot run a job can fail it with `POST .../jobs/:id/finish`
(signal reason `stack_error`)
([Stacks API](https://buildkite.com/docs/apis/agent-api/stacks)).

**(4) No matching agent.** The job stays scheduled; "By default, jobs expire
(are canceled) when not picked up for 30 days", shorter values settable in
organization Pipeline Settings, checked hourly
([build timeouts](https://buildkite.com/docs/pipelines/configure/build-timeouts)).

**(5) Agent leaves mid-job.** "A job will fail with an exit status of -1 if
communication with the agent has been lost"; signal reason `agent_stop` when
the agent was stopped; retries are per step via `retry.automatic`
(`exit_status`, `signal_reason`, `limit`, default 2, max 10)
([retry](https://buildkite.com/docs/pipelines/configure/retry)).

**(6) Autoscalers.** Elastic CI Stack's `buildkite-agent-scaler` sets an ASG's
desired count from `ScheduledJobs` (+ running) of one queue
([scaler/scaling_calculator.go L100](https://github.com/buildkite/buildkite-agent-scaler/blob/5056fbc05ecf6030b1cc5f57aecafa6288a61227/scaler/scaling_calculator.go#L100)).
`agent-stack-k8s` polls `scheduled-jobs` (at most once per second), reserves,
issues job acquisition tokens and creates one Kubernetes Job per Buildkite job
([internal/controller/monitor/monitor.go L40-L97](https://github.com/buildkite/agent-stack-k8s/blob/84babe2b668642395b885cad42bdcd5e5c784f10/internal/controller/monitor/monitor.go#L40-L97),
[reserver.go L140](https://github.com/buildkite/agent-stack-k8s/blob/84babe2b668642395b885cad42bdcd5e5c784f10/internal/controller/reserver/reserver.go#L140)).

---

## Comparison

| Queue | See unservable pending work? | Signal | Per-item requirements | New worker gets that exact item? | No matching worker | Worker lost mid-item | Shipped autoscaler |
|---|---|---|---|---|---|---|---|
| REAPI (standard) | Not standardised | none (GetOperation by name only) | `Platform` k/v; lexicon only `OSFamily`, `ISA` | not specified | server-defined (`FAILED_PRECONDITION` / `UNAVAILABLE` allowed) | MAY go back to `QUEUED` | n/a |
| NativeLink | Yes | poll `GET /admin/scheduler/{name}/demand` (mTLS only); metrics `execution.active.count`, `scheduler.unsatisfiable.queued` | full platform properties per action, priority, queue time | No: scheduler pushes any matching action to the worker | waits (default); opt-in `unsatisfiable_action_timeout_s`, `no_worker_action_timeout_s` | requeue; `worker_timeout_s` 10 s, `max_worker_loss_retries` 10, `max_job_retries` 3 | none in repo; docs: HPA on queue depth |
| Buildbarn | Only for registered or predeclared platform queues | poll gRPC `BuildQueueState`; Prometheus | platform queue = instance prefix + Platform | No: worker pulls next from its queue | fails `FAILED_PRECONDITION` unless queue predeclared | task completes `UNAVAILABLE`, client retries | `bb_autoscaler` (Prometheus → ASG/Deployment size) |
| BuildBuddy | No public listing; metric only from executors | executor metric `queue_length` | `Pool`, `OSFamily`, `Arch`, `container-image`, ... | No: app sends reservations to connected executors | fails `UNAVAILABLE` "No registered executors in pool" | lease 10 s + 10 s grace, re-enqueue, max 5 attempts | Helm HPA on `queue_length` (not from zero) |
| GitHub scale sets | Only jobs whose labels match a registered scale set | long-poll message queue; `JobAvailable` etc. + statistics | `requestLabels` | No: acquired by scale set, assigned to any idle runner in it | waits up to 24 h | not documented; reported as failed job | ARC listener (`TotalAssignedJobs`) |
| GitHub webhooks | Yes, every job | push `workflow_job` `queued` | `labels` | No: any idle runner with matching labels (JIT runner can carry any labels) | waits up to 24 h | not documented | legacy ARC webhook HRA |
| Forgejo Actions | Yes, every waiting job in scope | poll `GET .../actions/runners/jobs`; push `workflow_job_waiting` webhook | `runs_on` labels, `handle` | Yes on Forgejo 15+: `FetchSingleTask` / `one-job --handle` | waits; `ABANDONED_JOB_TIMEOUT` 24 h | task failed after `ZOMBIE_TASK_TIMEOUT` 10 m; no auto retry | `examples/on-demand` script |
| Buildkite | Yes, per cluster queue | poll Stacks API `scheduled-jobs` (per job); metrics API (counts) | `agent_query_rules`, plus job `env` (plugins) via GetJob | Yes: reserve + job acquisition token + `BUILDKITE_AGENT_ACQUIRE_JOB` | waits; expires after 30 days (configurable shorter) | exit -1 / `agent_stop`; per-step `retry.automatic` | Elastic CI Stack scaler (counts); agent-stack-k8s (per job) |

## What fits "demand chooses the image"

- **Buildkite Stacks API**: the closest fit. Per-job listing with requirements
  (tags and full step env), an explicit reservation, and a token that binds a
  started agent to that one job. drydock could implement a custom stack.
- **Forgejo Actions (15+)**: per-job listing of every waiting job with its
  `runs_on` labels, a waiting-job webhook, and `one-job --handle` to bind the
  new runner to that attempt. Image choice has to come from labels.
- **NativeLink**: `/demand` gives every queued action with its full platform
  properties, and the default is to wait while no worker matches. The new
  worker cannot be bound to one action; narrow worker properties (exactly
  what the image provides) keep the mismatch harmless.
- **GitHub Actions**: workable through `workflow_job` webhooks (all jobs,
  with labels) plus JIT runners carrying the job's labels, or one scale set
  per image. No binding to one job: a runner started for job A can take job
  B with the same labels.
- **Poor fits**: Buildbarn and BuildBuddy fail actions fast when no worker of
  that platform/pool exists (Buildbarn unless every platform is predeclared),
  and BuildBuddy exposes no queue listing from the app.

## Unclear

- NativeLink: the config source says the Redis backend can emit
  `execution.active.count` (`enable_active_action_count_metric`); the docs say
  it cannot. Not tested.
- NativeLink: the admin API is new (v1.8-era changelog) and has no auth of
  its own; stability guarantees for `/demand` are not stated.
- GitHub: what happens to a job when its runner disappears mid-job is not on
  docs.github.com; only issue reports. Whether the scale-set message API is a
  supported public contract outside `actions/scaleset` is not stated beyond
  that library's README.
- GitHub: no documented way to bind a JIT runner to one specific job id.
- Buildbarn: `BuildQueueState` is documented as the web UI's API; no read
  authorizer found; whether predeclared queues accept actions indefinitely
  with no workers was read from the comment, not tested.
- BuildBuddy: no public API found for listing queued executions per pool;
  BuildBuddy's own cloud autoscaling is not open source.
- Forgejo: the job listing returns `running` as well as `waiting` jobs
  (callers must filter on `status`); the on-demand example's comment about a
  Forgejo 13 label limitation was not re-checked against older releases.
