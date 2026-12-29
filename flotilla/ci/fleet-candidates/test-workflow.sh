#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# In a tree checkout (#4791, source_layout.py) the workflow lives at the tree
# root, beside this project, and selects one tree commit for every program.
if tree_root="$(python3 "$repo_root/ci/fleet-candidates/source_layout.py" tree-of "$repo_root")"; then
  workflow="$tree_root/.forgejo/workflows/fleet-candidates.yml"
else
  tree_root=
  workflow="$repo_root/.forgejo/workflows/fleet-candidates.yml"
fi
builder="$repo_root/ci/fleet-candidates/build-candidate.sh"
setup="$repo_root/ci/fleet-candidates/setup-linux-toolchain.sh"
toolchain="$repo_root/ci/fleet-candidates/cleat-toolchain.sh"

bash -n "$builder" "$setup" "$toolchain"
bash -n "$repo_root/ci/fleet-candidates/zig-package-mirror.sh" "$repo_root/ci/fleet-candidates/mirror-zig-packages.sh"
# Every build embeds fixed paths, so builders agree on a commit's binaries (S4).
remap="$repo_root/ci/fleet-candidates/reproducible-paths.sh"
bash -n "$remap"
# shellcheck disable=SC2016
grep -Fq 'RUSTFLAGS="$(fleet_remap_rustflags "$source_root" "$target_dir")"' "$builder"
# shellcheck disable=SC1090
source "$remap"
test "$(CARGO_HOME=/c RUSTFLAGS='-C x' fleet_remap_rustflags /s /t)" \
  = '-C x --remap-path-prefix=/s=/fleet/sources --remap-path-prefix=/c=/fleet/cargo --remap-path-prefix=/t=/fleet/target'
if (CARGO_HOME='/c d' fleet_remap_rustflags /s /t 2>/dev/null) || (fleet_remap_rustflags relative /t 2>/dev/null); then
  echo 'fleet_remap_rustflags must refuse a relative path or one holding whitespace' >&2
  exit 1
fi
# Both platform jobs read Zig packages from the lab mirror with the run's token.
# shellcheck disable=SC2016
test "$(grep -Fc 'FLEET_ZIG_PACKAGE_MIRROR_TOKEN: ${{ forgejo.token }}' "$workflow")" -eq 2
grep -Fq 'export ZIG_PACKAGE_MIRROR="$zig_package_mirror"' "$builder"
"$repo_root/ci/toolchain/test-pin.sh"
if grep -Fq '0.16.0' "$builder"; then
  echo 'candidate builder must derive the Zig version from the Cleat toolchain pin' >&2
  exit 1
fi
grep -Fq 'read_cleat_toolchain_value "$cleat_root/tools/ghostty-toolchain.toml" zig version' "$builder"

# shellcheck disable=SC1090
source "$toolchain"
test "$(read_cleat_toolchain_value /dev/stdin zig version <<'EOF'
[zig]
version = "0.16.0"

[zig_sha256]
x86_64-linux = "70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00"
EOF
)" = 0.16.0
test "$(read_cleat_toolchain_value /dev/stdin zig_sha256 x86_64-linux <<'EOF'
[zig]
version = "0.16.0"

[zig_sha256]
x86_64-linux = "70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00"
EOF
)" = 70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00

grep -Fq 'workflow_dispatch:' "$workflow"
if grep -Eq '^[[:space:]]+(push|pull_request):' "$workflow"; then
  echo 'fleet candidate workflow must be manual-only' >&2
  exit 1
