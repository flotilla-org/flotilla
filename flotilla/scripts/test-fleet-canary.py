#!/usr/bin/env python3
"""Lifecycle scenarios at the canary's process and socket boundary (#2828)."""
import contextlib
import copy
import http.server
import importlib.util
import io
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.parse import unquote

spec = importlib.util.spec_from_file_location('fleet_canary', Path(__file__).with_name('fleet-canary.py'))
canary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(canary)

CREW_NAME = 'flotilla-crew'
CREW_EMAIL = 'flotilla-crew@flotilla.invalid'
# Live crews receive identity and Git settings through environment injection;
# user.name/user.email are empty in the repository config.
REPORT = {'checkout': 'worktree', 'environment': {
    'GIT_AUTHOR_NAME': CREW_NAME, 'GIT_AUTHOR_EMAIL': CREW_EMAIL,
    'GIT_COMMITTER_NAME': CREW_NAME, 'GIT_COMMITTER_EMAIL': CREW_EMAIL,
    'GIT_CONFIG_COUNT': '3', 'GIT_CONFIG_KEY_0': 'push.default', 'GIT_CONFIG_VALUE_0': 'current',
    'GIT_CONFIG_KEY_1': 'branch.fleet-canary.remote', 'GIT_CONFIG_VALUE_1': '.',
    'GIT_CONFIG_KEY_2': 'branch.fleet-canary.merge', 'GIT_CONFIG_VALUE_2': 'refs/heads/main'},
    'git': {'user.name': '', 'user.email': '', 'push.default': 'current',
            'GIT_AUTHOR_IDENT': f'{CREW_NAME} <{CREW_EMAIL}> 1791345600 +0000',
            'GIT_COMMITTER_IDENT': f'{CREW_NAME} <{CREW_EMAIL}> 1791345601 +0000'},
    'skills': ['consistency-review/SKILL.md'],
    'toolchain': {'cargo': 'cargo 1.99.0 (5f94df478 2026-08-27)', 'rustc': 'rustc 1.99.0 (b940084d7 2026-09-28)'}}


IMAGE = 'forgejo.lab.flotilla.work/lab/crew@sha256:' + 'a' * 64
ELSEWHERE = 'docker.io/library/crew@sha256:' + 'a' * 64
ENGINE = Path('/run/stand-in/docker.sock')
INSTANCE = 'fleet-canary-1'


class Process:
    def __init__(self, status=None):
        self.status = status

    def poll(self):
        return self.status


def provider(**table):
    return canary.CrewProvider('b3-docker', {
        'module': 'docker_engine', 'settings': {'endpoint': f'unix://{ENGINE}', 'slice': 'crews.slice'}, **table}, ENGINE)


