"""Tests for workspace.py: folding per-project Cargo workspaces into one root workspace (#4791).

Run: cd ci/monorepo/stage1 && python -m unittest discover -p 'test_*.py'
The fold tests call real `cargo metadata --no-deps` (offline: it resolves nothing).
"""

from __future__ import annotations

import contextlib
import io
import shutil
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

import tomlkit

import stage1
import workspace
from workspace import Folder, Project, inherit, parse_requirement, root_requirement


class RequirementTest(unittest.TestCase):
    # Behaviour: a caret, bare or exact requirement parses to its numeric parts, and
    # its compatibility range is the one Cargo reads (leftmost non-zero component,
    # or as many zeros as were written). Anything else (tilde, ranges, wildcards,
    # pre-releases, empty) is not one requirement and parses to None.
    # Cases span: majors 0/1, each count of parts, every operator, and boundaries
    # where a zero major/minor changes the range.
    CASES = [
        # text, exact, floor, compatibility
        ("1", False, (1, 0, 0), (1,)),
        ("1.2", False, (1, 2, 0), (1,)),
        ("^1.2.3", False, (1, 2, 3), (1,)),
        (" 1.2 ", False, (1, 2, 0), (1,)),
        ("0", False, (0, 0, 0), (0,)),
        ("0.0", False, (0, 0, 0), (0, 0)),
        ("0.8", False, (0, 8, 0), (0, 8)),
        ("0.8.5", False, (0, 8, 5), (0, 8)),
        ("0.0.3", False, (0, 0, 3), (0, 0, 3)),
        ("=0.49.2", True, (0, 49, 2), (0, 49)),
        ("=1", True, (1, 0, 0), (1,)),
    ]
    REFUSED = ["", "~1.2", ">=1", ">=1, <2", "*", "1.*", "1.2.3-alpha", "1.2.3.4", "^", "v1"]

    def test_parse(self):
        for text, exact, floor, compatibility in self.CASES:
            with self.subTest(text=text):
                requirement = parse_requirement(text)
                self.assertIsNotNone(requirement)
                self.assertEqual((requirement.exact, requirement.floor, requirement.compatibility),
                                 (exact, floor, compatibility))
        for text in self.REFUSED:
            with self.subTest(text=text):
                self.assertIsNone(parse_requirement(text))


class RootRequirementTest(unittest.TestCase):
    # Behaviour: the root table holds one requirement every use can share. Among
    # compatible caret requirements it is the highest floor (ties: the more
    # specific text); an exact pin wins only if it is the only pin and no floor
    # exceeds it. Incompatible ranges, two different pins, a floor above a pin,
    # or a mixture involving an unparseable requirement are refused (None).
    # Identical unparseable requirements are shared verbatim.
    CASES = [
        (["1.2"], "1.2"),
        (["^1.2"], "1.2"),
        (["1.2", "1.4.1", "1.3"], "1.4.1"),
        (["^1.2", "1.2.3"], "1.2.3"),
        (["1", "1.0"], "1.0"),
        (["1.0", "1"], "1.0"),
        (["0.8", "0.8.5"], "0.8.5"),
        (["0.0.3", "0.0.3"], "0.0.3"),
        (["=0.49.2", "0.49"], "=0.49.2"),
        (["0.49.2", "=0.49.2"], "=0.49.2"),
        (["=0.49.2", "=0.49.2"], "=0.49.2"),
        (["=0.49.2", "0.49.3"], None),  # a floor exceeds the pin
        (["=1.2.3", "=1.2.4"], None),  # two pins
        (["0.7", "0.8"], None),  # 0.x majors are incompatible
        (["1", "2"], None),
        (["0.0.3", "0.0.4"], None),
        (["=1.2.3", "2"], None),
        ([">=1, <2", ">=1, <2"], ">=1, <2"),  # identical exotic text is shared as is
        ([">=1", "1"], None),
        (["~1.2", "~1.3"], None),
    ]

    def test_root_requirement(self):
        for texts, expected in self.CASES:
            with self.subTest(texts=texts):
                self.assertEqual(root_requirement(texts), expected)

    def test_result_satisfies_every_floor(self):
        # Invariant: whenever a result exists it parses, lies in the shared range,
        # and its floor is at least every input's floor (a newest-compatible lock
        # satisfies each original requirement).
        for texts, expected in self.CASES:
            result = root_requirement(texts)
            parsed = [parse_requirement(t) for t in texts]
            if result is None or None in parsed:
                continue
            with self.subTest(texts=texts):
                root = parse_requirement(result)
                self.assertEqual(root.compatibility, parsed[0].compatibility)
                self.assertTrue(all(root.floor >= p.floor for p in parsed))


