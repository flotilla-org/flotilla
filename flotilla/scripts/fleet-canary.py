#!/usr/bin/env python3
"""Exercise a finalized generation without touching a fleet daemon.

It runs the generation's own flotillad and drydockd, beside the host's and apart from
them, and places one scripted crew on this host's Docker engine through them, as the
host's drydockd places its crews.

All external operations pass through Commands, the process boundary used by
contract tests. No test-only success path exists in the production gate.
"""
import argparse
import ctypes
import http.client
import json
import os
import re
from pathlib import Path
import secrets
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
from urllib.parse import quote
import uuid


class CanaryFailure(RuntimeError):
    pass


class Refused(CanaryFailure):
    """The probe reached an end it cannot recover from; waiting longer changes nothing."""


class Answered(CanaryFailure):
    """A Unix socket's HTTP API answered that it did not do what it was asked."""

    def __init__(self, asked, status, body):
        super().__init__(f'{asked}: {status} {body}')
        self.status = status


class Interrupted(BaseException):
    """A signal asked the canary to stop."""

    def __init__(self, signum):
        super().__init__(signal.Signals(signum).name)
        self.signum = signum


# The whole canary's time, and its cleanup's after that. A flotillad that finds a Docker engine removes, ten
# minutes after its start, each flotilla container there that it has no record of, so none of the canary's
# may live that long, besides being given no engine.
DEADLINE = 300
CLEANUP = 120


class Budget:
    """The one deadline that every wait, command and request of the canary keeps."""

    def __init__(self):
        self.ends = None

    def start(self, seconds):
        self.ends = time.monotonic() + seconds

    def left(self, seconds):
        """`seconds`, or what is left of the budget where that is less."""
        return seconds if self.ends is None else min(seconds, max(0.1, self.ends - time.monotonic()))


BUDGET = Budget()
LIBC = ctypes.CDLL(None)
PR_SET_PDEATHSIG = 1


class UnixHTTPConnection(http.client.HTTPConnection):
    """HTTP to a Unix socket: flotillad's, drydockd's or a Docker engine's."""
    def __init__(self, path, timeout):
        super().__init__('flotilla.local', timeout=timeout)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def canary_image(image):
    """Probe an explicitly selected built image, by its registry reference pinned by digest: drydock
    pulls every image it runs, and takes no local image ID."""
    if not isinstance(image, str) or not re.fullmatch(r'[^\s@/]+/[^\s@]+@sha256:[0-9a-f]{64}', image):
        raise CanaryFailure('FLEET_CANARY_IMAGE must name a built image by its registry reference pinned by digest '
                            f'(registry/name@sha256:...), not {image!r}')
    return image


class Commands:
    def __init__(self, environment, log):
        self.environment = environment
        self.log = log

    def run(self, args, *, cwd=None):
        self.log.write(json.dumps([str(arg) for arg in args]) + '\n')
        self.log.flush()
        try:
            result = subprocess.run(args, cwd=cwd, env=self.environment, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=BUDGET.left(30))
        except subprocess.TimeoutExpired as error:
            raise CanaryFailure(f"command timed out: {' '.join(map(str, args))}") from error
        if result.returncode:
            raise CanaryFailure(f"command failed: {' '.join(map(str, args))}\n"
                                f"stdout: {result.stdout.strip()}\nstderr: {result.stderr.strip()}")
        return result.stdout

    def rows(self, daemon_socket, table):
        """Every row of the daemon's described table `table` (GET /tables/<table>/rows).

        `flotilla table` reads the same route but follows it live, which a log table refuses;
        this reads once."""
        self.log.write(json.dumps(['GET', str(daemon_socket), table]) + '\n')
        self.log.flush()
        connection = UnixHTTPConnection(str(daemon_socket), timeout=BUDGET.left(30))
        try:
            connection.request('GET', f'/tables/{quote(table)}/rows?limit=10000',
                               headers={'Accept': 'application/x-ndjson', 'Connection': 'close'})
            response = connection.getresponse()
            body = response.read()
        except (OSError, http.client.HTTPException) as error:
            raise CanaryFailure(f'table {table}: {error}') from error
        finally:
            connection.close()
        if response.status != 200:
            raise CanaryFailure(f'table {table}: {response.status} {body.decode(errors="replace").strip()}')
        rows = []
        for line in body.splitlines():
            if not line.strip():
                continue
            message = json.loads(line)
            if message.get('type') == 'rows':
                if message.get('partial'):
                    raise CanaryFailure(f'table {table}: more rows than one page')
                rows.extend(message['rows'])
            elif message.get('type') == 'resync':
                raise CanaryFailure(f'table {table}: resync: {message.get("reason")}')
        return rows

    def request(self, unix_socket, method, path):
        """The JSON a Unix socket's HTTP API answers, or None for an empty answer."""
        self.log.write(json.dumps([method, str(unix_socket), path]) + '\n')
        self.log.flush()
        connection = UnixHTTPConnection(str(unix_socket), timeout=BUDGET.left(60))
        try:
            connection.request(method, path, headers={'Connection': 'close'})
            response = connection.getresponse()
            body = response.read()
        except (OSError, http.client.HTTPException) as error:
            raise CanaryFailure(f'{method} {path} on {unix_socket}: {error}') from error
        finally:
            connection.close()
        if response.status == 404 and method != 'GET':
            return None  # What was to be removed is gone.
        if not 200 <= response.status < 300:
            raise Answered(f'{method} {path} on {unix_socket}', response.status, body.decode(errors='replace').strip())
        return json.loads(body) if body.strip() else None

    def start(self, args, log):
        canary = os.getpid()

        def prepare():
            # The kernel kills it once the canary is dead, however that died.
            LIBC.prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
            if os.getppid() != canary:
                os._exit(1)
            # Its starter holds signals back meanwhile, and a process takes that with it.
            signal.pthread_sigmask(signal.SIG_SETMASK, [])
        return subprocess.Popen(args, cwd='/', env=self.environment, stdout=log, stderr=log, start_new_session=True,
                                preexec_fn=prepare)

    def reap_host_cleat(self, root, binary):
        # Host discovery can start an empty Cleat daemon even though the crew
        # endpoint is contained. Signal only a process whose executable AND
        # private runtime match, using a pidfd to guard against PID reuse.
        runtime = root / 'cleat'
        for pid_file in runtime.glob('*/daemon.pid'):
            if pid_file.is_symlink() or not pid_file.resolve().is_relative_to(runtime.resolve()):
                raise CanaryFailure('host Cleat cleanup found an unsafe pid file')
            value = pid_file.read_text().strip()
            if not value.isdecimal() or int(value) <= 0:
                raise CanaryFailure('host Cleat cleanup found an invalid pid')
            pid = int(value)
            try:
                descriptor = os.pidfd_open(pid)
            except ProcessLookupError:
                continue
            try:
                process = Path('/proc') / str(pid)
                try:
                    matches = ((process / 'exe').resolve() == binary.resolve()
                               and f'CLEAT_RUNTIME_DIR={runtime}'.encode() in (process / 'environ').read_bytes().split(b'\0'))
                except (FileNotFoundError, ProcessLookupError, PermissionError):
                    continue  # Stale or inaccessible identity evidence.
                if not matches:
                    continue  # Stale PID file; never signal an unrelated process.
                signal.pidfd_send_signal(descriptor, signal.SIGTERM)
                if not select.select([descriptor], [], [], 10)[0]:
                    signal.pidfd_send_signal(descriptor, signal.SIGKILL)
                    if not select.select([descriptor], [], [], 10)[0]:
                        raise CanaryFailure('host Cleat daemon was not reaped')
            except ProcessLookupError:
                pass  # The verified process exited before signalling.
            except OSError as error:
                raise CanaryFailure(f'host Cleat daemon could not be reaped: {error}') from error
            finally:
                os.close(descriptor)


