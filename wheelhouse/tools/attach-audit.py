#!/usr/bin/env python3
"""Check that Wheelhouse attaches every terminal the fleet publishes (#917).

Reads each flotillad this machine follows (its own, and the Tender Bindings
of flotilla/http publications) for `terminal_session` rows that are Realised.
For each home that has some it starts a throwaway Wheelhouse with a profile
of its own, never the daily driver's, opens each terminal's subject through
the Automation Endpoint (docs/protocol/automation-endpoint.md, "Opening a
subject and waiting for it") and reports whether its primary Slot attached,
or the placeholder's reason. Exits 1 if a terminal doesn't attach for a
reason the fleet doesn't state itself, or a home can't be read.

Needs a built Wheelhouse (WHEELHOUSE_BIN, else build/wheelhouse) and a
display. --list prints only what the fleet publishes and needs neither.
"""
import argparse
import contextlib
import dataclasses
import http.client
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = sys.platform == 'win32'
EXE = '.exe' if WINDOWS else ''

ATTACHED, STATED, FAILED = 'attached', 'stated', 'failed'
TAGS = {ATTACHED: 'ATTACHED', STATED: 'STATED', FAILED: 'FAILED'}
PROVIDER = 'flotilla'  # the id --flotilla_subscription gives its provider
SESSION_KIND = 'session'


def load_tool(name, filename):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'tools' / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# ---------------------------------------------------------------- the fleet

@dataclasses.dataclass
class Home:
    """A flotillad this machine reads: its own, or a Tender Binding."""
    label: str
    endpoint: str | None
    publication: str | None  # `<scope>:<name>`; None for this machine's own
    available: bool
    state: str


@dataclasses.dataclass
class Terminal:
    home: str       # label of the Home that listed it
    host: str       # by name, from its subject's address, else the row's home
    name: str       # the row's name, e.g. cleat/default
    key: tuple      # (resource.home, resource.name)
    subject: str | None  # the agent session's address
    stated: str | None   # why the fleet itself says it isn't reachable


@dataclasses.dataclass
class Result:
    terminal: Terminal
    outcome: str
    detail: str


def parse_rows(lines):
    """The rows of a table's NDJSON watch, up to its `synced` line."""
    rows = []
    for line in lines:
        line = line.strip()
        if not line:
            continue
        message = json.loads(line)
        if message.get('type') == 'rows':
            rows.extend(message.get('rows') or [])
        elif message.get('type') == 'synced':
            break
    return rows


def host_of(address, fallback):
    for part in (address or '').split('/'):
        if part.startswith('host:') and len(part) > 5:
            return part[5:]
    return fallback


def stated_reason(row):
    """What the fleet says about a terminal it can't reach: the facet's
    `reason` column, `unreachable`, which flotillad fills for every row and
    which counts only while `openable` isn't Realised."""
    openable = row.get('openable')
    if openable == 'Realised':
        return None
    reason = row.get('unreachable')
    return f'{openable}: {reason}' if openable and reason else str(reason or openable or '') or None


def realised_terminals(label, terminal_rows, session_rows):
    addresses = {(row.get('resource.home'), row.get('resource.name')): row.get('address') for row in session_rows}
    found = []
    for row in terminal_rows:
        if row.get('state') != 'Realised':
            continue
        subject = addresses.get((row.get('agent_session.home'), row.get('agent_session'))) if row.get('agent_session') else None
        home = row.get('resource.home') or '?'
        found.append(Terminal(label, host_of(subject, home), row.get('name') or row.get('resource.name') or '?',
                              (home, row.get('resource.name')), subject, stated_reason(row)))
    return found


def merge_homes(listed):
    """Replicas hold the whole fleet: each terminal once, by the first home
    that lists it."""
    seen, merged = set(), []
    for terminals in listed:
        for terminal in terminals:
            if terminal.key not in seen:
                seen.add(terminal.key)
                merged.append(terminal)
    return merged


def local_daemon_socket(env=os.environ):
    """Where Flotilla's own flotillad listens (provider.rs's rule)."""
    if env.get('FLOTILLA_DAEMON_SOCKET'):
        return env['FLOTILLA_DAEMON_SOCKET']
    if env.get('FLOTILLA_ROOT'):
        config = Path(env['FLOTILLA_ROOT']) / 'config'
    elif env.get('XDG_CONFIG_HOME'):
        config = Path(env['XDG_CONFIG_HOME']) / 'flotilla'
    elif env.get('HOME'):
        config = Path(env['HOME']) / '.config/flotilla'
    else:
        return None
    return str(config / 'run/flotilla.sock')


