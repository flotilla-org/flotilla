# Conversations

`GET /v1/conversations/{session}/events` is an agent session's conversation as
[conversation events](../../fearnought/crates/conversation-events), read as
Fearnought's `GET /threads/{id}/events` is: the same encodings, `Hello` first, `after=<seq>` to
go on from an event, and `before=<seq>&limit=<n>` for a page of older ones (50 unless `limit` says, and at most 500: a
larger `limit` gets 500). `{session}` is the
session's address, `host:<home>/convoy:<convoy>/role:<role>/session:<name>`, percent-encoded as one
path segment. Whoever may read [`/tables`](tables.md) may read it, from any host of the fleet: a crew
is read from its vessel while it runs, through its host's front door where that is another host,
and from its shipped [session log](configuration.md#session-logs) once it has finished.

It is there to read: `Hello` offers no input, stop, withdrawal or questions. A `seq` grows and is
the same however the event is read, but is not consecutive; `earlierItems` is 0 at the start and
an estimate elsewhere; and a page can hold the result of a call that is further back. The stream
closes when the session has ended. Any other end is an error in the body: ask again with `after`.

| Status | `code` | |
|---|---|---|
| 404 | `no_conversation` | The session has started no conversation yet: ask again while it runs |
| 404 | `unknown_session` | No such session is known here, or it ended more than a week ago and its record is archived |
| 501 | `not_served` | A Codex or Fearnought crew's, or a session Flotilla did not start |
| 503 | `unavailable` | It cannot be read now, as while its host is out of reach |
| 500 | `not_saved` | The crew has ended and nothing of its conversation was kept |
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
supervising crew. `name` is the sender, and `relation`, `rule`, `subject` and `expects` are what else the
header said. A prompt that holds several headers keeps its text whole, as `orchestrator` `flotilla`:
nothing marks where one message ends, and a message may quote another.

A subagent's own conversation is not served, nor are the checklist and background-task documents
Fearnought's feeders keep: those add up a whole transcript, and this reads one from its end.
