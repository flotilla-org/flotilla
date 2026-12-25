"""Exercise lease2 through a stalled CPU handoff or a Mac host restart."""
import argparse
from contextlib import contextmanager, ExitStack
from email import policy
from email.parser import BytesParser
import json
import os
from pathlib import Path
import secrets
import select
import signal
import socket
import subprocess
import tempfile
import time

import workspace_seed


@contextmanager
def local_process(args, **kwargs):
    with subprocess.Popen(args, **kwargs) as process:
        try:
            yield process
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=8)
                except subprocess.TimeoutExpired:
                    process.kill()
                    raise


@contextmanager
def stalled(process):
    process.send_signal(signal.SIGSTOP)
    try:
        if not os.WIFSTOPPED(os.waitpid(process.pid, os.WUNTRACED)[1]):
            raise RuntimeError("publisher exited before the stall")
        yield
    finally:
        process.send_signal(signal.SIGCONT)


def marker(process, expected):
    if not select.select([process.stdout], [], [], 5)[0] or process.stdout.readline().strip() != expected:
        raise RuntimeError(f"publisher did not reach {expected!r}")


def receipt(owner, expected):
    data = b""
    while len(data) < 2:
        part = owner.recv(2 - len(data))
        if not part:
            raise EOFError("owner channel closed")
        data += part
    print("event", chr(data[0]), data[1], flush=True)
    if data != expected:
        raise RuntimeError(f"expected {expected!r}, got {data!r}")


def observe(sock, path):
    raw = subprocess.check_output(["curl", "-fsi", "--max-time", "6", "--unix-socket", str(sock),
                                   "http://wheelhouse/v1/observed/" + path])
    return BytesParser(policy=policy.default).parsebytes(raw.split(b"\r\n", 1)[1])


def walk(node):
    yield node
    for child in node.get("children", ()):
        yield from walk(child)


