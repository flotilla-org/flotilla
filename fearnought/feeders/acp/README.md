# The ACP feeder

`acp-feeder.mjs` runs any harness that speaks the [Agent Client Protocol](https://agentclientprotocol.com)
over stdio. [docs/feeders.md](../../docs/feeders.md#the-acp-feeder) says how it is run and how it behaves.

## Adding a harness

What differs between harnesses is in its entry, `harnesses/NAME.json`. `name` and `command` are all it needs:

    { "name": "Plain", "command": ["plain", "acp"] }

| Field | What it says |
|---|---|
| `name` | What the harness is called in messages |
| `command` | The program and its arguments; `--program` replaces the program |
| `env` | Variables it is always given |
| `home` | Variables that put its state in `--home`, written `{home}` |
| `key` | The variable that holds its account's key. With one named, no key is an error and the harness is not started |
| `model` | The session option that chooses the model. Without one, `--model` is refused |
| `asking` | Variables that make it ask before it acts, given unless `--approval never` |
| `usageLimit` | The error code of a prompt refused at a usage limit; its `data.retryAfterMs` says when that ends |
| `turnProbe` | Content for `_session/steering` that the harness never takes: refused while a turn runs, `promptRequired` while none does. Used only where steering is advertised |
| `quiet` | Without a `turnProbe`: the milliseconds with no output after which a turn nobody prompted is over (10,000) |
| `subagents` | How it tells of subagents, used only if it advertises `advertised`: the notification `update`, the `_meta` key `asker` on a subagent's permission request, and where in a call's `rawOutput` the subagent it `started` is named |
| `log` | For a harness whose own state is no log: which of `logs/` writes one (`as`), the `command` it reads the saved sessions with, and for how long that may do nothing before it is given up (`quiet`, in ms; 20 s). Used with `--home` only |

A harness's launch command is in the [ACP registry](https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json).

## Recordings

`recordings/opencode-2.7.0` holds real sessions of OpenCode 2.7.0 over `opencode acp`, on an OpenCode Go key and
`opencode-go/deepseek-v4.1-flash`, recorded by `record.py`. `replay.mjs` plays them for the feeder's tests. `kept-sessions.mjs`
stands in for OpenCode's server where a test needs the sessions to change.
Never edit them by hand; record them again:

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

`recordings/opencode-2.7.0-scripted` holds what a paid model can't be made to do on cue: the same OpenCode, on a
scripted model on loopback, with no key.

    node record-scripted.mjs --opencode PATH --out recordings/opencode-VERSION-scripted [RECORDING ...]

| Recording | What it shows |
|---|---|
| `unprompted` | The parent's reply to a background subagent, and what the turn probe answers before, during and after it |
| `unprompted-stop` | `session/cancel` does nothing to such a reply; closing the session ends it, and the session resumed takes a prompt |
| `subagent-stop` | A running subagent ended by closing its session, then its parent's: no reply follows |
| `question` | OpenCode's question tool as `elicitation/create`, answered |
| `log` | A call, a subagent, a compaction, and OpenCode ended mid-turn, then a turn of a new process; with what it gave a plugin (`record-plugin`) and what its server said it had saved |
| `log-waiting` | OpenCode ended while it waits for the model's first word, then a turn of a new process; with the same as `log` |