def homes_from_bindings(bindings):
    homes = []
    for binding in bindings:
        publication = binding.get('publication') or {}
        name = publication.get('name', '')
        if not (name == 'flotilla/http' or name.startswith('flotilla/http/')):
            continue
        state = binding.get('state') or {}
        state_name = state.get('state', 'unknown')
        detail = state_name if not state.get('reason') else f"{state_name} ({state['reason']})"
        scope = publication.get('scope', '?')
        homes.append(Home(f'{scope[:14]}:{name}', binding.get('local_endpoint'), f'{scope}:{name}',
                          state_name == 'available' and bool(binding.get('local_endpoint')), detail))
    return homes


def discover_homes():
    homes = []
    if not WINDOWS:
        socket_path = local_daemon_socket()
        if socket_path and os.path.exists(socket_path):
            homes.append(Home('local', socket_path, None, True, 'available'))
    try:
        out = subprocess.run(['tender', 'bindings', '--json'], capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired) as error:
        if not homes:
            raise RuntimeError(f"can't ask Tender for its Bindings: {error}")
        return homes
    if out.returncode != 0:
        if not homes:
            raise RuntimeError(f"tender bindings failed: {out.stderr.strip() or out.returncode}")
        return homes
    return homes + homes_from_bindings(json.loads(out.stdout))


# ---------------------------------------------------------- what Wheelhouse says

@dataclasses.dataclass
class Observation:
    """A subject's primary View as the Semantic Tree shows it."""
    wait: str | None   # props.wait.state; None until Wheelhouse built the View
    title: str = ''
    detail: str = ''
    content: str = ''
    size: tuple | None = None


def walk(nodes):
    for node in nodes or []:
        yield node
        yield from walk(node.get('children'))


def observe(nodes, entity):
    """The primary View of the workspace whose subject is `entity`: None when
    no such workspace is open, an Observation with `wait` None when it has
    no primary View built yet."""
    for node in walk(nodes):
        if node.get('kind') != 'workspace':
            continue
        if (node.get('props') or {}).get('subject') != entity:
            continue
        for view in walk(node.get('children')):
            props = view.get('props') or {}
            if view.get('kind') == 'view' and props.get('slot') == 'primary':
                wait = props.get('wait')
                terminal = props.get('terminal') or {}
                size = (terminal['cols'], terminal['rows']) if terminal.get('cols') and terminal.get('rows') else None
                return Observation(wait.get('state') if wait else None, (wait or {}).get('title', ''),
                                   (wait or {}).get('detail', ''), props.get('content', ''), size)
        return Observation(None)
    return None


def workspace_of(nodes, entity):
    for node in walk(nodes):
        if node.get('kind') == 'workspace' and (node.get('props') or {}).get('subject') == entity:
            return node.get('id')
    return None


def not_attached(terminal, reason):
    """Not attached: the fleet's own word for it is expected, anything else
    is a failure."""
    if terminal.stated:
        return Result(terminal, STATED, f'{reason}; the fleet says: {terminal.stated}')
    return Result(terminal, FAILED, reason)


def classify(terminal, observation):
    if observation is None:
        return not_attached(terminal, 'its workspace never opened')
    if observation.wait == 'none':
        if observation.size:
            return Result(terminal, ATTACHED, '%dx%d' % observation.size)
        shown = f' ({observation.content})' if observation.content and observation.content != 'terminal' else ''
        return Result(terminal, ATTACHED, 'size not drawn yet' + shown)
    if observation.wait is None:
        return not_attached(terminal, 'its primary View was never built')
    words = ': '.join(part for part in (observation.title, observation.detail) if part)
    return not_attached(terminal, f"{observation.wait}{' - ' + words if words else ' (no placeholder)'}")


def line(result):
    terminal = result.terminal
    return f"{TAGS[result.outcome]:<9} {terminal.host:<14} {terminal.subject or '(no agent session)'}  [{terminal.name}]  {result.detail}"


def summary(results, unreadable=()):
    counts = {kind: sum(1 for r in results if r.outcome == kind) for kind in TAGS}
    text = (f"{len(results)} terminals: {counts[ATTACHED]} attached, {counts[STATED]} not attached for a reason the fleet states, "
            f"{counts[FAILED]} failed")
    if unreadable:
        text += f"; {len(unreadable)} home{'s' if len(unreadable) != 1 else ''} unreadable"
    return text


def exit_code(results, unreadable=()):
    return 1 if unreadable or any(r.outcome == FAILED for r in results) else 0


# ------------------------------------------------------------- the throwaway

def tree_of(record, kind):
    event = record.get('event') or {}
    return event.get('tree') if event.get('kind') == kind else None


def row_shows(nodes, entity):
    return any(node.get('kind') == 'row' and (node.get('props') or {}).get('entity') == entity for node in walk(nodes))


