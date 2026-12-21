"""Run two independent native benchmark processes against the same 48 scripted sources."""
import csv
import os
import signal
from pathlib import Path
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

root = Path(sys.argv[1]).resolve()
binary = Path('build/wheelhouse').resolve(strict=True)


def replay(name, width, height, readable, phase_frames=240):
    run = root / name
    run.mkdir(parents=True)
    (run / 'dashboard').mkdir()
    (run / 'dashboard/id').write_text('benchmark')
    (run / 'presentation').mkdir()
    (run / 'presentation/benchmark.wheelhouse').write_text(f'window:\n{{\n size: {width} {height}\n}}\n')
    (run / 'project').write_text('')
    (run / 'user').write_text(f'overview_view_mode: grid\noverview_readable_tile_width: {readable}\n')
    cmd = [str(binary), f'--user:{run}/user', f'--project:{run}/project', f'--dashboard:{run}/dashboard',
           f'--overview_benchmark:{run}', '--overview_benchmark_count:48', f'--overview_benchmark_phase_frames:{phase_frames}']
    log = run / 'output.log'
    env = dict(os.environ, WHEELHOUSE_PRISM='1', WHEELHOUSE_PRISM_TRACE='1')
    with log.open('w') as out:
        if os.environ.get('WH_MEASURE_FOOTPRINT') == '1':
            # macOS process footprint includes the shell and providers. It
            # cannot isolate the GPU's share of unified memory.
            with subprocess.Popen(['/usr/bin/time', '-l', *cmd], env=env, stdout=out,
                                  stderr=subprocess.STDOUT, start_new_session=True) as process:
                try:
                    result = process.wait(timeout=60)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    raise
                if result:
                    raise subprocess.CalledProcessError(result, cmd)
            peak = re.search(r'(\d+) +peak memory footprint', log.read_text())
            assert peak, log
            print(name, 'peak process footprint MiB', round(int(peak[1]) / (1 << 20), 2))
        else:
            subprocess.run(cmd, env=env, stdout=out, stderr=subprocess.STDOUT, check=True, timeout=60)
    with (run / 'frames.csv').open() as fp:
        frames = list(csv.DictReader(fp))
    observed = [dict((key, int(value)) for key, value in re.findall(r'(\w+)=(\d+)', line))
                for line in log.read_text().splitlines() if line.startswith('Prism frame=')]
    ready = [r for r in observed if r['result'] in (0, 2)]
    views = sorted({(r['live'], r['card'], r['chip'], r['closed']) for r in ready})
    print(name, len(frames), 'ready views (live/card/chip/closed)', views,
          'imports', sum(r['result'] == 2 for r in ready), 'reuse during flight',
          sum(r['result'] == 0 and r['flying'] for r in ready))
    assert len(frames) == 8 * phase_frames and len(list(run.glob('phase-*.ppm'))) == 8
    assert ready and all(sum(v) == 48 for v in views)
    assert all(r['result'] >= 0 for r in observed)
    assert any(r['result'] == 0 and r['flying'] for r in ready)
    return views


with ThreadPoolExecutor(2) as pool:
    wide = pool.submit(replay, 'readable', 1200, 800, 160)
    small = pool.submit(replay, 'fit', 480, 340, 0)
    assert (48, 0, 0, 0) in wide.result()
    assert (1, 0, 0, 47) in small.result()
    assert (1, 0, 47, 0) in small.result()

cards = replay('cards', 1100, 750, 0, 65)
assert (1, 47, 0, 0) in cards
