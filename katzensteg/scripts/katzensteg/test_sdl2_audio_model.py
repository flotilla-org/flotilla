#!/usr/bin/env python3
"""End-to-end checks of the SDL2 audio adapter, audio model and local device sink.

Runs the SDL2 `probe.audio.*` profiles through the launcher on SDL's `disk`
driver, as test_audio_probes.py does. The disk file is what the local device
sink played; KATZENSTEG_AUDIO_TAP_FILE makes the preload record the tap as
<base>.<sequence>.raw and .times (one u64 nanosecond time per block, bit 63
marking a block after a discontinuity) when each
stream closes. The dynapi class repeats the gain-0 and reopen checks through
SDL_DYNAMIC_API. No check depends on how soon the machine ran a thread: they
judge the samples, and each block's time by the clock that paced it. Set KS_SDL2_COMPAT_LIBRARY_PATH to an LD_LIBRARY_PATH that
puts sdl2-compat's libSDL2 (and its SDL3) first to run on sdl2-compat too.

Needs `zig build` first.
"""
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import audio_tone_analysis as tone  # noqa: E402
import test_audio_probes as probes  # noqa: E402

PROFILES = ("probe.audio.callback", "probe.audio.queue", "probe.audio.legacy")
REOPEN_PROFILE = "probe.audio.reopen"

# Bit 63 of a tapped block time marks a block after a discontinuity.
DISCONTINUITY = 1 << 63

COMPAT_LIBRARY_PATH = os.environ.get("KS_SDL2_COMPAT_LIBRARY_PATH", "")


