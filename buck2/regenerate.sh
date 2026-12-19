#!/usr/bin/env bash
# Regenerate every generated Buck file from the tree's Cargo manifests and its
# one Cargo.lock. Run after changing a Cargo.toml or Cargo.lock; it takes
# seconds once crates are fetched.
#
#   buck2/regenerate.sh          # rewrite third-party/ and the projects' BUCK files
#   buck2/regenerate.sh --check  # also fail if that changed anything (CI)
#
# Cargo only resolves and fetches here: `cargo metadata --locked` reads the
# lock, Reindeer buckifies third-party/Cargo.toml (seeded with the root lock,
# so every crate keeps the root lock's version), and buck2/gen_first_party.py
# writes the first-party targets and buck2/workspace-graph.json. Needs
# reindeer on PATH (buck2/fetch-tools.sh).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
check=false
[[ "${1:-}" == "--check" ]] && check=true

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cargo metadata --format-version 1 --locked > "$work/meta.json"
cargo metadata --format-version 1 --locked --all-features > "$work/meta-all.json"

python3 buck2/gen_third_party.py "$work/meta.json" "$work/renames.json" "$work/meta-all.json" > third-party/Cargo.toml
cp Cargo.lock third-party/Cargo.lock
reindeer buckify 2>&1 | tee "$work/reindeer.log"
# A new crate's build script needs a fixup before Buck can build it; Reindeer
# only warns about that.
if grep -q 'does not say what to do with it' "$work/reindeer.log"; then
  echo "Add the fixups Reindeer names above under third-party/fixups/, then run this again." >&2
  exit 1
fi
python3 buck2/gen_opt_levels.py Cargo.toml third-party/Cargo.lock > third-party/opt_levels.bzl
python3 buck2/gen_first_party.py "$work/meta.json" "$work/renames.json" "$work/meta-all.json"

if $check; then
  if ! git diff --exit-code --stat -- third-party '*/BUCK' buck2/workspace-graph.json; then
    echo "Generated Buck files are stale: run buck2/regenerate.sh and commit the result." >&2
    exit 1
  fi
  untracked="$(git ls-files --others --exclude-standard -- third-party '*/BUCK' buck2/workspace-graph.json)"
  if [[ -n "$untracked" ]]; then
    echo "Generated Buck files are not committed: $untracked" >&2
    exit 1
  fi
fi
