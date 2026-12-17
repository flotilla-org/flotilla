# Cloud sandbox billing by state

2026-12-09

## Scope and how to read

This note records how seven cloud sandbox vendors bill a sandbox in each state. Each vendor has a drydock provider module. Flotilla needs these facts to design a policy that suspends crew vessels while their agent is idle. That policy has to follow each vendor's actual billing and must not assume that idle time always costs money.

Only vendor pricing pages, docs, API references and changelogs were used. Every source was read on 2026-12-09, without logging in. Each fact carries a tag such as [D1], and the vendor's source list maps each tag to a URL, all accessed 2026-12-09. "Not stated" means the public sources do not say, and no figure has been inferred or estimated. Hourly or monthly rates are given as the vendor quotes them and are not converted.

The vendors name their states differently. This note uses four:

| State here | Meaning |
| --- | --- |
| Running | The VM or container is up. |
| Suspended | Paused with memory and processes kept, and resumable in place. |
| Stopped | Processes ended and the filesystem kept. A start boots it again. |
| Snapshot or archive | State kept apart from a live sandbox, in object storage or as a snapshot artifact. |

## Daytona

Daytona has four sandbox classes: Container, Linux VM, Windows and GPU. Only VM classes can pause with memory, and only containers can be archived [D2].

**Running.** vCPU costs $0.0504/h, memory $0.0162/h per GiB and storage $0.000108/h per GiB, with the first 5 GiB free [D1]. "All billing is calculated per second" [D1]. Billing is for the resources reserved: vCPU, RAM and disk [D3]. An idle started sandbox therefore costs the same as a busy one. Creating, Starting, Stopping and Pausing are billed as Started [D3].

**Suspended (VM classes only).** A paused VM keeps its filesystem and memory, which are offloaded to nearby storage [D2]. Only reserved disk is billed, and "the preserved memory state is not billed" [D3]. A paused VM frees disk quota [D4]. Paused sandboxes are kept until deleted [D5].

**Stopped.** Stopping clears memory and keeps the filesystem [D2]. Only reserved disk is billed [D3]. A stopped container occupies disk quota until archived, while a stopped VM frees it [D4]. Ephemeral and GPU sandboxes are deleted on stop, so they accrue no stopped billing [D3].

**Snapshot or archive.** Archiving, for containers only, moves the filesystem to object storage and is "Not billed" [D3]. Snapshots created from a sandbox stay billed for storage after the sandbox is deleted [D3]. A separate snapshot storage rate is not stated.

**Free tier and credits.** The pricing page offers "$200 in free compute" and a free trial without a card [D1]. Startups can get up to $50k in credits [D1]. The wallet spends free credits before paid ones, and free credits cannot be used for GPU sandboxes [D3].

**Automation.** All intervals are set in minutes [D2].

- Auto-stop: the default is 15 minutes, and 0 disables it. It fires even while processes run inside the sandbox [D2]. The timer resets only on lifecycle state changes, preview requests, active SSH connections and Toolbox API requests. A long process alone does not count as activity [D2].
- Auto-pause: VM classes only, and exclusive with auto-stop. It defaults to 60 minutes for non-ephemeral pausable classes [D2].
- Auto-archive: containers only. The default is 7 days stopped, the maximum is 30 days, and 0 means the maximum [D2].
- Auto-delete: off by default. 0 deletes the sandbox at stop and -1 disables it [D2].

**Lifetime.** A wall-clock TTL (`ttl_minutes`) destroys a sandbox in any state. It is unset by default [D2]. Setting auto-stop to 0 lets a sandbox run indefinitely [D2].

**Latency.** The docs give "<90ms" for container sandboxes, without saying whether this means create or start [D2]. Resume latency is not stated.

Sources, all accessed 2026-12-09:
- [D1] https://www.daytona.io/pricing
- [D2] https://www.daytona.io/docs/en/sandboxes.md
- [D3] https://www.daytona.io/docs/en/billing.md
- [D4] https://www.daytona.io/docs/en/limits.md
- [D5] https://www.daytona.io/docs/en/persistence.md

## E2B

