#!/usr/bin/env bash
# Records the demo's sessions with a daemon of its own, for when the message
# format changes. Give the names of some to record only those.
#
#   cleat/web/recordings/record.sh [shell vim agent styles wide image large busy]
#
# `vim` needs Vim. `agent` shows Claude Code, without asking a model anything:
# look at what it says of your account before committing it.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/../../.."

unset CLEAT_SESSION CLEAT_DAEMON CLEAT_OUTPUT_DAEMON
CLEAT="${CLEAT:-$(buck2 build //cleat:cleat-bin-cleat --show-full-simple-output)}"
RECORD="${RECORD:-$(buck2 build //cleat:cleat-client-example-record_view --show-full-simple-output)}"
CLEAT_RUNTIME_DIR="$(mktemp -d /tmp/cleat-record.XXXX)"
export CLEAT_RUNTIME_DIR
work="$(mktemp -d /tmp/work.XXXX)"
finish() {
  # The daemon goes with its last session.
  "$CLEAT" list 2>/dev/null | awk '{ print $1 }' | while read -r id; do "$CLEAT" kill "$id" >/dev/null 2>&1 || true; done
  rm -rf "$CLEAT_RUNTIME_DIR" "$work"
}
trap finish EXIT

# record <name> <size> <pace> <program>...: the script on stdin works it meanwhile.
record() {
  local name="$1" size="$2" pace="$3"
  shift 3
  "$CLEAT" launch "$name" --size "$size" --cwd "$work" --env TERM=xterm-256color --env COLORTERM=truecolor -- "$@" >/dev/null
  "$RECORD" "$CLEAT" "$name" "$work/$name" "$pace" &
  local recorder=$!
  local driven
  driven="$(cat)"
  eval "$driven"
  # What a program says as it is killed is not worth showing.
  [[ -z "$driven" ]] || kill "$recorder"
  wait "$recorder" || [[ -n "$driven" ]]
  "$CLEAT" kill "$name" >/dev/null 2>&1 || true
  gzip -9nc "$work/$name" > "$here/$name.bin.gz"
  ls -l "$here/$name.bin.gz"
}
type_in() { "$CLEAT" send --no-enter "$1" -- "$2" >/dev/null; sleep "${3:-0.15}"; }
press() { "$CLEAT" send-keys "$@" >/dev/null; sleep 0.3; }

wanted=("$@")
[[ $# -gt 0 ]] || wanted=(shell vim agent styles wide image large busy)
for name in "${wanted[@]}"; do
  case "$name" in
    shell)
      git clone -q --depth 30 "file://$PWD" "$work/tree" --no-checkout
      git -C "$work/tree" checkout -q HEAD -- binnacle
      record shell 100x30 60 bash --rcfile "$here/subjects/bashrc" <<'DRIVE'
sleep 0.5
for command in 'cd tree/binnacle' 'ls --color -l' 'git log --oneline --color | head -8' 'grep --color=always -rn "pub fn" crates | head -6'; do
  for ((i = 0; i < ${#command}; i += 4)); do type_in shell "${command:i:4}" 0.05; done
  press shell Enter
done
sleep 1
DRIVE
      ;;
    vim)
      cp cleat/crates/cleat-view/src/camera.rs "$work/camera.rs"
      record vim 100x30 60 "${VIM_BIN:-vim}" -u "$here/subjects/vimrc" camera.rs <<'DRIVE'
sleep 0.7
for keys in /impl Enter 5j 3j V 3j Escape 12j /fn Enter n n; do
  case "$keys" in Enter | Escape) press vim "$keys" ;; *) type_in vim "$keys" 0.3 ;; esac
done
type_in vim $'Oshown'
sleep 1
DRIVE
      ;;
    agent)
      mkdir "$work/task"
      cp "$here/subjects/task.py" "$work/task/count.py"
      record agent 100x30 60 bash -c "cd task && exec claude --settings '{\"disableAllHooks\":true}' --strict-mcp-config" <<'DRIVE'
"$CLEAT" wait agent --text 'Trust this folder' --timeout 20 >/dev/null
sleep 1
press agent Down
sleep 0.5
press agent Enter
sleep 3
for command in 'cat count.py' 'python3 count.py "a b a"'; do
  type_in agent '!' 0.5
  type_in agent "$command" 0.5
  press agent Enter
  sleep 1.5
done
type_in agent 'Fix the bug in count.py, then ' 0.5
type_in agent 'run it again.' 1.5
DRIVE
      ;;
    large) record large 200x60 60 python3 "$here/subjects/large.py" < /dev/null ;;
    busy) record busy 100x30 0 python3 "$here/subjects/busy.py" < /dev/null ;;
    *) record "$name" 100x30 60 python3 "$here/subjects/$name.py" < /dev/null ;;
  esac
done
