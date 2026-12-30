#!/usr/bin/env bash
# host-sweep.sh removes what is unused and nothing else; its installer replaces the cargo-sweep job.
set -euo pipefail
repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
test_root=$(mktemp -d)
trap 'rm -rf -- "${test_root:?}"' EXIT
home=$test_root/home
log=$home/.local/state/flotilla/host-sweep.log
fail() { echo "$*" >&2; cat "$log" >&2 || true; exit 1; }
sweep() { env -u XDG_STATE_HOME -u FLOTILLA_SWEEP_LOG -u FLOTILLA_BUILD_CACHE_RETENTION_DAYS \
  -u FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS HOME="$home" "$@" "${sweep:-$repo_root/scripts/host-sweep.sh}"; }

# cache DIR AGE: a build cache whose every file is old or new.
cache() {
  mkdir -p "$1/v2/log"
  : > "$1/v2/CACHEDIR.TAG"
  : > "$1/v2/log/build"
  [[ $2 == new ]] || find "$1" -exec touch -t 200001010000 {} +
}
repos=$home/dev/flotilla-repos
cache "$home/dev/idle/buck-out" old
cache "$home/dev/cargo/target" old
cache "$home/dev/busy/buck-out" old
touch "$home/dev/busy/buck-out/v2/log/build"
cache "$repos/flotilla/buck-out" old
cache "$repos/flotilla/convoy-1/main/buck-out" old
cache "$test_root/elsewhere/convoy-2/buck-out" old
mkdir -p "$home/dev/untagged/target" "$home/dev/linked"
touch -t 200001010000 "$home/dev/untagged/target"
ln -s "$test_root/elsewhere/convoy-2" "$home/dev/convoy"
ln -s "$test_root/elsewhere/convoy-2/buck-out" "$home/dev/linked/buck-out"
archive=$home/.local/share/flotilla/session-archive
mkdir -p "$archive/convoy/expired" "$archive/convoy/recent" "$home/.local/share/flotilla/agent-homes/live"
touch -t 200001010000 "$archive/convoy/expired"

sweep FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS=99999 FLOTILLA_BUILD_CACHE_RETENTION_DAYS=99999
[[ -d $archive/convoy/expired && -d $home/dev/idle/buck-out ]] || fail "a longer retention was ignored"
if sweep FLOTILLA_BUILD_CACHE_RETENTION_DAYS=soon 2>/dev/null; then fail "a malformed retention was accepted"; fi
if sweep FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS=soon 2>/dev/null; then fail "a malformed archive retention was accepted"; fi

sweep
for gone in "$home/dev/idle/buck-out" "$home/dev/cargo/target" "$repos/flotilla/buck-out"; do
  [[ ! -e $gone ]] || fail "kept $gone"
done
for kept in "$home/dev/idle" "$home/dev/busy/buck-out/v2/log/build" "$repos/flotilla/convoy-1/main/buck-out" \
  "$test_root/elsewhere/convoy-2/buck-out" "$home/dev/untagged/target" "$home/dev/linked/buck-out" \
  "$archive/convoy/expired" "$archive/convoy/recent" "$home/.local/share/flotilla/agent-homes/live"; do
  [[ -e $kept ]] || fail "removed $kept"
done
grep -Fq "removed $home/dev/idle/buck-out: " "$log" || fail "the log does not name what was removed"
grep -Fq "; session archives kept (" "$log" || fail "the log does not say the archives were kept"

sweep FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS=
[[ -d $archive/convoy/expired ]] || fail "an empty retention removed a session archive"
sweep FLOTILLA_SESSION_ARCHIVE_RETENTION_DAYS=30
[[ ! -e $archive/convoy/expired ]] || fail "kept a session archive past the retention set"
[[ -d $archive/convoy/recent ]] || fail "removed a recent session archive"
grep -Fq "; removing session archives older than 30 days" "$log" || fail "the log does not say archives were removed"

mkdir "$home/.local/state/flotilla/host-sweep.lock"
cache "$home/dev/idle/buck-out" old
sweep
[[ -d $home/dev/idle/buck-out ]] || fail "swept while another run held the lock"
rmdir "$home/.local/state/flotilla/host-sweep.lock"

# The installer, with stand-ins for the schedulers; then what it installed runs.
stubs=$test_root/stubs
mkdir "$stubs"
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash\necho "$FLOTILLA_TEST_OS"\n' > "$stubs/uname"
# shellcheck disable=SC2016
printf '#!/usr/bin/env bash\necho "$*" >> "%s"\n' "$test_root/scheduler" | tee "$stubs/systemctl" > "$stubs/launchctl"
chmod +x "$stubs"/*
units=$home/.config/systemd/user agents=$home/Library/LaunchAgents libexec=$home/.local/libexec/flotilla
mkdir -p "$units" "$agents" "$libexec"
touch "$units"/flotilla-cargo-sweep-mtime.{service,timer} "$agents/org.flotilla.cargo-sweep-mtime.plist" "$libexec"/{prune-target,cargo-sweep-mtime,cargo-sweep-support}.sh
for system in Linux Darwin; do
  env -u XDG_CONFIG_HOME HOME="$home" PATH="$stubs:$PATH" FLOTILLA_TEST_OS=$system "$repo_root/scripts/install-host-sweep.sh" >/dev/null
done
[[ $(ls "$units") == $'flotilla-host-sweep.service\nflotilla-host-sweep.timer' ]] || fail "systemd units: $(ls "$units")"
[[ $(ls "$agents") == org.flotilla.host-sweep.plist && $(ls "$libexec") == host-sweep.sh ]] || fail "the cargo-sweep job was left behind"
grep -Fxq -- "--user disable --now flotilla-cargo-sweep-mtime.timer" "$test_root/scheduler" || fail "the old timer still runs"
sweep="$libexec/host-sweep.sh" sweep
[[ ! -e $home/dev/idle/buck-out ]] || fail "the installed sweep removed nothing"
echo "host sweep tests passed"
