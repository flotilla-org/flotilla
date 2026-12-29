"""flotilla's dependency rules (check.py), on small graphs of their own."""
import unittest

import check
from check import Crate


def tree(**crates):
    """Crates by name (`_` for `-`), each (production, tests) or its production dependencies, in flotilla."""
    found = {}
    for name, given in crates.items():
        production, tests = given if isinstance(given, tuple) else (given, set())
        found[name.replace("_", "-")] = Crate("flotilla", set(production), set(tests))
    return found


class Reading(unittest.TestCase):
    MEMBERS = {"flotilla": "flotilla", "flotilla-client": "flotilla", "flotilla-derive": "flotilla", "tender": "rigging"}

    def test_a_crates_targets_are_told_apart(self):
        nodes = {
            "root//flotilla:flotilla-client": ["root//third-party:base64-0_22", "root//rigging:tender", "toolchains//:rust"],
            "root//flotilla:flotilla-client-bin-x": ["root//flotilla:flotilla-client", "root//third-party:clap"],
            "root//flotilla:flotilla-client-build-script-build": ["root//third-party:cc"],
            "root//flotilla:flotilla-client--small": ["root//third-party:variant"],
            "root//flotilla:flotilla-client-unittest": ["root//third-party:clap", "root//third-party:insta"],
            "root//flotilla:flotilla-client-bin-x-unittest": ["root//third-party:tempfile"],
            "root//flotilla:flotilla-client-test-a-b": ["root//flotilla:flotilla"],
            "root//flotilla:flotilla-derive": ["root//flotilla:_flotilla-derive"],
            "root//flotilla:_flotilla-derive": ["root//third-party:syn", "root//third-party:libsqlite3-sys-0.35-sqlite3"],
            "root//rigging:flotilla": ["root//third-party:elsewhere"],
        }
        found = check.crates(nodes, self.MEMBERS)
        self.assertEqual(found["flotilla-client"], Crate("flotilla", {"base64", "tender", "clap", "cc"}, {"insta", "tempfile", "flotilla"}))
        self.assertEqual(found["flotilla-derive"].production, {"syn", "libsqlite3-sys"})
        self.assertEqual(found["flotilla"], Crate("flotilla", set(), set()))


class Rules(unittest.TestCase):
    def refused(self, *names, **crates):
        """That one violation is found, naming each of `names`."""
        errors = check.violations(tree(**crates))
        self.assertEqual(len(errors), 1, errors)
        for name in names:
            self.assertIn(name, errors[0])

    def kept(self, **crates):
        self.assertEqual(check.violations(tree(**crates)), [])

    def test_every_listed_edge_is_refused_directly_and_through_another_crate(self):
        for names, refused in check.UNREACHABLE:
            for name in names:
                for target in refused:
                    for through in ({name: {target}}, {name: {"between"}, "between": {target}}):
                        with self.subTest(name=name, target=target, through=through):
                            errors = check.violations({n: Crate("flotilla", d, set()) for n, d in {target: set(), **through}.items()})
                            self.assertIn(f"{name}: must not reach {target}", errors)

    def test_the_cli_has_no_renderer_even_in_its_tests(self):
        self.refused("crossterm", "tests", flotilla=(set(), {"crossterm"}))
        self.kept(flotilla=({"flotilla-cli"}, set()), flotilla_cli={"comfy-table"})

    def test_a_direct_edge_only(self):
        self.refused("flotilla-terminal", "flotilla-resources", flotilla_terminal={"flotilla-resources"}, flotilla_resources=set())
        self.kept(flotilla_terminal={"flotilla-config"}, flotilla_config={"flotilla-resources"}, flotilla_resources=set())
        self.refused("flotilla-credentials", "flotilla-core", flotilla_credentials=(set(), {"flotilla-core"}), flotilla_core=set())

    def test_the_schema_stack_reaches_only_what_it_names(self):
        self.kept(flotilla_schema={"flotilla-cbor", "serde", "flotilla-build-features-base"}, flotilla_cbor=set(), flotilla_build_features_base=set())
        self.refused("flotilla-schema", "flotilla-paths", flotilla_schema={"flotilla-cbor"}, flotilla_cbor={"flotilla-paths"}, flotilla_paths=set())
        self.refused("flotilla-schema-derive", "flotilla-schema", flotilla_schema_derive={"flotilla-schema"}, flotilla_schema=set())

    def test_only_the_sqlite_schema_crate_reaches_rigging_sqlite(self):
        file = {"rigging_sqlite": {"rigging-process"}, "rigging_process": set()}
        self.kept(flotilla_schema_sqlite={"rigging-sqlite"}, **file)
        for schema in ("flotilla_schema_derive", "flotilla_schema"):
            errors = check.violations(tree(**{schema: {"rigging-sqlite"}}, **file))
            self.assertEqual([e.split(";")[0] for e in errors],
                             [f"{schema.replace('_', '-')}: must not reach {name}" for name in ("rigging-process", "rigging-sqlite")])

    def test_only_named_crates_may_depend_on_these(self):
        for target, allowed in check.ONLY_FROM.items():
            with self.subTest(target=target):
                self.refused("other", target, other={target})
                self.kept(other_testkit={target})
                self.kept(other=(set(), {target}))
                for name in allowed:
                    self.assertEqual([e for e in check.violations(tree(**{name: {target}})) if "which only" in e], [])

    def test_drydock_stays_in_the_composition_root(self):
        for name, errors in (("flotilla-daemon", 0), ("flotilla-environment", 1)):
            found = {**tree(**{name: {"drydock"}}), "drydock": Crate("drydock", set(), set())}
            self.assertEqual(len(check.violations(found)), errors, name)

    def test_testkits_stay_out_of_production(self):
        self.refused("a", "b-testkit", a={"b-testkit"}, b_testkit=set())
        self.kept(a=(set(), {"b-testkit"}), b_testkit={"a"})
        rigging = {"a": Crate("rigging", {"rigging-replay-testkit"}, set()), "rigging-replay-testkit": Crate("rigging", set(), set())}
        self.assertEqual(len(check.violations(rigging)), 1)

    def test_tests_do_not_reach_up(self):
        self.refused("low", "upward dev-dependency on high", low=(set(), {"high"}), high={"middle"}, middle={"low"})
        self.kept(low=(set(), {"beside"}), beside=set(), high={"low"})


class Features(unittest.TestCase):
    def test_test_util_is_for_dev_dependencies(self):
        util = {"version": "1", "features": ["test-util"]}
        for manifest, errors in (
            ({"dev-dependencies": {"tokio": util}}, 0),
            ({"dependencies": {"tokio": util}}, 1),
            ({"dependencies": {"rt": {**util, "package": "tokio"}}}, 1),
            ({"build-dependencies": {"tokio": util}}, 1),
            ({"target": {"cfg(unix)": {"dependencies": {"tokio": util}}}}, 1),
            ({"features": {"x": ["tokio/test-util"]}}, 1),
            ({"features": {"x": ["tokio?/test-util"]}}, 1),
            ({"features": {"x": ["rt/test-util"]}, "dependencies": {"rt": {"package": "tokio"}}}, 1),
            ({"features": {"replay": []}}, 1),
            ({"features": {"tls": ["reqwest/rustls"]}, "dependencies": {"tokio": "1"}}, 0),
        ):
            with self.subTest(manifest=manifest):
                self.assertEqual(len(check.feature_violations("a", manifest)), errors)
                self.assertEqual(check.feature_violations("a-testkit", manifest), [])


if __name__ == "__main__":
    unittest.main()
