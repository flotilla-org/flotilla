# What each part of the fleet installer's contract (//flotilla:fleet-install) installs from
# and with: two generations and one whose installer refuses, the doubles at the installer's
# process boundaries (curl, systemctl, launchctl, codesign, git, ...), and the ways to run it. A
# part sources this file, and so has a temporary root of its own.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
installer="$repo_root/scripts/fleet-install"
test_root="$(mktemp -d "${TMPDIR:-/tmp}/fleet-install-test.XXXXXX")"
cleanup() {
  chmod -R u+w "$test_root" 2>/dev/null || true
  rm -rf "$test_root"
}
trap cleanup EXIT
# Every Linux fixture generation ships a canary probe that logs each run here.
export FLEET_CANARY_LOG="$test_root/canary.log"
# The fixture host's clock and memory, for the validator the installer runs.
export PYTHONPATH="$repo_root/scripts/fleet-install-tests/host"

fail() {
  echo "fleet-install contract failed: $*" >&2
  exit 1
}

file_sha256() {
  python3 "$repo_root/ci/fleet-candidates/generation_validation.py" sha256 -- "$1"
}

# A host's configuration as setup-fleet-host leaves it, where the installer reads it: its fleet.
name_fleet() {
  mkdir -p "$1/.config/flotilla"
  printf 'fleet = "fixtures"\n' >"$1/.config/flotilla/daemon.toml"
}

file_mode() {
  python3 "$repo_root/ci/fleet-candidates/generation_validation.py" mode -- "$1"
}

link_generation() {
  basename "$(readlink "$1")"
}

add_test_skills() {
  local bundle="$1"
  local rjw_revision="${2:-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb}"
  local mattpocock_repository="${3:-https://github.com/flotilla-org/mattpocock-skills.git}"
  local skills="$bundle/share/flotilla/skills"
  mkdir -p "$skills"
  printf '{"schema_version":%s,"sources":[{"name":"mattpocock-skills","repository":"%s","revision":"2222222222222222222222222222222222222222","credential":"github-skills-fork"},{"name":"rjw-skills","repository":"https://github.com/rjwittams/rjw-skills.git","revision":"%s","paths":["plugins/rjw-sdlc/skills"]}]}\n' \
    "${MAKE_GENERATION_SKILL_SCHEMA:-5}" "$mattpocock_repository" "$rjw_revision" >"$skills/.flotilla-sources.json"
}

add_test_codex_home() {
  local bundle="$1"
  local codex_home="$bundle/share/flotilla/codex-home"
  mkdir -p "$codex_home"
  printf '# test CODEX_HOME template\n' >"$codex_home/config.toml"
}

generation_one="20260815T210000Z-r1-f111111111111-caaaaaaaaaaaa"
generation_two="20260815T220000Z-r2-f222222222222-cbbbbbbbbbbbb"
generation_incomplete="20260815T225000Z-r9-f999999999999-cffffffffffff"
generation_handoff_failure="20260815T224000Z-r8-f888888888888-ceeeeeeeeeeee"
fixture_root="$test_root/packages"
fake_bin="$test_root/fake-bin"
mkdir -p "$test_root/home/.config/flotilla" "$fixture_root" "$fake_bin"
printf 'test-token\n' >"$test_root/home/.config/flotilla/fleet-reader-token"
chmod 0600 "$test_root/home/.config/flotilla/fleet-reader-token"
name_fleet "$test_root/home"