def kill_processes_of(root):
    """Kill whatever runs with the private HOME of the canary at `root`, which it gives all it starts and
    nothing else has. Some of it leaves its parent's session and outlives it, as a Cleat daemon does."""
    home = f'HOME={root}/home'.encode()
    given_up = time.monotonic() + 10
    while time.monotonic() < given_up:
        found = False
        for process in Path('/proc').glob('[0-9]*'):
            try:
                descriptor = os.pidfd_open(int(process.name))
            except OSError:
                continue
            try:
                # Read once the descriptor holds the process, so its number cannot have passed to another.
                if home in (process / 'environ').read_bytes().split(b'\0'):
                    signal.pidfd_send_signal(descriptor, signal.SIGKILL)
                    found = True
            except OSError:
                pass  # It ended, or is another account's.
            finally:
                os.close(descriptor)
        if not found:
            return
        time.sleep(0.05)


def keep(root):
    """The keeper: ends the canary's processes once the canary is gone, SIGKILL included, or its time is up.
    The canary holds the other end of this process's stdin, which the kernel closes with it."""
    for signum in STOPS:
        signal.signal(signum, signal.SIG_IGN)
    select.select([sys.stdin], [], [], DEADLINE + CLEANUP)
    kill_processes_of(root)


def names(column, name):
    """Selects a row whose `column` names `name`: a reference to it, or an address ending in it."""
    def select(row):
        value = row.get(column) or ''
        return value == name or value.endswith(f':{name}') or value.endswith(f'/{name}')
    return select


def last_words(log):
    """What a process that exited said of it: its panic, whose last line only tells how to see more
    of it, or else its last line."""
    lines = log.strip().splitlines()
    for at in reversed(range(len(lines))):
        if ' panicked at ' in lines[at]:
            said = []
            for line in lines[at:at + 20]:
                if line.startswith(('note: run with `RUST_BACKTRACE', 'stack backtrace:')):
                    break
                said.append(line.strip())
            return ' '.join(filter(None, said))
    return lines[-1] if lines else 'it said nothing'


def verify_baseline(report):
    if (not isinstance(report, dict) or not isinstance(report.get('environment'), dict)
            or not isinstance(report.get('git'), dict) or not isinstance(report.get('skills'), list)
            or not isinstance(report.get('toolchain'), dict)):
        raise CanaryFailure('stub agent report missing environment, git config, skills or toolchain')
    env = report['environment']
    # Composed crew images set no fixed RUSTUP_HOME (#3116); require a runnable toolchain instead.
    for tool in ('cargo', 'rustc'):
        version = report['toolchain'].get(tool)
        if not isinstance(version, str) or not version.startswith(tool + ' '):
            raise CanaryFailure(f'baseline {tool} toolchain missing or not runnable: {version!r}')
    # The canary's crew holds no GitHub App credential, so its commits are by no account.
    expected_identity = 'flotilla-crew <flotilla-crew@flotilla.invalid>'
    # git var reflects the identity Git will actually use, including injected
    # GIT_AUTHOR_* / GIT_COMMITTER_* overrides. The timestamp is not policy.
    for key in ('GIT_AUTHOR_IDENT', 'GIT_COMMITTER_IDENT'):
        identity = report['git'].get(key)
        if not isinstance(identity, str) or not identity.startswith(expected_identity + ' '):
            raise CanaryFailure(f'baseline git identity {key} missing or incorrect')
    # flotilla configures pushes for the host's worktree, whose own config a vessel cannot write.
    # A vessel's own clone, as on a rootless engine, is given none.
    if report.get('checkout') not in ('worktree', 'clone'):
        raise CanaryFailure(f"baseline checkout missing: {report.get('checkout')!r}")
    if report['checkout'] == 'worktree' and report['git'].get('push.default') != 'current':
        raise CanaryFailure('baseline git config push.default missing or incorrect')
    if 'consistency-review/SKILL.md' not in report['skills']:
        raise CanaryFailure('baseline crew skills missing')
    for key, value in env.items():
        if value and key.endswith(('_TOKEN', '_API_KEY', '_TOKEN_FILE')):
            raise CanaryFailure(f'credential-free canary received {key}')