class Processes:
    """Stand-in for the canary's flotillad, drydockd and flotilla, and for the host's Docker engine."""
    def __init__(self, root, failure=None):
        self.root = root
        self.failure = failure
        self.calls = []
        self.started = []
        self.instance = INSTANCE
        self.completed = False
        self.manifests = {}
        self.removed = []
        self.checkout = 'worktree'
        self.capabilities = {'storage': [{'kind': 'host_path'}, {'kind': 'volume'}], 'remaps_users': False}
        # Containers the engine is already removing, and those it refuses to.
        self.removing, self.refused = [], []
        self.others = []
        self.seen_running = False

    def containers(self):
        """The engine's containers by the instance that made them: a fleet crew's, and the probe's until
        its teardown reaps it."""
        running = {'fleet-container': 'b3-docker'}
        if 'drydockd' in self.started and not (self.completed and self.failure != 'container'):
            running['canary-container'] = self.instance
            running.update({container: self.instance for container in self.others})
        return {container: instance for container, instance in running.items() if container not in self.removed}

    def request(self, unix_socket, method, path):
        self.calls.append([method, str(unix_socket), path])
        if unix_socket == ENGINE:
            if method == 'DELETE':
                container = path.removeprefix('/containers/').partition('?')[0]
                if self.containers()[container] != self.instance:
                    raise AssertionError(f"the canary removed another's container {container}")
                if container in self.removing:
                    raise canary.Answered(path, 409, f'{{"message":"removal of container {container} is already in progress"}}')
                if container in self.refused:
                    raise canary.Answered(path, 500, f'{{"message":"driver failed to remove {container}"}}')
                self.removed.append(container)
                return None
            if method == 'POST':
                container = path.removeprefix('/containers/').removesuffix('/wait?condition=removed')
                self.removing.remove(container)
                self.removed.append(container)
                return {'StatusCode': 137}
            query = unquote(path.partition('?')[2])
            label, = json.loads(query.partition('filters=')[2])['label']
            if 'all=1' not in query:
                raise AssertionError('a stopped container is a leftover too')
            return [{'Id': container} for container, instance in self.containers().items()
                    if label == f'drydock.provider={instance}']
        if unix_socket != self.root / 'drydock/run/drydock.sock':
            raise AssertionError('the canary must ask only its own drydockd and the crews\' engine')
        if self.failure == 'dead-drydockd' and self.completed is False and method == 'GET' and path != '/v1/hello':
            raise canary.CanaryFailure('drydockd does not answer')
        if path == '/v1/hello':
            return {}
        if (method, path) == ('GET', f'/v1/providers/{self.instance}'):
            return {'capabilities': self.capabilities}
        environments = f'/v1/providers/{self.instance}/environments'
        if method == 'GET' and path == environments:
            gone = (self.completed and self.failure != 'environment') or 'canary-environment' in self.removed
            return [] if gone else [{'id': 'canary-environment'}]
        if (method, path) == ('DELETE', f'{environments}/canary-environment'):
            self.removed.append('canary-environment')
            return None
        raise AssertionError([method, path])

    def start(self, args, log):
        self.calls.append(args)
        name = Path(args[0]).name
        self.started.append(name)
        if name == 'git':
            if '--listen=127.0.0.1' not in args:
                raise AssertionError('the scratch repository must be served on loopback alone')
            return Process()
        if name == 'drydockd':
            config = Path(args[args.index('--config') + 1])
            self.providers = canary.tomllib.loads(config.read_text())['providers']
            self.instance, = self.providers
            socket = Path(args[args.index('--socket') + 1])
            if not config.is_relative_to(self.root) or not socket.is_relative_to(self.root):
                raise AssertionError('drydockd escaped the canary root')
            if socket.parent.stat().st_mode & 0o777 != 0o700:
                raise AssertionError('drydockd refuses a socket directory others can enter')
            if self.failure == 'panic':
                log.write("starting\n\nthread 'main' (71) panicked at src/main.rs:7:9:\nno provider host: its path is\n"
                          '  /nowhere\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n')
                return Process(101)
            if self.failure == 'drydockd':
                log.write('starting\ndrydockd: no provider host\n')
                return Process(1)
            return Process()
        if '--config-dir' not in args or '--state-dir' not in args or '--socket' not in args:
            raise AssertionError('canary must isolate every daemon directory')
        for option in ('--config-dir', '--state-dir', '--socket'):
            if not Path(args[args.index(option) + 1]).is_relative_to(self.root):
                raise AssertionError('daemon directory escaped the canary root')
        self.daemon = canary.tomllib.loads((Path(args[args.index('--config-dir') + 1]) / 'daemon.toml').read_text())
        if self.daemon.get('host_name') != canary.CANARY_HOST_NAME:
            raise AssertionError("the probe daemon must not take this machine's host name")
        if [drydock['socket'] for drydock in self.daemon['drydock']['drydockd']] != [str(self.root / 'drydock/run/drydock.sock')]:
            raise AssertionError("the probe daemon must reach the canary's own drydockd alone")
        # As flotillad does, which keeps an id it finds, and makes one only where there is none.
        state = Path(args[args.index('--state-dir') + 1]) / self.daemon['machine_id'] / 'host-id'
        self.host = state.read_text().strip() if state.exists() else 'another-id'
        return Process()

    # The engine's records of one probe convoy: what each table lists and the states its log shows.
    LAUNCH, VESSEL = 'convoy-1f#7', 'convoy-1f-work#9'
    ENVIRONMENT, SESSION, CHECKOUT = 'env-convoy-1f-work-9', 'convoy-1f-work-probe#11', 'checkout-convoy-1f#7-ab#8'

    def records(self):
        """Each table's rows as (row, states its log passed through), by table."""
        done, failure = self.completed, self.failure

        def lifecycle(name, ended, **fields):
            # Realised while the probe runs; once released, Gone and Released unless `ended` says otherwise.
            if not done:
                return {'resource.name': name, 'state': 'Realised', **fields}, ['Realised']
            state, ending = ended
            return {'resource.name': name, 'state': state, 'ending': ending, **fields}, ['Realised', state]

        released = ('Gone', 'Released')
        convoy_states = ['Open'] + ([] if not done or failure == 'settlement' else
                                    ['Abandoned', 'Retired'] if failure == 'abandoned' else
                                    ['Delivered'] if failure == 'retirement' else ['Delivered', 'Retired'])
        convoy = {'resource.name': self.LAUNCH, 'project': 'project:fleet-canary', 'state': convoy_states[-1],
                  'cause': 'Operator' if failure == 'abandoned' else None,
                  'reason': 'abandoned by test' if failure == 'abandoned' else None}
        session = lifecycle(self.SESSION, released, holder='vessel:' + self.VESSEL)
        if failure == 'terminal':
            session = ({'resource.name': self.SESSION, 'state': 'GaveUp', 'holder': 'vessel:' + self.VESSEL,
                        'cause_detail': 'cleat refused the launch'}, [])
        lost = {'resource.name': 'terminal-lost', 'state': 'Gone', 'ending': 'Lost', 'holder': 'vessel:' + self.VESSEL}
        sessions = [(lost, ['Realised', 'Gone']), session]
        # A crew's terminal that ends at every launch: before one is seen running, or after.
        if failure == 'terminal-ends' or (failure == 'terminal-ends-later' and self.seen_running):
            sessions = [(lost, ['Realised', 'Gone']), ({**session[0], 'state': 'Gone', 'ending': 'Failed', 'ending_reason':
                        'fleet-canary exited with code 1 at launch; its last output: version GLIBC_2.39 not found'}, ['Realised', 'Gone'])]
        vessel = {'resource.name': self.VESSEL, 'state': 'GaveUp', 'convoy': self.LAUNCH,
                  'cause_detail': 'adoption failed: the environment is stopped'}
        environment = {'resource.name': self.ENVIRONMENT, 'state': 'Requested', 'holder': 'vessel:' + self.VESSEL,
                       'last_failure_cause_detail': 'bootstrap: its agent did not answer'}
        return {
            'convoy': [(convoy, convoy_states)],
            'artifact': [] if failure == 'terminal-ends-later' else [({'resource.name': 'report-1', 'artifact_kind': 'test-report', 'subject': 'fleet-canary-report',
                           'convoy': self.LAUNCH}, [])],
            'vessel': [(vessel, [])] if failure == 'agent' else [lifecycle(self.VESSEL, ('Realised', None) if failure == 'resources' else
                                 ('Gone', 'Lost') if failure == 'lost' else released, convoy=self.LAUNCH)],
            'environment': [(environment, [])] if failure == 'agent' else [lifecycle(self.ENVIRONMENT, released, holder='vessel:' + self.VESSEL)],
            'terminal_session': sessions,
            'checkout': [lifecycle(self.CHECKOUT, released, holder='convoy:' + self.LAUNCH)],
        }

    def rows(self, daemon_socket, table):
        self.calls.append(['GET', str(daemon_socket), table])
        if daemon_socket != self.root / 'config/run/flotilla.sock':
            raise AssertionError('probe must read only its own daemon')
        host = {'resource.home': 'home', 'resource.name': self.host}
        observed = {
            'host': [host] + ([{'resource.home': 'fleet', 'resource.name': 'fleet-host'}] if self.failure == 'federated' else []),
            'host_observation_providers': [{**host, 'key': 'other', 'readiness': 'Ready', 'readiness_reason': None}] + (
                [] if self.failure == 'no-provider' else
                [{**host, 'key': self.instance, 'readiness': 'Unavailable', 'readiness_reason': 'engine refused the slice'}]
                if self.failure == 'provider' else
                [{**host, 'key': 'docker', 'class': 'Container', 'readiness': 'Unknown', 'readiness_reason': None}]
                if self.failure == 'own-engine' else
                [{**host, 'key': self.instance, 'readiness': 'Ready', 'readiness_reason': None}]),
        }
        if table in observed:
            return observed[table]
        kind, _, log = table.partition('.')
        records = self.records()[kind]
        self.seen_running |= table == 'terminal_session.log'
        if log != 'log':
            return [row for row, _ in records]
        return [{'name': row['resource.name'], 'to': state} for row, states in records for state in states]

    def reap_host_cleat(self, root, binary):
        if root != self.root:
            raise AssertionError('cleanup escaped the canary root')
        self.calls.append(['reap-host-cleat', str(root)])

    def run(self, args, *, cwd=None):
        self.calls.append(args)
        if args[0] == 'git':
            # Git repository construction is real; only calls to the daemons and the engine are fake.
            return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL)
        if Path(args[0]).name == 'drydockd':
            if args[1] != '--config' or args[3:] != ['--check']:
                raise AssertionError(args)
            if self.failure == 'drydockd-config':
                raise canary.CanaryFailure('unknown field `slice`')
            return ''
        if Path(args[0]).name != 'flotilla' or args[1:4] != ['--socket', str(self.root / 'config/run/flotilla.sock'), '--json']:
            raise AssertionError('all CLI calls must use the incoming binary and canary socket')
        command = args[4:]
        if command[:2] == ['manifest', 'apply']:
            path = Path(command[3])
            # The CLI process boundary must consume the actual manifest bytes;
            # a missing retired payload cannot be accepted by the stand-in.
            doc = json.loads(path.read_text())
            self.manifests[doc['kind']] = doc
            return ''
        if command[:2] == ['project', 'add']:
            repo = Path(command[2])
            # The scratch branch uses local main as its real upstream so an
            # unchanged probe passes ordinary integration checks without a forge.
            subprocess.check_call(['git', '-C', str(repo), 'branch', 'fleet-canary'], stdout=subprocess.DEVNULL)
            upstream = subprocess.check_output(['git', '-C', str(repo), 'rev-parse', 'fleet-canary@{upstream}'], text=True).strip()
            head = subprocess.check_output(['git', '-C', str(repo), 'rev-parse', 'HEAD'], text=True).strip()
            if upstream != head:
                raise AssertionError('local upstream must contain the probe commit')
            remote = subprocess.check_output(['git', '-C', str(repo), 'remote', 'get-url', 'origin'], text=True).strip()
            if remote != 'git://forgejo.lab.flotilla.work:443/upstream':
                raise AssertionError('the recorded remote must be one a vessel reaches')
            return ''
        if command[:2] == ['convoy', 'start']:
            if self.failure == 'admission':
                raise canary.CanaryFailure('canary admission failed')
            if command[command.index('--agent') + 1] != 'fleet-canary' or '--no-attach' not in command:
                raise AssertionError('probe must use the credential-free agent without attachment')
            return ''
        if command[:3] == ['artifact', 'get', 'artifact/report-1']:
            report = copy.deepcopy(REPORT)
            report['checkout'] = self.checkout
            if self.failure == 'skills':
                report['skills'] = []
            Path(command[command.index('--output') + 1]).write_text(json.dumps(report))
            return ''
        if command[:2] == ['crew', 'supervise'] and 'resume' in command:
            self.completed = True
            return ''
        raise AssertionError(args)