# Process boundary double: the fixture CLI stands in for the incoming binary's
# post-install subcommand; Rust tests cover cleat inventory and drain behavior.
add_post_install_fixture() {
  cat >>"$1" <<EOF
if [[ "\${1:-}" == --socket && "\${3:-}" == fleet && "\${4:-}" == check ]]; then
  if [[ -n "\${FLEET_CHECK_LOG:-}" ]]; then printf '%s|%s|%s\\n' "\$0" "\$*" "\${FLOTILLA_CONTAINED_HOST_DAEMON:-}" >>"\$FLEET_CHECK_LOG"; fi
  if [[ "\${FLEET_HEALTH_FAIL_FOR:-}" == "$2" ]]; then printf 'fixture readiness failure\\n' >&2; exit 1; fi
  if [[ -n "\${FLEET_HEALTH_GATE:-}" && ! -e "\${FLEET_HEALTH_GATE:-}" ]]; then exit 1; fi
  if [[ -n "\${FLEET_CHECK_CHARTER:-}" ]]; then printf '%s\\n' "\$FLEET_CHECK_CHARTER" >&2; exit "\${FLEET_CHECK_EXIT:-0}"; fi
  if [[ -n "\${WINDOW_FD_LOG:-}" ]] && { : >&9; } 2>/dev/null; then echo check >>"\$WINDOW_FD_LOG"; fi
  exit 0
fi
if [[ "\${1:-}" == --socket && "\${3:-}" == fleet && "\${4:-}" == spread ]]; then
  if [[ -n "\${FLEET_SPREAD_LOG:-}" ]]; then printf '%s|%s\\n' "\$0" "\$*" >>"\$FLEET_SPREAD_LOG"; fi
  [[ -n "\${FLEET_SPREAD_TEXT:-}" ]] || exit 1
  printf '%s\\n' "\$FLEET_SPREAD_TEXT"
  exit 0
fi
EOF
  cat >>"$1" <<'SH'
if [[ "${1:-}" == fleet && "${2:-}" == prune ]]; then
  if [[ -n "${PRUNE_LOG:-}" ]]; then printf '%s|%s\n' "$0" "$*" >>"$PRUNE_LOG"; fi
  exit "${PRUNE_EXIT:-0}"
fi
if [[ "${1:-}" == --socket && "${3:-}" == --json && "${4:-}" == fleet && "${5:-}" == post-install ]]; then
  if [[ -n "${POST_INSTALL_LOG:-}" ]]; then printf '%s|%s\n' "$0" "$*" >>"$POST_INSTALL_LOG"; fi
  printf '%s\n' '{"kind":"fleet_post_install","report":"post-install fixture report"}'
  exit "${POST_INSTALL_EXIT:-0}"
fi
SH
}

# The first generation shipping a sibling (#4261); generation one predates them.
sibling_generation="$generation_two"

# `flotilla table` as the real CLI does it: flotilla-table beside the resolved binary, never PATH,
# told this build; the fake sibling refuses another parent build, as flotilla-table does.
# Process boundary double: `tender identity` answers unless the fixture says Tender is down.
add_tender_fixture() {
  cat >>"$1" <<FIXTURE
if [[ "\${1:-}" == identity ]]; then
  [[ -z "\${TENDER_LOG:-}" ]] || printf 'identity %s\\n' "$2" >>"\$TENDER_LOG"
  [[ "\${TENDER_IDENTITY_FAIL:-0}" == 0 ]] || { printf 'tender is not running\\n' >&2; exit 1; }
  printf 'fingerprint: SHA256:fixture\\n'
  exit 0
fi
FIXTURE
}

# Process boundary double: `drydockd --check` reads the configuration it is given and refuses
# when the fixture says so.
add_drydockd_fixture() {
  cat >"$1" <<FIXTURE
#!/usr/bin/env bash
# drydockd build $2
if [[ "\${1:-}" == --config && "\${3:-}" == --check ]]; then
  [[ -z "\${DRYDOCKD_CHECK_LOG:-}" ]] || cat "\$2" >>"\$DRYDOCKD_CHECK_LOG"
  [[ "\${DRYDOCKD_CHECK_FAIL:-0}" == 0 ]] || { printf 'invalid provider TOML configuration\\n' >&2; exit 1; }
  exit 0
fi
exit 97
FIXTURE
  chmod 0755 "$1"
}

# Generation one predates `fearnought` (#5411), as every release before it does.
add_fearnought_fixture() {
  printf '#!/usr/bin/env bash\nprintf "fearnought from %s\\n"\n' "$2" >"$1"
  chmod 0755 "$1"
}

# The bin directory of `home` runs `generation`'s fearnought, or has none where that ships none.
assert_fearnought_launcher() {
  local launcher="$1/.local/bin/fearnought" generation="$2" when="$3"
  if [[ "$generation" == "$generation_one" ]]; then
    test ! -e "$launcher" || fail "$when left a fearnought on PATH that its generation does not ship"
  else
    test "$("$launcher")" = "fearnought from $generation" || fail "$when does not run its generation's fearnought from PATH"
  fi
}

add_sibling_fixture() {
  local bin="$1" generation="$2" build
  build="${generation#*-f}"
  build="${build%%-c*}"
  cat >>"$bin/flotilla" <<EOF
if [[ "\${1:-}" == table ]]; then
  sibling="\$(dirname "\$(python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "\$0")")/flotilla-table"
  [[ -x "\$sibling" ]] || { printf '%s is not beside flotilla\\n' "\$sibling" >&2; exit 1; }
  shift
  FLOTILLA_PARENT_BUILD=$build exec "\$sibling" "\$@"
fi
EOF
  [[ "$generation" == "$sibling_generation" ]] || return 0
  cat >"$bin/flotilla-table" <<EOF
#!/usr/bin/env bash
build="\${FAKE_SIBLING_BUILD:-$build}"
if [[ -n "\${FLOTILLA_PARENT_BUILD:-}" && "\$FLOTILLA_PARENT_BUILD" != "\$build" ]]; then
  printf 'flotilla is build %s but flotilla-table beside it is build %s\\n' "\$FLOTILLA_PARENT_BUILD" "\$build" >&2
  exit 1
fi
[[ "\${1:-}" != --version ]] || printf 'flotilla-table 0.1.0 (wire=%s)\\n' "\$build"
EOF
  chmod 0755 "$bin/flotilla-table"
}

