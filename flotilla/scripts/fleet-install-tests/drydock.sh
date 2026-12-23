#!/usr/bin/env bash
# The roll to drydockd as a service of its own.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/fixtures.sh"

# drydockd runs as its own user service from the first generation that ships it. On a host whose
# flotillad embedded drydock, the roll to it moves drydock's configuration to drydockd's own file
# and the drydockds flotillad drives to daemon.toml, copies the embedded drydockd's keys, and
# rewrites the legacy file so that an older flotillad drives drydockd instead of embedding one.
drydock_home="$test_root/drydock-home"
drydock_config="$drydock_home/.config/drydock"
legacy_drydock="$drydock_home/.config/flotilla/drydock.toml"
mkdir -p "$drydock_home/.config/flotilla" "$drydock_home/.local/state/flotilla/drydock/keys/vessel-1"
cp "$test_root/home/.config/flotilla/fleet-reader-token" "$drydock_home/.config/flotilla/fleet-reader-token"
name_fleet "$drydock_home"
cat >"$legacy_drydock" <<'TOML'
[provider.feta-docker]
module = "docker_engine"

[flotilla]
publication = { scope = "drydock:lab", name = "drydock/api" }

[flotilla.provider.feta-docker]
capture = { purser = "purser:lab" }
TOML
cp "$legacy_drydock" "$test_root/legacy-drydock.toml"
printf 'secret\n' >"$drydock_home/.local/state/flotilla/drydock/keys/vessel-1/key"
run_drydock_home() {
  XDG_STATE_HOME="$drydock_home/.local/state" DRYDOCKD_CHECK_LOG="$test_root/drydockd-check.log" run_in_home "$drydock_home" "$@"
}
drydock_files() {
  (cd "$drydock_home/.config" && sha256sum flotilla/drydock.toml flotilla/drydock.toml.before-drydockd flotilla/daemon.toml \
    drydock/drydock.toml drydock/run/keys/vessel-1/key)
}
run_drydock_home "$generation_one" >"$test_root/drydock-one.out" 2>&1 || { cat "$test_root/drydock-one.out" >&2; fail 'drydock home: first install failed'; }
cmp -s "$legacy_drydock" "$test_root/legacy-drydock.toml" || fail 'a generation without drydockd changed the embedded configuration'
test ! -e "$drydock_config" || fail 'a generation without drydockd made drydock configuration'

# A configuration the candidate drydockd refuses stops the roll before anything moves.
: >"$drydock_home.systemctl.log"
if DRYDOCKD_CHECK_FAIL=1 run_drydock_home "$generation_two" >"$test_root/drydock-refused.out" 2>&1; then
  fail 'a drydock configuration the candidate drydockd refuses was installed'
fi
grep -Fq "drydockd refused the drydock configuration" "$test_root/drydock-refused.out" || fail 'drydockd refusal was not reported'
test "$(link_generation "$drydock_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'drydockd refusal switched the generation'
cmp -s "$legacy_drydock" "$test_root/legacy-drydock.toml" || fail 'drydockd refusal changed the embedded configuration'
test ! -e "$drydock_config" || fail 'drydockd refusal made drydock configuration'

: >"$drydock_home.systemctl.log"
: >"$test_root/drydockd-check.log"
run_drydock_home "$generation_two" >"$test_root/drydock-two.out" 2>&1 || { cat "$test_root/drydock-two.out" >&2; fail 'drydock home: roll to drydockd failed'; }
grep -Fxq '[providers.feta-docker]' "$test_root/drydockd-check.log" || fail 'the candidate drydockd did not check the moved configuration'
grep -Fq 'drydockd is serving' "$test_root/drydock-two.out" || fail "drydockd's health was not confirmed"
python3 - "$drydock_home" <<'PY' || fail 'drydock configuration was not moved as expected'
import sys, tomllib
from pathlib import Path
home = Path(sys.argv[1])
socket = f"{home}/.config/drydock/run/drydock.sock"
lab = {"scope": "drydock:lab", "name": "drydock/api"}
settings = {"feta-docker": {"capture": {"purser": "purser:lab"}}}
assert tomllib.loads((home / ".config/drydock/drydock.toml").read_text()) == {"providers": {"feta-docker": {"module": "docker_engine"}}}
daemon = tomllib.loads((home / ".config/flotilla/daemon.toml").read_text())
assert daemon["fleet"] == "fixtures", daemon
assert daemon["drydock"] == {"drydockd": [{"socket": socket, "publication": lab}], "provider": settings}, daemon
legacy = tomllib.loads((home / ".config/flotilla/drydock.toml").read_text())
assert legacy == {"flotilla": {"drydockd": [{"publication": lab, "socket": socket}], "provider": settings}}, legacy
assert (home / ".config/drydock/run/keys/vessel-1/key").read_text() == "secret\n"
assert (home / ".local/state/flotilla/drydock/keys/vessel-1/key").read_text() == "secret\n"
PY
cmp -s "$legacy_drydock.before-drydockd" "$test_root/legacy-drydock.toml" || fail 'the embedded configuration was not kept'
drydock_socket_unit="$drydock_home/.config/systemd/user/drydockd.socket"
drydock_service_unit="$drydock_home/.config/systemd/user/drydockd.service"
grep -Fxq 'ListenStream=%h/.config/drydock/run/drydock.sock' "$drydock_socket_unit" || fail 'drydockd.socket does not listen on its socket'
grep -Fxq 'ConditionPathExists=%h/.config/drydock/drydock.toml' "$drydock_socket_unit" || fail 'drydockd.socket listens without a configuration'
grep -Fxq 'ExecStart="%h/.local/opt/flotilla-fleet/current/bin/drydockd" "--config=%h/.config/drydock/drydock.toml" "--socket=%h/.config/drydock/run/drydock.sock"' \
  "$drydock_service_unit" || fail 'drydockd.service does not run drydockd on its configuration and socket'
