#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/cleat-toolchain.sh"
source "$(dirname "${BASH_SOURCE[0]}")/zig-package-mirror.sh"
source "$(dirname "${BASH_SOURCE[0]}")/reproducible-paths.sh"

fetch_exact() {
  local repository="$1"
  local commit="$2"
  local destination="$3"

  mkdir -p "$destination"
  if [[ ! -d "$destination/.git" ]]; then
    git -C "$destination" init
    git -C "$destination" remote add origin "$repository"
  else
    git -C "$destination" remote set-url origin "$repository"
  fi
  git -C "$destination" fetch --depth=1 origin "$commit"
  test "$(git -C "$destination" rev-parse FETCH_HEAD)" = "$commit"
  git -C "$destination" checkout --detach --force FETCH_HEAD
  git -C "$destination" clean -ffdx -e target/ -e .tools/ -e buck-out/
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

read_protocol_version() {
  local binary="$1"
  local version
  version="$("$binary" --version)"
  # The hosts interface's current version is the one the manifest records as the peer protocol.
  if [[ "$version" =~ hosts=[0-9]+-([0-9]+) ]]; then
    printf '%s' "${BASH_REMATCH[1]}"
    return
  fi
  printf '%s --version did not report a hosts interface version range: %s\n' "$binary" "$version" >&2
  return 1
}

require_node_toolchain() {
  local minimum='24.18.0' version
  command -v node >/dev/null 2>&1 || { echo "drydock's TypeScript host needs node >= $minimum on the builder; node is not on PATH" >&2; return 1; }
  command -v corepack >/dev/null 2>&1 || { echo "drydock's TypeScript host needs corepack on the builder; corepack is not on PATH" >&2; return 1; }
  version="$(node --version)"
  version="${version#v}"
  if [[ "$(printf '%s\n%s\n' "$minimum" "$version" | sort -V | head -n1)" != "$minimum" ]]; then
    printf "drydock's TypeScript host needs node >= %s on the builder; found %s\n" "$minimum" "$version" >&2
    return 1
  fi
}

# Builds the TypeScript host from a drydock checkout into $2 (a directory holding
# dist/, package.json and its production node_modules). The hoisted linker leaves
# a plain tree with no symlinks, which the manifest and Darwin copy both need.
build_typescript_host() {
  local drydock_root="$1" destination="$2"
  # A subshell keeps the cleanup trap from outliving this function.
  (
    scratch="$(mktemp -d)"
    trap 'rm -rf "$scratch"' EXIT
    export COREPACK_HOME="$scratch/corepack"
    cd "$drydock_root/hosts/typescript"
    corepack pnpm install --frozen-lockfile
    rm -f flotilla-drydock-host-typescript-*.tgz
    corepack pnpm pack:companion
    archives=(flotilla-drydock-host-typescript-*.tgz)
    [[ "${#archives[@]}" == 1 && -f "${archives[0]}" ]] \
      || { echo "expected exactly one packed companion archive, found: ${archives[*]}" >&2; exit 1; }
    mkdir -p "$scratch/unpacked"
    tar -xzf "${archives[0]}" -C "$scratch/unpacked"
    cd "$scratch/unpacked/package"
    corepack pnpm install --prod --frozen-lockfile --node-linker=hoisted
    # The host must be pure JavaScript: the Darwin signature does not cover a
    # native add-on, and generation validation refuses one. Modal's cbor-x pulls
    # in cbor-extract as an optional accelerator and falls back to JavaScript
    # without it. `--no-optional` cannot be used: the frozen lockfile refuses it.
    rm -rf node_modules/cbor-extract node_modules/@cbor-extract
    rm -rf "$destination"
    mkdir -p "$(dirname "$destination")"
    cp -R "$scratch/unpacked/package" "$destination"
    rm -rf "$destination/node_modules/.bin"
    # pnpm's install-state files record when the install ran; node never reads them, and
    # leaving them would make the drydock-host component differ on every build.
    rm -f "$destination/node_modules/.modules.yaml" "$destination/node_modules/.pnpm-workspace-state-v1.json"
  )
}

# drydockd finds `drydock-host-typescript` beside itself and runs it directly;
# the wrapper locates the installed tree relative to itself, so a copy of the
# bin/ and share/ pair (the Darwin stable root) keeps working. It must be invoked
# in place, not through a symlink elsewhere: drydockd finds it beside itself.
write_typescript_host_wrapper() {
  cat >"$1" <<'WRAPPER'
#!/bin/sh
here="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)"
exec node "$here/../share/flotilla/drydock-host-typescript/dist/main.js" "$@"
WRAPPER
}

package_cleat_terminfo() {
  local terminfo="$1" bundle="$2"
  # cleat #337 owns the emitter; preserve its in-bundle terminfo aliases.
  test -f "$terminfo/x/xterm-ghostty"
  test -f "$terminfo/LICENSE"
  mkdir -p "$bundle/share/terminfo"
  cp -RP "$terminfo/." "$bundle/share/terminfo/"
  infocmp -A "$bundle/share/terminfo" xterm-ghostty >/dev/null
}

main() {
flotilla_sha="$(require_sha FLEET_FLOTILLA_SHA "${FLEET_FLOTILLA_SHA:-}")"
mattpocock_skills_sha="$(require_sha FLEET_MATTPOCOCK_SKILLS_SHA "${FLEET_MATTPOCOCK_SKILLS_SHA:-}")"
rjw_skills_sha="$(require_sha FLEET_RJW_SKILLS_SHA "${FLEET_RJW_SKILLS_SHA:-}")"
# Unset selects the lab mirror; an explicit empty value fetches from upstream.
zig_package_mirror="${FLEET_ZIG_PACKAGE_MIRROR-$FLEET_ZIG_PACKAGE_MIRROR_URL}"
zig_package_mirror_token="${FLEET_ZIG_PACKAGE_MIRROR_TOKEN:-}"
unset FLEET_ZIG_PACKAGE_MIRROR_TOKEN
if [[ -n "$zig_package_mirror" && -z "$zig_package_mirror_token" ]]; then
  echo 'FLEET_ZIG_PACKAGE_MIRROR_TOKEN must hold a token that reads the Zig package mirror (or set FLEET_ZIG_PACKAGE_MIRROR= to fetch from upstream)' >&2
  exit 1
fi

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)
    platform="linux-x86_64-gnu2.36"
    ghostty_library="libghostty-vt.so"
    ;;
  Darwin-arm64)
    platform="darwin-aarch64"
    ghostty_library="libghostty-vt.dylib"
    ;;
  *)
    printf 'unsupported fleet candidate platform: %s-%s\n' "$(uname -s)" "$(uname -m)" >&2
    exit 1
    ;;
