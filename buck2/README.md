# Buck2 over the tree's Rust crates

Buck2 builds, lints and tests the tree, in CI, in crews and at desks, and builds the fleet
candidates (#4791, #4884, #5004). Cargo resolves and fetches: the root `Cargo.toml` and
`Cargo.lock` stay the source of truth, and the Buck files are generated from them. Cargo builds
only for coverage and benchmarks (`coverage.yml`), and in the tests whose subject is Cargo.

## Quick start

```sh
buck2/fetch-tools.sh                      # pinned buck2, reindeer and rust-project into .tools/bin
buck2/cache.sh crew                       # in a crew vessel: read what main has built
export PATH="$PWD/.tools/bin:$PATH"
buck2 build //...                        # everything that builds on this platform
buck2 test //cleat/... //flotilla/...    # tests, by project or target
buck2 run //flotilla:flotillad-bin-flotillad -- --help
```

Building needs rustup (the toolchain comes from
`rust-toolchain.toml`), `gcc`/`g++` in `/usr/bin`, `python3`, `git`, and for `jackstay`'s Linux
backend the PipeWire headers (`libpipewire-0.3-dev`). Buck fetches crates, Zig, Slang and
spirv-cross's source itself, and with `git` the crates the root `Cargo.toml` patches with a fork.
Wheelhouse's native app also needs what `wheelhouse/native/build.sh` links: the X11, GL, EGL, FreeType and Wayland development packages (`libx11-dev libxext-dev
libxrandr-dev libxrender-dev libgl1-mesa-dev libegl1-mesa-dev libwayland-dev wayland-protocols
libfreetype6-dev` on Ubuntu). A host with those unpacked under a directory rather than installed
names it with `-c wheelhouse.linux_sysroot=<dir>` (or in `.buckconfig.local`).

On macOS the C toolchain is Xcode's clang through `/usr/bin`; on Windows it is MSVC, which the
prelude finds with vswhere, and `buck2/fetch-tools.sh` runs from Git Bash. CI builds Wheelhouse
on both (`buck2.yml`); `//...` there is Linux's. In Git Bash, set `MSYS_NO_PATHCONV=1` before
running `buck2`: otherwise MSYS rewrites a target such as `//wheelhouse:wheelhouse` as a path
(`/wheelhouse:wheelhouse`), and Buck refuses it. `cmd` and PowerShell need nothing.

### Windows: symlinks

Buck2 on Windows creates symbolic links (in `buck-out`, for its directory outputs), and has no
setting that copies instead: its symlink call (`app/buck2_fs/src/symlink.rs`) has no fallback
and, when Windows refuses for want of the privilege, fails the build within seconds with
"Perhaps you need to turn on 'Developer Mode' in Windows to enable symlinks". A normal user can
create symlinks only with **Developer Mode on** (Settings > System > For developers, Windows 10
1703 or later), which is what we use; an administrator can create them without it, which is why
GitHub's Windows runners, which run as administrator, never show the failure. Granting the
user the "Create symbolic links" right (`SeCreateSymbolicLinkPrivilege`, in Local Security
Policy) also works, but takes administrator rights to grant and a sign-out to take effect.
Restart the Buck2 daemon (`buck2 kill`) after turning either on.

### Windows: files in use

A file Python has open can't be replaced on Windows, and Buck2 replaces some: two configurations
of a target that write the same bytes share one content-based path, and the second renames its
copy over the first's while a tool may be reading it. That failed builds with "Binary being
executed, please close the process first" (#5156). So the prelude's Python tools run through
`toolchains/share_delete.py` there, which opens what they read so that it can be replaced.

## Layout

| Path | What |
|---|---|
| `.buckconfig`, `.buckroot`, `.buckversion` | Cells; the prelude pinned to the commit the Buck2 release ships |
| `toolchains/` | Host C toolchain per OS, rustup's rustc, python; Zig 0.16.0 and Slang 2026.21 as pinned downloads per host OS; spirv-cross built from its pinned source |
| `reindeer.toml`, `third-party/` | Reindeer's output: one rule per third-party crate, fixups under `third-party/fixups/` |
| `<project>/BUCK` | Generated first-party targets, one package per project |
| `<project>/targets.bzl` | A project's hand-written targets, which its generated BUCK calls (Wheelhouse's native app, the C headers it links) |
| `buck2/platforms/` | The host's execution platform, with its action cache (`cache.bzl`); macOS and Windows platforms, for configuring those graphs from another host |
| `cleat/ghostty/BUCK` | libghostty-vt built by pinned Zig against pinned package archives, offline |
| `buck2/` | The generators, the build-script wrapper and the scripts below |

