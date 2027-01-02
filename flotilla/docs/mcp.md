# Verbs as MCP tools

`flotilla mcp` serves the daemon's verbs, and one tool that reads its tables, to an agent as
[MCP](https://modelcontextprotocol.io) tools over stdio (#4201; design #4182 rulings 6 and 7). A harness launches it as a stdio MCP
server; in Claude Code's `.mcp.json`:

```json
{"mcpServers": {"flotilla": {"command": "flotilla", "args": ["mcp"]}}}
```

It is the `flotilla-mcp` sibling binary (#4249): `flotilla` runs it from its own directory and
passes the daemon it resolved, so `flotilla` itself carries no MCP code. The server is
`rigging-mcp`, which any service of verbs and tables can use; who calls, and the context an address
completes under, are flotilla's.
Hosts and vessels ship it, and [a crew's harness is launched with it](#a-crews-harness).
It serves [the daemon the command names](configuration.md#the-daemon-a-client-uses), this host's or a
fleet's through this machine's Tender, and refuses one reached over `ssh://`. It starts no daemon.

## Who is calling

A crew calling through `flotilla mcp` is that crew: its claims say so, and nothing here applies to it.

Any other agent is known by an **AgentSession** of its own on this host (#5323). Its first tool call
makes the session; connecting and listing tools do not. The harness's own id for the conversation
finds it again, so a conversation resumed under the same id is the same session:

| Harness | Where the id is |
| --- | --- |
| Claude Code | `CLAUDE_CODE_SESSION_ID` in the server's environment |
| Codex | `sessionId` in each tool call's `_meta`, else `threadId` |

Codex's `sessionId` is its root thread's id, which its subagents share, so they are one session
though each has a connection and a `threadId` of its own. The first id a connection gives is its id
throughout; a call's comes before the environment's. An agent whose harness gives no id has no
session: its calls run, and are recorded, as the user.

Claude Code says its `--continue`, and `--resume` without an id, may give the server a new id: such a
conversation is a new session.

What the agent does is recorded as its session, in `made_by`: the session's own record says which
harness and thread it is, and in `on_behalf_of` whom it works for. A message it sends is from its
address. It may do what this machine's user may do. What its convoys come to, and what is sent to
it, reach it through [`session_wait`](#hearing-from-flotilla).

| Address | Of |
| --- | --- |
| `host:<home>/session:<name>` | the session, which is also its inbox |
| `host:<home>/session:<name>/message:<id>` | a message to it |

The server holds one stream open to the daemon from the first call until it exits
(`POST /v1/session`). The session's `channel` is `Attached` while a stream of its conversation is
open and `Detached` once the last one closes. When the daemon stops, the server tries until it is back,
at most 30 seconds apart, and opens the stream again, though the agent makes no call: its session and
address are the ones it had, however long the daemon was away.

A detached session stays, and the same conversation finds it again:

- while a convoy it started is open or its end is still to be told;
- while a message to it waits;
- while it awaits the reply to a message it sent, until the reply comes, or the message is withdrawn or
  expires;
- in any case for five minutes after its last stream closed, or after the daemon started if that is
  later.

A reply request has no time limit of its own. A message its receiver never took is dropped after 30 days,
which ends the wait; one that another such session took and never answers holds both sessions.

After that it ends, and the conversation's next call makes a new session with a new address. An agent
that does not come back is ended so too.

### Hearing from flotilla

flotilla can't type into an agent it did not start, so the agent asks, with `session_wait` (#5459):

```
session_wait {}
  -> { "events": [ { "message": "host:kiwi/session:outside-7f3a/message:m1",
                     "from": "project:flotilla/convoy:fix-login/role:coder",
                     "about": "project:flotilla/convoy:fix-login",
                     "text": "Convoy Fix login asks: keep the old cookie name? …",
                     "needs_answer": "host:kiwi/session:outside-7f3a/message:m1" } ],
       "more": false }

message_answer { "subject": "host:kiwi/session:outside-7f3a/message:m1", "text": "Yes, keep it" }

session_wait { "received": ["host:kiwi/session:outside-7f3a/message:m1"] }
```

It names no convoy and no session: the daemon knows the session by its connection. An event is one of:

- a convoy it started ended, with its report;
- a convoy it started asks a question;
- a convoy it started can't be placed yet, and why, once for each reason;
- a message someone sent it;
- a reply to a message it sent, with `in_reply_to` naming that message.

**How to wait.** After starting a convoy, call `session_wait`. When it returns, act on the events, then
call it again with the `message` of each event you have read in `received`. Go on while you expect
news. A call returns at once with everything waiting, oldest first; else with the first event to
come; else with no events at its `timeout` (50 seconds unless given, 180 at most, and a longer one is
cut, which `timeout_cut` says). `more` says others did not fit: call again.

**How to wait for hours.** Run `flotilla wait` as a background command and end your turn. It calls
`session.wait` until there is news, prints the same answer and exits:

```
flotilla wait --received host:kiwi/session:outside-7f3a/message:m1
```

It waits as the session `flotilla mcp` has from the same shell, known by `CLAUDE_CODE_SESSION_ID` or
`CODEX_THREAD_ID`, and for ever unless `--timeout` gives seconds. It goes on through a restart of the
daemon as the same session, so a reply to a message sent before the restart ends it. It exits 0 with
news, 3 with none by the timeout, and 1 or 2 when it fails. It refuses a person at a shell, an agent whose harness names no conversation, and a crew, whose messages are typed to it. `flotilla wait
--for`, which waits for a condition, is going; this form stays.

| Harness | When a background command ends |
| --- | --- |
| Claude Code, in Claude Desktop too | [its result is a new turn](https://code.claude.com/docs/en/goal#background-work-defers-evaluation); in a local session it has [no time limit](https://code.claude.com/docs/en/tools-reference#time-limit-for-background-commands) |
| Codex | nothing wakes the agent ([openai/codex#32188](https://github.com/openai/codex/issues/32188)). The command can queue a message to its thread as it ends: `flotilla wait; codex queue --thread "$CODEX_THREAD_ID" --message "flotilla wait ended: read its output" --resume` ([`codex queue`](https://learn.chatgpt.com/docs/developer-commands?surface=cli#cli-codex-queue)) |

The Codex row is from its documentation and source, not from a trial in Codex Desktop. `--resume` needs
Codex's local daemon running, and only warns when it cannot resume the thread. A Codex subagent's
shell names its own thread, not its root's, so run it from the root thread.

**Nothing is lost.** Being returned is not being received, as a call may be cut off. Until you name an
event in `received`, answer it or acknowledge it, the next wait returns it again, marked `again`. One
that could not be received is listed in `not_received` with why, such as a question someone else
answered meanwhile. Cancelling a wait takes nothing. Events wait while the agent's app is closed or
the daemon restarts, for up to 30 days.

**To answer**, call `message_answer` on the address in `needs_answer`. That is the only way to answer
needed: the text reaches the crew that asked as its next turn.

**Who else hears a question.** One the session takes is the session's. A person hears it too when the
session does not take it: after 5 seconds when no wait returned it, or 2 minutes when one did. An open
connection is not listening. The person is the one the session [works for](#whom-it-works-for), else
whoever holds the project's `operator` role. The first answer counts and closes the other copy. A
stall flotilla noticed itself, rather than one a crew declared, goes to the person alone.

**Sending.** `session_send` sends a session a message: any crew, person or session may, to its
address. With `"expects": "reply"` the answer comes back to whoever sent it.

`convoy_wait` is not for these sessions: it is left out of their tools where the harness's id is in the
environment, as Claude Code's is, and refused where only a call gives it, as Codex's does. An agent
whose harness gives no id has no session to send to: it uses `convoy_wait`, and `session_wait` refuses
it, as it does a person at a shell, whose messages are in their inbox.

### Whom it works for

`flotilla mcp --for robert` says whom the agent works for:

```json
{"mcpServers": {"flotilla": {"command": "flotilla", "args": ["mcp", "--for", "robert"]}}}
```

The session shows it as `on_behalf_of`, here `person:robert`; without `--for` it is empty, which is
unknown. The name must be one the fleet's designation lists as a person, else each tool call is
refused and says so. It is the agent's claim, not proof: it grants nothing, and no permission check
reads it. It is set when the session is made and does not change: a conversation that returns with
another `--for` keeps the first.

## A crew's harness

Each Claude Code and Codex crew is launched with `flotilla mcp` as the server `flotilla_crew` (#5022), on
a new launch and on a resumed one:

| Launch | How it is named |
| --- | --- |
| Claude Code in a terminal | [`--mcp-config`](https://code.claude.com/docs/en/cli-reference) |
| Claude Code through its Fearnought feeder | the feeder's `--mcp-servers`, the Agent SDK's `mcpServers` |
| Codex in a terminal | [`-c mcp_servers.flotilla_crew=…`](https://learn.chatgpt.com/docs/config-file/config-reference) |
| Codex through its Fearnought feeder | the feeder's `--config`, the same `-c` on `codex app-server` |

It is part of the launch: no settings file is written, and the servers a person or a repository
configured still load. The name differs from `flotilla`, which [a person's own](#verbs-as-mcp-tools)
may have: that one stays beside it. A server that cannot start is reported by the harness, and the agent starts without
it. A feeder older than the option ignores it, and starts without the tools: rebuild the crew image.

Codex gives a server only the variables its config lists, so the launch lists the crew's claims and
those that find the daemon: a crew on its daemon's own host then calls as itself, not as the user.

**When a tool runs.** The tools have no more reach than the crew's `flotilla` command. Codex runs one unasked
where it runs commands unasked and outside its sandbox, as an unattended terminal crew's are. Elsewhere it
asks, and a feeder crew, which nobody can be asked for, is refused unless its Codex home turns the
sandbox off: the sandbox keeps its commands from the daemon's socket too.

**An administrator's fixed servers.** Claude Code exits when it is given a server beside a
[`managed-mcp.json`](https://code.claude.com/docs/en/managed-mcp), so where that file is, a crew is
launched without flotilla's.

**Sub-agents** may inherit the tools. The crew brief's rule covers them: only the crew's top-level
session calls them.

## Tools

Each verb the daemon lists to the caller (`GET /verbs`) is one tool, beside [`table_read`](#reading-tables):

| Tool field | From the verb |
| --- | --- |
| `name` | its name with `.` as `_` (`convoy.abandon` is `convoy_abandon`): MCP allows `.`, the Claude API refuses it |
| `title` | its label |
| `description` | its help, then `Applies when:` and its `when` conditions |
| `inputSchema` | `subject`, or `subjects` for a verb that picks `each` or `set`, or neither for one that acts on the calling session; its parameters, each described by the doc comment on its field in the verb's declaration (`help` in `verbs_params`); an optional `invocation` id |
| `annotations` | `readOnlyHint` and `destructiveHint` from its effect, `idempotentHint` from its declaration |

A broken verb lists no tool, nor, for a crew, a verb no crew may call, nor, for an agent known to have
a session, a verb such a session has another for (`outside` in `verbs`). A verb's `confirm` is not
an elicitation: the harness asks its user before a tool call as it does for any tool.

## Calls

A verb's call is `POST /verbs/{name}` with the agent's own credentials: the socket's peer is the agent's
process, and in a vessel its crew claims ride in the claims header, as the vessel CLI's do. The
daemon checks and records the agent as the caller ([who is calling](#who-is-calling)). A subject that is not done (`not_applicable`,
`refused`, `failed`) makes the result `isError`, naming each subject and why, such as the `when`
condition that failed; a refusal of the whole call is `isError` with the daemon's message. The
answer is the result's `structuredContent`.

Calls run side by side, each answered as it finishes, so a `session_wait` or `convoy_wait` holds up no other tool.
`notifications/cancelled` drops the call it names: nothing answers it, and its wait ends at the
daemon too. What a verb had already changed stays changed. When the input ends, unanswered calls
are dropped the same way and the process ends.

## Reading tables

`table_read` reads any described table through the daemon's `/tables` routes
([tables](tables.md)), and changes nothing:

| Arguments | Answer |
| --- | --- |
| none | the tables, by kind, and what each is called and holds (`GET /tables`, without the links) |
| `table`, `describe: true` | the table's columns: their types and the operators `where` takes (`GET /tables/{table}`) |
| `table` | a page of its rows (`GET /tables/{table}/rows`) |

A rows read takes the route's `where` (an array of conditions, all of which must hold), `columns`,
`sort`, `cursor`, `namespace` and `query`, and a `limit` of 1 to 200 rows (50 by default). The open
messages to the user, then the convoys:

```json
{"table": "message", "where": ["state == \"Pending\"", "inbox == \"project:flotilla/role:operator\""], "columns": ["address", "sender", "body"]}
{"table": "convoys", "columns": ["address", "status.phase"]}
```

A row's `address` is the subject the verb tools take, so a listed message goes to `message_answer`
as it is.

An answer holds at most 48 KiB of rows, so wide rows make a page shorter than its `limit`:

```json
{"table": "convoys", "rows": [{"address": "…", "status.phase": "Running"}], "more": true, "cursor": "…", "next": "call again with this `cursor` and the same `where` and `sort`"}
```

`more` is false on the last page. A row longer than an answer is an error naming its widest columns; leave
them out of `columns`.

The routes accept the user, and a crew, which reads every table and every row the user does,
another project's included (#4345). A caller in a vessel that no one crew there answers for is
refused, as `isError` with the daemon's refusal.

## Context

At startup the adapter resolves its caller's context once (#4272): in a crew's vessel, its role in
its convoy within its convoy's project (`project:flotilla/convoy:<convoy>/role:coder`), or the
address `--context` names, such as `project:flotilla`; an operator's context from the checkout's
project is #5023. A partial subject address in a call
completes under it, and the tool listing and the server's instructions say what it is.
