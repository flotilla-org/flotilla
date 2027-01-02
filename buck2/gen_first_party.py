#!/usr/bin/env python3
"""Write one BUCK file per project for its first-party Rust crates (#4884).

Run through buck2/regenerate.sh, which supplies the inputs. Reads `cargo
metadata` and writes, for every workspace member, for x86_64-unknown-linux-gnu:

- a `rust_library` (or proc macro) for its library target, named after the
  package;
- a `rust_binary` per binary target, `<package>-bin-<bin>`;
- a `rust_test` per test Cargo runs: `<package>-unittest` for the library's
  unit tests, `<package>-bin-<bin>-unittest` for a binary's, and
  `<package>-test-<name>` per integration test;
- for a build script, a `rust_binary` of it and a `buildscript_run` of it,
  whose rustc flags and OUT_DIR feed every target of the package.

One package per project (flotilla/BUCK, cleat/BUCK, ...) rather than per crate,
because crates `include_str!` files elsewhere in their project (docs/,
stdlib/, ci/), and Buck sources must sit in the package.

Build scripts are hermetic: each runs in a directory holding only its
declared inputs (its crate's files, plus BUILDSCRIPT_INPUTS below), laid out
as in the tree, so `../../stdlib` from a crate resolves as it does under
Cargo. Build scripts that read Git or call Cargo take those values from Buck
instead (BUILDSCRIPT_ENV), as FLOTILLA_TREE_COMMIT does for Docker builds.

Usage: gen_first_party.py meta.json renames.json meta-all-features.json
"""
import collections
import glob as globmod
import json
import os
import re
import subprocess
import sys
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The tree's `[env]` from .cargo/config.toml. Cargo sets it for build scripts
# and for the processes `cargo test` runs; tests get it here through run_env.
# LIBSQLITE3_FLAGS is read by libsqlite3-sys's build script, which Buck
# replaces with a fixup: check the fixup carries the same flags.
CARGO_ENV = tomllib.load(open(os.path.join(ROOT, ".cargo", "config.toml"), "rb")).get("env", {})
SQLITE_FIXUP = os.path.join(ROOT, "third-party", "fixups", "libsqlite3-sys", "fixups.toml")
for flag in CARGO_ENV.get("LIBSQLITE3_FLAGS", "").split():
    flag = flag if flag.startswith(("-D", "-U")) else "-D" + flag
    if '"%s"' % flag not in open(SQLITE_FIXUP).read():
        sys.exit("%s: LIBSQLITE3_FLAGS in .cargo/config.toml has %s; add it to the fixup's preprocessor_flags" % (SQLITE_FIXUP, flag))
# cleat/targets.bzl's ConPTY archive is the pin cleat/tools/conpty.toml makes.
CONPTY_PIN = tomllib.load(open(os.path.join(ROOT, "cleat", "tools", "conpty.toml"), "rb"))["conpty"]
_conpty_targets = open(os.path.join(ROOT, "cleat", "targets.bzl")).read()
for _key, _name in (("package", "CONPTY_PACKAGE"), ("version", "CONPTY_VERSION"), ("sha256", "CONPTY_SHA256")):
    if f'{_name} = "{CONPTY_PIN[_key]}"' not in _conpty_targets:
        sys.exit(f"cleat/targets.bzl: {_name} must be cleat/tools/conpty.toml's {_key}, {CONPTY_PIN[_key]}")
# flotilla/targets.bzl's tcmalloc is the one flotilla-heap's build.rs makes for Cargo.
_heap = os.path.join(ROOT, "flotilla", "crates", "flotilla-heap")
_heap_build = open(os.path.join(_heap, "build.rs"), encoding="utf-8").read()
_heap_target = open(os.path.join(ROOT, "flotilla", "targets.bzl"), encoding="utf-8").read().partition("def _tcmalloc_target")[2].partition("\ndef ")[0]
_heap_src = os.path.join(_heap, "gperftools", "src")
if sorted(re.findall(r'"([\w/-]+\.cc)"', _heap_build)) != sorted(
        os.path.relpath(f, _heap_src).replace(os.sep, "/") for f in globmod.glob(os.path.join(_heap_src, "**", "*.cc"), recursive=True)):
    sys.exit("flotilla-heap's build.rs must compile every .cc file in gperftools/src, as flotilla/targets.bzl does")
_heap_replaced = lambda text, opening: re.search(re.escape(opening) + r"\[([^\]]*)\]", text)[1]
if (sorted(re.findall(r'\.define\("(\w+)", None\)', _heap_build)) != sorted(re.findall(r'"-D(\w+)"', _heap_target))
        or _heap_replaced(_heap_build, "REPLACED: [&str; 9] = ") != _heap_replaced(_heap_target, "for function in ")):
    sys.exit("flotilla/targets.bzl: tcmalloc-minimal must have the defines and functions of flotilla-heap's build.rs")
TEST_ENV = {name: value for name, value in CARGO_ENV.items() if isinstance(value, str) and name != "LIBSQLITE3_FLAGS"}
# The opt-levels Cargo's profiles give a member. The dev profile's go to its library alone and
# apply in dev builds only, the release profile's to its library and programs in release builds
# (dev_opt_level and release_opt_level in defs.bzl).
PROFILES = tomllib.load(open(os.path.join(ROOT, "Cargo.toml"), "rb"))["profile"]
DEV_OPT_LEVELS, RELEASE_OPT_LEVELS = (
    {name: settings["opt-level"] for name, settings in PROFILES[profile]["package"].items() if name != "*" and "opt-level" in settings}
    for profile in ("dev", "release"))
meta = json.load(open(sys.argv[1]))
renames = json.load(open(sys.argv[2]))
meta_all = json.load(open(sys.argv[3]))
everything = meta_all["packages"]
pk = {p["id"]: p for p in meta["packages"]}
for extra_pkg in everything:
    pk.setdefault(extra_pkg["id"], extra_pkg)
ws = set(meta["workspace_members"])
res = {n["id"]: n for n in meta["resolve"]["nodes"]}

# --- per-crate configuration ---------------------------------------------------

# Features beyond the default resolution, as the release builds pass them.
EXTRA_FEATURES = {"cleat": ["ghostty-vt"]}
# Native libraries a crate links that Buck builds, by the feature that links them.
EXTRA_DEPS = {"cleat": {"ghostty-vt": ["//cleat/ghostty:ghostty-vt"]}}
# Dependencies a crate has on one platform whatever its features, which its
# build script provides under Cargo: on Windows, Cleat's bundled ConPTY, staged
# beside every executable that links it (cleat/targets.bzl, ADR 0006).
PLATFORM_DEPS = {
    "cleat": {"windows": ["//cleat:conpty-runtime"]},
    "flotilla-heap": {"linux": ["//flotilla:tcmalloc-minimal"]},
}

