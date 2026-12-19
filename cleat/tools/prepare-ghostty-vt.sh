#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLCHAIN_FILE="$REPO_ROOT/tools/ghostty-toolchain.toml"
SOURCE_DIR="$REPO_ROOT/.tools/ghostty-src"
INSTALL_DIR="$REPO_ROOT/.tools/ghostty-install"

# --fetch-only stops once every Zig package is in the global cache, without
# building; with ZIG_PACKAGE_ARCHIVE_DIR it collects the archives for a mirror.
fetch_only=false
for argument in "$@"; do
  case "$argument" in
    --fetch-only) fetch_only=true ;;
    *) printf 'Unknown argument: %s (usage: %s [--fetch-only])\n' "$argument" "$0" >&2; exit 2 ;;
  esac
done

command -v tic >/dev/null 2>&1 || { echo "Missing ncurses tic (install ncurses-bin or ncurses)" >&2; exit 1; }

toml_value() {
  local section="$1"
  local key="$2"
  local file="$3"
  awk -v section="$section" -v key="$key" '
    function trim(value) {
      sub(/^[[:space:]]+/, "", value)
      sub(/[[:space:]]+$/, "", value)
      return value
    }

    /^[[:space:]]*\[/ {
      current = $0
      sub(/^[[:space:]]*\[/, "", current)
      sub(/\][[:space:]]*$/, "", current)
      next
    }

    current == section {
      line = $0
      sub(/#.*/, "", line)
      if (line ~ "^[[:space:]]*" key "[[:space:]]*=") {
        sub("^[[:space:]]*" key "[[:space:]]*=[[:space:]]*", "", line)
        gsub(/^"/, "", line)
        gsub(/"$/, "", line)
        print trim(line)
        exit 0
      }
    }
  ' "$file"
}

required_zig_version="$(toml_value zig version "$TOOLCHAIN_FILE")"
zig="$(command -v zig || true)"
if [[ -z "$zig" ]] || [[ "$("$zig" version)" != "$required_zig_version" ]]; then
  case "$(uname -s)" in
    Darwin) zig_os=macos ;;
    Linux) zig_os=linux ;;
    *) echo "Unsupported Zig host OS" >&2; exit 1 ;;
  esac
  case "$(uname -m)" in
    arm64|aarch64) zig_arch=aarch64 ;;
    x86_64|amd64) zig_arch=x86_64 ;;
    *) echo "Unsupported Zig host architecture" >&2; exit 1 ;;
  esac
  zig_dir="$REPO_ROOT/.tools/zig-$zig_arch-$zig_os-$required_zig_version"
  zig="$zig_dir/zig"
  if [[ ! -x "$zig" ]]; then
    archive="$zig_dir.tar.xz"
    checksum="$(toml_value zig_sha256 "$zig_arch-$zig_os" "$TOOLCHAIN_FILE")"
    [[ -n "$checksum" ]] || { echo "Missing Zig checksum" >&2; exit 1; }
    mkdir -p "$REPO_ROOT/.tools"
    curl --fail --location --retry 3 "https://ziglang.org/download/$required_zig_version/zig-$zig_arch-$zig_os-$required_zig_version.tar.xz" -o "$archive"
    if command -v sha256sum >/dev/null 2>&1; then
      actual_checksum="$(sha256sum "$archive" | awk '{print $1}')"
    else
      actual_checksum="$(shasum -a 256 "$archive" | awk '{print $1}')"
    fi
    [[ "$actual_checksum" == "$checksum" ]] || { echo "Zig checksum mismatch" >&2; exit 1; }
    tar -xJf "$archive" -C "$REPO_ROOT/.tools"
  fi
fi
zig_version="$("$zig" version)"
if [[ "$zig_version" != "$required_zig_version" ]]; then
  printf 'Expected Zig %s, found %s\n' "$required_zig_version" "$zig_version" >&2
  exit 1
fi

ghostty_repo="$(toml_value ghostty repo "$TOOLCHAIN_FILE")"
ghostty_ref="$(toml_value ghostty ref "$TOOLCHAIN_FILE")"
build_step="$(toml_value ghostty build_step "$TOOLCHAIN_FILE")"
# Without -Dtarget, Zig targets the build host: on Linux the running kernel's version becomes
# the target's OS version, so the same source builds a different library on each builder's
# kernel. CLEAT_GHOSTTY_ZIG_TARGET names the target instead; release builds set it.
if [[ -n "${CLEAT_GHOSTTY_ZIG_TARGET:-}" ]]; then
  build_step+=" -Dtarget=$CLEAT_GHOSTTY_ZIG_TARGET"
fi

mkdir -p "$REPO_ROOT/.tools"

if [[ ! -d "$SOURCE_DIR/.git" ]]; then
  git init "$SOURCE_DIR"
  git -C "$SOURCE_DIR" remote add origin "$ghostty_repo"
else
  git -C "$SOURCE_DIR" remote set-url origin "$ghostty_repo"