grep -Fxq 'Type=notify' "$drydock_service_unit" || fail 'drydockd.service does not wait for drydockd to be ready'
grep -Fxq 'ExecReload=/bin/kill -HUP $MAINPID' "$drydock_service_unit" || fail 'drydockd.service does not reload drydockd'
grep -Fxq 'Environment="DRYDOCK_HOST_BIN=%h/.local/opt/flotilla-fleet/current/bin/drydock-host"' "$drydock_service_unit" \
  || fail 'drydockd.service does not find the current provider host'
grep -Fxq 'Environment="DRYDOCK_AGENT_BIN_LINUX_AMD64=%h/.local/opt/flotilla-fleet/current/share/flotilla/guest-tools/linux-amd64/bin/drydock-agent"' \
  "$drydock_service_unit" || fail 'drydockd.service does not push the guest tools agent'
if grep -Eq '^(PartOf|BindsTo|Requires)=.*(flotillad|drydockd)' "$drydock_home/.config/systemd/user/flotillad.service" \
  || grep -Eq '^(PartOf|BindsTo)=' "$drydock_service_unit"; then
  fail 'flotillad and drydockd are bound to each other'
fi
grep -Fxq -- '--user enable drydockd.socket drydockd.service' "$drydock_home.systemctl.log" || fail 'drydockd units were not enabled'
grep -Fxq -- '--user restart drydockd.service' "$drydock_home.systemctl.log" || fail 'a new drydockd was not started'
test "$(grep -nFx -- '--user restart flotillad.service' "$drydock_home.systemctl.log" | cut -d: -f1)" \
  -lt "$(grep -nFx -- '--user restart drydockd.service' "$drydock_home.systemctl.log" | cut -d: -f1)" \
  || fail 'flotillad waited for drydockd to start'
test "$(grep -nFx -- '--user start drydockd.socket' "$drydock_home.systemctl.log" | cut -d: -f1)" \
  -lt "$(grep -nFx -- '--user restart flotillad.service' "$drydock_home.systemctl.log" | cut -d: -f1)" \
  || fail 'flotillad started before drydockd.socket listened'
drydock_two_files="$(drydock_files)"

# Rolling back to a generation without drydockd leaves its service running and alone; the older
# flotillad reads a legacy file that configures no providers, so it embeds no second drydockd.
: >"$drydock_home.systemctl.log"
run_drydock_home rollback >"$test_root/drydock-rollback.out" 2>&1 || { cat "$test_root/drydock-rollback.out" >&2; fail 'drydock home: rollback failed'; }
test "$(link_generation "$drydock_home/.local/opt/flotilla-fleet/current")" = "$generation_one" || fail 'drydock home: rollback did not select generation one'
grep -Fxq -- '--user restart flotillad.service' "$drydock_home.systemctl.log" || fail 'rollback did not restart flotillad'
if grep -Eq -- '^--user (start|restart|stop) drydockd' "$drydock_home.systemctl.log"; then
  fail 'rollback to a generation without drydockd touched drydockd'
fi
test -f "$drydock_service_unit" || fail 'rollback removed drydockd.service'
test "$(drydock_files)" = "$drydock_two_files" || fail 'rollback changed the moved drydock configuration'

# Rolling forward again moves nothing twice.
: >"$drydock_home.systemctl.log"
run_drydock_home "$generation_two" >"$test_root/drydock-two-again.out" 2>&1 || { cat "$test_root/drydock-two-again.out" >&2; fail 'drydock home: roll forward again failed'; }
test "$(drydock_files)" = "$drydock_two_files" || fail 'rolling forward again changed the moved drydock configuration'

