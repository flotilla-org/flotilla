"""Procedural Foley for Small Hours. No samples or soundtrack."""

import sys
from pathlib import Path

import numpy as np
from scipy import interpolate, io, signal

# Use the clock and mouths sampled from the production animation.
duration, *rows = Path(sys.argv[1]).read_text().splitlines()
dur = float(duration)
events = []
path = []
for row in rows:
    kind, *numbers = row.split()
    if kind == "voice":
        level, *event = numbers
        events.append((int(level), list(map(float, event))))
    elif kind == "zoom":
        path.append(tuple(map(float, numbers)))
    else:
        raise ValueError(row)
a, b = np.array(path).T
if sorted(i for i, _ in events) != list(range(9)) or b[-1] != 8:
    raise ValueError("Expected the eight-level Small Hours loop")
zoom = interpolate.PchipInterpolator(np.append(a, dur), np.append(b, b[-1]))
fs = 48000
rng = np.random.default_rng(6708)
N = round(dur * fs)
T = np.arange(N) / fs
mix = np.zeros((2, N))


def unit(x):
    return x / (np.sqrt(np.mean(x * x)) + 1e-10)


def band(n, lo, hi, x=None):
    if x is None:
        x = rng.normal(size=n)
    return unit(
        signal.sosfilt(signal.butter(2, [lo, hi], fs=fs, btype="band", output="sos"), x)
    )


def ramp(t, x, y):
    q = np.clip((t - x) / (y - x), 0, 1)
    return q * q * (3 - 2 * q)


def time(d):
    return np.arange(round(d * fs)) / fs


def add(start, x, p=0.0):
    p = np.asarray(p)
    i = round(start * fs) % N
    z = np.vstack([np.sqrt((1 - p) * 0.5) * x, np.sqrt((1 + p) * 0.5) * x])
    n = min(len(x), N - i)
    mix[:, i : i + n] += z[:, :n]
    mix[:, : len(x) - n] += z[:, n:]


def ear(level, t):
    dz = zoom(t % dur) - level
    # Sound from the miniature mouth narrows rapidly behind us.
    return np.exp(-np.where(dz > 0, 3.18, 1.88) * dz**2)


def whoosh(start, d, amp, p, lo, hi, rasp=0.0):
    t = time(d)
    n = len(t)
    cloth = band(n, lo, hi)
    tufts = band(n, 45, 145)
    env = np.sin(np.pi * t / d) ** 1.7
    add(start, amp * env * cloth * (1 + rasp * tufts), p)


def transient(start, amp, p, pitch=430, pop=1.0, d=0.11):
    t = time(d)
    phase = np.cumsum(pitch * (0.64 + 0.65 * np.exp(-t / 0.013))) / fs
    env = ramp(t, 0, 0.002) * np.exp(-7 * t / d) * ramp(t, d, d * 0.85)
    add(
        start,
        amp
        * env
        * (
            np.sin(2 * np.pi * phase)
            + 0.3 * np.sin(2 * np.pi * phase * 1.93)
            + pop * band(len(t), 480, 3000) * np.exp(-100 * t)
        ),
        p,
    )


def sigh(start, d, pitch, amp, p, op, kind=0):
    t = time(d)
    n = len(t)
    u = t / d
    rise = [0.24, 0.35, 0.21, 0.43][kind]
    peak = [0.35, 0.32, 0.24, 0.23][kind]
    movement = (
        0.85
        + peak * ramp(u, 0, rise)
        - 0.46 * ramp(u, rise, 0.81)
        + 0.05 * ramp(u, 0.78, 1)
        + 0.023 * np.sin(26 * t)
    )
    movement += 0.059 * np.sin(t * [10, 17, 13, 15][kind])
    freq = pitch * movement * (1 + 0.013 * band(n, 4, 24) + 0.004 * band(n, 35, 140))
    cycle = np.cumsum(freq) / fs
    # Differentiate a softened glottal pulse, then excite the throat with
    # turbulent air and this slightly irregular voiced source together.
    w = cycle % 1.0
    pulse = unit(ramp(w, 0, 0.44) - ramp(w, 0.44, 0.57))
    air = band(n, 110, 4300)
    throat = 0.96 * pulse * (1 + 0.10 * band(n, 9, 38)) + 0.34 * air
    widen = ramp(u, 0.01, 0.38) * ramp(u, 1, 0.55)
    shut = band(n, 250, 490, throat) + 0.28 * band(n, 780, 1020, throat)
    opened = (
        band(n, 450, 730, throat)
        + 0.42 * band(n, 905, 1320, throat)
        + 0.1 * band(n, 1830, 2600, air)
    )
    # Vowel and vocal break change with each face.
    openness = widen * [0.93, 0.76, 0.56, 1.0][kind]
    voice = 0.55 * pulse + 0.66 * (1 - openness) * shut + 0.85 * openness * opened
    dip = [0.39, 0.54, 0.31, 0.43][kind]
    env = (
        ramp(u, 0, 0.23)
        * ramp(u, 1, 0.52)
        * (1 - 0.68 * ramp(u, dip - 0.1, dip) * ramp(u, dip + 0.18, dip + 0.06))
    )
    add(
        start,
        amp
        * env
        * (0.85 + 0.11 * np.sin(26 * t) + 0.07 * band(n, 2, 13))
        * ((voice + 0.102 * air) * op),
        p,
    )


