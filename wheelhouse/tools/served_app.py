"""The native app over a server of described tables, moved as a person would.

WHEELHOUSE_TEST_BINARY is the native binary and FAKE_TABLES binnacle-testkit's
fake-tables; it runs under X. With PICTURES set to a directory, `pictures`
writes the window there.
"""
import ctypes
import http.client
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import tempfile
import time
import unittest

import workspace_seed

ROOT = Path(__file__).resolve().parents[1]
WAIT = 12
KEYS = {'\n': 'Return', ' ': 'space'}


class Connection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__('localhost', timeout=10)
        self.path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


def field(name, title=None, roles=(), kind='string', where=False):
    described = {'name': name, 'type': kind, 'roles': list(roles)}
    if title:
        described['title'] = title
    if where:
        described['whereOperators'] = ['==']
    return described


def link(field, table, key):
    return {'fields': [field], 'reference': {'resource': table, 'fields': [key]}}


def entry_name(entry):
    """What an entry of the tool strip is called, without its section and what
    else it says."""
    return re.split(', (?:Agents|Views|Go to|Layout)\\b', entry['name'])[0]


class Screen:
    """The X display's pointer and keys, moved as a person would."""

    def __init__(self):
        self.x11, self.xtst = ctypes.CDLL('libX11.so.6'), ctypes.CDLL('libXtst.so.6')
        self.x11.XOpenDisplay.restype = ctypes.c_void_p
        self.x11.XDefaultRootWindow.restype = ctypes.c_ulong
        self.x11.XStringToKeysym.restype = ctypes.c_ulong
        self.display = ctypes.c_void_p(self.x11.XOpenDisplay(None))
        if not self.display:
            raise RuntimeError('no X display')

    def close(self):
        self.x11.XCloseDisplay(self.display)

    def flush(self):
        self.x11.XFlush(self.display)
        time.sleep(.05)

    def move(self, x, y):
        self.xtst.XTestFakeMotionEvent(self.display, -1, int(x), int(y), 0)
        self.flush()
        # No window manager gives the window focus.
        root = ctypes.c_ulong(self.x11.XDefaultRootWindow(self.display))
        under, child, coords, mask = ctypes.c_ulong(), ctypes.c_ulong(), (ctypes.c_int * 4)(), ctypes.c_uint()
        self.x11.XQueryPointer(self.display, root, ctypes.byref(under), ctypes.byref(child), ctypes.byref(coords, 0),
                               ctypes.byref(coords, 4), ctypes.byref(coords, 8), ctypes.byref(coords, 12), ctypes.byref(mask))
        if child.value:
            self.x11.XSetInputFocus(self.display, child, 1, 0)
        self.flush()

    def button(self, down, which=1):
        self.xtst.XTestFakeButtonEvent(self.display, which, down, 0)
        self.flush()

    def click(self, x, y):
        self.move(x, y)
        for down in (1, 0):
            self.button(down)

    def drag(self, start, end):
        self.move(*start)
        self.button(1)
        for step in range(1, 5):
            self.move(*(a + (b - a)*step/4 for a, b in zip(start, end)))
        self.button(0)

    def key(self, name):
        code = self.x11.XKeysymToKeycode(self.display, ctypes.c_ulong(self.x11.XStringToKeysym(name.encode())))
        for down in (1, 0):
            self.xtst.XTestFakeKeyEvent(self.display, code, down, 0)
            self.flush()

    def type(self, text):
        for c in text:
            self.key(KEYS.get(c, c))


