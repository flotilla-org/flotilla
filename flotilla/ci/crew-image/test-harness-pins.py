#!/usr/bin/env python3
"""Check that stdlib harness layer pins keep their recorded upstream contracts."""

import pathlib
import re
import unittest


ROOT = pathlib.Path(__file__).resolve().parents[2]
LAYERS = ROOT / "stdlib/image-layers"


def layer_text(name: str) -> str:
    return (LAYERS / name / "layer.yaml").read_text(encoding="utf-8")


def layer_version(name: str) -> str:
    # Top-level `version:` of layer.yaml; the standard library has no YAML parser.
    text = layer_text(name)
    match = re.search(r"^version: *([^\s#]+)", text, re.M)
    assert match, f"{name}/layer.yaml declares no top-level version"
    return match.group(1)


class HarnessPins(unittest.TestCase):
    def test_harness_pins_stay_at_the_verified_releases(self):
        # Each harness's contracts (Codex's screen text, hook schemas, trust
        # records, launch overrides and ChatGPT auth; Claude Code's
        # CLAUDE_CODE_SHELL and hook payloads) were read at one release. A pin
        # bump must re-read them and then move the verified release.
        adapter = (ROOT / "crates/flotilla-agent/src/adapter.rs").read_text(encoding="utf-8")
        for layer, constant in [
            ("harness-codex", "CODEX_VERIFIED"),
            ("harness-claude-code", "CLAUDE_CODE_VERIFIED"),
        ]:
            match = re.search(rf'^pub const {constant}: &str = "([^"]+)";', adapter, re.M)
            self.assertTrue(match, constant)
            self.assertEqual(layer_version(layer), match.group(1), f"{layer} moved past the verified {constant}")

    def test_harness_probes_expect_the_pinned_version(self):
        # The image build runs the probe against the installed binary, so a
        # probe left at the old version fails every crew image build.
        for layer in ["harness-codex", "harness-claude-code"]:
            probe = re.search(r"^probe: \|\n((?:  .*\n)+)", layer_text(layer), re.M)
            self.assertTrue(probe, layer)
            versions = re.findall(r"\d+\.\d+\.\d+", probe.group(1).replace("\\", ""))
            self.assertIn("--version", probe.group(1), layer)
            self.assertEqual(set(versions), {layer_version(layer)}, f"{layer} probe")


if __name__ == "__main__":
    unittest.main()
