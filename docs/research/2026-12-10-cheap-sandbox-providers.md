# Cheap sandbox and VM providers for crew vessels

2026-12-10

## Scope and how to read

This note surveys cloud sandbox and VM vendors that drydock does not yet have modules for. Each might host a crew vessel: one sandbox or VM, typically 4 vCPU and 8 GiB, alive for hours and often idle while its agent waits on CI or a review. Drydock already has modules for Daytona, E2B, Runtime, Tensorlake, Modal, Namespace, Docker Cloud Sandboxes, Docker Engine and SSH hosts. Their billing by state is in `2026-12-09-cloud-sandbox-billing-by-state.md`.

The owner named Sail, agent37, Archil and kido.sh. Three more were added because they are cheap or bill nothing for idle time: Fly.io Sprites, exe.dev and Blaxel.

Only vendor sites, docs, pricing pages and API references were used, all read on 2026-12-10 without logging in. Each fact carries a tag such as [S1]. The source list after each section maps tags to URLs, all accessed 2026-12-10. "Not stated" means the public sources do not say, and nothing has been inferred. Rates are given as the vendor quotes them. No totals have been computed from them; any monthly figure is the vendor's own.

States use the same names as the billing note: **running**, **suspended** (memory and processes kept), **stopped** (files only) and **snapshot**.

## Sail (Sailboxes, sailresearch.com)

"Sail" here is Sail Research, whose sandbox product is the **Sailbox** [S1]. Sail Research also sells LLM inference, and that shares the docs site [S2]. No other agent-sandbox product named Sail was found.

**What it is.** A Sailbox is an "isolated VM" [S1], a "kernel-isolated Linux" VM with root and local NVMe [S3]. Sizes are limits, not reservations: 1 to 64 vCPU (default 8), 16 to 256 GiB memory (default 64) and 8 to 1024 GiB disk (default 256) [S4][S5]. A new Sailbox starts with 16 GiB, and Sail adds memory as needed up to the limit [S5]. Limits round up to powers of two [S4]. Configured CPUs count toward an organisation's reserved-vCPU allowance while the Sailbox is active [S4].

**Image intake.** `from_registry` takes an image by tag or by digest (`name@sha256:...`) from Docker Hub, GHCR, ECR, GAR, ACR, Quay or GitLab [S6]. The image must be Debian or Ubuntu based. Sail layers its runtime on top and does not run `ENTRYPOINT` or `CMD` [S6]. `from_dockerfile` builds a Dockerfile with a context directory and build args, and `from_compose` builds a Compose project into an image [S6]. Builds target amd64 unless `architecture` is set. A multi-arch image runs as amd64 [S6]. Private registries take a login passed with the image [S6].

**API.** REST at `https://sailbox-api.sailresearch.com/v1`, with an OpenAPI spec, and bearer auth with "an organization-scoped API key" [S7][S2]. SDKs exist for Python, TypeScript and Rust, and there is a CLI [S2]. Mutating calls accept an `Idempotency-Key` header [S8]. A create with an existing `external_id` in the same app returns the existing Sailbox, and concurrent creates with one ID make only one [S5].

**Exec, files and streams.** The API runs commands, waits on them, writes and streams stdin, cancels, and resizes a PTY [S2]. Files can be read and written, or fetched through a minted download URL [S2]. `sail box shell` opens a terminal without SSH [S9]. SSH is enabled per Sailbox, and you log in as root [S9]. The API issues SSH certificates from a per-account certificate authority [S2]. A command "wakes a sleeping Sailbox automatically" [S9].

**Labels and listing.** No labels or metadata. `GET /sailboxes` filters by `app`, `status`, `name`, `external_id`, a free-text `search` and egress policy, with offset paging [S7].

**Lifecycle.** Sleep and pause both leave the Sailbox "Stopped with its memory kept" [S10]. Sleep wakes on a command, port traffic, `resume` or a scheduled wake. Pause wakes only on `resume` [S10]. Terminate is permanent [S10]. Checkpoints save memory and disk, but not volumes. Many Sailboxes can start from one checkpoint, and a sleeping or paused Sailbox can be checkpointed without waking it [S11]. Checkpoints last seven days by default, with a settable TTL [S11].

**Billing by state.**
- Running: $0.015 per "Used vCPU/hour", $0.008 per "Used RAM (GiB)/hour" including the guest's filesystem cache, and $0.0007 per used NVMe GiB-hour [S4]. Usage is sampled every second and not rounded up to minutes [S4]. A running Sailbox still pays for the memory and disk it holds while idle [S4].
- Sleeping or paused: "not billed for CPU, memory, or disk" [S4].
- Volumes: $0.000411 per GiB-hour for every hour the volume exists [S4].
- Checkpoints: charge not stated [S11].
- Creation: $0.01 per new Sailbox on the Free plan, waived on Pro and Enterprise [S4].
- Free plan: "$5/month in free credits when you attach a payment method". Pro costs $250/month [S12].
- When credits run out, Sail pauses Sailboxes and does not terminate them [S4].

