# cleat

## Core commands

From the tree's root, as CI does:

```bash
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"   # from the tree's root
buck2 build //cleat:
buck2/lint.py fmt
buck2/lint.py clippy //cleat:
buck2 test //cleat:
```

`AGENTS.md` says what the targets cover, and the macOS and Windows jobs.

## Rust toolchain

The tree's root `rust-toolchain.toml` pins Rust 1.99.0 with Clippy and rustfmt. Buck2 runs rustup's
toolchain of that name. GitHub and Forgejo CI use the same file. When updating it, run the
commands above and require the platform CI jobs to pass.

## Crew session environment

When testing from inside a Cleat session, isolate the tests from the enclosing
session's routing metadata:

```bash
buck2 kill   # a running Buck daemon keeps the environment it started with
env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR buck2 test //cleat:
```

An older enclosing daemon can otherwise cause attach tests to fail with
`physical source daemon coordinate missing; restart the containing session with an upgraded daemon`.
This is inherited environment state, separate from the lifecycle failures below;
the command still runs every test.

## Container lifecycle tests

The unfiltered `buck2 test //cleat:` remains the CI gate. In crew
containers, PTY/session teardown and orphan reaping can differ from a normal
runner: an exited process can remain a zombie if PID 1 does not reap it, and
`kill(pid, 0)` still reports that PID as present. Allocating a PTY alone does not
provide an init process that reaps orphans.

For Linux containers whose PID 1 does not reap orphans, install
[Tini](https://github.com/krallin/tini#subreaping) (Debian/Ubuntu package `tini`)
and start Buck2's daemon, whose children the tests are, under it:

```bash
buck2 kill
tini -s -- env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR buck2 test //cleat:
```

`-s` registers Tini with `PR_SET_CHILD_SUBREAPER` even when it is not PID 1.
It adopts orphaned descendants and reaps them while Buck runs, forwards signals,
and returns Buck's exit status. This requires Linux 3.4 or later and applies only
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
`buck2 run //cleat:cleat-test-lifecycle -- daemon_provider_ffi_attach_roles_directory_and_close --exact --nocapture`.
If it fails, compare against the unchanged base in the same container. Only for a
confirmed baseline/environment failure may a supplemental local run use
`-- --skip daemon_provider_ffi_attach_roles_directory_and_close`; report the
exclusion and require unfiltered CI to pass. Do not add blanket container skips
or dismiss new failures under these names. Use a runner with working PTYs and
orphan reaping when validating process teardown itself.

## Notes

- Buck's `//cleat:cleat` is built with Ghostty. The `cleat--<variant>` targets without it use the Rust-only placeholder engine.

## Roadmap and issue triage

Read [ROADMAP.md](ROADMAP.md) before choosing work. It records the ordered queue,
accepted decisions and the [tracker label conventions](ROADMAP.md#tracker-conventions).
Issue priority and readiness are independent. Update the roadmap and issue status
when decisions change; use native blocked-by relationships for actual dependencies.
