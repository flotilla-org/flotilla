#!/usr/bin/env python3
"""setup-fleet-host, and the staging lane's setup-host and setup-drydock over it: run as an operator
runs them, against stand-ins for the Docker Engine, systemd and SSH, and judged by the files left."""
import http.server
import json
import os
from pathlib import Path
import random
import re
import socketserver
import subprocess
import tempfile
import threading
import tomllib
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]
SETUP, LANE = SCRIPTS / "setup-fleet-host", SCRIPTS / "staging-lane"
IMAGE = "docker.io/library/debian@sha256:" + "a" * 64
FINGERPRINT = "3f" * 32
SECRET = "the-token-itself"
ROOTLESS = {"SecurityOptions": ["name=seccomp,profile=builtin", "name=rootless", "name=cgroupns"], "CgroupDriver": "systemd",
            "MemoryLimit": True, "CpuCfsQuota": True, "MemTotal": 16 << 30}
ROOTFUL = {**ROOTLESS, "SecurityOptions": ["name=seccomp,profile=builtin", "name=cgroupns"]}

# systemd: units take effect at daemon-reload; a slice without a unit file has no limit.
SYSTEMCTL = '''#!/usr/bin/env python3
import json, os, re, shutil, sys
from pathlib import Path
home, args = Path(os.environ["HOME"]), sys.argv[1:]
units = Path(os.environ.get("XDG_CONFIG_HOME") or home / ".config") / "systemd/user"
loaded = home / "loaded"
if "daemon-reload" in args:
    shutil.rmtree(loaded, ignore_errors=True)
    shutil.copytree(units, loaded) if units.exists() else None
elif "show" not in args:
    with open(home / "systemctl.log", "a") as log:
        log.write(" ".join(args) + "\\n")
elif "ExecStart" in args:
    # The user's systemd reads ~/.config, whatever a caller's XDG_CONFIG_HOME says.
    unit = home / ".config/systemd/user" / args[-1]
    print("ExecStart=" + "".join(f"{{ path=x ; argv[]={line} ; }}" for line in re.findall("ExecStart=(.*)", unit.read_text() if unit.exists() else "")))
elif "Id" in args:
    limits = json.loads((home / "limits.json").read_text())
    shown = [unit for unit in args if unit.endswith((".slice", ".service"))]
    print("\\n\\n".join(f"Id={unit}\\nMemoryMax={limits.get(re.sub('[0-9]+', 'UID', unit), 'infinity')}" for unit in shown))
else:
    where, says = (loaded, units) if "--user" in args else (home / "etc", home / "etc")
    unit = where / args[-1]
    text = unit.read_text() if unit.exists() else ""
    print("MemoryMax=" + (re.findall("MemoryMax=(.*)", text) or ["infinity"])[-1])
    print("FragmentPath=" + (str(says / args[-1]) if text else ""))
'''
# A box: a directory named by its address, with its own home and /proc, and sockets the engines
# here serve. `-L` gives the box's socket a name on this host, as OpenSSH's forward does, until `-O exit`.
SSH = '''#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path
args, boxes = sys.argv[1:], Path(os.environ["BOXES"])
at = next(i for i, arg in enumerate(args) if (boxes / arg).is_dir() and "/" not in arg)
box = boxes / args[at]
with open(boxes / "ssh.log", "a") as log:
    known = next(arg for arg in args if arg.startswith("UserKnownHostsFile=")).split("=", 1)[1]
    log.write(json.dumps({"args": args[:at + 1], "known_hosts": Path(known).read_text()}) + "\\n")
if "-O" in args:
    sys.exit(0)
if "-L" in args:
    local, remote = args[args.index("-L") + 1].split(":")
    sys.exit(os.symlink(remote, local))
env = {key: value for key, value in os.environ.items() if key != "XDG_CONFIG_HOME"}
command = " ".join(args[at + 1:]).replace("/proc/", f"{box}/proc/")
sys.exit(subprocess.run(["sh", "-c", command], env={**env, "HOME": str(box)}).returncode)
'''


