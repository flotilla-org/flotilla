"""Exercise two explicitly supplied local records. Run as in README.md."""
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import select
import shutil
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch
from types import SimpleNamespace

import delivery


def retired(pid):
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.05)
    raise AssertionError(f"producer still alive after revocation: {pid}")


def check_grant(first, second, close, monitor=False):
    args = [sys.executable, delivery.__file__, "run", f"loom-grant-{os.getpid()}",
            "--approve", first, "--candidate", second]
    if monitor:
        args.append("--recover-once")
    with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as supervisor:
        def expect(key):
            assert select.select([supervisor.stdout], [], [], 10)[0], "timeout"
            active, actual, pid = supervisor.stdout.readline().split()
            assert active == "active" and actual == key
            return int(pid)

        try:
            pid = expect(first)
            for action, key in [("replace", second), ("rollback", first)]:
                print(action, file=supervisor.stdin, flush=True)
                old, pid = pid, expect(key)
                retired(old)
            if close == "revoke":
                print(close, file=supervisor.stdin, flush=True)
            elif close == "kill":
                supervisor.kill()
            else:
                supervisor.stdin.close()
            assert supervisor.wait(5) == (-9 if close == "kill" else 0)
            retired(pid)
            print(close, "retired all three local producers")
        finally:
            if supervisor.poll() is None:
                supervisor.kill()


def tamper(key):
    store = delivery.STORE
    with tempfile.TemporaryDirectory() as folder:
        delivery.STORE = Path(folder)
        try:
            for name in ("record.json", "producer"):
                shutil.copytree(store / key, delivery.STORE / key, dirs_exist_ok=True)
                with (delivery.STORE / key / name).open("ab") as modified:
                    modified.write(b" ")
                try:
                    delivery.preflight(key)
                except ValueError as e:
                    print("rejected", e)
                else:
                    raise AssertionError("accepted mutation")
        finally:
            delivery.STORE = store


def failed_replacement(first, second):
    # A well-formed release with the wrong engine must fail the live handshake.
    with tempfile.TemporaryDirectory() as folder:
        store = Path(folder)
        shutil.copytree(delivery.STORE / first, store / first)
        header = json.loads((delivery.STORE / second / "record.json").read_bytes())
        header["engine"] = "0" * 40
        data = json.dumps(header).encode()
        bad = delivery.digest(data)
        (store / bad).mkdir()
        shutil.copyfile(delivery.STORE / second / "producer", store / bad / "producer")
        (store / bad / "record.json").write_bytes(data)
        args = SimpleNamespace(approve=first, candidate=bad, recover_once=False, endpoint=f"loom-fail-{os.getpid()}")
        events = io.StringIO()
        with patch.object(delivery, "STORE", store), patch.object(sys, "stdout", events), \
                patch.object(sys, "stdin", io.StringIO("replace\nrevoke\n")):
            delivery.run(args)
        rows = [line.split() for line in events.getvalue().splitlines()]
        assert [row[1] for row in rows] == [first, first]
        assert rows[0][2] != rows[1][2]
        for row in rows:
            retired(int(row[2]))
        print("wrong engine restored the prior approved release")


def bounded_recovery(first, second):
    # Lose the candidate after replacement, then lose the restored publisher.
    # Keep operator input open throughout so EOF cannot mask either failure.
    start = delivery.launch
    launched = []
    args = SimpleNamespace(approve=first, candidate=second, recover_once=True,
                           endpoint=f"loom-loss-{os.getpid()}")

    @contextmanager
    def lose_after_start(key, endpoint):
        assert len(launched) < 3, "unbounded producer recovery"
        with start(key, endpoint) as child:
            launched.append(key)
            if len(launched) > 1:
                child.kill()
                child.wait(timeout=5)
            yield child

    read, write = os.pipe()
    with os.fdopen(write, 'wb') as operator, os.fdopen(read) as commands, \
            patch.object(sys, 'stdin', commands), patch.object(delivery, 'launch', lose_after_start):
        operator.write(b'replace\n')
        operator.flush()
        assert delivery.run(args) == 2
    assert launched == [first, second, first]
    print("restored the approved release once and stopped after the second loss")


def simultaneous_loss():
    # If a buffered command or EOF coincides with child loss, process the
    # operator decision first. Never turn revocation into a fresh launch.
    for data, expected in [(b"", ["revoke"]), (b"rollback\nrevoke\n", ["rollback", "revoke"])]:
        operator, write = os.pipe()
        producer, closed = os.pipe()
        os.close(closed)
        with os.fdopen(write, "wb") as commands:
            commands.write(data)
        with os.fdopen(operator, "rb") as stream, os.fdopen(producer, "rb") as stdout, patch.object(sys, "stdin", stream):
            pending = bytearray()
            child = SimpleNamespace(stdout=stdout)
            assert [delivery.command_or_loss(child, pending) for _ in expected] == expected
    print("operator EOF and batched commands took precedence over concurrent publisher loss")


if __name__ == "__main__":
    first, second = sys.argv[1:]
    assert first != second
    delivery.preflight(first)
    delivery.preflight(second)
    tamper(first)
    failed_replacement(first, second)
    for close in ("revoke", "eof", "kill"):
        check_grant(first, second, close)
        check_grant(first, second, close, monitor=True)
    simultaneous_loss()
    bounded_recovery(first, second)
