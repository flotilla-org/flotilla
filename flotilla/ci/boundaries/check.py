#!/usr/bin/env python3
"""Which of flotilla's crates may depend on which, checked on Buck's graph.

    flotilla/ci/boundaries/check.py        # needs buck2 on PATH; run by buck2.yml's generated files job

A crate's production dependencies are those of its library, binaries and build
script (`buck2 uquery`, every platform's together); its dev-dependencies are what
only its tests, examples and benches add. Paths are followed through the tree's
own crates, and end at the outside crates they name: what an outside crate needs
in turn says nothing about ours, as Buck builds it with the features anything in
the tree asks of it (reqwest always has ring). Two rules are about features, which
Buck resolves once for the whole tree, and read the crates' manifests instead.
Rigging's crates are followed too, and drydock's named; other projects' are not held to these rules.
"""
import collections
import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]

# Crates that name no crate building C, on any platform (ADR 0060 step 2; ADR 0067 for the schema crates).
C_FREE = frozenset({
    "flotilla-address", "flotilla-protocol", "flotilla-transport", "flotilla-paths", "flotilla-daemon-api",
    "flotilla-resources", "flotilla-client", "flotilla-store", "flotilla-config", "flotilla-messaging",
    "flotilla-schema", "flotilla-schema-derive", "flotilla-state-machines", "flotilla-agent-connector",
})
# The C libraries and compiler drivers of the graph. A crate that runs a
# compiler without one of these drivers needs an entry of its own.
C_PACKAGES = frozenset({
    "rusqlite", "libsqlite3-sys", "ring", "cc", "cmake", "autotools", "aws-lc-sys", "openssl-sys", "libgit2-sys", "zstd-sys",
})

# ADR 0060 step 4: capabilities read resources through the store and receive
# higher orchestration through ports. Register each new capability here.
CAPABILITIES = frozenset({"flotilla-executor", "flotilla-projections", "flotilla-admission", "flotilla-provisioning", "flotilla-crew"})
TOP = frozenset({"flotilla-core", "flotilla-daemon", "flotilla-credentials"})
FORGE_CLIENTS = frozenset({"flotilla-forge-github", "flotilla-forge-forgejo"})
FORGE_PROVIDERS = frozenset({"flotilla-github-providers", "flotilla-forgejo-providers"})
# Leaf components: provider traits and adapters, and what they read their configuration from.
COMPONENTS = frozenset({
    "flotilla-config", "flotilla-provider-runtime", "flotilla-discovery-api", "flotilla-vcs", "flotilla-environment", "flotilla-terminal",
    "flotilla-cloud-agent", "flotilla-ai-utility", "flotilla-change-request", "flotilla-issue-tracker", "flotilla-agent",
    "flotilla-dummy-fleet", "flotilla-charter",
}) | FORGE_CLIENTS
# The dashboard is the flotilla-tui sibling (ADR 0069, #4249, #4263).
RENDERERS = frozenset({"flotilla-tui", "ratatui", "ratatui-core", "ratatui-widgets", "tui-input", "catppuccin", "crokey"})

