#!/usr/bin/env python3
"""Opening a table, as a person does it (wheelhouse#577): find it in the
picker, look at a row, follow what it links to, over a server whose tables
Wheelhouse has never heard of and over ones flotillad describes.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X. With PICTURES set to a directory, it
also writes what each step looks like there, light and dark, wide and narrow.
"""
import ctypes
import http.client
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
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


# Names nothing here knows. `quays` titles only its caption, `moods` has
# neither a caption, a link nor a row, and `closed` is refused.
HARBOUR = {
    'quays': ({'title': 'Quays', 'description': 'Where ships tie up.', 'primaryKey': ['code'],
               'fields': [field('code', where=True), field('title', 'Title', ['caption']), field('waterDepth', kind='integer')]},
              [{'code': 'n/1', 'title': 'North quay', 'waterDepth': 9}, {'code': 's/2', 'title': 'South quay', 'waterDepth': 4}]),
    'berths': ({'primaryKey': ['number'], 'foreignKeys': [link('quay', 'quays', 'code')],
                'fields': [field('number', kind='integer'), field('quay', where=True), field('ship')]},
               [{'number': 1, 'quay': 'n/1', 'ship': 'Halcyon'}, {'number': 2, 'quay': 'n/1', 'ship': None},
                {'number': 3, 'quay': 's/2', 'ship': 'Petrel'}]),
    'moods': ({'primaryKey': [], 'fields': [field('a'), field('b_c')]}, []),
}


def recorded(*names):
    """Tables as flotillad describes them, recorded from one running
    flotilla's dummy fleet (`flotilla/scripts/test-fleet-canary-tables.py`)."""
    tables = json.loads((ROOT / 'crates/wheelhouse-tables-http/tests/data/flotilla-tables.json').read_text())
    return {name: (tables[name]['schema'], tables[name]['rows']) for name in names}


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

    def click(self, x, y):
        self.move(x, y)
        for down in (1, 0):
            self.xtst.XTestFakeButtonEvent(self.display, 1, down, 0)
            self.flush()

    def key(self, name):
        code = self.x11.XKeysymToKeycode(self.display, ctypes.c_ulong(self.x11.XStringToKeysym(name.encode())))
        for down in (1, 0):
            self.xtst.XTestFakeKeyEvent(self.display, code, down, 0)
            self.flush()

    def type(self, text):
        for c in text:
            self.key(KEYS.get(c, c))