**Auto-stop and lifetime.** Automatic sleep is on by default (`automatic: true`). `min_seconds_before_sleep` (1 to 3600) sets the idle window, and Sail "still sleeps only when fully idle" [S8]. The default window and the idle criteria are not stated [S8][S10]. `terminate_after_idle_seconds` and `max_lifetime_seconds` are optional. With neither set there is no fixed lifetime [S10].

**Nesting.** Docker, Compose and Buildx are in the devbox image and start at boot. systemd works on Debian, registry and Dockerfile images [S13]. KVM is not stated [S13].

**Egress.** With no policy a Sailbox "can reach any host" [S14]. Policies allow hostnames, wildcards, IPv4 addresses and ranges, with a narrower block list. `no_network` cuts all traffic [S14]. HTTPS rules can add headers from stored secrets that the Sailbox never sees [S14].

**Maturity.** Sailboxes became "general access" on 14 July 2026 after a beta [S3]. SOC 2 is not stated in the pages read.

Sources, all accessed 2026-12-10:
- [S1] https://docs.sailresearch.com/sailboxes.md
- [S2] https://docs.sailresearch.com/llms.txt
- [S3] https://www.sailresearch.com/blog/sailboxes-general-access
- [S4] https://docs.sailresearch.com/sailboxes-pricing.md
- [S5] https://docs.sailresearch.com/sailboxes-create.md
- [S6] https://docs.sailresearch.com/sailbox-sdk-images.md
- [S7] https://docs.sailresearch.com/api-reference/lifecycle/list-sailboxes.md
- [S8] https://docs.sailresearch.com/api-reference/lifecycle/set-the-automatic-sleep-preference.md
- [S9] https://docs.sailresearch.com/sailboxes-connect.md
- [S10] https://docs.sailresearch.com/sailboxes-lifecycle.md
- [S11] https://docs.sailresearch.com/sailboxes-forking.md
- [S12] https://docs.sailresearch.com/pricing.md
- [S13] https://docs.sailresearch.com/sailboxes-docker.md
- [S14] https://docs.sailresearch.com/sailboxes-egress-policy.md

## agent37 (Agent37 Cloud, agent37.com)

**What it is.** Agent37 sells agent sandboxes and hosting for agent harnesses, under the headline "The Cheapest Sandbox for Agents" [G1]. An instance has one of three types [G2]:
- `default` runs one container [G3]. The site says standard sandboxes run under gVisor [G1]. The sizing page does not name gVisor [G4].
- `vm` is "a full Linux virtual machine with its own kernel and KVM hardware virtualization" [G5].
- `performance` runs on cores held for the sandbox [G6].

Default shapes are 2/4, 4/8, 4/16 and 4/32 (vCPU/GB). VM and performance types add 8/64 [G4]. The default region is `us`. `eu` and `ap-south` exist, and outside the US VMs are the only type [G2][G5].

**Image intake.** Registering takes any OCI registry reference by tag. The image is copied once and pinned by digest, and "re-pushing a mutable tag does not change it" [G7]. Private registries take credentials that are not kept [G7]. A cloud build (`npx agent37 templates build`) builds a Dockerfile with no local Docker, up to ten builds at once and 45 minutes each [G7]. Images are capped at 15 GB [G7]. The image needs a long-running `ENTRYPOINT` or `CMD`. On VMs it runs as PID 1, and "An image whose entrypoint *is* systemd is not supported" [G7][G5].

**API.** REST at `https://api.agent37.com/v1` with `Authorization: Bearer sk_live_...`. Instance URLs take `X-Agent37-Key` [G3]. Keys belong to one workspace and can carry an IP allowlist and an expiry [G3]. Examples are in curl, Python and Node, and no SDK is named [G8].

**Exec, files and streams.** `POST /v1/instances/{id}/exec` runs `sh -c` and returns output at the end, capped at 512 KB per stream, with no streaming [G9]. The call waits up to 15 minutes, but the command "is not stopped" on timeout, so a blind retry runs it twice [G9]. `background: true` returns a PID at once and discards output [G9]. SSH uses your own keys through a WebSocket `ProxyCommand`. One registered key opens every instance in the workspace, and `scp` and `sftp` work [G10]. A files endpoint exists [G10].

