#!/usr/bin/env bash
# Run on an operator host with Docker, enforced memory/swap limits, and a
# public pinned image containing git. No live Docker acceptance runs in CI.
set -euo pipefail
if [[ $# -ne 3 || "$3" != *@sha256:* ]]; then
    echo "Usage: $0 /path/to/repo branch registry/repo@sha256:digest" >&2
    exit 2
fi
tree="$(cd "$(dirname "$0")/../.." && pwd)"
"$tree/buck2/fetch-tools.sh"
binary="$(cd "$tree" && .tools/bin/buck2 build --materializations all --show-full-simple-output //flotilla:flotilla-core-example-environment_checkout)"
"$binary" "$1" "$2" "$3"
