"""The tools image rebuilds only for changes to what it is built from."""
import json
import subprocess
import unittest
from pathlib import Path
import tools_inputs as inputs


class ToolsInputs(unittest.TestCase):
    # The agent's and the init's own path dependencies count; crates that only depend on them don't.
    def test_inputs_follow_the_agents_path_dependencies(self):
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=inputs.ROOT))
        top, prefix = inputs.git_layout()
        crates = [i for i in inputs.agent_inputs(metadata, top, prefix) if i.startswith(prefix + "crates/")]
        self.assertEqual(crates, [prefix + c for c in ["crates/drydock-agent/", "crates/drydock-init/", "crates/drydock-protocol/", "crates/drydock-transport/"]])

    # Shared workspace files are named where they are: at drydock's own root
    # standalone, at the tree's root (beside, not inside, drydock/) in the tree.
    def test_shared_inputs_follow_the_workspace_root(self):
        top = Path("/repo")
        def metadata(workspace):
            return {"workspace_root": str(workspace), "packages": [{"name": "drydock-agent", "manifest_path": "/repo/drydock/crates/drydock-agent/Cargo.toml", "dependencies": []}]}
        tree = inputs.agent_inputs(metadata(top), top, "drydock/")
        for path in ["drydock/crates/drydock-agent/", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
                     "drydock/ci/tools-image/", "drydock/ci/tools_inputs.py", ".github/workflows/drydock-tools-image.yml"]:
            with self.subTest(layout="tree", path=path):
                self.assertIn(path, tree)
        self.assertNotIn("drydock/Cargo.lock", tree)
        top = Path("/repo/drydock")
        standalone = inputs.agent_inputs(metadata(top), top, "")
        for path in ["crates/drydock-agent/", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", ".cargo/",
                     "ci/tools-image/", "ci/tools_inputs.py", ".github/workflows/tools-image.yml"]:
            with self.subTest(layout="standalone", path=path):
                self.assertIn(path, standalone)

    # The real layout: the lock that cargo uses is an input, by its Git path.
    def test_the_lock_cargo_uses_is_an_input(self):
        workspace = Path(subprocess.check_output(["cargo", "locate-project", "--workspace", "--message-format", "plain"], cwd=inputs.ROOT, text=True).strip()).parent
        top, prefix = inputs.git_layout()
        metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=inputs.ROOT))
        lock = (workspace / "Cargo.lock").resolve().relative_to(top.resolve()).as_posix()
        self.assertIn(lock, inputs.agent_inputs(metadata, top, prefix))

    # Docs, including the agent's own README, and host-only changes skip; an input
    # file, or anything under an input directory, builds.
    def test_only_input_changes_build(self):
        listed = ["crates/drydock-agent/", "Cargo.lock", "ci/tools-image/"]
        self.assertFalse(inputs.touches(["README.md", "crates/drydock-agent/README.md", "crates/drydock-host/src/lib.rs", "crates/drydock-agent-extra/x.rs"], listed))
        for path in ["crates/drydock-agent/src/main.rs", "Cargo.lock", "ci/tools-image/Dockerfile"]:
            with self.subTest(path=path):
                self.assertTrue(inputs.touches(["README.md", path], listed))

    # A new branch, a force push or a missing commit has no base to compare, so it builds.
    def test_unknown_base_builds(self):
        for base in ["", inputs.NO_COMMIT, "f" * 40]:
            with self.subTest(base=base):
                self.assertIsNone(inputs.changed_paths(base, "HEAD"))


if __name__ == "__main__":
    unittest.main()