fi
git -C "$SOURCE_DIR" fetch --depth=1 origin "$ghostty_ref"
git -C "$SOURCE_DIR" checkout --detach --force "$ghostty_ref"
git -C "$SOURCE_DIR" reset --hard "$ghostty_ref"

# Print the .hash declared in the dependency block that holds line $2 of $1.
zon_dependency_hash() {
  local file="$1"
  local line="$2"
  awk -v target="$line" '
    NR <= target && /\.\{/ { start = NR }
    { lines[NR] = $0 }
    NR >= target && /\}/ { end = NR; exit }
    END {
      for (i = start; i <= end; i++) {
        if (match(lines[i], /\.hash[[:space:]]*=[[:space:]]*"[^"]*"/)) {
          value = substr(lines[i], RSTART, RLENGTH)
          sub(/^[^"]*"/, "", value)
          sub(/"$/, "", value)
          print value
          exit 0
        }
      }
    }
  ' "$file"
}

# A mirror of package archives, keyed by the hash build.zig.zon declares:
# $ZIG_PACKAGE_MIRROR/<hash>/<archive name from the .url>. It is tried before
# the upstream URL. A package the mirror does not hold (HTTP 404) falls back to
# upstream with a warning; any other mirror failure stops the build, so an
# unreachable mirror is never silently bypassed. Unset ZIG_PACKAGE_MIRROR to
# fetch from upstream only. ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE names a curl
# header file (for example "Authorization: token ...") sent only to the mirror.
# Whatever the source, `zig fetch` below re-hashes the archive and it must
# match the declared hash.
download_zig_package() {
  local declared_hash="$1" url="$2" archive="$3" mirror_url status
  local -a auth=()
  if [[ -n "${ZIG_PACKAGE_MIRROR:-}" ]]; then
    mirror_url="${ZIG_PACKAGE_MIRROR%/}/$declared_hash/$(basename "$archive")"
    if [[ -n "${ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE:-}" ]]; then
      [[ -r "$ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE" ]] \
        || { echo "ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE is not readable: $ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE" >&2; exit 1; }
      auth=(--header "@$ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE")
    fi
    status="$(curl --location --retry 3 --retry-connrefused --connect-timeout 20 --max-time 600 \
      --silent --show-error ${auth[@]+"${auth[@]}"} --output "$archive" --write-out '%{http_code}' "$mirror_url")" || status="curl exit $?"
    case "$status" in
      200)
        echo "Prefetching Zig package $declared_hash from the mirror ($mirror_url)" >&2
        return 0
        ;;
      404)
        rm -f "$archive"
        printf 'warning: the Zig package mirror has no %s; fetching it from upstream %s\n' "$declared_hash" "$url" >&2
        ;;
      *)
        rm -f "$archive"
        printf 'The Zig package mirror failed for %s (%s): %s\n' "$declared_hash" "$status" "$mirror_url" >&2
        echo "Fix the mirror, or unset ZIG_PACKAGE_MIRROR to fetch every package from upstream." >&2
        exit 1
        ;;
    esac
  fi
  echo "Prefetching Zig package $declared_hash from $url" >&2
  curl --fail --location --retry 3 --silent --show-error "$url" -o "$archive"
}

