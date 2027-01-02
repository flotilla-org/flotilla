#!/usr/bin/env bash
# A Linux host: install, reinstall, upgrade, health rollback, direction guard, custom paths.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

status_home="$test_root/status-home"
mkdir -p "$status_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$status_home/.config/flotilla/fleet-reader-token"
name_fleet "$status_home"
HOME="$status_home" PATH="$status_home/.local/bin:$fake_bin:$PATH" FIXTURE_ROOT="$fixture_root" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" status >"$test_root/fresh-status.out"
test ! -e "$status_home/.local/opt/flotilla-fleet" || fail 'status mutated the install root'
grep -Fq 'fleet:   unavailable (daemon not running)' "$test_root/fresh-status.out" \
  || fail 'status did not degrade gracefully without a daemon'

login_path_home="$test_root/login-path-home"
mkdir -p "$login_path_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$login_path_home/.config/flotilla/fleet-reader-token"
name_fleet "$login_path_home"
if HOME="$login_path_home" PATH="$login_path_home/.local/bin:$fake_bin:$PATH" SHELL="$fake_bin/zsh" \
  LOGIN_SHELL_PATH="$fake_bin:/usr/bin:/bin" FIXTURE_ROOT="$fixture_root" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" "$generation_one" >"$test_root/login-path.out" 2>&1; then
  fail 'inline PATH masked a missing login-shell PATH entry'
fi
grep -Fq 'not reachable through the login shell' "$test_root/login-path.out" \
  || fail 'login-shell PATH failure was unclear'
grep -Fq '~/.zshenv' "$test_root/login-path.out" || fail 'zsh PATH failure omitted ~/.zshenv'

first_install_home="$test_root/first-install-home"
mkdir -p "$first_install_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$first_install_home/.config/flotilla/fleet-reader-token"

# A host that names no fleet is refused by the missing key and nothing is switched: the installer
# does not know which fleet it is of. A key of the same name in a table is not it.
for named in '' $'[relay]\nfleet = "lab"\n'; do
  printf '%s' "$named" >"$first_install_home/.config/flotilla/daemon.toml"
  if run_in_home "$first_install_home" "$generation_one" >"$test_root/unnamed-fleet.out" 2>&1; then
    fail 'a host that names no fleet was installed'
  fi
  grep -Fq "$first_install_home/.config/flotilla/daemon.toml has no \`fleet\` key" "$test_root/unnamed-fleet.out" \
    || fail 'the refusal did not name the missing key'
  test "$(cat "$first_install_home/.config/flotilla/daemon.toml")" = "${named%$'\n'}" || fail 'the refusal changed daemon.toml'
  test ! -e "$first_install_home/.local/opt/flotilla-fleet/current" || fail 'the refusal switched a generation'
done

name_fleet "$first_install_home"
HOME="$first_install_home" PATH="$first_install_home/.local/bin:$fake_bin:$PATH" FIXTURE_ROOT="$fixture_root" \
  XDG_CONFIG_HOME="$first_install_home/.config" SHELL="$fake_bin/zsh" \
  LOGIN_SHELL_PATH="$first_install_home/.local/bin:$fake_bin:/usr/bin:/bin" \
  SYSTEMCTL_LOG="$test_root/first-install-systemctl.log" LOGINCTL_LOG="$test_root/first-install-loginctl.log" \
  DAEMON_RUNNING=1 STOP_FAIL=1 \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" "$generation_one" >"$test_root/first-install-failed.out" 2>&1 \
  && fail 'first install ignored a failed staged daemon stop'
first_install_cli="$first_install_home/.local/opt/flotilla-fleet/releases/$generation_one/bin/flotilla"
grep -Fq "run \`$first_install_cli daemon stop\`, then retry" "$test_root/first-install-failed.out" \
  || fail 'first install daemon refusal did not name its staged CLI'
test -x "$first_install_cli" || fail 'first install daemon refusal named a non-executable CLI'
HOME="$first_install_home" PATH="$first_install_home/.local/bin:$fake_bin:$PATH" FIXTURE_ROOT="$fixture_root" \
  XDG_CONFIG_HOME="$first_install_home/.config" SHELL="$fake_bin/zsh" \
  LOGIN_SHELL_PATH="$first_install_home/.local/bin:$fake_bin:/usr/bin:/bin" \
  SYSTEMCTL_LOG="$test_root/first-install-systemctl.log" LOGINCTL_LOG="$test_root/first-install-loginctl.log" \
  DAEMON_RUNNING=1 STOP_FAIL=0 \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" "$generation_one" >"$test_root/first-install-retry.out"
grep -Fq 'daemon stop requested' "$test_root/first-install-retry.out" || fail 'first-install retry did not stop the daemon with its staged CLI'
test "$(link_generation "$first_install_home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'first-install retry did not select the generation'

