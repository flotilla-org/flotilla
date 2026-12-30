"""buck2/fetch.sh against a local HTTPS stand-in for a download site.

    python3 -m unittest discover -s buck2 -p test_fetch.py
"""
import hashlib
import http.server
import os
import ssl
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path

BUCK2 = Path(__file__).resolve().parent
BODY = b"a pinned file"
DIGEST = hashlib.sha256(BODY).hexdigest()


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
                status = case.answers[min(case.asked, len(case.answers) - 1)]
                case.asked += 1
                self.send_response(status)
                self.send_header("Content-Length", str(len(BODY)))
                self.end_headers()
                self.wfile.write(BODY)

            def log_message(self, *_):
                pass

        self.site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        self.site.socket = context.wrap_socket(self.site.socket, server_side=True)
        threading.Thread(target=self.site.serve_forever, daemon=True).start()
        self.addCleanup(self.site.server_close)
        self.addCleanup(self.site.shutdown)
        self.url = f"https://localhost:{self.site.server_port}/tool.zst"
        self.environment = {**os.environ, "CURL_CA_BUNDLE": str(certificate), "no_proxy": "localhost"}

    def fetch(self, url=None, digest=DIGEST):
        # Without `set -e`, as in cache.sh's command substitution.
        return subprocess.run(["bash", "-c", 'source "$0"; fetch_checked "$@"', BUCK2 / "fetch.sh", url or self.url, digest, self.directory / "out"],
                              env=self.environment, capture_output=True, text=True, timeout=60)

    def test_waits_out_a_server_fault(self):
        self.answers = [503, 502, 200]
        done = self.fetch()
        self.assertEqual((done.returncode, self.asked), (0, 3), done.stderr)
        self.assertEqual((self.directory / "out").read_bytes(), BODY)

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
        self.assertNotIn("retry", done.stderr)


if __name__ == "__main__":
    unittest.main()
