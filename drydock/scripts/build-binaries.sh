#!/usr/bin/env bash
# Build drydock's programs with Buck2 into drydock/target/<debug|release>:
#
#   scripts/build-binaries.sh [--release] [NAME...]
#
# NAME is a program below; without one, the four that make an installation. A release is
# optimised, and DRYDOCK_TOOLS_IMAGE stamps the tools image it uses (ci/tools-image/README.md).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
profile=debug config=()
if [ "${1:-}" = --release ]; then profile=release; config+=(-c flotilla.release=true); shift; fi
if [ -n "${DRYDOCK_TOOLS_IMAGE:-}" ]; then config+=(-c "drydock.tools_image=$DRYDOCK_TOOLS_IMAGE"); fi
[ $# -gt 0 ] || set -- drydock drydockd drydock-host drydock-agent
buck2/fetch-tools.sh
out=drydock/target/$profile
mkdir -p "$out"
for name; do
  exe=; case "$(uname -s)" in MINGW* | MSYS*) exe=.exe ;; esac
  case "$name" in
    drydock | drydockd) target=drydock-bin-$name ;;
    drydock-host | drydock-agent) target=$name-bin-$name ;;
    drydock-init | drydock-builder) target=drydock-init-bin-$name ;;
    tools_probe | tunnel_check | link_throughput | program_speed) target=drydock-agent-example-$name ;;
    *) echo "build-binaries.sh: unknown program $name" >&2; exit 2 ;;
  esac
  # The guest's programs as they ship: static, so that any image runs them, and the agent packed, as
  # hosts send it. Its symbols are //drydock:drydock-agent-static-symbols.
  if [ "$profile" = release ] && [ "$(uname -s)" = Linux ]; then
    case "$name" in drydock-agent) target=$name-packed ;; drydock-init | drydock-builder) target=$name-static ;; esac
  fi
  .tools/bin/buck2 build --materializations all ${config[@]+"${config[@]}"} "//drydock:$target" --out "$out/$name$exe"
done