**Labels and listing.** Create takes a free-text `name` and `metadata` key/value pairs, "Stored, not interpreted" [G2]. `GET /v1/instances` lists newest first, with no filters or paging documented [G11].

**Lifecycle.**
- Stop, start, restart and resize keep the disk and lose memory [G12].
- Sleep releases CPU and memory. In-memory state usually survives a wake, but "it is not guaranteed". If the checkpoint cannot be restored, the instance rebuilds and loses processes [G13]. A VM wake can cold-boot when the checkpoint is unusable or the instance moves hosts [G5].
- Fork copies the disk, "not its memory" [G14].
- Backups can be listed, created and restored [G8].

**Billing by state.**
- Running, default type: $0.0011 per vCPU-hour, $0.00096 per GB-hour of memory and $0.00011 per GB-hour of disk, "metered by the minute" [G6]. The vendor lists 4 vCPU/8 GB at "$9.28 per month" [G4]. "An awake instance still pays compute even when its CPU is idle" [G6].
- Running, VM type: compute at 2.5x [G6]. The vendor lists 4 vCPU/8 GB with 6 GB disk at $22.48 a month [G5].
- Running, performance type: 4x compute [G6].
- Sleeping or stopped: "bill only their disk", and they do not count toward limits [G6].
- Free credit: "$5 starter credit after adding a card" [G6]. No plan fee [G6].
- Running-memory caps grow with top-ups, from 32 GB before the first to 3,200 GB after $1,000 [G6].
- A VM create needs a day of compute in the wallet [G5].

**Auto-stop and lifetime.** `auto_sleep` is off by default. `idle_timeout_seconds` defaults to 900 and accepts 300 to 259200 [G2][G13]. Idle means no data through the instance's URLs. Exec counts, but processes, outbound calls and background commands do not, "so a busy instance with no incoming requests can still sleep" [G13]. An SSH session keeps it awake [G10]. `auto_delete_seconds` is optional [G2]. No maximum lifetime is stated.

**Nesting.** On the default type, "The default gVisor instance type cannot run a Docker daemon" [G5]. VMs run Docker, Docker-in-Docker, Compose and k3s, and "`/dev/kvm` is present inside the machine" [G5].

**Egress.** `network` defaults to `"allow-all"`. It also takes `"deny-all"` or an allow list of up to 100 domains, IPv4 addresses or ranges [G2]. Credential injection is not stated.

**Maturity.** The site claims SOC 2 Type II and Y Combinator backing [G1]. No beta label was seen. Several API behaviours are rough for an orchestrator: exec does not stream, a timed-out exec keeps running, and listing has no filters.

Sources, all accessed 2026-12-10:
- [G1] https://www.agent37.com/
- [G2] https://www.agent37.com/docs/agents-api/instances/create.md
- [G3] https://www.agent37.com/docs/agents-api/concepts.md
- [G4] https://www.agent37.com/docs/agents-api/instance-sizing.md
- [G5] https://www.agent37.com/docs/agents-api/vm-instances.md
- [G6] https://www.agent37.com/pricing
- [G7] https://www.agent37.com/docs/agents-api/custom-image.md
- [G8] https://www.agent37.com/docs/agents-api/overview.md
- [G9] https://www.agent37.com/docs/agents-api/exec.md
- [G10] https://www.agent37.com/docs/agents-api/ssh.md
- [G11] https://www.agent37.com/docs/agents-api/instances/list.md
- [G12] https://www.agent37.com/docs/agents-api/instance-lifecycle.md
- [G13] https://www.agent37.com/docs/agents-api/instance-auto-sleep.md
- [G14] https://www.agent37.com/docs/agents-api/instances/fork.md

## Archil (archil.com)

Archil sells two products: durable **disks**, a filesystem backed by object storage, and **persistent sandboxes** that run on those disks [R1][R2]. The two are covered separately below, followed by how they fit together.

### Archil sandboxes (compute)

**What it is.** Each sandbox is "a dedicated Firecracker microVM" with its own kernel, x86-64 only, from 1 to 32 vCPU and 0.25 to 64 GiB memory [R2].

**Image intake.** OCI references by tag or by digest (`repository@sha256:...`), amd64 only [R3]. Private images are built with registry credentials supplied at each build, and Archil does not store them [R3]. Dockerfile builds are not stated [R3]. A Build Image API exists [R4].

**API.** REST on regional control-plane hosts (AWS us-east-1, eu-west-1 and us-west-2, GCP us-central1) with `Authorization: Bearer key-...` [R5]. TypeScript and Python SDKs and a CLI [R4].