class Contract(unittest.TestCase):
    def exercise(self, failure=None, *, image=IMAGE, token=True, storage_host=None, **processes_have):
        """The gate, up to its cleanup: the failure it named, if any, its boundary, and what it printed."""
        message, processes, _ = self.exercised(failure, image, token, storage_host, processes_have)
        return message, processes

    def exercised(self, failure, image, with_token, storage_host, processes_have):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            release = root / 'release'
            release.mkdir()
            (release / 'fleet-canary-agent.sh').write_text('#!/bin/bash\n')
            if with_token:
                token = root / '.config/flotilla/credentials/lab-forgejo-registry-pull.token'
                token.parent.mkdir(parents=True)
                token.write_text('test-registry-token\n')
            processes = Processes(root / 'probe', failure)
            vars(processes).update(processes_have)
            table = {} if storage_host is None else {'storage_host': storage_host}
            gate = canary.Canary(release, root / 'probe', processes, timeout=0.02, host_home=root, image=image,
                                 provider=provider(**table), instance=INSTANCE)
            with contextlib.redirect_stdout(io.StringIO()) as stdout:
                if failure:
                    with self.assertRaises(canary.CanaryFailure) as error:
                        gate.exercise()
                    return str(error.exception), processes, stdout.getvalue()
                gate.exercise()
            return None, processes, stdout.getvalue()

    # The host CLI is a process-boundary fake: live declarations win and only
    # a successful response without the named credential permits defaults.
    def test_canary_image_requires_explicit_built_identity(self):
        # Cover absent, empty and mutable inputs, a local ID, which drydock does not run, malformed
        # digests and whitespace; no previous baseline can be selected implicitly.
        self.assertEqual(canary.canary_image(IMAGE), IMAGE)
        for image in [None, '', 'crew:latest', 'sha256:' + 'a' * 64, 'registry.example/crew@sha256:' + 'g' * 64,
                      'registry.example/crew@sha256:' + 'a' * 65, ' ' + IMAGE]:
            with self.subTest(image=image), self.assertRaisesRegex(canary.CanaryFailure, 'FLEET_CANARY_IMAGE'):
                canary.canary_image(image)

    @staticmethod
    def this_host(args):
        """The installed client saying which host this is: `kiwi`, whose home is `home`."""
        if args[2:] == ['host', 'list']:
            return json.dumps({'hosts': [{'host': 'feta', 'is_local': False}, {'host': 'kiwi', 'is_local': True}]})
        assert args[2:] == ['host', 'kiwi', 'status'], args
        return json.dumps({'node': {'node_id': 'home'}, 'environment_id': 'host:kiwi'})

    def declared(self, answer):
        """The installed client answering `answer` for the credential declarations of host `kiwi`."""
        def run(_, args, *, cwd=None):
            if args[2] == 'host':
                return self.this_host(args)
            assert args[2:] == ['table', 'credential_spec'], args
            return answer
        return patch.object(canary.Commands, 'run', run)

    @staticmethod
    def host(convoys, vessels):
        """The installed client answering for host `kiwi`: `convoys` as (name, project), `vessels` as
        (launch, convoy, host, the facts its environment records, if it has one)."""
        def at(name, **row):
            return {'resource.home': 'home', 'resource.name': name, **row}
        environed = [vessel for vessel in vessels if vessel[3] is not None]
        tables = {
            'convoy': [at(name, project=f'project:{project}') for name, project in convoys],
            'vessel': [at(f'{convoy}-work#{launch}', launch=launch, convoy=convoy, host=host) for launch, convoy, host, _ in vessels],
            'environment': [at(f'env-{launch}', holder=f'vessel:{convoy}-work#{launch}') for launch, convoy, _, _ in environed]
            + [at('host-direct-kiwi', holder=None)],
            'environment_launch_facts': [at(f'env-{launch}', **facts) for launch, _, _, facts in environed],
        }

        def run(self, args, *, cwd=None):
            if args[2] == 'host':
                return Contract.this_host(args)
            assert args[2] == 'table', args
            return json.dumps(tables[args[3]])
        return patch.object(canary.Commands, 'run', run)

    # The newest vessel among flotilla's crews on this host names the image, however much newer another
    # project's or host's crews are; a crew whose image only this host holds names none.
    def test_canary_image_is_the_one_flotilla_crews_run(self):
        def image(digit):
            return {'local_image_id': 'sha256:' + digit * 64, 'registry_digest': None}
        convoys = [('convoy-f#1', 'flotilla'), ('convoy-p#1', 'porthole')]
        older = (9, 'convoy-f#1', 'kiwi', image('a'))
        newest = (10, 'convoy-f#1', 'kiwi', {**image('b'), 'registry_digest': 'forgejo.example/lab/crew@sha256:' + 'b' * 64})
        porthole = (11, 'convoy-p#1', 'kiwi', image('c'))
        elsewhere = (12, 'convoy-f#1', 'feta', image('d'))
        host_direct = (13, 'convoy-f#1', 'kiwi', None)
        with patch.dict(os.environ, {}, clear=True):
            for vessels in ([older, newest, porthole, elsewhere, host_direct], [host_direct, elsewhere, porthole, newest, older]):
                with self.host(convoys, vessels):
                    self.assertEqual(canary.live_canary_image(io.StringIO()), 'forgejo.example/lab/crew@sha256:' + 'b' * 64)
            with self.host(convoys, [older, porthole]):
                with self.assertRaisesRegex(canary.CanaryFailure, 'pinned in a registry; set FLEET_CANARY_IMAGE'):
                    canary.live_canary_image(io.StringIO())
                self.assertEqual(canary.live_canary_image(io.StringIO(), IMAGE), IMAGE, "the crew provider's own")
                with self.assertRaisesRegex(canary.CanaryFailure, 'pinned by digest'):
                    canary.live_canary_image(io.StringIO(), 'registry.example/crew:latest')
        with patch.dict(os.environ, {'FLEET_CANARY_IMAGE': IMAGE}), patch.object(canary.Commands, 'run') as run:
            self.assertEqual(canary.live_canary_image(io.StringIO()), IMAGE)
            run.assert_not_called()

    # Without a flotilla crew image the gate refuses, saying so, and has started nothing.
    def test_no_flotilla_crew_image_refuses_before_starting(self):
        porthole = (1, 'convoy-p#1', 'kiwi', {'local_image_id': 'sha256:' + 'c' * 64})
        convoys = [('convoy-p#1', 'porthole')]
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, {}, clear=True), \
                self.host(convoys, [porthole]), patch.object(canary, 'live_registry_spec', return_value=None), \
                patch.object(canary, 'crew_provider', return_value=provider()), patch.object(canary.Commands, 'request') as request, \
                patch.object(canary.tempfile, 'mkdtemp', return_value=directory), \
                patch.object(canary.Commands, 'start') as start, contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()) as stderr:
            self.assertEqual(canary.main([directory]), 1)
            start.assert_not_called()
            request.assert_not_called()
            self.assertIn('no flotilla crew image on this host', stderr.getvalue())
            self.assertEqual(sorted(path.name for path in Path(directory).iterdir()), ['commands.log'])

    # The installed client's table holds every home's declarations: this host's is used, whichever
    # home the row before it is of, and a client that fails is no evidence there is none.
    def test_live_registry_lookup(self):
        row = {'consumer': 'DockerRegistry', 'consumer_registry': 'live.example', 'consumer_username': 'live-user',
               'source': 'File', 'source_path': '/host/token', 'lifecycle': 'Static'}
        live = {'consumer': {'adapter': 'docker-registry', 'registry': 'live.example', 'username': 'live-user'},
                'source': {'kind': 'file', 'path': '/host/token'}, 'lifecycle': 'static'}

        def at(home, name=canary.REGISTRY_CREDENTIAL, **fields):
            return {'resource.home': home, 'resource.name': name, **row, **fields}
        theirs = at('elsewhere', source_path='/their/token')
        for rows, expected in [([], None), ([at('home', 'other')], None), ([theirs], None), ([theirs, at('home')], live)]:
            with self.subTest(rows=rows), self.declared(json.dumps(rows)):
                self.assertEqual(canary.live_registry_spec(io.StringIO()), expected)
        with patch.object(canary.Commands, 'run', side_effect=canary.CanaryFailure('host unavailable')):
            with self.assertRaisesRegex(canary.CanaryFailure, 'host unavailable'):
                canary.live_registry_spec(io.StringIO())

    # Registry declarations and grants must precede admission; material stays on
    # the host. This is manifest/CLI glue, exercised through the process fake.
    def test_registry_spec_and_project_grant_applied_before_admission(self):
        _, processes = self.exercise()
        credential = processes.manifests['CredentialSpec']
        self.assertEqual(credential['metadata']['name'], canary.REGISTRY_CREDENTIAL)
        self.assertEqual(credential['spec']['consumer'], {
            'adapter': 'docker-registry', 'registry': 'forgejo.lab.flotilla.work', 'username': 'flotilla-crew'})
        self.assertEqual(credential['spec']['source']['kind'], 'file')
        self.assertNotIn('/probe/home/', credential['spec']['source']['path'])
        self.assertEqual(processes.manifests['CredentialGrant']['spec'], {
            'selector': {'host_action': {'action': 'image-pull', 'hosts': [processes.host]}}, 'credentials': [canary.REGISTRY_CREDENTIAL]})
        # The fleet's image cache is where the daemon looks for the credential that pulls the image.
        self.assertEqual(processes.manifests['FleetDesignation']['spec']['image_cache'], {
            'repository': IMAGE.partition('@')[0], 'pull_credential': canary.REGISTRY_CREDENTIAL,
            'push_credential': canary.REGISTRY_CREDENTIAL})
        admission = next(i for i, call in enumerate(processes.calls) if call[4:6] == ['convoy', 'start'])
        credential_apply = next(i for i, call in enumerate(processes.calls)
                                if call[-1].endswith('/lab-forgejo-registry-pull.json'))
        self.assertLess(credential_apply, admission)

    # An image in another registry needs neither the lab's credential nor its token file, and its probe
    # is a fleet all the same: without one, its daemon delivers no message.
    def test_an_image_in_another_registry_needs_no_credential(self):
        _, processes = self.exercise(image=ELSEWHERE, token=False)
        self.assertNotIn('CredentialSpec', processes.manifests)
        self.assertNotIn('CredentialGrant', processes.manifests)
        self.assertEqual(processes.manifests['FleetDesignation']['spec'], {
            'fleet': canary.CANARY_FLEET, 'project': 'fleet-canary', 'homes': [canary.NO_TENDER_HOME]})
        applied = next(i for i, call in enumerate(processes.calls) if call[-1].endswith('/fleet.json'))
        self.assertLess(applied, next(i for i, call in enumerate(processes.calls) if call[4:6] == ['convoy', 'start']))

    # Live declarations override every default. Enumerate tilde and absolute
    # paths, nested paths and spaces; never read even the temporary token contents.
    def test_live_registry_host_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            for relative in ('token', 'nested/token with spaces'):
                token = home / relative
                token.parent.mkdir(parents=True, exist_ok=True)
                token.write_text('test-registry-token\n')
                for path in ('~/' + relative, str(token)):
                    live = {'consumer': {'adapter': 'docker-registry', 'registry': 'other.example',
                                         'username': 'other-user'},
                            'source': {'kind': 'file', 'path': path}, 'lifecycle': 'static'}
                    with self.subTest(path=path), patch.object(Path, 'read_text', side_effect=AssertionError('token read')):
                        resolved = canary.registry_credential(home, 'other.example/crew@sha256:1', live)
                        self.assertEqual(resolved['consumer'], live['consumer'])
                        self.assertEqual(resolved['source']['path'], str(token))
                        self.assertEqual(live['source']['path'], path)

    # A present but unsuitable declaration must fail with a named diagnostic
    # instead of a traceback or defaults. Cover missing/invalid shape and paths.
    def test_invalid_registry_declarations(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            valid = {'consumer': {'adapter': 'docker-registry', 'registry': 'forgejo.lab.flotilla.work'},
                     'source': {'kind': 'file', 'path': str(home)}, 'lifecycle': 'static'}
            cases = [({}, 'expected docker-registry'),
                     ([], 'invalid credential declaration'),
                     ({**valid, 'consumer': {'adapter': 'gh'}}, 'expected docker-registry'),
                     ({**valid, 'source': {'kind': 'env'}}, 'expected docker-registry'),
                     ({**valid, 'source': {'kind': 'file'}}, 'token path'),
                     ({**valid, 'source': None}, 'expected docker-registry'),
                     ({key: value for key, value in valid.items() if key != 'lifecycle'}, 'lifecycle'),
                     ({**valid, 'lifecycle': []}, 'lifecycle')]
            for path in ('', None, 42, 'relative', '~', '~other/token', str(home)):
                diagnostic = ('token path' if not isinstance(path, str) or not path
                              else 'missing token file' if path == str(home) else 'absolute')
                cases.append(({**valid, 'source': {'kind': 'file', 'path': path}}, diagnostic))
            for live, diagnostic in cases:
                with self.subTest(live=live), self.assertRaisesRegex(
                        canary.CanaryFailure, canary.REGISTRY_CREDENTIAL + '.*' + diagnostic):
                    canary.registry_credential(home, IMAGE, live)

    # Rows this script cannot read, and answers that are not rows, keep the named diagnostic.
    def test_invalid_host_registry_records(self):
        ours = {'resource.home': 'home', 'resource.name': canary.REGISTRY_CREDENTIAL}
        for answer in ('invalid-json', '{}', '[{}]', '[null]', json.dumps([ours]), json.dumps([{**ours, 'consumer': None}])):
            with self.subTest(answer=answer), self.declared(answer):
                with self.assertRaisesRegex(canary.CanaryFailure, canary.REGISTRY_CREDENTIAL + '.*invalid host'):
                    canary.live_registry_spec(io.StringIO())

    # Missing host material fails before starting a daemon or admitting a convoy.
    def test_missing_registry_token_fails_before_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'fleet-canary-agent.sh').write_text('#!/bin/bash\n')
            processes = Processes(root / 'probe')
            gate = canary.Canary(root, root / 'probe', processes, host_home=root, image=IMAGE)
            with self.assertRaisesRegex(canary.CanaryFailure, 'lab-forgejo-registry-pull: missing token file:') as error:
                gate.prepare()
            self.assertIn(str(root / '.config/flotilla/credentials/lab-forgejo-registry-pull.token'), str(error.exception))
            self.assertEqual(processes.calls, [])

    @contextlib.contextmanager
    def drydock(self, config):
        """A host home whose drydockd has `config`, or none."""
        with tempfile.TemporaryDirectory() as directory, patch.dict(os.environ, {}, clear=True):
            if config is not None:
                (Path(directory) / '.config/drydock').mkdir(parents=True)
                (Path(directory) / '.config/drydock/drydock.toml').write_text(config)
            yield Path(directory)

    # The canary's instance takes from the host's what decides how a crew starts, and nothing that
    # would have it hold, or publish as, what the host's does.
    def test_probe_takes_the_hosts_crew_provider(self):
        config = """
[providers.crews]
module = "docker_engine"
settings = { endpoint = "unix:///run/user/1000/docker.sock", slice = "flotilla-crews.slice", pull_seconds = 900, tls = true }
overcommit = { memory = 1.5 }
storage_host = "b3"
ownership = "account"
size = { cpus = 8 }

[providers.elsewhere]
module = "docker_engine"
settings = { endpoint = "unix:///run/docker.sock" }
parent = "bridge"

[providers.remote]
module = "docker_engine"
settings = { endpoint = "https://docker.example:2376" }

[providers.cloud]
module = "e2b"
credential = { kind = "file", path = "/token" }
"""
        with self.drydock(config) as home:
            chosen = canary.crew_provider(home)
            self.assertEqual((chosen.name, chosen.engine), ('crews', Path('/run/user/1000/docker.sock')))
            table = canary.tomllib.loads(chosen.probe_table('fleet-canary-1', 'id-of-this-host'))['providers']
        self.assertEqual(table, {'fleet-canary-1': {
            'module': 'docker_engine', 'overcommit': {'memory': 1.5}, 'storage_host': 'id-of-this-host',
            'settings': {'endpoint': 'unix:///run/user/1000/docker.sock', 'slice': 'flotilla-crews.slice',
                         'pull_seconds': 900, 'tls': True}}})
        # An engine that cannot mount this machine's files has no storage host, and the probe claims none.
        self.assertNotIn('storage_host', provider().probe_table('fleet-canary-1', 'id-of-this-host'))

    # flotilla has a crew work in the host's worktree only where the instance's storage_host is the id of
    # its host, so the probe's names the id its own flotillad has, whatever the host's says.
    def test_the_probes_storage_is_its_own_hosts(self):
        _, processes = self.exercise(storage_host='b3')
        self.assertEqual(processes.providers[INSTANCE]['storage_host'], processes.host)

    # Where the engine mounts this machine's files, a crew that clones is not the crew this host starts.
    # Elsewhere it is, and the canary says why.
    def test_a_clone_is_a_failure_where_the_worktree_mounts(self):
        mounts = {'storage': [{'kind': 'host_path'}]}
        for capabilities in ({**mounts, 'remaps_users': False}, mounts):
            with self.subTest(capabilities=capabilities):
                message, _ = self.exercise('clone', storage_host='b3', checkout='clone', capabilities=capabilities)
                self.assertIn("works in a clone, and not in this machine's worktree, which instance b3-docker mounts", message)
        for storage_host, capabilities, why in [(None, mounts, 'instance b3-docker names no storage_host'),
                                                ('b3', {**mounts, 'remaps_users': True}, 'maps users'),
                                                ('b3', {'storage': []}, 'mounts no files')]:
            with self.subTest(why=why):
                message, _, said = self.exercised(None, IMAGE, True, storage_host, {'checkout': 'clone', 'capabilities': capabilities})
                self.assertIsNone(message)
                self.assertRegex(said, f'on a clone: .*{why}')

    # A host with no instance that makes its crews here is refused with the reason, whatever its
    # daemon.toml says; one with several says which its crews run on.
    def test_a_host_without_one_crew_provider_is_refused(self):
        def docker(name):
            return f'[providers.{name}]\nmodule = "docker_engine"\nsettings = {{ endpoint = "unix:///{name}.sock" }}\n'
        for config, diagnostic in [(None, 'cannot read'), ('providers = [', 'cannot read'), ('', 'runs no crews in Docker'),
                                   ('[providers.cloud]\nmodule = "e2b"\n', 'runs no crews in Docker'),
                                   (docker('a') + docker('b'), r'several docker_engine instances .*a, b.*FLEET_CANARY_PROVIDER')]:
            with self.subTest(config=config), self.drydock(config) as home:
                (home / '.config/flotilla').mkdir(parents=True)
                (home / '.config/flotilla/daemon.toml').write_text('[docker_vessels]\nslice = "crews.slice"\nmemory_ceiling_gib = 8\n')
                with self.assertRaisesRegex(canary.CanaryFailure, 'crew provider: .*' + diagnostic):
                    canary.crew_provider(home)
        with self.drydock(docker('a') + docker('b')) as home:
            with patch.dict(os.environ, {'FLEET_CANARY_PROVIDER': 'b'}):
                self.assertEqual(canary.crew_provider(home).engine, Path('/b.sock'))
            other = home / 'rootful.toml'
            other.write_text(docker('rootful'))
            with patch.dict(os.environ, {'FLEET_CANARY_DRYDOCK_CONFIG': str(other)}):
                self.assertEqual(canary.crew_provider(home).name, 'rootful')
            with patch.dict(os.environ, {'FLEET_CANARY_PROVIDER': 'c'}), \
                    self.assertRaisesRegex(canary.CanaryFailure, "names 'c'.*it has \\['a', 'b'\\]"):
                canary.crew_provider(home)

    # The probe never reaches the account's Tender (#4708): it is found by uid, so the probe names a
    # private Tender root where none runs, whatever the operator's environment says.
    def test_probe_has_no_account_tender(self):
        with patch.dict(os.environ, {'XDG_RUNTIME_DIR': '/run/user/1000', 'TENDER_ROOT': '/ambient/tender'}):
            environment = canary.isolated_environment(Path('/release'), Path('/probe'))
        self.assertEqual(environment['TENDER_ROOT'], '/probe/tender')
        self.assertNotIn('XDG_RUNTIME_DIR', environment)

    # CLI failures may put structured diagnostics on stdout, stderr, or both.
    # Exercise the actual subprocess boundary, including empty streams.
    def test_command_failure_preserves_both_streams(self):
        commands = canary.Commands({}, io.StringIO())
        for stdout, stderr in [('{"error":"admission refused"}', ''),
                               ('', 'daemon unavailable'),
                               ('{"error":"admission refused"}', 'daemon warning'), ('', '')]:
            with self.subTest(stdout=stdout, stderr=stderr):
                with self.assertRaises(canary.CanaryFailure) as error:
                    commands.run([os.sys.executable, '-c',
                                  'import sys; print(sys.argv[1]); print(sys.argv[2], file=sys.stderr); sys.exit(1)',
                                  stdout, stderr])
                self.assertIn('stdout: ' + stdout, str(error.exception))
                self.assertIn('stderr: ' + stderr, str(error.exception))

    # An early setup failure must remain visible even before daemon.log exists.
    def test_real_setup_failure_preserves_original_error(self):
        spec = importlib.util.spec_from_file_location('real_canary', Path(__file__).with_name('test-fleet-canary-real.py'))
        real = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(real)
        with patch.object(os.sys, 'argv', ['test', *(f'/unused/{name}' for name in real.PROGRAMS)]), \
                patch.object(real, 'stage', side_effect=OSError('original setup failure')), \
                contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(OSError, 'original setup failure'):
                real.main()

    # A missing executable must be named before anything else runs, this suite included.
    def test_missing_executable_names_binary(self):
        script = Path(__file__).with_name('test-fleet-canary.sh')
        for present, missing in [((), 'FLEET_CANARY_FLOTILLA'), (('FLEET_CANARY_FLOTILLA',), 'FLEET_CANARY_FLOTILLAD'),
                                 (('FLEET_CANARY_FLOTILLAD',), 'FLEET_CANARY_FLOTILLA')]:
            with self.subTest(present=present), tempfile.TemporaryDirectory() as directory:
                env = {name: value for name, value in os.environ.items() if not name.startswith('FLEET_CANARY_FLOTILLA')}
                env.update({name: '/bin/true' for name in present})
                # A python3 that records being run shows whether the script got past its check.
                stub = Path(directory) / 'python3'
                stub.write_text(f'#!/bin/sh\ntouch {directory}/ran\n')
                stub.chmod(0o755)
                env['PATH'] = f'{directory}:{env.get("PATH", "/usr/bin:/bin")}'
                result = subprocess.run(['bash', str(script)], env=env, capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(missing + ' must name the built executable', result.stderr)
                self.assertFalse((Path(directory) / 'ran').exists())

    # No active daemon, service or generation link may be used by the probe.
    # A successful run observes Running before completion and reaps only its own resources.
    def test_isolated_launch_baseline_completion_and_reaping(self):
        _, processes = self.exercise()
        self.assertTrue(processes.completed)
        # #3703: automatic Done requires promises; this probe owes no forge PR.
        probe = processes.manifests['WorkflowTemplate']['spec']['vessels'][0]['crew'][0]
        self.assertEqual(probe['promises'], [{'kind': 'decision-ledger', 'owner': 'probe'}])
        self.assertFalse(probe.get('deliverer', False))
        self.assertEqual(processes.manifests['FulfilmentKind']['spec'], {
            'host_ref': '', 'pool': 'cleat', 'cost_class': 'owned_idle', 'grants': ['platform:linux', 'network:open'],
            'realisation': 'drydock', 'drydock': canary.CANARY_DRYDOCK, 'provider': INSTANCE, 'size': canary.CANARY_SIZE,
            'image': IMAGE})
        self.assertEqual(list(processes.providers), [INSTANCE])
        self.assertEqual(processes.daemon['drydock']['drydockd'][0]['publication'], canary.CANARY_DRYDOCK)
        reach = processes.daemon['drydock']['provider'][INSTANCE]['lab_reach']
        self.assertIn(['git', 'daemon', f'--port={reach["port"]}'],
                      [[*call[:2], call[3]] for call in processes.calls if call[:2] == ['git', 'daemon']])
        self.assertNotIn('PlacementPolicy', processes.manifests, 'admission reads only FulfilmentKinds')
        self.assertNotIn('CrewImageBaseline', processes.manifests)
        self.assertFalse(any('systemctl' in str(call) or 'fleet-container' in call for call in processes.calls))
        self.assertFalse(any(call[0] in ('docker', 'DELETE') for call in processes.calls))

    # Each missing lifecycle assertion must independently prevent a successful gate.
    # Cases cover admission, launch, isolation, baseline, settlement and cleanup failures.
    def test_lifecycle_failures_name_the_failed_assertion(self):
        for failure, diagnostic in [('federated', 'unfederated'), ('admission', 'admission'),
                                    ('drydockd-config', "drydockd takes the settings of this host's instance b3-docker: unknown field"),
                                    ('drydockd', "drydockd answers: the candidate's drydockd exited (1): drydockd: no provider host"),
                                    ('panic', "drydockd exited (101): thread 'main' (71) panicked at src/main.rs:7:9: "
                                              'no provider host: its path is /nowhere'),
                                    ('no-provider', 'reaches the Docker engine: timed out; the probe daemon advertises no provider'),
                                    ('provider', 'reaches the Docker engine: timed out; provider fleet-canary-1 is Unavailable: '
                                                 'engine refused the slice'),
                                    ('agent', 'vessel Realised: vessel convoy-1f-work#9 gave up: adoption failed: the environment is '
                                              'stopped; its environment first failed: bootstrap: its agent did not answer'),
                                    ('own-engine', 'the probe daemon found a container engine of its own, docker'),
                                    ('terminal', 'cleat refused the launch'), ('skills', 'crew skills'),
                                    ('settlement', 'convoy settles'), ('abandoned', 'abandoned by test'),
                                    ('resources', 'vessel not yet released: convoy-1f-work#9 Realised'),('lost', 'ended Gone Lost'),
                                    ('retirement', 'convoy retires'),
                                    ('environment', "drydockd holds no environment: timed out; environments left: canary-environment"),
                                    ('container', "none of the canary's containers: timed out; containers left: canary-container")]:
            with self.subTest(failure=failure):
                message, _ = self.exercise(failure)
                self.assertIn(diagnostic, message)

    # A crew's terminal that ends at every launch is a failure at once, with the crew's last words,
    # whether or not one launch was seen running; the lost launches before it are not.
    def test_a_terminal_that_ends_is_named_without_waiting(self):
        for failure, step in (('terminal-ends', 'terminal session Realised'), ('terminal-ends-later', 'the crew reports')):
            with self.subTest(failure=failure):
                message, _ = self.exercise(failure)
                self.assertTrue(message.startswith(step), message)
                self.assertIn('failed: fleet-canary exited with code 1 at launch; its last output: version GLIBC_2.39', message)
                self.assertNotIn('timed out', message)

    # Whatever Docker the operator's environment names, the canary's daemons find none by it: neither
    # the CLI of the host, which comes after the canary's own, nor an engine.
    def test_the_probe_has_no_docker(self):
        with patch.dict(os.environ, {'DOCKER_HOST': 'unix:///run/user/1000/docker.sock', 'DOCKER_CONTEXT': 'crews',
                                     'DOCKER_CONFIG': '/home/crews/.docker'}), tempfile.TemporaryDirectory() as directory:
            root, release = Path(directory) / 'probe', Path(directory) / 'release'
            (release / 'bin').mkdir(parents=True)
            root.mkdir()
            (release / 'bin/docker').write_text('#!/bin/sh\necho Docker version 29.0.0\n')
            (release / 'bin/docker').chmod(0o755)
            environment = canary.isolated_environment(release, root)
            canary.Canary(release, root, None).hide_docker()
            self.assertEqual({key for key in environment if key.startswith('DOCKER')}, {'DOCKER_HOST'})
            self.assertFalse(Path(environment['DOCKER_HOST'].removeprefix('unix://')).exists())
            found = subprocess.run(['docker', '--version'], env=environment, capture_output=True, text=True)
            self.assertEqual((found.returncode, found.stdout), (127, ''))

    # Every wait, command and request keeps the one deadline, however long its own is.
    def test_one_deadline_covers_every_step(self):
        self.assertLess(canary.DEADLINE + canary.CLEANUP, 480)
        self.addCleanup(setattr, canary.BUDGET, 'ends', None)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'silent.sock'
            with contextlib.closing(socket.socket(socket.AF_UNIX)) as silent:
                silent.bind(str(path))
                silent.listen()
                commands = canary.Commands({}, io.StringIO())
                gate = canary.Canary(Path(directory), Path(directory), commands)

                def never():
                    raise canary.CanaryFailure('not yet')
                for step in (lambda: commands.run(['/bin/sleep', '60']), lambda: commands.rows(path, 'host'),
                             lambda: commands.request(path, 'GET', '/v1/hello'), lambda: gate.wait('a step', never)):
                    canary.BUDGET.start(0.2)
                    started = time.monotonic()
                    with self.assertRaises(canary.CanaryFailure):
                        step()
                    self.assertLess(time.monotonic() - started, 5)

    # A daemon dies with a canary that is killed outright, with no keeper to end it.
    def test_a_daemon_dies_with_the_canary(self):
        script = (f'import importlib.util, time; spec = importlib.util.spec_from_file_location("c", {canary.__file__!r}); '
                  'c = importlib.util.module_from_spec(spec); spec.loader.exec_module(c); '
                  'print(c.Commands({}, None).start(["/bin/sleep", "60"], None).pid, flush=True); time.sleep(60)')
        with subprocess.Popen([os.sys.executable, '-c', script], stdout=subprocess.PIPE, text=True) as process:
            daemon = os.pidfd_open(int(process.stdout.readline()))
            process.kill()
        try:
            self.assertTrue(select.select([daemon], [], [], 10)[0])
        finally:
            os.close(daemon)

    # The keeper ends what left its parent's session, once the canary is gone, and nothing of another HOME.
    def test_the_keeper_ends_what_the_canary_left(self):
        with tempfile.TemporaryDirectory() as directory:
            left, other = [subprocess.Popen(['/bin/sleep', '60'], env={'HOME': home}, start_new_session=True)
                           for home in (f'{directory}/home', f'{directory}/home2')]
            try:
                keeper = subprocess.Popen([os.sys.executable, '-c', canary.KEEPER, canary.__file__, directory], stdin=subprocess.PIPE)
                with self.assertRaises(subprocess.TimeoutExpired):
                    keeper.wait(0.5)
                self.assertIsNone(left.poll())
                keeper.stdin.close()
                self.assertEqual(keeper.wait(10), 0)
                self.assertEqual(left.wait(10), -signal.SIGKILL)
                self.assertIsNone(other.poll())
            finally:
                for process in (left, other):
                    process.kill()
                    process.wait()

    @contextlib.contextmanager
    def gate(self, failure, interrupt=None, **processes_have):
        """Run the whole gate through main over the fake process boundary: (exit status, boundary, stderr).
        `interrupt` is a signal it gets once the crew has reported."""
        with tempfile.TemporaryDirectory() as directory:
            release = Path(directory)
            (release / 'fleet-canary-agent.sh').write_text('#!/bin/bash\n')
            token = release / '.config/flotilla/credentials/lab-forgejo-registry-pull.token'
            token.parent.mkdir(parents=True)
            token.write_text('test-registry-token\n')
            processes = []

            def factory(environment, log):
                self.assertNotIn('GH_TOKEN', environment)
                self.assertNotIn('GITHUB_TOKEN_FILE', environment)
                root = Path(environment['HOME']).parent
                self.assertEqual(environment['CLEAT_RUNTIME_DIR'], str(root / 'cleat'))
                self.assertEqual(environment['FLOTILLA_SKILLS_DIR'], str(release / 'share/flotilla/skills'))
                fake = Processes(root, failure)
                fake.running = {}
                vars(fake).update(processes_have)

                # Real stand-in processes verify shutdown without a daemon or its socket.
                def start(args, output):
                    status = Processes.start(fake, args, output).poll()
                    process = commands(environment, log).start(['/bin/sleep', '60'] if status is None else ['/bin/false'], output)
                    fake.running[Path(args[0]).name] = process
                    return process
                fake.start = start
                processes.append(fake)
                return fake

            def verify(report):
                if interrupt is not None:
                    # As a service manager may, with a SIGHUP at the same time.
                    held = signal.pthread_sigmask(signal.SIG_BLOCK, canary.STOPS)
                    for signum in (interrupt, signal.SIGHUP):
                        os.kill(os.getpid(), signum)
                    signal.pthread_sigmask(signal.SIG_SETMASK, held)
                verify_baseline(report)
            verify_baseline, commands = canary.verify_baseline, canary.Commands
            stdout, stderr = io.StringIO(), io.StringIO()
            with patch.object(canary, 'Commands', factory), patch.object(canary, 'verify_baseline', verify), \
                    patch.object(canary, 'crew_provider', return_value=provider()), \
                    patch.object(canary, 'live_registry_spec', return_value=None), \
                    patch.object(canary, 'live_canary_image', return_value=IMAGE), \
                    patch.object(Path, 'home', return_value=release), \
                    contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                result = canary.main([str(release), '--timeout', '5'])
            try:
                yield result, processes[0], stderr.getvalue()
            finally:
                shutil.rmtree(processes[0].root, ignore_errors=True)

    # Success removes scratch state only after stopping the daemon; failure
    # preserves diagnostic files and evidence while also stopping that daemon.
    def test_success_cleans_and_failure_retains_diagnostics(self):
        for failure in (None, 'skills'):
            with self.gate(failure) as (result, processes, stderr):
                root = processes.root
                self.assertEqual(sorted(processes.running), ['drydockd', 'flotillad', 'git'])
                for process in processes.running.values():
                    self.assertIsNotNone(process.poll())
                self.assertIn(['reap-host-cleat', str(root)], processes.calls)
                self.assertEqual(result, 1 if failure else 0)
                if failure:
                    self.assertTrue((root / 'crew-report.json').is_file())
                    self.assertTrue((root / 'flotillad.log').is_file())
                    self.assertIn('baseline crew skills', stderr)
                    self.assertIn(str(root), stderr)
                else:
                    self.assertFalse(root.exists())

    # A probe that fails leaves none of its containers running, and never touches a fleet crew's.
    def test_failed_canary_removes_its_containers(self):
        with self.gate('skills') as (result, processes, _):
            self.assertEqual(result, 1)
            self.assertEqual(processes.removed, ['canary-environment', 'canary-container'])
            self.assertEqual(list(processes.containers()), ['fleet-container'])

    # Nor does one whose drydockd no longer answers: Docker is asked for what has the canary's label.
    def test_a_dead_drydockd_leaves_no_container(self):
        with self.gate('dead-drydockd', signal.SIGTERM) as (result, processes, stderr):
            self.assertGreater(result, 128, stderr)
            self.assertIn("asking Docker instead of the canary's drydockd: drydockd does not answer", stderr)
            self.assertEqual(processes.removed, ['canary-container'])

    # A canary that failed before its drydockd started has made nothing, and asks no engine.
    def test_a_canary_that_made_nothing_asks_no_engine(self):
        with self.gate('drydockd-config') as (result, processes, _):
            self.assertEqual(result, 1)
            self.assertFalse([call for call in processes.calls if call[1] == str(ENGINE)])

    # Each signal that asks for a stop ends the probe as a shell reports it, with everything it made
    # removed and its scratch directory with it; the caller tells that from a failure.
    def test_interruption_cleans_up_and_is_no_result(self):
        for signum in canary.STOPS:
            handler = signal.getsignal(signum)
            with self.subTest(signum=signum), self.gate(None, signum) as (result, processes, stderr):
                self.assertIn(result, (128 + signum, 128 + signal.SIGHUP), stderr)
                self.assertIn(f'canary stopped by {signal.Signals(result - 128).name}', stderr)
                self.assertNotIn('Traceback', stderr)
                self.assertEqual(processes.removed, ['canary-environment', 'canary-container'])
                for process in processes.running.values():
                    self.assertIsNotNone(process.poll())
                self.assertFalse(processes.root.exists())
                self.assertEqual(signal.getsignal(signum), handler)

    # Containers that cannot be removed fail the canary, however the probe went.
    def test_a_leftover_that_stays_is_a_failure(self):
        def request(self, unix_socket, method, path):
            if unix_socket == ENGINE and method == 'DELETE':
                return None
            return answer(self, unix_socket, method, path)
        answer = Processes.request
        with patch.object(Processes, 'request', request), self.gate('skills') as (result, _, stderr):
            self.assertEqual(result, 1)
            self.assertIn(f'containers left on {ENGINE}: canary-container', stderr)

    @staticmethod
    def statuses(interrupt):
        """What the canary may exit with after a failure, or after `interrupt`, which `gate` sends with a SIGHUP."""
        return (128 + interrupt, 128 + signal.SIGHUP) if interrupt else (1,)

    # The canary's drydockd may have asked for a container's removal before it was stopped. The engine
    # refuses the second asking, and the canary waits for the first to end.
    def test_a_container_already_being_removed_is_waited_for(self):
        for interrupt in (None, signal.SIGTERM):
            with self.subTest(interrupt=interrupt), \
                    self.gate('skills', interrupt, removing=['canary-container']) as (result, processes, stderr):
                self.assertNotIn('cleanup failed', stderr)
                self.assertEqual(processes.removed, ['canary-environment', 'canary-container'])
                self.assertIn(result, self.statuses(interrupt))

    # The engine's refusal of one container leaves none of the others, and is told. An interruption is
    # no result still, which the follower would else record as a failed generation; its logs stay.
    def test_a_refused_container_stops_neither_the_others_nor_the_signals_status(self):
        for interrupt in (None, signal.SIGTERM):
            with self.subTest(interrupt=interrupt), self.gate(None if interrupt else 'skills', interrupt, refused=['canary-container'],
                                                              others=['second']) as (result, processes, stderr):
                self.assertIn(f'containers left on {ENGINE}: canary-container; ', stderr)
                self.assertIn('driver failed to remove canary-container', stderr)
                self.assertEqual(processes.removed, ['canary-environment', 'second'])
                self.assertIn(result, self.statuses(interrupt))
                self.assertTrue((processes.root / 'commands.log').is_file())

    # The engine's answers as they come over its socket: a refusal has its status, and a container gone
    # before it could be waited for is gone.
    def test_an_engines_refusal_has_its_status(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'engine.sock'

            class Engine(http.server.BaseHTTPRequestHandler):
                def do_DELETE(self):
                    self.send_response(409)
                    self.end_headers()
                    self.wfile.write(b'{"message":"removal of container c is already in progress"}')

                def do_POST(self):
                    self.send_response(404)
                    self.end_headers()

                def address_string(self):
                    return 'engine'

                def log_message(self, *_):
                    pass
            with socketserver.UnixStreamServer(str(path), Engine) as server:
                threading.Thread(target=server.serve_forever, daemon=True).start()
                try:
                    gate = canary.Canary(Path(directory), Path(directory), canary.Commands({}, io.StringIO()),
                                         provider=canary.CrewProvider('b3', {}, path))
                    with self.assertRaises(canary.Answered) as error:
                        gate.commands.request(path, 'DELETE', '/containers/c')
                    self.assertEqual(error.exception.status, 409)
                    gate.remove_container('c')
                finally:
                    server.shutdown()

    # PID files are not authority to signal arbitrary processes. Cleanup must
    # match both the candidate executable and the private runtime before reaping.
    def test_host_cleat_cleanup_preserves_unrelated_processes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            runtime = root / 'cleat'
            (runtime / 'default').mkdir(parents=True)
            binary = root / 'cleat-binary'
            binary.symlink_to('/bin/sleep')
            owned = subprocess.Popen(['/bin/sleep', '60'], env={'CLEAT_RUNTIME_DIR': str(runtime)})
            unrelated = subprocess.Popen(['/bin/sleep', '60'], env={})
            commands = canary.Commands({}, io.StringIO())
            pid_file = runtime / 'default/daemon.pid'
            try:
                pid_file.write_text(str(unrelated.pid))
                commands.reap_host_cleat(root, binary)
                self.assertIsNone(unrelated.poll())
                with patch.object(Path, 'read_bytes', side_effect=PermissionError('other user')):
                    commands.reap_host_cleat(root, binary)
                self.assertIsNone(unrelated.poll())
                pid_file.write_text(str(owned.pid))
                with patch.object(signal, 'pidfd_send_signal', side_effect=PermissionError('signal denied')):
                    with self.assertRaisesRegex(canary.CanaryFailure, 'host Cleat daemon could not be reaped.*signal denied'):
                        commands.reap_host_cleat(root, binary)
                self.assertIsNone(owned.poll())
                commands.reap_host_cleat(root, binary)
                self.assertIsNotNone(owned.poll())
                self.assertIsNone(unrelated.poll())
            finally:
                for process in (owned, unrelated):
                    if process.poll() is None:
                        process.terminate()
                    process.wait()

    # A hung process is translated at the process boundary so the wait loop
    # retains the assertion being checked in its timeout diagnostic.
    def test_command_timeout_keeps_assertion(self):
        commands = canary.Commands({}, io.StringIO())
        with tempfile.TemporaryDirectory() as directory:
            probe = canary.Canary(Path(directory), Path(directory), commands, timeout=0.001)
            with patch.object(subprocess, 'run', side_effect=subprocess.TimeoutExpired(['flotilla'], 30)):
                with self.assertRaisesRegex(canary.CanaryFailure, 'stub reports.*command timed out: flotilla'):
                    probe.wait('stub reports', lambda: commands.run(['flotilla', 'host', 'list']))

    def test_credential_patterns_are_rejected(self):
        for key in ('GITHUB_TOKEN_FILE', 'FORGEJO_TOKEN', 'CUSTOM_API_KEY', 'CUSTOM_TOKEN_FILE'):
            report = copy.deepcopy(REPORT)
            report['environment'][key] = 'injected-secret'
            with self.subTest(key=key), self.assertRaisesRegex(canary.CanaryFailure, key):
                canary.verify_baseline(report)

    # The real stub must dump its terminal environment before claiming completion,
    # and may claim only after the canary's message lets it go, which it acknowledges.
    def test_real_stub_reports_and_waits_before_completion(self):
        self.run_real_stub()

    # Missing injection must still produce a report, so baseline validation can name the refusal.
    def test_real_stub_reports_missing_identity(self):
        self.run_real_stub(missing_identity=True)

    # A toolchain that exits non-zero is refused with its stderr, even if stdout looks like a version.
    def test_real_stub_reports_broken_toolchain(self):
        self.run_real_stub(broken_toolchain=True)

    def run_real_stub(self, missing_identity=False, broken_toolchain=False):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            home = root / 'crew-home'
            (home / 'skills/consistency-review').mkdir(parents=True)
            (home / 'skills/consistency-review/SKILL.md').write_text('# Consistency review\n')
            bin_dir = root / 'bin'
            bin_dir.mkdir()
            # Stand-in for the CLI subprocess, not a Flotilla/model implementation.
            cli = bin_dir / 'flotilla'
            cli.write_text("""#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
root = Path(os.environ['HOME'])
if args == ['--json', 'convoy', 'convoy-1f#7', 'explain']:
    waiting = (root / 'message').exists()
    print(json.dumps({'messages': [{'name': 'm-1', 'receiver': 'fleet-canary/convoy-1f#7/work/probe'}]} if waiting else {}))
elif args == ['message', 'acknowledge', 'project:fleet-canary/convoy:convoy-1f%237/role:probe/message:m-1']:
    (root / 'acknowledged').touch()
elif args[:4] == ['artifact', 'put', '--kind', 'test-report']:
    assert args[4:] == ['--about', 'fleet-canary-report', str(root / 'fleet-canary-report.json')], args
    (root / 'reported').touch()
elif args == ['crew', 'promise', '--promise', 'baseline', '--kind', 'decision-ledger']:
    Path(os.environ['CANARY_COMPLETE_LOG'] + '.promise').touch()
elif args[:2] == ['artifact', 'put']:
    assert args[2:4] == ['--kind', 'decision-ledger'], args
    assert Path(os.environ['CANARY_COMPLETE_LOG'] + '.promise').exists()
    assert (root / 'acknowledged').exists(), 'the receipt comes before the ledger that settles'
    ledger = Path(args[4])
    assert ledger.is_file() and ledger.parent == Path(os.environ['HOME'])
    assert not ledger.resolve().is_relative_to(Path.cwd().resolve()), 'ledger must be outside checkout'
    text = ledger.read_text()
    for field in ['## Decision ledger', '1. **Brief silence:**', '**Choice:**',
                  '**Alternative:**', '**If asking were free:**']:
        assert field in text, field
    # Moved into place whole: the test reads it as soon as it exists.
    published = Path(os.environ['CANARY_COMPLETE_LOG'])
    whole = published.with_name(published.name + '.whole')
    whole.write_text('ledger published after promise')
    whole.replace(published)
else:
    raise SystemExit('unexpected settlement command: ' + ' '.join(args))
""")
            cli.chmod(0o755)
            # Toolchain stand-ins: the stub reports what the image's PATH runs.
            for tool in ('cargo', 'rustc'):
                stand_in = bin_dir / tool
                stand_in.write_text(f'#!/bin/bash\necho "{tool} 1.99.0 (stand-in)"\n')
                stand_in.chmod(0o755)
            if broken_toolchain:
                (bin_dir / 'cargo').write_text('#!/bin/bash\necho "cargo 1.99.0 (stand-in)"\n'
                                               'echo "error: no default toolchain configured" >&2\nexit 1\n')
            # Evidence lives outside the checkout, as it does in the vessel.
            checkout = root / 'checkout'
            checkout.mkdir()
            subprocess.check_call(['git', '-C', str(checkout), 'init', '-q'])
            completion = root / 'completion'
            # HOME excludes user global config; NOSYSTEM excludes system config.
            environment = {'PATH': f'{bin_dir}:/usr/local/bin:/usr/bin:/bin', 'HOME': str(root),
                           'CLAUDE_CONFIG_DIR': str(home), 'FLOTILLA_CONVOY': 'convoy-1f#7',
                           'CANARY_COMPLETE_LOG': str(completion), 'GIT_CONFIG_NOSYSTEM': '1',
                           **REPORT['environment']}
            if missing_identity:
                for key in ('GIT_AUTHOR_NAME', 'GIT_AUTHOR_EMAIL', 'GIT_COMMITTER_NAME', 'GIT_COMMITTER_EMAIL'):
                    environment.pop(key)
                # Refuse Git's guessed identity so the real git var failure is exercised.
                environment.update(GIT_CONFIG_COUNT='4', GIT_CONFIG_KEY_3='user.useConfigOnly', GIT_CONFIG_VALUE_3='true')
            stub = Path(__file__).with_name('fleet-canary-agent.sh')
            process = subprocess.Popen(['bash', str(stub), str(root)], cwd=checkout, env=environment,
                                       start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            try:
                deadline = time.monotonic() + 5
                report = None
                while time.monotonic() < deadline:
                    try:
                        report = json.loads((root / 'fleet-canary-report.json').read_text())
                        break
                    except (OSError, json.JSONDecodeError):
                        time.sleep(0.02)
                self.assertIsNotNone(report, 'stub must dump environment')
                self.assertEqual(report['git']['user.name'], '')
                self.assertEqual(report['git']['user.email'], '')
                if missing_identity:
                    self.assertEqual(report['git']['GIT_AUTHOR_IDENT'], '')
                    self.assertEqual(report['git']['GIT_COMMITTER_IDENT'], '')
                    with self.assertRaisesRegex(canary.CanaryFailure, 'baseline git identity GIT_AUTHOR_IDENT'):
                        canary.verify_baseline(report)
                    self.assertFalse(completion.exists(), 'invalid identity must not claim completion')
                    return
                if broken_toolchain:
                    self.assertEqual(report['toolchain']['cargo'], 'exit 1: error: no default toolchain configured')
                    with self.assertRaisesRegex(canary.CanaryFailure, 'baseline cargo toolchain .*no default toolchain'):
                        canary.verify_baseline(report)
                    return
                canary.verify_baseline(report)
                self.assertEqual(report['checkout'], 'clone')
                while not (root / 'reported').exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
                self.assertTrue((root / 'reported').exists(), 'the report must be stored once flotilla takes it')
                self.assertFalse((root / 'acknowledged').exists() or completion.exists(), 'settlement must wait for the message')
                (root / 'message').touch()
                deadline = time.monotonic() + 5
                while not completion.exists() and time.monotonic() < deadline:
                    time.sleep(0.02)
                self.assertTrue(completion.exists(), 'probe must declare its promise and publish the ledger')
                self.assertEqual(completion.read_text().strip(),
                                 'ledger published after promise')
                self.assertIsNone(process.poll(), 'stub remains available until ordinary finalizers reap it')
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGTERM)
                process.wait()
                process.stderr.close()

    # Effective author and committer must independently use the crew name and email,
    # even if config or environment pairs claim a different identity.
    def test_effective_git_identity_checks_name_and_email(self):
        canary.verify_baseline(REPORT)
        for key in ('GIT_AUTHOR_IDENT', 'GIT_COMMITTER_IDENT'):
            for identity in (None, '', 42, f'Wrong Name <{CREW_EMAIL}> 1 +0000',
                             f'{CREW_NAME} <wrong@example.com> 1 +0000',
                             f'{CREW_NAME} <{CREW_EMAIL}>extra 1 +0000'):
                report = copy.deepcopy(REPORT)
                report['git'][key] = identity
                # Matching environment pairs must not hide an incorrect effective identity.
                with self.subTest(key=key, identity=identity), self.assertRaisesRegex(canary.CanaryFailure, key):
                    canary.verify_baseline(report)
        report = copy.deepcopy(REPORT)
        report['git']['user.name'] = 'ignored config identity'
        report['git']['user.email'] = 'ignored@example.com'
        canary.verify_baseline(report)

    # Removing or corrupting any baseline field, including credential isolation,
    # must fail; valid environment values may include unrelated Cleat-owned coordinates.
    def test_each_baseline_requirement_is_enforced(self):
        canary.verify_baseline(REPORT)
        without_toolchain = copy.deepcopy(REPORT)
        del without_toolchain['toolchain']
        for report in (None, {}, {'environment': {}, 'git': {}, 'skills': None}, without_toolchain,
                       {**REPORT, 'toolchain': ['cargo', 'rustc']}):
            with self.subTest(report=report), self.assertRaisesRegex(canary.CanaryFailure, 'stub agent report'):
                canary.verify_baseline(report)
        for tool in ('cargo', 'rustc'):
            for value in ('', 'error: toolchain not installed'):
                report = copy.deepcopy(REPORT)
                report['toolchain'][tool] = value
                with self.subTest(tool=tool, value=value), self.assertRaisesRegex(canary.CanaryFailure, tool):
                    canary.verify_baseline(report)
        for key in ('GH_TOKEN', 'GITHUB_TOKEN', 'ANTHROPIC_API_KEY', 'OPENAI_API_KEY'):
            report = copy.deepcopy(REPORT)
            report['environment'][key] = 'incorrect'
            with self.subTest(key=key), self.assertRaisesRegex(canary.CanaryFailure, key):
                canary.verify_baseline(report)
        for key in ('GIT_AUTHOR_IDENT', 'GIT_COMMITTER_IDENT', 'push.default'):
            report = copy.deepcopy(REPORT)
            report['git'].pop(key)
            with self.subTest(key=key), self.assertRaisesRegex(canary.CanaryFailure, key):
                canary.verify_baseline(report)
        # flotilla sets push.default for a mounted worktree alone.
        report = copy.deepcopy(REPORT)
        report['checkout'] = 'clone'
        report['git']['push.default'] = ''
        canary.verify_baseline(report)
        for checkout in (None, 'none'):
            report['checkout'] = checkout
            with self.subTest(checkout=checkout), self.assertRaisesRegex(canary.CanaryFailure, 'checkout missing'):
                canary.verify_baseline(report)
        report = copy.deepcopy(REPORT)
        report['skills'] = []
        with self.assertRaisesRegex(canary.CanaryFailure, 'skills'):
            canary.verify_baseline(report)


if __name__ == '__main__':
    unittest.main()
