#!/usr/bin/env sh
set -eu
repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
. "$repo_root/ci/toolchain/pin.sh"
pin_file=$(find_rust_pin "$repo_root")
assert_rust_pin "$pin_file"
