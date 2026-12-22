#!/usr/bin/env bash
# The parts that install nothing: the guards, checks and helpers on their own, and an installer
# deployed without its validator.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

bash "$repo_root/scripts/test-fleet-host-guard.sh"
python3 "$repo_root/scripts/test-fleet-preroll-checks.py"
python3 "$repo_root/scripts/test-rehearse-release-chain.py"
python3 -m unittest discover -s "$repo_root/ci/fleet-candidates" -p "test_bootstrap_*.py"
"$repo_root/scripts/test-fleet-validation-retry.sh"

# An incomplete installer/module deployment refuses before creating fleet state,
# for both download selection and mutations (including rollback).
for operation in 'channel dev' 20260815T210000Z-r1-f111111111111-caaaaaaaaaaaa rollback --prune; do
  # shellcheck disable=SC2086
  if FLEET_INSTALL_ROOT="$test_root/missing-validator-root" \
    FLEET_GENERATION_VALIDATOR="$test_root/missing-validator.py" \
    bash "$installer" $operation >"$test_root/missing-validator.log" 2>&1; then
    fail "missing validator allowed $operation"
  fi
  grep -Fq 'generation validator is missing or unreadable:' "$test_root/missing-validator.log" \
    || fail 'missing validator did not explain the incomplete deployment'
  test ! -e "$test_root/missing-validator-root" || fail 'missing validator created fleet state'
done
