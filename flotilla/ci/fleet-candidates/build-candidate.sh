#!/usr/bin/env bash
set -euo pipefail

# Build a fleet candidate from one tree commit with Buck2 (ci/fleet-candidates/README.md).
# It builds commits that have Buck's release settings (#5004). For an older one, a rollback
# runs that commit's own copy of this script.

require_sha() {
  local name="$1"
  local value="$2"
  if [[ ${#value} -ne 40 || "$value" == *[!0-9a-fA-F]* ]]; then
    printf '%s must be an exact 40-character hexadecimal commit: %s\n' "$name" "$value" >&2
    return 1
  fi
  printf '%s' "$value" | tr 'A-F' 'a-f'
}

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
  git -C "$destination" clean -ffdx -e .tools/ -e buck-out/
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

# Turns on the shared action cache FLEET_ACTION_CACHE names (grpcs://HOST:PORT) and starts the
# tree's Buck2 daemon with it, so that the build reuses what earlier candidates built.
# FLEET_ACTION_CACHE_AUTHORIZATION, an authorization header's value, lets it store what it builds.
# With no address, or no answer, the build runs without. The staging lane sets no address: it has
# started a cache of its own (scripts/staging-lane/build-generation).
start_action_cache() {
  local tree="$1" cache="$2/cache.sh" said
  if [[ -z "${FLEET_ACTION_CACHE:-}" ]]; then
    echo 'FLEET_ACTION_CACHE is not set: building without the shared action cache'
    return
  fi
  if said="$("$cache" remote --address "$FLEET_ACTION_CACHE" --authorization-env FLEET_ACTION_CACHE_AUTHORIZATION \
      --host --salt "$tree" --salt-file "$tree/rust-toolchain.toml" 2>&1)" \
      && (cd "$tree" && .tools/bin/buck2 server >/dev/null); then
    trap "'$cache' stop" EXIT
    echo "$said"
    # buck2/timing.py --cache then says what the build stored.
    [[ "$said" != *', reads and writes, '* ]] || export BUCK2_CACHE_WRITES=true
  else
    "$cache" stop
    (cd "$tree" && .tools/bin/buck2 kill) || true
    printf '%s\nbuilding without the shared action cache\n' "$said"
  fi
  # The daemon has read it; the packages the TypeScript host installs need not.
  unset FLEET_ACTION_CACHE_AUTHORIZATION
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

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)
    platform="linux-x86_64-gnu2.36"
    ;;
  Darwin-arm64)
    platform="darwin-aarch64"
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

# FLEET_FLOTILLA_SHA names a commit of the flotilla-org/flotilla tree (#4791): this one commit
# builds every program, Cleat included. The checkout lands where the workflow fetched it.
tree_root="$source_root/tree"
fetch_exact https://github.com/flotilla-org/flotilla.git "$flotilla_sha" "$tree_root"
if ! grep -q '^ghostty_zig_target' "$tree_root/.buckconfig" 2>/dev/null; then
  printf '%s predates Buck2 release builds (#5004): build it with its own ci/fleet-candidates\n' "$flotilla_sha" >&2
  exit 1
fi
flotilla_root="$tree_root/flotilla"
rust_pin_file="$tree_root/rust-toolchain.toml"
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
if [[ "$platform" == linux-* ]]; then
  tools_image="$(python3 "$(dirname "${BASH_SOURCE[0]}")/release_agent.py" --tree "$tree_root" --commit "$flotilla_sha" \
    --repository https://github.com/flotilla-org/flotilla.git --output "$release_agent")"
fi
# Buck's outputs, named as the programs are. Buck runs every action in the tree with relative
# paths, so two builders' binaries of one commit are the same (S4).
target_dir="$PWD/buck-release"

rm -rf "$output_root" "$symbols_root"
mkdir -p "$bundle/bin" "$bundle/lib"

skills_bundle="$bundle/share/flotilla/skills"
mkdir -p "$skills_bundle"
FLEET_SKILLS_BUNDLE="$skills_bundle" \
  FLEET_FLOTILLA_SHA="$flotilla_sha" \
  FLEET_MATTPOCOCK_SKILLS_SHA="$mattpocock_skills_sha" \
  FLEET_RJW_SKILLS_SHA="$rjw_skills_sha" \
  python3 - <<'PY'
import json
import os
from pathlib import Path

bundle = Path(os.environ["FLEET_SKILLS_BUNDLE"])
# Cleat's and Flotilla's skills both come from the tree commit, each from its own project
# directory. `moved_from` keeps authorizing the skills convoys froze before the move to the
# tree (#4791), at their old repository and path (shim `skill-source-moved-from`, #4847).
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
            "revision": os.environ["FLEET_FLOTILLA_SHA"],
            "paths": ["cleat/skills"],
            "moved_from": [{"repository": "https://github.com/flotilla-org/cleat.git", "paths": ["skills"]}],
        },
        {
            "name": "flotilla",
            "repository": "https://github.com/flotilla-org/flotilla.git",
            "revision": os.environ["FLEET_FLOTILLA_SHA"],
            "paths": ["flotilla/skills"],
            "moved_from": [{"repository": "https://github.com/flotilla-org/flotilla.git", "paths": ["skills"]}],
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
buck2_scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../buck2" && pwd)"
build_started="$(date +%s)"
(cd "$tree_root" && buck2/fetch-tools.sh >/dev/null)
start_action_cache "$tree_root" "$buck2_scripts"
buck_binaries="$(cd "$tree_root" && .tools/bin/buck2 uquery 'kind(rust_binary, //flotilla:)')"
while IFS= read -r sibling; do
  if grep -Fxq "root//flotilla:flotilla-$sibling-bin-flotilla-$sibling" <<<"$buck_binaries"; then
    siblings+=("$sibling")
  else
    printf 'skipping sibling flotilla-%s: no such binary in this flotilla revision yet\n' "$sibling" >&2
  fi
done < <(python3 "$(dirname "${BASH_SOURCE[0]}")/generation_validation.py" siblings "$flotilla_root/crates/flotilla-client/src/sibling.rs")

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

(
  cd "$tree_root"
  # Each output's name, beside the target that builds it.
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
    [[ -n "$tools_image" ]] || outputs+=(drydock-agent=//drydock:drydock-agent-packed
      drydock-agent.symbols=//drydock:drydock-agent-static-symbols)
  fi
  rm -rf "$target_dir"
  mkdir -p "$target_dir/release"
  # One build for every output, so that the programs' actions overlap. FLEET_BUCK2_EVENT_LOGS (the
  # staging lane's) keeps its Buck event log there, for buck2/timing.py (#5028). Under a shared
  # cache Buck leaves its outputs there unless told to fetch them.
  "$buck2_scripts/cache_guard.py" .tools/bin/buck2 build "${buck_config[@]}" --materializations all \
    --build-report "$target_dir/report.json" \
    ${FLEET_BUCK2_EVENT_LOGS:+--event-log "$FLEET_BUCK2_EVENT_LOGS/candidate.pb.zst"} "${outputs[@]#*=}"
  python3 - "$target_dir" "${outputs[@]}" <<'PY'
import json
import shutil
import sys
from pathlib import Path

target_dir = Path(sys.argv[1])
results = json.loads((target_dir / "report.json").read_text())["results"]
for output in sys.argv[2:]:
    name, target = output.split("=", 1)
    label, _, provider = target.rstrip("]").partition("[")
    [built] = results[f"root{label}"]["outputs"][provider or "DEFAULT"]
    if Path(built).is_dir():
        shutil.copytree(built, target_dir / "release" / name, symlinks=True)
    else:
        shutil.copy2(built, target_dir / "release" / name)
PY
  # The TypeScript host comes from the same tree commit.
  build_typescript_host "$tree_root/drydock" "$target_dir/drydock-host-typescript"
)

# Descriptor handover is a release gate on the host, below the provider/Docker
# seam. Passthrough is sufficient: this proves PTY ownership, not rendering.
"$(dirname "${BASH_SOURCE[0]}")/test-tools-handover.sh" "$tree_root" "${buck_config[@]}" \
  ${FLEET_BUCK2_EVENT_LOGS:+--event-log "$FLEET_BUCK2_EVENT_LOGS/handover.pb.zst"}
# What each command ran, what the cache gave it and how long it took.
(
  cd "$tree_root"
  python3 "$buck2_scripts/timing.py" --cache --since "$build_started" \
    ${GITHUB_STEP_SUMMARY:+--summary "$GITHUB_STEP_SUMMARY"} || true
  .tools/bin/buck2 kill
)
install -m 0755 "$target_dir/release/flotilla" "$bundle/bin/flotilla"
install -m 0755 "$target_dir/release/flotillad" "$bundle/bin/flotillad"
install -m 0755 "$target_dir/release/drydockd" "$bundle/bin/drydockd"
install -m 0755 "$target_dir/release/drydock-host" "$bundle/bin/drydock-host"
install -m 0755 "$target_dir/release/tender" "$bundle/bin/tender"
install -m 0755 "$target_dir/release/fearnought" "$bundle/bin/fearnought"
mkdir -p "$bundle/share/flotilla"
cp -R "$target_dir/drydock-host-typescript" "$bundle/share/flotilla/drydock-host-typescript"
write_typescript_host_wrapper "$bundle/bin/drydock-host-typescript"
chmod 0755 "$bundle/bin/drydock-host-typescript"
if [[ "$platform" == linux-* ]]; then
  install -m 0755 "$target_dir/release/flotilla-vessel" "$bundle/bin/flotilla-vessel"
  # Packed, as hosts send it to vessels: nothing here may run it, as it would become the agent.
  drydock_agent_root="$target_dir/release"
  [[ -z "$tools_image" ]] || drydock_agent_root="$release_agent"
  install -m 0755 "$drydock_agent_root/drydock-agent" "$bundle/bin/drydock-agent"
fi
for sibling in ${siblings[@]+"${siblings[@]}"}; do
  install -m 0755 "$target_dir/release/flotilla-$sibling" "$bundle/bin/flotilla-$sibling"
done
install -m 0755 "$target_dir/release/cleat" "$bundle/bin/cleat"
if [[ "$platform" == linux-* ]]; then
  # The whole flotillad, whose line tables name what a recording of the daemon's allocations saw
  # (`flotilla allocations stop --symbols`). Stripping keeps the build id that pairs the two.
  mkdir -p "$symbols_root"
  gzip -c "$target_dir/release/flotillad" >"$symbols_root/flotillad.gz"
  # The agent's, for reading a vessel's crash (drydock/crates/drydock-agent/README.md). A tools image
  # from before they were published has none.
  if [[ -f "$drydock_agent_root/drydock-agent.symbols" ]]; then
    gzip -c "$drydock_agent_root/drydock-agent.symbols" >"$symbols_root/drydock-agent.symbols.gz"
  fi
  for program in "$bundle"/bin/*; do
    # The agent has none, and stripping would cut what is packed behind its first program.
    [[ "$program" == */drydock-agent ]] && continue
    [[ "$(head -c 4 "$program" | tail -c 3)" == ELF ]] || continue
    strip --strip-debug "$program"
  done
fi
package_cleat_terminfo "$target_dir/release/terminfo" "$bundle"

if [[ "$platform" == linux-x86_64-gnu2.36 ]]; then
  dependency="$(patchelf --print-needed "$bundle/bin/cleat" | awk '/^libghostty-vt\.so/{print; exit}')"
  if [[ -n "$dependency" ]]; then
    install -m 0755 "$target_dir/release/$dependency" "$bundle/lib/$dependency"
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
elif otool -L "$bundle/bin/cleat" | grep -F libghostty-vt; then
  echo 'cleat must link libghostty-vt statically on Darwin' >&2
  exit 1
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
# Cleat is built from the same commit (#4791): the manifests keep their `cleat` source (the
# generation id, promotion and validation read it), equal to `flotilla`.
export FLEET_CLEAT_SHA="$flotilla_sha"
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
