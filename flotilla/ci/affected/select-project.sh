#!/usr/bin/env bash
# The monorepo tree's per-project gate (#4791): whether PROJECT's jobs run for
# this event, its packages, and whether its macOS jobs run, as step outputs
# `selected`, `packages` and `macos`. Pull requests are selected from their
# changed files; every other event (a main or staging push, a merge group or a
# manual run) runs every project and every macOS job.
#
# On a pull request, macOS jobs run for macOS-relevant changes (selection.py's
# macos()), or when PR names a pull request carrying the ci:macos or ci:full
# label. The labels are read live (GH_TOKEN, pull-requests: read), so a re-run
# after labelling honours them; a failed lookup runs the macOS jobs.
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
from=
if [ -n "$base" ]; then
  if [ "$base" != 0000000000000000000000000000000000000000 ] \
    && { git cat-file -e "$base^{commit}" 2>/dev/null || git fetch --quiet --depth=1 origin "$base"; }; then
    from=$base
  fi
elif [ "${EVENT:-}" = pull_request ] && git rev-parse --verify --quiet HEAD^1 >/dev/null; then
  from=HEAD^1
fi
if [ -n "$from" ]; then
  listing=$(mktemp)
  diff=$(mktemp)
  git -c core.quotePath=false diff --no-renames --name-only "$from" HEAD > "$listing"
  git -c core.quotePath=false diff --no-renames "$from" HEAD -- '*.rs' > "$diff"
  changed=("$listing" --diff "$diff")
fi
if [ "${EVENT:-}" != pull_request ]; then
  changed+=(--macos-all)
elif [ -n "${PR:-}" ]; then
  if labels=$(gh pr view "$PR" --repo "$GITHUB_REPOSITORY" --json labels --jq '.labels[].name'); then
    if printf '%s\n' "$labels" | grep -qxE 'ci:(macos|full)'; then changed+=(--macos-all); fi
  else
    echo "could not read the pull request's labels: running the macOS jobs" >&2
    changed+=(--macos-all)
  fi
fi
# Bash 3.2 (macOS) refuses an empty array's "${changed[@]}" under `set -u`.
python3 "$script_dir/selection.py" --gate "$project" ${changed[@]+"${changed[@]}"} | tee -a "${GITHUB_OUTPUT:-/dev/null}"
