# Working in Fearnought

- Comments must earn their place: only why, invariants, non-obvious constraints or a decision link. No doc comments that restate code, and no module headers that repeat a brief.
- Import paths; don't qualify them inline.
- Use rigging crates where Rust serves HTTP or encodes CBOR (`rigging-http-serve`, `flotilla-cbor`).
- Rigging's crates come by path from the root `Cargo.toml`'s `[workspace.dependencies]`.
- Keep PRs reviewable. Past about 3k lines in total, split into a short stack that compiles and tests at each step.
- Gates, from `fearnought/` as CI runs them. The tree's one Cargo workspace makes `--workspace` cover every project, so scope to fearnought's packages with `pkgs=($(python3 ../flotilla/ci/affected/selection.py --all --project fearnought))`: `cargo fmt "${pkgs[@]}" --check`, `cargo clippy "${pkgs[@]}" --all-targets --locked -- -D warnings`, `cargo test "${pkgs[@]}" --locked`, and `buck2 test //fearnought:feeder-tests` (ci/test-feeders.sh; Node 24, Python 3.12).
