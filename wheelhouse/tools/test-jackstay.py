#!/usr/bin/env python3
"""Exercise Wheelhouse's consumer against separate Jackstay reference processes.

The consumer is the wh_js_* facade in wheelhouse-ffi; the reference sources link
Jackstay's own library. Buck builds and passes each: `buck2 test //wheelhouse:jackstay`.

The consumer and source find each other by Local Endpoint name on every
platform. On macOS/Linux the input and recovery checks also run against an
absolute socket path, the form existing path-bound publications use.
On Windows it also runs Jackstay's d3d11_source against the D3D11 paths
(import, and read back on an adapter mismatch or without a renderer device).
"""

import argparse
import os
from pathlib import Path
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parent.parent
WINDOWS = sys.platform == "win32"
class Lines:
    """Reads a child's stdout on a thread; pipes cannot be select()ed on Windows."""

    def __init__(self, process):
        self.queue = queue.Queue()
        threading.Thread(target=self.pump, args=(process.stdout,), daemon=True).start()

    def pump(self, stream):
        for line in iter(stream.readline, b""):
            self.queue.put(line.decode())
        self.queue.put(None)

    def next(self, timeout=10):
        try:
            line = self.queue.get(timeout=max(timeout, 0))
        except queue.Empty:
            raise TimeoutError("Jackstay source did not report expected input")
        if line is None:
            raise AssertionError("Jackstay source exited before its state report")
        return line

    def rest(self):
        lines = []
        while True:
            line = self.queue.get(timeout=5)
            if line is None:
                return "".join(lines)
            lines.append(line)


def launch(source, address, observe_only=False):
    target = [str(address)] if isinstance(address, Path) else ["--endpoint", address]
    process = subprocess.Popen(
        [str(source)] + target + ["--report-state"]
        + (["--observe-only"] if observe_only else []),
        stdout=subprocess.PIPE,
    )
    process.lines = Lines(process)
    try:
        assert process.lines.next().strip() == "ready"
    except BaseException:
        process.kill()
        process.wait()
        raise
    return process


def run(consumer, source, mode, address):
    producer = None if mode == "missing" else launch(source, address, mode == "refused")
    client = None
    try:
        client = subprocess.Popen(
            [str(consumer), str(address), mode], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, text=True
        )
        observed = ""
        if mode == "input":
            for marker, expected in (
                ("await-button-down", "state downs=1 repeats=1 releases=1 text_bytes=8 held=0 buttons=1"),
                ("await-key-down", "state downs=2 repeats=1 releases=1 text_bytes=8 held=1 buttons=0"),
            ):
                deadline = time.monotonic() + 10
                while True:
                    line = producer.lines.next(deadline - time.monotonic())
                    observed += line
                    if line.strip() == expected:
                        break
                assert client.stdout.readline().strip() == marker
                client.stdin.write("\n")
                client.stdin.flush()
        if mode == "recovery":
            assert client.stdout.readline().strip() == "restart-source"
            producer.kill()
            producer.wait()
            # The reference releases its endpoint after admission; the restarted
            # source binds the same address afresh.
            producer = launch(source, address)
        output, _ = client.communicate(timeout=25)
        print(output, end="")
        assert client.returncode == 0, (mode, address, client.returncode)
        if producer:
            producer.wait(timeout=5)
            report = observed + producer.lines.rest()
            assert producer.returncode == 0, report
            if mode == "input":
                assert (
                    "downs=2 repeats=1 releases=1 text_bytes=8 cleanup=2 held=0 buttons=0"
                    in report
                ), report
    finally:
        for process in (client, producer):
            if process and process.poll() is None:
                process.kill()
                process.wait()


def run_affordances(consumer, producer_path):
    """Title, URL and history read; navigation and presentation sent."""
    producer = subprocess.Popen([str(producer_path)], stderr=subprocess.PIPE, text=True)
    client = None
    try:
        # The consumer retries until the example has bound its endpoint.
        client = subprocess.Popen(
            [str(consumer), "navigation-producer", "affordances"],
            stdout=subprocess.PIPE, text=True,
        )
        output, _ = client.communicate(timeout=30)
        print(output, end="")
        assert client.returncode == 0, ("affordances", client.returncode)
        _, report = producer.communicate(timeout=15)
        assert "navigation verb=load url=https://example.test/next" in report, report
        assert "presentation frame=400x300 scale=2" in report, report
    finally:
        for process in (client, producer):
            if process and process.poll() is None:
                process.kill()
                process.wait()