fi
grep -Fq 'runs-on: debian-12' "$workflow"
grep -Fq 'runs-on: darwin-aarch64' "$workflow"
# The literals below are workflow syntax and shell source, not expressions for
# this contract test to expand.
# shellcheck disable=SC2016
grep -Fq 'FLEET_ORCHESTRATION_SHA: ${{ forgejo.sha }}' "$workflow"
# shellcheck disable=SC2016
grep -Fq 'FLEET_MATTPOCOCK_SKILLS_SHA: ${{ inputs.mattpocock_skills_sha }}' "$workflow"
# shellcheck disable=SC2016
grep -Fq 'FLEET_RJW_SKILLS_SHA: ${{ inputs.rjw_skills_sha }}' "$workflow"
# One workflow for both layouts: flotilla's own repository pairs a flotilla-org/cleat pin,
# while a tree commit builds its own Cleat. Both platform jobs find the orchestration
# scripts by the orchestration checkout's layout, and the Linux job pairs Cleat only for a
# repository commit.
test "$(grep -Fc 'type: string' "$workflow")" -eq 4
test "$(grep -Fc 'source_layout.py is-tree orchestration' "$workflow")" -eq 2
# shellcheck disable=SC2016
grep -Fq 'python3 "$FLEET_SCRIPTS/source_layout.py" is-tree "$FLEET_CHECKOUT"' "$workflow"
# shellcheck disable=SC2016
grep -Fq 'python3 "$FLEET_SCRIPTS/cleat_pairing.py" "$FLEET_CHECKOUT" "$FLEET_CLEAT_SHA"' "$workflow"
if grep -Eq 'orchestration/(flotilla/)?ci/fleet-candidates/(setup-linux-toolchain|dependency_cache|cleat_pairing)' "$workflow"; then
  echo 'fleet candidate workflow must reach its scripts through the located orchestration layout' >&2
  exit 1
fi
# shellcheck disable=SC2016
test "$(grep -Fc 'git -C orchestration fetch --depth=1 origin "$FLEET_ORCHESTRATION_SHA"' "$workflow")" -eq 2
if grep -F 'git -C orchestration fetch' "$workflow" | grep -Fq 'FLEET_FLOTILLA_SHA'; then
  echo 'orchestration checkout must not use the selected Flotilla source SHA' >&2
  exit 1
fi
grep -Fq 'retention-days: 7' "$workflow"
grep -Fq '"schema_version": 5' "$builder"
grep -Fq '"paths": ["plugins/rjw-sdlc/skills"]' "$builder"
grep -Fq '"name": "cleat"' "$builder"
grep -Fq '"revision": os.environ["FLEET_CLEAT_SHA"]' "$builder"
# A tree commit's Cleat and Flotilla skills come from their project directories.
grep -Fq '"paths": ["cleat/skills"],' "$builder"
grep -Fq '"name": "flotilla"' "$builder"
grep -Fq '"paths": ["flotilla/skills" if tree else "skills"],' "$builder"
grep -Fq '"revision": os.environ["FLEET_FLOTILLA_SHA"]' "$builder"
if grep -Fq '"required_skills"' "$builder"; then
  echo 'skill manifest production must carry no universal required-skill list' >&2
  exit 1
fi
# The CODEX_HOME template ships as generation payload, gated credential-free.
# The literals below are builder shell source, not expressions to expand here.
# shellcheck disable=SC2016
grep -Fq 'cp -R "$flotilla_root/share/flotilla/codex-home/." "$codex_home_bundle/"' "$builder"
# shellcheck disable=SC2016
grep -Fq 'generation_validation.py" codex-home "$codex_home_bundle"' "$builder"
grep -Fq 'actions/cache/restore@6f8efc29b200d32929f49075959781ed54ec270c' "$workflow"
grep -Fq 'actions/cache/save@6f8efc29b200d32929f49075959781ed54ec270c' "$workflow"
# Each platform's bundle, and the Linux flotillad's symbols, which no bundle ships.
test "$(grep -Fc 'actions/upload-artifact@a8a3f3ad30e3422c9c7b888a15615d19a852ae32' "$workflow")" -eq 3
test "$(grep -Ec '^ +name: fleet-candidate-(linux-x86_64-gnu2\.36|darwin-aarch64)$' "$workflow")" -eq 2
test "$(grep -Ec '^ +name: flotillad-symbols-linux-x86_64-gnu2\.36$' "$workflow")" -eq 1
# shellcheck disable=SC2016
grep -Fq 'gzip -c "$target_dir/release/flotillad" >"$symbols_root/flotillad.gz"' "$builder"
if grep -Fq 'repository: ${{ forgejo.repository_owner }}/' "$workflow"; then
  echo 'fleet candidate workflow cannot use its repository-scoped token for private sibling repositories' >&2
  exit 1
fi

# shellcheck disable=SC1090,SC1091
source "$builder"
valid_sha=0123456789abcdef0123456789abcdef01234567
test "$(require_sha TEST_SHA "$valid_sha")" = "$valid_sha"
if require_sha TEST_SHA main >/dev/null 2>&1; then
  echo 'accepted a floating source ref' >&2
  exit 1
fi

