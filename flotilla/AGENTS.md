# Agent Notes

**All project guidance lives in `CLAUDE.md`** — architecture, conventions, testing philosophy, CI commands, record/replay testing, issue types and labels. Read it first.

This file covers agent-specific environment quirks.

## Codex Sandbox

Socket bind/listen is blocked, which stops Buck2's daemon and the tests that open sockets. When `CODEX_SANDBOX` is set, or a command fails with `Operation not permitted`, run `buck2` outside the sandbox, with approval.

Unix-socket tests use a shared harness that creates SUN_LEN-safe paths directly beneath `/tmp`, so do not work around a path-length failure by changing `TMPDIR`.

## Cursor Cloud

The VM ships with Rust 1.83 by default, but dependencies require edition 2024 (Rust >= 1.85). Run `rustup toolchain install` in the tree's root: it installs `rust-toolchain.toml`'s pin, which Buck2 uses.

The TUI needs a real terminal (TTY). Build it with `scripts/build-binaries.sh` and run `target/debug/flotilla` inside a terminal emulator, not piped.

## General

- After changing a `Cargo.toml` or `Cargo.lock`, run `../buck2/regenerate.sh` and commit its output.
- Formatting follows `../buck2/lint.py fmt`, with the stable pin in the tree's root `rust-toolchain.toml`.
- If you say a change matches CI locally, it should have been checked against the exact commands in `CLAUDE.md` rather than close approximations.