class Engine(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    """A Docker Engine's API on a socket: its containers run their command here, on files that say
    what the engine's cgroups would."""
    daemon_threads = True

    def __init__(self, path, info, holds=True, start_error=None, pull_error=None):
        self.info, self.holds, self.start_error, self.pull_error = info, holds, start_error, pull_error
        self.images, self.containers, self.ran = set(), {}, []
        path.parent.mkdir(parents=True, exist_ok=True)
        super().__init__(str(path), Api)
        threading.Thread(target=self.serve_forever, kwargs={"poll_interval": 0.01}).start()

    def close(self):
        self.shutdown()
        self.server_close()

    def output(self, body):
        host = body["HostConfig"]
        with tempfile.TemporaryDirectory() as cgroup:
            Path(cgroup, "memory.max").write_text(f"{host['Memory']}\n" if self.holds else "max\n")
            Path(cgroup, "cpu.max").write_text(f"{host['NanoCpus'] // 10**4} 100000\n" if self.holds else "max 100000\n")
            command = [part.replace("/sys/fs/cgroup", cgroup) for part in body["Entrypoint"] + body["Cmd"]]
            return subprocess.run(command, capture_output=True).stdout


class Api(http.server.BaseHTTPRequestHandler):
    def address_string(self):
        return "engine"

    def log_message(self, *_):
        pass

    def answer(self, status, body=b""):
        body = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self):
        engine, body = self.server, json.loads(self.rfile.read(int(self.headers.get("Content-Length") or 0)) or "null")
        route = self.path.removeprefix("/v1.44")
        name = (re.findall(r"^/containers/([^/?]+)", route) or [None])[0]
        if route == "/info":
            self.answer(200, engine.info)
        elif route.startswith("/images/create"):
            engine.images.add(IMAGE)
            self.answer(200, b'{"status":"Pulling"}\r\n' + (json.dumps({"error": engine.pull_error}).encode() if engine.pull_error else b""))
        elif route.startswith("/images/"):
            self.answer(200 if engine.images else 404, {"message": "No such image"})
        elif route.startswith("/containers/create"):
            engine.containers[route.split("name=")[1]] = body
            self.answer(201, {"Id": "c1", "Warnings": []})
        elif name not in engine.containers:
            self.answer(404, {"message": f"No such container: {name}"})
        elif self.command == "DELETE":
            del engine.containers[name]
            self.answer(204)
        elif route.endswith("/start"):
            engine.ran.append(engine.containers[name])
            self.answer(500, {"message": engine.start_error}) if engine.start_error else self.answer(204)
        elif route.endswith("/wait"):
            self.answer(200, {"StatusCode": 0})
        else:
            self.answer(200, engine.output(engine.containers[name]))

    do_GET = do_POST = do_DELETE = handle_any


