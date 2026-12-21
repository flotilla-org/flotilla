#!/usr/bin/env python3
"""Check real Cleat output consumption and eventual idle in an isolated overview."""
import argparse
import csv
import hashlib
import io
import json
from pathlib import Path
import shlex
import subprocess
import sys
import time


def read_frames(path):
    if not path.exists():
        return []
    data = path.read_text()
    # The application can be in the middle of appending its next record.
    data = data[:data.rfind('\n') + 1]
    return [{key: float(value) for key, value in row.items()}
            for row in csv.DictReader(io.StringIO(data))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('build/wheelhouse'))
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--count', type=int, choices=[1, 16, 48], default=48)
    parser.add_argument('--timeout', type=float, default=40)
    parser.add_argument('--max-frame-ms', type=float, default=50)
    parser.add_argument('--no-render-budget', action='store_true')
    parser.add_argument('--screenshots', action='store_true', help='capture phase readbacks; adds GPU synchronization')
    parser.add_argument('--images', action='store_true')
    parser.add_argument('--image-phases', action='store_true', help='hold each image state for two seconds during screenshot validation')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--reveal-grid', action='store_true', help='switch from Rows to Grid on the first final update')
    mode.add_argument('--fit-grid', action='store_true', help='show every producer in the grid, including small tiles')
    resize = parser.add_mutually_exclusive_group()
    resize.add_argument('--resize-cycle', action='store_true', help='visit both intermediate widths before returning to the initial wide grid')
    resize.add_argument('--restore-wide', action='store_true', help='end transitions at 1540x980 so chip tiles can regain live detail')
    parser.add_argument('--transitions', action='store_true')
    args = parser.parse_args()
    if args.image_phases and not (args.images and args.transitions and args.screenshots):
        parser.error('--image-phases requires --images --transitions --screenshots')
    if (args.restore_wide or args.resize_cycle) and not args.transitions:
        parser.error('resizing requires --transitions')
    if sys.platform != 'darwin':
        parser.error('the native overview test driver currently supports macOS only')
    if args.timeout <= (20 if args.transitions else 12) or args.max_frame_ms <= 0:
        parser.error('allow over 12 seconds (20 with transitions) and a positive frame budget')
    binary = args.binary.resolve(strict=True)
    source = Path(__file__).with_name('overview-source.py').resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    # Windows are a Dashboard's Presentation State, kept beside an explicit --user file.
    (output / 'dashboard').mkdir()
    (output / 'dashboard/id').write_text('benchmark')
    (output / 'presentation').mkdir()
    initial = '1540 980' if args.resize_cycle else '1200 800'
    (output / 'presentation/benchmark.wheelhouse').write_text('window:\n{\n size: %s\n}\n' % initial)
    if args.reveal_grid:
        (output / 'user').write_text('overview_view_mode: rows\noverview_readable_tile_width: 0\n')
    if args.fit_grid:
        (output / 'user').write_text('overview_view_mode: grid\noverview_readable_tile_width: 0\n')
    duration = 16 if args.resize_cycle else 14 if args.transitions else 8
    command = shlex.join([sys.executable, str(source), '--duration', str(duration),
                          '--quiet-seconds', str(args.timeout)])
    if args.images:
        command += ' --images'
    if args.image_phases:
        command += ' --image-phases'
    launch = [str(binary), f'--user:{output}/user', f'--project:{output}/project', f'--dashboard:{output}/dashboard',
              f'--overview_benchmark:{output}', f'--overview_benchmark_count:{args.count}',
              f'--overview_benchmark_command:{command}']
    if not args.screenshots:
        launch.append('--overview_benchmark_no_screenshots')
    if args.transitions:
        launch.append('--overview_benchmark_live_transitions')
    if args.resize_cycle:
        launch.append('--overview_benchmark_resize_cycle')
    if args.restore_wide:
        launch.append('--overview_benchmark_restore_wide')
    if args.reveal_grid:
        launch.append('--overview_benchmark_reveal_grid')
    if args.no_render_budget:
        launch.append('--no_preview_render_budget')
    samples = []
    frames = []
    idle_since = None
    previous_count = 0
    failures = []
    with (output / 'output.log').open('w') as log:
        process = subprocess.Popen(launch, stdout=log, stderr=subprocess.STDOUT)
        start = time.monotonic()
        try:
            while time.monotonic() - start < args.timeout:
                time.sleep(.25)
                if process.poll() is not None:
                    raise RuntimeError(f'Wheelhouse exited unexpectedly: {process.returncode}')
                frames = read_frames(output / 'frames.csv')
                now = time.monotonic()
                complete = (frames and frames[-1]['live_final_count'] == args.count
                            and frames[-1]['deferred'] == 0 and frames[-1]['surface_deferred'] == 0
                            and frames[-1]['snapshot_deferred'] == 0)
                if complete and len(frames) == previous_count:
                    idle_since = idle_since or now
                else:
                    idle_since = None
                previous_count = len(frames)
                samples.append({'seconds': round(now - start, 3), 'frames': len(frames),
                                'complete': bool(complete)})
                if idle_since is not None and now - idle_since >= 2:
                    break
            else:
                failures.append('all final updates did not reach a quiescent frame loop before timeout')
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    if args.reveal_grid and 'Revealing grid after ' not in (output / 'output.log').read_text(errors='replace'):
        failures.append('missing grid reveal')
    if not frames:
        raise RuntimeError('no frame metrics recorded')
    if args.resize_cycle:
        for phase, size in [(0, (1540, 980)), (4, (900, 600)), (5, (1200, 800)), (6, (1540, 980))]:
            seen = [(r['width'], r['height']) for r in frames if r['phase'] == phase]
            if not seen or seen[-1] != size:
                failures.append(f'expected {size} at end of phase {phase}, got {seen[-1:]}')
    if args.restore_wide and (frames[-1]['width'], frames[-1]['height']) != (1540, 980):
        failures.append('wide viewport not restored')
    if sum(row['provider_starts'] for row in frames) != args.count:
        failures.append('not all terminal providers started exactly once')
    if not args.no_render_budget and max(row['background_starts'] for row in frames) > 1:
        failures.append('background provider starts exceeded their per-frame limit')
    if not args.no_render_budget and max(row['background_updates'] for row in frames) > 4:
        failures.append('background snapshot fetches exceeded their per-frame limit')
    if args.images:
        if frames[-1]['live_image_seen'] != args.count:
            failures.append('not all terminals consumed an image placement')
        if frames[-1]['live_image_terminals'] != 0:
            failures.append('final image deletion did not clear placements')
        # The current ABI exposes placement-derived resources, so the image
        # cache retains unplaced assets below its quota. One reused ID per
        # terminal must remain bounded even across replacement/deletion cycles.
        if max(row['live_image_resources'] for row in frames) > args.count:
            failures.append('same-ID replacements accumulated image resources')
    if args.screenshots:
        final = 7 if args.resize_cycle else 6
        expected_phases = range(final + 1) if args.transitions else (0, final)
        captures = {}
        for phase in expected_phases:
            path = output / f'phase-{phase}.ppm'
            if not path.exists():
                failures.append(f'missing rendered checkpoint {phase}')
                continue
            magic, dimensions, maximum, pixels = path.read_bytes().split(b'\n', 3)
            width, height = map(int, dimensions.split())
            if magic != b'P6' or maximum != b'255' or len(pixels) != width * height * 3:
                raise RuntimeError(f'invalid checkpoint: {path}')
            colours = ((240, 40, 80), (30, 220, 180))
            counts = dict.fromkeys(colours, 0)
            for pixel in zip(pixels[::3], pixels[1::3], pixels[2::3]):
                if pixel in counts:
                    counts[pixel] += 1
            captures[phase] = counts
        if args.images:
            for colour in ((240, 40, 80), (30, 220, 180)):
                if not any(counts[colour] > 0 for phase, counts in captures.items() if phase != final):
                    failures.append(f'image colour {colour} absent from rendered checkpoints')
            if final in captures and any(captures[final].values()):
                failures.append('deleted image pixels remain in the settled overview')
    if not args.no_render_budget and max(row['background_surface_redraws'] for row in frames) > 4:
        failures.append('actual background surface redraws exceeded their per-frame limit')
    # First paint includes native-window/font initialization. Report it separately;
    # every subsequent frame, including the remaining provider starts, is gated.
    worst = max((row['frame_us']-row['event_wait_us']) / 1000 for row in frames[1:])
    if worst > args.max_frame_ms:
        failures.append(f'post-first-paint frame {worst:.2f} ms exceeds {args.max_frame_ms:.2f} ms')
    phases = {}
    if args.transitions:
        names = ['initialize', 'select', 'expand', 'return', 'resize_small', 'resize_large']
        if args.resize_cycle:
            names.append('restore_wide')
        for phase, name in enumerate(names):
            durations = [(row['frame_us']-row['event_wait_us'])/1000 for row in frames[1:] if row['phase'] == phase]
            if not durations:
                failures.append(f'missing transition phase {name}')
            else:
                phases[name] = {'max_ms': max(durations), 'frames': len(durations)}
    report = {'binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'source_sha256': hashlib.sha256(source.read_bytes()).hexdigest(),
              'phases': phases, 'count': args.count, 'frames': len(frames),
              'first_paint_ms': frames[0]['frame_us'] / 1000,
              'active_frame_max_ms': worst, 'event_wait_total_ms': sum(r['event_wait_us'] for r in frames)/1000, 'final_terminals': frames[-1]['live_final_count'],
              'image_phases': args.image_phases, 'images': args.images, 'screenshots': args.screenshots, 'peak_image_terminals': max(r['live_image_terminals'] for r in frames),
              'render_budget': not args.no_render_budget, 'failures': failures, 'samples': samples}
    (output / 'summary.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({k: v for k, v in report.items() if k != 'samples'}, indent=2))
    return bool(failures)


if __name__ == '__main__':
    raise SystemExit(main())
