import contextlib
import io
import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

from check import (AGENT_CONNECTOR, AGENT_CONNECTOR_FORBIDDEN, CAPABILITY_CRATES, C_FREE_BASE, DISCOVERY_FORBIDDEN, DRYDOCK_COMPOSITION, DRYDOCK_IMPLEMENTATION, READ_SURFACE, READ_SURFACE_DEPENDENTS, RESOURCE_EXEMPTIONS, SCHEMA_CRATES, STATE_MACHINES, STORE_BACKENDS, c_free_violations,
                   vessel_graph_violations, operator_graph_violations, feature_differences, is_testkit, layer, main, own_members, tree_features, violations)


# Explicit finite generator: the seven names are fixed by the amended contract,
# independent of the implementation's policy set (which might regress).
BASE_CRATES = (
    "flotilla-protocol", "flotilla-transport", "flotilla-paths",
    "flotilla-daemon-api",
    "flotilla-resources", "flotilla-client", "flotilla-config",
)


# This repository's root, where main() finds the members it checks.
REPOSITORY = Path(__file__).resolve().parents[2]


def package(name, normal=(), dev=(), build=(), features=None, source=None):
    return {
        "id": name, "name": name, "features": features or {}, "source": source,
        # As cargo metadata reports it: a workspace crate's manifest beneath the root, an external one's elsewhere.
        "manifest_path": str(REPOSITORY / "crates" / name / "Cargo.toml") if source is None else f"/registry/{name}/Cargo.toml",
        "dependencies": [{"name": target, "kind": kind, "rename": None, "features": []}
                         for kind, targets in ((None, normal), ("dev", dev), ("build", build)) for target in targets],
    }


def graph(*packages):
    return {"packages": packages, "workspace_members": [package["id"] for package in packages], "workspace_root": str(REPOSITORY)}


