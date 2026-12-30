# Panels that follow another panel's selection

A **View** can show whatever another View has selected: a list with its
detail beside it. It works between any two Views, and nothing in it is
about messages. The rules and state are the core's
(`wheelhouse-core/src/following.rs`), so every frontend has them; the native
part is `native/src/uishell/uishell_follow.c`.

## The saved form

A following View is an ordinary **Slot**, whose **View Spec** is
`selection: {of: <slot key>}`: the key of the Slot it follows, in the same
**Workspace**. It is made, saved, moved and closed as any Slot is.

What is *selected* is not in it. That is how one device is looking at the
workspace, so the followed View keeps its selected item, by the item's
address, with its own **Presentation State**, and reports it again when it
opens. Saving the item in the Slot would change a shared record each time
someone moved down a list.

## One report per change

The followed View reports its selection once each time it changes
(`wheelhouse_select`), and never on a frame where nothing did. A report
holds the item's address, its title, what it is about (the best to show
first) and its own text as Markdown. A table's row has for text the fields its
table shows by default that it has a value for, then links to the rows it is
joined to by either table's foreign keys, unless one of its columns has the
role `body`, which is then the whole text.

What the follower shows is worked out from that: the first thing the item is
about that something can show, a conversation before anything else, else the
item's text. That is a provider Slot's resolution like any other, so the
View is replaced in place under the same **View Address**: no tab is added,
the panel stays, and one that isn't ready shows the text until it is.

A View that follows is named by its item. Its header has the title, a note
when it follows nothing any more, and **Open**, which gives the item a
workspace of its own.

## When the followed View goes

- **It has nothing selected**: the follower says to choose something, unless
  there is nothing to choose.
- **It closes**: it reports nothing, so the follower keeps the item it had,
  and its header says its list is closed. Bringing the Slot back brings the
  relationship back, as its key is the same.
- **It is itself a follower**: it has no selection to give, so what follows
  it shows nothing.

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
