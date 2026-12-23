# Verbs as MCP tools

`flotilla mcp` serves the daemon's verbs, and one tool that reads its tables, to an agent as
[MCP](https://modelcontextprotocol.io) tools over stdio (#4201; design #4182 rulings 6 and 7). A harness launches it as a stdio MCP
server; in Claude Code's `.mcp.json`:

```json
{"mcpServers": {"flotilla": {"command": "flotilla", "args": ["mcp"]}}}
```

It is the `flotilla-mcp` sibling binary (#4249): `flotilla` runs it from its own directory and
passes this host's daemon socket and config directory, so `flotilla` itself carries no MCP code.
Hosts ship it; vessels and the crew harness config follow in #5022.
It starts no daemon, and serves only this host's: `flotilla mcp` refuses `--daemon` and `FLOTILLA_DAEMON`.

## Tools

Each verb the daemon lists to the caller (`GET /verbs`) is one tool, beside [`table_read`](#reading-tables):

| Tool field | From the verb |
| --- | --- |
| `name` | its name with `.` as `_` (`convoy.abandon` is `convoy_abandon`): MCP allows `.`, the Claude API refuses it |
| `title` | its label |
| `description` | its help, then `Applies when:` and its `when` conditions |
| `inputSchema` | `subject`, or `subjects` for a verb that picks `each` or `set`; its parameters, each described by the doc comment on its field in the verb's declaration (`help` in `verbs_params`); an optional `invocation` id |
| `annotations` | `readOnlyHint` and `destructiveHint` from its effect, `idempotentHint` from its declaration |

A broken verb lists no tool, nor, for a crew, a verb no crew may call. A verb's `confirm` is not
an elicitation: the harness asks its user before a tool call as it does for any tool.

## Calls

A verb's call is `POST /verbs/{name}` with the agent's own credentials: the socket's peer is the agent's
process, and in a vessel its crew claims ride in the claims header, as the vessel CLI's do. The
daemon checks and records the agent as the caller. A subject that is not done (`not_applicable`,
`refused`, `failed`) makes the result `isError`, naming each subject and why, such as the `when`
condition that failed; a refusal of the whole call is `isError` with the daemon's message. The
answer is the result's `structuredContent`.

Calls run side by side, each answered as it finishes, so a `convoy_wait` holds up no other tool.
`notifications/cancelled` drops the call it names: nothing answers it, and its wait ends at the
daemon too. What a verb had already changed stays changed. When the input ends, unanswered calls
are dropped the same way and the process ends.

## Reading tables

`table_read` reads any described table through the daemon's `/tables` routes
([tables](tables.md)), and changes nothing:

| Arguments | Answer |
| --- | --- |
| none | the tables, by kind (`GET /tables`) |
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

`more` is false on the last page. A `.log` table has no cursor, and `next` says to read on by
`home` and `sequence`. A row longer than an answer is an error naming its widest columns; leave
them out of `columns`.

The routes accept the user, and refuse a crew in a vessel (#4345): its call is `isError` with the
daemon's refusal.

## Context

At startup the adapter resolves its caller's context once (#4272): in a crew's vessel, its role in
its convoy within its convoy's project (`project:flotilla/convoy:<convoy>/role:coder`), or the
address `--context` names, such as `project:flotilla`; an operator's context from the checkout's
project is #5023. A partial subject address in a call
completes under it, and the tool listing and the server's instructions say what it is.
