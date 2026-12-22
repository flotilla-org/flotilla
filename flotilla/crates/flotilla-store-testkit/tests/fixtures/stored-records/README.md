# Deployed stored-record corpus

Each directory here is one deployed generation's stored records, named by the release it was
captured from (`r355/`, captured on 2026-09-28). The corpus tests decode every generation present,
and read the newest one where they need one:

- `object_index::deployed_records_index_the_same_keys_typed_as_their_documents` (flotilla-store-testkit)
- `host_kinds::the_corpus_status_maps_to_an_observation` (flotilla-provisioning)
- `the_stored_corpus_seeds_each_github_repository_once` (flotilla-fake-forge)

## Capturing a generation

After each fleet roll, on a rolled fleet host with its daemon running:

```sh
scripts/capture-stored-corpus r<release>
```

The script asks the daemon which kinds it serves and lists each kind's records in every
namespace, keeping each record's `apiVersion`, `kind`, `spec` and `status`. This repository is
public, so the script keeps only what a decoder needs:

- one document per distinct shape (structure, kept strings and the syntax of masked ones), not
  every record;
- the strings of the keys it lists (`KEPT_KEYS`: phases, states and closed vocabularies; and the
  `exit` condition tables), and map keys that are field names;
- every other string replaced with one of the same syntax that still parses: timestamps become
  one fixed time; digests, UUIDs and keys keep their length and alphabet; URLs, image references
  and addresses keep their form with each host and segment masked; anything else becomes `m<hash>`
  per `/`-separated segment. Equal strings mask equally within one capture, under a random salt
  that is not kept.

`scripts/tests/test_capture_stored_corpus.py` proves the masking on made-up records. Before
committing, run the corpus tests above against the new directory (a field name or vocabulary the
script masks but a decoder needs fails them, naming the kind) and read every file. Then retire
the prior generation's directory.

Never regenerate or hand-edit a corpus to make a schema-changing PR pass; fix the decoder
instead, per ADR 0047.
