# Codex hook regression evidence

`trust-dialog.txt` is the dialog captured in flotilla-org/flotilla#3724.
`review-modified.txt` reconstructs the reported Interrupt details using the
browser labels, timeout and footer of the Codex release `CODEX_VERIFIED` names
(`../../adapter.rs`); it is not a terminal capture. The other review files are
the rendered bodies (right padding removed) of upstream snapshots in that
release's `codex-rs/tui/src/bottom_pane/snapshots`:

- `review-events.txt`: `hooks_browser_events_with_review_column`
- `review-handler.txt`: `hooks_browser_review_needed_handler`
- `review-untrusted.txt`: `hooks_browser_untrusted_enabled_handler`
- `review-managed.txt`: `hooks_browser_managed_handler`

`../codex-hooks-list.json` was recorded with the codex-cli the `harness-codex`
stdlib layer pins, using `python3 record-trust.py`, which refuses any other
version and stores it beside the response. The script exhausts the subscriptions
in hooks.rs, starts app-server in an isolated CODEX_HOME, calls hooks/list,
then trusts Codex's own currentHash values and records a second hooks/list.
No model request or hook command runs. Hashes are never computed by the
recorder. Keep the response exactly as recorded. Refresh all of these when the
pin moves.
