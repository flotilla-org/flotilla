#!/usr/bin/env bash
# A Darwin host: the stable TCC payload, the install window, launchd and signatures.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

darwin_home="$test_root/darwin-home"
mkdir -p "$darwin_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$darwin_home/.config/flotilla/fleet-reader-token"
name_fleet "$darwin_home"
# A stable TCC client must be a regular copy at the same real path across
# installs, automatic rollback, reinstall and explicit rollback. Compare exact
# signed payload bytes, including the executable-relative dynamic library.
assert_darwin_tcc_payload() {
  local generation="$1"
  local stable="$darwin_home/.local/opt/flotilla-fleet/tcc"
  local release="$darwin_home/.local/opt/flotilla-fleet/releases/$generation"
  local relative
  for relative in bin/flotilla bin/flotillad bin/cleat lib/libghostty-vt.dylib; do
    test -f "$stable/$relative" && test ! -L "$stable/$relative" || fail "TCC payload is not a regular copy: $relative"
    cmp "$stable/$relative" "$release/$relative" || fail "TCC payload differs from selected generation: $relative"
  done
  for relative in "$release"/bin/flotilla-* "$stable"/bin/flotilla-*; do
    [[ -e "$relative" ]] || continue
    relative="bin/${relative##*/}"
    cmp "$stable/$relative" "$release/$relative" || fail "TCC siblings differ from selected generation: $relative"
    test -x "$stable/$relative" || fail "TCC sibling lost executable mode: $relative"
  done
  for relative in flotilla flotillad cleat; do
    test -x "$stable/bin/$relative" || fail "TCC binary lost executable mode: $relative"
    grep -Fq "$stable/bin/$relative" "$darwin_home/.local/bin/$relative" || fail "launcher bypasses stable TCC path: $relative"
  done
}

run_darwin_installer "$darwin_home" "$generation_one" >"$test_root/darwin-install-one.out"
assert_darwin_tcc_payload "$generation_one"
# Critical memory pressure refuses before unloading the working daemon or
# changing either generation link. Native sysctl is the process boundary double.
: >"$test_root/launchctl.log"
if MEMORY_PRESSURE_LEVEL=4 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/pressure-refusal.out" 2>&1; then
  fail 'critical memory pressure allowed a roll'
fi
grep -Fq 'critical memory pressure' "$test_root/pressure-refusal.out" || fail 'pressure refusal was unclear'
test ! -s "$test_root/launchctl.log" || fail 'pressure refusal touched launchd'
test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'pressure refusal changed current'
test ! -e "$darwin_home/.local/opt/flotilla-fleet/previous" || fail 'pressure refusal changed previous'
test -f "$darwin_home/launchctl-state.running" || fail 'pressure refusal stopped daemon'
# A client arriving between bootout and preflight must not resurrect the old
# daemon. A spawn already admitted must survive a transient startup stop error.
WINDOW_FD_LOG="$test_root/window-fd.log" CLIENT_AFTER_BOOTOUT=1 LATE_SPAWN_AFTER_BOOTOUT=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-install-window.out" 2>&1 \
  || fail 'daemon arriving after bootout required a second install attempt'
test ! -e "$test_root/window-fd.log" || fail "CLI children inherited the install-window lock: $(cat "$test_root/window-fd.log")"
grep -Fxq refused "$darwin_home/launchctl-state.client" || fail 'install window permitted a client spawn'
test ! -e "$darwin_home/.config/flotilla/run/install-in-progress" || fail 'successful install leaked marker'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_two" || fail 'install window ran old generation'
# Reinstalling the selected generation must also stop a late bare daemon.
CLIENT_AFTER_BOOTOUT=1 LATE_SPAWN_AFTER_BOOTOUT=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-reinstall-window.out" 2>&1 \
  || fail 'late daemon prevented exact-generation reinstall'