# A host bootstrapped by hand holds a copy of the installer in its bin directory.
mkdir -p "$test_root/home/.local/bin"
cp "$installer" "$test_root/home/.local/bin/fleet-install"
# Successful health confirmation delegates pruning with default K=3.
prune_install_log="$test_root/prune-install.log"
FLEET_CHECK_LOG="$test_root/check.log" PRUNE_LOG="$prune_install_log" run_installer "$generation_one" >"$test_root/install-one.out"
grep -Fq -- '--keep-others 3' "$prune_install_log" || fail 'healthy install did not delegate default retention'
if grep -Fq 'handing off activation' "$test_root/install-one.out"; then
  fail 'fresh install handed activation to the incoming installer'
fi
grep -Fq "generation $generation_one confirmed healthy" "$test_root/install-one.out" \
  || fail 'healthy Linux install was not confirmed'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'exact generation was not selected'
grep -Fq -- "--socket $test_root/home/.config/flotilla/run/flotilla.sock fleet check|1" "$test_root/check.log" || fail 'confirmation did not delegate exact local readiness'
# Installing a generation runs no canary.
test ! -e "$FLEET_CANARY_LOG" || fail "an install ran the canary: $(cat "$FLEET_CANARY_LOG")"

# Failed health confirmation never prunes even when K=0.
if FLEET_INSTALL_KEEP_OTHERS=0 FLEET_HEALTH_FAIL_FOR="$generation_one" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  PRUNE_LOG="$test_root/unhealthy-prune.log" run_installer "$generation_one" >"$test_root/no-previous.out" 2>&1; then
  fail 'unhealthy reinstall without a previous generation was accepted'
fi
grep -Fq "generation $generation_one failed health confirmation and no healthy previous generation could be restored" \
  "$test_root/no-previous.out" || fail 'unhealthy reinstall without a rollback target was not reported clearly'
test ! -L "$test_root/home/.local/opt/flotilla-fleet/previous" \
  || fail 'unhealthy reinstall created a self-referential previous generation'
test ! -e "$test_root/unhealthy-prune.log" || fail 'unhealthy install delegated pruning'
# A pruning failure is reported, but the healthy installation still succeeds.
PRUNE_EXIT=1 run_installer "$generation_one" >"$test_root/prune-failure-install.out" 2>&1
grep -Fq 'healthy installation remains active' "$test_root/prune-failure-install.out" || fail 'prune failure was not reported'
run_installer "$generation_one" >/dev/null
test -x "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_one/bin/flotilla" || fail 'candidate binaries were not staged'
test ! -w "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_one/manifest.json" || fail 'selected generation is writable'
test "$(file_mode "$test_root/home/.local/bin")" = 755 || fail 'launcher directory was not created with mode 755'
# A directory made after the credential download without an explicit mode follows the caller's
# umask, whatever it is; the credential's umask 077 must not reach it.
test "$(file_mode "$test_root/home/.config/systemd/user")" = "$(printf '%o' $((0777 & ~0$(umask))))" \
  || fail 'credential umask leaked into later installer writes'
for name in flotilla flotillad cleat; do
  grep -Fq '# managed by fleet-install' "$test_root/home/.local/bin/$name" || fail "missing stable $name launcher"
done
assert_fearnought_launcher "$test_root/home" "$generation_one" 'a first install'
grep -Fxq "exec $test_root/home/.local/opt/flotilla-fleet/current/install.sh \"\$@\"" "$test_root/home/.local/bin/fleet-install" \
  || fail "fleet-install in the bin directory does not run the current generation's installer"
unit="$test_root/home/.config/systemd/user/flotillad.service"
test -f "$unit" || fail 'systemd user unit was not installed'
grep -Fxq 'ExecStart="%h/.local/opt/flotilla-fleet/current/bin/flotillad" --timeout 0 --config-dir="%h/.config/flotilla" --state-dir="%h/.local/state/flotilla" --socket="%h/.config/flotilla/run/flotilla.sock"' "$unit" \
  || fail 'systemd user unit does not run the declared daemon identity without an idle timeout'
grep -Fxq 'Environment="PATH=%h/.local/bin:%h/.cargo/bin:/usr/local/bin:/usr/bin:/bin"' "$unit" \
  || fail 'systemd user unit does not expose the fleet binary PATH'
grep -Fxq 'Environment="FLOTILLA_SKILLS_DIR=%h/.local/opt/flotilla-fleet/current/share/flotilla/skills"' "$unit" \
  || fail 'systemd user unit does not select the generation-pinned skills'
grep -Fxq 'Environment="FLOTILLA_CODEX_HOME_TEMPLATE=%h/.local/opt/flotilla-fleet/current/share/flotilla/codex-home"' "$unit" \
  || fail 'systemd user unit does not select the generation-pinned Codex home template'
grep -Fxq 'Restart=always' "$unit" || fail 'systemd user unit does not always restart'
grep -Fxq 'RestartSec=5' "$unit" || fail 'systemd user unit does not delay restarts'
grep -Fxq -- '--user daemon-reload' "$test_root/systemctl.log" || fail 'systemd user manager was not reloaded'
grep -Fxq -- '--user enable flotillad.service' "$test_root/systemctl.log" || fail 'systemd user unit was not enabled'
grep -Fxq -- '--user restart flotillad.service' "$test_root/systemctl.log" || fail 'systemd user unit was not started'

