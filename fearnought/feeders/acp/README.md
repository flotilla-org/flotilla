# ACP recordings

Real sessions of OpenCode 2.7.0 over `opencode acp`, on an OpenCode Go key and
`opencode-go/deepseek-v4.1-flash`, recorded by `record.py`. Never edit them by hand; record them again:

    OPENCODE_API_KEY=... python3 record.py --opencode PATH --out recordings/opencode-VERSION

| Recording | What it shows |
|---|---|
| `tools-resume-load` | A file edit and a shell command; then, in new processes, `session/resume` (no replay) with a further turn, and `session/load` (replays the history) |
| `permission` | `session/request_permission` allowed once, then rejected: the rejection ends the whole turn as `cancelled` |
| `cancel` | `session/cancel` during a shell command, then another turn |
| `steer` | During a turn, a second `session/prompt` is refused and `_session/steering` is `injected`; while idle a steer answers `promptRequired` |
| `subagent` | A background subagent outlives the turn that started it. Its updates come as `opencode/session/child_update`, and the parent then replies with no prompt and no end marker |
| `refused-key` | The prompt fails with -32000, "Authentication required" |
| `no-key` | Choosing the model fails with -32602, "model not found" |
