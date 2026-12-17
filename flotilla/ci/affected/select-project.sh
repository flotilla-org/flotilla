#!/usr/bin/env bash
# The monorepo tree's per-project gate (#4791): whether PROJECT's jobs run for
# this event, and its packages, as step outputs `selected` and `packages`.
# Pull requests are selected from their changed files; every other event (a
# main push, a merge group or a manual run) runs every project.
#
# BASE, when set, names the commit to compare HEAD with instead: the lab
# Forgejo mirror's workflows pass a push's previous head (or a pull request's
# base), so a push to main runs a project only when it changed the project's
# inputs (#4859). A BASE that is all zeros (a new branch) or that cannot be
# fetched runs every project.
set -euo pipefail
project=${1:?usage: select-project.sh PROJECT}
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
changed=()
base=${BASE:-}
if [ -n "$base" ]; then
  if [[ "$base" =~ ^[0-9a-f]{40}$ && "$base" != 0000000000000000000000000000000000000000 ]] \
    && { git cat-file -e "$base^{commit}" 2>/dev/null || git fetch --quiet --depth=1 origin "$base"; }; then
    listing=$(mktemp)
    git -c core.quotePath=false diff --no-renames --name-only "$base" HEAD > "$listing"
    changed=("$listing")
  fi
elif [ "${EVENT:-}" = pull_request ] && git rev-parse --verify --quiet HEAD^1 >/dev/null; then
  listing=$(mktemp)
  git -c core.quotePath=false diff --no-renames --name-only HEAD^1 HEAD > "$listing"
  changed=("$listing")
fi
# Bash 3.2 (macOS) refuses an empty array's "${changed[@]}" under `set -u`.
python3 "$script_dir/selection.py" --gate "$project" ${changed[@]+"${changed[@]}"} | tee -a "${GITHUB_OUTPUT:-/dev/null}"