**Exec, files and streams.** `exec` waits for a command. `run` returns a handle that streams output, sends stdin, kills, and reattaches by ID [R2]. PTYs are optional, and commands have no time limit [R2]. SSH is real OpenSSH through an API `ProxyCommand` that resumes the sandbox and starts `sshd`. `scp` and `rsync` work [R6]. Port forwarding is private to localhost by default [R6].

**Labels and listing.** `GET /api/sandboxes` takes only a `filesystem` filter (sandboxes that mount a given disk) and has no paging. The `Sandbox` schema has no labels or metadata [R5].

**Lifecycle.** Stop keeps the root filesystem and mounted disks and discards memory. Pause keeps the disks, memory and running processes. Start boots fresh, and resume continues a paused sandbox [R2]. Fork works on running, paused or stopped sandboxes without mounted disks. A sandbox with mounted disks must be stopped first [R2].

**Billing by state.**
- Running: $0.055 per vCPU-hour and $0.020 per GiB-hour, "metered on the vCPUs and memory a running sandbox is allocated, sampled each minute" [R7]. An idle running sandbox therefore costs the same as a busy one.
- Stopped or paused: no compute. Disk data is billed as storage [R7].
- Storage: active (cached) data $0.20 per GiB-month, plus archive storage on Archil-managed disks at $0.025 per GB-month [R7].
- Data out of Archil: $0.07 per GB [R7].
- Plans: Free ($0, with hard caps, 1 hour of sandbox compute a month and 30-minute sessions), Developer ($10/month minimum) and Team ($500/month minimum). Usage counts toward the minimum [R7].
- Concurrency: 5 sandboxes on Free, 20 on Developer and 250 on Team [R2].

**Auto-stop and lifetime.** The idle timeout defaults to 1,800 seconds "without a process connection", then the sandbox pauses. Detached processes and service traffic do not keep it awake. `idleTtlSeconds: 0` disables the timeout [R2]. `maxTtlSeconds` defaults to 86,400 seconds, after which the sandbox pauses, or deletes if `onTimeout` is `delete` [R2]. Limits list a 24-hour maximum session [R8].

**Nesting.** Docker and Compose run once the daemon is started. "Nested virtualization is not supported", and `/dev/kvm` is unavailable [R2].

**Egress.** Paid-plan sandboxes created without a policy have unrestricted egress [R9]. The firewall filters CIDRs and hostnames read from HTTP and TLS. Transform rules inject headers so "your sandbox never sees" the keys. This uses TLS inspection with a CA installed in the sandbox [R9].

**Maturity.** Persistent sandboxes entered preview in August 2026 and became generally available in September 2026 [R10].

### Archil disks (filesystem)

**What it is.** A disk keeps hot data on SSD and cold data in object storage. It can sit on your own S3, GCS, R2 or other S3-compatible bucket, or on Archil-managed storage [R1]. With your own bucket, files remain ordinary objects that other tools can read [R1].

**Mounting.** `archil mount` installs from a script [R1]. Inside a container it needs "`/dev/fuse`, root, and the `CAP_SYS_ADMIN` capability" [R11]. Every platform also needs outbound TCP 8100 and 32050 [R12]. A Kubernetes CSI driver exists [R11]. Clients authenticate with a per-disk token in `ARCHIL_MOUNT_TOKEN` [R11]. Archil's own sandboxes mount disks via FUSE, at `/mnt/archil` by default [R2].

**Which providers can mount it.** Archil's per-platform notes say [R12]:
- E2B: mounts when run as root.
- Daytona: mounts, but cannot unmount. Use `archil sync` and `archil checkin` instead.
- Modal: only in VM Sandboxes. gVisor sandboxes fail with "Operation not permitted".
- Vercel Sandbox: mounts, with no stated restriction.

Archil publishes guides for Blaxel, exe.dev, Fly.io Sprites, AWS Lambda MicroVMs, Cloudflare Containers and Cloud Run [R4]. Their contents were not read for this note. Cloud container platforms in general "do not give users sufficient permission to mount external file systems" [R11]. A host-mounted disk can be bind-mounted into a local Docker container [R11].

**POSIX semantics** [R13]:
- `open` checks the file with the disk and drops a changed cache, so reads after `open` see writes that reached the disk earlier.
- `fsync` and `fdatasync` wait until writes reach the disk. Unsynced writes are buffered about once a second and can be lost if the client crashes.
- Any number of clients can write any path. For overlapping writes, "the last write to reach the disk wins".
- A client that checks out a path holds a delegation, and other writers there get `EROFS`. A crashed client's delegation persists until released or forced, and forcing can lose its unsent writes.
- Renames are atomic.
- `stat` attributes can be up to 30 seconds stale, and directory listings up to five minutes by default.
- POSIX locks, hard links and mmap are not stated.

