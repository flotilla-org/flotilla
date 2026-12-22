#!/usr/bin/env bash
# The fleet installer's contract, in parts that share nothing and so run in any order:
#
#   scripts/test-fleet-install.sh [PART]...   # every part, or those named
#
# Buck runs each part as a test of its own, side by side (flotilla/targets.bzl's fleet-install).
set -euo pipefail

parts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/fleet-install-tests"
if [[ $# == 0 ]]; then
  for part in "$parts"/*.sh; do
    [[ "$part" == */fixtures.sh ]] || set -- "$@" "$(basename "$part" .sh)"
  done
fi
for part in "$@"; do
  "$parts/$part.sh"
  echo "fleet-install contract passed: $part"
done
