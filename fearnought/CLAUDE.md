# Working in Fearnought

- Comments must earn their place: only why, invariants, non-obvious constraints or a decision link. No doc comments that restate code, and no module headers that repeat a brief.
- Import paths; don't qualify them inline.
- Use rigging crates where Rust serves HTTP or encodes CBOR (`rigging-http-serve`, `flotilla-cbor`).
- Declare rigging once in `[workspace.dependencies]` by `branch = "main"`, never a `rev`; `Cargo.lock` holds the commit.
- Keep PRs reviewable. Past about 3k lines in total, split into a short stack that compiles and tests at each step.
- Gates: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`.