# Tender is unhealthy: the install is reported, and flotillad's generation is not rolled back for it.
: >"$test_root/tender-down.log"
if TENDER_IDENTITY_FAIL=1 TENDER_CONFIRM_TIMEOUT_SECONDS=1 run_installer "$generation_one" >"$test_root/tender-down.out" 2>&1; then
  fail 'an installation whose tender does not answer succeeded'
fi
grep -Fq 'tender identity' "$test_root/tender-down.out" || fail 'tender health failure was not reported'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'tender health failure rolled flotillad back'
tender_unit="$test_root/home/.config/systemd/user/tender.service"
test -f "$tender_unit" || fail 'tender systemd user unit was not installed'
grep -Fxq 'ExecStart="%h/.local/opt/flotilla-fleet/current/bin/tender" serve' "$tender_unit" \
  || fail 'tender systemd user unit does not run `tender serve`'
grep -Fxq 'Restart=always' "$tender_unit" || fail 'tender systemd user unit does not always restart'
if grep -Eq 'TENDER_ROOT|XDG_(STATE|CONFIG)_HOME' "$tender_unit"; then fail 'tender unit relocates Tender state'; fi
grep -Fxq -- '--user enable tender.service' "$test_root/systemctl.log" || fail 'tender systemd user unit was not enabled'
grep -Fxq -- '--user restart tender.service' "$test_root/systemctl.log" || fail 'tender systemd user unit was not restarted'
grep -Fq '# managed by fleet-install' "$test_root/home/.local/bin/tender" || fail 'missing stable tender launcher'
test "$(grep -c '^identity ' "$test_root/tender.log")" -ge 1 || fail 'tender health was not checked'
grep -Eq '^enable-linger .+$' "$test_root/loginctl.log" || fail 'systemd lingering was not enabled'

: >"$test_root/systemctl.log"
SYSTEMD_UNIT_DISABLED=true run_installer "$generation_one" >"$test_root/linux-dev-mode-install.out"
grep -Fq 'preserving flotillad dev mode' "$test_root/linux-dev-mode-install.out" \
  || fail 'Linux install did not report preserved dev mode'
if grep -Eq -- '^--user (enable|restart) flotillad\.service$' "$test_root/systemctl.log"; then
  fail 'Linux install enabled or restarted the fleet unit while dev mode was active'
fi
# Tender has its own disabled flag: flotillad's dev mode neither stops it nor leaves it down.
grep -Fxq -- '--user restart tender.service' "$test_root/systemctl.log" \
  || fail 'Linux dev-mode install did not restart tender'
grep -Fq 'tender answers identity' "$test_root/linux-dev-mode-install.out" \
  || fail 'Linux dev-mode install did not confirm tender health'

status="$(run_installer status 2>"$test_root/status.err")"
grep -Fq "current: $generation_one (peer protocol 20)" <<<"$status" || fail 'status omitted current manifest protocol'
grep -Fq 'channel:' <<<"$status" && fail 'status named a channel on a host that installs from none'
grep -Fq 'fleet:   unavailable (daemon not running)' <<<"$status" || fail 'status did not report unavailable fleet spread'

# The binary owns grouping and response validation; the shell only delegates.
fleet_spread=$'fleet wire generations:\n  generation-fixture: host-fixture (local)'
fleet_status="$(DAEMON_RUNNING=1 FLEET_SPREAD_TEXT="$fleet_spread" FLEET_SPREAD_LOG="$test_root/spread.log" run_installer status 2>"$test_root/fleet-status.err")"
grep -Fq "$fleet_spread" <<<"$fleet_status" || fail 'status omitted the binary generation report'
grep -Fq -- "--socket $test_root/home/.config/flotilla/run/flotilla.sock fleet spread" "$test_root/spread.log" || fail 'status did not delegate spread to the local socket'
unreachable_status="$(DAEMON_RUNNING=1 run_installer status 2>"$test_root/unreachable-status.err")"
grep -Fq 'fleet:   unavailable (daemon query failed)' <<<"$unreachable_status" || fail 'status did not degrade gracefully when the binary query failed'

if run_installer "$generation_incomplete" >"$test_root/incomplete-exact.out" 2>&1; then
  fail 'an explicitly requested incomplete generation was accepted'
fi
grep -Fq "generation $generation_incomplete is not complete for linux-x86_64-gnu2.36" \
  "$test_root/incomplete-exact.out" || fail 'incomplete exact-generation error was unclear'


