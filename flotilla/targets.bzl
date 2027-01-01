"""flotilla's hand-written Buck targets; the generated BUCK calls `targets()`."""

load("//buck2/script_test:defs.bzl", "script_test", "test_slots")

# The Quint specs and the scripts that check them. Run output goes to the
# ignored build/ directories, which stay out of the inputs.
_QUINT_SRCS = ["ci/quint/tools.sh", "ci/quint/with-server.sh"]
_QUINT_SPEC_GLOB = (["specs/primitives/**"], ["specs/primitives/build/**", "specs/primitives/**/_apalache-out/**"])

# toolchains//quint pins these for Linux x86_64, where CI runs the checks.
_QUINT_TOOLS = {
    "APALACHE": "$(location toolchains//quint:apalache)",
    "JRE": "$(location toolchains//quint:jre)",
    "QUINT": "$(location toolchains//quint:quint)",
}
# The action cache takes a genrule's output only under this label (buck2/README.md).
# The traces' and graphs' inputs are the specs and scripts in srcs, and the pinned
# tools; beside them the runs use only the host's shell, coreutils, awk and
# python3, whose version changes nothing in what is written.
_QUINT_STORED = ["large_copy"]
_QUINT_PLATFORM = ["prelude//os:linux", "prelude//cpu:x86_64"]

# check.sh lists eleven scenarios: two or three to a shard.
_QUINT_SCENARIO_SHARDS = 4

def _quint_targets():
    spec_srcs = _QUINT_SRCS + native.glob(_QUINT_SPEC_GLOB[0], exclude = _QUINT_SPEC_GLOB[1])

    # The ITF traces the engine and store backends replay, and each machine's
    # full reachable graph, which they must follow (check.sh's traces and
    # graphs parts). Build outputs, so both conformance tests share one run;
    # a failing simulation or graph export fails their build. Only the traces
    # and graphs are kept: TLC's state dumps run to a gigabyte.
    native.genrule(
        name = "quint-traces",
        srcs = spec_srcs,
        out = "traces",
        env = _QUINT_TOOLS,
        cmd = "run=`mktemp -d` && trap 'rm -rf \"$run\"' EXIT && QUINT_RUN_DIR=\"$run/run\" ci/quint/tools.sh specs/primitives/check.sh --part traces && mkdir -p \"$OUT\" && cp \"$run\"/run/*.itf.json \"$OUT/\"",
        labels = _QUINT_STORED,
        target_compatible_with = _QUINT_PLATFORM,
    )
    native.genrule(
        name = "quint-graphs",
        srcs = spec_srcs,
        out = "graphs",
        env = _QUINT_TOOLS,
        cmd = "run=`mktemp -d` && trap 'rm -rf \"$run\"' EXIT && QUINT_RUN_DIR=\"$run/run\" ci/quint/tools.sh ci/quint/with-server.sh specs/primitives/check.sh --part graphs && mkdir -p \"$OUT\" && cp \"$run\"/run/graphs/*.graph.json \"$OUT/\"",
        labels = _QUINT_STORED,
        target_compatible_with = _QUINT_PLATFORM,
    )

    # Fast exhaustive safety: Quint's unit tests, then each scenario's frame
    # coverage, TLA+ compilation and TLC run. Whole, the part takes 11 to 15
    # minutes on a busy runner, against the job's 900 s test timeout, so it
    # runs as shards (check.sh --shard), each its own target.
    #
    # Each part runs an Apalache server (3 GB heap at most) beside TLC (2 GB):
    # about 2 GB as measured, 5 at the limits. Two at a time leave a 16 GB
    # runner room for the tests beside them (#5156).
    test_slots(name = "quint-slots", count = 2)
    for shard in range(_QUINT_SCENARIO_SHARDS):
        script_test(
            name = "quint-scenarios-{}".format(shard),
            cmd = [
                "ci/quint/tools.sh",
                "ci/quint/with-server.sh",
                "specs/primitives/check.sh",
                "--part",
                "scenarios",
                "--shard",
                "{}/{}".format(shard, _QUINT_SCENARIO_SHARDS),
            ],
            srcs = spec_srcs,
            slots = ":quint-slots",
            env = _QUINT_TOOLS,
            target_compatible_with = _QUINT_PLATFORM,
        )

    # Each mutation of the specs must produce a safety counterexample.
    script_test(
        name = "quint-mutants",
        cmd = ["ci/quint/tools.sh", "ci/quint/with-server.sh", "specs/primitives/check.sh", "--part", "mutants"],
        srcs = spec_srcs,
        slots = ":quint-slots",
        env = _QUINT_TOOLS,
        target_compatible_with = _QUINT_PLATFORM,
    )

    # The runners' preflight, failure propagation and deep bounds, with the
    # formal tools stubbed.
    script_test(
        name = "quint-runner-contracts",
        cmd = ["{python}", "specs/primitives/runner-contract-test.py"],
        srcs = spec_srcs,
    )

    graphs = {
        "QUINT_GRAPH_DIR": "$(location :quint-graphs)",
        "QUINT_TRACE_DIR": "$(location :quint-traces)",
    }

    # flotilla-state-machines follows each machine's full graph and replays
    # the traces.
    script_test(
        name = "quint-engine",
        cmd = ["specs/primitives/check.sh", "--part", "engine"],
        srcs = ["specs/primitives/check.sh"],
        env = graphs | {
            "QUINT_TEST_ENGINE_CONFORMANCE": "$(location :flotilla-state-machines-test-conformance)",
            "QUINT_TEST_ENGINE_REPLAY": "$(location :flotilla-state-machines-test-quint_replay)",
        },
        target_compatible_with = _QUINT_PLATFORM,
    )

    # The same graphs and traces through the decided SQLite store.
    script_test(
        name = "quint-store",
        cmd = ["specs/primitives/store-conformance.sh"],
        srcs = ["specs/primitives/store-conformance.sh"],
        env = graphs | {
            "QUINT_TEST_CREW": "$(location :flotilla-engine-store-test-crew_conformance)",
            "QUINT_TEST_FOLLOWER": "$(location :flotilla-schema-sqlite-test-quint_replay)",
            "QUINT_TEST_INBOX": "$(location :flotilla-inbox-test-contract)",
            "QUINT_TEST_PROVISIONING": "$(location :flotilla-provisioning-test-integration)",
        },
        target_compatible_with = _QUINT_PLATFORM,
    )

