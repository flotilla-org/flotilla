# Settings

A setting is a typed value: a switch, a count, an amount, a color or text. It
is never an expression. The core owns what settings there are and how they are
read (`crates/wheelhouse-core/src/settings.rs`); a frontend finds what is saved
and hands it over.

## The table

`settings/table.rs` lists every setting under what keeps it: the user, the
project, a window, a workspace, or a View of one kind. An entry has the
setting's name, type, default, a slider's range, label, description, the page
and group of Settings it is on, its choices where it has only a few values, and
the switch that must be on (or off) for lists to show it. A user's setting is
part of "You", unless its entry says `on_device()`. To add a setting, add an
entry: that puts it on its page too. A user's or project's setting without a
page is listed nowhere, and a test names those there are. A setting that is taken
away goes in `REMOVED`: one in someone's file stays there and isn't read, and
nothing says so. In C, read it with `rd_setting_b32_from_name`, `_u64_`, `_f32_` or
`rd_setting_from_name`, or a View's own with `wh_view_setting*`. Reading a
setting as a type it isn't is a bug, and asserts.

`rd_tweak_f32(name, default)` declares an amount in C, with no entry.

## Where a value comes from

The first of these that has a value wins:

1. the View (its Presentation State, then its node)
2. the panel (its Presentation State)
3. the workspace
4. the window
5. this device
6. you
7. the project

With no value anywhere, the setting has its default: the first of those scopes'
that has one. The user's defaults for the settings that shape the window are
their theme's. A window has the user's text size, row height and tab height
until it has its own.

An empty value is no value.

## The pages