esac

require_node_toolchain

if [[ "$platform" == darwin-aarch64 ]]; then
  xcodebuild -version | grep -Fx 'Xcode 26.6'
  security find-identity -v -p codesigning | grep -Eq '^[[:space:]]*0 valid identities found[[:space:]]*$'
fi

source_root="$PWD/sources"
output_root="$PWD/dist"
symbols_root="$PWD/symbols"
bundle_name="fleet-candidate-$platform"
bundle="$output_root/$bundle_name"
if [[ "$PWD" == / || "$output_root" != "$PWD/dist" ]]; then
  echo 'refusing an unsafe output directory' >&2
  exit 1
fi

# FLEET_FLOTILLA_SHA names a commit of flotilla-org/flotilla in either source
# layout (ci/fleet-candidates/source_layout.py). The checkout lands where this
# orchestration checkout's own workflow fetched it for the dependency cache:
# sources/tree from a tree checkout, sources/flotilla from flotilla's own.
layout_tool="$(dirname "${BASH_SOURCE[0]}")/source_layout.py"
if python3 "$layout_tool" tree-of "$(dirname "${BASH_SOURCE[0]}")/../.." >/dev/null; then
  checkout_root="$source_root/tree"
else
  checkout_root="$source_root/flotilla"
fi
fetch_exact https://github.com/flotilla-org/flotilla.git "$flotilla_sha" "$checkout_root"
if python3 "$layout_tool" is-tree "$checkout_root"; then
  # The tree (#4791): this one commit builds every program, Cleat included, in
  # its one Cargo workspace with its one compiler pin.
  source_layout=tree
  tree_root="$checkout_root"
  # Buck builds a tree commit that has its release configuration (#5004); Cargo
  # builds an older one, which a rollback can still name.
  builder=cargo
  if grep -q '^ghostty_zig_target' "$tree_root/.buckconfig" 2>/dev/null; then
    builder=buck
  fi
  flotilla_root="$tree_root/flotilla"
  cleat_root="$tree_root/cleat"
  drydock_root="$tree_root/drydock"
  rust_pin_file="$tree_root/rust-toolchain.toml"
  if [[ -n "${FLEET_CLEAT_SHA:-}" && "${FLEET_CLEAT_SHA,,}" != "$flotilla_sha" ]]; then
    printf 'cleat pin %s refused: tree commit %s builds its own cleat\n' "$FLEET_CLEAT_SHA" "$flotilla_sha" >&2
    exit 1
  fi
  cleat_sha="$flotilla_sha"
else
  # Flotilla's own repository: Cleat comes from flotilla-org/cleat.
  source_layout=repository
  builder=cargo
  flotilla_root="$checkout_root"
  cleat_root="$source_root/cleat"
  rust_pin_file="$flotilla_root/rust-toolchain.toml"
  # An empty pin selects the Cleat this Flotilla revision declares; an older one is refused.
  cleat_sha="$(python3 "$(dirname "${BASH_SOURCE[0]}")/cleat_pairing.py" "$flotilla_root" "${FLEET_CLEAT_SHA:-}")"
  fetch_exact https://github.com/flotilla-org/cleat.git "$cleat_sha" "$cleat_root"
