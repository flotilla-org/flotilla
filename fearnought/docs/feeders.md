# Feeders

A feeder is one process per harness, in whatever language its SDK needs. It
speaks JSON Lines on stdio, and the `fearnought` server serves what it writes
over the Agent View protocol (flotilla-org/wheelhouse#691). This page is the
contract a feeder implements; `crates/fearnought/src/bin/fearnought-test-feeder.rs`
is the smallest one.

```sh
fearnought serve --socket "$XDG_RUNTIME_DIR/fearnought/s.sock" \
  --control-socket "$XDG_RUNTIME_DIR/fearnought/c.sock" \
  --feeder 'fearnought-test-feeder --thread t1' --feeder 'fearnought-test-feeder --thread t2'
```

## The two sockets

| Socket | Serves | For |
|---|---|---|
| `--socket` | conversations: `/threads` and what is under it | whoever reads or joins them; it may be published, as Flotilla does through Tender |
| `--control-socket` | feeders: `GET` and `POST /feeders`, `GET` and `DELETE /feeders/{id}` | the program that runs the server; never published |

Each route is served on its own socket and is unknown (404) on the other. A
server given no control socket has no feeder control: its feeders are those
`--feeder` named.

## Adding feeders

The server starts only the feeders it is given, with `--feeder` or
`POST /feeders` (`{"argv": [...]}` or `{"command": "<line>"}`, and an optional
`cwd`, and an optional `env`). `GET /feeders` lists them and their state. A
feeder inherits the server's environment, with `env`, a map of variables,
added for that feeder only. It ends, with whatever it started, when the server
does, even one killed outright.

Each entry of `GET /feeders` (and the reply to `POST`) lists `threads`: the
threads the feeder has declared with a `Hello`, each `{"threadId", "parent"}`
(`parent` only when the `Hello` named one), in the order first declared. A
thread declared again keeps its place. The reply to `POST` comes as the
feeder starts, so it lists what is declared by then, which may be nothing;
`GET` has the rest. This is how a caller learns a thread id only the harness
knows. With `"until": "declared"`, the reply waits for the feeder's first
thread, or for its exit (its entry then says why), so a caller can give that
thread a run as soon as the reply comes: a thread takes no run before its
feeder declares it, and a feeder may load its harness for a while first.
`GET /feeders/<id>` gives one feeder's entry, and with `?until=declared` waits
the same way: for a caller that lost the reply to its `POST`. With
`?until=exited` it waits for the feeder's exit, however long the feeder runs:
its entry then says why it exited. A server told to stop refuses the wait
(503), and a reply that breaks off says that the server may have ended.

## stdout

Every line is one JSON object: a contract event, or a reply.

- **The declaration** comes first: a `Hello` with no `threadId`, carrying the
  contract version (`2`) and the feeder's capabilities. A feeder whose first
  line is anything else, or whose contract differs, is refused and killed.

  ```json
  {"type":"Hello","contract":2,"capabilities":{"input":true,"modes":["steer","queue"],"withdraw":true,"commands":true,"roots":[{"path":"/w","local":true,"search":true}]}}
  ```

  With `"withdraw": true`, a watcher can take back a prompt it queued
  behind a running turn (`"mode": "queue"`) before that prompt starts.
  A root with `"search": true` is searched through the server, which names
  the route in the `Hello` it serves. Capabilities left out are off. A
  feeder's own `input` says whether it takes controls at all: a watch-only
  feeder, such as a log translator, declares none (or `"input": false`) and
  gets nothing on stdin, so none of its threads take input, stop, search a
  root or serve a task's output.
- **A thread's declaration** is a `Hello` naming its `threadId`. Its
  `capabilities` replace the feeder's for that thread, as a subagent's
  `"input": false`. Its `title`, `cwd` and `parent` are what `GET /threads`
  lists. A feeder may send it again as they change.
- **Events** are the contract's (`crates/conversation-events`), each naming
  its `threadId`: runs, messages, tool calls, interrupts, and state documents
  (`status`, `checklist`, `tasks`, `commands`, and `rate-limits`, the
  harness's own report of the account's usage windows: the app-server's from
  the Codex feeder, the SDK's `rate_limit_info` from the Claude one; and
  `model`, the model in force, from the ACP feeder). A run
  that failed ends with a `RunError`, not a `RunFinished`: its `message` is
  the harness's own words, its `code` the harness's name for the error, and
  its `resetsAt`, when a usage limit ended it, when that resets, in
  milliseconds since the epoch, if the harness says. The server numbers each
  thread's events itself, so a `seq` a feeder writes is replaced. A thread is
  served from its first event. Thread ids are one namespace across feeders:
  a thread's controls go to the feeder that wrote to it last.
- **Replies** answer controls. They carry the control's `id` and no `type`:
  `{"id":"7","result":…}`, or `{"id":"7","error":{"kind":…,"reason":"…"}}`
  with `kind` one of `refused` (400), `not_found` (404), `conflict` (409),
  `unavailable` (503) or `internal` (500). A reply with `"more": true` is
  followed by more replies to the same id.

## stdin

Controls, one per line, each with an `id` the feeder answers with exactly one
reply (or a run of them, ending with one without `more`). A feeder answers a
control it doesn't know with `not_found`.

| `control` | Fields | Result |
|---|---|---|
| `run` | `threadId`, `input`: the body of `POST /threads/{id}/run`, as AG-UI's `RunAgentInput` (`messages`, `resume`, `mode`) | anything; the server answers 202 |
| `stop` | `threadId` | `{"stopped": bool}` |
| `withdraw` | `threadId`, `messageId`: the `id` of a run's queued user message | `{"withdrawn": bool}`: `false` if it had already started or was never queued, which is no error |
| `stop-task` | `threadId`, `taskId` | `{"stopped": bool}` |
| `read-output` | `threadId`, `taskId` | `{"data": "…", "mediaType": "text/x-ansi"}`, in as many replies as it likes; the first names the media type |
| `search` | `threadId`, `query`, `limit` (1 to 500) | `[{"path": "src/lib.rs", "kind": "file"}]` |

Each control comes from one of the server's routes:

| Route | Control |
|---|---|
| `POST /threads/{id}/run` | `run` |
| `POST /threads/{id}/stop` | `stop` |
| `POST /threads/{id}/withdraw`, with `{"messageId": "…"}` | `withdraw` |
| `POST /threads/{id}/tasks/{taskId}/stop` | `stop-task` |
| `GET /threads/{id}/tasks/{taskId}/output` | `read-output` |
| `GET /threads/{id}/files?q=…&limit=…` | `search` |

The server refuses `withdraw` (409) for a thread whose capabilities lack it.
The queue is not shown to watchers, so only the watcher that queued a
prompt knows its id; the server doesn't check who withdraws it.

The server checks a run before passing it on: a message to a thread that
takes no input, an answer to an interrupt it never saw, and a second answer
to one interrupt are refused there. The first answer wins, whichever watcher
sends it, and the feeder sees only that one. An answer the feeder refuses can
be given again.

A run whose user message has an `id` the thread was given before is accepted
and not passed on, so a caller that lost an answer can offer the run again.
If the feeder has yet to answer the first try, the repeat waits for the same
answer; if the feeder refuses it, the message was not given and may be offered
again. The server knows an `id` by the events it keeps, and by a list of the
prompts it gave that the thread doesn't show yet, such as queued ones.
`GET /threads/{id}/given` answers that list as
`{"repeats": true, "messages": [{"id", "content"}]}`. A server that doesn't
recognise repeats answers it 404.

A thread whose `status` turns `idle` holds nothing: the server then forgets the
prompts it took and never showed, as a stop drops them. So a feeder shows `idle`
only once every prompt it accepted is shown or dropped.

A feeder that resumes a thread tells its history, with the ids its prompts
were given under, before it declares the thread.

## stderr

Diagnostics only. The server passes it through to its own. The entry of a feeder
that failed gives the last of it as `output`, beside `why`; its conversations'
readers aren't told it.

Feeders are trusted: the server bounds neither a line's length nor how
much a feeder writes. Both its endpoints are owner-only: a Unix socket at mode
0600 in a directory only its owner can reach, or a named pipe whose default
DACL lets only its creator, SYSTEM and Administrators write.

## Stopping a feeder

`DELETE /feeders/{id}` closes the feeder's stdin, sends it and what it started
TERM (Windows has none), and kills whatever of them is left after two seconds.
On Windows what it started is killed as the feeder exits. The reply, the
feeder's entry, comes once it has exited and its threads are settled as
below; stopping one that has exited again answers the same. So a feeder that
reads stdin to its end should exit when it ends.

## When a feeder exits

What it started ends with it, and it is not started again. A feeder that closes
its stdout is given a second to exit, and is then ended. Its threads stay
served, read-only. A run it left open, or a run waiting on an interrupt, ends
with a `RunError` (`"code": "feeder_exited"`), and a `status` other than `idle`
becomes `idle`, so no thread stops silently.

## History

The server keeps each thread's newest `--buffer` events (100,000 by default).
A watcher resuming after an event it still keeps gets the events since; one
resuming from older, or from another server's numbering, starts over from a
snapshot of the newest `--page` bytes (256 KiB) of whole turns, restating the
latest of each state document. Pages back stop at the oldest kept event.

## The feeders here

| Feeder | Harness | Run it |
|---|---|---|
| [`feeders/codex`](../feeders/codex/codex-feeder.mjs) | Codex, through its app-server | `node feeders/codex/codex-feeder.mjs (--url ws://127.0.0.1:PORT \| --spawn [--codex PATH]) (--new [--cwd DIR] \| --thread ID) [--approval POLICY] [--model M] [--config KEY=VALUE]...` |
| [`feeders/claude-sdk`](../feeders/claude-sdk/claude-sdk-feeder.mjs) | Claude, through the Agent SDK, on the account's OAuth credentials (`claude login`, or `CLAUDE_CODE_OAUTH_TOKEN`); an `ANTHROPIC_API_KEY` in the environment is not passed on | `npm ci --prefix feeders/claude-sdk`, then `node feeders/claude-sdk/claude-sdk-feeder.mjs (--new [--session-id UUID] [--cwd DIR] \| --session ID) [--permission-mode MODE] [--model M] [--claude PATH] [--settings SOURCES] [--settings-file FILE] [--mcp-servers JSON]` |
| [`feeders/acp`](../feeders/acp/acp-feeder.mjs) | Any harness that speaks the Agent Client Protocol, from a data entry in `feeders/acp/harnesses`: OpenCode (`opencode`) | `node feeders/acp/acp-feeder.mjs --harness NAME (--new \| --thread ID) [--cwd DIR] [--model M] [--approval ask\|never] [--home DIR] [--key-file FILE] [--program PATH]` |
| [`feeders/claude-log`](../feeders/claude-log/claude-to-events.py) | Claude Code's session logs, watch-only | `python3 feeders/claude-log/claude-to-events.py TRANSCRIPT.jsonl --follow` |

flotillad reads its crews' Claude Code transcripts with a translator of its own,
`flotilla/crates/flotilla-connector-claude-code/src/conversation.rs`, held to the same
`fixtures/claude-code` recordings: change both together. It reads Codex's rollouts too
(`flotilla/crates/flotilla-connector-codex/src/conversation.rs`), showing each tool as the Codex feeder
does: a change to how that feeder shows one belongs in both.

The Codex feeder needs Node 22 or later, for its WebSocket. With `--url` it
reaches an app-server started elsewhere. With `--spawn` it starts
`codex app-server` itself (`--codex PATH` names the program, `codex` by
default), listening on a loopback port it picks, and ends it when it exits,
whether its stdin closed, it was sent TERM or the app-server went first; one
feeder is then one process tree, which the server ends whole. Run by hand and
killed outright, it leaves the app-server running.
Run by hand, it exits as soon as its stdin ends. Codex says nothing when it is ready, so the
feeder tries the port until it accepts. It trusts the
app-server it is pointed at, so `--url` should stay on loopback, and it stops
background terminals through the app-server's experimental API, which it
asks for. `--approval` sets Codex's policy for the turns it starts:
`untrusted`, `on-request` or `never`. `--model` names the model the thread
starts or resumes on, so its caller knows it rather than Codex's default.
`--config KEY=VALUE`, as often as needed, is Codex's own `-c` for the
app-server `--spawn` starts: it changes this session and no config file.

`--new` makes up the session's id; with `--session-id UUID` it starts the new
session with that id, so a caller knows the thread before launch. The id is
refused with `--session`, which resumes a session under its own.

The Claude SDK feeder's session is Claude Code's own, as in a terminal: it has
Claude Code's system prompt, and loads the settings, `CLAUDE.md`, skills,
agents and commands of its home and working directory. That includes a
developer's allow rules, which answer approvals: `--settings ''` loads none of
it, and `--settings user,project,local` names what to load. `--settings-file`
lays a settings file over them, as `claude --settings` does, and
`--mcp-servers` adds MCP servers, a JSON object by name, beside those it loads.

It runs the `claude` on its PATH, or the one `--claude` names, and the one the
SDK bundles only where there is none, so a machine has one version to move.
SDK 0.3.N is released with Claude Code 2.1.N; keep the two together.

The Claude SDK feeder's test loads a scripted stand-in for the SDK, which
`FEARNOUGHT_CLAUDE_SDK` names; unset, the feeder imports the SDK itself. What
the stand-in sends for a turn that failed was recorded from the real SDK and
Claude Code: `record-turns.mjs` runs them against an API on loopback that
refuses every request, with no login, and writes `recordings/`.

### The ACP feeder

One feeder process runs one harness process, with one session, over stdio, and ends it when it exits.
What differs between harnesses is data ([feeders/acp](../feeders/acp/README.md) names the fields), and
beyond it the feeder uses only what the harness advertises: `steer` where it has `_session/steering`,
subagents where it tells of them, `session/load` to resume. A second prompt during a turn is refused by
ACP harnesses, so the feeder holds the queue itself.

- **Account.** The key is read from `--key-file`, else from the entry's variable in the feeder's
  environment, and passed on in the harness's environment only. With neither, the feeder says so and exits
  before it declares a thread, as it does when the harness refuses `--model`. A key refused later ends the
  turn with a `RunError`, `auth_required`. With `--home`, the harness's settings, logins and sessions are in
  that directory and not the user's own.
- **Model.** The state document `model` holds the model in force, a JSON string, for a harness that names
  one: left without `--model`, it picks its own.
- **Turns nobody prompted.** A harness may go on by itself, as OpenCode does when a background subagent
  reports, and ACP marks neither the start nor the end. Output outside a prompt starts a run. It ends once
  the harness answers the entry's `turnProbe` that no turn runs and nothing has come for a second; without
  a probe, once nothing has come for `quiet` and no tool call is open. The thread stays `running` while a
  subagent does, and until its report has been answered or shown to have no answer. A background shell
  holds it nothing: ACP doesn't tell of its end, and it may be a server that never ends.
- **Stop.** `session/cancel` ends a prompted turn. A turn nobody prompted has no cancel: its session is
  closed and resumed, where the harness can do both, after those of its running subagents.
- **Prompt ids.** A history names its prompts by the harness's ids. The feeder keeps the ids they were given
  under, with a hash of each text, in `fearnought-prompts` in `--home`, and tells the history with them.
- **Conversation log.** A harness whose entry names a `log`, and that has a `--home`, has its conversation
  written to `conversations/THREAD.jsonl` there, for flotilla to ship, read back and restore from. OpenCode's
  comes from a plugin, added to the configuration in its environment beside any the user has: each
  finished message is written once, in the shape OpenCode imports, with its subagents' among them. The turn
  under way is ended and the last of it written before the feeder exits. On a resume the saved messages are
  read once, through a server of OpenCode's own that then ends, and the file is given what it lacks; a
  message that was cut off is marked `cutOff`; a turn that ended before its reply began, and messages that
  could not be read, are marked `missing`. Sessions that the home does not have, or has only some of,
  are imported from the file, in place of what it has of them. Where OpenCode does not take them the
  feeder exits and says so, and the next start imports them again, as it does after one that was
  killed part-way. An import is waited for while OpenCode answers or uses the processor, and given up
  after 20 s of neither. The account's key is written `[key]`.
- `--approval never` answers each permission with the harness's own allow option.

`ci/test-feeders.sh` (`buck2 test //fearnought:feeder-tests`) runs each feeder's tests, against a scripted stand-in
for its harness, and then `fearnought-client` against the server running
each one.
