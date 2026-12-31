#!/usr/bin/env python3
"""Exercise real HTTP/UDS ingress and the real core C decoder."""
import contextlib
import concurrent.futures
import ctypes as C
import faulthandler
import http.client
import json
import importlib.util
import uuid
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import workspace_seed

# A crash inside a ctypes call (#336) prints every thread's Python stack.
faulthandler.enable()
ROOT = Path(__file__).resolve().parents[1]
LIBDIR = Path(sys.argv.pop(1))
WINDOWS = sys.platform == 'win32'
SUFFIX = '.dll' if WINDOWS else '.dylib' if sys.platform == 'darwin' else '.so'
PREFIX = '' if WINDOWS else 'lib'
lib = C.CDLL(str(LIBDIR / (PREFIX + 'wheelhouse_ingress' + SUFFIX)))
core = C.CDLL(str(LIBDIR / (PREFIX + 'wheelhouse_ffi' + SUFFIX)))
# Only ends a test that hangs.
HANG = 120
class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path, timeout=7):
        super().__init__('localhost', timeout=timeout)
        self.path = path

    def connect(self):
        if WINDOWS:
            self.sock = PipeSocket(self.path, self.timeout)
            return
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(self.path)


if WINDOWS:
    spec = importlib.util.spec_from_file_location('ingress_pipe', ROOT / 'tools/ingress-pipe.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    PipeSocket = module.PipeSocket

# A command line that keeps its terminal open, for the shell each platform
# runs a terminal's command line in: `cmd.exe /D /C` on Windows.
WAIT = 'pause >nul' if WINDOWS else 'read answer'
# A screen full of text, then waiting.
FILL = ('(for /L %i in (1,1,80) do @echo ' + 'W' * 100 + ') & ' + WAIT) if WINDOWS else "printf 'W%.0s' $(seq 1 4000); " + WAIT
# A directory a terminal can start in, other than the test's own.
ELSEWHERE = tempfile.gettempdir() if WINDOWS else '/tmp'
PIPES = '\\\\.\\pipe\\'


def listening(address):
    """Whether an endpoint is at `address`: a pipe name on Windows, listed
    rather than opened (opening one would take its instance), else a path."""
    if WINDOWS:
        return address.lower().startswith(PIPES) and \
            address[len(PIPES):].lower() in {name.lower() for name in os.listdir(PIPES)}
    return os.path.exists(address)


def request_exit(process):
    """Asks a launched Wheelhouse to quit as Exit does: SIGTERM, or on
    Windows, which has no SIGTERM, closing its windows."""
    if not WINDOWS:
        process.terminate()
        return
    user = C.WinDLL('user32')
    found = C.WINFUNCTYPE(C.c_bool, C.c_void_p, C.c_void_p)
    user.EnumWindows.argtypes = [found, C.c_void_p]
    user.GetWindowThreadProcessId.argtypes = [C.c_void_p, C.POINTER(C.c_ulong)]
    user.PostMessageW.argtypes = [C.c_void_p, C.c_uint, C.c_size_t, C.c_ssize_t]
    user.IsWindowVisible.argtypes = [C.c_void_p]
    def close(window, _):
        pid = C.c_ulong()
        user.GetWindowThreadProcessId(window, C.byref(pid))
        if pid.value == process.pid and user.IsWindowVisible(window):
            user.PostMessageW(window, 0x0010, 0, 0)  # WM_CLOSE
        return True
    user.EnumWindows(found(close), None)


def wait_ready(path, timeout=10, process=None):
    """Health is the readiness contract, including after listener restart."""
    deadline = time.monotonic() + timeout
    while True:
        if process is not None and process.poll() is not None:
            raise RuntimeError(f'native ingress process exited with {process.returncode}')
        connection = UnixHTTPConnection(path)
        try:
            connection.request('GET', '/v1/health')
            response = connection.getresponse()
            response.read()
            if response.status == 204:
                return
        except OSError:
            if time.monotonic() >= deadline:
                raise
        finally:
            connection.close()
        if time.monotonic() >= deadline:
            raise TimeoutError('ingress health handshake timed out')
        time.sleep(.01)


def patch(kind, identity, facts):
    return {'type': 'metadata-patch', 'target': {'kind': 'entity', 'value': {'kind': kind, 'id': identity}},
            'source_id': 'ingress.test', 'set': {
                key: {'value': {'type': 'text', 'value': value}}
                for key, value in {'entity.kind': kind, 'entity.id': identity, **facts}.items()}, 'unset': []}


def publish(path, value):
    # Answered once it is applied, which waits for a Wheelhouse still starting
    # to open its first window.
    connection = UnixHTTPConnection(path, timeout=HANG)
    try:
        connection.request('POST', '/v1/metadata/patch', json.dumps(value), {'Content-Type': 'application/json'})
        response = connection.getresponse()
        response.read()
        if response.status != 204:
            raise AssertionError(f'patch failed: HTTP {response.status}')
    finally:
        connection.close()

WAKE = C.CFUNCTYPE(None)
APPLY = C.CFUNCTYPE(C.c_uint32, C.c_void_p, C.c_void_p, C.c_size_t)
def split_multipart(body, boundary):
    """A multipart/mixed body's parts: each its content type and bytes."""
    parts = []
    delimiter = b'--' + boundary.encode()
    for chunk in body.split(delimiter)[1:]:
        if chunk.startswith(b'--'):
            break
        head, _, rest = chunk[2:].partition(b'\r\n\r\n')
        headers = dict(line.split(': ', 1) for line in head.decode().split('\r\n'))
        parts.append((headers['Content-Type'], rest[:int(headers['Content-Length'])]))
    return parts


def decode_png(data):
    """An 8-bit RGBA PNG as (width, height, rows of (r, g, b, a) tuples)."""
    import zlib
    assert data[:8] == b'\x89PNG\r\n\x1a\n'
    at, idat, width, height = 8, b'', 0, 0
    while at < len(data):
        length, kind = struct.unpack('>I4s', data[at:at + 8])
        chunk = data[at + 8:at + 8 + length]
        if kind == b'IHDR':
            width, height, depth, color = struct.unpack('>IIBB', chunk[:10])
            assert (depth, color) == (8, 6), (depth, color)
        elif kind == b'IDAT':
            idat += chunk
        at += 12 + length
    raw, stride, rows, previous = zlib.decompress(idat), width * 4, [], bytearray(width * 4)
    for y in range(height):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - 4] if i >= 4 else 0
            b = previous[i]
            c = previous[i - 4] if i >= 4 else 0
            if kind == 1:
                line[i] = (line[i] + a) & 255
            elif kind == 2:
                line[i] = (line[i] + b) & 255
            elif kind == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append([tuple(line[x * 4:x * 4 + 4]) for x in range(width)])
        previous = line
    return width, height, rows


class Text(C.Structure):
    _fields_ = [('data', C.c_void_p), ('len', C.c_size_t)]
class View(C.Structure):
    _fields_ = [('owner', C.c_uint32), ('id', C.c_uint8 * 16), ('key', Text), ('previous', C.c_uint32)]
class Workdir(C.Structure):
    _fields_ = [('workspace_id', C.c_uint64), ('view_id', C.c_uint64)] + [
        (key, Text) for key in ['entity_kind', 'entity_id', 'cwd', 'live_cwd']] + [('view', View)]
EMIT = C.CFUNCTYPE(None, C.c_void_p, C.POINTER(Workdir))
OBSERVE = C.CFUNCTYPE(C.c_uint32, C.c_void_p, EMIT, C.c_void_p)
RETRACT = C.CFUNCTYPE(C.c_uint32, C.c_void_p)
lib.wheelhouse_ingress_poll_observed.argtypes = [C.c_void_p, APPLY, RETRACT, OBSERVE, C.c_void_p]
lib.wheelhouse_ingress_start.argtypes = [C.c_char_p, C.c_size_t, WAKE, C.c_void_p, C.c_size_t]
lib.wheelhouse_ingress_start.restype = C.c_void_p
lib.wheelhouse_ingress_poll.argtypes = [C.c_void_p, APPLY, RETRACT, C.c_void_p]
lib.wheelhouse_ingress_stop.argtypes = [C.c_void_p]
core.wheelhouse_create.argtypes = [C.c_char_p, C.c_size_t, C.c_void_p]
core.wheelhouse_create.restype = C.c_void_p
core.wheelhouse_destroy.argtypes = [C.c_void_p]
core.wheelhouse_provider_retract.argtypes = [C.c_void_p, Text, C.c_void_p]
core.wheelhouse_provider_retract.restype = C.c_uint32
core.wheelhouse_apply_patch_json.argtypes = [C.c_void_p, C.c_uint64, Text, Text, C.c_void_p]
core.wheelhouse_apply_patch_json.restype = C.c_uint32
core.wheelhouse_tick.argtypes = [C.c_void_p, C.c_uint64, C.c_void_p]
core.wheelhouse_snapshot_acquire.argtypes = [C.c_void_p, C.c_void_p]
core.wheelhouse_snapshot_acquire.restype = C.c_void_p
core.wheelhouse_snapshot_node_count.argtypes = [C.c_void_p]
core.wheelhouse_snapshot_node_count.restype = C.c_size_t
core.wheelhouse_snapshot_release.argtypes = [C.c_void_p]

# Patches the local endpoint receives are the host's own provider's.
PROVIDER_NAME = b'wheelhouse'
PROVIDER = Text(C.cast(C.c_char_p(PROVIDER_NAME), C.c_void_p), len(PROVIDER_NAME))
core.wheelhouse_abi_version.restype = C.c_uint32
assert core.wheelhouse_abi_version() == 28

lib.wheelhouse_ingress_start_recorded.argtypes = [C.c_char_p, C.c_size_t, WAKE,
    C.c_char_p, C.c_size_t, C.c_uint64, C.c_size_t, C.c_void_p, C.c_size_t]
lib.wheelhouse_ingress_start_recorded.restype = C.c_void_p

class IngressTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory(prefix='wh-', dir=None if WINDOWS else '/tmp')
        # A cleanup, not tearDown: those run last, after the ones that stop the Wheelhouse processes writing into it.
        self.addCleanup(self.dir.cleanup)
        self.path = r'\\.\pipe\wheelhouse-test-' + uuid.uuid4().hex if WINDOWS else os.path.join(self.dir.name, 'facts.sock')
        self.woken = threading.Event()
        self.wake = WAKE(self.woken.set)
        config = (ROOT / 'data/sidebar/fixture.kdl').read_bytes()
        self.core = core.wheelhouse_create(config, len(config), None)
        self.assertTrue(self.core)
        self.received = []
        def apply(_, data, size):
            self.received.append(C.string_at(data, size))
            return core.wheelhouse_apply_patch_json(self.core, 0, PROVIDER, Text(data, size), None)
        self.apply = APPLY(apply)
        self.retracts = 0
        def retract(_):
            self.retracts += 1
            return core.wheelhouse_provider_retract(self.core, PROVIDER, None)
        self.retract = RETRACT(retract)
        self.workdirs = []
        self.observed = 0
        self.available = True
        def observe(_, emit, context):
            self.observed += 1
            for workspace_id, view_id, *strings in self.workdirs:
                # A View, by owner, ID, key and whether it is the previous instance.
                owner, id, key, previous = strings[4] if len(strings) > 4 else (0, '0' * 32, None, 0)
                buffers = [C.create_string_buffer(value.encode()) if value else None for value in strings[:4] + [key]]
                texts = [Text(C.cast(buf, C.c_void_p), len(buf.value)) if buf else Text() for buf in buffers]
                view = View(owner, (C.c_uint8 * 16)(*uuid.UUID(id).bytes), texts[4], previous)
                emit(context, C.byref(Workdir(workspace_id, view_id, *texts[:4], view)))
            return int(self.available)
        self.observe = OBSERVE(observe)
        self.server = self.start()
        self.pool = concurrent.futures.ThreadPoolExecutor(max_workers=2)

    def start(self):
        error = C.create_string_buffer(512)
        server = lib.wheelhouse_ingress_start(self.path.encode(), len(self.path.encode()), self.wake, error, len(error))
        self.assertTrue(server, error.value)
        wait_ready(self.path)
        return server

    def tearDown(self):
        lib.wheelhouse_ingress_stop(self.server)
        self.pool.shutdown()
        core.wheelhouse_destroy(self.core)

    def request(self, body=b'', content_type='application/json', chunked=False, read=False, path='/v1/metadata/patch', refused=False):
        def send():
            connection = UnixHTTPConnection(self.path)
            try:
                payload = iter([body[:5], body[5:]]) if chunked else body
                try:
                    connection.request('GET' if read else 'POST', '/v1/observed/workdirs' if read else path, payload, {'Content-Type': content_type}, encode_chunked=chunked)
                except (BrokenPipeError, ConnectionResetError):
                    # A server refusing a body may answer and close before
                    # reading it all. Its answer can still be on the socket,
                    # or the reset can have discarded it.
                    if not refused:
                        raise
                    try:
                        response = http.client.HTTPResponse(connection.sock)
                        response.begin()
                        return response.status
                    except (OSError, http.client.HTTPException):
                        return 'closed'
                response = connection.getresponse()
                data = response.read()
                return (response.status, data, response.getheader("Content-Type")) if read else response.status
            finally:
                connection.close()
        future = self.pool.submit(send)
        deadline = time.monotonic() + 8
        while not future.done() and time.monotonic() < deadline:
            lib.wheelhouse_ingress_poll_observed(self.server, self.apply, self.retract, self.observe, None)
            time.sleep(.005)
        return future.result(timeout=1)

    def abandon(self, body=b'', read=False):
        """A request whose client goes while it is queued for the UI."""
        self.woken.clear()
        connection = UnixHTTPConnection(self.path)
        try:
            connection.request('GET' if read else 'POST', '/v1/observed/workdirs' if read else '/v1/metadata/patch', body,
                               {'Content-Type': 'application/json'})
            self.assertTrue(self.woken.wait(HANG), 'the request never reached the queue')
        finally:
            connection.close()
        # The ingress serves on one thread, in order: it answers this after
        # it has seen that client go.
        wait_ready(self.path)

    def enable_recording(self, path, size=4*1024*1024, files=4):
        lib.wheelhouse_ingress_stop(self.server)
        self.server = None
        error = C.create_string_buffer(512)
        encoded = str(path).encode()
        self.server = lib.wheelhouse_ingress_start_recorded(self.path.encode(), len(self.path.encode()),
            self.wake, encoded, len(encoded), size, files, error, len(error))
        self.assertTrue(self.server, error.value)
        wait_ready(self.path)

    def capture(self):
        lib.wheelhouse_ingress_stop(self.server)
        self.server = None
        return [json.loads(line) for line in (Path(self.dir.name) / 'ingress.jsonl').read_text().splitlines()]

    def test_recording_off_creates_no_files(self):
        # Issue #223: ordinary ingress never creates recording files.
        self.assertEqual(self.request(json.dumps(patch('project', 'p', {})).encode()), 204)
        self.assertFalse(list(Path(self.dir.name).glob('ingress.jsonl*')))

    def test_recorded_fixture_replays_to_identical_sidebar(self):
        # Issue #223: flotilla-tables and git-watcher style sources retain byte-exact
        # messages and replay every intermediate state through the shipped ABI.
        spec = importlib.util.spec_from_file_location('replay_ingress', ROOT / 'tools/replay-ingress.py')
        replay = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(replay)
        core.wheelhouse_destroy(self.core)
        # The daily driver, which the fixture (what flotillad's tables give) is for.
        template = ROOT / 'data/sidebar/daily-driver.kdl'
        config = template.read_bytes()
        self.core = core.wheelhouse_create(config, len(config), None)
        self.assertTrue(self.core)
        self.enable_recording(Path(self.dir.name) / 'ingress.jsonl')
        fixtures = []
        for index, line in enumerate((ROOT / 'data/sidebar/fixture.jsonl').read_text().splitlines()):
            item = json.loads(line)
            item['type'] = 'metadata-patch'
            item['source_id'] = 'andamento-git-watcher' if any(k.startswith('git.') for k in item['set']) else 'flotilla-tables'
            fixtures.append(item)
            body = json.dumps(item, ensure_ascii=False, indent=1).encode()
            self.assertEqual(self.request(body), 204)
            self.assertEqual(self.received[-1], body)
        if not WINDOWS:
            # Real producer subprocess boundary: it uses git and curl against our
            # actual Unix endpoint while the same real ABI host drains requests.
            watcher = LIBDIR / 'wheelhouse-git-watcher'
            self.assertTrue(watcher.is_file(), 'build wheelhouse-git-watcher alongside the ABI')
            future = self.pool.submit(subprocess.run, [str(watcher.resolve()), '--transport', 'wheelhouse',
                '--socket', self.path, '--roots', str(ROOT), '--once'], capture_output=True, timeout=20)
            deadline = time.monotonic() + 20
            while not future.done() and time.monotonic() < deadline:
                lib.wheelhouse_ingress_poll_observed(self.server, self.apply, self.retract, self.observe, None)
                time.sleep(.005)
            completed = future.result(timeout=1)
            self.assertEqual(completed.returncode, 0, completed.stderr)
            fixtures = [json.loads(body) for body in self.received]
            self.assertTrue(any(p['source_id'] == 'andamento-git-watcher' for p in fixtures))
        records = self.capture()
        patches = [r for r in records if r['path'] == '/v1/metadata/patch']
        self.assertEqual([r['body'] for r in patches], fixtures)
        self.assertEqual([r['producer'] for r in patches], [p['source_id'] for p in fixtures])
        self.assertEqual([r['body_utf8'].encode() for r in patches], self.received)
        library = LIBDIR / (PREFIX + 'wheelhouse_ffi' + SUFFIX)
        direct = list(replay.replay(fixtures, library, template))
        captured = list(replay.replay(records, library, template))
        self.assertEqual([r['nodes'] for r in captured], [r['nodes'] for r in direct])
        abi, native = replay.native_api(library)
        self.assertEqual(captured[-1]['nodes'], replay.snapshot_nodes(abi, native, self.core))
        self.assertTrue(any(n['kind'] == 'session' for n in captured[-1]['nodes']))
        self.assertTrue(any(n['kind'] == 'cr' for n in captured[-1]['nodes']))
        self.assertTrue(any(n['kind'] == 'convoy' for n in captured[-1]['nodes']))
        redacted = list(replay.replay(list(replay.redact(records)), library, template))
        identity = lambda frames: [sorted((n['kind'], n['id'], n['state']) for n in f['nodes']) for f in frames]
        self.assertEqual(identity(redacted), identity(captured))
        # A listener restart begins with fresh state and resets monotonic time.
        update = patch('project', 'fresh', {'flotilla.project': 'fresh'})
        restarted = dict(recording_id='next-run', sequence=0, timestamp_ms=0,
                         received_ms=0, path='/v1/metadata/patch', status=204,
                         body=update, body_utf8=json.dumps(update))
        combined = list(replay.replay(records + [restarted], library, template))
        alone = list(replay.replay([restarted], library, template))
        self.assertEqual(combined[-1]['nodes'], alone[-1]['nodes'])

    def test_recording_rotation_bounds_at_http_boundary(self):
        # Issue #223: generate varying entry sizes and retention counts through
        # the real endpoint; every retained line is complete and total size bounded.
        for files in (1, 2, 4):
            path = Path(self.dir.name) / f'rotation-{files}.jsonl'
            limit = 4096
            self.enable_recording(path, size=limit, files=files)
            last = None
            for index in range(20):
                last = patch('project', 'p', {'display.label': 'x' * (index % 5 * 64) + '/東京'})
                self.assertEqual(self.request(json.dumps(last).encode()), 204)
            lib.wheelhouse_ingress_stop(self.server)
            self.server = None
            paths = list(Path(self.dir.name).glob(f'rotation-{files}.jsonl*'))
            self.assertEqual(len(paths), files)
            self.assertLessEqual(sum(p.stat().st_size for p in paths), limit * files)
            entries = []
            for recording in paths:
                self.assertLessEqual(recording.stat().st_size, limit)
                if not WINDOWS:
                    self.assertEqual(recording.stat().st_mode & 0o777, 0o600)
                data = recording.read_bytes()
                self.assertTrue(data.endswith(b'\n'))
                entries.extend(json.loads(line) for line in data.splitlines())
            self.assertEqual(max(entries, key=lambda r: r['sequence'])['body'], last)

    def test_body_limit_is_identical_with_recording_on_and_off(self):
        # Review #226: the same 1 MiB decoded-body limit applies before capture
        # and before the ordinary handler, at below/exact/above boundaries.
        limit = 1024 * 1024
        message = json.dumps(patch('project', 'boundary', {})).encode()
        for enabled in (False, True):
            if enabled:
                self.enable_recording(Path(self.dir.name) / 'ingress.jsonl')
            statuses = [self.request(message + b' ' * (size - len(message)))
                        for size in (limit - 1, limit, limit + 1)]
            self.assertEqual(statuses, [204, 204, 413])
            self.assertEqual(self.request(message), 204)
        entries = [r for r in self.capture() if r['path'] == '/v1/metadata/patch']
        self.assertEqual([r['status'] for r in sorted(entries, key=lambda r: r['sequence'])], [204, 204, 413, 204])
        rejected = next(r for r in entries if r['status'] == 413)
        self.assertIsNone(rejected['body'])
        self.assertIsNone(rejected['body_utf8'])

    def test_recording_preserves_error_statuses_and_write_failure(self):
        # Issue #223: recording preserves rejection/unavailability statuses;
        # even an impossible output path leaves healthy requests usable.
        path = Path(self.dir.name) / 'ingress.jsonl'
        self.enable_recording(path)
        bodies = [b'broken', b'{}', json.dumps(patch('project', 'p', {})).encode()]
        expected = [400, 400, 415]
        for body, status in zip(bodies, expected):
            self.assertEqual(self.request(body, content_type='text/plain' if status == 415 else 'application/json'), status)
        invalid = {'type': 'metadata-patch'}
        self.assertEqual(self.request(json.dumps(invalid).encode()), 422)
        self.assertEqual(self.request(b'x' * (1024*1024 + 1)), 413)
        apply, self.apply = self.apply, APPLY(lambda *_: 2) # not taken yet
        self.assertEqual(self.request(json.dumps(patch('project', 'p', {})).encode()), 503)
        self.apply = apply
        records = [r for r in self.capture() if r['path'] == '/v1/metadata/patch']
        self.assertEqual([r['status'] for r in sorted(records, key=lambda r: r['sequence'])], expected + [422, 413, 503])
        self.enable_recording(Path(self.dir.name)) # a directory cannot be opened as a log
        self.assertEqual(self.request(json.dumps(patch('project', 'p', {})).encode()), 204)

    def test_observed_directories_change_and_omit_unknown_views(self):
        self.workdirs = [
            (42, 81, 'worktree', 'one', '/saved/"quoted"/東京', None, (1, '0192f1a2-3b4c-7d5e-8f60-718293a4b5c6', 'u:1', 1)),
            (42, 82, 'worktree', 'one', '/saved/two', '/live/two', (2, '0192f1a2-3b4c-7d5e-8f60-718293a4b5c6', 'u:2', 0)),
            (43, 83, None, None, None, None),
        ]
        status, body, content_type = self.request(read=True)
        self.assertEqual(status, 200)
        self.assertEqual(content_type, 'application/json')
        self.assertEqual(json.loads(body), {'workdirs': [
            dict(workspace_id=42, view_id=81, entity_kind='worktree', entity_id='one', cwd='/saved/"quoted"/東京', live_cwd=None,
                 view='workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/u:1@previous'),
            dict(workspace_id=42, view_id=82, entity_kind='worktree', entity_id='one', cwd='/saved/two', live_cwd='/live/two',
                 view='window/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/u:2'),
        ]})
        self.workdirs[1] = (42, 82, 'worktree', 'one', '/saved/two', '/changed')
        self.assertEqual(json.loads(self.request(read=True)[1])['workdirs'][1]['live_cwd'], '/changed')
        self.workdirs = [(43, 83, None, None, None, '/live/only')]
        row = json.loads(self.request(read=True)[1])['workdirs'][0]
        self.assertIsNone(row['cwd'])
        self.assertIsNone(row['view'])
        self.assertIsNone(row['entity_id'])
        self.workdirs = []
        self.assertEqual(json.loads(self.request(read=True)[1]), {'workdirs': []})
        self.assertEqual(self.received, [])

    def test_invalid_utf8_does_not_invent_a_directory(self):
        raw = C.create_string_buffer(b'/bad/\xff')
        def invalid(_, emit, context):
            emit(context, C.byref(Workdir(1, 2, Text(), Text(),
                 Text(C.cast(raw, C.c_void_p), len(raw.value)), Text(), View())))
            return 1
        self.observe = OBSERVE(invalid)
        self.assertEqual(self.request(read=True)[0], 503)

    def test_concurrent_http_read_burst(self):
        def read():
            connection = UnixHTTPConnection(self.path)
            try:
                connection.request('GET', '/v1/observed/workdirs')
                response = connection.getresponse()
                return response.status, json.loads(response.read())
            finally:
                connection.close()
        requests = [self.pool.submit(read) for _ in range(8)]
        deadline = time.monotonic() + 5
        while not all(future.done() for future in requests) and time.monotonic() < deadline:
            lib.wheelhouse_ingress_poll_observed(self.server, self.apply, self.retract, self.observe, None)
            time.sleep(.005)
        for future in requests:
            self.assertEqual(future.result(timeout=1), (200, {'workdirs': []}))

    def test_read_cancellation_and_unavailability(self):
        self.abandon(read=True)
        lib.wheelhouse_ingress_poll_observed(self.server, self.apply, self.retract, self.observe, None)
        self.assertEqual(self.observed, 0)
        self.available = False
        self.assertEqual(self.request(read=True)[0], 503)

    def count(self):
        snapshot = core.wheelhouse_snapshot_acquire(self.core, None)
        self.assertTrue(snapshot)
        count = core.wheelhouse_snapshot_node_count(snapshot)
        core.wheelhouse_snapshot_release(snapshot)
        return count

    def test_patch_duplicate_withdrawal_and_chunked_http(self):
        before = self.count()
        body = json.dumps(patch('project', 'p', {'display.label': 'Live project', 'flotilla.project': 'p'})).encode()
        self.assertEqual(self.request(body), 204)
        after = self.count()
        self.assertGreater(after, before)
        self.assertEqual(self.request(body, chunked=True), 204)
        self.assertEqual(self.count(), after)
        self.assertEqual(self.received, [body, body])
        # An entity's facts don't expire; its producer withdraws them.
        self.assertEqual(core.wheelhouse_tick(self.core, 600_000, None), 1)
        self.assertEqual(self.count(), after)
        withdrawal = dict(json.loads(body), set={}, unset=['display.label', 'flotilla.project', 'entity.kind', 'entity.id'])
        self.assertEqual(self.request(json.dumps(withdrawal).encode()), 204)
        self.assertEqual(self.count(), before)

    def test_an_array_is_applied_in_one_drain(self):
        # flotilla pm connect posts each publication's patches as one array (#378).
        before = self.count()
        items = [patch('project', name, {'display.label': name, 'flotilla.project': name}) for name in ('p', 'q')]
        self.assertEqual(self.request(json.dumps(items).encode()), 204)
        self.assertEqual([json.loads(body)['target']['value']['id'] for body in self.received], ['p', 'q'])
        self.assertGreater(self.count(), before)
        self.assertEqual(self.request(json.dumps([items[0], {'type': 'other'}]).encode()), 400)

    def test_a_snapshot_replaces_the_providers_facts(self):
        before = self.count()
        project = lambda name: patch('project', name, {'display.label': name, 'flotilla.project': name})
        self.assertEqual(self.request(json.dumps(project('old')).encode()), 204)
        with_old = self.count()
        self.assertGreater(with_old, before)
        self.assertEqual(self.request(json.dumps([project('new')]).encode(), path='/v1/metadata/snapshot'), 204)
        self.assertEqual(self.retracts, 1)
        self.assertEqual(self.count(), with_old)
        self.assertEqual(self.request(b'[]', path='/v1/metadata/snapshot'), 204)
        self.assertEqual(self.count(), before)
        # A snapshot is an array, and an endpoint without a retract refuses it.
        self.assertEqual(self.request(json.dumps(project('new')).encode(), path='/v1/metadata/snapshot'), 400)
        self.retract = RETRACT()  # NULL
        self.assertEqual(self.request(b'[]', path='/v1/metadata/snapshot'), 404)

    def test_large_snapshot_with_recording_on_and_off(self):
        # A full Flotilla catalog can exceed the patch endpoint's 1 MiB limit.
        message = patch('project', 'large-catalog', {
            'display.label': 'Large catalog', 'flotilla.project': 'large-catalog',
            'summary.text': 'x' * (1024 * 1024),
        })
        body = json.dumps([message]).encode()
        oversized = body + b' ' * (16 * 1024 * 1024 + 1 - len(body))
        for enabled in (False, True):
            if enabled:
                self.enable_recording(Path(self.dir.name) / 'ingress.jsonl', size=8*1024*1024)
            before = self.retracts
            self.assertEqual(self.request(body, chunked=enabled, path='/v1/metadata/snapshot'), 204)
            self.assertEqual(self.retracts, before + 1)
            self.assertEqual(json.loads(self.received[-1]), message)
            self.assertIn(self.request(oversized, chunked=enabled, path='/v1/metadata/snapshot', refused=True), (413, 'closed'))
            self.assertEqual(self.retracts, before + 1)
            self.assertEqual(self.request(b'[]', path='/v1/metadata/snapshot'), 204)
        entries = [r for r in self.capture() if r['path'] == '/v1/metadata/snapshot']
        self.assertEqual([r['status'] for r in entries], [204, 413, 204])
        self.assertEqual(entries[0]['body'], [message])
        self.assertEqual(entries[0]['body_utf8'].encode(), body)
        self.assertIsNone(entries[1]['body'])

    def test_http_and_schema_errors(self):
        self.assertEqual(self.request(b'not json'), 400)
        self.assertEqual(self.request(b'{}'), 400)
        self.assertEqual(self.request(b'{}', 'text/plain'), 415)
        self.assertEqual(self.request(b'{"type":"metadata-patch"}'), 422)
        self.assertEqual(self.request(b'x' * (1024 * 1024 + 1)), 413)

    def test_ack_waits_for_application_and_cancelled_request_is_skipped(self):
        body = json.dumps(patch('project', 'p', {'display.label': 'late'})).encode()
        self.abandon(body)
        lib.wheelhouse_ingress_poll_observed(self.server, self.apply, self.retract, self.observe, None)
        self.assertEqual(self.received, [])

    def launch(self, name, *args, specs=(), label=None, user='', env=None, seed=None):
        """Wheelhouse in a directory of its own, `name`, with one workspace of
        `specs` (workspace_seed's) when given, `user` in its user file, and
        `seed` given the Dashboard's directory to write in first.
        Returns the process, its directory, the Workspace ID and failure(),
        which adds its log to a message. It is stopped at cleanup."""
        binary = str(Path(os.environ['WHEELHOUSE_TEST_BINARY']).resolve())
        root = Path(self.dir.name, name)
        dashboard = root / 'dashboard'
        dashboard.mkdir(parents=True)
        (dashboard / 'id').write_text(name)
        workspace = specs and workspace_seed.seed(dashboard, root / 'presentation' / (name + '.wheelhouse'), list(specs), label=label)
        if seed:
            seed(dashboard)
        (root / 'user').write_text('// uishell 0.1.0 user file\n\n' + user)
        log = tempfile.TemporaryFile()
        self.addCleanup(log.close)
        process = subprocess.Popen([binary, '--user:%s/user' % root, '--dashboard:%s' % dashboard, '--project:%s/project' % root, *args],
                                   stdout=log, stderr=log, env={**os.environ, **(env or {})})

        def failure(message):
            log.seek(0)
            return message + ': ' + log.read().decode(errors='replace')

        def stop():
            if process.poll() is not None:
                return
            if WINDOWS:
                # The process tree: its terminals' programs too.
                subprocess.run(['taskkill', '/PID', str(process.pid), '/T', '/F'],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            else:
                process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        self.addCleanup(stop)
        return process, root, workspace, failure

    def endpoint(self, name):
        """An address to name on the command line: a pipe of its own on
        Windows (ADR 0011), else a socket in the test's directory."""
        if WINDOWS:
            return PIPES + 'wheelhouse-test-%s-%s' % (name, uuid.uuid4().hex)
        return os.path.join(self.dir.name, name + '.sock')

    def serve(self, path, process, failure):
        """Waits for the launched Wheelhouse to listen at `path`."""
        try:
            wait_ready(path, timeout=20, process=process)
        except (OSError, TimeoutError, RuntimeError):
            self.fail(failure('native listener failed'))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_native_process_applies_producer_patch(self):
        path = self.endpoint('native')
        # Windows are a Dashboard's Presentation State, kept beside an explicit
        # --user file; the workspace's tabs are its record's, in the Dashboard.
        process, root, _, failure = self.launch(
            'ingress', '--andamento_socket:' + path, '--andamento_config:' + str(ROOT / 'data/sidebar/fixture.kdl'),
            '--ingress_record', '--ingress_record_bytes:1048576', '--ingress_record_files:2',
            specs=[workspace_seed.terminal(WAIT, ELSEWHERE), workspace_seed.terminal(WAIT, self.dir.name),
                   workspace_seed.terminal(WAIT)], label='Observed')
        self.serve(path, process, failure)
        connection = UnixHTTPConnection(path)
        try:
            connection.request('GET', '/v1/observed/workdirs')
            response = connection.getresponse()
            self.assertEqual(response.status, 200)
            rows = json.loads(response.read())['workdirs']
            self.assertEqual({row['cwd'] for row in rows}, {ELSEWHERE, self.dir.name})
            self.assertEqual(len(rows), 2)
            self.assertEqual(len({row['view_id'] for row in rows}), 2)
            self.assertEqual(len({row['workspace_id'] for row in rows}), 1)
            self.assertTrue(all(row['live_cwd'] is None and row['entity_id'] is None for row in rows))
        finally:
            connection.close()
        if os.environ.get('WHEELHOUSE_TEST_WATCHER'):
            subprocess.run([os.environ['WHEELHOUSE_TEST_WATCHER'], '--transport', 'wheelhouse',
                            '--socket', path, '--roots', str(ROOT), '--once'],
                           check=True, timeout=30, stdout=sys.stderr, stderr=sys.stderr)
        publish(path, patch('project', 'native', {
            'display.label': 'Native HTTP project', 'flotilla.project': 'native'}))
        connection = UnixHTTPConnection(path)
        try:
            connection.request('POST', '/v1/metadata/patch', b'{"type":"metadata-patch"}',
                               {'Content-Type': 'application/json'})
            response = connection.getresponse()
            response.read()
            self.assertEqual(response.status, 422)
        finally:
            connection.close()
        # Let the application become idle, then prove background wakeup.
        time.sleep(1)
        publish(path, patch('project', 'native', {
            'display.label': 'Updated while idle', 'flotilla.project': 'native'}))
        # Issue #223: the real native flag writes beside the isolated UI log.
        capture_path = root / 'logs/ingress.jsonl'
        deadline = time.monotonic() + 2
        captured = []
        while time.monotonic() < deadline:
            try:
                captured = [json.loads(line) for line in capture_path.read_text().splitlines()]
            except (FileNotFoundError, json.JSONDecodeError):
                pass
            if any(r.get('body', {}).get('set', {}).get('display.label', {}).get('value', {}).get('value') ==
                   'Updated while idle' for r in captured if isinstance(r.get('body'), dict)):
                break
            time.sleep(.01)
        self.assertTrue(captured)
        self.assertTrue(any(r.get('body', {}).get('set', {}).get('display.label', {}).get('value', {}).get('value') ==
                            'Updated while idle' for r in captured if isinstance(r.get('body'), dict)))
        self.assertTrue(any(r['status'] == 422 for r in captured))
        self.assertTrue(any(r['producer'] == 'ingress.test' and r['status'] == 204 for r in captured))
        self.assertTrue((capture_path.parent / 'ui_thread.uishell_log').is_file())
        recordings = list(capture_path.parent.glob('ingress.jsonl*'))
        self.assertLessEqual(len(recordings), 2)
        self.assertLessEqual(sum(p.stat().st_size for p in recordings), 2*1048576)

    def launch_nested(self, name, *args, automation=None):
        """Wheelhouse launched from a terminal of another: WHEELHOUSE_SOCKET
        names the outer one's endpoint. Its one terminal writes the
        WHEELHOUSE_SOCKET it sees. Returns the address Wheelhouse wrote to
        --automation_socket_file and what the terminal saw, once it quits."""
        root = Path(self.dir.name, name)
        seen, address_file = root / 'seen', root / 'address'
        if WINDOWS:
            # A batch file, as the command line reaches cmd.exe with its
            # quotes escaped (uishell_workspace_store.c), so its path must
            # need no quoting.
            self.assertFalse(set(' ()&^') & set(str(root)), 'the batch file\'s path needs quoting: %s' % root)
            report = root / 'report.cmd'
            root.mkdir(parents=True)
            report.write_text('@echo off\n'
                              'if defined WHEELHOUSE_SOCKET (<nul set /p "=%%WHEELHOUSE_SOCKET%%") > "%s.tmp"\n'
                              'if not defined WHEELHOUSE_SOCKET (<nul set /p "=unset") > "%s.tmp"\n'
                              'move /y "%s.tmp" "%s" >nul\n'
                              'pause >nul\n' % (seen, seen, seen, seen))
            command = str(report)
        else:
            command = 'printf %%s "${WHEELHOUSE_SOCKET-unset}" > %s.tmp && mv %s.tmp %s; read answer' % (seen, seen, seen)
        process, _, _, failure = self.launch(
            name, '--automation_socket_file:%s' % address_file, *args, specs=[workspace_seed.terminal(command)],
            user='automation: "%s"\n' % automation if automation else '', env={'WHEELHOUSE_SOCKET': '/outer/wheelhouse'})
        deadline = time.monotonic() + 20
        while not (address_file.exists() and seen.exists()):
            self.assertIsNone(process.poll(), failure('Wheelhouse exited'))
            self.assertLess(time.monotonic(), deadline, failure('the address file or the terminal\'s report never came'))
            time.sleep(.05)
        address = address_file.read_text()
        if address:
            wait_ready(address, timeout=5, process=process)
        request_exit(process)
        process.wait(timeout=10)
        self.assertFalse(address_file.exists(), 'the address file outlived Wheelhouse')
        if address:
            self.assertFalse(listening(address), 'the endpoint outlived Wheelhouse')
        return address, seen.read_text()

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    @unittest.skipIf(os.environ.get('WHEELHOUSE_CLEAT_FEATURES') == 'none', 'terminals run no program without a VT engine')
    def test_a_nested_instance_tells_its_terminals_its_own_endpoint(self):
        # By default each instance listens at its own address under the
        # runtime directory, and its terminals see that, not the outer one.
        address, seen = self.launch_nested('default')
        if WINDOWS:
            # A pipe of its own, whose DACL grants only SYSTEM and the user.
            parent, name = address.rsplit('\\', 1)
            self.assertEqual(parent, PIPES + 'wheelhouse')
            uuid.UUID(name)
        else:
            runtime = os.environ.get('XDG_RUNTIME_DIR')
            parent = Path(runtime, 'wheelhouse') if runtime and os.path.isabs(runtime) else \
                Path(tempfile.gettempdir(), 'wheelhouse-%d' % os.geteuid())
            self.assertEqual(Path(address).parent, parent)
            uuid.UUID(Path(address).name)
            self.assertEqual(os.stat(parent).st_mode & 0o777, 0o700)
        self.assertEqual(seen, address)
        # Another instance gets another address.
        self.assertNotEqual(self.launch_nested('second')[0], address)
        # A launcher may name it.
        explicit = self.endpoint('explicit')
        self.assertEqual(self.launch_nested('explicit', '--automation_socket:' + explicit), (explicit, explicit))
        # With automation off there is no default listener, and terminals are
        # told of none.
        self.assertEqual(self.launch_nested('off', automation='off'), ('', 'unset'))
        # An address the launcher names is still served, for metadata.
        # The setting is matched without case.
        explicit = self.endpoint('off')
        self.assertEqual(self.launch_nested('off-explicit', '--automation_socket:' + explicit, automation='Off'), (explicit, 'unset'))
        # A value it doesn't know is taken as off.
        self.assertEqual(self.launch_nested('unknown', automation='of'), ('', 'unset'))

    def start_automation(self, name, *args, user='', sidebar=None, dashboard=None):
        """Wheelhouse with one workspace of a terminal and a View of a Cleat
        session, listening at its own socket, with the live sidebar `sidebar`
        configures when given, and `dashboard` given the Dashboard's directory
        before launch; returns the socket's path, the Workspace ID and
        Wheelhouse's directory."""
        path = self.endpoint(name)
        if sidebar:
            args = ('--andamento_config:' + str(sidebar), *args)
        # No Tender runs here: the Binding is unavailable, and the View still shows the session.
        session = {'content': {'Local': {'CleatBinding': {'scope': 'vessel/test', 'name': 'cleat/none', 'session': 'agent-session'}}},
                   'presentation': 'terminal'}
        process, root, workspace, failure = self.launch(name, ('--andamento_socket:' if sidebar else '--automation_socket:') + path, *args, user=user, label='Automated',
                                                        specs=[workspace_seed.terminal(WAIT, ELSEWHERE), session], seed=dashboard)
        self.serve(path, process, failure)
        return path, workspace, root

    def get(self, path, target):
        connection = UnixHTTPConnection(path)
        try:
            connection.request('GET', target)
            response = connection.getresponse()
            body = response.read()
            if response.status != 200:
                return response.status, None
            self.assertEqual(response.getheader('content-type'), 'application/json')
            return 200, json.loads(body)
        finally:
            connection.close()

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_automation_routes_serve_the_semantic_tree(self):
        path, workspace, root = self.start_automation('routes', '--ingress_record')
        w = 'workspace/' + workspace
        status, tree = self.get(path, '/v1/observed/semantic')
        self.assertEqual(status, 200)
        self.assertEqual(tree['schema'], 1)
        self.assertIsInstance(tree['generation'], int)
        [node] = tree['nodes']
        self.assertEqual((node['id'], node['kind'], node['name'], node['durable']), (w, 'workspace', 'Automated', True))
        self.assertIn('selected', node['state'])
        [panel] = node['children']
        self.assertEqual((panel['id'], panel['kind']), (w + '/panel/1', 'panel'))
        terminal, cleat = panel['children']
        self.assertEqual((terminal['id'], terminal['kind'], terminal['state']), (w + '/view/u:1', 'view', ['selected']))
        self.assertEqual(terminal['props']['content'], 'terminal')
        self.assertEqual(terminal['props']['terminal']['cwd'], ELSEWHERE)
        self.assertEqual(terminal['props']['terminal']['process'], WAIT)
        self.assertEqual(cleat['props']['terminal']['session'], 'agent-session')
        # A terminal running its command waits for nothing.
        self.assertEqual(terminal['props']['wait'], {'state': 'none'})
        # A subtree, by its Automation ID.
        status, sub = self.get(path, '/v1/observed/semantic?root=' + w + '/view/u:2')
        self.assertEqual(sub['nodes'], [cleat])
        self.assertEqual(self.get(path, '/v1/observed/semantic?root=' + w + '/panel/9')[0], 404)
        # Caller Context: the views showing a session.
        status, caller = self.get(path, '/v1/observed/self?session=agent-session')
        self.assertEqual((caller['schema'], caller['session']), (1, 'agent-session'))
        self.assertEqual(caller['views'], [{'id': w + '/view/u:2', 'workspace': w}])
        self.assertEqual(self.get(path, '/v1/observed/self?session=elsewhere')[1]['views'], [])
        self.assertEqual(self.get(path, '/v1/observed/self')[0], 400)
        # The event stream: a snapshot first, in NDJSON or ADR 0063 frames.
        connection = UnixHTTPConnection(path)
        connection.request('GET', '/v1/observed/events?root=' + w)
        response = connection.getresponse()
        self.assertEqual(response.getheader('content-type'), 'application/x-ndjson')
        event = json.loads(response.readline())
        self.assertEqual(event['event']['kind'], 'snapshot')
        self.assertEqual(event['event']['tree']['nodes'][0]['id'], w)
        self.assertRegex(event['cursor'], r'^[0-9a-f-]{36}:%d$' % event['event']['tree']['generation'])
        connection.close()
        connection = UnixHTTPConnection(path)
        connection.request('GET', '/v1/observed/events', headers={'Accept': 'application/cbor'})
        response = connection.getresponse()
        self.assertEqual(response.getheader('content-type'), 'application/cbor')
        magic, length = struct.unpack('>8sI', response.read(12))
        self.assertEqual((magic, len(response.read(length))), (b'WHEVENTS', length))
        connection.close()
        # The workdirs name each View by its Automation ID.
        status, workdirs = self.get(path, '/v1/observed/workdirs')
        self.assertEqual([row['view'] for row in workdirs['workdirs']], [w + '/view/u:1'])
        # Recorded like the other routes.
        capture = root / 'logs' / 'ingress.jsonl'
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            paths = [json.loads(line)['path'] for line in capture.read_text().splitlines()] if capture.exists() else []
            if '/v1/observed/events' in paths:
                break
            time.sleep(.05)
        self.assertIn('/v1/observed/semantic', paths)
        self.assertIn('/v1/observed/events', paths)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_automation_reads_build_a_frame_while_every_window_is_idle(self):
        path, workspace, _ = self.start_automation('idle-read', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        # Startup settles, then an idle window builds nothing (#912); a read
        # must still be answered from a frame that built the window.
        time.sleep(4)
        status, semantic = self.get(path, '/v1/observed/semantic')
        self.assertEqual(status, 200)
        dump = json.dumps(semantic, indent=1)
        self.assertIn(w + '/panel/1', dump)
        self.assertIn(w + '/view/u:1', dump)
        time.sleep(1)
        status, placement = self.get(path, '/v1/observed/placement')
        self.assertEqual(status, 200)
        dump = json.dumps(placement, indent=1)
        [window] = placement['nodes']
        self.assertEqual(window['kind'], 'window', dump)
        self.assertTrue(window.get('children'), dump)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_automation_routes_serve_the_placement_tree(self):
        path, workspace, _ = self.start_automation('placement', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        # The workspace's panels are placed once it has been built.
        deadline = time.monotonic() + 10
        while True:
            status, tree = self.get(path, '/v1/observed/placement')
            self.assertEqual(status, 200)
            dump = json.dumps(tree, indent=1)
            if w + '/panel/1' in dump or time.monotonic() > deadline:
                break
            time.sleep(.1)
        [window] = tree['nodes']
        self.assertEqual(window['kind'], 'window', dump)
        self.assertRegex(window['id'], r'^window/[0-9a-f-]{36}$')
        self.assertGreater(window['bounds']['width'], 0, dump)
        self.assertIn('scale', window['props'])
        nodes = {}
        def walk(node, parent):
            nodes[node['id']] = (node, parent)
            for child in node.get('children', []):
                walk(child, node['id'])
        walk(window, None)
        # The shown workspace, its panel and both Views of its tab panel: the
        # selected one with its bounds inside its panel's.
        node, parent = nodes[w]
        self.assertEqual((node['kind'], parent), ('workspace', window['id']), dump)
        panel, parent = nodes[w + '/panel/1']
        self.assertEqual(parent, w, dump)
        view, parent = nodes[w + '/view/u:1']
        self.assertEqual(parent, w + '/panel/1', dump)
        self.assertIn('selected', view['state'])
        # Focused as the Semantic Tree has it.
        semantic = self.get(path, '/v1/observed/semantic?root=' + w + '/view/u:1')[1]['nodes'][0]
        self.assertEqual('focused' in view['state'], 'focused' in semantic.get('state', []), dump)
        inside = lambda a, b: (b['x'] <= a['x'] and b['y'] <= a['y'] and a['x'] + a['width'] <= b['x'] + b['width']
                               and a['y'] + a['height'] <= b['y'] + b['height'])
        self.assertTrue(inside(view['bounds'], panel['bounds']), dump)
        self.assertTrue(inside(panel['bounds'], window['bounds']), dump)
        self.assertEqual(nodes[w + '/panel/1/tabs'][1], w + '/panel/1', dump)
        # The sidebar's row for the workspace, under its section in this
        # window, by the Core's row key, opening the workspace; the section
        # reads alone by its ID.
        [(row, section)] = [(node, parent) for node, parent in nodes.values() if node['kind'] == 'row'
                            and node['props'].get('workspace') == w]
        self.assertEqual((nodes[section][0]['kind'], row['props']['role']), ('section', 'row'), dump)
        self.assertTrue(section.startswith(window['id'] + '/section/'), dump)
        self.assertTrue(row['id'].startswith(section + '/row/'), dump)
        self.assertIn('selected', row['state'])
        self.assertEqual(self.get(path, '/v1/observed/placement?root=' + section)[1]['nodes'][0]['id'], section)
        # A subtree by ID, and its changes on the event stream when asked.
        self.assertEqual(self.get(path, '/v1/observed/placement?root=' + w + '/panel/1')[1]['nodes'][0]['id'], w + '/panel/1')
        connection = UnixHTTPConnection(path)
        connection.request('GET', '/v1/observed/events?include=placement')
        response = connection.getresponse()
        kinds = [json.loads(response.readline())['event']['kind'] for _ in range(2)]
        self.assertEqual(kinds, ['snapshot', 'placement'])
        connection.close()

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_a_table_views_tab_has_a_name(self):
        # open_table with no table yet (what opens the picker) and with
        # one: either way the tab says something, and its node is named by it.
        for name, arg in (('table-none', '--table:'), ('table-records', '--table:records')):
            with self.subTest(arg=arg):
                path, workspace, _ = self.start_automation(name, arg)
                tab = 'workspace/%s/view/u:3/tab' % workspace
                node = self.node(self.placed(path, [tab])['nodes'], tab)
                self.assertTrue(node.get('name'), node)

    def image(self, path, target, accept=None):
        """GETs an image: the status, then for a 200 its pixels (decode_png's,
        or the bytes of another format) and its metadata, else no pixels and
        the reason, so a caller's status check reports it."""
        connection = UnixHTTPConnection(path)
        try:
            connection.request('GET', target, headers={'Accept': accept} if accept else {})
            response = connection.getresponse()
            body = response.read()
            if response.status != 200:
                return response.status, (0, 0, []), body.decode(errors='replace')
            self.assertEqual(response.getheader('cache-control'), 'no-store')
            content_type = response.getheader('content-type')
            self.assertTrue(content_type.startswith('multipart/mixed; boundary='), content_type)
            [(image_type, image), (meta_type, meta)] = split_multipart(body, content_type.split('boundary=', 1)[1])
            self.assertEqual(meta_type, accept or 'application/json')
            if image_type == 'image/png':
                image = decode_png(image)
            return 200, image, (json.loads(meta) if meta_type == 'application/json' else meta)
        finally:
            connection.close()

    def placed(self, path, ids):
        """The Placement Tree once it places every one of `ids`."""
        deadline = time.monotonic() + 10
        while True:
            status, tree = self.get(path, '/v1/observed/placement')
            self.assertEqual(status, 200)
            dump = json.dumps(tree)
            if all('"%s"' % id in dump for id in ids):
                return tree
            self.assertLess(time.monotonic(), deadline, dump)
            time.sleep(.1)

    @staticmethod
    def node(nodes, id):
        return next(node for node in IngressTests.preorder(nodes) if node['id'] == id)

    def assertSizeIs(self, meta, bounds):
        """The image is `bounds`, logical pixels, at its scale, to a pixel."""
        for side, length in (('width', bounds['width']), ('height', bounds['height'])):
            self.assertLessEqual(abs(meta[side] / meta['scale'] - length), 1, (meta, bounds))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_images_of_a_window_and_its_placed_nodes(self):
        path, workspace, root = self.start_automation('images', '--ingress_record', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        [window] = self.placed(path, [w + '/panel/1'])['nodes']
        # A window: its size at the image's scale, its node at the image's
        # top left.
        status, (width, height, rows), meta = self.image(path, '/v1/observed/image?id=' + window['id'])
        self.assertEqual(status, 200, meta)
        self.assertEqual((width, height), (meta['width'], meta['height']))
        self.assertSizeIs(meta, window['bounds'])
        self.assertRegex(meta['cursor'], r'^[0-9a-f-]{36}:\d+$')
        self.assertEqual((meta['nodes'][0]['id'], meta['nodes'][0]['bounds']), (window['id'], {'x': 0, 'y': 0, 'width': width, 'height': height}))
        # A panel, by its Automation ID: the bounds the Placement Tree has for
        # it at the image's cursor. The generation moves only with a change;
        # one between the two reads is tried again.
        for _ in range(5):
            status, (width, height, rows), meta = self.image(path, '/v1/observed/image?id=' + w + '/panel/1')
            self.assertEqual(status, 200, meta)
            tree = self.get(path, '/v1/observed/placement')[1]
            if '%s:%d' % (meta['cursor'].split(':')[0], tree['generation']) == meta['cursor']:
                break
        self.assertEqual('%s:%d' % (meta['cursor'].split(':')[0], tree['generation']), meta['cursor'])
        self.assertSizeIs(meta, self.node(tree['nodes'], w + '/panel/1')['bounds'])
        self.assertEqual(self.node(meta['nodes'], w + '/view/u:1')['kind'], 'view')
        # max bounds the longer side, keeping the aspect.
        status, (small_w, small_h, _), small = self.image(path, '/v1/observed/image?id=' + w + '/panel/1&max=100')
        self.assertEqual(max(small_w, small_h), 100, small)
        self.assertLessEqual(abs(small_w / small_h - width / height), .05)
        # Marks: each node outlined, its short ID at its top left.
        status, (_, _, marked), _ = self.image(path, '/v1/observed/image?id=' + w + '/panel/1&marks=1')
        self.assertEqual(marked[height - 1][width // 2], (0xff, 0x2d, 0x95, 0xff))
        # WebP and CBOR.
        status, webp, cbor = self.image(path, '/v1/observed/image?id=' + w + '&format=webp', accept='application/cbor')
        self.assertEqual((status, webp[:4], webp[8:12]), (200, b'RIFF', b'WEBP'))
        self.assertIsInstance(cbor, bytes)
        # A View its panel doesn't show isn't built: 409. Unknown IDs and bad
        # queries.
        self.assertEqual(self.image(path, '/v1/observed/image?id=' + w + '/view/u:2')[0], 409)
        self.assertEqual(self.image(path, '/v1/observed/image?id=' + w + '/view/u:9')[0], 404)
        self.assertEqual(self.image(path, '/v1/observed/image?id=' + window['id'] + '/card/none')[0], 404)
        self.assertEqual(self.image(path, '/v1/observed/image?id=nothing')[0], 404)
        for query in ['', '?id=' + w + '&format=gif', '?id=' + w + '&max=0', '?id=' + w + '&marks=2']:
            self.assertEqual(self.image(path, '/v1/observed/image' + query)[0], 400, query)
        # Recorded with its metadata, never its pixels.
        capture = root / 'logs' / 'ingress.jsonl'
        deadline = time.monotonic() + 5
        while True:
            records = [json.loads(line) for line in capture.read_text().splitlines()] if capture.exists() else []
            images = [r for r in records if r['path'] == '/v1/observed/image' and r['status'] == 200]
            if len(images) >= 3 or time.monotonic() > deadline:
                break
            time.sleep(.05)
        self.assertEqual(images[0]['response']['nodes'][0]['id'], window['id'])
        self.assertNotIn('image', json.dumps(images[0]['response']))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_an_image_of_an_idle_window(self):
        path, workspace, _ = self.start_automation('idle', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        [window] = self.placed(path, ['workspace/' + workspace + '/panel/1'])['nodes']
        # Long enough for startup to settle and the window to build no frames
        # (#912): nothing but the request asks for the one that serves it.
        time.sleep(4)
        status, _, meta = self.image(path, '/v1/observed/image?id=' + window['id'])
        self.assertEqual(status, 200, meta)
        self.assertEqual(meta['nodes'][0]['id'], window['id'])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_images_come_from_the_frame_that_draws_them(self):
        path, workspace, _ = self.start_automation('fresh', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        # Nothing has read the Placement Tree: an image builds its own.
        status, _, meta = self.image(path, '/v1/observed/image?id=' + w + '/view/u:1')
        self.assertEqual(status, 200, meta)
        self.assertEqual(meta['redacted'], [w + '/view/u:1'])
        self.assertEqual(self.image(path, '/v1/observed/image?id=' + w + '/view/u:2')[0], 409)
        self.assertEqual(self.image(path, '/v1/observed/image?id=' + w)[0], 200)
        # The window path, after the terminal moves and nothing reads the
        # tree again: blanked where it is now, as the tree at the image's
        # cursor has it.
        [window] = self.placed(path, [w + '/view/u:1'])['nodes']
        status, receipt = self.intend(path, {'intent': 'split-panel', 'owner': w, 'panel': w + '/panel/1', 'dir': 'left'})
        self.assertEqual(status, 200, receipt)
        # The tree read after it can be a frame on: read again until it is
        # the image's.
        for attempt in range(10):
            status, (_, _, rows), meta = self.image(path, '/v1/observed/image?id=' + window['id'])
            self.assertEqual(status, 200, meta)
            tree = self.get(path, '/v1/observed/placement')[1]
            if meta['cursor'].rsplit(':', 1)[1] == str(tree['generation']):
                break
        self.assertEqual(meta['cursor'].rsplit(':', 1)[1], str(tree['generation']))
        self.assertEqual(meta['redacted'], [w + '/view/u:1'])
        moved = self.node(meta['nodes'], w + '/view/u:1')['bounds']
        placed = self.node(tree['nodes'], w + '/view/u:1')['bounds']
        self.assertNotEqual(placed, self.node([window], w + '/view/u:1')['bounds'], 'the split moved nothing')
        self.assertEqual(moved, {k: round(v * meta['scale']) for k, v in placed.items()})
        _, share = self.dominant(rows, moved)
        self.assertGreater(share, .97)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_previews_are_drawn_through_the_capture_walk(self):
        self.check_previews(screens=False)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    @unittest.skipIf(os.environ.get('WHEELHOUSE_CLEAT_FEATURES') == 'none', 'terminals run no program without a VT engine')
    def test_previews_show_terminals_whose_screens_may_be_read(self):
        self.check_previews(screens=True)

    def check_previews(self, screens):
        """A preview is drawn by walking what it shows, with the same
        predicate: a hover card's and an overview tile's terminal is its
        placeholder, listed by its own ID, or, with `screens`, drawn."""
        path, w, window = self.start_filled('previews', 'automation_terminal_text: "screen"\n' if screens else '')
        view = w + '/view/u:1'
        # A hover card on the workspace's row, another workspace shown:
        # its preview is the only place the terminal is drawn. Opening one
        # takes a pointer, moved here through X.
        status, receipt = self.post(path, '/v1/commands/invoke', {'command': 'command/new_workspace', 'target': window})
        self.assertEqual(status, 200, receipt)
        if sys.platform.startswith('linux') and os.environ.get('DISPLAY'):
            self.check_hover_card(path, w, window, view, screens)
        else:
            print('%s: hover card half skipped: it needs X to move the pointer' % self.id(), file=sys.stderr)
        # Split so the terminal is in a panel of its own, away from the
        # workspace's top left: a nested walk clips it where the tile
        # draws it, not where the workspace would.
        status, receipt = self.intend(path, {'intent': 'split-panel', 'owner': w, 'panel': w + '/panel/1', 'dir': 'left'})
        self.assertEqual(status, 200, receipt)
        # The overview: the workspace's tile, its tab strip drawn, its
        # terminal as above.
        status, receipt = self.post(path, '/v1/commands/invoke', {'command': 'command/toggle_overview', 'target': window})
        self.assertEqual(status, 200, receipt)
        tile = self.placed_tile(path, w)
        status, (_, _, rows), meta = self.image(path, '/v1/observed/image?id=' + tile['id'])
        self.assertEqual(status, 200, meta)
        self.assertEqual(meta['redacted'], [] if screens else [view])
        height, width = len(rows), len(rows[0])
        middle = {'x': width // 4, 'y': height // 3, 'width': width // 2, 'height': height // 3}
        top = {'x': 2, 'y': 2, 'width': width - 4, 'height': max(1, height // 12)}
        body = {'x': 2, 'y': height // 12 + 2, 'width': width - 4, 'height': height - height // 12 - 4}
        (_, inside), (_, strip) = self.dominant(rows, middle), self.dominant(rows, top)
        self.assertLess(strip, .995, 'the tab strip is drawn')
        if screens:
            self.assertLess(inside, .9)
            self.assertGreater(self.bright(rows, middle), .05)
        else:
            # No terminal text anywhere in it: the panels' layout, and so
            # which colour the middle is, differs by platform.
            self.assertLess(self.bright(rows, body), .02)
        # The workspaces built for their tiles are drawn only there: the
        # overview's empty space stays empty.
        _, (_, _, rows), _ = self.image(path, '/v1/observed/image?id=' + window)
        height, width = len(rows), len(rows[0])
        _, empty = self.dominant(rows, {'x': width * 6 // 10, 'y': height * 7 // 10, 'width': width * 3 // 10, 'height': height // 5})
        self.assertGreater(empty, .99)

    def check_hover_card(self, path, w, window, view, screens):
        """The hover card on `w`'s row: its terminal is its placeholder,
        listed by its own ID, or, with `screens`, drawn."""
        row = self.placed_row(path, w)
        _, (_, _, before), _ = self.image(path, '/v1/observed/image?id=' + window)
        self.hover(row['x'] + row['width'] // 2, row['y'] + row['height'] // 2)
        deadline = time.monotonic() + 10
        while True:
            status, (_, _, after), meta = self.image(path, '/v1/observed/image?id=' + window)
            card = self.changed(before, after)
            if card and card['width'] > 100 or time.monotonic() > deadline:
                break
            time.sleep(.2)
        self.assertTrue(card and card['width'] > 100, 'no card opened')
        # The workspace it previews has built for a moment: its terminal
        # has a screen to draw.
        time.sleep(1)
        status, (_, _, after), meta = self.image(path, '/v1/observed/image?id=' + window)
        # Inside it, the terminal: its placeholder, listed by its own ID;
        # or, its screen readable, drawn.
        self.assertEqual(meta['redacted'], [] if screens else [view])
        text = self.bright(after, card)
        if screens:
            self.assertGreater(text, .03)
        else:
            self.assertLess(text, .01)

    def start_filled(self, name, user):
        """Wheelhouse with a workspace of a terminal whose screen is full of
        text, and `user` its user file: the socket's path, the workspace's
        Automation ID and its window's."""
        path = self.endpoint(name)
        process, _, workspace, failure = self.launch(name, '--automation_socket:' + path, user=user, specs=[
            workspace_seed.terminal(FILL, ELSEWHERE)])
        self.serve(path, process, failure)
        w = 'workspace/' + workspace
        # The screen is full before an image is taken.
        deadline = time.monotonic() + 10
        while True:
            tree = self.get(path, '/v1/observed/semantic?include=terminal_text')[1]
            terminal = next((n for n in self.preorder(tree['nodes']) if n['id'] == w + '/view/u:1'), None)
            text = terminal['props']['terminal'].get('text', []) if terminal else []
            if 'WWWWWWWW' in ''.join(text) or terminal and 'screen' not in user and time.monotonic() > deadline - 8:
                break
            self.assertLess(time.monotonic(), deadline, tree)
            time.sleep(.1)
        [window] = self.placed(path, [w + '/view/u:1'])['nodes']
        return path, w, window['id']

    def placed_row(self, path, workspace):
        """The bounds of `workspace`'s sidebar row, once placed."""
        deadline = time.monotonic() + 10
        while True:
            tree = self.get(path, '/v1/observed/placement')[1]
            rows = [n for n in self.preorder(tree['nodes']) if n['kind'] == 'row' and n.get('props', {}).get('workspace') == workspace]
            if rows and rows[0].get('bounds'):
                return rows[0]['bounds']
            self.assertLess(time.monotonic(), deadline, tree)
            time.sleep(.1)

    def placed_tile(self, path, workspace):
        """`workspace`'s overview tile, once the camera is still."""
        deadline = time.monotonic() + 20
        while True:
            tree = self.get(path, '/v1/observed/placement')[1]
            tiles = [n for n in self.preorder(tree['nodes']) if n['kind'] == 'tile' and n.get('bounds') and n['props']['workspace'] == workspace]
            if tiles:
                return tiles[0]
            self.assertLess(time.monotonic(), deadline, tree)
            time.sleep(.1)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    @unittest.skipUnless(sys.platform.startswith('linux') and os.environ.get('DISPLAY'), 'it needs X to drag')
    @unittest.skipIf(os.environ.get('WHEELHOUSE_CLEAT_FEATURES') == 'none', 'terminals run no program without a VT engine')
    def test_a_dragged_terminals_floater_is_blanked(self):
        # A dragged View draws into a texture its floater shows: the floater
        # walks that View's box, under the one marked sensitive.
        for screens in (False, True):
            path, w, window = self.start_filled('drag-%s' % screens, 'automation_terminal_text: "screen"\n' if screens else '')
            tree = self.get(path, '/v1/observed/placement')[1]
            panel = self.node(tree['nodes'], w + '/panel/1')['bounds']
            # A panel of one View has no tab bar: in Arrange mode it has a bar
            # along its top, whose handle, at the left, drags the View.
            status, receipt = self.post(path, '/v1/commands/invoke', {'command': 'command/toggle_arrange', 'target': window})
            self.assertEqual(status, 200, receipt)
            x, y = panel['x'] + 40, panel['y'] + 14
            self.hover(x, y, focus=True)
            # Clicked first: a panel without focus is dimmed, and would brighten
            # when dragged.
            with self.pressed(x, y): pass
            time.sleep(.5)
            _, (_, _, before), _ = self.image(path, '/v1/observed/image?id=' + window)
            # The View is drawn smaller below the bar, and blanked there too.
            text = self.bright(before, {**panel, 'y': panel['y'] + 40, 'height': panel['height'] - 40})
            if screens: self.assertGreater(text, .03)
            else: self.assertLess(text, .01)
            with self.pressed(x, y) as move:
                for step in range(1, 9):
                    move(x - step * 30, y + step * 20)
                time.sleep(.5)
                status, (_, _, after), meta = self.image(path, '/v1/observed/image?id=' + window)
            self.assertEqual(status, 200, meta)
            floater = self.changed(before, after)
            self.assertTrue(floater and floater['width'] > 100, 'no floater %s' % floater)
            text = self.bright(after, floater)
            if screens:
                self.assertGreater(text, .03, floater)
            else:
                self.assertLess(text, .01, floater)

    @staticmethod
    @contextlib.contextmanager
    def pressed(x, y):
        """The pointer's first button held at (x, y) on the X screen, and a
        function moving it, released at the end."""
        import ctypes
        x11, xtst = ctypes.CDLL('libX11.so.6'), ctypes.CDLL('libXtst.so.6')
        x11.XOpenDisplay.restype = ctypes.c_void_p
        display = ctypes.c_void_p(x11.XOpenDisplay(None))

        def move(to_x, to_y):
            xtst.XTestFakeMotionEvent(display, -1, to_x, to_y, 0)
            x11.XFlush(display)
            time.sleep(.05)
        move(x, y)
        IngressTests.focus_under_pointer(x11, display)
        xtst.XTestFakeButtonEvent(display, 1, 1, 0)
        x11.XFlush(display)
        time.sleep(.1)
        try:
            yield move
        finally:
            xtst.XTestFakeButtonEvent(display, 1, 0, 0)
            x11.XFlush(display)
            x11.XCloseDisplay(display)

    @staticmethod
    def focus_under_pointer(x11, display):
        """No window manager under Xvfb gives the window focus, which it
        tracks the pointer and draws a drag's floater only with: the window
        under the pointer takes it."""
        import ctypes
        x11.XDefaultRootWindow.restype = ctypes.c_ulong
        root = ctypes.c_ulong(x11.XDefaultRootWindow(display))
        under, child, coords, mask = ctypes.c_ulong(), ctypes.c_ulong(), (ctypes.c_int * 4)(), ctypes.c_uint()
        x11.XQueryPointer(display, root, ctypes.byref(under), ctypes.byref(child),
                          *(ctypes.byref(coords, 4 * i) for i in range(4)), ctypes.byref(mask))
        if child.value:
            x11.XSetInputFocus(display, child, 2, 0)
            x11.XFlush(display)
            time.sleep(.2)

    @staticmethod
    def hover(x, y, focus=False):
        """The pointer moved to (x, y) on the X screen, as a person would
        (the window is at the screen's origin under Xvfb); with `focus`, the
        window under it takes focus first."""
        import ctypes
        x11, xtst = ctypes.CDLL('libX11.so.6'), ctypes.CDLL('libXtst.so.6')
        x11.XOpenDisplay.restype = ctypes.c_void_p
        display = ctypes.c_void_p(x11.XOpenDisplay(None))
        for dx in (0, 1, 2):
            xtst.XTestFakeMotionEvent(display, -1, x + dx, y, 0)
            x11.XFlush(display)
            time.sleep(.1)
            if focus and dx == 0:
                IngressTests.focus_under_pointer(x11, display)
        x11.XCloseDisplay(display)

    @staticmethod
    def changed(before, after):
        """The bounds of every pixel that differs between two images of a
        size; None when none does."""
        xs, ys = [], []
        for y, (a, b) in enumerate(zip(before, after)):
            for x, (p, q) in enumerate(zip(a, b)):
                if p != q:
                    xs.append(x)
                    ys.append(y)
        if not xs:
            return None
        return {'x': min(xs), 'y': min(ys), 'width': max(xs) - min(xs) + 1, 'height': max(ys) - min(ys) + 1}

    @staticmethod
    def bright(rows, bounds):
        """The share of pixels inside `bounds` lighter than mid grey: text,
        on a dark theme."""
        x0, y0 = bounds['x'], bounds['y']
        pixels = [rows[y][x] for y in range(y0, y0 + bounds['height']) for x in range(x0, x0 + bounds['width'])]
        return sum(1 for p in pixels if sum(p[:3]) > 3 * 100) / max(1, len(pixels))

    @staticmethod
    def dominant(rows, bounds):
        """The commonest colour inside `bounds`, and the share of pixels it
        has."""
        import collections
        x0, y0 = bounds['x'], bounds['y']
        counts = collections.Counter(p for row in rows[y0:y0 + bounds['height']] for p in row[x0:x0 + bounds['width']])
        colour, n = counts.most_common(1)[0]
        return colour, n / sum(counts.values())

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    @unittest.skipIf(os.environ.get('WHEELHOUSE_CLEAT_FEATURES') == 'none', 'terminals run no program without a VT engine')
    def test_images_blank_terminals_unless_their_screens_may_be_read(self):
        def terminal(path, target, view):
            """The terminal's commonest colour and its share, in an image of
            `target`, and what the image blanked."""
            status, (_, _, rows), meta = self.image(path, '/v1/observed/image?id=' + target)
            self.assertEqual(status, 200, meta)
            return self.dominant(rows, self.node(meta['nodes'], view)['bounds']), meta['redacted']

        # The setting off: the terminal is its placeholder on both paths,
        # one flat colour but for its one-line label, and it is listed.
        path, w, window = self.start_filled('blanked', '')
        view = w + '/view/u:1'
        (window_colour, window_share), window_redacted = terminal(path, window, view)
        (workspace_colour, workspace_share), workspace_redacted = terminal(path, w, view)
        self.assertEqual((window_redacted, workspace_redacted), ([view], [view]))
        self.assertGreater(window_share, .97)
        self.assertGreater(workspace_share, .97)
        self.assertEqual(window_colour, workspace_colour)
        self.assertIn('sensitive', self.node(self.get(path, '/v1/observed/placement')[1]['nodes'], view)['state'])
        # With screens readable, it is drawn: its text shows, on both paths.
        path, w, window = self.start_filled('drawn', 'automation_terminal_text: "screen"\n')
        view = w + '/view/u:1'
        for target in (window, w):
            (_, share), redacted = terminal(path, target, view)
            self.assertEqual(redacted, [])
            self.assertLess(share, .9)
        self.assertNotIn('sensitive', self.node(self.get(path, '/v1/observed/placement')[1]['nodes'], view)['state'])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_images_of_a_workspace_not_shown_and_through_a_camera_flight(self):
        # A slow camera (only the overview's clock), so the flight outlasts
        # an image.
        path, workspace, _ = self.start_automation('unshown', sidebar=ROOT / 'data/sidebar/fixture.kdl', user='animation_speed: 0.05\n',
                                                   dashboard=lambda d: self.local_groups(d, ('workspaces', True)))
        w = 'workspace/' + workspace
        [window] = self.placed(path, [w + '/panel/1'])['nodes']
        status, receipt = self.intend(path, {'intent': 'new-workspace', 'owner': w, 'name': 'Other'})
        self.assertEqual(status, 200, receipt)
        other = receipt['workspace']
        # Once still, the window shows one of the two; the slow camera
        # flies to the new one first.
        deadline = time.monotonic() + 60
        while True:
            tree = self.placed(path, [other])
            shown = [n['id'] for n in self.preorder(tree['nodes']) if n['kind'] == 'workspace' and n.get('bounds')]
            if shown:
                break
            self.assertLess(time.monotonic(), deadline, tree)
            time.sleep(.1)
        [unshown] = {w, other} - set(shown)
        # A workspace the window doesn't show: its workspace-space bounds,
        # the window's region, at the image's scale.
        status, (width, height, _), meta = self.image(path, '/v1/observed/image?id=' + unshown)
        self.assertEqual(status, 200, meta)
        self.assertEqual(meta['nodes'][0]['id'], unshown)
        self.assertEqual(meta['nodes'][0]['bounds'], {'x': 0, 'y': 0, 'width': width, 'height': height})
        self.assertSizeIs(meta, window['bounds'])
        # Windows and macOS CI runners never show the window in a flight
        # (its bounds stay through 5 s, on two runs each), for reasons not
        # yet known: that half runs on Linux.
        if not sys.platform.startswith('linux'):
            print('%s: flight half skipped: no camera flight on this runner' % self.id(), file=sys.stderr)
            return
        # Switch to it, and ask for its image in the flight: the same as once
        # it settles, as the camera doesn't apply. The camera would move every
        # pixel; only the fades of its widgets becoming current may differ.
        [row] = [n['id'] for n in self.preorder(tree['nodes']) if n['kind'] == 'row' and n.get('props', {}).get('workspace') == unshown]
        status, receipt = self.intend(path, {'intent': 'activate-placement', 'owner': w, 'key': row})
        self.assertEqual(status, 200, receipt)
        # The flight starts on a frame after the intent's.
        deadline = time.monotonic() + 5
        while 'bounds' in self.get(path, '/v1/observed/placement')[1]['nodes'][0]:
            self.assertLess(time.monotonic(), deadline, 'no flight')
            time.sleep(.05)
        status, flying, _ = self.image(path, '/v1/observed/image?id=' + unshown)
        self.assertEqual(status, 200)
        [window] = self.get(path, '/v1/observed/placement')[1]['nodes']
        self.assertNotIn('bounds', window, 'the flight ended before the image')
        deadline = time.monotonic() + 60
        while 'bounds' not in self.get(path, '/v1/observed/placement')[1]['nodes'][0]:
            self.assertLess(time.monotonic(), deadline, 'the flight never ended')
            time.sleep(.2)
        time.sleep(1)
        status, settled, _ = self.image(path, '/v1/observed/image?id=' + unshown)
        self.assertEqual(status, 200)
        self.assertEqual(flying[:2], settled[:2])
        differing = sum(a != b for x, y in zip(flying[2], settled[2]) for a, b in zip(x, y))
        self.assertLess(differing, flying[0] * flying[1] * 3 // 100)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_the_palettes_overlay_lists_the_commands_it_shows(self):
        path, _, _ = self.start_automation('palette', '--palette')
        deadline = time.monotonic() + 10
        while True:
            status, tree = self.get(path, '/v1/observed/placement')
            self.assertEqual(status, 200)
            overlays = [node for node in self.preorder(tree['nodes']) if node['kind'] == 'overlay']
            if any(node['props'].get('items') for node in overlays) or time.monotonic() > deadline:
                break
            time.sleep(.1)
        dump = json.dumps(tree, indent=1)
        [window] = tree['nodes']
        [overlay] = overlays
        self.assertTrue(overlay['id'].startswith(window['id'] + '/overlay/'), dump)
        prefix = overlay['id'] + '/item/'
        items = overlay['props'].get('items', [])
        self.assertTrue(items and all(item.startswith(prefix) for item in items), dump)
        # A command's item ends in the ID the commands route lists it by.
        listed = {command['id'] for command in self.get(path, '/v1/commands')[1]['commands']}
        commands = [item[len(prefix):] for item in items if item.startswith(prefix + 'command/')]
        self.assertTrue(commands, dump)
        self.assertLessEqual(set(commands), listed, dump)

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    @unittest.skipIf(os.environ.get('WHEELHOUSE_CLEAT_FEATURES') == 'none', 'terminals run no program without a VT engine')
    def test_a_terminals_screen_is_read_only_when_allowed_and_asked(self):
        def launch(name, user):
            # Wide characters, then spaces the row ends with.
            path = self.endpoint(name)
            if WINDOWS:
                # cmd.exe decodes each line of a batch file in the code
                # page current when it reaches it: UTF-8 after chcp 65001.
                script = Path(self.dir.name, name + '.cmd')
                self.assertFalse(set(' ()&^') & set(str(script)), 'the batch file\'s path needs quoting: %s' % script)
                script.write_bytes('@chcp 65001 >nul\r\n@echo 日本 x\r\n@pause >nul\r\n'.encode())
                command = str(script)
            else:
                command = "printf '\\346\\227\\245\\346\\234\\254 x   \\n'; read answer"
            process, _, _, failure = self.launch(name, '--automation_socket:' + path, user=user, specs=[
                workspace_seed.terminal(command)])
            self.serve(path, process, failure)
            return path
        def terminal(path, target):
            return self.get(path, target)[1]['nodes'][0]['children'][0]['children'][0]['props']['terminal']
        path = launch('screen', 'automation_terminal_text: "screen"\n')
        deadline = time.monotonic() + 10
        while not terminal(path, '/v1/observed/semantic?include=terminal_text').get('text', [''])[0]:
            self.assertLess(time.monotonic(), deadline, 'the terminal never showed its line')
            time.sleep(.1)
        shown = terminal(path, '/v1/observed/semantic?include=terminal_text')
        self.assertEqual(shown['text'][0], '\u65e5\u672c x')
        self.assertEqual(len(shown['text']), shown['rows'])
        self.assertEqual((shown['cursor']['row'], shown['cursor']['col']), (1, 0))
        # Not asked for: none.
        self.assertNotIn('text', terminal(path, '/v1/observed/semantic'))
        # Not allowed (the default): none, even when asked.
        path = launch('no-screen', '')
        self.assertNotIn('text', terminal(path, '/v1/observed/semantic?include=terminal_text'))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_automation_off_serves_none_of_its_routes(self):
        # A value it doesn't know is off too.
        for value in ('off', 'disabled'):
            path, _, _ = self.start_automation(value, user='automation: "%s"\n' % value)
            for target in ['/v1/observed/semantic', '/v1/observed/placement', '/v1/observed/self?session=agent-session',
                           '/v1/observed/events', '/v1/observed/events?include=placement', '/v1/commands']:
                self.assertEqual(self.get(path, target)[0], 404, (value, target))
            self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/exit'})[0], 404, value)
            self.assertEqual(self.intend(path, {'intent': 'toggle-display-variable', 'owner': 'window/x', 'name': 'x'})[0], 404, value)
            # The metadata routes are not affected.
            self.assertEqual(self.get(path, '/v1/observed/workdirs')[0], 200)
            publish(path, patch('project', 'p', {'display.label': 'still served'}))

    def post(self, path, target, body):
        """POSTs `body` as JSON: the status, and the JSON of a 200 or the
        reason of anything else."""
        connection = UnixHTTPConnection(path)
        try:
            connection.request('POST', target, json.dumps(body).encode(), {'Content-Type': 'application/json'})
            response = connection.getresponse()
            answer = response.read()
            return response.status, json.loads(answer) if response.status == 200 else answer.decode()
        finally:
            connection.close()

    def tree_at(self, path, cursor):
        """The Semantic Tree at or after `cursor`, a command's answer."""
        generation = int(cursor.rsplit(':', 1)[1])
        deadline = time.monotonic() + 5
        while True:
            status, tree = self.get(path, '/v1/observed/semantic')
            self.assertEqual(status, 200)
            if tree['generation'] >= generation:
                return tree
            self.assertLess(time.monotonic(), deadline, 'the tree never reached %s' % cursor)
            time.sleep(.05)

    @staticmethod
    def preorder(nodes):
        for node in nodes:
            yield node
            yield from IngressTests.preorder(node.get('children', []))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_commands_are_listed_from_the_tables(self):
        path, _, _ = self.start_automation('commands')
        status, listing = self.get(path, '/v1/commands')
        self.assertEqual((status, listing['schema']), (200, 1))
        commands = {command['id']: command for command in listing['commands']}
        self.assertEqual(len(commands), len(listing['commands']), 'a command is listed twice')
        self.assertEqual(commands['command/split_panel'], {
            'id': 'command/split_panel', 'display_name': 'Split Panel', 'description': 'Splits the current panel.',
            'tags': ['panel'], 'args': [], 'targets': 'panel'})
        self.assertEqual(commands['command/open_url']['args'], [{'name': 'string', 'required': True}])
        self.assertEqual(commands['command/goto_line']['args'], [{'name': 'cursor', 'required': True}])
        self.assertEqual(commands['command/terminal']['targets'], 'panel')
        self.assertEqual(commands['command/close_tab']['targets'], 'view')
        self.assertEqual(commands['command/exit']['targets'], 'none')
        # An internal command that opts in, and one that doesn't.
        self.assertEqual(commands['command/select_workspace']['targets'], 'workspace')
        self.assertNotIn('command/set_current_path', commands)
        self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/set_current_path'})[0], 403)
        self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/nonesuch'})[0], 404)
        # The same in CBOR.
        connection = UnixHTTPConnection(path)
        connection.request('GET', '/v1/commands', headers={'Accept': 'application/cbor'})
        response = connection.getresponse()
        self.assertEqual((response.status, response.getheader('content-type')), (200, 'application/cbor'))
        self.assertTrue(response.read())
        connection.close()

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_invoking_a_command_on_a_panel_shows_what_it_did_at_its_cursor(self):
        path, workspace, root = self.start_automation('invoke', '--ingress_record')
        w = 'workspace/' + workspace
        # A command about focus moves it: keys go to the panel's Selected View.
        status, ran = self.post(path, '/v1/commands/invoke', {'command': 'command/focus_panel', 'target': w + '/panel/1'})
        self.assertEqual(status, 200, ran)
        before = self.tree_at(path, ran['cursor'])
        panels = [node['id'] for node in self.preorder(before['nodes']) if node['kind'] == 'panel']
        focused = [node['id'] for node in self.preorder(before['nodes']) if 'focused' in node.get('state', [])]
        self.assertEqual((panels, focused), ([w + '/panel/1'], [w + '/view/u:1']))
        def leaves(tree):
            return [node for node in self.preorder(tree['nodes'])
                    if node['kind'] == 'panel' and not any(child['kind'] == 'panel' for child in node.get('children', []))]
        # A split the panel's commands make, empty, and focused unless an
        # invocation makes it: none moves focus but one about focus.
        status, ran = self.post(path, '/v1/commands/invoke', {'command': 'command/new_panel_right', 'target': w + '/panel/1'})
        self.assertEqual(status, 200, ran)
        self.assertRegex(ran['cursor'], r'^[0-9a-f-]{36}:\d+$')
        after = self.tree_at(path, ran['cursor'])
        self.assertEqual(len(leaves(after)), 2, after)
        self.assertEqual([node['id'] for node in self.preorder(after['nodes']) if 'focused' in node.get('state', [])], focused)
        # split_panel takes the panel's Selected View into the new panel.
        status, ran = self.post(path, '/v1/commands/invoke', {'command': 'command/split_panel', 'target': w + '/panel/1'})
        self.assertEqual(status, 200, ran)
        after = self.tree_at(path, ran['cursor'])
        self.assertEqual(len(leaves(after)), 3, after)
        self.assertIn([w + '/view/u:1'], [[child['id'] for child in node.get('children', [])] for node in leaves(after) if node['id'] != w + '/panel/1'])
        nodes = list(self.preorder(after['nodes']))
        # Onto the new panel, which shows no View.
        empty = next(node['id'] for node in leaves(after) if not node.get('children'))
        status, ran = self.post(path, '/v1/commands/invoke', {'command': 'command/focus_panel', 'target': empty})
        self.assertEqual(status, 200, ran)
        nodes = list(self.preorder(self.tree_at(path, ran['cursor'])['nodes']))
        self.assertEqual([node['id'] for node in nodes if 'focused' in node.get('state', [])], [])
        # A missing required argument is refused before anything runs, and a
        # command that would open a prompt refuses to.
        status, reason = self.post(path, '/v1/commands/invoke', {'command': 'command/open_url', 'target': w + '/panel/1'})
        self.assertEqual(status, 422)
        self.assertIn('string', reason)
        status, reason = self.post(path, '/v1/commands/invoke', {'command': 'command/open_palette'})
        self.assertEqual(status, 403)
        self.assertIn('prompt', reason)
        # A user error the command logs refuses it, with its reason: the new
        # panel shows no View for split_panel to take.
        status, reason = self.post(path, '/v1/commands/invoke', {'command': 'command/split_panel', 'target': empty})
        self.assertEqual(status, 422)
        self.assertIn('Cannot split', reason)
        # A target that isn't there.
        self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/close_panel', 'target': w + '/panel/99'})[0], 422)
        # Recorded like the other routes, with its body.
        capture = root / 'logs' / 'ingress.jsonl'
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            rows = [json.loads(line) for line in capture.read_text().splitlines()] if capture.exists() else []
            if len([row for row in rows if row['path'] == '/v1/commands/invoke']) >= 8:
                break
            time.sleep(.05)
        invoked = [row for row in rows if row['path'] == '/v1/commands/invoke']
        self.assertEqual(invoked[2]['body'], {'command': 'command/split_panel', 'target': w + '/panel/1'})
        self.assertEqual([row['status'] for row in invoked], [200, 200, 200, 200, 422, 403, 422, 422])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_a_command_without_a_target_takes_the_caller_context(self):
        path = self.endpoint('context')
        def session(name):
            return {'content': {'Local': {'CleatBinding': {'scope': 'vessel/test', 'name': 'cleat/none', 'session': name}}},
                    'presentation': 'terminal'}
        process, _, workspace, failure = self.launch('context', '--automation_socket:' + path, label='Context',
                                                     specs=[session('shared'), session('shared'), session('alone'), workspace_seed.terminal(WAIT)])
        self.serve(path, process, failure)
        w = 'workspace/' + workspace
        # Two views show one session: which is meant is unclear.
        status, reason = self.post(path, '/v1/commands/invoke', {'command': 'command/close_tab', 'session': 'shared'})
        self.assertEqual(status, 409, reason)
        # None, and no target: there is nothing to act on.
        self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/close_tab', 'session': 'nobody'})[0], 400)
        self.assertEqual(self.post(path, '/v1/commands/invoke', {'command': 'command/close_tab'})[0], 400)
        # One: that View.
        status, ran = self.post(path, '/v1/commands/invoke', {'command': 'command/close_tab', 'session': 'alone'})
        self.assertEqual(status, 200, ran)
        views = [node['id'] for node in self.preorder(self.tree_at(path, ran['cursor'])['nodes']) if node['kind'] == 'view']
        self.assertEqual(views, [w + '/view/u:1', w + '/view/u:2', w + '/view/u:4'])

    def intend(self, path, body):
        """POSTs an intent: the status and the receipt."""
        connection = UnixHTTPConnection(path)
        try:
            connection.request('POST', '/v1/intents/apply', json.dumps(body).encode(), {'Content-Type': 'application/json'})
            response = connection.getresponse()
            answer = response.read()
            return response.status, json.loads(answer) if response.status in (200, 422) else answer.decode()
        finally:
            connection.close()

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_intents_apply_with_a_receipt(self):
        path, workspace, _ = self.start_automation('intents', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        # An arrangement intent, by Automation IDs: the tab goes, as the tree
        # at the receipt's cursor shows.
        status, receipt = self.intend(path, {'intent': 'close-tab', 'owner': w, 'tab': w + '/view/u:2'})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        self.assertIsInstance(receipt['request'], int)
        views = [node['id'] for node in self.preorder(self.tree_at(path, receipt['cursor'])['nodes']) if node['kind'] == 'view']
        self.assertEqual(views, [w + '/view/u:1'])
        # One the arrangement refuses, with why: the root panel can't close.
        status, receipt = self.intend(path, {'intent': 'close-panel', 'owner': w, 'panel': w + '/panel/1'})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertIn('close-panel', receipt['reason'])
        # One whose IDs name nothing there.
        status, receipt = self.intend(path, {'intent': 'split-panel', 'owner': w, 'panel': w + '/panel/7', 'dir': 'right'})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertIn('panel 7', receipt['reason'])
        status, receipt = self.intend(path, {'intent': 'split-panel', 'owner': w, 'panel': w + '/panel/1', 'dir': 'right'})
        self.assertEqual(status, 200, receipt)
        panels = [node['id'] for node in self.preorder(self.tree_at(path, receipt['cursor'])['nodes']) if node['kind'] == 'panel']
        self.assertEqual(len(panels), 3)
        # A sidebar intent goes to the window's core: its receipt, or its refusal.
        status, receipt = self.intend(path, {'intent': 'toggle-display-variable', 'owner': w, 'name': 'show-issues'})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        status, receipt = self.intend(path, {'intent': 'toggle-display-variable', 'owner': w, 'name': 'nonesuch'})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertTrue(receipt['reason'])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_activating_a_subject_opens_it_and_its_primary_settles_into_a_wait(self):
        path, workspace, _ = self.start_automation('open', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace
        # A vessel, which opens a workspace, with no recipe: its primary waits for its provider.
        publish(path, patch('project', 'p', {'display.label': 'P', 'flotilla.project': 'p'}))
        publish(path, patch('vessel', 'v', {'display.label': 'V', 'flotilla.project': 'p'}))
        vessel = {'provider': 'wheelhouse', 'kind': 'vessel', 'id': 'v'}
        # An entity no row shows is refused, with why, and changes nothing.
        generation = self.get(path, '/v1/observed/semantic')[1]['generation']
        status, receipt = self.intend(path, {'intent': 'activate', 'owner': w,
                                             'entity': {'provider': 'wheelhouse', 'kind': 'role', 'id': 'project:ghostty/role:governor'}})
        self.assertEqual((status, receipt['accepted']), (422, False), receipt)
        self.assertIn('no row', receipt['reason'])
        self.assertEqual(self.get(path, '/v1/observed/semantic')[1]['generation'], generation)
        # Opened as a click on its row opens it, followed on the event stream,
        # opened first so no change is missed.
        connection = UnixHTTPConnection(path)
        self.addCleanup(connection.close)
        connection.request('GET', '/v1/observed/events')
        events = connection.getresponse()
        self.assertEqual(json.loads(events.readline())['event']['kind'], 'snapshot')
        status, receipt = self.intend(path, {'intent': 'activate', 'owner': w, 'entity': vessel})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        opened = int(receipt['cursor'].rsplit(':', 1)[1])

        def primary(tree):
            for node in tree['nodes']:
                subject = node.get('props', {}).get('subject', {})
                if (subject.get('kind'), subject.get('id')) == ('vessel', 'v'):
                    return node['id'], next((view for view in self.preorder([node]) if view['kind'] == 'view'
                                             and view.get('props', {}).get('slot') == 'primary'), None)
            return None, None
        deadline = time.monotonic() + 10
        while True:
            self.assertLess(time.monotonic(), deadline, 'the subject\'s primary never settled')
            event = json.loads(events.readline())
            tree = event['event']['tree']
            subject, view = primary(tree)
            wait = view and view.get('props', {}).get('wait')
            if wait and wait['state'] == 'unavailable':
                break
        self.assertGreaterEqual(tree['generation'], opened)
        self.assertEqual(event['cursor'].rsplit(':', 1)[1], str(tree['generation']))
        # Its words are the placeholder's, as drawn; clients key on the state.
        self.assertTrue(wait['title'] and wait['detail'], wait)
        # A placed row's ID activates it: the first workspace's row shows it again.
        _, placement = self.get(path, '/v1/observed/placement')
        [row] = [node for node in self.preorder(placement['nodes']) if node['kind'] == 'row'
                 and node.get('props', {}).get('workspace') == w]
        status, receipt = self.intend(path, {'intent': 'activate-placement', 'owner': subject, 'key': row['id']})
        self.assertEqual(status, 200, receipt)
        [shown] = [node for node in self.tree_at(path, receipt['cursor'])['nodes'] if 'selected' in node.get('state', [])]
        self.assertEqual(shown['id'], w)

    @staticmethod
    def local_groups(dashboard, *groups):
        """Writes `dashboard`'s record with one local section holding
        `groups`, each `(id, default)`, as the core keeps them."""
        def entity(kind, id):
            return {'provider': 'local', 'kind': kind, 'id': id}
        section = entity('.section', 'mine')
        local = [[section, {'.position': {'type': 'text', 'value': '0'}}]]
        for position, (group, default) in enumerate(groups):
            local.append([entity('.group', group), {'.section': {'type': 'entity-refs', 'value': [section]},
                                                    '.position': {'type': 'text', 'value': str(position)},
                                                    'display.label': {'type': 'text', 'value': group},
                                                    '.default': {'type': 'bool', 'value': default}}])
        (Path(dashboard) / 'dashboard.record').write_text(json.dumps({'display': {}, 'local': local, 'sidebar': None}))

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_lifecycle_intents_open_rehome_and_close_a_workspace(self):
        path, workspace, _ = self.start_automation('lifecycle', sidebar=ROOT / 'data/sidebar/fixture.kdl',
                                                   dashboard=lambda d: self.local_groups(d, ('workspaces', True), ('later', False)))
        w = 'workspace/' + workspace

        def made(cursor, id):
            return [node for node in self.tree_at(path, cursor)['nodes'] if node['id'] == id]
        # The host makes the new workspace, named as asked and in the default
        # group, and the receipt says which it is.
        status, receipt = self.intend(path, {'intent': 'new-workspace', 'owner': w, 'name': 'Made'})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        new = receipt['workspace']
        self.assertTrue(new.startswith('workspace/') and new != w, receipt)
        [node] = made(receipt['cursor'], new)
        self.assertEqual((node['name'], node['props']['home']), ('Made', {'home': 'group', 'id': 'workspaces'}))
        # Re-homed into another group.
        status, receipt = self.intend(path, {'intent': 'set-workspace-home', 'owner': w, 'workspace': new,
                                             'home': {'home': 'group', 'id': 'later'}})
        self.assertEqual(status, 200, receipt)
        [node] = made(receipt['cursor'], new)
        self.assertEqual(node['props']['home'], {'home': 'group', 'id': 'later'})
        # Closed without keeping it: it is gone.
        status, receipt = self.intend(path, {'intent': 'close-workspace', 'owner': w, 'workspace': new, 'keep': False})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        self.assertNotIn('workspace', receipt)
        self.assertEqual(made(receipt['cursor'], new), [])
        # A second close names no workspace there, and changes nothing.
        status, receipt = self.intend(path, {'intent': 'close-workspace', 'owner': w, 'workspace': new})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertTrue(receipt['reason'])
        self.assertEqual([node['id'] for node in self.get(path, '/v1/observed/semantic')[1]['nodes']], [w])
        # The Core's own refusal: nothing ended, so nothing to remove.
        status, receipt = self.intend(path, {'intent': 'remove-ended', 'owner': w,
                                             'entity': {'provider': 'p', 'kind': 'vessel', 'id': 'v'}})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertIn('has not ended', receipt['reason'])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_a_workspace_is_renamed_and_given_a_mood_by_intent(self):
        path, workspace, _ = self.start_automation('names', sidebar=ROOT / 'data/sidebar/fixture.kdl')
        w = 'workspace/' + workspace

        def shown(cursor):
            [node] = [node for node in self.tree_at(path, cursor)['nodes'] if node['id'] == w]
            return node['name'], node.get('props', {}).get('mood')
        status, receipt = self.intend(path, {'intent': 'rename-workspace', 'owner': w, 'workspace': w, 'name': 'Renamed'})
        self.assertEqual(status, 200, receipt)
        self.assertTrue(receipt['accepted'])
        self.assertEqual(shown(receipt['cursor']), ('Renamed', None))
        # A mood is a theme's code name.
        status, receipt = self.intend(path, {'intent': 'set-workspace-mood', 'owner': w, 'workspace': w, 'mood': 'solarized_dark'})
        self.assertEqual(status, 200, receipt)
        self.assertEqual(shown(receipt['cursor']), ('Renamed', 'solarized_dark'))
        # Never the name settings show for it, nor one that is no theme.
        for mood in ('Solarized (Dark)', 'no_such_theme'):
            status, receipt = self.intend(path, {'intent': 'set-workspace-mood', 'owner': w, 'workspace': w, 'mood': mood})
            self.assertEqual((status, receipt['accepted']), (422, False), mood)
            self.assertIn('theme', receipt['reason'])
        # Cleared: absent or null.
        status, receipt = self.intend(path, {'intent': 'set-workspace-mood', 'owner': w, 'workspace': w, 'mood': None})
        self.assertEqual(status, 200, receipt)
        self.assertEqual(shown(receipt['cursor']), ('Renamed', None))
        # A workspace without a subject keeps a name: clearing it is refused.
        status, receipt = self.intend(path, {'intent': 'rename-workspace', 'owner': w, 'workspace': w})
        self.assertEqual((status, receipt['accepted']), (422, False))
        self.assertIn('no subject', receipt['reason'])
        status, receipt = self.intend(path, {'intent': 'rename-workspace', 'owner': w, 'workspace': w, 'name': 'Automated'})
        self.assertEqual(status, 200, receipt)
        self.assertEqual(shown(receipt['cursor']), ('Automated', None))
        # A workspace the window doesn't have.
        unknown = 'workspace/01920a6b-7c3d-7e4f-8a1b-2c3d4e5f6a7e'
        for body in ({'intent': 'rename-workspace', 'owner': w, 'workspace': unknown, 'name': 'X'},
                     {'intent': 'set-workspace-mood', 'owner': w, 'workspace': unknown, 'mood': 'far_manager'}):
            status, receipt = self.intend(path, body)
            self.assertEqual((status, receipt['accepted']), (422, False), body)
        nodes = self.get(path, '/v1/observed/semantic')[1]['nodes']
        self.assertEqual([(node['name'], node.get('props', {}).get('mood')) for node in nodes], [('Automated', None)])

    @unittest.skipUnless(os.environ.get('WHEELHOUSE_TEST_BINARY'), 'native executable not selected')
    def test_observe_refuses_commands_with_why(self):
        path, workspace, _ = self.start_automation('observe', user='automation: "observe"\n')
        status, reason = self.post(path, '/v1/commands/invoke', {'command': 'command/split_panel', 'target': 'workspace/%s/panel/1' % workspace})
        self.assertEqual(status, 403)
        self.assertIn('observe', reason)
        self.assertEqual(self.get(path, '/v1/commands')[0], 403)
        status, reason = self.intend(path, {'intent': 'close-panel', 'owner': 'workspace/' + workspace, 'panel': 'workspace/%s/panel/1' % workspace})
        self.assertEqual(status, 403)
        self.assertIn('observe', reason)
        # The reads still answer.
        self.assertEqual(self.get(path, '/v1/observed/semantic')[0], 200)

    @unittest.skipUnless(WINDOWS, 'Windows protected pipe DACL')
    def test_pipe_dacl_is_protected_and_grants_only_system_and_current_user(self):
        # ADR 0011: inspect the actual created pipe, not just the SDDL builder.
        from ctypes import wintypes as W
        security, kernel = module.security, module.kernel
        security.GetSecurityInfo.argtypes = [W.HANDLE, C.c_int, W.DWORD,
            C.c_void_p, C.c_void_p, C.c_void_p, C.c_void_p, C.POINTER(C.c_void_p)]
        security.GetSecurityInfo.restype = W.DWORD
        security.GetSecurityDescriptorControl.argtypes = [C.c_void_p, C.POINTER(W.WORD), C.POINTER(W.DWORD)]
        security.GetSecurityDescriptorControl.restype = W.BOOL
        class AclHeader(C.Structure):
            _fields_ = [('revision', W.BYTE), ('reserved', W.BYTE),
                        ('size', W.WORD), ('count', W.WORD), ('reserved2', W.WORD)]
        class AllowedAce(C.Structure):
            _fields_ = [('kind', W.BYTE), ('flags', W.BYTE),
                        ('size', W.WORD), ('mask', W.DWORD), ('sid_start', W.DWORD)]
        security.GetAce.argtypes = [C.c_void_p, W.DWORD, C.POINTER(C.c_void_p)]
        security.GetAce.restype = W.BOOL
        security.ConvertSidToStringSidW.argtypes = [C.c_void_p, C.POINTER(C.c_void_p)]
        security.ConvertSidToStringSidW.restype = W.BOOL
        kernel.LocalFree.argtypes = [C.c_void_p]
        kernel.LocalFree.restype = C.c_void_p
        pipe = PipeSocket(self.path, 2)
        descriptor, dacl, user_text = C.c_void_p(), C.c_void_p(), C.c_void_p()
        try:
            result = security.GetSecurityInfo(pipe.handle, 6, 4, None, None, C.byref(dacl), None, C.byref(descriptor))
            self.assertEqual(result, 0)
            control, revision = W.WORD(), W.DWORD()
            module.checked(security.GetSecurityDescriptorControl(descriptor, C.byref(control), C.byref(revision)))
            self.assertTrue(control.value & 0x1000)  # SE_DACL_PROTECTED
            token_buffer, sid = module.owner(kernel.GetCurrentProcess())
            module.checked(security.ConvertSidToStringSidW(sid, C.byref(user_text)))
            self.assertTrue(dacl.value)
            self.assertEqual(C.cast(dacl, C.POINTER(AclHeader)).contents.count, 2)
            trustees = set()
            for index in range(2):
                pointer = C.c_void_p()
                module.checked(security.GetAce(dacl, index, C.byref(pointer)))
                ace = C.cast(pointer, C.POINTER(AllowedAce)).contents
                self.assertEqual(ace.kind, 0)  # ACCESS_ALLOWED_ACE_TYPE
                self.assertEqual(ace.flags, 0)  # Explicit grants, no inheritance
                self.assertIn(ace.mask, {0x10000000, 0x1f01ff})  # GA or FILE_ALL_ACCESS
                sid_text = C.c_void_p()
                # Compare binary ACE identities rendered by ConvertSidToStringSid,
                # not SDDL aliases (the local Administrator can render as LA).
                module.checked(security.ConvertSidToStringSidW(
                    C.c_void_p(pointer.value + AllowedAce.sid_start.offset), C.byref(sid_text)))
                try:
                    trustees.add(C.wstring_at(sid_text))
                finally:
                    kernel.LocalFree(sid_text)
            self.assertEqual(trustees, {'S-1-5-18', C.wstring_at(user_text)})
        finally:
            for allocation in (descriptor, user_text):
                if allocation.value:
                    kernel.LocalFree(allocation)
            pipe.close()

    @unittest.skipUnless(WINDOWS, 'Windows pipe identity and timeout boundary')
    def test_pipe_rejects_unexpected_owner_and_times_out_reads(self):
        # ADR 0011: reject a real server whose owner differs from the expected SID.
        # Use the null SID as the injected policy; no real process can run as it.
        module.security.ConvertStringSidToSidW.argtypes = [C.c_wchar_p, C.POINTER(C.c_void_p)]
        module.security.ConvertStringSidToSidW.restype = C.c_int
        module.kernel.LocalFree.argtypes = [C.c_void_p]
        module.kernel.LocalFree.restype = C.c_void_p
        sid = C.c_void_p()
        module.checked(module.security.ConvertStringSidToSidW('S-1-0-0', C.byref(sid)))
        pipe = PipeSocket(self.path, .1)
        try:
            with self.assertRaises(PermissionError):
                module.verify_server(pipe.handle, sid)
            # An idle connected server has no HTTP response to read. A bounded
            # read must cancel and settle rather than hang the test process.
            with pipe.makefile('rb') as reader:
                started = time.monotonic()
                with self.assertRaises(TimeoutError):
                    reader.read(1)
                self.assertLess(time.monotonic() - started, 2)
        finally:
            pipe.close()
            module.kernel.LocalFree(sid)

    def test_null_and_empty_socket_paths_are_rejected(self):
        for path, size in [(None, 0), (None, 1), (b"", 0)]:
            error = C.create_string_buffer(512)
            self.assertFalse(lib.wheelhouse_ingress_start(path, size, self.wake, error, len(error)))
            self.assertIn(b"null or empty", error.value)

    def test_socket_ownership_restart_and_no_stealing(self):
        # ADR 0011: duplicate startup must fail; shutdown permits a fresh owner.
        if not WINDOWS:
            self.assertEqual(os.stat(self.path).st_mode & 0o777, 0o600)
        error = C.create_string_buffer(512)
        second = lib.wheelhouse_ingress_start(self.path.encode(), len(self.path), self.wake, error, len(error))
        self.assertFalse(second)
        lib.wheelhouse_ingress_stop(self.server)
        self.server = None
        if not WINDOWS:
            self.assertFalse(os.path.exists(self.path))
        self.server = self.start()
        self.assertEqual(self.request(json.dumps(patch('project', 'p', {'display.label': 'restart'})).encode()), 204)

def load_tests(loader, tests, pattern):
    # Keep pure redaction/order invariants in the existing cross-platform native
    # ingress entry point, alongside the real-ABI capture/replay scenarios.
    spec = importlib.util.spec_from_file_location('test_replay_ingress', ROOT / 'tools/test-replay-ingress.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    tests.addTests(loader.loadTestsFromModule(module))
    return tests

if __name__ == '__main__':
    unittest.main()