REGISTRY_CREDENTIAL = 'lab-forgejo-registry-pull'
CANARY_FLEET = 'fleet-canary'
CANARY_HOST_NAME = 'fleet-canary'
# The publication the probe's flotillad knows its drydockd by; nothing publishes it.
CANARY_DRYDOCK = {'scope': 'drydock:fleet-canary', 'name': 'drydock/api'}
# The label drydock's docker_engine module gives each container it makes: its provider instance.
OWNER_LABEL = 'drydock.provider'
# What of an instance's table decides how a crew starts. `ownership` is never taken: an instance that
# owned its account would list, and this canary would then remove, every container on the engine.
PROVIDER_KEYS = ('module', 'settings', 'egress', 'semantics', 'overcommit')
# The probe runs a shell script; a crew's kind asks for more.
CANARY_SIZE = {'cpus': 1, 'memory_bytes': 2 << 30}
# The one name flotilla makes a service of drydockd's machine reachable by in a vessel, and its port there
# (`lab_reach`). The probe's vessel clones its scratch repository from it.
VESSEL_REPOSITORIES = 'git://forgejo.lab.flotilla.work:443'
# The fingerprint of no Tender instance. A designation lists a home, and nobody reaches this one.
NO_TENDER_HOME = '0' * 64
REPORT_SUBJECT = 'fleet-canary-report'
STOPS = (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)


def image_repository(image):
    return image.partition('@')[0]


def registry_credential(host_home, image, live_spec=None):
    """Resolve host-only registry material without reading or copying the token; None where `image`
    is in another registry, which it is pulled from without a credential."""
    # Lab defaults mirror the host lab-forgejo-registry-pull declaration.
    # Prefer its live values so registry/account/path changes follow the fleet.
    spec = live_spec if live_spec is not None else {
        'consumer': {'adapter': 'docker-registry', 'registry': 'forgejo.lab.flotilla.work',
                     'username': 'flotilla-crew'},
        'source': {'kind': 'file', 'path': '~/.config/flotilla/credentials/lab-forgejo-registry-pull.token'},
        'lifecycle': 'static'}
    if not isinstance(spec, dict):
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: invalid credential declaration')
    consumer, source = spec.get('consumer'), spec.get('source')
    if (not isinstance(consumer, dict) or consumer.get('adapter') != 'docker-registry'
            or not isinstance(source, dict) or source.get('kind') != 'file'):
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: expected docker-registry with a file source')
    if image_repository(image).partition('/')[0] != consumer.get('registry'):
        return None
    path, lifecycle = source.get('path'), spec.get('lifecycle')
    if not isinstance(path, str) or not path:
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: missing or invalid token path')
    if lifecycle not in ('static', 'refreshable', 'issued'):
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: missing or invalid lifecycle')
    # Only ~/ denotes the captured host home; bare ~ and ~user fail closed.
    if path.startswith('~/'):
        path = host_home / path[2:]
    else:
        path = Path(path)
    if not path.is_absolute():
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: token path must be absolute: {path}')
    if not path.is_file():
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: missing token file: {path}')
    return {'consumer': dict(spec['consumer']), 'source': {'kind': 'file', 'path': str(path)},
            'lifecycle': lifecycle}


class Installed:
    """The installed client, asking this host's own daemon about this host. It may be older than this
    script, so it is asked only what every client since the tables began answers."""

    def __init__(self, log):
        self.commands = Commands({**os.environ, 'FLOTILLA_CONTAINED_HOST_DAEMON': '1'}, log)

    def ask(self, *args):
        return json.loads(self.commands.run(['flotilla', '--json', *args]))

    def host(self):
        """This host's home, as each row's `resource.home` names it, and its Host's name."""
        local = [host['host'] for host in self.ask('host', 'list')['hosts'] if host['is_local']]
        if len(local) != 1:
            raise ValueError(f'expected one local host, found {local}')
        status = self.ask('host', local[0], 'status')
        return status['node']['node_id'], status['environment_id'].removeprefix('host:')


def declared_credential(row):
    """The declaration a `credential_spec` row holds, as far as a registry's goes."""
    adapter = re.sub(r'(?<!^)(?=[A-Z])', '-', row['consumer']).lower()
    consumer = {key: row[f'consumer_{key}'] for key in ('registry', 'username') if row[f'consumer_{key}'] is not None}
    return {'consumer': {'adapter': adapter, **consumer}, 'source': {'kind': row['source'].lower(), 'path': row['source_path']},
            'lifecycle': row['lifecycle'].lower()}


def live_registry_spec(log):
    """Read the host declaration; command/decoding failures must not select defaults."""
    installed = Installed(log)
    try:
        # The table holds every home's declarations; the token is this host's.
        home, _ = installed.host()
        rows = installed.ask('table', 'credential_spec')
        if not isinstance(rows, list):
            raise ValueError('the credential_spec table is not rows')
        declared = [row for row in rows if row['resource.home'] == home and row['resource.name'] == REGISTRY_CREDENTIAL]
        return declared_credential(declared[0]) if declared else None
    except (AttributeError, CanaryFailure, KeyError, TypeError, ValueError) as error:
        raise CanaryFailure(f'{REGISTRY_CREDENTIAL}: invalid host credential declarations: {error}') from error


CREW_PROJECT = 'flotilla'


def vessel_image(facts):
    """The image a vessel runs, by its registry reference; None where it has only a local ID."""
    registry = facts.get('registry_digest')
    return registry if isinstance(registry, str) and '@sha256:' in registry else None


def live_canary_image(log, default=None):
    """The image this host last gave a flotilla crew from a registry, never another project's; else
    `default`, the one its crew provider names."""
    override = os.environ.get('FLEET_CANARY_IMAGE')
    if override is not None:
        canary_image(override)
        return override
    installed = Installed(log)
    try:
        def table(name):
            return installed.ask('table', name)
        _, host = installed.host()
        convoys = {row['resource.name'] for row in table('convoy') if row['project'] == f'project:{CREW_PROJECT}'}
        # A launch's image is its environment's, which names the vessel it is held for.
        facts = {(row['resource.home'], row['resource.name']): row for row in table('environment_launch_facts')}
        images = {(row['resource.home'], row['holder']): vessel_image(facts[key]) for row in table('environment')
                  if row.get('holder') and (key := (row['resource.home'], row['resource.name'])) in facts}
        # Vessels made on this host, whichever home admitted their convoy; a home numbers its launches in order.
        imaged = [(row['launch'], image) for row in table('vessel') if row['host'] == host and row['convoy'] in convoys
                  and (image := images.get((row['resource.home'], f'vessel:{row["resource.name"]}')))]
        if not imaged and default is not None:
            return canary_image(default)
        if not imaged:
            raise CanaryFailure(f'canary image: no {CREW_PROJECT} crew image on this host: no vessel of project '
                                f'{CREW_PROJECT} shows one pinned in a registry; set FLEET_CANARY_IMAGE to one')
        _, image = max(imaged)
        canary_image(image)
        return image
    except (AttributeError, KeyError, TypeError, ValueError) as error:
        raise CanaryFailure(f'canary image: invalid host {CREW_PROJECT} crew records: {error}') from error