make_generation() {
  local generation="$1"
  local protocol="$2"
  local platform="${3:-linux-x86_64-gnu2.36}"
  local corrupt_inner="${4:-no}"
  local skill_revision="${5:-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb}"
  local skill_repository="${6:-https://github.com/flotilla-org/mattpocock-skills.git}"
  local installer_behavior="${7:-activate}"
  local directory="$fixture_root/$generation"
  local bundle="$test_root/bundle-$generation/fleet-candidate-linux-x86_64-gnu2.36"
  mkdir -p "$directory" "$bundle/bin" "$bundle/lib"
  for name in flotilla flotillad cleat tender; do
    printf '#!/usr/bin/env bash\nif [[ "${1:-}" == daemon && "${2:-}" == stop ]]; then echo "daemon stop requested"; exit "${STOP_FAIL:-0}"; fi\n' >"$bundle/bin/$name"
    if [[ "$name" == flotillad ]]; then
      cat >>"$bundle/bin/$name" <<EOF
if [[ "\${1:-}" == --socket && "\${3:-}" == validate && -n "\${FLEET_VALIDATION_LOG:-}" ]]; then
  printf '%s\\n' "\$@" >>"\$FLEET_VALIDATION_LOG"
fi
if [[ "\${1:-}" == --socket && "\${3:-}" == validate && "\${4:-}" == --from-daemon && -n "\${FLEET_VALIDATE_HOOK:-}" ]]; then
  "\$FLEET_VALIDATE_HOOK"
fi
if [[ "\${1:-}" == --socket && "\${3:-}" == validate && "\${4:-}" == --from-daemon && "\${FLEET_VALIDATE_FAIL_FOR:-}" == "$generation" ]]; then
  exit 1
fi
if [[ "\${1:-}" == --config-dir && "\${3:-}" == --state-dir && "\${5:-}" == validate && "\${6:-}" == --from-store ]]; then
  if [[ -n "\${FLEET_VALIDATION_LOG:-}" ]]; then printf '%s\\n' "\$*" >>"\$FLEET_VALIDATION_LOG"; fi
  if [[ "\${FLEET_VALIDATE_FAIL_FOR:-}" == "$generation" ]]; then printf 'fixture stopped-store refusal\\n' >&2; exit 1; fi
  exit 0
fi
if [[ "\${5:-}" == --check-config ]]; then
  [[ "\$1" == --config-dir && "\$3" == --state-dir ]] || exit 97
  if [[ "\${FLEET_CONFIG_REFUSED_FOR:-}" == "$generation" ]]; then
    printf 'Error: "duplicate environment provider instance docker"\\n' >&2
    exit 1
  fi
  exit 0
fi
EOF
    fi
    if [[ "$name" == flotilla ]]; then
      add_post_install_fixture "$bundle/bin/$name" "$generation"
      add_sibling_fixture "$bundle/bin" "$generation"
    fi
    [[ "$name" != tender ]] || add_tender_fixture "$bundle/bin/$name" "$generation"
    printf 'printf "%s from %s\\n"\n' "$name" "$generation" >>"$bundle/bin/$name"
    chmod 0755 "$bundle/bin/$name"
  done
  # Generation one predates drydockd's service: its flotillad embeds drydock. Later generations
  # ship the same drydockd bytes unless MAKE_GENERATION_DRYDOCKD says otherwise.
  [[ "$generation" == "$generation_one" ]] || add_drydockd_fixture "$bundle/bin/drydockd" "${MAKE_GENERATION_DRYDOCKD:-1}"
  [[ "$generation" == "$generation_one" ]] || add_fearnought_fixture "$bundle/bin/fearnought" "$generation"
  printf 'ghostty\n' >"$bundle/lib/libghostty-vt.so.0"
  if [[ "$installer_behavior" == fail ]]; then
    printf '#!/usr/bin/env bash\nprintf "incoming installer refused activation\\n" >&2\nexit 42\n' >"$bundle/install.sh"
  else
    cp "$installer" "$bundle/install.sh"
  fi
  # MAKE_GENERATION_VALIDATOR stands in for a newer generation's own validator.
  cp "${MAKE_GENERATION_VALIDATOR:-$repo_root/ci/fleet-candidates/generation_validation.py}" "$bundle/generation_validation.py"
  chmod 0755 "$bundle/install.sh" "$bundle/generation_validation.py"
  cat >"$bundle/fleet-canary.py" <<'PY'
import os
import subprocess
import sys
with open(os.environ["FLEET_CANARY_LOG"], "a") as log:
    log.write(sys.argv[1] + "\n")
if hook := os.environ.get("FLEET_CANARY_HOOK"):
    subprocess.run([hook], check=True)
sys.exit(int(os.environ.get("FLEET_CANARY_EXIT", "0")))
PY
  add_test_skills "$bundle" "$skill_revision" "$skill_repository"
  add_test_codex_home "$bundle"
TEST_BUNDLE="$bundle" TEST_PLATFORM="$platform" TEST_PROTOCOL="$protocol" TEST_CORRUPT_INNER="$corrupt_inner" python3 "$repo_root/scripts/fleet_install_test_support.py" linux-release
  local artifact="fleet-candidate-linux-x86_64-gnu2.36.tar.gz"
  COPYFILE_DISABLE=1 tar -C "$(dirname "$bundle")" -czf "$directory/$artifact" "$(basename "$bundle")"
  local digest
  digest="$(file_sha256 "$directory/$artifact")"
  local size
  size="$(python3 "$repo_root/ci/fleet-candidates/generation_validation.py" size -- "$directory/$artifact")"
  TEST_GENERATION="$generation" TEST_PROTOCOL="$protocol" TEST_PLATFORM="$platform" TEST_ARTIFACT="$artifact" TEST_DIGEST="$digest" TEST_SIZE="$size" TEST_DIRECTORY="$directory" python3 "$repo_root/scripts/fleet_install_test_support.py" linux-generation
}

