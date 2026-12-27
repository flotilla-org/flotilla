# Working in Fearnought

- Comments must earn their place: only why, invariants, non-obvious constraints or a decision link. No doc comments that restate code, and no module headers that repeat a brief.
- Import paths; don't qualify them inline.
- Use rigging crates where Rust serves HTTP or encodes CBOR (`rigging-http-serve`, `flotilla-cbor`).
- Rigging's crates come by path from the root `Cargo.toml`'s `[workspace.dependencies]`.
- Keep PRs reviewable. Past about 3k lines in total, split into a short stack that compiles and tests at each step.
- Gates, from the tree's root as CI runs them (after `buck2/fetch-tools.sh`): `buck2/lint.py fmt`, `buck2/lint.py clippy //fearnought:` and `buck2 test //fearnought/...`, which includes `buck2 test //fearnought:feeder-tests` (ci/test-feeders.sh; Node 24, Python 3.12).