def toml(value):
    """`value` as TOML writes it inline."""
    if isinstance(value, dict):
        return '{ ' + ', '.join(f'{json.dumps(key)} = {toml(item)}' for key, item in value.items()) + ' }'
    if isinstance(value, list):
        return '[' + ', '.join(map(toml, value)) + ']'
    if isinstance(value, (bool, int, float, str)):
        return json.dumps(value)
    raise CanaryFailure(f'cannot write {value!r} as TOML')


class CrewProvider:
    """The instance of the host's drydockd that makes its crews' containers: its name there, its
    table, and the socket of its engine."""

    def __init__(self, name, table, engine):
        self.name = name
        self.table = table
        self.engine = Path(engine)

    def probe_table(self, instance, host_id):
        """The same provider as `instance` of the canary's own drydockd, with none of the host's containers."""
        table = {key: self.table[key] for key in PROVIDER_KEYS if key in self.table}
        # The host's crews mount their worktree where the instance's storage is this machine's, which
        # each flotillad knows by the id it has for its own host.
        if self.table.get('storage_host') is not None:
            table['storage_host'] = host_id
        return f'[providers.{instance}]\n' + ''.join(f'{key} = {toml(value)}\n' for key, value in table.items())


def crew_provider(host_home):
    """This host's crew provider, from its drydockd's configuration, or from the file an operator names
    to try an engine that the host's drydockd does not have."""
    config = Path(os.environ.get('FLEET_CANARY_DRYDOCK_CONFIG')
                  or Path(os.environ.get('XDG_CONFIG_HOME') or host_home / '.config') / 'drydock/drydock.toml')
    try:
        providers = tomllib.loads(config.read_text()).get('providers', {})
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as error:
        raise CanaryFailure(f"crew provider: cannot read this host's drydockd configuration: {error}") from error
    engines = {}
    for name, table in providers.items() if isinstance(providers, dict) else ():
        if not isinstance(table, dict) or table.get('module') != 'docker_engine' or table.get('parent') is not None:
            continue  # An instance with a parent is on another machine.
        endpoint = (table.get('settings') or {}).get('endpoint')
        if isinstance(endpoint, str) and endpoint.startswith('unix:///'):
            engines[name] = CrewProvider(name, table, endpoint.removeprefix('unix://'))
    chosen = os.environ.get('FLEET_CANARY_PROVIDER')
    if chosen is not None:
        if chosen not in engines:
            raise CanaryFailure(f'crew provider: FLEET_CANARY_PROVIDER names {chosen!r}, which {config} does not have as '
                                f"a docker_engine instance on this host's engine; it has {sorted(engines) or 'none'}")
        return engines[chosen]
    if not engines:
        raise CanaryFailure(f'crew provider: {config} has no docker_engine instance with a unix:// endpoint on this '
                            'machine, so this host runs no crews in Docker and cannot probe a generation')
    if len(engines) > 1:
        raise CanaryFailure(f'crew provider: {config} has several docker_engine instances on this machine '
                            f'({", ".join(sorted(engines))}); set FLEET_CANARY_PROVIDER to the one its crews run on')
    return next(iter(engines.values()))


def free_port():
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        return listener.getsockname()[1]


