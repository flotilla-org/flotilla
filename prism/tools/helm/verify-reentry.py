"""Choose actions from live projections, restart a recipe author, replay without one."""
from pathlib import Path
import hashlib
import json
import os
import random
import runpy
import subprocess
import sys
import time

here = Path(__file__).resolve().parent
run = runpy.run_path(str(here / "verify-window.py"))["run"]
binary, root = (Path(p).resolve() for p in sys.argv[1:])
root.mkdir()
source = root / "current.json"
record = root / "edits.json"
seed = int(sys.argv[3]) if len(sys.argv) > 3 else int.from_bytes(os.urandom(8))
rng = random.Random(seed)
print("seed", seed, flush=True)
actions = []


def publish(text):
    # Each publisher exits before another command reaches the window.
    subprocess.run([sys.executable, "-c",
        "from pathlib import Path;import sys;"
        "p=Path(sys.argv[1]);t=p.with_suffix('.new');"
        "t.write_text(sys.stdin.read());t.replace(p)", source],
        input=text, text=True, check=True)


def digest(result):
    row, pixels = result
    return row, hashlib.sha256(pixels).hexdigest()


def live(step, anchor):
    def issue(cmd):
        row, sha = digest(step(cmd))
        actions.append((cmd, row, sha))
        return sha

    def locate(side):
        row = anchor(side)
        actions.append((side + "anchor", row, None))
        return row

    issue("show")
    # Neither process knows when validation completes. Wait for the
    # requested anchor in the actual presented projection.
    keys = ["a", "b"]
    rng.shuffle(keys)
    for revision, key in enumerate(keys, 1):
        recipe = json.loads((here / "recipes/independent" / (key+".json")).read_text())
        name = recipe["spatial"]["anchor"]
        publish(json.dumps(recipe))
        deadline = time.monotonic() + 15
        while True:
            issue("show")
            if locate("")[:2] == ["anchor", name]:
                break
            if time.monotonic() >= deadline:
                raise TimeoutError(name)
            time.sleep(.07)
        sides = ["", "other "]
        rng.shuffle(sides)
        for side in sides:
            issue(side + "tick " + str(rng.randrange(114, 139)))
            hit = locate(side)
            assert hit[:2] == ["anchor", name], hit
            issue(side + "down " + " ".join(hit[2:]))
            moved = locate(side)
            assert moved[:2] == hit[:2] and moved[2:] != hit[2:], (hit, moved)
            issue(side + "up")
        held = [issue(side+"show") for side in sides]
        source.unlink()
        publish("{}")
        deadline = time.monotonic() + 15
        while (root / "audit.log").read_text().count("missing field `occurrence`") < revision:
            issue("show")
            if time.monotonic() >= deadline:
                raise TimeoutError("no rejection from live reader")
            time.sleep(.07)
        for side, expected in zip(sides, held):
            assert issue(side+"show") == expected, "lost incumbent on invalid restart"
            assert locate(side)[:2] == ["anchor", name]
    publish("null")
    deadline = time.monotonic() + 15
    while True:
        issue("show")
        if locate("") == ["none"]:
            break
        if time.monotonic() >= deadline:
            raise TimeoutError("withdrawal")
        time.sleep(.07)
    issue("other show")
    assert locate("other ") == ["none"]


def replay(step, anchor):
    # Only reissue driver actions retained in this process. The take
    # cannot inject shell, UI or window commands.
    for cmd, expected, sha in actions:
        if sha is None:
            assert anchor(cmd.removesuffix("anchor")) == expected
        else:
            row, actual = digest(step(cmd))
            assert row == expected and actual == sha, (cmd, expected, row, sha, actual)


for k in list(os.environ):
    if k.startswith("HELM_"):
        del os.environ[k]
os.environ.update(HELM_PAIR="1", HELM_PICK_DEPTH="1", HELM_EDIT_RECORD=str(record),
                  HELM_BINDING=str(source))
source.write_text("null")
with (root / "audit.log").open("x") as audit:
    run(binary, None, root/"live", live, audit)
source.unlink()
del os.environ["HELM_BINDING"], os.environ["HELM_EDIT_RECORD"]
os.environ["HELM_EDIT_REPLAY"] = str(record)
run(binary, None, root/"replay", replay)
print("matched", len(actions), "commands,", sum(a[2] is not None for a in actions), "images")
