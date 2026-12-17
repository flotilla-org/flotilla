# How non-root agents get system packages in hosted sandboxes

Research note, 2026-12-10. It describes how other products and drydock's
vendors handle system packages (`apt-get install` and similar) for an agent
that does not run as root. It is not a design and makes no recommendation.

Context: flotilla crews never run as the guest's root user, and drydock drops
`CAP_NET_ADMIN`, so a crew cannot install system packages itself. This note
collects what comparable products do. A later section records, per product,
where outbound network (egress) policy is enforced, because drydock's
in-guest nft rules are the reason crews drop root.

Sources are vendor documentation, specifications, vendor source code and
official SDKs, read on 2026-12-10. Source links are pinned to a commit where
the source is a repository. No vendor API was called. Claims marked
**unverified** were not found in a primary source.

## Summary

- Most products run the agent as either root (Claude Code on the web, the
  Codex reference image) or as a named non-root user with passwordless `sudo`
  (Codespaces' default image, OpenHands, Daytona, E2B, Runtime, Tensorlake,
  Docker Sandboxes, Freestyle, Namespace's documented custom-image example).
  With passwordless `sudo`, the uid is a convention, not a security boundary.
  The exceptions found are opt-in: OpenHands' `base-image-minimal` stage
  has no `sudo`, and Daytona's docs describe custom images that switch to a
  non-root user with no stated `sudo`.
- Every product has a setup phase separate from the agent's work: a setup
  script (Claude Code, Codex), a snapshot or blueprint build (Devin), an image
  or template build (devcontainers, Modal, E2B, Daytona, Namespace, Runtime,
  Tensorlake, Sailboxes), or a once-per-create init script (Namespace,
  devcontainer lifecycle commands). The setup phase runs as root or has
  `sudo`.
- Only Devin documents a path for the agent to ask for more setup: it proposes
  a blueprint change, a person approves it, and a new snapshot is built. Later
  sessions use the new snapshot. Elsewhere the agent installs in place with
  root or `sudo`, or a person edits the setup and rebuilds.
- The security boundary is a VM in almost every case: a Firecracker microVM
  (E2B, Runtime, Tensorlake CPU sandboxes), another VM (Claude Code, Codex,
  Devin, Codespaces, Docker Sandboxes, Sailboxes, Freestyle, Namespace),
  gVisor (Modal's default, Tensorlake GPU sandboxes), or Sysbox user
  namespaces (Daytona). Root inside the guest is treated as untrusted.
- Six of drydock's nine vendors take a user per command in their exec API:
  E2B, Runtime, Tensorlake, Docker Sandboxes, Sailboxes and Freestyle. Daytona
  sets the user only at sandbox creation. Modal's and Namespace's exec APIs
  have no user field.
- Egress, covered in its own section below. The docs or source place
  enforcement outside the guest for six products:
  - host packet filters: Daytona (iptables), E2B (nftables plus a host
    proxy) and Runtime (eBPF);
  - a proxy outside the VM: Claude Code on the web and Docker Sandboxes;
  - the cluster network: self-hosted OpenHands.

  Seven more offer a vendor-side control but do not say at which layer it
  runs: Codex (a proxy), Devin, Modal, Tensorlake, Namespace, Sailboxes and
  Freestyle. Codespaces and hosted OpenHands have no outbound control.
  Only Runtime's docs state that guest root cannot get around the rules; for
  every other product that is unverified. Most vendors take an IP or CIDR
  allowlist, a domain allowlist (matched by SNI or Host header), or both.
  Most document changing the policy on a running sandbox. The exceptions are
  Codex (changes apply to new tasks), self-hosted OpenHands (Helm values) and
  Namespace and Freestyle, whose docs do not say. The setup phase gets more network than the agent in
  Codex, E2B (template builds are unrestricted) and Devin (builds take their
  own policy).

## Per-product table

"Root?" is question 1, "Setup phase" question 2, "More setup mid-task"
question 3, "Boundary" question 4.

| Product | Root? | Setup phase | More setup mid-task | Boundary |
|---|---|---|---|---|
| Codex cloud | Reference image has no `USER`, so root; hosted user unverified | Setup script with internet; secrets removed before the agent phase | Unverified; existing tasks keep installed tools | One VM per task |
| Devin | Unverified; docs' examples use `sudo` | `initialize`/`maintenance` steps build a snapshot | Devin proposes a blueprint change; a person approves; a new snapshot is built | VM |
| OpenHands | No: `openhands` (uid 10001) with passwordless `sudo` in the full image | `.openhands/setup.sh` at start; custom agent-server image | `sudo` in place; otherwise rebuild the image | Docker container (local); Cloud unverified |
| Claude Code on the web | Yes: root | Setup script as root, cached as a filesystem snapshot | Agent installs in place as root; not carried to other sessions | Anthropic-managed VM per session |
| Codespaces / devcontainers | Default image: `codespace` with passwordless `sudo`; can be root | Features' `install.sh` as root at build; lifecycle commands as `remoteUser` | `sudo`, or rebuild the container | Codespaces: dedicated VM; plain devcontainer: container |
| Daytona | Default image: `daytona` with passwordless `sudo`; `user` set at create | Image / declarative builder / snapshot | `sudo` in place | Sysbox user namespaces; runner runs containers privileged (public source, June 2026) |
| E2B | Default `user` with passwordless `sudo` | Template build; `setUser`, per-step `user` | Per-command `user` (`root`) or `sudo` | Firecracker microVM |
| Modal | Unverified | Image build steps | Install in place (user unverified); filesystem snapshot to a new image | gVisor or VM |
| Namespace | Image-dependent; default image privileged; doc example uses `devbox` with `sudo` | Custom image; blueprint init script once per create | `sudo` if the image grants it; exec has no `user` | VM per devbox |
| gVisor / Firecracker in general | Root in the guest is normal | n/a | n/a | gVisor Sentry, or the KVM boundary plus a jailed, seccomp-filtered VMM |

## Codex cloud (OpenAI)

1. **Root.** The Codex docs do not say which user runs commands. The
   published reference image
   [`openai/codex-universal`](https://github.com/openai/codex-universal/blob/47f4f0eb5337083e2f610db0d15558932cb4901d/Dockerfile)
   sets `HOME=/root`, installs `sudo`, and has no `USER` line, so it runs as
   root. Whether the hosted environment matches the reference image is
   **unverified**.
2. **Setup phase.** In the legacy environment docs, Codex runs a setup script,
   and an optional maintenance script when a cached container is resumed.
   "Setup scripts run in a separate Bash session from the agent." "Internet
   access is available during the setup script phase to install
   dependencies. During the agent phase, internet access is off by default",
   and secrets are removed before the agent phase starts. Container state is
   cached for up to 12 hours
   ([legacy cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environment)).
   The current docs describe an "Install script" whose result is captured:
   "Publishing captures the prepared filesystem for new tasks"
   ([cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments)).
3. **Mid-task.** The docs do not say whether the agent can install system
   packages during a task. An existing task "continues with its own saved
   files, including uncommitted changes and installed tools", and downloads
   follow the environment's network settings
   ([cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments)).
   **Unverified** beyond that.
4. **Boundary.** "Each cloud task runs in a VM"
   ([cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments)).
   The legacy page speaks of a container
   ([legacy](https://learn.chatgpt.com/docs/environments/cloud-environment)).
   Egress goes through a proxy with per-environment allowlists
   ([internet access](https://developers.openai.com/codex/cloud/internet-access)).

## Devin

1. **Root.** The docs do not say which user Devin runs as. The environment
   examples run `sudo apt-get install` in build steps
   ([environment YAML examples](https://docs.devin.ai/onboard-devin/environment-yaml-examples)),
   which suggests a non-root user with `sudo`. **Unverified.**
2. **Setup phase.** A blueprint's `initialize` and `maintenance` steps "run
   while building snapshots"; "Build steps are not session startup hooks"
   ([environment YAML examples](https://docs.devin.ai/onboard-devin/environment-yaml-examples)).
   A snapshot is "a frozen, bootable image that every session starts from"
   ([repo setup](https://docs.devin.ai/onboard-devin/repo-setup)).
3. **Mid-task.** Devin can propose a change. The build triggers include "Devin
   suggestion: Devin proposes a blueprint change during a session"; a person
   reviews the proposal and clicks **Approve** to build it. "Each session
   boots a fresh copy of the snapshot" and "When the session ends, all changes
   are discarded"
   ([blueprints](https://docs.devin.ai/onboard-devin/environment/blueprints)).
   So the new setup applies to later sessions. The docs do not say what
   happens to the running session. Whether Devin can also `sudo apt-get`
   inside the session is **unverified**.
4. **Boundary.** Devin's workspace is "a Linux-based virtual machine"
   ([repo setup](https://docs.devin.ai/onboard-devin/repo-setup)).

## OpenHands

1. **Root.** No. The agent-server image (the sandbox) creates a user
   `ARG USERNAME=openhands`, `ARG UID=10001`, and ends with
   `USER ${USERNAME}`. The full `base-image` stage installs `sudo` and writes
   `${USERNAME} ALL=(ALL) NOPASSWD:ALL` to `/etc/sudoers`. The
   `base-image-minimal` stage does not
   ([Dockerfile, lines 7–8, 348, 414, 469, 517, 750](https://github.com/OpenHands/software-agent-sdk/blob/577da02d4a6bb0c7a7d5f1b0e693daa51976c4bb/openhands-agent-server/openhands/agent_server/docker/Dockerfile)).
2. **Setup phase.** `.openhands/setup.sh` "will run every time OpenHands
   begins working with your repository". The documented example uses
   `sudo apt-get update` and `sudo apt-get install -y lsof`
   ([repository customization](https://docs.openhands.dev/openhands/usage/customization/repository.md)).
   For tooling built into the image, "you build a custom agent-server image
   on top of your chosen base image"
   ([custom sandbox guide](https://docs.openhands.dev/openhands/usage/advanced/custom-sandbox-guide.md)).
   The setup script runs as the sandbox user and gets root through `sudo`.
   This is inferred from the image and the example, not stated in the docs.
3. **Mid-task.** With the full image, the agent can run `sudo apt-get` itself,
   which follows from the sudoers line above. There is no documented
   mechanism for the agent to request a rebuilt image.
4. **Boundary.** Locally, "the agent runs them inside a Docker container"
   ([custom sandbox guide](https://docs.openhands.dev/openhands/usage/advanced/custom-sandbox-guide.md)).
   "OpenHands Cloud uses managed sandbox environments"
   ([same](https://docs.openhands.dev/openhands/usage/advanced/custom-sandbox-guide.md)).
   Their isolation is **unverified**.

## Claude Code on the web

1. **Root.** Yes. "Scripts run as root on Ubuntu 24.04, so `apt install` and
   most language package managers work". The docs tell users to confirm that
   `/root/.claude/CLAUDE.md` appears among the session's memory files, which
   puts the session's home at `/root`
   ([cloud environments](https://code.claude.com/docs/en/cloud-environments.md)).
2. **Setup phase.** "A setup script is a Bash script that runs when a new
   cloud session starts, before Claude Code launches." If it finishes within
   about five minutes, "Anthropic snapshots the filesystem and reuses that
   snapshot as the starting point for later sessions"; the snapshot expires
   after about two days. SessionStart hooks run after Claude Code launches, on
   every session
   ([cloud environments](https://code.claude.com/docs/en/cloud-environments.md)).
3. **Mid-task.** "You can also ask Claude to install packages mid-session, but
   those installs don't carry over to other sessions." Replacing the base
   image "isn't supported yet"
   ([cloud environments](https://code.claude.com/docs/en/cloud-environments.md)).
4. **Boundary.** "a cloud session runs its shell commands and file edits in an
   isolated, Anthropic-managed VM", with network access limited by default
   ([Claude Code on the web](https://code.claude.com/docs/en/claude-code-on-the-web)).
   Each session gets "a fresh virtual machine (VM) running Ubuntu 24.04"
   ([cloud environments](https://code.claude.com/docs/en/cloud-environments.md)).

## GitHub Codespaces and devcontainers

1. **Root.** It depends on configuration. `containerUser` "Defaults to either
   `root` or the last `USER` instruction"; `remoteUser` defaults to the
   container's user, "often `root`"
   ([devcontainer.json reference](https://containers.dev/implementors/json_reference/)).
   The Codespaces default image sets `"remoteUser": "codespace"` and
   `"containerUser": "codespace"`, through the `common-utils` feature
   ([universal devcontainer.json, lines 7–9, 101–102](https://github.com/devcontainers/images/blob/c226124883f5d237094eec3ed546b2f270fc588a/src/universal/.devcontainer/devcontainer.json)).
   That feature writes `$USERNAME ALL=(root) NOPASSWD:ALL` to
   `/etc/sudoers.d/`
   ([common-utils/main.sh, line 522](https://github.com/devcontainers/features/blob/38cf69986487bb0bd3585f3c07014ffecaded054/src/common-utils/main.sh#L522)).
   GitHub's docs say "most images allow root access to these directories with
   the `sudo` command"
   ([deep dive](https://docs.github.com/en/codespaces/about-codespaces/deep-dive)).
2. **Setup phase.** There are two kinds.
   - Features: "The `install.sh` script for each Feature should be executed
     as `root` during a container image build." Features receive
     `_REMOTE_USER` and `_CONTAINER_USER`
     ([Features spec](https://containers.dev/implementors/features/)).
   - Lifecycle commands (`onCreateCommand`, `updateContentCommand`,
     `postCreateCommand`, `postStartCommand`, `postAttachCommand`) run inside
     the container; `initializeCommand` runs on the host
     ([reference](https://containers.dev/implementors/json_reference/)). The
     spec does not say which user they run as. In the reference CLI they run
     through `remoteExec`, which is built for
     `remoteUser || containerInfo.Config.User || 'root'`. A separate
     `remoteExecAsRoot` exists for the CLI's own use
     ([cli `utils.ts`, lines 516–521](https://github.com/devcontainers/cli/blob/af189f023cac30437889432799eedf48e010c730/src/spec-node/utils.ts#L516-L521);
     [`injectHeadless.ts` `runRemoteCommand`, line 591](https://github.com/devcontainers/cli/blob/af189f023cac30437889432799eedf48e010c730/src/spec-common/injectHeadless.ts#L591)).
   - Features may declare `privileged`, `capAdd`, `securityOpt` and `init`
     for the container ([Features spec](https://containers.dev/implementors/features/)).
3. **Mid-task.** Use `sudo` where the image grants it, or rebuild. Directories
   outside `/workspaces` "are tied to the lifecycle of the container" and do
   not survive a rebuild
   ([deep dive](https://docs.github.com/en/codespaces/about-codespaces/deep-dive)).
   A full rebuild clears the cache
   ([introduction to dev containers](https://docs.github.com/en/codespaces/setting-up-your-project-for-codespaces/adding-a-dev-container-configuration/introduction-to-dev-containers)).
4. **Boundary.** In Codespaces, each codespace has its own VM: "The VM is both
   dedicated and private to you"; the dev container runs on it
   ([deep dive](https://docs.github.com/en/codespaces/about-codespaces/deep-dive)).
   A plain devcontainer has whatever boundary its container runtime gives.
   `privileged` and `capAdd` widen it
   ([reference](https://containers.dev/implementors/json_reference/)).

## Daytona

Daytona moved development to a private codebase in June 2026. The public
repository is frozen at
[v0.190.0](https://github.com/daytonaio/daytona/tree/v0.190.0), and its docs
source is archived with it. The claims below come from that tag. Whether the
hosted service still behaves this way is **unverified**.

1. **Root.** By default, no. The default sandbox image runs
   `useradd -m daytona && echo "daytona ALL=(ALL) NOPASSWD:ALL"` and
   `USER daytona`
   ([images/sandbox/Dockerfile, lines 78, 96](https://github.com/daytonaio/daytona/blob/v0.190.0/images/sandbox/Dockerfile#L78)).
   Sandbox creation takes `user`, an "Optional os user to use for the Sandbox"
   ([SDK `Daytona.ts`, lines 143, 160](https://github.com/daytonaio/daytona/blob/v0.190.0/libs/sdk-typescript/src/Daytona.ts#L143)).
2. **Setup phase.** Images, the declarative builder, and snapshots. The docs
   advise: "Run all installation steps as `root` first, then create the user
   … After switching to the non-root user, commands that write to system
   locations (such as `apt-get install` …) will fail with permission errors"
   ([declarative-builder.mdx, lines 782–786](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/docs/src/content/docs/en/declarative-builder.mdx)).
3. **Mid-task.** Use `sudo` in the default image. The docs use it themselves
   (`sandbox.process.exec("nohup sudo tailscaled …")`,
   [vpn-connections.mdx](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/docs/src/content/docs/en/vpn-connections.mdx)).
   `process.executeCommand(command, cwd?, env?, timeout?)` has no user
   argument
   ([SDK `Process.ts`, lines 93–98](https://github.com/daytonaio/daytona/blob/v0.190.0/libs/sdk-typescript/src/Process.ts#L93-L98)).
4. **Boundary.** "Daytona uses Sysbox as its container runtime … Sysbox
   enforces Linux user-namespaces on all sandboxes, ensuring that the root
   user inside a sandbox maps to a fully unprivileged user on the host"
   ([security-exhibit.mdx, lines 98–103](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/docs/src/content/docs/en/security-exhibit.mdx)).
   The runner sets `Privileged: gpuIndex == nil`, so non-GPU sandboxes run as
   privileged containers inside that runtime
   ([container_configs.go, line 205](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/runner/pkg/docker/container_configs.go#L205)).

## E2B

1. **Root.** By default, no. "The default user in the template is `user` with
   the `/home/user` (home directory) as the working directory"
   ([user and workdir](https://docs.e2b.dev/template/user-and-workdir)). The
   template finalizer creates `user` and appends
   `user ALL=(ALL:ALL) NOPASSWD: ALL` to `/etc/sudoers`
   ([infra `configure.sh`, lines 17–19, 84–87](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/packages/orchestrator/pkg/template/build/phases/finalize/configure.sh#L17-L87)).
2. **Setup phase.** A template build. `setUser()` changes the user for later
   steps, and "The last set user and workdir in the template is then persisted
   as a default to the sandbox execution"
   ([user and workdir](https://docs.e2b.dev/template/user-and-workdir)).
3. **Mid-task.** `commands.run` takes `user?: Username`, "User to run the
   command as", defaulting to the template's user
   ([js-sdk `commands/index.ts`, lines 59–64](https://github.com/e2b-dev/E2B/blob/2a6afdcb96a522c57da8598f0e564f348af7cf79/packages/js-sdk/src/sandbox/commands/index.ts#L59-L64);
   `defaultUsername = 'user'`,
   [`connectionConfig.ts`, line 655](https://github.com/e2b-dev/E2B/blob/2a6afdcb96a522c57da8598f0e564f348af7cf79/packages/js-sdk/src/connectionConfig.ts#L655)).
   The in-guest agent's (envd's) API carries a user parameter on its
   operations
   ([envd.yaml](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/packages/envd/spec/envd.yaml)).
4. **Boundary.** "Firecracker microVMs that resume from a snapshot, run
   untrusted agent code"
   ([e2b-dev/infra README](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/README.md)).

## Modal

1. **Root.** The sandbox guide does not say which user sandbox processes run
   as ([sandboxes](https://modal.com/docs/guide/sandbox)). **Unverified.**
2. **Setup phase.** An image definition, built before launch; the guide
   recommends named images so they "are never built during Sandbox launch"
   ([sandboxes](https://modal.com/docs/guide/sandbox)).
3. **Mid-task.** Exec has no user field. The exec request carries the command,
   stdio configuration, timeout, workdir, secrets, PTY, env and target
   container
   ([`task_command_router.proto`, `TaskExecStartRequest`, lines 201–232](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/modal_proto/task_command_router.proto#L201-L232)).
   The JS SDK's `SandboxExecParams` has the same fields
   ([`js/src/sandbox.ts`](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/js/src/sandbox.ts#L1149-L1166)).
   A running sandbox's filesystem can be snapshotted to an image
   (`snapshotFilesystem`, [same file](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/js/src/sandbox.ts#L1944)),
   from which a later sandbox can start.
4. **Boundary.** Sandboxes run "as gVisor containers or hardware-virtualized
   microVMs" ([sandboxes](https://modal.com/docs/guide/sandbox)). The create
   request's `runtime` is "`vm` for a virtual machine, or a container runtime
   such as `gvisor`. Leave it unset to let Modal pick"
   ([`api.proto`, lines 4375–4377](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/modal_proto/api.proto#L4375-L4377)).
   Modal's security page says "Each container runs in its own sandbox,
   isolated from the host, using primitives like gVisor or microVMs"
   ([security](https://modal.com/docs/guide/security)).

## Namespace (devboxes)

1. **Root.** It depends on the image. "By default, Linux Devboxes start from
   `builtin:default`, which runs in privileged mode." The custom-image example
   creates a `devbox` user, writes
   `devbox ALL=(ALL:ALL) NOPASSWD:ALL` to `/etc/sudoers.d/devbox`, and sets
   `USER devbox` ([custom images](https://namespace.so/docs/devbox/images.md)).
   Which user the default image runs commands as is **unverified**.
2. **Setup phase.** A custom image (Dockerfile build), and a blueprint's "Init
   script, run once when a Devbox is first created"
   ([blueprints](https://namespace.so/docs/devbox/blueprint.md)). The SDK's
   image metadata carries `user`, `privileged`, `onCreate` and `onStart`
   ([`@namespacelabs/sdk` 1.6.0, `dist/types/devbox/models.d.ts`, `ImageMetadata`](https://www.npmjs.com/package/@namespacelabs/sdk/v/1.6.0)).
   The init script's user is **unverified**.
3. **Mid-task.** Exec takes `cwd`, `env`, `stdin` and output callbacks, with no
   user field (`ExecOptions`, same file and version). Installs need `sudo` in
   the image. Each stop snapshots the disk
   ([persistence](https://namespace.so/docs/devbox/persistence.md)).
4. **Boundary.** A Devbox is "a cloud VM built for development"; "Agents
   cannot escape the Devbox"
   ([introducing Devboxes](https://namespace.so/blog/introducing-devboxes)).
   The privileged-mode switch implies a container layer inside the VM, but
   the docs do not describe it. **Unverified.**

## gVisor- and Firecracker-based sandboxes in general

- **gVisor.** "the application's direct interactions with the host System API
  are intercepted by the Sentry, which implements the System API instead";
  "Even with appropriate capabilities, a user in a gVisor sandbox will only be
  able to manipulate virtualized system resources"
  ([gVisor security](https://gvisor.dev/docs/architecture_guide/security/)).
  Root and capabilities inside the sandbox act on the Sentry's kernel, not
  the host's.
- **Firecracker.** "The first layer of isolation is provided by the Linux KVM
  and the Firecracker virtualization boundary." Guest vCPU threads "are
  considered to be running malicious code as soon as they have been started."
  The VMM process is seccomp-filtered, and the jailer "drops privileges"
  before exec'ing Firecracker
  ([Firecracker design](https://github.com/firecracker-microvm/firecracker/blob/main/docs/design.md)).
  Guest root is inside that boundary.
- Products built on either (E2B, Runtime, Tensorlake) by default give the
  agent root or passwordless `sudo`. Their isolation claims rest on the
  VM or Sentry, not on the guest uid.

## Fakeroot and user namespaces

These two mechanisms let a non-root process act as root in a limited way. They
are described here for completeness.

- **fakeroot** "runs a command in an environment wherein it appears to have
  root privileges for file manipulation". It works by `LD_PRELOAD` wrappers
  and a daemon. "Only the effects that user joost could do anyway happen for
  real", and every command "needs to be linked to the same version of the C
  library as fakeroot itself"
  ([fakeroot(1)](https://manpages.debian.org/bookworm/fakeroot/fakeroot.1.en.html)).
  It does not let a process write root-owned paths such as `/usr` or
  `/var/lib/dpkg`. Package tools use it to build packages, not to install
  them.
- **User namespaces.** "Since Linux 3.8, unprivileged processes can create
  user namespaces"; the creator "gains a full set of capabilities in that
  namespace". These capabilities apply "only on resources governed by that
  namespace", and unmapped IDs appear as the overflow ID
  ([user_namespaces(7)](https://man7.org/linux/man-pages/man7/user_namespaces.7.html)).
  Root-owned host files therefore stay unwritable. Installing packages this
  way needs a writable root filesystem in a mount namespace (an overlay or a
  copy), which is what rootless container runtimes set up.
  Availability varies by platform:
  - Docker's default seccomp profile denies namespace creation through
    `clone` and `unshare` except `CLONE_NEWUSER` / `unshare --user`
    ([Docker seccomp](https://docs.docker.com/engine/security/seccomp/)).
  - Ubuntu since 23.10 can restrict unprivileged user namespaces through
    AppArmor (`kernel.apparmor_restrict_unprivileged_userns`)
    ([Ubuntu blog](https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces)).
  - Whether each vendor's guest kernel and runtime allow them is
    **unverified**.
- **`no_new_privs`.** When it is set, "the setuid and setgid bits will no
  longer change the uid or gid", and the bit "is inherited across fork, clone,
  and execve and cannot be unset"
  ([kernel docs](https://docs.kernel.org/userspace-api/no_new_privs.html)).
  A process under `no_new_privs` cannot use `sudo`, so passwordless `sudo` in
  an image grants nothing to it.

## Drydock's vendors: per-command user in the exec API

Question: can a sandbox's main process run as a non-root user while the
vendor's own exec or process API still runs a separate command as root?

| Vendor | Per-exec user | Default user | Evidence |
|---|---|---|---|
| E2B | Yes: `user` on `commands.run` | `user` (template default), passwordless `sudo` | [js-sdk](https://github.com/e2b-dev/E2B/blob/2a6afdcb96a522c57da8598f0e564f348af7cf79/packages/js-sdk/src/sandbox/commands/index.ts#L59-L64), [docs](https://docs.e2b.dev/template/user-and-workdir) |
| Runtime | Yes: `user` on `POST /v2/sandboxes/{id}:exec`, also a sandbox-wide default `user` at create | `runtime` (uid 1000), passwordless `sudo` | [OpenAPI v2](https://api.withruntime.com/v2/openapi.json), [sandboxes](https://withruntime.com/docs/sandboxes.md) |
| Tensorlake | Yes: `user` on process start and run | `tl-user` (uid 1000), passwordless `sudo`, on `tensorlake/*` images | [OpenAPI](https://docs.tensorlake.ai/api-reference/openapi.yaml), [images](https://docs.tensorlake.ai/sandboxes/tensorlake-images.md) |
| Docker Sandboxes | Yes in the API: `user` on `ExecRequest`; the CLI's `--user` is "not supported with `--cloud`" | Non-root agent user with `sudo` | [API](https://docs.docker.com/reference/api/sandboxes/api.yaml), [`sbx exec`](https://docs.docker.com/reference/cli/sbx/exec/), [defaults](https://docs.docker.com/ai/sandboxes/security/defaults/) |
| Sailboxes | Yes: `user` on exec | Image's `USER`, else root | [exec API](https://docs.sailresearch.com/api-reference/exec/run-a-command), [SDK](https://docs.sailresearch.com/sailbox-sdk.md) |
| Freestyle | Yes, through a handle: `vm.linuxUser("root").exec(...)` | `ubuntu` on Ubuntu images, passwordless `sudo`; root when uid 1000 is absent | [guide](https://www.freestyle.sh/docs/guides/run-claude-code-in-a-sandbox) |
| Daytona | No: `executeCommand` has no user; `user` only at sandbox create | `daytona`, passwordless `sudo` | [SDK v0.190.0](https://github.com/daytonaio/daytona/blob/v0.190.0/libs/sdk-typescript/src/Process.ts#L93-L98) |
| Modal | No user field in exec | Unverified | [proto](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/modal_proto/task_command_router.proto#L201-L232) |
| Namespace | No user field in exec (SDK 1.6.0) | Image-dependent | [`@namespacelabs/sdk`](https://www.npmjs.com/package/@namespacelabs/sdk/v/1.6.0) |

Details:

- **Runtime.** The exec request's `user` is "Who it runs as: `runtime` (uid
  1000, with passwordless sudo), `root`, or any user its image holds … the
  machine's `user` when omitted". The create request's `user` is the default
  for "every command, process, terminal and code run in it". The docs say:
  "Root inside the machine controls that machine and nothing else", and "each
  machine is a Firecracker microVM"
  ([security](https://withruntime.com/docs/security.md)). Runtime's egress
  rules run in eBPF outside the machine and "bind root in the machine too"
  ([security](https://withruntime.com/docs/security.md)).
- **Tensorlake.** `SandboxProcessUser` is a "Username, UID string, or uid:gid
  string", or `{name, uid, gid}`, on both `SandboxProcessStartRequest` and
  `SandboxRunProcessRequest`
  ([OpenAPI](https://docs.tensorlake.ai/api-reference/openapi.yaml)). The
  docs show `tl sbx exec <id> --user root -- mkdir -p /opt/tools`. They also
  note that `run()` "always executes as tl-user"
  ([images](https://docs.tensorlake.ai/sandboxes/tensorlake-images.md)), and
  that upstream images run "with the upstream image's user". CPU sandboxes
  are MicroVMs; "GPU sandboxes use gVisor"
  ([introduction](https://docs.tensorlake.ai/sandboxes/introduction.md)).
- **Docker Sandboxes.** The API (`https://connect.docker.com/sandboxes`)
  `ExecRequest` has `user: "user is the user to run as."`
  ([API](https://docs.docker.com/reference/api/sandboxes/api.yaml)). The CLI
  documents `sbx exec -u root my-sandbox apt-get update`, and also "--user
  and --no-progress are not supported with --cloud"
  ([`sbx exec`](https://docs.docker.com/reference/cli/sbx/exec/)). "The agent
  runs as a non-root user with sudo privileges" inside "the sandbox VM"
  ([security defaults](https://docs.docker.com/ai/sandboxes/security/defaults/)).
- **Sailboxes.** Exec's `user` is a "Guest user in the same form as the SDK
  `user` option"
  ([exec API](https://docs.sailresearch.com/api-reference/exec/run-a-command)).
  In the SDK, "When `user` is not given, commands run as the image's `USER`
  if the image sets one, root otherwise". Pass `user="0:0"` to force root,
  because "`root` is a user name like any other, resolved through the
  Sailbox's `/etc/passwd`". "A `Sailbox` is a Linux VM"
  ([SDK](https://docs.sailresearch.com/sailbox-sdk.md)).
- **Freestyle.** "`vm.exec()` runs as the image's default user — `ubuntu` on
  the Ubuntu base image". "To run something as root outright, use
  `vm.linuxUser("root").exec(...)`" ([guide](https://www.freestyle.sh/docs/guides/run-claude-code-in-a-sandbox)).
  The isolation type is not documented beyond "a VM".
- **Daytona, Modal, Namespace.** No per-command user is documented. On
  Daytona and Namespace, a non-root main user can still reach root through
  `sudo` when the image grants it. That route goes through the guest's own
  sudoers file, not the vendor API, and it fails under `no_new_privs`.

On the vendors with a per-exec user, the in-guest agent that serves exec must
itself be able to switch to any user, so it presumably runs as root. Their
docs do not state this. **Unverified.**

## Egress: where outbound network policy is enforced

Question: for each product and vendor, where is outbound network (egress)
policy enforced, and can root, or `CAP_NET_ADMIN`, inside the guest bypass
it? Context: drydock today enforces egress with nft rules inside the guest,
which guest root can delete.

The five questions:

1. Is there an egress control, and what shape is it?
2. Where is it enforced?
3. Is it set at creation or while running, and per sandbox or per account?
4. Can guest root bypass it? This is answered only where the docs or source
   say so.
5. Does the setup phase get different network access from the agent phase?

| Product / vendor | 1. Shape | 2. Enforced at | 3. When; scope | 4. Guest root bypass | 5. Setup vs agent |
|---|---|---|---|---|---|
| Claude Code on the web | None / Limited (domain allowlist, `*.` wildcards) / Full | HTTP(S) proxy outside the VM | Per environment; changes reach running sessions in about a minute | Unverified | Same level in both phases; secrets not attached during setup |
| Codex cloud | Off, or On with a domain allowlist and optional HTTP-method limit | Proxy (`proxy:8088`); lower layers not described | Per environment; changes apply to new tasks | Unverified | Setup has internet; agent phase off by default, configurable |
| Devin | Default deny; hostname and IPv4/IPv6 CIDR allowlist | "Machine level" on Devin-managed VMs; layer not named | Per enterprise, org, automation or session; approvals add to a running session; profile edits apply at boot or wake | Unverified | Snapshot builds take a separately chosen profile, or none |
| OpenHands | Hosted: none per conversation. Self-hosted Kubernetes: NetworkPolicy plus your firewall or proxy | Cluster CNI or your network, outside the sandbox | Per install (Helm values) | Unverified | Unverified |
| Codespaces | No outbound control | n/a (inbound firewalled only) | n/a | n/a | n/a |
| gVisor (general) | None built in; `--network=none` disables networking | Netstack in the Sentry; in external-proxy mode, the external peer | n/a | Unverified | n/a |
| Firecracker (general) | None built in | Expected on the host, at the tap device | n/a | Not stated | n/a |
| Daytona | Block all, or an IPv4 CIDR allowlist; `domainAllowList` accepted but not enforced in public source | Host iptables, `DOCKER-USER` chain, matched on the sandbox's source IP | Per sandbox, at create or running (tiers 3–4); org limits on tiers 1–2 | Unverified | Builds not covered by the chain (from source; undocumented) |
| E2B | Block all; IP/CIDR allow and deny; domain allow by Host header or SNI | Host-side nftables in the slot's netns, on the tap; TCP redirected to a host proxy | Per sandbox, at create or running (`updateNetwork`) | Unverified | Template provisioning runs with no restrictions |
| Modal | `block_network`, or an Outbound Policy of CIDR and domain (SNI) routes | Not documented; a "local proxy" when TLS decryption is on | Per sandbox; `block_network` fixed for life; policy replaceable while running | Unverified | Unverified; image builds carry no network field |
| Namespace | Workspace policy: `BLOCK` / `ADVISORY` / `ALLOW_ALL` / `DISABLED` with domain rules | Not documented; credential injection resolved "outside the workload" | Per workspace, applied through blueprints or per instance; effect on running devboxes unverified | Unverified | Unverified |
| Runtime | Host, wildcard, IP and CIDR allow and deny lists, with ports | eBPF on the machine's network device, outside the machine | Per sandbox, at create or running (`PUT .../network`); open connections cut | **No**, stated | Unverified |
| Tensorlake | Block all; domain, IPv4 and CIDR allow and deny | A "firewall" plus an egress proxy for hostnames; host or guest not stated | Per sandbox, at create or running; open connections revoked | Unverified | Unverified |
| Docker Sandboxes | Default deny; host and domain allow and deny, IP/CIDR, HTTP method and path rules | Proxy on the host (forward or transparent); internal DNS resolver | Per machine or per sandbox, live; org rules override local ones | Unverified | Kit installs limited to an allowlist of sources |
| Sailboxes | Hostname, wildcard, IP and IPv4-range allowlist; blocked list; `no_network` | Not documented | Per sandbox, at create or running; saved policies per org | Unverified | Unverified |
| Freestyle | Allow-only firewall rules (VM, VPC, CIDR, `public`, port); outbound TLS through a proxy | Not documented ("Freestyle decides how") | Rules are account-level objects, required at `vms.create`; effect on running VMs unverified | Unverified | Unverified |

### Claude Code on the web

- **Shape.** "Each environment sets one network access level, which controls
  the outbound connections its sessions can make": None, Limited (an allowlist
  of domains, with `*.` wildcards) or Full. Some traffic skips the allowlist
  at every level, including GitHub "through its separate proxy" and "The
  Anthropic API… even at **None**"
  ([cloud environments](https://code.claude.com/docs/en/cloud-environments.md)).
- **Where.** "Outbound internet traffic from an Anthropic-hosted session's VM
  passes through this proxy", and network secrets are attached "after each
  request leaves the VM" (same page). The docs do not say what stops traffic
  that does not use the proxy.
- **When.** Per environment: "existing sessions follow the new setting within
  about a minute for requests that commands such as `curl` send through the
  agent proxy", and "there's no organization-level allowlist" (same page).
- **Setup.** The same level applies to the setup script ("With **None**
  network access, installs fail."). Secrets are not attached to "Setup script
  requests" (same page).
- Guest root bypass: **unverified**. Setup scripts run as root (same page).

### Codex cloud

- **Shape.** Off, or "**On**: Allows internet access, which you can restrict
  with a domain allowlist and allowed HTTP methods", for example only `GET`,
  `HEAD` and `OPTIONS`
  ([internet access](https://learn.chatgpt.com/docs/cloud/internet-access)).
- **Where.** "All outbound internet traffic passes through this proxy"
  ([legacy](https://learn.chatgpt.com/docs/environments/cloud-environment)).
  "TCP clients must connect through the environment's HTTP CONNECT proxy at
  `proxy:8088`"
  ([cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments)).
  The docs name no lower layer.
- **When.** "Agent internet access is configured on a per-environment basis"
  ([internet access](https://learn.chatgpt.com/docs/cloud/internet-access)).
  "Start a new task to use the update"
  ([cloud environments](https://learn.chatgpt.com/docs/environments/cloud-environments)).
- **Setup.** "Setup scripts still run with internet access… By default, Codex
  blocks internet access during the agent phase"
  ([internet access](https://learn.chatgpt.com/docs/cloud/internet-access)).
- Guest root bypass: **unverified**. The docs do describe a bypass by policy:
  "Where policy permits full sandbox escalation and it is approved, that
  execution can bypass the command proxy"
  ([approvals and security](https://learn.chatgpt.com/docs/agent-approvals-security)).

### Devin

- **Shape.** "A network policy is an allowlist of destinations the session's
  machine is permitted to reach"; "All other outbound connections are
  blocked". Entries are hostnames (with `*`) and IPv4 or IPv6 CIDRs
  ([security profiles](https://docs.devin.ai/product-guides/security-profiles)).
- **Where.** "Devin enforces a session's network allowlist at the machine
  level on Devin-managed VMs". The layer is not named. On Outposts, "Devin
  does not install firewall rules on your machines" (same page).
- **When.** Profiles bind at the enterprise, organization, automation or
  session level. Approving a blocked destination "adds the destination for
  that session". Profile edits "do not automatically propagate to sessions
  that are already running" (same page).
- **Setup.** "Only a profile's network policy applies to snapshot builds and
  blueprint author sessions". Without a profile, builds "run without a
  network policy" (same page).
- Guest root bypass: **unverified**.

### OpenHands

- The hosted product has no per-conversation egress control. An open RFC
  states: "There is no first-class egress allowlist attached to the
  conversation" ([issue #17874](https://github.com/OpenHands/OpenHands/issues/17874)).
  It was filed by a user, not a maintainer.
- On self-hosted Kubernetes: "Use a Kubernetes network plugin that enforces
  NetworkPolicy", together with "an outbound firewall or an enforced forward
  proxy", and "block direct internet access from the sandbox". Extra
  destinations go in `sandboxNetworkPolicy.extraEgress`
  ([sandbox network access](https://docs.openhands.dev/enterprise/k8s-install/sandbox-network-access)).
  Enforcement is outside the sandbox, in the cluster network.
- Guest root bypass and setup-phase access: **unverified**.

### GitHub Codespaces

- "At present, there is no way to restrict codespaces from accessing the
  public internet"
  ([private networks](https://docs.github.com/en/codespaces/developing-in-a-codespace/connecting-to-a-private-network)).
  "Codespaces are allowed to make outbound connections to the internet", and
  "We use firewalls to block incoming connections from the internet"
  ([security](https://docs.github.com/en/codespaces/reference/security-in-github-codespaces)).

### gVisor and Firecracker in general

- **Firecracker.** "Firecracker does not perform any network traffic
  filtering. All egress traffic from a guest is therefore considered
  untrusted, and should be filtered at the host-level." Its network devices
  "are backed by TAP devices on the host"
  ([design](https://github.com/firecracker-microvm/firecracker/blob/main/docs/design.md)).
  The network setup guide recommends `nft` on the host
  ([network-setup](https://github.com/firecracker-microvm/firecracker/blob/main/docs/network-setup.md)).
  Host rules sit outside the guest kernel. The docs do not state the guest
  root case explicitly.
- **gVisor.** Netstack runs "inside the Sentry… isolated from the host network
  stack", and `--network=none` means "external networking can be disabled".
  gVisor has no egress allowlist of its own. In the experimental external
  proxy mode, "The external peer is responsible for any egress filtering",
  but "any other non-loopback interfaces still use `AF_PACKET` sockets… and
  bypass the proxy"
  ([networking](https://gvisor.dev/docs/user_guide/networking/)).

### Daytona

These claims come from the frozen public source at v0.190.0 (see the Daytona
section above). Current hosted behaviour is **unverified**.

- **Shape.** "using the `networkAllowList` and `networkBlockAll` parameters";
  "IPv4 only: hostnames, domains, and IPv6 are not supported". Tiers 1–2 also
  reach a fixed list of essential services
  ([network-limits.mdx](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/docs/src/content/docs/en/network-limits.mdx)).
  The API also accepts `domainAllowList`
  ([create-sandbox.dto.ts](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/api/src/sandbox/dto/create-sandbox.dto.ts#L97-L103)).
  It is passed to the runner only as start metadata, and the public runner
  does not enforce it, so domain enforcement is **unverified**.
- **Where.** On the host, in iptables. The runner appends `RETURN` rules for
  allowed networks and a final `DROP` to a per-sandbox chain. It then jumps
  to that chain from `DOCKER-USER` for packets whose source is the sandbox's
  IP
  ([netrules/set.go, lines 33–46](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/runner/pkg/netrules/set.go#L33-L46)).
- **When.** "The API applies the new rules on the runner and persists them on
  the sandbox record. The sandbox keeps running". Changing the rules on a
  running sandbox is for tiers 3–4. On tiers 1–2 the limits "cannot be
  overridden at the sandbox level", and "Organization-level network
  restrictions take precedence"
  ([network-limits.mdx](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/docs/src/content/docs/en/network-limits.mdx)).
- **Root.** No source or doc addresses bypass. Two related facts: non-GPU
  sandboxes run as privileged containers
  ([container_configs.go, line 205](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/runner/pkg/docker/container_configs.go#L205)),
  and the rule matches on source IP. **Unverified.**
- **Setup.** Image builds set no network mode and make no netrules call
  ([image_build.go, lines 161–169](https://github.com/daytonaio/daytona/blob/v0.190.0/apps/runner/pkg/docker/image_build.go#L161-L169)),
  so the sandbox chain does not apply to them. The docs do not say this.

### E2B

- **Shape.** `allowInternetAccess: false` "is equivalent to setting
  `network.denyOut` to `['0.0.0.0/0']`". IP and CIDR rules can allow or deny,
  and "allow rules always take precedence". "Domain-based filtering only
  works for HTTP traffic on port 80 (via Host header inspection) and TLS
  traffic on port 443 (via SNI inspection)"
  ([internet access](https://docs.e2b.dev/sandbox/internet-access)).
- **Where.** On the host, outside the Firecracker VM. nftables in the slot's
  network namespace matches packets "from the tap interface"
  ([firewall.go, lines 185–194](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/packages/orchestrator/pkg/sandbox/network/firewall.go#L185-L194)).
  TCP on ports 80 and 443 is redirected to an orchestrator proxy
  ([tcpfirewall/proxy.go, lines 100–104](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/packages/orchestrator/pkg/tcpfirewall/proxy.go#L100-L104)).
  For the bring-your-own SOCKS5 proxy: "Tunneling happens on the host, after
  filtering", and "the code running in the sandbox cannot see the proxy or
  route around it" ([BYOP](https://docs.e2b.dev/network/byop)).
- **When.** Per sandbox. "`updateNetwork` ... replaces the current egress
  rules with the provided configuration without restarting the sandbox"
  ([internet access](https://docs.e2b.dev/sandbox/internet-access)).
- **Root.** The BYOP sentence above covers only the proxy. No statement covers
  the nftables filter. **Unverified.**
- **Setup.** "Allow sandbox internet access during provisioning (nil network
  = no restrictions)"
  ([builder.go, line 191](https://github.com/e2b-dev/infra/blob/08b89af151af03fd58f215de5f776412a35684e8/packages/orchestrator/pkg/template/build/phases/base/builder.go#L191)).

### Modal

- **Shape.** `block_network`, or an Outbound Policy: ordered routes that match
  CIDRs and domains. Domains are matched by SNI, with optional TLS decryption.
  The older CIDR and domain allowlists are "superseded by Outbound Policies"
  ([sandbox networking](https://modal.com/docs/guide/sandbox-networking)).
  The docs say a domain fronting gap exists on plain TLS routes: a "Sandbox
  can reach a domain allowed by no route by sending an allowed SNI with a
  mismatched domain"
  ([outbound policies](https://modal.com/docs/guide/outbound-policies)).
  In the API, `NetworkAccess` takes `OPEN`, `BLOCKED` or `ALLOWLIST`
  ([api.proto, lines 3796–3806](https://github.com/modal-labs/modal-client/blob/301cbcf689aea87fbd2a15edd610fccb11334044/modal_proto/api.proto#L3796-L3806)).
- **Where.** Not documented. With TLS decryption on, "Modal attaches a local
  proxy that sits on the Sandbox's outbound network path"
  ([outbound policies](https://modal.com/docs/guide/outbound-policies)).
  Whether filtering happens in gVisor's netstack or on the host is
  **unverified**.
- **When.** Per sandbox. `block_network` "is irrevocable during the Sandbox
  lifetime". "`set_outbound_policy()` replaces the existing policy in full. It
  takes effect immediately". `allow_tls_decryption` is fixed at creation
  ([outbound policies](https://modal.com/docs/guide/outbound-policies)).
- **Root and setup:** **unverified**. The image build messages in `api.proto`
  carry no network field.

### Namespace

- **Shape.** A workspace egress policy has a mode (`BLOCK`, `ADVISORY`,
  `ALLOW_ALL` or `DISABLED`) and ordered `ALLOW`, `INJECT` and `PROXY` rules
  on `match_domains`, with managed rulesets and optional TLS termination
  ([egress policy](https://namespace.so/docs/security/egress-policy)). No CIDR
  matcher is documented.
- **Where.** Not documented. For `INJECT`, "The value is resolved outside the
  workload and is never exposed to it". With deep packet inspection, "Clients
  must trust a Namespace CA certificate made available in the instance"
  ([`nsc egress policy create`](https://namespace.so/docs/reference/cli/egress-policy-create)).
- **When.** The policy belongs to the workspace. "The selected policy applies
  to every Devbox created from that blueprint"; a blueprint can also carry
  `networkPolicy: { allowedDomains: [...] }`
  ([blueprints](https://namespace.so/docs/devbox/blueprint.md)).
  `nsc egress policy update` "replaces the configuration of an existing
  tenant egress policy". Whether running devboxes pick up the change is
  **unverified**.
- **Root and setup:** **unverified**.

### Runtime

- **Shape.** "`allowOutbound`: The only places it may reach, each a host, `*.`
  and a name for every name under it, an address or a CIDR", with optional
  ports. `denyOutbound` wins over every allow. Omitting both allows every
  public host; an empty allow list allows nothing
  ([networking](https://withruntime.com/docs/networking.md)). Private and
  metadata ranges are always refused, and trial accounts are limited to
  ports 80 and 443 ([security](https://withruntime.com/docs/security.md)).
- **Where.** "The rules run in eBPF on the machine's network device, outside
  the machine" ([security](https://withruntime.com/docs/security.md)). How
  hostname rules map to addresses is not described.
- **When.** Per sandbox. The create request's `network` field applies "from
  its first start" ([sandboxes](https://withruntime.com/docs/sandboxes.md)).
  "`PUT /v2/sandboxes/{id}/network` replaces them later… within a second for
  its open ones: those the new rules refuse are cut"
  ([networking](https://withruntime.com/docs/networking.md)).
- **Root.** "nothing in the machine can go around them, root included"; "They
  bind root in the machine too"
  ([security](https://withruntime.com/docs/security.md)).
- **Setup.** An image build gets "a machine of its own, deleted once the
  build ends". The `ImageBuild` schema has no network field
  ([OpenAPI v2](https://api.withruntime.com/v2/openapi.json)). **Unverified.**

### Tensorlake

- **Shape.** With `allow_internet_access` false, "all outbound traffic except
  destinations in allow_out is blocked, including DNS requests". `allow_out`
  takes "Allowed domains, IPv4 addresses, or IPv4 CIDRs", and "Hostname rules
  are followed across DNS changes". `deny_out` "Takes precedence over
  allow_out" ([OpenAPI](https://docs.tensorlake.ai/api-reference/openapi.yaml)).
- **Where.** A firewall plus an "egress proxy that enforces hostname rules"
  ([networking](https://docs.tensorlake.ai/sandboxes/networking.md)). Whether
  either runs on the host or in the guest is **unverified**.
- **When.** Per sandbox, at creation or while running. An update "is applied
  to the live sandbox firewall as one atomic swap with no enforcement gap",
  and an update that blocks a previously allowed destination "revokes every
  connection opened under the previous policy"
  ([OpenAPI](https://docs.tensorlake.ai/api-reference/openapi.yaml)).
- **Root and setup:** **unverified**. "Builds run in a temporary builder
  sandbox"
  ([images](https://docs.tensorlake.ai/sandboxes/tensorlake-images.md)); its
  network policy is not stated.

### Docker Sandboxes

- **Shape.** "All outbound TCP traffic… is blocked unless an explicit rule
  allows the destination. Outbound UDP is disabled by default… ICMP is
  blocked" ([defaults](https://docs.docker.com/ai/sandboxes/security/defaults/)).
  Rules match hosts and domains (with wildcards), HTTP methods and paths, and
  IPs or CIDRs
  ([network rules](https://docs.docker.com/ai/governance/local/network-rules/)).
- **Where.** "All outbound TCP traffic passes through a proxy on your host that
  enforces network policy… either a forward proxy or a transparent proxy"
  ([isolation](https://docs.docker.com/ai/sandboxes/security/isolation/)).
  One gap is documented: "a denied host that shares an IP address with an
  allowed host can still be reached", because rules match the SNI or HTTP
  `Host` header
  ([network rules](https://docs.docker.com/ai/governance/local/network-rules/)).
- **When.** "Changes take effect immediately. Rules apply to all sandboxes by
  default"; `--sandbox <name>` scopes a rule to one sandbox (same page).
  "Org-level rules take precedence over local rules"
  ([defaults](https://docs.docker.com/ai/sandboxes/security/defaults/)).
- **Root.** The agent has `sudo`. "The hypervisor boundary is the isolation
  control, not in-VM privilege separation"
  ([isolation](https://docs.docker.com/ai/sandboxes/security/isolation/)).
  Whether root in the VM can get around a transparent proxy is
  **unverified**.
- **Setup.** "Kits run install commands with root privileges… `sbx` restricts
  kit installs to an allowlist of sources"
  ([security](https://docs.docker.com/ai/sandboxes/security/)).

### Sailboxes

- **Shape.** Allowlist entries are "a hostname (`api.github.com`), a
  wildcard… or an IPv4 range (`203.0.113.0/24`)", and there is a blocked
  list. `{"allowlist": []}` "stops every outbound connection but Sail's own
  API host"; `{"no_network": true}` "also stops inbound ones". Without a
  policy a Sailbox "can reach any host"
  ([egress policy](https://docs.sailresearch.com/sailboxes-egress-policy.md)).
- **Where.** Not documented. Credential rules "attach a token outside the
  Sailbox" (same page).
- **When.** A Sailbox "gets its policy when it is created and can be given a
  new one at any time" (same page). Changing it "works on a running, paused,
  or sleeping Sailbox… a connection that is already open keeps the policy it
  was opened under until it closes"
  ([llms.txt](https://docs.sailresearch.com/llms.txt)). Policies can be saved
  per organization.
- **Root and setup:** **unverified**.

### Freestyle

- **Shape.** "Only allow rules exist today", and "A VM gets nothing implicitly
  — no outbound Internet, no inbound". Rules match a VM, a VPC, a `cidr` ("An
  address range, IPv4 or IPv6") or `public`, with ports and protocol
  ([firewall](https://www.freestyle.sh/docs/vms/network/firewall)). For
  domain-level control, outbound TLS rules route "connections through a
  proxy"
  ([outbound TLS](https://www.freestyle.sh/docs/vms/network/tls-outbound)).
- **Where.** Not documented: "You describe what should be allowed; Freestyle
  decides how"
  ([firewall](https://www.freestyle.sh/docs/vms/network/firewall)).
- **When.** "`firewall` is required on `vms.create`". Rules are objects in
  the account ("Every rule in your account") and can be created and deleted
  separately (same page). Whether changes reach running VMs is
  **unverified**.
- **Root and setup:** **unverified**.

## Open or unverified points

- Codex cloud: the hosted user, and whether the agent may `apt-get` mid-task
  when internet access is on.
- Devin: the session user, whether `sudo` works in sessions, and what an
  approved blueprint change does to the running session.
- OpenHands Cloud: its sandbox user and isolation (only the local Docker
  sandbox and the agent-server image were read).
- Daytona: all source claims are from the last public tag (v0.190.0, June
  2026). The current hosted behaviour, including privileged containers under
  Sysbox, is not confirmed.
- Modal: the default user of sandbox processes.
- Namespace: the default image's user, the init script's user, and whether a
  container layer sits inside the devbox VM.
- Docker Sandboxes: the API exposes `user` on exec, but the CLI says `--user`
  is unsupported with `--cloud`. It is not confirmed whether the cloud
  service honours the API field.
- Whether unprivileged user namespaces are permitted in each vendor's guest.
- Whether each vendor's in-guest exec agent runs as root.
- Egress: whether guest root can bypass the control, for every product except
  Runtime. Claude Code, Codex and Docker Sandboxes route traffic through a
  proxy, but their docs do not say what stops a guest that sends packets
  directly.
- Egress: where Devin, Modal, Tensorlake, Namespace, Sailboxes and Freestyle
  enforce their rules, and what network access most vendors' image builds
  get.
- Daytona: whether `domainAllowList` is enforced anywhere; the public runner
  does not enforce it.
