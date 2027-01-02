"""Run a Durable Object in workerd, Cloudflare's local runtime, for a test. It needs no network."""
import json
import os
import shutil
import subprocess
import urllib.request


def configuration(package, storage, module, object_class, variables):
    """workerd's configuration, for a file beside `package`. The first module is the main one."""
    scripts = ["entry.mjs", f"{module}.js"] + sorted(p.relative_to(package).as_posix() for p in package.glob("snippets/**/*.js"))
    files = [(name, "esModule") for name in scripts] + [(f"{module}_bg.wasm", "wasm")]
    modules = ", ".join(f"(name = {json.dumps(name)}, {kind} = embed {json.dumps(f'{package.name}/{name}')})" for name, kind in files)
    texts = "".join(f", (name = {json.dumps(name)}, text = {json.dumps(text)})" for name, text in variables.items())
    return f"""using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "main", worker = .tested),
    (name = "storage", disk = (path = {json.dumps(str(storage))}, writable = true)),
  ],
  sockets = [(name = "http", address = "127.0.0.1:0", http = (), service = "main")],
);
const tested :Workerd.Worker = (
  modules = [{modules}],
  compatibilityDate = "2026-09-26",
  durableObjectNamespaces = [(className = "{object_class}", uniqueKey = "{module}", enableSql = true)],
  durableObjectStorage = (localDisk = "storage"),
  bindings = [(name = "{object_class.upper()}", durableObjectNamespace = "{object_class}"){texts}],
);
"""


def lay_out(directory, package, entry, module, object_class, variables={}):
    """Puts what workerd needs in `directory`, as it embeds only what is there, and gives its configuration."""
    (directory / "storage").mkdir()
    shutil.copytree(package, directory / "package")
    shutil.copy(entry, directory / "package" / "entry.mjs")
    config = directory / "config.capnp"
    config.write_text(configuration(directory / "package", directory / "storage", module, object_class, variables))
    return config


class Runtime:
    """workerd serving `config`, killed on leaving."""

    def __init__(self, workerd, config, log):
        self.command, self.log = [str(workerd), "serve", str(config)], log

    def __enter__(self):
        read, write = os.pipe()
        self.process = subprocess.Popen(self.command + [f"--control-fd={write}"], pass_fds=[write], stdout=self.log, stderr=self.log)
        os.close(write)
        with os.fdopen(read) as control:
            for line in control:
                event = json.loads(line)
                if event.get("event") == "listen":
                    self.address = f"127.0.0.1:{event['port']}"
                    return self
        self.process.wait()
        self.log.seek(0)
        raise SystemExit("workerd did not start:\n" + self.log.read())

    def __exit__(self, *_):
        self.process.kill()
        self.process.wait()

    def ask(self, path):
        try:
            with urllib.request.urlopen(f"http://{self.address}/{path}", timeout=60) as reply:
                return reply.read().decode()
        except OSError as error:
            return f"failed: {error}"
