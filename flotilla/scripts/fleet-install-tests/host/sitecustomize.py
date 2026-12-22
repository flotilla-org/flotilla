"""The fixture host, as the validator the installer runs (generation_validation.py) sees it.

Python imports this at start from PYTHONPATH (fixtures.sh). Only two of the validator's commands
read the host through anything but the doubles on PATH:

- `stop-daemon` retries until a deadline 30 s away. Here a sleep moves the clock and returns, so a
  daemon that never stops runs out that deadline, retry by retry, without the wait. The commands
  it runs take real time, so subprocess keeps the real clock.
- `host-preflight` reads /proc/meminfo, where a test host short of memory refused the fixtures'
  rolls. Here half the memory is available. (Darwin's reading is fixtures.sh's sysctl.)
"""
import sys

if "stop-daemon" in sys.orig_argv:
    import subprocess
    import time
    from types import SimpleNamespace

    subprocess.time = SimpleNamespace(**vars(time))
    real, slept = time.monotonic, 0.0

    def sleep(seconds):
        global slept
        slept += seconds

    time.monotonic = lambda: real() + slept
    time.sleep = sleep

if "host-preflight" in sys.orig_argv:
    from pathlib import Path

    read_text = Path.read_text

    def fixture_text(path, *args, **kwargs):
        if str(path) == "/proc/meminfo":
            return "MemTotal:       16777216 kB\nMemAvailable:    8388608 kB\n"
        return read_text(path, *args, **kwargs)

    Path.read_text = fixture_text
