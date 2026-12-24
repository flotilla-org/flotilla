"""Validate native Helm demand receipts and summarize each view without readback."""
import csv
from pathlib import Path
from statistics import median
import sys


def stats(values):
    ordered = sorted(values)
    if not ordered:
        return "-"
    return f"{len(ordered)}:{median(ordered):.3f}/{ordered[(95*len(ordered)-1)//100]:.3f}/{ordered[-1]:.3f}"


def audit(path):
    draws, spans, moves, waits, requests, expired = {}, {}, {}, {}, {}, {}
    sources, serials, callbacks, picks = {}, {}, {}, {}
    for kind, *r in csv.reader(path.read_text().splitlines()):
        if kind == "source":
            frame, view, serial, target, start, tick, preparation = map(int, r)
            key = frame, view
            assert key not in sources and tick == frame + 114
            assert serials[key] == serial and start <= requests[key]
            sources[key] = target, start, preparation
        elif kind == "pick":
            frame, view, serial, copied, held, scratch = map(int, r)
            if frame < 360:
                key = frame, view
                assert key not in picks and serials[key] == serial
                assert 0 <= copied <= held and copied <= scratch
                picks[key] = copied, held, scratch
        elif kind == "draw":
            frame, view, serial, prep, size, sim, submit = map(int, r[:7])
            if frame >= 360:
                continue
            key = frame, view
            assert key not in draws and serials[key] == serial and serial > 0
            draws[key] = prep, size, sim / 1e6, submit / 1e6, float(r[7]), int(r[8])
        elif kind in ("span", "expired"):
            key = divmod(int(r[0])-1, 2)
            assert key not in spans
            spans[key] = float(r[1])
            if kind == "expired":
                age = int(r[2])
                assert age > 250_000_000
                expired[key] = age / 1e6
        elif kind == "drag":
            moves[int(r[0])] = int(r[2]), float(r[3])
        elif kind == "acquire":
            frame, view, serial, start, end, callback, width, height = map(int, r)
            assert (width, height) == [(1280, 720), (320, 180)][view]
            assert (frame, view) not in serials and 0 < start <= end
            serials[frame, view] = serial
            callbacks[frame, view] = callback
            requests[frame, view] = start
            waits[frame, view] = (end-start)/1e6
    primary = list(range(120)) + list(range(300, 360))
    peer = list(range(60, 180, 6)) + list(range(300, 360, 6))
    assert set(draws) == {(n, 0) for n in primary} | {(n, 1) for n in peer}
    assert set(draws) <= sources.keys()
    if picks:
        assert set(picks) == set(draws)
        retained_bytes = [0, 0]
        peak = 0
        for (_, view), (_, held, scratch) in picks.items():
            retained_bytes[view] = held
            peak = max(peak, sum(retained_bytes) + scratch)
        print("pick peak logical buffer bytes", peak)
        for view in [0, 1]:
            copies = [values[0] for (_, v), values in picks.items() if view == v]
            print("pick view", view, "total bytes", sum(copies), "empty crops", copies.count(0))
    base = sources[0, 0][0]
    count = 0
    assert sorted(moves) == list(range(24, 101, 4))
    retained = [(n, 1) for n in peer if n in primary]
    shared = not draws[60, 1][0]
    for k, (prep, size, sim, _, value, _) in draws.items():
        target, _, ordinal = sources[k]
        count += prep
        assert ordinal == count and target == base + round(k[0]*1e9/60)
        assert prep == int(not shared or k not in retained)
        assert prep or size == 0
        assert (sim == 0) == (k in retained)
        if k in retained:
            assert value == draws[k[0], 0][4]
    print(path.name, "shared" if shared else "separate",
          "preps", sum(r[0] for r in draws.values()), "bytes", sum(r[1] for r in draws.values()),
          "simulation ms", stats(r[2] for r in draws.values() if r[2]), "restore", draws[300, 0][2])
    missing = sorted(draws.keys() - spans.keys())
    print("missing GPU tags (tick, view)", missing)
    assert not missing and all(0 < spans[k] < float("inf") for k in draws)
    for name, keys in [
        ("foreground", [(n, 0) for n in primary if n < 60]),
        ("paired", [(n, 0) for n in primary if 60 <= n < 120]),
        ("extra", retained),
        ("extra during drag", [k for k in retained if k[0] <= 100]),
        ("thumbnail", [(n, 1) for n in peer if n not in primary]),
        ("restored", [(n, 0) for n in primary if n >= 300]),
    ]:
        shown = {draws[k][-1]: k for k in keys if 0 < draws[k][-1] < 2**64-1}
        times = list(shown)
        assert times == sorted(times)
        gaps = [(b-a)/1e6 for a, b in zip(times, times[1:]) if (shown[b][0] >= 300) == (shown[a][0] >= 300)]
        print(name, len(keys), "fresh gpu", stats(spans[k] for k in keys if k in spans and k not in expired),
              "expired gpu", stats(spans[k] for k in keys if k in expired),
              "expired age", stats(expired[k] for k in keys if k in expired),
              "missing", sum(k not in spans for k in keys),
              "host", stats(draws[k][3] for k in keys), "acquire", stats(waits[k] for k in keys),
              "unique", len(shown), "gaps", stats(gaps))
    for view in [0, 1]:
        lag = []
        stamps = {r[-1]: f for (f, v), r in draws.items() if v == view and 0 < r[-1] < 2**64-1}
        restored = [(t, f) for t, f in stamps.items() if f >= 300]
        assert restored, "no positive presentation after restoration"
        when, tick = min(restored)
        target, resume, _ = sources[300, 0]
        request = requests[300, view]
        assert target <= resume <= request <= requests[tick, view] <= when
        preceding = [row[-1] for (f, v), row in draws.items() if v == view and 300 <= f < tick]
        assert all(t in (0, 2**64-1, when) for t in preceding)
        callback = callbacks[300, view]
        print("restored view", view, "first tick", tick,
              "deadline to first callback", round((callback-target)/1e6, 3) if callback else "-",
              "scheduled wait", round((sources[tick, view][0]-target)/1e6, 3),
              "from credited tick", round((when-sources[tick, view][0])/1e6, 3),
              "pending", preceding.count(0), "unstamped", preceding.count(2**64-1),
              "tied", preceding.count(when),
              "deadline to simulation", round((resume-target)/1e6, 3),
              "simulation start to first request", round((request-resume)/1e6, 3),
              "request to shown", round((when-request)/1e6, 3),
              "deadline to shown", round((when-target)/1e6, 3),
              "first GPU ms", round(spans[300, view], 3),
              "expired" if (300, view) in expired else "fresh")
        for frame, (start, val) in moves.items():
            assert draws[frame, 0][4] == val
            visible = [t for t, f in stamps.items() if frame <= f < (frame+4 if frame < 100 else 120)
                       and draws[f, view][4] == val]
            if visible:
                assert min(visible) >= start
                lag.append((min(visible)-start)/1e6)
        print("input", view, len(lag), "of", (20, 8)[view], stats(lag))


def compare(root):
    names = {f"{n}-{v}.rgba" for n in (54, 90, 114, 174, 300, 354)
             for v in (0, 1) if (v == 0 and n != 174) or (v == 1 and n != 54)}
    for mode in ("shared", "separate"):
        assert {p.name for p in (root / mode).glob("*.rgba")} == names
    for name in sorted(names):
        a, b = [(root / mode / name).read_bytes() for mode in ("shared", "separate")]
        assert len(a) == len(b) == (320*180 if "-1." in name else 1280*720)*4
        if a != b:
            changed = [abs(x-y) for x, y in zip(a, b) if x != y]
            print(name, "different channels", len(changed), "max delta", max(changed))
        else:
            print(name, "exact")


if __name__ == "__main__":
    for arg in map(Path, sys.argv[1:]):
        if arg.is_dir():
            compare(arg)
        else:
            audit(arg)
