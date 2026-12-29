"""What the staging lane's build removes (#5745): the lane's own `build-generation` in a throwaway work
directory, with Docker and the disk's free space stood in for, and the record `publish` keeps for it."""
import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest

LANE = Path(__file__).resolve().parents[1] / "staging-lane"
OLD = [f"202612{day:02}T000000Z-r{day}-faaaaaaaaaaaa-caaaaaaaaaaaa" for day in range(1, 9)]
MADE = "20261229T000000Z-r99-faaaaaaaaaaaa-caaaaaaaaaaaa"

# `docker run` is the build: it needs its checkout, and adds to buck-out.
DOCKER = '''#!/bin/bash
cd "$ROOT/w"
case $1 in
  ps) [[ ! -e $ROOT/container ]] || echo c1 ;;
  wait) echo waited >>"$ROOT/calls"; rm "$ROOT/container" ;;
  run)
    [[ -e cand/sources/tree/checkout ]] || exit 1
    [[ -d cand/sources/tree/buck-out ]] && echo warm >>"$ROOT/calls" || echo cold >>"$ROOT/calls"
    mkdir -p cand/sources/tree/buck-out/v2 && echo new >cand/sources/tree/buck-out/v2/output
    [[ ! -e $ROOT/hold ]] || { touch "$ROOT/building"; while [[ -e $ROOT/hold ]]; do sleep 0.05; done; }
    [[ -e cand/sources/tree/buck-out/v2/output ]] ;;
esac
'''
DF = '#!/bin/bash\necho Avail\n[[ -d $ROOT/w/cand/sources/tree/buck-out ]] && echo $((FREE_GIB << 30)) || echo $((90 << 30))\n'
STAGE = f'''import pathlib, sys
package = pathlib.Path(sys.argv[sys.argv.index("--packages") + 1]) / "{MADE}"
package.mkdir(parents=True, exist_ok=True)
(package / "generation.json").write_text("{{}}")
print(package.name)
'''


def load(name):
    loader = importlib.machinery.SourceFileLoader(f"staging_{name}", str(LANE / name))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