# The allocator flotilla-heap links on Linux. Cargo builds it in the crate's build.rs, whose
# compiler flags and files these are: buck2/gen_first_party.py checks that both say the same.
_GPERFTOOLS = "crates/flotilla-heap/gperftools/"

def _tcmalloc_target():
    native.cxx_library(
        name = "tcmalloc-minimal",
        srcs = native.glob([_GPERFTOOLS + "src/**/*.cc"]),
        raw_headers = native.glob([_GPERFTOOLS + "**/*.h"]),
        include_directories = [_GPERFTOOLS + "generic-config", _GPERFTOOLS + "src"],
        preprocessor_flags = ["-DNDEBUG", "-DNO_TCMALLOC_SAMPLES", "-DENABLE_AGGRESSIVE_DECOMMIT_BY_DEFAULT"],
        compiler_flags = ["-std=c++17", "-O2", "-w", "-ffunction-sections", "-fdata-sections", "-fno-exceptions", "-fno-rtti"] + [
            "-fno-builtin-" + function
            for function in ["malloc", "free", "realloc", "calloc", "cfree", "memalign", "posix_memalign", "valloc", "pvalloc"]
        ],
        # The C++ library is linked in too, as a host need not have it. It comes after tcmalloc,
        # whose `operator new` is the one to take.
        exported_post_linker_flags = ["-l:libstdc++.a"],
        preferred_linkage = "static",
        # As third-party C libraries are (buck2/third_party.bzl).
        allow_cache_upload = True,
        target_compatible_with = ["prelude//os:linux"],
        visibility = [":flotilla-heap", ":flotilla-heap-unittest"],
    )

