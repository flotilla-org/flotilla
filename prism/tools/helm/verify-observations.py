"""Exercise producer retirement in two native views with unknown future samples."""
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import time

if sys.argv[1] == 'publish':
    dest = Path(sys.argv[2])
    generation, sequence, frame, until = map(int, sys.argv[3:])
    rng = random.SystemRandom()
    packet = dict(stamp=dict(generation=generation, sequence=sequence,
                             frame=frame, until=until),
                  sample=dict(faders=[rng.randrange(1, 64) / 64 for _ in range(6)],
                              pads=[rng.randrange(2) * 1.0 for _ in range(15)]))
    temp = dest.with_suffix('.tmp')
    temp.write_text(json.dumps(packet))
    temp.replace(dest)
    sys.exit(0)

binary = Path(sys.argv[1]).resolve()
root = Path(sys.argv[2]).resolve()
root.mkdir(parents=True, exist_ok=False)
feed = root / 'observations.json'
binding = root / 'binding.json'
take = root / 'take.json'
base = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
base.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1', HELM_SHARE='1',
            HELM_RECORD=str(take), HELM_PICK_DEPTH='1', HELM_TRACE='1')


def publish(frame, generation, sequence, until):
    deadline = time.monotonic() + 30
    while frame and not (root / 'live' / f'{frame}-0.rgba').exists():
        if live.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError(f'missed publication at {frame}')
        time.sleep(.005)
    subprocess.run([sys.executable, __file__, 'publish', feed,
                    *map(str, (generation, sequence, frame, until))], check=True)
    return json.loads(feed.read_text())


def launch(mode, **extra):
    env = dict(base, HELM_SHOW=mode, HELM_FRAMES=str(root/mode), **extra)
    with (root/f'{mode}.csv').open('x') as out:
        return subprocess.Popen([binary,'--cadence'],stdout=out,env=env)


binding.write_bytes((Path(__file__).parent/'recipes/independent/a.json').read_bytes())
first = publish(0, 7, 1, 123)
with launch('live', HELM_BINDING=str(binding), HELM_OBSERVATIONS=str(feed)) as live:
    moved = publish(54, 7, 2, 123)
    replacement = publish(174, 8, 1, 273)
    publish(210, 7, 99, 360)
    final = publish(300, 9, 1, 368)
    assert live.wait(timeout=30) == 0
feed.unlink()
binding.unlink()
frames = json.loads(take.read_text())['frames']
assert len(frames) == 368
for i, packet in [(54, first), (90, moved), (114, moved), (210, replacement),
                  (252, replacement), (270, replacement), (318, final)]:
    d = frames[i]
    assert d['observation'] == packet['stamp'] and not d['fallback'], (i, d)
    assert d['input'] == packet['sample'], (i, d)
for i in [*range(123, 175), *range(273, 301)]:
    d = frames[i]
    assert d['fallback'] and 'observation' not in d and not any(d['input']['faders'] + d['input']['pads']), (i, d)
assert all(d['route'] == {'Revision':0} for d in frames[54:])
with launch('replay', HELM_RECIPES=str(root/'absent')) as replay:
    assert replay.wait(timeout=30) == 0
files = sorted((root/'live').glob('*.rgba'))
assert len(files) == 24
for path in files:
    assert path.read_bytes() == (root/'replay'/path.name).read_bytes(), path
print('24 live/replay images agree. Two expiries, three source generations, one occurrence.')
# Isolate the input's visible effect at the same tick, pose and demand.
# Keep the stamps and validity so this cannot pass just by changing routes.
for d in frames:
    d['input'] = dict(faders=[0.] * 6, pads=[0.] * 15)
neutral = root / 'neutral.json'
neutral.write_text(json.dumps(dict(json.loads(take.read_text()), frames=frames)))
env = dict(base, HELM_SHOW='replay', HELM_RECORD=str(neutral),
           HELM_FRAMES=str(root/'neutral'), HELM_RECIPES=str(root/'absent'))
with (root/'neutral.csv').open('x') as out:
    subprocess.run([binary,'--cadence'],stdout=out,env=env,check=True,timeout=30)
for f in files:
    i = int(f.name.split('-')[0])
    changed = f.read_bytes() != (root/'neutral'/f.name).read_bytes()
    assert changed == (not frames[i]['fallback']), (i, f.name, changed)
print('Matched neutral on every expired sample. Every valid observation changed visible pixels.')