# (crates, what none of them may reach through production dependencies).
UNREACHABLE = [
    (C_FREE, C_PACKAGES),
    ({"flotilla-client"}, {"flotilla-core"}),
    (COMPONENTS, TOP | CAPABILITIES | {"flotilla-store", "flotilla-observation"}),
    # #2951 ruling 2, #3545: the harness connector contract holds traits and value types only.
    ({"flotilla-agent-connector"}, {"flotilla-resources", "flotilla-store", "flotilla-engine-store", "flotilla-schema-sqlite"}),
    # #3108: the engine Message and Convoy paths sit beside the capabilities, below the
    # composition root; Convoy is over provisioning's engine reads.
    ({"flotilla-engine-messages"}, TOP | CAPABILITIES),
    ({"flotilla-engine-convoys"}, TOP | CAPABILITIES - {"flotilla-provisioning"}),
    # #3524: discovery owns the EnvironmentManager and its ports; its consumers are above it.
    ({"flotilla-discovery"}, TOP | CAPABILITIES | {"flotilla-store", "flotilla-observation"}),
    # #3480: forge-neutral contracts and forge-specific adapters have separate graphs.
    ({"flotilla-change-request", "flotilla-issue-tracker"}, FORGE_CLIENTS | FORGE_PROVIDERS),
    (FORGE_PROVIDERS, CAPABILITIES | {"flotilla-core", "flotilla-daemon", "flotilla-messaging", "flotilla-observation"}),
    *(({capability}, TOP | CAPABILITIES - {capability}) for capability in sorted(CAPABILITIES)),
    ({"flotilla-admission", "flotilla-crew"}, {"flotilla-state-machines"}),
    # Observation is shared below the capabilities and uses forge-neutral traits only.
    ({"flotilla-observation"}, TOP | CAPABILITIES | FORGE_CLIENTS | FORGE_PROVIDERS | {
        "flotilla-messaging", "flotilla-discovery", "flotilla-environment", "flotilla-vcs", "flotilla-terminal", "flotilla-agent",
        "flotilla-ai-utility", "flotilla-cloud-agent", "flotilla-dummy-fleet", "flotilla-fake-forge"}),
    ({"flotilla-messaging"}, TOP | CAPABILITIES),
    ({"flotilla-credentials"}, {"flotilla-core"}),
    # ADR 0069: the vessel's CLI has no renderer and no daemon.
    ({"flotilla-cli"}, RENDERERS | {"flotilla-core", "flotilla-daemon"}),
]
# The same, for a crate's tests as well.
UNREACHABLE_BY_TESTS = [({"flotilla"}, RENDERERS | {"ratatui-crossterm", "crossterm"})]

# (crates, what none of them names itself; it may be further down).
# #2951 ruling 6: terminal adapters speak terminal values, not resource records.
NOT_DIRECT = [({"flotilla-terminal"}, {"flotilla-resources"})]
NOT_DIRECT_BY_TESTS = [({"flotilla-credentials"}, {"flotilla-core"})]

# The storage derive stack and the engine over it reach these of the tree's
# crates and no others (#3320, #3392 G1, #4108, rigging#93; ADR 0064), build-feature anchors aside.
# What an address, a kind's description and a store's state hold in memory is said through rigging-alloc.
SCHEMA_LEAVES = {"flotilla-address", "flotilla-cbor", "rigging-address", "rigging-condition", "rigging-old-names", "rigging-alloc", "rigging-alloc-derive"}
SCHEMA = SCHEMA_LEAVES | {"flotilla-schema-derive"}
ONLY_REACHES = {
    "flotilla-schema-derive": SCHEMA_LEAVES,
    "flotilla-schema": SCHEMA,
    # rigging#117: the engine log's file is opened and written through rigging-sqlite, which reaches
    # rigging-process on Windows for this account's identity. The crates above it hold no file.
    "flotilla-schema-sqlite": SCHEMA | {"flotilla-schema", "rigging-sqlite", "rigging-process"},
    "flotilla-state-machines": SCHEMA | {"flotilla-schema"},
}
ANCHOR = "flotilla-build-features"