**Running.** vCPU costs $0.000014/s and RAM $0.0000045/s per GiB [E1]. "We charge per second of a running sandbox" [E1]. Rates are listed per configured vCPU count and GiB, and nothing says that idle CPU bills less [E1]. Disk is free: 10 GiB on Hobby and 20 GiB on Pro [E1].

**Suspended.** By default a pause saves both filesystem and memory, and a resumed sandbox carries on with its processes [E3]. A paused sandbox is "not billed for compute" and does not count toward concurrency [E4]. Whether paused state is charged for storage is not stated. Paused sandboxes are kept indefinitely unless a paused retention between 1 hour and 100 years is set [E3]. Plan tables list paused retention as "Unlimited" [E2].

**Stopped (files only).** A filesystem-only pause (`mode: 'filesystem'`) reboots on resume [E3]. Its billing is not stated beyond the general rule that compute stops when paused [E2].

**Snapshot.** Snapshots from `createSnapshot()` capture filesystem and memory and are kept until deleted [E3]. A snapshot storage charge is not stated.

**Free tier and credits.** Hobby costs $0 and comes with $100 of one-time credits. Pro costs $150/month and grants no extra credits [E2].

**Automation.** The sandbox timeout defaults to 5 minutes [E5]. On timeout the default action is `kill`, which is destructive. Setting `onTimeout: 'pause'` pauses instead, and it re-pauses after every resume [E5][E3]. `autoResume` defaults to false [E3].

**Lifetime.** Maximum continuous runtime is 1 hour on Hobby and 24 hours on Pro. A pause and resume resets this clock [E2].

**Latency.** Pausing takes about 4 seconds per 1 GiB of RAM, and resuming takes about 1 second [E3].

Sources, all accessed 2026-12-09:
- [E1] https://e2b.dev/pricing
- [E2] https://docs.e2b.dev/billing.md
- [E3] https://docs.e2b.dev/sandbox/persistence.md
- [E4] https://docs.e2b.dev/use-cases/coding-agents.md
- [E5] https://docs.e2b.dev/faq/sandbox-lifetime.md

## Runtime (withruntime.com)

**Running.** CPU costs $0.03 per active vCPU-hour, measured in core-microseconds used, with no less than 0.1 vCPU billed while running [R1][R2]. Memory costs $0.008 per GiB-hour on the MiB reserved [R2]. Disk costs $0.10 per GiB-month on its size [R1]. "CPU is billed on use", so an idle machine pays close to the 0.1 vCPU floor plus its memory and disk [R1].

**Suspended.** A paused machine keeps its disk, memory and running processes. It "costs only the bytes it stores", at $0.18 per GiB-month [R3]. Paused machines are kept until deleted, and they free plan concurrency limits [R3][R2].

**Stopped (files only).** A machine that powered itself off, or whose `run` command ended, is also `paused`, keeping its disk but no memory [R3]. Its rate is the same paused storage rate [R1].

**Snapshot.** A snapshot holds memory and disk and costs $0.18 per GiB-month for the bytes held. It outlives its source machine until deleted [R4]. An image costs $0.10 per GiB-month [R1].

**Free tier and credits.** There is no free plan [R1]. A 7-day Pro trial comes with $5 of usage and needs a card [R1]. Each plan's fee comes back as included usage: $25 on Pro, $110 on Growth and $575 on Scale [R1].

**Automation.** `idlePauseSeconds` defaults to 300 for a sandbox. It accepts 60 to 86400, and 0 means never [R3]. A machine counts as idle with "almost no CPU", no traffic sent, no API call and no open outbound connection [R3]. Auto-delete is available through `deleteAfterSeconds` and is off by default. `maxCost` pauses a machine at a spending cap [R3].

**Lifetime.** A machine runs until it pauses or is deleted [R3]. No maximum duration is stated.

**Latency.** Resume latency is not stated.

**Retention on non-payment.** After a cancellation or an unpaid charge, machines pause, and their data is deleted 30 days later [R1].

Sources, all accessed 2026-12-09:
- [R1] https://withruntime.com/docs/pricing.md
- [R2] https://withruntime.com/docs/reference/pricing.md
- [R3] https://withruntime.com/docs/pause-and-resume.md
- [R4] https://withruntime.com/docs/snapshots.md

