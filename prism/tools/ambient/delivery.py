"""Foreground grants for local Loom exports. See README.md for the trust boundary."""
import argparse
from contextlib import contextmanager, ExitStack
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import select
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
STORE = ROOT / "target/ambient/records"
SCENE = json.loads((HERE / "loom.json").read_text())
if "LOOM_HD_HZ" in os.environ:
    rate = int(os.environ["LOOM_HD_HZ"])
    if rate not in (60, 100):
        raise ValueError("unsupported replay rate")
    SCENE.update(width=1920, height=1080, max_fps=rate, cpu_arena_bytes=64 << 20,
                 transport="Local HD replay only, Jackstay CPU, Metal staged or Metal direct")
PLATFORM = [platform.system(), platform.machine()]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def record(engine, lock):
    binary = (STORE.parent / "target/release/prism-ambient").read_bytes()
    header = dict(scene=SCENE, engine=engine, platform=PLATFORM,
                  producer=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                  cargo_lock=digest(lock.read_bytes()), executable=digest(binary))
    data = (json.dumps(header, indent=2, sort_keys=True) + "\n").encode()
    release = STORE / digest(data)
    STORE.mkdir(parents=True, exist_ok=True)
    if not release.exists():
        with tempfile.TemporaryDirectory(dir=STORE) as scratch:
            (Path(scratch) / "record.json").write_bytes(data)
            (Path(scratch) / "producer").write_bytes(binary)
            os.rename(scratch, release)
    preflight(release.name)
    print(release / "record.json")


def preflight(key):
    if not re.fullmatch("[0-9a-f]{64}", key):
        raise ValueError("expected a full local release ID")
    release = STORE / key
    data = (release / "record.json").read_bytes()
    if digest(data) != key:
        raise ValueError("changed record")
    header = json.loads(data)
    if header["scene"] != SCENE or header["platform"] != PLATFORM:
        raise ValueError("incompatible local study or platform")
    binary = (release / "producer").read_bytes()
    if digest(binary) != header["executable"]:
        raise ValueError("changed executable")
    return binary, header["engine"]


def retire(child):
    child.stdin.close()
    try:
        child.wait(timeout=2)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()


@contextmanager
def launch(key, endpoint):
    # Verify again on rollback. Never execute via the mutable record path.
    binary, engine = preflight(key)
    # The renderer can still need its executable after opening the socket.
    with tempfile.TemporaryDirectory(dir=STORE) as scratch:
        path = Path(scratch) / "producer"
        path.write_bytes(binary)
        path.chmod(0o500)
        child = subprocess.Popen([path, "leased", endpoint], stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE)
        try:
            ready, _, _ = select.select([child.stdout], [], [], 5)
            if not ready or child.stdout.readline() != f"ready {endpoint} {engine}\n".encode():
                raise RuntimeError("producer did not open the requested endpoint")
            yield child
        finally:
            retire(child)
            child.stdout.close()


def command_or_loss(child, pending):
    # Leased producers only write the ready line. EOF on this private
    # pipe signals loss without polling or touching the Jackstay stream.
    while b"\n" not in pending:
        ready, _, _ = select.select([sys.stdin, child.stdout], [], [])
        if sys.stdin in ready:
            data = os.read(sys.stdin.fileno(), 256)
            if not data:
                return "revoke"
            pending.extend(data)
            if len(pending) > 256 and b"\n" not in pending:
                raise ValueError("oversize command")
        else:
            if os.read(child.stdout.fileno(), 1):
                raise RuntimeError("unexpected producer response")
            return None
    line, _, remainder = pending.partition(b"\n")
    pending[:] = remainder
    return line.decode("ascii").strip()


def run(args):
    if not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,63}", args.endpoint):
        raise ValueError("invalid local endpoint")
    if args.candidate:
        preflight(args.candidate)
    current = args.approve
    recovered = False
    pending = bytearray()
    with ExitStack() as lease:
        child = lease.enter_context(launch(current, args.endpoint))
        while True:
            print("active", current, child.pid, flush=True)
            cmd = command_or_loss(child, pending) if args.recover_once else sys.stdin.readline().strip()
            if cmd is None:
                lease.close()
                if recovered:
                    print("producer lost again, recovery exhausted", file=sys.stderr)
                    return 2
                recovered = True
                print("producer lost, restoring approved release", file=sys.stderr)
                current = args.approve
                child = lease.enter_context(launch(current, args.endpoint))
                continue
            if cmd in ("revoke", ""):
                return
            if cmd == "replace" and args.candidate:
                requested = args.candidate
            elif cmd == "rollback":
                requested = args.approve
            else:
                raise ValueError("expected replace, rollback or revoke")
            if requested == current and child.poll() is None:
                continue
            lease.close()
            try:
                child = lease.enter_context(launch(requested, args.endpoint))
                current = requested
            except (RuntimeError, OSError, ValueError):
                if requested == args.approve:
                    raise
                print("candidate failed to start, rolling back", file=sys.stderr)
                child = lease.enter_context(launch(args.approve, args.endpoint))
                current = args.approve


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True, dest="command")
    build = commands.add_parser("record", help="internal step of build deliver")
    build.add_argument("engine")
    build.add_argument("lock", type=Path)
    check = commands.add_parser("check")
    check.add_argument("key")
    live = commands.add_parser("run")
    live.add_argument("endpoint")
    live.add_argument("--approve", required=True)
    live.add_argument("--candidate", help="also approve this exact replacement")
    live.add_argument("--recover-once", action="store_true",
                      help="restore the approved release once on runtime producer loss")
    args = parser.parse_args()
    if args.command == "record":
        record(args.engine, args.lock)
    elif args.command == "check":
        preflight(args.key)
        print(args.key, "matches this local study")
    else:
        sys.exit(run(args))


if __name__ == "__main__":
    main()
