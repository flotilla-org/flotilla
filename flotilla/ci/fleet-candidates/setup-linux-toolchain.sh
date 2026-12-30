#!/usr/bin/env bash

# This file is sourced by the Linux workflow so its PATH and toolchain homes
# remain in effect for the build step.
set -euo pipefail

toolchain_root="$PWD/.fleet-cache/toolchains"
export CARGO_HOME="$PWD/.fleet-cache/cargo"
export RUSTUP_HOME="$toolchain_root/rustup"
source "$(dirname "${BASH_SOURCE[0]}")/../toolchain/pin.sh"
source "$(dirname "${BASH_SOURCE[0]}")/../../../buck2/fetch.sh"
# The orchestration checkout's compiler pin. Zig and every other tool are Buck's downloads.
orchestration_rust_pin="$(dirname "${BASH_SOURCE[0]}")/../../../rust-toolchain.toml"
rust_toolchain="$(read_rust_pin "$orchestration_rust_pin")"
rustup_version="1.28.2"
rustup_sha256="20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c"
mkdir -p "$CARGO_HOME" "$RUSTUP_HOME" "$toolchain_root"

if [[ ! -x "$CARGO_HOME/bin/rustup" ]]; then
  rustup_installer="$toolchain_root/rustup-init"
  fetch_checked "https://static.rust-lang.org/rustup/archive/$rustup_version/x86_64-unknown-linux-gnu/rustup-init" \
    "$rustup_sha256" "$rustup_installer"
  chmod 0755 "$rustup_installer"
  "$rustup_installer" -y --no-modify-path --profile minimal \
    --default-toolchain "$rust_toolchain"
fi

# drydock's TypeScript host needs node >= 24.18 and corepack; the distro nodejs is older.
[[ "$(uname -m)" == x86_64 ]] || { echo "the node toolchain below is linux-x64 only" >&2; exit 1; }
node_version="24.18.0"
node_sha256="55aa7153f9d88f28d765fcdad5ae6945b5c0f98a36881703817e4c450fa76742"
node_root="$toolchain_root/node-v$node_version-linux-x64"

export PATH="$CARGO_HOME/bin:$node_root/bin:$PATH"
if ! rustup toolchain list | grep -Eq "^${rust_toolchain}(-x86_64-unknown-linux-gnu)?[[:space:]]"; then
  rustup toolchain install "$rust_toolchain" --profile minimal
fi
rustup default "$rust_toolchain"

if [[ ! -x "$node_root/bin/node" ]]; then
  node_archive="$toolchain_root/node-v$node_version.tar.xz"
  fetch_checked "https://nodejs.org/dist/v$node_version/node-v$node_version-linux-x64.tar.xz" \
    "$node_sha256" "$node_archive"
  rm -rf "$node_root"
  mkdir -p "$node_root"
  tar -xJf "$node_archive" --strip-components=1 -C "$node_root"
fi

assert_rust_pin "$orchestration_rust_pin"
test "$(node --version)" = "v$node_version"
