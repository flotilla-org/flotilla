"""Drive only a disposable Wheelhouse dashboard. Use with replay_metal and replay_stall."""
import json
import os
import subprocess
import sys
from pathlib import Path
import time
from contextlib import contextmanager
from email import policy
from email.parser import BytesParser


sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "wheelhouse/tools"))
import workspace_seed


def request(sock, route, payload=None):
    cmd = ["curl", "-fs", "-i", "--max-time", "6", "--unix-socket", str(sock)]
    if payload:
        cmd += ["-H", "Content-Type: application/json", "-d", json.dumps(payload)]
    raw = subprocess.check_output([*cmd, "http://wheelhouse/v1/" + route])
    return BytesParser(policy=policy.default).parsebytes(raw.split(b"\r\n", 1)[1])


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


@contextmanager
def window(binary, folder, mode, log, *, flags=(), owner, token, ids):
    sock = folder / "listen"
    env = {k: v for k, v in os.environ.items() if not k.startswith("WH_AMBIENT_")}
    env.update(WHEELHOUSE_AMBIENT=mode, WH_AMBIENT_OWNER_FD=str(owner.fileno()),
               WH_AMBIENT_METAL_TOKEN=token, WH_AMBIENT_METAL_IDS=ids)
    args = [binary, f"--automation_socket:{sock}", *flags]
    args.extend(f"--{key}:{folder / key}" for key in ("user", "project", "dashboard"))
    with subprocess.Popen(args, env=env, stdout=log, stderr=log, pass_fds=(owner.fileno(),)) as host:
        owner.close()
        try:
            deadline = time.monotonic() + 12
            while not sock.exists() and host.poll() is None and time.monotonic() < deadline:
                time.sleep(0.02)
            while host.poll() is None and time.monotonic() < deadline:
                tree = request(sock, "observed/placement")
                nodes = json.loads(tree.get_payload(decode=True))["nodes"]
                if nodes and any(n["kind"] == "view" and "selected" in n.get("state", ())
                                 for n in walk(nodes[0])):
                    yield sock, nodes[0], host
                    return
                time.sleep(.02)
            raise RuntimeError("Wheelhouse did not open the seeded workspace")
        finally:
            host.terminate()
            try:
                host.wait(8)
            except subprocess.TimeoutExpired:
                host.kill()
                raise
            if host.returncode:
                raise RuntimeError(f"Wheelhouse exited with {host.returncode}")


def seed(folder):
    dashboard = folder / "dashboard"
    slot = {"content": {"Local": {"Url": {"url": "wheelhouse:getting_started"}}}, "presentation": "getting_started"}
    workspace_seed.seed(dashboard, folder / "presentation/test.wheelhouse", [slot], label="Loom")
    (dashboard / "id").write_text("test")
    (folder / "user").write_text("// uishell 0.1.0 user file\n\ninactive_panel_dim: 0\n")


def stats(proc):
    cpu, rss = subprocess.check_output(["ps", "-o", "time=,rss=", "-p", str(proc.pid)]).split()
    minutes, seconds = cpu.split(b":")
    return float(minutes) * 60 + float(seconds), int(rss) // 1024


def red_minus_green(image):
    # Sample above the Welcome logo and right of the sidebar in the
    # seeded 900 × 600 window. This discriminates fixtures, not releases or fidelity.
    rgb = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", str(image),
        "-vf", "crop=iw*.60:ih*.26:iw*.36:ih*.08,scale=80:60:flags=area", "-f", "rawvideo",
        "-pix_fmt", "rgb24", "-",
    ])
    return (sum(rgb[0::3]) - sum(rgb[1::3])) / (80 * 60)


def sample(dashboard, output, label, garden=False):
    sock, root, host = dashboard
    response = request(sock, "observed/image?max=1152&id=" + root["id"])
    image = output / (label + ".png")
    image.write_bytes(next(response.iter_parts()).get_payload(decode=True))
    delta = red_minus_green(image)
    print(host.pid, label, round(delta, 2), flush=True)
    if not (delta < -3 if garden else delta > 1):
        raise RuntimeError(f"unexpected scene during {label}")
    return image


def expect(owner, kind, generation):
    data = bytearray()
    while len(data) < 2:
        part = owner.recv(2-len(data))
        if not part:
            raise EOFError("lease closed mid-event")
        data.extend(part)
    print("event", chr(data[0]), data[1], flush=True)
    if data != kind.encode() + bytes([generation]):
        raise RuntimeError(f"expected {kind} for generation {generation}")


def offer(control, generation, success=True):
    start = time.monotonic()
    control.sendall(bytes([generation]))
    expect(control, 'A' if success else 'R', generation)
    print("offer ms", generation, round(1000 * (time.monotonic() - start), 2), flush=True)