before_manifest="$(file_sha256 "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_one/manifest.json")"
printf '# managed by fleet-install\nstale unit\n' >"$unit"
: >"$test_root/systemctl.log"
run_installer "$generation_one" >/dev/null
after_manifest="$(file_sha256 "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_one/manifest.json")"
[[ "$before_manifest" == "$after_manifest" ]] || fail 'exact-generation reinstall mutated the release'
grep -Fxq 'ExecStart="%h/.local/opt/flotilla-fleet/current/bin/flotillad" --timeout 0 --config-dir="%h/.config/flotilla" --state-dir="%h/.local/state/flotilla" --socket="%h/.config/flotilla/run/flotilla.sock"' "$unit" \
  || fail 'exact-generation reinstall did not refresh the systemd user unit'
test "$(grep -Fxc -- '--user daemon-reload' "$test_root/systemctl.log")" = 1 \
  || fail 'unit refresh did not reload the systemd user manager exactly once'
test "$(grep -Fxc -- '--user restart flotillad.service' "$test_root/systemctl.log")" = 1 \
  || fail 'unit refresh did not restart flotillad exactly once'
test "$(grep -Ec '^enable-linger ' "$test_root/loginctl.log")" = 1 \
  || fail 'reinstall with linger already enabled must not re-attempt enable-linger'

ln -s "$$-active-test-owner" "$test_root/home/.local/opt/flotilla-fleet/.install.lock"
if run_installer "$generation_one" >"$test_root/locked.out" 2>&1; then
  fail 'concurrent mutation lock was ignored'
fi
rm "$test_root/home/.local/opt/flotilla-fleet/.install.lock"
grep -Fq 'another fleet-install mutation is already running' "$test_root/locked.out" || fail 'concurrent mutation error was unclear'

ln -s '999999999-stale-test-owner' "$test_root/home/.local/opt/flotilla-fleet/.install.lock"
run_installer "$generation_one" >"$test_root/stale-lock.out"
test ! -L "$test_root/home/.local/opt/flotilla-fleet/.install.lock" || fail 'stale install lock was not reclaimed'

if FAIL_ARTIFACT_FOR="$generation_two" run_installer "$generation_two" >"$test_root/interrupted.out" 2>&1; then
  fail 'interrupted download was accepted'
fi
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'interrupted download switched current'
test ! -e "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_two" || fail 'interrupted download published a release'

if run_installer "$generation_handoff_failure" >"$test_root/handoff-failure.out" 2>&1; then
  fail 'incoming installer failure was accepted'
fi
grep -Fq "handing off activation to generation $generation_handoff_failure installer" "$test_root/handoff-failure.out" \
  || fail 'upgrade did not execute the incoming generation installer'
grep -Fq 'incoming installer refused activation' "$test_root/handoff-failure.out" \
  || fail 'incoming installer failure was not reported'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'handoff failure switched current'
"$test_root/home/.local/opt/flotilla-fleet/current/bin/flotilla" --socket "$test_root/home/.config/flotilla/run/flotilla.sock" fleet check >/dev/null \
  || fail 'handoff failure did not leave the old generation restartable'

if FLEET_VALIDATION_LOG="$test_root/frozen-arguments.log" FLEET_INSTALL_SKILL_PROBE_TOKENS="$test_root/probe-tokens.json" FLEET_VALIDATE_FAIL_FOR="$generation_two" run_installer "$generation_two" >"$test_root/validation.out" 2>&1; then
  fail 'candidate with incompatible stored records was installed'
fi
# The activation gate receives the candidate supply, never current-generation
# skills, and forwards the operator's explicit credential probe map.
for expected in --skill-sources --skill-catalog --skill-probe-tokens "$test_root/probe-tokens.json"; do
  grep -Fxq -- "$expected" "$test_root/frozen-arguments.log" || fail "missing frozen-reference argument: $expected"
done
grep -Fxq "$test_root/home/.local/opt/flotilla-fleet/releases/$generation_two/share/flotilla/skills" "$test_root/frozen-arguments.log" \
  || fail 'frozen-reference gate did not use candidate skill supply'
grep -Fq 'failed live-store or frozen-reference validation' "$test_root/validation.out" \
  || fail 'candidate validation failure was not reported'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'candidate validation failure switched current'

# A candidate that would refuse this host's configuration at start fails the gate while the old
# daemon still runs: nothing is stopped, restarted or switched.
: >"$test_root/systemctl.log"
if FLEET_CONFIG_REFUSED_FOR="$generation_two" run_installer "$generation_two" >"$test_root/config-refusal.out" 2>&1; then
  fail 'candidate refusing the host configuration was installed'
fi
grep -Fq "checking this host's daemon configuration with candidate generation $generation_two" "$test_root/config-refusal.out" \
  || fail 'config check was not shown'
grep -Fq 'duplicate environment provider instance docker' "$test_root/config-refusal.out" \
  || fail 'config refusal was not reported'
! grep -Fq 'daemon stop requested' "$test_root/config-refusal.out" || fail 'config refusal stopped the old daemon'
! grep -Fxq -- '--user restart flotillad.service' "$test_root/systemctl.log" || fail 'config refusal restarted flotillad'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'config refusal switched current'