@unittest.skipIf(sys.platform == "win32", "the disk-driver harness runs on POSIX launcher hosts only")
class Sdl2AudioModelTests(unittest.TestCase):
    library_path = ""
    injection = ""  # the profile's own (preload on Linux and macOS)
    profiles = PROFILES
    reopen_profile = REOPEN_PROFILE

    def run_profile(self, directory, profile, **audio_env):
        self.assertTrue(probes.LAUNCHER.exists(), f"{probes.LAUNCHER} is missing; run zig build first")
        self.dir = Path(directory)
        env = probes.disk_env(self.dir / "disk.raw")
        env["KATZENSTEG_AUDIO_TAP_FILE"] = str(self.dir / "tap")
        env.update(audio_env)
        if self.library_path:
            env["LD_LIBRARY_PATH"] = self.library_path
        if self.injection:
            env["KATZENSTEG_INJECTION"] = self.injection
        started = time.monotonic_ns()
        result = subprocess.run([str(probes.LAUNCHER), profile], env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, text=True, timeout=60)
        self.elapsed_ns = time.monotonic_ns() - started
        self.probe_log = probes.AudioProbeLauncherTests.probe_output(result.stdout + result.stderr)
        files = sorted(p.name for p in self.dir.iterdir())
        self.context = f"profile {profile}\nstdout:\n{result.stdout}\nstderr:\n{result.stderr}\nfiles: {files}"
        if sys.platform == "darwin" and "driver=disk" not in self.probe_log:
            self.skipTest(f"this SDL build did not start its disk audio driver\n{self.probe_log}")
        self.assertEqual(result.returncode, 0, self.context)
        self.assertIn("driver=disk", self.probe_log, self.context)
        self.check_runtime()

    def check_runtime(self):
        """Classic SDL2 here; the sdl2-compat subclass checks for sdl2-compat."""

    def tap(self, sequence):
        """The tap's bytes, format and block times for one stream, and the
        indices of the blocks after a discontinuity."""
        times_path = self.dir / f"tap.{sequence}.times"
        self.assertTrue(times_path.exists(), f"{times_path.name} was not written\n{self.context}")
        data = (self.dir / f"tap.{sequence}.raw").read_bytes()
        times = times_path.read_bytes()
        times = struct.unpack(f"={len(times) // 8}Q", times)
        breaks = [index for index, time in enumerate(times) if time & DISCONTINUITY]
        return data, tone.guess_format(data), [time & ~DISCONTINUITY for time in times], breaks

    def segment(self, sequence):
        """What the probe says of the segment that stream `sequence` played:
        its device's frames per block, and how often its queue had run dry."""
        opened = re.search(rf"^seg{sequence - 1} .*\b(?:samples|frames)=(\d+)", self.probe_log, re.MULTILINE)
        done = re.search(rf"^seg{sequence - 1} done starved=(\d+)", self.probe_log, re.MULTILINE)
        self.assertTrue(opened and done, f"{self.probe_log}\n{self.context}")
        return int(opened.group(1)), int(done.group(1))

    def assert_whole_tone(self, *taps):
        """The taps, one per stream in order, hold every sample the app
        produced, once and in order, however late the threads ran. A callback
        app always has samples; one that queues them may leave the device
        silence, at most once per time its queue ran dry and once at the end."""
        frame = 0
        for sequence, (data, fmt) in enumerate(taps, 1):
            channels = tone.decode_raw(data, fmt)
            self.assertEqual(channels[0], channels[1], f"tap {sequence}: channels differ\n{self.context}")
            start = frame
            frame, silences, mismatch = tone.follow_tone(channels[0], start)
            summary = f"tap {sequence}: tone frames {start} to {frame}, silences {silences}\n{self.context}"
            self.assertIsNone(mismatch, f"sample {mismatch} is not the tone's next\n{summary}")
            starved = self.segment(sequence)[1]
            self.assertLessEqual(len(silences), starved + 1 if starved else 0, f"starved {starved} times\n{summary}")
        produced = re.search(r"\btone_frames=(\d+)", self.probe_log)
        self.assertIsNotNone(produced, self.context)
        self.assertEqual(frame, int(produced.group(1)), f"the taps do not hold all the app produced\n{self.context}")
        self.assertGreaterEqual(frame, probes.PROBE_SECONDS * tone.RATE, self.context)

    def assert_silent(self, path):
        data = path.read_bytes()
        # Gain 0 writes exact silence: S16 and F32 zero are all-zero bytes.
        self.assertTrue(data and data.count(0) == len(data), f"{path.name} is not silent\n{self.context}")

    def assert_blocks(self, sequence, data, fmt, times):
        """Each block is one buffer of the device the app opened. Returns its frames."""
        samples, _ = self.segment(sequence)
        self.assertEqual(len(data), len(times) * samples * tone.CHANNELS * (4 if fmt == tone.AUDIO_F32 else 2), f"tap {sequence}\n{self.context}")
        return samples

    def assert_paced(self, sequence, data, fmt, times, breaks):
        """SDL's device paces the blocks. Its disk driver sleeps the whole
        milliseconds of a buffer after each one, so no block may follow
        another sooner. How much later one runs is up to SDL and the machine:
        there is no time by which it was due. Returns the frames per block."""
        samples = self.assert_blocks(sequence, data, fmt, times)
        slept_ns = samples * 1000 // tone.RATE * 10**6
        early = [(i, b - a) for i, (a, b) in enumerate(zip(times, times[1:]), 1) if b - a < slept_ns]
        self.assertEqual(early, [], f"tap {sequence}: blocks sooner than {slept_ns} ns after the last\n{self.context}")
        self.assertEqual(breaks, [], f"tap {sequence}: SDL's device has no clock to restart\n{self.context}")
        return samples

    def assert_reopened(self):
        """The reopened stream is hooked and paced like the first, and nothing
        is lost between them: the tone runs on from one tap into the next."""
        taps = [self.tap(sequence) for sequence in (1, 2)]
        self.assert_whole_tone(*((data, fmt) for data, fmt, _, _ in taps))
        samples = [self.assert_paced(sequence, *tap) for sequence, tap in enumerate(taps, 1)]
        # The second open asks for half the buffer, as Flycast does.
        self.assertEqual(samples[0], 2 * samples[1], self.context)
        self.assertFalse((self.dir / "tap.3.times").exists(), self.context)

    def test_tap_matches_tone_with_steady_cadence(self):
        for profile in self.profiles:
            with self.subTest(profile=profile), tempfile.TemporaryDirectory(prefix="ks-audio-model-") as directory:
                self.run_profile(directory, profile)
                data, fmt, times, breaks = self.tap(1)
                self.assert_whole_tone((data, fmt))
                # At unity gain the device plays exactly what was tapped.
                self.assertGreaterEqual((self.dir / "disk.raw").read_bytes().find(data), 0, f"tap not in disk output\n{self.context}")
                self.assert_paced(1, data, fmt, times, breaks)

    def test_gain_zero_silences_the_device_but_not_the_tap(self):
        for profile in self.profiles:
            with self.subTest(profile=profile), tempfile.TemporaryDirectory(prefix="ks-audio-model-") as directory:
                self.run_profile(directory, profile, KATZENSTEG_AUDIO_VOLUME="0")
                data, fmt, _, _ = self.tap(1)
                self.assert_whole_tone((data, fmt))
                self.assert_silent(self.dir / "disk.raw")

    def test_close_and_reopen_keeps_the_hooks(self):
        with tempfile.TemporaryDirectory(prefix="ks-audio-model-") as directory:
            self.run_profile(directory, self.reopen_profile, KATZENSTEG_AUDIO_VOLUME="0")
            self.assert_reopened()
            for path in (self.dir / "disk.raw", self.dir / "disk.raw.seg2"):
                self.assert_silent(path)


