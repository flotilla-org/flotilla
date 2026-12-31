# Workspace variables

A **Workspace** has named values that its **Views** share. One View sets a
variable and any others read it: a list with its detail beside it, a table
narrowed by the row chosen in another, a chain of three. It works between any
Views, and nothing in it is about messages or tables. The rules and state are
the core's (`wheelhouse-core/src/variables.rs`, `following.rs`), so every
frontend has them; the native part is
`native/src/uishell/uishell_follow.c`.

## Variables

A variable has a name and a type: `item`, `items`, `condition` or
`time-range`. A View that sets it and one that reads it agree on the type, and
that is all either knows of the other.

What a variable *holds* is how one device is looking at the workspace, so it is
never in the shared record: saving it would change that record each time
someone moved down a list. The View that sets it keeps what it has chosen with
its own **Presentation State**, by the item's address, and sets it again when
it opens.

- **Only a person sets a variable.** A change in what a View reads never makes
  it set another, so variables can't chase each other round a loop.
- **Nothing chosen is a value.** A View that shows the variable says to choose
  something, and a table narrowed by it shows everything.
- **Several Views may set one**: it holds what was set last.

## What a View can do

Each kind of View says what it can set, and what types can narrow it, in
`data/views.kdl`:

```kdl
view "table" {
  sets "row" type="item"
  narrowed-by "item"
}
```

`row` is one of the kind's *outputs*. No other code asks what kind a View is:
a kind that isn't in the file neither sets nor is narrowed.

## The saved form

A View that shows a variable is an ordinary **Slot**, whose **View Spec** is
`Variable: {name, prefer}`. It is made, saved, moved and closed as any Slot is.
Beside its slots a workspace saves the variables the person made there:

```json
"variables": { "selection": { "type": "item", "set_by": { "u:3": "row" } } }
```

`set_by` names the Slots that set it, and from which output. **Show Selection
Beside** makes both. A template's variables are read from the template and not
saved ([workspace-layouts.md](workspace-layouts.md#template-views-and-variables)).

Before variables, a follower named the Slot it followed, `Selection: {of}`. A
record that has one is converted when it is read, and prefers a conversation, as
every follower did then.

## Setting one

A View sets its variable once each time its choice changes
(`wheelhouse_select`), and never on a frame where nothing did. A choice holds
the item's address, its title, what it is about (the best to show first) and its
own text as Markdown. A table's row has for text the fields its table shows by
default that it has a value for, then links to the rows it is joined to by either
table's foreign keys, unless one of its columns has the role `body`, which is
then the whole text.

## Showing one

What the View shows is worked out from the item: the first thing the item is
about that something can show, else the item's text. `prefer` names a **Facet**
to take before the others where there is one; the inbox's template prefers
`conversation`. That is a provider Slot's resolution like any other, so the View
is replaced in place under the same **View Address**: no tab is added, the panel
stays, and one that isn't ready shows the text until it is.

It is named by its item. Its header has the title, a note when it follows
nothing any more, and **Open**, which gives the item a workspace of its own.

## Narrowing a table by one

A table's link can name a variable in its `scope`, as `bind.<name>`:

```
scope=harbour == bind.harbour && state == "open"
```

The conditions joined by `&&` are taken one by one. One that names a variable is
left out while the variable holds nothing, and otherwise has the item's address
in its place when the table is read: the server never sees `bind.<name>`. The
rows are read again in place, so columns, sorting and scrolling stay. A row
selected here stays selected when narrowing takes it from the list, as only a
person moves a selection.

## When the followed View goes

- **It has nothing selected**: the follower says to choose something, unless
  there is nothing to choose.
- **It closes**: it reports nothing, so the follower keeps the item it had,
  and its header says its list is closed. Bringing the Slot back brings the
  relationship back, as its key is the same.
- **It reads a variable itself**: it goes on setting its own, so a third View
  can show what is chosen in a second that the first narrows.

An item that leaves the list by someone else's doing stays shown until the
user moves on, so nothing typed for it is taken away. After an action here,
the item now in its place is selected, else the one before it, else nothing.

## Drafts

What is typed for an item is kept by its address, in memory, while the
window lives. Choosing another item and coming back finds it.

## Room for one

A host that hasn't room for both asks the core which to show
(`wheelhouse_following_shows`), giving the room and the least it needs. The
followed View shows until its item is entered (a click on a row, or Enter),
then the follower does until it is left (**‹ List**, or Escape). A follower
that has something of its own to show with nothing selected, such as a box to
write in, can be entered then too (`wheelhouse_selection_stands`). The two
panels keep their saved sizes, and both show again when there is room.

The one that shows has the room of both, and the host names the pair with a
resize of a boundary (`Arrangement::with_held_room`). So the boundary stays
where it is let go, and the two share the new room as they shared the old.
Which of them show is not decided again until the drag ends.

## Keys

In the followed View the arrows move the selection and Enter goes into the
follower: to the box to write in where it has one, else to its content. Tab
moves between its controls and its content, though a terminal, once in it,
keeps every key. Escape closes an open menu or form, then goes back to the
followed View.
