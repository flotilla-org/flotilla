Rollouts of Codex threads, recorded for these tests against a stand-in model on loopback and with no
login: `codex-0.179.0` and `codex-0.174.0` through the app-server, `codex-0.179.0-tui` in the
terminal, stopped mid-turn. The working directory is renamed `/workspace/example`, and strings over
200 characters outside `event_msg` lines, which are Codex's own instructions, are cut.

`*.events.jsonl` is what `fearnought/feeders/codex/codex-feeder.mjs` makes of the same session's
`turn/started`, `item/completed` and `turn/completed` notifications.