if DAEMON_RUNNING=1 STOP_FAIL=1 run_installer "$generation_two" >"$test_root/daemon.out" 2>&1; then
  fail 'daemon stop refusal was ignored'
fi
grep -Fq 'flotilla daemon stop' "$test_root/daemon.out" || fail 'daemon refusal omitted recovery instruction'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'failed daemon preflight switched current'

: >"$test_root/systemctl.log"
if POST_INSTALL_LOG="$test_root/unhealthy-post-install.log" FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  run_installer "$generation_two" >"$test_root/health-rollback.out" 2>&1; then
  fail 'unhealthy Linux generation was accepted'
fi
grep -Fq 'fixture readiness failure' "$test_root/health-rollback.out" || fail 'health refusal diagnostic was not retained'
test ! -e "$test_root/unhealthy-post-install.log" || fail 'post-install ran before health confirmation'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'unhealthy Linux generation did not roll current back'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/previous")" = "$generation_two" \
  || fail 'unhealthy Linux generation was not retained as previous'
test "$(grep -Fxc -- '--user restart flotillad.service' "$test_root/systemctl.log")" = 2 \
  || fail 'Linux health failure did not restart the candidate and restored daemon'
grep -Fq "generation $generation_two failed health confirmation; rolled back to $generation_one" \
  "$test_root/health-rollback.out" || fail 'Linux automatic rollback was not reported loudly'
assert_fearnought_launcher "$test_root/home" "$generation_one" 'an automatic rollback'

: >"$test_root/systemctl.log"
FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=2 \
  run_installer "$generation_two" >"$test_root/interrupted-confirmation.out" 2>&1 &
interrupted_installer_pid=$!
# Up to 30 s: on a loaded runner (Buck runs a test per core) the
# candidate was not yet selected after 5 s.
for _ in {1..300}; do
  if [[ "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" == "$generation_two" ]] \
    && grep -Fxq -- '--user restart flotillad.service' "$test_root/systemctl.log"; then
    break
  fi
  sleep 0.1
done
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_two" \
  || fail 'interrupted-confirmation test never selected the candidate'
grep -Fxq -- '--user restart flotillad.service' "$test_root/systemctl.log" \
  || fail 'interrupted-confirmation test did not start the candidate daemon'
confirmation_token="$(awk -F= '$1 == "token" { print $2 }' "$test_root/home/.local/opt/flotilla-fleet/.pending-confirmation")"
confirmation_installer_pid="${confirmation_token%%-*}"
[[ "$confirmation_installer_pid" =~ ^[0-9]+$ ]] || fail 'interrupted-confirmation test could not identify the installer process'
kill "$confirmation_installer_pid"
wait "$interrupted_installer_pid" 2>/dev/null || true
for _ in {1..50}; do
  if [[ "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" == "$generation_one" ]] \
    && [[ "$(grep -Fxc -- '--user restart flotillad.service' "$test_root/systemctl.log" || true)" == 2 ]]; then
    break
  fi
  sleep 0.1
done
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'detached health watchdog did not roll back after the installer exited'
test "$(grep -Fxc -- '--user restart flotillad.service' "$test_root/systemctl.log")" = 2 \
  || fail 'detached Linux watchdog did not restart the candidate and restored daemon'
orphan_confirmation_log=""
for _ in {1..50}; do
  for candidate_log in "$test_root/home/.local/opt/flotilla-fleet"/.confirmation.*.log; do
    [[ -f "$candidate_log.done" ]] || continue
    if grep -Fq "generation $generation_two failed health confirmation; rolled back to $generation_one" "$candidate_log"; then
      orphan_confirmation_log="$candidate_log"
      break 2
    fi
  done
  sleep 0.1
done
[[ -n "$orphan_confirmation_log" ]] || fail 'detached watchdog did not retain a completed rollback audit log'

# The launcher an installer wrote for the vessel agent before it shipped packed (#6186).
printf '#!/usr/bin/env bash\n# managed by fleet-install\nexec true\n' >"$test_root/home/.local/bin/drydock-agent"
POST_INSTALL_LOG="$test_root/post-install.log" DAEMON_RUNNING=1 STOP_FAIL=0 run_installer "$generation_two" >"$test_root/upgrade.out"
test ! -e "$test_root/home/.local/bin/drydock-agent" || fail 'an upgrade left the packed vessel agent on PATH'
grep -Fq "handing off activation to generation $generation_two installer" "$test_root/upgrade.out" \
  || fail 'upgrade did not adopt the incoming generation installer'
grep -Fq "generation $generation_two confirmed healthy" "$test_root/upgrade.out" \
  || fail 'healthy Linux upgrade was not confirmed'
compgen -G "$test_root/home/.local/opt/flotilla-fleet/.confirmation.*.log" >/dev/null \
  && fail 'completed health watchdog left a confirmation log behind'
