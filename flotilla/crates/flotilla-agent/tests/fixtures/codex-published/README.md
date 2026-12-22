# Codex rate-limit shapes, as the vendor publishes them

These are **not recordings**. No Codex login was available when #5045 was built, so no
real payload has been recorded yet. Each file is copied unchanged from a vendor source:

- `rollout-token-count.jsonl`: the token-count rollout line in openai/codex's own test,
  `codex-rs/rollout/src/tests.rs` line 57 at `rust-v0.179.0` (identical at `rust-v0.174.0`).
- `app-server-rate-limits-read.json` and `app-server-rate-limits-updated.json`: the
  `account/rateLimits/read` response and the `account/rateLimits/updated` notification in
  the app-server docs' "Rate limits (ChatGPT)" example
  (https://learn.chatgpt.com/docs/app-server.md, fetched 2026-12-21).

Replace them with recordings from a real Codex session at the crew image's version once
an operator has one. #5045's PR lists what to record.