# Feature variants CI checks beside the tree's own resolution, as Cargo's
# `--features` and `--no-default-features` runs did: each is a copy of the
# package's targets, `<package>--<variant>...`, with features removed from or
# added to every platform's, and the optional dependencies those enable.
# `platforms` limits a variant to the hosts that have what it links; `tests`,
# when given, names the only tests it has (`unittest` for the unit tests);
# `buildscript_env` sets variables for its build script; `link_search` gives
# its executables a platform's library directories, where its build script
# finds a system library outside the tree (the prelude keeps a build script's
# search path only inside its out dir); `deps` names the variant it takes of
# another package here, whose own features Cargo would drop for the platform.
VARIANTS = {
    "cleat": {"no-vt": {"remove": ["ghostty-vt"]}},
    # As a browser or a phone builds them (//cleat:client-wasm32 and -ios): without
    # local images, nor the packets that only older daemons speak.
    "cleat-client": {"no-local-images": {"remove": ["local-images", "packets"], "deps": {"cleat-protocol": "no-local-images"}}},
    "cleat-client-web": {"no-local-images": {"deps": {"cleat-client": "no-local-images", "cleat-protocol": "no-local-images"}, "tests": []}},
    "cleat-protocol": {"no-local-images": {"remove": ["local-images", "packets"]}},
    "cleat-view": {"no-local-images": {"deps": {"cleat-protocol": "no-local-images"}, "tests": []}},
    "cleat-view-wasm": {"no-local-images": {"deps": {"cleat-protocol": "no-local-images", "cleat-view": "no-local-images"}, "tests": []}},
    "cleat-view-wasm-host": {"no-local-images": {"deps": {"cleat-view-wasm": "no-local-images"}, "tests": []}},
    # The second version of the part its tests load.
    # And of drydock's reference provider as a file.
    "drydock-reference": {"second": {"add": ["second"], "tests": []}},
    "drydock-part-reference": {"second": {"add": ["second"], "deps": {"drydock-reference": "second"}, "tests": []}},
    "rigging-part-echo": {"second": {"add": ["second"], "tests": []}},
    # Exercise Core alone without wgpu. World and its clients share the resident target.
    "prism-core": {"cpu": {"remove": ["resident"]}},
    # The minimal renderer has no scene producers. Test their interactions separately.
    "prism-world": {
        "performance": {"add": ["performance"], "tests": ["composition", "circuit", "swell"]},
        # The GPU tests (#[ignore]d), which //prism:dx12-gpu runs on WARP by hand (#5404).
        "gpu": {"add": ["performance", "surface-map", "lakeside-shaders"], "platforms": ["windows"], "tests": ["unittest"]},
        # What the overview takes of it in the app: with no optional part, then with any of them.
        "rehearsal": {"add": ["rehearsal"], "platforms": ["linux", "macos"], "tests": ["unittest"]},
        "overview": {"add": ["rehearsal", "surface-map", "equipment"], "platforms": ["linux", "macos"], "tests": []},
    },
    "prism-panels": {"study": {"add": ["study"], "platforms": ["linux", "macos"], "tests": [], "deps": {"prism-world": "overview"}}},
    # The overview as `wheelhouse-ffi`'s variants take it: alone, and with its
    # world pages, its control panel, or both. Only a Mac uses the pages.
    "prism-overview": {"rehearsal": {"add": ["rehearsal"], "platforms": ["linux", "macos"], "tests": ["unittest"],
                                     "deps": {"prism-world": "rehearsal"}}} | {
        name: {"add": ["rehearsal", *features], "platforms": platforms, "tests": ["unittest"],
               "deps": {"prism-world": "overview", "prism-panels": "study"}}
        for name, features, platforms in (
            ("pages", ["world-pages"], ["macos"]), ("controls", ["control-study"], ["linux", "macos"]),
            ("pages-controls", ["world-pages", "control-study"], ["macos"]))
    },
    "jackstay": {"no-backend": {"remove": ["backend-linux", "backend-macos", "backend-windows"]}},
    # libvpx from Homebrew on macOS (`brew install libvpx`).
    "jackstay-net": {"vp9": {"add": ["vp9"], "platforms": ["linux", "macos"],
                             "link_search": {"macos": ["/opt/homebrew/lib"]}}},
    # Built and linted only: third-party features are the tree's, so reqwest
    # keeps rustls (without a provider) and the local client would panic in a
    # test, as it never does in a Buck build, where `tls` is always on.
    "rigging-http-client": {"no-default": {"remove": ["default", "tls"], "tests": []}},
    # As a browser or a phone builds it (//rigging:tender-client-wasm32 and -ios).
    "tender-client": {"no-local": {"remove": ["default", "local", "tokio-hub"], "add": ["browser"],
                                   "deps": {"tender-hub": "no-local", "tender-protocol": "no-local", "tender-types": "no-local"}}},
    "tender-hub": {"no-local": {"deps": {"tender-protocol": "no-local", "tender-types": "no-local"}, "tests": []}},
    "tender-protocol": {"no-local": {"deps": {"tender-types": "no-local"}, "tests": []}},
    "tender-types": {"no-local": {"remove": ["default", "local"], "tests": []}},
    # The real-SSH Cleat proof (rigging-tender-ssh-cleat.yml before #5004).
    "tender": {"ssh-cleat-proof": {"add": ["ssh-cleat-proof"], "platforms": ["linux"], "tests": ["ssh_cleat"]}},
    # A tools image named at compile time, as a release names the published one.
    "drydock": {"tools-image-fixture": {
        "buildscript_env": {"DRYDOCK_TOOLS_IMAGE": "registry.example/test/drydock-tools@sha256:" + "a" * 64},
        "tests": ["cli"],
    }},
    # The overview's panels, which only the optional Prism client
    # (//wheelhouse:wheelhouse-prism, a Mac's) calls.
    "wheelhouse-ffi": {"prism": {"add": ["prism"], "platforms": ["linux", "macos"], "tests": ["unittest", "overview_allocations"],
                                 "deps": {"prism-overview": "rehearsal"}}} | {
        # native/build.sh's WHEELHOUSE_PRISM_PAGES and WHEELHOUSE_PRISM_CONTROLS.
        f"prism-{name}": {"add": features, "platforms": platforms, "tests": [], "deps": {"prism-overview": name}}
        for name, features, platforms in (
            ("pages", ["world-pages"], ["macos"]), ("controls", ["prism-controls"], ["linux", "macos"]),
            ("pages-controls", ["world-pages", "prism-controls"], ["macos"]))
    },
}
# Crates whose build script's link directives Buck replaces with EXTRA_DEPS.
BUILDSCRIPT_LINKS_BY_BUCK = {"cleat"}
# Crates whose build script only compiles C++, which a target in PLATFORM_DEPS does instead. The
# prelude's wrapper of a build script's compiler needs Python 3.12, and releases build with 3.11.
BUILDSCRIPT_BY_BUCK = {"flotilla-heap"}
# Executables get the shared C libraries they link beside them, as Cargo's
# build scripts stage them on Windows (ghostty-vt.dll, conpty.dll): the
# prelude does so for a statically linked Rust executable only when asked.
RUNTIME_SHARED_LIBS = '\n    runtime_dependency_handling = "symlink",'
# A binary's link arguments by platform, which its build script gives Cargo
# (`cargo:rustc-link-arg-bin`, which the prelude does not read): Cleat's
# daemon needs an 8 MiB main-thread stack on Windows (cleat's build.rs).
BIN_LINK_ARGS = {("cleat", "cleat"): {"windows": ["-Clink-arg=/STACK:8388608"]}}

# Programs a release links with everything below them optimized as one (release_lto in defs.bzl):
# drydock's agent, which is sent to every vessel (#6186).
RELEASE_LTO = {("drydock-agent", "drydock-agent")}

# Files a build script reads beyond its own crate, tree-relative. Each is a
# declared input of that script's run, so editing it reruns the script.
BUILDSCRIPT_INPUTS = {
    "cleat": ["cleat/tools/conpty.toml", "cleat/tools/conpty-LICENSE.txt"],
    "drydock-part": ["drydock/crates/drydock-protocol/src/**"],  # hashed into the interface's name
    "flotilla-resources": ["Cargo.lock", "flotilla/stdlib/image-layers/**"],
    "wheelhouse-arrangement-oracle": ["wheelhouse/native/src/**", "wheelhouse/crates/wheelhouse-ffi/include/**"],
    "wheelhouse-glyph-cache": ["wheelhouse/native/src/**"],
}

# Files a crate's tests read at run time through paths the generator cannot
# see (computed rather than literal), project-relative.
TEST_INPUTS = {
    "drydock-host": ["tools/**"],  # `python3 -m unittest discover -s tools`
    "flotilla-fake-forge": ["crates/flotilla-forgejo-providers/src/fixtures/**"],
    # tests/image/corpus.txt names them
    "wheelhouse-ffi": ["data/logo.ico", "data/NotoColorEmoji.ttf"],
    "xtask": ["apps/macos/bundle/**"],
}

# Every example is a `<package>-example-<name>` binary and every bench a
# `<package>-bench-<name>` one, as `cargo test` builds examples and
# `cargo clippy --all-targets` checks both; a test that runs an example names
# it in TEST_RUN_ENV.

# Integration tests that take minutes, and how many tests side by side to run
# each as (sharded_rust_test in defs.bzl). CI ends a test at 15 minutes; keep
# each shard under 5 (buck2/README.md).
TEST_SHARDS = {"flotilla-daemon-test-integration": 8}