class Drydockd(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    """The running drydockd's API socket: its hello, saying of its publication `stands`."""
    daemon_threads = True

    class Hello(Api):
        def do_GET(self):
            hello = {"protocol_version": "x", "host_version": "x", "loadable_modules": []}
            stands = self.server.stands
            self.answer(200, {**hello, "publication": stands} if stands else hello)

    def __init__(self, path):
        self.stands = None
        path.parent.mkdir(parents=True, exist_ok=True)
        super().__init__(str(path), self.Hello)
        threading.Thread(target=self.serve_forever, kwargs={"poll_interval": 0.01}).start()

    close = Engine.close


def toml(value):
    """A description as TOML, every table inline."""
    if isinstance(value, dict):
        return "{" + ", ".join(f"{json.dumps(k)} = {toml(v)}" for k, v in value.items()) + "}"
    if isinstance(value, list):
        return "[" + ", ".join(map(toml, value)) + "]"
    return json.dumps(value)


class Host(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.config, self.boxes, self.runtime = self.home / ".config", self.home / "boxes", self.home / "run"
        self.boxes.mkdir()
        self.runtime.mkdir()
        (self.home / "bin").mkdir()
        for name, text in (("systemctl", SYSTEMCTL), ("ssh", SSH)):
            (self.home / "bin" / name).write_text(text)
            (self.home / "bin" / name).chmod(0o755)
        self.token = self.home / "token"
        self.token.write_text(SECRET)
        self.token.chmod(0o600)
        self.daemon_toml, self.follow_json = self.config / "flotilla/daemon.toml", self.config / "flotilla/fleet-follow.json"
        self.drydock_toml = self.config / "drydock/drydock.toml"
        self.engines = []

    def engine(self, path=None, info=ROOTLESS, **how):
        engine = Engine(path or self.runtime / "docker.sock", info, **how)
        self.engines.append(engine)
        self.addCleanup(engine.close)
        return engine

    def live_drydockd(self):
        """This user's drydockd service, as fleet-install writes it, on ~/.config."""
        unit = self.home / ".config/systemd/user/drydockd.service"
        unit.parent.mkdir(parents=True, exist_ok=True)
        unit.write_text(f"[Service]\nExecStart=/opt/drydockd --config={self.home}/.config/drydock/drydock.toml --socket={self.home}/drydock.sock\n")

    def reloads(self):
        log = self.home / "systemctl.log"
        return log.read_text().count("try-reload-or-restart drydockd.service") if log.exists() else 0

    def box(self, name, memory_gib=16, limits=None, **engine):
        home = self.boxes / name
        (home / "proc/sys/kernel/random").mkdir(parents=True)
        (home / "proc/sys/kernel/random/boot_id").write_text(f"boot-of-{name}\n")
        (home / "proc/meminfo").write_text(f"MemTotal:       {memory_gib << 20} kB\nMemFree: 1 kB\n")
        (home / "limits.json").write_text(json.dumps(limits or {}))
        self.engine(home / "docker.sock", **engine)
        return home

    def run_script(self, *command, text=None):
        env = {"PATH": f"{self.home}/bin:/usr/bin:/bin", "HOME": str(self.home), "XDG_CONFIG_HOME": str(self.config),
               "XDG_RUNTIME_DIR": str(self.runtime), "BOXES": str(self.boxes)}
        done = subprocess.run(list(map(str, command)), input=text, capture_output=True, text=True, env=env, timeout=60)
        # Whatever happened, no token is shown or copied and no container is left.
        self.assertNotIn(SECRET, done.stdout + done.stderr)
        self.assertEqual([path for path in self.files() if SECRET in path.read_text()], [])
        self.assertEqual([engine.containers for engine in self.engines if engine.containers], [])
        return done

    def files(self):
        """Every file under the configuration of this host and of its boxes, and when it was written."""
        roots = [self.config, *(box / ".config" for box in self.boxes.iterdir()), self.home / "staging-lane"]
        return {path: path.stat().st_mtime_ns for root in roots for path in root.rglob("*") if path.is_file()}

    def setup(self, description, *arguments):
        return self.run_script(SETUP, "-", *arguments, text="".join(f"{key} = {toml(value)}\n" for key, value in description.items()))

    def accept(self, description, *arguments):
        done = self.setup(description, *arguments)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout

    def refuse(self, description, *stated, arguments=()):
        """Refused with `stated`, and no file changed."""
        before = self.files()
        done = self.setup(description, *arguments)
        self.assertNotEqual(done.returncode, 0, done.stdout)
        for part in stated:
            self.assertIn(part, done.stderr)
        self.assertEqual(self.files(), before)

    def host(self, **more):
        return {"fleet": "rehearsal", "host_name": "rehearsal-b5", "providers": "real",
                "follower": {"source": "flotilla.work", "source_url": "https://api.flotilla.work/i/rehearsal", "source_token_file": str(self.token)},
                **more}

    def engine_entry(self, **more):
        return {"mode": "rootless", "socket": str(self.runtime / "docker.sock"), "image": IMAGE, "cpus": 2, "memory": "4GiB", "egress": "open", **more}

    def box_entry(self, name, **more):
        return {"address": name, "port": 2222, "user": "crew", "host_key": f"ssh-ed25519 AAAA{name.replace('-', '')}", "identity_file": str(self.token),
                "image": IMAGE, "cpus": 1, "memory": "1GiB", "egress": "open", **more}

    def boxed(self, *names, **more):
        return {"box": {name: self.box_entry(name) for name in names},
                "engine": {f"{name}-docker": self.engine_entry(box=name, socket=str(self.boxes / name / "docker.sock"), **more) for name in names}}


class SetupFleetHost(Host):
    # Everything the description states reaches the file its reader reads it from, and no more.
    def test_a_described_host_is_written(self):
        self.engine()
        relay = {"endpoint": "https://api.flotilla.work", "install_id": "rehearsal", "consumer_token_file": str(self.token)}
        publication = {"audience": [FINGERPRINT], "scope": "drydock:rehearsal", "name": "drydock/api"}
        output = self.accept(self.host(relay=relay, tracing={"endpoint": "http://127.0.0.1:4318/v1/traces"}, metrics={"listen": "127.0.0.1:7878"},
                                       drydockd={"engine": {"b5-docker": self.engine_entry()}, "publication": publication}))
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text()), {
            "fleet": "rehearsal", "machine_id": "rehearsal-b5", "host_name": "rehearsal-b5", "relay": relay,
            "tracing": {"endpoint": "http://127.0.0.1:4318/v1/traces"}, "http": {"listen": "127.0.0.1:7878", "metrics": True},
            "drydock": {"drydockd": [{"socket": f"{self.config}/drydock/run/drydock.sock", "publication": {"scope": "drydock:rehearsal", "name": "drydock/api"}}]}})
        self.assertEqual(json.loads(self.follow_json.read_text()),
                         {"source_url": "https://api.flotilla.work/i/rehearsal", "source_token_file": str(self.token)})
        # No setting that was not asked for: an older drydockd refuses a key it does not know.
        self.assertEqual(tomllib.loads(self.drydock_toml.read_text()), {
            "publication": publication,
            "providers": {"b5-docker": {"module": "docker_engine", "image": IMAGE, "size": {"cpus": 2, "memory": "4GiB"}, "egress": "open",
                                        "settings": {"endpoint": f"unix://{self.runtime}/docker.sock"}}}})
        self.assertIn("held to 16 GiB in all: this whole machine's memory", output)

    # A required value that is missing is refused by its name, and nothing is written.
    def test_each_missing_value_is_refused_by_name(self):
        self.box("b3")
        full = self.host(relay={"endpoint": "https://r.example", "install_id": "i", "consumer_token_file": str(self.token)},
                         tracing={"endpoint": "https://t.example/v1/traces"}, metrics={"listen": "127.0.0.1:1"},
                         drydockd={**self.boxed("b3", slice="crews.slice", slice_memory_max="4GiB"),
                                   "publication": {"audience": [FINGERPRINT], "scope": "s", "name": "n"}})
        # Not required, or (an engine's box) refused by another name.
        skipped = {("relay",), ("tracing",), ("metrics",), ("drydockd",), ("drydockd", "publication"), ("drydockd", "publication", "scope"),
                   ("drydockd", "box"),
                   ("drydockd", "engine", "b3-docker", "box")}

        def paths(table, at=()):
            for key, value in table.items():
                yield (*at, key)
                if isinstance(value, dict):
                    yield from paths(value, (*at, key))
        for path in paths(full):
            if path in skipped or path[-1] in ("b3", "b3-docker"):
                continue
            description = json.loads(json.dumps(full))
            table = description
            for key in path[:-1]:
                table = table[key]
            del table[path[-1]]
            with self.subTest(".".join(path)):
                self.refuse(description, ".".join(path) + " is missing")
        for source, value in (("forgejo", "package_owner"), ("directory", "source_dir")):
            self.refuse(self.host(follower={"source": source}), f"follower.{value} is missing")
        self.refuse({**full, "surprise": 1}, "unknown: surprise")

    # A second run with the same description touches no file, whatever the description. Drawn: every
    # source, optional table and engine setting, dummy and real, with and without boxes.
    def test_rerunning_changes_nothing(self):
        self.engine()
        self.box("b1")
        self.box("b2")
        for seed in range(12):
            draw = random.Random(seed)
            fleet = f"fleet-{seed}"
            follower = draw.choice([{"source": "forgejo", "package_owner": "lab"}, {"source": "directory", "source_dir": f"{self.home}/source"},
                                    self.host()["follower"]])
            if draw.random() < 0.5:
                follower = {**follower, "after_install": '/bin/say "hi" \\'}
            description = self.host(fleet=fleet, follower=follower)
            if draw.random() < 0.5:
                description |= {"providers": "dummy", "dummy_fleet": {"agent": {"turn_delay_ms": 5}, "vcs": {"dirty_rate": 0.5}},
                                "forge_overrides": {"https://forge.dummy.invalid": {"provider": "forgejo"}}}
            if draw.random() < 0.5:
                description["tracing"] = {"endpoint": "https://t.example/v1/traces"}
            settings = {"cpu_shares": 512} if draw.random() < 0.5 else {}
            settings |= {"overcommit": True} if draw.random() < 0.5 else {}
            settings |= {"slice": f"crews{seed}.slice", "slice_memory_max": "3GiB"} if draw.random() < 0.6 else {}
            machines = draw.choice([None, {"engine": {"here": self.engine_entry(**settings)}}, self.boxed("b1", "b2", **settings)])
            if machines:
                description["drydockd"] = machines
            with self.subTest(seed=seed, description=description):
                self.accept(description)
                before = self.files()
                self.assertIn("nothing to change", self.accept(description))
                self.assertEqual(self.files(), before)
                if machines:
                    self.accept({"fleet": fleet, "drydockd": machines}, "--drydockd-only")
                    self.assertEqual(self.files(), before)
            for path in before:
                path.unlink()

    # An engine that cannot do what drydock needs of it is refused, with its own words.
    def test_an_engine_that_does_not_hold_limits_is_refused(self):
        cases = [
            ("rootless", ROOTFUL, {}, "it is not rootless"),
            ("rootful", ROOTLESS, {}, "it is not rootful"),
            ("rootless", {**ROOTLESS, "CgroupDriver": "cgroupfs"}, {}, "cgroup driver is cgroupfs"),
            ("rootless", {**ROOTLESS, "MemoryLimit": False}, {}, "MemoryLimit"),
            ("rootless", ROOTLESS, {"holds": False}, "the container read max max 100000"),
            # b0, 2026-12-22: /info is right and nothing starts.
            ("rootless", ROOTLESS, {"start_error": "runc: Interactive authentication required"}, "runc: Interactive authentication required"),
            ("rootless", ROOTLESS, {"pull_error": "manifest unknown"}, "manifest unknown"),
        ]
        for number, (mode, info, how, stated) in enumerate(cases):
            with self.subTest(stated):
                engine = self.engine(self.runtime / f"{number}.sock", info, **how)
                self.refuse(self.host(drydockd={"engine": {"e": self.engine_entry(mode=mode, socket=engine.server_address)}}), stated)
        self.refuse(self.host(drydockd={"engine": {"e": self.engine_entry(socket="/nowhere.sock")}}), "no Docker Engine answers")

    # Each box is an ssh_host instance reached with its own keys alone, its engine names it as
    # parent, and grants are held to the box user's limit rather than to the machine's memory.
    def test_boxes_hold_their_engines_to_the_users_limit(self):
        self.box("b3", 16, {"user-UID.slice": 13 << 30, "user.slice": 14 << 30})
        self.box("b4", 8)
        output = self.accept(self.host(drydockd=self.boxed("b3", "b4")))
        providers = tomllib.loads(self.drydock_toml.read_text())["providers"]
        self.assertEqual(providers["b3"]["module"], "ssh_host")
        self.assertEqual(providers["b3"]["settings"], {"address": "b3", "port": 2222, "user": "crew", "host_key": "ssh-ed25519 AAAAb3", "identity_file": str(self.token)})
        self.assertEqual(providers["b3-docker"]["parent"], {"instance": "b3", "endpoint": {"unix": str(self.boxes / "b3/docker.sock")}})
        self.assertNotIn("settings", providers["b3-docker"])
        for name, figure in (("b3", "13 GiB in all"), ("b3-docker", "13 GiB in all"), ("b4", "8 GiB in all"), ("b4-docker", "8 GiB in all")):
            self.assertRegex(output, rf"(?m)^setup-fleet-host: {name}: provisions are held to {figure}")
        calls = [json.loads(line) for line in (self.boxes / "ssh.log").read_text().splitlines()]
        masters = {flag: sorted(call["args"][call["args"].index("-S") + 1] for call in calls if flag in call["args"]) for flag in ("-M", "exit")}
        self.assertEqual(len(masters["-M"]), 2)
        self.assertEqual(masters["exit"], masters["-M"], "a forward was left open")
        for call in calls:
            self.assertEqual(call["known_hosts"], f"box ssh-ed25519 AAAA{call['args'][-1]}\n")
            for option in ("/dev/null", "StrictHostKeyChecking=yes", "IdentityAgent=none", "2222", "crew", str(self.token)):
                self.assertIn(option, call["args"])

    # drydockd counts each parentless instance as a machine: one machine named twice would be handed out twice.
    def test_one_machine_named_twice_is_refused(self):
        self.box("b3")
        self.box("b3-again")
        (self.boxes / "b3-again/proc/sys/kernel/random/boot_id").write_text("boot-of-b3\n")
        self.refuse(self.host(drydockd=self.boxed("b3", "b3-again")), "b3 and b3-again are on one machine")
        self.engine()
        self.refuse(self.host(drydockd={"engine": {"one": self.engine_entry(), "two": self.engine_entry()}}), "one and two are on one machine")

    # A slice always has the limit it was given: the script writes a rootless engine's unit where
    # the engine is, and only checks a rootful one's.
    def test_a_slice_has_its_limit(self):
        crews = {"slice": "crews.slice", "slice_memory_max": "12GiB"}
        engine = self.engine()
        home = self.box("b3")
        output = self.accept(self.host(drydockd={"engine": {"here": self.engine_entry(**crews)}}))
        self.assertIn("MemoryMax=12884901888", (self.config / "systemd/user/crews.slice").read_text())
        self.assertEqual(engine.ran[-1]["HostConfig"]["CgroupParent"], "crews.slice")
        # The slice does not lower what drydock grants, and the output does not say it does.
        self.assertIn("held to 16 GiB in all", output)
        self.assertIn("does not change what is granted", output)
        boxed = self.boxed("b3", **crews)
        boxed["engine"]["here"] = self.engine_entry(**crews)
        self.accept(self.host(drydockd=boxed))
        self.assertIn("MemoryMax=12884901888", (home / ".config/systemd/user/crews.slice").read_text())

        rootful = self.engine(self.runtime / "rootful.sock", ROOTFUL)
        description = self.host(drydockd={"engine": {"here": self.engine_entry(mode="rootful", socket=rootful.server_address, **crews)}})
        self.drydock_toml.unlink()
        self.refuse(description, "crews.slice must be root's unit with MemoryMax=12884901888", "no unit file")
        (self.home / "etc").mkdir()
        (self.home / "etc/crews.slice").write_text("[Slice]\nMemoryMax=1024\n")
        self.refuse(description, "says MemoryMax=1024")
        (self.home / "etc/crews.slice").write_text("[Slice]\nMemoryMax=12884901888\n")
        self.accept(description)
        self.assertEqual(rootful.ran[-1]["HostConfig"]["CgroupParent"], "crews.slice")

    # A file someone else wrote, or this script wrote for another fleet, is named and left alone.
    def test_files_in_the_way_are_named_and_left(self):
        self.engine()
        crews = {"slice": "crews.slice", "slice_memory_max": "1GiB"}
        description = self.host(follower={"source": "forgejo", "package_owner": "lab"}, drydockd={"engine": {"here": self.engine_entry(**crews)}})
        drop_ins = self.config / "systemd/user/fleet-follow.service.d"
        for path, text in [(self.daemon_toml, 'fleet = "staging"\n'), (self.drydock_toml, "[providers]\n"), (self.follow_json, '{"after_install": "/x"}'),
                           (self.config / "systemd/user/crews.slice", "[Slice]\n"), (drop_ins / "setup-fleet-host.conf", "[Service]\n"),
                           (drop_ins / "staging-lane.conf", '[Service]\nEnvironment="FLEET_INSTALL_OWNER=lab-staging"\n')]:
            with self.subTest(path.name):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
                self.refuse(description, f"{path} is in the way")
                path.unlink()
        self.accept(description)
        for path in (self.daemon_toml, self.follow_json, drop_ins / "setup-fleet-host.conf", self.drydock_toml):
            with self.subTest(f"{path.name} of another fleet"):
                others = {**description, "fleet": "another", "follower": self.host()["follower"], "tracing": {"endpoint": "https://t.example"}}
                others["drydockd"] = {"engine": {"here": self.engine_entry(cpu_shares=2)}}
                self.refuse(others, f"{path} is in the way")
                path.unlink()

    # The user has one drydockd, on ~/.config. A run that writes elsewhere, for a second fleet or to
    # look at the result, leaves it alone; one that writes its configuration reloads it.
    def test_only_the_drydockd_whose_configuration_was_written_is_reloaded(self):
        self.engine()
        self.live_drydockd()
        description = self.host(drydockd={"engine": {"here": self.engine_entry()}})
        self.config = self.home / "scratch"
        self.accept(description)
        self.assertTrue((self.config / "drydock/drydock.toml").exists())
        self.assertEqual(self.reloads(), 0)
        self.config = self.home / ".config"
        self.accept(description)
        self.assertEqual(self.reloads(), 1)
        self.accept(description)
        self.assertEqual(self.reloads(), 1)

    # #5445: a publication without a scope is the Tender instance's own, which only Tender knows: it
    # stays absent in both files, for drydockd and flotillad to ask.
    def test_a_publication_without_a_scope_stays_without_one(self):
        self.engine()
        self.accept(self.host(drydockd={"engine": {"here": self.engine_entry()}, "publication": {"audience": [FINGERPRINT], "name": "drydock/api"}}))
        self.assertEqual(tomllib.loads(self.drydock_toml.read_text())["publication"], {"audience": [FINGERPRINT], "name": "drydock/api"})
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["drydock"]["drydockd"][0]["publication"], {"name": "drydock/api"})

    # #5445: a publication Tender refuses leaves everything on this machine working and every other
    # home without this drydockd. --check says so, by its scope and with Tender's reason; whenever it
    # cannot tell that the described publication is live it fails, and it never writes.
    def test_check_reports_a_publication_that_is_not_live(self):
        engine = self.engine()
        scoped = {"audience": [FINGERPRINT], "scope": "drydock:rehearsal", "name": "drydock/api"}
        own = {"audience": [FINGERPRINT], "name": "drydock/api"}

        def described(publication):
            return self.host(drydockd={"engine": {"here": self.engine_entry()}, "publication": publication})
        self.refuse(described(scoped), str(self.daemon_toml), str(self.drydock_toml), "is not as described", arguments=["--check"])
        tender = f"tender/{FINGERPRINT}"
        refusal = {"state": "failed", "reason": "403 Forbidden denied: Denied"}
        for publication, scope, live in ((scoped, "drydock:rehearsal", {"scope": "drydock:rehearsal"}), (own, "its Tender instance's own scope", {"scope": tender})):
            self.config = self.home / scope.split()[0].replace(":", "-")
            self.accept(described(publication))
            ran = len(engine.ran)
            self.refuse(described(publication), scope, "no drydockd answers", arguments=["--check"])
            drydockd = Drydockd(self.config / "drydock/run/drydock.sock")
            self.addCleanup(drydockd.close)
            stale = {"scope": tender if publication is scoped else "drydock:rehearsal"}
            for stands, stated in ((None, "names no publication"), ({**live, "state": "pending"}, "check again"), ({**live, **refusal}, refusal["reason"]),
                                   ({**stale, "state": "published"}, "has not read"), ({**live, "name": "other", "state": "published"}, "has not read")):
                with self.subTest(scope=scope, stands=stands):
                    drydockd.stands = stands and {"name": "drydock/api", **stands}
                    self.refuse(described(publication), scope, stated, arguments=["--check"])
            drydockd.stands = {"name": "drydock/api", **live, "state": "published"}
            before = self.files()
            self.assertIn(live["scope"], self.accept(described(publication), "--check"))
            self.assertEqual((self.files(), len(engine.ran)), (before, ran))

    # A host described as taking no crews says so in daemon.toml, and --check tells the two apart
    # both ways; described without it again, the key goes.
    def test_a_host_is_closed_to_crews_as_described(self):
        self.accept(self.host())
        self.assertNotIn("takes_crews", tomllib.loads(self.daemon_toml.read_text()))
        for described, other in ((self.host(takes_crews=False), self.host()), (self.host(), self.host(takes_crews=False))):
            self.refuse(described, f"{self.daemon_toml} is not as described", arguments=("--check",))
            self.accept(described)
            self.accept(described, "--check")
            self.assertEqual(tomllib.loads(self.daemon_toml.read_text()).get("takes_crews"), described.get("takes_crews"))
            self.refuse(other, f"{self.daemon_toml} is not as described", arguments=("--check",))
        self.refuse(self.host(takes_crews="no"), "takes_crews must be a bool")

    # What the operator adds beside the script's tables survives a change of description; an
    # instance that would go is refused, since environments may still be on it.
    def test_a_described_charter_binding_is_written(self):
        relay = {"endpoint": "https://r.example", "install_id": "i", "consumer_token_file": str(self.token)}
        manifests = {"dir": f"{self.home}/charter", "source": "https://github.com/acme/fleet", "reconciler_root": "rehearsal-b5",
                     "git_credential": "flotilla-work",
                     "binding": {"kind": "repository", "repo": "https://github.com/acme/fleet", "branch": "main", "path": "fleet"}}
        described = self.host(relay=relay, manifests=manifests)
        self.accept(described)
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["manifests"], manifests)
        written = self.files()
        self.accept(described)
        self.assertEqual(self.files(), written)
        # Without the setting, none is written; without the table, what is there stays.
        own = {key: value for key, value in manifests.items() if key != "git_credential"}
        own["binding"] = {"kind": "local_directory", "directory": f"{self.home}/fleet"}
        self.accept(self.host(manifests=own))
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["manifests"], own)
        self.accept(self.host())
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["manifests"], own)
        # What flotillad would refuse to start with is refused here, and a password is not repeated.
        self.refuse(self.host(manifests=manifests), "relay is missing")
        for repo in ("https://forge.example/acme/fleet", "git@github.com:acme/fleet.git", f"https://me:{SECRET}@github.com/acme/fleet"):
            self.refuse(self.host(relay=relay, manifests={**manifests, "binding": {**manifests["binding"], "repo": repo}}), "manifests.binding.repo")
        self.refuse(self.host(relay=relay, manifests={**manifests, "binding": own["binding"]}), "manifests.git_credential")
        self.refuse(self.host(relay=relay, manifests={**manifests, "git_credential": "app"}), "manifests.git_credential")
        self.refuse(self.host(relay=relay, manifests={**manifests, "root": "x"}), "manifests.root")

    def test_tables_it_does_not_manage_stay(self):
        self.engine()
        description = self.host(relay={"endpoint": "https://r.example", "install_id": "i", "consumer_token_file": str(self.token)},
                                drydockd={"engine": {"here": self.engine_entry()}})
        self.accept(description)
        for path, text in ((self.daemon_toml, '\n[manifests]\nroot = "x"\n[drydock.provider.here]\nlab_reach = { hostname = "h", port = 1 }\n'),
                           (self.drydock_toml, '\n[registries.r]\nrepository = "h/p"\n')):
            path.write_text(path.read_text() + text)
        del description["relay"]
        description["drydockd"]["engine"]["here"]["cpu_shares"] = 256
        self.accept(description)
        daemon, drydock = tomllib.loads(self.daemon_toml.read_text()), tomllib.loads(self.drydock_toml.read_text())
        self.assertNotIn("relay", daemon)
        self.assertEqual((daemon["manifests"], daemon["drydock"]["provider"]["here"]["lab_reach"]["port"]), ({"root": "x"}, 1))
        self.assertEqual((drydock["registries"], drydock["providers"]["here"]["settings"]["cpu_shares"]), ({"r": {"repository": "h/p"}}, 256))
        self.refuse({**description, "drydockd": {"engine": {"renamed": self.engine_entry()}}}, "[providers.here]")