## Tensorlake

Only named sandboxes can suspend. Ephemeral sandboxes, which have no name, terminate on timeout [T2].

**Running.** Active CPU costs $0.07 per core-hour on Usage Credits and $0.042 on Pro. RAM costs $0.015 and $0.009 per GB-hour, and root disk $0.0002 and $0.0001 per GB-hour [T1]. Usage is "measured by the second" [T1]. CPU tracks active execution, while RAM and disk are billed on allocation while the sandbox runs [T1]. The pricing page adds a floor of 20% of allocated vCPU: "Idle time still bills 20%". If no active-CPU sample is available, the full allocation is billed [T3].

**Suspended.** A suspended sandbox keeps filesystem, memory and running processes and "consumes no compute" [T2]. Snapshot storage is billed at $0.07 per GB-month while the sandbox is suspended [T1]. How long a suspended sandbox is kept is not stated.

**Stopped (files only).** There is no separate files-only state. A terminated sandbox can be restarted within 48 hours [T2], but the billing of that window is not stated.

**Snapshot.** Snapshots are filesystem-only by default, or `memory` [T4]. They outlive the source sandbox [T4]. Users are billed only for unique bytes [T4]. Retention is not stated.

**Free tier and credits.** The Free tier costs $0 and allows 1 sandbox, 1 vCPU, 1 GB RAM, 10 GB disk and up to 2 hours per session [T1]. Usage Credits are prepaid packs from $5. Pro costs $250/month and includes 25,000 CU ($250) [T3].

**Automation.** `timeout_secs` is an idle threshold, measured as no proxied traffic in flight. It defaults to 600 seconds [T2]. On timeout a named sandbox suspends and an ephemeral one terminates [T2].

**Lifetime.** The maximum `timeout_secs` is 2 hours on Free, 24 hours on Usage Credits and unlimited on Pro and Enterprise [T2]. The billing page lists the same values as "Maximum session duration" [T1].

**Latency.** Boot is "hundreds of milliseconds" [T5]. Resume latency is not stated separately.

Sources, all accessed 2026-12-09:
- [T1] https://docs.tensorlake.ai/platform/billing.md
- [T2] https://docs.tensorlake.ai/sandboxes/lifecycle.md
- [T3] https://www.tensorlake.ai/pricing
- [T4] https://docs.tensorlake.ai/sandboxes/snapshots.md
- [T5] https://docs.tensorlake.ai/llms.txt

## Modal (Sandboxes)

**Running.** Sandboxes are billed at non-preemptible rates, which are three times the Function list price [M1]. CPU costs $0.00003942 per physical core per second, where one core equals 2 vCPU. Memory costs $0.00000667 per GiB per second [M1]. Each container has a minimum of 0.125 cores and 128 MiB [M1]. Billing is "max(request, actual)" [M2]. With no request set, a sandbox pays for what it uses each second, above the small default minimum. A request is charged for the sandbox's lifetime "regardless of" whether it is used [M3]. An idle sandbox with no request therefore pays close to the 0.125-core and 128 MiB floor.

**Suspended.** Not offered for live sandboxes. Persistent Sandboxes, an alpha feature with experimental APIs, pause by snapshotting the filesystem and ending the session. Memory and processes are not kept [M4]. Paused billing is not stated.

**Stopped (files only).** A paused Persistent Sandbox is the files-only state. Its billing and retention are not stated [M4].

**Snapshot.** Filesystem and directory snapshots expire after 30 days by default, which can be changed or disabled [M5]. Memory snapshots, an alpha feature, expire after 7 days and cannot be extended [M5]. A snapshot storage charge is not stated. Volumes cost $0.09/GiB/month with 1 TiB free [M1].

**Free tier and credits.** Starter costs $0 and includes $30/month of compute. Team costs $250/month and includes $100/month [M1].

**Automation.** `idle_timeout` terminates a sandbox and has no stated default [M2]. A sandbox counts as active while it has an exec running, stdin writes or an open tunnel connection [M2]. On Persistent Sandboxes, `persistent_sandbox_session_idle_timeout` defaults to 300 seconds (1 to 86400) and pauses the sandbox [M4].

