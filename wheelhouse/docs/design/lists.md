# Lists

The command palette, the settings lists, the theme and View pickers, a new
tab's commands, recent projects and the file picker are one thing: rows a
person searches, moves through and picks from, or changes in place. The core
decides which rows there are, in what order, and what is selected
(`crates/wheelhouse-core/src/lists.rs`). A frontend supplies what only it
knows, and draws.

## Where rows come from

A list View's `expression` names what it lists, in order, separated by commas:

| Name | Rows |
|---|---|
| `query:commands` | The commands marked for the palette |
| `query:tab_commands` | Those that open a tab |
| `query:config.$<id>` | The settings of one config node: a View, workspace or window |
| `query:user_settings`, `query:project_settings` | The settings of the user or the project, to find one by name; the pages are [Settings](settings.md#the-pages) |
| `query:recent_projects` | Recent projects, latest first |
| `query:themes` | The built-in themes, then the files in the theme folder |
| `query:views` | The Views a person can open |
| `query:tables` | The tables each subscription's server lists: those linked to an open table first, then its main tables, then their parts and logs, each by title |
| `query:files` | The folder in the query's path, folders first |

It is a list of names. Nothing is evaluated, and an unknown name lists nothing.

Commands, projects, themes, Views and files belong to the host, which adds
them one at a time. Settings come from the core's own table
([settings.md](settings.md)): the host only says what is saved. The user's
settings start with a notice when `you.kdl` has a mistake in it. An amount
declared where C code uses it is added by the host, with its default and range.

## Search

A row is listed when every word of the query is somewhere in what the row can
be found by, in any case, with no two words sharing the same place:

- a command: its name, its description, its tags or its key bindings
- a setting: its name in the settings file, its label or its description
- a table: its title, or what it holds
- anything else: its label

Words are looked for within one of these at a time. Rows keep the order they
were added in: search leaves rows out and never reorders them, but for a
subscription's tables, where those found by title come before those found by
what they hold. In a file list
the needle is what follows the query's last slash.

## Selection and editing

Nothing is selected until a person moves. Return takes the selected row, or
the first when none is. A new query selects nothing; the same query filled
again keeps the selection on its row, which is known by what it stands for and
not by its place. Moving by one row goes round from either end through
"nothing selected". Moving by a page stops at the ends.

A setting saves what is typed as it is typed, all of it one change to undo
([settings.md](settings.md#changing-one)). A theme, or one of a few values,
saves only once the text names one, and finishing the edit takes the first theme the text finds. A
switch or slider saves the value it is moved to. A finished value the setting
can't have is refused, and the setting stays as it was.

A setting's row says where its value comes from, and offers to give this
device its own or to go back to the same as everywhere.

## When it is filled

The host fills the list again when the names, the query, the config tree, the
person's settings, the
declared amounts or a listed folder change, and not otherwise. An unchanged
frame reads the rows it shows and allocates nothing in the core
(`crates/wheelhouse-ffi/tests/list_allocations.rs`).

`native/src/uishell/uishell_lists.c` is the native host. Its rows are drawn by
the list row in [page-parts.md](page-parts.md).
