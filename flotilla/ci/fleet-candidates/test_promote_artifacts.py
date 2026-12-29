"""Promotion takes a run's two candidates, whatever else the run uploads."""
import importlib.machinery
import importlib.util
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).parent
LINUX, DARWIN = "fleet-candidate-linux-x86_64-gnu2.36", "fleet-candidate-darwin-aarch64"
SYMBOLS = "flotillad-symbols-linux-x86_64-gnu2.36"


def load():
    loader = importlib.machinery.SourceFileLoader("lab_fleet_promote", str(ROOT / "lab-fleet-promote"))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader("lab_fleet_promote", loader))
    loader.exec_module(module)
    return module


class RunArtifacts(unittest.TestCase):
    def promoted(self, names):
        promote = load()
        listed = [{"id": number, "name": name, "run_id": 7, "expired": False, "size_in_bytes": 1} for number, name in enumerate(names, 1)]
        with mock.patch.object(promote, "get_json", return_value=listed), mock.patch.object(promote, "get_bytes", return_value=b""), \
                mock.patch.object(promote, "read_candidate", side_effect=lambda _bytes, platform, _sources: {"platform": platform}):
            try:
                return {candidate["actions_artifact"]["name"] for candidate in promote.fetch_candidates("api", 7, {}, "token")}
            except promote.PromotionError as refused:
                return str(refused)

    def test_the_symbols_a_run_uploads_are_left_alone(self):
        self.assertEqual(self.promoted([DARWIN, SYMBOLS, LINUX]), {LINUX, DARWIN})

    def test_a_missing_repeated_or_unknown_candidate_is_refused(self):
        for names in ([LINUX, SYMBOLS], [LINUX, LINUX, DARWIN], [LINUX, DARWIN, "fleet-candidate-other"], [SYMBOLS]):
            with self.subTest(names=names):
                self.assertIn("exactly the expected candidate artifacts", self.promoted(names))


if __name__ == "__main__":
    unittest.main()