class Sdl2VirtualDeviceTests(Sdl2AudioModelTests):
    """KATZENSTEG_AUDIO_DEVICE=virtual: nothing reaches SDL's (disk) device,
    and the virtual paced device drains the app on Katzensteg's clock."""

    def run_virtual(self, directory, profile):
        self.run_profile(directory, profile, KATZENSTEG_AUDIO_DEVICE="virtual")
        self.assertFalse((self.dir / "disk.raw").exists(), f"a real device was opened\n{self.context}")

    def assert_paced(self, sequence, data, fmt, times, breaks):
        """Every block is stamped with its deadline, origin + frames / rate to
        the nanosecond. Unpausing sets the origin, and only a block more than
        two periods past its deadline may set a new one, so a stall of any
        length is judged by what the clock says was due."""
        samples = self.assert_blocks(sequence, data, fmt, times)
        self.assertEqual(breaks[:1], [0], f"tap {sequence}\n{self.context}")
        origin = first = 0
        for index, time_ns in enumerate(times):
            due = origin + (index - first) * samples * 10**9 // tone.RATE
            if index not in breaks:
                self.assertEqual(time_ns, due, f"tap {sequence}: block {index} of {len(times)}, discontinuities at {breaks}\n{self.context}")
                continue
            if index > 0:
                self.assertGreater(time_ns - due, 2 * (samples * 10**9 // tone.RATE), f"tap {sequence}: block {index} was not late enough to restart the clock\n{self.context}")
            origin, first = time_ns, index
        # No block runs before its deadline, so the run lasts at least as long.
        self.assertLess(times[-1] - times[0], self.elapsed_ns, f"tap {sequence} ran ahead of the clock\n{self.context}")
        return samples

    def test_tap_matches_tone_with_steady_cadence(self):
        for profile in self.profiles:
            with self.subTest(profile=profile), tempfile.TemporaryDirectory(prefix="ks-audio-virtual-") as directory:
                self.run_virtual(directory, profile)
                data, fmt, times, breaks = self.tap(1)
                self.assert_whole_tone((data, fmt))
                self.assert_paced(1, data, fmt, times, breaks)

    def test_gain_zero_silences_the_device_but_not_the_tap(self):
        self.skipTest("no local device plays")

    def test_close_and_reopen_keeps_the_hooks(self):
        with tempfile.TemporaryDirectory(prefix="ks-audio-virtual-") as directory:
            self.run_virtual(directory, self.reopen_profile)
            self.assert_reopened()


class Sdl2DynapiVirtualDeviceTests(Sdl2VirtualDeviceTests):
    """The virtual device's open, pause and close through SDL_DYNAMIC_API."""

    injection = "dynapi"


class Sdl2DynapiAudioModelTests(Sdl2AudioModelTests):
    """The same wrappers through SDL_DYNAMIC_API; device-facing checks only."""

    injection = "dynapi"

    def test_tap_matches_tone_with_steady_cadence(self):
        self.skipTest("covered through preload")


@unittest.skipUnless(COMPAT_LIBRARY_PATH, "set KS_SDL2_COMPAT_LIBRARY_PATH to run the probes on sdl2-compat")
class Sdl2CompatAudioModelTests(Sdl2AudioModelTests):
    library_path = COMPAT_LIBRARY_PATH

    def check_runtime(self):
        # sdl2-compat reports SDL 2.32.50 and later; classic SDL2 stops below.
        match = re.search(r"linked SDL (\d+)\.(\d+)\.(\d+)", self.probe_log)
        self.assertIsNotNone(match, self.context)
        self.assertGreaterEqual(tuple(int(v) for v in match.groups()), (2, 32, 50), f"not sdl2-compat\n{self.context}")


if __name__ == "__main__":
    unittest.main()