# What a crate's tests run or read that Cargo would find by running Cargo or
# through its target/ layout: another package's binary, an example, a static
# library, the workspace's dependency graph. Each is a dependency of the
# crate's tests, its path in the named variable when they run; under Cargo
# the variable is unset and the test falls back to Cargo's way.
WORKSPACE_GRAPH = {"FLOTILLA_WORKSPACE_GRAPH": "$(location //buck2:workspace-graph.json)"}
# The agent's own tests run it packed too, as it is sent.
PACKED_AGENT = {"DRYDOCK_TEST_PACKED_AGENT_BIN": "$(location //drydock:drydock-agent-packed-test)"}
DRYDOCK_AGENT = {"DRYDOCK_TEST_AGENT_BIN": "$(location //drydock:drydock-agent-bin-drydock-agent)"}
# Run-time variables left out on a platform whose build lacks the program
# they name: drydock's agent is a Unix program, which Windows's drydock-host
# tests never start; a WebAssembly component's linker is a shell script
# (toolchains/wasip3); and a packed program is Linux's.
RUN_ENV_NOT_ON = {
    "DRYDOCK_TEST_AGENT_BIN": ["prelude//os:windows"],
    "DRYDOCK_TEST_PACKED_AGENT_BIN": ["prelude//os:macos", "prelude//os:windows"],
    "DRYDOCK_TEST_PART_WASM": ["prelude//os:windows"],
    "DRYDOCK_TEST_PART_WASM_SECOND": ["prelude//os:windows"],
    "RIGGING_PART_ECHO_WASM": ["prelude//os:windows"],
    "RIGGING_PART_ECHO_WASM_SECOND": ["prelude//os:windows"],
    "RIGGING_TEST_UNPACKER": ["prelude//os:macos", "prelude//os:windows"],
}
TEST_RUN_ENV = {
    "binnacle-cli": WORKSPACE_GRAPH,
    "binnacle-described-http": WORKSPACE_GRAPH,
    "binnacle-ffi": {"BINNACLE_FFI_STATICLIB": "$(location :binnacle-ffi[staticlib])"},
    "binnacle-integration-tests": {"BINNACLE_TABLES_EXAMPLE": "$(location :binnacle-integration-tests-example-binnacle-tables)"},
    # cleat's vt test looks in this directory at the path it was compiled with,
    # so the shared action cache must bring it here (cache.sh, materializations).
    "cleat": {"CLEAT_GHOSTTY_PREFIX": "$(location //cleat/ghostty:ghostty-vt-install)"},
    "cleat--no-vt": {},
    "drydock": DRYDOCK_AGENT | {
        "DRYDOCK_TEST_HOST_BIN": "$(location :drydock-host-bin-drydock-host)",
        "DRYDOCK_TEST_PART": "$(location :drydock-part-reference[cdylib])",
        "DRYDOCK_TEST_PART_WASM": "$(location :drydock-part-reference-wasm)",
    },
    "drydock-agent": PACKED_AGENT,
    "drydock-host": DRYDOCK_AGENT | {
        "DRYDOCK_TEST_PART": "$(location :drydock-part-reference[cdylib])",
        "DRYDOCK_TEST_PART_SECOND": "$(location :drydock-part-reference--second[cdylib])",
        "DRYDOCK_TEST_PART_WASM": "$(location :drydock-part-reference-wasm)",
        "DRYDOCK_TEST_PART_WASM_SECOND": "$(location :drydock-part-reference-second-wasm)",
    },
    "rigging-part-echo": {
        "RIGGING_PART_ECHO": "$(location :rigging-part-echo[cdylib])",
        "RIGGING_PART_ECHO_SECOND": "$(location :rigging-part-echo--second[cdylib])",
        "RIGGING_PART_ECHO_WASM": "$(location :rigging-part-echo-wasm)",
        "RIGGING_PART_ECHO_WASM_SECOND": "$(location :rigging-part-echo-second-wasm)",
    },
    "flotilla": WORKSPACE_GRAPH,
    "flotilla-connector-claude-code": {
        "CLAUDE_CODE_RECORDINGS": "$(location //fearnought:claude-code-recordings)/crates/conversation-events/fixtures/claude-code",
    },
    "flotilla-daemon": {
        "FEARNOUGHT_TEST_BIN": "$(location //fearnought:fearnought-bin-fearnought)",
        "FEARNOUGHT_TEST_FEEDER_BIN": "$(location //fearnought:fearnought-bin-fearnought-test-feeder)",
        "FEARNOUGHT_TEST_FEEDERS": "$(location //fearnought:feeders)/feeders",
        "DRYDOCKD_TEST_BIN": "$(location //drydock:drydock-bin-drydockd)",
        "DRYDOCK_TEST_HOST_BIN": "$(location //drydock:drydock-host-bin-drydock-host)",
    },
    "flotilla-drydock": DRYDOCK_AGENT,
    "flotilla-schema": {"FLOTILLA_SCHEMA_UI_DIAGNOSTICS": "$(location :flotilla-schema-compile-fail)"},
    # portholed's end-to-end test drives the CLI Cargo leaves beside portholed.
    "portholed": {"PORTHOLE_TEST_CLI_BIN": "$(location //porthole:porthole-bin-porthole)"},
    "rigging-packed": {"RIGGING_TEST_UNPACKER": "$(location :rigging-unpacker)"},
    "rigging-text": {"RIGGING_TEXT_FONTS": "$(location //wheelhouse:bundled-fonts)/data"},
    # A variant's own entry (`<package>--<variant>`) replaces its package's.
    # The SSH proof drives the tree's Cleat.
    "tender--ssh-cleat-proof": {"TENDER_TEST_CLEAT": "$(location //cleat:cleat-bin-cleat)"},
}
# Projects whose libraries' documentation CI builds (`[doc]`), with rustdoc's
# warnings as errors, as `RUSTDOCFLAGS=-D warnings cargo doc --no-deps` did.
DOCUMENTED = {"binnacle"}

# Files of a project that another project's tests read, as a filegroup.
EXPORTED_FILES = {
    "cleat": {"ghostty-terminfo-emitter": ["tools/emit-ghostty-terminfo.zig"]},
    "fearnought": {
        "claude-code-recordings": ["crates/conversation-events/fixtures/claude-code/**"],
        "feeders": ["feeders/**"],
    },
    # wheelhouse.h is generated from its types too.
    "rigging": {"rigging-text-sources": ["crates/rigging-text/src/**"]},
    # rigging-text's tests shape with the fonts Wheelhouse bundles.
    "wheelhouse": {"bundled-fonts": ["data/*.ttf"]},
}
# Programs a crate's tests expect to fail to compile, with rustc's diagnostics
# in a directory of `<case>.txt` (buck2/defs.bzl): trybuild's cases under Cargo.
COMPILE_FAIL = {"flotilla-schema": "tests/ui"}

# What a build script reads from Git or Cargo under Cargo comes from Buck:
# the tree commit is stamped with `-c flotilla.tree_commit=<sha>` (an unstamped
# build names the all-zero commit) and whether its checkout had edits with
# `-c flotilla.tree_dirty=true|false` (unstamped: unknown), and the binaries'
# build id is a digest of the sources they compile (`:flotilla-build-id`).
TREE_COMMIT = 'read_config("flotilla", "tree_commit", "") or "0000000000000000000000000000000000000000"'
TREE_DIRTY = 'read_config("flotilla", "tree_dirty", "") or "unknown"'
# Cargo gives every build script PROFILE and the prelude does not; only Cleat's
# reads it. `release` under `-c flotilla.release=true` (toolchains/BUCK).
PROFILE = '"release" if read_config("flotilla", "release", "") == "true" else "debug"'
BUILD_ID_ENV = {
    "FLOTILLA_BUILD_ID_FILE": '"$(location :flotilla-build-id)"',
}
BUILDSCRIPT_ENV = {
    "cleat": {
        "CLEAT_GHOSTTY_PREFIX": '"$(location //cleat/ghostty:ghostty-vt-install)"',
        "CLEAT_STAMP_GIT_SHA": TREE_COMMIT,
        "CLEAT_STAMP_GIT_DIRTY": TREE_DIRTY,
        "PROFILE": PROFILE,
    },
    "flotilla": BUILD_ID_ENV,
    # The vessel CLI, `flotilla-cli`'s binary, hands off to the same siblings (#5116).
    "flotilla-cli": BUILD_ID_ENV,
    "flotillad": BUILD_ID_ENV | {"FLOTILLA_TREE_COMMIT": TREE_COMMIT},
    "flotilla-tui": BUILD_ID_ENV,
    "flotilla-table": BUILD_ID_ENV,
    "flotilla-people": BUILD_ID_ENV,
    "flotilla-mcp": BUILD_ID_ENV,
    # The same for every commit, as most of flotilla is above this crate: `flotillad` puts the
    # commit in its place (`flotilla_resources::stdlib::initialize_tree_commit`).
    "flotilla-resources": {"FLOTILLA_TREE_COMMIT": '"' + "0" * 40 + '"'},
}
# Variables a crate's build script gets only when a setting names them. `-c drydock.tools_image=<ref>`
# stamps the tools image of a release; without it the script reads the checked-in address.
BUILDSCRIPT_ENV_IF_SET = {"drydock": {"DRYDOCK_TOOLS_IMAGE": ("drydock", "tools_image")}}
# The binaries that share one build id (flotilla/crates/build_identity.rs).
BUILD_ID_BINARIES = ["flotilla", "flotillad", "flotilla-tui", "flotilla-table", "flotilla-mcp", "flotilla-people"]

# Sources of a crate whose directory is its project's root (flotilla), which
# would otherwise take the whole project.
ROOT_CRATE_SRCS = ["src/**", "assets/**", "build.rs", "Cargo.toml"]

