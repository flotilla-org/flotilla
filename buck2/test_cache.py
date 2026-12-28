"""buck2/cache.sh remote, against the pinned server behind TLS and a password, as
CI reaches the shared cache (#5380, #5379).

    python3 -m unittest discover -s buck2 -p test_cache.py

Linux x86_64, where the server is pinned. The first run fetches it.
"""
import base64
import concurrent.futures
import os
import platform
import shutil
import socket
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

import timing

BUCK2 = Path(__file__).resolve().parent
PASSWORD = "pw"
# PASSWORD's bcrypt hash at cost 14, `caddy hash-password`'s default: about a second a check.
COSTLY_HASH = "$2a$14$63knHpsoy8jFNr8/2egFgOXzg8/aGMiG7g3Bc//PA0y0WPvYIQvJW"

BUCKCONFIG = """[cells]
root = .
prelude = prelude
toolchains = toolchains
none = none
[cell_aliases]
config = prelude
ovr_config = prelude
fbcode = none
fbsource = none
fbcode_macros = none
buck = none
[external_cells]
prelude = bundled
[parser]
target_platform_detector_spec = target:root//...->prelude//platforms:default
[build]
execution_platforms = root//platforms:host
"""
# A few small actions, and one whose output is too large for a batch: Buck2 streams it.
RULE = """def _impl(ctx):
    outputs = []
    for size in [1, 2, 3, 6000000]:
        output = ctx.actions.declare_output("%d" % size)
        ctx.actions.run(cmd_args("/bin/sh", "-c", 'head -c "$0" /dev/urandom > "$1"', str(size), output.as_output()),
                        category = "probe", identifier = str(size))
        outputs.append(output)
    return [DefaultInfo(default_outputs = outputs)]
probe = rule(impl = _impl, attrs = {})
"""


def free_ports(count):
    sockets = [socket.socket() for _ in range(count)]
    for each in sockets:
        each.bind(("127.0.0.1", 0))
    ports = [each.getsockname()[1] for each in sockets]
    for each in sockets:
        each.close()
    return ports


@unittest.skipUnless((platform.system(), platform.machine()) == ("Linux", "x86_64"), "the server is pinned for Linux x86_64")
class Salt(unittest.TestCase):
    # Outputs name the checkout and hold the toolchain's work, so a salt that lost either
    # would hand one build another's: each must change it, whatever the host prints first.
    # This `ldd` always has more to say once its first line is read.
    def test_the_checkout_the_pin_and_the_text_each_change_the_salt(self):
        with tempfile.TemporaryDirectory() as directory:
            ldd = Path(directory) / "ldd"
            ldd.write_text("#!/bin/sh\nseq 100000\n")
            ldd.chmod(0o755)
            env = {**os.environ, "PATH": f"{directory}:{os.environ['PATH']}"}

            def salt(checkout, *options, pin="1.0"):
                tree = Path(directory) / checkout
                (tree / "buck2").mkdir(parents=True, exist_ok=True)
                shutil.copy(BUCK2 / "cache.sh", tree / "buck2")
                (tree / "rust-toolchain.toml").write_text(pin)
                return subprocess.run([tree / "buck2/cache.sh", "salt", *options], env=env, check=True, capture_output=True, text=True).stdout
            salts = [salt("a"), salt("b"), salt("a", "--salt", "x"), salt("a", "--host"), salt("a", "--host", pin="2.0")]
            self.assertEqual(len(set(salts)), len(salts), salts)
            self.assertEqual(salt("a", "--host"), salts[3])

    # A candidate's cache is kept under this salt: another checkout, compiler or worker toolchain
    # must not find it.
    def test_a_candidate_s_salt_names_its_tree_and_toolchains(self):
        with tempfile.TemporaryDirectory() as directory:
            scripts = Path(directory) / "orchestration/flotilla/ci/fleet-candidates"
            scripts.mkdir(parents=True)
            shutil.copy(BUCK2.parent / "flotilla/ci/fleet-candidates/with-buck-cache.sh", scripts)
            (scripts.parents[2] / "buck2").mkdir()
            shutil.copy(BUCK2 / "cache.sh", scripts.parents[2] / "buck2")
            (scripts.parents[2] / "rust-toolchain.toml").write_text("1.0")

            def salt(checkout, pin, node):
                tree = Path(directory) / checkout
                tree.mkdir(exist_ok=True)
                (tree / "rust-toolchain.toml").write_text(pin)
                (scripts / "setup-linux-toolchain.sh").write_text(node)
                return subprocess.run([scripts / "with-buck-cache.sh", "salt", tree], check=True, capture_output=True, text=True).stdout
            salts = [salt("a", "1.0", "24"), salt("b", "1.0", "24"), salt("a", "2.0", "24"), salt("a", "1.0", "25")]
            self.assertEqual(len(set(salts)), len(salts), salts)
            self.assertEqual(salt("a", "1.0", "24"), salts[0])