add_darwin_derivative() {
  local generation="$1"
  local source_generation="$2"
  local protocol="$3"
  local directory="$fixture_root/$generation"
  local bundle="$test_root/darwin-$generation/fleet-signed-darwin-aarch64"
  mkdir -p "$bundle/bin" "$bundle/lib"
  for name in flotilla flotillad cleat tender; do
    printf '#!/usr/bin/env bash\n' >"$bundle/bin/$name"
    if [[ "$name" == flotilla ]]; then
      cat >>"$bundle/bin/$name" <<'SH'
if [[ "${1:-}" == --socket && "${3:-}" == --config-dir ]]; then
  [[ "$2" == "$XDG_CONFIG_HOME/flotilla/run/flotilla.sock" ]] || exit 97
  [[ "$4" == "$XDG_CONFIG_HOME/flotilla" ]] || exit 97
  [[ "$5" == --state-dir && "$6" == "$XDG_STATE_HOME/flotilla" ]] || exit 97
  [[ "${7:-}" == daemon && "${8:-}" == stop ]] || exit 97
  shift 6
fi
if [[ "${1:-}" == daemon && "${2:-}" == stop ]]; then
  if [[ -n "${WINDOW_FD_LOG:-}" ]] && { : >&9; } 2>/dev/null; then echo stop >>"$WINDOW_FD_LOG"; fi
  if [[ "${STOP_DISAPPEARS:-0}" == 1 ]]; then rm -f "$LAUNCHCTL_STATE.running"; exit 1; fi
  [[ "${STOP_FAIL:-0}" == 0 ]] || exit 1
  if [[ -f "$LAUNCHCTL_STATE.starting" ]]; then
    rm -f "$LAUNCHCTL_STATE.starting"
    echo "daemon is still starting; retry shutdown" >&2
    exit 1
  fi
  rm -f "$LAUNCHCTL_STATE.running"
fi
SH
    fi
    if [[ "$name" == flotillad ]]; then
      cat >>"$bundle/bin/$name" <<'SH'
if [[ "${1:-}" == --socket && "${3:-}" == validate ]]; then
  [[ "${FLEET_VALIDATE_FAIL_FOR:-}" != "$(basename "$(dirname "$(dirname "$0")")")" ]] || exit 1
  if [[ -n "${WINDOW_STATE_LOG:-}" ]]; then
    {
      [[ ! -e "$XDG_CONFIG_HOME/flotilla/run/install-in-progress" ]] || echo marker
      [[ -f "$LAUNCHCTL_STATE.loaded" ]] || echo unloaded
      cmp -s "$FLEET_INSTALL_ROOT/tcc/bin/flotilla" "$FLEET_INSTALL_ROOT/current/bin/flotilla" || echo stale-tcc
      echo validated
    } >>"$WINDOW_STATE_LOG"
  fi
fi
SH
    fi
    if [[ "$name" == flotilla ]]; then
      add_post_install_fixture "$bundle/bin/$name" "$generation"
      add_sibling_fixture "$bundle/bin" "$generation"
    fi
    [[ "$name" != tender ]] || add_tender_fixture "$bundle/bin/$name" "$generation"
    printf 'printf "%s signed for %s\\n"\n' "$name" "$generation" >>"$bundle/bin/$name"
    chmod 0755 "$bundle/bin/$name"
  done
  [[ "$source_generation" == "$generation_one" ]] || add_drydockd_fixture "$bundle/bin/drydockd" "${MAKE_GENERATION_DRYDOCKD:-1}"
  [[ "$generation" == "$generation_one" ]] || add_fearnought_fixture "$bundle/bin/fearnought" "$generation"
  printf 'ghostty signed\n' >"$bundle/lib/libghostty-vt.dylib"
  chmod 0755 "$bundle/lib/libghostty-vt.dylib"
  cp "$installer" "$bundle/install.sh"
  cp "$repo_root/ci/fleet-candidates/generation_validation.py" "$bundle/generation_validation.py"
  chmod 0755 "$bundle/install.sh" "$bundle/generation_validation.py"
  add_test_skills "$bundle"
  add_test_codex_home "$bundle"
  TEST_BUNDLE="$bundle" TEST_GENERATION="$generation" TEST_SOURCE_GENERATION="$source_generation" TEST_PROTOCOL="$protocol" python3 "$repo_root/scripts/fleet_install_test_support.py" darwin-release
  local artifact="fleet-signed-darwin-aarch64.tar.gz"
  COPYFILE_DISABLE=1 tar -C "$(dirname "$bundle")" -czf "$directory/$artifact" "$(basename "$bundle")"
  local digest size
  digest="$(file_sha256 "$directory/$artifact")"
  size="$(python3 "$repo_root/ci/fleet-candidates/generation_validation.py" size -- "$directory/$artifact")"
  TEST_GENERATION="$generation" TEST_SOURCE_GENERATION="$source_generation" TEST_ARTIFACT="$artifact" \
    TEST_DIGEST="$digest" TEST_SIZE="$size" TEST_DIRECTORY="$directory" python3 "$repo_root/scripts/fleet_install_test_support.py" darwin-generation
}