class BuildGraphContract(unittest.TestCase):
    def test_external_rigging_testkit_remains_dev_only(self):
        # ADR 0068: moving the replay crate outside the workspace must preserve the dev-only boundary.
        for kind in ("normal", "build", "dev"):
            metadata = graph(package("flotilla-provider-runtime", **{kind: ("rigging-replay-testkit",)}),
                             package("rigging-replay-testkit", source="git+https://github.com/flotilla-org/rigging?rev=abc#abc"))
            metadata["workspace_members"] = ["flotilla-provider-runtime"]
            expected = [] if kind == "dev" else ["flotilla-provider-runtime: production dependency on testkit rigging-replay-testkit"]
            self.assertEqual(violations(metadata), expected)

    def test_external_boundary_uses_repository_identity(self):
        # ADR 0068: every crate from Rigging is subject to the boundary, irrespective of its name.
        for name in ("rigging-replay-testkit", "renamed-testkit"):
            for source in ("git+https://github.com/flotilla-org/rigging?rev=abc#abc",
                           "git+https://github.com/flotilla-org/rigging.git?rev=abc#abc",
                           "git+https://github.com/other/rigging?rev=abc#abc", None):
                metadata = graph(package("consumer", normal=(name,)), package(name, source=source))
                metadata["workspace_members"] = ["consumer"]
                expected = [f"consumer: production dependency on testkit {name}"] if source and "flotilla-org/rigging" in source else []
                self.assertEqual(violations(metadata), expected)

    def test_drydock_crates_stay_in_the_composition_root(self):
        # A drydock repin rebuilds only the composition root. Finite generator: each consumer
        # against each edge kind and each spelling of drydock's source, renamed crates included.
        self.assertEqual(DRYDOCK_COMPOSITION, {"flotilla-daemon", DRYDOCK_IMPLEMENTATION})
        for consumer in ("flotilla-daemon", DRYDOCK_IMPLEMENTATION, "flotilla-environment", "flotilla-core", "flotilla"):
            for kind in ("normal", "build", "dev"):
                for name, source in (("drydock", "git+https://github.com/flotilla-org/drydock?rev=abc#abc"),
                                     ("renamed-agent", "git+https://github.com/flotilla-org/drydock.git?rev=abc#abc"),
                                     ("drydock", "git+https://github.com/other/drydock?rev=abc#abc"), ("drydock", None)):
                    with self.subTest(consumer=consumer, kind=kind, source=source):
                        metadata = graph(package(consumer, **{kind: (name,)}), package(name, source=source))
                        metadata["workspace_members"] = [consumer]
                        refused = (kind != "dev" and consumer not in DRYDOCK_COMPOSITION
                                   and source is not None and "flotilla-org/drydock" in source)
                        expected = [f"{consumer}: production dependency on drydock crate {name}; only the composition root "
                                    "(flotilla-daemon, flotilla-drydock) depends on drydock"] if refused else []
                        self.assertEqual(violations(metadata), expected)

    def test_monorepo_tree_scopes_the_check_to_flotilla_and_knows_in_tree_sources(self):
        # #4791 decision 4: in the tree, rigging and drydock are path packages beside flotilla;
        # they keep their boundary by directory, and other projects' crates are not governed.
        def at(entry, directory):
            return {**entry, "manifest_path": f"/tree/{directory}/{entry['name']}/Cargo.toml"}

        for project, kind in (("flotilla", None), ("flotilla", "dev"), ("rigging", None), ("drydock", None), ("wheelhouse", None)):
            with self.subTest(project=project, kind=kind):
                consumer = at(package("flotilla-environment", **{"normal" if kind is None else kind: ("renamed",)}), "flotilla/crates")
                dependency = at(package("renamed"), project)
                rigging_testkit = at(package("rigging-replay-testkit"), "rigging/crates")
                other = at(package("wheelhouse-core", normal=("rigging-replay-testkit",)), "wheelhouse/crates")
                metadata = {**graph(consumer, dependency, rigging_testkit, other), "workspace_root": "/tree"}
                own = own_members(metadata, "/tree/flotilla")
                self.assertEqual(own, {"flotilla-environment"} | ({"renamed"} if project == "flotilla" else set()))
                expected = []
                if project == "drydock" and kind is None:
                    expected = ["flotilla-environment: production dependency on drydock crate renamed; only the composition root "
                                "(flotilla-daemon, flotilla-drydock) depends on drydock"]
                # wheelhouse's own testkit edge is not flotilla's to refuse.
                self.assertEqual(violations(metadata, own), expected)
        # In-tree rigging crates stay subject to the testkit rule.
        consumer = at(package("flotilla-provider-runtime", normal=("rigging-replay-testkit",)), "flotilla/crates")
        metadata = {**graph(consumer, at(package("rigging-replay-testkit"), "rigging/crates")), "workspace_root": "/tree"}
        self.assertEqual(violations(metadata, own_members(metadata, "/tree/flotilla")),
                         ["flotilla-provider-runtime: production dependency on testkit rigging-replay-testkit"])

    def test_only_the_daemon_composes_the_drydock_implementation(self):
        for consumer in ("flotilla-daemon", "flotilla-environment", "flotilla-core", "flotilla-daemon-testkit"):
            for kind in ("normal", "build", "dev"):
                with self.subTest(consumer=consumer, kind=kind):
                    metadata = graph(package(consumer, **{kind: (DRYDOCK_IMPLEMENTATION,)}), package(DRYDOCK_IMPLEMENTATION))
                    refused = kind != "dev" and consumer != "flotilla-daemon"
                    expected = [f"{consumer}: production dependency on {DRYDOCK_IMPLEMENTATION}; only flotilla-daemon composes drydock"]
                    self.assertEqual(violations(metadata), expected if refused else [])

    def test_only_the_generic_read_surfaces_read_through_it(self):
        # #4412 E: a controller crate never reaches the generic reader; tests may use it anywhere.
        self.assertEqual(READ_SURFACE_DEPENDENTS, {"flotilla-projections", "flotilla-executor", "flotilla-core", "flotilla-daemon"})
        for consumer in ("flotilla-projections", "flotilla-daemon", "flotilla-provisioning", "flotilla-crew", "flotilla-engine-messages"):
            for kind in ("normal", "build", "dev"):
                with self.subTest(consumer=consumer, kind=kind):
                    metadata = graph(package(consumer, **{kind: (READ_SURFACE,)}), package(READ_SURFACE))
                    refused = kind != "dev" and consumer not in READ_SURFACE_DEPENDENTS
                    expected = [f"{consumer}: production dependency on {READ_SURFACE}; only the generic read surfaces "
                                "(flotilla-core, flotilla-daemon, flotilla-executor, flotilla-projections) read through it"]
                    self.assertEqual(violations(metadata), expected if refused else [])

    def test_only_the_store_crates_know_the_store_backend(self):
        # #5081: the backend is behind flotilla-engine-store's store module; tests may open its file.
        for backend in STORE_BACKENDS:
            for consumer in ("flotilla-core", "flotilla-daemon", "flotilla-provisioning", "flotilla-inbox", "flotilla-engine-store",
                             "flotilla-provisioning-testkit"):
                for kind in ("normal", "build", "dev"):
                    with self.subTest(consumer=consumer, backend=backend, kind=kind):
                        errors = violations(graph(package(consumer, **{kind: (backend,)}), package(backend)))
                        expected = f"{consumer}: production dependency on {backend}; use flotilla-engine-store's store module"
                        refused = kind != "dev" and consumer not in ("flotilla-engine-store", "flotilla-provisioning-testkit")
                        self.assertEqual(expected in errors, refused, errors)

    def test_vessel_cli_excludes_dashboard_dependencies(self):
        # ADR 0069: finite generator covers every renderer entry point, even transitively.
        for dependency in ("flotilla-tui", "ratatui", "ratatui-core", "ratatui-widgets", "tui-input", "catppuccin", "crokey", "flotilla-daemon", "flotilla-core"):
            with self.subTest(dependency=dependency):
                self.assertEqual(vessel_graph_violations({f"{dependency} v1.0": set()}),
                                 [f"vessel CLI: must not depend on {dependency}"])
        self.assertEqual(vessel_graph_violations({"flotilla-cli v0.1": set(), "flotilla-agent v0.1": set()}), [])

    def test_operator_cli_excludes_dashboard_and_terminal_dependencies(self):
        # #4263: every renderer and terminal-driver entry point is refused, even transitively.
        for dependency in ("flotilla-tui", "ratatui", "ratatui-core", "ratatui-widgets", "ratatui-crossterm", "tui-input",
                           "catppuccin", "crokey", "crossterm"):
            with self.subTest(dependency=dependency):
                self.assertEqual(operator_graph_violations({f"{dependency} v1.0": set()}),
                                 [f"flotilla: must not depend on {dependency}; the dashboard is the flotilla-tui sibling"])
        # The operator CLI still composes core and the daemon.
        self.assertEqual(operator_graph_violations({"flotilla-cli v0.1": set(), "flotilla-core v0.1": set(),
                                                    "flotilla-daemon v0.1": set(), "comfy-table v7": set()}), [])

    def test_state_machines_are_c_free_and_self_contained(self):
        # ADR 0064 / #3319: the engine is base-tier and may be a dev-dependency of anything.
        self.assertEqual(STATE_MACHINES, "flotilla-state-machines")
        self.assertEqual(layer(STATE_MACHINES), "base")
        self.assertEqual(violations(graph(
            package(STATE_MACHINES),
            package("flotilla-core", dev=(STATE_MACHINES,)),
        )), [])

    def state_machines_error(self, target):
        return (f"{STATE_MACHINES}: must not depend on {target}, directly or transitively; the engine depends only "
                "on flotilla-schema and what it may reach (flotilla-schema-derive, flotilla-address, flotilla-cbor, rigging-address, rigging-condition and "
                "flotilla-build-features anchors)")

    def test_state_machines_may_reach_the_schema_crate(self):
        # #3320 ruling 3: the engine uses flotilla-schema's shared types, and through it the
        # derive, flotilla-cbor and the build-feature anchors; normal and build edges alike.
        for kind in ("normal", "build"):
            with self.subTest(kind=kind):
                self.assertEqual(violations(graph(
                    package(STATE_MACHINES, **{kind: ("flotilla-schema",)}),
                    package("flotilla-schema", normal=("flotilla-schema-derive", "flotilla-cbor", "flotilla-build-features-base")),
                    package("flotilla-schema-derive", normal=("flotilla-build-features",)),
                    package("flotilla-cbor"), package("flotilla-build-features"),
                    package("flotilla-build-features-base", normal=("flotilla-build-features",)),
                )), [])

    def test_state_machines_reach_nothing_beyond_the_schema_crate(self):
        # Finite generator: the schema crate above flotilla-schema, base and native crates;
        # normal and build edges; direct, and through flotilla-schema (an allowed crate).
        for target in ("flotilla-schema-sqlite", "flotilla-resources", "flotilla-store", "flotilla-core"):
            for kind in ("normal", "build"):
                for middle in (target, "flotilla-schema"):
                    through = () if middle == target else (package(middle, normal=(target,)),)
                    with self.subTest(target=target, kind=kind, middle=middle):
                        errors = violations(graph(package(STATE_MACHINES, **{kind: (middle,)}), *through, package(target)))
                        self.assertIn(self.state_machines_error(target), errors)
                        self.assertEqual([error for error in errors if error.startswith(STATE_MACHINES)],
                                         [self.state_machines_error(target)])

    def test_no_production_crate_depends_on_state_machines(self):
        # Rule 2 makes "no runtime use yet" mechanical; a named allowlist relaxes it.
        for dependent in ("flotilla-store", "flotilla-messaging", "flotilla"):
            for kind in ("normal", "build"):
                with self.subTest(dependent=dependent, kind=kind):
                    self.assertEqual(violations(graph(
                        package(dependent, **{kind: (STATE_MACHINES,)}), package(STATE_MACHINES),
                    )), [f"{dependent}: production dependency on {STATE_MACHINES} outside its named dependents"])
                    with patch("check.STATE_MACHINE_DEPENDENTS", frozenset({dependent})):
                        self.assertEqual(violations(graph(
                            package(dependent, **{kind: (STATE_MACHINES,)}), package(STATE_MACHINES),
                        )), [])

    def test_inbox_is_an_isolated_engine_dependent(self):
        # #3316: both the backend and its dev-only contract suite may use the
        # engine, but live delivery cannot reach the backend yet.
        self.assertEqual(violations(graph(
            package("flotilla-inbox", normal=(STATE_MACHINES,)),
            package("flotilla-inbox-testkit", normal=("flotilla-inbox", "flotilla-quint-testkit", STATE_MACHINES)),
            package("flotilla-quint-testkit", normal=(STATE_MACHINES,)),
            package(STATE_MACHINES, dev=("flotilla-quint-testkit",)),
        )), [])
        for kind in ("normal", "build"):
            self.assertEqual(violations(graph(
                package("flotilla-crew", **{kind: ("flotilla-inbox",)}),
                package("flotilla-inbox"),
            )), ["flotilla-crew: production dependency on flotilla-inbox outside the Message engine's composition"])

    def test_the_message_engine_composes_the_engine_inbox(self):
        # #3317: the daemon and the engine Message path compose the engine inbox
        # and state machines; crates above reach it only
        # through them, and old admission still never reaches the engine.
        self.assertEqual(violations(graph(
            package("flotilla", normal=("flotilla-daemon",)),
            package("flotilla-daemon", normal=("flotilla-core", "flotilla-inbox", STATE_MACHINES)),
            package("flotilla-core", normal=("flotilla-engine-messages", "flotilla-engine-store", STATE_MACHINES)),
            package("flotilla-engine-messages", normal=("flotilla-inbox", "flotilla-engine-store", STATE_MACHINES)),
            package("flotilla-engine-store", normal=(STATE_MACHINES,)),
            package("flotilla-inbox", normal=(STATE_MACHINES,)),
            package(STATE_MACHINES),
        )), [])
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-inbox",)),
            package("flotilla-inbox"),
        )), ["flotilla-core: production dependency on flotilla-inbox outside the Message engine's composition"])
        # #3108: the engine Message path sits below the composition root and beside the capabilities.
        self.assertEqual(violations(graph(
            package("flotilla-engine-messages", normal=("flotilla-crew",)),
            package("flotilla-crew"),
        )), ["flotilla-engine-messages: must not depend on flotilla-crew, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-admission", normal=("flotilla-messaging",)),
            package("flotilla-messaging", normal=(STATE_MACHINES,)),
            package(STATE_MACHINES),
        )), [
            "flotilla-admission: must not depend on flotilla-state-machines, directly or transitively",
            f"flotilla-messaging: production dependency on {STATE_MACHINES} outside its named dependents",
        ])

    def test_messaging_reads_store_in_c_free_base(self):
        # Messaging is below capabilities, with resource-only receiver resolution.
        self.assertIn("flotilla-messaging", C_FREE_BASE)
        self.assertNotIn("flotilla-messaging", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-messaging", normal=("flotilla-store",)),
            package("flotilla-store", normal=("flotilla-resources",)),
            package("flotilla-resources"),
            package("flotilla-executor", normal=("flotilla-messaging",)),
        )), [])

    def test_messaging_refuses_upper_layers(self):
        # Finite generator covers every forbidden layer, direct/transitive and normal/build edges.
        for target in ("flotilla-core", "flotilla-daemon",
                       "flotilla-projections", "flotilla-credentials", *CAPABILITY_CRATES):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(f"flotilla-messaging: must not depend on {target}, directly or transitively",
                            violations(graph(package("flotilla-messaging", **{kind: (middle,)}),
                                             package("adapter", normal=(target,)), package(target))))

    def test_observation_refuses_upper_layers(self):
        self.assertNotIn("flotilla-observation", CAPABILITY_CRATES)
        # Finite generator covers every forbidden layer, direct/transitive and normal/build edges.
        for target in ("flotilla-core", "flotilla-daemon",
                       "flotilla-projections", "flotilla-credentials", "flotilla-messaging",
                       "flotilla-forge-github", "flotilla-forge-forgejo", "flotilla-github-providers", "flotilla-forgejo-providers",
                       "flotilla-discovery", "flotilla-environment", "flotilla-vcs", "flotilla-terminal", "flotilla-agent",
                       "flotilla-ai-utility", "flotilla-cloud-agent", "flotilla-dummy-fleet", "flotilla-fake-forge", *CAPABILITY_CRATES):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(f"flotilla-observation: must not depend on {target}, directly or transitively",
                            violations(graph(package("flotilla-observation", **{kind: (middle,)}),
                                             package("adapter", normal=(target,)), package(target))))

    def test_schema_crates_are_a_self_contained_stack(self):
        # #3320: derive and schema are C-free base crates; sqlite is native. Each may use
        # flotilla-cbor, the schema crates below it and the build-feature anchors.
        self.assertEqual(SCHEMA_CRATES, ("flotilla-schema-derive", "flotilla-schema", "flotilla-schema-sqlite"))
        self.assertEqual([layer(name) for name in SCHEMA_CRATES], ["base", "base", "native"])
        self.assertEqual(violations(graph(
            package("flotilla-schema-derive", normal=("flotilla-build-features",)),
            package("flotilla-schema", normal=("flotilla-schema-derive", "flotilla-address", "flotilla-cbor",
                                               "flotilla-build-features-base")),
            package("flotilla-schema-sqlite", normal=("flotilla-schema", "flotilla-cbor", "flotilla-build-features-sqlite"),
                    build=("flotilla-build-features",), dev=("flotilla-resources",)),
            package("flotilla-address"), package("flotilla-cbor"), package("flotilla-resources"),
            package("flotilla-build-features"), package("flotilla-build-features-base", normal=("flotilla-build-features",)),
            package("flotilla-build-features-sqlite", normal=("flotilla-build-features",)),
        )), [])

    def schema_error(self, schema, target):
        return (f"{schema}: must not depend on {target}, directly or transitively; schema crates depend only "
                "on flotilla-address, flotilla-cbor, rigging-address, rigging-condition, lower schema crates and flotilla-build-features anchors")

    def test_schema_crates_refuse_other_workspace_crates(self):
        # Explicit finite generator: every schema crate, each forbidden family named by #3320,
        # normal and build edges, direct and through an otherwise-allowed crate.
        for schema in SCHEMA_CRATES:
            for target in ("flotilla-resources", "flotilla-store",
                           "flotilla-core", "flotilla-daemon",
                           "flotilla-executor", "flotilla-protocol"):
                for kind in ("normal", "build"):
                    for middle in (target, "flotilla-cbor"):
                        through = () if middle == target else (package(middle, normal=(target,)),)
                        with self.subTest(schema=schema, target=target, kind=kind, middle=middle):
                            self.assertEqual(violations(graph(
                                package(schema, **{kind: (middle,)}), *through, package(target),
                            )), [self.schema_error(schema, target)])

    def test_only_the_sqlite_schema_crate_reaches_rigging_sqlite(self):
        # rigging#117: the engine log's file goes through it; the crates below hold no file.
        file = (package("rigging-sqlite", normal=("rigging-process",)), package("rigging-process"))
        self.assertEqual(violations(graph(package("flotilla-schema-sqlite", normal=("rigging-sqlite",)), *file)), [])
        for schema in SCHEMA_CRATES[:2]:
            with self.subTest(schema=schema):
                self.assertEqual(violations(graph(package(schema, normal=("rigging-sqlite",)), *file)),
                                 [self.schema_error(schema, "rigging-process"), self.schema_error(schema, "rigging-sqlite")])

    def test_schema_crates_refuse_upward_schema_edges(self):
        # The stack runs derive, then schema, then sqlite; never upward, directly or transitively.
        for low, high in (("flotilla-schema-derive", "flotilla-schema"), ("flotilla-schema-derive", "flotilla-schema-sqlite"),
                          ("flotilla-schema", "flotilla-schema-sqlite")):
            for kind in ("normal", "build"):
                with self.subTest(low=low, high=high, kind=kind):
                    errors = violations(graph(package(low, **{kind: (high,)}), package(high)))
                    self.assertEqual(errors, [self.schema_error(low, high)])
        errors = violations(graph(package("flotilla-schema-derive", normal=("flotilla-cbor",)),
                                  package("flotilla-cbor", normal=("flotilla-schema",)), package("flotilla-schema")))
        self.assertEqual(errors, [self.schema_error("flotilla-schema-derive", "flotilla-schema")])

    def test_capability_reads_store_and_lower_crates(self):
        # ADR 0060 stream 3: executor may read resources, while core composes it.
        self.assertIn("flotilla-executor", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-executor",)),
            package("flotilla-executor", normal=("flotilla-store", "flotilla-discovery")),
            package("flotilla-store", normal=("flotilla-resources",)),
            package("flotilla-resources"), package("flotilla-discovery"),
        )), [])

    def test_capabilities_refuse_upward_and_other_capability_edges(self):
        # Explicit finite generator spans direct/transitive normal/build edges.
        # A second capability proves that ports cannot be replaced by crate edges.
        for target in ("flotilla-core", "flotilla-daemon",
                       "flotilla-projections", "flotilla-credentials", "flotilla-provisioning"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        with patch("check.CAPABILITY_CRATES",
                                   CAPABILITY_CRATES | {"flotilla-provisioning"}):
                            self.assertIn(
                                f"flotilla-executor: must not depend on {target}, directly or transitively",
                                violations(graph(
                                    package("flotilla-executor", **{kind: (middle,)}),
                                    package("adapter", normal=(target,)), package(target),
                                )),
                            )

    def test_projections_reads_lower_crates_and_refuses_capability_edges(self):
        # #3296: projections is a capability below core, with no path back to
        # composition or another capability. Cover direct and transitive edges,
        # normal and build dependencies, and the permitted store-only graph.
        self.assertIn("flotilla-projections", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-projections",)),
            package("flotilla-projections", normal=("flotilla-store",)),
            package("flotilla-store", normal=("flotilla-resources",)),
            package("flotilla-resources"),
        )), [])
        for target in ("flotilla-core", "flotilla-daemon", "flotilla-executor", "flotilla-credentials"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(
                            f"flotilla-projections: must not depend on {target}, directly or transitively",
                            violations(graph(
                                package("flotilla-projections", **{kind: (middle,)}),
                                package("adapter", normal=(target,)), package(target),
                            )),
                        )

    def test_admission_refuses_capabilities_and_core(self):
        # Explicit finite generator: admission refuses every other capability,
        # composition and engine target through direct/transitive normal/build edges.
        self.assertIn("flotilla-admission", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-admission",)),
            package("flotilla-admission", normal=("flotilla-store", "flotilla-observation", "flotilla-discovery")),
            package("flotilla-store"), package("flotilla-observation"), package("flotilla-discovery"),
        )), [])
        targets = {"flotilla-core", "flotilla-daemon", "flotilla-credentials", STATE_MACHINES}
        targets.update(CAPABILITY_CRATES - {"flotilla-admission"})
        for target in sorted(targets):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(f"flotilla-admission: must not depend on {target}, directly or transitively",
                            violations(graph(package("flotilla-admission", **{kind: (middle,)}),
                                             package("adapter", normal=(target,)), package(target))))
        # Lower providers cannot turn the capability into their dependency.
        for provider in ("flotilla-discovery", "flotilla-agent", "flotilla-vcs", "flotilla-github-providers", "flotilla-forgejo-providers"):
            for kind in ("normal", "build"):
                for middle in ("flotilla-admission", "adapter"):
                    with self.subTest(provider=provider, kind=kind, middle=middle):
                        self.assertIn(f"{provider}: must not depend on flotilla-admission, directly or transitively",
                            violations(graph(package(provider, **{kind: (middle,)}),
                                             package("adapter", normal=("flotilla-admission",)), package("flotilla-admission"))))

    def test_provisioning_refuses_capabilities_and_core(self):
        # Explicit finite generator: provisioning refuses every other capability,
        # composition target through direct/transitive normal/build edges.
        self.assertIn("flotilla-provisioning", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-provisioning",)),
            package("flotilla-provisioning", normal=("flotilla-store", "flotilla-observation", "flotilla-discovery")),
            package("flotilla-store"), package("flotilla-observation"), package("flotilla-discovery"),
        )), [])
        targets = {"flotilla-core", "flotilla-daemon", "flotilla-credentials"}
        targets.update(CAPABILITY_CRATES - {"flotilla-provisioning"})
        for target in sorted(targets):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(f"flotilla-provisioning: must not depend on {target}, directly or transitively",
                            violations(graph(package("flotilla-provisioning", **{kind: (middle,)}),
                                             package("adapter", normal=(target,)), package(target))))
        # Lower providers cannot turn the capability into their dependency.
        for provider in ("flotilla-discovery", "flotilla-agent", "flotilla-vcs", "flotilla-github-providers", "flotilla-forgejo-providers"):
            for kind in ("normal", "build"):
                for middle in ("flotilla-provisioning", "adapter"):
                    with self.subTest(provider=provider, kind=kind, middle=middle):
                        self.assertIn(f"{provider}: must not depend on flotilla-provisioning, directly or transitively",
                            violations(graph(package(provider, **{kind: (middle,)}),
                                             package("adapter", normal=("flotilla-provisioning",)), package("flotilla-provisioning"))))

    def test_crew_refuses_capabilities_and_core(self):
        # Explicit finite generator: crew refuses every other capability,
        # composition and engine target through direct/transitive normal/build edges.
        self.assertIn("flotilla-crew", CAPABILITY_CRATES)
        self.assertEqual(violations(graph(
            package("flotilla-core", normal=("flotilla-crew",)),
            package("flotilla-crew", normal=("flotilla-store", "flotilla-observation", "flotilla-messaging", "flotilla-vcs")),
            package("flotilla-store"), package("flotilla-observation"), package("flotilla-messaging"), package("flotilla-vcs"),
        )), [])
        targets = {"flotilla-core", "flotilla-daemon", "flotilla-credentials", STATE_MACHINES}
        targets.update(CAPABILITY_CRATES - {"flotilla-crew"})
        for target in sorted(targets):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertIn(f"flotilla-crew: must not depend on {target}, directly or transitively",
                            violations(graph(package("flotilla-crew", **{kind: (middle,)}),
                                             package("adapter", normal=(target,)), package(target))))
        # Lower providers cannot turn the capability into their dependency.
        for provider in ("flotilla-discovery", "flotilla-agent", "flotilla-vcs", "flotilla-messaging", "flotilla-observation"):
            for kind in ("normal", "build"):
                for middle in ("flotilla-crew", "adapter"):
                    with self.subTest(provider=provider, kind=kind, middle=middle):
                        self.assertIn(f"{provider}: must not depend on flotilla-crew, directly or transitively",
                            violations(graph(package(provider, **{kind: (middle,)}),
                                             package("adapter", normal=("flotilla-crew",)), package("flotilla-crew"))))

    def test_components_refuse_capability_reachbacks(self):
        # A lower component cannot gain an upward dependency on the executor.
        self.assertIn(
            "flotilla-discovery: must not depend on flotilla-executor, directly or transitively",
            violations(graph(package("flotilla-discovery", normal=("flotilla-executor",)),
                             package("flotilla-executor"))),
        )

    def test_provider_runtime_is_native_and_independent(self):
        # ADR 0060: runtime is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-provider-runtime"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-provider-runtime", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-provider-runtime: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-provider-runtime", normal=("flotilla-protocol", "rigging-tls")),
            package("flotilla-core", normal=("flotilla-provider-runtime",)),
            package("flotilla-protocol"), package("rigging-tls"),
        )), [])

    def test_config_is_base_and_independent(self):
        # ADR 0060 step 4: host-local configuration is a C-free base crate that
        # discovery and components may read, but it cannot reach upward.
        self.assertEqual(layer("flotilla-config"), "base")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-config", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-config: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-config", normal=("flotilla-protocol", "flotilla-paths", "flotilla-resources")),
            package("flotilla-discovery-api", normal=("flotilla-config",)),
            package("flotilla-core", normal=("flotilla-config", "flotilla-discovery-api")),
            package("flotilla-protocol"), package("flotilla-paths"), package("flotilla-resources"),
        )), [])

    def test_discovery_api_is_native_and_independent(self):
        # ADR 0060: discovery API is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-discovery-api"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-discovery-api", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-discovery-api: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-discovery-api", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-discovery-api",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_vcs_is_native_and_independent(self):
        # ADR 0060: VCS is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-vcs"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-vcs", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-vcs: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-vcs", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-vcs",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_charter_is_native_and_independent(self):
        # ADR 0060: Charter reads through VCS, so it is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-charter"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-charter", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-charter: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-charter", normal=("flotilla-vcs", "flotilla-resources")),
            package("flotilla-core", normal=("flotilla-charter",)),
            package("flotilla-vcs"), package("flotilla-resources"),
        )), [])

    def test_environment_is_native_and_independent(self):
        # ADR 0060: environment is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-environment"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-environment", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-environment: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-environment", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-environment",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_terminal_is_native_and_independent(self):
        # ADR 0060: terminal component is native, but cannot reach composition or store crates.
        self.assertEqual(layer("flotilla-terminal"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-terminal", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-terminal: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-terminal", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-terminal",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_terminal_refuses_resource_records(self):
        # #2951 ruling 6: flotilla-terminal declares no flotilla-resources edge, normal or build.
        for kind in ("normal", "build"):
            with self.subTest(kind=kind):
                self.assertEqual(violations(graph(
                    package("flotilla-terminal", **{kind: ("flotilla-resources",)}), package("flotilla-resources"),
                )), ["flotilla-terminal: must not depend directly on flotilla-resources"])
        # The rule is about direct edges: discovery-api still reaches resources through flotilla-config.
        self.assertEqual(violations(graph(
            package("flotilla-terminal", normal=("flotilla-discovery-api",)),
            package("flotilla-discovery-api", normal=("flotilla-resources",)), package("flotilla-resources"),
        )), [])
        # A dev-only edge is not a production dependency.
        self.assertEqual(violations(graph(
            package("flotilla-terminal", dev=("flotilla-resources",)), package("flotilla-resources"),
        )), [])

    def test_agent_connector_is_base_and_refuses_resources_and_stores(self):
        # #3545: the contract crate is C-free base and reaches no resource or store crate.
        self.assertEqual(AGENT_CONNECTOR, "flotilla-agent-connector")
        self.assertEqual(layer(AGENT_CONNECTOR), "base")
        # Finite generator: every forbidden crate named by the contract, direct and transitive, normal and build edges.
        for target in ("flotilla-resources", "flotilla-store",
                       "flotilla-engine-store", "flotilla-schema-sqlite"):
            self.assertIn(target, AGENT_CONNECTOR_FORBIDDEN)
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package(AGENT_CONNECTOR, **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"{AGENT_CONNECTOR}: must not depend on {target}, directly or transitively"])
        # Consumers above the store may depend on the contract.
        self.assertEqual(violations(graph(
            package("flotilla-messaging", normal=(AGENT_CONNECTOR, "flotilla-store")),
            package(AGENT_CONNECTOR), package("flotilla-store", normal=("flotilla-resources",)), package("flotilla-resources"),
        )), [])

    def test_cloud_agent_is_native_and_independent(self):
        # Issue #3037 / ADR 0060: cloud-agent is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-cloud-agent"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-cloud-agent", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-cloud-agent: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-cloud-agent", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-cloud-agent",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_ai_utility_is_native_and_independent(self):
        # Issue #3038 / ADR 0060: ai-utility is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-ai-utility"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-ai-utility", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-ai-utility: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-ai-utility", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-ai-utility",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_forge_github_is_native_and_independent(self):
        # Issue #3039 / ADR 0060: forge-github is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-forge-github"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-forge-github", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-forge-github: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-forge-github", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-forge-github",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_forgejo_is_native_and_independent(self):
        # Issue #3040 / ADR 0060: forge-forgejo is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-forge-forgejo"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-forge-forgejo", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-forge-forgejo: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-forge-forgejo", normal=("flotilla-protocol", "flotilla-provider-runtime")),
            package("flotilla-core", normal=("flotilla-forge-forgejo",)),
            package("flotilla-protocol"), package("flotilla-provider-runtime"),
        )), [])

    def test_change_request_is_native_and_independent(self):
        # Issue #2749 / ADR 0060: change-request is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-change-request"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-change-request", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-change-request: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-change-request", normal=("flotilla-protocol",)),
            package("flotilla-core", normal=("flotilla-change-request",)),
            package("flotilla-protocol"),
        )), [])

    def test_issue_tracker_is_native_and_independent(self):
        # Issue #2749 / ADR 0060: issue-tracker is native and cannot reach composition or storage.
        self.assertEqual(layer("flotilla-issue-tracker"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-issue-tracker", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-issue-tracker: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-issue-tracker", normal=("flotilla-protocol",)),
            package("flotilla-core", normal=("flotilla-issue-tracker",)),
            package("flotilla-protocol"),
        )), [])

    def test_forge_traits_cannot_reach_forge_clients_or_providers(self):
        # #3480: trait users must never inherit a forge implementation.
        for component in ("flotilla-change-request", "flotilla-issue-tracker"):
            for target in ("flotilla-forge-github", "flotilla-forge-forgejo", "flotilla-github-providers", "flotilla-forgejo-providers"):
                self.assert_boundary(component, target)

    def test_forge_providers_cannot_reach_orchestration(self):
        # #3480: forge providers stay below capabilities and composition.
        for component in ("flotilla-github-providers", "flotilla-forgejo-providers"):
            for target in ("flotilla-executor", "flotilla-projections", "flotilla-core", "flotilla-daemon", "flotilla-messaging", "flotilla-observation"):
                self.assert_boundary(component, target)

    def assert_boundary(self, component, target):
        for kind in ("normal", "build"):
            for middle in (target, "adapter"):
                with self.subTest(component=component, target=target, kind=kind, middle=middle):
                    self.assertEqual(violations(graph(
                        package(component, **{kind: (middle,)}),
                        package("adapter", normal=(target,)), package(target),
                    )), [f"{component}: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(package(component, dev=(target,)), package(target))), [])

    def test_agent_is_native_and_independent(self):
        # Issue #2749 / ADR 0060: agent harness adapters build on vcs and terminal, never composition or storage.
        self.assertEqual(layer("flotilla-agent"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-agent", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-agent: must not depend on {target}, directly or transitively"])
        self.assertEqual(violations(graph(
            package("flotilla-agent", normal=("flotilla-vcs", "flotilla-terminal", "flotilla-protocol")),
            package("flotilla-vcs", normal=("flotilla-protocol",)), package("flotilla-terminal", normal=("flotilla-protocol",)),
            package("flotilla-core", normal=("flotilla-agent", "flotilla-vcs", "flotilla-terminal")),
            package("flotilla-protocol"),
        )), [])

    def test_discovery_is_native_and_independent(self):
        # Issue #2749 / ADR 0060: discovery assembles the provider type crates, never composition or storage.
        self.assertEqual(layer("flotilla-discovery"), "native")
        for target in ("flotilla-core", "flotilla-projections", "flotilla-credentials",
                       "flotilla-daemon", "flotilla-store"):
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-discovery", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-discovery: must not depend on {target}, directly or transitively"])
        type_crates = ("flotilla-agent", "flotilla-vcs", "flotilla-terminal", "flotilla-environment", "flotilla-cloud-agent",
                       "flotilla-ai-utility", "flotilla-change-request", "flotilla-issue-tracker")
        # Type crates may test through the discovery testkit, closing a dev-only cycle.
        self.assertEqual(violations(graph(
            package("flotilla-discovery", normal=type_crates + ("flotilla-discovery-api",)),
            *(package(name, normal=("flotilla-discovery-api",), dev=("flotilla-discovery-testkit",)) for name in type_crates),
            package("flotilla-discovery-api", normal=("flotilla-provider-runtime",)), package("flotilla-provider-runtime"),
            package("flotilla-core", normal=("flotilla-discovery",) + type_crates),
            package("flotilla-discovery-testkit", normal=("flotilla-discovery",)),
        )), [])

    def test_discovery_cannot_reach_environment_consumers(self):
        # #3524: EnvironmentManager and its ports live in discovery; the executor, admission,
        # projections, core and daemon consume them. Explicit generator, independent of the policy set.
        consumers = ("flotilla-executor", "flotilla-admission", "flotilla-projections", "flotilla-core", "flotilla-daemon")
        self.assertTrue(set(consumers) - {"flotilla-core", "flotilla-daemon"} <= CAPABILITY_CRATES)
        for target in (*consumers, *sorted(CAPABILITY_CRATES)):
            self.assertIn(target, DISCOVERY_FORBIDDEN)
            for kind in ("normal", "build"):
                for middle in (target, "adapter"):
                    with self.subTest(target=target, kind=kind, middle=middle):
                        self.assertEqual(violations(graph(
                            package("flotilla-discovery", **{kind: (middle,)}),
                            package("adapter", normal=(target,)), package(target),
                        )), [f"flotilla-discovery: must not depend on {target}, directly or transitively"])
        # Discovery reads config and resources; consumers depend on discovery, never the reverse.
        self.assertEqual(violations(graph(
            package("flotilla-discovery", normal=("flotilla-config", "flotilla-resources", "flotilla-environment")),
            package("flotilla-config", normal=("flotilla-resources",)), package("flotilla-resources"), package("flotilla-environment"),
            *(package(name, normal=("flotilla-discovery",)) for name in consumers),
        )), [])

    def test_credentials_cannot_depend_on_core(self):
        # ADR 0060 step 4: the capability contract lives in its own crate.
        message = "flotilla-credentials: must not depend on flotilla-core, directly, transitively or as a dev-dependency"
        for kind in ("normal", "dev", "build"):
            with self.subTest(kind=kind):
                self.assertEqual(violations(graph(
                    package("flotilla-credentials", **{kind: ("flotilla-core",)}), package("flotilla-core"),
                )), [message])
        self.assertEqual(violations(graph(
            package("flotilla-credentials", normal=("adapter",)),
            package("adapter", normal=("flotilla-core",)), package("flotilla-core"),
        )), [message])
        self.assertEqual(violations(graph(
            package("flotilla-credentials", normal=("flotilla-capability-contract",)), package("flotilla-capability-contract"),
            package("flotilla-core", normal=("flotilla-capability-contract",)),
            package("flotilla-daemon", normal=("flotilla-core", "flotilla-credentials")),
        )), [])

    def test_testkit_names(self):
        for name in ("flotilla-store-testkit", "future-testkit", "flotilla-test-support"):
            self.assertTrue(is_testkit(name))
        for name in ("flotilla-core", "testkit-like", "flotilla-test-support-extra"):
            self.assertFalse(is_testkit(name))

    def test_empty_and_downward_graphs_are_valid(self):
        # Lower crates may use unrelated shared test helpers; higher crates may
        # test their normal dependencies, including redundant dev declarations.
        self.assertEqual(violations(graph()), [])
        self.assertEqual(violations(graph(
            package("protocol", dev=("helpers",)), package("helpers"),
            package("core", normal=("protocol",), dev=("protocol",)),
            package("controllers", normal=("core",), dev=("core",)),
        )), [])

    def test_direct_and_transitive_upward_edges_are_rejected(self):
        # Test ownership must not close a cycle through normal library edges.
        for target in ("core", "controllers"):
            with self.subTest(target=target):
                errors = violations(graph(
                    package("resources", dev=(target,)),
                    package("core", normal=("resources",)),
                    package("controllers", normal=("core",)),
                ))
                self.assertEqual(len(errors), 1)
                self.assertIn(f"upward dev-dependency on {target}", errors[0])

    def test_upward_path_through_build_dependency_is_rejected(self):
        # Build scripts also put a higher crate above the lower library.
        self.assertEqual(len(violations(graph(
            package("lower", dev=("higher",)), package("higher", build=("middle",)),
            package("middle", normal=("lower",)),
        ))), 1)

    def test_client_cannot_compile_core(self):
        # ADR 0060 step 2: neither a direct nor an indirect production edge may
        # make a client build compile core, including build-script edges.
        for kind in ("normal", "build"):
            for middle in ("flotilla-core", "adapter"):
                with self.subTest(kind=kind, middle=middle):
                    errors = violations(graph(
                        package("flotilla-client", **{kind: (middle,)}),
                        package("adapter", normal=("flotilla-core",)),
                        package("flotilla-core"),
                    ))
                    self.assertEqual(errors, ["flotilla-client: must not depend on flotilla-core, directly or transitively"])

    def test_client_downward_types_and_unrelated_core_are_valid(self):
        # Client retains resource types and the extracted API/path interfaces;
        # core may consume those same lower crates without reversing the edge.
        self.assertEqual(violations(graph(
            package("flotilla-client", normal=("flotilla-paths", "flotilla-daemon-api", "flotilla-resources")),
            package("flotilla-core", normal=("flotilla-paths", "flotilla-daemon-api")),
            package("flotilla-paths"), package("flotilla-daemon-api"), package("flotilla-resources"),
        )), [])

    def test_non_workspace_dependencies_do_not_define_layers(self):
        # External test frameworks are outside workspace ownership constraints.
        self.assertEqual(violations(graph(package("core", dev=("hegeltest",)))), [])

    def test_production_helpers_and_features_are_rejected(self):
        # The issue contract excludes helpers from production, including build edges.
        for kind in ("normal", "build"):
            for target in ("flotilla-store-testkit", "flotilla-test-support"):
                with self.subTest(kind=kind, target=target):
                    errors = violations(graph(package("core", **{kind: (target,)}), package(target)))
                    self.assertIn("production dependency on testkit", errors[0])
        for helper in ("test-support", "replay"):
            errors = violations(graph(package("core", features={"default": [helper], helper: []})))
            self.assertIn("forbidden", errors[0])

    def test_testkit_may_depend_on_the_library_it_tests(self):
        # Cargo dev cycles keep helper ownership outside the production library.
        self.assertEqual(violations(graph(
            package("core", dev=("flotilla-discovery-testkit",)),
            package("flotilla-discovery-testkit", normal=("core",)),
        )), [])

    def test_tokio_test_util_is_dev_only(self):
        # Both direct production and build-script activations are forbidden.
        for kind in (None, "build", "dev"):
            core = package("core")
            core["dependencies"].append({"name": "tokio", "kind": kind, "features": ["test-util"]})
            errors = violations(graph(core))
            self.assertEqual(len(errors), 0 if kind == "dev" else 1)

    def test_production_feature_aliases_cannot_activate_test_util(self):
        # Disabled and optional aliases still violate the dev-only declaration rule.
        for alias in ("tokio/test-util", "tokio?/test-util", "runtime/test-util", "runtime?/test-util"):
            with self.subTest(alias=alias):
                core = package("core", features={"hidden-helper": [alias]})
                core["dependencies"].append({"name": "tokio", "rename": "runtime" if alias.startswith("runtime") else None, "kind": None, "features": []})
                self.assertIn("production feature", violations(graph(core))[0])