class InheritTest(unittest.TestCase):
    # Behaviour: `{ workspace = true, ... }` resolves as Cargo resolves it.
    # - features are the union, the table's first, without duplicates;
    # - a member cannot disable defaults the table leaves on (true or unset);
    # - a table `default-features = false` stays off unless the member says true;
    # - `optional` and `public` come from the member; a table path is made absolute
    #   against the project directory; other table keys (version, package) carry over.
    PROJECT = Path("/tree/alpha")
    # member, base, expected
    CASES = [
        ({}, {"version": "1"}, {"version": "1"}),
        ({"default-features": False}, {"version": "1"}, {"version": "1"}),
        ({"default-features": False}, {"version": "1", "default-features": True}, {"version": "1"}),
        ({}, {"version": "1", "default-features": False}, {"version": "1", "default-features": False}),
        ({"default-features": False}, {"version": "1", "default-features": False},
         {"version": "1", "default-features": False}),
        ({"default-features": True}, {"version": "1", "default-features": False}, {"version": "1"}),
        ({"features": ["b", "c"]}, {"version": "1", "features": ["a", "b"]},
         {"version": "1", "features": ["a", "b", "c"]}),
        ({"features": ["x"]}, {"version": "1"}, {"version": "1", "features": ["x"]}),
        ({"optional": True}, {"version": "1"}, {"version": "1", "optional": True}),
        ({"optional": False}, {"version": "1"}, {"version": "1"}),
        ({"public": True}, {"version": "1", "package": "real"}, {"version": "1", "package": "real", "public": True}),
        ({}, {"path": "crates/x"}, {"path": "/tree/alpha/crates/x"}),
    ]

    def test_inherit(self):
        for member, base, expected in self.CASES:
            with self.subTest(member=member, base=base):
                self.assertEqual(inherit(member, base, self.PROJECT), expected)


class GitRepositoryTest(unittest.TestCase):
    # Behaviour: every GitHub URL form Cargo accepts names `owner/name`, lower-cased;
    # other hosts are not tree repositories.
    CASES = [
        ("https://github.com/flotilla-org/Cleat", "flotilla-org/cleat"),
        ("https://github.com/flotilla-org/cleat.git", "flotilla-org/cleat"),
        ("https://github.com/flotilla-org/cleat/", "flotilla-org/cleat"),
        ("ssh://git@github.com/flotilla-org/cleat.git", "flotilla-org/cleat"),
        ("git@github.com:flotilla-org/cleat.git", "flotilla-org/cleat"),
        ("https://gitlab.com/flotilla-org/cleat", None),
        ("https://github.com/flotilla-org", None),
    ]

    def test_git_repository(self):
        for url, expected in self.CASES:
            with self.subTest(url=url):
                self.assertEqual(workspace.git_repository(url), expected)


# ---------------------------------------------------------------------------
# A synthetic tree: alpha is a virtual workspace of two crates, beta a root
# package with its own workspace, gamma has no Cargo.toml. alpha depends on beta
# by git (beta is a tree repository); the outside repository is not in the tree.

