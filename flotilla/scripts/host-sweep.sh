#!/usr/bin/env bash
# The daily per-host sweep of what nothing else removes:
#
# - build caches (`buck-out/`, and `target/` where a project still builds with
#   Cargo) of desk checkouts nobody has built in for FLOTILLA_BUILD_CACHE_RETENTION_DAYS
#   (14). In a checkout in use, Buck2's daemon removes its own stale outputs
#   (`clean_stale_*` in the tree's .buckconfig);
# - session archives older than FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS, only where
#   that is set: an archive may be the only copy of a crew's conversation.
#
# Convoy checkouts are skipped: their teardown removes them whole.
set -euo pipefail

days() {
  [[ ${!1:-$2} =~ ^[0-9]+$ ]] || { echo "$1 must be a nonnegative integer" >&2; exit 1; }
  echo "$((10#${!1:-$2}))"
}
cache_days=$(days FLOTILLA_BUILD_CACHE_RETENTION_DAYS 14)
archive_days='' archive_plan='session archives kept (FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS is unset or empty)'
if [[ -n ${FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS:-} ]]; then
  archive_days=$(days FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS '')
  archive_plan="removing session archives older than $archive_days days"
fi
state_dir=${XDG_STATE_HOME:-"$HOME/.local/state"}/flotilla
log_file=${FLOTILLA_SWEEP_LOG:-"$state_dir/host-sweep.log"}
lock_dir=$state_dir/host-sweep.lock

now() { date '+%Y-%m-%dT%H:%M:%S%z'; }

mkdir -p "$state_dir"
if ! mkdir "$lock_dir" 2>/dev/null; then
  echo "$(now) host sweep skipped: another run holds $lock_dir" >> "$log_file"
  exit 0
fi
trap 'rmdir "$lock_dir"' EXIT

# A cache is a directory of its own (not a link to one elsewhere) that Buck2 or
# Cargo tagged as one: Buck2 tags buck-out/v2, Cargo target/.
is_cache() {
  [[ -d $1 && ! -L $1 ]] && [[ -f $1/CACHEDIR.TAG || -f $1/v2/CACHEDIR.TAG ]]
}

# Checkouts are ~/dev/<name> and those below ~/dev/flotilla-repos; no cache is
# looked for inside another, nor in a convoy's checkout.
caches() {
  [[ -d $HOME/dev ]] || return 0
  find "$HOME/dev" -mindepth 2 -maxdepth 2 -type d \( -name buck-out -o -name target \) -print0
  [[ -d $HOME/dev/flotilla-repos ]] || return 0
  find "$HOME/dev/flotilla-repos" -mindepth 2 \( -name 'convoy-*' -prune \) -o \
    -type d \( -name buck-out -o -name target \) -prune -print0
}

{
  failed=0 removed=0
  echo "$(now) host sweep started: removing build caches unused for $cache_days days; $archive_plan"
  # Archive homes are exactly two directories below the archive root.
  archive_root=${HOME:?}/.local/share/flotilla/session-archive
  if [[ -n $archive_days && -d $archive_root ]]; then
    find "$archive_root" -mindepth 2 -maxdepth 2 -type d -mmin +"$((archive_days * 1440))" -exec rm -rf -- {} + || failed=1
  fi
  while IFS= read -r -d '' cache; do
    real=$(cd -- "$cache" && pwd -P) || { failed=1; continue; }
    is_cache "$cache" && [[ $real != */convoy-* ]] || continue
    # Every build writes to its cache (Buck2 at least a log), so a cache without a recent file is unused.
    recent=$(find "$cache" -mmin -"$((cache_days * 1440))" -print -quit) || { failed=1; continue; }
    [[ -z $recent ]] || continue
    size=$(du -sk "$cache" | cut -f1)
    if rm -rf -- "${cache:?}"; then
      removed=$((removed + size))
      echo "$(now) removed $cache: $size KiB"
    else
      failed=1
      echo "$(now) could not remove $cache"
    fi
  done < <(caches)
  echo "$(now) host sweep completed: $removed KiB of build caches removed$( ((failed == 0)) || echo ', with failures')"
  ((failed == 0))
} >> "$log_file" 2>&1
