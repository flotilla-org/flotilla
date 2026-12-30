# Agent Notes

## Test Command Defaults

CI runs these with Buck2 (`.github/workflows/buck2.yml`; "CI gates" in `buck2/README.md`). From the tree's root:

```bash
buck2/fetch-tools.sh && export PATH="$PWD/.tools/bin:$PATH"   # from the tree's root
buck2 build //cleat:
buck2/lint.py fmt
buck2/lint.py clippy //cleat:
buck2 test //cleat:
```

- `//cleat:` holds the build with Ghostty VT, which is what ships, and the variants beside it: `cleat--<variant>` targets are built without Ghostty or without local images (`VARIANTS` in `buck2/gen_first_party.py`). Buck builds Ghostty with its pinned Zig; nothing needs preparing.
- `buck2 test //cleat:terminfo` checks the terminfo, and `//cleat:clipboard-abi` the C ABI's clipboard contract.
- macOS and Windows: `buck2/platform_tests.py macos` (or `windows`) prints what those jobs run there. Linux Clippy never compiles `#[cfg(windows)]` code.
- Maintain import grouping during review because stable rustfmt does not enforce groups.

If you say a change matches CI locally, it should have been checked against these exact commands.

## Testing Philosophy

- Prefer behavior tests that exercise domain logic through injected collaborators rather than real filesystem or process orchestration when a narrower seam exists.
- When multiple implementations exist, define the behavior once and run the same contract tests against each implementation where practical.
- Keep the optional `ghostty-vt` path explicitly feature-gated; when changing that area, test the variants without it too.

## Ghostty Build Metadata

- `ghostty-vt` stays optional and must not affect the default Rust-only build.
- Buck2 builds libghostty-vt in `cleat/ghostty/BUCK` with its pinned Zig, from the pins in [`tools/ghostty-toolchain.toml`](tools/ghostty-toolchain.toml), and links it statically outside Windows. After changing a pin, run `buck2/regenerate.sh`.
- [`tools/prepare-ghostty-vt.sh`](tools/prepare-ghostty-vt.sh) and [`tools/prepare-ghostty-vt.ps1`](tools/prepare-ghostty-vt.ps1) build the same source into `.tools/ghostty-install` for the coverage job, which builds with Cargo.

## Bundled ConPTY (Windows)

- Windows sessions load `conpty.dll` + `OpenConsole.exe` from beside the executable and fall back, reported, to the inbox ConPTY ([ADR 0006](docs/adr/0006-bundled-conpty-on-windows.md)). The package is pinned (version + SHA-256) only in [`tools/conpty.toml`](tools/conpty.toml).
- `powershell -NoProfile -ExecutionPolicy Bypass -File tools\prepare-conpty.ps1` fetches and verifies it into `.tools/conpty/<version>`; `prepare-ghostty-vt.ps1` runs it too. Buck2 fetches it itself (`//cleat:conpty`) and puts the files beside every executable that links Cleat.
- After a version bump, run `buck2 run //cleat:cleat-unittest -- conpty` with the bundle (passes) and with `CLEAT_CONPTY=inbox` (the pass-through regression must fail).

## Repo Scope

This repository is the standalone home for `cleat`, the session daemon and control-plane CLI extracted from Flotilla.