make_generation "$generation_one" 20
make_generation "$generation_two" 21
make_generation "$generation_handoff_failure" 21 linux-x86_64-gnu2.36 no \
  bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb https://github.com/flotilla-org/mattpocock-skills.git fail
source_generation_two="20260815T215500Z-r2-f222222222222-cbbbbbbbbbbbb"
source_generation_one="20260815T205500Z-r1-f111111111111-caaaaaaaaaaaa"
add_darwin_derivative "$generation_one" "$source_generation_one" 20
add_darwin_derivative "$generation_two" "$source_generation_two" 21

cat >"$fake_bin/curl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
destination=""
url=""
write_out=""
while (($#)); do
  case "$1" in
    --output) destination="$2"; shift 2 ;;
    --header) shift 2 ;;
    --write-out) write_out="$2"; shift 2 ;;
    --fail|--silent|--show-error|--location) shift ;;
    *) url="$1"; shift ;;
  esac
done
[[ -n "$destination" && -n "$url" ]]
generation="$(basename "$(dirname "$url")")"
file="$(basename "$url")"
source="$FIXTURE_ROOT/$generation/$file"
if [[ "${FAIL_MANIFEST_FOR:-}" == "$generation" && "$file" == generation.json ]]; then
  [[ -z "$write_out" ]] || printf '503'
  exit 0
fi
if [[ ! -f "$source" ]]; then
  [[ -z "$write_out" ]] || printf '404'
  exit 0
fi
if [[ "${FAIL_ARTIFACT_FOR:-}" == "$generation" && "$file" == *.tar.gz ]]; then
  printf 'interrupted' >"$destination"
  exit 56
fi
cp "$source" "$destination"
[[ -z "$write_out" ]] || printf '200'
SH
chmod 0755 "$fake_bin/curl"

cat >"$fake_bin/pgrep" <<'SH'
#!/usr/bin/env bash
if [[ -n "${LAUNCHCTL_STATE:-}" ]]; then
  [[ -f "$LAUNCHCTL_STATE.running" ]]
else
  [[ "${DAEMON_RUNNING:-0}" == 1 ]]
fi
SH
chmod 0755 "$fake_bin/pgrep"