# Cargo's `[lints]` as rustc flags, as Cargo passes them: each lint at its
# level, lowest priority first. rustc accepts Clippy's lints and ignores them;
# clippy-driver, which Buck runs for `[clippy.txt]`, applies them.
LINT_LEVELS = {"forbid": "-F", "deny": "-D", "warn": "-W", "allow": "-A"}
ROOT_MANIFEST = tomllib.load(open(os.path.join(ROOT, "Cargo.toml"), "rb"))


def lint_flags(p):
    lints = tomllib.load(open(p["manifest_path"], "rb")).get("lints", {})
    if lints.get("workspace") is True:
        lints = ROOT_MANIFEST.get("workspace", {}).get("lints", {})
    entries = []
    for tool, table in lints.items():
        if tool == "rustdoc":
            continue
        for lint, spec in table.items():
            level, priority = (spec, 0) if isinstance(spec, str) else (spec["level"], spec.get("priority", 0))
            entries.append((priority, lint if tool == "rust" else f"{tool}::{lint}", level))
    return [LINT_LEVELS[level] + name for _, name, level in sorted(entries)]


# Cargo's --check-cfg flags: rustc warns of an unexpected cfg only when it is
# told what to expect. Cargo always expects `docsrs`, `test` and the package's
# features, plus `[lints.rust.unexpected_cfgs] check-cfg` and what a build
# script declares with `cargo:rustc-check-cfg` (which the prelude drops).
CHECK_CFG_RE = re.compile(r'cargo::?rustc-check-cfg=(cfg\([^"]*\))')


def check_cfg_flags(p):
    lints = tomllib.load(open(p["manifest_path"], "rb")).get("lints", {})
    expected = ["cfg(docsrs,test)"]
    features = ",".join(q(f) for f in sorted(p["features"]))
    expected.append(f"cfg(feature,values({features}))")
    unexpected = lints.get("rust", {}).get("unexpected_cfgs", {})
    if isinstance(unexpected, dict):
        expected += unexpected.get("check-cfg", [])
    for t in p["targets"]:
        if "custom-build" in t["kind"]:
            expected += CHECK_CFG_RE.findall(open(t["src_path"], encoding="utf-8").read())
    return ["--check-cfg=" + c for c in expected]


# Whether a library has doctests: a fenced code block in its doc comments, or
# in a file it includes as docs (`#![doc = include_str!("../README.md")]`).
# `cargo test` finds none in a library without one; Buck then builds nothing
# for them (a doctest build links the library as a staticlib, which a
# `no_std` crate cannot be).
DOC_FENCE_RE = re.compile(r"^\s*(?://[/!]|\*).*(```|~~~)", re.M)
DOC_INCLUDE_RE = re.compile(r'#!?\[doc\s*=\s*include_str!\(\s*"([^"]+)"')


def has_doctests(crate_dir, skip=("tests", "benches", "examples", "target")):
    for dirpath, dirnames, filenames in os.walk(crate_dir):
        dirnames[:] = [d for d in dirnames if not (dirpath == crate_dir and d in skip) and os.path.join(dirpath, d) not in MEMBER_DIRS]
        for f in filenames:
            if not f.endswith(".rs"):
                continue
            text = open(os.path.join(dirpath, f), encoding="utf-8", errors="replace").read()
            if DOC_FENCE_RE.search(text):
                return True
            for inc in DOC_INCLUDE_RE.findall(text):
                path = os.path.join(dirpath, inc)
                if os.path.isfile(path) and "```" in open(path, encoding="utf-8", errors="replace").read():
                    return True
    return False


# A project's clippy.toml, which clippy-driver finds from the crate's
# directory up under Cargo; under Buck it is a declared input.
def clippy_toml(proj):
    return os.path.isfile(os.path.join(ROOT, proj, "clippy.toml"))


# The platforms the generated targets select between: each OS's dependencies
# come from its own cfg(...) evaluation. Linux is the DEFAULT branch.
PLATFORMS = {
    "linux": ("x86_64-unknown-linux-gnu", "DEFAULT"),
    "macos": ("aarch64-apple-darwin", "prelude//os:macos"),
    "windows": ("x86_64-pc-windows-msvc", "prelude//os:windows"),
}
# The members built for wasm32 whose dependencies there are not Linux's.
WASM32 = {"rigging-sqlite", "rigging-sqlite-testkit", "tender-hub-store", "tender-hub-worker", "tender-types"}
# And for wasm32-wasip3, as drydock's provider files are.
WASIP3 = {"drydock-part", "drydock-provider", "rigging-part", "rigging-part-echo", "rigging-part-wasm"}
WASM_PLATFORMS = {"wasm32": ("wasm32-unknown-unknown", "prelude//os:none"), "wasip3": ("wasm32-wasip3", "prelude//os:wasi")}
PLATFORM_OS = {"linux": "prelude//os:linux", "macos": "prelude//os:macos", "windows": "prelude//os:windows"}

# --- cfg evaluation for each platform --------------------------------------------
CFG = {}
for _plat, (_triple, _) in (PLATFORMS | WASM_PLATFORMS).items():
    CFG[_plat] = {line.replace('"', "") for line in subprocess.run(
        ["rustc", "--print", "cfg", "--target", _triple], capture_output=True, text=True, check=True).stdout.splitlines()}



# --- features for each platform ----------------------------------------------------
# `cargo metadata` unifies features across every target, even with
# --filter-platform: jackstay would get backend-linux on Windows, from
# portholed's `[target.'cfg(target_os = "linux")'.dependencies]` (#4993).
# `cargo tree --target` resolves them as Cargo builds for that target. A
# package used as both a normal and a build dependency is listed once for each;
# it gets the union.
def tree_features(triple):
    by_package = collections.defaultdict(set)
    lines = subprocess.run(
        ["cargo", "tree", "--locked", "--workspace", "--target", triple, "--edges", "normal,build,dev",
         "--prefix", "none", "--format", "{p}|{f}"],
        cwd=ROOT, capture_output=True, text=True, check=True).stdout.splitlines()
    for line in lines:
        package, _, features = line.removesuffix(" (*)").partition("|")
        by_package[package.replace(" (proc-macro)", "")].update(f for f in features.split(",") if f)
    return by_package


TREE_FEATURES = {plat: tree_features(triple) for plat, (triple, _) in PLATFORMS.items()}


def platform_features(p):
    """{plat: sorted features} for a workspace member."""
    key = f"{p['name']} v{p['version']} ({os.path.dirname(p['manifest_path'])})"
    for plat, features in TREE_FEATURES.items():
        if key not in features:
            sys.exit(f"gen_first_party: `cargo tree --target {PLATFORMS[plat][0]}` does not list {key}")
    return {plat: sorted(features[key] | set(EXTRA_FEATURES.get(p["name"], []))) for plat, features in TREE_FEATURES.items()}

def cfg_true(expr, plat="linux"):
    if expr is None:
        return True
    if not expr.startswith("cfg("):
        return expr == (PLATFORMS | WASM_PLATFORMS)[plat][0]
    cfg = CFG[plat]
    toks = re.findall(r'[A-Za-z_][A-Za-z0-9_]*|"[^"]*"|[(),=]', expr[4:-1])
    pos = 0

    def parse():
        nonlocal pos
        t = toks[pos]
        pos += 1
        if t in ("all", "any", "not") and pos < len(toks) and toks[pos] == "(":
            pos += 1
            vals = []
            while toks[pos] != ")":
                vals.append(parse())
                if toks[pos] == ",":
                    pos += 1
            pos += 1
            return all(vals) if t == "all" else any(vals) if t == "any" else not vals[0]
        if pos < len(toks) and toks[pos] == "=":
            pos += 1
            v = toks[pos].strip('"')
            pos += 1
            return f"{t}={v}" in cfg
        return t in cfg

    return parse()


# --- layout ----------------------------------------------------------------------
def relpath(path, start):
    # Buck paths use / on every platform, so Windows writes the same files.
    return os.path.relpath(path, start).replace(os.sep, "/")


def rel(path):
    return relpath(path, ROOT)


def project_of(p):
    return rel(os.path.dirname(p["manifest_path"])).split("/")[0]


def label(pid):
    p = pk[pid]
    if pid in ws:
        return f"//{project_of(p)}:{p['name']}"
    return f"//third-party:{renames[p['name'] + ' ' + p['version']]}"


# flotilla-resources also needs the project directory of each package a stdlib
# layer names in a `{source-…:<package>}` token, which Cargo would tell it.
_tokens = set()
for _dir, _, _files in os.walk(os.path.join(ROOT, "flotilla/stdlib/image-layers")):
    for _f in _files:
        try:
            _tokens.update(re.findall(r"\{source-[a-z]+:([A-Za-z0-9_-]+)\}", open(os.path.join(_dir, _f), encoding="utf-8").read()))
        except UnicodeDecodeError:
            pass
