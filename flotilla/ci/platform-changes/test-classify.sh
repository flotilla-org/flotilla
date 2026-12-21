#!/usr/bin/env bash
# Behaviour tests for classify.sh: which changes run the Windows job.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

check() {
  local name=$1 event=$2 label=$3 files=$4 diff=$5 expected=$6
  printf '%s' "$files" >"$work/files"
  printf '%s' "$diff" >"$work/diff"
  local actual
  actual=$("$here/classify.sh" "$event" "$label" "$work/files" "$work/diff" | tr '\n' ' ')
  if [[ "$actual" != "$expected" ]]; then
    echo "FAIL $name: expected '$expected', got '$actual'" >&2
    failures=$((failures + 1))
  fi
}

core_diff=$'--- a/crates/flotilla-core/src/x.rs\n+++ b/crates/flotilla-core/src/x.rs\n+fn helper() {}\n'

check "push to main runs Windows" push false "docs/x.md" "" "windows=true "
check "ci:full label runs Windows" pull_request true "docs/x.md" "" "windows=true "
check "docs-only PR skips Windows" pull_request false "docs/x.md" "" "windows=false "
check "plain core change skips Windows" pull_request false "crates/flotilla-core/src/x.rs" "$core_diff" "windows=false "
check "client change runs Windows" pull_request false "crates/flotilla-client/src/lib.rs" "" "windows=true "
check "CLI definition change runs Windows" pull_request false "crates/flotilla-commands/src/commands/convoy.rs" "" "windows=true "
check "transport change runs Windows" merge_group false "crates/flotilla-transport/src/message.rs" "" "windows=true "
check "caller change skips Windows" pull_request false "crates/flotilla-daemon/src/server/caller.rs" "" "windows=false "
# The compiler pin and its assertion are shared platform-job inputs.
check "compiler pin runs Windows" pull_request false "rust-toolchain.toml" "" "windows=true "
check "selector changes run Windows" pull_request false "ci/platform-tests/selectors.txt" "" "windows=true "
check "local Rust action changes run Windows" pull_request false "ci/toolchain/action/action.yml" "" "windows=true "
check "compiler assertion runs Windows" pull_request false "ci/toolchain/assert.sh" "" "windows=true "
check "lockfile runs Windows" pull_request false "Cargo.lock" "" "windows=true "
check "workflow change runs Windows" pull_request false ".github/workflows/ci.yml" "" "windows=true "
check "classifier change runs Windows" pull_request false "ci/platform-changes/classify.sh" "" "windows=true "
check "core cfg(unix) runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'--- a/crates/flotilla-core/src/x.rs\n+++ b/crates/flotilla-core/src/x.rs\n+#[cfg(unix)]\n+fn helper() {}\n' "windows=true "
check "core std::os::unix runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+use std::os::unix::fs::PermissionsExt;\n' "windows=true "
check "removed cfg(windows) runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'-#[cfg(windows)]\n' "windows=true "
check "macOS target_os runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+#[cfg(target_os = "macos")]\n' "windows=true "
check "diff header alone is not content" pull_request false "crates/flotilla-core/src/cfg_unix.rs" \
  $'--- a/crates/flotilla-core/src/cfg(unix).rs\n+++ b/crates/flotilla-core/src/cfg(unix).rs\n+fn x() {}\n' "windows=false "

check "unknown event runs Windows" workflow_dispatch false "" "" "windows=true "
check "manifest sink runs Windows" pull_request false "crates/flotilla-manifest/src/sink.rs" "" "windows=true "
check "crate manifest runs Windows" pull_request false "crates/flotilla-core/Cargo.toml" "" "windows=true "
check "core libc call runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+    let pid = unsafe { libc::getpid() };\n' "windows=true "
check "core UnixStream runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+use tokio::net::UnixStream;\n' "windows=true "
check "caller path plus Apple content runs Windows" pull_request false "crates/flotilla-daemon/src/server/caller.rs" \
  $'+#[cfg(target_vendor = "apple")]\n' "windows=true "

check "core cfg! macro runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+    if cfg!(windows) { return; }\n' "windows=true "
check "core cfg_attr runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+#[cfg_attr(unix, path = "unix.rs")]\n' "windows=true "
check "empty diff lines are not content" pull_request false "crates/flotilla-core/src/x.rs" \
  $'+fn x() {}\n\n' "windows=false "

large_diff=$'+#[cfg(unix)]\n'$(printf '+line %s padding padding padding\n' $(seq 1 200000))
check "early content hit in a large diff runs Windows" pull_request false "crates/flotilla-core/src/x.rs" \
  "$large_diff" "windows=true "

if ((failures > 0)); then
  echo "$failures platform-changes classification test(s) failed" >&2
  exit 1
fi
echo "platform-changes classification tests passed"