assert_fearnought_launcher "$test_root/home" "$generation_two" 'an upgrade'
grep -Fq "$generation_one -> $generation_two" "$test_root/upgrade.out" || fail 'upgrade did not print the exact transition'
grep -Fq 'daemon stop requested' "$test_root/upgrade.out" || fail 'running daemon was not stopped before switching'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_two" || fail 'upgrade did not select the requested generation'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/previous")" = "$generation_one" || fail 'switch did not record previous generation'
if leftover_work_dirs="$(compgen -G "$test_root/home/.local/opt/flotilla-fleet/.fleet-install.*")"; then
  fail "successful upgrade left fleet-install work directories behind: $leftover_work_dirs"
fi

# The roll calls the incoming CLI after confirmation and surfaces its report.
expected_post_install="$test_root/home/.local/opt/flotilla-fleet/releases/$generation_two/bin/flotilla"
grep -Fq "$expected_post_install|--socket $test_root/home/.config/flotilla/run/flotilla.sock --json fleet post-install --cleat-bin $test_root/home/.local/opt/flotilla-fleet/releases/$generation_two/bin/cleat --generation $generation_two --diagnostics-dir $test_root/home/.local/opt/flotilla-fleet/diagnostics" "$test_root/post-install.log" \
  || fail 'roll did not invoke the incoming post-install binary with its cleat and diagnostics paths'
grep -Fq 'post-install fixture report' "$test_root/upgrade.out" || fail 'post-install report was swallowed'
# The managed launcher's `flotilla table` finds the generation's sibling and its build check passes.
grep -Fxq 'fleet-install: flotilla table runs flotilla-table of build 222222222222' "$test_root/upgrade.out" \
  || fail 'roll did not check the generation sibling through the launcher'
# Post-install failure cannot undo the confirmed incoming generation.
if POST_INSTALL_EXIT=7 run_installer "$generation_two" >"$test_root/post-install-failed.out" 2>&1; then
  fail 'post-install failure was swallowed'
fi
grep -Fq 'post-install fixture report' "$test_root/post-install-failed.out" || fail 'failed post-install report was swallowed'
grep -Fq 'remains active' "$test_root/post-install-failed.out" || fail 'post-install failure omitted recovery state'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_two" || fail 'post-install failure rolled back'
# A sibling of another build is refused by name and leaves the healthy generation active.
if FAKE_SIBLING_BUILD=000000000000 run_installer "$generation_two" >"$test_root/sibling-build.out" 2>&1; then
  fail 'a sibling of another build passed the install check'
fi
grep -Fq 'flotilla is build 222222222222 but flotilla-table beside it is build 000000000000' "$test_root/sibling-build.out" \
  || fail 'sibling build refusal was not reported'
grep -Fq "generation $generation_two remains active" "$test_root/sibling-build.out" || fail 'sibling refusal omitted recovery state'

# A `fearnought` of the user's own is neither replaced nor a reason to fail an install.
own_fearnought="$test_root/home/.local/bin/fearnought"
printf '#!/bin/sh\necho own\n' >"$own_fearnought"
chmod 0755 "$own_fearnought"
run_installer "$generation_two" >"$test_root/own-fearnought.out" 2>&1 || fail 'an unmanaged fearnought failed the install'
test "$("$own_fearnought")" = own || fail 'an install replaced an unmanaged fearnought'
grep -Fq "left the unmanaged $own_fearnought in place" "$test_root/own-fearnought.out" || fail 'an unmanaged fearnought was not reported'
rm "$own_fearnought"
run_installer "$generation_two" >/dev/null
assert_fearnought_launcher "$test_root/home" "$generation_two" 'a reinstall'

# A launcher that cannot be written is a warning: the automatic rollback still ends with the restored
# generation's daemon restarted and confirmed.
: >"$test_root/systemctl.log"
if FAIL_FEARNOUGHT_LAUNCHER=1 FLEET_HEALTH_FAIL_FOR="$generation_one" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  run_installer "$generation_one" >"$test_root/unwritable-launcher.out" 2>&1; then
  fail 'an unhealthy generation was accepted'
fi
grep -Fq "could not write $own_fearnought" "$test_root/unwritable-launcher.out" || fail 'an unwritable launcher was not reported'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_two" \
  || fail 'an unwritable launcher stopped the automatic rollback'
test "$(grep -Fxc -- '--user restart flotillad.service' "$test_root/systemctl.log")" = 2 \
  || fail 'an unwritable launcher left the restored daemon not restarted'
grep -Fq "generation $generation_one failed health confirmation; rolled back to $generation_two" \
  "$test_root/unwritable-launcher.out" || fail 'an unwritable launcher kept the automatic rollback from finishing'
