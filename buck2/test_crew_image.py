"""buck2/crew_image.py's tries at a build, with a stand-in for Docker.

    python3 -m unittest discover -s buck2 -p test_crew_image.py
"""
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import crew_image

STEP = 'ERROR: failed to build: failed to solve: process "/bin/sh -c apt-get update" did not complete successfully: exit code: 100\n'
# What the job printed on 30 December 2026 (flotilla-org/flotilla#5834).
OUTAGE = """\
#10 10.02 W: Failed to fetch https://snapshot.ubuntu.com/ubuntu/20261209T000000Z/dists/noble/InRelease  503  Service Unavailable [IP: 185.125.189.37 443]
#10 10.02 W: Some index files failed to download. They have been ignored, or old ones used instead.
#10 10.09 E: Package 'ca-certificates' has no installation candidate
""" + STEP
OURS = "#10 10.09 E: Unable to locate package typo\n" + STEP

DOCKER = """#!/bin/sh
cat > "$0.stdin"
echo try >> "$0.tries"
[ "$(wc -l < "$0.tries")" -gt "$FAILURES" ] && exit 0
cat "$0.output" >&2
exit 1
"""


class Tries(unittest.TestCase):
    def build(self, output, failures):
        """The waits between the tries at a build that fails so many times, and whether it passed."""
        with tempfile.TemporaryDirectory() as scratch:
            docker = Path(scratch) / "docker"
            docker.write_text(DOCKER)
            docker.chmod(0o755)
            Path(f"{docker}.output").write_text(output)
            with mock.patch.dict(os.environ, FAILURES=str(failures)), mock.patch("time.sleep") as sleep:
                try:
                    crew_image.build([str(docker)], "FROM scratch\n")
                    passed = True
                except SystemExit:
                    passed = False
            waits = [call.args[0] for call in sleep.call_args_list]
            self.assertEqual(len(Path(f"{docker}.tries").read_text().splitlines()), len(waits) + 1)
            # Each try is given the Dockerfile.
            self.assertEqual(Path(f"{docker}.stdin").read_text(), "FROM scratch\n")
            return waits, passed

    def test_a_package_server_outage_is_waited_out(self):
        self.assertEqual(self.build(OUTAGE, 3), ([30, 60, 120], True))

    def test_an_outage_that_lasts_fails_the_build(self):
        self.assertEqual(self.build(OUTAGE, 99), ([30, 60, 120, 240], False))

    def test_a_fault_of_our_own_fails_at_once(self):
        self.assertEqual(self.build(OURS, 99), ([], False))


if __name__ == "__main__":
    unittest.main()
