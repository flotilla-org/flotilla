#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

# Channel installs and the follower, against a stand-in Forgejo and ntfy.
FLEET_TEST_INSTALLER="$installer" FLEET_TEST_ROOT="$test_root" FLEET_TEST_FAKE_BIN="$fake_bin" \
  FLEET_TEST_FIXTURE_ROOT="$fixture_root" FLEET_TEST_GENERATIONS="$generation_one $generation_two $generation_handoff_failure" \
  python3 "$repo_root/scripts/test-fleet-follow.py"