def run(args, root, stack):
    dashboard = root / "dashboard"
    slot = {"content": {"Local": {"Url": {"url": "wheelhouse:getting_started"}}}, "presentation": "getting_started"}
    workspace = workspace_seed.seed(dashboard, root / "presentation/test.wheelhouse", [slot], label="Handover")
    (dashboard / "id").write_text("test")
    (root / "user").write_text("// uishell 0.1.0 user file\n")
    sockets = root / f"jackstay-{os.geteuid()}"
    sockets.mkdir(mode=0o700)
    sock = root / "listen"

    def new_lease():
        owner, client = socket.socketpair()
        stack.enter_context(owner)
        stack.enter_context(client)
        owner.settimeout(11)
        return owner, client, "handover-" + secrets.token_hex(6), secrets.token_hex(16)

    def start_host(grant=None):
        env = {k: v for k, v in os.environ.items() if not k.startswith("WH_AMBIENT_") and k != "WHEELHOUSE_AMBIENT"}
        env["XDG_RUNTIME_DIR"] = str(root)
        passed = ()
        if grant is not None:
            mode = "lease:" if args.publisher_exit == "legacy" else "lease2:"
            env.update(WHEELHOUSE_AMBIENT=mode + prefix, WH_AMBIENT_OWNER_FD=str(grant.fileno()),
                       WH_AMBIENT_METAL_TOKEN=token)
            passed = (grant.fileno(),)
        command = [args.binary, f"--automation_socket:{sock}"]
        command.extend(f"--{k}:{root / k}" for k in ("dashboard", "user", "project"))
        child = stack.enter_context(local_process(command, env=env, pass_fds=passed))
        if grant is not None:
            grant.close()
        deadline = time.monotonic() + 12
        # A crash can leave a socket path behind. The next host must reclaim it.
        while True:
            with socket.socket(socket.AF_UNIX) as probe:
                if probe.connect_ex(str(sock)) == 0:
                    break
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("dashboard did not open")
            time.sleep(.02)
        while True:
            window, = json.loads(observe(sock, "placement").get_payload(decode=True))["nodes"]
            if any(n["id"] == f"workspace/{workspace}/view/u:1" and "selected" in n.get("state", ())
                   for n in walk(window)):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("host did not open the original dashboard tab")
            time.sleep(.05)
        print("opened", child.pid, workspace, "leased" if grant else "default", flush=True)
        return child, window["id"]

    def shutdown(child, abrupt=False):
        child.send_signal(signal.SIGKILL if abrupt else signal.SIGTERM)
        if child.wait(timeout=8) != (-signal.SIGKILL if abrupt else 0):
            raise RuntimeError("unexpected host exit")
        print("closed", child.pid, child.returncode, flush=True)
        if not abrupt and sock.exists():
            raise RuntimeError("orderly shutdown left the automation socket behind")
        for path in root.rglob("*"):
            if path.is_file() and not path.is_symlink():
                content = path.read_bytes()
                if token.encode() in content or prefix.encode() in content:
                    raise RuntimeError("profile contains a lease secret or endpoint prefix")

    owner, client, prefix, token = new_lease()
    host, window_id = start_host(client)

    def sample(label, expected):
        image = observe(sock, "image?max=1152&id=" + window_id)
        path = args.output / (label + ".png")
        path.write_bytes(next(image.iter_parts()).get_payload(decode=True))
        rgb = subprocess.check_output(["ffmpeg", "-v", "error", "-i", str(path), "-vf",
                                       "crop=iw*.40:ih*.60,scale=80:60:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        red, green, blue = (rgb[i::3] for i in range(3))
        counts = {"red": sum(r > g + 40 for r, g in zip(red, green)),
                  "blue": sum(b > g + 40 for b, g in zip(blue, green)),
                  "garden": sum(g > r + 10 for g, r in zip(green, red))}
        print(label, counts, flush=True)
        if expected == "default":
            if max(counts.values()) >= 150:
                raise RuntimeError("unleased dashboard retained ambient pixels")
        elif counts[expected] < 150 or counts[expected] != max(counts.values()):
            raise RuntimeError(f"{label}: expected {expected}")

    def publisher(generation, colour):
        path = sockets / f"{prefix}-{generation}.sock"
        child = stack.enter_context(local_process([args.source, path, "--gate-" + colour],
                                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0))
        marker(child, b"ready")
        return child

    def offer(generation, child):
        start = time.monotonic()
        owner.sendall(bytes([generation]))
        marker(child, b"connected")
        marker(child, b"attached")
        return start

    def release(child):
        child.stdin.write(b"G")
        child.stdin.flush()

    def drained(child):
        if child.wait(timeout=12):
            raise RuntimeError("publisher failed to drain after retirement")

    first = publisher(1, "red")
    offer(1, first)
    release(first)
    legacy = args.publisher_exit == "legacy"
    if legacy:
        if owner.recv(1) != b"\x01":
            raise RuntimeError("legacy acceptance missing")
    else:
        receipt(owner, b"A\x01")
    sample("first", "red")
    if args.publisher_exit:
        # The fixture unlinks after attaching. Put an unoffered replacement
        # at that exact name before killing the granted process.
        duplicate = publisher(1, "blue")
        start = time.monotonic()
        first.kill()
        if first.wait(timeout=4) != -signal.SIGKILL:
            raise RuntimeError("granted publisher did not exit abruptly")
        ready = select.select([owner, duplicate.stdout], [], [], 4)[0]
        if duplicate.stdout in ready:
            marker(duplicate, b"connected")
            marker(duplicate, b"attached")
            print("same-name attach after exit", time.monotonic() - start, flush=True)
            release(duplicate)
            time.sleep(.5)
            sample("reconnected", "blue")
            if not legacy:
                raise RuntimeError("new publisher consumed expired grant")
            owner.close()
            drained(duplicate)
        else:
            if legacy:
                raise RuntimeError("legacy publisher did not reconnect")
            receipt(owner, b"D\x01")
            if select.select([owner, duplicate.stdout], [], [], 2.5)[0]:
                raise RuntimeError("retired lease retried or repeated its loss")
            sample("disconnected", "garden")
            fresh = publisher(2, "blue")
            offer(2, fresh)
            release(fresh)
            receipt(owner, b"A\x02")
            sample("explicit", "blue")
            owner.close()
            drained(fresh)
        sample("revoked", "garden")
        shutdown(host)
        return host
    second = publisher(2, "blue")
    begin = offer(2, second)
    if args.deferred:
        # Only the instrumented test build defers polling. The receiver
        # must keep accepting frames independently of the viewer.
        late = args.deferred == "late"
        time.sleep(8.4 if late else .25)
        print("release", time.monotonic() - begin, flush=True)
        release(second)
        response = owner.recv(2, socket.MSG_WAITALL)
        delay = time.monotonic() - begin
        print("reply", response, delay, flush=True)
        if delay < 9:
            raise RuntimeError("test requires the delayed observation overlay")
        time.sleep(.2)
        sample("after", "blue" if response == b"A\x02" else "red")
        if response != (b"R\x02" if late else b"A\x02"):
            raise RuntimeError("wrong outcome for delayed observation")
        owner.close()
        drained(second)
        drained(first)
        sample("revoked", "garden")
        shutdown(host)
        return host
    if args.restart:
        with stalled(first):
            shutdown(host, args.restart == "abrupt")
            if owner.recv(1):
                raise RuntimeError("old grant emitted an event instead of EOF")
            owner.close()
            # The first attachment is suspended and the second still holds
            # its first frame. Listeners at both old names catch any reconnect.
            listeners = [publisher(1, "red").stdout, publisher(2, "blue").stdout]
            plain, window_id = start_host()
            sample("plain", "default")
            release(second)
        drained(first)
        drained(second)
        sample("after-drain", "default")
        shutdown(plain)

        owner, client, prefix, token = new_lease()
        host, window_id = start_host(client)
        fresh = publisher(1, "blue")
        if select.select([owner, fresh.stdout, *listeners], [], [], 2.5)[0]:
            raise RuntimeError("lease traffic without a fresh offer")
        sample("unoffered", "garden")
        offer(1, fresh)
        release(fresh)
        receipt(owner, b"A\x01")
        sample("fresh", "blue")
        owner.close()
        drained(fresh)
        sample("revoked", "garden")
        shutdown(host)
        if select.select(listeners, [], [], 0)[0]:
            raise RuntimeError("a retired endpoint received a connection")
        return host

    with stalled(first):
        receipt(owner, b"T\x01")
        sample("pending", "garden")
        release(second)
        receipt(owner, b"A\x02")
    drained(first)
    sample("replacement", "blue")

    late = publisher(3, "red")
    start = offer(3, late)
    receipt(owner, b"R\x03")
    if time.monotonic() - start < 7.9:
        raise RuntimeError("rejected before the first-image deadline")
    release(late)
    drained(late)
    rejected = publisher(3, "red")
    sample("late", "blue")
    with stalled(second):
        receipt(owner, b"T\x02")
    drained(second)
    restart = publisher(2, "red")
    if select.select([owner, restart.stdout, rejected.stdout], [], [], 2.5)[0]:
        raise RuntimeError("retired generation reattached or emitted another event")
    sample("retired", "garden")
    fourth = publisher(4, "red")
    offer(4, fourth)
    release(fourth)
    receipt(owner, b"A\x04")
    sample("fresh", "red")
    owner.close()
    drained(fourth)
    sample("revoked", "garden")
    if host.poll() is not None:
        raise RuntimeError("dashboard exited")
    return host


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    fault = parser.add_mutually_exclusive_group()
    fault.add_argument("--deferred", choices=("early", "late"))
    fault.add_argument("--restart", choices=("graceful", "abrupt"))
    fault.add_argument("--publisher-exit", choices=("event", "legacy"))
    parser.add_argument("binary", type=Path)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir()
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, ExitStack() as stack:
        host = run(args, Path(tmp), stack)
    if host.returncode:
        raise RuntimeError(f"dashboard shutdown failed with {host.returncode}")