class Canary:
    def __init__(self, release, root, commands, timeout=180, *, host_home=None, live_spec=None, image=None,
                 provider=None, instance=None):
        self.release = Path(release)
        self.root = Path(root)
        self.commands = commands
        self.host_home = Path.home() if host_home is None else Path(host_home)
        self.live_spec = live_spec
        self.image = image
        self.provider = provider
        # The canary's own instance, new for each run. Docker holds each container's under OWNER_LABEL,
        # so whatever is the canary's is found by this name, and nothing else ever is.
        self.instance = instance or f'fleet-canary-{secrets.token_hex(4)}'
        # The id the canary's flotillad has for this machine, which a daemon makes at its first start.
        self.host_id = str(uuid.uuid4())
        self.timeout = timeout
        self.socket = self.root / 'config/run/flotilla.sock'
        self.drydock = self.root / 'drydock/run/drydock.sock'
        self.processes = {}

    def spawn(self, name, args):
        """Start one of the canary's own processes, its output in `<name>.log`."""
        # An interruption between the two would leave the process running and unknown.
        held = signal.pthread_sigmask(signal.SIG_BLOCK, STOPS)
        try:
            with (self.root / f'{name}.log').open('w') as log:
                self.processes[name] = self.commands.start(list(map(str, args)), log)
        finally:
            signal.pthread_sigmask(signal.SIG_SETMASK, held)

    def ended(self):
        """What became of a process that should be running, with the last it said."""
        for name, process in self.processes.items():
            status = process.poll()
            if status is not None:
                return f'{name} exited ({status}): {last_words((self.root / f"{name}.log").read_text(errors="replace"))}'
        return None

    def cli(self, *args):
        return self.commands.run([str(self.release / 'bin/flotilla'), '--socket', str(self.socket), '--json', *args])

    def rows(self, table):
        return self.commands.rows(self.socket, table)

    def wait(self, assertion, probe):
        deadline = time.monotonic() + BUDGET.left(self.timeout)
        last = 'no evidence'
        while time.monotonic() < deadline:
            if ended := self.ended():
                raise CanaryFailure(f'{assertion}: the candidate\'s {ended}')
            try:
                result = probe()
                if result:
                    return result
            except Refused as error:
                raise CanaryFailure(f'{assertion}: {error}') from error
            except (CanaryFailure, json.JSONDecodeError) as error:
                last = str(error)
            time.sleep(max(0, min(1, deadline - time.monotonic())))
        raise CanaryFailure(f'{assertion}: timed out; {last}')

    # The engine never deletes what a convoy held: each record ends in a state and stays
    # readable, and an ended convoy retires once nothing holds it. The probe reads each
    # record's state from its table and the states it passed through from the table's log,
    # since a record can move past a state between two reads.

    def reached(self, table, names, state):
        """Those of `names` whose log in `table` shows they reached `state`."""
        return {entry.get('name') for entry in self.rows(f'{table}.log')
                if entry.get('to') == state and entry.get('name') in names}

    def unfailed(self, table, held):
        """The rows of `table` that `held` selects. One that gave up or failed is final: only a lost one is
        replaced."""
        rows = [row for row in self.rows(table) if held(row)]
        for row in rows:
            if row.get('state') == 'GaveUp':
                raise Refused(f'{table} {row["resource.name"]} gave up: {row.get("cause_detail")}')
            if row.get('ending') == 'Failed':
                raise Refused(f'{table} {row["resource.name"]} failed: {row.get("ending_reason")}')
        return rows

    def realised(self, table, held):
        """The one live row of `table` that `held` selects, once its log shows it Realised.

        A launch that ends is not restarted in place: its replacement is a new record, so
        ended rows beside the live one are earlier attempts."""
        rows = self.unfailed(table, held)
        live = [row for row in rows if row.get('state') in ('Requested', 'Realised')]
        if len(live) > 1:
            raise Refused(f'expected one {table}, found {sorted(row["resource.name"] for row in live)}')
        if not live:
            ended = [f'{row["resource.name"]} {row.get("ending")}' for row in rows]
            raise CanaryFailure(f'no live {table}' + (f'; ended: {", ".join(ended)}' if ended else ''))
        row = live[0]
        if not self.reached(table, {row['resource.name']}, 'Realised'):
            raise CanaryFailure(f'{table} {row["resource.name"]} is {row.get("state")}'
                                + (f'; it last failed: {cause}' if (cause := row.get('last_failure_cause_detail')) else ''))
        return row

    def released(self, table, names):
        """Whether every one of `names` is Gone, each Released rather than lost or failed."""
        rows = {row['resource.name']: row for row in self.rows(table) if row['resource.name'] in names}
        for name in names:
            row = rows.get(name)
            if row is None:
                raise Refused(f'{table} {name} is no longer listed')
            if row.get('state') == 'GaveUp' or (row.get('state') == 'Gone' and row.get('ending') != 'Released'):
                raise Refused(f'{table} {name} ended {row.get("state")} {row.get("ending") or ""}: '
                              f'{row.get("ending_reason") or row.get("cause_detail") or "no reason given"}')
        waiting = sorted(f'{name} {rows[name].get("state")}' for name in names if rows[name].get('state') != 'Gone')
        if waiting:
            raise CanaryFailure(f'{table} not yet released: {", ".join(waiting)}')
        return True

    def apply(self, kind, name, spec):
        document = self.root / f'{name}.json'
        document.write_text(json.dumps({'apiVersion': 'flotilla.work/v1', 'kind': kind,
                                       'metadata': {'name': name, 'namespace': 'flotilla'}, 'spec': spec}))
        self.cli('manifest', 'apply', '--file', str(document))

    def exercise(self):
        self.prepare()
        self.run_convoy()

    def prepare(self):
        """Start the canary's own drydockd and flotillad and admit the probe."""
        self.image = canary_image(self.image if self.image is not None else os.environ.get('FLEET_CANARY_IMAGE'))
        self.registry_spec = registry_credential(self.host_home, self.image, self.live_spec)
        for directory in ('config/run', f'state/{CANARY_HOST_NAME}', 'home', 'cleat', 'tender', 'served'):
            (self.root / directory).mkdir(parents=True)
        # drydockd refuses a socket directory another account can enter.
        self.drydock.parent.mkdir(parents=True, mode=0o700)
        self.hide_docker()
        port = self.serve_repository()
        # drydockd starts first and names this host by its id, so the id is made here, where flotillad
        # keeps the one of the machine its daemon.toml names.
        (self.root / 'state' / CANARY_HOST_NAME / 'host-id').write_text(f'{self.host_id}\n')
        self.start_drydockd()
        # Left unnamed, the probe's Host would take this machine's name, which a fleet host has.
        config = self.root / 'config/daemon.toml'
        # A caller may seed settings first, as the real-daemon contract does; they are kept.
        existing = config.read_text() if config.exists() else ''
        # The probe is a fleet of its own, so no fleet host follows its front door (#4980).
        config.write_text(f'fleet = "{CANARY_FLEET}"\nhost_name = "{CANARY_HOST_NAME}"\n'
                          f'machine_id = "{CANARY_HOST_NAME}"\n{existing}\n'
                          f'[[drydock.drydockd]]\nsocket = {toml(str(self.drydock))}\npublication = {toml(CANARY_DRYDOCK)}\n'
                          + self.repository_reach(port))
        self.spawn('flotillad', [
            self.release / 'bin/flotillad', '--timeout', '0',
            '--config-dir', self.root / 'config', '--state-dir', self.root / 'state', '--socket', self.socket])
        self.wait('isolated daemon ready', lambda: self.rows('host'))
        self.wait("the candidate's drydockd reaches the Docker engine", self.provider_ready)
        self.admit_convoy()

    def hide_docker(self):
        """Give the canary's flotillad no Docker engine. It would take every flotilla container there that it
        has no record of, as the live crews' are, for an orphan, and remove it. It finds an engine by the
        `docker` on its PATH, where this one comes first; its drydockd reaches the engine by its socket."""
        (self.root / 'bin').mkdir()
        docker = self.root / 'bin/docker'
        docker.write_text('#!/bin/sh\necho "the fleet canary has no Docker engine of its own" >&2\nexit 127\n')
        docker.chmod(0o755)

    def start_drydockd(self):
        """The candidate's drydockd on a configuration of its own, whose one instance is the host's crew
        provider under the canary's name."""
        config = self.root / 'drydock/drydock.toml'
        config.write_text(self.provider.probe_table(self.instance, self.host_id))
        drydockd = str(self.release / 'bin/drydockd')
        try:
            self.commands.run([drydockd, '--config', str(config), '--check'])
        except (CanaryFailure, OSError) as error:
            raise CanaryFailure(f"the candidate's drydockd takes the settings of this host's instance {self.provider.name}: "
                                f'{error}') from error
        self.spawn('drydockd', [drydockd, '--config', config, '--socket', self.drydock])
        self.wait("the candidate's drydockd answers", lambda: self.commands.request(
            self.drydock, 'GET', '/v1/hello') is not None)

    def provider_ready(self):
        rows = self.rows('host_observation_providers')
        for row in rows:
            if row.get('class') == 'Container':
                raise Refused(f'the probe daemon found a container engine of its own, {row["key"]}, whose other '
                              'containers it would remove')
        for row in rows:
            if row['key'] == self.instance:
                if row['readiness'] == 'Ready':
                    return True
                raise CanaryFailure(f'provider {self.instance} is {row["readiness"]}: {row["readiness_reason"]}')
        raise CanaryFailure(f'the probe daemon advertises no provider {self.instance}')

    def serve_repository(self):
        """Make the probe's scratch repository, and serve it on this machine's loopback; returns the port.

        A vessel clones it where the host's worktree cannot be mounted, as on a rootless engine."""
        repo = self.root / 'repository'
        (repo / '.flotilla').mkdir(parents=True)
        shutil.copyfile(self.release / 'fleet-canary-agent.sh', repo / '.flotilla/fleet-canary-agent.sh')
        git = ['git', '-C', str(repo)]
        self.commands.run([*git, 'init', '--initial-branch=main'])
        self.commands.run([*git, 'add', '.'])
        self.commands.run([*git, '-c', 'user.name=Canary', '-c', 'user.email=canary@localhost', 'commit', '-m', 'canary probe'])
        self.commands.run(['git', 'clone', '--bare', str(repo), str(self.root / 'served/upstream')])
        self.commands.run([*git, 'remote', 'add', 'origin', f'{VESSEL_REPOSITORIES}/upstream'])
        # A local upstream preserves ordinary pushed/clean teardown checks
        # without a remote server or credentials. The probe makes no commits.
        self.commands.run([*git, 'config', 'branch.fleet-canary.remote', '.'])
        self.commands.run([*git, 'config', 'branch.fleet-canary.merge', 'refs/heads/main'])
        port = free_port()
        self.spawn('git-daemon', ['git', 'daemon', '--listen=127.0.0.1', f'--port={port}', '--export-all',
                                  f'--base-path={self.root / "served"}', self.root / 'served'])
        return port

    def repository_reach(self, port):
        """The table of daemon.toml that has the probe's vessel reach the scratch repository."""
        return f'[drydock.provider.{self.instance}]\nlab_reach = {toml({"hostname": "127.0.0.1", "port": port})}\n'

    def admit_convoy(self):
        # Rows of every home: another's here would mean the probe had joined a fleet.
        hosts = self.rows('host')
        if len(hosts) != 1:
            raise CanaryFailure('canary must have exactly one unfederated host')
        host = hosts[0]['resource.name']
        if host != self.host_id:
            raise CanaryFailure(f'the probe daemon took the host id {host}, not {self.host_id}, the one it was given')
        self.cli('project', 'add', str(self.root / 'repository'), '--name', 'fleet-canary')
        # From here Git on this machine, in the canary's own HOME, reads the repository itself. Before
        # it, `project add` would record that path as the remote, which no vessel reaches.
        (self.root / 'home/.gitconfig').write_text(
            f'[url "{(self.root / "served").as_uri()}/"]\n\tinsteadOf = {VESSEL_REPOSITORIES}/\n')
        self.declare_fleet(host)
        self.apply('FulfilmentKind', 'fleet-canary', {
            'host_ref': '', 'pool': 'cleat', 'cost_class': 'owned_idle', 'grants': ['platform:linux', 'network:open'],
            'realisation': 'drydock', 'drydock': CANARY_DRYDOCK, 'provider': self.instance, 'size': CANARY_SIZE,
            'image': self.image})
        self.apply('WorkflowTemplate', 'fleet-canary', {
            'exit': 'claim', 'vessels': [{'name': 'work', 'crew': [
                {'role': 'probe', 'selector': {'capability': 'code'},
                 'promises': [{'kind': 'decision-ledger', 'owner': 'probe'}]}]}]})
        self.cli('convoy', 'start', '--project', 'fleet-canary', '--name', 'probe',
                 '--branch', 'fleet-canary', '--workflow', 'fleet-canary', '--fulfilment', 'fleet-canary',
                 '--escalation-reason', 'fleet generation canary', '--agent', 'fleet-canary',
                 '--skill', 'rjwittams/rjw-skills@consistency-review', '--no-attach')

    def declare_fleet(self, host):
        """The probe's fleet, without which its daemon delivers no message. An image in the registry of the
        host's credential is pulled with that, as the fleet's composed images are."""
        fleet = {'fleet': CANARY_FLEET, 'project': 'fleet-canary', 'homes': [NO_TENDER_HOME]}
        if self.registry_spec is not None:
            self.apply('CredentialSpec', REGISTRY_CREDENTIAL, self.registry_spec)
            self.apply('CredentialGrant', 'fleet-canary-registry', {
                'selector': {'host_action': {'action': 'image-pull', 'hosts': [host]}}, 'credentials': [REGISTRY_CREDENTIAL]})
            fleet['image_cache'] = {'repository': image_repository(self.image), 'pull_credential': REGISTRY_CREDENTIAL,
                                    'push_credential': REGISTRY_CREDENTIAL}
        self.apply('FleetDesignation', 'fleet', fleet)

    def run_convoy(self):
        launch = self.wait('convoy admitted', self.convoy)['resource.name']
        vessel = self.wait_for_vessel(launch)
        environment = self.wait("vessel's environment Realised",
                                lambda: self.realised('environment', names('holder', vessel)))
        # Real Cleat refuses managed coordinates supplied via --env; reaching
        # Realised is the acceptance oracle for this assertion, not an env dump.
        session = self.wait('terminal session Realised (Cleat accepted launch environment)',
                            lambda: self.realised('terminal_session', names('holder', vessel)))
        # The crew's report, and the message that lets it go, both pass through its vessel's agent.
        report = self.wait('the crew reports through flotilla', lambda: self.report(launch, vessel))
        verify_baseline(report)
        why = self.clones() if report['checkout'] == 'clone' else None
        print(f"fleet-install: canary: the crew runs in a vessel on a {report['checkout']}" + (f': {why}' if why else ''),
              flush=True)
        self.cli('crew', 'supervise', '--convoy', 'probe@fleet-canary', '--vessel', 'work', '--role', 'probe',
                 'resume', '--message', 'The report passed: settle.')
        self.wait('convoy settles (Delivered)', lambda: self.delivered(launch))
        held = {'vessel': {vessel}, 'environment': {environment['resource.name']},
                'terminal_session': {session['resource.name']}}
        checkouts = {row['resource.name'] for row in self.rows('checkout') if names('holder', launch)(row)}
        if checkouts:
            held['checkout'] = checkouts
        self.wait('canary resources are released', lambda: all(self.released(table, held[table]) for table in held))
        # Retirement needs every hold on the convoy released: the end of its teardown.
        self.wait('convoy retires', lambda: self.reached('convoy', {launch}, 'Retired'))
        self.wait("the canary's drydockd holds no environment", lambda: self.none_left(
            'environments', [environment['id'] for environment in self.environments()]))
        self.wait("Docker holds none of the canary's containers", lambda: self.none_left('containers', self.containers()))

    def clones(self):
        """Why the crew's vessel clones the repository. Where the instance mounts this machine's files, the
        crew was to have the host's worktree, and its clone is a failure."""
        if self.provider.table.get('storage_host') is None:
            return f"this host's instance {self.provider.name} names no storage_host"
        capabilities = self.commands.request(self.drydock, 'GET', f'/v1/providers/{self.instance}')['capabilities']
        if not any(storage['kind'] == 'host_path' for storage in capabilities.get('storage') or ()):
            return 'its provider mounts no files of this machine'
        if capabilities.get('remaps_users'):
            return 'its engine maps users to others of this machine, as a rootless one does'
        raise CanaryFailure(f"the crew's vessel works in a clone, and not in this machine's worktree, which instance "
                            f'{self.provider.name} mounts (its storage_host is set, and its engine keeps users as they are)')

    def wait_for_vessel(self, launch):
        """The probe's vessel, once Realised. One that gives up says only what its last attempt met, so
        the first failure of its environment, which its row shows until the next attempt, is told too."""
        first = []

        def realised():
            for row in self.rows('environment'):
                if (cause := row.get('last_failure_cause_detail')) and not first:
                    first.append(cause)
            return self.realised('vessel', names('convoy', launch))
        try:
            return self.wait('vessel Realised', realised)['resource.name']
        except CanaryFailure as error:
            raise CanaryFailure(f'{error}; its environment first failed: {first[0]}' if first else str(error)) from error

    @staticmethod
    def none_left(what, found):
        if found:
            raise CanaryFailure(f'{what} left: {", ".join(found)}')
        return True

    def environments(self):
        """What the canary's own drydockd says it has made and not removed."""
        return self.commands.request(self.drydock, 'GET', f'/v1/providers/{self.instance}/environments')

    def containers(self):
        """The canary's containers, stopped ones included, as the engine itself lists them."""
        filters = quote(json.dumps({'label': [f'{OWNER_LABEL}={self.instance}']}))
        return [container['Id'] for container in self.commands.request(
            self.provider.engine, 'GET', f'/containers/json?all=1&filters={filters}')]

    def report(self, launch, vessel):
        """What the probe's crew stored as its report, once it has."""
        self.unfailed('terminal_session', names('holder', vessel))
        stored = [row['resource.name'] for row in self.rows('artifact') if row.get('subject') == REPORT_SUBJECT
                  and row.get('artifact_kind') == 'test-report' and names('convoy', launch)(row)]
        if not stored:
            raise CanaryFailure('the crew has stored no report')
        path = self.root / 'crew-report.json'
        self.cli('artifact', 'get', f'artifact/{stored[-1]}', '--output', str(path))
        return json.loads(path.read_text())

    def convoy(self):
        """The probe's convoy launch, once admission has opened it."""
        rows = [row for row in self.rows('convoy') if names('project', 'fleet-canary')(row)]
        if len(rows) > 1:
            raise Refused(f'expected one canary convoy, found {sorted(row["resource.name"] for row in rows)}')
        return rows[0] if rows else None

    def delivered(self, launch):
        """Whether the convoy's log shows it Delivered; an abandoned convoy never will be."""
        log = self.rows('convoy.log')
        if any(entry.get('name') == launch and entry.get('to') == 'Delivered' for entry in log):
            return True
        if any(entry.get('name') == launch and entry.get('to') == 'Abandoned' for entry in log):
            row = next((row for row in self.rows('convoy') if row['resource.name'] == launch), {})
            raise Refused(f'convoy {launch} was abandoned ({row.get("cause")}): {row.get("reason")}')
        return False

    def end(self, name):
        """Stop one of the canary's processes and whatever it started."""
        process = self.processes.pop(name, None)
        if process is None:
            return
        for signum, seconds in ((signal.SIGTERM, 10), (signal.SIGKILL, 10)):
            # The second signal ends what outlived its parent, too.
            try:
                os.killpg(process.pid, signum)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=BUDGET.left(seconds))
            except subprocess.TimeoutExpired:
                pass

    def stop(self):
        """Stop the canary's processes and remove every container they made, whatever became of the probe.

        The canary's drydockd is asked first. Docker is asked last, since a service manager that stops
        the canary may end drydockd with it, and since only Docker knows what a drydockd that failed made."""
        made_any = 'drydockd' in self.processes
        self.end('flotillad')
        if made_any:
            try:
                refused = self.each(lambda environment: self.commands.request(
                    self.drydock, 'DELETE', f'/v1/providers/{self.instance}/environments/{quote(environment["id"], safe="")}'),
                    self.environments())
            except CanaryFailure as error:
                refused = [str(error)]
            for error in refused:
                print(f"fleet-install: canary: asking Docker instead of the canary's drydockd: {error}", file=sys.stderr)
        self.end('drydockd')
        self.end('git-daemon')
        # flotillad keeps a short name in /tmp for its state directory, for a restart this one never has.
        for alias in Path('/tmp').glob('flt-e-*'):
            if alias.is_symlink() and alias.readlink().is_relative_to(self.root.resolve()):
                alias.unlink()
        if made_any:
            self.remove_containers()

    @staticmethod
    def each(remove, held):
        """Remove each of `held`, whatever became of the others; returns what was said of those that refused."""
        refused = []
        for one in held:
            try:
                remove(one)
            except CanaryFailure as error:
                refused.append(str(error))
        return refused

    def remove_container(self, container):
        try:
            self.commands.request(self.provider.engine, 'DELETE', f'/containers/{container}?force=1&v=1')
        except Answered as error:
            if error.status != 409 or 'already in progress' not in str(error):
                raise
            # The canary's drydockd asked first. The engine answers this once the container is gone.
            self.commands.request(self.provider.engine, 'POST', f'/containers/{container}/wait?condition=removed')

    def remove_containers(self):
        refused = self.each(self.remove_container, self.containers())
        if left := self.containers():
            raise CanaryFailure('; '.join([f'containers left on {self.provider.engine}: {", ".join(left)}', *refused]))


