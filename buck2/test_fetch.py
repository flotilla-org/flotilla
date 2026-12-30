"""buck2/fetch.sh against a local HTTPS stand-in for a download site.

    python3 -m unittest discover -s buck2 -p test_fetch.py
"""
import hashlib
import http.server
import os
import socket
import ssl
import struct
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path

BUCK2 = Path(__file__).resolve().parent
BODY = b"a pinned file"
DIGEST = hashlib.sha256(BODY).hexdigest()

# What the site can do in place of answering with a status: end the connection
# in the handshake or half way through the file, by a reset or by closing it.
DROPS = [(point, how) for point in ("handshake", "file") for how in ("reset", "close")]


def drop(connection, how):
    if how == "reset":
        connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
    connection.close()


class Fetch(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        certificate, key = self.directory / "cert.pem", self.directory / "key.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost",
                        "-addext", "subjectAltName=DNS:localhost", "-keyout", key, "-out", certificate],
                       check=True, capture_output=True)
        self.answers, self.asked = [], 0
        case = self

        class Site(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                answer = case.answer()
                case.asked += 1
                self.send_response(200 if answer in DROPS else answer)
                self.send_header("Content-Length", str(len(BODY)))
                self.end_headers()
                if answer in DROPS:
                    self.wfile.write(BODY[:len(BODY) // 2])
                    # Without TLS's own goodbye.
                    drop(socket.socket(fileno=self.connection.detach()), answer[1])
                else:
                    self.wfile.write(BODY)

            def log_message(self, *_):
                pass

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)

        class Server(http.server.ThreadingHTTPServer):
            def get_request(self):
                connection, address = super().get_request()
                answer = case.answer()
                if answer in DROPS and answer[0] == "handshake":
                    case.asked += 1
                    connection.recv(65536)
                    drop(connection, answer[1])
                    raise ConnectionAbortedError  # which the server passes over
                return context.wrap_socket(connection, server_side=True), address

        self.site = Server(("127.0.0.1", 0), Site)
        threading.Thread(target=self.site.serve_forever, daemon=True).start()
        self.addCleanup(self.site.server_close)
        self.addCleanup(self.site.shutdown)
        self.url = f"https://localhost:{self.site.server_port}/tool.zst"
        self.environment = {**os.environ, "CURL_CA_BUNDLE": str(certificate), "no_proxy": "localhost"}

    def answer(self):
        return self.answers[min(self.asked, len(self.answers) - 1)]

    def fetch(self, url=None, digest=DIGEST, before=""):
        # Without `set -e`, as in cache.sh's command substitution.
        return subprocess.run(["bash", "-c", f'source "$0"; {before} fetch_checked "$@"', BUCK2 / "fetch.sh", url or self.url, digest, self.directory / "out"],
                              env=self.environment, capture_output=True, text=True, timeout=60)

    def test_waits_out_a_server_fault(self):
        self.answers = [503, 502, 200]
        done = self.fetch()
        self.assertEqual((done.returncode, self.asked), (0, 3), done.stderr)
        self.assertEqual((self.directory / "out").read_bytes(), BODY)

    def test_tries_again_after_a_dropped_connection(self):
        for point, how in DROPS:
            with self.subTest(point=point, how=how):
                self.answers, self.asked = [(point, how), 200], 0
                done = self.fetch()
                self.assertEqual((done.returncode, self.asked), (0, 2), done.stderr)
                self.assertEqual((self.directory / "out").read_bytes(), BODY)

    def test_gives_up_on_dropped_connections_within_five_minutes(self):
        self.answers = [("handshake", "reset")]
        # A `sleep` that only moves bash's clock on.
        done = self.fetch(before="sleep() { SECONDS=$((SECONDS + $1)); echo slept $1; };")
        self.assertEqual((done.returncode, self.asked), (1, 9), done.stderr)
        self.assertEqual(done.stdout.split()[1::2], ["1", "2", "4", "8", "16", "32", "64", "128"])
        self.assertIn(f"cannot download {self.url}", done.stderr)

    def test_fails_at_once_and_names_the_address(self):
        for name, status, digest in [("a 404", 404, DIGEST), ("another digest", 200, "0" * 64)]:
            with self.subTest(name):
                self.answers, self.asked = [status], 0
                done = self.fetch(digest=digest)
                self.assertEqual((done.returncode, self.asked), (1, 1), done.stderr)
                self.assertIn(self.url, done.stderr)

    def test_a_refused_connection_fails_and_names_the_address(self):
        url = "https://localhost:1/tool.zst"
        done = self.fetch(url)
        self.assertEqual(done.returncode, 1)
        self.assertIn(url, done.stderr)


if __name__ == "__main__":
    unittest.main()
