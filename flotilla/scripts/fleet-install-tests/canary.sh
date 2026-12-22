#!/usr/bin/env bash
# The canary runner, alone and against the CLI and daemon Buck builds.
set -euo pipefail
exec "$(dirname "${BASH_SOURCE[0]}")/../test-fleet-canary.sh"
