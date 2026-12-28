"""Replay the same observations through both delivery paths on Metal."""
from contextlib import ExitStack, nullcontext
from process_trial import publisher
import hashlib
import os
from pathlib import Path
import subprocess
import sys
from report import report
from continuity import summarize

sweep = sys.argv[4:] == ["--handover"]
chain = sys.argv[4:] == ["--chain"]
process = sweep or chain or sys.argv[4:] == ["--process"]
assert len(sys.argv) == 4 or process
binary, take, destination = map(Path, sys.argv[1:4])
destination.mkdir()
for key in ("HELM_OBSERVATIONS", "HELM_STALL_TICK", "HELM_STOP_BEFORE", "HELM_STALL_MS", "HELM_MAX_AGE_MS", "HELM_PREPARE_NEXT"):
    os.environ.pop(key, None)

for key in list(os.environ):
    if key.startswith("NEXT") and "_HELM_" in key:
        del os.environ[key]


def run(mode, args, name, replacement=False, stops=(), prepare=None, **extra):
    remote = process and mode == "independent"
    service = publisher(binary, destination / ("producer-" + name), extra) if remote else nullcontext({})
    if remote:
        mode = "process"
    diagnostics = destination / ("diagnostics-" + name)
    with (service as endpoint, ExitStack() as publishers,
          (destination / name).open("x") as log, diagnostics.open("x") as errors):
        if prepare:
            endpoint["HELM_PREPARE_NEXT"] = prepare
        if replacement:
            pids = [endpoint["HELM_EXPECT_PID"]]
            for i, stop in enumerate((*stops, None), 1):
                prefix = "NEXT_" if i == 1 else f"NEXT{i}_"
                successor = publishers.enter_context(publisher(
                    binary, destination / (prefix + name),
                    {} if stop is None else {"HELM_STOP_BEFORE": str(stop)}))
                pids.append(successor["HELM_EXPECT_PID"])
                endpoint.update({prefix + k: v for k, v in successor.items()})
        subprocess.run([binary.resolve(), *args], env=dict(os.environ, HELM_DELIVERY=mode,
                       HELM_TAKE=str(take.resolve()), **extra, **endpoint), stdout=log, stderr=errors,
                       check=True, timeout=45)
    # Worker diagnostics can interleave even within a line of Metal data
    # if both descriptors share a file. Join after the child has exited.
    trace = diagnostics.read_text()
    with (destination / name).open("a") as log:
        log.write(trace)
    text = (destination / name).read_text()
    if remote:
        assert f"publisher={endpoint['HELM_EXPECT_PID']} receiver=" in trace
    if replacement:
        assert len(set(pids)) == len(pids)
        transitions = [line for line in trace.splitlines() if line.startswith("replaced=")]
        assert len(transitions) == len(pids) - 1, trace
        for line, old, new, frame in zip(transitions, pids[:-1], pids[1:],
                                         (extra["HELM_STOP_BEFORE"], *stops), strict=True):
            assert line.startswith(f"replaced={old} successor={new} frame={frame} "), line
    return text


if chain:
    assert os.environ.get("PRISM_PRESENT_TRACE") == "1"
    stops = (24, 75, 144, 180)
    options = dict(replacement=True, HELM_STOP_BEFORE=str(stops[0]), stops=stops[1:])
    for mode, kwargs in (("pose", {}), ("independent", options)):
        folder = destination / mode
        run(mode, [folder, "size=1280x720", "at=0,0.4,1.25,2.4,2.99,3.01,4.9,5.2"],
            mode + ".log", **kwargs)
        images = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in folder.glob("*.png")}
        if mode == "pose":
            assert len(set(images.values())) == 8
            reference = images
        else:
            assert images == reference
    print("Four publisher changes, all eight local and remote exposures matched.")
    for i in range(3):
        name = f"chain-{i}.log"
        run("independent", ["window"], name, HELM_MAX_AGE_MS="200", **options)
        summarize(destination / name, stops)
    sys.exit(0)


if sweep:
    assert os.environ.get("PRISM_PRESENT_TRACE") == "1"
    root = destination
    for index, mode in enumerate(["cold", "attach", "draw", "attach", "draw", "cold", "draw", "cold", "attach"]):
        destination = root / f"{index}-{mode}"
        destination.mkdir()
        name = "replacement-window.log"
        log = run("independent", ["window"], name, replacement=True,
                  prepare=None if mode == "cold" else mode, HELM_STOP_BEFORE="24")
        assert ("standby_us=" in log) == (mode != "cold")
        print(destination.name, next(s for s in log.splitlines() if s.startswith("replaced=")), flush=True)
        summarize(destination / name)
    sys.exit(0)

images = []
for mode in ["pose", "frame", "independent"] + (["replacement"] if process else []):
    folder = destination / mode
    opts = dict(replacement=True, HELM_STOP_BEFORE="180") if mode == "replacement" else {}
    run("independent" if opts else mode, [folder, "size=1280x720", "at=0,0.2,1.25,2.4,2.99,3.01,4.9,5.2"], mode + ".log", **opts)
    images.append({p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in folder.glob("*.png")})
assert all(im == images[0] for im in images) and len(set(images[0].values())) == 8, images
for i, mode in enumerate(["pose", "frame", "frame", "pose"]):
    stem = str(i) + mode
    log = run(mode, ["window"], stem + ".log")
    assert "completed=true focused=false" in log
    rows = [row for row in log.splitlines() if row.split(",")[0].isdigit()]
    assert f"submitted {len(rows)} frames" in log
    (destination / (stem + ".csv")).write_text("\n".join(rows) + "\n")
report(destination)

# Test separate devices independently of the matched-request timing pair.
# The viewer may draw the previous picture without consuming a fresh one.
trials = [
    ("worker", {}),
    ("loss", {"HELM_STOP_BEFORE": "24"}),
    ("stall", {"HELM_MAX_AGE_MS": "200", "HELM_STALL_MS": "650"}),
]
if process:
    trials.append(("replacement-window", dict(replacement=True, HELM_STOP_BEFORE="24")))
for name, options in trials:
    log = run("independent", ["window"], name + ".log", **options)
    rows = [dict(pair.split("=") for pair in s.split()[1:])
            for s in log.splitlines() if s.startswith("delivery ")]
    assert f"submitted {len(rows)} frames completed=true focused=false" in log
    previous = 0
    for row in rows:
        received = int(row["received"])
        assert received - previous in (0, 1)
        assert int(row["requested"]) - received in (0, 1)
        active = row["active"] == "true"
        if name != "stall":
            assert active == (received > 0 and row["closed"] == "false")
        elif row["expired"] == "true":
            assert not active
        previous = received
    if name == "stall":
        assert all(row["closed"] == "false" for row in rows)
        waiting = [r["active"] for r in rows if r["received"] == "24"]
        assert waiting[0] == "true" and waiting[-1] == "false"
        assert any(r["received"] == "25" and r["expired"] == "true" for r in rows)
        assert any(int(r["received"]) > 25 and r["active"] == "true" for r in rows)
    elif name == "loss":
        assert previous == 24 and rows[-1]["closed"] == "true"
        assert any(row["active"] == "true" for row in rows)
    else:
        assert previous > 24 and rows[-1]["closed"] == "false"
    print(name, previous, "replies received in", len(rows), "viewer draws")
    if os.environ.get("PRISM_PRESENT_TRACE") == "1":
        summarize(destination / (name + ".log"))
