# Deployed stored-record corpus

Each directory here is one deployed generation's stored records, named by the release it was
captured from (`r355/`, captured on 2026-09-28). Each holds two parts:

- `<Kind>.json`: the documents the daemon serves for each kind (`apiVersion`, `kind`, `spec`,
  `status`).
- `store/<Kind>.json`: the decided store's resources (`decided.sqlite`), each as the replication
  feed a follower receives for it: its snapshot's named rows, every entry of it the store holds,
  and the changes they belong to, with each frozen, inline (`#[store(cbor)]`) and edge-argument
  CBOR document written as JSON. The format is `flotilla_provisioning_testkit::store_corpus`'s.
  `r355/` predates this part.

The corpus tests read every generation present, or the newest where they need one:

- `object_index::deployed_records_index_the_same_keys_typed_as_their_documents` (flotilla-store-testkit):
  the served part.
- `stored_feeds::the_deployed_store_replays_through_this_build` (flotilla-store-testkit): the store
  part, replayed into an empty store as a follower would. Each edge entry's arguments decode as
  its kind's edge, the snapshot restores and its rows decode as the kind, and the entries from
  creation apply in order and leave rows that decode.
- `host_kinds::the_corpus_status_maps_to_an_observation` (flotilla-provisioning)
- `the_stored_corpus_seeds_each_github_repository_once` (flotilla-fake-forge)

## Capturing a generation

After each fleet roll, on a rolled fleet host with its daemon running, from a checkout of the
rolled build:

```sh
sqlite3 STATE_DIR/decided.sqlite ".backup /tmp/decided-copy.sqlite"   # flotillad's --state-dir
scripts/capture-stored-corpus r<release> --store /tmp/decided-copy.sqlite
```

The script asks the daemon which kinds it serves and lists each kind's records in every
namespace. It builds `capture-store-feeds` with Cargo (optimised, at most 8 jobs) to read the
store copy. That tool opens the copy read-only and refuses a store with a write-ahead log beside
it, which is a live store. This repository is public, so the script keeps only what a decoder
needs:

- of each kind, a small set of records that together exercise everything any record of it does
  in a decoder: every field path, every kept value and every syntax of a masked one, and, in the
  store part, every pair of edges a resource took one after the other. Each file is a JSON array
  with one compact document per line;
- in the served part, the strings of the keys it lists (`KEPT_KEYS`: phases, states and closed
  vocabularies; and the `exit` condition tables);
- map keys that are field names or enum variants' names;
- in both parts, the pieces this build needs verbatim, found by checking each kept document
  through it (`capture-store-feeds --replay`): a feed replays into an empty store, and a served
  document reads as the corpus tests above read it. Each piece is kept wherever it appears, as
  few as the check needs. The script lists them per kind (`kept for decoding: [...]`);
- every other string replaced with one of the same syntax that still parses. Timestamps become
  one fixed time. Digests, UUIDs and keys keep their length and alphabet. URLs, image
  references and addresses keep their form, with each host and segment masked (a change
  request's number and the `github` forge are kept, so an address stays canonical). Anything
  else becomes `m<hash>` per `/`-separated segment. Equal strings and pieces mask equally within
  one capture, in both parts, under a random salt that is not kept.

`scripts/tests/test_capture_stored_corpus.py` proves the masking on made-up records and feeds.
`stored_corpus::every_stored_resource_replays_through_this_build` (flotilla-daemon) captures a
store the daemon wrote and replays every resource. Before committing, run the corpus tests above
against the new directory, read every file, and check each kept string is vocabulary, not a
name. A field name or vocabulary the script masks but a decoder needs fails the tests, naming
the kind. Then retire the prior generation's directory.

Never regenerate or hand-edit a corpus to make a schema-changing PR pass; fix the decoder
instead, per ADR 0047.