cat >"$fake_bin/zsh" <<'SH'
#!/bin/sh
set -eu
[ "$#" -eq 3 ] || exit 98
[ "$1" = -l ] && [ "$2" = -c ] || exit 98
case "$3" in
  'command -v flotilla'|'command -v flotillad'|'command -v cleat') ;;
  *) exit 98 ;;
esac
case ":${PATH:-}:" in
  *":$HOME/.local/bin:"*) exit 97 ;;
esac
PATH="$LOGIN_SHELL_PATH"
export PATH
exec /bin/sh -c "$3"
SH
chmod 0755 "$fake_bin/zsh"

cat >"$fake_bin/systemctl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >>"$SYSTEMCTL_LOG"
if [[ "$*" == '--user is-active --quiet flotillad.service' ]]; then
  [[ "${DAEMON_RUNNING:-0}" == 1 ]]
  exit
fi
# A unit that is present but was never enabled reports `disabled`, as systemd does.
[[ "$*" != '--user enable tender.service' ]] || touch "$HOME/.tender-enabled"
if [[ "$*" == '--user is-enabled tender.service' ]]; then
  if [[ "${TENDER_UNIT_DISABLED:-false}" == true || ! -f "$HOME/.tender-enabled" ]]; then
    printf 'disabled\n'
    exit 1
  fi
  printf 'enabled\n'
  exit
fi
if [[ "$*" == '--user restart drydockd.service' || "$*" == '--user start drydockd.service' ]]; then
  [[ "${DRYDOCKD_START_FAIL:-0}" == 0 ]] || exit 1
fi
if [[ "$*" == '--user is-active --quiet drydockd.service' ]]; then
  [[ "${DRYDOCKD_START_FAIL:-0}" == 0 ]]
  exit
fi
if [[ "$*" == '--user is-enabled flotillad.service' ]]; then
  if [[ "${SYSTEMD_UNIT_DISABLED:-false}" == true ]]; then
    printf 'disabled\n'
    exit 1
  fi
  printf 'enabled\n'
fi
SH
chmod 0755 "$fake_bin/systemctl"

# Process boundary: Darwin memory pressure is supplied by the fixture host.
cat >"$fake_bin/sysctl" <<'SH'
#!/usr/bin/env bash
[[ "$*" == '-n kern.memorystatus_vm_pressure_level' ]] || exit 98
printf '%s\n' "${MEMORY_PRESSURE_LEVEL:-1}"
SH
chmod 0755 "$fake_bin/sysctl"

cat >"$fake_bin/loginctl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >>"$LOGINCTL_LOG"
state="$LOGINCTL_LOG.linger"
case "${1:-}" in
  # A redundant re-enable is denied, as polkit does outside a login session.
  enable-linger) if [[ -e "$state" ]]; then exit 1; else touch "$state"; fi ;;
  show-user) if [[ -e "$state" ]]; then printf 'yes\n'; else printf 'no\n'; fi ;;
esac
SH
chmod 0755 "$fake_bin/loginctl"

cat >"$fake_bin/launchctl" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
current='<none>'
if [[ -L "$FLEET_INSTALL_ROOT/current" ]]; then
  current="$(readlink "$FLEET_INSTALL_ROOT/current")"
fi
printf '%s|%s\n' "$*" "$current" >>"$LAUNCHCTL_LOG"
# Process boundary double: model launchd registration separately from its process.
# Tender and the follower are separate launchd jobs: their registrations are kept apart from flotillad's.
if [[ "$*" == *work.flotilla.fleet-follow* ]]; then
  case "$1" in
    print) [[ -f "$LAUNCHCTL_STATE.follow.loaded" ]] || exit 1 ;;
    bootout) rm -f "$LAUNCHCTL_STATE.follow.loaded" ;;
    bootstrap) touch "$LAUNCHCTL_STATE.follow.loaded" ;;
    kickstart) [[ -f "$LAUNCHCTL_STATE.follow.loaded" ]] || exit 1 ;;
  esac
  exit 0
fi
if [[ "$*" == *work.flotilla.tender* ]]; then
  case "$1" in
    print) [[ -f "$LAUNCHCTL_STATE.tender.loaded" ]] || exit 1 ;;
    bootout) rm -f "$LAUNCHCTL_STATE.tender.loaded" ;;
    bootstrap) touch "$LAUNCHCTL_STATE.tender.loaded" ;;
    kickstart) [[ -f "$LAUNCHCTL_STATE.tender.loaded" ]] || exit 1; printf '%s\n' "$current" >"$LAUNCHCTL_STATE.tender.running" ;;
  esac
  exit 0
