#!/usr/bin/env python3
"""Exercise launcher lifecycle with controlled UI and watcher processes.

Wheelhouse reads each Dashboard subscription itself; the launcher only asks
for a subscription, so these check what it passes.
"""
import importlib.util
import itertools
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
FAKE_APP = '''#!/usr/bin/env python3
import http.server, os, signal, socketserver, sys
signal.signal(signal.SIGUSR1, lambda *args: sys.exit(0))
path = next(a.split(':', 1)[1] for a in sys.argv if a.startswith('--andamento_socket:'))
if os.environ.get('FAIL_START'):
    sys.exit(9)
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(204); self.end_headers()
    def do_POST(self):
        self.rfile.read(int(self.headers['Content-Length']))
        print('patch received', flush=True)
        self.send_response(204); self.end_headers()
    def log_message(self, *args): pass
print('args=' + repr(sys.argv[1:]), flush=True)
print('pid=' + str(os.getpid()), flush=True)
print('daemon=' + os.environ.get('FLOTILLA_DAEMON', ''), flush=True)
print('socket=' + path, flush=True)
with socketserver.UnixStreamServer(path, Handler) as server:
    server.serve_forever()
'''
FAKE_WATCHER = '''#!/usr/bin/env python3
import http.client, os, socket, sys, time
assert sys.argv[1:3] == ['--transport', 'wheelhouse'], sys.argv
path = sys.argv[sys.argv.index('--socket') + 1]
roots = [sys.argv[i+1] for i, value in enumerate(sys.argv) if value == '--roots']
assert roots
print('args=' + repr(sys.argv[1:]), flush=True)
print('pid=' + str(os.getpid()), flush=True)
connection = http.client.HTTPConnection('localhost')
connection.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
connection.sock.connect(path)
connection.request('POST', '/v1/metadata/patch', '{}')
assert connection.getresponse().status == 204
connection.close()
while all(os.path.isdir(root) for root in roots): time.sleep(.1)
sys.exit(8)
'''


@unittest.skipIf(sys.platform == 'win32', 'native watcher builds are Unix-only')
class WatcherBuildTests(unittest.TestCase):
    def test_build_ownership_and_bypasses(self):
        # Issue #138: the normal host build owns the watcher; an existing host
        # binary needs a standalone build unless overridden or builds/git are off.
        # Exhaust all 16 launcher switch combinations with release absent, empty, or set.
        # The launcher uses debug artifacts even when release is exported in the parent.
        spec = importlib.util.spec_from_file_location('daily_driver', ROOT / 'tools/daily-driver.py')
        launcher = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(launcher)
        for supplied_host, supplied_watcher, no_build, no_git, release_value, override_target in itertools.product(
                (False, True), (False, True), (False, True), (False, True), (None, '', '1'), (False, True)):
            with self.subTest(supplied_host=supplied_host, supplied_watcher=supplied_watcher,
                              no_build=no_build, no_git=no_git, release=release_value, override_target=override_target), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'data/sidebar').mkdir(parents=True)
                (root / 'data/sidebar/daily-driver.kdl').write_text('')
                host = 'test-native-host'
                target = root / 'native outputs'
                default_watcher = target / host / 'debug/wheelhouse-git-watcher'
                binary = root / 'build/wheelhouse'
                watcher = root / 'supplied watcher' if supplied_watcher else default_watcher
                if supplied_host:
                    binary = root / 'supplied wheelhouse'
                for path in (binary, watcher):
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.touch()
                    path.chmod(0o755)
                environment = {'WHEELHOUSE_DAILY_DIR': str(root / 'state')}
                if override_target:
                    environment['WHEELHOUSE_ANDAMENTO_TARGET_DIR'] = target.name
                if release_value is not None:
                    environment['release'] = release_value
                if supplied_host:
                    environment['WHEELHOUSE_BIN'] = str(binary)
                if supplied_watcher:
                    environment['WHEELHOUSE_GIT_WATCHER_BIN'] = str(watcher)
                options = ['daily-driver.py', '--no-git'] if no_git else ['daily-driver.py', '--repo', str(ROOT)]
                if no_build:
                    options.append('--no-build')
                # Cargo's selected output directory and an explicit override both drive the launched watcher.
                def command_output(command, **kwargs):
                    if command[0] == 'cargo':
                        return json.dumps({'target_directory': str(target)})
                    return f'host: {host}\n'

                # Doubles stand at compiler/git subprocess and UI/producer launch boundaries.
                with mock.patch.object(launcher, 'ROOT', root), \
                        mock.patch.dict(os.environ, environment, clear=True), \
                        mock.patch.object(sys, 'argv', options), \
                        mock.patch.object(launcher.subprocess, 'run') as commands, \
                        mock.patch.object(launcher.subprocess, 'check_output', side_effect=command_output) as output, \
                        mock.patch.object(launcher, 'run', return_value=0) as launch:
                    self.assertEqual(launcher.main(), 0)
                expected = []
                if not no_build and not supplied_host:
                    expected.append(['bash', 'native/build.sh', 'wheelhouse'])
                    host_build = next(call for call in commands.call_args_list
                                      if call.args[0][:2] == ['bash', 'native/build.sh'])
                    self.assertNotIn('release', host_build.kwargs['env'])
                if supplied_host and not (supplied_watcher or no_build or no_git):
                    expected.extend([
                        ['cargo', 'build', '--manifest-path', str(root / 'crates/wheelhouse-git-watcher/Cargo.toml'),
                         '-p', 'wheelhouse-git-watcher', '--bin', 'wheelhouse-git-watcher', '--locked',
                         '--target', host, '--target-dir', str(target)],
                    ])
                # Only build commands are this contract; unrelated main() subprocesses may change.
                build_commands = [call.args[0] for call in commands.call_args_list
                                  if call.args[0][0] == 'cargo'
                                  or call.args[0][:2] == ['bash', 'native/build.sh']]
                self.assertEqual(build_commands, expected)
                probes = [call.args[0][0] for call in output.call_args_list]
                expected_probes = [] if supplied_watcher or no_git else ['rustc'] if override_target else ['rustc', 'cargo']
                self.assertEqual(probes, expected_probes)
                launch.assert_called_once()
                args, actual_binary, _, _ = launch.call_args.args
                self.assertEqual(actual_binary, binary)
                if not no_git:
                    self.assertEqual(args.watcher, watcher)
                else:
                    self.assertEqual(args.repo, [])