test ! -e "$darwin_home/launchctl-state.starting" || fail 'reinstall skipped daemon preflight'
run_darwin_installer "$darwin_home" rollback >/dev/null
# Refusing validation leaves the old service untouched and available.
if FLEET_VALIDATE_FAIL_FOR="$generation_two" run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-validation.out" 2>&1; then
  fail 'Darwin validation refusal was accepted'
fi
test -f "$darwin_home/launchctl-state.loaded" || fail 'validation refusal unloaded agent'
test -f "$darwin_home/launchctl-state.running" || fail 'validation refusal stopped daemon'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'recovery ran the wrong generation'

# A failed stop must preserve the selected generation and restore a loaded,
# running launch agent, even though bootout succeeded before the CLI failed.
if STOP_FAIL=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-stop-failed.out" 2>&1; then
  fail 'Darwin failed stop was accepted'
fi
test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'failed stop switched generation'
test ! -e "$darwin_home/.config/flotilla/run/install-in-progress" || fail 'failed stop leaked marker'
test -f "$darwin_home/launchctl-state.loaded" || fail 'failed stop left launch agent unloaded'
test -f "$darwin_home/launchctl-state.running" || fail 'failed stop left daemon down'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'recovery ran the wrong generation'

grep -Fq 'then retry fleet-install' "$test_root/darwin-stop-failed.out" || fail 'failed stop omitted installer retry hint'
grep -Fq 'generation validation: daemon stop deadline expired' "$test_root/darwin-stop-failed.out" || fail 'stop deadline omitted clean diagnostic'
if grep -Fq Traceback "$test_root/darwin-stop-failed.out"; then fail 'stop deadline leaked Python traceback'; fi
# If launchd refuses bootout, recovery must kickstart the existing registration.
if BOOTOUT_FAIL=1 STOP_FAIL=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-bootout-failed.out" 2>&1; then
  fail 'failed bootout and stop were accepted'
fi
test -f "$darwin_home/launchctl-state.loaded" || fail 'failed bootout lost registration'
test -f "$darwin_home/launchctl-state.running" || fail 'failed bootout lost daemon'
if grep -Fq 'could not restore the previous launch agent' "$test_root/darwin-bootout-failed.out"; then
  fail 'recovery tried to bootstrap an already loaded agent'
fi

# Catchable interruptions in the incoming installer must restore the old daemon.
for abort_signal in TERM INT; do
  if ABORT_AFTER_BOOTOUT=1 ABORT_SIGNAL="$abort_signal" run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-abort-$abort_signal.out" 2>&1; then
    fail "Darwin handoff interrupted by $abort_signal succeeded"
  fi
  test ! -e "$darwin_home/.config/flotilla/run/install-in-progress" || fail 'interrupted install leaked marker'
  test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'aborted handoff switched generation'
  test -f "$darwin_home/launchctl-state.loaded" || fail 'aborted handoff left agent unloaded'
  test -f "$darwin_home/launchctl-state.running" || fail 'aborted handoff left daemon down'
  test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'recovery ran the wrong generation'
done

darwin_root="$darwin_home/.local/opt/flotilla-fleet"
darwin_marker="$darwin_home/.config/flotilla/run/install-in-progress"
darwin_window_lock="$darwin_home/.config/flotilla/run/install-window.lock"
if ABORT_AFTER_BOOTOUT=1 ABORT_SIGNAL=KILL run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-killed.out" 2>&1; then
  fail 'killed Darwin install succeeded'
fi
test -f "$darwin_marker" || fail 'killed installer left no marker to reclaim'
test ! -f "$darwin_home/launchctl-state.loaded" || fail 'killed installer fixture left the agent loaded'
chmod u+w "$darwin_root/tcc/bin/flotilla"
printf 'partial payload\n' >"$darwin_root/tcc/bin/flotilla"

printf 'fleet_root=%s\n' "$test_root/other-fleet-root" >"$darwin_marker"
: >"$test_root/launchctl.log"
if run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-foreign-window.out" 2>&1; then
  fail 'retry reclaimed a window abandoned by another fleet root'