# Zig's HTTP client cannot fetch some package archives: GitHub's /archive/
# redirect carries ~10 KB of headers (mostly content-security-policy), which
# overflows its header buffer (HttpHeadersOversize). Download every package
# with curl instead and add it with `zig fetch <file>`, which stores it in the
# global package cache ($ZIG_GLOBAL_CACHE_DIR/p) where `zig build` finds it.
#
# The build script requests lazy dependencies (including those of lazy path
# packages) while it configures, which `zig build --fetch` does not run. So the
# needed set is discovered by repeating `zig build <options> -l`, which runs the
# configure phase without building. Pointing Zig at an unreachable proxy makes
# every missing package fail immediately with the build.zig.zon location of its
# .url, without Zig making any HTTP request.
prefetch_zig_packages() {
  local download_dir output status file line url declared_hash fetched_hash archive
  local attempted=" "
  download_dir="$(mktemp -d)"
  for _ in $(seq 1 20); do
    status=0
    # shellcheck disable=SC2086
    output="$(cd "$SOURCE_DIR" && https_proxy=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 \
      http_proxy=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 no_proxy='' NO_PROXY='' \
      "$zig" build $build_step -l 2>&1)" || status=$?
    if [[ "$status" -eq 0 ]]; then
      rm -rf "$download_dir"
      return 0
    fi

    local missing round=" "
    missing="$(printf '%s\n' "$output" | sed -n 's/^\(.*\.zon\):\([0-9][0-9]*\):[0-9][0-9]*: error: .*/\1:\2/p' | sort -u)"
    if [[ -z "$missing" ]]; then
      printf '%s\n' "$output" >&2
      echo "zig build -l failed without a dependency location" >&2
      exit 1
    fi

    while IFS= read -r location; do
      file="${location%:*}"
      line="${location##*:}"
      [[ "$file" == /* ]] || file="$SOURCE_DIR/$file"
      url="$(sed -n "${line}s/.*\.url[[:space:]]*=[[:space:]]*\"\([^\"]*\)\".*/\1/p" "$file")"
      declared_hash="$(zon_dependency_hash "$file" "$line")"
      if [[ -z "$url" ]] || [[ -z "$declared_hash" ]]; then
        printf '%s\n' "$output" >&2
        echo "Could not read the dependency .url and .hash at $file:$line" >&2
        exit 1
      fi
      case "$url" in
        http://*|https://*) ;;
        *) echo "Cannot prefetch non-HTTP Zig package $url ($file:$line)" >&2; exit 1 ;;
      esac
      [[ "$round" == *" $url "* ]] && continue
      round+="$url "
      if [[ "$attempted" == *" $url "* ]]; then
        printf '%s\n' "$output" >&2
        echo "Zig still cannot resolve $url after prefetching it" >&2
        exit 1
      fi
      attempted+="$url "

      archive="$download_dir/$(basename "${url%%\?*}")"
      download_zig_package "$declared_hash" "$url" "$archive"
      fetched_hash="$(cd "$SOURCE_DIR" && "$zig" fetch "$archive")"
      if [[ "$fetched_hash" != "$declared_hash" ]]; then
        printf 'Zig package hash mismatch for %s: declared %s, fetched %s\n' "$url" "$declared_hash" "$fetched_hash" >&2
        exit 1
      fi
      if [[ -n "${ZIG_PACKAGE_ARCHIVE_DIR:-}" ]]; then
        mkdir -p "$ZIG_PACKAGE_ARCHIVE_DIR/$declared_hash"
        mv "$archive" "$ZIG_PACKAGE_ARCHIVE_DIR/$declared_hash/$(basename "$archive")"
      else
        rm -f "$archive"
      fi
    done <<< "$missing"
  done
  echo "Zig package prefetch did not converge" >&2
  exit 1
}

prefetch_zig_packages
if [[ "$fetch_only" == true ]]; then
  exit 0
fi

rm -rf "$INSTALL_DIR"
mkdir -p "$INSTALL_DIR"

# shellcheck disable=SC2086
(cd "$SOURCE_DIR" && "$zig" build $build_step --prefix "$INSTALL_DIR")

# Compile the database directly from the same pinned source as libghostty-vt.
# The emitter lives beside its relative import and emits the pinned definition.
cp "$REPO_ROOT/tools/emit-ghostty-terminfo.zig" "$SOURCE_DIR/src/emit-cleat-terminfo.zig"
mkdir -p "$INSTALL_DIR/share/terminfo"
(cd "$SOURCE_DIR" && "$zig" run src/emit-cleat-terminfo.zig) > "$INSTALL_DIR/share/ghostty.terminfo"
tic -x -o "$INSTALL_DIR/share/terminfo" "$INSTALL_DIR/share/ghostty.terminfo"
# Some ncurses builds use hex directories. Preserve their native lookup path
# while also installing the canonical path consumed by crew packaging.
if [[ ! -f "$INSTALL_DIR/share/terminfo/x/xterm-ghostty" ]]; then
  mkdir -p "$INSTALL_DIR/share/terminfo/x"
  cp "$INSTALL_DIR/share/terminfo/78/xterm-ghostty" "$INSTALL_DIR/share/terminfo/x/xterm-ghostty"
fi
# Record the verified executable for the acceptance check, outside the install.
printf '%s\n' "$zig" > "$SOURCE_DIR/.cleat-zig-path"
rm "$INSTALL_DIR/share/ghostty.terminfo"
cp "$SOURCE_DIR/LICENSE" "$INSTALL_DIR/share/terminfo/LICENSE"

# Produce a co-located .dSYM for the dylib on macOS so the libghostty-vt frames
# symbolicate when profiling/debugging the embedding app. Zig leaves DWARF in the
# .zig-cache object files referenced by the dylib's debug map, so dsymutil must
# run from SOURCE_DIR (where .zig-cache lives) right after the build, before the
# cache is GC'd.
if [ "$(uname -s)" = "Darwin" ] && command -v dsymutil >/dev/null 2>&1; then
  for dylib in "$INSTALL_DIR"/lib/libghostty-vt*.dylib; do
    [ -f "$dylib" ] || continue
    (cd "$SOURCE_DIR" && dsymutil "$dylib") || echo "warning: dsymutil failed for $dylib" >&2
  done
fi

test -f "$INSTALL_DIR/include/ghostty/vt.h"

case "$(uname -s)" in
  Darwin) shared_lib="$INSTALL_DIR/lib/libghostty-vt.dylib" ;;
  *)      shared_lib="$INSTALL_DIR/lib/libghostty-vt.so" ;;
esac
static_lib="$INSTALL_DIR/lib/libghostty-vt.a"
if [ ! -f "$static_lib" ] && [ ! -f "$shared_lib" ]; then
  echo "missing Ghostty VT library: expected $static_lib or $shared_lib" >&2
  exit 1
fi