class LayerContract(unittest.TestCase):
    def test_protocol_descriptors_real_cargo_graph(self):
        # ADR 0067: exercise the current production graph, not only a synthetic parser input.
        root = Path(__file__).resolve().parents[2]
        result = subprocess.run(["cargo", "tree", "--manifest-path", str(root / "Cargo.toml"),
                                 "--locked", "-p", "flotilla-protocol", "--edges", "normal,build",
                                 "--prefix", "none", "--format", "{p}|{f}"],
                                check=True, capture_output=True, text=True)
        tree = tree_features(result.stdout)
        for expected in ("flotilla-schema", "flotilla-schema-derive", "flotilla-build-features-types"):
            self.assertTrue(any(package.split()[0] == expected for package in tree), expected)
        self.assertEqual(c_free_violations("flotilla-protocol", tree), [])

    def test_protocol_descriptors_keep_the_graph_storage_free(self):
        # ADR 0067: enumerate the allowed descriptor stack and both SQLite C entry points.
        descriptor_tree = "flotilla-protocol v0.1|\nflotilla-schema v0.1|\nflotilla-schema-derive v0.1|\nflotilla-build-features-types v0.1|"
        self.assertEqual(c_free_violations("flotilla-protocol", tree_features(descriptor_tree)), [])
        for dependency in ("rusqlite", "libsqlite3-sys"):
            self.assertTrue(c_free_violations("flotilla-protocol", tree_features(descriptor_tree + f"\n{dependency} v1|bundled")))

    def test_named_base_graphs_reject_c_dependencies(self):
        # Contract 1: exhaust the five base crates and representative SQLite,
        # TLS and future C compiler drivers, including duplicate tree contexts.
        for name in BASE_CRATES:
            for dependency in ("rusqlite", "libsqlite3-sys", "ring", "cc", "cmake", "autotools", "aws-lc-sys"):
                with self.subTest(name=name, dependency=dependency):
                    tree = tree_features(f"{name} v0.1|\nnew-anchor v1|\n{dependency} v1|std\n{dependency} v1|std (*)")
                    errors = c_free_violations(name, tree)
                    self.assertEqual(len(errors), 1)
                    self.assertIn(dependency, errors[0])

    def test_cli_checks_each_windows_base_graph_for_transitive_c(self):
        # Process-boundary fake: Cargo returns a Rust-only Linux graph, but a
        # future anchor brings a C compiler only into the Windows graph. The CLI
        # must reject it for every contracted base crate, not merely test a helper.
        for name in BASE_CRATES:
            for dependency in ("ring", "cc"):
                with self.subTest(name=name, dependency=dependency):
                    metadata = graph(package(name, normal=("future-anchor",)), package("future-anchor"))

                    def cargo_result(arguments, **kwargs):
                        if "metadata" in arguments:
                            output = json.dumps(metadata)
                        else:
                            selected = [arguments[index + 1] for index, value in enumerate(arguments) if value == "-p"]
                            packages = set(selected)
                            if name in packages:
                                packages.add("future-anchor")
                            if "--target" in arguments:
                                packages.add(dependency)
                            output = "\n".join(f"{package} v1|" for package in sorted(packages))
                        return subprocess.CompletedProcess(arguments, 0, stdout=output, stderr="")

                    diagnostic = io.StringIO()
                    with patch("check.subprocess.run", side_effect=cargo_result), contextlib.redirect_stderr(diagnostic):
                        self.assertEqual(main(), 1)
                    self.assertIn(f"{name}: Windows production graph compiles C through {dependency}", diagnostic.getvalue())

    def test_cli_anchor_test_util_stays_on_dev_edges(self):
        # Cargo boundary scenario: a consumer reaches Tokio through either
        # anchor. Dev trees may enable test-util; production trees must not,
        # even if an indirect activation escapes manifest-level validation.
        for anchor in ("flotilla-build-features-async", "flotilla-build-features-http-server"):
            for leak in (False, True):
                with self.subTest(anchor=anchor, leak=leak):
                    metadata = graph(package("consumer", normal=(anchor,)), package(anchor, dev=("tokio",)))

                    def cargo_result(arguments, **kwargs):
                        if "metadata" in arguments:
                            output = json.dumps(metadata)
                        else:
                            selected = [arguments[index + 1] for index, value in enumerate(arguments) if value == "-p"]
                            packages = set(selected) | {anchor}
                            edges = arguments[arguments.index("--edges") + 1]
                            features = "full,test-util" if leak or "dev" in edges else "full"
                            output = "\n".join(f"{name} v1|" for name in sorted(packages)) + f"\ntokio v1|{features}"
                        return subprocess.CompletedProcess(arguments, 0, stdout=output, stderr="")

                    diagnostic = io.StringIO()
                    with patch("check.subprocess.run", side_effect=cargo_result), contextlib.redirect_stderr(diagnostic), contextlib.redirect_stdout(io.StringIO()):
                        self.assertEqual(main(), int(leak))
                    if leak:
                        self.assertIn("production graph activates tokio test-util", diagnostic.getvalue())
                    else:
                        self.assertEqual(diagnostic.getvalue(), "")

    def test_cli_target_specific_features_and_negative_control(self):
        # Process-boundary fake: macOS alone introduces libc through a target
        # dependency. Every build/test comparison must use that target, and
        # dropping its std anchor must fail rather than silently check Linux.
        for target in ("aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu"):
            for drift_edges in (None, "normal,build", "normal,build,dev"):
                with self.subTest(target=target, drift_edges=drift_edges):
                    metadata = graph(package("consumer", normal=("anchor",)), package("anchor"))
                    metadata["packages"][0]["dependencies"].append({
                        "name": "libc", "kind": None, "rename": None,
                        "features": [], "target": 'cfg(target_os = "macos")',
                    })

                    def cargo_result(arguments, **kwargs):
                        if "metadata" in arguments:
                            output = json.dumps(metadata)
                        else:
                            selected = [arguments[index + 1] for index, value in enumerate(arguments) if value == "-p"]
                            actual_target = arguments[arguments.index("--target") + 1] if "--target" in arguments else "host"
                            self.assertEqual(actual_target, target)
                            output = "\n".join(f"{name} v1|" for name in sorted(set(selected) | {"anchor"}))
                            if actual_target == "aarch64-apple-darwin":
                                edges = arguments[arguments.index("--edges") + 1]
                                features = "" if len(selected) == 1 and edges == drift_edges else "default,std"
                                output += f"\nlibc v0.2|{features}"
                        return subprocess.CompletedProcess(arguments, 0, stdout=output, stderr="")

                    diagnostic = io.StringIO()
                    with patch("check.subprocess.run", side_effect=cargo_result), contextlib.redirect_stderr(diagnostic), contextlib.redirect_stdout(io.StringIO()):
                        self.assertEqual(main(["--target", target]), int(target == "aarch64-apple-darwin" and drift_edges is not None))
                    if target == "aarch64-apple-darwin" and drift_edges is not None:
                        self.assertIn(f"consumer ({drift_edges}): libc v0.2: selected contexts [[]]", diagnostic.getvalue())
                    else:
                        self.assertEqual(diagnostic.getvalue(), "")

    def test_c_free_empty_and_rust_only_graphs_are_valid(self):
        # A Rust build script/proc macro is legal; the rule bans C compilation,
        # rather than all host build dependencies or unrelated native consumers.
        for name in BASE_CRATES:
            for output in ("", "syn v2 (proc-macro)|full\nsha2 v0.10|std\ntokio v1|full"):
                self.assertEqual(c_free_violations(name, tree_features(output)), [])
        self.assertEqual(c_free_violations("flotilla-core", tree_features("ring v1|std")), [])

    def test_resources_exemptions_remain_native(self):
        self.assertTrue(RESOURCE_EXEMPTIONS.isdisjoint(C_FREE_BASE))
        # Manifest and the TUI sibling keep TLS and the executable still reaches store through core;
        # these production graphs retain native feature checks.
        for name in ("flotilla-manifest", "flotilla-tui", "flotilla"):
            self.assertIn(name, RESOURCE_EXEMPTIONS)
            self.assertEqual(layer(name), "native")
            self.assertEqual(c_free_violations(name, tree_features("ring v1|std\nlibsqlite3-sys v1|bundled")), [])
        for name in BASE_CRATES:
            self.assertIn(name, C_FREE_BASE)
            self.assertNotIn(name, RESOURCE_EXEMPTIONS)
            self.assertEqual(layer(name), "base")