# What only these crates may name in production, testkits aside unless listed as held too.
STORES = {"flotilla-schema-sqlite", "flotilla-engine-store", "flotilla-build-features-sqlite"}
ONLY_FROM = {
    # #5081: every other crate names the store through flotilla-engine-store's `store` module.
    "flotilla-schema-sqlite": STORES,
    "rusqlite": STORES,
    # #4412 E: the generic read surface lists kinds whole, so a controller takes its kinds' typed ports instead.
    "flotilla-read-surface": {"flotilla-projections", "flotilla-executor", "flotilla-core", "flotilla-daemon"},
    # Drydock stays in the composition root, so a change to it rebuilds nothing below.
    "flotilla-drydock": {"flotilla-daemon"},
    # #3316, #3317: the Message engine composes the engine inbox.
    "flotilla-inbox": {"flotilla-daemon", "flotilla-engine-messages"},
    # ADR 0064: the engine's stores, the paths over it, provisioning's lifecycle kinds (#3629) and the composition root.
    "flotilla-state-machines": {"flotilla-engine-store", "flotilla-inbox", "flotilla-core", "flotilla-daemon",
                                "flotilla-engine-messages", "flotilla-engine-convoys", "flotilla-provisioning"},
}
DRYDOCK_COMPOSITION = {"flotilla-daemon", "flotilla-drydock"}

# A crate's targets are its name, its name and one of these suffixes, or a feature variant's.
PRODUCTION = r"(-bin-[\w-]+|-build-script-(build|run))?"
TESTS = r"-(unittest|bin-[\w-]+-unittest|(test|example|bench)-[\w-]+)"

Crate = collections.namedtuple("Crate", "project production tests")


def is_testkit(name):
    return name.endswith("-testkit") or name == "flotilla-test-support"


def split(label):
    """`root//a:_b` as ("a", "b"): a proc macro is an alias, `b`, of `_b`."""
    project, _, target = label.removeprefix("root//").partition(":")
    return project, target.removeprefix("_")


def crates(nodes, members):
    """The Crate of each of `members` (name -> project), from `nodes`: a
    target's label -> its direct dependencies'."""
    def crate_of(label):
        project, target = split(label)
        if project == "third-party":
            # `<crate>`, `<crate>-<version>`, or a part of one (`<crate>-<version>-build-script-run`).
            return re.sub(r"-\d+([._]\d+)*(-.*)?$", "", target)
        return target if members.get(target) == project else None

    def owner(project, target):
        # The longest crate name wins: `flotilla-client-bin-x` is flotilla-client's, not flotilla's.
        parts = target.split("-")
        for end in range(len(parts), 0, -1):
            name = "-".join(parts[:end])
            if members.get(name) == project:
                if re.fullmatch(TESTS, target[len(name):]):
                    return name, True
                if re.fullmatch(PRODUCTION, target[len(name):]):
                    return name, False
        return None, False

    found = {name: Crate(project, set(), set()) for name, project in members.items()}
    for label, dependencies in nodes.items():
        project, target = split(label)
        name, tests = owner(project, target)
        if name:
            (found[name].tests if tests else found[name].production).update({crate_of(label) for label in dependencies} - {None, name})
    for crate in found.values():
        crate.tests.difference_update(crate.production)
    return found


def reached(start, edges):
    seen, todo = set(), list(start)
    while todo:
        name = todo.pop()
        if name not in seen:
            seen.add(name)
            todo += edges.get(name, ())
    return seen


