#!/usr/bin/env python3
"""Keep production free of testkits and package-local test feature selections reusable."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import queue
from pathlib import Path
import subprocess
import sys
import tempfile


# ADR 0060 step 2: these isolated production graphs must remain C-free.
# ADR 0067: protocol may reach schema descriptors and their base/types anchors,
# but must still reject SQLite or any other native storage dependency.
C_FREE_BASE = frozenset({
    "flotilla-address", "flotilla-protocol", "flotilla-transport", "flotilla-paths",
    "flotilla-daemon-api",
    "flotilla-resources", "flotilla-client", "flotilla-store",
    "flotilla-config", "flotilla-messaging", "flotilla-schema", "flotilla-schema-derive",
    "flotilla-state-machines", "flotilla-agent-connector",
})
# Shrink this explicit exemption list with the ADR 0060 step 3 store split.
# Manifest uses TLS; the flotilla-tui sibling no longer reaches core or store, but still reaches
# TLS through manifest and provider runtime; `flotilla` reaches TLS through its client; the daemon's binary reaches store through core.
RESOURCE_EXEMPTIONS = frozenset({
    "flotilla-manifest", "flotilla-tui", "flotilla", "flotillad",
})
# ADR 0060 step 4: capabilities read resources through the store and receive
# higher orchestration through ports. Register each new capability here.
CAPABILITY_CRATES = frozenset({"flotilla-executor", "flotilla-projections", "flotilla-admission", "flotilla-provisioning", "flotilla-crew"})
CAPABILITY_FORBIDDEN = (
    "flotilla-core", "flotilla-daemon",
    "flotilla-credentials",
)
# #3524: discovery owns EnvironmentManager and the Environments and EnvironmentLifecycle
# ports. Capability crates and hosts consume them; discovery never reaches back.
DISCOVERY = "flotilla-discovery"
DISCOVERY_FORBIDDEN = (
    "flotilla-core", "flotilla-credentials", "flotilla-daemon",
    "flotilla-store", "flotilla-observation", *sorted(CAPABILITY_CRATES),
)
# #2951 ruling 2, #3545: the harness connector contract holds traits and value types only.
# It never reaches resource types or a store, so connectors stay below the store stack.
AGENT_CONNECTOR = "flotilla-agent-connector"
AGENT_CONNECTOR_FORBIDDEN = (
    "flotilla-resources", "flotilla-store",
    "flotilla-engine-store", "flotilla-schema-sqlite",
)
# #2951 ruling 6: terminal adapters speak terminal values, not resource records.
# Direct edges only: discovery-api still reaches resources through flotilla-config.
TERMINAL_FORBIDDEN = ("flotilla-resources",)
# #3320: the storage derive stack, lowest first. Each may depend in production only on
# flotilla-address (#3392 G1: references outside the store are addresses), flotilla-cbor,
# rigging-address (rigging#93: the address format and open kinds beneath flotilla-address and
# rigging-condition), rigging-condition (#4108: a table's `where` vocabulary and its SQL translation; like
# flotilla-cbor it has no project dependencies), the schema crates below it and the
# build-feature anchors.
SCHEMA_CRATES = ("flotilla-schema-derive", "flotilla-schema", "flotilla-schema-sqlite")
SCHEMA_ALLOWED = ("flotilla-address", "flotilla-cbor", "rigging-address", "rigging-condition")
# rigging#117: the engine log's file is opened and written through rigging-sqlite, which reaches
# rigging-process on Windows for this account's identity. The crates above it hold no file.
SCHEMA_SQLITE_ALLOWED = ("rigging-sqlite", "rigging-process")
# ADR 0064, #3320 ruling 3: the state-machine engine is backend-free. In production it
# reaches only flotilla-schema (its code enums, records, timestamps and edge events) and
# what flotilla-schema may reach, and no production crate depends on it unless it is named
# among its dependents here.
STATE_MACHINES = "flotilla-state-machines"
STATE_MACHINES_ALLOWED = ("flotilla-schema", "flotilla-schema-derive", *SCHEMA_ALLOWED)
STATE_MACHINE_DEPENDENTS = frozenset({
    "flotilla-engine-store", "flotilla-inbox", "flotilla-inbox-testkit", "flotilla-quint-testkit",
    # #3317: the composition root and its Message path.
    "flotilla-core", "flotilla-daemon", "flotilla-engine-messages",
    # Dev-only: tests drive the real engine Message path.
    "flotilla-engine-messages-testkit",
    # #3629: the provisioning lifecycle kinds declare their specs beside their requests.
    "flotilla-provisioning",
    # Dev-only reader contracts drive the real provisioning engine.
    "flotilla-provisioning-testkit",
    # Dev-only: the ensure scenarios run this home's vessels as the daemon runs them.
    "flotilla-orchestration-testkit",
    # Dev-only: the stored-kind fixtures the store's and the table reads' tests generate.
    "flotilla-schema-sqlite-testkit",
    # #3108: Convoy on the engine, below the composition root so crew and testkits can seed launches.
    "flotilla-engine-convoys",
})
# #3317: the Message engine composes the engine inbox; only these use it directly.
INBOX_DEPENDENTS = frozenset({"flotilla-daemon", "flotilla-engine-messages"})
# #3108: the engine Message path sits beside the capabilities, below the composition root;
# crew takes it only as a dev-dependency for its tests.
ENGINE_MESSAGES = "flotilla-engine-messages"
ENGINE_MESSAGES_FORBIDDEN = (*CAPABILITY_FORBIDDEN, *sorted(CAPABILITY_CRATES))
# #3108: the engine Convoy path sits beside engine Message, over provisioning's engine reads;
# crew and the testkits take it only as a dev-dependency.
ENGINE_CONVOYS = "flotilla-engine-convoys"
ENGINE_CONVOYS_FORBIDDEN = (*CAPABILITY_FORBIDDEN, *sorted(CAPABILITY_CRATES - {"flotilla-provisioning"}))
# Known C packages and compiler drivers catch new anchors that reach them.
# This is a metadata deny list, not build-script analysis: crates invoking a
# compiler without these drivers need an explicit entry when introduced.
C_BUILD_PACKAGES = frozenset({
    "rusqlite", "libsqlite3-sys", "ring", "cc", "cmake", "autotools",
    "aws-lc-sys", "openssl-sys", "libgit2-sys", "zstd-sys",
})


# Drydock stays in the composition root: only these crates depend on drydock's crates in
# production, and only the daemon on the crate implementing flotilla's drydock traits, so a
# drydock repin rebuilds nothing below them.
DRYDOCK_IMPLEMENTATION = "flotilla-drydock"
DRYDOCK_COMPOSITION = frozenset({"flotilla-daemon", DRYDOCK_IMPLEMENTATION})


# #4412 E: the generic read surface lists kinds whole, so only the surfaces answering generic
# reads depend on it in production: the resource verbs' handlers and the Aggregator, and the
# composition root. A controller takes only its kinds' typed ports. Testkits serve their engine
# ports through it as the composition root does.
READ_SURFACE = "flotilla-read-surface"
READ_SURFACE_DEPENDENTS = frozenset({"flotilla-projections", "flotilla-executor", "flotilla-core", "flotilla-daemon"})


# #5081: only the store crates know what the engine's store is kept in. Every other crate names it
# through flotilla-engine-store's `store` module, so production dependencies on the backend stop
# there; tests may open its file directly.
STORE_BACKENDS = ("flotilla-schema-sqlite", "rusqlite")
STORE_CRATES = frozenset({"flotilla-schema-sqlite", "flotilla-engine-store", "flotilla-build-features-sqlite"})
# Crates whose own rules, below, refuse any path to the backend and say more.
HELD_BELOW_STORES = frozenset({*SCHEMA_CRATES, STATE_MACHINES, AGENT_CONNECTOR})


# ADR 0069: the vessel CLI must not select dashboard/renderer packages.
VESSEL_UI_PACKAGES = frozenset({"flotilla-tui", "ratatui", "ratatui-core", "ratatui-widgets", "tui-input", "catppuccin", "crokey"})


def vessel_graph_violations(tree):
    names = {package.split()[0] for package in tree}
    return [f"vessel CLI: must not depend on {name}" for name in sorted(names & (VESSEL_UI_PACKAGES | {"flotilla-core", "flotilla-daemon"}))]


# #4249 rulings 1 and 3, #4263: the dashboard is the flotilla-tui sibling, so the operator CLI
# selects no renderer or terminal-driver package, not even for its tests.
OPERATOR_UI_PACKAGES = VESSEL_UI_PACKAGES | {"ratatui-crossterm", "crossterm"}


def operator_graph_violations(tree):
    names = {package.split()[0] for package in tree}
    return [f"flotilla: must not depend on {name}; the dashboard is the flotilla-tui sibling" for name in sorted(names & OPERATOR_UI_PACKAGES)]


def c_free_violations(name, tree):
    if name not in C_FREE_BASE:
        return []
    dependencies = {package.split()[0] for package in tree}
    return [f"{name}: Windows production graph compiles C through {dependency}"
            for dependency in sorted(dependencies & C_BUILD_PACKAGES)]


def layer(name):
    return "base" if name in C_FREE_BASE else "native"


def is_testkit(name):
    return name.endswith("-testkit") or name == "flotilla-test-support"


def repository(package):
    # Cargo Git source IDs include the pinned query and resolved commit. Match the repository, not crate names.
    return (package.get("source") or "").partition("?")[0].partition("#")[0].removesuffix(".git")


def in_tree_project(metadata, package, project):
    """Whether a package lives in the monorepo tree's `project/` directory (#4791)."""
    if package.get("source"):
        return False
    root = Path(metadata["workspace_root"]).resolve()
    return Path(package["manifest_path"]).resolve().is_relative_to(root / project)


