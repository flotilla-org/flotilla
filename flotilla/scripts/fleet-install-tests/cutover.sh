#!/usr/bin/env bash
# `--offline`, `--no-rollback`, and an installed generation crossing to a newer payload.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

# Cut-over B1: --offline installs onto a stopped host. It refuses a running daemon, validates the
# stores on disk with the candidate (never the socket), switches current and previous, records
# the roll, and starts nothing; --start then starts it, confirms health and drains cleat.
offline_home="$(fresh_home offline-home)"
offline_root="$offline_home/.local/opt/flotilla-fleet"
if DAEMON_RUNNING=1 run_in_home "$offline_home" --offline "$generation_two" >"$test_root/offline-running.out" 2>&1; then
  fail '--offline installed onto a running daemon'
fi
grep -Fq -- '--offline installs onto a stopped host, but flotillad is running' "$test_root/offline-running.out" \
  || fail '--offline did not say why it refused a running daemon'
test "$(link_generation "$offline_root/current")" = "$generation_one" || fail '--offline refusal changed the generation'

if FLEET_VALIDATE_FAIL_FOR="$generation_two" FLEET_VALIDATION_LOG="$test_root/offline-refused-validation.log" \
  run_in_home "$offline_home" --offline "$generation_two" >"$test_root/offline-refused.out" 2>&1; then
  fail '--offline ignored a stopped-store validation refusal'
fi
grep -Fq "failed stopped-store or frozen-reference validation; no generation switched" "$test_root/offline-refused.out" \
  || fail '--offline validation refusal was unclear'
test "$(link_generation "$offline_root/current")" = "$generation_one" || fail '--offline validation refusal changed the generation'
if grep -Eq -- '(^| )(start|restart) flotillad' "$offline_home.systemctl.log"; then fail '--offline refusal started the daemon'; fi

FLEET_VALIDATION_LOG="$test_root/offline-validation.log" FLEET_CHECK_LOG="$test_root/offline-check.log" \
  POST_INSTALL_LOG="$test_root/offline-post-install.log" \
  run_in_home "$offline_home" --offline "$generation_two" >"$test_root/offline.out" 2>&1 \
  || { cat "$test_root/offline.out" >&2; fail '--offline install onto a stopped host failed'; }
grep -Fq -- "--config-dir $offline_home/.config/flotilla --state-dir $offline_home/.local/state/flotilla validate --from-store --skill-sources $offline_root/releases/$generation_two/share/flotilla/skills --skill-catalog $offline_root/releases/$generation_two/share/flotilla/skills/.flotilla-skill-catalog.json" \
  "$test_root/offline-validation.log" || fail '--offline did not validate the stopped stores with the candidate'
grep -Fq -- '--from-daemon' "$test_root/offline-validation.log" && fail '--offline validated against a daemon socket'
test "$(link_generation "$offline_root/current")" = "$generation_two" || fail '--offline did not switch current'
assert_fearnought_launcher "$offline_home" "$generation_two" 'an offline install'
test "$(link_generation "$offline_root/previous")" = "$generation_one" || fail '--offline did not keep the replaced generation as previous'
if grep -Eq -- '(^| )(start|restart) flotillad' "$offline_home.systemctl.log"; then fail '--offline started the daemon unasked'; fi
test ! -e "$test_root/offline-check.log" || fail '--offline probed the health of a daemon it did not start'
test ! -e "$test_root/offline-post-install.log" || fail '--offline ran the cleat drain without a daemon'
grep -Fq "generation $generation_two is current; flotillad was not started (--offline)" "$test_root/offline.out" \
  || fail '--offline did not say the daemon stays stopped'
grep -Fq "fleet-install --offline --start --no-rollback $generation_two" "$test_root/offline.out" \
  || fail '--offline did not name how to start the installed generation'
tail -n 1 "$offline_home/.config/flotilla/fleet-rolls.log" | cut -f2,3 | grep -Fxq "$generation_two"$'\t'"$generation_one" \
  || fail '--offline did not record the roll'

if run_in_home "$offline_home" --start "$generation_two" >"$test_root/start-online.out" 2>&1; then
  fail '--start without --offline was accepted'
fi
FLEET_CHECK_LOG="$test_root/offline-start-check.log" POST_INSTALL_LOG="$test_root/offline-start-post-install.log" \
  run_in_home "$offline_home" --offline --start --no-rollback "$generation_two" >"$test_root/offline-start.out" 2>&1 \
  || { cat "$test_root/offline-start.out" >&2; fail '--offline --start failed'; }
grep -Fxq -- '--user restart flotillad.service' "$offline_home.systemctl.log" || fail '--offline --start did not start the daemon'
grep -Fq "generation $generation_two confirmed healthy" "$test_root/offline-start.out" || fail '--offline --start did not confirm health'
test -s "$test_root/offline-start-post-install.log" || fail '--offline --start did not drain cleat'
test "$(grep -c "$generation_two" "$offline_home/.config/flotilla/fleet-rolls.log")" = 1 || fail 'starting an installed generation recorded a second roll'

# Cut-over B2: with --no-rollback a failed health confirmation is reported loudly and the new
# generation stays installed and current; the previous generation is not put back, nothing is
# pruned and the cleat drain does not run. The roll is still recorded: the generation is live.
unhealthy_home="$(fresh_home unhealthy-home)"
unhealthy_root="$unhealthy_home/.local/opt/flotilla-fleet"
if FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  PRUNE_LOG="$test_root/unhealthy-no-rollback-prune.log" POST_INSTALL_LOG="$test_root/unhealthy-no-rollback-post.log" \
  run_in_home "$unhealthy_home" --no-rollback "$generation_two" >"$test_root/no-rollback.out" 2>&1; then
  fail 'an unhealthy --no-rollback install reported success'
