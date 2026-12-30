#!/usr/bin/env bash
# A program that links Cleat's client library alone attaches to a private
# daemon, shows a session's screen and types into it.
#
#   tools/test-client.sh CLEAT HARNESS [RUNNER...]
#
# HARNESS is crates/cleat-client/harness/attach.c, built. RUNNER starts it
# somewhere else that reaches this machine's Unix sockets, as
# tools/test-client-ios.sh does in the iOS simulator.
set -euo pipefail
cleat=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
harness=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
shift 2
unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON CLEAT_RUNTIME_DIR
# Short: a socket's path has little room.
root=$(mktemp -d /tmp/cleat-client-XXXXXX)
cleanup() {
  "$cleat" --runtime-root "$root" kill client >/dev/null 2>&1 || true
  if [ -f "$root/default/daemon.pid" ]; then kill "$(cat "$root/default/daemon.pid")" 2>/dev/null || true; fi
  rm -rf "$root"
}
trap cleanup EXIT
"$cleat" --runtime-root "$root" launch client --size 80x24 --cmd sh >/dev/null
# The shell works out the answer, so that the echo of what was typed is not it.
"$@" "$harness" "$root/default/socket" client 'echo typed-$((40+2))' typed-42
# Read whole before matching: `grep -q` leaves at its first match, and cleat fails on the closed pipe.
screen=$("$cleat" --runtime-root "$root" capture client)
[[ $screen == *typed-42* ]] || { printf 'the session does not show typed-42:\n%s\n' "$screen" >&2; exit 1; }
echo "PASS: the client attached, showed the screen and typed"
