# Cards

What a card shows is worked out once, in the core (`wheelhouse-core/src/card.rs`).
A client asks for a subject's card and gets its header and a list of parts with
their values, and only draws. The model knows nothing of a window or of C, so the
web page uses it too. [Sidebar rows, hover cards and docking](sidebar-cards-and-docking.md)
says where cards appear and how they behave.

## Facts

A fact is one column's value in one row, with the column's name, title, type,
roles, unit, most and levels as its table describes them. Nothing is looked up by
table, so a table a server adds later needs no change here.

A card's rows are:

- **its own:** every row that names the subject, and the badges of rows that open
  it (an agent's terminal says its tool and model). Where two rows have a column
  of one name, the first listed table with a value says it.
- **its parents and children**, by the keys that say so. Of a crew's agents, each
  seat's current launch.
- **rows its rows name, and rows that name its**, by keys that don't say how the
  two are related. Two tables of one listed kind are the same record, not a link.
- **rows further on,** where a kind says so: a crew's hosts, through its vessels.

Parents, children and the subject are in tables the provider holds already. The
rest are read by watches narrowed to the rows a card on screen needs
(`wheelhouse-tables/src/cards.rs`): a client names the cards it shows
(`Sidebar::show_cards`), and a card that goes takes its watches with it. Cards
with the same link share a watch. At most 64 are open at once; a link past that is
left out. Logs and the parts of a record are never read, and a row with neither a
subject nor a caption is left out, as it has nothing to call it by. The cards are
read again when a row they could use changes. With nothing changed, a frame reads
and allocates nothing.

An entity no table describes, such as a Git worktree, and one whose rows haven't
come, has the facts its detail template labels, as hover cards do.

## Header

No Profile changes the header: the title, what it is referred to by, what its kind
is called, its icon, its project, its mark and its state. The theme gives the
project's colour; with no project it is neutral. The icon is the one its chip has,
else its kind's. The mark is *needs you*, *failed*, *working* or *quiet*. A state
ranked ok or neutral is over, so it is quiet; one ranked critical has failed; one
its table leaves unranked among ranked ones is going on.

## Parts

| Part | Shows | With less room |
|---|---|---|
| `question` | what it asks of the person | less of its text |
| `agents` | each agent: mark, tool, model, what it does and since when | fewer, then how many more |
| `figures` | numbers with a unit, and counts of linked rows | the rest counted |
| `levels` | numbers out of a total: a column's maximum or natural range, percents, or `1/2` | fewer |
| `checks` | values their table ranks | the rest counted |
| `links` | linked rows, with their mark and state | the rest counted |
| `badges` | values with the `badge` role | the rest counted |
| `excerpt` | text with the `body` role | less of its text |
| `facts` | what is left, with its title | fewer |

Each part says the width and lines it needs, and the fewest it makes do with.
`Card::fit` takes a room: it leaves out parts too wide, then shortens from the last
part up, and only then leaves parts out, from the last.

A fact is shown once. What the header or an earlier part shows is not repeated, two
facts with one title and value are one, and a value that only repeats a name on the
card is dropped. Ids, addresses, references (they are links), trees and a plain
"no" are not for people, unless a Profile names the column.

To add a part, add an entry to `SHAPES` and a `Content` (`card/parts.rs`), and name
it in a Profile. A client leaves out one it doesn't know, and the core a name it
doesn't know.

## Profiles

A Profile says which parts, in what order, and for each part what it takes
(`checks.of`) and its most rows (`facts.rows`). `card/profiles.json` has the
built-in ones: a table for every kind, and one laid over it for kinds that differ.
A kind is data there, never a branch in code, as are the few things its types and
roles can't say, such as which column is a change request's title. What a part takes
is a list of tests, in order: a column's name, `role:badge`, `type:datetime`,
`measure` (a number with a unit), `level`, `ranked` or `*`, each with `=value` or
not.

Cards and the overview's levels and items use one resolver (`profiles.rs`). A later
rung wins, field by field: built-in, source, shared, what a program chose for its own
subject, the person's choice for the kind, the area's, and the card's own. On each
rung the Profile comes first and then the edits. A name is looked for among the
person's, then the shared, then the built-in. A Profile with `based-on` is laid over
that one.

The person's choice for a kind is a setting of theirs, `card_profiles`
(`convoy=Compact, cr=Detailed`), and is part of "You". It isn't part of a
Presentation: a Presentation says how one surface arranges its items and can be
shared, where this is how one person likes a kind of thing wherever it is. A
Presentation's own choice is the area's, and wins over it. With none, a card is
Standard.

## Not here yet

The native client and the web page don't draw these cards yet
([wheelhouse#1027](https://github.com/flotilla-org/wheelhouse/issues/1027)), and no
part draws a graph, a live view or a picture
([wheelhouse#1028](https://github.com/flotilla-org/wheelhouse/issues/1028)).
