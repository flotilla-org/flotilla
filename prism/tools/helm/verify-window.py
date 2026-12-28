"""Run visible Prism windows and verify their drawables against the original Helm study."""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import time
import tempfile


def binding(step, path):
    def swap(text):
        temp = path.with_suffix('.new')
        temp.write_text(text)
        temp.replace(path)
        time.sleep(.55)

    recipes = Path(__file__).parent / 'recipes'
    start, original = step('show')
    _, far = step('other show')
    swap((recipes/'a.json').read_text())
    stale, copper = step('down ' + ' '.join(start[7:9]))
    assert stale[4] == 'false' and stale[2] != start[2] and copper != original
    assert step('other show')[1] != far
    fresh, _ = step('down ' + ' '.join(stale[7:9]))
    assert fresh[4] == 'true'
    _, dragged = step('drag 0.5 0.8')
    assert dragged != copper
    swap('{}')
    held, unchanged = step('show')
    assert held[2] == fresh[2] and held[4] == 'true' and unchanged == dragged
    swap((recipes/'b.json').read_text())
    new, blue = step('show')
    assert new[2] != held[2] and new[4] == 'false' and blue != dragged
    swap('null')
    assert step('reset')[1] == original
    assert step('other show')[1] == far


def paired(step, stats):
    first, _ = step("show", "live-1")
    second, _ = step("other show", "live-0")
    assert stats() == 1
    step("other tick 138", "pair-0")
    step("show", "pair-1")
    assert stats() == 2
    step("tick 114", "live-1")
    step("other show", "live-0")
    assert stats() == 3
    row, _ = step("other down " + " ".join(second[7:9]), "live-0")
    assert row[4] == "true"
    row, _ = step("drag 0.1 0.95", "live-1")
    assert row[5] == first[5]
    step("camera", "live-0")
    row, moved = step("other drag " + second[7] + " " + str(float(second[8]) + .2))
    assert row[4] == "true" and 0 < float(row[5]) < .2
    mirrored, same = step("show")
    assert same == moved and mirrored[5] == row[5] and stats() == 4
    step("other up")
    step("camera")
    step("reset", "live-1")
    step("other show", "live-0")
    row, _ = step("down " + " ".join(first[9:11]))
    assert row[6] == "0"
    row, _ = step("other show")
    assert row[6] == "0"
    step("other mount", "removed-0")
    row, _ = step("down " + " ".join(first[7:9]), "removed-1")
    assert row[4] == "false"
    step("other mount", "live-0")
    step("show", "live-1")
    assert stats() == 8
    print("two windows share eight preparations")


def cover_rehearsal(step, enabled):
    def pixel(row, image):
        x, y = int(float(row[7]) * 1280), int(float(row[8]) * 720)
        pos = (y * 1280 + x) * 4
        return image[pos:pos + 4]

    def grip(command, expected):
        row, image = step(command)
        if (row[4] == "true") != expected:
            raise RuntimeError(f"{command}: expected grip={expected}")
        return image

    for environment in ("show", "bench"):
        close, clear = step(environment)
        chase, distant = step("other show")
        press = "down " + " ".join(close[7:9])
        # The old receipt must win during both insertion and removal.
        covered = grip("queue-cover " + press, True)
        if pixel(close, clear) == pixel(close, covered):
            raise RuntimeError("opaque layer did not reach the close contact")
        step("up")
        grip(press, not enabled)
        step("up")
        _, other = step("other show")
        if pixel(chase, distant) != pixel(chase, other):
            raise RuntimeError("cover disturbed chase contact")
        grip("other down " + " ".join(chase[7:9]), True)
        step("other up")
        restored = grip("queue-cover " + press, not enabled)
        if restored != clear:
            raise RuntimeError("removing the layer changed the original image")
        step("up")
        grip(press, True)
        step("up")
    print("Verified both lenses in Swell and the bench, depth enabled", enabled)