class OpenTable(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory(prefix='wh-ot-', dir='/tmp')
        self.addCleanup(self.dir.cleanup)
        self.screen = Screen()
        self.addCleanup(self.screen.close)

    def start(self, tables):
        """Wheelhouse following a server of `tables`, on one empty workspace."""
        root = Path(self.dir.name)
        fixtures = []
        for name, (schema, rows) in tables.items():
            path = root / ('rows-%s.ndjson' % name)
            path.write_text(json.dumps({'type': 'table', 'schema': schema}) + '\n' + json.dumps({'type': 'rows', 'rows': rows}) + '\n')
            fixtures += ['--fixture', str(path)]
        daemon = root / 'd.sock'
        self.run_process([os.environ['FAKE_TABLES'], '--person', 'person:me', '--socket', str(daemon), *fixtures], root / 'fake.log')
        self.open(daemon)

    def open(self, daemon, user='', size=(1200, 760)):
        """Wheelhouse following the server at `daemon`."""
        root = self.root = Path(self.dir.name)
        text = {'content': {'Local': {'Url': {'url': 'wheelhouse:text'}}}, 'presentation': 'text'}
        workspace_seed.seed(root / 'dashboard', root / 'presentation' / 'tables.wheelhouse', [text], size=size, label='Desk')
        (root / 'dashboard/id').write_text('tables')
        (root / 'user').write_text('// uishell 0.1.0 user file\n\n' + user)
        self.path = str(root / 'w.sock')
        self.app = self.run_process([os.environ['WHEELHOUSE_TEST_BINARY'], '--user:%s/user' % root, '--dashboard:%s/dashboard' % root,
                                     '--project:%s/project' % root, '--andamento_socket:' + self.path,
                                     '--andamento_config:' + str(ROOT / 'data/sidebar/daily-driver.kdl')], root / 'log',
                                    env={'FLOTILLA_DAEMON_SOCKET': str(daemon)})
        self.until('the window', lambda: os.path.exists(self.path) and self.windows())
        self.invoke('add_flotilla_subscription', string='default')

    def run_process(self, argv, log, env={}):
        with open(log, 'wb') as out:
            process = subprocess.Popen(argv, stdout=out, stderr=out, env={**os.environ, **env})

        def stop():
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        self.addCleanup(stop)
        return process

    def until(self, what, found):
        """`found`'s answer once it has one: the app runs on its own clock."""
        deadline = time.monotonic() + WAIT
        while True:
            answer = found()
            if answer:
                return answer
            self.assertIsNone(self.app.poll(), (self.root / 'log').read_text(errors='replace')[-3000:])
            if time.monotonic() > deadline:
                self.fail('%s never came; shown: %s\n%s\n%s' % (what, json.dumps(self.windows())[:4000], *((self.root / n).read_text(errors='replace')[-2000:] for n in ('log', 'fake.log'))))
            time.sleep(.05)

    def ask(self, method, target, body=None):
        connection = Connection(self.path)
        try:
            connection.request(method, target, json.dumps(body) if body else None, {'Content-Type': 'application/json'} if body else {})
            response = connection.getresponse()
            return response.status, response.getheader('content-type') or '', response.read()
        finally:
            connection.close()

    def windows(self):
        try:
            status, _, body = self.ask('GET', '/v1/observed/placement')
        except OSError:
            return []
        return json.loads(body)['nodes'] if status == 200 else []

    def nodes(self):
        def walk(nodes):
            for node in nodes:
                yield node
                yield from walk(node.get('children', []))
        return list(walk(self.windows()))

    def invoke(self, command, target=None, **args):
        status, _, body = self.ask('POST', '/v1/commands/invoke', {'command': 'command/' + command, 'target': target or self.windows()[0]['id'], 'args': args})
        self.assertEqual(status, 200, body)

    def tabs(self):
        return [n.get('name') for n in self.nodes() if n['kind'] == 'tab']

    def view(self, name):
        """The View whose tab says `name`, in the workspace that shows."""
        nodes = self.nodes()
        tab = next(n for n in nodes if n['kind'] == 'tab' and n.get('name') == name)
        return next(n for n in nodes if n['id'] == tab['id'].removesuffix('/tab'))

    def row(self, n, table='Quays'):
        """Clicks the table's row `n`, counted from 1: under its filter bar,
        its tabs and its headers, each row a line."""
        bounds = self.view(table)['bounds']
        self.screen.click(bounds['x'] + 90, bounds['y'] + 27 + 18*n)

    def items(self):
        """What the open list shows, by what each row stands for."""
        overlays = [n for n in self.nodes() if n['kind'] == 'overlay']
        return [item.split('/item/', 1)[1] for overlay in overlays for item in overlay['props'].get('items', [])]

    def rows(self):
        """The tables the picker shows, in order."""
        return [item.split('/tables/')[1].split('?')[0] for item in self.items() if item.startswith('table/')]

    def picker(self):
        """What the picker shows, opened from the palette as a person would."""
        self.invoke_palette('open table')
        return self.until('the picker', self.rows)

    def invoke_palette(self, words):
        window = self.windows()[0]['bounds']
        self.screen.move(window['width'] / 2, window['height'] / 2)
        self.screen.key('F1')
        self.until('the palette', self.items)
        self.screen.type(words)
        self.until('the command', lambda: 'command/open_table' in self.items() and len(self.items()) < 9)
        self.choose('command/open_table')

    def choose(self, item):
        """Moves down the open list to `item`, and takes it."""
        for _ in range(self.items().index(item) + 1):
            self.screen.key('Down')
        self.screen.key('Return')

    def picture(self, name):
        if os.environ.get('PICTURES'):
            _, kind, body = self.ask('GET', '/v1/observed/image?id=' + self.windows()[0]['id'])
            image = body[body.index(b'\x89PNG'):body.rindex(b'IEND') + 8]
            (Path(os.environ['PICTURES']) / (name + '.png')).write_bytes(image)

    def beside(self, table):
        """Shows the chosen row of the View of `table` in a panel beside it."""
        panels = sum(n['kind'] == 'panel' for n in self.nodes())
        self.invoke('follow_selection', self.view(table)['id'])
        self.until('the panel beside it', lambda: sum(n['kind'] == 'panel' for n in self.nodes()) > panels)

    def pictures(self, name):
        if os.environ.get('PICTURES'):
            time.sleep(1)
            self.picture(name)

    def walk(self, tables, name, first, title, linked, linked_title):
        """Finds `first`, chooses its first row, and follows the first link
        to the rows of `linked`."""
        self.start(tables)
        self.assertEqual(sorted(self.picker()), sorted(tables))
        self.pictures(name + '-picker')
        self.choose(next(item for item in self.items() if '/tables/%s?' % first in item))
        self.until('its tab', lambda: title in self.tabs())
        # What is linked to an open table comes first.
        self.assertIn(linked, self.picker()[:sum(any(k['reference']['resource'] in (first, t) for k in s.get('foreignKeys', [])) for t, (s, _) in tables.items())])
        self.pictures(name + '-picker-linked')
        self.screen.key('Escape')
        self.until('the picker gone', lambda: not self.items())
        self.beside(title)
        self.row(1, title)
        self.pictures(name + '-row')
        # Into the row, to its first link, and through it. The row comes to
        # the panel some frames after it is chosen.
        self.screen.key('Return')

        def followed():
            if linked_title not in self.tabs():
                self.screen.key('Tab')
                self.screen.key('Return')
            return linked_title in self.tabs()
        self.until('the linked rows', followed)
        self.pictures(name + '-linked')

    def test_tables_never_heard_of_are_found_and_followed(self):
        self.walk(HARBOUR, 'harbour', 'quays', 'Quays', 'berths', 'Berths')

    def test_a_project_leads_to_its_convoys(self):
        self.walk(recorded('projects', 'convoys', 'clone', 'checkout'), 'projects', 'projects', 'Projects', 'convoys', 'Convoys')

    def test_a_clone_leads_to_its_checkouts(self):
        self.walk(recorded('projects', 'convoys', 'clone', 'checkout'), 'clones', 'clone', 'Repository clones', 'checkout', 'Checkouts')

    def test_typing_narrows_and_a_table_opens_apart(self):
        self.start(HARBOUR)
        self.assertEqual(self.picker(), ['berths', 'moods', 'quays'])
        self.screen.type('ships tie')
        self.until('what holds ships', lambda: self.rows() == ['quays'])
        self.screen.key('Return')
        self.until('its tab', lambda: 'Quays' in self.tabs())
        self.picker()
        overlay = next(n for n in self.nodes() if n['kind'] == 'overlay')['bounds']
        # The button at the end of the second row.
        self.screen.click(overlay['x'] + overlay['width'] - 21, overlay['y'] + 32 + 55*1.5)
        workspace = lambda: next(n for n in self.nodes() if n['kind'] == 'workspace')
        self.until('a workspace of its own', lambda: workspace()['name'] == 'Moods')
        self.assertFalse(self.items(), 'the picker is gone')
        self.pictures('no-rows')


if __name__ == '__main__':
    unittest.main()
