# The inbox

What is waiting on someone is flotilla's `inbox` table
(`flotilla/docs/tables.md`). Wheelhouse shows it in two places and works
nothing out about it: which rows wait, how many there are, what each is about
and what can be done with it all come from the table and the verbs
catalogue. No message kind and no verb's name is in Wheelhouse.

## The workspace

**Open Inbox** opens a **Workspace** with two Views: the table as a list, and
beside it a View that follows what is selected
([following-panels.md](following-panels.md)). There is one per participant
and window; opening it again selects it. An agent's row in the sidebar has
**Open its inbox**, which is the same workspace over that agent's inbox.

The saved link is `flotilla:/tables/inbox?…`. It names no daemon and no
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
  **More…** has every verb, each with a form of its described parameters.
- A verb that only reads, or that takes a set of rows, is left out: the page
  has nowhere to show the one's answer, and one row to give the other.

A verb that asks first names what it runs on. Its question is a template over
its subject's table: a row's own verbs fill it from the row, and those of what
the row is about from that subject's address, which gives its name alone.

Whether a verb can be run on what a row is about is for the server to say;
its refusal is shown beside the buttons, and what was typed is kept.

## The summary

At the head of the sidebar: **Inbox**, how many wait, and the first of them,
each as the line the list shows, its `caption`. There is no number
when nothing waits. Choosing one opens the workspace at that item.

Its lower edge drags to list more or fewer, down to the one line, and
**Resize Inbox Summary** steps through none, a few and more from the
keyboard. The size is the window's (`inbox_lines`). In a short sidebar it
lists fewer, so that the sections keep the greater part.

The lines and the count are read again only when the table changed
(`wheelhouse-tables/src/summary.rs`).
