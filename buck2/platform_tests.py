#!/usr/bin/env python3
"""What CI checks on macOS and Windows, and which of it a change selects (#5004).

    buck2/platform_tests.py OS [--base REV]        # OS: a key of PLATFORMS
    buck2/platform_tests.py OS --run [--base REV]  # and run it

Linux checks every crate (buck2.yml's Format, Clippy and Test jobs). macOS
and Windows check only what differs there (the PLATFORMS table below): code
behind that system's `cfg`, and code whose meaning is the system's (sockets,
processes, terminals, file watching, linking C). A crate with neither belongs
to Linux alone, and a test that needs a small piece of system code builds that
piece, not the daemon (#5256). Clippy runs over `clippy`, a build of `build`,
and the tests of `test`. An entry is a package name, which stands for
all of its targets (not its feature variants), a `<package>--<variant>`
for that variant, or a Buck target or pattern (`//porthole:`, a project's
every target and variant); a
test entry may carry test-name filters, which run in an invocation of their
own (libtest runs the tests whose names contain any filter).

`scripts` names the patterns whose script_tests run there.

With --base, only the targets a change since REV can affect (as
buck2/affected_tests.py selects tests; every one if this script or
buck2/lint.py changed) are kept; without it, everything is. Without --run it
prints the selection, one line per command it would run, and exits 0; with
--run it runs them and fails if any fails.

Run it from the tree's root with buck2 on PATH.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True  # no __pycache__ in the tree
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import affected_tests  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Per host: the packages (or variants, or targets) Clippy checks, Buck builds,
# and whose tests run, with the filters of the tests that run only in part.
PLATFORMS = {
    "macos": {
        "clippy": [
            "cleat--no-vt", "cleat-client", "cleat-protocol", "drydock-agent", "fearnought", "fearnought-client",
            "jackstay", "jackstay-net--vp9", "jackstay-producer", "jackstay-wgpu", "luchs",
            "jackstay-bridge", "porthole", "porthole-adapter-macos", "porthole-transport", "portholed", "rigging-process",
            "rigging-watch", "xtask",
        ],
        "build": ["//cleat:client-ios", "//jackstay:frame-ios", "//rigging:tender-client-ios",
                  # Tender's client, and the protocol it and the daemon speak; the hub.
                  "//rigging:tender-client", "//rigging:tender-protocol",
                  "//rigging:tender-hub-ios", "//rigging:tender-hub-server"],
        "test": [
            # binnacle: its HTTP over local sockets, its inline terminal, and
            # the C program that links its static library.
            "binnacle-described-http",
            ("//binnacle:binnacle-ratatui-unittest", []),
            ("//binnacle:binnacle-ffi-test-c_smoke", []),
            # Real Tenders through the hub.
            ("//rigging:tender-hub-server-test-cases", []),
            "fearnought", "fearnought-client", "drydock-agent",
            # jackstay with its macOS backend; Linux tests it without one.
            "jackstay", "jackstay-net--vp9", "jackstay-producer", "jackstay-wgpu", "luchs",
            "jackstay-bridge", "porthole", "porthole-adapter-macos", "porthole-transport", "portholed", "xtask",
            # wheelhouse: AppKit accessibility, the C layers built as
            # Objective-C, sockets, file watching and Core Text's shaping.
            "wheelhouse-accesskit", "wheelhouse-arrangement-oracle", "wheelhouse-glyph-cache",
            "wheelhouse-git-watcher", "wheelhouse-ingress",
            ("//wheelhouse:wheelhouse-ffi-unittest", []),
            ("//wheelhouse:wheelhouse-ffi-test-agent_publication", []),
            ("//wheelhouse:wheelhouse-tables-unittest", []),
            ("//wheelhouse:wheelhouse-tables-test-reads", []),
            ("//wheelhouse:wheelhouse-tables-test-subjects", []),
            ("//wheelhouse:wheelhouse-tables-http-unittest", []),
            ("//wheelhouse:wheelhouse-tables-http-test-binding", []),
            ("//wheelhouse:wheelhouse-tables-http-test-provider", []),
            ("//rigging:rigging-text-test-parity", []),
            # Wheelhouse.app's setup: ditto and quarantine, and starting from a bundle.
            "wheelhouse-suite", ("//wheelhouse:wheelhouse-ffi-test-suite", []),
            # The client, and the shared memory it lends images in.
            ("//cleat:cleat-client-unittest", []),
            # cleat's transfer primitives without ghostty-vt; the lab's Darwin
            # runner tests cleat with it (.forgejo/workflows/cleat-ci.yml).
            ("//cleat:cleat--no-vt-test-fd_transfer", []),
            ("//cleat:cleat--no-vt-test-transfer_state", []),
            ("//cleat:cleat--no-vt-test-child_observation", []),
            ("//cleat:cleat--no-vt-test-transfer", []),
            ("//cleat:cleat--no-vt-test-lifecycle", ["tree_signal", "delete_escalates", "kill_terminates_background_children"]),
            # Reading another process's identity, which the daemon's caller rules
            # use; Linux tests the rules (flotilla-daemon's server::caller).
            ("//rigging:rigging-process-test-running", []),
            # A helper program and what it started end with its owner.
            ("//rigging:rigging-process-test-helper", []),
            # drydockd's hosts and what they started, ended with it.
            ("//drydock:drydock-test-hosts", []),
            # Libraries loaded while the program runs, and drydock's providers from them.
            "rigging-part", "rigging-part-echo",
            ("//drydock:drydock-host-test-parts", []),
            ("//drydock:drydock-host-test-conformance", ["reference_"]),
            # The launchd agent, checked by plutil.
            "rigging-service",
            # What becomes of an ending thread's counters.
            "rigging-alloc",
            # SQLite's files, locks and permissions.
            ("//rigging:rigging-sqlite-test-suite", []),
            ("//rigging:rigging-sqlite-test-file", []),
            ("//rigging:rigging-sqlite-test-shared", []),
            # Connecting to this host's daemon, whose service on macOS is launchd's.
            ("//flotilla:flotilla-client-unittest", ["connect_tests::"]),
            # Watching files and directories: kqueue and FSEvents, or what Linux has.
            "rigging-watch",
            ("//flotilla:flotilla-charter-unittest", ["charter_heads::"]),
            # Following a file of the host's own, which kqueue tells of.
            ("//flotilla:flotilla-environment-unittest", [
                "only_this_hosts_vessel_follows_its_files_here",
                "a_followed_file_of_the_host_is_told_of_not_looked_at_on_a_timer",
            ]),
        ],
    },
    "windows": {
        "clippy": [
            "cleat", "cleat--no-vt", "cleat-client", "cleat-protocol", "drydock-host", "drydock", "drydock-client", "fearnought", "fearnought-client",
            "flotilla-client", "flotilla-manifest", "flotilla-transport",
            "jackstay", "//jackstay:d3d11-source", "jackstay-producer", "luchs",
            "porthole", "porthole-adapter-windows", "porthole-transport", "portholed", "rigging-process",
        ],
        "build": [
            # The binaries Windows users run.
            "//flotilla:flotilla-bin-flotilla", "//flotilla:flotilla-tui-bin-flotilla-tui",
            # Tender's client, and the protocol it and the daemon speak; the hub.
            "//rigging:tender-client", "//rigging:tender-protocol", "//rigging:tender-hub-server",
        ],
        "test": [
            "cleat", "cleat-client", "cleat-protocol",
            ("//cleat:cleat--no-vt-unittest", []),
            ("//cleat:cleat--no-vt-test-windows_daemon_launch", []),
            ("//cleat:cleat--no-vt-test-attach_existing", []),
            ("//drydock:drydock-host-unittest", ["hyperv"]),
            ("//drydock:drydock-host-test-transport", []),
            # Tender's Local Endpoints on named pipes, and pairing over the sshd
            # rigging/ci/tender/windows.ps1 provisions (TENDER_TEST_SSH).
            "rigging-stream", "rigging-http-serve", "rigging-paths", "tender-types", "rigging-alloc",
            # A helper program and what it started end with its owner: a job object.
            ("//rigging:rigging-process-test-helper", []),
            # drydockd's hosts and what they started, ended with it.
            ("//drydock:drydock-test-hosts", []),
            # Libraries loaded while the program runs, and drydock's providers from them.
            "rigging-part", "rigging-part-echo",
            ("//drydock:drydock-host-test-parts", []),
            ("//drydock:drydock-host-test-conformance", ["reference_"]),
            # The logon task, checked by Task Scheduler, which registers nothing.
            "rigging-service",
            # SQLite's files, locks and permissions.
            ("//rigging:rigging-sqlite-test-suite", []),
            ("//rigging:rigging-sqlite-test-file", []),
            ("//rigging:rigging-sqlite-test-shared", []),
            ("//rigging:tender-unittest", []),
            ("//rigging:tender-test-daemon", []),
            ("//rigging:tender-test-bindings", []),
            # Real Tenders through the hub.
            ("//rigging:tender-hub-server-test-cases", []),
            # Tender names no callers there, so refuses a service that needs them.
            ("//rigging:tender-test-library", ["a_service_that_needs_its_callers_named"]),
            "fearnought", "fearnought-client", "jackstay", "jackstay-producer", "luchs",
            "porthole", "porthole-adapter-windows", "porthole-transport", "portholed",
            # wheelhouse: UI Automation, quoting for cmd, named pipes, file
            # watching and DirectWrite's shaping.
            "wheelhouse-accesskit", "wheelhouse-git-watcher", "wheelhouse-ingress",
            ("//wheelhouse:wheelhouse-core-unittest", []),
            ("//wheelhouse:wheelhouse-ffi-unittest", []),
            ("//wheelhouse:wheelhouse-ffi-test-agent_publication", []),
            ("//wheelhouse:wheelhouse-tables-unittest", []),
            ("//wheelhouse:wheelhouse-tables-test-reads", []),
            ("//wheelhouse:wheelhouse-tables-test-subjects", []),
            ("//wheelhouse:wheelhouse-tables-http-unittest", []),
            ("//wheelhouse:wheelhouse-tables-http-test-binding", []),
            ("//rigging:rigging-text-test-parity", []),
            ("//flotilla:flotilla-client-unittest", ["windows_tests::", "endpoint::", "reconnect::tests::"]),
            ("//flotilla:flotilla-cli-unittest", ["terminal::tests::"]),
            ("//flotilla:flotilla-manifest-unittest", ["sink::tests::"]),
        ],
    },
    # The projects' own checks (script_tests) of what only that system has: the
    # Wheelhouse app and its harnesses, jackstay's viewers, luchs's and
    # porthole's helpers. One test at a time: they drive the one desktop, and
    # the UI diagnostics count frames against the clock.
    "macos-apps": {
        "host": "macos",
        "serial": True,
        "clippy": [],
        # None has a test of its own. The app with Prism is also built with its optional parts:
        # nothing else compiles their C.
        "build": ["//porthole:PortholeHelper", "//wheelhouse:wheelhouse-prism", "//wheelhouse:wheelhouse-prism-pages-controls"],
        "test": [],
        # flotilla's siblings answer with their build: pull requests run no Linux tests, and
        # the app above builds these programs anyway.
        "scripts": ["//wheelhouse:", "//jackstay:", "//luchs:", "//flotilla:sibling-builds"],
    },
    # script_test's own smoke tests too: test_slots failed here alone (#5441).
    "windows-apps": {
        "host": "windows",
        "serial": True,
        "clippy": [],
        "build": [],
        "test": [],
        "scripts": ["//wheelhouse:", "//jackstay:", "//porthole:", "//buck2/script_test/smoke:"],
    },
    # Prism's visual check on DX12, drawn by WARP (prism/targets.bzl, #5404):
    # naga's HLSL and wgpu's DX12 code, which Linux and macOS never run. A job
    # of its own on Windows, beside the one above, as it takes about ten
    # minutes; the staging lane does not wait for it.
    "windows-prism": {
        "host": "windows",
        "timeout": 1800,
        "clippy": [],
        "build": [],
        "test": [("//prism:dx12-visual", [])],
    },
    # The same check over Vulkan on lavapipe (prism/targets.bzl, #5436), in a
    # Linux job of its own: the Linux tests every merge batch waits for leave
    # it out (its own-job label).
    "linux-prism": {
        "host": "linux",
        "timeout": 1800,
        "clippy": [],
        "build": [],
        "test": [("//prism:vulkan-visual", [])],
    },
}

RUST = 'kind("rust_library|rust_binary|rust_test", {})'
# What a `build` list names: those, a C program, a crate configured for another
# platform and a program another compiler builds.
BUILD = 'kind("rust_library|rust_binary|rust_test|cxx_binary|configured_alias|genrule", {})'
SCRIPTS = 'kind("script_test", {})'
# What a change can affect: those, and the script_tests a table names.
AFFECTED = 'kind("rust_library|rust_binary|rust_test|cxx_binary|configured_alias|genrule|script_test", {})'

# Variables a provisioning step sets for the tests: Buck's test runner passes
# them neither from the caller's environment nor from its daemon's.
# CI selects hegel's ci profile (a fixed seed per test), as under Cargo.
PASS_ENV = ["CI", "TENDER_TEST_SSH"]

def packages():
    graph = json.load(open(os.path.join(ROOT, "buck2", "workspace-graph.json")))
    return {k.split(" ")[0]: v["directory"].split("/")[0] for k, v in graph.items() if "directory" in v}


def pattern(entry, members):
    """A query for an entry's targets: a package (or `prefix-*` of packages)
    with its variants, a variant, or a target."""
    if entry.startswith("//"):
        return entry if entry.endswith((":", "...")) else f"set({entry})"
    base, _, variant = entry.partition("--")
    names = [n for n in members if n == base]
    if not names:
        sys.exit(f"platform_tests.py: no package {entry}")
    parts = []
    for name in names:
        suffix = f"--{variant}" if variant else ""
        parts.append(f'filter("^root//{members[name]}:{name}{suffix}(-(unittest|bin-.*|test-.*|example-.*|bench-.*|build-script-build))?$", //{members[name]}:)')
    return " + ".join(parts)


# Configures another host's graph from this one (buck2/platforms), so the
# selection job on Linux sees what macOS or Windows would build.
CONFIGURE = {
    "macos": ["--target-platforms", "root//buck2/platforms:macos-arm64",
              "-c", "build.execution_platforms=root//buck2/platforms:macos-exec"],
    "windows": ["--target-platforms", "root//buck2/platforms:windows-x86_64",
                "-c", "build.execution_platforms=root//buck2/platforms:windows-exec"],
}
HOST = {"darwin": "macos", "win32": "windows"}.get(sys.platform, "linux")
OS = None


def compatible(query):
    """Configured targets of the query compatible with OS, unconfigured."""
    if OS != HOST and OS not in CONFIGURE:
        sys.exit(f"platform_tests.py: {OS}'s graph can only be read on {OS}")
    configure = CONFIGURE[OS] if OS != HOST else []
    out = subprocess.run(["buck2", "cquery", *configure, query], cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return {line.split(" (")[0] for line in out.splitlines() if line.strip()}


def select(os_name, base):
    global OS
    table = PLATFORMS[os_name]
    OS = table.get("host", os_name)
    members = packages()
    affected = None
    if base:
        # A change to what this OS runs, or to how it runs it, runs it all.
        affected = affected_tests.affected(base, "HEAD", AFFECTED, ("buck2/platform_tests.py", "buck2/lint.py"))
    def keep(targets):
        return sorted(t for t in targets if affected is None or t in affected)
    plain = lambda entries: [e for e in entries if isinstance(e, str)]
    clippy = keep(compatible(RUST.format(" + ".join(pattern(e, members) for e in table["clippy"])))) if table["clippy"] else []
    build = keep(compatible(BUILD.format(" + ".join(pattern(e, members) for e in table["build"])))) if table["build"] else []
    tests_query = " + ".join(pattern(e, members) for e in plain(table["test"]))
    tests = keep(compatible(affected_tests.RUST_TESTS.format(tests_query))) if tests_query else []
    if table.get("scripts"):
        tests += keep(compatible(SCRIPTS.format(" + ".join(table["scripts"]))))
    filtered = []
    for entry in table["test"]:
        if isinstance(entry, tuple):
            target, filters = entry
            for t in keep(compatible(f"set({target})")):
                if filters:
                    filtered.append((t, filters))
                elif t not in tests:
                    tests.append(t)
    return clippy, build, sorted(tests), filtered


def run(cmd):
    print("+ " + " ".join(cmd), flush=True)
    return subprocess.run(cmd, cwd=ROOT).returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("os", choices=sorted(PLATFORMS))
    parser.add_argument("--base")
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--any", action="store_true", help="print true or false: whether anything is selected")
    args = parser.parse_args()
    clippy, build, tests, filtered = select(args.os, args.base)
    timeout = str(PLATFORMS[args.os].get("timeout", 900))
    if args.any:
        print("true" if clippy or build or tests or filtered else "false")
        return 0
    if not args.run:
        for t in clippy:
            print(f"clippy {t}")
        for t in build:
            print(f"build {t}")
        for t in tests:
            print(f"test {t}")
        for t, filters in filtered:
            print(f"test {t} -- {' '.join(filters)}")
        return 0
    status = 0
    with tempfile.TemporaryDirectory() as tmp:
        def argfile(name, targets):
            path = os.path.join(tmp, name)
            open(path, "w").write("\n".join(targets) + "\n")
            return "@" + path
        if clippy:
            status |= run([sys.executable, os.path.join(ROOT, "buck2", "lint.py"), "clippy", argfile("clippy", clippy)])
        if build:
            status |= run(["buck2", "build", "--keep-going", argfile("build", build)])
        # As buck2.yml's Linux test jobs: Buck runs a test binary per core, so
        # two harness threads each keep the runner busy without starving the
        # tests that time themselves.
        executor = ["--", "--timeout", timeout, "--env", "RUST_TEST_THREADS=2"]
        for name in PASS_ENV:
            if os.environ.get(name):
                executor += ["--env", f"{name}={os.environ[name]}"]
        if tests:
            one = []
            if PLATFORMS[args.os].get("serial"):
                # Everything built first, in parallel.
                status |= run(["buck2", "build", "--keep-going", argfile("tests", tests)])
                one = ["-j", "1"]
            status |= run(["buck2", "test", *one, "--keep-going", argfile("tests", tests), *executor])
        for target, filters in filtered:
            # One --test-arg takes every filter: it reads values up to the end,
            # so a second --test-arg would reach libtest as one of them.
            status |= run(["buck2", "test", target, *executor, "--test-arg", *filters])
    return 1 if status else 0


if __name__ == "__main__":
    sys.exit(main())