def violations(found):
    """What breaks a rule in `found` (crates())."""
    edges = {name: crate.production for name, crate in found.items()}
    ours = {name: crate for name, crate in found.items() if crate.project == "flotilla"}
    drydock = {name for name, crate in found.items() if crate.project == "drydock"}
    errors = []
    for rules, with_tests, why in ((UNREACHABLE, False, ""), (UNREACHABLE_BY_TESTS, True, ", its tests included")):
        for names, refused in rules:
            for name in sorted(names & found.keys()):
                start = found[name].production | (found[name].tests if with_tests else set())
                errors += [f"{name}: must not reach {target}{why}" for target in sorted(reached(start, edges) & refused)]
    for rules, with_tests in ((NOT_DIRECT, False), (NOT_DIRECT_BY_TESTS, True)):
        for names, refused in rules:
            for name in sorted(names & found.keys()):
                direct = found[name].tests if with_tests else found[name].production
                errors += [f"{name}: must not depend directly on {target}" for target in sorted(direct & refused)]
    for name, allowed in ONLY_REACHES.items():
        if name in found:
            below = {crate for crate in reached(found[name].production, edges) & found.keys() if not crate.startswith(ANCHOR)}
            errors += [f"{name}: must not reach {target}; of the tree's crates it may reach only {', '.join(sorted(allowed))}"
                       for target in sorted(below - allowed - {name})]
    for name, crate in sorted(ours.items()):
        if is_testkit(name):
            continue
        for target, allowed in ONLY_FROM.items():
            if target in crate.production and name not in allowed and name not in ONLY_REACHES:
                errors.append(f"{name}: production dependency on {target}, which only {', '.join(sorted(allowed))} may have")
        if name not in DRYDOCK_COMPOSITION:
            errors += [f"{name}: production dependency on drydock's {target}; only {', '.join(sorted(DRYDOCK_COMPOSITION))} may have one"
                       for target in sorted(crate.production & drydock)]
    for name, crate in sorted(found.items()):
        if crate.project not in ("flotilla", "rigging"):
            continue
        if not is_testkit(name):
            errors += [f"{name}: production dependency on testkit {target}" for target in sorted(filter(is_testkit, crate.production))]
        # A testkit may depend on the library it tests: that closes a dev cycle, not an upward edge.
        errors += [f"{name}: upward dev-dependency on {target}; move its tests to the higher crate"
                   for target in sorted(crate.tests & found.keys())
                   if not is_testkit(target) and name in reached([target], edges)]
    return errors


def feature_violations(name, manifest):
    """tokio's test-util is for tests, and a crate has no feature that turns on test helpers."""
    if is_testkit(name):
        return []
    errors = [f"{name}: a production crate declares a {helper} feature"
              for helper in ("test-support", "replay") if helper in manifest.get("features", {})]
    tables = [manifest, *manifest.get("target", {}).values()]
    production = [(alias, spec) for table in tables for kind in ("dependencies", "build-dependencies")
                  for alias, spec in table.get(kind, {}).items() if isinstance(spec, dict)]
    tokio = {alias for alias, spec in production if spec.get("package", alias) == "tokio"} | {"tokio"}
    if any("test-util" in spec.get("features", []) for alias, spec in production if alias in tokio):
        errors.append(f"{name}: tokio's test-util is for dev-dependencies")
    if any(value.replace("?", "") == f"{alias}/test-util" for values in manifest.get("features", {}).values() for value in values for alias in tokio):
        errors.append(f"{name}: a feature turns on tokio's test-util")
    return errors


def main():
    graph = json.loads((ROOT / "buck2/workspace-graph.json").read_text(encoding="utf-8"))
    directories = {key.split(" ")[0]: entry["directory"] for key, entry in graph.items() if "directory" in entry}
    members = {name: directory.split("/")[0] for name, directory in directories.items()}
    out = subprocess.run(["buck2", "uquery", "//flotilla: + //rigging: + //drydock:", "--json", "--output-attribute", r"^buck\.deps$"],
                         cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout
    found = crates({label: node["buck.deps"] for label, node in json.loads(out).items()}, members)
    errors = violations(found)
    root = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    if "test-util" in str(root["workspace"]["dependencies"].get("tokio", "")):
        errors.append("the workspace's tokio dependency has test-util, which every crate would inherit")
    for name, directory in sorted(directories.items()):
        if members[name] in ("flotilla", "rigging"):
            errors += feature_violations(name, tomllib.loads((ROOT / directory / "Cargo.toml").read_text(encoding="utf-8")))
    empty = sorted(name for name in C_FREE | CAPABILITIES | COMPONENTS if not found.get(name, Crate("", (), ())).production)
    if empty:
        errors.append(f"no dependencies found for {', '.join(empty)}: is the crate renamed, or the graph misread?")
    print("\n".join(errors) or f"{len(found)} crates keep flotilla's dependency rules", file=sys.stderr if errors else sys.stdout)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
