# Conversations

`GET /v1/conversations/{session}/events` is an agent session's conversation as
[conversation events](../../fearnought/crates/conversation-events), read as
Fearnought's `GET /threads/{id}/events` is: the same encodings, `Hello` first, `after=<seq>` to
go on from an event, and `before=<seq>&limit=<n>` for a page of older ones. `{session}` is the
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
| 404 | `unknown_session` | No such session is known here |
| 501 | `not_served` | A Codex or Fearnought crew's, or a session Flotilla did not start |
| 503 | `unavailable` | It cannot be read now, as while its host is out of reach |
| 500 | `unreadable` | It cannot be read: it was never shipped, or its vessel cannot follow a file |

A crew's log is closed once all of it is saved. Where it was not (its store or its vessel was lost
at the end), the vessel's file is read instead while it is there, at the crew's own host. Otherwise
the saved part is sent and ends with a `RunError` whose `code` is `log_not_closed`: what followed
may be missing.

A subagent's own conversation is not served, nor are the checklist and background-task documents
Fearnought's feeders keep: those add up a whole transcript, and this reads one from its end.