**Lifetime.** The default lifetime is 5 minutes and the maximum `timeout` is 24 hours [M2]. A Persistent Sandbox session defaults to 3600 seconds, with a maximum of 86400 [M4].

**Latency.** A paused Persistent Sandbox "can resume in as little as 100 ms" [M4].

Sources, all accessed 2026-12-09:
- [M1] https://modal.com/pricing
- [M2] https://modal.com/docs/guide/sandboxes.md
- [M3] https://modal.com/docs/guide/sandbox-resources.md
- [M4] https://modal.com/docs/guide/sandbox-persistence.md
- [M5] https://modal.com/docs/guide/sandbox-snapshots.md

## Namespace (Devboxes)

**Running.** Usage is counted in Devbox Minutes, which are set by shape [N1]. A Linux S shape (4 vCPU max, 8 GB) consumes 1 Devbox Minute per minute, M consumes 2, L 4 and XL 8. macOS M consumes 15 [N1]. The listed price is a "Starting rate" of $0.004/min [N2]. Prices per size are not stated. Billing follows shape, not CPU use. The docs say "per minute of actual usage" without defining it [N1]. The billing increment is not stated beyond per minute.

**Suspended.** Not offered. A stop ends background commands and keeps only the disk [N3].

**Stopped (files only).** Persistent storage costs $0.20 per GB-month on bytes used, not on provisioned size [N1][N2]. Stopped devboxes count toward the devbox count limit [N1].

**Snapshot.** Each stop saves an incremental disk snapshot. Snapshots cover disk only and last only as long as the devbox [N3]. A separate snapshot charge is not stated.

**Free tier and credits.** There is a 30-day free trial [N2]. The Developer plan is pay-as-you-go. Devbox Plus costs $250/month and includes 50,000 Devbox Minutes and 400 GB-month of storage [N2].

**Automation.** The idle timeout stops a devbox. It is set with `--auto_stop_idle_timeout` or `busyTimeoutMs` [N4], or as a workspace default [N5]. The default value is not stated. "CPU load or running processes" on their own do not keep a devbox awake. Task markers, exec, SSH, recent sessions and URL requests do [N4]. A leftover task marker keeps a devbox running and billed [N6].

**Lifetime.** The maximum duration is 3 hours on Developer and Devbox Plus, 5 hours on Team and 24 hours on Business. An instance shuts down at this limit even while work runs [N4].

**Latency.** Start latency is not stated.

Sources, all accessed 2026-12-09:
- [N1] https://namespace.so/docs/workspaces/billing-and-limits.md
- [N2] https://namespace.so/pricing
- [N3] https://namespace.so/docs/devbox/persistence.md
- [N4] https://namespace.so/docs/devbox/lifecycle.md
- [N5] https://namespace.so/docs/devbox/blueprint.md
- [N6] https://namespace.so/docs/devbox/long-running-tasks.md

## Docker Sandboxes (Cloud Sandboxes, Docker Agentic Platform)

Docker Sandboxes runs locally and is free [K1]. The billed product is Cloud Sandboxes, which is part of the Docker Agentic Platform. The platform is marked "experimental" [K2]. It is pay-as-you-go, with no recurring fee [K1][K3].

**Running.** Prices are by size: Micro (1 vCPU, 2 GB) costs $0.07/h, Small (2, 4 GB) $0.14, Medium (4, 8 GB) $0.28, Large (8, 16 GB) $0.56 and XL (16, 32 GB) $1.12 [K1]. Compute is metered "in seconds" on runtime and the configured vCPU and memory [K3]. An idle sandbox therefore costs the same as a busy one.

**Suspended.** "A paused sandbox costs nothing" [K1]. A pause keeps the files [K4]. Whether memory or processes are kept is not stated. When a sandbox stops, all its processes stop [K4].

**Stopped (files only).** The timer action "Stop" stops a sandbox. A stopped sandbox frees its concurrency slot but still counts against the 50 stored sandboxes [K4]. How Stop differs from pause in billing is not stated.

