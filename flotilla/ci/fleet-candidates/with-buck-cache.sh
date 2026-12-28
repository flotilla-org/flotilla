#!/usr/bin/env bash
# Runs a candidate's build over an action cache the workflow keeps between builds, so that Buck2
# rebuilds only what changed since the last candidate. A kept buck-out does not do that: a new Buck2
# daemon runs every action again. (The staging lane keeps a cache of its own: build-generation.)
#
#   with-buck-cache.sh salt TREE               print the salt, which goes in the kept cache's name
#   with-buck-cache.sh run DIR TREE COMMAND... run COMMAND with the cache in DIR
#
# The salt is buck2/cache.sh's --host one (the system, compilers and libraries; on macOS Xcode and its
# SDK) with TREE's path and toolchain pin, and the script that pins the Linux worker's own
# toolchains (Node). A worker that differs in any of them builds afresh.
set -euo pipefail

cache="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)/buck2/cache.sh"
command="$1"
shift
if [[ "$command" == run ]]; then
  dir="$1"
  shift
fi
tree="$(cd "$1" && pwd)"
shift
salted=(--host --salt "$tree" --salt-file "$tree/rust-toolchain.toml"
  --salt-file "$(dirname "${BASH_SOURCE[0]}")/setup-linux-toolchain.sh")

case "$command" in
  salt) "$cache" salt "${salted[@]}" ;;
  run)
    # A candidate is about 1.7 GiB and each later one adds 0.1 to 0.3, so the cap holds several. The
    # least recently used go first, and a build's own entries are the newest.
    "$cache" start --dir "$dir" --max-size 3 "${salted[@]}"
    trap '"$cache" stop --dir "$dir"' EXIT
    since=$(date +%s)
    "$@"
    # The hits, for the job's log.
    (cd "$tree" && python3 "$(dirname "$cache")/timing.py" --cache --since "$since") || true
    ;;
  *)
    echo "with-buck-cache.sh: salt or run, not $command" >&2
    exit 2
    ;;
esac