Settings opens in a workspace of its own, from the sidebar's foot, the menu and
Cmd+comma (Ctrl+Alt+S elsewhere), and the sidebar takes you back. There its
pages are listed in the [tool strip](../core/sidebar-design/tool-strip.md#a-views-places),
and the search stays at the top of the page. A project's settings are the same
workspace at the project's page.

It is an ordinary View all the same: one put beside a terminal, or saved in a
workspace before Settings had its own, stays where it is and picks its pages
itself.

The workspace's template also lists Fleets ([mac-app.md](../mac-app.md#joining-a-fleet)),
which is a View of its own and no part of Settings: neither the Settings View, the strip
nor the core's settings know of it. It is under "Connected to", after all of Settings'
places, since a strip lists one View's places together. **File > Connect to Your Fleet**
goes to it there.

Its pages are arranged by whose they are: You, then the
project. A fleet has nothing to set yet, so none is there. Under You are Theme,
Text, Window and panels, Sidebar and tabs, Terminal, Keys, Overview, and Privacy
and access. A search looks on every page.

![The Theme page in the dark theme, at a wide pane](settings/theme-dark-wide.png)

![Sidebar and tabs in the light theme, at a narrow pane, with a row's menu](settings/menu-light-narrow.png)

What is on a page is the core's (`settings/screen.rs`): groups of questions, a
type of `rigging-question` that any screen that asks things can use. A question
has a name, a label, help, a kind, a value, its choices, where the value comes
from, and what undoing gives. The page is made when it opens and when something
on it changes, and an idle frame allocates nothing
(`crates/wheelhouse-ffi/tests/settings_page_allocations.rs`).
`native/src/uishell/uishell_settings_page.c` draws any question by its kind, so
a new setting needs no drawing code. Only the themes' pictures, the color
sliders and the name of a theme to save are drawn for one page.

Window and panels has `mac_native_menu_bar`, on by default: the menus are in the
Mac's own menu bar. Off, and on Windows and Linux, a button in the window's
corner opens them. There is no setting for a bar of menus in the window.
`focus_menu_bar_with_alt`, under Keys, has Alt go to that button. Both are in
[ADR 0006](../adr/0006-chrome-placement-system.md).

A window's, a workspace's and a View's own settings are in their lists
([lists.md](lists.md)), as is an amount declared in C. The command
`find_setting` lists yours by name.

## Changing one

`Settings::change` (`settings/change.rs`) is the one way: the pages, the lists
and the commands all go through it, by `rd_setting_change` in C. It takes a
setting's name, `project.<name>` for a project's, or `theme_color <tags>`, and

- a value, or nothing to put it back to default;
- another step of the change before it, as a drag or typing makes;
- Undo;
- "Only on this device", or "Same as everywhere".

It applies at once. Undo takes back the setting's last change since Wheelhouse
started, a whole drag at once. Where there was none, it takes away what the
person or this device has.

"Only on this device" keeps a change to this device. Where the person changed
the setting since Wheelhouse started, theirs goes back to what it was before its
last change, and this device has the new value. Otherwise this device starts
from theirs, which stays. Undo takes back all of it.

A value that isn't of the setting's type changes
nothing.

## You

What a person changed, the same on every device, is one KDL file. The core
reads, checks and writes its text (`settings/you.rs`); the host keeps the text,
and nothing else reads it.

```kdl
// What you've changed in Wheelhouse. Anything not here has its default.
theme "Solarized (Light)"
font_size 13
drop_shadows false
theme_color "tab recessed" "#191919ff"

shortcuts {
    goto_line remove="main+g" add="main+l"
    search_backwards remove="main+r"
}
```

- It holds only changes. A setting put back to its default leaves the file, and
  so does a shortcut, so a default added or changed later reaches everyone.
- `main` is Cmd on a Mac and Ctrl elsewhere; a recorded shortcut with that key
  is saved as `main`. `ctrl` and `super` (or `cmd`) mean that key exactly. The
  others are `alt` and `shift`. Key names are in `settings/shortcuts.rs`, with
  the default shortcuts.
- `remove` takes a default away, on every platform even where its keys differ.
  A shortcut a person added wins over a default with the same keys.
- Comments, layout and settings this build doesn't know are kept. So are those
  that were removed (`REMOVED` in `settings/table.rs`), and nothing is said.
- A line that can't be read, or whose value isn't of its setting's type, is
  reported with its number and the rest is used. Until it is fixed nothing is
  written to the file; what is changed meanwhile lasts until Wheelhouse quits.
- If the file changed since it was read, it is read again before a save, and
  the changes made here go over it.
- Changes made to the file by hand are read when Wheelhouse starts.

### This device

Some settings are only ever a device's: fonts, which are files on it; what may
drive or read the app (`automation`, `accessibility`, the clipboard); the Mac's
window furniture; `direct_cleat_attach`; whether the tool strip is wide, and its width. They are
never read from the person's file; one found there is kept, and said to do
nothing.

Any other can differ on one device. Changing a setting changes it everywhere,
unless this device already differs, and then only here. Settings says which:
"You", "Only on this device", "From the theme" or "Default". A row's ⋯ goes
between them, with "Only on this device", "Same as everywhere" and "Put back to
default". A theme from a file of yours stays on the
device, which is the one sure to have it.

### The footer's shortcuts

`footer_shortcuts` has the commands in the sidebar's footer, in order. They are
added, moved and removed in the footer itself, while arranging
([notices.md](notices.md)). It is a setting like any other: in the file only
when it differs from the default, Settings alone, and able to differ on one
device. A command this build doesn't know stays in the file and isn't shown.
Settings is always there.

### Where the native app keeps them

`native/src/uishell/uishell_you.c` keeps `you.kdl` in the folder for things a
person may share between devices, beside their Dashboards
(`uishell_dashboard.c`), or beside an explicit `--user` file. The user file has
this device's settings, those that differ from yours under `this_device`.

Where there is no `you.kdl`, what the user file has that differs from the
defaults is read into one, once. That leaves the user file byte for byte as it
was, and what it held stays in it after this device's settings change too, for
an older build. A default shortcut missing from it comes back, since the file
can't say whether it was removed or is newer.

## Themes

A theme is colors and a shape, in a KDL file that `rigging-theme` reads (its
README has the format). Three come with the app. Your own are the `.kdl` files
in the `themes` folder of Wheelhouse's app data, read again when one is
saved; a mistake in one is a notice that names its line.

Background, Moving and See-through, under the themes, are the person's word over
any theme's [background](theme-backgrounds.md). What was chosen in Welcome
Background, which they replace, is carried over (`settings/you.rs`).

On the Theme page, choosing a theme changes the app, which is the preview. A
color changed there is kept as yours, `theme_color` in your file, over whichever
theme you use; what a theme works out from its background, text and accent
follows yours.

"Save as a theme" writes the colors and shape you see as a file in the themes
folder, which it makes where there is none, and chooses that theme. Your own
colors and shape settings are then the theme's: they leave your file, and this
device's own, so the next theme you choose is as it is
(`Settings::choose_saved`). One Undo of the theme takes back the choice and
gives them back, but for one you changed again since. A name whose
file is there already is refused, and if the file can't be written, nothing
changes.

The shape is `panel_ground`, `panel_corner_radius`, `panel_gap`,
`panel_border_px`, `rounded_corner_amount`, `tab_style`, `row_padding`,
`section_padding`, `small_controls` and `tool_strip_wide` when they aren't set.
It is the window's theme's; a workspace with a theme of its own takes only its
colors. Your own settings, and your own theme colors, win over
any theme.

Where no theme has a saved name, Default is drawn instead, light for a name that
ends in "(Light)", and you are told once.

## What is saved elsewhere

Text, as the user or a control wrote it. Switches are written `1` and `0`, and
read as `true` and `false` too. Numbers are read in decimal, with C's `0x`,
`0b` and `0` prefixes, and with or without a trailing `f`. A value outside a
slider's range is used as it is.

A value that can't be read as its setting's type gives the default. The user is
told once for each such value, and it stays in the file as it was.
