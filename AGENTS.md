# flotilla-org tree

This repository holds twelve projects, one per top-level directory, built by one Cargo
workspace at the root and, beside it, by Buck2. The move into one tree is tracked in
flotilla-org/flotilla#4791.

For work on adding or replacing components in running applications, see the
[live composition proposal](docs/live-composition.md) for cross-project dependencies,
experiments and open questions.

## Projects

Before changing files in a project, read its agent doc. Where a project has none, read its
`README.md` (and `CONTEXT.md` where there is one).

| Directory | What it is | Agent doc |
|---|---|---|
| `binnacle/` | Toolkit-agnostic table/grid core (Rust crates, `web/`) | none: `README.md`, `CONTEXT.md` |
| `cleat/` | Session daemon and control-plane CLI for terminal persistence | `cleat/CLAUDE.md`, `cleat/AGENTS.md` |
| `drydock/` | Isolated environments (vessels) for coding agents on any provider | none: `README.md`; `drydock/hosts/typescript/AGENTS.md` for the TypeScript host |
| `fearnought/` | Agent-harness equipment: the conversation event contract and its client | `fearnought/CLAUDE.md` |
| `flotilla/` | Daemon, CLI and TUI for multi-agent developer workflows | `flotilla/CLAUDE.md` (`flotilla/AGENTS.md` adds sandbox notes) |
| `jackstay/` | Buffer transport between local producers and consumers, Rust with a C ABI | `jackstay/AGENTS.md` |
| `katzensteg/` | Zig and C preload runtime that shows native application graphics in a terminal | `katzensteg/CLAUDE.md` (`AGENTS.md` links to it) |
| `luchs/` | Page viewer that publishes frames as a Jackstay source | none: `README.md` |
| `porthole/` | OS-level presentation substrate for agents: launch, drive and capture apps over HTTP | `porthole/AGENTS.md` |
| `rigging/` | Shared leaf crates for the other projects (process, HTTP, TLS, CBOR, Tender) | none: `README.md` |
| `spyglass/` | Media player producer over Jackstay; only a README and licences so far | none: `README.md` |
| `wheelhouse/` | Native workspace application (C unity build, Rust crates, web) | `wheelhouse/AGENTS.md` (`CLAUDE.md` imports it) |

Root files: `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/config.toml` and
`.config/nextest.toml` serve every project. Buck2 is `.buckconfig`, the root `BUCK`, `buck2/`
(start with `buck2/README.md`), `toolchains/`, `third-party/`, `reindeer.toml` and each
project's `BUCK`. CI workflows are in `.github/workflows/`.

## Issues and pull requests

Issues were not moved: each project's issues stay in its own repository,
`flotilla-org/<directory>` (for example `gh issue list -R flotilla-org/cleat`). Refer to one
as `flotilla-org/<project>#N`.

Pull requests for every project go to this repository:
`gh pr create -R flotilla-org/flotilla --base main`.

## Building and testing

There is one Cargo workspace: one `Cargo.lock`, one target directory (`/target`) and one
toolchain pin, the root `rust-toolchain.toml`. Cargo finds the workspace from any directory.

- `--workspace` and `cargo fmt --all` now cover all twelve projects. Several project docs still
  give `--workspace` commands from when each project was its own repository; use the project's
  packages instead.
- A bare `cargo fmt --check` checks only the package in the current directory, and fails in a
  project directory that is not itself a package (`cleat/`, for example).
- `python3 flotilla/ci/affected/selection.py --all --project <directory>` prints a project's
  packages as `-p` arguments. The project's CI jobs use the same list.

```bash
pkgs=($(python3 flotilla/ci/affected/selection.py --all --project cleat))
cargo fmt "${pkgs[@]}" --check
cargo clippy "${pkgs[@]}" --all-targets --locked -- -D warnings
cargo test "${pkgs[@]}" --locked
```

Each project's CI runs from its own directory. Its workflows hold the exact gate; where they
differ from the commands above:

| Project | Workflows | Differences |
|---|---|---|
| binnacle | `binnacle-ci.yml` | also `cargo doc`; `web/` runs pnpm typecheck, tests and Playwright |
| cleat | `cleat-ci.yml` | Linux Clippy and tests with `--features cleat/ghostty-vt` after `tools/prepare-ghostty-vt.sh`; macOS and Windows jobs |
| drydock | `drydock-ci.yml`, `drydock-tools-image.yml` | TypeScript host checks; macOS and Windows subsets |
| fearnought | `fearnought-ci.yml` | `ci/test-feeders.sh` |
| flotilla | `ci.yml`, `compose-integration.yml`, `coverage.yml` | nextest, narrowed to affected packages; see `flotilla/CLAUDE.md` |
| jackstay | `jackstay-ci.yml` | `cargo +nightly-2026-03-12 fmt`; backend features per OS; `scripts/smoke-viewer.sh` |
| katzensteg | `katzensteg-ci.yml` | no Cargo packages: `zig build`, `zig build test` and the Python tests under `scripts/katzensteg/` |
| luchs | `luchs-ci.yml` | `cargo +1.98.0 fmt`; build, test and Clippy with `cargo +stable`; helper scripts |
| porthole | `porthole-ci.yml` | `cargo +nightly-2026-03-12 fmt`; Python tests under `scripts/`; macOS, Linux and Windows jobs |
| rigging | `rigging-ci.yml`, `rigging-tender-ssh-cleat.yml` | `python3 ci/no_project_deps.py`; `rigging-http-client` without default features |
| spyglass | none | |
| wheelhouse | `wheelhouse-core.yml`, `wheelhouse-build.yml`, `wheelhouse-shaders.yml`, `wheelhouse-sidebar-memory.yml` | Clippy without `-D warnings`; wasm check; native build; web tests |

`buck2.yml` builds every target with Buck2 on each pull request and checks the generated Buck
files. After changing any `Cargo.toml` or `Cargo.lock`, run `buck2/regenerate.sh` and commit
its output (`buck2/regenerate.sh --check` is the CI check; see `buck2/README.md`).

## CI selection

Each project workflow's first job runs `flotilla/ci/affected/select-project.sh <project>`,
which calls `flotilla/ci/affected/selection.py --gate`. On a pull request a project's jobs run
when the change touches its inputs: its own files, the root workspace files, a project it
depends on through Cargo, or a project it reads outside Cargo (`NON_RUST_READS` in
`selection.py`: wheelhouse reads cleat, jackstay and binnacle; katzensteg reads cleat and
jackstay). So a change in rigging or cleat also runs the projects that depend on it. Pushes
to main run every project. To preview, pass a file of changed paths:
`python3 flotilla/ci/affected/selection.py --gate <project> changed.txt`.

## Rules across the tree

- Use `--locked`. `Cargo.lock` is shared, so a dependency change reaches every project that
  uses the crate.
- Rigging's crates depend on no other project's crates (`rigging/ci/no_project_deps.py`).
- Inside a Cleat session, unset `CLEAT_SESSION`, `CLEAT_DAEMON`, `CLEAT_OUTPUT_DAEMON` and
  `CLEAT_RUNTIME_DIR` for test runs (`cleat/CLAUDE.md`, `buck2/README.md`).
- flotilla's code invokes Git only through its VCS trait, checked in CI
  (`flotilla/CLAUDE.md`). No other project's doc states a Git boundary.
- When a macOS Accessibility or Screen Recording permission is missing, porthole and jackstay
  work stops as BLOCKED until the user grants it; never work around it.
