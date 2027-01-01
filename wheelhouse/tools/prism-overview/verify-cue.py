"""Compare two live Wheelhouse observers before and after a shared preparation cue."""
from pathlib import Path
from contextlib import closing
import os
import re
import subprocess
import sys
import select

root = Path(sys.argv[1]).resolve()
root.mkdir(exist_ok=True, parents=True)
driver = Path(__file__).with_name('demo.py')
source = driver.resolve().parents[3] / 'prism/examples/activity.json'
primary = '421 p 730 220 0;427 m 880 300 0;429 r 880 300 0;436 s 891 320 -26'
peer = '421 p 730 220 0;427 m 605 300 0;429 r 605 300 0;436 s 891 320 26'
subprocess.run(['codesign', '--verify', 'build/wheelhouse'], check=True)


def capture(name, cue=None):
    out = root / name
    env = dict(os.environ, WH_WORLD_SCENE='1', WH_WORLD_MODELS='1', WH_PRISM_PREPARE='1', WH_SPATIAL_INPUT=primary)
    env.pop('WH_PRISM_RECIPE', None)
    env.pop('WH_PRISM_RECIPE_POSE', None)
    if cue and '--audit' not in sys.argv:
        recipe = root / f'{name}.json'
        recipe.write_text(source.read_text() if name != 'late' else '{}')
        env.update(WH_PRISM_RECIPE=str(recipe), WH_PRISM_RECIPE_POSE=str(cue))
    if '--audit' not in sys.argv:
        events = peer
        if name == 'join':
            # Keep the warmed peer out of the hierarchy until after adoption.
            events = '100 o 0 0 0;200 o 0 0 0;400 o 0 0 0;410 o 1 0 0;' + peer
        cmd = [sys.executable, '-B', driver, out, '--world', '3D Scatter', '--live', '--phase-frames', '100', '--peer', events]
        if name != 'late':
            subprocess.run(cmd, env=env, check=True)
        else:
            # Subscribe before launch. The native worker reports the shared
            # preparation after its adoption decision, independently of capture.
            out.mkdir(exist_ok=True)
            with (out / 'output.log').open('w+b') as trace, closing(select.kqueue()) as events:
                watch = select.kevent(trace, filter=select.KQ_FILTER_VNODE,
                                      flags=select.KQ_EV_ADD | select.KQ_EV_CLEAR,
                                      fflags=select.KQ_NOTE_WRITE)
                events.control([watch], 0)
                with subprocess.Popen(cmd, env=env) as child:
                    seen = b''
                    while not re.search(rb'^Prism pose .* pose=%d ' % cue, seen, re.M):
                        if not events.control(None, 1, 30):
                            raise TimeoutError(f'No preparation {cue} in {out}')
                        seen += trace.read()
                    replacement = recipe.with_suffix('.tmp')
                    replacement.write_text(source.read_text())
                    replacement.replace(recipe)
                    if child.wait():
                        raise RuntimeError(f'{name} failed')
    log = (out / 'output.log').read_text()
    frames = re.findall(r'^Prism pose worker=(\S+) recipe=(\d+) pose=(\d+) version=(\d+) revision=\d+ yaw=(\S+) upload=(\w+)$', log, re.M)
    observers = {w for w, *_ in frames}
    assert len(observers) == 2 and len({f[1] for f in frames}) == 1, name
    assert len({f[4] for f in frames}) >= 3, name
    accents = re.findall(r'^Prism accent worker=(\S+) recipe=(\d+) pose=(\d+) adopted=(\d+)$', log, re.M)
    if name in ('stock', 'late'):
        assert not accents, name
    else:
        assert all(int(at) == cue <= int(pose) for _, _, pose, at in accents)
        at_cue = {w for w, _, pose, _ in accents if int(pose) == cue}
        if name == 'join':
            first = frames[0][0]
            assert at_cue == {first}, accents
            second = next(row for row in frames if row[0] != first)
            assert int(second[2]) > cue and second[-1] == 'true', second
            assert any(row[2:4] == second[2:4] for row in frames[:frames.index(second)]), second
            assert (second[0], second[1], second[2], str(cue)) in accents
            print('peer joined pose', second[2], 'version', second[3], 'adopted at', cue)
        else:
            assert at_cue == observers, accents
        assert len({v for _, _, p, v, _, _ in frames if int(p) == cue}) == 1
    print(name, 'workers', len(observers), 'adoption', sorted({row[-1] for row in accents}), flush=True)
    return out


if '--join-only' in sys.argv:
    early = capture('early', 3)
    joined = capture('join', 3)
    for filename in ([f'phase-{i}.ppm' for i in range(8)] + [f'peer-phase-{i}.ppm' for i in range(4, 8)]):
        if (joined / filename).read_bytes() != (early / filename).read_bytes():
            raise ValueError(f'{filename}: late observer changed a settled frame')
    if (joined / 'phase-4.ppm').read_bytes() == (joined / 'peer-phase-4.ppm').read_bytes():
        raise ValueError('expected different cameras after joining')
    print('8 primary, 4 peer images unchanged')
    sys.exit(0)


stock = capture('stock')
early = capture('early', 3)
scheduled = capture('scheduled', 5)
late = capture('late', 3)
for prefix in ('', 'peer-'):
    for i in range(8):
        def image(folder):
            return (folder / f'{prefix}phase-{i}.ppm').read_bytes()
        # The benchmark leaves the spatial view in phases zero, two and three.
        if i in (0, 2, 3):
            assert image(early) == image(stock), i
        else:
            assert image(early) != image(stock), i
        expected = stock if i < 4 else early
        assert image(scheduled) == image(expected), i
        assert image(late) == image(stock), i
        print(prefix + 'phase', i, 'matches', expected.name, 'late stayed stock')