**Snapshot.** Pausing creates a snapshot. All snapshots are deleted after "seven days of non-use" [K5]. Volumes and egress are free [K1].

**Free tier and credits.** New signups receive a one-time promotional credit [K3]. The pricing page links a "$250 credit" claim [K1]. Its terms are not stated there.

**Automation.** There is no idle-based auto-pause. At creation a timer from 1 to 24 hours is set, with an expiry action of Stop, Delete or, where offered, Restart [K4]. A resume restarts the timer [K4]. No default timer is stated.

**Lifetime.** A sandbox "runs until you pause or delete it", subject to its timer [K4].

**Quotas.** The defaults are 10 concurrent sandboxes and 50 stored sandboxes [K4].

**Latency.** Resume latency is not stated.

Sources, all accessed 2026-12-09:
- [K1] https://www.docker.com/pricing/
- [K2] https://docs.docker.com/agentic-platform/
- [K3] https://docs.docker.com/subscription-billing/plans/docker-agentic-platform/
- [K4] https://docs.docker.com/agentic-platform/sandboxes/
- [K5] https://docs.docker.com/agentic-platform/faq/

## Vendor by state

What each state bills, from the sections above. "n/a" means the vendor has no such state.

| Vendor | Running, busy | Running, idle | Suspended with memory | Stopped, files only | Snapshot or archive |
| --- | --- | --- | --- | --- | --- |
| Daytona | Reserved vCPU, RAM and disk, per second | Same as busy | VM classes: disk only, memory not billed | Disk only | Archive (containers): not billed. Sandbox snapshots: billed for storage, rate not stated |
| E2B | Configured vCPU and RAM, per second, disk free | Same as busy (not stated otherwise) | No compute. Storage not stated | Filesystem-only pause: no compute. Storage not stated | Kept until deleted. Charge not stated |
| Runtime | CPU used, at least 0.1 vCPU, plus reserved memory and disk | Near the 0.1 vCPU floor, plus memory and disk | $0.18/GiB-month on bytes stored | Same paused rate, no memory | $0.18/GiB-month |
| Tensorlake | Active CPU, plus allocated RAM and disk, per second | 20% of allocated vCPU, plus RAM and disk | Snapshot storage $0.07/GB-month | n/a (terminated sandbox restartable for 48 h, billing not stated) | Billed on unique bytes. Rate outside suspension not stated |
| Modal | max(request, actual) CPU and memory, per second | Request, or the 0.125-core and 128 MiB floor | n/a | Persistent Sandbox pause (alpha): billing not stated | Filesystem snapshots 30-day TTL, memory snapshots 7 days. Charge not stated |
| Namespace | Devbox Minutes by shape, from $0.004/min | Same as busy | n/a | $0.20/GB-month on bytes used | Disk snapshot on each stop. Charge not stated beyond storage |
| Docker Cloud Sandboxes | By size, per second, $0.07–$1.12/h | Same as busy | Paused: free. Memory kept not stated | Stop: billing not stated | Snapshots deleted after 7 days unused. Volumes free |

## What the docs leave unclear

- **E2B:** whether paused sandboxes or snapshots are charged for storage. The docs say only that compute stops.
- **E2B:** whether CPU is billed on configuration or on use. The rates are listed per configured vCPU.
- **Daytona:** the rate for snapshot storage, and whether the 5 GiB free storage covers stopped and paused disk.
- **Tensorlake:** the 20% idle CPU floor appears on the pricing page but not in the billing docs. The docs also do not say how long a suspended sandbox is kept, or how snapshots are billed outside suspension. The Free tier lists "7 day retention" without saying what is retained.
- **Modal:** whether paused Persistent Sandboxes or snapshots are charged, and how long a paused Persistent Sandbox is kept.
- **Namespace:** the default idle timeout, the price per size beyond the "starting rate", and the exact billing increment.
- **Docker:** whether pause keeps memory, how billing for Stop differs from pause, the default timer, and the terms of the promotional credit. A paused sandbox whose snapshot passes seven days unused may lose its state; the docs do not say what then happens to the sandbox.
- **All vendors:** resume latency is published only by E2B (about 1 s) and Modal (as little as 100 ms).
