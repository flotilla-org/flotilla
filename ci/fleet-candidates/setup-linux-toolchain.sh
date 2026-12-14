#!/usr/bin/env bash

# This file is sourced by the Linux workflow so its PATH and toolchain homes
# remain in effect for the build step.
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/cleat-toolchain.sh"

toolchain_root="$PWD/.fleet-cache/toolchains"
export CARGO_HOME="$PWD/.fleet-cache/cargo"
export RUSTUP_HOME="$toolchain_root/rustup"
# Ghostty's Zig package archives. Cached so builds do not refetch them from
# GitHub, whose archive redirects can exceed Zig's HTTP header buffer.
export ZIG_GLOBAL_CACHE_DIR="$PWD/.fleet-cache/zig"
source "$(dirname "${BASH_SOURCE[0]}")/../toolchain/pin.sh"
# The orchestration checkout's compiler pin: its repository root's, or, in a
# tree checkout (#4791, ci/fleet-candidates/source_layout.py), the tree root's.
# build-candidate.sh fetches the selected commit to the matching sources/ path.
if orchestration_tree="$(python3 "$(dirname "${BASH_SOURCE[0]}")/source_layout.py" tree-of "$(dirname "${BASH_SOURCE[0]}")/../..")"; then
  orchestration_rust_pin="$orchestration_tree/rust-toolchain.toml"
  fetched_checkout="$PWD/sources/tree"
else
  orchestration_rust_pin="$(dirname "${BASH_SOURCE[0]}")/../../rust-toolchain.toml"
  fetched_checkout="$PWD/sources/flotilla"
fi
rust_toolchain="$(read_rust_pin "$orchestration_rust_pin")"
rustup_version="1.28.2"
rustup_sha256="20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c"
mkdir -p "$CARGO_HOME" "$RUSTUP_HOME" "$ZIG_GLOBAL_CACHE_DIR" "$toolchain_root"

if python3 "$(dirname "${BASH_SOURCE[0]}")/source_layout.py" is-tree "$fetched_checkout"; then
  # Zig comes from the Cleat pin of the selected tree, which the workflow
  # fetched before this runs.
  cleat_toolchain="$fetched_checkout/cleat/tools/ghostty-toolchain.toml"
else
  cleat_sha="$(require_sha FLEET_CLEAT_SHA "${FLEET_CLEAT_SHA:-}")"
  cleat_toolchain="$toolchain_root/cleat-$cleat_sha-ghostty-toolchain.toml"
  if [[ ! -f "$cleat_toolchain" ]]; then
    cleat_toolchain_download="$cleat_toolchain.download"
    curl --proto '=https' --tlsv1.2 --fail --show-error --silent \
      "https://raw.githubusercontent.com/flotilla-org/cleat/$cleat_sha/tools/ghostty-toolchain.toml" \
      -o "$cleat_toolchain_download"
    mv "$cleat_toolchain_download" "$cleat_toolchain"
  fi
fi
zig_version="$(read_cleat_toolchain_value "$cleat_toolchain" zig version)"
zig_sha256="$(read_cleat_toolchain_value "$cleat_toolchain" zig_sha256 x86_64-linux)"
zig_root="$toolchain_root/zig-$zig_version"

if [[ ! -x "$CARGO_HOME/bin/rustup" ]]; then
  rustup_installer="$toolchain_root/rustup-init"
  curl --proto '=https' --tlsv1.2 --fail --show-error --silent \
    "https://static.rust-lang.org/rustup/archive/$rustup_version/x86_64-unknown-linux-gnu/rustup-init" \
    -o "$rustup_installer"
  printf '%s  %s\n' "$rustup_sha256" "$rustup_installer" | sha256sum --check --status
  chmod 0755 "$rustup_installer"
  "$rustup_installer" -y --no-modify-path --profile minimal \
    --default-toolchain "$rust_toolchain"
fi

# drydock's TypeScript host needs node >= 24.18 and corepack; the distro nodejs is older.
[[ "$(uname -m)" == x86_64 ]] || { echo "the node toolchain below is linux-x64 only" >&2; exit 1; }
node_version="24.18.0"
node_sha256="55aa7153f9d88f28d765fcdad5ae6945b5c0f98a36881703817e4c450fa76742"
node_root="$toolchain_root/node-v$node_version-linux-x64"

export PATH="$CARGO_HOME/bin:$zig_root:$node_root/bin:$PATH"
if ! rustup toolchain list | grep -Eq "^${rust_toolchain}(-x86_64-unknown-linux-gnu)?[[:space:]]"; then
  rustup toolchain install "$rust_toolchain" --profile minimal
fi
rustup default "$rust_toolchain"

if [[ ! -x "$zig_root/zig" ]]; then
  zig_archive="$toolchain_root/zig-$zig_version.tar.xz"
  curl --proto '=https' --tlsv1.2 --fail --show-error --silent \
    "https://ziglang.org/download/$zig_version/zig-x86_64-linux-$zig_version.tar.xz" \
    -o "$zig_archive"
  printf '%s  %s\n' "$zig_sha256" "$zig_archive" | sha256sum --check --status
  rm -rf "$zig_root"
  mkdir -p "$zig_root"
  tar -xJf "$zig_archive" --strip-components=1 -C "$zig_root"
fi

if [[ ! -x "$node_root/bin/node" ]]; then
  node_archive="$toolchain_root/node-v$node_version.tar.xz"
  curl --proto '=https' --tlsv1.2 --fail --show-error --silent \
    "https://nodejs.org/dist/v$node_version/node-v$node_version-linux-x64.tar.xz" \
    -o "$node_archive"
  printf '%s  %s\n' "$node_sha256" "$node_archive" | sha256sum --check --status
  rm -rf "$node_root"
  mkdir -p "$node_root"
  tar -xJf "$node_archive" --strip-components=1 -C "$node_root"
fi

assert_rust_pin "$orchestration_rust_pin"
test "$(node --version)" = "v$node_version"
test "$(zig version)" = "$zig_version"