fi
grep -Fq "rerunning fleet-install with FLEET_INSTALL_ROOT=$test_root/other-fleet-root" "$test_root/darwin-foreign-window.out" \
  || fail 'foreign abandoned window did not name its fleet root'
test -f "$darwin_marker" || fail 'foreign abandoned window lost its marker'
printf 'fleet_root=%s\n' "$darwin_root" >"$darwin_marker"

exec 7>>"$darwin_window_lock"
python3 "$repo_root/ci/fleet-candidates/generation_validation.py" lock-window -- 7
if run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-held-window.out" 2>&1 7>&-; then
  fail 'retry reopened an install window another installer holds'
fi
exec 7>&-
grep -Fq 'holds the daemon install window' "$test_root/darwin-held-window.out" || fail 'held window refusal was unclear'
test -f "$darwin_marker" || fail 'held window lost its marker'
if grep -Ev '^print-disabled ' "$test_root/launchctl.log" | grep -q .; then fail 'retry touched launchd while the window was held'; fi

: >"$test_root/window-state.log"
WINDOW_STATE_LOG="$test_root/window-state.log" run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-reclaimed.out" 2>&1 \
  || fail 'abandoned install window needed manual recovery'
grep -Fq 'recovering an interrupted daemon install window' "$test_root/darwin-reclaimed.out" || fail 'reclaim was not reported'
test "$(cat "$test_root/window-state.log")" = validated \
  || fail "live-store validation ran before the abandoned window recovered: $(cat "$test_root/window-state.log")"
test ! -e "$darwin_marker" || fail 'reclaimed install leaked marker'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_two" || fail 'reclaimed install ran the wrong generation'
assert_darwin_tcc_payload "$generation_two"

health_gate="$test_root/darwin-health-gate"
if FLEET_HEALTH_GATE="$health_gate" ABORT_AT_KICKSTART=1 run_darwin_installer "$darwin_home" "$generation_one" >"$test_root/darwin-orphaned-watchdog.out" 2>&1; then
  fail 'installer killed during restart succeeded'
fi
test -f "$darwin_marker" || fail 'installer killed during restart left no marker'
: >"$test_root/launchctl.log"
if run_darwin_installer "$darwin_home" "$generation_one" >"$test_root/darwin-watchdog-window.out" 2>&1; then
  fail 'retry reopened the window an orphaned health watchdog holds'
fi
grep -Fq 'holds the daemon install window' "$test_root/darwin-watchdog-window.out" || fail 'watchdog-held refusal was unclear'
test -f "$darwin_marker" || fail 'watchdog-held window lost its marker'
if grep -Ev '^print-disabled ' "$test_root/launchctl.log" | grep -q .; then fail 'retry touched launchd while the watchdog held the window'; fi
touch "$health_gate"
python3 - "$darwin_window_lock" <<'PY' || fail 'orphaned watchdog did not release the install window'
import fcntl, sys, time
deadline = time.monotonic() + 60
with open(sys.argv[1], "a") as lock:
    while True:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except BlockingIOError:
            if time.monotonic() >= deadline:
                sys.exit(1)
            time.sleep(0.1)
PY
grep -Fq "generation $generation_one confirmed healthy" "$darwin_root"/.confirmation.*.log || fail 'orphaned watchdog did not confirm'
run_darwin_installer "$darwin_home" "$generation_one" >"$test_root/darwin-after-watchdog.out" 2>&1 \
  || fail 'window released by the watchdog was not reclaimed'
grep -Fq 'recovering an interrupted daemon install window' "$test_root/darwin-after-watchdog.out" || fail 'post-watchdog reclaim was not reported'
test ! -e "$darwin_marker" || fail 'post-watchdog reclaim leaked marker'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'post-watchdog reclaim ran the wrong generation'
assert_darwin_tcc_payload "$generation_one"

