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

from camera_presentation import audit
from hosted_return import HostedReturn
from session_routes import Session


def run(native, sender, score, out, camera_first, held):
    sys.path.insert(0, str(native))
    from multiple import VOYAGE, process, wait, launch, Subscription
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, ExitStack() as stack:
        control, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        stack.enter_context(control)
        stack.enter_context(child)
        control.settimeout(3)
        root = Path(tmp)
        def clock_us():
            return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000

        origins = {}
        ends = {}
        feeds = [root/'petrel', root/'tern']

        def start(generation, command):
            log = stack.enter_context((out/f'camera-{generation}.log').open('w'))
            env = dict(os.environ, ORBIT_PRISM_SCORE='set')
            if command[0] == held:
                env.update(TIDE_RGBA_SOCKET=str(feeds[0]), TIDE_AUX_SOCKET=str(feeds[1]))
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
            origins[generation] = clock_us()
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
        running.proc.wait(timeout=5)
        restart = approve('track', 5, race, (1280, 720))
        running = routes.request(restart, 'preview', 24)
        seen(5, 7)
        routes.withdraw(relief.source)
        ends[5] = clock_us()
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
        ends[6] = clock_us()
        routes.revoke(third)
        seen(0, 2)

        # The very same tab now observes a camera looking back at a
        # different Wheelhouse. Keep the pose fixed to isolate feed changes.
        owner = root/'owner'
        owner.mkdir(mode=0o700)
        broker, host, inputs = launch(stack, owner)
        live = approve('bridge', 7, [held, 'hold', 'placements/7/panel/4/2/0/3/0/0/0.78'], (960, 540))
        terminals = [routes.offer(f'terminal/{i}', lambda i=i: Subscription(stack, broker, i+1, feeds[i]))
                     for i in range(2)]
        left, right = routes.approve_all([(source, live.source) for source in terminals])
        routes.request(live, 'preview', 24)
        states = {}

        def stable(name, expected=None):
            # Ignore frames already in the pipe. A changed state must reach
            # the actual tab and persist for at least three draw admissions.
            previous = len(frames())
            def changed():
                versions = {v for v, *_ in drawn()}
                recent = [r[5] for r in frames()[previous:] if int(r[1]) in versions and r[2] == '7']
                if len(recent) < 3 or len(set(recent[-3:])) != 1:
                    return
                crc = recent[-1]
                if crc == expected or (not expected and crc not in states.values()):
                    return crc
            states[name] = wait(changed)
            print(name, states[name])

        stable('empty')
        a = routes.request(left, 'panel', 4)
        a.frame(4)
        stable('petrel')
        b = routes.request(right, 'panel', 4)
        before = b.frame(4)
        stable('both')
        routes.revoke(left)
        stable('tern')
        command_us = clock_us()
        os.write(inputs[1], b'9\n')
        assert b.frame(4) != before
        stable('updated')
        routes.revoke(right)
        stable('cleared', states['empty'])
        assert host.poll() is None
        ends[7] = clock_us()
        routes.revoke(live)
        assert not routes.grants
        cleared = seen(0, 3)[-1][1]
        # Do not terminate the viewer while its final opaque frame is in flight.
        wait(lambda: any(line.startswith(f'return-shown {cleared} ') and line.endswith('\n')
                         and float(line.split()[-1]) > 0
                         for line in receiver.draws.read_text().splitlines(True)))
        receiver.fixture.observe('hosted')
        rows = frames()
        views = drawn()
        receiver.close()

        # Keep the publisher's sequence and the tab's actual draw versions
        # separate. An admitted frame may be superseded before a draw.
        assert [int(r[1]) for r in rows] == list(range(1, len(rows)+1))
        groups = [int(r[2]) for r in rows]
        assert [g for i, g in enumerate(groups) if not i or groups[i-1] != g] == [1,3,4,5,0,6,0,7,0], groups
        assert groups.count(0) == 3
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
        for g in (1,3,4,5,6,7):
            seq = [r for r in rows if int(r[2]) == g]
            assert len(set(r[5] for r in seq)) >= 3
            assert int(seq[0][6]) >= origins[g]
            results[g] = dict(frames=len(seq), first_crc=seq[0][5], first_us=int(seq[0][6])-origins[g],
                              max_gap_us=max(int(b[6])-int(a[6]) for a,b in zip(seq,seq[1:])))
        assert 72 <= results[3]['frames'] < 192
        assert results[1]['first_crc'] == results[4]['first_crc'] == results[6]['first_crc']
        assert results[3]['first_crc'] == results[5]['first_crc']
        assert results[1]['first_crc'] != results[3]['first_crc']
        # Measure through the viewer, including any publications coalesced
        # by its latest-frame mailbox. Do not count a sender ACK as visible.
        shown = sorted(set(v for v, *_ in views))
        switches, clears = {}, {}
        for left_v, right_v in zip(shown, shown[1:]):
            left_g, right_g = groups[left_v-1], groups[right_v-1]
            if left_g == right_g or not left_g:
                continue
            if right_g:
                switches[f'{left_g}-{right_g}'] = received[right_v][1] - received[left_v][1]
            else:
                clears[left_g] = received[right_v][1] - ends[left_g]
        assert set(clears) == set(ends) and min(clears.values()) >= 0
        assert set(switches) == {'1-3', '3-4', '4-5'}
        report = dict(terminal_states=states, terminal_command_us=command_us,
                      ended_us=ends, producers=results, published=len(rows), admitted=len(shown),
                      switch_gap_us=switches, loss_or_revoke_to_clear_us=clears,
                      submit_to_texture_us=dict(median=statistics.median(delays), maximum=max(delays)))
        (out/'result.json').write_text(json.dumps(report, indent=2)+'\n')
        print(out.name, report)
        audit(out)
        return states, [r['first_crc'] for r in results.values()]


if __name__ == '__main__':
    if not __debug__ or not os.environ.get('TIDE_WHEELHOUSE'):
        raise SystemExit('Run with the disposable signed verify-tide.sh host and assertions enabled')
    native, sender, score, out, held = map(Path, sys.argv[1:])
    subprocess.run(['codesign', '--verify', Path(os.environ['TIDE_WHEELHOUSE'])/'build/wheelhouse'], check=True)
    a = run(native.resolve(strict=True), sender, score, out/'camera-first', True, held)
    b = run(native.resolve(strict=True), sender, score, out/'host-first', False, held)
    assert a == b
