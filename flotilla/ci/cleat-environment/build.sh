#!/usr/bin/env bash
# Builds the cleat under contract into <output-dir>, in either source layout
# (ci/fleet-candidates/source_layout.py):
#   flotilla's own repository: ci/cleat-environment/build.sh <cleat-scratch-clone> <output-dir>
#     The scratch clone must live outside the vessel checkout; the pin
#     (revisions.sh) is checked out there and left detached.
#   the tree (#4791):          ci/cleat-environment/build.sh <output-dir>
#     The source is <tree>/cleat in this checkout, built where it is: never
#     checked out, cleaned or reset; only its ignored .tools/ gains the
#     prepared Ghostty.
set -euo pipefail
repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
source "$repo_root/ci/fleet-candidates/cleat-toolchain.sh"
version=new
if tree_root=$(python3 "$repo_root/ci/fleet-candidates/source_layout.py" tree-of "$repo_root"); then
  source "$repo_root/ci/toolchain/pin.sh"
  [[ $# -eq 1 ]] || { echo "usage: ci/cleat-environment/build.sh <output-dir> (the tree's cleat is the source)" >&2; exit 2; }
  source_dir="$tree_root/cleat"
  output_dir=$(realpath -m "$1")
  test -f "$source_dir/crates/cleat/Cargo.toml"
  mkdir -p "$output_dir"
  rust_version=$(read_rust_pin "$tree_root/rust-toolchain.toml")
  rustup toolchain install "$rust_version" --profile minimal
  cd "$source_dir"
  # prepare-ghostty-vt.sh patches the Ghostty toolchain file in place. Keep its
  # exact bytes, committed or not, and put them back however this script exits.
  toolchain_file=tools/ghostty-toolchain.toml
  pristine=$(mktemp)
  cp -p "$toolchain_file" "$pristine"
  trap 'cp -p "$pristine" "$toolchain_file"; rm -f "$pristine"' EXIT
  bash "$repo_root/ci/fork-actions/runtime/cleat/prepare-ghostty-vt.sh"
  cp "$toolchain_file" "$output_dir/$version-effective-ghostty-toolchain.toml"
  cp -p "$pristine" "$toolchain_file"
  export CARGO_TARGET_DIR="$tree_root/target/cleat-environment-$version"
  identity() {
    printf 'tree=%s\n' "$(git -C "$tree_root" rev-parse HEAD)"
    printf 'cleat_tree=%s\n' "$(git -C "$tree_root" rev-parse HEAD:cleat)"
    printf 'cleat_dirty=%s\n' "$(git -C "$tree_root" status --porcelain --untracked-files=no -- cleat Cargo.toml Cargo.lock rust-toolchain.toml | grep -q . && echo true || echo false)"
  }
else
  source "$repo_root/ci/cleat-environment/revisions.sh"
  source_dir=$(realpath "$1")
  output_dir=$(realpath -m "$2")
  mkdir -p "$output_dir"
  cd "$source_dir"
  test -z "$(git status --porcelain)"
  revision=$CLEAT_NEW_REVISION
  git checkout --detach "$revision"
  rust_version=$(read_cleat_toolchain_value rust-toolchain.toml toolchain channel)
  rustup toolchain install "$rust_version" --profile minimal
  bash "$repo_root/ci/fork-actions/runtime/cleat/prepare-ghostty-vt.sh"
  cp tools/ghostty-toolchain.toml "$output_dir/$version-effective-ghostty-toolchain.toml"
  git restore tools/ghostty-toolchain.toml
  export CARGO_TARGET_DIR="$source_dir/target/environment-$version"
  identity() {
    printf 'revision=%s\n' "$revision"
  }
fi
cargo +"$rust_version" build -p cleat --release --locked --features ghostty-vt
mkdir -p "$output_dir/$version"
install -m 0755 "$CARGO_TARGET_DIR/release/cleat" "$output_dir/$version/cleat"
if [[ -n "${tree_root:-}" ]]; then
  # The tree's cleat reports its path-scoped build identity (#4791 decision 3): the last
  # commit touching the root manifest, the root lock or cleat/crates, which cleat's build.rs
  # reads with the same pathspecs when cleat is beneath the Git top level. In a pull request
  # run, where HEAD is the merge commit, both name the same commit. The launch contract checks
  # the binary against this file, so it needs no Git of its own (ci/git-boundary).
  git -C "$tree_root" log -1 --format=%H -- Cargo.toml Cargo.lock cleat/crates > "$output_dir/$version/revision"
fi
readelf -d "$output_dir/$version/cleat" > "$output_dir/$version-dynamic-section.txt"
if grep -q ghostty-vt "$output_dir/$version-dynamic-section.txt"; then
  echo 'contract binary must use static Ghostty VT' >&2
  exit 1
fi
{
  identity
  rustc +"$rust_version" --version --verbose
  printf 'ghostty_revision=%s\n' "$(git -C .tools/ghostty-src rev-parse HEAD)"
  cat "$output_dir/$version-effective-ghostty-toolchain.toml"
  "$output_dir/$version/cleat" version --json
  sha256sum "$output_dir/$version/cleat"
} > "$output_dir/$version-provenance.txt"
