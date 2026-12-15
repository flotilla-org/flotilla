#!/usr/bin/env bash
# Manual smoke test for the macOS native (IOSurface/Metal) capture viewer (#85).
#
# Exercises the full native chain: SCK live capture -> IOSurface staged into
# the acquisition pool -> XPC attach over portholed's named mach service ->
# the viewer waits for readiness and retains each frame through GPU completion.
#
# Requires:
# - portholed running from Porthole.app under launchd, so it owns the
#   `work.flotilla.porthole.attach` MachServices name (a plain `cargo run`
#   binary cannot register it). Install with `porthole install`.
# - Accessibility and Screen Recording granted (`porthole onboard`).
# - An agent token the daemon will honour for the protected capture route,
#   in PORTHOLE_AGENT_TOKEN (see `porthole agents`), with the surface
#   Observe+Record grant approved.
# - porthole, jq, cargo, cmake, and SDL build dependencies.
#
# Watch for: live frames updating as you interact with the window; no tearing
# while dragging/resizing it; terminal capture closure should end the viewer
# after its submitted GPU work drains. This script closes its own session.

set -euo pipefail

FRAMES="${FRAMES:-600}"
SURFACE_ID="${SURFACE_ID:-}"
SKIP_BUILD=0

usage() {
    cat <<EOF
Usage: $0 [--surface-id ID] [--frames N] [--skip-build]

  --surface-id ID  Use an existing porthole surface id instead of attaching
                   the current frontmost window.
  --frames N       Exit the viewer after N presented frames (default: $FRAMES).
  --skip-build     Reuse an existing <cargo target dir>/capture-viewer-sdl build.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --surface-id)
            [[ $# -ge 2 ]] || { echo "--surface-id requires a value" >&2; usage; exit 1; }
            SURFACE_ID="$2"; shift 2 ;;
        --frames)
            [[ $# -ge 2 ]] || { echo "--frames requires a value" >&2; usage; exit 1; }
            FRAMES="$2"; shift 2 ;;
        --skip-build)
            SKIP_BUILD=1; shift ;;
        -h|--help)
            usage; exit 0 ;;
        *)
            echo "unknown arg: $1" >&2; usage; exit 1 ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

for cmd in porthole jq cmake; do
    if ! command -v "$cmd" >/dev/null; then
        echo "$cmd required" >&2
        exit 1
    fi
done

# Standalone: <repo>/target; in the monorepo: the workspace root's target (or CARGO_TARGET_DIR).
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | jq -er .target_directory)"

if ! porthole info | grep -q "system permission screen_recording: granted"; then
    echo "Screen Recording is not granted. Run: porthole onboard" >&2
    exit 1
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
    cargo build -p porthole -p portholed --locked
    python3 scripts/build-jackstay-viewer.py
fi

if [[ -z "$SURFACE_ID" ]]; then
    SURFACE_ID="$(porthole attach --frontmost --json | jq -r .surface_id)"
fi

echo "surface_id=$SURFACE_ID"
descriptor="$(porthole capture-session surface "$SURFACE_ID" --native --json)"
session_id="$(printf '%s\n' "$descriptor" | jq -er '.session_id')"
cleanup() {
    local status=$?
    trap - EXIT
    if ! porthole capture-session close "$session_id"; then
        echo "could not close smoke capture session $session_id" >&2
        [[ "$status" -ne 0 ]] || status=1
    fi
    exit "$status"
}
trap cleanup EXIT

mach_service="$(printf '%s\n' "$descriptor" | jq -r '.native.endpoint // empty')"
attach_token="$(printf '%s\n' "$descriptor" | jq -r '.native.attach_token // empty')"

if [[ -z "$mach_service" || -z "$attach_token" ]]; then
    echo "failed to parse native capture-session descriptor (is this a native session?)" >&2
    exit 1
fi

"$TARGET_DIR/capture-viewer-sdl/capture-viewer-sdl" \
    --native \
    --mach-service "$mach_service" \
    --token "$attach_token" \
    --frames "$FRAMES"