fi
# Both platforms build with the selected Flotilla revision's compiler.
source "$(dirname "${BASH_SOURCE[0]}")/../toolchain/pin.sh"
rust_toolchain="$(read_rust_pin "$rust_pin_file")"
# With no name, rustup installs the toolchain file's compiler with its components and targets. Buck
# runs rustc without RUSTUP_TOOLCHAIN, so a part missing here would be installed by every one of its
# parallel actions at once, and those installs break each other.
(cd "$(dirname "$rust_pin_file")" && env -u RUSTUP_TOOLCHAIN rustup toolchain install)
export RUSTUP_TOOLCHAIN="$rust_toolchain"
assert_rust_pin "$rust_pin_file"
# The drydock tools image published from this commit's agent sources (#5465): the bundle ships the
# agent that image holds and names the image, so a new vessel starts with the agent its host
# expects. Empty when the bundle builds its own (release_agent.py says when).
tools_image=
release_agent="$PWD/release-agent"
rm -rf "$release_agent"
if [[ "$platform" == linux-* && "$source_layout" == tree ]]; then
  tools_image="$(python3 "$(dirname "${BASH_SOURCE[0]}")/release_agent.py" --tree "$tree_root" --commit "$flotilla_sha" \
    --repository https://github.com/flotilla-org/flotilla.git --output "$release_agent")"
fi
if [[ "$builder" == buck ]]; then
  # Buck's outputs, copied under Cargo's names; Buck runs every action in the
  # tree with relative paths, so no builder path needs remapping.
  target_dir="$PWD/buck-release"
  # Zig and Ghostty's packages are Buck's pinned downloads (cleat/ghostty/BUCK),
  # checked by digest.
  zig_package_mirror=
else
metadata="$(cd "$flotilla_root" && cargo metadata --locked --no-deps --format-version 1)"
if [[ "$source_layout" == tree ]]; then
  # One Cargo workspace: its target directory (CARGO_TARGET_DIR when set) holds
  # every program's binaries. Absolute, so every build below shares it
  # whichever directory it runs from.
  target_dir="$(python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])' <<<"$metadata")"
  export CARGO_TARGET_DIR="$target_dir"
else
  target_dir="$flotilla_root/target"
fi
# Every build below embeds fixed paths rather than this builder's (reproducible-paths.sh).
RUSTFLAGS="$(fleet_remap_rustflags "$source_root" "$target_dir")"
export RUSTFLAGS
zig_version="$(read_cleat_toolchain_value "$cleat_root/tools/ghostty-toolchain.toml" zig version)"
test "$(zig version)" = "$zig_version"
fi

rm -rf "$output_root" "$symbols_root"
mkdir -p "$bundle/bin" "$bundle/lib"

skills_bundle="$bundle/share/flotilla/skills"
mkdir -p "$skills_bundle"
FLEET_SKILLS_BUNDLE="$skills_bundle" \
  FLEET_FLOTILLA_SHA="$flotilla_sha" \
  FLEET_CLEAT_SHA="$cleat_sha" \
  FLEET_SOURCE_LAYOUT="$source_layout" \
  FLEET_MATTPOCOCK_SKILLS_SHA="$mattpocock_skills_sha" \
  FLEET_RJW_SKILLS_SHA="$rjw_skills_sha" \
  python3 - <<'PY'
import json
import os
from pathlib import Path

