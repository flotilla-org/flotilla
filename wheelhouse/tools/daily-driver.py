#!/usr/bin/env python3
"""Launch Wheelhouse with live git facts and a Flotilla subscription.

Wheelhouse reads each of its Dashboard's subscriptions: a flotillad's
described tables. The launcher makes sure the Dashboard subscribes to the
configured one by passing --flotilla_subscription: another host's Tender
publication (--publication, else WHEELHOUSE_PUBLICATION), else Flotilla's
own on this machine. A daemon over ssh (--daemon, FLOTILLA_DAEMON) is only
what the UI's processes inherit; Wheelhouse doesn't read one.
"""
import argparse
import contextlib
import errno
import http.client
import importlib.util
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import uuid

from cargo_target import target_directory

ROOT = Path(__file__).resolve().parents[1]
WINDOWS = sys.platform == 'win32'
EXE = '.exe' if WINDOWS else ''


def load_tool(name, filename):
    # Existing tool filenames use hyphens, so load these adapters by file path.
    spec = importlib.util.spec_from_file_location(name, ROOT / 'tools' / filename)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


if WINDOWS:
    import msvcrt
    PipeSocket = load_tool('ingress_pipe', 'ingress-pipe.py').PipeSocket
    WindowsProcesses = load_tool('daily_driver_windows', 'daily-driver-windows.py').WindowsProcesses
else:
    import fcntl


def lock_profile(lock):
    if WINDOWS:
        if lock.seek(0, os.SEEK_END) == 0:
            lock.write(b'\0')
            lock.flush()
        lock.seek(0)
        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)


def default_state():
    if WINDOWS:
        local = Path(os.environ.get('LOCALAPPDATA', Path.home() / 'AppData/Local'))
        return local / 'Wheelhouse/daily-driver'
    return Path(os.environ.get('XDG_CONFIG_HOME', Path.home() / '.config')) / 'wheelhouse/daily-driver'


def dashboard_path(dashboard, state):
    # A name is a Dashboard under the profile, where Wheelhouse resolves names
    # beside an explicit --user file; a path is used as it is.
    if '/' in dashboard or os.sep in dashboard or dashboard in ('.', '..'):
        return Path(dashboard).expanduser().resolve()
    return state / 'dashboards' / dashboard


class LocalHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__('localhost', timeout=.5)
        self.path = path

    def connect(self):
        if WINDOWS:
            self.sock = PipeSocket(self.path, self.timeout)
            return
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def wait_ready(app, path, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if app.poll() is not None:
            raise RuntimeError(f'Wheelhouse exited with status {app.returncode} before startup')
        connection = LocalHTTPConnection(path)
        try:
            connection.request('GET', '/v1/health')
            if connection.getresponse().status == 204:
                return
        except (OSError, http.client.HTTPException):
            pass
        finally:
            connection.close()
        time.sleep(.1)
    raise RuntimeError('Wheelhouse did not become ready within 30 seconds')


def stop(process):
    # Children have their own process groups, including producer subprocesses.
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()


def run(args, binary, template, state):
    with contextlib.ExitStack() as stack:
        if WINDOWS:
            path = r'\\.\pipe\wheelhouse-daily-' + uuid.uuid4().hex
            processes = stack.enter_context(WindowsProcesses())
            stop_child = processes.stop
        else:
            # Keep Unix socket paths short even on macOS, where TMPDIR is long.
            runtime = stack.enter_context(tempfile.TemporaryDirectory(prefix='wh-daily-', dir='/tmp'))
            path = runtime + '/facts.sock'
            stop_child = stop
        env = {**os.environ, 'WHEELHOUSE_SOCKET': path}
        if args.daemon is not None:
            # UI recipe processes use the daemon the Dashboard subscribes to.
            env['FLOTILLA_DAEMON'] = args.daemon
        # Pane identity belongs to Wheelhouse, not an enclosing Zellij session.
        env.pop('WHEELHOUSE_PANE_ID', None)
        logs = state / 'logs'
        logs.mkdir(exist_ok=True)

        def launch(name, command, append=False):
            with (logs / (name + '.log')).open('a' if append else 'w', encoding='utf-8') as output:
                options = dict(env=env, stdout=output, stderr=subprocess.STDOUT)
                if WINDOWS:
                    return processes.launch(command, **options)
                return subprocess.Popen(command, start_new_session=True, **options)

        dashboard = dashboard_path(args.dashboard, state)
        print(f'Daily-driver settings: {state}\nDashboard: {dashboard}\nLogs: {logs}\nWHEELHOUSE_SOCKET={path}', flush=True)
        recording_args = []
        if args.ingress_record:
            recording_args = ['--ingress_record', '--ingress_record_bytes:' + str(args.ingress_record_bytes),
                              '--ingress_record_files:' + str(args.ingress_record_files)]
        # The Dashboard keeps its subscriptions; this adds one for the configured
        # publication, else Flotilla's own, unless it has one.
        subscription_args = []
        if not args.git_only:
            if args.publication:
                subscription_args.append('--flotilla_subscription:' + args.publication)
            elif env.get('FLOTILLA_DAEMON'):
                print('daily-driver: a daemon over ssh (' + env['FLOTILLA_DAEMON'] + ') no longer subscribes the Dashboard; '
                      'name its host\'s Tender publication with --publication tender/<fingerprint>:flotilla/http/<fleet>/<home>',
                      file=sys.stderr, flush=True)
            else:
                subscription_args.append('--flotilla_subscription')
        app = launch('wheelhouse', [str(binary), '--user:' + str(state / 'user'),
                                   '--project:' + str(state / 'project'), '--dashboard:' + str(dashboard),
                                   '--andamento_socket:' + path, '--andamento_config:' + str(template)] +
                     subscription_args + recording_args)
        stack.callback(stop_child, app)
        wait_ready(app, path)
        producers = []
        if args.repo:
            command = [str(args.watcher), '--transport', 'wheelhouse', '--socket', path]
            for repo in args.repo:
                command.extend(['--roots', str(repo)])
            process = launch('git', command)
            stack.callback(stop_child, process)
            producers.append(('git', process))
        print('Wheelhouse is running. Close the app or press Ctrl-C to stop the daily driver.', flush=True)
        while app.poll() is None:
            for name, process in producers:
                if process.poll() is not None:
                    raise RuntimeError(f'{name} producer exited with status {process.returncode}; see {logs / (name + ".log")}')
            time.sleep(.2)
        return app.returncode


# The core's variables before it was renamed (#426); honoured, with a warning, for a while.
RENAMED = {'WHEELHOUSE_ANDAMENTO_CONFIG': 'WHEELHOUSE_SIDEBAR_CONFIG',
           'ANDAMENTO_GIT_WATCHER_BIN': 'WHEELHOUSE_GIT_WATCHER_BIN'}


def adopt_renamed_variables():
    for old, new in RENAMED.items():
        if old in os.environ:
            print(f'daily-driver: {old} is now {new}', file=sys.stderr)
            os.environ.setdefault(new, os.environ[old])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--no-build', action='store_true', help='use existing Wheelhouse and git watcher binaries')
    parser.add_argument('--no-git', action='store_true', help='omit local git discovery; use provider facts only')
    parser.add_argument('--git-only', action='store_true',
                        help='add no Flotilla subscription; publish local git facts (the Dashboard\'s own subscriptions still connect)')
    parser.add_argument('--publication', default=os.environ.get('WHEELHOUSE_PUBLICATION') or None,
                        help='Tender publication of the flotillad the Dashboard subscribes to, tender/<fingerprint>:flotilla/http/<fleet>/<home> '
                             '(default: $WHEELHOUSE_PUBLICATION, else Flotilla\'s own on this machine)')
    parser.add_argument('--daemon', help='daemon endpoint the UI\'s processes inherit as FLOTILLA_DAEMON; overrides it')
    parser.add_argument('--dashboard', default=os.environ.get('WHEELHOUSE_DASHBOARD', 'daily'),
                        help='Dashboard to open: a name under the settings folder\'s dashboards/, or a directory '
                             '(default: $WHEELHOUSE_DASHBOARD or "daily")')
    parser.add_argument('--repo', type=Path, action='append', help='Unix git checkout to watch; repeatable, defaults to current directory')
    parser.add_argument('--ingress-record', action='store_true', help='record metadata ingress beside the daily-driver logs')
    parser.add_argument('--ingress-record-bytes', type=int, default=4*1024*1024, help='maximum bytes per ingress file')
    parser.add_argument('--ingress-record-files', type=int, default=4, help='retained ingress files including active file')
    args = parser.parse_args()
    adopt_renamed_variables()
    if args.no_git and (args.git_only or args.repo):
        parser.error('--no-git cannot be combined with --git-only or --repo')
    if WINDOWS and (args.repo or args.git_only):
        parser.error('local git discovery on Windows awaits andamento#123; omit --repo/--git-only')
    if WINDOWS and not args.publication:
        parser.error('Windows requires --publication tender/<fingerprint>:flotilla/http/<fleet>/<home> or WHEELHOUSE_PUBLICATION; '
                     'no local flotillad runs')
    args.repo = [] if args.no_git or WINDOWS else [repo.resolve() for repo in (args.repo or [Path.cwd()])]
    binary = Path(os.environ.get('WHEELHOUSE_BIN', ROOT / ('build/wheelhouse' + EXE))).resolve()
    template = Path(os.environ.get('WHEELHOUSE_SIDEBAR_CONFIG', ROOT / 'data/sidebar/daily-driver.kdl')).resolve()
    state = Path(os.environ.get('WHEELHOUSE_DAILY_DIR', default_state())).resolve()
    if not template.is_file():
        parser.error(f'sidebar template not found: {template}')
    for repo in args.repo:
        subprocess.run(['git', '-C', str(repo), 'rev-parse', '--show-toplevel'], check=True, stdout=subprocess.DEVNULL)
    state.mkdir(mode=0o700, parents=True, exist_ok=True)
    with (state / 'launcher.lock').open('a+b') as lock:
        try:
            lock_profile(lock)
        except OSError as error:
            # msvcrt's nonblocking byte lock reports EACCES/EDEADLK; retain
            # Unix's original BlockingIOError-only contention classification.
            contended = error.errno in (errno.EACCES, errno.EAGAIN, errno.EDEADLK) if WINDOWS else isinstance(error, BlockingIOError)
            if not contended:
                raise
            parser.error(f'a daily driver is already using {state}')
        watcher_built = False
        if not args.no_build and 'WHEELHOUSE_BIN' not in os.environ:
            build = [str(ROOT / 'native/build.bat'), 'wheelhouse'] if WINDOWS else ['bash', 'native/build.sh', 'wheelhouse']
            # Build scripts treat an inherited release selector as a profile request.
            # The launcher selects debug artifacts; Windows env keys are case-insensitive.
            build_env = {key: value for key, value in os.environ.items() if key.lower() != 'release'}
            subprocess.run(build, cwd=ROOT, env=build_env, check=True)
            # The native Wheelhouse build includes wheelhouse-git-watcher.
            watcher_built = True
        if args.repo:
            if 'WHEELHOUSE_GIT_WATCHER_BIN' in os.environ:
                args.watcher = Path(os.environ['WHEELHOUSE_GIT_WATCHER_BIN']).resolve()
            else:
                version = subprocess.check_output(['rustc', '-vV'], text=True)
                host = next(line.split(': ', 1)[1] for line in version.splitlines() if line.startswith('host: '))
                manifest = ROOT / 'crates/wheelhouse-git-watcher/Cargo.toml'
                override = os.environ.get('WHEELHOUSE_ANDAMENTO_TARGET_DIR') or os.environ.get('CARGO_TARGET_DIR')
                target = (ROOT / override).resolve() if override else target_directory(manifest, cwd=ROOT)
                # The host build above uses the default debug profile; keep this path in sync.
                args.watcher = target / host / ('debug/wheelhouse-git-watcher' + EXE)
                if not args.no_build and not watcher_built:
                    subprocess.run(['cargo', 'build', '--manifest-path', str(manifest),
                                    '-p', 'wheelhouse-git-watcher', '--bin', 'wheelhouse-git-watcher', '--locked', '--target', host,
                                    '--target-dir', str(target)], cwd=ROOT, check=True)
            if not os.access(args.watcher, os.X_OK):
                parser.error(f'git watcher not found: {args.watcher}; build wheelhouse-git-watcher or set WHEELHOUSE_GIT_WATCHER_BIN')
        if not os.access(binary, os.X_OK):
            build_hint = 'native/build.bat wheelhouse' if WINDOWS else 'bash native/build.sh wheelhouse'
            parser.error(f'Wheelhouse binary not found: {binary}; run {build_hint}')
        return run(args, binary, template, state)


if __name__ == '__main__':
    def interrupted(signum, frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, interrupted)
    if WINDOWS:
        signal.signal(signal.SIGBREAK, interrupted)
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f'error: {error}', file=sys.stderr)
        sys.exit(1)