class Remote(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = subprocess.run([BUCK2 / "cache.sh", "fetch"], check=True, capture_output=True, text=True).stdout.strip()
        # It can be relative to the tree's root, and the builds run elsewhere.
        cls.buck2 = os.path.abspath(timing.buck2())

    def setUp(self):
        self.here = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.here, ignore_errors=True)
        (self.here / "home").mkdir()
        self.port, self.http = free_ports(2)
        self.header = "Basic " + base64.b64encode(f"writer:{PASSWORD}".encode()).decode()
        self.environment = {
            **{name: value for name, value in os.environ.items() if not name.startswith(("GITHUB_", "BUCK2_"))},
            "HOME": str(self.here / "home"), "SSL_CERT_FILE": str(self.here / "ca.pem"),
            "BUCK2_CACHE_AUTHORIZATION": self.header, "BUCK2_CACHE_WAIT": "4",
        }

    def serve(self, *options, secret=None, wait=True):
        """The server, with a certificate the environment trusts, that takes writes with PASSWORD."""
        def openssl(*arguments):
            return subprocess.run(["openssl", *arguments], cwd=self.here, check=True, capture_output=True, text=True).stdout
        (self.here / "names").write_text("subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n")
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-subj", "/CN=test")
        openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "key.pem", "-out", "request", "-subj", "/CN=localhost")
        openssl("x509", "-req", "-in", "request", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-out", "cert.pem",
                "-extfile", "names")
        (self.here / "htpasswd").write_text(f"writer:{secret or openssl('passwd', '-apr1', PASSWORD).strip()}\n")
        with open(self.here / "server.log", "w", encoding="utf-8") as log:
            server = subprocess.Popen([
                self.server, "--dir", self.here / "cache", "--max_size", "1", "--grpc_address", f"127.0.0.1:{self.port}",
                "--http_address", f"127.0.0.1:{self.http}", "--htpasswd_file", self.here / "htpasswd",
                "--tls_cert_file", self.here / "cert.pem", "--tls_key_file", self.here / "key.pem", *options], stdout=log, stderr=log)
        self.addCleanup(server.wait)
        self.addCleanup(server.kill)
        deadline = time.monotonic() + 60
        while wait:
            try:
                socket.create_connection(("127.0.0.1", self.port), 1).close()
                return
            except OSError:
                self.assertIsNone(server.poll(), (self.here / "server.log").read_text())
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.05)

    def remote(self, **environment):
        """`cache.sh remote`'s exit status, what it said, the config it wrote, and the seconds it took."""
        start = time.monotonic()
        done = subprocess.run([BUCK2 / "cache.sh", "remote", "--address", f"grpcs://localhost:{self.port}",
                               "--authorization-env", "BUCK2_CACHE_AUTHORIZATION"], env={**self.environment, **environment},
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False)
        config = self.here / "home" / ".buckconfig.d" / "flotilla-action-cache"
        self.assertNotIn(self.header.split()[1], done.stdout)
        # The workflow puts it in a `::warning::`, which is one line.
        self.assertEqual(done.stdout.count("\n"), 1, done.stdout)
        return done.returncode, done.stdout, config.read_text() if config.exists() else "", time.monotonic() - start

    def test_a_fresh_daemon_takes_from_it_what_another_stored(self):
        self.serve("--allow_unauthenticated_reads")
        code, said, _, _ = self.remote()
        self.assertEqual(code, 0, said)
        self.assertIn("reads and writes", said)
        project = self.here / "project"
        for name, text in {".buckconfig": BUCKCONFIG, "toolchains/BUCK": "", "probe.bzl": RULE,
                           "BUCK": 'load(":probe.bzl", "probe")\nprobe(name = "probe")\n',
                           "platforms/BUCK": 'load(":cache.bzl", "host_execution_platform")\n'
                                             'host_execution_platform(name = "host", visibility = ["PUBLIC"])\n',
                           "platforms/cache.bzl": (BUCK2 / "platforms" / "cache.bzl").read_text()}.items():
            (project / name).parent.mkdir(parents=True, exist_ok=True)
            (project / name).write_text(text)

        def buck2(*arguments):
            done = subprocess.run([self.buck2, *arguments], cwd=project, env=self.environment, capture_output=True, text=True,
                                  timeout=120, check=False)
            self.assertEqual(done.returncode, 0, done.stderr)
            return done.stdout
        self.addCleanup(subprocess.run, [self.buck2, "kill"], cwd=project, env=self.environment, capture_output=True)

        def build():
            """What a new daemon ran and stored: (actions run here, results stored)."""
            buck2("build", ":probe")
            counts = timing.stored(buck2("log", "show").splitlines())
            buck2("clean")
            buck2("kill")
            return counts
        self.assertEqual(build(), (4, 4))
        self.assertEqual(build(), (0, 0))

    # A vessel turns the cache on only once main has filled it for a host like its own: before,
    # every crate would miss and lose its incremental compiles. Its edits then stay incremental.
    def test_a_vessel_uses_the_cache_once_it_is_filled_for_its_salt(self):
        self.serve("--allow_unauthenticated_reads")
        address = ["--address", f"grpcs://localhost:{self.port}"]
        config = self.here / "home" / ".buckconfig.d" / "flotilla-action-cache"

        def cache(*arguments):
            done = subprocess.run([BUCK2 / "cache.sh", *arguments], env=self.environment, capture_output=True, text=True, check=False)
            self.assertEqual(done.returncode, 0, done.stderr)
            return done.stdout
        writer = ["--authorization-env", "BUCK2_CACHE_AUTHORIZATION"]
        self.assertIn("holds no build for this host", cache("crew", *address))
        self.assertFalse(config.exists())
        self.assertIn("reads and writes", cache("crew", *address, *writer))
        cache("mark", *address, *writer)
        cache("stop")
        self.assertIn("reads only", cache("crew", *address))
        self.assertIn("cache_uploads = false", config.read_text())
        for crates in [["flotilla-daemon", "flotilla-crew"], ["cleat"], []]:
            cache("editing", *crates)
            self.assertEqual([line for line in config.read_text().splitlines() if line.startswith("incremental_crates")],
                             [f"incremental_crates = {' '.join(crates)}"])
        self.assertIn("holds no build for this host", cache("crew", *address, "--salt", "another host"))

    def test_a_server_that_is_slow_to_take_a_write_is_only_read(self):
        self.serve("--allow_unauthenticated_reads", secret=COSTLY_HASH)
        code, said, config, _ = self.remote()
        self.assertEqual(code, 0, said)
        self.assertRegex(said, r"reads only \(a write of 8 bytes takes it \d+ ms and a lookup \d+ ms")
        self.assertIn("cache_uploads = false", config)
        self.assertNotIn("http_headers", config)

    def test_a_refusal_is_an_answer(self):
        self.serve()
        code, said, config, took = self.remote(BUCK2_CACHE_WAIT="60")
        self.assertEqual((code, config), (1, ""))
        self.assertIn("refused a lookup (gRPC status 16)", said)
        self.assertLess(took, 30)

    def test_a_wrong_password_only_reads(self):
        self.serve("--allow_unauthenticated_reads")
        code, said, config, _ = self.remote(BUCK2_CACHE_AUTHORIZATION="Basic d3JpdGVyOm5v")
        self.assertEqual(code, 0, said)
        self.assertIn("reads only (it refused a write with $BUCK2_CACHE_AUTHORIZATION, gRPC status 16)", said)
        self.assertIn("cache_uploads = false", config)

    def test_a_server_that_answers_late_is_used(self):
        with concurrent.futures.ThreadPoolExecutor() as pool:
            asked = pool.submit(self.remote, BUCK2_CACHE_WAIT="60")
            time.sleep(1)
            self.serve("--allow_unauthenticated_reads")
            code, said, _, _ = asked.result()
        self.assertEqual(code, 0, said)
        self.assertIn("reads and writes", said)

    def test_no_answer_says_how_far_it_came(self):
        code, said, config, took = self.remote()
        self.assertEqual((code, config), (1, ""))
        self.assertRegex(said, r"no answer in [2-9] tries over \d+ s; the last: curl exit 7: .+; name lookup \d+ ms, connecting not done, TLS not done")
        self.assertGreaterEqual(took, 2)

        self.serve("--allow_unauthenticated_reads")
        code, said, _, _ = self.remote(SSL_CERT_FILE="/etc/ssl/certs/ca-certificates.crt", BUCK2_CACHE_WAIT="0")
        self.assertEqual(code, 1)
        self.assertRegex(said, r"no answer in 1 tries .*curl exit 60: .+connecting \d+ ms, TLS not done")


if __name__ == "__main__":
    unittest.main()