# A launchd recovery error must be reported, preserve the selection, and fail
# installation. Retrying the current generation after launchd recovers is safe.
if STOP_FAIL=1 BOOTSTRAP_FAIL=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-recovery-failed.out" 2>&1; then
  fail 'failed launch agent restoration returned success'
fi
grep -Fq 'could not restore the previous launch agent' "$test_root/darwin-recovery-failed.out" || fail 'recovery failure omitted manual recovery hint'
test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'failed recovery switched generation'
run_darwin_installer "$darwin_home" "$generation_one" >/dev/null
test -f "$darwin_home/launchctl-state.loaded" || fail 'retry after recovery failure left agent unloaded'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'retry after recovery failure ran wrong generation'

# An error from the stop CLI with no remaining process is safe to continue.
if ! STOP_FAIL=1 STOP_DISAPPEARS=1 run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-disappeared.out" 2>&1; then
  fail 'already exited daemon was treated as a failed stop'
fi
grep -Fq 'daemon is no longer running' "$test_root/darwin-disappeared.out" || fail 'missing already stopped diagnosis'
run_darwin_installer "$darwin_home" rollback >/dev/null

: >"$test_root/launchctl.log"
if FLEET_HEALTH_FAIL_FOR="$generation_two" FLEET_INSTALL_CONFIRM_TIMEOUT_SECONDS=0 \
  run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-health-rollback.out" 2>&1; then
  fail 'unhealthy Darwin generation was accepted'
fi
test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_one" \
  || fail 'unhealthy Darwin generation did not roll current back'
test -f "$darwin_home/launchctl-state.loaded" || fail 'health rollback left agent unloaded'
test -f "$darwin_home/launchctl-state.running" || fail 'health rollback left daemon down'
test "$(cat "$darwin_home/launchctl-state.running")" = "releases/$generation_one" || fail 'recovery ran the wrong generation'
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.flotillad\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin health check did not start the candidate generation'
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.flotillad\\|releases/$generation_one$" "$test_root/launchctl.log" \
  || fail 'Darwin health failure did not restart the restored generation'
grep -Fq "generation $generation_two failed health confirmation; rolled back to $generation_one" \
  "$test_root/darwin-health-rollback.out" || fail 'Darwin automatic rollback was not reported loudly'
assert_darwin_tcc_payload "$generation_one"
: >"$test_root/codesign.log"
: >"$test_root/launchctl.log"
# Refresh must prune obsolete libraries and recursively copy nested payloads.
mkdir -p "$darwin_home/.local/opt/flotilla-fleet/tcc/lib/nested"
printf stale >"$darwin_home/.local/opt/flotilla-fleet/tcc/lib/nested/obsolete.dylib"
run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-install.out"
test ! -e "$darwin_home/.local/opt/flotilla-fleet/tcc/lib/nested/obsolete.dylib" || fail 'obsolete TCC library survived refresh'
assert_darwin_tcc_payload "$generation_two"
test "$(link_generation "$darwin_home/.local/opt/flotilla-fleet/current")" = "$generation_two" \
  || fail 'signed Darwin generation was not selected'
test -f "$darwin_home/.local/opt/flotilla-fleet/releases/$generation_two/lib/libghostty-vt.dylib" \
  || fail 'signed Darwin dynamic library was not installed'
# flotilla, flotillad, drydockd, cleat, tender, fearnought, the library and the flotilla-table sibling, each before and after handoff.
test "$(grep -c -- '--verify' "$test_root/codesign.log")" = 16 \
  || fail 'Darwin upgrade did not verify every Mach-O payload before and after handoff'
grep -Fq -- "/bin/drydockd" "$test_root/codesign.log" || fail 'Darwin upgrade did not verify the drydockd signature'
grep -Fq -- "/bin/fearnought" "$test_root/codesign.log" || fail 'Darwin upgrade did not verify the fearnought signature'
assert_fearnought_launcher "$darwin_home" "$generation_two" 'a Darwin upgrade'
grep -Fq "$darwin_home/.local/opt/flotilla-fleet/tcc/bin/fearnought" "$darwin_home/.local/bin/fearnought" \
  || fail 'the Darwin fearnought launcher does not run from the stable root'