# Wind in the striped canopy, night insects, sleeping head catches itself.
for side in [-1, 1]:
    m = int(fs * 0.18)
    x = band(N + m, 72, 360) + 0.23 * band(N + m, 500, 1450)
    x[:m] = x[:m] * ramp(time(0.18), 0, 0.18) + x[N:] * ramp(time(0.18), 0.18, 0)
    rise = (
        0.45
        + 0.18 * np.sin(2 * np.pi * (5 * T / dur + 0.15 * side))
        + 0.32 * np.minimum(1, zoom(T, 1))
    )
    x = x[:N] * rise * 0.0065
    add(0, x, side * 0.85)
    for k in [0.31, 1.82, 7.85, 9.1, 24.44, 26.84]:
        for j in range(3):
            whoosh(
                k + 0.023 * side + 0.088 * j,
                0.064,
                0.0021,
                side * 0.89,
                4210,
                4710,
                0.22,
            )
for k in [0.0, 2.75, 7.95, 26.6]:
    whoosh(k - 0.38, 0.95, 0.007, 0.07, 135, 730, 0.05)
    whoosh(k + 0.03, 0.47, 0.004, 0.13, 1290, 3400, 0.1)
for k in [1.27, 9.51]:
    whoosh(k - 0.12, 0.24, 0.012, -0.21, 360, 1800, 0.41)
    transient(k, 0.048, 0.1, 153, 0.21, 0.19)
# Individual inhale, mitten lifting, swelling cavity, voiced yawn, body settling, lip smacks.
for level, event in events:
    start, part, full, close = event
    ch = level % 4
    pitch = [224, 318, 166, 379, 192, 299, 152, 354, 207][level]
    pan = [-0.03, 0.14, -0.12, 0.06][ch]

    def near(t, level=level, start=start):
        return ear(level, start + t)

    whoosh(start + 0.04, 0.54, 0.011 * near(0.5), -0.27, 390, 1680, 0.42)
    transient(start + 0.55, 0.052 * near(0.55), -0.11, 224, 0.9, 0.1)
    whoosh(start + 0.68, 0.75, 0.009 * near(1.1), -0.19, 670, 2250, 0.36)
    t = time(close + 0.58)
    n = len(t)
    gate = near(t)
    opening = ramp(t, part - 0.16, full) * ramp(t, close + 0.43, close)
    breath = band(n, 200, 690) + 0.43 * band(n, 780, 1640) + 0.18 * band(n, 1900, 4600)
    inout = ramp(t, 0.3, part + 0.18) * ramp(t, full + 0.15, full - 0.53) + 0.59 * ramp(
        t, full - 0.14, full + 0.5
    ) * ramp(t, close + 0.37, close)
    add(
        start,
        gate * 0.011 * breath * inout * (0.7 + 0.42 * opening + 0.06 * band(n, 1, 15)),
        pan,
    )
    begin = part + 0.08
    # A smaller yawn has just enough time for the soft voiced release.
    hero = 0 if level == 0 else a[np.where(b >= level)[0][0]] - start
    d = min([1.93, 1.28, 1.51, 0.86][ch], close + 0.05 - begin)
    begin = np.clip(hero - 0.39, begin, close + 0.05 - d)
    sigh(start + begin, d, pitch, 0.043, pan, near(time(d) + begin), ch)
    whoosh(start + close, 0.65, 0.016 * near(close + 0.29), 0.1, 220, 1180, 0.24)
    transient(start + close + 0.36, 0.134 * near(close + 0.36), -0.06, 97, 0.17, 0.32)
    for dt in [1.05, 1.50]:
        v = near(close + dt)
        transient(start + close + dt - 0.06, 0.065 * v, pan, 549, 0.42)
        transient(start + close + dt + 0.09, 0.11 * v, pan, 302, 0.35)