class FeatureContract(unittest.TestCase):
    def test_tree_preserves_versions_and_distinct_contexts(self):
        # Cargo may repeat a crate for host and target edges; distinct locked
        # versions remain separate rather than accidentally masking drift.
        parsed = tree_features("foo v1.0.0|default,std\nfoo v1.0.0|std,derive (*)\nfoo v2.0.0|\n")
        self.assertEqual(parsed, {"foo v1.0.0": {frozenset({"default", "std"}), frozenset({"std", "derive"})}, "foo v2.0.0": {frozenset()}})

    def test_only_present_packages_must_match_the_workspace_feature_union(self):
        # Package-local commands need not build unrelated crates, but every
        # shared crate must select the same features as workspace tests.
        workspace = tree_features("core|default,test-support\nunrelated|default")
        self.assertEqual(feature_differences(workspace, tree_features("core|test-support,default")), [])
        self.assertEqual(len(feature_differences(workspace, tree_features("core|default"))), 1)

    def test_anchor_contexts_are_checked_like_runtime_dependencies(self):
        # Empty static anchors still affect Cargo artifact identity; the guard
        # must reject drift in their own contexts as well as their dependencies.
        reference = tree_features("flotilla-build-features v0.1|std\nserde v1|derive,std")
        selected = tree_features("flotilla-build-features v0.1|\nserde v1|std")
        errors = feature_differences(reference, selected)
        self.assertEqual(len(errors), 2)
        self.assertTrue(errors[0].startswith("flotilla-build-features v0.1:"))

    def test_missing_workspace_package_is_reported(self):
        # An unexpected selection produces a diagnostic, not a KeyError.
        self.assertIn("absent from workspace", feature_differences({}, tree_features("new|std"))[0])

    def test_equal_unions_do_not_mask_different_contexts(self):
        # Host and target variants may share a union while each diverges.
        workspace = tree_features("shared|derive\nshared|std")
        selected = tree_features("shared|derive,std\nshared|")
        self.assertEqual(len(feature_differences(workspace, selected)), 1)
        self.assertEqual(feature_differences(workspace, tree_features("shared|derive")), [])


if __name__ == "__main__":
    unittest.main()