class ServedApp(unittest.TestCase):
    maxDiff = None
    # What the app's environment has besides this one's.
    env = {}
    template = ROOT / 'data/sidebar/daily-driver.kdl'

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory(prefix='wh-ot-', dir='/tmp')
        self.addCleanup(self.dir.cleanup)
        self.screen = Screen()
        self.addCleanup(self.screen.close)

    def serve(self, tables, answers=()):
        """A server of `tables`, answering each of `answers`' verbs; returns
        its socket."""
        root = Path(self.dir.name)
        arguments = [argument for answer in answers for argument in ('--answer', answer)]
        for name, (schema, rows) in tables.items():
            path = root / ('rows-%s.ndjson' % name)
            path.write_text(json.dumps({'type': 'table', 'schema': schema}) + '\n' + json.dumps({'type': 'rows', 'rows': rows}) + '\n')
            arguments += ['--fixture', str(path)]
        daemon = root / 'd.sock'
        self.server = self.run_process([os.environ['FAKE_TABLES'], '--person', 'person:me', '--socket', str(daemon), '--stdin', *arguments], root / 'fake.log',
                                       stdin=subprocess.PIPE)
        return daemon

    def open(self, daemon, user='', size=(1200, 760), restores=True, shows='text'):
        """Wheelhouse following the server at `daemon`, if any; with a workspace
        named Desk to restore, which `shows` a View, or nothing."""
        root = self.root = Path(self.dir.name)
        view = {'content': {'Local': {'Url': {'url': 'wheelhouse:' + shows}}}, 'presentation': shows}
        if restores:
            workspace_seed.seed(root / 'dashboard', root / 'presentation' / 'tables.wheelhouse', [view], size=size, label='Desk')
            (root / 'dashboard/id').write_text('tables')
        (root / 'user').write_text('// uishell 0.1.0 user file\n\n' + user)
        self.launch(daemon)
        if daemon:
            self.invoke('add_flotilla_subscription', string='default')

    def launch(self, daemon):
        """The app over what `open`, or its last run, left."""
        root = self.root
        self.path = str(root / 'w.sock')
        self.app = self.run_process([os.environ['WHEELHOUSE_TEST_BINARY'], '--user:%s/user' % root, '--dashboard:%s/dashboard' % root,
                                     '--project:%s/project' % root, '--andamento_socket:' + self.path,
                                     '--andamento_config:' + str(self.template)], root / 'log',
                                    env={**({'FLOTILLA_DAEMON_SOCKET': str(daemon)} if daemon else {}), **self.env})
        self.until('the window', lambda: os.path.exists(self.path) and self.windows())

    def drop(self, table, *key):
        """The server's `table` loses the row of this primary key."""
        self.server.stdin.write(json.dumps({'step': 'delete', 'table': table, 'key': key}).encode() + b'\n')
        self.server.stdin.flush()

    def run_process(self, argv, log, env={}, stdin=None):
        with open(log, 'wb') as out:
            process = subprocess.Popen(argv, stdout=out, stderr=out, stdin=stdin, env={**os.environ, **env})

        def stop():
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            if process.stdin:
                process.stdin.close()
        self.addCleanup(stop)
        return process

    def keys_at_once(self, *names):
        """Presses keys while the app is stopped, so one frame handles them all."""
        self.app.send_signal(signal.SIGSTOP)
        try:
            for name in names:
                self.screen.key(name)
        finally:
            self.app.send_signal(signal.SIGCONT)

    def until(self, what, found):
        """`found`'s answer once it has one: the app runs on its own clock."""
        deadline = time.monotonic() + WAIT
        while True:
            answer = found()
            if answer:
                return answer
            self.assertIsNone(self.app.poll(), (self.root / 'log').read_text(errors='replace')[-3000:])
            if time.monotonic() > deadline:
                self.fail('%s never came; shown: %s\n%s\n%s' % (what, json.dumps(self.placement())[:4000], *((self.root / n).read_text(errors='replace')[-2000:] if (self.root / n).exists() else '' for n in ('log', 'fake.log'))))
            time.sleep(.05)

    def ask(self, method, target, body=None):
        connection = Connection(self.path)
        try:
            connection.request(method, target, json.dumps(body) if body else None, {'Content-Type': 'application/json'} if body else {})
            response = connection.getresponse()
            return response.status, response.getheader('content-type') or '', response.read()
        finally:
            connection.close()

    def placement(self):
        """The windows as the app reports them now."""
        try:
            status, _, body = self.ask('GET', '/v1/observed/placement')
        except OSError:
            return []
        return json.loads(body)['nodes'] if status == 200 else []

    def windows(self):
        """The windows, and where everything in them is. One whose camera has
        not been still yet is reported with no bounds on anything in it
        (docs/protocol/automation-endpoint.md, "Camera flights"), so it is
        waited for."""
        def placed():
            windows = self.placement()
            return all('bounds' in window for window in windows) and [windows]
        return self.until('bounds for each window', placed)[0]

    def nodes(self):
        def walk(nodes):
            for node in nodes:
                yield node
                yield from walk(node.get('children', []))
        return list(walk(self.windows()))

    def entries(self):
        """The tool strip's."""
        return [n for n in self.nodes() if n['kind'] == 'strip_entry']

    def entry(self, called):
        return next(n for n in self.entries() if entry_name(n) == called)

    def middle(self, called):
        bounds = self.entry(called)['bounds']
        return bounds['x'] + bounds['width']/2, bounds['y'] + bounds['height']/2

    def invoke(self, command, target=None, **args):
        status, _, body = self.ask('POST', '/v1/commands/invoke', {'command': 'command/' + command, 'target': target or self.windows()[0]['id'], 'args': args})
        self.assertEqual(status, 200, body)

    def items(self):
        """What the open list shows, by what each row stands for."""
        overlays = [n for n in self.nodes() if n['kind'] == 'overlay']
        return [item.split('/item/', 1)[1] for overlay in overlays for item in overlay['props'].get('items', [])]

    def image(self, most=None):
        """The window, as a PNG; `most` pixels on its longer side."""
        _, _, body = self.ask('GET', '/v1/observed/image?%sid=%s' % ('max=%d&' % most if most else '', self.windows()[0]['id']))
        return body[body.index(b'\x89PNG'):body.rindex(b'IEND') + 8]

    def picture(self, name):
        if os.environ.get('PICTURES'):
            (Path(os.environ['PICTURES']) / (name + '.png')).write_bytes(self.image())

    def pictures(self, name):
        if os.environ.get('PICTURES'):
            time.sleep(1)
            self.picture(name)
