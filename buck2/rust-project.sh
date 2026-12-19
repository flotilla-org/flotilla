#!/usr/bin/env bash
# Write rust-project.json at the tree's root from the Buck graph, for
# rust-analyzer (#4884). It covers every first-party library, binary and test
# target, with their third-party dependencies and the generated code
# (build-script OUT_DIRs) Buck builds for them.
#
#   buck2/rust-project.sh                  # the whole tree
#   buck2/rust-project.sh //cleat/...      # only these patterns
#
# rust-analyzer then needs the toolchain's sources and its own binary:
#   rustup component add rust-src rust-analyzer
# and, in an editor that would otherwise load Cargo.toml, the setting
# `rust-analyzer.linkedProjects: ["rust-project.json"]`. rust-analyzer checks
# a file on save with `rust-analyzer.check.overrideCommand` (see buck2/README.md).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
patterns=("$@")
if [[ ${#patterns[@]} -eq 0 ]]; then
  # Every project with a generated BUCK file.
  for build in */BUCK; do
    project="${build%/BUCK}"
    case "$project" in buck2|third-party|toolchains) continue ;; esac
    patterns+=("//$project/...")
  done
fi
universe="set(${patterns[*]})"
# Build scripts are crates too, but nobody edits them through rust-analyzer's
# view of the crate they serve. Programs that must fail to compile
# (compile_fail_diagnostics) cannot be built in the default configuration.
query="kind(\"rust_library|rust_binary|rust_test\", $universe) - attrfilter(crate, build_script_build, $universe) - attrfilter(labels, compile-fail, $universe)"
mapfile -t targets < <(buck2 uquery "$query" 2>/dev/null)
rust-project develop --prefer-rustup-managed-toolchain --out "$root/rust-project.json" "${targets[@]}"
# rust-project gives a library crate cfg(test) as well as its `-unittest`
# twin over the same files; rust-analyzer then reads the library's test
# modules without their dev-dependencies and reports every import from them
# unresolved. Leave cfg(test) to the twin.
python3 - "$root/rust-project.json" <<'PY'
import json, sys
path = sys.argv[1]
project = json.load(open(path))
labels = {(crate.get("build") or {}).get("label") for crate in project["crates"]}
for crate in project["crates"]:
    label = (crate.get("build") or {}).get("label")
    if label and label + "-unittest" in labels:
        crate["cfg"] = [cfg for cfg in crate["cfg"] if cfg != "test"]
json.dump(project, open(path, "w"))
PY