class Build(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="staging-build-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.work, origin, bin_path = self.root / "w", self.root / "origin", self.root / "bin"
        self.packages, self.tree = self.work / "packages", self.work / "cand/sources/tree"
        for path, text in ((origin / ".forgejo/workflows/fleet-candidates.yml", "apt-get install --no-install-recommends --yes \\\n  git\n"),
                           (origin / "flotilla/scripts/staging-lane/stage-generation", STAGE),
                           (bin_path / "docker", DOCKER), (bin_path / "df", DF),
                           (self.root / "gitconfig", "[user]\n name = t\n email = t@example.invalid\n"
                            f'[url "{origin}"]\n insteadOf = https://github.com/flotilla-org/flotilla.git\n')):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
            path.chmod(0o755)
        self.environment = {**{k: v for k, v in os.environ.items() if not k.startswith("GIT_")}, "ROOT": str(self.root),
                            "PATH": f"{bin_path}:{os.environ['PATH']}", "GIT_CONFIG_GLOBAL": str(self.root / "gitconfig"),
                            "GIT_CONFIG_NOSYSTEM": "1", "FREE_GIB": "100"}
        for command in (["init", "-q"], ["add", "."], ["commit", "-qm", "one"]):
            subprocess.run(["git", "-C", str(origin), *command], env=self.environment, check=True)
        self.commit = subprocess.run(["git", "-C", str(origin), "rev-parse", "HEAD"], env=self.environment, check=True,
                                     capture_output=True, text=True).stdout.strip()
        (self.tree / "buck-out/v2").mkdir(parents=True)
        (self.tree / "buck-out/v2/output").write_text("old")
        (self.tree / "checkout").touch()
        (self.work / "buck2-cache").mkdir()
        (self.work / "buck2-cache/action").touch()

    def start(self, *arguments, free=100):
        return subprocess.Popen(["bash", str(LANE / "build-generation"), "--commit", self.commit, "--work", str(self.work), *arguments],
                                env={**self.environment, "FREE_GIB": str(free)}, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    def build(self, *arguments, **options):
        process = self.start(*arguments, **options)
        output, _ = process.communicate(timeout=60)
        self.assertEqual(process.returncode, 0, output)
        self.assertEqual(output.splitlines()[-1], MADE)
        self.assertFalse((self.work / "removed").exists())
        return output

    def calls(self):
        return (self.root / "calls").read_text().split()

    def wait_for(self, name):
        deadline = time.monotonic() + 30
        while not (self.root / name).exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)

    def package(self, *names, published=()):
        for name in names:
            (self.packages / name).mkdir(parents=True)
            (self.packages / name / "generation.json").write_text("{}")
        if published:
            (self.packages / "published").write_text("".join(f"{name}\n" for name in published))

    def kept(self):
        return sorted(path.name for path in self.packages.iterdir() if path.is_dir())

    def test_buck_out_goes_only_when_space_is_low_and_the_next_build_works(self):
        self.assertNotIn("buck-out", self.build(free=40))
        self.assertRegex(self.build(free=39), r"removed buck-out, 0\.0 GiB: 39\.0 GiB was free, under --min-free 40 GiB; now 90\.0 GiB")
        self.assertNotIn("removed", self.build("--min-free", "20", free=30))
        self.assertEqual(self.calls(), ["warm", "cold", "warm"])
        self.assertTrue((self.work / "buck2-cache/action").exists())

    def test_a_removal_cut_short_is_finished_by_the_next_build(self):
        (self.work / "removed/buck-out.1/v2").mkdir(parents=True)
        self.build()
        self.assertEqual(self.calls(), ["warm"])

    def test_a_second_build_waits_for_the_running_one_before_it_removes(self):
        (self.root / "hold").touch()
        first = self.start()
        self.wait_for("building")
        second = self.start(free=10)
        self.assertIn("waiting for another build", second.stdout.readline())
        self.assertEqual((self.tree / "buck-out/v2/output").read_text(), "new\n")
        (self.root / "hold").unlink()
        self.assertEqual(first.wait(60), 0, first.stdout.read())
        self.assertIn("removed buck-out", second.communicate(timeout=60)[0])
        first.stdout.close()
        self.assertEqual(second.returncode, 0)

    def test_a_container_that_outlived_its_script_is_waited_for(self):
        (self.root / "container").touch()
        output = self.build(free=10)
        self.assertLess(output.index("waiting for a build container"), output.index("removed buck-out"))
        self.assertEqual(self.calls(), ["waited", "cold"])

    def test_the_newest_and_the_published_packages_stay(self):
        self.package(*OLD, published=[OLD[1]])
        (self.packages / "notes").mkdir()
        output = self.build("--keep-packages", "3")
        self.assertEqual(self.kept(), sorted([OLD[1], OLD[6], OLD[7], MADE, "notes"]))
        self.assertIn(f"removed 5 packages, 0.0 GiB: {OLD[5]} {OLD[4]} {OLD[3]} {OLD[2]} {OLD[0]}", output)

    def test_every_package_stays_until_one_is_known_to_be_published(self):
        self.package(*OLD)
        self.assertIn("kept every package", self.build())
        self.assertEqual(self.kept(), [*OLD, MADE])


class Published(unittest.TestCase):
    def test_the_record_names_the_old_generation_until_the_move_is_done(self):
        publish = load("publish")
        with tempfile.TemporaryDirectory() as packages:
            config, record = {"build_host": "", "packages": packages}, Path(packages, "published")

            def refused():
                raise SystemExit(1)

            with self.assertRaises(SystemExit):
                publish.move_published(config, "one", refused)
            self.assertFalse(record.exists())
            self.assertEqual(publish.move_published(config, "one", lambda: 7), 7)
            self.assertEqual(record.read_text(), "one\n")
            with self.assertRaises(SystemExit):
                publish.move_published(config, "two", refused)
            self.assertEqual(record.read_text(), "one\ntwo\n")
            publish.move_published(config, "three", lambda: 8)
            self.assertEqual(record.read_text(), "three\n")


class Driver(unittest.TestCase):
    def test_the_limits_come_from_its_configuration_and_the_removals_reach_its_log(self):
        drive = load("drive")
        with tempfile.TemporaryDirectory() as directory:
            root, logged = Path(directory), []
            script = root / "build-generation"
            script.write_text('#!/bin/sh\necho "build-generation: removed for $*"\necho made\n')
            script.chmod(0o755)
            drive.HERE, drive.log = root, logged.append
            self.assertEqual(drive.build({"work": "/w", "min_free_gib": 60, "keep_packages": 4}, "a" * 40, root)[0], "made")
            self.assertEqual(len(logged), 1, json.dumps(logged))
            self.assertIn("--min-free 60 --keep-packages 4", logged[0])


if __name__ == "__main__":
    unittest.main()