def find_window(stream, deadline):
    while True:
        record = stream.next(deadline)
        if record is None:
            raise RuntimeError('Wheelhouse showed no window in time')
        tree = tree_of(record, 'placement')
        for node in walk(tree and tree.get('nodes')):
            if node.get('kind') == 'window':
                return node['id']


def audit_subject(client, terminal, window, timeout=30):
    """Open `terminal`'s subject as the protocol's "Opening a subject and
    waiting for it" has it: wait on one stream (include=placement) for the
    sidebar to show its row, then on a fresh one send `activate` once and
    read snapshots at or past its cursor until the primary Slot attaches,
    its start fails, or `timeout` seconds have passed, for the row and again
    for attaching. A row scrolled out of its region isn't placed, so the
    intent is sent after that deadline too and the Core answers for it. A
    stream that timed out can't be read again, which is why there are two."""
    entity = {'provider': PROVIDER, 'kind': SESSION_KIND, 'id': terminal.subject}
    deadline = time.monotonic() + timeout
    with client.events() as rows:
        while True:
            record = rows.next(deadline)
            if record is None or row_shows((tree_of(record, 'placement') or {}).get('nodes'), entity):
                break
    with client.events() as stream:
        status, body = client.post('/v1/intents/apply', {'intent': 'activate', 'owner': window, 'entity': entity})
        since = 0
        if status == 200:
            since = int(json.loads(body)['cursor'].rsplit(':', 1)[1])
        elif status != 503:
            # A 503 for the deadline may still have applied it: read on, never resend.
            return not_attached(terminal, f'opening its subject was refused ({status}): {body.strip()[:200]}')
        deadline = time.monotonic() + timeout
        observation, nodes = None, []
        while True:
            record = stream.next(deadline)
            if record is None:
                break
            tree = tree_of(record, 'snapshot')
            if tree is None or tree.get('generation', 0) < since:
                continue
            nodes = tree.get('nodes', [])
            observation = observe(nodes, entity)
            if observation and (observation.wait == 'failed' or (observation.wait == 'none' and observation.size)):
                break
    workspace = workspace_of(nodes, entity)
    if workspace:
        client.post('/v1/intents/apply', {'intent': 'close-workspace', 'owner': window, 'workspace': workspace})
    return classify(terminal, observation)


def audit_home(client, terminals, report, **options):
    """Each subject once, whatever number of its terminals are Realised."""
    with client.events() as stream:
        window = find_window(stream, time.monotonic() + options.get('timeout', 30))
    cache = {}
    for terminal in terminals:
        if terminal.subject is None:
            result = not_attached(terminal, 'no agent session names it, so there is nothing to open')
        else:
            if terminal.subject not in cache:
                cache[terminal.subject] = audit_subject(client, terminal, window, **options)
            result = dataclasses.replace(cache[terminal.subject], terminal=terminal)
        report(result)


class Stream:
    """`/v1/observed/events` as records, each read bounded by a deadline."""

    def __init__(self, connection):
        self.connection, self.dead = connection, False
        connection.request('GET', '/v1/observed/events?include=placement')
        self.response = connection.getresponse()
        if self.response.status != 200:
            raise RuntimeError(f'the event stream answered {self.response.status}')

    def next(self, deadline):
        """The next record, or None at the deadline or the stream's end. After
        a timeout the socket can't be read again, so it stays None."""
        while not self.dead:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None
            try:
                self.connection.sock.settimeout(remaining)
                line = self.response.readline()
            except (OSError, http.client.HTTPException):
                self.dead = True
                return None
            if not line:
                self.dead = True
                return None
            if line.strip():
                return json.loads(line)
        return None

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.connection.close()


class Client:
    def __init__(self, connect):
        self.connect = connect

    def events(self):
        return Stream(self.connect())

    def post(self, path, body):
        connection = self.connect()
        try:
            connection.request('POST', path, body=json.dumps(body), headers={'Content-Type': 'application/json'})
            response = connection.getresponse()
            return response.status, response.read().decode('utf-8', 'replace')
        except (OSError, http.client.HTTPException) as error:
            return 0, str(error)
        finally:
            connection.close()


