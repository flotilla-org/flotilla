# The inbox

What is waiting on someone is flotilla's `inbox` table
(`flotilla/docs/tables.md`). Wheelhouse shows it in two places and works
nothing out about it: which rows wait, how many there are, what each is about
and what can be done with it all come from the table and the verbs
catalogue. No message kind and no verb's name is in Wheelhouse.

## The workspace

The inbox is a workspace template, `inbox` in
`templates/flotilla-default.kdl`, and no code knows it from another. It has two
Views: the table as a list, which sets the variable `message` from its row, and
beside it a View that shows `message`, preferring its sender's conversation
([following-panels.md](following-panels.md)). **Open Inbox** opens it
([workspace-layouts.md](workspace-layouts.md#opening-a-template-by-name)). An
agent's row in the sidebar has **Open its inbox**, which opens the template
`inbox-of` on that agent. There is one per participant and window; opening it
again selects it.

An open inbox follows its template, with the person's edits kept over it, as any
subject's workspace follows its own. An inbox saved before it was a template is an
ordinary workspace: it opens as it was, and **Open Inbox** opens the template's
beside it.

The template's link is `flotilla:/tables/inbox?…`. It names no daemon and no
reader: `reader=to` has whoever is here filled in when the table is opened,
so a saved workspace is right on another device.

### The list

A table's link can ask for the list layout (`rows=list`). Each row is two
lines: the fields with the `badge` and `place` roles and its age, then its
`caption`. The server's clock need not agree with this one, so a time it
marks `past` never reads as ahead. The tabs are filters over the fields
the server says can be filtered, so **Set aside** and **Everything** are
the same rows read again.

### What can be done

The buttons and forms are built from the catalogue
(`wheelhouse-tables/src/acts.rs`):

- A row offers its own verbs, and the verbs of the subjects its schema says
  it is *about*, with the parameters the row fills. A stopped crew's row so
  offers what can be done with its convoy, with the crew filled in. That
  is Binnacle's (`binnacle-described`'s `about.rs`) and holds for any table.
- A verb only a crew can run is left out, and so is one a person runs on
  other rows than this. The catalogue says which: `crew_only` and
  `person_when` (`flotilla/docs/tables.md`).
- What needs at most one text goes under the reply box, the likeliest last.
  Where no verb offered takes text there is no box, only the buttons.
- A verb that asks first and needs nothing typed is a button too. It opens the
  verb's form, which shows the question and the button that runs it.
  **More…** has every verb, each with a form of its described parameters.
- A verb that only reads, or that takes a set of rows, is left out: the page
  has nowhere to show the one's answer, and one row to give the other.

A verb that asks first names what it runs on. Its question is a template over
its subject's table: a row's own verbs fill it from the row, and those of what
the row is about from that subject's address, which gives its name alone.

Whether a verb can be run on what a row is about is for the server to say;
its refusal is shown beside the buttons, and what was typed is kept.

### Sending them a message

Another's inbox has a box at the foot of the panel beside the list that sends
them a message. It is about whose inbox it is, so it is there whatever is
selected, and when nothing is there to select.

Whom it is to and what it runs come from the server's `crew` table, which has a
row for each inbox that is a crew member's. The saved link names the inbox;
the row gives the name, the verb that sends a message (the column with the role
`message`) and, as an inbox row does, what fills the verb's parameters. While the
row names no verb, or the catalogue has none of that name a person can run, there
is no box. One's own inbox reads no such row (`wheelhouse-tables/src/addressee.rs`).

What is written is a draft kept for the inbox, so it stays while the selection
moves. Where all a selected row offers is **More…**, that sits beside the
message's button rather than in a card of its own.

## The section

**Inbox** is a section of the sidebar, declared in the template beside the
others and at the top by default. It is moved, resized, stacked, closed and
brought back as they are, and its place is kept in the same
arrangement ([sidebar-arrangement.md](sidebar-arrangement.md)). Closed, or
stacked behind another, it doesn't show its count.

A region is given a table's rows in place of entities:

```kdl
region "inbox" root-template="wheelhouse/inbox" form="compact" \
  table="flotilla:/tables/inbox?…" opens="inbox" order=0
```

`table` is a link, as a table View's: which table and which rows, in the
order the table gives them. `opens` names the workspace template that choosing
one opens, at that item; a name no template has is an error. The core parses and
checks both and gives them with the section.

Its heading carries how many rows there are, and no number when there are
none; it is then the heading alone. Its rows are the table's, each its
`caption`, and scroll like any section's when there are more than its height
holds. Choosing the heading's text opens the workspace, and choosing a row
opens it at that item. The heading's indicator collapses the section.

Only the lines near the view are read, and again only when the table or the
view changed (`wheelhouse-tables/src/summary.rs`).
