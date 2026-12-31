# Codex hook evidence

`../codex-hooks-list.json` was recorded with the codex-cli the `harness-codex`
stdlib layer pins, using `python3 record-trust.py`, which refuses any other
version and stores it beside the response. The script exhausts the subscriptions
in hooks.rs, starts app-server in an isolated CODEX_HOME, calls hooks/list,
then trusts Codex's own currentHash values and records a second hooks/list.
No model request or hook command runs. Hashes are never computed by the
recorder. Keep the response exactly as recorded. Refresh both when the pin
moves. The screens of its hook review are
Cleat's, in `cleat/recognizers/fixtures/codex`.