# The commands `flotilla` hands to sibling binaries (crates/flotilla-client/src/sibling.rs).
_SIBLINGS = ["table", "mcp", "people", "tui"]

def targets():
    _quint_targets()
    _tcmalloc_target()

    # Every sibling reports `flotilla`'s build, run directly and through `flotilla`, as the candidate
    # build and the installer require. Pull requests run it on macOS (buck2/platform_tests.py).
    script_test(
        name = "sibling-builds",
        cmd = ["{python}", "scripts/tests/check_sibling_builds.py"],
        srcs = [
            "ci/fleet-candidates/generation_validation.py",
            "crates/flotilla-client/src/sibling.rs",
            "scripts/tests/check_sibling_builds.py",
        ],
        env = {"FLOTILLA": "$(location :flotilla-bin-flotilla)"} | {
            "SIBLING_" + sibling: "$(location :flotilla-%s-bin-flotilla-%s)" % (sibling, sibling)
            for sibling in _SIBLINGS
        },
        compatible_with = ["prelude//os:linux", "prelude//os:macos"],
    )

    # scripts/capture-stored-corpus: masking and one record per shape, on made-up records.
    script_test(
        name = "capture-stored-corpus",
        cmd = ["{python}", "-m", "unittest", "scripts.tests.test_capture_stored_corpus"],
        srcs = ["scripts/capture-stored-corpus", "scripts/tests/test_capture_stored_corpus.py"],
    )

    # The daily removal of unused build caches and old session archives, and its installer.
    script_test(
        name = "host-sweep",
        cmd = ["scripts/test-host-sweep.sh"],
        srcs = [
            "config/launchd/org.flotilla.host-sweep.plist",
            "config/systemd/user/flotilla-host-sweep.service",
            "config/systemd/user/flotilla-host-sweep.timer",
            "scripts/host-sweep.sh",
            "scripts/install-host-sweep.sh",
            "scripts/test-host-sweep.sh",
        ],
        target_compatible_with = ["prelude//os:linux"],
    )

    script_test(
        name = "codex-token-refresh",
        cmd = ["{python}", "-m", "unittest", "scripts.tests.test_codex_token_refresh"],
        srcs = ["scripts/codex-token-refresh", "scripts/tests/test_codex_token_refresh.py"],
    )

    # The fleet installer, its canary and follow runners, and the bootstrap
    # helpers in ci/fleet-candidates: each of scripts/fleet-install-tests'
    # parts as a test of its own, side by side (#5156). The canary's
    # real-daemon contract runs the daemons and programs Buck builds.
    fleet_install_tests = []
    for script in native.glob(["scripts/fleet-install-tests/*.sh"], exclude = ["scripts/fleet-install-tests/fixtures.sh"]):
        part = script.removeprefix("scripts/fleet-install-tests/").removesuffix(".sh")
        fleet_install_tests.append(":fleet-install-" + part)
        script_test(
            name = "fleet-install-" + part,
            cmd = [script],
            srcs = native.glob(["scripts/**", "ci/fleet-candidates/**"]),
            env = {
                "FLEET_CANARY_FLOTILLA": "$(location :flotilla-bin-flotilla)",
                "FLEET_CANARY_FLOTILLAD": "$(location :flotillad-bin-flotillad)",
                "FLEET_CANARY_FLOTILLA_TABLE": "$(location :flotilla-table-bin-flotilla-table)",
                "FLEET_CANARY_FLOTILLA_MCP": "$(location :flotilla-mcp-bin-flotilla-mcp)",
                "FLEET_CANARY_DUMMY_CATALOG": "$(location :flotilla-dummy-fleet-bin-dummy-fleet-catalog)",
                "FLEET_CANARY_FLOTILLA_VESSEL": "$(location :flotilla-cli-bin-flotilla-vessel)",
                "FLEET_CANARY_DRYDOCKD": "$(location //drydock:drydock-bin-drydockd)",
                "FLEET_CANARY_DRYDOCK_HOST": "$(location //drydock:drydock-host-bin-drydock-host)",
                "FLEET_CANARY_DRYDOCK_AGENT": "$(location //drydock:drydock-agent-bin-drydock-agent)",
                "FLEET_CANARY_CLEAT": "$(location //cleat:cleat-bin-cleat)",
            } if part == "canary" else {},
            target_compatible_with = ["prelude//os:linux"],
        )
    native.test_suite(name = "fleet-install", tests = fleet_install_tests)

    # What the staging lane's build removes, its scenario and every host's setup, against stand-in
    # daemons, engines and boxes, and the lane driver's stacks, against a stand-in GitHub.
    script_test(
        name = "staging-lane",
        cmd = ["{python}", "-m", "unittest", "scripts.tests.test_staging_build", "scripts.tests.test_staging_scenario", "scripts.tests.test_setup_fleet_host", "scripts.tests.test_staging_stacks"],
        srcs = native.glob(["scripts/staging-lane/**"]) + [
            "scripts/tests/github_stand_in.py",
            "scripts/tests/test_staging_build.py",
            "scripts/tests/test_staging_scenario.py",
            "scripts/tests/test_setup_fleet_host.py",
            "scripts/tests/test_staging_stacks.py",
            "scripts/setup-fleet-host",
            "ci/fleet-candidates/generation_validation.py",
        ],
        target_compatible_with = ["prelude//os:linux"],
    )

    # The staging lane's driver and the Linux Test job it waits for, rehearsed on a real fake forge
    # and a small Buck repository of their own, with the host's Buck (buck2/fetch-tools.sh).
    script_test(
        name = "staging-lane-rehearsal",
        cmd = ["{python}", "-m", "unittest", "scripts.tests.test_staging_drive"],
        srcs = [
            "scripts/staging-lane/drive",
            "scripts/tests/github_stand_in.py",
            "scripts/tests/staging_rehearsal.py",
            "scripts/tests/test_staging_drive.py",
            "//:.github/workflows/buck2.yml",
            "//buck2:affected_tests.py",
            "//buck2:cache_guard.py",
            "//buck2:linux_test.py",
            "//buck2:test_shards.py",
            "//buck2:timing.py",
        ],
        env = {"FAKE_FORGE": "$(location :flotilla-fake-forge-bin-flotilla-fake-forge)"},
        target_compatible_with = ["prelude//os:linux"],
    )

    # flotilla's launches through the Cleat of this tree: the environment a session gets, by the
    # same contract the unit tests check against a stand-in (#2827).
    script_test(
        name = "cleat-launch-contracts",
        cmd = ["$(location :flotilla-terminal-unittest)", "--ignored", "real_launch_environment_contract"],
        env = {"FLOTILLA_TEST_CLEAT_NEW": "$(location //cleat:cleat-bin-cleat)"},
        target_compatible_with = ["prelude//os:linux"],
    )

    # The fleet candidate workflow, its builder's helpers and a generation's validation.
    script_test(
        name = "fleet-candidate-workflow",
        cmd = ["ci/fleet-candidates/test-workflow.sh"],
        srcs = native.glob(["ci/fleet-candidates/**"]) + ["ci/toolchain/pin.sh", "//:.forgejo/workflows/fleet-candidates.yml"],
        target_compatible_with = ["prelude//os:linux"],
    )

    # The one compiler pin: how it is read, and the refusal of another compiler.
    script_test(
        name = "rust-pin",
        cmd = ["ci/toolchain/test-pin.sh"],
        srcs = native.glob(["ci/toolchain/*.sh"]) + ["//:rust-toolchain.toml"],
        target_compatible_with = ["prelude//os:linux"],
    )

    # The crew-utilities tea wrapper and the Codex harness pin's hook contract.
    script_test(
        name = "crew-image-contracts",
        cmd = ["ci/crew-image/test-workflow.sh"],
        srcs = native.glob(["ci/crew-image/**", "stdlib/image-layers/**"]) + ["crates/flotilla-agent/src/adapter.rs"],
    )