## Target names

For a package `p` in project `proj`:

- `//proj:p`: its library (or proc macro);
- `//proj:p-bin-<bin>`: each binary;
- `//proj:p-unittest`, `//proj:p-bin-<bin>-unittest`: the library's and binaries' unit tests;
- `//proj:p-test-<name>`: each integration test (`tests/<name>.rs`). One that takes minutes is
  built once and run as several tests side by side, dealt out by what each took in earlier runs
  (`buck2/rust_shard.py`), `//proj:p-test-<name>-1` and on, which
  `//proj:p-test-<name>` names together: `TEST_SHARDS` in `gen_first_party.py` gives the number.
  Raise it when a shard takes 5 minutes on CI, which ends a test at 15 (#5156).

Third-party crates are `//third-party:<crate>`; a crate the tree uses at two versions has the
older ones renamed (`base64-0_22`).

Each first-party target's dependencies are Linux's, macOS's and Windows's, from Cargo's
`cfg(...)` for each, as a `select()` where they differ. So are its features, from
`cargo tree --target <triple>`: `cargo metadata` unifies features across every target, which
gave jackstay `backend-linux` on Windows (#4993).

A program that must run in any Linux image is built static, against musl, through a
`configured_alias` for `toolchains//musl` (`STATIC_PROGRAMS` in `drydock/targets.bzl`:
`//drydock:drydock-agent-static` and the like). It is built for the host's CPU. Linux on arm64 builds
what the drydock tools image and a crew image's Fearnought layer need; Zig is pinned for x86_64
alone, so what links Ghostty does not build there.

## Wheelhouse

`wheelhouse/targets.bzl` builds the native app `wheelhouse/native/build.sh` and `build.bat`
build, beside them (#4944):

| Target | What |
|---|---|
| `//wheelhouse:wheelhouse` | the app, debug as the scripts build it, with the Rust crates linked in as libraries |
| `//wheelhouse:Wheelhouse.app` | macOS: the bundle, unsigned and without Tender; `wheelhouse/native/package-mac.sh` finishes it (`wheelhouse/docs/mac-app.md`) |
| `//wheelhouse:wheelhouse-windows` | Windows: `wheelhouse.exe` with Cleat's pinned ConPTY (`//cleat:conpty`, `cleat/tools/conpty.toml`) and `ghostty-vt.dll` beside it |
| `//wheelhouse:metagen-out`, `:shaders`, `:generated` | metagen's and `tools/generate-shaders.py`'s outputs, and every generated source laid out as `native/src` |

The app compiles the generated sources Buck makes, not the committed copies; CI compares the
two on Windows, by copying `:generated` over `native/src` and running
`tools/check-generated.py`. The shaders come from `toolchains//:slang` and
`toolchains//:spirv-cross`, the versions `tools/generate-shaders.py` pins and checks.

Put the app in `wheelhouse/build/`, where the scripts put theirs: the UI diagnostics run
`build/wheelhouse` from `wheelhouse/`, and some find their fixtures from there (glyph_raster's
fonts on Windows). The diagnostics that drive a Cleat daemon (`tools/test-remote-terminal.sh`,
`tools/test-shared-terminals.sh`) take Cleat from `$WHEELHOUSE_CLEAT_TARGET_DIR/debug/cleat`.
`buck2.yml` runs these on each OS:

```sh
# Linux
buck2 build //wheelhouse:wheelhouse --out wheelhouse/build/wheelhouse
buck2 build //cleat:cleat-bin-cleat --out /tmp/cleat-target/debug/cleat
(cd wheelhouse && WHEELHOUSE_CLEAT_TARGET_DIR=/tmp/cleat-target python3 ci/run-ui-diagnostics.py --os linux)

# macOS: as Linux
(cd wheelhouse && python3 ci/run-ui-diagnostics.py --os macos)
```

On Windows, `:wheelhouse-windows` is a directory: `wheelhouse.exe` with `conpty.dll`,
`OpenConsole.exe` and `ghostty-vt.dll` beside it. `--out` copies its contents into
`wheelhouse\build\`, over a `native\build.bat` build if there is one:

```bat
buck2 build //wheelhouse:wheelhouse-windows --out wheelhouse\build
buck2 test -j 1 //wheelhouse:jackstay-geometry //wheelhouse:ui-diagnostics //wheelhouse:ui-diagnostics-preview //wheelhouse:conpty-bundled //wheelhouse:conpty-inbox
```

(`-j 1`: the UI tests drive one desktop, as buck2.yml's Windows job runs them), or
`native\run_tests.bat` for the UI diagnostics alone. Run them from the console session: they
open windows.

`buck2/check_windows_graph.py` checks the Windows graph without building it (on Windows the
host's; elsewhere through `//buck2/platforms`): it fails if a build script would run through an
`sh_binary`, which the prelude writes as a batch file on Windows, or if jackstay has
`backend-linux` there (#4993).

## After changing a Cargo.toml or Cargo.lock

```sh
buck2/regenerate.sh            # rewrites third-party/ and every <project>/BUCK
buck2/regenerate.sh --check    # what CI runs: fails if the committed files are stale
```

It runs `cargo metadata --locked`, writes `third-party/Cargo.toml` (every member's direct
third-party dependencies, renaming a second version of a name) seeded with the root lock,
runs `reindeer buckify`, writes `third-party/opt_levels.bzl` (the dev profile's per-package
`opt-level`s, and opt-level 1 for hegel's engine, which Cargo builds that way in a nested
build), then `buck2/gen_first_party.py`, which gives a workspace crate's `opt-level` to its
library's rule (`dev_opt_level` in `buck2/defs.bzl`: dev builds only) and its release `opt-level`
to its library's and programs' (`release_opt_level`: release builds only). Features a member forwards to a dependency
(`complex-scripts = ["parley/complex-scripts"]`) are carried into `third-party/Cargo.toml`.
A crate whose new build script
Reindeer cannot place stops it, naming the fixup to add under
`third-party/fixups/<crate>/fixups.toml`; most are `buildscript.run = true`.

A crate the root lock lacks keeps the version in the committed `third-party/Cargo.lock`, so a
new release changes nothing here. These are hegel's engine, `hegeltest-c`, and what only it
needs (`dashu-int`, `dashu-base`, `num-modular`): Buck links the engine as an ordinary
dependency. To take a newer one, run
`cargo update --manifest-path third-party/Cargo.toml -p <crate>`, then `buck2/regenerate.sh`.

## Build scripts

Third-party build scripts run as Reindeer's fixups say. First-party build scripts run
hermetically: `buck2/in_crate.py` runs each in its crate's directory inside a tree holding only
its declared inputs (its crate, plus `BUILDSCRIPT_INPUTS` in `buck2/gen_first_party.py`, such as
`flotilla/stdlib/image-layers/**`), so `../../stdlib` resolves as under Cargo and an
undeclared read fails rather than going stale.

What those scripts read from Git or Cargo under Cargo comes from Buck instead:

| Script | Under Cargo (coverage) | Under Buck |
|---|---|---|
| `flotilla`, `flotilla-tui`, `flotilla-table`, `flotilla-mcp`, `flotilla-people`, `flotilla-vessel` build id | `cargo tree`, `git log`, a hash of the sources | `FLOTILLA_BUILD_ID_FILE`: `//flotilla:flotilla-build-id`, a digest of the sources the binaries compile and the lock |
| `flotilla-resources` stdlib source tokens | `cargo tree`, `git log` | all zeros for the commit, whatever `-c flotilla.tree_commit` says, so that a new commit rebuilds nothing above it: `flotillad` puts the real one in when it starts. `FLOTILLA_TREE_DIRECTORIES` from the generator |
| `cleat` build identity | `git log`, `git status` | `CLEAT_STAMP_GIT_SHA` from `-c flotilla.tree_commit=<sha>` (all zeros unstamped, so a drain has a revision to compare), `CLEAT_STAMP_GIT_DIRTY` from `-c flotilla.tree_dirty=true\|false` (`unknown` unstamped) |
| `cleat` build profile | Cargo's `PROFILE` | `PROFILE`: `release` under `-c flotilla.release=true`, otherwise `debug` |

A release built by Buck stamps the commit and whether the checkout has edits:
`buck2 build -c flotilla.tree_commit=$(git rev-parse HEAD) -c flotilla.tree_dirty=false ...`.
Changing the stamp reruns only the scripts that read it.

Under Buck no first-party build script runs Cargo or Git. `in_crate.py` puts a refusing `cargo` and
`git` first on the script's `PATH` (and in `CARGO`), and fails the script's run if it called either,
even when the script would have carried on without the answer. On Windows Rust's `Command` finds
only `.exe` files on `PATH`, so a batch refusal there would never run: Cargo is refused through
`CARGO` alone, and `GIT_DIR` names no repository, so any Git command fails. It is Python, not a shell script, because on Windows the prelude runs an
`sh_binary` as a batch file, and cmd.exe cannot read a shell script. A script that needs another value
from Cargo or Git takes it as a declared input, as those above do.

`flotilla-heap`'s script only compiles C++ (tcmalloc), so Buck does not run it and builds
`//flotilla:tcmalloc-minimal` instead (`BUILDSCRIPT_BY_BUCK` in the generator, which checks that the
two agree). The prelude's wrapper of a build script's C compiler needs Python 3.12; fleet releases
build on Debian 12, which has 3.11.

## Tests

`buck2 test` runs a target's tests with the standard harness. Unlike Cargo, a test runs from
the tree's root, not its crate's directory. The generator gives every test the run-time
environment Cargo would:

- `CARGO_MANIFEST_DIR`, the crate's directory relative to the root (at compile time it is the
  absolute path of the crate's directory in the checkout, as under Cargo, so
  `env!("CARGO_MANIFEST_DIR")` paths work too, in a binary taken from the action cache as
  well);
- `CARGO_BIN_EXE_<bin>` for the package's binaries, at compile time for integration tests as
  Cargo does, and at run time for every test, standing in for Cargo leaving the binaries
  beside the test executable. The compile-time one is a path that does not depend on the
  binary (`output_path` in `defs.bzl`): only running the test builds it;
- the `[env]` table of `.cargo/config.toml` (`RUST_MIN_STACK`);
- `HEGEL_CONFIG`, the project's `hegel.toml`, which hegel otherwise looks for from the
  working directory up;
- `INSTA_WORKSPACE_ROOT=.`, so insta finds snapshots without running `cargo metadata`;
- `SHELL=/bin/bash`: Buck's runner passes none from the caller, and cleat's sessions start
  `$SHELL`.

A file a test reads through a path the generator cannot see in the source (a computed path)
is declared in `TEST_INPUTS` in `buck2/gen_first_party.py`.

No test Buck runs calls Cargo to build or inspect the tree. What such a test would get from
Cargo, it gets from Buck as a dependency, its path in a variable (`TEST_RUN_ENV` in
`buck2/gen_first_party.py`); under Cargo the variable is unset and the test falls back to
Cargo's way:

| Test needs | Under Cargo (coverage) | Under Buck |
|---|---|---|
| another package's binary (drydock's agent and host, Fearnought) | `cargo build -p`, or beside the test | `DRYDOCK_TEST_AGENT_BIN`, `DRYDOCK_TEST_HOST_BIN`, `FEARNOUGHT_TEST_BIN`, ... |
| an example (`binnacle-tables`) | `cargo build --example` | `BINNACLE_TABLES_EXAMPLE`, a `<package>-example-<name>` target (every example and bench has one) |
| a static library (`libbinnacle_ffi.a`) | above `deps/` | `BINNACLE_FFI_STATICLIB`, the library's `[staticlib]` (built without PIC, so the C program links `-no-pie`) |
| another project's files (Fearnought's feeders, rigging-process's source) | beside the crate | a filegroup (`EXPORTED_FILES`) |
| the dependency graph, binary targets, package directories | `cargo tree`, `cargo metadata` | `FLOTILLA_WORKSPACE_GRAPH`: [workspace-graph.json](workspace-graph.json) |
| programs that must fail to compile | trybuild | `FLOTILLA_SCHEMA_UI_DIAGNOSTICS`: rustc's diagnostics (`COMPILE_FAIL`) |

`workspace-graph.json` is generated with the BUCK files from `cargo metadata --all-features`
and checked by `regenerate.sh --check`: every package of the resolution with its normal
dependencies on any target, and for a workspace member its directory and binaries. Under Cargo
a test reads it from here.

A program that must fail to compile is a target compatible only with
`//buck2:compile-fail-case`; `compile_fail_diagnostics` in `defs.bzl` builds its `[diag.txt]`
in a configuration that adds that constraint, so `buck2 build //...` skips the program itself.

cleat's build identity across Git ref updates (`build_metadata`) uses Cargo as the program under test
rather than to reach the tree: it runs the toolchain's `cargo` on throwaway crates of its own, offline,
as other tests run `git` or `python3`.

[remote-steps.md](remote-steps.md) says, for every test target, whether it could run as a
remote execution step, and what each one that cannot needs.

Which tests a change can affect (what a staging batch, or a pull request labelled `ci:full`, runs):

```sh
buck2/affected_tests.py "$(git merge-base origin/main HEAD)" HEAD
buck2/affected_tests.py --all     # every test target Buck runs
buck2/affected_tests.py --build "$(git merge-base origin/main HEAD)" HEAD   # every target, as buck2.yml builds
```

prints the test targets the change can affect. Buck hashes every target of both commits
(attributes and source contents, unconfigured, so for every platform); the tests above a target
whose hash differs are selected. A crate that gains a dependency selects its own tests and those
above it, a third-party bump what uses that library, and a file no target holds nothing. No list
of paths is kept. The script adds what the hash leaves out: the code of a changed file that a
rule loads, a source's mode, a `PACKAGE` file. Four things still select everything: the Buck2
binary's pin, a different value in Buck's configuration (the prelude's pin included), the
execution platform, and a base commit Buck cannot load. A change to `lint.py` selects every
target Clippy checks, and one to `platform_tests.py` or `lint.py` all of macOS's and Windows'
selection, since they run those targets.

A run takes about ten seconds: it writes the base commit to a temporary directory and starts a
Buck daemon there. A tool the build names by path rather than by target would be missed, so make
it an input: `toolchains//:cxx` takes `wasm32/wasm-ld` that way, and `toolchains//:rust` carries
`rust-toolchain.toml`'s channel.

Inside a Cleat session, run Buck from an environment without the session's `CLEAT_*`
variables (a new daemon inherits them; `cleat/CLAUDE.md`):
`buck2 kill; env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR buck2 test ...`.

## CI gates

`buck2.yml` runs these; each runs locally as written.

```sh
buck2/lint.py fmt                                  # rustfmt, one cached check per crate; --fix rewrites
buck2/lint.py clippy //cleat: //flotilla:flotilla-core  # Clippy, -D warnings; Buck patterns or @file
buck2/lint.py graph                                # what Clippy would build; fails if it links anything
buck2/affected_tests.py --rust "$(git merge-base origin/main HEAD)" HEAD   # what Clippy checks on a PR
buck2/platform_tests.py macos --base origin/main   # what the macOS job would run; --run runs it
buck2/ci_usage.py --pr 5009                         # CI wall time and runner minutes per commit
```

- **Test**: the Linux tests run once per staging batch, not on a pull request unless it is
  labelled `ci:full`. `linux_test.py` decides that, says against what commit, and reports which
  targets failed and which of the batch's pull requests can affect them
  (`flotilla/docs/staging-lane.md`, "The Linux tests"). When they run, the select job splits the tests a change can affect into jobs that run side by
  side, each building only what its own tests need, and `Test`, the required check, passes when
  all of them have ("The Linux test jobs" below).
- **Format**: `<pkg>-rustfmt`'s `[check]` runs the stable toolchain's rustfmt over the crate's
  target roots with its project's `rustfmt.toml`. Every project formats on stable (#5004).
- **Clippy**: the prelude's `[clippy.txt]` of every library, binary and test target. Each
  target carries its crate's `[lints]` (or the workspace's) and Cargo's `--check-cfg`, so
  rustc and Clippy warn as under Cargo, and its project's `clippy.toml`
  (`clippy_configuration`). binnacle's libraries also build `[doc]` with `-D warnings`.
  Clippy reads its dependencies' metadata, which Buck makes with `rustc check`; only proc
  macros, build scripts and what those use are built in full, for the host. So a crate's
  compile-time attributes must not name a built program with `$(location)`: that linked 39
  programs, with every library below them, to lint the tests that name them (#5257).
  `lint.py graph` (in the generated files job) fails when one does. A library is linted twice,
  alone and with its unit tests: only the first reports code that nothing but a test uses
  (`dead_code`, unused imports) and code under `cfg(not(test))`.
- **Doctests**: a library with doctests (a code block in its sources) has `doctests = True`;
  `buck2 test` of the library runs them, and `affected_tests.py` selects it.
- **Feature variants**: a crate built with other features than the tree's resolution is a
  second set of targets, `<pkg>--<variant>-...` (`VARIANTS` in `gen_first_party.py`): cleat
  without Ghostty VT, jackstay without backends, jackstay-net with VP9,
  rigging-http-client without TLS, Tender's SSH Cleat proof, and drydock with a tools image
  named at compile time. A variant can be limited to some platforms and some tests.
- **macOS and Windows**: `platform_tests.py` holds, per OS, the Clippy, build and test
  selection (`PLATFORMS`): only what differs there, since Linux checks every crate. It is
  narrowed on a pull request to what the change can affect. A `(target, [filters])` entry runs
  only the named tests. Give a new entry a reason it differs by system, and keep the system
  code in a small crate low in the graph: an entry that builds the daemon costs macOS ten minutes.
- **Repository checks**: the Git boundary (Format), and flotilla's crate boundaries
  (`flotilla/ci/boundaries/check.py`) and rigging's project dependencies (generated files).

## The Linux test jobs

`buck2/test_shards.py plan` splits the selected tests by what each took in earlier runs (#5292).
A job's expected time is its tests' plus the building they need, which its tests share, over four
cores, so tests over one expensive library stay together. It takes the fewest jobs that each end
within 15 minutes of building and testing (`GOAL`), at most 6 (`MAX_SHARDS`), so a small change
runs in one. A staging batch, a pull request, a push to main and a manual run all split the same way. The select
job's summary shows the split. With the `ci:full` label a pull request runs every Linux test,
which a change to the split itself wants: it alters no target, so it selects none.

- **A new test** needs no listing. Until a run has timed it, it counts as 20 seconds.
- **A slow test** finds its place by itself: each run records the time of every test that passed
  and of every target it built, as the mean of the earlier time and its own, so the next split
  makes room for it. One test target cannot be split: when it alone passes 5 minutes, shard it
  (`TEST_SHARDS`, above).
- **A sharded test binary's tests** are timed one by one too (`cases` in the times file), and
  `buck2/rust_shard.py` deals them to its shards by those times. Every job of a run deals from the
  plan's file, so each test runs in exactly one shard.
- **The times** are the `linux-target-times` artifact each run's `Test` job uploads. A split reads
  the newest five of any branch. Without them every test counts alike: the jobs are uneven, and
  still run everything.
- **System packages**: a job installs only those its tests need. `SYSTEM` in `test_shards.py`
  names them by a target that needs them, so a test above that target gets them. A new
  dependency on the host goes there, or the job that builds it fails.
- **Targets no test needs** (examples, release variants) are built by one of the jobs.

`Test` fails when a test job failed, was cancelled or never started. GitHub's "Re-run failed
jobs" reruns those and `Test` alone, on the same split; for a staging batch, a job then runs
only the tests that failed in it. The jobs are named
`Buck2: tests <n> (<projects>)`, and `<n>`'s targets are in the run's `linux-test-plan` artifact.
To list the ones that did not pass:

```sh
gh api --paginate "repos/flotilla-org/flotilla/actions/runs/$run/jobs?per_page=100" --jq \
  '.jobs[] | select((.name | startswith("Buck2: tests ")) and .status == "completed" and .conclusion != "success" and .conclusion != "skipped") | .name'
```

To see a split without running it:

```sh
base=$(git merge-base origin/main HEAD)
buck2/affected_tests.py "$base" HEAD > /tmp/tests.txt
buck2/affected_tests.py --build "$base" HEAD > /tmp/targets.txt
buck2/test_shards.py times --out /tmp/times.json      # needs gh
buck2/test_shards.py plan --tests /tmp/tests.txt --targets /tmp/targets.txt --times /tmp/times.json --out /tmp/plan.json
```

## Release builds

```sh
buck2 build -c flotilla.release=true -c flotilla.tree_commit=$(git rev-parse HEAD) \
  -c flotilla.tree_dirty=false -c flotilla.incremental=false //flotilla:flotilla-bin-flotilla
```

builds Cargo's release profile, stamped with the commit, which also leads the binaries' build
id (`wire=<commit[:12]>+<digest>`). `flotilla/ci/fleet-candidates/build-candidate.sh` builds a
candidate this way, with `tree_dirty=false` (its checkout is fetched and cleaned), adding
`-c flotilla.ghostty_zig_target=x86_64-linux-gnu.2.36 -c flotilla.ghostty_shared=true` on Linux,
where Cleat loads `lib/libghostty-vt.so.0` as the guest tools declare. Elsewhere Cleat links
libghostty-vt statically. `//cleat/ghostty:terminfo` is its terminfo.

## rust-analyzer

```sh
rustup component add rust-src rust-analyzer
buck2/rust-project.sh                  # or: buck2/rust-project.sh //cleat/...
```

writes `rust-project.json` (ignored by Git) for the given patterns, with every first-party
crate's tests and the build-script outputs Buck generates. Point the editor at it with
`"rust-analyzer.linkedProjects": ["rust-project.json"]`. For diagnostics on save, use
`"rust-analyzer.check.overrideCommand": ["rust-project", "check", "--use-clippy=false", "$saved_file"]`
(the toolchain declares no Clippy, so the default Clippy check finds no diagnostics file).
Regenerate after adding a crate or a dependency; editing sources needs nothing.

What a trial on `//flotilla/...` (827 crates; about a second to generate) showed:

- rust-analyzer's own analysis reports an edit's type error at the right line, with
  build-script outputs (`OUT_DIR`, `include!`) and renamed dependencies resolved.
- A library's `#[cfg(test)]` modules are analysed as part of the library crate, which has no
  dev-dependencies, so their imports from dev-dependencies were reported unresolved
  (thousands of reports). The script now leaves `cfg(test)` to the `-unittest` crate; those
  modules read as inactive in the library, and their errors come from the check on save.
- The check on save builds every target owning the saved file and returns rustc's
  diagnostics in about seven seconds for a crate already built. A hard error in a library
  fails the check outright (its dependent test targets cannot build, so their diagnostics
  file is missing); warnings and errors in tests and binaries come back as expected.

## Settings

`.buckconfig`'s `[flotilla]` section:

- `tree_commit`, `tree_dirty`: the stamps above.
- `release = true`: Cargo's release profile (`toolchains/BUCK`).
- `ghostty_zig_target`: libghostty-vt's Zig target; empty is the host's.
- `ghostty_shared = true`: Cleat links libghostty-vt's shared library (`cleat/ghostty/BUCK`).
- `incremental = true`: rustc's incremental cache for first-party crates, as Cargo's dev
  profile uses. Such actions run only locally and are not cached remotely; a
  remote-execution build sets `-c flotilla.incremental=false`. The action cache below turns
  it off as well, but for the crates in `incremental_crates` (`buck2/cache.sh editing`).
- `action_cache` and `cache_salt`: set by `buck2/cache.sh`, below.

Remote execution is not configured; actions run on the host.

## Timing and the action cache

`buck2/timing.py` shows where a build's time went: for each build and test command since a
given time (or the last one), its command line, how many actions ran and how many came from
the cache, its critical path (`buck2 log critical-path`) and the slowest actions
(`buck2 log what-ran`). `buck2.yml` runs it after each build and test, on Linux, macOS and
Windows, and uploads the event logs as the run's `buck2-event-logs-*` artifacts; the staging
lane prints it into each build's log and keeps the event logs beside it. Any event log reads
back with `buck2 log critical-path <file>` or `buck2 log what-ran <file>`.

A Buck2 daemon remembers what it built only while it runs: a fresh daemon (a CI runner, the
lane's next container) rebuilds every action. `buck2/cache.sh start --dir DIR` runs a
bazel-remote server on loopback over DIR and writes `~/.buckconfig.d/flotilla-action-cache`,
which turns on the action cache of the tree's execution platform (`//buck2/platforms:host`,
`buck2/platforms/cache.bzl`): every action still runs locally, but is first looked up in the
cache, and what it builds is written there. `buck2/cache.sh stop --dir DIR` stops it. Start it
before the first `buck2` command, since a daemon reads the cache's address when it starts.

An action's key is its command line, environment and inputs; the host's rustc, C compiler and
system libraries are not inputs. So the cache's owner passes them as a salt (`--salt`,
`--salt-file`: the toolchain pin, the image, its packages), which goes into every action's key:
another toolchain misses instead of reusing a different compiler's output. Under the cache,
rustc's incremental mode is off, as its actions are never cached, except for the crates
`buck2/cache.sh editing` names.

The staging lane (`flotilla/scripts/staging-lane/build-generation`) keeps the cache in its work
directory, and its server runs in the build's container. CI's Linux test jobs, where they have no
shared cache (below), restore main's from GitHub's Actions cache (keyed by the salt) to `/mnt`
and save none, as the repository's caches share 10 GB, and build only the targets the change can
affect (`buck2/affected_tests.py --build`, by the rules that select the tests). On a push to main or a
manual run (not `staging`, which reads main's) the `Buck2: action cache` job, which nothing waits for, builds `//...`, saves the next
one when it passes and drops the older ones on its ref. The test jobs install different system
packages and share one cache, so its salt names what installing all of them would give
(`packages` of `buck2/action-cache`). CI passes `--upload-limit 24`: an action whose outputs pass 24 MiB (most
test binaries, the binaries' links, the staticlibs, the largest rlibs) is not written, which
keeps what a `//...` build reads and writes to about 3.7 GiB. Each save carries the restored
entries forward, so CI's `--max-size 5` is what a saved cache comes to once main has moved
(4.6 GiB in the Actions cache). bazel-remote evicts least recently used first, and a build's
lookups and writes make their entries newer than any it does not touch, so a cap above one
build's 3.7 GiB evicts only entries that build never used.

The Linux Clippy job keeps a smaller cache of its own (`buck2/action-cache`): `buck2-clippy-cache-*`,
at most 2 GiB, saved by pushes to main and read by pull requests. A full set is under 1 GiB;
the rest is room, since a push looks up only what it affects and bazel-remote evicts the least
recently used. It holds the `rustc check`
metadata Clippy reads, the proc macros and the build scripts' output, and
`//cleat/ghostty:ghostty-vt-install`, which Cleat's build script needs. It holds no Clippy
result: the prelude never uploads one. A push writes what its own change affects, so a cache
begun by a new salt (a new runner image, say) fills over the pushes that follow; a change to
the toolchain lints every target and so fills it at once.

### The shared cache

With the repository secret `BUCK2_CACHE_AUTHORIZATION` set, the Linux jobs use one shared cache
instead (#5290): `buck2/cache.sh remote --address grpcs://HOST:PORT` writes the same config for a
server that runs elsewhere, any that speaks the Remote Execution cache protocol over gRPC. A push
to main writes to it as it builds; every other run only reads, needs no password, and is given
none. The secret is the authorization header's whole value (`Basic ` and the base64 of
`user:password`), and only the step that starts Buck2's daemon has it. The daemon's build actions
inherit its environment, so on main they could read it.

Without the secret, or when the server doesn't answer the first question put to it, the jobs use
GitHub's Actions cache as above, and the job summary says so. The question is asked again for up
to 30 seconds, and the warning says how far the last try came (name lookup, connecting, TLS). No run saves that cache while the
shared one is in use, so GitHub's copy ages, and goes after a week unread. After the first
question `buck2/cache_guard.py` watches: Buck2 fails a build whose found output it cannot fetch,
and nothing in it ends the wait for a server that hangs. The guard then runs the command from the
start without a cache.

The server must answer writes quickly, since a build sends a thousand at once. bazel-remote checks
the password on every write, so its hash must be a cheap one: at bcrypt's cost 14, which
`caddy hash-password` uses by default, a check takes about a second, no write of a build is answered
for minutes, and the guard leaves the cache with nothing stored (#5380). Use cost 5
(`htpasswd -nB -C 5 writer`) and a long random password. `cache.sh remote` times a write first
and only reads when one takes over 200 ms longer than a lookup. A job that may write, ran actions
the cache takes and stored none ends with a warning (`buck2/timing.py --cache`).

There is no upload limit, and builds do not fetch what nothing here reads
(`materializations = deferred_skip_final_artifacts`): a test's binary is fetched when the test
runs. A step that reads a build's output itself, or copies it with `--out`, passes
`--materializations all`, as `buck2/lint.py` does.

A genrule's output is uploaded only with a label that prefers local execution
(`labels = ["large_copy"]` is the prelude's one), as `ghostty-vt-install` and the Quint graphs and
traces have. A C compile is uploaded only with `allow_cache_upload`, which `third_party.bzl` sets for
the crates' C (SQLite). Set either only where the inputs are declared, or named by the salt.

#### In a crew vessel

`buck2/cache.sh crew` turns the shared cache on in a vessel, for reading; it needs no password. The
`Buck2: crew cache` job fills it on each push to main: it builds `//...` in the crew image's own
layers (`buck2/crew_image.py`) at a vessel's path, `/workspace/flotilla`, so both reach the same salt
from the same inputs, and marks the salt when the build passes. A vessel that differs, with its
checkout at another path (a convoy of one repository may have it at `/workspace`) or an image older or
newer than main's layers, has another salt, finds no mark, and builds as it would without the cache.

A crate that comes from the cache was compiled without rustc's incremental state, and so is one
compiled after an edit. Name the crates you edit, and the one whose tests you run after each edit:

```bash
buck2/cache.sh editing flotilla-daemon flotilla-crew   # replaces the last list; none clears it
```

An edit to `flotilla-daemon` then rebuilds in about 30 seconds rather than three minutes. When a build
fails for want of an output it cannot fetch, `buck2/cache.sh stop && buck2 kill` goes on without the
cache.

The salt names the checkout's path because outputs name it: the prelude compiles
`CARGO_MANIFEST_DIR` and `OUT_DIR` as absolute paths. `CARGO_MANIFEST_DIR` is the crate's
directory in the checkout (`$(location :<crate>.Cargo.toml)/..`, the generated `export_file` of
its `Cargo.toml`), not the prelude's default, the crate's source links in buck-out: only running
a compile makes those, so a test, or a testkit, taken from the cache found no fixtures there
(#5069).

```bash
buck2/cache.sh start --dir ~/.cache/flotilla-buck2 --salt-file rust-toolchain.toml
buck2 build //flotilla:flotilla-bin-flotilla
buck2/cache.sh stop --dir ~/.cache/flotilla-buck2
```