def isolated_environment(release, root):
    # The account's Tender is found by uid (/run/user/<uid>/tender), not HOME. TENDER_ROOT points the
    # probe at a directory where no Tender runs, so it never publishes its front door on the
    # account's Tender nor follows, or routes to, a fleet home through it.
    environment = {'HOME': str(root / 'home'), 'PATH': f'{root}/bin:{release}/bin:/usr/local/bin:/usr/bin:/bin',
                   # Should anything run another `docker` than the canary's, that has no engine either.
                   'DOCKER_HOST': f'unix://{root}/no-docker.sock',
                   'CLEAT_RUNTIME_DIR': str(root / 'cleat'), 'TENDER_ROOT': str(root / 'tender'),
                   'FLOTILLA_FLEET_CANARY': '1',
                   'FLOTILLA_SKILLS_DIR': str(release / 'share/flotilla/skills'),
                   'FLOTILLA_CODEX_HOME_TEMPLATE': str(release / 'share/flotilla/codex-home')}
    # As drydockd's own unit names them: the provider host it runs, and the agent it puts in a vessel.
    environment['DRYDOCK_HOST_BIN'] = f'{release}/bin/drydock-host'
    environment['DRYDOCK_AGENT_BIN_LINUX_AMD64'] = f'{release}/share/flotilla/guest-tools/linux-amd64/bin/drydock-agent'
    return environment


