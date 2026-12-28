"""Replace spatial authors during the show, then replay with no publisher."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

binary, root = map(lambda p: Path(p).resolve(), sys.argv[1:])
root.mkdir()
env = {k:v for k,v in os.environ.items() if not k.startswith('HELM_')}
env.update(HELM_DEMAND='shared', HELM_PAIR='1', HELM_PUBLISH='1', HELM_SHARE='1',
           HELM_RECORD=str(root/'take.json'), HELM_PICK_DEPTH='1', HELM_TRACE='1')
recipes = Path(__file__).resolve().parent / 'recipes/independent'
a,b = [(recipes / f'{letter}.json').read_text() for letter in 'ab']
source = root / 'binding.json'
source.write_text(a)
# Trigger from receipts, never expose the planned sequence to the host.
schedule = [(54,b), (90,a), (132,'{}'), (174,b), (210,'null'), (252,a),
            (270,b), (300,a), (318,'null')]
for mode in ['live','replay']:
    extra = dict(HELM_SHOW=mode, HELM_FRAMES=str(root/mode))
    if mode == 'live':
        extra.update(HELM_BINDING=str(source))
    else:
        source.unlink()
        extra.update(HELM_RECIPES=str(root/'absent'))
    with (root/f'{mode}.csv').open('x') as trace, subprocess.Popen(
            [binary,'--cadence'],stdout=trace,env=dict(env,**extra)) as app:
        if mode == 'live':
            for frame, data in schedule:
                deadline = time.monotonic() + 20
                while not (root/'live'/f'{frame}-0.rgba').exists():
                    if app.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(f'missed foreground receipt at {frame}')
                    time.sleep(.005)
                pending = source.with_suffix('.new')
                pending.write_text(data)
                pending.replace(source)
        assert app.wait(timeout=30) == 0
take = json.loads((root/'take.json').read_text())
assert len(take['frames']) == 368
assert [json.loads(t) for t in take['revisions']] == [json.loads(t) for t in [a,b,a,b,a,b,a]]
assert len(take['outcomes']) == 1, take['outcomes']
for frame, index in [(54,0),(90,1),(132,2),(174,2),(210,3),(252,None),(270,4),(300,5),(318,6),(367,None)]:
    want = 'Original' if index is None else {'Revision':index}
    assert take['frames'][frame]['route'] == want, frame
files = sorted((root / 'live').glob('*.rgba'))
assert len(files) == 24
for path in files:
    assert path.read_bytes() == (root/'replay'/path.name).read_bytes(),path
print('Seven revisions, one rejection, two withdrawals. All 24 views matched.')