**Limits.** Up to 5,000 connected clients per disk, files up to 1 PiB (5 TiB on bucket-synced disks), and 1,000 disks per region on Developer [R8]. Branches and checkpoints of disks have been generally available since June 2026 [R10].

**Pricing.** Storage as above. Transfer to Archil sandboxes and tool calls is free [R7]. The Free plan allows 5 disks of up to 10 GB, with no BYOB or external mounts [R7].

### How the two fit together

A sandbox's root filesystem is an ext4 filesystem on an Archil disk owned by that sandbox and deleted with it [R2]. Other disks mount natively via FUSE and outlive the sandbox. Mounts survive stop and start and pause and resume [R2]. One shared disk could therefore hold a crew's workspace and be mounted by its vessel and by other tools. Two costs come with this: a sandbox with mounted disks cannot be forked until it is stopped [R2], and the same disk can be mounted by vessels at other vendors where FUSE is allowed [R12].

Sources, all accessed 2026-12-10:
- [R1] https://archil.com/
- [R2] https://docs.archil.com/compute/sandboxes/introduction.md
- [R3] https://docs.archil.com/compute/sandboxes/images.md
- [R4] https://docs.archil.com/llms.txt
- [R5] https://docs.archil.com/api-reference/sandboxes/list-sandboxes.md
- [R6] https://docs.archil.com/compute/sandboxes/ssh-and-ports.md
- [R7] https://docs.archil.com/administration/billing.md and https://archil.com/pricing
- [R8] https://docs.archil.com/reference/limits.md
- [R9] https://docs.archil.com/compute/sandboxes/firewall.md
- [R10] https://docs.archil.com/reference/changelog.md
- [R11] https://docs.archil.com/mounting/containers.md
- [R12] https://docs.archil.com/guides/platforms/troubleshooting.md
- [R13] https://docs.archil.com/details/consistency.md

## kido.sh

kido.sh is not a cloud provider. It is an open-source (Apache 2.0) local tool that runs "Disposable Darwin micro-VMs" on an Apple Silicon Mac, through Virtualization.framework, or on an ARM64 Linux host through KVM [K1][K2]. "Every container is its own virtual machine" with its own Darwin kernel [K1]. Images are built from a Kidofile (FROM, COPY, RUN, CMD) and pushed and pulled through any OCI registry [K1]. The interface is a CLI (`run`, `exec`, `cp`, `logs`, `stop`, `rm` and others), and "the guest agent protocol is internal" [K1]. `--network none` disables networking [K1]. Pricing, a hosted service and an API are not stated. The project is at 0.6.0 and warns that commands, the image format and the protocol "may change before 1.0" [K1]. play.kido.sh boots arm64 Darwin in a browser [K1][K3].

For flotilla it is a possible guest runtime on hardware we own, such as an ARM64 Linux SSH host. It is not a vendor to buy vessels from. The guests are Darwin, not Linux [K1][K2].

Sources, all accessed 2026-12-10:
- [K1] https://kido.sh/
- [K2] https://kido.sh/docs/linux-hardware/
- [K3] https://github.com/kido-sh/kido/releases

## Fly.io Sprites

Notable because it bills CPU and memory on use, and an idle Sprite pays only for cold storage.

**What it is.** "full Linux computers designed for agents", "a hardware-isolated VM" [F1]. Each Sprite has "100 GB of persistent storage" [F2]. CPU and memory limits per Sprite are not stated. A resources policy sets memory [F3].

**Image intake.** None. Sprites run Ubuntu 25.10 with common languages preinstalled [F2]. The create request takes `name`, `labels`, `runtime`, `start`, URL settings and `wait_for_capacity`, with no image field [F3].

**API.** REST at `https://api.sprites.dev` with bearer tokens and an OpenAPI spec [F4]. SDKs for JavaScript, Go, Python and Elixir [F1].

**Exec, files and streams.** WebSocket exec with TTY. A plain HTTP POST exec is "non-TTY only" [F3]. TTY sessions are detachable and can be listed, attached and killed [F2]. A filesystem API reads, writes, lists, copies and renames [F3].

**Labels and listing.** Labels are a string array set at create [F3]. Listing filters by name prefix, with continuation-token paging [F3].

**Lifecycle.** Running, warm and cold. Sleeping keeps the filesystem, but RAM does not persist and processes stop [F2]. Wakes take about 100–500 ms, and cold starts 1–2 s [F2]. Checkpoints are copy-on-write filesystem snapshots. They are taken automatically and on request, and restoring "rewinds files rather than resuming a paused process" [F1]. Fork is not stated.

