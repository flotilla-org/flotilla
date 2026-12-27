#!/usr/bin/env bash
# Build the binaries the integration image packages, into flotilla/target/integration.
# They are unoptimized: flotillad sizes its own tokio worker stacks for unoptimized futures
# (crates/flotillad/src/main.rs; #2346). Each node runs the account's Tender beside
# flotillad; replication follows its Bindings.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
buck2/fetch-tools.sh
out=flotilla/target/integration
mkdir -p "$out"
while read -r name target; do
  .tools/bin/buck2 build "$target" --out "$out/$name"
done <<'BINARIES'
flotilla //flotilla:flotilla-bin-flotilla
flotillad //flotilla:flotillad-bin-flotillad
flotilla-table //flotilla:flotilla-table-bin-flotilla-table
tender //rigging:tender-bin-tender
BINARIES
