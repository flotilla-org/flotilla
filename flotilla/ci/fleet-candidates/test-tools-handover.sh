#!/usr/bin/env bash
set -euo pipefail
# Host-side, lowest-level proof: real PTYs, daemon sockets, SCM_RIGHTS and
# redirected attachments; no Docker or live fleet. The tree's own Cleat
# owns this protocol-level scenario.
# The options are the main build's, so its daemon has most of the test built already.
guard="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../buck2" && pwd)/cache_guard.py"
cd "${1:?usage: test-tools-handover.sh <tree> [buck2 option]...}"
shift
"$guard" .tools/bin/buck2 test "$@" //cleat:cleat--no-vt-test-transfer -- --test-arg handover_