fi
case "$1" in
  print) [[ -f "$LAUNCHCTL_STATE.loaded" ]] || exit 1 ;;
  bootout)
    [[ "${BOOTOUT_FAIL:-0}" == 0 ]] || exit 1
    rm -f "$LAUNCHCTL_STATE.loaded"
    [[ "${STOP_FAIL:-0}" == 1 ]] || rm -f "$LAUNCHCTL_STATE.running"
    if [[ "${CLIENT_AFTER_BOOTOUT:-0}" == 1 ]]; then
      # Process boundary double: a client respects the install marker.
      if [[ ! -f "$HOME/.config/flotilla/run/install-in-progress" ]]; then
        printf '%s\n' "$current" >"$LAUNCHCTL_STATE.running"
        touch "$LAUNCHCTL_STATE.starting"
        echo spawned >>"$LAUNCHCTL_STATE.client"
      else
        echo refused >>"$LAUNCHCTL_STATE.client"
      fi
    fi
    # A spawn admitted before the marker may finish after bootout.
    if [[ "${LATE_SPAWN_AFTER_BOOTOUT:-0}" == 1 ]]; then
      printf '%s\n' "$current" >"$LAUNCHCTL_STATE.running"
      touch "$LAUNCHCTL_STATE.starting"
    fi
    if [[ "${ABORT_AFTER_BOOTOUT:-0}" == 1 ]]; then kill -"${ABORT_SIGNAL:-TERM}" "$PPID"; fi
    ;;
  bootstrap)
    [[ "${BOOTSTRAP_FAIL:-0}" == 0 ]] || exit 1
    [[ ! -f "$LAUNCHCTL_STATE.loaded" ]] || exit 1
    touch "$LAUNCHCTL_STATE.loaded"
    printf '%s\n' "$current" >"$LAUNCHCTL_STATE.running"
    ;;
  kickstart)
    [[ -f "$LAUNCHCTL_STATE.loaded" ]] || exit 1
    printf '%s\n' "$current" >"$LAUNCHCTL_STATE.running"
    if [[ "${ABORT_AT_KICKSTART:-0}" == 1 ]]; then kill -KILL "$PPID"; fi
    ;;
esac
if [[ "$1" == print-disabled ]]; then
  printf 'disabled services = {\n    "work.flotilla.flotillad" => %s\n    "work.flotilla.tender" => %s\n}\n' "${LAUNCHD_AGENT_DISABLED:-false}" "${TENDER_AGENT_DISABLED:-false}"
fi
SH
chmod 0755 "$fake_bin/launchctl"

cat >"$fake_bin/codesign" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >>"$CODESIGN_LOG"
path="${!#}"
if [[ " $* " == *' --verify '* ]]; then
  [[ -z "${FAIL_CODESIGN_FOR:-}" || "$path" != *"$FAIL_CODESIGN_FOR"* ]] || exit 1
elif [[ " $* " == *' -d '* ]]; then
  printf 'Authority=Apple Development: Robert Wittams (DYYMCPD885)\n' >&2
  printf 'TeamIdentifier=973L4GV58R\n' >&2
  printf 'CDHash=0123456789abcdef\n' >&2
elif [[ " $* " == *' --entitlements '* ]]; then
  printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict/></plist>'
else
  exit 2
fi
SH
chmod 0755 "$fake_bin/codesign"

# Process boundary double for the flotilla history the installer fetches: with
# no FAKE_GIT_ORDER every commit descends from every other; otherwise the file
# lists full commits oldest first. Other commands run the real git.
real_git="$(command -v git)"
cat >"$fake_bin/git" <<'SH'
#!/usr/bin/env bash
position() { grep -nFx -- "$1" "$FAKE_GIT_ORDER" | cut -d: -f1; }
case "$1" in
  init|remote) exit 0 ;;
  fetch)
    [[ -z "${FAKE_GIT_ORDER:-}" ]] || position "${*: -1}" >/dev/null || { echo "unknown commit" >&2; exit 128; }
    exit 0 ;;
  merge-base)
    [[ -n "${FAKE_GIT_ORDER:-}" ]] || exit 0
    (( $(position "$3") <= $(position "$4") )) ;;
  rev-list)
    [[ -n "${FAKE_GIT_ORDER:-}" ]] || { echo 1; exit 0; }
    range="${*: -1}"
    echo $(( $(position "${range#*..}") - $(position "${range%%..*}") )) ;;
  *) exec "$REAL_GIT" "$@" ;;
esac
SH
sed -i "2i REAL_GIT=$(printf %q "$real_git")" "$fake_bin/git"
chmod 0755 "$fake_bin/git"

