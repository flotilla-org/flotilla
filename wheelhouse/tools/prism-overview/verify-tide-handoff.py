"""Swap two authorised fixture terminals on one persistent Tide display.

Run against the isolated native experiment described in overview-stack.md.
The launcher supplies a temporary dashboard and no input channel.
"""
import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import urllib.request


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('native', type=Path, help='Pinned Orbit tide/design/native directory')
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    if not __debug__ or not os.environ.get('TIDE_WHEELHOUSE'):
        parser.error('Use Python with assertions enabled and set TIDE_WHEELHOUSE to the isolated host')
    sys.path.insert(0, str(args.native.resolve(strict=True)))
    from multiple import Subscription, VOYAGE, launch, line, process, wait

    args.output.mkdir(parents=True)
    records = []
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, ExitStack() as stack:
        root = Path(tmp)
        feed = root / 'display'
        broker, host, inputs = launch(stack, root)
        env = dict(os.environ, TIDE_RGBA_SOCKET=str(feed), TIDE_PERSISTENT='1')
        env.pop('TIDE_AUX_SOCKET', None)
        viewer = stack.enter_context(process([VOYAGE, 'serve'], stdout=subprocess.PIPE, env=env))
        url = line(viewer)
        assert url.startswith('http://127.0.0.1:')

        def draw(name):
            pair = []
            for lens in ('', 'panel/'):
                with urllib.request.urlopen(url + 'frame/' + lens + '4/2/0/3/0/0/0.78', timeout=10) as response:
                    head, jpeg = response.read().split(b'\n', 1)
                meta = json.loads(head)
                pair.append((meta['live'], meta['uploads'], jpeg))
            assert pair[0][:2] == pair[1][:2], f'Feed changed between views at {name}'
            assert pair[0][2] != pair[1][2]
            pictures = tuple(p[2] for p in pair)
            live, uploads = pair[0][:2]
            records.append(dict(name=name, live=live, uploads=uploads,
                                images=[hashlib.sha256(j).hexdigest() for j in pictures]))
            for lens, jpeg in zip(('deck', 'panel'), pictures):
                (args.output / f'{name}-{lens}.jpg').write_bytes(jpeg)
            return live, uploads, pictures

        def attach(slot):
            sub = Subscription(stack, broker, slot, feed)
            sub.demand(4)
            return sub, sub.frame(4)

        live, count, blank = draw('blank')
        assert not live
        references = {}
        for slot in (1, 2):
            sub, crc = attach(slot)
            live, uploads, pixels = draw(f'source-{slot}')
            assert live and uploads == count + 1 and all(a != b for a, b in zip(blank, pixels))
            references[slot] = crc, pixels
            sub.cancel()
            wait(lambda: not draw(f'clear-{slot}')[0])
            live, count, cleared = draw(f'idle-{slot}')
            assert not live and cleared == blank and count == uploads + 1
        assert references[1][0] != references[2][0]
        assert all(a != b for a, b in zip(references[1][1], references[2][1]))

        # Keep the GPU consumer idle between revocation and replacement.
        # The old producer finishes a new image that the viewer never draws.
        previous, crc = attach(1)
        assert crc == references[1][0]
        assert draw('start') == (True, count + 1, references[1][1])
        count += 1
        for turn, slot in enumerate((2, 1, 2, 1, 2, 1)):
            old = 3 - slot
            os.write(inputs[old - 1], b'9\n')
            assert previous.frame(4) not in (references[1][0], references[2][0])
            previous.cancel()
            os.write(inputs[old - 1], b'2\n' if old == 1 else b'7\n')
            previous, crc = attach(slot)
            assert crc == references[slot][0]
            count += 1
            expected = (True, count, references[slot][1])
            assert draw(f'swap-{turn}') == expected, f'Stale or extra upload on handoff {turn}'
            assert draw(f'hold-{turn}') == expected
        broker.close()
        assert previous.reader.wait(timeout=5) == 0
        wait(lambda: not draw('closing')[0])
        assert draw('closed') == (False, count + 1, blank)
        assert host.poll() is None
    (args.output / 'frames.json').write_text(json.dumps(records, indent=2) + '\n')
    print('Six replacements on two placements, one upload each, final clear verified')


if __name__ == '__main__':
    main()