grep -Fq -- "/bin/flotilla-table" "$test_root/codesign.log" || fail 'Darwin upgrade did not verify the sibling signature'
test "$(grep -c -- '--entitlements' "$test_root/codesign.log")" = 16 \
  || fail 'Darwin upgrade did not verify every Mach-O entitlement set before and after handoff'
launch_agent="$darwin_home/Library/LaunchAgents/work.flotilla.flotillad.plist"
python3 "$repo_root/scripts/fleet_install_test_support.py" assert-launchd "$launch_agent" "$darwin_home" || fail 'Darwin launchd agent content is incorrect'
tender_agent="$darwin_home/Library/LaunchAgents/work.flotilla.tender.plist"
python3 "$repo_root/scripts/fleet_install_test_support.py" assert-tender-launchd "$tender_agent" "$darwin_home" || fail 'Darwin tender launchd agent content is incorrect'
grep -Eq "^bootout gui/[0-9]+/work\\.flotilla\\.tender\\|releases/$generation_one$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not unload the old tender agent before the generation flip'
grep -Eq "^bootstrap gui/[0-9]+ $tender_agent\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not bootstrap tender from the selected generation'
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.tender\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not restart tender after the generation flip'
test "$(cat "$darwin_home/launchctl-state.tender.running")" = "releases/$generation_two" || fail 'tender runs the wrong generation'
cmp -s "$darwin_home/.local/opt/flotilla-fleet/tcc/bin/tender" "$darwin_home/.local/opt/flotilla-fleet/current/bin/tender" \
  || fail 'Darwin stable root does not carry the selected tender'
grep -Fxq "identity $generation_two" "$test_root/tender.log" || fail 'Darwin install did not check tender health from the stable root'
test -d "$darwin_home/Library/Logs/flotilla" \
  || fail 'Darwin install did not create the launchd log directory'
grep -Eq "^bootout gui/[0-9]+/work\\.flotilla\\.flotillad\\|releases/$generation_one$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not unload the old agent before the generation flip'
grep -Eq "^enable gui/[0-9]+/work\\.flotilla\\.flotillad\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not enable the agent after selecting the generation'
grep -Eq "^bootstrap gui/[0-9]+ $launch_agent\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not bootstrap the selected generation'
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.flotillad\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin install did not restart through launchd after the generation flip'

: >"$test_root/launchctl.log"
run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-reinstall.out"
test "$(grep -Ec '^bootout gui/[0-9]+/work\.flotilla\.flotillad\|' "$test_root/launchctl.log")" = 1 \
  || fail 'Darwin exact-generation reinstall did not unload the agent exactly once'
test "$(grep -Ec '^bootstrap gui/[0-9]+ .*flotillad\.plist\|' "$test_root/launchctl.log")" = 1 \
  || fail 'Darwin exact-generation reinstall did not bootstrap the refreshed agent exactly once'
test "$(grep -Ec '^bootstrap gui/[0-9]+ .*tender\.plist\|' "$test_root/launchctl.log")" = 1 \
  || fail 'Darwin exact-generation reinstall did not bootstrap the refreshed tender agent exactly once'
test "$(grep -Ec '^kickstart -k gui/[0-9]+/work\.flotilla\.tender\|' "$test_root/launchctl.log")" = 1 \
  || fail 'Darwin exact-generation reinstall did not restart tender exactly once'
test "$(grep -Ec '^kickstart -k gui/[0-9]+/work\.flotilla\.flotillad\|' "$test_root/launchctl.log")" = 1 \
  || fail 'Darwin exact-generation reinstall did not restart the agent exactly once'