**Billing by state.**
- Running: $0.0385 per CPU-hour on cumulative `cpu.stat` usage, and $0.021875 per GB-hour on actual memory use [F1][F5]. Hot storage costs $0.000683 per GB-hour while awake [F5].
- Warm or cold: no compute. Cold storage costs $0.000027 per GB-hour for as long as the data exists [F5].
- Bandwidth is not metered [F1].
- Free plan: up to 3 Sprites and $5 of monthly usage after adding a card. Pay As You Go allows up to 100 Sprites [F5].

**Auto-stop and lifetime.** A Sprite stays awake during exec or console commands, open TCP connections, TTY sessions and Services with open connections [F2]. The default idle timeout and any maximum lifetime are not stated [F2].

**Nesting.** Docker and KVM are not stated.

**Egress.** A per-Sprite network policy takes allow rules by domain, with wildcards [F3]. Credential injection is not stated, though there are connector endpoints [F3].

**Maturity.** Run by Fly.io, with a public status page [F1]. No beta label was seen.

Sources, all accessed 2026-12-10:
- [F1] https://fly.io/sprites/
- [F2] https://docs.fly.io/sprites/working-with-sprites
- [F3] https://api.sprites.dev/openapi.json
- [F4] https://docs.fly.io/sprites/api
- [F5] https://fly.io/pricing.md

## exe.dev

Notable for flat monthly pools: VMs share capacity you pay for once, rather than paying per VM.

**What it is.** VMs, each run by its own VMM process, providing "strong isolation" [X1]. The hypervisor is not named [X1].
- Pool VMs share a pool's CPU and RAM [X1]. On Personal, a 4 vCPU / 8 GiB pool is "$35 a month", with 50 VMs and 100 GiB of filesystem usage included [X2].
- Standalone VMs ("sandboxes") reserve their own vCPU and memory, from 1/2 to 16/32 vCPU/GiB, with memory capped at 2 GiB per vCPU [X3].

**Image intake.** `new --image=` takes a Docker image, private registries included. The default `exeuntu` Dockerfile is open source [X4]. Digest pinning is not stated [X4]. Images can set OCI labels such as `exe.dev/login-user` [X4].

**API.** The SSH command set (`ssh exe.dev new|ls|rm|cp|pause|resume|resize|...`) is the API. The HTTPS API is "the SSH API shoved into a POST body" at `POST https://exe.dev/exec`, with bearer tokens scoped by command, tag or VM [X5].

**Exec, files and streams.** Commands run over SSH to `<vm>.exe.xyz` [X3]. `cp` is listed with a 5.5-minute timeout over HTTPS [X5]. Streaming over HTTPS is not stated.

**Labels and listing.** VMs carry tags, and API tokens can be limited to a tag [X5]. `ls` lists VMs, with `--group=type` [X3].

**Lifecycle.** Pause and resume, resize, and copy ("clone disk and config") [X3][X5]. Whether pause keeps memory is not stated. The cluster keeps a recent disk snapshot for restart [X1].

**Billing by state.**
- Pool VMs: the flat pool fee. Idle and stopped billing is not stated [X2].
- Standalone, running: $0.105 per 2 vCPU/4 GiB unit-hour, billed per second, so 4 vCPU/8 GiB is listed at $0.21/h [X3].
- Standalone, paused: no vCPU or memory charge. The disk is kept and counts toward VM limits [X3].
- Work plan: $75/month, with an introductory price, plus $0.105 per pool-hour [X2].

**Auto-stop and lifetime.** Neither is stated.

**Nesting.** Docker runs ("it's just a VM") [X6]. Nested virtualization is off by default and available on request [X7].

**Egress.** Standalone VMs reach the whole internet by default. `--egress=integrations` limits them to exe.dev metadata and attached integrations [X3].

**Maturity.** Paid plans with Enterprise SSO and VPC options [X2]. No beta label was seen. The API is a command line over HTTPS rather than a resource API.

Sources, all accessed 2026-12-10:
- [X1] https://exe.dev/docs/architecture
- [X2] https://exe.dev/pricing
- [X3] https://exe.dev/docs/standalone-vms
- [X4] https://exe.dev/docs/customization
- [X5] https://exe.dev/docs/https-api
- [X6] https://exe.dev/docs/faq/docker
- [X7] https://exe.dev/docs/faq/nested-virtualization

## Blaxel

Notable for standby that keeps memory, resumes in under 25 ms and bills no compute.

**What it is.** "sandboxed virtual machines" [B1]. Memory is set at create, and vCPU follows it: "8 GB memory is allocated 4 CPU cores" [B1]. The root filesystem is a read-only base with a writable layer in RAM, by default up to 80% of memory [B1].