TREE = {
    "alpha/Cargo.toml": """
        [workspace]
        resolver = "2"
        members = ["crates/a1", "crates/a2"]
        exclude = ["scratch"]

        [workspace.package]
        version = "0.3.0"
        edition = "2021"
        license-file = "LICENSE"
        readme = "README.md"

        [workspace.dependencies]
        serde = { version = "1.0.100", default-features = false, features = ["derive"] }
        anyhow = "1"
        tokio = "1.2"
        beta-core = { git = "https://github.com/flotilla-org/beta", branch = "main" }
        outside = { git = "https://github.com/someone/outside" }
        a2 = { path = "crates/a2" }

        [workspace.lints.rust]
        unsafe_code = "forbid"

        [profile.release]
        lto = true
        """,
    "alpha/LICENSE": "",
    "alpha/README.md": "",
    "alpha/Cargo.lock": "# lock\n",
    "alpha/crates/a1/Cargo.toml": """
        [package]
        name = "a1"
        version.workspace = true
        edition.workspace = true
        license-file.workspace = true
        readme.workspace = true

        [lints]
        workspace = true

        [dependencies]
        serde = { workspace = true, features = ["std"] }
        anyhow.workspace = true
        beta-core = { workspace = true }
        outside = { workspace = true }
        a2 = { workspace = true, optional = true }
        rand = "0.7"

        [target.'cfg(unix)'.dev-dependencies]
        tokio = { workspace = true, features = ["rt"] }
        """,
    "alpha/crates/a1/src/lib.rs": "",
    "alpha/crates/a2/Cargo.toml": """
        [package]
        name = "a2"
        version.workspace = true
        edition.workspace = true

        [dependencies]
        rand = { version = "0.8.5", default-features = false }
        tokio = { workspace = true }
        """,
    "alpha/crates/a2/src/lib.rs": "",
    "beta/Cargo.toml": """
        [package]
        name = "beta-core"
        version = "0.1.0"
        edition = "2021"

        [dependencies]
        serde = { version = "1.0.50", features = ["rc"] }
        rand = "0.8"
        anyhow = "1.0.40"

        [workspace]
        exclude = ["junk"]

        [profile.release]
        lto = true

        [patch.crates-io]
        rand = { path = "junk/rand" }
        """,
    "beta/src/lib.rs": "",
    "beta/Cargo.lock": "# lock\n",
    "gamma/README.md": "",
}
NAMES = ["alpha", "beta", "gamma"]
REPOSITORIES = [{"name": name, "url": f"https://github.com/flotilla-org/{name}"} for name in NAMES]
MAPPING = {f"flotilla-org/{name}": name for name in NAMES}


def write_tree(root: Path, files: dict[str, str]) -> None:
    for relative, text in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text).lstrip())


class FoldTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.tree = Path(self.directory.name).resolve() / "tree"
        write_tree(self.tree, TREE)
        self.addCleanup(self.directory.cleanup)

    def manifest(self, relative: str) -> dict:
        return tomlkit.parse((self.tree / relative).read_text()).unwrap()

    def folder(self) -> Folder:
        return Folder(self.tree, workspace.load_projects(self.tree, NAMES), MAPPING)

    def fold(self) -> workspace.Fold:
        return self.folder().fold()

    def test_load_projects_skips_projects_without_a_manifest(self):
        # Behaviour: only Rust projects (with a Cargo.toml) take part; members come from cargo metadata.
        projects = workspace.load_projects(self.tree, NAMES)
        self.assertEqual([p.name for p in projects], ["alpha", "beta"])
        self.assertEqual([m.parent.name for m in projects[0].members], ["a1", "a2"])

    def test_plan_root_table(self):
        # Behaviour: the root table holds, per key, the most-used compatible bucket
        # with versions only (no features, no optional); default-features is false
        # there when any sharing use turned defaults off. Git dependencies on a tree
        # repository and in-tree paths become root path entries, relative to the tree.
        # Incompatible majors stay inline and are reported; non-tree git stays inline.
        result = self.fold()
        self.assertEqual(result.dependencies, {
            "serde": {"version": "1.0.100", "default-features": False},
            "anyhow": {"version": "1.0.40"},
            "tokio": {"version": "1.2"},
            "rand": {"version": "0.8.5", "default-features": False},
            "beta-core": {"path": "beta"},
            "a2": {"path": "alpha/crates/a2"},
        })
        self.assertEqual(len(result.inline), 1)
        self.assertIn("alpha/crates/a1/Cargo.toml: rand = '0.7'", result.inline[0])

    def test_members_rewritten(self):
        # Behaviour: each crate inherits from the root table and keeps its own
        # features, optional and default-features; a sharing crate whose defaults
        # are on re-enables them against a root that turned them off; the crate
        # that stays inline keeps its literal requirement; a git dependency on a
        # tree repository becomes the in-tree path; a non-tree git dependency stays git.
        self.fold()
        a1 = self.manifest("alpha/crates/a1/Cargo.toml")
        self.assertEqual(a1["dependencies"], {
            "serde": {"workspace": True, "features": ["derive", "std"]},
            "anyhow": {"workspace": True},
            "beta-core": {"workspace": True},
            "outside": {"git": "https://github.com/someone/outside"},
            "a2": {"workspace": True, "optional": True},
            "rand": {"version": "0.7"},
        })
        self.assertEqual(a1["target"]["cfg(unix)"]["dev-dependencies"],
                         {"tokio": {"workspace": True, "features": ["rt"]}})
        a2 = self.manifest("alpha/crates/a2/Cargo.toml")
        self.assertEqual(a2["dependencies"], {"rand": {"workspace": True}, "tokio": {"workspace": True}})
        beta = self.manifest("beta/Cargo.toml")
        self.assertEqual(beta["dependencies"], {
            "serde": {"workspace": True, "default-features": True, "features": ["rc"]},
            "rand": {"workspace": True, "default-features": True},
            "anyhow": {"workspace": True},
        })

    def test_inline_package_fields(self):
        # Behaviour: inherited [package] fields become the project's literal values;
        # readme and license-file are rebased from the project root to the crate;
        # `[lints] workspace = true` becomes the project's lints.
        self.fold()
        a1 = self.manifest("alpha/crates/a1/Cargo.toml")
        self.assertEqual({k: a1["package"][k] for k in ("version", "edition", "license-file", "readme")},
                         {"version": "0.3.0", "edition": "2021", "license-file": "../../LICENSE",
                          "readme": "../../README.md"})
        self.assertEqual(a1["lints"], {"rust": {"unsafe_code": "forbid"}})

    def test_inline_package_field_missing_from_project_is_refused(self):
        # Behaviour: a field inheriting from a project table that lacks it is refused.
        # (cargo itself refuses such a manifest, so the projects are read first)
        project = workspace.load_projects(self.tree, NAMES)[0]
        document = tomlkit.parse((self.tree / "alpha/crates/a2/Cargo.toml").read_text().replace(
            'edition.workspace = true', 'edition.workspace = true\nrust-version.workspace = true'))
        with self.assertRaises(SystemExit):
            workspace.inline_package_fields(document, project, project.members[1])

    def test_fold_members_excludes_profiles(self):
        # Behaviour: root members are each project's members (and the project root
        # if it is a package), excludes are prefixed, equal profiles are unioned.
        result = self.fold()
        self.assertEqual(sorted(result.members), ["alpha/crates/a1", "alpha/crates/a2", "beta"])
        self.assertEqual(sorted(result.exclude), ["alpha/scratch", "beta/junk"])
        self.assertEqual(result.profiles, {"release": {"lto": True}})

    def test_strip_workspace(self):
        # Behaviour: after the fold no project has its own workspace: lock files are
        # gone, a virtual manifest is deleted, a root package keeps its [package] and
        # dependencies but loses [workspace], [profile] and [patch].
        self.fold()
        self.assertFalse((self.tree / "alpha/Cargo.toml").exists())
        self.assertFalse((self.tree / "alpha/Cargo.lock").exists())
        self.assertFalse((self.tree / "beta/Cargo.lock").exists())
        beta = self.manifest("beta/Cargo.toml")
        self.assertEqual(set(beta), {"package", "dependencies"})

    def test_profile_conflict_is_refused(self):
        # Behaviour: two projects setting one profile key differently stop the fold.
        into = {}
        workspace.merge_profiles(into, {"release": {"lto": True, "debug": 1}}, "alpha")
        workspace.merge_profiles(into, {"release": {"lto": True}, "dev": {"opt-level": 1}}, "beta")
        self.assertEqual(into, {"release": {"lto": True, "debug": 1}, "dev": {"opt-level": 1}})
        with self.assertRaises(SystemExit):
            workspace.merge_profiles(into, {"release": {"lto": False}}, "gamma")

    def test_git_dependency_naming_no_tree_package_is_refused(self):
        # Behaviour: a git dependency on a tree repository must name a package the tree has.
        (self.tree / "alpha/crates/a2/Cargo.toml").write_text(
            (self.tree / "alpha/crates/a2/Cargo.toml").read_text()
            + 'ghost = { git = "https://github.com/flotilla-org/beta" }\n')
        with self.assertRaises(SystemExit):
            self.fold()

    def test_most_used_bucket_then_newest(self):
        # Behaviour: among incompatible buckets the root takes the most used one;
        # between equally used ones, the newer. Generator: (uses in a1, a2, beta)
        # covering older-more-used, newer-more-used and a tie.
        cases = [
            (("0.4", "0.4", "1.0"), "0.4"),
            (("0.4", "1.0", "1.0"), "1.0"),
            ((None, "0.4", "1.0"), "1.0"),
            ((None, "1.0", "0.4"), "1.0"),
        ]
        for requirements, expected in cases:
            with self.subTest(requirements=requirements):
                self.setUp()
                for relative, requirement in zip(("alpha/crates/a1", "alpha/crates/a2", "beta"), requirements):
                    if requirement is not None:
                        path = self.tree / relative / "Cargo.toml"
                        path.write_text(path.read_text().replace("[dependencies]", f'[dependencies]\nitoa = "{requirement}"', 1))
                self.assertEqual(self.fold().dependencies["itoa"], {"version": expected})

    def test_unshareable_bucket_keeps_most_common_text(self):
        # Behaviour: when a compatible bucket has no one shareable requirement (a
        # pin below another floor), the root takes the most common text; the
        # others stay inline in their crates and are reported.
        for crate, requirement in (("a1", "1.0.5"), ("a2", "=1.0.3")):
            path = self.tree / f"alpha/crates/{crate}/Cargo.toml"
            path.write_text(path.read_text().replace("[dependencies]", f'[dependencies]\nitoa = "{requirement}"'))
        path = self.tree / "beta/Cargo.toml"
        path.write_text(path.read_text().replace('anyhow = "1.0.40"', 'anyhow = "1.0.40"\nitoa = "1.0.5"'))
        result = self.fold()
        self.assertEqual(result.dependencies["itoa"], {"version": "1.0.5"})
        self.assertEqual(self.manifest("alpha/crates/a2/Cargo.toml")["dependencies"]["itoa"], {"version": "=1.0.3"})
        self.assertEqual(self.manifest("beta/Cargo.toml")["dependencies"]["itoa"], {"workspace": True})
        self.assertTrue(any("a2/Cargo.toml: itoa = '=1.0.3'" in line for line in result.inline))

    def test_root_manifest_holds_versions_only(self):
        # Behaviour: the written root manifest names every member and its table has
        # no features: a bare version is written as a string.
        result = self.fold()
        root = tomlkit.parse(workspace.root_manifest(result)).unwrap()
        self.assertEqual(root["workspace"]["members"], ["alpha/crates/a1", "alpha/crates/a2", "beta"])
        self.assertEqual(root["workspace"]["dependencies"]["anyhow"], "1.0.40")
        for key, entry in root["workspace"]["dependencies"].items():
            if isinstance(entry, dict):
                self.assertFalse({"features", "optional"} & set(entry), key)

    def test_declarations_self_check_passes(self):
        # Behaviour: the fold keeps every package's dependency declarations (source
        # kind, features, default features, optionality, requirement compatibility):
        # cargo metadata before == after, so stage1.fold returns the inline report.
        with contextlib.redirect_stderr(io.StringIO()):
            inline = stage1.fold(self.tree, REPOSITORIES)
        self.assertEqual(len(inline), 1)

    def test_declarations_self_check_catches_a_broken_fold(self):
        # Behaviour: a fold that changes any compared declaration is caught by the
        # before/after comparison. Generator: one breakage per compared aspect —
        # a member's features, the root's default-features, the requirement's
        # compatibility, and optionality.
        member_spec, choose = Folder.member_spec, Folder.choose

        def drop_features(self, use, entry):
            spec = member_spec(self, use, entry)
            spec.pop("features", None)
            return spec

        def drop_optional(self, use, entry):
            spec = member_spec(self, use, entry)
            spec.pop("optional", None)
            return spec

        def keep_defaults(self, key, uses):
            chosen = choose(self, key, uses)
            if chosen:
                chosen[0].pop("default-features", None)
            return chosen

        def next_major(self, key, uses):
            chosen = choose(self, key, uses)
            if chosen and key == "anyhow":
                chosen[0]["version"] = "2"
            return chosen

        for method, broken in (("member_spec", drop_features), ("member_spec", drop_optional),
                               ("choose", keep_defaults), ("choose", next_major)):
            with self.subTest(broken=broken.__name__):
                self.setUp()
                with mock.patch.object(Folder, method, broken), \
                        contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                    stage1.fold(self.tree, REPOSITORIES)

    def tearDown(self):
        workspace.TREE_REPOSITORIES.clear()


if __name__ == "__main__":
    unittest.main()