def rigging_source(package, metadata):
    return repository(package) == "git+https://github.com/flotilla-org/rigging" or in_tree_project(metadata, package, "rigging")


def drydock_source(package, metadata):
    return repository(package) == "git+https://github.com/flotilla-org/drydock" or in_tree_project(metadata, package, "drydock")


def own_members(metadata, root):
    """The workspace members this check governs: flotilla's own packages.

    In flotilla's own repository that is every member. In the monorepo tree
    (#4791, decision 4) it is the members beneath flotilla's directory: the
    other projects' crates are not held to flotilla's layering, and feature
    contexts are compared within flotilla's layers, not the whole tree's.
    """
    root = Path(root).resolve()
    by_id = {package["id"]: package for package in metadata["packages"]}
    return {member for member in metadata["workspace_members"]
            if Path(by_id[member]["manifest_path"]).resolve().is_relative_to(root)}


def violations(metadata, members=None):
    packages = {package["name"]: package for package in metadata["packages"]}
    drydock = {name for name, package in packages.items() if drydock_source(package, metadata)}
    members = set(metadata["workspace_members"]) if members is None else set(members)
    packages = {name: package for name, package in packages.items()
                if package["id"] in members or rigging_source(package, metadata)}
    production = {
        name: {dependency["name"] for dependency in package["dependencies"]
               if dependency["kind"] in (None, "build") and dependency["name"] in packages}
        for name, package in packages.items()
    }

    def reaches(start, goal):
        pending, seen = [start], set()
        while pending:
            node = pending.pop()
            if node == goal:
                return True
            if node not in seen:
                seen.add(node)
                pending.extend(production[node])
        return False

    errors = []
    for name, package in sorted(packages.items()):
        direct = {dependency["name"] for dependency in package["dependencies"] if dependency["kind"] in (None, "build")}
        if package["id"] in members and name not in DRYDOCK_COMPOSITION:
            for target in sorted(direct & drydock):
                errors.append(f"{name}: production dependency on drydock crate {target}; only the composition root "
                              f"({', '.join(sorted(DRYDOCK_COMPOSITION))}) depends on drydock")
        if name != "flotilla-daemon" and DRYDOCK_IMPLEMENTATION in direct:
            errors.append(f"{name}: production dependency on {DRYDOCK_IMPLEMENTATION}; only flotilla-daemon composes drydock")
        for backend in STORE_BACKENDS:
            if name.startswith("flotilla") and backend in direct and name not in STORE_CRATES | HELD_BELOW_STORES and not is_testkit(name):
                errors.append(f"{name}: production dependency on {backend}; use flotilla-engine-store's store module")
        if READ_SURFACE in direct and name not in READ_SURFACE_DEPENDENTS and not is_testkit(name):
            errors.append(f"{name}: production dependency on {READ_SURFACE}; only the generic read surfaces "
                          f"({', '.join(sorted(READ_SURFACE_DEPENDENTS))}) read through it")
    if "flotilla-client" in packages and "flotilla-core" in packages and reaches("flotilla-client", "flotilla-core"):
        errors.append("flotilla-client: must not depend on flotilla-core, directly or transitively")
    for component in ("flotilla-config", "flotilla-provider-runtime", "flotilla-discovery-api", "flotilla-vcs", "flotilla-environment", "flotilla-terminal", "flotilla-cloud-agent", "flotilla-ai-utility", "flotilla-forge-github", "flotilla-forge-forgejo", "flotilla-change-request", "flotilla-issue-tracker", "flotilla-agent", "flotilla-dummy-fleet", "flotilla-charter"):
        for target in ("flotilla-core", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store", "flotilla-observation", *sorted(CAPABILITY_CRATES)):
            if component in packages and target in packages and reaches(component, target):
                errors.append(f"{component}: must not depend on {target}, directly or transitively")
    for target in AGENT_CONNECTOR_FORBIDDEN:
        if AGENT_CONNECTOR in packages and target in packages and reaches(AGENT_CONNECTOR, target):
            errors.append(f"{AGENT_CONNECTOR}: must not depend on {target}, directly or transitively")
    for target in TERMINAL_FORBIDDEN:
        if "flotilla-terminal" in packages and target in production["flotilla-terminal"]:
            errors.append(f"flotilla-terminal: must not depend directly on {target}")
    for target in ENGINE_MESSAGES_FORBIDDEN:
        if ENGINE_MESSAGES in packages and target in packages and reaches(ENGINE_MESSAGES, target):
            errors.append(f"{ENGINE_MESSAGES}: must not depend on {target}, directly or transitively")
    for target in ENGINE_CONVOYS_FORBIDDEN:
        if ENGINE_CONVOYS in packages and target in packages and reaches(ENGINE_CONVOYS, target):
            errors.append(f"{ENGINE_CONVOYS}: must not depend on {target}, directly or transitively")
    for target in DISCOVERY_FORBIDDEN:
        if DISCOVERY in packages and target in packages and reaches(DISCOVERY, target):
            errors.append(f"{DISCOVERY}: must not depend on {target}, directly or transitively")
    # #3480: forge-neutral contracts and forge-specific adapters have separate graphs.
    for component in ("flotilla-change-request", "flotilla-issue-tracker"):
        for target in ("flotilla-forge-github", "flotilla-forge-forgejo", "flotilla-github-providers", "flotilla-forgejo-providers"):
            if component in packages and target in packages and reaches(component, target):
                errors.append(f"{component}: must not depend on {target}, directly or transitively")
    for component in ("flotilla-github-providers", "flotilla-forgejo-providers"):
        for target in sorted(CAPABILITY_CRATES | {"flotilla-core", "flotilla-daemon", "flotilla-projections", "flotilla-messaging", "flotilla-observation"}):
            if component in packages and target in packages and reaches(component, target):
                errors.append(f"{component}: must not depend on {target}, directly or transitively")
    for capability in sorted(CAPABILITY_CRATES & packages.keys()):
        for target in (*CAPABILITY_FORBIDDEN, *sorted(CAPABILITY_CRATES - {capability})):
            if target in packages and reaches(capability, target):
                errors.append(f"{capability}: must not depend on {target}, directly or transitively")
    for capability in ("flotilla-admission", "flotilla-crew"):
        if capability in packages and STATE_MACHINES in packages and reaches(capability, STATE_MACHINES):
            errors.append(f"{capability}: must not depend on flotilla-state-machines, directly or transitively")
    # Observation is shared below capabilities and uses forge-neutral traits only.
    for target in (*CAPABILITY_FORBIDDEN, "flotilla-projections", "flotilla-messaging", *sorted(CAPABILITY_CRATES),
                   "flotilla-forge-github", "flotilla-forge-forgejo", "flotilla-github-providers", "flotilla-forgejo-providers",
                   "flotilla-discovery", "flotilla-environment", "flotilla-vcs", "flotilla-terminal", "flotilla-agent",
                   "flotilla-ai-utility", "flotilla-cloud-agent", "flotilla-dummy-fleet", "flotilla-fake-forge"):
        if "flotilla-observation" in packages and target in packages and reaches("flotilla-observation", target):
            errors.append(f"flotilla-observation: must not depend on {target}, directly or transitively")
    # Messaging remains below crew capabilities; receiver resolution reads resources.
    for target in (*CAPABILITY_FORBIDDEN, "flotilla-projections", *sorted(CAPABILITY_CRATES)):
        if "flotilla-messaging" in packages and target in packages and reaches("flotilla-messaging", target):
            errors.append(f"flotilla-messaging: must not depend on {target}, directly or transitively")
    # ADR 0060 step 4: credentials depends on the capability contract crate, not on core.
    if "flotilla-credentials" in packages and "flotilla-core" in packages:
        dev_core = any(d["kind"] == "dev" and d["name"] == "flotilla-core" for d in packages["flotilla-credentials"]["dependencies"])
        if reaches("flotilla-credentials", "flotilla-core") or dev_core:
            errors.append("flotilla-credentials: must not depend on flotilla-core, directly, transitively or as a dev-dependency")
    def reached_from(start):
        pending, reached = list(production[start]), set()
        while pending:
            node = pending.pop()
            if node not in reached:
                reached.add(node)
                pending.extend(production[node])
        return reached - {start}

    # The schema crates stay a self-contained stack: anything they reach, directly or through an
    # allowed crate, must itself be allowed. Upward schema edges are refused the same way.
    for position, schema in enumerate(SCHEMA_CRATES):
        if schema not in packages:
            continue
        allowed = {*SCHEMA_ALLOWED, *SCHEMA_CRATES[:position]}
        if schema == "flotilla-schema-sqlite":
            allowed.update(SCHEMA_SQLITE_ALLOWED)
        for target in sorted(reached_from(schema)):
            if target not in allowed and not target.startswith("flotilla-build-features"):
                errors.append(f"{schema}: must not depend on {target}, directly or transitively; schema crates depend only "
                              "on flotilla-address, flotilla-cbor, rigging-address, rigging-condition, lower schema crates and flotilla-build-features anchors")
    if STATE_MACHINES in packages:
        for target in sorted(reached_from(STATE_MACHINES)):
            if target not in STATE_MACHINES_ALLOWED and not target.startswith("flotilla-build-features"):
                errors.append(f"{STATE_MACHINES}: must not depend on {target}, directly or transitively; the engine depends only "
                              "on flotilla-schema and what it may reach (flotilla-schema-derive, flotilla-address, flotilla-cbor, rigging-address, rigging-condition and "
                              "flotilla-build-features anchors)")
        for name in sorted(packages):
            if name != STATE_MACHINES and STATE_MACHINES in production[name] and name not in STATE_MACHINE_DEPENDENTS:
                errors.append(f"{name}: production dependency on {STATE_MACHINES} outside its named dependents")
    # #3316/#3317: the contract backend is composed only by the Message engine's
    # composition crates. Testkits are dev-only callers.
    if "flotilla-inbox" in packages:
        for name in sorted(packages):
            if name not in INBOX_DEPENDENTS and not is_testkit(name) and "flotilla-inbox" in production[name]:
                errors.append(f"{name}: production dependency on flotilla-inbox outside the Message engine's composition")
    for name, package in sorted(packages.items()):
        # A dev-only testkit may depend on the library it tests, closing a
        # Cargo dev cycle without introducing an upward production edge.
        for dependency in package["dependencies"]:
            target = dependency["name"]
            if dependency["kind"] == "dev" and target != name and target in packages and not is_testkit(target) and reaches(target, name):
                errors.append(f"{name}: upward dev-dependency on {target}; move its tests/examples to the higher crate")
        if not is_testkit(name):
            for target in production[name]:
                if is_testkit(target):
                    errors.append(f"{name}: production dependency on testkit {target}")
            for helper in ("test-support", "replay"):
                if helper in package["features"]:
                    errors.append(f"{name}: production crate declares forbidden {helper} feature")
            tokio_names = {dependency.get("rename") or dependency["name"]
                           for dependency in package["dependencies"] if dependency["name"] == "tokio"}
            if any(value in {f"{target}/test-util", f"{target}?/test-util"}
                   for values in package["features"].values() for value in values for target in tokio_names):
                errors.append(f"{name}: tokio test-util cannot be activated by a production feature")
            for dependency in package["dependencies"]:
                if dependency["kind"] != "dev" and dependency["name"] == "tokio" and "test-util" in dependency.get("features", []):
                    errors.append(f"{name}: tokio test-util is dev-only")
    return errors


def tree_features(output):
    result = {}
    for line in output.splitlines():
        if "|" not in line:
            continue
        # Keep Cargo {p} suffixes (including proc-macro and source paths) in the
        # identity: both trees use the same format, so comparisons stay consistent.
        package, features = line.split("|", 1)
        # Preserve distinct host/target feature selections instead of unioning them.
        # A selected command may omit contexts, but may not invent a different set.
        result.setdefault(package, set()).add(frozenset(filter(None, features.removesuffix(" (*)").split(","))))
    return result


def feature_differences(workspace, selected):
    errors = []
    for package, contexts in sorted(selected.items()):
        expected = workspace.get(package)
        if expected is None:
            errors.append(f"{package}: selected package absent from workspace tree")
        elif not contexts.issubset(expected):
            describe = lambda variants: sorted(sorted(features) for features in variants)
            errors.append(f"{package}: selected contexts {describe(contexts)}, workspace contexts {describe(expected)}")
    return errors


def isolated_cargo_home(source, destination):
    # Cargo holds an exclusive package-cache lock in CARGO_HOME for every resolution, which
    # serialises concurrent `cargo tree` runs. A private home that links the shared registry,
    # Git checkouts and config, but not the lock files or the global-cache tracker, lets each
    # worker resolve alone. Offline mode keeps workers from writing to the shared registry.
    for entry in source.iterdir():
        if entry.name not in {".package-cache", ".package-cache-mutate", ".global-cache"}:
            (destination / entry.name).symlink_to(entry, target_is_directory=entry.is_dir())
    return {**os.environ, "CARGO_HOME": str(destination), "CARGO_NET_OFFLINE": "true"}


def concurrent_trees(cargo, requests):
    """Run independent `cargo tree` requests concurrently, returning parsed trees in request order."""
    workers = min(len(requests), os.cpu_count() or 4) or 1
    source = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    with tempfile.TemporaryDirectory(prefix="build-graph-") as scratch:
        homes = queue.SimpleQueue()
        for index in range(workers):
            home = Path(scratch, str(index))
            home.mkdir()
            try:
                homes.put(isolated_cargo_home(source, home) if source.is_dir() else None)
            except OSError as error:
                # Without symlinks (unprivileged Windows) workers share the home and its lock.
                if index == 0:
                    print(f"build-graph: shared cargo home, resolutions run serially ({error})", file=sys.stderr)
                homes.put(None)

        def run(arguments):
            env = homes.get()
            try:
                return tree_features(cargo(*arguments, env=env))
            finally:
                homes.put(env)

        with ThreadPoolExecutor(max_workers=workers) as pool:
            return list(pool.map(run, requests))


def main(arguments=()):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", help="Cargo target triple for both layer and package feature trees (default: host)")
    options = parser.parse_args(arguments)
    target_arguments = ("--target", options.target) if options.target else ()
    root = Path(__file__).resolve().parents[2]

    def cargo(*arguments, env=None):
        return subprocess.run([os.environ.get("CARGO", "cargo"), "--color", "never", *arguments], cwd=root, check=True, capture_output=True,
                              text=True, env=env).stdout

    # Unfiltered metadata resolves and downloads every package for every platform. It must run
    # first: the concurrent trees below resolve offline from the cache it fills.
    metadata = json.loads(cargo("metadata", "--locked", "--format-version", "1"))
    own = own_members(metadata, root)
    errors = violations(metadata, own)
    tree_arguments = ("tree", "--locked", "--prefix", "none", "--format", "{p}|{f}")
    members = [package for package in metadata["packages"] if package["id"] in own]
    requests = [("vessel", (*tree_arguments, "-p", "flotilla-cli", "--edges", "normal,build", *target_arguments)),
                ("operator", (*tree_arguments, "-p", "flotilla", "--edges", "normal,build,dev", *target_arguments))]
    for group in ("base", "native"):
        selection = [argument for package in members if layer(package["name"]) == group
                     for argument in ("-p", package["name"])]
        if selection:
            for edges in ("normal,build", "normal,build,dev"):
                requests.append((("layer", group, edges), (*tree_arguments, *selection, "--edges", edges, *target_arguments)))
    for package in members:
        if package["name"] in C_FREE_BASE:
            # cargo tree resolves metadata only: Windows std need not be installed.
            requests.append((("windows", package["name"]), (*tree_arguments, "-p", package["name"], "--edges", "normal,build",
                                                           "--target", "x86_64-pc-windows-gnu")))
        for edges in ("normal,build", "normal,build,dev"):
            if edges == "normal,build" and is_testkit(package["name"]):
                continue
            requests.append((("package", package["name"], edges), (*tree_arguments, "-p", package["name"], "--edges", edges, *target_arguments)))
    trees = dict(zip((key for key, _ in requests), concurrent_trees(cargo, [arguments for _, arguments in requests])))
    errors.extend(vessel_graph_violations(trees["vessel"]))
    errors.extend(operator_graph_violations(trees["operator"]))
    # Resolver 2 unifies dependency features within a command. Compare to
    # the union of consumers in the same layer, not the unrelated native stack.
    workspace = {key[1:]: tree for key, tree in trees.items() if key[0] == "layer"}
    for package in members:
        if package["name"] in C_FREE_BASE:
            errors.extend(c_free_violations(package["name"], trees["windows", package["name"]]))
        for edges in ("normal,build", "normal,build,dev"):
            if edges == "normal,build" and is_testkit(package["name"]):
                continue
            selected = trees["package", package["name"], edges]
            if edges == "normal,build":
                for dependency, contexts in selected.items():
                    if dependency.startswith("tokio v") and any("test-util" in features for features in contexts):
                        errors.append(f"{package['name']}: production graph activates tokio test-util")
            errors.extend(f"{package['name']} ({edges}): {difference}"
                          for difference in feature_differences(workspace[layer(package["name"]), edges], selected))
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Workspace build graph ({options.target or 'host'}): C-free Windows base; production excludes testkits and test-util; layer-local build/test features reusable; vessel and operator CLIs exclude TUI")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
