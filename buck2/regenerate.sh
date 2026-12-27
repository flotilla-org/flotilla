#!/usr/bin/env bash
# Regenerate every generated Buck file from the tree's Cargo manifests and its
# one Cargo.lock. Run after changing a Cargo.toml or Cargo.lock; it takes
# seconds once crates are fetched.
#
#   buck2/regenerate.sh          # rewrite third-party/ and the projects' BUCK files
#   buck2/regenerate.sh --check  # also fail if that changed anything (CI)
#
# Cargo only resolves and fetches here: `cargo metadata --locked` reads the
# lock, Reindeer buckifies third-party/Cargo.toml (its lock seeded as below),
# and buck2/gen_first_party.py writes the first-party targets and
# buck2/workspace-graph.json. Needs reindeer on PATH (buck2/fetch-tools.sh).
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
# Seed the third-party lock with the root lock, so every crate keeps the root
# lock's version. A crate the root lock lacks (hegeltest's `static-engine`, which
# only Buck turns on, brings some) keeps the version third-party/Cargo.lock
# already has; unpinned, it would take whatever was released last. To move one:
# `cargo update --manifest-path third-party/Cargo.toml -p <crate>`, then run this.
python3 - Cargo.lock third-party/Cargo.lock > "$work/Cargo.lock" <<'PY'
import sys, tomllib

def read(path):
    text = open(path, encoding="utf-8").read()
    try:
        packages = tomllib.loads(text)["package"]
    except (tomllib.TOMLDecodeError, KeyError) as error:
        sys.exit(f"{path} is not a lockfile ({error}); after a merge conflict, check out either side of it and run this again.")
    return text, packages

def slot(package):
    """Cargo locks one version of a crate per compatible range: 1.x, 0.6.x, 0.0.3."""
    numbers = package["version"].split("+")[0].split("-")[0].split(".")
    leading = next((i for i, n in enumerate(numbers) if n != "0"), 2)
    return package["name"], package["source"], tuple(numbers[:leading + 1])

seed, root = read(sys.argv[1])
_, committed = read(sys.argv[2])
taken = {slot(p) for p in root if "source" in p}
kept = [p for p in committed if "source" in p and slot(p) not in taken]
for name in {p["name"] for p in kept}:
    # The root lock names a crate it has one version of without the version.
    # A kept second version would make that ambiguous, so say which it meant.
    for package in root:
        if package["name"] == name:
            seed = seed.replace(f'\n "{name}",\n', f'\n "{name} {package["version"]}",\n')
print(seed.rstrip("\n"))
for p in kept:
    print("\n[[package]]")
    for key in ("name", "version", "source", "checksum"):
        if key in p:
            print(f'{key} = "{p[key]}"')
    if "dependencies" in p:
        print("dependencies = [", *(f' "{d}",' for d in p["dependencies"]), "]", sep="\n")
PY
cp "$work/Cargo.lock" third-party/Cargo.lock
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