class StagingLane(Host):
    def lane(self, *arguments):
        done = self.run_script(LANE / "setup-host", "--name", "staging-b3", "--peer", "b5", *arguments)
        self.assertEqual(done.returncode, 0, done.stderr)

    def shared(self):
        return ["--seed", "--shared-forge", "https://fake.example/dummy", "--shared-forge-token", str(self.token)]

    # The lane's host is a dummy one of fleet staging, whose follower runs the scenario, with this
    # user's engine as its one drydock instance; the lane keeps only its own settings itself.
    def test_lane_host(self):
        self.engine()
        self.lane(*self.shared(), "--package-owner", "lab-staging")
        forge = {"endpoint_url": "https://fake.example/dummy", "token_path": str(self.token)}
        daemon = tomllib.loads(self.daemon_toml.read_text())
        self.assertEqual(daemon["dummy_fleet"], {"agent": {"turn_delay_ms": 2000}, "terminal": {"runtime_root": f"{self.home}/staging-lane/cleat-rt"},
                                                 "shared_forge": {"service_url": "https://forge.dummy.invalid", "kind": "forgejo", **forge}})
        self.assertEqual(daemon["forge_overrides"], {"https://forge.dummy.invalid": {"provider": "forgejo", **forge}})
        self.assertEqual((daemon["fleet"], daemon["host_name"]), ("staging", "staging-b3"))
        self.assertEqual(json.loads(self.follow_json.read_text()), {"after_install": f"{self.home}/staging-lane/bin/after-install"})
        self.assertIn("FLEET_INSTALL_OWNER=lab-staging", (self.config / "systemd/user/fleet-follow.service.d/setup-fleet-host.conf").read_text())
        self.assertEqual(list(tomllib.loads(self.drydock_toml.read_text())["providers"]), ["staging-b3-docker"])
        self.assertEqual(json.loads((self.home / "staging-lane/lane.json").read_text()),
                         {"name": "staging-b3", "peer": "b5", "seed": True, "crews": "staging-b3", "shared_forge": forge})
        before = self.files()
        self.lane(*self.shared(), "--package-owner", "lab-staging")
        self.assertEqual(self.files(), before)

        # Following a directory instead, and back.
        source = self.home / "source"
        self.lane(*self.shared(), "--source-dir", str(source))
        self.assertEqual(json.loads(self.follow_json.read_text())["source_dir"], str(source))
        self.assertTrue((source / "channels").is_dir())
        self.assertFalse((self.config / "systemd/user/fleet-follow.service.d/setup-fleet-host.conf").exists())

    # `publish` runs setup-drydock on b3 and b5, whose files the lane's scripts wrote before
    # setup-fleet-host did: they say what is wanted, so they stay as they are and drydockd is not
    # reloaded. Once the instance changes, drydockd is.
    def test_publish_on_a_host_set_up_before(self):
        self.engine()
        instance = subprocess.run([LANE / "setup-drydock", "--describe", "staging-b3"], capture_output=True, text=True, check=True).stdout
        image = tomllib.loads(instance)["drydockd"]["engine"]["staging-b3-docker"]["image"]
        self.drydock_toml.parent.mkdir(parents=True)
        self.drydock_toml.write_text(f"""# managed by the staging lane (scripts/staging-lane/setup-drydock)
[providers.staging-b3-docker]
module = "docker_engine"
image = "{image}"
size = {{ cpus = 1, memory = "1GiB" }}
egress = "open"

[providers.staging-b3-docker.settings]
endpoint = "unix://{self.runtime}/docker.sock"
""")
        self.daemon_toml.parent.mkdir(parents=True)
        self.daemon_toml.write_text('# managed by the staging lane (scripts/staging-lane/setup-host)\nfleet = "staging"\nmachine_id = "staging-b3"\n[dummy_fleet]\n'
                                    f'[[drydock.drydockd]]\nsocket = "{self.config}/drydock/run/drydock.sock"\n')
        (self.home / "staging-lane").mkdir()
        (self.home / "staging-lane/lane.json").write_text('{"name": "staging-b3", "peer": "b5"}')
        self.live_drydockd()
        before = self.files()
        done = self.run_script(LANE / "setup-drydock")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files(), before)
        self.assertEqual(self.reloads(), 0)

        self.drydock_toml.unlink()
        self.assertEqual(self.run_script(LANE / "setup-drydock").returncode, 0)
        self.assertEqual(self.reloads(), 1)
        self.daemon_toml.write_text('fleet = "staging"\n')
        done = self.run_script(LANE / "setup-drydock")
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("set up the whole host first", done.stderr)

    # b3 and b5 before their move (#5278): fleet-install had named them `lab`. Both of the lane's
    # scripts refuse, naming the file, and change nothing. With the files moved aside, as
    # docs/staging-lane.md says, the host is written as one of staging, and publish's step passes.
    def test_a_host_named_lab_is_refused_until_its_files_are_moved_aside(self):
        self.engine()
        self.lane(*self.shared())
        for path in (self.daemon_toml, self.drydock_toml):
            path.write_text(path.read_text().replace("staging\n", "lab\n").replace('fleet = "staging"', 'fleet = "lab"'))
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["fleet"], "lab")
        before = self.files()
        setup_host = (LANE / "setup-host", "--name", "staging-b3", "--peer", "b5", *self.shared())
        for command, stated in ((setup_host, f"{self.daemon_toml} is in the way"), ((LANE / "setup-drydock",), f"{self.daemon_toml} does not name fleet staging")):
            done = self.run_script(*command)
            self.assertNotEqual(done.returncode, 0, done.stdout)
            self.assertIn(stated, done.stderr)
            self.assertEqual(self.files(), before)
        for path in (self.daemon_toml, self.drydock_toml):
            path.rename(self.home / path.name)
        self.lane(*self.shared())
        self.assertEqual(tomllib.loads(self.daemon_toml.read_text())["fleet"], "staging")
        done = self.run_script(LANE / "setup-drydock")
        self.assertEqual(done.returncode, 0, done.stderr)

    # What publish copies to a lane host is enough there: the scripts find setup-fleet-host beside the installer.
    def test_scripts_run_from_the_lane_hosts_layout(self):
        self.engine()
        installed = self.home / "staging-lane/bin"
        (installed / "installer").mkdir(parents=True)
        for name in ("setup-host", "setup-drydock"):
            (installed / name).write_bytes((LANE / name).read_bytes())
            (installed / name).chmod(0o755)
        for path in (SETUP, SCRIPTS.parent / "ci/fleet-candidates/generation_validation.py"):
            (installed / "installer" / path.name).write_bytes(path.read_bytes())
        (installed / "installer/setup-fleet-host").chmod(0o755)
        done = self.run_script(installed / "setup-host", "--name", "staging-b5", "--peer", "b3", "--crews-on", "staging-b3")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("staging-b5-docker", self.drydock_toml.read_text())


if __name__ == "__main__":
    unittest.main()