_dirs = {pk[i]["name"]: project_of(pk[i]) + "/" for i in ws}
BUILDSCRIPT_ENV["flotilla-resources"]["FLOTILLA_TREE_DIRECTORIES"] = json.dumps(
    ",".join(f"{t}={_dirs[t]}" for t in sorted(_tokens) if t in _dirs))


def lib_target(p):
    for t in p["targets"]:
        if any(k in t["kind"] for k in ("lib", "rlib", "cdylib", "staticlib", "proc-macro", "dylib")):
            return t
    return None


MEMBER_DIRS = sorted(os.path.dirname(pk[i]["manifest_path"]) for i in ws)
# Literal paths a source names: include!/include_str!/include_bytes! and
# #[path] relative to the file, `concat!(env!("CARGO_MANIFEST_DIR"), "/...")`
# and any other "../..." literal relative to the crate (a test reading a
# fixture beside its crate).
FILE_RELATIVE_RE = re.compile(r'(?:include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"|#\[path\s*=\s*"([^"]+)"\])')
CRATE_RELATIVE_RE = re.compile(r'"/?(\.\./[^"\s{}]*)"')


def outside_paths(crate_dir, proj_dir, owned, skip=()):
    """Package-relative paths a crate's sources name outside what `owned` covers.

    Follows modules pulled in from elsewhere by #[path] or include!: their
    "../..." literals are relative to this crate, whose CARGO_MANIFEST_DIR
    they see. `skip` names subdirectories of the crate not to scan (tests/
    for the library's own sources).
    """
    found = set()
    todo = []
    for dirpath, dirnames, filenames in os.walk(crate_dir):
        dirnames[:] = [d for d in dirnames if d not in ("target", "node_modules") and os.path.join(dirpath, d) not in MEMBER_DIRS
                       and relpath(os.path.join(dirpath, d), crate_dir) not in skip]
        todo += [os.path.join(dirpath, f) for f in filenames if f.endswith(".rs")]
    seen = set()
    while todo:
        src = todo.pop()
        if src in seen:
            continue
        seen.add(src)
        try:
            text = open(src, encoding="utf-8").read()
        except (UnicodeDecodeError, OSError):
            continue
        dirpath = os.path.dirname(src)
        candidates = [os.path.join(dirpath, m.group(1) or m.group(2)) for m in FILE_RELATIVE_RE.finditer(text)]
        candidates += [os.path.join(crate_dir, m.group(1)) for m in CRATE_RELATIVE_RE.finditer(text)]
        for target in candidates:
            target = os.path.normpath(target)
            if not target.startswith(proj_dir + os.sep) or not os.path.exists(target) or owned(target):
                continue
            if (crate_dir + os.sep).startswith(target + os.sep):
                # A bare "../" names a directory holding this crate (and
                # its neighbours), not an input.
                continue
            if target.endswith(".rs"):
                # A module pulled in by #[path] brings its own submodules:
                # those of `x.rs` live under `x/`, those of `mod.rs` (or a
                # crate root, `lib.rs`/`main.rs`) beside it.
                todo.append(target)
                stem = os.path.dirname(target) if os.path.basename(target) in ("mod.rs", "lib.rs", "main.rs") else target[:-3]
                if os.path.isdir(stem) and not (crate_dir + os.sep).startswith(stem + os.sep):
                    found.add(relpath(stem, proj_dir))
                    for dirpath, _, filenames in os.walk(stem):
                        todo += [os.path.join(dirpath, f) for f in filenames if f.endswith(".rs")]
            found.add(relpath(target, proj_dir))
    out = []
    for path in sorted(found):
        out.append(path + "/**" if os.path.isdir(os.path.join(proj_dir, path)) else path)
    return out


def q(s):
    return json.dumps(s)


def fmt_list(items, indent="    "):
    if not items:
        return "[]"
    return "[\n" + "".join(f"{indent}    {q(i)},\n" for i in items) + f"{indent}]"


def fmt_dict(d, indent="    ", raw=False):
    if not d:
        return "{}"
    return "{\n" + "".join(f"{indent}    {q(k)}: {v if raw else q(v)},\n" for k, v in sorted(d.items())) + f"{indent}}}"


def _select(by_plat, fmt):
    branches = {(PLATFORMS | WASM_PLATFORMS)[plat][1]: fmt(v, "        ") for plat, v in by_plat.items() if plat != "linux"}
    branches["DEFAULT"] = fmt(by_plat["linux"], "        ")
    return "select({\n" + "".join(f"        {q(k)}: {v},\n" for k, v in branches.items()) + "    })"


def fmt_sel_list(by_plat):
    """A list attribute whose items may differ per platform: the items every
    platform shares, plus a select of each platform's own."""
    common = [i for i in by_plat["linux"] if all(i in v for v in by_plat.values())]
    rest = {plat: [i for i in v if i not in common] for plat, v in by_plat.items()}
    if not any(rest.values()):
        return fmt_list(common)
    return (fmt_list(common) + " + " if common else "") + _select(rest, fmt_list)


def fmt_sel_dict(by_plat):
    """A dict attribute that may differ per platform: a select of the whole dict."""
    values = list(by_plat.values())
    if all(v == values[0] for v in values):
        return fmt_dict(values[0])
    return _select(by_plat, fmt_dict)


def glob_expr(includes, excludes):
    if not includes:
        return "[]"
    return f"glob({json.dumps(includes)}" + (f", exclude = {json.dumps(excludes)}" if excludes else "") + ")"


# --- generation ------------------------------------------------------------------
out = collections.defaultdict(list)
summary = collections.Counter()
def feature_closure(p, features):
    """The package's features `features` enable, through its [features] table."""
    todo, found = list(features), set()
    while todo:
        f = todo.pop()
        if f in found or f not in p["features"]:
            continue
        found.add(f)
        todo += [g for g in p["features"][f] if not g.startswith("dep:") and "/" not in g]
    return found


def optional_deps(p, features):
    """Names of the optional dependencies `features` enable."""
    names = set()
    for f in features:
        for g in p["features"].get(f, []):
            if g.startswith("dep:"):
                names.add(g[4:])
            elif "/" in g and not g.split("/")[0].endswith("?"):
                names.add(g.split("/")[0])
    return names


def variant_features(p, base, spec):
    return sorted(feature_closure(p, (set(base) - set(spec.get("remove", []))) | set(spec.get("add", []))))


def optional_dep_ids(p, dep_names, kind=None):
    """{package id: extern name} of the named optional dependencies of `kind`
    (None for normal, "build"), at the version the lock resolves."""
    found = {}
    for dep in p["dependencies"]:
        if dep["optional"] and dep["name"] in dep_names and dep["kind"] == kind:
            want = dep["req"].lstrip("^=~ ")
            for c in everything:
                # A workspace member by its directory (its requirement is `*`), a crate by version.
                ours = dep.get("path") and os.path.dirname(c["manifest_path"]) == dep["path"]
                if c["name"] == dep["name"] and (ours or (not dep.get("path") and c["version"].startswith(want))):
                    found[c["id"]] = (dep.get("rename") or dep["name"]).replace("-", "_")
    return found


