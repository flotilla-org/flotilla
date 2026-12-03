# Coding standards

Use these standards for judgement calls during implementation and review. Mechanical rules remain in rustfmt, Clippy and Dylint; see [CLAUDE.md](CLAUDE.md) for the exact CI commands.

- **Commits**: `type: lowercase description` — types: feat, fix, refactor, chore, docs. Present tense, no period.
- **Errors**: Provider methods return `Result<T, String>`. App-level uses `color_eyre::Result`.
- **Async**: `async-trait` for provider traits, `tokio::join!` for parallel refresh.
- **Enums over bools**: Prefer enum variants for state (e.g. `BindingModeId`, `TableIntent`, `LifecycleAuthority`).
- **Imports**: std first, external crates, then `use crate::...`.
- **Adding dependencies is fine** when they solve a real problem — don't reinvent the wheel.
- **Comments**: A comment states an invariant or a reason the code cannot show. It never restates what the code says, and it carries no provenance: issue numbers, ruling names, "added for" and change history belong in the PR, the issue or an ADR. A module or machine header says in a few lines what it is for, without listing its features. This applies to Quint specs as much as to Rust: a spec is only useful if it is concise enough to read.
- **`expect` over `unwrap`**: Prefer `.expect("reason")` over `.unwrap()` — it avoids having to reason about whether each `unwrap` is safe.
- **Data-touching design and review**: use the `production-shape` skill, with scales from [WORKLOAD.md](WORKLOAD.md) and any `WORKLOAD.md` nearer the code.
- **No speculative defensive checks**: Code trusts the model it was built against. Do not add a re-read, read-back, re-probe, verification pass or extra wait for a failure you cannot name a real cause for: one the system, a vendor or a harness actually produces. Every such check is paid by every user on every call. When a real failure mode exists, handle that case where it arises, or check it in conformance or sampled tests, never on the hot path. "In case the file was rewritten" or "in case the write didn't land" with no known producer is not a reason; reviewers delete these.
- **Correctness first**: Always favour correct solutions over "pragmatic" shortcuts. Get the architecture right rather than patching around structural problems.
- **Builders (`bon`)**: Use `#[derive(bon::Builder)]` on types with more than three fields, deep nesting, or many optional fields (e.g. `InputMeta`, `ControllerObjectMeta`, deep spec types). Use `#[builder]` on test-fixture functions instead of enumerating named variants (`meta_with_labels`, `meta_with_owner`). Struct literals remain fine for flat types with one or two required fields and no optionals.
- **Tracing**: Use structured fields, not format-string interpolation. Fields go before the message: `debug!(repo = %path.display(), %since, "issue incremental")`. Use `%` for Display, `?` for Debug, and shorthand `%var` when the field name matches the variable name.
- **Platform CI coverage**: Platform-specific code gets cfg-gated tests in its own crate; platform jobs pick them up through their fixed crate scope (the explicit list of crates each platform job tests; see [#2909](https://github.com/flotilla-org/flotilla/issues/2909)). Do not add lines to `ci/platform-tests/selectors.txt` (being retired, #2909). Add a CI job only for a new runner type or OS; otherwise put checks in an existing job on the same runner. Jobs, runners, triggers, permissions and secrets remain in privileged workflows.