run_installer "$generation_two" >/dev/null
assert_fearnought_launcher "$test_root/home" "$generation_two" 'an install after an unwritable launcher'
# Keeps generation two after an update whose daemon answers with $2, exiting $1.
attention_keeps_the_update() {
  run_installer "$generation_one" >/dev/null
  FLEET_CHECK_EXIT="$1" FLEET_CHECK_CHARTER="$2" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
    run_installer "$generation_two" >"$test_root/charter-attention.out" 2>&1 || fail "an update was refused for: $2"
  test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_two" || fail "an update was rolled back for: $2"
  grep -Fq "generation $generation_two confirmed healthy" "$test_root/charter-attention.out" || fail "an update was not confirmed for: $2"
  grep -Fxq "fleet-install: ATTENTION: generation $generation_two stays installed, but this host needs attention: $2" \
    "$test_root/charter-attention.out" || fail "an update did not report: $2"
}
# A charter refused before the update, and still.
attention_keeps_the_update 3 'charter refused: ManifestRoot/manifest-1: fleet.yaml: bad'
# A charter whose source is unreachable during the update.
attention_keeps_the_update 0 'charter not fetched: ManifestRoot/manifest-1: charter source not fetched: no route to host'
# A program its projects need is not installed.
attention_keeps_the_update 3 'program missing: cannot run `gh`: No such file or directory (os error 2); needed by project fleet'

run_installer rollback >"$test_root/rollback.out"
assert_fearnought_launcher "$test_root/home" "$generation_one" 'a rollback'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'rollback did not restore previous generation'
test "$(link_generation "$test_root/home/.local/opt/flotilla-fleet/previous")" = "$generation_two" || fail 'rollback did not retain displaced generation'
# The previous generation's siblings come back with it: generation one predates them.
test ! -e "$test_root/home/.local/opt/flotilla-fleet/current/bin/flotilla-table" || fail 'rollback kept the newer sibling'
if grep -Fq 'runs flotilla-' "$test_root/rollback.out"; then fail 'rollback checked a sibling the previous generation lacks'; fi

roll_log="$test_root/home/.config/flotilla/fleet-rolls.log"
current_link="$test_root/home/.local/opt/flotilla-fleet/current"
commit_one="$(printf '1%.0s' $(seq 40))"
commit_two="222222222222$(printf '1%.0s' $(seq 28))"
last_roll() { tail -n 1 "$roll_log"; }
roll_field() { last_roll | cut -f"$1"; }
test "$(roll_field 2)" = "$generation_one" || fail 'rollback command was not recorded'
test "$(roll_field 3)" = "$generation_two" || fail 'rollback record omitted the replaced generation'
grep -Fq "generation $generation_one confirmed healthy" "$test_root/rollback.out" || fail 'rollback did not confirm the daemon healthy'
# A rollback onto a daemon that fails the install's health check exits non-zero, naming it (#5116).
if FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  run_installer rollback >"$test_root/unhealthy-rollback.out" 2>&1; then
  fail 'rollback reported success over an unhealthy daemon'
fi
grep -Fq 'fixture readiness failure' "$test_root/unhealthy-rollback.out" || fail 'unhealthy rollback did not keep the health refusal'
grep -Fq "UNHEALTHY: rolled back to generation $generation_two, but its flotillad failed health confirmation" \
  "$test_root/unhealthy-rollback.out" || fail 'unhealthy rollback did not name what failed'
test "$(link_generation "$current_link")" = "$generation_two" || fail 'unhealthy rollback did not leave its target current'
run_installer rollback >/dev/null || fail 'healthy rollback after an unhealthy one failed'
test "$(link_generation "$current_link")" = "$generation_one" || fail 'healthy rollback did not restore generation one'

printf '%s\n%s\n' "$commit_one" "$commit_two" >"$test_root/order-forward"
FAKE_GIT_ORDER="$test_root/order-forward" run_installer "$generation_two" >"$test_root/roll-forward.out" 2>&1 \
  || { cat "$test_root/roll-forward.out" >&2; fail 'a descendant install needed a flag'; }
head -n 1 "$test_root/roll-forward.out" | grep -Fxq 'flotilla 11111111 -> 22222222 (1 commit ahead)' \
  || fail 'install did not lead with the flotilla comparison'
test "$(link_generation "$current_link")" = "$generation_two" || fail 'descendant install did not activate'
test "$(roll_field 2)" = "$generation_two" && test "$(roll_field 3)" = "$generation_one" \
  || fail 'install did not record the generation it replaced'
test "$(roll_field 4)" = "$commit_two" || fail 'install did not record the flotilla commit'
test -n "$(roll_field 5)" || fail 'install did not record the cleat commit'
test "$(roll_field 6)" = "$(id -un)" || fail 'install did not record who installed it'
test -z "$(roll_field 7)" || fail 'a forward install recorded a rollback reason'

rolls_before="$(wc -l <"$roll_log")"
if FAKE_GIT_ORDER="$test_root/order-forward" run_installer "$generation_one" >"$test_root/roll-refused.out" 2>&1; then
  fail 'a non-descendant install was accepted'
fi
head -n 1 "$test_root/roll-refused.out" | grep -Fxq 'flotilla 22222222 -> 11111111 (ROLLBACK: 1 commit behind live r2)' \
  || fail 'refusal did not lead with the ROLLBACK comparison'