@unittest.skipIf(sys.platform == 'win32', 'Unix fixtures; Windows has native pipe/job lifecycle contracts')
class DailyDriverTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='wh-driver-test-', dir='/tmp')
        self.directory = Path(self.tmp.name)
        self.state = self.directory / 'saved settings'
        self.app = self.directory / 'fake wheelhouse'
        self.watcher = self.directory / 'fake watcher'
        for path, content in [(self.app, FAKE_APP), (self.watcher, FAKE_WATCHER)]:
            path.write_text(content)
            path.chmod(0o755)
        self.env = {**os.environ, 'WHEELHOUSE_BIN': str(self.app), 'WHEELHOUSE_GIT_WATCHER_BIN': str(self.watcher),
                    'HOME': str(self.directory),
                    'WHEELHOUSE_DAILY_DIR': str(self.state), 'WHEELHOUSE_SIDEBAR_CONFIG': str(ROOT / 'data/sidebar/fixture.kdl')}
        self.command = [str(ROOT / 'scripts/run-daily-driver.sh'), '--repo', str(ROOT)]
        self.processes = []

    def tearDown(self):
        for process in self.processes:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=10)
            process.stdout.close()
        self.tmp.cleanup()

    def start(self, extra=(), **env):
        process = subprocess.Popen(self.command + list(extra), env={**self.env, **env},
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.processes.append(process)
        return process

    def log(self, name):
        path = self.state / 'logs' / (name + '.log')
        return path.read_text() if path.exists() else ''

    def ready(self, process, previous_pid=None, patch=True):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            app_log = self.log('wheelhouse')
            if (('patch received' in app_log or (not patch and 'socket=' in app_log)) and
                    (previous_pid is None or f'pid={previous_pid}\n' not in app_log)):
                return
            if process.poll() is not None:
                self.fail(process.stdout.read())
            time.sleep(.05)
        self.fail('git producer did not reach the UI')

    def test_ingress_recording_flags_reach_app(self):
        # Issue #223: daily-driver operators can opt in without launching by hand.
        process = self.start(['--ingress-record', '--ingress-record-bytes', '1024', '--ingress-record-files', '2'])
        self.ready(process)
        app_log = self.log('wheelhouse')
        self.assertIn("'--ingress_record'", app_log)
        self.assertIn("'--ingress_record_bytes:1024'", app_log)
        self.assertIn("'--ingress_record_files:2'", app_log)

    def test_dashboard_reaches_app(self):
        # #316: the daily driver opens a Dashboard of its profile, or the one named.
        for extra, environment, dashboard in [([], {}, self.state / 'dashboards/daily'),
                                              (['--dashboard', 'work'], {}, self.state / 'dashboards/work'),
                                              ([], {'WHEELHOUSE_DASHBOARD': str(self.directory / 'shared')}, self.directory / 'shared')]:
            previous = self.log('wheelhouse')
            pid = int(previous.split('pid=', 1)[1].splitlines()[0]) if previous else None
            process = self.start(['--git-only'] + extra, **environment)
            self.ready(process, previous_pid=pid)
            self.assertIn(repr('--dashboard:' + str(dashboard)), self.log('wheelhouse'))
            # --git-only asks for no Flotilla subscription.
            self.assertNotIn('--flotilla_subscription', self.log('wheelhouse'))
            process.send_signal(signal.SIGTERM)
            self.assertEqual(process.wait(timeout=10), 130)
            self.assertIn('Dashboard: ' + str(dashboard), process.stdout.read())

    def test_full_launch_lock_signal_cleanup_and_restart(self):
        process = self.start()
        self.ready(process)
        self.assertNotIn("--ingress_record", self.log("wheelhouse"))
        watcher = self.log('git')
        self.assertIn("'--transport', 'wheelhouse', '--socket'", watcher)
        self.assertIn("'--roots', " + repr(str(ROOT)), watcher)
        # Wheelhouse subscribes the Dashboard to Flotilla's default daemon;
        # the launcher starts no Flotilla.
        app = self.log('wheelhouse')
        self.assertIn("'--flotilla_subscription'", app)
        self.assertFalse(list((self.state / 'logs').glob('flotilla*')))
        path = app.split('socket=', 1)[1].splitlines()[0]
        self.assertTrue(Path(path).is_socket())
        self.assertEqual(Path(path).parent.stat().st_mode & 0o777, 0o700)
        second = self.start()
        self.assertNotEqual(second.wait(timeout=10), 0)
        self.assertIn('already using', second.stdout.read())
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(timeout=10), 130)
        self.assertFalse(Path(path).parent.exists())
        pid = int(self.log('wheelhouse').split('pid=', 1)[1].splitlines()[0])
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)
        (self.state / 'user').write_text('saved layout')
        restarted = self.start(['--git-only'])
        self.ready(restarted, previous_pid=pid)
        os.kill(int(self.log('wheelhouse').split('pid=', 1)[1].splitlines()[0]), signal.SIGUSR1)
        self.assertEqual(restarted.wait(timeout=10), 0)
        self.assertEqual((self.state / 'user').read_text(), 'saved layout')

    def test_missing_watcher_fails_before_starting_app(self):
        process = self.start(WHEELHOUSE_GIT_WATCHER_BIN=str(self.directory / 'missing'))
        self.assertNotEqual(process.wait(timeout=10), 0)
        self.assertIn('git watcher not found', process.stdout.read())
        self.assertFalse((self.state / 'logs/wheelhouse.log').exists())

    def test_explicit_publication_is_subscribed(self):
        publication = 'tender/ab12:flotilla/http'
        process = self.start(['--publication', publication])
        self.ready(process)
        self.assertIn(repr('--flotilla_subscription:' + publication), self.log('wheelhouse'))

    def test_inherited_publication_is_subscribed(self):
        publication = 'tender/ab12:flotilla/http'
        process = self.start(WHEELHOUSE_PUBLICATION=publication)
        self.ready(process)
        self.assertIn(repr('--flotilla_subscription:' + publication), self.log('wheelhouse'))

    def test_a_daemon_over_ssh_is_inherited_by_ui_and_not_subscribed(self):
        # Wheelhouse doesn't read a daemon over ssh; the launcher says so and
        # subscribes to nothing in its place.
        endpoint = 'ssh://udder/opt/flotilla tools/flotilla'
        process = self.start(['--daemon', endpoint])
        self.ready(process)
        self.assertIn('daemon=' + endpoint, self.log('wheelhouse'))
        self.assertNotIn('--flotilla_subscription', self.log('wheelhouse'))

    def test_no_git_does_not_require_watcher(self):
        self.command = self.command[:1]
        process = self.start(['--no-git'], WHEELHOUSE_GIT_WATCHER_BIN=str(self.directory / 'missing'))
        self.ready(process, patch=False)
        self.assertIn("'--flotilla_subscription'", self.log('wheelhouse'))
        self.assertFalse((self.state / 'logs/git.log').exists())

    def test_startup_failure_does_not_start_producers(self):
        process = self.start(FAIL_START='1')
        self.assertEqual(process.wait(timeout=10), 1)
        self.assertIn('before startup', process.stdout.read())
        self.assertFalse((self.state / 'logs/git.log').exists())

    def test_git_producer_failure_stops_app(self):
        repo = self.directory / 'disappearing-repo'
        repo.mkdir()
        subprocess.run(['git', 'init', '-q', str(repo)], check=True)
        process = self.start(['--git-only', '--repo', str(repo)])
        self.ready(process)
        pid = int(self.log('wheelhouse').split('pid=', 1)[1].splitlines()[0])
        self.assertIn(repr(str(repo.resolve())), self.log('git'))
        shutil.rmtree(repo)
        self.assertEqual(process.wait(timeout=10), 1)
        self.assertIn('git producer exited with status', process.stdout.read())
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)


if __name__ == '__main__':
    unittest.main()
