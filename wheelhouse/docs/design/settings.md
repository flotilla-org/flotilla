# Settings

A setting is a typed value: a switch, a count, an amount, a color or text. It
is never an expression. The core owns what settings there are and how they are
read (`crates/wheelhouse-core/src/settings.rs`); a frontend finds what is saved
and hands it over.

## The table

`settings/table.rs` lists every setting under what keeps it: the user, the
project, a window, a workspace, or a View of one kind. An entry has the
setting's name, type, default, a slider's range, label, description, and the
switch that must be on (or off) for lists to show it. A user's setting is part
of "You", unless its entry says `on_device()`. To add a setting, add an
entry. In C, read it with `rd_setting_b32_from_name`, `_u64_`, `_f32_` or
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

## You

What a person changed, the same on every device, is one KDL file. The core
reads, checks and writes its text (`settings/you.rs`); the host keeps the text,
and nothing else reads it.

```kdl
// What you've changed in Wheelhouse. Anything not here has its default.
theme "Solarized (Light)"
font_size 13
workspace_animations false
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
- Comments, layout and settings this build doesn't know are kept.
- A line that can't be read, or whose value isn't of its setting's type, is
  reported with its number and the rest is used. Until it is fixed nothing is
  written to the file; what is changed meanwhile lasts until Wheelhouse quits.
- If the file changed since it was read, it is read again before a save, and
  the changes made here go over it.
- Changes made to the file by hand are read when Wheelhouse starts.

### This device

Some settings are only ever a device's: fonts, which are files on it; what may
drive or read the app (`automation`, `accessibility`, the clipboard); the Mac's
window furniture; `direct_cleat_attach`; the tool strip's section sizes. They
are never read from the person's file; one found there is kept, and said to do
nothing.

Any other can differ on one device. Changing a setting changes it everywhere,
unless this device already differs, and then only here. A settings page says
which: "You", "This device" or "Default", with "Only on this device" and "Same
as everywhere" to go between them. A theme from a file of yours stays on the
device, which is the one sure to have it.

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

The shape is what Panel Ground, Panel Corner Radius, Panel Gap, Panel Border,
Rounded Corner Amount, Tab Style, Row Padding, Section Padding and Small Controls
are when they aren't set. It is the window's theme's; a workspace with a theme of its own
takes only its colors. Your own settings, and your own theme colors, win over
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