**Image intake.** A Dockerfile is built with `bl push` or `bl deploy`, the SDK `build()`, or a REST ZIP upload. A registry image can be referenced by tag in `blaxel.toml` [B2]. Digest pinning is not stated. "The image must include the sandbox API binary", so stock images cannot be used directly [B2].

**API.** REST for filesystem and processes, an MCP server, and SDKs for TypeScript, Python and Go. Auth uses `BL_WORKSPACE` and `BL_API_KEY` or a CLI login [B1].

**Exec, files and streams.** A process API with log streaming, and a filesystem API [B1]. SSH is not stated.

**Labels and listing.** Key/value labels are set at create and filterable. `list()` pages, and a non-unique external ID can be looked up [B1].

**Lifecycle.** Standby starts about "15 seconds" after the active connection is lost, or after a 15-minute idle WebSocket or TCP connection. "Memory state is maintained", including processes [B1]. Archive saves the filesystem without memory. Fork snapshots can seed other sandboxes [B1].

**Billing by state.**
- Running: "$0.0000115 / GB RAM · second" on allocated memory [B3].
- Standby: "Suspended time does not count towards active CPU". Snapshot storage costs $0.20/GB-month [B3].
- Images: $0.045/GB-month. Volumes: $0.12/GB-month on provisioned size [B3].
- Free credits: up to $200 [B3].

**Auto-stop and lifetime.** Expiry policies (`ttl`, `ttl-idle`, `expires`) are optional. With none set, the sandbox is never deleted [B4]. Tiers 0 and 1 cap lifetimes at 7 and 30 days [B4].

**Nesting.** Docker and KVM are not stated. iptables is off by default and can be enabled at create [B1].

**Egress.** A proxy takes domain allow and deny lists with wildcards. It injects headers and body fields from write-only secrets. A `proxy` ruleset locks traffic to the proxy [B5]. The default policy is not stated [B5].

**Maturity.** Tiered quotas, paid support plans and a HIPAA add-on [B3]. No beta label on sandboxes was seen.

Sources, all accessed 2026-12-10:
- [B1] https://docs.blaxel.ai/Sandboxes/Overview
- [B2] https://docs.blaxel.ai/Sandboxes/Templates.md
- [B3] https://blaxel.ai/pricing
- [B4] https://docs.blaxel.ai/Sandboxes/Expiration.md
- [B5] https://docs.blaxel.ai/Sandboxes/Proxy.md

## Comparison

Rates are quoted from the sections above. "n/s" means not stated.

| Vendor | Kind, arch | 4 vCPU / 8 GiB? | Image intake | Running, idle | Suspended with memory | Stopped or slept, files only | Auto-suspend default | Max lifetime | Docker / KVM inside | Egress control | API, labels | Status |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Sail | VM, amd64 by default, `architecture` selectable | Limits, not shapes. Memory limit at least 16 GiB, billed on use | OCI tag or digest (Debian/Ubuntu), Dockerfile, Compose | Used CPU $0.015/h, used RAM $0.008/GiB-h incl. page cache, used disk | Sleep or pause: nothing billed for CPU, memory or disk | Same as sleep | On, window n/s | None unless set | Docker yes / KVM n/s | Allow/deny, secret injection | REST + OpenAPI, idempotency, `external_id`; no labels | GA July 2026 |
| agent37 | gVisor container, or KVM VM (2.5x) | Yes: $9.28/mo default, $22.48/mo VM (vendor figures) | OCI by tag, pinned by digest; Dockerfile cloud build | Full shape price | Sleep: disk only; memory "not guaranteed" | Disk only | Off; 900 s when on; URL traffic only | n/s | Default no / VM: Docker and `/dev/kvm` | allow-all, deny-all or allow list | REST, metadata; exec not streamed, list unfiltered | No beta label; SOC 2 claimed |
| Archil sandboxes | Firecracker microVM, x86-64 | Yes (allocated) | OCI tag or digest; Dockerfile n/s | $0.055/vCPU-h + $0.020/GiB-h allocated | Pause: storage only | Stop: storage only | Pause after 30 min without a process connection | 24 h session, then pause | Docker yes / KVM no | CIDR and domain firewall, header injection | REST + SDKs; no labels | GA Sept 2026 |
| Fly.io Sprites | VM | Limits n/s | None (Ubuntu base) | Used CPU $0.0385/h, used memory $0.021875/GB-h | n/a: sleep drops RAM | Cold storage $0.000027/GB-h | Idle-driven, default n/s | n/s | n/s | Domain allow rules | REST + OpenAPI, labels | No beta label |
| exe.dev | VM | Pool $35/mo flat; standalone $0.21/h | Docker image by tag (`--image`) | Pool: flat; standalone: reserved | Pause: no vCPU or memory charge; memory kept n/s | n/s | n/s | n/s | Docker yes / KVM on request | `integrations` only, or open | SSH commands over HTTPS, tags | No beta label |
| Blaxel | VM; writable FS in RAM | 8 GB gives 4 cores | Dockerfile, or registry tag + sandbox-api binary | $0.0000115/GB RAM-s allocated | Standby after ~15 s: snapshot $0.20/GB-mo | Archive: n/s | ~15 s after last connection | None unless set (Tier 0/1: 7/30 d) | n/s | Domain allow/deny, secret injection | REST + SDKs + MCP, labels | No beta label |
| kido.sh | Local Darwin micro-VM | n/a | Kidofile, OCI registry | n/a (own hardware) | n/a | n/a | n/a | n/a | n/a | `--network none` | CLI only | 0.6.0, pre-1.0 |

