#!/usr/bin/env bash
# What the installer accepts as a package, and the ways one arrives: refused generations, a
# shadowed PATH, pruning, `--from` a pushed directory, and fleet-push.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

run_installer "$generation_one" >"$test_root/install-one.out"

bad_digest="20260815T230000Z-r3-f333333333333-ccccccccccccc"
make_generation "$bad_digest" 21
python3 "$repo_root/scripts/fleet_install_test_support.py" corrupt-outer-digest "$fixture_root/$bad_digest/generation.json"
if run_installer "$bad_digest" >"$test_root/digest.out" 2>&1; then
  fail 'outer digest mismatch was accepted'
fi
test ! -e "$test_root/home/.local/opt/flotilla-fleet/releases/$bad_digest" || fail 'digest rejection published a release'

bad_manifest="20260815T231000Z-r4-f444444444444-cdddddddddddd"
make_generation "$bad_manifest" 21 linux-x86_64-gnu2.36 yes \
  bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb https://github.com/flotilla-org/mattpocock-skills.git fail
if run_installer "$bad_manifest" >"$test_root/manifest.out" 2>&1; then
  fail 'inner manifest mismatch was accepted'
fi
if grep -Fq 'incoming installer refused activation' "$test_root/manifest.out"; then
  fail 'generation installer ran before its payload passed verification'
fi
test ! -e "$test_root/home/.local/opt/flotilla-fleet/releases/$bad_manifest" || fail 'manifest rejection published a release'

# The staged skill manifest is data, so pin equality against the generation's
# sources map is the only thing tying a bundle's skills to what was promoted.
bad_skill_pin="20260815T233000Z-r6-f666666666666-cfffffffffff0"
make_generation "$bad_skill_pin" 21 linux-x86_64-gnu2.36 no "cccccccccccccccccccccccccccccccccccccccc"
if run_installer "$bad_skill_pin" >"$test_root/skill-pin.out" 2>&1; then
  fail 'skill source pin that disagrees with the generation was accepted'
fi
grep -Fq 'skill bundle source pins do not match the fleet generation' "$test_root/skill-pin.out" \
  || fail 'skill pin mismatch was refused for the wrong reason'
test ! -e "$test_root/home/.local/opt/flotilla-fleet/releases/$bad_skill_pin" || fail 'skill pin rejection published a release'

bad_platform="20260815T232000Z-r5-f555555555555-ceeeeeeeeeeee"
make_generation "$bad_platform" 21 darwin-aarch64
if run_installer "$bad_platform" >"$test_root/platform.out" 2>&1; then
  fail 'wrong-platform generation was accepted'
fi
grep -Fq 'no linux-x86_64-gnu2.36 artifact' "$test_root/platform.out" || fail 'wrong-platform error was unclear'

shadow_home="$test_root/shadow-home"
shadow_bin="$test_root/shadow-bin"
mkdir -p "$shadow_home/.config/flotilla" "$shadow_bin"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$shadow_home/.config/flotilla/fleet-reader-token"
name_fleet "$shadow_home"
printf '#!/bin/sh\nexit 0\n' >"$shadow_bin/cleat"
chmod 0755 "$shadow_bin/cleat"
if HOME="$shadow_home" PATH="$shadow_bin:$shadow_home/.local/bin:$fake_bin:$PATH" FIXTURE_ROOT="$fixture_root" \
  SHELL="$fake_bin/zsh" LOGIN_SHELL_PATH="$shadow_bin:$shadow_home/.local/bin:$fake_bin:/usr/bin:/bin" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" "$generation_one" >"$test_root/shadow.out" 2>&1; then
  fail 'PATH shadow was accepted'
fi
grep -Fq 'PATH shadows the fleet launcher for cleat' "$test_root/shadow.out" || fail 'cleat PATH shadow error was unclear'
test ! -L "$shadow_home/.local/opt/flotilla-fleet/current" || fail 'PATH shadow switched current'

# Glue: both explicit modes delegate to the active generation with retention
# and dry-run arguments. Rust tests cover process inspection and deletion.
prune_log="$test_root/prune-delegation.log"
PRUNE_LOG="$prune_log" FLEET_INSTALL_KEEP_OTHERS=0 run_installer --prune >/dev/null
PRUNE_LOG="$prune_log" FLEET_INSTALL_KEEP_OTHERS=9 run_installer --prune-dry-run >/dev/null
grep -Fq 'fleet prune --fleet-root ' "$prune_log" || fail 'prune did not delegate'
grep -Fq -- '--keep-others 0' "$prune_log" || fail 'prune lost retention argument'
grep -Fq -- '--keep-others 9 --dry-run' "$prune_log" || fail 'dry-run lost arguments'
grep -Fq '/current/bin/flotilla|' "$prune_log" || fail 'prune did not use active binary'

# --from installs a named generation from a pushed package directory laid out
# like the store. It reads no package token and never calls curl.
pushed_home="$test_root/pushed-home"
pushed_bin="$test_root/pushed-bin"
mkdir -p "$pushed_home/.config" "$pushed_bin"
name_fleet "$pushed_home"
cat >"$pushed_bin/curl" <<SH
#!/usr/bin/env bash
printf 'curl %s\n' "\$*" >>"$test_root/pushed-curl.log"
exit 7
SH
chmod 0755 "$pushed_bin/curl"
run_pushed_installer() {
  HOME="$pushed_home" XDG_CONFIG_HOME="$pushed_home/.config" \
    PATH="$pushed_home/.local/bin:$pushed_bin:$fake_bin:$PATH" SHELL="$fake_bin/zsh" \
    LOGIN_SHELL_PATH="$pushed_home/.local/bin:$fake_bin:/usr/bin:/bin" \
    SYSTEMCTL_LOG="$test_root/pushed-systemctl.log" LOGINCTL_LOG="$test_root/pushed-loginctl.log" \
    FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
    FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
    FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=30 \
    "$installer" "$@"
}
for operand in 'channel dev' 'follow dev' status rollback --prune; do
  # shellcheck disable=SC2086
  if run_pushed_installer --from "$fixture_root" $operand >"$test_root/pushed-refused.out" 2>&1; then
    fail "--from accepted $operand"
  fi
  grep -Fq -- '--from installs a named generation only' "$test_root/pushed-refused.out" \
    || fail "--from refusal of $operand was unclear"