def run(binary, reference, output, exercise=None, diagnostics=None):
    with subprocess.Popen([binary, "--rehearse", output], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=diagnostics, text=True) as child:
        try:
            def receive():
                if not select.select([child.stdout], [], [], 15)[0]:
                    raise TimeoutError("no reply")
                return child.stdout.readline().strip()

            ready = receive()
            if ready not in ("ready", "ready display"):
                raise RuntimeError("no window")
            index = 0
            retire = os.getenv("HELM_RETIRE")
            small_survivor = False

            def step(command, match=None):
                nonlocal index
                print(command, file=child.stdin, flush=True)
                row = receive().split()
                if len(row) != 11 or row[0] != "frame":
                    raise RuntimeError(f"bad response to {command}: {row}")
                if ready == "ready display":
                    end = time.monotonic() + 2
                    while True:
                        print("other receipt" if command.startswith("other ") else "receipt", file=child.stdin, flush=True)
                        receipt = receive()
                        if receipt.startswith("shown "):
                            break
                        if receipt != "pending" or time.monotonic() > end:
                            raise RuntimeError(f"missing display receipt for {command}")
                        time.sleep(.005)
                path = output / f"{index}.rgba"
                index += 1
                image = path.read_bytes()
                small = small_survivor or (retire and command.startswith("other "))
                if len(image) != (320 * 180 if small else 1280 * 720) * 4:
                    raise RuntimeError("incomplete capture")
                if match and image != (reference / f"{match}.rgba").read_bytes():
                    raise RuntimeError(f"{path.name} differs from {match}")
                print(path.name, command, row[1:7], match or "", flush=True)
                return row, image

            def anchor(prefix):
                print(prefix + "anchor", file=child.stdin, flush=True)
                return receive().split()

            if exercise:
                exercise(step, anchor)
            elif os.getenv("HELM_TEST_SPATIAL"):
                def swap(key=None, *, covered=False):
                    if os.getenv("HELM_EDIT_REPLAY"):
                        return
                    text = "null"
                    if key:
                        text = (Path(__file__).parent/'recipes/independent'/f'{key}.json').read_text()
                        if covered:
                            recipe = json.loads(text)
                            recipe['follow'] = 'strip-2'
                            recipe['spatial']['lift_mm'] = [12, 20]
                            text = json.dumps(recipe)
                    path = Path(os.environ["HELM_BINDING"])
                    tmp = path.with_suffix(".new")
                    tmp.write_text(text)
                    tmp.replace(path)
                    time.sleep(.75)
                step("show")
                for key, name in [('a','ember'),('b','tide')]:
                    swap(key)
                    step('show')
                    for prefix in ('','other '):
                        _,before = step(prefix+"show")
                        hit=anchor(prefix)
                        assert hit[:2]==["anchor",name],hit
                        _,after=step(prefix+'down '+' '.join(hit[2:]))
                        assert after!=before,(key,prefix,'no response')
                        lifted=anchor(prefix)
                        assert lifted[:2]==hit[:2] and lifted[2:]!=hit[2:],(key,prefix,'anchor never moved')
                        _,restored=step(prefix+'down '+' '.join(lifted[2:]))
                        assert restored!=after,(key,prefix,'second tap ignored')
                        # A released source pad reads 0.04. A manual off writes zero.
                        _,again=step(prefix+'down '+' '.join(anchor(prefix)[2:]))
                        assert again==after,(key,prefix,'third tap did not restore on')
                        assert step(prefix+'reset')[1]==before
                swap("a", covered=True)
                _,clear=step("show")
                _,blocked=step("cover")
                assert blocked!=clear
                _,ignored=step('down '+' '.join(anchor('')[2:]))
                assert ignored==blocked, 'picked an occluded shape'
                assert step('cover')[1]==clear
                assert step('down '+' '.join(anchor('')[2:]))[1]!=clear
                step('reset')
                swap()
                step("show")
                assert anchor("")==["none"]
            elif os.getenv('HELM_TEST_BINDING'):
                binding(step, Path(os.environ['HELM_BINDING']))
            elif retire:
                assert retire in ("primary", "observer") and os.getenv("HELM_PAIR") == "1"
                _, primary = step("optics")
                _, observer = step("other show")
                print("targets", file=child.stdin, flush=True)
                assert receive() == "targets 1280 320"
                small_survivor = retire == "primary"
                print("close" if small_survivor else "other close", file=child.stdin, flush=True)
                assert receive() == "closed 1"
                # Inspect before a redraw can evict or recreate the second target.
                print("targets", file=child.stdin, flush=True)
                assert receive() == ("targets 320 0" if small_survivor else "targets 1280 0")
                _, after = step("show")
                assert after == (observer if small_survivor else primary)
            elif os.getenv("HELM_TEST_COVER") == "1":
                if ready != "ready display" or os.getenv("HELM_PAIR") != "1":
                    raise RuntimeError("cover checks require two displayed windows")
                cover_rehearsal(step, os.getenv("HELM_PICK_DEPTH") == "1")
            elif os.getenv("HELM_PAIR") == "1":
                def stats():
                    print("stats", file=child.stdin, flush=True)
                    return int(receive().split()[2])

                paired(step, stats)
                original, _ = step("show")
                row, _ = step("down " + " ".join(original[7:9]))
                assert row[4] == "true"
                print("close", file=child.stdin, flush=True)
                assert receive() == "closed 1"
                row, _ = step("drag 0.8 0.9", "live-0")
                assert row[4] == "false" and stats() == 8
                row, held = step("tick 138")
                assert row[5] == original[5] and stats() == 9
                _, released = step("reset", "pair-0")
                assert held != released and stats() == 10
            else:
                start, original = step("show", "live-1")
                step("conflicts", "live-1")
                step("camera", "live-0")
                step("camera", "live-1")
                fader = "down " + " ".join(start[7:9])
                pad = "down " + " ".join(start[9:11])
                row, _ = step(fader, "live-1")
                assert row[4] == "true"
                row, _ = step("tick 138")
                assert row[4] == "true" and row[5] == start[5]
                row, dragged = step(f"drag {row[7]} {float(start[8]) + 0.22}")
                assert 0 < float(row[5]) < 0.15 and dragged != (reference / "pair-1.rgba").read_bytes()
                row, _ = step("tick 114")
                assert row[4] == "false"
                step("reset", "live-1")
                _, hdr = step("optics")
                assert hdr != original
                row, pressed = step(pad)
                assert row[6] == "0" and pressed != hdr
                step("reset")
                row, _ = step(fader)
                assert row[4] == "true"
                row, dark = step(f"drag {start[7]} {float(start[8]) + 0.22}")
                assert dark != hdr
                # Changes away from the rail and panel must reach the rest of the world.
                assert dark[:1280*4*40] != hdr[:1280*4*40]
                row, _ = step("mount", "stock-1")
                assert row[3:5] == ["false", "false"]
                step("drag 0.1 0.1", "stock-1")
                row, replayed = step("mount")
                assert replayed == hdr and row[2] != start[2]
                step("drag 0.5 0.99")
                step("optics", "live-1")
                step("tick 138", "pair-1")
                step("tick 114", "seek-1")
                step("mount", "removed-1")
                step("camera", "removed-0")
                if ready == "ready display":
                    step("camera", "removed-1")
                    step("mount", "live-1")
                    row, _ = step("queue " + fader)
                    assert row[1] == "138" and row[4] == "true" and row[5] == start[5]
            print("quit", file=child.stdin, flush=True)
            if child.wait(timeout=10):
                raise RuntimeError("window did not close cleanly")
        finally:
            if child.poll() is None:
                child.terminate()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if os.getenv('HELM_TEST_SPATIAL'):
        os.environ['HELM_PICK_DEPTH']='1'
    if os.getenv('HELM_EDIT_REPLAY'):
        os.environ.update(HELM_PAIR='1')
        run(args.binary.resolve(), args.reference, args.output)
    elif os.getenv('HELM_TEST_BINDING') or os.getenv('HELM_TEST_SPATIAL'):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'binding.json'
            path.write_text('null')
            os.environ.update(HELM_BINDING=str(path), HELM_PAIR='1')
            run(args.binary.resolve(), args.reference, args.output)
    else:
        run(args.binary.resolve(), args.reference, args.output)
