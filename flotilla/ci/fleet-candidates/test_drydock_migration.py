"""Moving the drydock.toml an older flotillad embeds a drydockd from to drydockd's own service."""
import io
import os
import sys
import tempfile
import tomllib
import unittest
from contextlib import redirect_stdout
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import generation_validation as validation  # noqa: E402

SOCKET = "/home/fleet/.config/drydock/run/drydock.sock"
LEGACY = """\
[provider.feta-docker]
module = 'docker_engine'
size = { cpus = 4, memory = "8GiB" }

[registries.lab]
url = "https://forgejo.lab.flotilla.work"

[flotilla]
publication = { scope = "drydock:lab", name = "drydock/api" }

[[flotilla.drydockd]]
publication = { scope = "drydock:lab", name = "drydock/feta-2" }
socket = "/run/drydock/api.sock"

[flotilla.provider.feta-docker]
lab_reach = { hostname = "forgejo.lab.flotilla.work", port = 2222 }
capture = { purser = "purser:lab" }
"""
LAB = {"scope": "drydock:lab", "name": "drydock/api"}
FETA_2 = {"publication": {"scope": "drydock:lab", "name": "drydock/feta-2"}, "socket": "/run/drydock/api.sock"}
SETTINGS = {"feta-docker": {"lab_reach": {"hostname": "forgejo.lab.flotilla.work", "port": 2222},
                            "capture": {"purser": "purser:lab"}}}


class TomlTests(unittest.TestCase):
    def test_a_written_document_reads_back_as_the_same_values(self):
        document = {
            "plain": "a \"quoted\" \\ back\tslash\nnew line \x7f del é ✓ 🚢",
            "number": -3, "ratio": 1.5, "flag": False, "list": [1, "two", {"three": 3}],
            "inline": {"odd key": "x"},
            "providers": {"a.b": {"module": "m", "settings": {"nested": {"deep": True}}}, "plain-name": {}},
        }
        self.assertEqual(tomllib.loads(validation.toml_document(document)), document)

    def test_dates_are_refused(self):
        with self.assertRaisesRegex(validation.ValidationError, "date"):
            validation.toml_document(tomllib.loads("when = 2026-12-21"))


class SplitTests(unittest.TestCase):
    def test_an_embedded_configuration_splits_into_drydock_daemon_and_legacy_parts(self):
        drydock, daemon, legacy = validation.split_legacy_drydock(LEGACY, SOCKET)
        self.assertEqual(tomllib.loads(drydock), {
            "providers": {"feta-docker": {"module": "docker_engine", "size": {"cpus": 4, "memory": "8GiB"}}},
            "registries": {"lab": {"url": "https://forgejo.lab.flotilla.work"}},
        })
        self.assertEqual(daemon, {"drydockd": [{"socket": SOCKET, "publication": LAB}, FETA_2], "provider": SETTINGS})
        # An older flotillad embeds nothing from it, and drives the standalone drydockd by its socket.
        self.assertEqual(tomllib.loads(legacy), {"flotilla": {
            "drydockd": [{"publication": LAB, "socket": SOCKET}, FETA_2], "provider": SETTINGS}})

    def test_without_a_publication_the_standalone_drydockd_is_named_only_in_daemon_toml(self):
        drydock, daemon, legacy = validation.split_legacy_drydock("[providers.e2b]\nmodule = 'e2b'\n", SOCKET)
        self.assertEqual(tomllib.loads(drydock), {"providers": {"e2b": {"module": "e2b"}}})
        self.assertEqual(daemon, {"drydockd": [{"socket": SOCKET}]})
        self.assertEqual(tomllib.loads(legacy), {})

    def test_a_file_without_providers_moves_only_its_drydockds_to_daemon_toml(self):
        text = '[flotilla]\n[[flotilla.drydockd]]\npublication = { scope = "drydock:lab", name = "drydock/feta-2" }\nsocket = "/run/drydock/api.sock"\n'
        self.assertEqual(validation.split_legacy_drydock(text, SOCKET), (None, {"drydockd": [FETA_2]}, None))
        self.assertEqual(validation.split_legacy_drydock("", SOCKET), (None, None, None))

    def test_both_provider_spellings_refuse(self):
        with self.assertRaisesRegex(validation.ValidationError, "both `provider` and `providers`"):
            validation.split_legacy_drydock("[provider.a]\nmodule='m'\n[providers.b]\nmodule='m'\n", SOCKET)


class MigrationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="drydock-migration."))
        self.addCleanup(lambda: os.system(f"rm -rf '{self.root}'"))
        self.flotilla = self.root / "config/flotilla"
        self.flotilla.mkdir(parents=True)
        self.legacy = self.flotilla / "drydock.toml"
        self.daemon = self.flotilla / "daemon.toml"
        self.drydock = self.root / "config/drydock/drydock.toml"
        self.legacy_keys = self.root / "state/flotilla/drydock/keys"
        self.keys = self.root / "config/drydock/run/keys"

    def migrate(self):
        output = io.StringIO()
        with redirect_stdout(output):
            validation.migrate_drydock(self.legacy, self.daemon, self.drydock, SOCKET, self.legacy_keys, self.keys)
        return output.getvalue()

    def files(self):
        return {path: path.read_bytes() for path in sorted(self.root.rglob("*")) if path.is_file()}

    def test_a_migration_moves_everything_once_and_a_rerun_changes_nothing(self):
        self.legacy.write_text(LEGACY)
        self.daemon.write_text('fleet = "lab"\n[http]\nmetrics = true')
        (self.legacy_keys / "vessel-1").mkdir(parents=True)
        (self.legacy_keys / "vessel-1/key").write_text("secret")
        self.migrate()
        self.assertEqual(tomllib.loads(self.drydock.read_text())["providers"]["feta-docker"]["module"], "docker_engine")
        daemon = tomllib.loads(self.daemon.read_text())
        self.assertEqual(daemon["http"], {"metrics": True})
        self.assertEqual(daemon["drydock"]["drydockd"][0], {"socket": SOCKET, "publication": LAB})
        self.assertEqual((self.keys / "vessel-1/key").read_text(), "secret")
        self.assertEqual((self.legacy_keys / "vessel-1/key").read_text(), "secret")
        self.assertEqual((self.flotilla / "drydock.toml.before-drydockd").read_text(), LEGACY)
        self.assertNotIn("providers", tomllib.loads(self.legacy.read_text()))
        migrated = self.files()
        self.migrate()
        self.assertEqual(self.files(), migrated)

    def test_an_existing_drydock_configuration_that_differs_refuses_before_the_legacy_file_changes(self):
        self.legacy.write_text(LEGACY)
        self.drydock.parent.mkdir(parents=True)
        self.drydock.write_text("[providers.other]\nmodule = 'e2b'\n")
        with self.assertRaisesRegex(validation.ValidationError, "differs"):
            self.migrate()
        self.assertEqual(self.legacy.read_text(), LEGACY)

    def test_an_operators_drydock_table_in_daemon_toml_is_kept(self):
        self.legacy.write_text(LEGACY)
        self.daemon.write_text('[drydock]\ndrydockd = [{ socket = "/elsewhere.sock" }]\n')
        self.assertIn("kept", self.migrate())
        self.assertEqual(tomllib.loads(self.daemon.read_text())["drydock"], {"drydockd": [{"socket": "/elsewhere.sock"}]})

    def test_no_legacy_file_changes_nothing(self):
        self.assertEqual(self.migrate(), "")
        self.assertEqual(self.files(), {})


if __name__ == "__main__":
    unittest.main()