skill_test_root="$(mktemp -d "${TMPDIR:-/tmp}/fleet-skill-paths.XXXXXX")"
trap 'rm -rf "$skill_test_root"' EXIT
skill_repo="$skill_test_root/source"
git init --quiet "$skill_repo"
git -C "$skill_repo" config user.name test
git -C "$skill_repo" config user.email test@example.invalid
printf '# Source before skill layout\n' >"$skill_repo/README.md"
git -C "$skill_repo" add .
git -C "$skill_repo" commit --quiet -m before-skills
pre_skills_pin="$(git -C "$skill_repo" rev-parse HEAD)"
mkdir -p "$skill_repo/skills/example"
printf '# Example\n' >"$skill_repo/skills/example/SKILL.md"
git -C "$skill_repo" add .
git -C "$skill_repo" commit --quiet -m add-skills
skill_pin="$(git -C "$skill_repo" rev-parse HEAD)"
skill_manifest="$skill_test_root/sources.json"
python3 - "$skill_manifest" "$skill_repo" "$skill_pin" "$pre_skills_pin" <<'PY'
import json
import sys

manifest, repository, revision, pre_skills_revision = sys.argv[1:]
sources = []
for name in ("mattpocock-skills", "rjw-skills", "cleat", "flotilla"):
    source = {"name": name, "repository": repository, "revision": revision}
    if name == "mattpocock-skills":
        source["repository"] = "https://github.com/flotilla-org/mattpocock-skills.git"
    if name == "cleat":
        source["revision"] = pre_skills_revision
    sources.append(source)
with open(manifest, "w") as output:
    json.dump({"schema_version": 5, "sources": sources}, output)
PY
git_config="$skill_test_root/gitconfig"
git config --file "$git_config" "url.file://$skill_repo.insteadOf" https://github.com/flotilla-org/mattpocock-skills.git
if GIT_CONFIG_GLOBAL="$git_config" python3 "$repo_root/ci/fleet-candidates/generation_validation.py" \
    skill-sources "$skill_manifest" >"$skill_test_root/stdout" 2>"$skill_test_root/stderr"; then
  echo 'accepted a declared skill path absent at its pinned revision' >&2
  exit 1
fi
expected="skill source cleat declared path skills is missing at pinned revision $pre_skills_pin"
grep -Fq "$expected" "$skill_test_root/stderr"
if grep -Fq 'remote: Enumerating objects' "$skill_test_root/stderr"; then
  echo 'skill path validation leaked git fetch chatter' >&2
  exit 1
fi

# A valid SHA absent from a local repository must fail at git fetch, before
# path validation. Keep the repository local so this never needs the network.
missing_pin=0000000000000000000000000000000000000000
python3 - "$skill_manifest" "$skill_repo" "$missing_pin" <<'PY'
import json
import sys

manifest, repository, missing_revision = sys.argv[1:]
sources = [{"name": name, "repository": repository, "revision": missing_revision}
           for name in ("mattpocock-skills", "rjw-skills", "cleat", "flotilla")]
with open(manifest, "w") as output:
    json.dump({"schema_version": 5, "sources": sources}, output)
PY
if python3 "$repo_root/ci/fleet-candidates/generation_validation.py" \
    skill-sources "$skill_manifest" >"$skill_test_root/stdout" 2>"$skill_test_root/stderr"; then
  echo 'accepted an absent skill source revision' >&2
  exit 1
fi
test -s "$skill_test_root/stderr"
grep -Fq "skill source mattpocock-skills at pinned revision $missing_pin could not be fetched" "$skill_test_root/stderr"

fake_flotilla="$(mktemp "${TMPDIR:-/tmp}/fake-flotilla.XXXXXX")"
printf '#!/bin/sh\nprintf "flotilla 0.1.0 (wire=test, client=20-21, hosts=19-20, vessel=20-20, api=1-1)\\n"\n' >"$fake_flotilla"
chmod 0755 "$fake_flotilla"
test "$(read_protocol_version "$fake_flotilla")" = 20
printf '#!/bin/sh\nprintf "flotilla 0.1.0 (wire=test)\\n"\n' >"$fake_flotilla"
if read_protocol_version "$fake_flotilla" >/dev/null 2>&1; then
  echo 'accepted a binary that did not report its protocol version' >&2
  exit 1
fi
rm -f "$fake_flotilla"

python3 -m unittest discover -s "$repo_root/ci/fleet-candidates" -p test_dependency_cache.py

echo 'fleet candidate workflow contract passed'
"$repo_root/ci/fleet-candidates/test-generation-validation.sh"
