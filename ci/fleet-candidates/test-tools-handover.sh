#!/usr/bin/env bash
set -euo pipefail
# Host-side, lowest-level proof: real PTYs, daemon sockets, SCM_RIGHTS and
# redirected attachments; no Docker or live fleet. The pinned cleat checkout
# owns this protocol-level scenario, including the deliberate previous SHA.
# That is a flotilla-org/cleat checkout (its workspace manifest at its root), or
# a tree's cleat/ (#4791), whose crate joins the tree's one workspace.
cleat_source=${1:?usage: test-tools-handover.sh <pinned-cleat-source>}
manifest="$cleat_source/Cargo.toml"
if [[ ! -f "$manifest" ]]; then
  manifest="$cleat_source/crates/cleat/Cargo.toml"
fi
cargo test --manifest-path "$manifest" -p cleat --locked \
  --no-default-features --test transfer \
  handover_
