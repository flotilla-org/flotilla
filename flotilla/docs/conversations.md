# Conversations

`GET /v1/conversations/{session}/events` is an agent session's conversation as
[conversation events](../../fearnought/crates/conversation-events), read as
Fearnought's `GET /threads/{id}/events` is: the same encodings, `Hello` first, `after=<seq>` to
go on from an event, and `before=<seq>&limit=<n>` for a page of older ones (50 unless `limit` says, and at most 500: a
larger `limit` gets 500). `{session}` is the
session's address, `host:<home>/convoy:<convoy>/role:<role>/session:<name>`, percent-encoded as one
path segment. Whoever may read [`/tables`](tables.md) may read it, from any host of the fleet: a crew
is read at its vessel while it runs, through its host's front door where that is another host,
and from its shipped [session log](configuration.md#session-logs) once it has finished.

A Claude Code or Codex terminal's transcript is translated as it grows. A Fearnought crew's own
server has its conversation already, and its stream and pages are passed on; once the crew has
finished, what its harness wrote is read as a terminal's is, where its harness is one of those.

It is there to read: `Hello` offers no input, stop, withdrawal or questions, whatever a Fearnought
crew's own `Hello` says. A `seq` grows and is
the same however the event is read, but is not consecutive; `earlierItems` is 0 at the start and
an estimate elsewhere; and a page can hold the result of a call that is further back. A Fearnought
crew's events are numbered otherwise once it has finished: `after` one that was live starts over with a
snapshot, and `before` one is refused as `renumbered`. The stream closes when the session has ended.
Any other end is an error in the body, as when a reader has fallen too far behind: ask again with `after`.

| Status | `code` | |
|---|---|---|
| 404 | `no_conversation` | The session has started no conversation yet: ask again while it runs |
| 404 | `unknown_session` | No such session is known here, or it ended more than a week ago and is no longer listed |
| 501 | `not_served` | A harness whose transcripts are not read yet, or a session Flotilla did not start |
| 503 | `unavailable` | It cannot be read now, as while its host is out of reach |
| 500 | `not_saved` | The crew has ended and nothing of its conversation was kept |
| 500 | `renumbered` | The `before` is from a Fearnought crew's live conversation, and the crew has finished: open its conversation again |
| 500 | `unreadable` | This build cannot read its record, or its vessel cannot follow a file |

A crew's log is closed once all of it is saved. Where it was not (its store or its vessel was lost
at the end), the vessel's file is read instead while it is there, at the crew's own host. Otherwise
the saved part is sent and ends with a `RunError` whose `code` is `log_not_closed`: what followed
may be missing.

A reader that comes back with `after` when nothing was kept is sent that same ending in place of
`not_saved`. The `message` of a refusal is written for the person reading it; the daemon's log has the
detail.

A message flotilla delivered to a crew has an `origin`, and its text without the header flotilla framed
it with: `human` from a person, `peer` from another crew, and `orchestrator` from flotilla itself or a
supervising crew. `name` is the sender as a person reads it, a crew's role and, where that is another
convoy's, the convoy: `reviewer of Fix the parser`. `address` is a crew's address, and `relation`, `rule`,
`subject` and `expects` are what else the header said. The brief a crew starts on has no header, and is
`orchestrator` `flotilla` with the `rule` `brief`.

A header says how its message ends, `until end`, and that line, `[end]`, follows the message; a message that has
such a line itself ends with `[end 2]`, and so on. So a prompt that holds several messages is shown as
several, each from its own sender, whatever one of them quotes. One where other words share a header's or an
ending's line keeps its text whole, as `orchestrator` `flotilla`: whose each word is cannot be told. A prompt
framed before endings were written, or of more than 20 messages to a Fearnought crew, does too, if it holds
several headers.

A subagent's own conversation is not served; an OpenCode crew's shipped log has it, for
`flotilla session-log read`. Where OpenCode ended in the middle of a message, or what it had saved could not
be read, a `system` message from `harness` says so in its place. A terminal crew has no checklist or background-task
documents, as a Fearnought crew does: those add up a whole transcript, and this reads one from its end.

A Codex terminal differs from a Codex Fearnought crew in what Codex saves of it: a call is shown
once it has finished; a command that an interruption stopped may be missing, or come after its turn's end; and
output is cut where Codex cuts it.