# The keeper runs this file by its path, as nothing else about it may matter to the canary's arguments.
KEEPER = 'import runpy, sys; from pathlib import Path; runpy.run_path(sys.argv[1])["keep"](Path(sys.argv[2]))'


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('release', type=Path)
    parser.add_argument('--timeout', type=int, default=180)
    args = parser.parse_args(argv)
    # Keep socket paths SUN_LEN-safe independently of the operator's TMPDIR.
    root = Path(tempfile.mkdtemp(prefix='fleet-canary.', dir='/tmp'))
    root.chmod(0o700)
    environment = isolated_environment(args.release, root)
    keeper = subprocess.Popen([sys.executable, '-c', KEEPER, str(Path(__file__).resolve()), str(root)],
                              stdin=subprocess.PIPE, cwd='/', start_new_session=True)

    def interrupt(signum, _frame):
        # The first signal stops the canary; no other may cut its cleanup short.
        for other in STOPS:
            signal.signal(other, lambda *_: None)
        raise Interrupted(signum)
    before = {signum: signal.signal(signum, interrupt) for signum in STOPS}
    result, clean = 1, False
    BUDGET.start(DEADLINE)
    try:
        with (root / 'commands.log').open('w') as log:
            result, clean = probe(args, root, Commands(environment, log), log)
    finally:
        keeper.stdin.close()
        keeper.wait()
        BUDGET.ends = None
        for signum, handler in before.items():
            signal.signal(signum, handler)
    if result == 1 or not clean:
        return result
    # A pass, or an interruption, which reached no result there is anything to read about.
    shutil.rmtree(root, ignore_errors=result != 0)
    if result == 0:
        print('fleet-install: canary passed', flush=True)
    return result