grep -Fq 'refused: pass --rollback --reason "<why>" to install an older generation' "$test_root/roll-refused.out" \
  || fail 'refusal did not say how to roll back deliberately'
grep -Fq "$generation_one" "$test_root/roll-refused.out" && grep -Fq "$generation_two" "$test_root/roll-refused.out" \
  && grep -Fq "$commit_one" "$test_root/roll-refused.out" && grep -Fq "$commit_two" "$test_root/roll-refused.out" \
  || fail 'refusal did not name both generations and commits'
test "$(link_generation "$current_link")" = "$generation_two" || fail 'a refused install changed the live generation'
test "$(wc -l <"$roll_log")" = "$rolls_before" || fail 'a refused install was recorded'

if FAKE_GIT_ORDER="$test_root/order-forward" run_installer --rollback "$generation_one" >/dev/null 2>&1; then
  fail '--rollback without a reason was accepted'
fi
FAKE_GIT_ORDER="$test_root/order-forward" run_installer --rollback --reason $'tab\tbroke it' "$generation_one" >"$test_root/roll-accepted.out" 2>&1 \
  || { cat "$test_root/roll-accepted.out" >&2; fail '--rollback with a reason was refused'; }
test "$(link_generation "$current_link")" = "$generation_one" || fail 'accepted rollback did not activate'
test "$(roll_field 7)" = 'tab broke it' || fail 'rollback reason was not recorded'
test "$(roll_field 3)" = "$generation_two" || fail 'rollback record omitted the replaced generation'
test "$(last_roll | awk -F'\t' '{print NF}')" = 7 || fail 'roll record is not seven fields'

if FAKE_GIT_ORDER="$test_root/order-forward" run_installer --rollback --reason x rollback >/dev/null 2>&1; then
  fail '--rollback was accepted with the rollback subcommand'
fi

live_metadata="$test_root/home/.local/opt/flotilla-fleet/releases/$generation_one/.generation.json"
cp "$live_metadata" "$test_root/live-metadata.json"
chmod u+w "$live_metadata" "$(dirname "$live_metadata")"
python3 - "$live_metadata" <<'PY'
import json, sys
path = sys.argv[1]
document = json.load(open(path))
del document["sources"]["flotilla"]
json.dump(document, open(path, "w"))
PY
if FAKE_GIT_ORDER="$test_root/order-forward" run_installer "$generation_two" >"$test_root/roll-unreadable.out" 2>&1; then
  fail 'an install was accepted without the live flotilla commit'
fi
grep -Fq 'cannot compare with live r1' "$test_root/roll-unreadable.out" || fail 'unreadable live commit did not refuse as a rollback'
grep -Fq 'unbound variable' "$test_root/roll-unreadable.out" && fail 'unreadable live commit crashed the guard'
cp "$test_root/live-metadata.json" "$live_metadata"
chmod a-w "$live_metadata" "$(dirname "$live_metadata")"

custom_root="$test_root/custom-root"
custom_bin="$test_root/custom-bin"
HOME="$test_root/home" XDG_CONFIG_HOME="$test_root/home/.config" PATH="$custom_bin:$fake_bin:$PATH" \
  SHELL="$fake_bin/zsh" LOGIN_SHELL_PATH="$custom_bin:$fake_bin:/usr/bin:/bin" \
  FIXTURE_ROOT="$fixture_root" SYSTEMCTL_LOG="$test_root/systemctl.log" LOGINCTL_LOG="$test_root/loginctl.log" \
  FLEET_INSTALL_ROOT="$custom_root" FLEET_INSTALL_BIN_DIR="$custom_bin" \
  FLEET_INSTALL_UNAME_S=Linux FLEET_INSTALL_UNAME_M=x86_64 \
  FLEET_INSTALL_API_URL=https://test.invalid/api/v1 FLEET_INSTALL_PACKAGE_URL=https://test.invalid/api/packages \
  "$installer" "$generation_one" >"$test_root/custom-paths.out"
grep -Fxq "ExecStart=\"$custom_root/current/bin/flotillad\" --timeout 0 --config-dir=\"%h/.config/flotilla\" --state-dir=\"%h/.local/state/flotilla\" --socket=\"%h/.config/flotilla/run/flotilla.sock\"" "$unit" \
  || fail 'systemd user unit ignored the configured fleet root'
grep -Fxq "Environment=\"PATH=$custom_bin:%h/.cargo/bin:/usr/local/bin:/usr/bin:/bin\"" "$unit" \
  || fail 'systemd user unit ignored the configured fleet binary directory'
grep -Fxq "Environment=\"FLOTILLA_SKILLS_DIR=$custom_root/current/share/flotilla/skills\"" "$unit" \
  || fail 'systemd user unit ignored the configured generation skills'
grep -Fxq "Environment=\"FLOTILLA_CODEX_HOME_TEMPLATE=$custom_root/current/share/flotilla/codex-home\"" "$unit" \
  || fail 'systemd user unit ignored the configured generation Codex home template'