@contextlib.contextmanager
def test_instance(binary, template, subscription):
    """A Wheelhouse of its own: a profile in a fresh directory, an endpoint
    of its own, nothing of the daily driver's."""
    driver = load_tool('daily_driver', 'daily-driver.py')
    with contextlib.ExitStack() as stack:
        profile = Path(tempfile.mkdtemp(prefix='wh-audit-'))
        stack.callback(shutil.rmtree, profile, ignore_errors=True)
        env = {**os.environ}
        env.pop('WHEELHOUSE_PANE_ID', None)
        if WINDOWS:
            path = r'\\.\pipe\wheelhouse-audit-' + uuid.uuid4().hex
            processes = stack.enter_context(driver.WindowsProcesses())
            stop_child = processes.stop
        else:
            runtime = stack.enter_context(tempfile.TemporaryDirectory(prefix='wh-audit-', dir='/tmp'))
            path = runtime + '/audit.sock'
            stop_child = driver.stop
        env['WHEELHOUSE_SOCKET'] = path
        command = [str(binary), '--user:' + str(profile / 'user'), '--project:' + str(profile / 'project'),
                   '--dashboard:' + str(profile / 'dashboards/audit'), '--andamento_socket:' + path,
                   '--andamento_config:' + str(template), subscription]
        with (profile / 'wheelhouse.log').open('w', encoding='utf-8') as output:
            options = dict(env=env, stdout=output, stderr=subprocess.STDOUT)
            app = processes.launch(command, **options) if WINDOWS else subprocess.Popen(command, start_new_session=True, **options)
        stack.callback(stop_child, app)
        try:
            driver.wait_ready(app, path)
        except RuntimeError as error:
            log = (profile / 'wheelhouse.log').read_text(errors='replace')[-800:]
            raise RuntimeError(f'{error}\n{log}')

        class Connection(driver.LocalHTTPConnection):
            def __init__(self):
                super().__init__(path)
                self.timeout = 15

        yield Client(Connection)


def read_home(home, table_names=('terminal_session', 'agent_session')):
    driver = load_tool('daily_driver', 'daily-driver.py')

    class Connection(driver.LocalHTTPConnection):
        def __init__(self):
            super().__init__(home.endpoint)
            self.timeout = 15

    tables = {}
    for table in table_names:
        connection = Connection()
        try:
            connection.request('GET', f'/tables/{table}/rows')
            response = connection.getresponse()
            if response.status != 200:
                raise RuntimeError(f'{table}: HTTP {response.status}')
            tables[table] = parse_rows(raw.decode('utf-8') for raw in iter(response.readline, b''))
        finally:
            connection.close()
    return tables


def subscription_arg(home):
    return '--flotilla_subscription' if home.publication is None else '--flotilla_subscription:' + home.publication


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--list', action='store_true', help='only list the Realised terminals the fleet publishes; start no Wheelhouse')
    parser.add_argument('--timeout', type=float, default=30, help='seconds to give each subject to show its row, and again to attach (default 30)')
    args = parser.parse_args(argv)

    homes = discover_homes()
    if not homes:
        print('no flotilla home found: no local flotillad and no flotilla/http Binding in Tender', file=sys.stderr)
        return 2
    unreadable, listed, per_home = [], [], []
    for home in homes:
        if not home.available:
            unreadable.append(home)
            print(f'UNREADABLE {home.label}: Binding is {home.state}', flush=True)
            continue
        try:
            tables = read_home(home)
        except (OSError, RuntimeError, ValueError, http.client.HTTPException) as error:
            unreadable.append(home)
            print(f'UNREADABLE {home.label}: {error}', flush=True)
            continue
        terminals = realised_terminals(home.label, tables['terminal_session'], tables['agent_session'])
        listed.append(terminals)
        per_home.append((home, terminals))
        print(f'home {home.label} ({home.state}): {len(terminals)} Realised terminals', flush=True)
    merged = merge_homes(listed)
    wanted = {terminal.key for terminal in merged}
    results = []

    def report(result):
        results.append(result)
        print(line(result), flush=True)

    if args.list:
        for terminal in merged:
            print(f"{terminal.host:<14} {terminal.subject or '(no agent session)'}  [{terminal.name}]  via {terminal.home}"
                  + (f'  fleet says: {terminal.stated}' if terminal.stated else ''))
        print(f'{len(merged)} Realised terminals across {len(per_home)} homes')
        return 1 if unreadable else 0

    binary = Path(os.environ.get('WHEELHOUSE_BIN', ROOT / ('build/wheelhouse' + EXE))).resolve()
    template = Path(os.environ.get('WHEELHOUSE_SIDEBAR_CONFIG', ROOT / 'data/sidebar/daily-driver.kdl')).resolve()
    if merged and not os.access(binary, os.X_OK):
        print(f'Wheelhouse binary not found: {binary}; build it or set WHEELHOUSE_BIN', file=sys.stderr)
        return 2
    options = dict(timeout=args.timeout)
    for home, terminals in per_home:
        mine = [t for t in terminals if t.key in wanted]
        wanted.difference_update(t.key for t in mine)
        if not mine:
            continue
        with test_instance(binary, template, subscription_arg(home)) as client:
            audit_home(client, mine, report, **options)
    print(summary(results, unreadable))
    return exit_code(results, unreadable)


if __name__ == '__main__':
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f'error: {error}', file=sys.stderr)
        sys.exit(1)