: >"$test_root/launchctl.log"
LAUNCHD_AGENT_DISABLED=true run_darwin_installer "$darwin_home" "$generation_two" >"$test_root/darwin-dev-mode-install.out"
assert_darwin_tcc_payload "$generation_two"
test -x "$darwin_home/.local/opt/flotilla-fleet/tcc/bin/flotilla-table" || fail 'Darwin install did not place the sibling beside the stable CLI'
grep -Fxq 'fleet-install: flotilla table runs flotilla-table of build 222222222222' "$test_root/darwin-dev-mode-install.out" \
  || fail 'Darwin install did not check the sibling through the stable launcher'
grep -Fq 'preserving flotillad dev mode' "$test_root/darwin-dev-mode-install.out" \
  || fail 'Darwin install did not report preserved dev mode'
if grep -E '^(enable|bootstrap|kickstart) ' "$test_root/launchctl.log" | grep -Fv 'work.flotilla.tender' | grep -q .; then
  fail 'Darwin install restarted the fleet agent while dev mode was active'
fi
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.tender\\|releases/$generation_two$" "$test_root/launchctl.log" \
  || fail 'Darwin dev-mode install did not restart tender'
grep -Fq 'tender answers identity' "$test_root/darwin-dev-mode-install.out" \
  || fail 'Darwin dev-mode install did not confirm tender health'

darwin_previous_target="releases/$generation_one"
: >"$test_root/launchctl.log"
run_darwin_installer "$darwin_home" rollback >"$test_root/darwin-rollback.out"
assert_fearnought_launcher "$darwin_home" "$generation_one" 'a Darwin rollback'
assert_darwin_tcc_payload "$generation_one"
test ! -e "$darwin_home/.local/opt/flotilla-fleet/tcc/bin/flotilla-table" || fail 'Darwin rollback kept the newer sibling'
grep -Eq "^bootstrap gui/[0-9]+ $launch_agent\\|$darwin_previous_target$" "$test_root/launchctl.log" \
  || fail 'Darwin rollback did not bootstrap after selecting the previous generation'
grep -Eq "^kickstart -k gui/[0-9]+/work\\.flotilla\\.flotillad\\|$darwin_previous_target$" "$test_root/launchctl.log" \
  || fail 'Darwin rollback did not restart the selected generation through launchd'

darwin_fail_home="$test_root/darwin-fail-home"
mkdir -p "$darwin_fail_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$darwin_fail_home/.config/flotilla/fleet-reader-token"
name_fleet "$darwin_fail_home"
if FAIL_CODESIGN_FOR=bin/cleat run_darwin_installer "$darwin_fail_home" "$generation_two" \
  >"$test_root/darwin-signature-failure.out" 2>&1; then
  fail 'Darwin signature failure was accepted'
fi
grep -Fq 'strict signature verification failed: bin/cleat' "$test_root/darwin-signature-failure.out" \
  || fail 'Darwin signature failure was unclear'
test ! -L "$darwin_fail_home/.local/opt/flotilla-fleet/current" \
  || fail 'Darwin signature failure selected a generation'
test ! -e "$darwin_fail_home/.local/opt/flotilla-fleet/releases/$generation_two" \
  || fail 'Darwin signature failure published a release'

cp "$fixture_root/$generation_two/generation.json" "$test_root/generation-two-good.json"
python3 "$repo_root/scripts/fleet_install_test_support.py" corrupt-outer-source "$fixture_root/$generation_two/generation.json"
darwin_team_home="$test_root/darwin-team-home"
mkdir -p "$darwin_team_home/.config/flotilla"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$darwin_team_home/.config/flotilla/fleet-reader-token"
name_fleet "$darwin_team_home"
if run_darwin_installer "$darwin_team_home" "$generation_two" >"$test_root/darwin-team.out" 2>&1; then
  fail 'Darwin artifact from an untrusted Apple team was accepted'
fi
grep -Fq 'trusted Apple team 973L4GV58R' "$test_root/darwin-team.out" \
  || fail 'Darwin team rejection was unclear'
mv "$test_root/generation-two-good.json" "$fixture_root/$generation_two/generation.json"