jobs = [(pid, None) for pid in sorted(ws, key=lambda i: pk[i]["name"])]
jobs += [(pid, v) for pid in sorted(ws, key=lambda i: pk[i]["name"]) for v in sorted(VARIANTS.get(pk[pid]["name"], {}))]
for pid, variant in jobs:
    p = pk[pid]
    pkg = p["name"]
    # Target names carry the variant; the package's own settings are by name.
    name = pkg if variant is None else f"{pkg}--{variant}"
    spec = VARIANTS.get(pkg, {}).get(variant, {})
    proj = project_of(p)
    proj_dir = os.path.join(ROOT, proj)
    crate_dir = os.path.dirname(p["manifest_path"])
    cdir = relpath(crate_dir, proj_dir)
    prefix = "" if cdir == "." else cdir + "/"
    node = res[pid]
    features_by_plat = platform_features(p)
    for plat, members in (("wasm32", WASM32), ("wasip3", WASIP3)):
        if pkg in members:
            features_by_plat[plat] = features_by_plat["linux"]
    if variant:
        features_by_plat = {plat: variant_features(p, fs, spec) for plat, fs in features_by_plat.items()}
    features = fmt_sel_list(features_by_plat)
    variant_compat = ""
    if variant and "platforms" in spec:
        variant_compat = "\n    compatible_with = " + fmt_list([PLATFORM_OS[plat] for plat in spec["platforms"]]) + ","
    # Every platform's, for the targets whose required features some platform has.
    all_features = sorted(set().union(*features_by_plat.values()))

    # Each platform's dependencies, by kind: {plat: {kind: {pkg id: extern name}}}.
    kinds = {}
    for plat in features_by_plat:
        normal, build, dev = {}, {}, {}
        for d in node["deps"]:
            for k in d["dep_kinds"]:
                if not cfg_true(k["target"], plat):
                    continue
                {"normal": normal, "build": build, "dev": dev}[k["kind"] or "normal"][d["pkg"]] = d["name"]
        # Optional deps a feature enables that the default resolution left out.
        for dpid, extern in optional_dep_ids(p, optional_deps(p, EXTRA_FEATURES.get(pkg, []))).items():
            normal[dpid] = extern
        if variant:
            # The variant's optional dependencies: those its features enable,
            # and none the removed features did.
            wanted = optional_deps(p, features_by_plat[plat])
            optional = {d["name"] for d in p["dependencies"] if d["optional"]}
            for table, kind in ((normal, None), (build, "build")):
                # A dependency this platform also declares non-optional stays
                # (jackstay's build script needs cc on Windows whatever its features).
                required = {d["name"] for d in p["dependencies"]
                            if not d["optional"] and d["kind"] == kind and cfg_true(d["target"], plat)}
                for dpid in list(table):
                    dname = pk[dpid]["name"] if dpid in pk else None
                    if dname in optional and dname not in wanted and dname not in required:
                        del table[dpid]
            for dpid, extern in optional_dep_ids(p, wanted).items():
                normal.setdefault(dpid, extern)
            for dpid, extern in optional_dep_ids(p, wanted, "build").items():
                build.setdefault(dpid, extern)
        kinds[plat] = {"normal": normal, "build": build, "dev": dev}

    def dep_attrs(deps):
        plain, named = [], {}
        for dpid, extern in sorted(deps.items(), key=lambda kv: label(kv[0])):
            lt = lib_target(pk[dpid])
            natural = (lt["name"] if lt else pk[dpid]["name"]).replace("-", "_")
            theirs = spec.get("deps", {}).get(pk[dpid]["name"])
            target = label(dpid) if theirs is None else f"{label(dpid)}--{theirs}"
            if extern != natural:
                named[extern] = target
            else:
                plain.append(target)
        return plain, named

    nested = [relpath(d, proj_dir) + "/**" for d in MEMBER_DIRS if d.startswith(crate_dir + os.sep)]
    junk = [f"{prefix}target/**", f"{prefix}**/node_modules/**"]
    if prefix == "":
        lib_in = list(ROOT_CRATE_SRCS)
        test_in = lib_in + ["tests/**"]
        owned_lib = lambda t: any(t.startswith(os.path.join(crate_dir, s.rstrip("*").rstrip("/"))) for s in ROOT_CRATE_SRCS)
    else:
        lib_in = [f"{prefix}**"]
        test_in = lib_in
        owned_lib = lambda t: t.startswith(crate_dir + os.sep) and not any(t.startswith(d + os.sep) for d in MEMBER_DIRS if d != crate_dir)
    lib_ex = junk + nested + ([f"{prefix}tests/**", f"{prefix}benches/**"] if prefix else [])
    test_ex = junk + nested
    owned_test = lambda t: owned_lib(t) or t.startswith(os.path.join(crate_dir, "tests") + os.sep)
    lib_srcs = glob_expr(lib_in + outside_paths(crate_dir, proj_dir, owned_lib, skip=("tests", "benches")), lib_ex)
    test_srcs = glob_expr(test_in + outside_paths(crate_dir, proj_dir, owned_test) + TEST_INPUTS.get(pkg, []), test_ex)

    # The crate's directory in the checkout, as Cargo gives it: the prelude makes
    # CARGO_MANIFEST_DIR absolute, and a plain value would name the crate's
    # source links in buck-out, which only running its compile makes. A crate
    # taken from the action cache (buck2/cache.sh) would then name a directory
    # that is not there, and a test reading a fixture through
    # env!("CARGO_MANIFEST_DIR") (its own, or a testkit's) would fail (#5069).
    # The Cargo.toml's path is a source path; `/..` is its directory.
    env = {
        "CARGO_MANIFEST_DIR": f"$(location :{pkg}.Cargo.toml)/..",
        "CARGO_PKG_NAME": pkg,
        "CARGO_PKG_VERSION": p["version"],
        "CARGO_PKG_AUTHORS": ":".join(p.get("authors") or []),
        "CARGO_PKG_DESCRIPTION": p.get("description") or "",
        "CARGO_PKG_REPOSITORY": p.get("repository") or "",
        "CARGO_PKG_HOMEPAGE": p.get("homepage") or "",
        "CARGO_PKG_LICENSE": p.get("license") or "",
        "CARGO_PKG_RUST_VERSION": p.get("rust_version") or "",
    }
    version = p["version"].split("+")[0]
    core, _, pre = version.partition("-")
    for i, part in enumerate(["MAJOR", "MINOR", "PATCH"]):
        env[f"CARGO_PKG_VERSION_{part}"] = core.split(".")[i]
    env["CARGO_PKG_VERSION_PRE"] = pre

    rules = out[proj]
    if not variant:
        rules.append(f"""export_file(
    name = {q(pkg + '.Cargo.toml')},
    src = {q(os.path.normpath(os.path.join(cdir, 'Cargo.toml')).replace(os.sep, '/'))},
    mode = "reference",
)
""")
    pkg_flags = lint_flags(p) + check_cfg_flags(p)
    clippy_attr = '\n    clippy_configuration = ":clippy-toml",' if clippy_toml(proj) else ""
    bs = None if pkg in BUILDSCRIPT_BY_BUCK else next((t for t in p["targets"] if "custom-build" in t["kind"]), None)
    rustc_flags = []
    if bs:
        summary["build scripts"] += 1
        bplain = {plat: dep_attrs(k["build"])[0] for plat, k in kinds.items()}
        bnamed = {plat: dep_attrs(k["build"])[1] for plat, k in kinds.items()}
        inputs = BUILDSCRIPT_INPUTS.get(pkg, [])
        tree_prefix = rel(crate_dir) + "/"
        local_inputs = [i for i in inputs if i.startswith(proj + "/")]
        manifest = f"{{{q(tree_prefix)} + f.removeprefix({q(prefix)}): f for f in {glob_expr(lib_in, lib_ex)}}}"
        if local_inputs:
            manifest += f' | {{{q(proj + "/")} + f: f for f in glob({json.dumps([i[len(proj) + 1:] for i in local_inputs])})}}'
        for i in inputs:
            if not i.startswith(proj + "/"):
                manifest += f' | {{{q(i)}: "//:{i}"}}'
        # A dict of the setting's variable, empty when the setting is.
        env_if_set = "".join(
            f' | ({{{q(var)}: read_config({q(section)}, {q(key)})}} if read_config({q(section)}, {q(key)}, "") else {{}})'
            for var, (section, key) in BUILDSCRIPT_ENV_IF_SET.get(pkg, {}).items()
            if var not in spec.get("buildscript_env", {}))
        bs_srcs = lib_srcs
        if local_inputs:
            bs_srcs += " + glob(" + json.dumps([i[len(proj) + 1:] for i in local_inputs]) + ")"
        rules.append(f"""rust_binary(
    name = {q(name + '-build-script-build')},
    srcs = {bs_srcs},
    crate = "build_script_build",
    crate_root = {q(relpath(bs['src_path'], proj_dir))},
    edition = {q(bs['edition'])},
    features = {features},
    env = {fmt_dict(env)},
    rustc_flags = {fmt_list(pkg_flags)},{clippy_attr}
    deps = {fmt_sel_list(bplain)},
    named_deps = {fmt_sel_dict(bnamed)},
)

# Runs the script in its crate's directory, within a tree of its declared
# inputs only.
command_alias(
    name = {q(name + '-build-script-in-crate')},
    exe = "//buck2:in-crate",
    args = [{q(rel(crate_dir))}, "$(exe :{name}-build-script-build)"],
    # buildscript_run takes the script as one path: a trampoline.
    run_using_single_arg = True,
)

buildscript_run(
    name = {q(name + '-build-script-run')},
    package_name = {q(pkg)},
    buildscript_rule = {q(':' + name + '-build-script-in-crate')},
    manifest_files = {manifest},
    features = {features},
    env = {fmt_dict({k: q(v) for k, v in env.items() if k != 'CARGO_MANIFEST_DIR'} | BUILDSCRIPT_ENV.get(pkg, {}) | {k: q(v) for k, v in spec.get("buildscript_env", {}).items()}, raw=True)}{env_if_set},
    version = {q(p['version'])},
    rustc_link_lib = {pkg not in BUILDSCRIPT_LINKS_BY_BUCK},
    rustc_link_search = {pkg not in BUILDSCRIPT_LINKS_BY_BUCK},{variant_compat}
)
""")
        env = dict(env, OUT_DIR=f"$(location :{name}-build-script-run[out_dir])")
        rustc_flags = [f"@$(location :{name}-build-script-run[rustc_flags])"]

    # Per platform: the crate's own deps (plain, named) and its tests' (tplain, tnamed).
    plain, named, tplain, tnamed = {}, {}, {}, {}
    for plat, k in kinds.items():
        plain[plat], named[plat] = dep_attrs(k["normal"])
        for feature, extra in EXTRA_DEPS.get(pkg, {}).items():
            if feature in features_by_plat[plat]:
                plain[plat] += extra
        plain[plat] += PLATFORM_DEPS.get(pkg, {}).get(plat, [])
        dplain, dnamed = dep_attrs({i: v for i, v in k["dev"].items() if i not in k["normal"]})
        tplain[plat], tnamed[plat] = sorted(set(plain[plat] + dplain)), dict(named[plat], **dnamed)

    def with_own(deps, own):
        return {plat: sorted(set(d + own)) for plat, d in deps.items()}

    def enabled(t):
        return all(f in all_features for f in t.get("required-features") or [])

    def compatible(t):
        """A target whose required features only some platforms enable is
        compatible with those platforms only."""
        allowed = spec.get("platforms", PLATFORMS)
        ok = [plat for plat, fs in features_by_plat.items() if plat in allowed and all(f in fs for f in t.get("required-features") or [])]
        if len(ok) == len(PLATFORMS):
            return ""
        return "\n    compatible_with = " + fmt_list([PLATFORM_OS[plat] for plat in ok]) + ","

    bins = [t for t in p["targets"] if "bin" in t["kind"] and enabled(t)]
    # Cargo gives integration tests and benches the package's binaries. Running
    # one needs the binaries (run_env); compiling it needs only their paths
    # (output_path in defs.bzl), so that linting it links nothing (#5257).
    bin_run_env = {f"CARGO_BIN_EXE_{t['name']}": f"$(location :{name}-bin-{t['name']})" for t in bins}
    bin_env = {f"CARGO_BIN_EXE_{t['name']}": f"$(path_of :{name}-bin-{t['name']}-path)" for t in bins}
    lt = lib_target(p)

    def link_args(rule, t):
        by_plat = {plat: [f"-Lnative={d}" for d in dirs] for plat, dirs in spec.get("link_search", {}).items()}
        if rule == "rust_binary":
            for plat, args in BIN_LINK_ARGS.get((pkg, t["name"]), {}).items():
                by_plat[plat] = by_plat.get(plat, []) + args
        if not by_plat:
            return ""
        return (" + select({\n" + "".join(f"        {q(PLATFORMS[plat][1])}: {fmt_list(a, '        ')},\n" for plat, a in by_plat.items())
                + '        "DEFAULT": [],\n    })')

    def target(rule, tname, t, deps, ndeps, srcs, tenv, extra="", flags=None):
        is_test = rule == "rust_test"
        shards = TEST_SHARDS.get(tname) if is_test else None
        rules.append(f"""{"sharded_rust_test" if shards else rule}(
    name = {q(tname)},{f"{chr(10)}    shards = {shards}," if shards else ""}
    srcs = {srcs},
    crate = {q(t['name'].replace('-', '_'))},
    crate_root = {q(relpath(t['src_path'], proj_dir))},
    edition = {q(t['edition'])},
    features = {features},
    env = {fmt_dict(tenv)},
    rustc_flags = {fmt_list(rustc_flags + pkg_flags + (flags or []))}{link_args(rule, t) if is_test or rule == "rust_binary" else ""}{f" + dev_opt_level({DEV_OPT_LEVELS[pkg]})" if rule == "rust_library" and pkg in DEV_OPT_LEVELS else ""}{f" + release_opt_level({q(str(RELEASE_OPT_LEVELS[pkg]))})" if not is_test and pkg in RELEASE_OPT_LEVELS else ""}{" + release_lto()" if rule == "rust_binary" and (pkg, t["name"]) in RELEASE_LTO else ""},
    deps = {fmt_sel_list(deps)},
    named_deps = {fmt_sel_dict(ndeps)},{clippy_attr}{"" if "compatible_with" in extra else variant_compat}{extra}{test_run_env if is_test else ""}{RUNTIME_SHARED_LIBS if is_test or rule == "rust_binary" else ""}
    visibility = ["PUBLIC"],
)
""")

    incremental = f'\n    incremental_enabled = incremental("{pkg}"),\n    use_content_based_paths = not incremental("{pkg}"),'
    # A test runs from the tree's root. Cargo also sets CARGO_MANIFEST_DIR when
    # it runs one; insta finds its snapshots from INSTA_WORKSPACE_ROOT instead
    # of running `cargo metadata`.
    # hegel finds its hegel.toml from the working directory up, as Cargo's
    # crate directory would find the project's; name it instead.
    # Cargo leaves the package's binaries beside every test executable, and
    # code that looks for its own binary there (cleat's daemon) finds it; a
    # Buck test has no such sibling, so its run gets CARGO_BIN_EXE_<bin>.
    # Buck's test runner passes no SHELL from the caller; cleat's sessions
    # start $SHELL (else /bin/sh, whose `cd` its leader-cwd tests do not see).
    run_env = dict(TEST_ENV, CARGO_MANIFEST_DIR=rel(crate_dir), INSTA_WORKSPACE_ROOT=".", SHELL="/bin/bash", **bin_run_env, **TEST_RUN_ENV.get(name, TEST_RUN_ENV.get(pkg, {})))
    probe = crate_dir
    while probe.startswith(ROOT) and probe != ROOT:
        if os.path.isfile(os.path.join(probe, "hegel.toml")):
            run_env["HEGEL_CONFIG"] = rel(os.path.join(probe, "hegel.toml"))
            break
        probe = os.path.dirname(probe)
    test_run_env = "\n    run_env = " + fmt_dict(run_env) + ","
    excluded = {}
    for key in run_env:
        for os_label in RUN_ENV_NOT_ON.get(key, []):
            excluded.setdefault(os_label, set()).add(key)
    if excluded:
        branches = "".join(
            f'        {q(os_label)}: {fmt_dict({k: v for k, v in run_env.items() if k not in keys}, "        ")},\n'
            for os_label, keys in sorted(excluded.items()))
        test_run_env = ("\n    run_env = select({\n" + branches
                        + f'        "DEFAULT": {fmt_dict(run_env, "        ")},\n    }}),')
    if lt:
        summary["libraries"] += 1
        proc = "proc-macro" in lt["kind"]
        # `cargo test` runs a library's doctests unless it sets `doctest = false`;
        # `buck2 test` runs them as the library's test (`[doc]`).
        doctests = "\n    doctests = %s," % (lt.get("doctest", True) and has_doctests(crate_dir))
        if proj in DOCUMENTED and not variant:
            doctests += '\n    rustdoc_flags = ["-Dwarnings"],'
        target("rust_library", name, lt, plain, named, lib_srcs, dict(env, CARGO_CRATE_NAME=lt["name"].replace("-", "_")),
               ("\n    proc_macro = True," if proc else "") + doctests + incremental)
        if lt.get("test", True) and "unittest" in spec.get("tests", ["unittest"]):
            summary["tests"] += 1
            # A proc macro's unit tests are an ordinary crate that still uses `proc_macro`.
            target("rust_test", name + "-unittest", lt, tplain, tnamed, test_srcs, dict(env, CARGO_CRATE_NAME=lt["name"].replace("-", "_")), incremental,
                   flags=["--extern=proc_macro"] if proc else None)
    own = [f":{name}"] if lt else []
    for t in bins:
        summary["binaries"] += 1
        benv = dict(env, CARGO_BIN_NAME=t["name"], CARGO_CRATE_NAME=t["name"].replace("-", "_"))
        target("rust_binary", f"{name}-bin-{t['name']}", t, {plat: d + own for plat, d in plain.items()}, named, lib_srcs, benv, compatible(t) + incremental)
        rules.append(f"""output_path(
    name = {q(f"{name}-bin-{t['name']}-path")},
    actual = {q(f":{name}-bin-{t['name']}")},
    anchor = {q(f":{pkg}.Cargo.toml")},{compatible(t) or variant_compat}
)
""")
        if t.get("test", True) and "tests" not in spec:
            summary["tests"] += 1
            target("rust_test", f"{name}-bin-{t['name']}-unittest", t, with_own(tplain, own), tnamed, test_srcs, dict(benv, **bin_env), compatible(t) + incremental)
    for t in p["targets"]:
        if "test" not in t["kind"] or not enabled(t) or t["name"] not in spec.get("tests", [t["name"]]):
            continue
        summary["tests"] += 1
        # Cargo's scratch directory for integration tests; any writable one will do.
        tenv = dict(env, CARGO_CRATE_NAME=t["name"].replace("-", "_"), CARGO_TARGET_TMPDIR="/tmp", **bin_env)
        framework = "" if t.get("harness", True) else "\n    framework = False,"
        target("rust_test", f"{name}-test-{t['name']}", t, with_own(tplain, own), tnamed, test_srcs, tenv, framework + compatible(t) + incremental)
    for t in p["targets"]:
        kind = "example" if "example" in t["kind"] else "bench" if "bench" in t["kind"] else None
        if kind and enabled(t):
            summary[kind + "s"] += 1
            # Examples and benches compile with the dev-dependencies, as Cargo
            # builds them; a bench with the standard harness is a test binary.
            eenv = dict(env, CARGO_CRATE_NAME=t["name"].replace("-", "_"), **bin_env)
            rule = "rust_test" if kind == "bench" and t.get("harness", True) else "rust_binary"
            target(rule, f"{name}-{kind}-{t['name']}", t, with_own(tplain, own), tnamed, test_srcs, eenv, compatible(t) + incremental)
    # `cargo fmt --check`: every target root of the crate, by edition, with the
    # project's rustfmt.toml; rustfmt follows each root's modules.
    roots = collections.defaultdict(list)
    for t in ([] if variant else p["targets"]):
        roots[t["edition"]].append(relpath(t["src_path"], proj_dir))
    config = '"rustfmt.toml"' if os.path.isfile(os.path.join(proj_dir, "rustfmt.toml")) else "None"
    if not variant:
        rules.append(f"""rustfmt_check(
    name = {q(name + '-rustfmt')},
    srcs = {test_srcs},
    roots = {fmt_dict({e: json.dumps(sorted(set(r))) for e, r in roots.items()}, raw=True)},
    config = {config},
)
""")

    if pkg in COMPILE_FAIL and not variant:
        # Each case is a binary built with the package's library and
        # dev-dependencies, as trybuild builds it. It cannot build, so it is
        # compatible only with the configuration compile_fail_diagnostics
        # gives it, and `buck2 build //...` skips it.
        cases = {}
        for case in sorted(globmod.glob(os.path.join(crate_dir, COMPILE_FAIL[pkg], "*.rs"))):
            stem = os.path.basename(case)[:-3]
            cases[stem] = f":{name}-compile-fail-{stem}"
            rules.append(f"""rust_binary(
    name = {q(name + '-compile-fail-' + stem)},
    srcs = [{q(relpath(case, proj_dir))}],
    crate = {q(stem)},
    crate_root = {q(relpath(case, proj_dir))},
    edition = {q(lt['edition'])},
    deps = {fmt_sel_list(with_own(tplain, own))},
    named_deps = {fmt_sel_dict(tnamed)},
    labels = ["compile-fail"],
    target_compatible_with = ["//buck2:compile-fail-case"],
)
""")
        rules.append(f"""compile_fail_diagnostics(
    name = {q(name + '-compile-fail')},
    cases = {fmt_dict(cases)},
)
""")

