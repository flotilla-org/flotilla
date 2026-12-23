# Settings

A setting is a typed value: a switch, a count, an amount, a color or text. It
is never an expression. The core owns what settings there are and how they are
read (`crates/wheelhouse-core/src/settings.rs`); a frontend finds what is saved
and hands it over.

## The table

`settings/table.rs` lists every setting under what keeps it: the user, the
project, a window, a workspace, or a View of one kind. An entry has the
setting's name, type, default, a slider's range, label, description, and the
switch that must be on (or off) for lists to show it. To add a setting, add an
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
5. the user
6. the project

With no value anywhere, the setting has its default: the first of those scopes'
that has one. The user's defaults for the settings that shape the window follow
their `look`.

An empty value is no value.

## What is saved

Text, as the user or a control wrote it. Switches are written `1` and `0`, and
read as `true` and `false` too. Numbers are read in decimal, with C's `0x`,
`0b` and `0` prefixes, and with or without a trailing `f`. A value outside a
slider's range is used as it is.

A value that can't be read as its setting's type gives the default. The user is
told once for each such value, and it stays in the file as it was.
