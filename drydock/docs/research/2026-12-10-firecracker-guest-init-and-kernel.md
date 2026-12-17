# Firecracker guest: what a minimal PID 1 must do, and what the kernel must have

Research note, 2026-12-10. Reading only: nothing was built or booted.

The setting is the one already agreed for drydock's Firecracker module:

- the guest has no network device;
- egress goes through the drydock agent's capture (in-guest nft redirect, fake
  DNS, CONNECT upstream over vsock);
- the module supplies its own small static init under `/opt/drydock`, booted
  with `init=`, which starts the agent as a child, because the agent
  [must not be PID 1](../../crates/drydock-agent/README.md#runtime-and-trust);
- images are ordinary OCI crew images without systemd, flattened to ext4 with
  a copy-on-write layer per VM, plus a data drive.

Part 1 covers what that init has to do and how existing inits do it. Part 2
covers the guest kernel configuration those needs imply, checked against
Firecracker's published CI kernels.

## Sources and pinned revisions

Line links point at these revisions:

| Source | Revision |
|---|---|
| Linux kernel | tag [`v6.18`](https://github.com/torvalds/linux/tree/v6.18) (and `v6.1` for the netfilter Kconfig) |
| Firecracker | [`9b58cc99`](https://github.com/firecracker-microvm/firecracker/tree/9b58cc993068cdf84ca0b1263badfdb3a022c575) |
| Firecracker CI artifacts | `s3://spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0/`, the newest prefix on 2026-12-10 |
| tini | [`369448a1`](https://github.com/krallin/tini/tree/369448a167e8b3da4ca5bca0b3307500c3371828) |
| catatonit | [`00f6c0f2`](https://github.com/openSUSE/catatonit/tree/00f6c0f296695daecc9ef0708c72e0a39a7cac76) |
| dumb-init | [`85035d96`](https://github.com/Yelp/dumb-init/tree/85035d96dd6b8908ea0e0902a368fd8a0d350f44) |
| firecracker-containerd | [`6052d721`](https://github.com/firecracker-microvm/firecracker-containerd/tree/6052d721aea61a8cad3c347b0c07504ac95d869c) |
| Kata Containers | [`006b4553`](https://github.com/kata-containers/kata-containers/tree/006b4553f4506d4a6d500926b695b51f14e6fd47) |
| Fly.io init (public snapshot) | [`dcb3f81e`](https://github.com/superfly/init-snapshot/tree/dcb3f81ead749fcd4cd8444a98d05dc49db4250d), last commit 2024-04-11 |
| drydock agent | this repository at `4b0e6e0` |
| Man pages | [man7.org](https://man7.org/linux/man-pages/) as served on 2026-12-10 |

Shorthands below: **K** = `https://github.com/torvalds/linux/blob/v6.18`,
**FC** = `https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575`,
**CI** = `https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0`.
Each claim carries its own full link. Claims marked **(unverified)** were not
traced to a primary source.

---

## Part 1: what a minimal init has to do

### How the kernel starts it

- Firecracker uses its default command line only when `boot_args` is unset
  ([boot_source.rs L40-41](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/vmm_config/boot_source.rs#L40-L41)).
  The default is `reboot=k panic=1 nomodule 8250.nr_uarts=0 i8042.noaux
  i8042.nomux i8042.dumbkbd swiotlb=noforce`
  ([boot_source.rs L22-23](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/vmm_config/boot_source.rs#L22-L23);
  meaning of each in
  [kernel-policy.md L192-206](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L192-L206)).
  Without PCI it appends `pci=off`
  ([builder.rs L268](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/builder.rs#L268)).
  So a module that sets its own `boot_args` has to carry `reboot=k panic=1`
  itself. The default also disables the 8250 UART (`8250.nr_uarts=0`), so a
  serial console needs `console=ttyS0` and no `8250.nr_uarts=0`, as the
  getting-started guide's `KERNEL_BOOT_ARGS="console=ttyS0 reboot=k panic=1"` has
  ([getting-started.md L333](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/getting-started.md?plain=1#L333)).
- A drive marked `is_root_device` becomes `/dev/vda`, and Firecracker appends
  `root=/dev/vda` (or `root=PARTUUID=…`) and `ro` or `rw`
  ([boot_source.rs L86-97](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/vmm_config/boot_source.rs#L86-L97),
  [block.md L34-37](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/block.md?plain=1#L34-L37)).
  The other drives appear as `/dev/vdb`, `/dev/vdc`, … in configuration order.
- `init=<path>` runs that binary instead of `/sbin/init`
  ([kernel-parameters.txt L2306-2309](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/kernel-parameters.txt#L2306-L2309)).
  If that exec fails the kernel panics with `Requested init %s failed`. It does
  not fall back to `/sbin/init`
  ([init/main.c L1522-1527](https://github.com/torvalds/linux/blob/v6.18/init/main.c#L1522-L1527)).
- The kernel opens `/dev/console` as fds 0, 1 and 2 before mounting the real root
  ([init/main.c L1550-1555, L1598, L1610](https://github.com/torvalds/linux/blob/v6.18/init/main.c#L1550-L1610)).
  Init therefore starts with the console as stdio.
- Init's environment is only `HOME=/` and `TERM=linux`, with no `PATH`
  ([init/main.c L194](https://github.com/torvalds/linux/blob/v6.18/init/main.c#L194)).
  Unrecognised command-line parameters without a `.` are passed on to init:
  those with `=` go into its environment and the rest into argv. Everything
  after `--` goes to argv
  ([kernel-parameters.rst L14-18](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/kernel-parameters.rst?plain=1#L14-L18)).
- Firecracker's own guidance on init: "The final step in the Linux boot process
  executes `/sbin/init` and expects it to never exit"
  ([rootfs-and-kernel-setup.md L140-142](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/rootfs-and-kernel-setup.md?plain=1#L140-L142)).

### Signals

**Default behaviour for PID 1.** The kernel discards a signal sent to the
global init if init has no handler for it (`SIGNAL_UNKILLABLE` with `SIG_DFL`).
SIGKILL and SIGSTOP are never delivered to the global init
([kernel/signal.c L84-96](https://github.com/torvalds/linux/blob/v6.18/kernel/signal.c#L84-L96)).
The man page puts it as "The only signals that can be sent to process ID 1,
the init process, are those for which init has explicitly installed signal
handlers" ([kill(2), NOTES](https://man7.org/linux/man-pages/man2/kill.2.html)),
and [pid_namespaces(7)](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html)
says the same of a namespace's init. So a SIGTERM to PID 1 with no handler
does nothing, and a crash-type signal the kernel forces (SIGSEGV and the
like) is the exception the `force` argument covers.

**Signals the kernel itself sends PID 1:**

- *SIGINT on ctrl-alt-del, but only if init has asked for it.* The keyboard
  path ends in `fn_boot_it` → `ctrl_alt_del()`
  ([drivers/tty/vt/keyboard.c L616-619](https://github.com/torvalds/linux/blob/v6.18/drivers/tty/vt/keyboard.c#L616-L619)).
  `ctrl_alt_del()` sends `SIGINT` to `cad_pid` only when `C_A_D` is 0;
  otherwise it schedules `kernel_restart(NULL)` straight away
  ([kernel/reboot.c L818-836](https://github.com/torvalds/linux/blob/v6.18/kernel/reboot.c#L818-L836)).
  `C_A_D` starts at 1
  ([kernel/reboot.c L26](https://github.com/torvalds/linux/blob/v6.18/kernel/reboot.c#L26)),
  and `cad_pid` is set to the init task
  ([init/main.c L1574](https://github.com/torvalds/linux/blob/v6.18/init/main.c#L1574)).
  Init sets `C_A_D` to 0 with `reboot(LINUX_REBOOT_CMD_CAD_OFF)`
  ([kernel/reboot.c L774-776](https://github.com/torvalds/linux/blob/v6.18/kernel/reboot.c#L774-L776);
  [reboot(2)](https://man7.org/linux/man-pages/man2/reboot.2.html): "the CAD
  keystroke will cause a SIGINT signal to be sent to init") or by writing 0 to
  `/proc/sys/kernel/ctrl-alt-del`. With the value above 0, the
  sysctl documentation calls the result "an immediate reboot, without even syncing its dirty buffers"
  ([sysctl/kernel.rst L237-244](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/sysctl/kernel.rst?plain=1#L237-L244)).
  So unless init sends CAD_OFF, Firecracker's graceful shutdown becomes an
  unsynced reset.
- *Firecracker's `SendCtrlAltDel` is architecture-specific.* On x86_64 it
  sends the CTRL+ALT+DEL key sequence through an emulated i8042 and AT
  keyboard, which needs `CONFIG_SERIO_I8042` and `CONFIG_KEYBOARD_ATKBD`. On
  aarch64 it presses a `gpio-keys` power button (`KEY_POWER`) on a PL061 GPIO
  controller, and "a userspace consumer of the power-key event" has to act on
  it ([actions.md L34-61](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/api_requests/actions.md?plain=1#L34-L61)).
  On aarch64 the kernel sends PID 1 no signal. Init would have to read the
  input event device itself. (That the VT keyboard handler maps the AT
  keyboard's ctrl-alt-del to `fn_boot_it` with the default keymap, and needs
  `CONFIG_VT`, is **unverified** beyond the call chain above. Every published CI
  config has `CONFIG_VT=y`, as listed in Part 2.)
- *SIGCHLD* for every child and adopted orphan that exits (see reaping).
- `reboot(2)` called *inside a non-initial PID namespace* signals that
  namespace's init
  ([reboot(2)](https://man7.org/linux/man-pages/man2/reboot.2.html),
  [pid_namespaces(7)](https://man7.org/linux/man-pages/man7/pid_namespaces.7.html)).
  It does not affect the guest's PID 1.

### Orphan reaping

When a process dies, its children are reparented to another thread of its
group, otherwise to the nearest `PR_SET_CHILD_SUBREAPER` ancestor, and
otherwise to PID 1 of the namespace
([kernel/exit.c L598-635](https://github.com/torvalds/linux/blob/v6.18/kernel/exit.c#L598-L635);
[PR_SET_CHILD_SUBREAPER(2const)](https://man7.org/linux/man-pages/man2/PR_SET_CHILD_SUBREAPER.2const.html)).
Orphans the init must expect, from the agent's README:

- the `--supervise` mode "detaches a singleton supervisor alongside the
  provider's init"
  ([README L25-31](../../crates/drydock-agent/README.md#runtime-and-trust));
- "The provider's init reaps children orphaned by an agent crash"
  ([README, Processes](../../crates/drydock-agent/README.md#processes));
- services outlive agent restarts, and "after a crash the provider's init reaps
  it" ([README, Services](../../crates/drydock-agent/README.md#services)).

All the inits surveyed below loop `waitpid(-1, …, WNOHANG)` until it returns 0
or `ECHILD` on each SIGCHLD (or on a timer). That collects every exited child,
the main child and adopted orphans alike, since SIGCHLD is not queued per
child.

### Mounts

- `devtmpfs` on `/dev`. With `CONFIG_DEVTMPFS_MOUNT` the kernel mounts it on
  `dev` of the real root after mounting the root drive
  ([init/do_mounts.c L493](https://github.com/torvalds/linux/blob/v6.18/init/do_mounts.c#L493),
  [drivers/base/devtmpfs.c L355-371](https://github.com/torvalds/linux/blob/v6.18/drivers/base/devtmpfs.c#L355-L371)).
  This applies to booting from a root drive, not an initramfs. The mount
  target is the directory `dev` on the image. Whether a missing `/dev` in an
  image makes the mount fail without stopping boot is **unverified**.
- `proc` on `/proc` and `sysfs` on `/sys`. The kernel mounts neither for init.
  Kata and Fly both mount them first
  ([Kata mount.rs L56-62](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/mount.rs#L56-L62),
  [Fly main.rs L276, L287](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L276-L287)).
  The agent reads `/proc/<pid>/stat`, `/proc/self/fd`, and
  `/proc/self/task/<tid>/children`. The last needs `CONFIG_PROC_CHILDREN`, which
  the agent tolerates being absent
  ([main.rs L233-235](../../crates/drydock-agent/src/main.rs)).
- `devpts` on `/dev/pts`. Each devpts mount creates `/dev/pts/ptmx` with mode
  0000. To use it, `/dev/ptmx` is a symlink to `pts/ptmx` with devpts mounted
  `ptmxmode=0666`, or a legacy `c 5 2` node that looks up `pts` beside it
  ([devpts.rst](https://github.com/torvalds/linux/blob/v6.18/Documentation/filesystems/devpts.rst?plain=1#L11-L22)).
  Kata replaces `/dev/ptmx` with that symlink
  ([main.rs L791-792](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L791-L792)).
  The agent's processes run "with no terminal", but image workloads that
  allocate ptys need devpts.
- `tmpfs` on `/dev/shm` (mode 1777) and on `/run`. Kata and Fly both mount
  them ([Kata mount.rs L60-62](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/mount.rs#L60-L62),
  [Fly main.rs L254-266, L291-298](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L254-L298)).
  The agent's default socket directory is `/run/drydock`
  ([README L7-13](../../crates/drydock-agent/README.md#runtime-and-trust)).
  `/tmp` as tmpfs is optional: the copy-on-write root is writable anyway.
- `cgroup2` on `/sys/fs/cgroup`: `mount -t cgroup2 none $MOUNT_POINT`
  ([cgroup-v2.rst L150-152](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/cgroup-v2.rst?plain=1#L150-L152)).
  Kata uses `nosuid,nodev,noexec,relatime,nsdelegate`
  ([mount.rs L224-231](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/mount.rs#L224-L231)).
  The agent does not use cgroups (no references in `crates/drydock-agent/src`),
  but engines it runs as services, such as `dockerd`, do.
- The data drive (`/dev/vdb` or later, by configuration order) on its mount
  point.
- Overlay: firecracker-containerd's `overlay-init` mounts an overlay with the
  read-only root as lower and a tmpfs or ext4 drive as upper, then
  `pivot_root`s into it
  ([overlay-init L19-47](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/tools/image-builder/files_debootstrap/sbin/overlay-init#L19-L47)).
  If drydock's per-VM copy-on-write layer is made in the guest, the init does
  this step. If it is made on the host, as a per-VM copy of the ext4 image,
  the guest does not.

### Hostname, loopback and a route with no network device

- Hostname: the kernel's default is `CONFIG_DEFAULT_HOSTNAME`, `"(none)"` in
  the CI kernel
  ([CI x86_64 6.18.65 config L60](https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0/x86_64/vmlinux-6.18.65.config)).
  Init sets it with `sethostname(2)`. Kata reads `/etc/hostname`
  ([main.rs L802-808](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L802-L808))
  and Fly takes it from its run config
  ([main.rs L584](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L584)).
- Loopback: both Kata (`handle_localhost`,
  [netlink.rs L228-229](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/netlink.rs#L228-L229),
  called in init mode at
  [main.rs L390-392](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L390-L392))
  and Fly ([main.rs L632](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L632))
  bring `lo` up themselves. The agent requires "loopback up"
  ([README, Egress and guest requirements](../../crates/drydock-agent/README.md#egress-and-guest-requirements)).
  That the kernel leaves `lo` down is **unverified** in kernel source. It is
  inferred from both inits doing it.
- Route for capture. `tcp_v4_connect` looks up a route before any packet
  exists and returns `-ENETUNREACH` if there is none
  ([net/ipv4/tcp_ipv4.c L256-264](https://github.com/torvalds/linux/blob/v6.18/net/ipv4/tcp_ipv4.c#L256-L264)).
  So a connect to a non-loopback address fails before the nft `output` hook
  sees it unless some route covers the destination. Once a packet reaches the
  hook, `redirect` rewrites a locally generated packet's destination to
  `127.0.0.1` or `::1`
  ([net/netfilter/nf_nat_redirect.c L58-60, L109-110](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/nf_nat_redirect.c#L58-L110)),
  so the dummy device never carries traffic. The README leaves this route to
  the provider: "Routes sufficient for an initial TCP SYN/DNS packet to reach
  the output hook … The provider owns any dummy default route"
  ([README](../../crates/drydock-agent/README.md#egress-and-guest-requirements)).
  The dummy driver discards everything sent to it
  ([drivers/net/dummy.c L62-65](https://github.com/torvalds/linux/blob/v6.18/drivers/net/dummy.c#L62-L65);
  Kconfig "bit-bucket device", [drivers/net/Kconfig L60-66](https://github.com/torvalds/linux/blob/v6.18/drivers/net/Kconfig#L60-L66)).
  The agent needs IPv4 and IPv6 capture, so both a default IPv4 and a default
  IPv6 route are implied. **Unverified:** the IPv6 connect path's equivalent
  lookup, and whether the dummy device needs an address for source-address
  selection to succeed. A default route on `lo` instead of a dummy device was
  not examined.
- DNS: the agent needs "a resolver entry in `/etc/resolv.conf`"; any port-53
  query is redirected whatever its address
  ([README](../../crates/drydock-agent/README.md#egress-and-guest-requirements)).
  A loopback nameserver needs no default route. The fake-address connections
  that follow do.

### Entropy

- The kernel's CRNG waits to be seeded. `getrandom(2)` "blocks if the entropy
  pool has not yet been initialized" unless `GRND_NONBLOCK` is set
  ([getrandom(2)](https://man7.org/linux/man-pages/man2/getrandom.2.html)).
  While it waits, the kernel generates jitter entropy itself
  (`try_to_generate_entropy`,
  [drivers/char/random.c L137-149](https://github.com/torvalds/linux/blob/v6.18/drivers/char/random.c#L137-L149)).
- CPU and bootloader seeds are trusted by default in current kernels
  (`trust_cpu` and `trust_bootloader` default to true, overridable with
  `random.trust_cpu=`,
  [random.c L823-834](https://github.com/torvalds/linux/blob/v6.18/drivers/char/random.c#L823-L834)).
  The 6.1 CI config still carries `CONFIG_RANDOM_TRUST_CPU=y`. The 6.18 config
  has no such option, consistent with the runtime default above.
- virtio-rng: Firecracker can attach one entropy device. The guest kernel
  credits its bytes and exposes `/dev/hwrng`. It needs `CONFIG_HW_RANDOM_VIRTIO`
  ([entropy.md L13-20, L64-69](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/entropy.md?plain=1#L13-L69)).
  When it is attached, init has nothing to do. Kata also exposes an RPC that
  writes host bytes to `/dev/random` and reseeds with `RNDRESEEDCRNG`
  ([random.rs L14-53](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/random.rs#L14-L53)).
- After a snapshot restore, VMGenID makes Linux ≥ 5.18 (with ACPI) reseed the
  kernel CRNG. State held in user space is still "replicated across multiple
  microVMs resumed from the same snapshot"
  ([snapshot-support.md L678-693](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/snapshotting/snapshot-support.md?plain=1#L678-L693)).
  For the agent, `Hello.boot_id` is drawn once per agent process
  ([server.rs L130-143](../../crates/drydock-agent/src/server.rs)), so two
  clones restored from one snapshot would report the same boot ID until the
  agent restarts.
- Uses of randomness by the agent: the boot ID (it falls back to time and PID
  if `getrandom` fails) and TLS for its own fetches (rustls with ring).

### The clock

- x86_64: `CONFIG_KVM_GUEST` enables kvm-clock
  ([kernel-policy.md L94-98](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L94-L98)).
  The guest reads wall-clock time from the host through `MSR_KVM_WALL_CLOCK_NEW`
  ([msr.rst L20-28](https://github.com/torvalds/linux/blob/v6.18/Documentation/virt/kvm/x86/msr.rst?plain=1#L20-L28)),
  so the x86 CI kernels have no RTC class (`# CONFIG_RTC_CLASS is not set` in
  the repo's 6.1 config). aarch64 keeps time through the PL031 RTC
  (`CONFIG_RTC_DRV_PL031`,
  [kernel-policy.md L89-91](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L89-L91)).
  At boot, init has nothing to set.
- After a snapshot restore the guest wall clock continues from the moment of
  the snapshot, and "the wall-clock should be updated to the current time, on
  the guest-side"
  ([snapshot-support.md L535-547](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/snapshotting/snapshot-support.md?plain=1#L535-L547)).
  On x86_64 with kvm-clock, `LoadSnapshot` can take `clock_realtime: true`
  to advance it. This needs host Linux ≥ 5.16 and a TSC-based host
  clocksource, and the clock jumps.
- Ongoing sync without a network: the FAQ's route is KVM PTP (`/dev/ptp0`,
  `CONFIG_PTP_1588_CLOCK_KVM`) as a chrony refclock. On x86_64 `/dev/ptp0`
  appears only when the host clocksource is TSC-based. If it is not, the
  driver registers nothing and prints nothing
  ([FAQ.md L151-192](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/FAQ.md?plain=1#L151-L192)).
  The VMClock device exposes a `vm_generation_counter` that changes on
  restore and can be `poll()`ed. Its upstream support landed in Linux 7.0,
  backported to the Amazon Linux microVM kernels
  ([snapshot-support.md L694-735](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/snapshotting/snapshot-support.md?plain=1#L694-L735)).
- Kata sets guest time from the host over its agent RPC with
  `settimeofday` ([rpc.rs L2306-2313](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/rpc.rs#L2306-L2313)).
  The drydock agent has no time-setting endpoint (no `settimeofday` or
  `clock_settime` in `crates/drydock-agent/src`).
- The vsock device is reset on snapshot. On resume, existing vsock connections
  are closed and listening sockets stay
  ([snapshot-support.md L739-752](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/snapshotting/snapshot-support.md?plain=1#L739-L752)).

### Console and serial logging

- x86_64 needs `CONFIG_SERIAL_8250_CONSOLE` and `CONFIG_PRINTK`, aarch64
  `CONFIG_SERIAL_OF_PLATFORM`
  ([kernel-policy.md L61, L92](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L61-L92)).
  The kernel command line needs `console=ttyS0`, without the default
  `8250.nr_uarts=0` (see above).
- Host side: the serial device's `serial_out_path` names "a file or named pipe
  on the host to which serial output should be written", with an optional rate
  limiter whose excess is "silently dropped"
  ([swagger firecracker.yaml L2293-2308](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/firecracker/swagger/firecracker.yaml#L2293-L2308)).
- Init's stdio is `/dev/console` (see above). Fly copies its child's
  stdout/stderr to its own stdout and reads `/dev/kmsg`
  ([main.rs L728-736, L802](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L728-L802)).
  Kata, in init mode, calls `setsid()` and makes the console its controlling
  terminal with `TIOCSCTTY`
  ([main.rs L794-798](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L794-L798)).
  An agent started with the console as stdio writes its logs to the serial
  port.

### rlimits

- PID 1 starts with the kernel's `INIT_RLIMITS`, including `RLIMIT_NOFILE` =
  1024 soft and 4096 hard
  ([include/asm-generic/resource.h L20](https://github.com/torvalds/linux/blob/v6.18/include/asm-generic/resource.h#L20),
  [include/uapi/linux/fs.h L37-38](https://github.com/torvalds/linux/blob/v6.18/include/uapi/linux/fs.h#L37-L38)).
  Children inherit them ([setrlimit(2)](https://man7.org/linux/man-pages/man2/setrlimit.2.html)).
  Fly raises `NOFILE` to 10240 before starting its child
  ([main.rs L429](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L429)).
  The agent holds up to 128 egress streams, each a pair of descriptors, plus
  listeners, pidfds, pipes for every process, and control connections
  ([README](../../crates/drydock-agent/README.md#egress-and-guest-requirements)).
  How close that comes to 1024 was not measured.

### Clean poweroff or reboot, and what Firecracker does

- `reboot(2)` does not sync: "If not preceded by a sync(2), data will be lost"
  ([reboot(2)](https://man7.org/linux/man-pages/man2/reboot.2.html);
  "reboot doesn't sync: do that yourself",
  [kernel/reboot.c L724-728](https://github.com/torvalds/linux/blob/v6.18/kernel/reboot.c#L724-L728)).
  The caller needs `CAP_SYS_BOOT`.
- `LINUX_REBOOT_CMD_POWER_OFF` falls back to HALT when the kernel has no
  power-off method
  ([kernel/reboot.c L759-762](https://github.com/torvalds/linux/blob/v6.18/kernel/reboot.c#L759-L762)).
- Firecracker supports no guest reboot. It exits when the guest resets or
  shuts down
  ([FAQ.md L199-222](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/FAQ.md?plain=1#L199-L222),
  [actions.md L36-38](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/api_requests/actions.md?plain=1#L36-L38)):
  - **x86_64, reboot** (`RB_AUTOBOOT`) with `reboot=k`: Linux resets through
    the i8042 by writing `0xfe` to port `0x64`
    ([arch/x86/kernel/reboot.c L661-667](https://github.com/torvalds/linux/blob/v6.18/arch/x86/kernel/reboot.c#L661-L667)).
    Firecracker's i8042 turns that write into its exit event
    ([i8042.rs L258-265](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/devices/legacy/i8042.rs#L258-L265)),
    and the process exits with status `Ok`
    ([lib.rs L955-978](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/lib.rs#L955-L978)).
  - **x86_64, poweroff**: "the Firecracker process will remain alive", because
    there is no ACPI power management
    ([FAQ.md L208-213](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/FAQ.md?plain=1#L208-L213)).
    Firecracker's FADT sets `HW_REDUCED_ACPI` and the power and sleep button
    flags ([acpi/mod.rs L111](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/acpi/mod.rs#L111)).
    That the FADT's sleep registers are left empty is **unverified**.
  - **aarch64**: both poweroff and reboot go through PSCI. KVM reports
    `KVM_SYSTEM_EVENT_SHUTDOWN` or `RESET`, and the vCPU stops
    ([vcpu.rs L482-489](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/vstate/vcpu.rs#L482-L489);
    [FAQ.md L203-206](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/FAQ.md?plain=1#L203-L206)).
- The getting-started guide: "Issuing a `reboot` command inside the guest will
  gracefully shutdown Firecracker"
  ([getting-started.md L399-400](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/getting-started.md?plain=1#L399-L400)).
- In practice: Kata, in init mode, runs `sync()` then
  `reboot(RB_POWER_OFF)` when its main loop returns
  ([main.rs L357-363](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L357-L363)).
  Fly unmounts its volumes (lazily if needed, then `sync`) and calls
  `reboot(RB_AUTOBOOT)`
  ([main.rs L838-881](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L838-L881)).
  firecracker-containerd's agent unit has `SuccessAction=reboot`
  ([firecracker-agent.service](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/tools/image-builder/files_debootstrap/etc/systemd/system/firecracker-agent.service)).

### Getting per-VM configuration into the guest

- **Kernel command line.** Firecracker caps it at 2048 bytes on both
  architectures
  ([x86_64 layout.rs L19](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/arch/x86_64/layout.rs#L19),
  [aarch64 layout.rs L69](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/src/vmm/src/arch/aarch64/layout.rs#L69)).
  That length includes the parameters Firecracker appends. Parameters reach
  init as argv and environment (see above) and stay readable in
  `/proc/cmdline` by any guest process. Kata reads `agent.*` keys from
  `/proc/cmdline`
  ([config.rs L19-27](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/config.rs#L19-L27)),
  which is why it mounts proc first
  ([main.rs L213-218](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L213-L218)).
- **MMDS needs a network device.** "MMDS is tightly coupled with a network
  interface … a network interface has to be configured to allow MMDS requests"
  ([mmds-user-guide.md L8-13](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/mmds/mmds-user-guide.md?plain=1#L8-L13)).
  With no network device, MMDS is not available.
- **Config drive.** Fly reads `/fly/run.json` from a separate init drive (or
  initrd) before switching to the image's root
  ([README](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/README.md),
  [main.rs L183-184](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L183-L184)).
  firecracker-containerd passes per-VM settings like `overlay_root` as
  environment from the command line
  ([overlay-init L29-56](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/tools/image-builder/files_debootstrap/sbin/overlay-init#L29-L56)).
- **vsock after boot.** Once the agent listens on vsock, the host connects in:
  it sends `CONNECT <port>\n` to the vsock device's Unix socket and Firecracker
  forwards the connection to the guest listener
  ([vsock.md L78-88](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/vsock.md?plain=1#L78-L88)).
  The agent binds `VMADDR_CID_ANY` on `--vsock-port`
  ([main.rs L126](../../crates/drydock-agent/src/main.rs)). The agent's
  `Configuration` already carries egress, CA and environment. That leaves
  only what init needs before the agent exists for the first three
  channels: the vsock port, hostname, data-drive mount and similar.

### What happens when PID 1 exits

- When the last thread of the global init exits, the kernel panics with
  `Attempted to kill init! exitcode=…`
  ([kernel/exit.c L919-926](https://github.com/torvalds/linux/blob/v6.18/kernel/exit.c#L919-L926)).
- With `panic=1` the kernel reboots after one second
  ([kernel-parameters.txt L4615-4619](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/kernel-parameters.txt#L4615-L4619);
  [kernel/panic.c L562, L581](https://github.com/torvalds/linux/blob/v6.18/kernel/panic.c#L562-L581)).
  With `reboot=k` on x86_64 that reset is the i8042 path, so Firecracker exits.
  Nothing is synced and children are not signalled first.
- The CI configs enable `CONFIG_PVPANIC` / `CONFIG_PVPANIC_MMIO` "for the
  pvpanic MMIO device"
  ([ci.config](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/guest_configs/ci.config)).
  What Firecracker does with a pvpanic event was not traced (**unverified**).
- `panic=0` would leave the guest hung, with Firecracker running
  ([kernel-parameters.txt L4615-4619](https://github.com/torvalds/linux/blob/v6.18/Documentation/admin-guide/kernel-parameters.txt#L4615-L4619)).

### How existing minimal inits do it

| | Signals | Reaping | Mounts, network, hostname | Shutdown |
|---|---|---|---|---|
| **tini** | Blocks all signals except synchronous faults and TTIN/TTOU, waits in `sigtimedwait`, forwards each to the child (or its group) ([tini.c L463-543](https://github.com/krallin/tini/blob/369448a167e8b3da4ca5bca0b3307500c3371828/src/tini.c#L463-L543)) | `waitpid(-1, WNOHANG)` loop; exits with the main child's status, 128+signal if killed ([L548-608](https://github.com/krallin/tini/blob/369448a167e8b3da4ca5bca0b3307500c3371828/src/tini.c#L548-L608)); sets `PR_SET_CHILD_SUBREAPER` with `-s` when not PID 1 ([L425](https://github.com/krallin/tini/blob/369448a167e8b3da4ca5bca0b3307500c3371828/src/tini.c#L425), [L441-447](https://github.com/krallin/tini/blob/369448a167e8b3da4ca5bca0b3307500c3371828/src/tini.c#L441-L447)) | none | exits; no `reboot(2)`, no CAD_OFF |
| **catatonit** | Blocks all but the kernel-generated fault signals ([L154](https://github.com/openSUSE/catatonit/blob/00f6c0f296695daecc9ef0708c72e0a39a7cac76/catatonit.c#L154)), reads a `signalfd` ([L433-452](https://github.com/openSUSE/catatonit/blob/00f6c0f296695daecc9ef0708c72e0a39a7cac76/catatonit.c#L433-L452)), forwards ([L580-595](https://github.com/openSUSE/catatonit/blob/00f6c0f296695daecc9ef0708c72e0a39a7cac76/catatonit.c#L580-L595)) | `waitpid(-1, WNOHANG)` ([L375-412](https://github.com/openSUSE/catatonit/blob/00f6c0f296695daecc9ef0708c72e0a39a7cac76/catatonit.c#L375-L412)); subreaper when not PID 1 ([L500-503](https://github.com/openSUSE/catatonit/blob/00f6c0f296695daecc9ef0708c72e0a39a7cac76/catatonit.c#L500-L503)) | none | exits |
| **dumb-init** | `sigwait` on all signals, optional rewrite table, forwards to the child's process group in setsid mode ([dumb-init.c L49-67, L256, L336](https://github.com/Yelp/dumb-init/blob/85035d96dd6b8908ea0e0902a368fd8a0d350f44/dumb-init.c#L49-L336)) | `waitpid(-1, WNOHANG)`; on main child exit sends SIGTERM to the rest and exits ([L102-115](https://github.com/Yelp/dumb-init/blob/85035d96dd6b8908ea0e0902a368fd8a0d350f44/dumb-init.c#L102-L115)) | `setsid` + `TIOCSCTTY` for the child ([L301-312](https://github.com/Yelp/dumb-init/blob/85035d96dd6b8908ea0e0902a368fd8a0d350f44/dumb-init.c#L301-L312)) | exits |
| **Firecracker CI rootfs** | n/a: `init.c` writes a boot-complete marker to an MMIO address and `execve`s `/sbin/init` (systemd) ([init.c L24-43](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/rootfs/overlay/usr/local/bin/init.c#L24-L43)) | systemd | network from `fcnet-setup.sh` by MAC ([getting-started.md L125-130](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/getting-started.md?plain=1#L125-L130)) | systemd; `reboot` in the guest ends Firecracker |
| **firecracker-containerd** | Shell `overlay-init` sets up the overlay and execs `/usr/sbin/init` (systemd) ([overlay-init L58-66](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/tools/image-builder/files_debootstrap/sbin/overlay-init#L58-L66)); the agent is a systemd service and handles SIGINT/SIGTERM/SIGCHLD ([agent/main.go L77-78](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/agent/main.go#L77-L78)) | agent is a subreaper and reaps on SIGCHLD ([main.go L83-86, L152-156](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/agent/main.go#L83-L156)) | overlay; ttrpc over vsock ([main.go L120-125](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/agent/main.go#L120-L125)); kernel args `reboot=k panic=1 pci=off nomodules … init=/sbin/overlay-init` ([firecracker-runtime.json L4](https://github.com/firecracker-microvm/firecracker-containerd/blob/6052d721aea61a8cad3c347b0c07504ac95d869c/examples/etc/containerd/firecracker-runtime.json#L4)) | `SuccessAction=reboot` on the agent unit |
| **Kata agent as init** | Detects init mode by PID 1 ([main.rs L357](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L357)); signal task handles SIGCHLD ([signal.rs L41-62](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/signal.rs#L41-L62)) | `waitpid(-1, WNOHANG \| __WALL)`; subreaper ([signal.rs L116-117](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/signal.rs#L116-L117)) | proc, sysfs, devtmpfs, `/dev/shm`, devpts, `/run` ([mount.rs L56-62](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/mount.rs#L56-L62)); cgroup2 ([L224-231](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/mount.rs#L224-L231)); `/dev/ptmx` symlink, `setsid`, `TIOCSCTTY`, `PATH`, hostname ([main.rs L782-811](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L782-L811)); `lo` up; RNG reseed and time set over RPC | `sync()` then `reboot(RB_POWER_OFF)` ([main.rs L360-363](https://github.com/kata-containers/kata-containers/blob/006b4553f4506d4a6d500926b695b51f14e6fd47/src/agent/src/main.rs#L360-L363)) |
| **Fly.io init** (2024 snapshot) | Signals arrive over its own vsock API (port 10000) and are forwarded to the child ([main.rs L521-526, L738-764](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L521-L764)); no CAD_OFF call found | polls `waitpid(None, WNOHANG)` once a second ([L767-771, L883-910](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L767-L910)) | devtmpfs, mount `/dev/vdb` ext4, move `/dev`, `MS_MOVE` + `chroot` as switch_root ([L187-231](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L187-L231)); devpts, `/dev/shm`, proc, sys, `/run`, cgroup v1+v2 ([L234-424](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L234-L424)); `NOFILE` 10240; hostname, `/etc/hosts`, `/etc/resolv.conf`, `lo`, eth0 and routes by netlink ([L584-692](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L584-L692)) | unmount, `sync`, `reboot(RB_AUTOBOOT)` ([L838-881](https://github.com/superfly/init-snapshot/blob/dcb3f81ead749fcd4cd8444a98d05dc49db4250d/src/bin/init/main.rs#L838-L881)) |

Notes on the table:

- tini, catatonit and dumb-init are container inits. They exit when the
  main child exits. As a VM's PID 1 that exit is the kernel panic described
  above.
- None of the surveyed inits calls `reboot(LINUX_REBOOT_CMD_CAD_OFF)` (a
  search of each tree for `CAD_OFF`, `RB_DISABLE_CAD` and `ctrl-alt-del` found
  nothing). systemd handles it in the Firecracker CI and firecracker-containerd
  images. In the Kata and Fly guests, `SendCtrlAltDel` would therefore take the
  kernel's immediate-restart path (inferred from the kernel code above; not
  tested).
- The Linux kernel's own init documentation is the source for the "how the
  kernel starts it" section: `init=`, the fallback list `/sbin/init`,
  `/etc/init`, `/bin/init`, `/bin/sh`
  ([init/main.c L1539-1546](https://github.com/torvalds/linux/blob/v6.18/init/main.c#L1539-L1546)),
  and argument passing.

---

## Part 2: the guest kernel configuration the agent implies

### What the agent uses

From the README's
[guest requirements](../../crates/drydock-agent/README.md#egress-and-guest-requirements)
and the code:

- **vsock listener:** `VsockListener::bind(VMADDR_CID_ANY, port)`
  ([main.rs L126](../../crates/drydock-agent/src/main.rs)).
- **The capture ruleset**, built in `egress::rules`
  ([egress.rs L581-610](../../crates/drydock-agent/src/egress.rs)) and loaded
  in one transaction with `nft -f -`:

  ```text
  add table inet drydock_egress
  flush table inet drydock_egress
  add chain inet drydock_egress output { type nat hook output priority -100; policy accept; }
  add rule inet drydock_egress output meta mark 0x647279 return
  add rule inet drydock_egress output ip daddr 127.0.0.1 tcp dport 15002 return
  add rule inet drydock_egress output {ip|ip6} daddr <forward> tcp dport <port> return   # per loopback forward
  add rule inet drydock_egress output udp dport 53 redirect to :1053
  add rule inet drydock_egress output tcp dport 53 redirect to :1053
  add rule inet drydock_egress output ip daddr 127.0.0.0/8 return
  add rule inet drydock_egress output ip6 daddr ::1 return
  add rule inet drydock_egress output meta l4proto tcp redirect to :15001
  ```

  The kernel features this needs:
  - an `inet` family table: `CONFIG_NF_TABLES_INET`, a bool that requires
    `IPV6` and selects `NF_TABLES_IPV4` and `NF_TABLES_IPV6`
    ([net/netfilter/Kconfig L483-489](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/Kconfig#L483-L489));
  - a `nat` chain type for `inet`: `nft_chain_nat.c`, built by `CONFIG_NFT_NAT`
    ([Makefile L135](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/Makefile#L135)).
    It registers the inet chain only under `CONFIG_NF_TABLES_INET` and the ip6
    one only under `CONFIG_NF_TABLES_IPV6`
    ([nft_chain_nat.c L56-148](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/nft_chain_nat.c#L56-L148));
  - the `redir` expression, including its `NFPROTO_INET` variant: `nft_redir.c`
    ([L209-215](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/nft_redir.c#L209-L215)),
    built by `CONFIG_NFT_REDIR`
    ([Makefile L124](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/Makefile#L124);
    Kconfig: "adds the "redirect" expression",
    [L552-559](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/Kconfig#L552-L559)).
    That nft's `redirect to :port` statement compiles to this `redir`
    expression is **unverified** in nftables' source; the Kconfig text says so;
  - `meta mark`, `meta l4proto`, `ip`/`ip6 daddr`, `tcp`/`udp dport`: `nft_meta`,
    `nft_payload` and `nft_cmp` are built into `nf_tables` itself
    ([Makefile L87-90](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/Makefile#L87-L90));
  - conntrack and NAT core: `CONFIG_NF_CONNTRACK`, `CONFIG_NF_NAT`,
    `CONFIG_NF_NAT_REDIRECT` (selected by `NFT_REDIR`);
  - **original destination** through `SO_ORIGINAL_DST` (IPv4) and
    `IP6T_SO_ORIGINAL_DST` (IPv6). Both are registered in
    `nf_conntrack_proto.c`, the IPv6 one under `CONFIG_IPV6`
    ([L313-314, L319, L369-370](https://github.com/torvalds/linux/blob/v6.18/net/netfilter/nf_conntrack_proto.c#L313-L370)).
- **IPv6 sockets:** the capture listener binds `[::]` dual-stack and falls
  back to IPv4 only when IPv6 sockets are refused
  ([egress.rs L542-562](../../crates/drydock-agent/src/egress.rs)).
  The README lists IPv6 sockets as required.
- **`SO_MARK`** on its own outward sockets
  ([lib.rs L167](../../crates/drydock-agent/src/lib.rs)), and the
  capability drops: CAP_NET_ADMIN is removed from the bounding set of every
  child, which needs CAP_SETPCAP
  ([caller.rs L140-174](../../crates/drydock-agent/src/caller.rs)).
  These are core networking and capability features with no separate Kconfig
  option checked here.
- **pidfds** (`pidfd_open`, Linux ≥ 5.3, with a thread-per-process fallback)
  ([process.rs L471](../../crates/drydock-agent/src/process.rs)) and
  **`/proc/<tid>/children`** (`CONFIG_PROC_CHILDREN`, optional).
- **No cgroups, no namespaces:** a search of `crates/drydock-agent/src` finds
  no use of cgroups, `unshare`, `clone` flags or user namespaces. Those enter
  only through workloads the agent starts (dockerd, rootless tools).

### Requirements beyond the agent

- Firecracker's own list of guest configuration items: serial console,
  virtio-mmio, `VIRTIO_BLK`, `VIRTIO_VSOCKETS`, `HW_RANDOM_VIRTIO`, and per
  arch the clock and the clean-shutdown keyboard or GPIO drivers
  ([kernel-policy.md L57-99](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L57-L99);
  vsock: [vsock.md L30](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/vsock.md?plain=1#L30)).
- Root and data drives: `VIRTIO_BLK`, `EXT4_FS`.
- A guest-side copy-on-write layer: `OVERLAY_FS`.
- Init's mounts: `DEVTMPFS` (+ `DEVTMPFS_MOUNT`), `TMPFS`, `UNIX98_PTYS`
  (devpts), `PROC_FS`, `SYSFS`, `CGROUPS`.
- Route without a network device: `DUMMY`, if a dummy device is how the route
  is provided.
- Workloads (dockerd, rootless builds): `CGROUPS` and controllers, `NAMESPACES`,
  `USER_NS`, `OVERLAY_FS`. The agent itself does not need user namespaces.
- RNG: `HW_RANDOM_VIRTIO` when an entropy device is attached, and `VMGENID`
  for reseeding after a snapshot.

### What Firecracker's published CI kernels have

The quickstart picks its kernel from the newest `firecracker-ci/<date>-<sha>/`
prefix in `s3://spec.ccfc.min`
([getting-started.md L134-148](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/getting-started.md?plain=1#L134-L148)).
On 2026-12-10 that prefix is `20261209-90f750c9a2cf-0`. It holds
`vmlinux-5.10.271`, `vmlinux-6.1.188` and `vmlinux-6.18.65` per arch, each
with its `.config` beside it. The quickstart's `sort -V | tail -1` selects
6.18.65. `rebuild.sh` builds them from the repo's
`resources/guest_configs/microvm-kernel-ci-<arch>-<ver>.config` plus
`ci.config`, run through `make olddefconfig`, and copies the result next to
the image
([rebuild.sh L172-184](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/rebuild.sh#L172-L184)).
Firecracker builds these configs only for the Amazon Linux microVM kernels and
does not support them for upstream kernels
([kernel-policy.md L40-55](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/docs/kernel-policy.md?plain=1#L40-L55);
[DISCLAIMER.md](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/guest_configs/DISCLAIMER.md)).

Line numbers are in the published `.config` files:
[x86_64 6.18.65](https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0/x86_64/vmlinux-6.18.65.config),
[x86_64 6.1.188](https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0/x86_64/vmlinux-6.1.188.config),
[aarch64 6.18.65](https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261209-90f750c9a2cf-0/aarch64/vmlinux-6.18.65.config).

| Option | Needed for | x86_64 6.18.65 | x86_64 6.1.188 | aarch64 6.18.65 |
|---|---|---|---|---|
| `NF_TABLES` | capture | L1314 `=y` | L1132 `=y` | L1304 `=y` |
| **`NF_TABLES_INET`** | `inet` table | **L1315 not set** | **L1133 not set** | **L1305 not set** |
| `NF_TABLES_IPV4` | ip nat chain | L1435 `=y` | L1250 `=y` | L1425 `=y` |
| **`NF_TABLES_IPV6`** | ip6 nat chain (selected by INET) | **L1470 not set** | **L1284 not set** | **L1460 not set** |
| `NFT_NAT` | nat chain type | L1325 `=y` | L1142 `=y` | L1315 `=y` |
| **`NFT_REDIR`** | `redirect` | **L1324 not set** | **L1141 not set** | **L1314 not set** |
| `NFT_CT` | (not used by the ruleset) | L1318 `=y` | L1136 `=y` | L1308 `=y` |
| `NF_CONNTRACK` | NAT, original dst | L1286 `=y` | L1103 `=y` | L1276 `=y` |
| `NF_NAT` | NAT | L1310 `=y` | L1128 `=y` | L1300 `=y` |
| `IPV6` | IPv6 sockets, IPv6 orig dst | L1240 `=y` | L1058 `=y` | L1231 `=y` |
| **`DUMMY`** | dummy route device | **L2045 not set** | **L1840 not set** | **L2070 not set** |
| `VSOCKETS` | vsock | L1604 `=y` | L1420 `=y` | L1594 `=y` |
| `VIRTIO_VSOCKETS` | vsock | L1607 `=y` | L1423 `=y` | L1597 `=y` |
| `VIRTIO_BLK` | drives | L1883 `=y` | L1671 `=y` | L1910 `=y` |
| `EXT4_FS` | root, data | L2993 `=y` | L2800 `=y` | L3033 `=y` |
| `OVERLAY_FS` | guest CoW, dockerd | L3041 `=y` | L2848 `=y` | L3081 `=y` |
| `CGROUPS` | cgroup2 | L205 `=y` | L190 `=y` | L182 `=y` |
| `MEMCG` | cgroup2 memory | L208 `=y` | L193 `=y` | L185 `=y` |
| `USER_NS` | workloads | L239 `=y` | L218 `=y` | L216 `=y` |
| `HW_RANDOM_VIRTIO` | virtio-rng | L2253 `=y` | L2043 `=y` | L2261 `=y` |
| `RANDOM_TRUST_CPU` | early seeding | (option gone; default on) | L2055 `=y` | (option gone) |
| `VMGENID` | reseed after restore | L2671 `=y` | L2520 `=y` | L2684 `=y` |
| `KVM_GUEST` | kvm-clock | L366 `=y` | L334 `=y` | n/a (x86) |
| `PTP_1588_CLOCK_KVM` | `/dev/ptp0` | L2297 `=y` | L2092 `=y` | L2304 `=y` |
| `DEVTMPFS` / `DEVTMPFS_MOUNT` | `/dev` | L1758 / L1759 `=y` | L1558 / L1559 `=y` | L1764 / L1765 `=y` |
| `TMPFS` | `/run`, `/dev/shm` | L3082 `=y` | L2889 `=y` | L3121 `=y` |
| `UNIX98_PTYS` | devpts | L2187 `=y` | L1982 `=y` | L2195 `=y` |
| `PROC_CHILDREN` | agent child scan | L3078 `=y` | L2885 `=y` | L3118 `=y` |
| `SERIO_I8042` / `KEYBOARD_ATKBD` | x86 CAD | L2163 / L2122 `=y` | L1957 / L1916 `=y` | n/a / L2147 |
| `KEYBOARD_GPIO` | aarch64 power key | L2124 `=y` | L1918 `=y` | L2149 `=y` |
| `VT` | CAD keyboard path | L2182 `=y` | L1976 `=y` | L2190 `=y` |
| `SERIAL_8250_CONSOLE` | console | L2201 `=y` | L1995 `=y` | L2209 `=y` |
| `MODULES` | loading the missing parts | L893 `=y` | L768 not set | L839 `=y` |

The repo's source configs say the same for the four missing options, for
example in
[microvm-kernel-ci-x86_64-6.18.config](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/guest_configs/microvm-kernel-ci-x86_64-6.18.config):
`# CONFIG_NF_TABLES_INET is not set` (L1289), `# CONFIG_NFT_REDIR is not set`
(L1298), `# CONFIG_NF_TABLES_IPV6 is not set` (L1444) and
`# CONFIG_DUMMY is not set` (L1990). The 6.1 source config has the same at L1121, L1129, L1272 and L1796
([microvm-kernel-ci-x86_64-6.1.config](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/guest_configs/microvm-kernel-ci-x86_64-6.1.config)).
`ci.config` adds no netfilter options
([ci.config](https://github.com/firecracker-microvm/firecracker/blob/9b58cc993068cdf84ca0b1263badfdb3a022c575/resources/guest_configs/ci.config)).

Modules cannot fill the gap:

- None of the four published configs has a single `=m` option.
- The bucket ships only `vmlinux-*` and `.config` files.
- `NF_TABLES_INET` is a `bool`, so it can only be built in.
- Firecracker's default command line passes `nomodule`.

### Verdict on the CI kernel

**Firecracker's published CI kernels (5.10, 6.1 and 6.18, both
architectures) are not enough for the agent's capture.** They have nf_tables,
conntrack, NAT, the `nat` chain type for IPv4, IPv6 sockets, vsock,
virtio-blk, ext4, overlayfs, cgroup2, user namespaces, virtio-rng, VMGenID and
kvm-clock/PTP. They lack:

1. `CONFIG_NF_TABLES_INET`: the agent's table is `inet drydock_egress`, so
   creating it fails.
2. `CONFIG_NF_TABLES_IPV6`: no IPv6 nat chain, and a dependency of
   `NF_TABLES_INET`.
3. `CONFIG_NFT_REDIR`: the `redirect to :port` rules have no kernel
   expression.
4. `CONFIG_DUMMY`: no dummy device for the default route that capture
   relies on without a network device.

Everything else the agent and the init need was found set in all three
published configs checked.

---

## Hard requirements for the init (summary)

1. Be a static executable under `/opt/drydock`, named by `init=`. If the exec
   fails the kernel panics and does not fall back.
2. Never exit. PID 1's exit panics the kernel, and with `panic=1 reboot=k`
   Firecracker exits with nothing synced.
3. Install handlers for every signal it must act on. Unhandled signals to
   PID 1 are dropped, and SIGKILL and SIGSTOP never arrive. At minimum:
   SIGCHLD, SIGINT and SIGTERM.
4. Call `reboot(LINUX_REBOOT_CMD_CAD_OFF)` at start, so that ctrl-alt-del
   (`SendCtrlAltDel` on x86_64) is a SIGINT to init rather than an immediate,
   unsynced restart. On aarch64, watch the `gpio-keys` input device for
   `KEY_POWER`, because the kernel sends no signal.
5. Reap every child with a `waitpid(-1, WNOHANG)` loop. The agent's detached
   supervisor and services orphaned by an agent crash are reparented to it.
6. Mount `proc`, `sysfs`, `devpts` (with `/dev/ptmx`), `/dev/shm`, `/run` and
   `cgroup2`, plus the data drive. devtmpfs comes from
   `CONFIG_DEVTMPFS_MOUNT` when booting a root drive.
7. Bring `lo` up, create the dummy device with default IPv4 and IPv6 routes,
   set the hostname, and make sure `/etc/resolv.conf` names a nameserver.
8. Start the agent as a child with `PATH` set (the kernel gives init none), a
   raised `RLIMIT_NOFILE` (the kernel default is 1024/4096), full root
   capabilities including CAP_NET_ADMIN and CAP_SETPCAP, and `--vsock-port`.
9. Shut down by signalling children, `sync()`, then `reboot(RB_AUTOBOOT)`. On
   x86_64, `RB_POWER_OFF` halts and leaves Firecracker running; reboot with
   `reboot=k` makes it exit. On aarch64 both power-off and reboot end it.
10. Take per-VM configuration from the kernel command line (2048 bytes in all,
    visible in `/proc/cmdline`) or a config drive. MMDS needs a network device
    and is unavailable.
11. After a snapshot restore, the wall clock is stale unless the host loads
    with `clock_realtime`. Without a network the guest has no NTP, and
    `/dev/ptp0` exists only with a TSC-clocksource host. The agent has no
    time-setting endpoint.
