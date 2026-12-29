# Agent Notes

## Test Command Defaults

Run these from `cleat/`. CI runs the same gates under Buck2 (`.github/workflows/buck2.yml` at the tree root; see "CI gates" in `buck2/README.md`). The tree has one Cargo workspace at its root, so `--workspace` would cover every project in it; scope each command to cleat's packages:

```bash
pkgs=($(python3 ../flotilla/ci/affected/selection.py --all --project cleat))  # -p cleat -p cleat-client -p cleat-client-web -p cleat-protocol -p terminal-screen
```

In PowerShell: `$pkgs = -split (python ..\flotilla\ci\affected\selection.py --all --project cleat)`, then pass `$pkgs` where the commands below say `"${pkgs[@]}"`.

- CI parity (format): `cargo fmt "${pkgs[@]}" --check` with the pinned stable toolchain. Maintain import grouping during review because stable rustfmt does not enforce groups.
- CI parity (clippy, no VT): `cargo clippy "${pkgs[@]}" --all-targets --locked -- -D warnings`
- CI parity (test, no VT): `cargo test "${pkgs[@]}" --locked`
- CI parity (Linux Ghostty VT): `./tools/prepare-ghostty-vt.sh` (`buck2 test //cleat:terminfo` checks the terminfo), then `cargo clippy "${pkgs[@]}" --all-targets --locked --features cleat/ghostty-vt -- -D warnings` and `LD_LIBRARY_PATH=$PWD/.tools/ghostty-install/lib cargo test "${pkgs[@]}" --locked --features cleat/ghostty-vt`.
- CI parity (macOS transfer): `cargo clippy -p cleat --all-targets --locked --no-default-features -- -D warnings`, then the `cargo test -p cleat --locked --no-default-features` runs of the workflow's `macos-transfer` job.
- CI parity (Windows clippy): `cargo clippy "${pkgs[@]}" --all-targets --locked --no-default-features -- -D warnings` and, after preparing Ghostty, `cargo clippy "${pkgs[@]}" --all-targets --locked --features cleat/ghostty-vt -- -D warnings`. Linux Clippy never compiles `#[cfg(windows)]` code.
- CI parity (Windows Ghostty VT): `powershell -NoProfile -ExecutionPolicy Bypass -File tools\prepare-ghostty-vt.ps1`, then `cargo build -p cleat --locked --features ghostty-vt` and `cargo test "${pkgs[@]}" --locked --features cleat/ghostty-vt`

If you say a change matches CI locally, it should have been checked against these exact commands.

## Testing Philosophy

- Prefer behavior tests that exercise domain logic through injected collaborators rather than real filesystem or process orchestration when a narrower seam exists.
- When multiple implementations exist, define the behavior once and run the same contract tests against each implementation where practical.
- Keep the optional `ghostty-vt` path explicitly feature-gated and verify it separately from the default build when changing that area.

## Ghostty Build Metadata

- `ghostty-vt` stays optional and must not affect the default Rust-only build.
- The local helpers at [`tools/prepare-ghostty-vt.sh`](tools/prepare-ghostty-vt.sh) and [`tools/prepare-ghostty-vt.ps1`](tools/prepare-ghostty-vt.ps1) read pinned inputs from [`tools/ghostty-toolchain.toml`](tools/ghostty-toolchain.toml), verify or install the configured Zig version, clone or refresh the Ghostty fork in `.tools/ghostty-src`, and install the Ghostty VT headers and libraries into `.tools/ghostty-install`.
- Re-run the helper after changing the pinned ref or Zig version; it is expected to be idempotent and to refresh the repo-local checkout and install prefix.
- `cleat` treats Ghostty as a prefix dependency: headers at `.tools/ghostty-install/include/ghostty/vt.h` and libraries under `.tools/ghostty-install/lib`. Static linking is preferred on Unix when `libghostty-vt.a` is available; shared library linkage remains a fallback. Windows links via `ghostty-vt.lib` and copies `ghostty-vt.dll` next to the built executable.
- Verify the helper with `./tools/prepare-ghostty-vt.sh` on Unix or `powershell -NoProfile -ExecutionPolicy Bypass -File tools\prepare-ghostty-vt.ps1` on Windows, then `cargo build -p cleat --locked --features ghostty-vt` and `cargo test -p cleat --locked --features ghostty-vt`.

## Bundled ConPTY (Windows)

- Windows sessions load `conpty.dll` + `OpenConsole.exe` from beside the executable and fall back, reported, to the inbox ConPTY ([ADR 0006](docs/adr/0006-bundled-conpty-on-windows.md)). The package is pinned (version + SHA-256) only in [`tools/conpty.toml`](tools/conpty.toml).
- `powershell -NoProfile -ExecutionPolicy Bypass -File tools\prepare-conpty.ps1` fetches and verifies it into `.tools/conpty/<version>`; `prepare-ghostty-vt.ps1` runs it too. `build.rs` stages the files beside `target/<profile>`, `deps` and `examples` executables.
- After a version bump, run `cargo test -p cleat --locked --lib conpty` with the bundle (passes) and with `CLEAT_CONPTY=inbox` (the pass-through regression must fail).

## Repo Scope

This repository is the standalone home for `cleat`, the session daemon and control-plane CLI extracted from Flotilla.
