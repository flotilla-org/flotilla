#!/usr/bin/env bash
set -euo pipefail
# Host-side, lowest-level proof: real PTYs, daemon sockets, SCM_RIGHTS and
# redirected attachments; no Docker or live fleet. The pinned cleat checkout
# owns this protocol-level scenario, including the deliberate previous SHA.
# That is a flotilla-org/cleat checkout (its workspace manifest at its root), or
# a tree's cleat/ (#4791), whose crate joins the tree's one workspace. A tree
# the candidate builds with Buck runs it under Buck (#5004).
cleat_source=${1:?usage: test-tools-handover.sh <pinned-cleat-source> [cargo|buck]}
builder=${2:-cargo}
if [[ "$builder" == buck ]]; then
  cd "$cleat_source/.."
  .tools/bin/buck2 test //cleat:cleat--no-vt-test-transfer -- --test-arg handover_
  .tools/bin/buck2 kill
  exit
fi
manifest="$cleat_source/Cargo.toml"
if [[ ! -f "$manifest" ]]; then
  manifest="$cleat_source/crates/cleat/Cargo.toml"
fi
cargo test --manifest-path "$manifest" -p cleat --locked \
  --no-default-features --test transfer \
  handover_
