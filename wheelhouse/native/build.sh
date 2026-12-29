#!/bin/bash
# Build the app, or part of it, with Buck2, into build/:
#
#   native/build.sh wheelhouse [release]   build/wheelhouse, and the native Git watcher beside it
#   native/build.sh watcher [release]      build/wheelhouse-git-watcher alone
#   native/build.sh cleat [release]        build/cleat, for tools that run a daemon of their own
#   native/build.sh meta                   the generated sources under native/src, rewritten
#
# WHEELHOUSE_PRISM_BUILD=1 builds the app with the optional Prism client (macOS). With it,
# WHEELHOUSE_PRISM_PAGES=1 adds the world pages and WHEELHOUSE_PRISM_CONTROLS=1 the control panel.
# WHEELHOUSE_CFLAGS adds C compiler flags, such as -DSOME_SWITCH=1. On macOS the app is signed
# ad hoc with the entitlements a debugger needs; WHEELHOUSE_CODESIGN_IDENTITY and
# WHEELHOUSE_CODESIGN_ENTITLEMENTS change either.
set -eu
cd "$(dirname "$0")/.."
build="$PWD/build"
source="$PWD/native/src"
tree="$(cd .. && pwd)"
config=()
suffix=''
wheelhouse='' watcher='' cleat='' meta=''
for arg in "$@"; do
  case "$arg" in
    wheelhouse) wheelhouse=1 watcher=1 ;;
    watcher) watcher=1 ;;
    cleat) cleat=1 ;;
    meta) meta=1 ;;
    release) suffix=-release; config+=(-c flotilla.release=true) ;;
    *) echo "native/build.sh: unknown argument $arg; it takes wheelhouse, watcher, cleat, meta and release" >&2; exit 2 ;;
  esac
done
if [ -z "$watcher$cleat$meta" ]; then
  echo 'native/build.sh: name what to build: wheelhouse, watcher, cleat or meta' >&2
  exit 2
fi
if [ -n "${WHEELHOUSE_CFLAGS:-}" ]; then config+=(-c "wheelhouse.cflags=$WHEELHOUSE_CFLAGS"); fi
commit="$(git rev-parse HEAD 2>/dev/null || true)"
if [ -n "$commit" ]; then config+=(-c "flotilla.tree_commit=$commit"); fi

"$tree/buck2/fetch-tools.sh"
mkdir -p "$build"
cd "$tree"
buck_build() { .tools/bin/buck2 build --materializations all ${config[@]+"${config[@]}"} "$1" --out "$2"; }
if [ -n "$meta" ]; then buck_build //wheelhouse:generated "$source"; fi
if [ -n "$watcher" ]; then buck_build //wheelhouse:wheelhouse-git-watcher-bin-wheelhouse-git-watcher "$build/wheelhouse-git-watcher"; fi
if [ -n "$cleat" ]; then buck_build //cleat:cleat-bin-cleat "$build/cleat"; fi
if [ -n "$wheelhouse" ]; then
  app=wheelhouse
  if [ "${WHEELHOUSE_PRISM_BUILD:-0}" = 1 ]; then
    app=wheelhouse-prism
    if [ "${WHEELHOUSE_PRISM_PAGES:-0}" = 1 ]; then app="$app-pages"; fi
    if [ "${WHEELHOUSE_PRISM_CONTROLS:-0}" = 1 ]; then app="$app-controls"; fi
  fi
  buck_build "//wheelhouse:$app$suffix" "$build/wheelhouse"
  if [ "$(uname -s)" = Darwin ]; then
    codesign --force --sign "${WHEELHOUSE_CODESIGN_IDENTITY:--}" \
      --entitlements "${WHEELHOUSE_CODESIGN_ENTITLEMENTS:-$source/mac/uishell_debug.entitlements}" "$build/wheelhouse"
  fi
fi