# Air pressure changes as we pass each set of teeth, with different scenery behind it.
for i in range(1, 9):
    crossing = np.interp(i - 0.5, np.maximum.accumulate(b), a)
    width = min(1.2, 0.85 / zoom(crossing, 1))
    print(i, round(crossing, 3), round(width, 3))
    t = time(width)
    u = t / width
    whoosh(
        crossing - 0.55 * width,
        width,
        0.014,
        0.63 * np.cos(np.pi * u) * (-1) ** i,
        55,
        232,
        0.025,
    )
    whoosh(
        crossing - 0.33 * width, 0.54 * width, 0.004, 0.24 * (-1) ** i, 760, 2610, 0.09
    )
    if i % 4 == 1:  # wooden shutters tapping
        for k in range(3):
            transient(
                crossing + 0.085 * k, 0.044 / (1 + k), 0.53, 580 - 83 * k, 0.32, 0.169
            )
    if i % 4 == 2:  # spruce
        for k in range(2):
            whoosh(
                crossing - 0.21 + k * 0.2, 0.42, 0.005, 0.7 * (-1) ** k, 1300, 5560, 0.5
            )
    if i % 4 == 3:  # water lapping
        whoosh(crossing - 0.25, 0.69, 0.016, 0.43, 250, 1010, 0.33)
        for k in range(12):
            transient(
                crossing + 0.37 * rng.random(),
                0.017,
                rng.uniform(-0.85, 0.85),
                rng.uniform(640, 1850),
                0.08,
                0.047,
            )
    if i % 4 == 0:  # soft spore puffs
        for k in range(4):
            whoosh(crossing + 0.06 * k, 0.12, 0.015, 0.51 * (-1) ** k, 160, 430, 0.21)
# Moon catches the first yawn. Hiccup after the last.
sigh(events[0][1][0] + 4.52, 1.08, 362, 0.016, 0.19, 1)
sigh(26.314, 0.301, 289, 0.061, -0.03, 1)
transient(26.402, 0.094, 0.09, 124, 0.11, 0.24)
whoosh(26.48, 0.45, 0.013, -0.18, 620, 2840, 0.37)
# Diffuse reflections. Circular convolution retains the tail at rollover.
# Extended snuffling falter just before the nod and the post-swallow hiccup.
for k, d, vol in [(0.11, 1.11, 0.014), (7.91, 1.17, 0.008), (25.94, 0.43, 0.010)]:
    t = time(d)
    phase = np.cumsum(21.0 + 13 * np.sin(2 * t) + 3 * band(len(t), 3, 18)) / fs
    rasp = (0.15 + np.maximum(0, np.sin(phase * 2 * np.pi)) ** 1.8) * band(
        len(t), 110, 415
    )
    add(k, vol * rasp * ramp(t, 0, 0.21) * ramp(t, d, d - 0.12), -0.08)
for k in [events[0][1][0] + 3.72, 24.19]:
    whoosh(k + 0.22, 0.67, 0.009, 0.1, 230, 491)
    for j in range(4):
        transient(
            k + 0.43 + j * 0.044, 0.029 / (j + 1), 0.11, 175 + 109 * j, 0.08, 0.098
        )
mono = mix.mean(axis=0)
for c in range(2):
    t = time(0.77)
    h = band(len(t), 140, 3600) * np.exp(-t * 9.4) * ramp(t, 0.014, 0.041)
    h *= 0.187 / np.linalg.norm(h)
    y = signal.fftconvolve(mono, h)
    mix[c] += y[:N]
    mix[c, : len(y) - N] += y[N:]
mix = 1.89 * 0.87 * np.tanh(3.47 * mix)
assert np.max(np.abs(mix)) < 0.9
print(
    "peak, rms, seam step",
    abs(mix).max(),
    np.sqrt(np.mean(mix**2)),
    mix[:, 0] - mix[:, -1],
)
io.wavfile.write(sys.argv[2], fs, (mix.T * 32767).round().astype(np.int16))