def run_ui_navigation(binary, producer_path):
    """Click/type/Return in a mounted web View, with the real sidebar footer."""
    producer = subprocess.Popen([str(producer_path)], stderr=subprocess.PIPE, text=True)
    try:
        with tempfile.TemporaryDirectory(prefix="wh-js-ui-") as temporary:
            work = Path(temporary)
            result = subprocess.run(
                [str(binary), "--jackstay_input_diagnostics",
                 f"--user:{work / 'user'}", f"--project:{work / 'project'}",
                 f"--dashboard:{work / 'dashboard'}"],
                env=dict(os.environ, WHEELHOUSE_INPUT_TEST_ENDPOINT="navigation-producer"),
                capture_output=True, text=True, timeout=30,
            )
            print(result.stdout + result.stderr, end="")
            assert result.returncode == 0, ("UI navigation", result.returncode)
        _, report = producer.communicate(timeout=15)
        assert producer.returncode == 0, report
        assert "navigation verb=load url=https://x" in report, report
        print("Mounted address submission reached the producer")
    finally:
        if producer.poll() is None:
            producer.kill()
            producer.wait()


def launch_d3d11(source, name):
    # Alternating sizes make every run install replacement pool generations.
    process = subprocess.Popen(
        [str(source), "--endpoint", name, "--resize-every-ms", "300",
         "--fps", "30", "--seconds", "60"],
        stdout=subprocess.PIPE,
    )
    process.lines = Lines(process)
    try:
        assert process.lines.next(30).startswith("ready ")
    except BaseException:
        process.kill()
        process.wait()
        raise
    return process


def run_d3d11(consumer, source, mode, name):
    """D3D11 frames, imported or read back, through a producer restart."""
    producer = launch_d3d11(source, name)
    client = None
    try:
        client = subprocess.Popen(
            [str(consumer), name, mode], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, text=True
        )
        while True:
            line = client.stdout.readline()
            assert line, f"{mode}: consumer exited before the restart"
            print(line, end="")
            if line.strip() == "restart-source":
                break
        producer.kill()
        producer.wait()
        producer = launch_d3d11(source, name)
        output, _ = client.communicate(timeout=60)
        print(output, end="")
        assert client.returncode == 0, (mode, client.returncode)
    finally:
        for process in (client, producer):
            if process and process.poll() is None:
                process.kill()
                process.wait()


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--ui-binary", type=Path, help="also verify mounted address submission (requires a display)")
parser.add_argument("--macos-service", help="also test native media with an unavailable optional control link")
parser.add_argument("--consumer", type=Path, required=True, help="tools/test-jackstay-session.c, built")
parser.add_argument("--source", type=Path, required=True, help="Jackstay's capture-viewer input_source.c, built")
parser.add_argument("--navigation", type=Path, required=True, help="jackstay-producer's navigation example, built")
parser.add_argument("--d3d11-source", type=Path, required=WINDOWS, help="Jackstay's d3d11_source example, built (Windows)")
args = parser.parse_args()
if args.macos_service and sys.platform != "darwin":
    parser.error("--macos-service requires macOS and a backend-macos Jackstay build")
if args.d3d11_source and not WINDOWS:
    parser.error("--d3d11-source is for Windows")

with tempfile.TemporaryDirectory(prefix="wh-js-", dir=None if WINDOWS else "/tmp") as temporary:
    work = Path(temporary)
    consumer, source = args.consumer.resolve(), args.source.resolve()
    subprocess.run([str(consumer), "unused", "mailbox"], check=True, timeout=15)
    if args.macos_service:
        subprocess.run([str(consumer), args.macos_service, "macos-media-only"], check=True, timeout=15)
    for mode in ("input", "observe", "refused", "recovery", "missing"):
        run(consumer, source, mode, f"wh-js-{os.getpid()}-{mode}")
    navigation = args.navigation.resolve()
    run_affordances(consumer, navigation)
    if args.ui_binary:
        run_ui_navigation(args.ui_binary.resolve(), navigation)
    if not WINDOWS:
        for mode in ("input", "recovery"):
            run(consumer, source, mode, work / mode)
    else:
        d3d11_source = args.d3d11_source.resolve()
        for mode in ("d3d11-import", "d3d11-mismatch", "d3d11-readback"):
            run_d3d11(consumer, d3d11_source, mode, f"wh-js-{os.getpid()}-{mode}")
print("All Jackstay session acceptance checks passed")
