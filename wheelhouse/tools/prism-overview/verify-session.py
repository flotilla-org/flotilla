"""Exercise local session routing on the disposable verify-tide.sh installation."""
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import urllib.request

from session_routes import Session


class Camera:
    """The return path is a local JPEG request, independent of preview grants."""

    def __init__(self, url):
        self.url = url
        self.active = False

    def demand(self, rate):
        assert rate == 1
        self.active = True

    def cancel(self):
        self.active = False

    def read(self, expected):
        if not self.active:
            raise ValueError('closed return')
        with urllib.request.urlopen(self.url + 'frame/placements/7/panel/4/2/0/3/0/0/0.78', timeout=10) as response:
            head, jpeg = response.read().split(b'\n', 1)
        meta = json.loads(head)
        if (meta['live'], bool(meta['aux'][0])) == expected:
            return jpeg, (meta['uploads'], meta['aux'][1])


def denied(call, reason):
    try:
        call()
    except ValueError as error:
        assert str(error) == reason, error
    else:
        raise AssertionError(f'allowed {reason}')


def run(native, out, viewer_first):
    sys.path.insert(0, str(native))
    from multiple import launch, process, VOYAGE, Subscription, line, wait
    session = Session()
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, ExitStack() as stack:
        base = Path(tmp)
        feeds = [base / 'a', base / 'b']
        starts = []
        records = {}

        def host(name):
            root = base / name
            root.mkdir(mode=0o700)
            broker, child, inputs = launch(stack, root)

            def subscribe(index):
                starts.append((name, index))
                return Subscription(stack, broker, index+1, feeds[index])

            return [session.offer(f'terminal/{i}', lambda i=i: subscribe(i)) for i in range(2)], child, inputs

        def viewer():
            env = dict(os.environ, TIDE_RGBA_SOCKET=str(feeds[0]), TIDE_AUX_SOCKET=str(feeds[1]))
            proc = stack.enter_context(process([VOYAGE, 'serve'], stdout=subprocess.PIPE, env=env))
            url = line(proc)
            assert url.startswith('http://127.0.0.1:')
            return session.offer('camera', lambda: Camera(url))

        if viewer_first:
            fleet = viewer()
            assert session.resolve('terminal/0') is None
        terminals, child, inputs = host('first')
        if not viewer_first:
            assert session.resolve('camera') is None
            fleet = viewer()

        # The launcher's return reader stands in for a hosting tab. It has
        # no capture adapter. A recursive binding must fail before opening it.
        tab = session.offer('tab', lambda: (_ for _ in ()).throw(AssertionError('recursive capture opened')))
        denied(lambda: session.approve_all([(fleet, tab), (tab, fleet)]), 'recursive capture')
        assert not session.grants
        scene = session.approve(session.resolve('camera'), tab)
        denied(lambda: session.approve(tab, fleet), 'recursive capture')
        left, right = session.approve_all([(t, fleet) for t in terminals])
        assert not starts and not any(p.exists() for p in feeds)
        camera = session.request(scene, 'preview', 1)

        def snapshot(name, first, second):
            jpeg, uploads = wait(lambda: camera.read((first, second)))
            (out / f'{name}.jpg').write_bytes(jpeg)
            records[name] = (hashlib.sha256(jpeg).hexdigest(), uploads)
            return jpeg, uploads

        blank, _ = snapshot('empty', False, False)
        assert not starts
        sub = session.request(left, 'panel', 1)
        thumb = sub.frame(1)
        assert session.request(left, 'deck', 4) is sub
        full = sub.frame(4)
        assert full != thumb and len(starts) == 1
        assert session.request(left, 'deck', 0) is sub
        assert sub.frame(1) == thumb
        other = session.request(right, 'panel', 4)
        other.frame(4)
        both, counts = snapshot('both', True, True)
        assert both != blank
        # A separate output reader may disconnect without withdrawing the
        # original viewer or requesting another terminal publication.
        second = session.offer('second viewer')
        extra = session.approve(fleet, second)
        monitor = session.request(extra, 'preview', 1)
        assert monitor.read((True, True)) == (both, counts)
        session.withdraw(second)
        denied(lambda: monitor.read((True, True)), 'closed return')
        assert camera.read((True, True)) == (both, counts)
        assert len(starts) == 2
        session.revoke(left)
        one, after = snapshot('one', False, True)
        assert one != both and after[1] == counts[1]
        denied(lambda: session.request(left, 'panel', 1), 'retired grant')
        # Closing the camera grant must not withdraw a terminal subscription.
        session.revoke(scene)
        denied(lambda: camera.read((False, True)), 'closed return')
        os.write(inputs[1], b'9\n')
        other.frame(4)
        scene = session.approve(fleet, tab)
        camera = session.request(scene, 'preview', 1)
        assert snapshot('updated', False, True)[0] != one
        for terminal in terminals:
            session.withdraw(terminal)
        assert snapshot('revoked', False, False)[0] == blank
        child.terminate()
        child.wait(timeout=8)

        replacement, _, _ = host('second')
        assert session.resolve('terminal/1') is replacement[1]
        denied(lambda: session.approve(terminals[1], fleet), 'source or viewer unavailable')
        denied(lambda: session.request(right, 'panel', 4), 'retired grant')
        assert snapshot('unapproved', False, False)[0] == blank
        assert len(starts) == 2
        fresh = session.approve(replacement[1], fleet)
        session.request(fresh, 'panel', 4).frame(4)
        assert snapshot('rebound', False, True)[0] == one
        session.withdraw(replacement[1])
        assert snapshot('end', False, False)[0] == blank
        session.withdraw(fleet)
        assert not session.grants and starts == [('first', 0), ('first', 1), ('second', 1)]
        (out / 'results.json').write_text(json.dumps(records, indent=2)+'\n')
        print('PASS', out.name, starts)
    return records


if __name__ == '__main__':
    if not __debug__ or not os.environ.get('TIDE_WHEELHOUSE'):
        raise SystemExit('Run on the isolated verify-tide.sh host with assertions enabled')
    native, out = map(Path, sys.argv[1:])
    subprocess.run(['codesign', '--verify', Path(os.environ['TIDE_WHEELHOUSE'])/'build/wheelhouse'], check=True)
    a = run(native.resolve(strict=True), out/'host-first', False)
    b = run(native.resolve(strict=True), out/'viewer-first', True)
    assert a == b, 'different image or upload count by launch order'
