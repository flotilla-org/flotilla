# AccountBinding before #5047

Written by the build before flotilla-org/flotilla#5047 (commit `d3d216c20`), through that
build's own AccountBinding path, for `tests/integration/account_bindings_before_5047.rs`. Do not edit by
hand; to write it again, run `write_fixture_5047.rs.txt` on that commit:

```bash
git worktree add /tmp/before-5047 d3d216c20
cp write_fixture_5047.rs.txt /tmp/before-5047/flotilla/crates/flotilla-provisioning/tests/write_fixture_5047.rs
cd /tmp/before-5047/flotilla
FIXTURE_OUT=<this directory> cargo test -p flotilla-provisioning --locked --test write_fixture_5047 -- --ignored
```

- `decided.sqlite`: the decided store at home `alpha` (`VACUUM INTO` a copy). Its
  `account_binding_candidates` holds 15 rows and `account_binding_exclusions` 3, beside 5
  bindings (drawn among seven with two excluded, then regranted, a second epoch and a usage
  limit; pinned; drawn then rebound, so the first is closed; revoked) and one provision, and the
  11 log entries that wrote them.
- `bundles/NN-<kind>.cbor`: each binding's and the provision's archive bundle, as that build's
  archive ships one: its entries, their changes and its snapshot, with its tables named.
- `expected.json`: every binding's spec and the credentials' limits as that build read them back.
