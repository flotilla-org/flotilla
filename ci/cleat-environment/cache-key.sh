#!/usr/bin/env bash
# In flotilla's own repository the source revision (revisions.sh) pins its own
# Rust/Zig/Ghostty inputs. In the tree (#4791, ci/fleet-candidates/source_layout.py)
# the tree's cleat pins its own Zig and Ghostty inputs under cleat/tools; key on
# its git tree hash, the commit its build identity reports (the last one touching
# the root manifest, lock or cleat/crates, which the contract asserts) and the
# tree's Rust pin. Either way include the preparation scripts too, since they
# can override those source pins.
# This cache is for the Linux cleat job; sha256sum is supplied by its runner.
# Local runs without ImageOS/ImageVersion use a distinct fallback identity.
# Add every new sourced build/preparation input to the digest list below.
set -euo pipefail
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo_root"
inputs() {
    if python3 ci/fleet-candidates/source_layout.py tree-of . >/dev/null; then
        git rev-parse HEAD:cleat
        git log -1 --format=%H -- ../Cargo.toml ../Cargo.lock ../cleat/crates
        sha256sum ci/cleat-environment/build.sh ci/fleet-candidates/source_layout.py ci/fleet-candidates/cleat-toolchain.sh ci/toolchain/pin.sh ci/fork-actions/runtime/cleat/prepare-ghostty-vt.sh ci/fork-actions/runtime/cleat/verify-zig-version.sh ../rust-toolchain.toml
    else
        sha256sum ci/cleat-environment/revisions.sh ci/cleat-environment/build.sh ci/fleet-candidates/cleat-toolchain.sh ci/fork-actions/runtime/cleat/prepare-ghostty-vt.sh ci/fork-actions/runtime/cleat/verify-zig-version.sh rust-toolchain.toml
    fi
}
printf 'cleat-environment-linux-%s\n' "$(
    {
        uname -m
        printf '%s\n' "${ImageOS:-unknown-image}" "${ImageVersion:-unknown-version}"
        inputs
    } | sha256sum | cut -d' ' -f1
)"
