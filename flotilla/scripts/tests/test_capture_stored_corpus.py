#!/usr/bin/env python3
"""The corpus capture masks every string a decoder does not need and keeps a few records of each
kind that together exercise everything the rest do.

Every record here is made up. Each test names a kind of fleet detail the public corpus must not
carry, or a property a decoder relies on that the masking must keep.
"""

import http.server
import importlib.machinery
import importlib.util
import json
import os
import re
import socketserver
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "capture-stored-corpus"


def load():
    loader = importlib.machinery.SourceFileLoader("capture_stored_corpus", str(SCRIPT))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


capture = load()

# A made-up record carrying every kind of detail the corpus must not publish.
SECRETS = [
    "secret-host",
    "secret-host.lab.example.org",
    "operator@example.org",
    "secret-org",
    "secret-repo",
    "/home/operator/work",
    "ghp_abcdefghijklmnopqrstuvwxyz0123",
    "Deploy the secret-repo fix before Friday",
    "registry.private.example.org",
    "11111111-2222-3333-4444-555555555555",
    "0123456789abcdef0123456789abcdef01234567",
    "secret-role",
]
RECORD = {
    "apiVersion": "flotilla.work/v1",
    "kind": "Repository",
    "spec": {
        "display_name": "secret-host",
        "owner_email": "operator@example.org",
        "remotes": ["https://github.com/secret-org/secret-repo.git", "ssh://git@secret-host.lab.example.org/secret-org/secret-repo"],
        "forge": {"repository": "secret-org/secret-repo", "service_url": "https://secret-host.lab.example.org"},
        "work_dir": "/home/operator/work",
        "credential_token": "ghp_abcdefghijklmnopqrstuvwxyz0123",
        "instruction": "Deploy the secret-repo fix before Friday",
        "image": "registry.private.example.org/secret-org/crew:secret-tag@sha256:" + "a" * 64,
        "host_ref": "11111111-2222-3333-4444-555555555555",
        "commit": "0123456789abcdef0123456789abcdef01234567",
        "subject": "forge:github.com/repo:secret-org%2Fsecret-repo/cr:42",
        "artifact_addresses": [f"convoy:secret-convoy/role:secret-role/artifact:report/{end}:secret-subject" for end in ("about", "of")],
        "endpoint": "secret-host:8080",
        "crew_by_role": {"secret-role": {"phase": "Running"}, "secret-host": {"phase": "Done"}},
        "observed_at": "2026-12-22T11:38:47.123456Z",
        "count": 3,
        "pinned": True,
    },
    "status": {"phase": "Active", "relation": "fork", "realisation": "docker_per_vessel"},
}


def strings(value):
    if isinstance(value, dict):
        for key, inner in value.items():
            yield key
            yield from strings(inner)
    elif isinstance(value, list):
        for inner in value:
            yield from strings(inner)
    elif isinstance(value, str):
        yield value


class MaskingTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.Masker(b"salt-for-tests!!")
        self.masked = self.masker.document(RECORD)

    def test_no_secret_survives_anywhere(self):
        text = json.dumps(self.masked)
        for secret in SECRETS:
            self.assertNotIn(secret, text)
        # Nor any fragment of one: each name is masked whole wherever it appears.
        for fragment in ["secret", "operator", "private", "Friday", "abcdefghij"]:
            self.assertNotIn(fragment, text)

    def test_kept_keys_and_field_names_are_kept(self):
        self.assertEqual(self.masked["apiVersion"], "flotilla.work/v1")
        self.assertEqual(self.masked["kind"], "Repository")
        self.assertEqual(self.masked["status"], {"phase": "Active", "relation": "fork", "realisation": "docker_per_vessel"})
        self.assertEqual(set(self.masked["spec"]), set(RECORD["spec"]))
        self.assertEqual(self.masked["spec"]["count"], 3)
        self.assertIs(self.masked["spec"]["pinned"], True)

    def test_a_one_word_key_is_kept_only_when_listed_as_a_field_name(self):
        masked = self.masker.document({"spec": {"secret": 1, "name": 2}})
        self.assertEqual(masked["spec"]["name"], 2)
        self.assertNotIn("secret", masked["spec"])

    def test_data_map_keys_are_masked_but_their_values_keep_their_shape(self):
        crew = self.masked["spec"]["crew_by_role"]
        self.assertEqual(len(crew), 2)
        self.assertTrue(all(re.fullmatch(r"m[0-9a-f]{8}", key) for key in crew))
        self.assertEqual(sorted(value["phase"] for value in crew.values()), ["Done", "Running"])

    def test_masked_strings_keep_the_syntax_a_decoder_parses(self):
        spec = self.masked["spec"]
        self.assertEqual(spec["observed_at"], "2026-01-01T00:00:00Z")
        self.assertRegex(spec["host_ref"], r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
        self.assertRegex(spec["commit"], r"^[0-9a-f]{40}$")
        self.assertRegex(spec["remotes"][0], r"^https://github\.com/m[0-9a-f]{8}/m[0-9a-f]{8}\.git$")
        self.assertRegex(spec["remotes"][1], r"^ssh://host-[0-9a-f]{8}\.example\.invalid/m[0-9a-f]{8}/m[0-9a-f]{8}$")
        self.assertRegex(spec["image"], r"^host-[0-9a-f]{8}\.example\.invalid/m[0-9a-f]{8}/m[0-9a-f]{8}:m[0-9a-f]{8}@sha256:[0-9a-f]{64}$")
        # A host masks the same as a URL's and as an image's registry.
        host = self.masker.document({"url": "https://registry.private.example.org/x"})["url"].split("/")[2]
        self.assertTrue(spec["image"].startswith(host + "/"))
        # An address stays canonical (ADR 0066): a public forge and a change request's number are
        # kept, and a repository stays owner%2Fname.
        self.assertRegex(spec["subject"], r"^forge:github\.com/repo:m[0-9a-f]{8}%2Fm[0-9a-f]{8}/cr:42$")
        for artifact, end in zip(spec["artifact_addresses"], ("about", "of")):
            self.assertRegex(artifact, rf"^convoy:m[0-9a-f]{{8}}/role:m[0-9a-f]{{8}}/artifact:\w+/{end}:m[0-9a-f]{{8}}$")

    def test_equal_strings_mask_equally_so_references_still_agree(self):
        spec = self.masked["spec"]
        owner, name = spec["forge"]["repository"].split("/")
        self.assertTrue(spec["remotes"][0].endswith(f"/{owner}/{name}.git"))
        self.assertTrue(spec["remotes"][1].endswith(f"/{owner}/{name}"))
        self.assertIn(spec["display_name"], spec["crew_by_role"])

    def test_a_host_and_port_is_not_read_as_an_address(self):
        self.assertNotIn("secret-host", self.masked["spec"]["endpoint"])

    def test_condition_tables_are_kept_whole(self):
        masked = self.masker.document({"exit": {"merged": "$cr.state == merged"}, "on": "$cr.mergeable == conflicting"})
        self.assertEqual(masked, {"exit": {"merged": "$cr.state == merged"}, "on": "$cr.mergeable == conflicting"})

    def test_another_capture_masks_differently(self):
        other = capture.Masker(b"another-salt!!!!").document(RECORD)
        self.assertNotEqual(other["spec"]["display_name"], self.masked["spec"]["display_name"])
        self.assertEqual(capture.Masker(b"salt-for-tests!!").document(RECORD), self.masked)


# A made-up decided-store feed, as capture-store-feeds prints one: the tagged JSON of
# flotilla_provisioning_testkit::store_corpus, whose CBOR documents (a frozen object, an inline
# column, an edge's arguments) are JSON with byte strings as {"$bytes": hex}.
STORE_SECRETS = SECRETS + ["secret-message", "secret-node", "secret-writer", "secret-vessel", "secret-convoy", "secret-session",
                           "secret brief", "deadbeefdeadbeef"]
MESSAGE = {"kind": "Message", "name": "secret-message", "home": "secret-node"}
CONVOY = {"kind": "Convoy", "name": "secret-convoy", "home": "secret-node"}
CHANGE = {"home": "secret-node", "seq": 3, "writer": "secret-writer", "at": 1766400000000000,
          "items": [{"record": CONVOY, "revision": "0123456789abcdef0123456789abcdef01234567"}]}
ROOT_COLUMNS = ["state", "spec_body", "spec_to", "spec_sender", "spec_brief", "spec_token", "spec_digest", "spec_convoy"]
ROOT_VALUES = [
    {"$code": "dl"},
    "Deploy the secret-repo fix before Friday",
    {"$address": "vessel:secret-vessel/role:secret-role"},
    {"$str": "operator@example.org"},
    {"$object": {"brief": "secret brief", "digest": {"$bytes": "deadbeefdeadbeef"}, "hosts": ["secret-host.lab.example.org"]}},
    {"$cbor": {"credential_token": "ghp_abcdefghijklmnopqrstuvwxyz0123", "work_dir": "/home/operator/work"}},
    {"$bytes": "deadbeefdeadbeef"},
    {"$ref": CONVOY},
]
FEED = {
    "kind": "Message",
    "identity": MESSAGE,
    "snapshot": {
        "name": "secret-message", "home": "secret-node", "version": 5, "unread": False, "created_at": 1766400000000000,
        "cause": CHANGE,
        "tables": [
            {"path": [], "key": [], "columns": ROOT_COLUMNS, "rows": [{"key": [], "values": ROOT_VALUES}]},
            {"path": ["spec_subjects"], "key": ["spec_subjects_pos"], "columns": ["spec_subjects_value"],
             "rows": [{"key": [0], "values": [{"$str": {"$address": "forge:github/repo:secret-org%2Fsecret-repo/cr:42"}}]}]},
        ],
        "entries": [],
    },
    "events": [
        {"topic": "all", "kind": "msg", "name": "secret-message", "home": "secret-node", "home_seq": 4, "prev_seq": 0, "change": 3,
         "cause": {"cause": "create"}, "about": None, "arguments": None,
         "effect": {"changes": [{"set": {"row": [], "field": "spec", "values": dict(zip(ROOT_COLUMNS, ROOT_VALUES))}}],
                    "expunged": None, "created": None}},
        {"topic": "all", "kind": "msg", "name": "secret-message", "home": "secret-node", "home_seq": 5, "prev_seq": 4, "change": 3,
         "cause": {"cause": "edge", "edge": "dv", "from": "q", "to": "dl"}, "about": CONVOY,
         "arguments": ["dv", {"Deliver": {"session": "secret-session", "at": "2026-12-22T11:38:47Z", "transport": "Turn",
                                          "authority": "secret-convoy/link", "digest": {"$bytes": "0123456789abcdef"}}}],
         "effect": {"changes": [{"put": {"row": [], "collection": "spec_subjects", "key": {"spec_subjects_pos": 0},
                                         "values": {"spec_subjects_value": {"$str": "secret-session"}}}}],
                    "expunged": None, "created": None}},
    ],
    "changes": [CHANGE],
}


class StoreFeedTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.store_masker(b"salt-for-tests!!")
        self.masked = capture.FeedMasker(self.masker).feed(FEED)

    def test_no_secret_survives_in_any_part_or_document(self):
        text = json.dumps(self.masked)
        for secret in STORE_SECRETS:
            self.assertNotIn(secret, text)
        for fragment in ["secret", "operator", "Friday", "abcdefghij", "deadbeef"]:
            self.assertNotIn(fragment, text)

    def test_what_a_store_reads_by_is_kept(self):
        snapshot = self.masked["snapshot"]
        self.assertEqual(self.masked["kind"], "Message")
        self.assertEqual([(t["path"], t["key"], t["columns"]) for t in snapshot["tables"]],
                         [(t["path"], t["key"], t["columns"]) for t in FEED["snapshot"]["tables"]])
        self.assertEqual((snapshot["version"], snapshot["created_at"]), (5, 1766400000000000))
        root = snapshot["tables"][0]["rows"][0]["values"]
        self.assertEqual(root[0], {"$code": "dl"})
        create, edge = self.masked["events"]
        self.assertEqual([(e["kind"], e["topic"], e["home_seq"], e["prev_seq"], e["change"], e["cause"]) for e in (create, edge)],
                         [(e["kind"], e["topic"], e["home_seq"], e["prev_seq"], e["change"], e["cause"]) for e in FEED["events"]])
        self.assertEqual(list(create["effect"]["changes"][0]["set"]["values"]), ROOT_COLUMNS)
        put = edge["effect"]["changes"][0]["put"]
        self.assertEqual((put["collection"], put["key"]), ("spec_subjects", {"spec_subjects_pos": 0}))
        self.assertEqual(self.masked["changes"][0]["seq"], 3)

    def test_each_value_keeps_its_tag_and_syntax(self):
        root = self.masked["snapshot"]["tables"][0]["rows"][0]["values"]
        self.assertEqual([next(iter(value)) if isinstance(value, dict) else type(value) for value in root],
                         [next(iter(value)) if isinstance(value, dict) else type(value) for value in ROOT_VALUES])
        self.assertRegex(root[2]["$address"], r"^vessel:m[0-9a-f]{8}/role:m[0-9a-f]{8}$")
        subject = self.masked["snapshot"]["tables"][1]["rows"][0]["values"][0]
        self.assertRegex(subject["$str"]["$address"], r"^forge:github/repo:m[0-9a-f]{8}%2Fm[0-9a-f]{8}/cr:42$")
        self.assertRegex(root[6]["$bytes"], r"^[0-9a-f]{16}$")
        self.assertRegex(self.masked["changes"][0]["items"][0]["revision"], r"^[0-9a-f]{40}$")

    def test_cbor_documents_are_masked_as_served_documents_are(self):
        root = self.masked["snapshot"]["tables"][0]["rows"][0]["values"]
        frozen, inline = root[4]["$object"], root[5]["$cbor"]
        self.assertEqual(set(frozen), {"brief", "digest", "hosts"})
        self.assertRegex(frozen["digest"]["$bytes"], r"^[0-9a-f]{16}$")
        self.assertRegex(frozen["hosts"][0], r"^m[0-9a-f]{8}$")
        self.assertEqual(set(inline), {"credential_token", "work_dir"})
        _, arguments = self.masked["events"][1]["arguments"]
        # An enum variant's name, a map key in a stored document, is kept.
        self.assertEqual(list(arguments), ["Deliver"])
        self.assertEqual(arguments["Deliver"]["at"], "2026-01-01T00:00:00Z")
        self.assertRegex(arguments["Deliver"]["digest"]["$bytes"], r"^[0-9a-f]{16}$")

    def test_names_mask_equally_across_the_feed_so_replay_still_resolves_them(self):
        snapshot, (create, edge) = self.masked["snapshot"], self.masked["events"]
        identity = self.masked["identity"]
        self.assertEqual({snapshot["name"], create["name"], edge["name"]}, {identity["name"]})
        self.assertEqual({snapshot["home"], create["home"], self.masked["changes"][0]["home"]}, {identity["home"]})
        convoy = snapshot["tables"][0]["rows"][0]["values"][7]["$ref"]
        self.assertEqual(convoy, edge["about"])
        self.assertEqual(convoy, self.masked["changes"][0]["items"][0]["record"])
        self.assertEqual(create["effect"]["changes"][0]["set"]["values"]["spec_brief"], snapshot["tables"][0]["rows"][0]["values"][4])
        session = edge["effect"]["changes"][0]["put"]["values"]["spec_subjects_value"]["$str"]
        self.assertEqual(session, edge["arguments"][1]["Deliver"]["session"])


def needs_turn(feed):
    """A stand-in for the build's replay check: its decoder reads the string `Turn` verbatim."""
    return "Turn" in set(capture.strings(feed))


class StoreReplayTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.Masker(b"salt-for-tests!!")
        self.lines = [json.dumps({"kind": "Message", "feed": FEED})]

    def test_only_the_strings_the_build_needs_verbatim_are_kept(self):
        ((kind, (documents, records, kept)),) = capture.capture_store(self.lines, self.masker, needs_turn).items()
        self.assertEqual((kind, records, kept), ("Message", 1, ["Turn"]))
        self.assertTrue(needs_turn(documents[0]))
        text = json.dumps(documents)
        for secret in STORE_SECRETS:
            self.assertNotIn(secret, text)

    def test_a_feed_holding_nothing_a_smaller_one_lacks_is_left_out(self):
        longer = json.loads(json.dumps(FEED))
        longer["changes"] = longer["changes"] * 3
        lines = [json.dumps({"kind": "Message", "feed": feed}) for feed in (longer, FEED)]
        ((_, (documents, records, _)),) = capture.capture_store(lines, self.masker, lambda feed: True).items()
        self.assertEqual((records, [len(document["changes"]) for document in documents]), (2, [1]))

    def test_a_kinds_later_shapes_try_the_strings_already_kept_before_searching(self):
        other = json.loads(json.dumps(FEED))
        other["events"][1]["cause"]["to"] = "dn"
        other["events"][1]["arguments"][1]["Deliver"]["retry"] = 2
        lines = self.lines + [json.dumps({"kind": "Message", "feed": other})]
        calls = []

        def counting(feed):
            calls.append(needs_turn(feed))
            return calls[-1]

        lines_seen = []
        ((_, (documents, records, kept)),) = capture.capture_store(lines, self.masker, counting, lines_seen.append).items()
        self.assertEqual((records, len(documents), kept), (2, 2, ["Turn"]))
        self.assertTrue(all(needs_turn(document) for document in documents))
        # The second shape: masked, unmasked, then with `Turn` kept; no search.
        first = len(calls) - 3
        self.assertEqual(calls[first:], [False, True, True])
        self.assertGreater(first, 3)
        self.assertEqual(lines_seen[0], "store/Message: 2 documents cover 2 records")
        self.assertEqual(lines_seen[-1], f"store/Message: checked 2/2, 1 searched, 1 kept, {len(calls)} checks")

    def test_a_feed_that_replays_masked_keeps_nothing(self):
        ((_, (documents, _, kept)),) = capture.capture_store(self.lines, self.masker, lambda feed: True).items()
        self.assertEqual((documents, kept), ([capture.FeedMasker(capture.store_masker(self.masker.salt)).feed(FEED)], []))

    def test_a_feed_the_build_cannot_replay_even_unmasked_is_refused(self):
        class Refusing:
            error = "error: Message rows: column spec_body: unknown"

            def __call__(self, feed):
                return False

        with self.assertRaisesRegex(RuntimeError, "does not pass even unmasked: error: Message rows"):
            capture.capture_store(self.lines, self.masker, Refusing())

    def test_a_decoder_comparing_names_keeps_none_of_them(self):
        # A repository whose decoder checks its remote and `owner/name` against its owner and name,
        # as RepositorySpec's does: masked consistently piece by piece, they still agree, so only
        # the variant tag the decoder reads verbatim is kept.
        # The names a dummy fleet's store held, which sort either side of the tag: keeping whole
        # strings rather than the pieces masking acts on kept every one of them.
        document = {"identity": {"forge_ref": "dummy-forge", "kind": "forge", "owner": "dummy", "repo_name": "fleet"},
                    "forge": {"repository": "dummy/fleet", "service_url": "https://forge.dummy.invalid"},
                    "remotes": ["https://forge.dummy.invalid/dummy/fleet"]}
        feed = {"kind": "Repository", "identity": {"kind": "repo", "name": "secret-repo", "home": "secret-node"},
                "snapshot": {"name": "secret-repo", "home": "secret-node", "version": 1, "unread": False, "created_at": None,
                             "cause": None, "entries": [],
                             "tables": [{"path": [], "key": [], "columns": ["spec"], "rows": [{"key": [], "values": [{"$object": document}]}]}]},
                "events": [], "changes": []}

        def consistent(masked):
            spec = masked["snapshot"]["tables"][0]["rows"][0]["values"][0]["$object"]
            identity, forge = spec["identity"], spec["forge"]
            expected = f"{identity['owner']}/{identity['repo_name']}"
            return (identity["kind"] == "forge" and forge["repository"] == expected
                    and spec["remotes"] == [f"{forge['service_url']}/{expected}"])

        ((_, (documents, _, kept)),) = capture.capture_store([json.dumps({"kind": "Repository", "feed": feed})], self.masker,
                                                             consistent).items()
        self.assertEqual(kept, ["forge"])
        self.assertTrue(consistent(documents[0]))
        self.assertNotIn("dummy", json.dumps(documents))
        self.assertNotIn("fleet", json.dumps(documents))

    def test_the_fewest_strings_are_kept_and_names_are_kept_whole_or_not_at_all(self):
        units = list("abcdefgh")
        self.assertEqual(capture.needed(units, lambda keep: {"c", "f"} <= set(keep)), ["c", "f"])
        self.assertEqual(capture.needed(units, lambda keep: True), [])
        # Beside strings already kept, only what they lack is searched for.
        self.assertEqual(capture.needed(units, lambda keep: {"c", "f"} <= set(keep), {"c"}), ["f"])
        self.assertEqual(capture.needed(units, lambda keep: {"c", "f"} <= set(keep), {"c", "f"}), [])
        # Kept strings are kept wherever they appear: equal strings mask as one unit.
        masked = capture.FeedMasker(capture.store_masker(b"salt-for-tests!!", {"secret-message"})).feed(FEED)
        self.assertEqual({masked["identity"]["name"], masked["snapshot"]["name"], masked["events"][0]["name"]}, {"secret-message"})


HOST_ID = "1854698ceb9965dd8c1c1100c932f29b"
HOST = {"apiVersion": "flotilla.work/v1", "kind": "Host", "metadata": {"name": HOST_ID},
        "spec": {"display_name": "secret-feta", "connection": {"kind": "ssh_host", "owning_daemon": HOST_ID,
                                                                "destination": "crew@secret-kiwi.lab:22"}},
        "status": {"description": {"host_name": "secret-feta", "node": {"node_id": HOST_ID, "display_name": "secret-feta"}}}}
PLACED = {"apiVersion": "flotilla.work/v1", "kind": "Convoy",
          "spec": {"selected_candidate": {"kind": f"host-direct-{HOST_ID}"},
                   "refused_candidates": [{"kind": "docker-crew-image-secret-feta"}, {"kind": "docker-on-secret-kiwi.lab"}],
                   "exit": {"done": f"$host == secret-feta"}}}


class HostIdentifierTest(unittest.TestCase):
    def setUp(self):
        self.identifiers = capture.host_identifiers([HOST])
        self.masker = capture.Masker(b"salt-for-tests!!", hosts=self.identifiers)

    def test_every_id_name_and_address_of_a_host_record_is_an_identifier(self):
        self.assertEqual(self.identifiers, {HOST_ID, "secret-feta", "crew@secret-kiwi.lab:22", "secret-kiwi.lab:22", "secret-kiwi.lab"})

    def test_a_kept_name_keeps_its_prefix_and_masks_the_host_as_it_is_masked_alone(self):
        masked = self.masker.document(PLACED)
        self.assertEqual(masked["spec"]["selected_candidate"]["kind"], "host-direct-" + self.masker.string(HOST_ID))
        self.assertEqual(masked["spec"]["refused_candidates"][0]["kind"], "docker-crew-image-" + self.masker.document(HOST)["spec"]["display_name"])
        self.assertEqual(masked["spec"]["refused_candidates"][1]["kind"], "docker-on-" + self.masker.string("secret-kiwi.lab"))
        self.assertNotIn("secret", json.dumps(masked))
        self.assertNotIn(HOST_ID, json.dumps(masked))
        capture.refuse_identifiers({"Convoy.json": capture.compact(masked)}, self.identifiers)

    def test_output_holding_an_identifier_is_refused(self):
        for text in (f'{{"kind":"host-direct-{HOST_ID}"}}', '"docker-on-secret-kiwi.lab"', '"secret-feta"'):
            with self.subTest(text=text), self.assertRaisesRegex(RuntimeError, "refusing to write"):
                capture.refuse_identifiers({"Convoy.json": text}, self.identifiers)
        # Inside a longer token, an identifier is not one: a masked hex string may contain any.
        capture.refuse_identifiers({"Convoy.json": f'"a{HOST_ID}"'}, self.identifiers)

    def test_store_homes_are_identifiers_and_writers_are_not(self):
        found = capture.host_identifiers([], [FEED])
        self.assertIn("secret-node", found)
        self.assertNotIn("secret-writer", found)


class CoveringTest(unittest.TestCase):
    def setUp(self):
        self.masker = capture.Masker(b"salt-for-tests!!")

    def record(self, name, phase, extra=None):
        spec = {"name": name, "count": 1}
        spec.update(extra or {})
        return self.masker.document({"apiVersion": "flotilla.work/v1", "kind": "Vessel", "spec": spec, "status": {"phase": phase}})

    def chosen(self, documents, found_of=capture.features):
        found = [found_of(document) for document in documents]
        return [documents[index] for index in capture.covering(found, [len(capture.compact(d)) for d in documents])]

    def test_records_differing_only_in_masked_values_are_one(self):
        self.assertEqual(len(self.chosen([self.record(f"vessel-{index}", "Running") for index in range(50)])), 1)

    def test_every_field_path_and_kept_value_any_record_has_is_kept_by_fewer_records(self):
        records = [
            self.record("a", "Running"),
            self.record("b", "Done"),
            self.record("c", "Running", {"pinned": True}),
            self.record("d", "Running", {"items": ["x", "y"]}),
            self.record("e", "Running", {"items": []}),
            self.record("f", "Running", {"pinned": True, "items": ["z"]}),
        ]
        chosen = self.chosen(records)
        self.assertEqual(set().union(*map(capture.features, chosen)), set().union(*map(capture.features, records)))
        self.assertLess(len(chosen), len(records))
        self.assertEqual({record["status"]["phase"] for record in chosen}, {"Running", "Done"})
        # A record another kept record holds all of is not kept.
        self.assertNotIn(records[0], chosen)
        self.assertNotIn(records[4], chosen)

    def test_of_records_alike_the_smallest_is_kept(self):
        records = [self.record("a", "Running", {"items": ["x", "y", "z"]}), self.record("b", "Running", {"items": ["x"]})]
        self.assertEqual(self.chosen(records), [records[1]])

    def test_a_feed_holding_the_only_instance_of_an_order_of_edges_is_kept(self):
        masker = capture.FeedMasker(capture.store_masker(b"salt-for-tests!!"))
        again = json.loads(json.dumps(FEED))
        again["events"].append(again["events"][1])
        bigger = json.loads(json.dumps(FEED))
        bigger["changes"] = bigger["changes"] * 3
        feeds = [masker.feed(feed) for feed in (FEED, again, bigger)]
        # `again` adds only an edge after the same edge, which only it holds; `bigger` adds nothing
        # a decoder sees. So `again` is kept, and holds everything `FEED` does.
        self.assertEqual(capture.features(feeds[1]), capture.features(feeds[0]))
        self.assertIn(("order", "dv", "dv"), capture.feed_features(feeds[1]) - capture.feed_features(feeds[0]))
        self.assertEqual(self.chosen(feeds, capture.feed_features), [feeds[1]])


class ServedCheckTest(unittest.TestCase):
    def test_a_served_document_keeps_the_field_names_its_check_reads_and_no_secret(self):
        # As a Host's builder capacity, whose one-word field names no list holds.
        host = {"apiVersion": "flotilla.work/v1", "kind": "Host",
                "spec": {"display_name": "secret-host"},
                "status": {"image_build_capacity": {"kind": "builder", "architecture": "secret-arch", "slots": 2}}}

        def reads(document):
            capacity = document["status"]["image_build_capacity"]
            return {"architecture", "slots"} <= set(capacity)

        self.assertFalse(reads(capture.Masker(b"salt-for-tests!!").document(host)))
        captured = capture.capture_served({"Host": [host, json.loads(json.dumps(host).replace("secret-host", "secret-host-2"))]},
                                          capture.Masker(b"salt-for-tests!!"), reads)
        ((documents, records, kept),) = captured.values()
        self.assertEqual((len(documents), records, kept), (1, 2, ["architecture", "slots"]))
        self.assertTrue(reads(documents[0]))
        self.assertNotIn("secret", json.dumps(documents))


class FakeDaemon(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True


def serve(routes):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in routes:
                self.send_response(404)
                self.end_headers()
                return
            body = json.dumps(routes[self.path]).encode()
            self.send_response(200)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def address_string(self):
            return "unix"

        def log_message(self, *args):
            pass

    return Handler


class CaptureTest(unittest.TestCase):
    def test_capture_writes_masked_covering_documents_for_every_served_kind_and_stored_resource(self):
        vessels = [
            {"apiVersion": "flotilla.work/v1", "kind": "Vessel", "metadata": {"name": f"secret-vessel-{index}"},
             "spec": {"name": f"secret-vessel-{index}"}, "status": {"phase": "Running"}}
            for index in range(3)
        ]
        hosts = [{"apiVersion": "flotilla.work/v1", "kind": "Host", "metadata": {"name": "secret-host"},
                  "spec": {"display_name": "secret-host"}, "status": {"image_build_capacity": {"kind": "builder", "slots": 2}}}]
        routes = {
            capture.API: {"kinds": ["vessels", "hosts", "issues"], "namespaces": {"vessels": ["flotilla", "other"], "hosts": ["flotilla"], "issues": ["flotilla"]}},
            f"{capture.API}/namespaces/flotilla/vessels": {"items": vessels[:2]},
            f"{capture.API}/namespaces/other/vessels": {"items": vessels[2:]},
            f"{capture.API}/namespaces/flotilla/hosts": {"items": hosts},
            f"{capture.API}/namespaces/flotilla/issues": {"items": []},
        }
        with tempfile.TemporaryDirectory(dir="/tmp") as temp:
            socket_path = os.path.join(temp, "d.sock")
            server = FakeDaemon(socket_path, serve(routes))
            threading.Thread(target=server.serve_forever, daemon=True).start()
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
            output = Path(temp) / "corpus"
            # Two resources differing only in their names: one shape.
            other = json.loads(json.dumps(FEED).replace("secret-message", "secret-message-2"))
            feeds = Path(temp) / "feeds.jsonl"
            feeds.write_text("".join(json.dumps({"kind": "Message", "feed": feed}) + "\n" for feed in (FEED, other)))
            # The build's check, stood in for: a feed reads `Turn` verbatim, a Host the field `slots`.
            replay = Path(temp) / "replay.py"
            replay.write_text("import sys\nfor line in sys.stdin:\n"
                              "    need = ('\"slots\"' if '\"Host\"' in line else '') if 'apiVersion' in line else 'Turn'\n"
                              "    print('ok' if need in line else 'error: ' + need, flush=True)\n")
            command = [sys.executable, str(SCRIPT), "r42", "--socket", socket_path, "--output", str(output), "--store-feeds", str(feeds),
                       "--replay-command", json.dumps([sys.executable, str(replay)])]
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("Vessel: 1 of 3 records; kept for decoding: []", result.stderr)
            self.assertIn("Host: 1 of 1 records; kept for decoding: ['slots']", result.stderr)
            self.assertIn("store/Message: 1 of 2 resources; kept for decoding: ['Turn']", result.stderr)
            text = (output / "r42" / "store" / "Message.json").read_text()
            self.assertEqual(text.splitlines()[1:-1], [capture.compact(document) for document in json.loads(text)])
            written = {path.name: json.loads(path.read_text()) for path in (output / "r42").iterdir() if path.is_file()}
            self.assertEqual(sorted(written), ["Host.json", "Vessel.json"])
            stored = {path.name: json.loads(path.read_text()) for path in (output / "r42" / "store").iterdir()}
            self.assertEqual(sorted(stored), ["Message.json"])
            self.assertEqual(len(stored["Message.json"]), 1)
            self.assertEqual(len(written["Vessel.json"]), 1)
            self.assertEqual(set(written["Vessel.json"][0]), {"apiVersion", "kind", "spec", "status"})
            self.assertNotIn("secret", json.dumps(written))
            self.assertNotIn("secret", json.dumps(stored))

            again = subprocess.run(command, capture_output=True, text=True)
            self.assertNotEqual(again.returncode, 0)
            self.assertIn("already exists", again.stderr)

            # A check that needs a Host's name verbatim keeps it back: the capture refuses to
            # write anything.
            naming = Path(temp) / "naming.py"
            naming.write_text("import sys\nfor line in sys.stdin:\n"
                              "    need = 'secret-host' if '\"Host\"' in line else ('' if 'apiVersion' in line else 'Turn')\n"
                              "    print('ok' if need in line else 'error: ' + need, flush=True)\n")
            refused = subprocess.run([*command[:2], "r43", *command[3:-1], json.dumps([sys.executable, str(naming)])],
                                     capture_output=True, text=True)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("refusing to write: a Host record's id, name or address is in the output", refused.stderr)
            self.assertFalse((output / "r43").exists())


if __name__ == "__main__":
    unittest.main()
