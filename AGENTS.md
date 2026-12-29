# flotilla-org tree

This repository holds twelve projects, one per top-level directory, built and tested with
Buck2. One Cargo workspace at the root declares the Rust crates and their dependencies. The move into one tree is tracked in
flotilla-org/flotilla#4791.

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
| `rigging/` | Shared leaf crates for the other projects (process, HTTP, TLS, CBOR, addresses, Tender) | none: `README.md` |
| `spyglass/` | Media player producer over Jackstay; only a README and licences so far | none: `README.md` |
| `wheelhouse/` | Native workspace application (C unity build, Rust crates, web) | `wheelhouse/AGENTS.md` (`CLAUDE.md` imports it) |

Root files: `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml` and `.cargo/config.toml`
serve every project. Buck2 is `.buckconfig`, the root `BUCK`, `buck2/`
(start with `buck2/README.md`), `toolchains/`, `third-party/`, `reindeer.toml` and each
project's `BUCK`. CI workflows are in `.github/workflows/`.

## Issues and pull requests

Issues were not moved: each project's issues stay in its own repository,
`flotilla-org/<directory>` (for example `gh issue list -R flotilla-org/cleat`). Refer to one
as `flotilla-org/<project>#N`.

Pull requests for every project go to this repository:
`gh pr create -R flotilla-org/flotilla --base main`.

## Building and testing

Build, lint and test with Buck2, from the tree's root. Fetch its pinned tools once per checkout:

```bash
buck2/fetch-tools.sh
export PATH="$PWD/.tools/bin:$PATH"
buck2/cache.sh crew                      # in a crew vessel: take what main has built from the shared cache
buck2/cache.sh editing flotilla-daemon   # then name the crates you edit: they rebuild incrementally

buck2 build //cleat:                     # a project's targets; //cleat/... with its nested packages
buck2 run //cleat:cleat-bin-cleat -- --help
buck2 test //cleat:cleat-unittest        # one target; "Target names" in buck2/README.md
```

Before pushing, commit, then run what CI runs on the change:

```bash
base=$(git merge-base origin/main HEAD)
buck2/lint.py fmt                                             # --fix rewrites
buck2/affected_tests.py --rust "$base" HEAD > /tmp/rust.txt && buck2/lint.py clippy @/tmp/rust.txt
buck2/affected_tests.py "$base" HEAD                          # the tests the change can affect
buck2 test //cleat:cleat-unittest //cleat:cleat-test-lifecycle  # those of the packages you changed
```

CI runs Format and Clippy (`-D warnings`) on a pull request, and the macOS and Windows jobs
over what differs there (`buck2/platform_tests.py`). The Linux tests (Test) run once per staging
batch, not on the pull request, unless it is labelled `ci:full` (`flotilla/docs/staging-lane.md`,
"The Linux tests"): so run the tests of the packages you changed before pushing, and say in the
pull request what you ran. Leave the rest of the affected list to CI: for a crate low in the
graph (rigging) it is some 300 test binaries and 70 GB of `buck-out`, against 18 GB for lint and the
crate's own tests. "CI gates" in `buck2/README.md` has the details.

Cargo resolves and fetches dependencies, and builds only for coverage and benchmarks
(`coverage.yml`). After changing any `Cargo.toml` or `Cargo.lock`, a crate's targets or features,
run `buck2/regenerate.sh` and commit its output (`--check` is the CI check). `Cargo.lock` is shared,
so a dependency change reaches every project that uses the crate; the toolchain pin is the root
`rust-toolchain.toml`.

`buck-out/` holds the build. Buck2's daemon removes what no build has used for three days
(`.buckconfig`); `buck2 clean` removes all of it, and `buck2 kill` stops the daemon when you finish.

The projects' own workflows keep what is not a Rust gate:

| Project | Workflows | What they run |
|---|---|---|
| binnacle | `binnacle-ci.yml` | `web/`'s end-to-end tests in Firefox and WebKit, on main, nightly and with `full-e2e`; the rest of `web/` is Buck targets |
| cleat | none | the Ghostty terminfo check is `//cleat:terminfo` |
| drydock | `drydock-tools-image.yml` | the tools image; the TypeScript host and OpenAPI checks are Buck tests |
| fearnought | none | the feeders are `//fearnought:feeder-tests`; `web/` is Buck targets |
| flotilla | `compose-integration.yml`, `coverage.yml` | compose integration over Buck's binaries; coverage and benchmarks (Cargo); the Quint tiers, the script and repository checks are Buck targets; see `flotilla/CLAUDE.md` |
| jackstay | none | the viewers and ABI checks are Buck tests |
| katzensteg | none | no Cargo packages: `katzensteg/BUCK` runs `zig build`, its tests and the Python tests |
| luchs | none | the helper is a Buck target |
| porthole | none | the script tests and helpers are Buck targets |
| rigging | none | |
| spyglass | none | |
| wheelhouse | `wheelhouse-sidebar-memory.yml` | the sidebar memory regression; the wasm build, native app, harnesses, shaders and web tests are Buck targets |

`buck2.yml` also builds every target (on main) and checks the generated Buck files. Every non-Rust
build and check is a Buck target: a `script_test` (`buck2/script_test/defs.bzl`) in the
project's `targets.bzl` (katzensteg's `BUCK`), run with `buck2 test //<project>/...`; macOS-
and Windows-only ones run in `buck2.yml`'s macOS and Windows jobs.

## CI selection

`buck2/affected_tests.py` selects for every job: the targets whose Buck hash the change alters, and
those above them. No list of paths or projects is kept, so a change in rigging or cleat runs the
targets that depend on it in any project. The Linux tests are split by their recorded times into
jobs side by side, which the required check `Test` waits for (`buck2/test_shards.py`). The macOS and
Windows jobs run when their part of the selection is not empty. A push to main compares with the
last commit there whose jobs ran.

## Rules across the tree

- Rigging's crates depend on no other project's crates (`rigging/ci/no_project_deps.py`, run by `buck2.yml`).
- Inside a Cleat session, unset `CLEAT_SESSION`, `CLEAT_DAEMON`, `CLEAT_OUTPUT_DAEMON` and
  `CLEAT_RUNTIME_DIR` for test runs (`cleat/CLAUDE.md`, `buck2/README.md`).
- flotilla's code invokes Git only through its VCS trait, checked in CI
  (`flotilla/CLAUDE.md`). No other project's doc states a Git boundary.
- When a macOS Accessibility or Screen Recording permission is missing, porthole and jackstay
  work stops as BLOCKED until the user grants it; never work around it.