for proj in out:
    if clippy_toml(proj):
        out[proj].insert(0, """# The project's clippy.toml, which Clippy reads for every crate here.
clippy_configuration(
    name = "clippy-toml",
    clippy_toml_src = "clippy.toml",
)
""")

for proj, groups in EXPORTED_FILES.items():
    for group, patterns in groups.items():
        out[proj].append(f"""filegroup(
    name = {q(group)},
    srcs = glob({json.dumps(patterns)}),
    visibility = ["PUBLIC"],
)
""")

# The workspace's dependency graph, for tests that would ask Cargo for it
# (`cargo tree`, `cargo metadata`): every package of the resolution with
# every feature, its normal dependencies on any target, and for a workspace
# member its directory and binaries. buck2/workspace-graph.json, one package
# per line; a test reads it from FLOTILLA_WORKSPACE_GRAPH under Buck and
# beside this script under Cargo.
graph_packages = {p["id"]: p for p in meta_all["packages"]}
graph_ws = set(meta_all["workspace_members"])


def graph_key(pid):
    return f"{graph_packages[pid]['name']} {graph_packages[pid]['version']}"


graph = {}
for node in meta_all["resolve"]["nodes"]:
    entry = {"dependencies": sorted({graph_key(d["pkg"]) for d in node["deps"] if any(k["kind"] is None for k in d["dep_kinds"])})}
    if node["id"] in graph_ws:
        p = graph_packages[node["id"]]
        entry["directory"] = rel(os.path.dirname(p["manifest_path"]))
        entry["binaries"] = sorted(t["name"] for t in p["targets"] if "bin" in t["kind"])
    graph[graph_key(node["id"])] = entry
