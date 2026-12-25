# cleat

## Core commands

Run these from `cleat/`, as CI does. The tree has one Cargo workspace at its root, so
`--workspace` would cover every project in it; scope each command to cleat's packages:

```bash
pkgs=($(python3 ../flotilla/ci/affected/selection.py --all --project cleat))  # -p cleat -p cleat-protocol -p terminal-screen
cargo build "${pkgs[@]}" --locked
cargo fmt "${pkgs[@]}" --check
cargo clippy "${pkgs[@]}" --all-targets --locked -- -D warnings
cargo test "${pkgs[@]}" --locked
```

CI's Linux Clippy and test jobs repeat the last two with `--features cleat/ghostty-vt`
after preparing Ghostty; see `AGENTS.md` for those and the macOS and Windows jobs.

## Rust toolchain

The tree's root `rust-toolchain.toml` pins Rust 1.99.0 with Clippy and rustfmt. Run Cargo through rustup from
this checkout to install the pinned toolchain and components automatically. GitHub
and Forgejo CI use the same file. When updating it, run the commands above and
require the platform CI jobs to pass. Rust build cache keys include the pin.

If Clippy differs between a crew image and CI, check `rustup show active-toolchain`
and `cargo clippy --version` first. An explicit `+toolchain`, `RUSTUP_TOOLCHAIN`,
or a rustup directory override can take precedence over the file.

## Crew session environment

When testing from inside a Cleat session, isolate the tests from the enclosing
session's routing metadata:

```bash
env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR cargo test "${pkgs[@]}" --locked
```

An older enclosing daemon can otherwise cause attach tests to fail with
`physical source daemon coordinate missing; restart the containing session with an upgraded daemon`.
This is inherited environment state, separate from the lifecycle failures below;
the command still runs every test.

## Container lifecycle tests

The unfiltered `cargo test "${pkgs[@]}" --locked` remains the CI gate. In crew
containers, PTY/session teardown and orphan reaping can differ from a normal
runner: an exited process can remain a zombie if PID 1 does not reap it, and
`kill(pid, 0)` still reports that PID as present. Allocating a PTY alone does not
provide an init process that reaps orphans.

For Linux containers whose PID 1 does not reap orphans, install
[Tini](https://github.com/krallin/tini#subreaping) (Debian/Ubuntu package `tini`)
and wrap the entire Cargo invocation:

```bash
tini -s -- env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR cargo test "${pkgs[@]}" --locked
```

`-s` registers Tini with `PR_SET_CHILD_SUBREAPER` even when it is not PID 1.
It adopts orphaned descendants and reaps them while Cargo runs, forwards signals,
and returns Cargo's exit status. This requires Linux 3.4 or later and applies only
to descendants of this invocation; it cannot reap zombies already owned by PID 1
or supply a missing PTY. Use this wrapper instead of excluding tests when orphan
reaping is the problem. The crew image should ultimately provide a reaping init.

PR #248 reproduced these `crates/cleat/tests/lifecycle.rs` failures on its
unchanged base while the unfiltered CI suites passed:

- `daemon_provider_ffi_attach_roles_directory_and_close` (Ghostty only): exercises
  real PTY attachments, role changes, CLI detach and closed-channel notification.
  This was a container-only lifecycle failure; a new failure still needs its
  failing wait/assertion checked rather than assuming every failure is a zombie.
- `kill_terminates_background_children_in_leader_process_group`: used to mistake
  unreaped zombies for live children. The current test uses
  `signal_fixture_is_running`, which treats Linux zombies as terminated, so this
  historical failure should no longer require exclusion on the current base.

Run the named test alone to inspect a recurrence, for example:
`cargo test -p cleat --locked --test lifecycle daemon_provider_ffi_attach_roles_directory_and_close -- --exact --nocapture`.
If it fails, compare against the unchanged base in the same container. Only for a
confirmed baseline/environment failure may a supplemental local run use
`-- --skip daemon_provider_ffi_attach_roles_directory_and_close`; report the
exclusion and require unfiltered CI to pass. Do not add blanket container skips
or dismiss new failures under these names. Use a runner with working PTYs and
orphan reaping when validating process teardown itself.

## Notes

- Default builds use the Rust-only placeholder engine for testing. Prepare Ghostty with `./tools/prepare-ghostty-vt.sh` (or `tools\prepare-ghostty-vt.ps1` on Windows), then build and test with `--features ghostty-vt`.

## Roadmap and issue triage

Read [ROADMAP.md](ROADMAP.md) before choosing work. It records the ordered queue,
accepted decisions and the [tracker label conventions](ROADMAP.md#tracker-conventions).
Issue priority and readiness are independent. Update the roadmap and issue status
when decisions change; use native blocked-by relationships for actual dependencies.