# Boundary double: the filesystem refusing `fearnought`'s launcher, as a full disk would.
real_mktemp="$(command -v mktemp)"
cat >"$fake_bin/mktemp" <<'SH'
#!/usr/bin/env bash
if [[ -n "${FAIL_FEARNOUGHT_LAUNCHER:-}" && "$*" == */.fearnought.fleet-install.* ]]; then
  printf 'mktemp: No space left on device\n' >&2
  exit 1
fi
exec "$REAL_MKTEMP" "$@"
SH
sed -i "2i REAL_MKTEMP=$(printf %q "$real_mktemp")" "$fake_bin/mktemp"
chmod 0755 "$fake_bin/mktemp"

run_installer() {
  : "${SYSTEMCTL_LOG:=$test_root/systemctl.log}"
  : "${LOGINCTL_LOG:=$test_root/loginctl.log}"
  HOME="$test_root/home" \
    XDG_CONFIG_HOME="$test_root/home/.config" \
    PATH="$test_root/home/.local/bin:$fake_bin:$PATH" \
    SHELL="$fake_bin/zsh" \
    LOGIN_SHELL_PATH="$test_root/home/.local/bin:$fake_bin:/usr/bin:/bin" \
    FIXTURE_ROOT="$fixture_root" \
    SYSTEMCTL_LOG="$SYSTEMCTL_LOG" \
    LOGINCTL_LOG="$LOGINCTL_LOG" \
    TENDER_LOG="${TENDER_LOG:-$test_root/tender.log}" \
    FLEET_INSTALL_UNAME_S=Linux \
    FLEET_INSTALL_UNAME_M=x86_64 \
    FLEET_INSTALL_API_URL="https://test.invalid/api/v1" \
    FLEET_INSTALL_PACKAGE_URL="https://test.invalid/api/packages" \
    FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS="${FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS:-30}" \
    "$installer" "$@"
}

run_darwin_installer() {
  local home="$1"
  shift
  : "${LAUNCHCTL_LOG:=$test_root/launchctl.log}"
  HOME="$home" \
    XDG_CONFIG_HOME="$home/.config" \
    XDG_STATE_HOME="$home/.local/state" \
    PATH="$home/.local/bin:$fake_bin:$PATH" \
    SHELL="$fake_bin/zsh" \
    LOGIN_SHELL_PATH="$home/.local/bin:$fake_bin:/usr/bin:/bin" \
    FIXTURE_ROOT="$fixture_root" \
    CODESIGN_LOG="$test_root/codesign.log" \
    TENDER_LOG="${TENDER_LOG:-$test_root/tender.log}" \
    LAUNCHCTL_LOG="$LAUNCHCTL_LOG" \
    LAUNCHCTL_STATE="$home/launchctl-state" \
    LAUNCHD_AGENT_DISABLED="${LAUNCHD_AGENT_DISABLED:-false}" \
    FAIL_CODESIGN_FOR="${FAIL_CODESIGN_FOR:-}" \
    FLEET_INSTALL_ROOT="$home/.local/opt/flotilla-fleet" \
    FLEET_INSTALL_TESTING=1 \
    FLEET_INSTALL_TEST_CODESIGN="$fake_bin/codesign" \
    FLEET_INSTALL_UNAME_S=Darwin \
    FLEET_INSTALL_UNAME_M=arm64 \
    FLEET_INSTALL_API_URL="https://test.invalid/api/v1" \
    FLEET_INSTALL_PACKAGE_URL="https://test.invalid/api/packages" \
    FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS="${FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS:-30}" \
    "$installer" "$@"
}

# Each runs the installer in its own Linux home, so the stopped-host and no-rollback cases start
# from a healthy install of generation one.
run_in_home() {
  local home="$1"
  shift
  HOME="$home" XDG_CONFIG_HOME="$home/.config" PATH="$home/.local/bin:$fake_bin:$PATH" SHELL="$fake_bin/zsh" \
    LOGIN_SHELL_PATH="$home/.local/bin:$fake_bin:/usr/bin:/bin" FIXTURE_ROOT="$fixture_root" \
    SYSTEMCTL_LOG="$home.systemctl.log" LOGINCTL_LOG="$home.loginctl.log" \
    FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
    FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
    FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS="${FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS:-30}" \
    "$installer" "$@"
}
fresh_home() {
  local home="$test_root/$1"
  mkdir -p "$home/.config/flotilla"
  cp "$test_root/home/.config/flotilla/fleet-reader-token" "$home/.config/flotilla/fleet-reader-token"
  name_fleet "$home"
  run_in_home "$home" "$generation_one" >"$home.install-one.out" 2>&1 || { cat "$home.install-one.out" >&2; fail "$1: first install failed"; }
  : >"$home.systemctl.log"
  printf '%s\n' "$home"
}