## Shortlist for crew vessels

The ranking weighs four things: cost for a mostly idle 4 vCPU / 8 GiB vessel, OCI intake, suspend with memory, and API maturity. No vendor figures were combined into totals. "Cheap when idle" below means the vendor's own billing rules for the idle and suspended states.

1. **Sail.** The only vendor that bills on use while running *and* bills nothing for CPU, memory or disk while asleep [S4]. It takes OCI images by digest and Dockerfiles [S6], and sleep keeps memory [S10]. Its API is the most complete for an orchestrator: OpenAPI, idempotency keys, an `external_id` create-or-get, status filters, streamed exec with PTY, SSH certificates, and egress policies with secret injection [S1][S2][S7][S8][S14]. Docker works inside [S13]. Gaps: no labels, amd64 Debian/Ubuntu images only, and no published idle criteria for automatic sleep.
2. **Archil sandboxes.** OCI by digest, pause with memory, Firecracker, a streaming exec API, and a 30-minute idle pause by default [R2][R3]. Running time bills on allocation, so an idle running vessel pays the full shape until it pauses [R7]. The 24-hour session cap pauses rather than kills [R2]. It is also the only option here with a native shared filesystem, which could carry a workspace across vessels and vendors [R2][R12].
3. **Blaxel.** Standby keeps memory, starts about 15 s after the last connection and resumes in under 25 ms, with no compute billed [B1][B3]. Running time bills on allocated memory [B3]. Images must embed Blaxel's sandbox-api binary, and the writable filesystem lives in RAM, which matters for large Rust builds [B1][B2].
4. **agent37.** The lowest listed running rates, and sleep bills disk only [G6]. Against that: auto-sleep is off by default and counts only URL traffic [G13], memory across sleep is "not guaranteed" [G13], exec does not stream and keeps running after a timeout [G9], and listing has no filters [G11]. Docker needs the 2.5x VM type [G5].
5. **exe.dev.** A flat $35/month 4/8 pool is cheap if vessels share it [X2]. The SSH-command API, no digest pinning and unstated pause semantics make it a weaker module target [X3][X4][X5].
6. **Fly.io Sprites.** Usage billing and near-free cold storage, but no image intake and no memory across sleep [F2][F3].

kido.sh is out of scope as a vendor: it is a local tool for Darwin guests [K1].

## Open questions

- **Sail:** the default automatic-sleep window and what counts as "fully idle"; whether checkpoints are billed; whether KVM is available inside; whether the 16 GiB memory floor is only a limit or affects scheduling; SOC 2 status.
- **agent37:** how often sleep loses memory in practice; whether the `default` type is gVisor for every shape; list paging and filters; whether egress allow lists support credential injection; maximum lifetime.
- **Archil:** whether sandbox images can be built from a Dockerfile; whether a disk mounted in several vessels at once suits git worktrees, given the last-writer-wins and delegation rules and the five-minute directory-listing cache; how the 24-hour session cap interacts with a vessel kept alive by an SSH session; the contents of the Blaxel, exe.dev and Sprites mount guides.
- **Sprites:** CPU and memory limits per Sprite; default idle timeout; Docker inside.
- **exe.dev:** whether pause keeps memory; how idle pool VMs are billed; digest support for `--image`; auto-stop.
- **Blaxel:** whether Docker runs inside; the default egress policy; digest pinning; how a RAM-backed writable layer behaves under large builds and whether volumes avoid it.
- **kido.sh:** whether the owner meant another ARM VM vendor. No hosted kido offering was found.
- **All:** resume latency is published only by Blaxel (under 25 ms) and Sprites (100 ms to 2 s).