with open(os.path.join(ROOT, "buck2", "workspace-graph.json"), "w", newline="\n") as f:
    f.write("{\n" + ",\n".join(f"{json.dumps(k)}: {json.dumps(v, sort_keys=True)}" for k, v in sorted(graph.items())) + "\n}\n")

# The binaries' build id: a digest of every first-party source they compile
# and of the lock, as flotilla/crates/build_identity.rs computes under Cargo,
# led by the stamped tree commit's first 12 digits (`-c flotilla.tree_commit`;
# `buck` unstamped), as Cargo leads it with the revision: a candidate checks
# `wire=<commit>` (flotilla/ci/fleet-candidates/build-candidate.sh, #5004).
closure, todo = set(), [i for i in ws if pk[i]["name"] in BUILD_ID_BINARIES]
while todo:
    cur = todo.pop()
    if cur in closure:
        continue
    closure.add(cur)
    for d in res[cur]["deps"]:
        if d["pkg"] in ws and any((k["kind"] or "normal") in ("normal", "build") and cfg_true(k["target"]) for k in d["dep_kinds"]):
            todo.append(d["pkg"])
inputs = sorted(f"//{project_of(pk[i])}:{pk[i]['name']}-srcs" for i in closure)
for i in sorted(closure, key=lambda i: pk[i]["name"]):
    p = pk[i]
    proj = project_of(p)
    cdir = relpath(os.path.dirname(p["manifest_path"]), os.path.join(ROOT, proj))
    srcs = ROOT_CRATE_SRCS if cdir == "." else [f"{cdir}/Cargo.toml", f"{cdir}/build.rs", f"{cdir}/src/**"]
    out[proj].append(f"""filegroup(
    name = {q(p['name'] + '-srcs')},
    srcs = glob({json.dumps(srcs)}),
    visibility = ["//flotilla/..."],
)
""")
out["flotilla"].append(f"""genrule(
    name = "flotilla-build-id",
    srcs = {fmt_list(inputs + ["//:Cargo.lock", "//:Cargo.toml"])},
    out = "build-id",
    cmd = "$(exe //buck2:build-id) " + (read_config("flotilla", "tree_commit", "")[:12] or "buck"),
)
""")

HEADER = """# @generated by buck2/regenerate.sh from `cargo metadata` (#4884). Do not edit.
load("//buck2:defs.bzl", "buildscript_run", "compile_fail_diagnostics", "incremental", "output_path", "rustfmt_check")
"""
# A project's hand-written targets (native code, generators, bundles) live in
# its targets.bzl, whose `targets()` the generated BUCK calls.
HAND_WRITTEN = """load(":targets.bzl", "targets")

# The project's hand-written targets (targets.bzl).
targets()
"""
for proj, rules in sorted(out.items()):
    hand = os.path.isfile(os.path.join(ROOT, proj, "targets.bzl"))
    with open(os.path.join(ROOT, proj, "BUCK"), "w", newline="\n") as f:
        clippy = 'load("@prelude//rust:clippy_configuration.bzl", "clippy_configuration")\n' if clippy_toml(proj) else ""
        header = HEADER
        if any(rule.startswith("sharded_rust_test(") for rule in rules):
            header = header.replace('"rustfmt_check")', '"rustfmt_check", "sharded_rust_test")')
        if any("dev_opt_level(" in rule for rule in rules):
            header = header.replace('"compile_fail_diagnostics", ', '"compile_fail_diagnostics", "dev_opt_level", ')
        if any("release_opt_level(" in rule for rule in rules):
            header = header.replace('"output_path", ', '"output_path", "release_opt_level", ')
        if any("release_lto(" in rule for rule in rules):
            header = header.replace('"output_path", ', '"output_path", "release_lto", ')
        f.write(header.replace("load(", clippy + "load(", 1) + (HAND_WRITTEN.splitlines()[0] + "\n" if hand else "") + "\n" + "\n".join(rules)
                + ("\n" + "\n".join(HAND_WRITTEN.splitlines()[1:]) + "\n" if hand else ""))
print(json.dumps(dict(summary, projects=len(out))), file=sys.stderr)
