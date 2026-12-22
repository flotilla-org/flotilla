#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

# Following a flotilla.work release channel, and publishing to it, against a stand-in relay and lab.
FLEET_TEST_INSTALLER="$installer" FLEET_TEST_ROOT="$test_root" FLEET_TEST_FAKE_BIN="$fake_bin" \
  FLEET_TEST_FIXTURE_ROOT="$fixture_root" FLEET_TEST_GENERATIONS="$generation_one $generation_two $generation_handoff_failure" \
  python3 "$repo_root/scripts/test-fleet-release.py"
