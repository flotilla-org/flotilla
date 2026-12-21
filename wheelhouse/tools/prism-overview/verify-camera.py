"""Swap independent continuous renderers in one observe-only Wheelhouse tab."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zlib

from hosted_return import HostedReturn
from session_routes import Session


def run(native, sender, score, out, camera_first):
    sys.path.insert(0, str(native))
    from multiple import VOYAGE, process, wait
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, ExitStack() as stack:
        control, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        stack.enter_context(control)
        stack.enter_context(child)
        control.settimeout(3)
        root = Path(tmp)
        origins = {}

        def start(generation, command):
            log = stack.enter_context((out/f'camera-{generation}.log').open('w'))
            env = dict(os.environ, ORBIT_PRISM_SCORE='set')
            return stack.enter_context(process(command, env=env, stdout=subprocess.PIPE, stderr=log))

        tide = [VOYAGE, 'frames', '720']
        race = [score]
        routes = Session()
        tab = routes.offer('return-tab')

        class Camera:
            def __init__(self, generation, command, size):
                self.generation = generation
                self.command = command
                self.size = size
                self.proc = None

            def demand(self, rate):
                # This local trial negotiates cadence once per attachment.
                if self.proc or not 1 <= rate <= 60:
                    raise ValueError('new rate requires a fresh attachment')
                self.proc = start(self.generation, self.command)
                grant(self.generation, self.proc.stdout, self.size, rate)

            def cancel(self):
                if self.proc:
                    retire(self.generation)

        def approve(name, generation, command, size):
            source = routes.offer(name, lambda: Camera(generation, command, size))
            return routes.approve(source, tab)

        first = approve('harbour', 1, tide, (960, 540)) if camera_first else None
        receiver = HostedReturn(stack, native, sender, root/'tab', out/'tab', control=child)
        child.close()
        if first is None:
            first = approve('harbour', 1, tide, (960, 540))

        def grant(generation, stream, size, rate=24):
            origins[generation] = time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000
            sent = control.sendmsg([struct.pack('=IIII', generation, *size, rate)],
                            [(socket.SOL_SOCKET, socket.SCM_RIGHTS, struct.pack('i', stream.fileno()))])
            assert sent == 16
            stream.close()

        def retire(generation):
            control.sendall(struct.pack('=IIII', generation, 0, 0, 0))
            receiver.until(f'retire {generation}')

        def frames():
            assert receiver.sender.poll() is None, receiver.log.read_text()
            return [s.split() for s in receiver.log.read_text().splitlines(True)
                    if s.startswith('frame ') and s.endswith('\n')]

        def drawn():
            assert receiver.host.poll() is None
            return [tuple(map(int, s.split()[1:])) for s in receiver.draws.read_text().splitlines(True)
                    if s.startswith('return-draw ') and s.endswith('\n')]

        def seen(generation, count):
            def check():
                visible = {version for version, _, _, _ in drawn()}
                rows = [r for r in frames() if int(r[2]) == generation and int(r[1]) in visible]
                return rows if len(rows) >= count else None
            return wait(check, limit=18)

        # Discovery and approval are inert in either launch order.
        assert not frames() and not list(out.glob('camera-*.log'))
        routes.request(first, 'preview', 24)
        seen(1, 4)
        receiver.fixture.observe('hosted')
        # A broken candidate cannot interrupt a live publication.
        bad = approve('broken', 2, [sys.executable, '-c', 'import os; os.write(1,b"partial")'], (1280, 720))
        routes.request(bad, 'preview', 24)
        receiver.until('lost 2 7')
        prior = len(frames())
        wait(lambda: len(frames()) >= prior+3)
        assert all(row[2] == '1' for row in frames())
        routes.revoke(bad)
        second = approve('track', 3, race, (1280, 720))
        running = routes.request(second, 'preview', 24)
        seen(3, 5)
        routes.withdraw(first.source)
        receiver.fixture.observe('hosted')
        # Orbit score emits 24 frames/s, two beats/s and 16 beats/phrase.
        # Switch while both synthetic decks are moving, well before beat 16.
        seen(3, 72)
        relief = approve('harbour', 4, tide, (960, 540))
        routes.request(relief, 'preview', 24)
        seen(4, 5)
        routes.withdraw(second.source)
        assert running.proc.wait(timeout=5) is not None
        restart = approve('track', 5, race, (1280, 720))
        running = routes.request(restart, 'preview', 24)
        seen(5, 7)
        routes.withdraw(relief.source)
        running.proc.kill()
        running.proc.wait(timeout=6)
        receiver.until('lost 5 ')
        seen(0, 1)
        # A delayed grant for the old generation must leave the screen clear.
        with open(os.devnull, 'rb') as stale:
            grant(2, stale, (960, 540))
        receiver.until('denied 2')
        routes.withdraw(restart.source)
        third = approve('harbour', 6, tide, (960, 540))
        assert third.source is not first.source and routes.resolve('harbour') is third.source
        routes.request(third, 'preview', 24)
        seen(6, 5)
        routes.revoke(third)
        assert not routes.grants
        seen(0, 2)
        receiver.fixture.observe('hosted')
        rows = frames()
        views = drawn()
        receiver.close()

        # Keep the publisher's sequence and the tab's actual draw versions
        # separate. An admitted frame may be superseded before a draw.
        assert [int(r[1]) for r in rows] == list(range(1, len(rows)+1))
        groups = [int(r[2]) for r in rows]
        assert [g for i, g in enumerate(groups) if not i or groups[i-1] != g] == [1,3,4,5,0,6,0], groups
        assert groups.count(0) == 2
        for r in rows:
            if r[2] == '0':
                assert int(r[5], 16) == zlib.crc32(bytes((0,0,0,255)) * (int(r[3])*int(r[4])))
        received = {}
        for line in receiver.draws.read_text().splitlines():
            if line.startswith('return-rgba '):
                _, version, crc, stamp = line.split()
                assert int(version) not in received
                received[int(version)] = (crc, int(stamp))
        delays = []
        for version, w, h, input_enabled in views:
            assert 0 < version <= len(rows) and not input_enabled
            assert (w, h) == tuple(map(int, rows[version-1][3:5]))
            crc, stamp = received[version]
            assert crc == rows[version-1][5], (version, crc, rows[version-1])
            delays.append(stamp - int(rows[version-1][6]))
        assert min(delays) >= 0
        assert all(a[0] <= b[0] for a,b in zip(views, views[1:]))
        results = {}
        for g in (1,3,4,5,6):
            seq = [r for r in rows if int(r[2]) == g]
            assert len(set(r[5] for r in seq)) >= 3
            assert int(seq[0][6]) >= origins[g]
            results[g] = dict(frames=len(seq), first_crc=seq[0][5], first_us=int(seq[0][6])-origins[g],
                              max_gap_us=max(int(b[6])-int(a[6]) for a,b in zip(seq,seq[1:])))
        assert 72 <= results[3]['frames'] < 192
        assert results[1]['first_crc'] == results[4]['first_crc'] == results[6]['first_crc']
        assert results[3]['first_crc'] == results[5]['first_crc']
        assert results[1]['first_crc'] != results[3]['first_crc']
        report = dict(producers=results, published=len(rows), admitted=len({r[0] for r in views}),
                      submit_to_texture_us=dict(median=statistics.median(delays), maximum=max(delays)))
        (out/'result.json').write_text(json.dumps(report, indent=2)+'\n')
        print(out.name, report)
        return [r['first_crc'] for r in results.values()]


if __name__ == '__main__':
    if not __debug__ or not os.environ.get('TIDE_WHEELHOUSE'):
        raise SystemExit('Run with the disposable signed verify-tide.sh host and assertions enabled')
    native, sender, score, out = map(Path, sys.argv[1:])
    subprocess.run(['codesign', '--verify', Path(os.environ['TIDE_WHEELHOUSE'])/'build/wheelhouse'], check=True)
    a = run(native.resolve(strict=True), sender, score, out/'camera-first', True)
    b = run(native.resolve(strict=True), sender, score, out/'host-first', False)
    assert a == b