done
if run_pushed_installer --from "$test_root/no-such-dir" "$generation_one" >"$test_root/pushed-missing-dir.out" 2>&1; then
  fail '--from accepted a missing directory'
fi
grep -Fq 'pushed package directory is missing' "$test_root/pushed-missing-dir.out" || fail 'missing --from directory was unclear'
if run_pushed_installer --from "$fixture_root" "$generation_incomplete" >"$test_root/pushed-incomplete.out" 2>&1; then
  fail '--from installed a generation without a pushed manifest'
fi
grep -Fq "generation $generation_incomplete is not complete" "$test_root/pushed-incomplete.out" \
  || fail '--from did not treat a missing manifest as incomplete'
run_pushed_installer --from "$fixture_root" "$generation_one" >"$test_root/pushed-install.out"
test "$(link_generation "$pushed_home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail '--from did not select the pushed generation'
test ! -e "$pushed_home/.config/flotilla/fleet-reader-token" || fail '--from test home unexpectedly had a token'
test ! -e "$test_root/pushed-curl.log" || fail '--from called curl'
# A pushed archive must match the manifest, exactly as a downloaded one.
pushed_corrupt="$test_root/pushed-corrupt"
mkdir -p "$pushed_corrupt"
cp -R "$fixture_root/$generation_two" "$pushed_corrupt/"
for archive in "$pushed_corrupt/$generation_two"/*.tar.gz; do printf 'tampered' >>"$archive"; done
if run_pushed_installer --from "$pushed_corrupt" "$generation_two" >"$test_root/pushed-corrupt.out" 2>&1; then
  fail '--from installed a tampered archive'
fi
grep -Eq "archive (size|digest) mismatch for $generation_two" "$test_root/pushed-corrupt.out" \
  || fail '--from did not verify the pushed archive'
test "$(link_generation "$pushed_home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'a tampered pushed archive switched current'

# fleet-push downloads once with the lab token, then installs each host over
# ssh with --from. The ssh double runs the remote command in a per-host home.
push_bin="$test_root/push-bin"
push_hosts="$test_root/push-hosts"
mkdir -p "$push_bin" "$push_hosts/box-a/.config" "$push_hosts/box-b/.config"
name_fleet "$push_hosts/box-a"
name_fleet "$push_hosts/box-b"
cat >"$push_bin/curl" <<SH
#!/usr/bin/env bash
output='' url='' header=''
while [[ \$# -gt 0 ]]; do
  case "\$1" in
    --output) output="\$2"; shift 2 ;;
    --header) header="\$2"; shift 2 ;;
    -*) shift ;;
    *) url="\$1"; shift ;;
  esac
done
grep -Fqx 'Authorization: token test-token' "\${header#@}" || exit 22
printf '%s\n' "\$url" >>"$test_root/push-curl.log"
source="$fixture_root/\${url#https://test.invalid/api/packages/lab/generic/flotilla-fleet/}"
[[ -f "\$source" ]] || exit 22
cp "\$source" "\$output"
SH
cat >"$push_bin/ssh" <<SH
#!/usr/bin/env bash
while [[ "\$1" == -* ]]; do [[ "\$1" == -o ]] && shift; shift; done
host="\$1"
shift
printf '%s\n' "\$host" >>"$test_root/push-ssh.log"
[[ "\$*" != 'uname -sm' ]] || { echo 'Linux x86_64'; exit; }
home="$push_hosts/\$host"
cd "\$home"
HOME="\$home" XDG_CONFIG_HOME="\$home/.config" \
  PATH="\$home/.local/bin:$pushed_bin:$fake_bin:\$PATH" SHELL="$fake_bin/zsh" \
  LOGIN_SHELL_PATH="\$home/.local/bin:$fake_bin:/usr/bin:/bin" \
  SYSTEMCTL_LOG="$test_root/push-systemctl.log" LOGINCTL_LOG="$test_root/push-loginctl.log" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=30 \
  bash -c "\$*"
SH
chmod 0755 "$push_bin/curl" "$push_bin/ssh"
run_push() {
  HOME="$test_root/home" PATH="$push_bin:$PATH" \
    FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages "$repo_root/scripts/fleet-push" "$@"
}
run_push "$generation_one" box-a box-b >"$test_root/push.out" 2>&1 \
  || { cat "$test_root/push.out" >&2; fail 'fleet-push failed'; }
for host in box-a box-b; do
  test "$(link_generation "$push_hosts/$host/.local/opt/flotilla-fleet/current")" = "$generation_one" \
    || fail "fleet-push did not install on $host"
  test ! -e "$push_hosts/$host/.config/flotilla/fleet-reader-token" || fail "fleet-push left a token on $host"
  test -z "$(ls -A "$push_hosts/$host/.local/opt/flotilla-fleet/incoming")" \
    || fail "fleet-push left pushed packages on $host"
done
test "$(grep -c 'generation.json$' "$test_root/push-curl.log")" -eq 1 \
  || fail 'fleet-push should download the manifest once per push'
test "$(grep -c '\.tar\.gz$' "$test_root/push-curl.log")" -eq 1 \
  || fail 'fleet-push downloaded the archive more than once for one platform'