def probe(args, root, commands, log):
    """Run the gate and clean up after it. Returns 0 for a pass, 1 for a failure, and as a shell does,
    128 and the signal's number for an interruption; and whether the cleanup went well. A pass whose
    cleanup did not is a failure. An interruption stays one: the generation has no result."""
    canary = Canary(args.release, root, commands, args.timeout)
    result, clean = 1, True
    try:
        print(f"fleet-install: canary logs: {root}; its containers have the label {OWNER_LABEL}={canary.instance}", flush=True)
        canary.provider = crew_provider(canary.host_home)
        canary.live_spec = live_registry_spec(log)
        canary.image = live_canary_image(log, canary.provider.table.get('image'))
        canary.exercise()
        result = 0
    except (CanaryFailure, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f'fleet-install: canary failed: {error}; logs: {root}', file=sys.stderr)
    except Interrupted as error:
        result = 128 + error.signum
        print(f'fleet-install: canary stopped by {error}; removing what it made', file=sys.stderr)
    finally:
        # Nor may one that comes once the probe has its result.
        for signum in STOPS:
            signal.signal(signum, lambda *_: None)
        BUDGET.start(CLEANUP)
        for what, remove in (('', canary.stop),
                             (' Cleat', lambda: commands.reap_host_cleat(root, args.release / 'bin/cleat'))):
            try:
                remove()
            except (CanaryFailure, OSError, ValueError, subprocess.SubprocessError) as error:
                result, clean = result or 1, False
                print(f'fleet-install: canary{what} cleanup failed: {error}; logs: {root}', file=sys.stderr)
    return result, clean


if __name__ == '__main__':
    sys.exit(main())