bundle = Path(os.environ["FLEET_SKILLS_BUNDLE"])
# In the tree (#4791) Cleat's and Flotilla's skills both come from the tree
# commit, each from its own project directory. `moved_from` keeps authorizing
# the skills convoys froze before the move, at their old repository and path
# (shim `skill-source-moved-from`, #4847).
tree = os.environ["FLEET_SOURCE_LAYOUT"] == "tree"
# Supply side only: the manifest pins sources. Per-crew skill requirements are
# demand declarations (flotilla-org/flotilla#1790), never a list baked into a
# generation.
manifest = {
    "schema_version": 5,
    "sources": [
        {
            "name": "mattpocock-skills",
            "repository": "https://github.com/flotilla-org/mattpocock-skills.git",
            "revision": os.environ["FLEET_MATTPOCOCK_SKILLS_SHA"],
        },
        {
            "name": "rjw-skills",
            "repository": "https://github.com/rjwittams/rjw-skills.git",
            "revision": os.environ["FLEET_RJW_SKILLS_SHA"],
            "paths": ["plugins/rjw-sdlc/skills"],
        },
        {
            "name": "cleat",
            "repository": "https://github.com/flotilla-org/flotilla.git",
            "revision": os.environ["FLEET_CLEAT_SHA"],
            "paths": ["cleat/skills"],
            "moved_from": [{"repository": "https://github.com/flotilla-org/cleat.git", "paths": ["skills"]}],
        } if tree else {
            "name": "cleat",
            "repository": "https://github.com/flotilla-org/cleat.git",
            "revision": os.environ["FLEET_CLEAT_SHA"],
        },
        {
            "name": "flotilla",
            "repository": "https://github.com/flotilla-org/flotilla.git",
            "revision": os.environ["FLEET_FLOTILLA_SHA"],
            "paths": ["flotilla/skills" if tree else "skills"],
            **({"moved_from": [{"repository": "https://github.com/flotilla-org/flotilla.git", "paths": ["skills"]}]} if tree else {}),
        },
    ],
}
(bundle / ".flotilla-sources.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
PY

python3 "$(dirname "$0")/generation_validation.py" skill-sources "$skills_bundle/.flotilla-sources.json" --catalog-output "$skills_bundle/.flotilla-skill-catalog.json"

# The credential-free CODEX_HOME template each crew's scratch is seeded from
# (flotilla-org/flotilla#1913). It ships as generation payload, pinned to the
# flotilla source SHA like the rest of the bundle, and `scripts/fleet-install`
# points FLOTILLA_CODEX_HOME_TEMPLATE at it.
codex_home_bundle="$bundle/share/flotilla/codex-home"
mkdir -p "$codex_home_bundle"
cp -R "$flotilla_root/share/flotilla/codex-home/." "$codex_home_bundle/"
python3 "$(dirname "$0")/generation_validation.py" codex-home "$codex_home_bundle"

# The siblings `flotilla` hands commands to (#4249): its allowlist, read from the source, less any
# whose crate has not landed yet (no `flotilla-<command>` binary in the workspace).
siblings=()
if [[ "$builder" == buck ]]; then
  buck_binaries="$(cd "$tree_root" && buck2/fetch-tools.sh >/dev/null && .tools/bin/buck2 uquery 'kind(rust_binary, //flotilla:)')"
fi
has_sibling_binary() {
  if [[ "$builder" == buck ]]; then
    grep -Fxq "root//flotilla:flotilla-$1-bin-flotilla-$1" <<<"$buck_binaries"
  else
    python3 -c 'import json, sys; sys.exit(sys.argv[1] not in {t["name"] for p in json.load(sys.stdin)["packages"] for t in p["targets"] if "bin" in t["kind"]})' "flotilla-$1" <<<"$metadata"
  fi
}
while IFS= read -r sibling; do
  if has_sibling_binary "$sibling"; then
    siblings+=("$sibling")
  else
    printf 'skipping sibling flotilla-%s: no such binary in this flotilla revision yet\n' "$sibling" >&2
  fi
done < <(python3 "$(dirname "${BASH_SOURCE[0]}")/generation_validation.py" siblings "$flotilla_root/crates/flotilla-client/src/sibling.rs")

if [[ "$builder" == buck ]]; then
(
  cd "$tree_root"
  # Cargo's release profile, stamped with the tree commit, which leads the build id
  # (`wire=`) and names the stdlib layer and Cleat's revision (buck2/README.md).
  # Clean: fetch_exact checked the commit out with --force and cleaned the checkout.
  buck_config=(-c flotilla.release=true -c "flotilla.tree_commit=$flotilla_sha" -c flotilla.tree_dirty=false
    -c flotilla.incremental=false)
  if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
    # The bundle's glibc and Zig's default Linux version range, not this builder's kernel (S4).
    # Cleat loads libghostty-vt.so.0 from lib/, as the guest tools declare
    # (stdlib/guest-layers), so it links Ghostty's shared library.
    # Line tables are for the symbols kept beside the bundle; nothing in it ships them.
    buck_config+=(-c flotilla.ghostty_zig_target=x86_64-linux-gnu.2.36 -c flotilla.ghostty_shared=true
      -c flotilla.line_tables=true)
  fi
  # Each output's Cargo name, beside the target that builds it.
  outputs=(
    flotilla=//flotilla:flotilla-bin-flotilla
    flotillad=//flotilla:flotillad-bin-flotillad
    drydockd=//drydock:drydock-bin-drydockd
    drydock-host=//drydock:drydock-host-bin-drydock-host
    tender=//rigging:tender-bin-tender
    fearnought=//fearnought:fearnought-bin-fearnought
    cleat=//cleat:cleat-bin-cleat
    terminfo=//cleat/ghostty:terminfo
  )
  for sibling in ${siblings[@]+"${siblings[@]}"}; do
    outputs+=("flotilla-$sibling=//flotilla:flotilla-$sibling-bin-flotilla-$sibling")
  done
  if [[ "$platform" == linux-* ]]; then
    outputs+=(flotilla-vessel=//flotilla:flotilla-cli-bin-flotilla-vessel
      libghostty-vt.so.0='//cleat/ghostty:ghostty-vt-install[shared]')
    [[ -n "$tools_image" ]] || outputs+=(drydock-agent=//drydock:drydock-agent-bin-drydock-agent)
  fi
  rm -rf "$target_dir"
  mkdir -p "$target_dir/release"
  # FLEET_BUCK2_EVENT_LOGS (the staging lane's) keeps each build's Buck event log there, for
  # buck2/timing.py (#5028): Buck keeps only its last dozen, fewer than this loop runs.
  for output in "${outputs[@]}"; do
    .tools/bin/buck2 build "${buck_config[@]}" "${output#*=}" --out "$target_dir/release/${output%%=*}" \
      ${FLEET_BUCK2_EVENT_LOGS:+--event-log "$FLEET_BUCK2_EVENT_LOGS/${output%%=*}.pb.zst"}
  done
  .tools/bin/buck2 kill
  # The TypeScript host comes from the same tree commit.
  build_typescript_host "$drydock_root" "$target_dir/drydock-host-typescript"
)
drydockd_binary="$target_dir/release/drydockd"
drydock_host_binary="$target_dir/release/drydock-host"
tender_binary="$target_dir/release/tender"
fearnought_binary="$target_dir/release/fearnought"
cleat_binary="$target_dir/release/cleat"
cleat_terminfo="$target_dir/release/terminfo"
elif [[ "$source_layout" == tree ]]; then
(
  cd "$tree_root"
  export FLOTILLA_BUILD_ID="${flotilla_sha:0:12}"
  # The checkout is one commit deep: the build names the tree commit it compiles (#4859), which
  # the stdlib fearnought layer fetches, rather than reading it from a history it does not have.
  export FLOTILLA_TREE_COMMIT="$flotilla_sha"
  cargo build --locked --release -p flotilla --bin flotilla -p flotillad --bin flotillad
  # Built with the same build id, which `flotilla` hands each one and it checks.
  for sibling in ${siblings[@]+"${siblings[@]}"}; do
    cargo build --locked --release -p "flotilla-$sibling" --bin "flotilla-$sibling"
  done
  # drydockd runs as its own service and finds provider hosts beside itself.
  # drydock, tender and fearnought are workspace members of the tree, built from this commit.
  cargo build --locked --release -p drydock --bin drydockd
  cargo build --locked --release -p drydock-host --bin drydock-host
  cargo build --locked --release -p tender --bin tender
  cargo build --locked --release -p fearnought --bin fearnought
  # The TypeScript host comes from the same tree commit.
  build_typescript_host "$drydock_root" "$target_dir/drydock-host-typescript"
  if [[ "$platform" == linux-* ]]; then
    cargo build --locked --release -p flotilla-cli --bin flotilla-vessel
    [[ -n "$tools_image" ]] || cargo build --locked --release -p drydock-agent --bin drydock-agent
  fi
)
drydockd_binary="$target_dir/release/drydockd"
drydock_host_binary="$target_dir/release/drydock-host"
tender_binary="$target_dir/release/tender"
fearnought_binary="$target_dir/release/fearnought"
else
(
  cd "$flotilla_root"
  export FLOTILLA_BUILD_ID="${flotilla_sha:0:12}"
  cargo build --locked --release -p flotilla --bin flotilla -p flotillad --bin flotillad
  # Built with the same build id, which `flotilla` hands each one and it checks.
  for sibling in ${siblings[@]+"${siblings[@]}"}; do
    cargo build --locked --release -p "flotilla-$sibling" --bin "flotilla-$sibling"
  done
  # drydockd runs as its own service and finds provider hosts beside itself.
  # drydock-host is only a dev-dependency here, which cargo cannot build as a package.
  # Cargo.toml declares drydock by branch; the lockfile holds the one commit.
  drydock_rev="$(awk '$0 == "name = \"drydock-host\"" { found = 1 } found && /^source = / { sub(/.*#/, ""); sub(/"$/, ""); print; exit }' Cargo.lock)"
  [[ "$drydock_rev" =~ ^[0-9a-f]{40}$ ]]
  cargo install --locked --force --git https://github.com/flotilla-org/drydock --rev "$drydock_rev" \
    --root "$flotilla_root/target/drydock-host-install" --bin drydock-host drydock-host
  cargo install --locked --force --git https://github.com/flotilla-org/drydock --rev "$drydock_rev" \
    --root "$flotilla_root/target/drydockd-install" --bin drydockd drydock
  # Tender is built from the rigging revision this flotilla builds against, the one Cargo.lock
  # holds for every rigging crate; its own lockfile pins the rest.
  rigging_rev="$(awk '$0 == "name = \"rigging-tls\"" { found = 1 } found && /^source = / { sub(/.*#/, ""); sub(/"$/, ""); print; exit }' Cargo.lock)"
  [[ "$rigging_rev" =~ ^[0-9a-f]{40}$ ]]
  cargo install --locked --force --git https://github.com/flotilla-org/rigging --rev "$rigging_rev" \
    --root "$flotilla_root/target/tender-install" --bin tender tender
  # Fearnought is built from the revision this flotilla links, as its image layer is.
  fearnought_rev="$(awk '$0 == "name = \"fearnought-client\"" { found = 1 } found && /^source = / { sub(/.*#/, ""); sub(/"$/, ""); print; exit }' Cargo.lock)"
  [[ "$fearnought_rev" =~ ^[0-9a-f]{40}$ ]]
  cargo install --locked --force --git https://github.com/flotilla-org/fearnought --rev "$fearnought_rev" \
    --root "$flotilla_root/target/fearnought-install" --bin fearnought fearnought
  # The TypeScript host comes from the same drydock revision.
  fetch_exact https://github.com/flotilla-org/drydock.git "$drydock_rev" "$source_root/drydock"
  build_typescript_host "$source_root/drydock" "$flotilla_root/target/drydock-host-typescript"
  if [[ "$platform" == linux-* ]]; then
    cargo build --locked --release -p flotilla-cli --bin flotilla-vessel
    cargo build --locked --release -p drydock-agent --bin drydock-agent
  fi
)
drydockd_binary="$flotilla_root/target/drydockd-install/bin/drydockd"
drydock_host_binary="$flotilla_root/target/drydock-host-install/bin/drydock-host"
tender_binary="$flotilla_root/target/tender-install/bin/tender"
fearnought_binary="$flotilla_root/target/fearnought-install/bin/fearnought"
fi

if [[ "$builder" == cargo ]]; then
(
  cd "$cleat_root"
  # Zig packages come from the lab mirror (see "Zig package mirror" in the
  # README); the token stays in a header file for the fetch only.
  scratch="$(mktemp -d)"
  trap 'rm -rf "$scratch"' EXIT
  if [[ -n "$zig_package_mirror" ]]; then
    grep -q 'ZIG_PACKAGE_MIRROR' tools/prepare-ghostty-vt.sh \
      || { printf 'cleat %s predates the Zig package mirror; dispatch a commit whose cleat has it, or set FLEET_ZIG_PACKAGE_MIRROR= to fetch from upstream\n' "$cleat_sha" >&2; exit 1; }
    write_zig_package_mirror_header "$zig_package_mirror_token" "$scratch/mirror.header"
    export ZIG_PACKAGE_MIRROR="$zig_package_mirror" ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE="$scratch/mirror.header"
  else
    echo 'warning: FLEET_ZIG_PACKAGE_MIRROR is empty; Zig packages come from their upstream hosts' >&2
  fi
  if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
    # The bundle's glibc and Zig's default Linux version range (5.10 up, checked at run
    # time), not the builder's running kernel: Zig's native target takes the kernel version
    # as both minimum and maximum, so the lab's libghostty-vt (6.1 kernel) differed from
    # feta's (7.3) for the same commit, and a library built on a new kernel assumed it (S4).
    export CLEAT_GHOSTTY_ZIG_TARGET=x86_64-linux-gnu.2.36
  fi
  ./tools/prepare-ghostty-vt.sh
  unset CLEAT_GHOSTTY_ZIG_TARGET
  rm -f "$scratch/mirror.header"
  unset ZIG_PACKAGE_MIRROR ZIG_PACKAGE_MIRROR_AUTH_HEADER_FILE
  if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
    # Linked with the bundle's runpath from the start: rewriting a longer build path with
    # patchelf below would leave its length behind as padding, so two builders' binaries differ.
    # The literal ELF loader token must reach the linker unchanged.
    # shellcheck disable=SC2016
    CLEAT_GHOSTTY_RPATH='$ORIGIN/../lib' cargo build -p cleat --locked --features ghostty-vt --release
  else
    cargo build -p cleat --locked --features ghostty-vt --release
  fi
)

# Cleat's binary: the tree's one target directory, or the Cleat checkout's own.
if [[ "$source_layout" == tree ]]; then
  cleat_binary="$target_dir/release/cleat"
else
  cleat_binary="$cleat_root/target/release/cleat"
fi
cleat_terminfo="$cleat_root/.tools/ghostty-install/share/terminfo"
fi

# Descriptor handover is a release gate on the host, below the provider/Docker
# seam. Passthrough is sufficient: this proves PTY ownership, not rendering.
"$(dirname "${BASH_SOURCE[0]}")/test-tools-handover.sh" "$cleat_root" "$builder"
install -m 0755 "$target_dir/release/flotilla" "$bundle/bin/flotilla"
install -m 0755 "$target_dir/release/flotillad" "$bundle/bin/flotillad"
install -m 0755 "$drydockd_binary" "$bundle/bin/drydockd"
install -m 0755 "$drydock_host_binary" "$bundle/bin/drydock-host"
install -m 0755 "$tender_binary" "$bundle/bin/tender"
install -m 0755 "$fearnought_binary" "$bundle/bin/fearnought"
mkdir -p "$bundle/share/flotilla"
cp -R "$target_dir/drydock-host-typescript" "$bundle/share/flotilla/drydock-host-typescript"
write_typescript_host_wrapper "$bundle/bin/drydock-host-typescript"
chmod 0755 "$bundle/bin/drydock-host-typescript"
if [[ "$platform" == linux-* ]]; then
  install -m 0755 "$target_dir/release/flotilla-vessel" "$bundle/bin/flotilla-vessel"
  drydock_agent_binary="$target_dir/release/drydock-agent"
  [[ -z "$tools_image" ]] || drydock_agent_binary="$release_agent/drydock-agent"
  install -m 0755 "$drydock_agent_binary" "$bundle/bin/drydock-agent"
fi
for sibling in ${siblings[@]+"${siblings[@]}"}; do
  install -m 0755 "$target_dir/release/flotilla-$sibling" "$bundle/bin/flotilla-$sibling"
done
install -m 0755 "$cleat_binary" "$bundle/bin/cleat"
if [[ "$builder" == buck && "$platform" == linux-* ]]; then
  # The whole flotillad, whose line tables name what a recording of the daemon's allocations saw
  # (`flotilla allocations stop --symbols`). Stripping keeps the build id that pairs the two.
  mkdir -p "$symbols_root"
  gzip -c "$target_dir/release/flotillad" >"$symbols_root/flotillad.gz"
  for program in "$bundle"/bin/*; do
    # The published agent ships as its image holds it.
    [[ "$program" == */drydock-agent && -n "$tools_image" ]] && continue
    [[ "$(head -c 4 "$program" | tail -c 3)" == ELF ]] || continue
    strip --strip-debug "$program"
  done
fi
package_cleat_terminfo "$cleat_terminfo" "$bundle"

# Buck links libghostty-vt statically on Darwin: no library to ship or point the binary at.
if [[ "$builder" == cargo && "$platform" == darwin-aarch64 && -f "$cleat_root/.tools/ghostty-install/lib/$ghostty_library" ]]; then
  install -m 0755 "$cleat_root/.tools/ghostty-install/lib/$ghostty_library" "$bundle/lib/$ghostty_library"
fi

if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
  dependency="$(patchelf --print-needed "$bundle/bin/cleat" | awk '/^libghostty-vt\.so/{print; exit}')"
  if [[ -n "$dependency" ]]; then
    if [[ "$builder" == buck ]]; then
      ghostty_source="$target_dir/release/$dependency"
    else
      ghostty_source="$cleat_root/.tools/ghostty-install/lib/$dependency"
    fi
    if [[ ! -f "$ghostty_source" ]]; then
      ghostty_source="$cleat_root/.tools/ghostty-install/lib/$ghostty_library"
    fi
    test -f "$ghostty_source"
    install -m 0755 "$ghostty_source" "$bundle/lib/$dependency"
    # Zig leaves DWARF naming this builder's source and cache paths in the library, and local
    # symbol names (__anon_N) that follow the builder's CPU count, so two builders' copies of
    # one commit differ (S4). Only the dynamic symbol table is read at run time.
    strip --strip-unneeded "$bundle/lib/$dependency"
    # The literal ELF loader token must reach patchelf unchanged.
    # shellcheck disable=SC2016
    patchelf --set-rpath '$ORIGIN/../lib' "$bundle/bin/cleat"
    # shellcheck disable=SC2016
    readelf -d "$bundle/bin/cleat" | grep -Fq '$ORIGIN/../lib'
    ldd "$bundle/bin/cleat" | grep -F "$dependency" | grep -Fvq 'not found'
  fi
else
  dependency="$(otool -L "$bundle/bin/cleat" | awk '/libghostty-vt\.dylib/{print $1; exit}')"
  if [[ -n "$dependency" ]]; then
    test -f "$bundle/lib/$ghostty_library"
    install_name_tool -change "$dependency" "@rpath/$ghostty_library" "$bundle/bin/cleat"
    install_name_tool -add_rpath '@executable_path/../lib' "$bundle/bin/cleat"
    codesign --force --sign - "$bundle/bin/cleat"
    otool -L "$bundle/bin/cleat" | grep -Fq "@rpath/$ghostty_library"
    codesign --verify --strict "$bundle/bin/cleat"
  else
    rm -f "$bundle/lib/$ghostty_library"
  fi
fi

# Every member the guest layers declare, laid out, before anything is packaged.
if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
  python3 "$(dirname "${BASH_SOURCE[0]}")/generation_validation.py" guest-members "$bundle" "$flotilla_root/stdlib/guest-layers"
fi

cp "$flotilla_root/scripts/fleet-install" "$bundle/install.sh"
cp "$flotilla_root/scripts/fleet-canary.py" "$bundle/fleet-canary.py"
cp "$flotilla_root/scripts/fleet-canary-agent.sh" "$bundle/fleet-canary-agent.sh"
cp "$flotilla_root/ci/fleet-candidates/generation_validation.py" "$bundle/generation_validation.py"
chmod 0755 "$bundle/install.sh" "$bundle/generation_validation.py"

sibling_arguments=()
for sibling in ${siblings[@]+"${siblings[@]}"}; do
  sibling_arguments+=(--sibling "$sibling")
done
python3 "$(dirname "$0")/generation_validation.py" produced-payload "$bundle" ${sibling_arguments[@]+"${sibling_arguments[@]}"}

wire_generation="${flotilla_sha:0:12}"
"$bundle/bin/flotilla" --version | grep -F "wire=$wire_generation"
"$bundle/bin/flotillad" --version | grep -F "wire=$wire_generation"
# Each sibling reports the generation's build, and `flotilla` finds and runs it from its directory.
for sibling in ${siblings[@]+"${siblings[@]}"}; do
  "$bundle/bin/flotilla-$sibling" --version | grep -F "wire=$wire_generation"
  "$bundle/bin/flotilla" "$sibling" --version | grep -F "wire=$wire_generation"
done
protocol_version="$(read_protocol_version "$bundle/bin/flotilla")"
test "$(read_protocol_version "$bundle/bin/flotillad")" = "$protocol_version"
"$bundle/bin/cleat" launch --help | grep -q -- --tag
"$bundle/bin/tender" --help >/dev/null
# A commit from before the conversation commands (#5411) prints this too, but exits with 2.
[[ "$("$bundle/bin/fearnought" --help 2>&1 || true)" == *'fearnought serve --socket PATH'* ]]

export FLEET_BUNDLE="$bundle"
export FLEET_PLATFORM="$platform"
export FLEET_FLOTILLA_SHA="$flotilla_sha"
# In the tree (#4791) Cleat is built from the same commit, so its source is the
# tree commit too: the manifests keep their `cleat` source (the generation id,
# promotion and validation read it), equal to `flotilla`.
export FLEET_CLEAT_SHA="$cleat_sha"
export FLEET_MATTPOCOCK_SKILLS_SHA="$mattpocock_skills_sha"
export FLEET_RJW_SKILLS_SHA="$rjw_skills_sha"
export FLEET_PROTOCOL_VERSION="$protocol_version"
# The built source's guest composition declaration (#3874), embedded in the catalog.
export FLEET_GUEST_LAYERS="$flotilla_root/stdlib/guest-layers"
export FLEET_RELEASE_TOOLS_IMAGE="$tools_image"
# The release tools at the orchestration commit (these scripts' own), which lab-release-bootstrap
# runs promote and sign from and they check the installed copies against (#4862).
FLEET_RELEASE_TOOLS="$(python3 "$(dirname "$0")/generation_validation.py" release-tools "$(dirname "$0")")"
export FLEET_RELEASE_TOOLS
python3 - <<'PY'
import hashlib
import json
import os
from pathlib import Path

bundle = Path(os.environ["FLEET_BUNDLE"])
# The run identity is bound to both platform artifacts by the promoter.
cohort = os.environ.get("GITHUB_RUN_ID") or os.environ.get("FORGEJO_RUN_ID")
if not cohort:
    raise SystemExit("candidate build requires its Actions run identity")
import sys
sys.dont_write_bytecode = True
sys.path.insert(0, str(bundle))
import generation_validation
if os.environ["FLEET_PLATFORM"] == "linux-x86_64-gnu2.36":
    generation_validation.produce_guest_tools(bundle, {
        "flotilla": os.environ["FLEET_FLOTILLA_SHA"],
        "cleat": os.environ["FLEET_CLEAT_SHA"],
        "mattpocock-skills": os.environ["FLEET_MATTPOCOCK_SKILLS_SHA"],
        "rjw-skills": os.environ["FLEET_RJW_SKILLS_SHA"],
    }, cohort, generation_validation.load_guest_layers(os.environ["FLEET_GUEST_LAYERS"]),
        # Only a commit whose own validator takes it has one.
        *filter(None, [os.environ["FLEET_RELEASE_TOOLS_IMAGE"]]))
files = []
for path in sorted(bundle.rglob("*")):
    if not path.is_file() or path.name == "manifest.json":
        continue
    files.append(
        {
            "path": str(path.relative_to(bundle)),
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "size_bytes": path.stat().st_size,
        }
    )

manifest = {
    "schema_version": 1,
    "kind": "unsigned-fleet-candidate",
    "platform": os.environ["FLEET_PLATFORM"],
    "sources": {
        "flotilla": os.environ["FLEET_FLOTILLA_SHA"],
        "cleat": os.environ["FLEET_CLEAT_SHA"],
        "mattpocock-skills": os.environ["FLEET_MATTPOCOCK_SKILLS_SHA"],
        "rjw-skills": os.environ["FLEET_RJW_SKILLS_SHA"],
    },
    "build_profile": "release",
    "guest_tools_cohort": cohort,
    "peer_protocol_version": int(os.environ["FLEET_PROTOCOL_VERSION"]),
    "signed": False,
    "release_tools": json.loads(os.environ["FLEET_RELEASE_TOOLS"]),
    "files": files,
    # Each component's content digest, so a host installs and restarts only what changed.
    "components": generation_validation.component_digests(files),
}
(bundle / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
PY

archive="$output_root/$bundle_name.tar.gz"
tar -C "$output_root" -czf "$archive" "$bundle_name"
archive_sha="$(sha256_file "$archive")"
printf '%s  %s\n' "$archive_sha" "$(basename "$archive")" >"$archive.sha256"

export FLEET_ARCHIVE="$archive"
export FLEET_ARCHIVE_SHA="$archive_sha"
python3 - <<'PY'
import json
import os
from pathlib import Path

archive = Path(os.environ["FLEET_ARCHIVE"])
metadata = {
    "schema_version": 1,
    "kind": "unsigned-fleet-candidate-archive",
    "platform": os.environ["FLEET_PLATFORM"],
    "sources": {
        "flotilla": os.environ["FLEET_FLOTILLA_SHA"],
        "cleat": os.environ["FLEET_CLEAT_SHA"],
        "mattpocock-skills": os.environ["FLEET_MATTPOCOCK_SKILLS_SHA"],
        "rjw-skills": os.environ["FLEET_RJW_SKILLS_SHA"],
    },
    "artifact": archive.name,
    "sha256": os.environ["FLEET_ARCHIVE_SHA"],
    "size_bytes": archive.stat().st_size,
    "signed": False,
}
archive.with_suffix(archive.suffix + ".json").write_text(
    json.dumps(metadata, indent=2, sort_keys=True) + "\n"
)
PY

rm -rf "$bundle"
printf 'built %s (%s)\n' "$archive" "$archive_sha"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  main "$@"
fi