fi
grep -Fq "UNHEALTHY: generation $generation_two failed health confirmation; automatic rollback is off (--no-rollback)" "$test_root/no-rollback.out" \
  || fail '--no-rollback did not report the failed confirmation loudly'
grep -Fq "UNHEALTHY: generation $generation_two is installed and current" "$test_root/no-rollback.out" \
  || fail '--no-rollback did not say the generation stays installed'
grep -Fq "rolled back to $generation_one" "$test_root/no-rollback.out" && fail '--no-rollback rolled back'
test "$(link_generation "$unhealthy_root/current")" = "$generation_two" || fail '--no-rollback put the previous generation back'
test "$(link_generation "$unhealthy_root/previous")" = "$generation_one" || fail '--no-rollback lost the previous generation'
test "$(grep -c -- '--user restart flotillad.service' "$unhealthy_home.systemctl.log")" = 1 \
  || fail '--no-rollback restarted the daemon more than once (a rollback restarts it again)'
test ! -e "$test_root/unhealthy-no-rollback-prune.log" || fail 'an unhealthy --no-rollback install pruned'
test ! -e "$test_root/unhealthy-no-rollback-post.log" || fail 'an unhealthy --no-rollback install ran the cleat drain'
tail -n 1 "$unhealthy_home/.config/flotilla/fleet-rolls.log" | cut -f2 | grep -Fxq "$generation_two" \
  || fail 'an unhealthy --no-rollback install was not recorded'
# The default is unchanged: without the flag the same failure restores the previous generation.
default_home="$(fresh_home default-rollback-home)"
if FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  run_in_home "$default_home" "$generation_two" >"$test_root/default-rollback.out" 2>&1; then
  fail 'an unhealthy install reported success'
fi
grep -Fq "failed health confirmation; rolled back to $generation_one" "$test_root/default-rollback.out" \
  || fail 'the default no longer rolls an unhealthy generation back'
test "$(link_generation "$default_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'the default rollback did not restore'

# An installed generation's installer (what the follower runs: current/install.sh, beside its own
# validator) installs a newer generation whose payload its validator does not know (#4862): here a
# skill manifest schema it refuses. The newer generation's own validator verifies that payload,
# once the installed validator has matched it against the newer manifest.json.
newer_validator="$test_root/newer-generation_validation.py"
sed 's/document.get("schema_version") != 5 or/document.get("schema_version") not in {5, 6} or/' \
  "$repo_root/ci/fleet-candidates/generation_validation.py" >"$newer_validator"
cmp -s "$newer_validator" "$repo_root/ci/fleet-candidates/generation_validation.py" \
  && fail 'the newer validator fixture did not change the skill schema it accepts'
generation_newer_payload="20260816T010000Z-r10-fa0a0a0a0a0a0-ca0a0a0a0a0a0"
MAKE_GENERATION_SKILL_SCHEMA=6 MAKE_GENERATION_VALIDATOR="$newer_validator" make_generation "$generation_newer_payload" 21
if python3 "$repo_root/ci/fleet-candidates/generation_validation.py" release \
  "$test_root/bundle-$generation_newer_payload/fleet-candidate-linux-x86_64-gnu2.36" \
  "$fixture_root/$generation_newer_payload/generation.json" linux-x86_64-gnu2.36 >/dev/null 2>&1; then
  fail "the installed validator accepts the newer generation's payload, so the crossing proves nothing"
fi
crossing_home="$(fresh_home crossing-home)"
crossing_root="$crossing_home/.local/opt/flotilla-fleet"
SHELL="$fake_bin/zsh" HOME="$crossing_home" XDG_CONFIG_HOME="$crossing_home/.config" \
  PATH="$crossing_home/.local/bin:$fake_bin:$PATH" LOGIN_SHELL_PATH="$crossing_home/.local/bin:$fake_bin:/usr/bin:/bin" \
  FIXTURE_ROOT="$fixture_root" SYSTEMCTL_LOG="$crossing_home.systemctl.log" LOGINCTL_LOG="$crossing_home.loginctl.log" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$crossing_root/current/install.sh" "$generation_newer_payload" >"$test_root/crossing.out" 2>&1 \
  || { cat "$test_root/crossing.out" >&2; fail "the installed generation's installer refused a newer payload its own validator does not know"; }
test "$(link_generation "$crossing_root/current")" = "$generation_newer_payload" \
  || fail 'the crossing did not select the newer generation'

# The incoming validator runs only once it matches the incoming manifest.json.
generation_stray_validator="20260816T011000Z-r11-fb0b0b0b0b0b0-cb0b0b0b0b0b0"
make_generation "$generation_stray_validator" 21 linux-x86_64-gnu2.36 validator
if run_in_home "$crossing_home" "$generation_stray_validator" >"$test_root/stray-validator.out" 2>&1; then
  fail 'an incoming validator that disagrees with its manifest was run'
fi
grep -Fq "incoming generation's validator does not match its manifest" "$test_root/stray-validator.out" \
  || fail 'an incoming validator mismatch was refused for the wrong reason'
test ! -e "$crossing_root/releases/$generation_stray_validator" || fail 'an incoming validator mismatch published a release'
