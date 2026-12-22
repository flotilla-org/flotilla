# Verbs as MCP tools

`flotilla mcp` serves the daemon's verbs to an agent as [MCP](https://modelcontextprotocol.io)
tools over stdio (#4201; design #4182 rulings 6 and 7). A harness launches it as a stdio MCP
server; in Claude Code's `.mcp.json`:

```json
{"mcpServers": {"flotilla": {"command": "flotilla", "args": ["mcp"]}}}
```

It is the `flotilla-mcp` sibling binary (#4249): `flotilla` runs it from its own directory and
passes this host's daemon socket and config directory, so `flotilla` itself carries no MCP code.
Hosts ship it; vessels and the crew harness config follow in #5022.
It starts no daemon, and serves only this host's: `flotilla mcp` refuses `--daemon` and `FLOTILLA_DAEMON`.

## Tools

Each verb the daemon lists to the caller (`GET /verbs`) is one tool:

| Tool field | From the verb |
| --- | --- |
| `name` | its name with `.` as `_` (`convoy.abandon` is `convoy_abandon`): MCP allows `.`, the Claude API refuses it |
| `title` | its label |
| `description` | its help, then `Applies when:` and its `when` conditions |
| `inputSchema` | `subject`, or `subjects` for a verb that picks `each` or `set`; its parameters; an optional `invocation` id |
| `annotations` | `readOnlyHint` and `destructiveHint` from its effect, `idempotentHint` from its declaration |

A broken verb lists no tool, nor, for a crew, a verb no crew may call. A verb's `confirm` is not
an elicitation: the harness asks its user before a tool call as it does for any tool.

## Calls

A call is `POST /verbs/{name}` with the agent's own credentials: the socket's peer is the agent's
process, and in a vessel its crew claims ride in the claims header, as the vessel CLI's do. The
daemon checks and records the agent as the caller. A subject that is not done (`not_applicable`,
`refused`, `failed`) makes the result `isError`, naming each subject and why, such as the `when`
condition that failed; a refusal of the whole call is `isError` with the daemon's message. The
answer is the result's `structuredContent`.

Calls run side by side, each answered as it finishes, so a `convoy_wait` holds up no other tool.
`notifications/cancelled` drops the call it names: nothing answers it, and its wait ends at the
daemon too. What a verb had already changed stays changed. When the input ends, unanswered calls
are dropped the same way and the process ends.

## Context

At startup the adapter resolves its caller's context once (#4272): in a crew's vessel, its role in
its convoy within its convoy's project (`project:flotilla/convoy:<convoy>/role:coder`), or the
address `--context` names, such as `project:flotilla`; an operator's context from the checkout's
project is #5023. A partial subject address in a call
completes under it, and the tool listing and the server's instructions say what it is.
