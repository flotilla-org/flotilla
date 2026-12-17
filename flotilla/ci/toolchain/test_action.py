"""The local action exposes the future shared Rust-pin action's interface."""
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]


class ActionTests(unittest.TestCase):
    def test_action_wiring_and_defaults(self):
        # Glue contract: read the canonical pin, install with caller inputs, then assert.
        action = yaml.safe_load((ROOT / "ci/toolchain/action/action.yml").read_text())
        self.assertEqual(action["runs"]["using"], "composite")
        steps = action["runs"]["steps"]
        self.assertEqual(len(steps), 4)
        self.assertEqual(action["outputs"]["version"]["value"], "${{ steps.pin.outputs.version }}")
        self.assertEqual(action["inputs"]["components"]["default"], "rustfmt, clippy, llvm-tools-preview")
        self.assertEqual(action["inputs"]["targets"]["default"], "")
        self.assertEqual(steps[1]["uses"], "dtolnay/rust-toolchain@master")
        self.assertEqual(steps[1]["with"], {
            "toolchain": "${{ steps.pin.outputs.version }}",
            "components": "${{ inputs.components }}",
            "targets": "${{ inputs.targets }}",
        })
        self.assertEqual(steps[0]["shell"], "bash")
        self.assertEqual(steps[2]["shell"], "bash")
        self.assertEqual(steps[2]["run"], 'bash "$GITHUB_ACTION_PATH/../assert.sh"')
        self.assertEqual(steps[3]["shell"], "bash")
        self.assertEqual(steps[3]["run"], 'bash "$GITHUB_ACTION_PATH/../remove-others.sh"')
        # Run the action's actual read step, using the real pin helper.
        with tempfile.TemporaryDirectory() as work:
            output = Path(work) / "output"
            subprocess.run(["bash", "-e", "-o", "pipefail", "-c", steps[0]["run"]], cwd=work,
                           env=dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_ACTION_PATH=str(ROOT / "ci/toolchain/action")),
                           check=True)
            # The nearest pin: this repository's, or the monorepo tree root's (#4791).
            pin = next(directory / "rust-toolchain.toml" for directory in (ROOT, *ROOT.parents)
                       if (directory / "rust-toolchain.toml").is_file())
            version = tomllib.loads(pin.read_text())["toolchain"]["channel"]
            self.assertEqual(output.read_text(), f"version={version}\n")

    def test_the_action_reads_the_nearest_pin_in_the_monorepo_tree(self):
        # #4791: in the tree the action sits at flotilla/ci/toolchain/action and the one pin
        # at the tree root; composite steps run in the workspace root, wherever that is.
        action = yaml.safe_load((ROOT / "ci/toolchain/action/action.yml").read_text())
        with tempfile.TemporaryDirectory() as work:
            tree = Path(work) / "tree"
            (tree / "flotilla/ci").mkdir(parents=True)
            shutil.copytree(ROOT / "ci/toolchain", tree / "flotilla/ci/toolchain")
            (tree / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "1.2.3"\n')
            output = Path(work) / "output"
            subprocess.run(["bash", "-e", "-o", "pipefail", "-c", action["runs"]["steps"][0]["run"]], cwd=work,
                           env=dict(os.environ, GITHUB_OUTPUT=str(output), GITHUB_ACTION_PATH=str(tree / "flotilla/ci/toolchain/action")),
                           check=True)
            self.assertEqual(output.read_text(), "version=1.2.3\n")

    def test_only_the_active_toolchain_remains(self):
        # A runner image's preinstalled toolchains are uninstalled; the pin stays.
        with tempfile.TemporaryDirectory() as work:
            log = Path(work) / "uninstalled"
            rustup = Path(work) / "rustup"
            rustup.write_text(
                "#!/usr/bin/env bash\n"
                "case \"$1 $2\" in\n"
                "  'show active-toolchain') echo '1.99.0-x86_64-unknown-linux-gnu (overridden by rust-toolchain.toml)';;\n"
                "  'toolchain list') printf '%s\\n' 'stable-x86_64-unknown-linux-gnu (default)' 1.99.0-x86_64-unknown-linux-gnu 1.99.1-x86_64-unknown-linux-gnu;;\n"
                f"  'toolchain uninstall') echo \"$3\" >> {log};;\n"
                "  *) exit 2;;\n"
                "esac\n")
            rustup.chmod(0o755)
            env = dict(os.environ, PATH=f"{work}:{os.environ['PATH']}")
            subprocess.run(["bash", "ci/toolchain/remove-others.sh"], cwd=ROOT, env=env, check=True)
            self.assertEqual(log.read_text().split(), ["stable-x86_64-unknown-linux-gnu", "1.99.1-x86_64-unknown-linux-gnu"])

    def test_compiler_assertion_contract(self):
        # Matching compiler passes; wrong stable, nightly, malformed and missing pins fail.
        subprocess.run(["bash", "ci/toolchain/test-pin.sh"], cwd=ROOT, check=True)