# A roll whose drydockd and provider hosts are unchanged restarts flotillad and leaves drydockd running.
generation_drydock_same="20260816T012000Z-r12-fc0c0c0c0c0c0-cc0c0c0c0c0c0"
make_generation "$generation_drydock_same" 21
: >"$drydock_home.systemctl.log"
run_drydock_home "$generation_drydock_same" >"$test_root/drydock-same.out" 2>&1 || { cat "$test_root/drydock-same.out" >&2; fail 'drydock home: flotillad-only roll failed'; }
grep -Fxq -- '--user restart flotillad.service' "$drydock_home.systemctl.log" || fail 'a flotillad roll did not restart flotillad'
grep -Fxq -- '--user start drydockd.service' "$drydock_home.systemctl.log" || fail 'a flotillad roll did not keep drydockd started'
if grep -Fxq -- '--user restart drydockd.service' "$drydock_home.systemctl.log"; then fail 'a flotillad roll restarted drydockd'; fi
tail -n 1 "$drydock_home/.config/flotilla/fleet-components.log" | grep -Eq $'\tskipped=(tender-restart,)?drydockd-restart$' \
  || fail 'the skipped drydockd restart was not recorded'
test "$(drydock_files)" = "$drydock_two_files" || fail 'a flotillad roll changed the moved drydock configuration'

# A new drydockd is restarted, and its failure to start is reported without rolling flotillad back.
generation_drydock_new="20260816T013000Z-r13-fd0d0d0d0d0d0-cd0d0d0d0d0d0"
MAKE_GENERATION_DRYDOCKD=2 make_generation "$generation_drydock_new" 21
: >"$drydock_home.systemctl.log"
if DRYDOCKD_START_FAIL=1 run_drydock_home "$generation_drydock_new" >"$test_root/drydock-new.out" 2>&1; then
  fail 'an install whose drydockd did not start succeeded'
fi
grep -Fq 'drydockd did not start' "$test_root/drydock-new.out" || fail 'a drydockd that did not start was not reported'
grep -Fxq -- '--user restart drydockd.service' "$drydock_home.systemctl.log" || fail 'a new drydockd was not restarted'
test "$(link_generation "$drydock_home/.local/opt/flotilla-fleet/current")" = "$generation_drydock_new" \
  || fail 'a drydockd that did not start rolled flotillad back'

# A host that declares drydock's configuration of its own runs drydockd: the roll starts its socket
# and service and confirms it serves. A host that declares none is stated as running without
# drydockd: nothing starts it, the install and status say so, and the roll records the skip.
declared_home="$(fresh_home drydock-declared-home)"
mkdir -p "$declared_home/.config/drydock"
cat >"$declared_home/.config/drydock/drydock.toml" <<'TOML'
[providers.staging-b3-docker]
module = "docker_engine"
TOML
run_in_home "$declared_home" "$generation_two" >"$test_root/drydock-declared.out" 2>&1 \
  || { cat "$test_root/drydock-declared.out" >&2; fail 'drydock declared home: roll failed'; }
grep -Fxq -- '--user start drydockd.socket' "$declared_home.systemctl.log" || fail "a declared host's drydockd.socket was not started"
grep -Fxq -- '--user restart drydockd.service' "$declared_home.systemctl.log" || fail "a declared host's drydockd was not started"
grep -Fq 'drydockd is serving' "$test_root/drydock-declared.out" || fail "a declared host's drydockd was not confirmed serving"
run_in_home "$declared_home" status >"$test_root/drydock-declared-status.out" 2>&1 \
  || { cat "$test_root/drydock-declared-status.out" >&2; fail 'drydock declared home: status failed'; }
grep -Fxq "drydockd: configured by $declared_home/.config/drydock/drydock.toml" "$test_root/drydock-declared-status.out" \
  || fail "status did not name a declared host's drydock configuration"

undeclared_home="$(fresh_home drydock-undeclared-home)"
run_in_home "$undeclared_home" "$generation_two" >"$test_root/drydock-undeclared.out" 2>&1 \
  || { cat "$test_root/drydock-undeclared.out" >&2; fail 'drydock undeclared home: roll failed'; }
grep -Fxq -- '--user enable drydockd.socket drydockd.service' "$undeclared_home.systemctl.log" \
  || fail "an undeclared host's drydockd units were not enabled for a configuration it may declare later"
if grep -Eq -- '^--user (start|restart) drydockd' "$undeclared_home.systemctl.log"; then
  fail 'drydockd was started on a host that declares no drydock configuration'
fi
undeclared_statement="drydockd: none; this host runs without drydockd (it has no $undeclared_home/.config/drydock/drydock.toml)"
grep -Fxq "fleet-install: $undeclared_statement" "$test_root/drydock-undeclared.out" || fail 'the install did not state the host runs without drydockd'
test ! -e "$undeclared_home/.config/drydock" || fail 'the install made drydock configuration for a host that declares none'
tail -n 1 "$undeclared_home/.config/flotilla/fleet-components.log" | grep -Eq $'\tskipped=(tender-restart,)?drydockd-unconfigured$' \
  || fail 'the roll did not record that drydockd is not configured here'
run_in_home "$undeclared_home" status >"$test_root/drydock-undeclared-status.out" 2>&1 \
  || { cat "$test_root/drydock-undeclared-status.out" >&2; fail 'drydock undeclared home: status failed'; }
grep -Fxq "$undeclared_statement" "$test_root/drydock-undeclared-status.out" || fail 'status did not state the host runs without drydockd'
