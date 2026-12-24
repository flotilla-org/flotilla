#!/usr/bin/env bash
# Packages Wheelhouse.app signed ad hoc, and opens it as a Mac with no checkout
# does: from its zip, in another directory, with launchd's bare environment.
#   ci/check-mac-app.sh APP TENDER      (Buck's Wheelhouse.app and `tender`)
set -euo pipefail
app="$1" daemon="$2"
here="$(cd "$(dirname "$0")/.." && pwd)"
# Short, as sockets go under it.
work="$(mktemp -d /tmp/wh.XXXXXX)"
opened=""
# The app and what it started, which share its process group. Told to end, it
# saves its Dashboard first, making folders that are gone, so $work goes only
# once they have all exited.
finish() {
  if [ -n "$opened" ]; then
    kill "$opened" 2>/dev/null || true
    for _ in $(seq 600); do
      kill -0 -- "-$opened" 2>/dev/null || break
      sleep 0.1
    done
    if kill -0 -- "-$opened" 2>/dev/null; then
      echo "FAIL: still running 60 s after the app was told to end, so $work is left:" >&2
      ps -axo pid,ppid,pgid,command | awk -v group="$opened" '$3 == group' >&2
      exit 1
    fi
  fi
  rm -rf "$work"
}
trap finish EXIT
fail() { echo "FAIL: $1" >&2; [ ! -f "$work/said" ] || cat "$work/said" >&2; exit 1; }
user="$(id -un)"
bare_env=(env -i HOME="$work/home" USER="$user" LOGNAME="$user" SHELL=/bin/zsh TMPDIR="$work/tmp" PATH=/usr/bin:/bin:/usr/sbin:/sbin)
bare() { "${bare_env[@]}" "$@"; }
mkdir -p "$work/home" "$work/tmp" "$work/tender" "$work/apps"

"$here/../rigging/apps/macos/Tender/build.sh" --adhoc --daemon "$daemon" --out "$work/tender"
"$here/native/package-mac.sh" --adhoc --app "$app" --tender "$work/tender/Tender.app" --out "$work/real"

# What it carries is whole, and runs from there.
ditto -x -k "$work/real/Wheelhouse.app/Contents/Resources/Tender.app.zip" "$work/apps"
codesign --verify --deep --strict "$work/apps/Tender.app" || fail "the Tender.app it carries doesn't verify"
programs="$work/real/Wheelhouse.app/Contents/MacOS"
cd "$work"
bare "$programs/flotilla" --version || fail "flotilla doesn't run"
bare "$programs/cleat" --version || fail "cleat doesn't run"
bare "$programs/flotilla" tui --version || fail "flotilla doesn't find flotilla-tui"
for sibling in table mcp; do
  bare "$programs/flotilla" "$sibling" --help >/dev/null || fail "flotilla doesn't find flotilla-$sibling"
done

# Opened with a Tender.app whose tenderctl only says it was asked: the real one
# would register an agent for whoever runs this.
stand_in="$work/stand-in/Tender.app"
mkdir -p "$stand_in/Contents/MacOS"
cp "$work/tender/Tender.app/Contents/Info.plist" "$stand_in/Contents/"
mkfifo "$work/asked"
cat > "$stand_in/Contents/MacOS/tenderctl" <<END
#!/bin/sh
echo "Tender agent: enabled"
echo "\$*" > "$work/asked"
END
chmod +x "$stand_in/Contents/MacOS/tenderctl"
"$here/native/package-mac.sh" --adhoc --app "$app" --tender "$stand_in" --out "$work/stood-in" >/dev/null
ditto -x -k "$work/stood-in/Wheelhouse.zip" "$work/apps"
cd /
# Not through `bare`: $! would be the shell running the function, not the app.
# `set -m` gives it a process group of its own.
set -m
"${bare_env[@]}" "$work/apps/Wheelhouse.app/Contents/MacOS/wheelhouse" >"$work/said" 2>&1 &
opened=$!
set +m
# Opening the FIFO waits for tenderctl; it is held open, so `read` has the limit.
exec 3<>"$work/asked"
read -r -t 90 asked <&3 || fail "the app never set Tender up"
[ "$asked" = register ] || fail "tenderctl was asked for '$asked'"
[ -x "$work/home/Applications/Tender.app/Contents/MacOS/tenderctl" ] || fail "Tender.app isn't in ~/Applications"
kill -0 "$opened" 2>/dev/null || fail "the app ended"
! grep -q "is missing" "$work/said" || fail "the app didn't find all its parts"
echo "Wheelhouse.app opens with everything it needs"
