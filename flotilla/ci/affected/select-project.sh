#!/usr/bin/env bash
# The monorepo tree's per-project gate (#4791): whether PROJECT's jobs run for
# this event, and its packages, as step outputs `selected` and `packages`.
# Pull requests are selected from their changed files; every other event (a
# main push, a merge group or a manual run) runs every project.
set -euo pipefail
project=${1:?usage: select-project.sh PROJECT}
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
changed=()
if [ "${EVENT:-}" = pull_request ] && git rev-parse --verify --quiet HEAD^1 >/dev/null; then
  listing=$(mktemp)
  git -c core.quotePath=false diff --no-renames --name-only HEAD^1 HEAD > "$listing"
  changed=("$listing")
fi
python3 "$script_dir/selection.py" --gate "$project" "${changed[@]}" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
