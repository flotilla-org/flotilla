# Page parts

Use these parts for any page a person reads or fills in: a conversation, a
form, a start screen, a settings page. They are in
`native/src/uishell/uishell_parts.c`, and the Agent View is built from them.
`ui_button` and `ui_line_edit` stay as they are, square and dense, for
debugger-like views such as tables of values.

![The sample page in the dark theme, at a wide pane](page-parts/dark-wide.png)

![The sample page in the light theme, at a narrow pane](page-parts/light-narrow.png)

The sample page is `uishell_parts_sample` in
`native/src/uishell/uishell_parts_diagnostics.c`. To draw it again:

```bash
./build/wheelhouse --page_parts_diagnostics --page_parts_screenshots:DIR
```

## The look

`uishell_look()` gives one set of measurements and colours, taken from the
text as it is drawn: every length is a share of the text's em in pixels, so
the parts grow with the font.

| Name | What it is for |
|---|---|
| `line` | A line of text in a text box |
| `space_xs` … `space_l` | Gaps: a menu's inset, a card's padding, between parts, a page's margin |
| `icon_gap` | Between an icon and the icon or words after it |
| `paragraph_gap`, `item_gap` | After a paragraph, a code block and a list; between the items of a list written close |
| `run_gap`, `speaker_gap` | Between two neighbours in a conversation: of one speaker's run; where the speaker changes, and above the first and below the last |
| `section_pad` | What the window's shape adds round a page or a group; 0 in a flush theme. Terminals, tables and code don't use them |
| `radius_small` | A row or a quiet button |
| `radius_card` | Cards, tiles, menus and a prompt's bubble |
| `radius_panel` | A panel's corners |
| `uishell_corner_group` | A box around rows, such as a project's in the sidebar. Every corner here follows the theme's panel corner: square panels have square rows, cards and tabs |
| `uishell_control_transparency` | How far a small control steps back until its row or header is pointed at |
| `uishell_meaning_color`, `uishell_quiet_color` | Text that says good, bad or neutral; text of what is over |
| `radius_pill` | Buttons and chips: past half a box's height it draws a pill |
| `control_h`, `row_h` | A button or chip; a menu row, with what the shape adds to a row |
| `on_ground`, `ground` | Whether panels sit on a ground, and its colour: the theme's `ground background`, or one made from its `background` |
| `surface`, `surface_faint` | A card, and a fainter one (a prompt not yet sent) |
| `edge` | The one-pixel edge of a card and an unselected tile: a small step from `surface` toward the text, a little longer in a dark theme |
| `raised`, `raised_rule` | A menu and its edge, above the page and a card: on a ground in a dark theme, a step from the page toward the text; otherwise the theme's selected-tab fill, lifted past a card's in a dark theme |
| `muted` | All secondary text, one opaque grey: the least step from the page toward the text that reads at 4.5:1 on a card |
| `waiting` | A value that may be about to change, until the answer to it is here |
| `font_strong` | What a person picked, among values they did not |
| `primary`, `on_primary` | The primary button: the accent, deepened until its light label reads at 4.5:1 |
| `refusal` | Text that says why something can't be done: the theme's red, shifted until it reads at 4.5:1 on a card |
| `bad` | The theme's red as it is, for a mark, an edge or a tint; text takes `refusal` |
| `focus` | The ring of the box the keyboard has reached |
| `hover`, `selection`, `rule`, `accent` | Under the pointer; chosen; a rule; a selected tile's ring |

The theme's colours are linear. `muted` and `raised_rule` are steps as the
eye sees them, so they look the same distance apart in a light theme and a
dark one.

The window's theme has a shape too, which sets the defaults of the settings
that shape panels, tabs, rows and sections ([settings](settings.md#themes)).
`uishell_look()` reads those settings, and the panels, the tabs and the sidebar
read theirs from it or from the same settings, so there is one set of
measurements.

## The parts

| Part | Call | What it is |
|---|---|---|
| Page | `uishell_page` | A centred reading column with margin on all four sides, and an optional area docked at its foot |
| Whole page | `uishell_page_begin`, `uishell_page_end` | Fills a pane, scrolls when its parts are taller, with a scroll bar while they are, and takes the keyboard through them |
| Scrolling box | `uishell_scroll_box`, `uishell_scroll_box_end` | The part of a page that scrolls by itself, with the same bar. The bar is the one lists and tables have (`ui_scroll_region.h`), in the chosen style; it lies over the box's edge, so nothing moves when it comes, and a thin one stays up at rest |
| Card | `uishell_card` | Filled, rounded and padded, with a subtle edge; no focus ring around it |
| Text box | `uishell_text_box_keys`, `uishell_text_box_build` | Wraps and grows to a limit, then scrolls; has a placeholder; takes the keys on a single click |
| Text field | `uishell_text_field_keys`, `uishell_text_field_build` | The text box to come, over `rigging-text-field`: the same to look at, and the system's text input writes in it on macOS (input methods, dictation, held accents, the emoji panel), with undo and up to 256 KB. The picker's message uses it; the other boxes move next, and then the text box goes |
| Primary button | `uishell_button_primary` | A pill with a label, or round with an arrow |
| Plain button | `uishell_button_plain` | A pill in the pointer's wash, for what stands beside the primary one; ringed when it is chosen |
| Quiet button | `uishell_button_quiet` | Text, with a wash under the pointer |
| Icon button | `uishell_button_icon`, `uishell_button_icon_width` | An icon, or a sign the text font has, with a wash under the pointer or while it is on, a short text after it (its key), and a tooltip |
| Handle | `uishell_handle` | A grip, and the name of what it drags where it has room |
| Chip | `uishell_chip`, `uishell_chip_value` | What is chosen, with an arrow that opens its menu; a value the person picked is heavier |
| Tab | `uishell_tab` | One of a row that narrows what is under it; the one on is washed |
| Tile | `uishell_tile` | A larger button: a title and one line under it, with a subtle edge, or the accent's when selected |
| Setting | `uishell_setting`, `uishell_setting_text` | A row of a card: what a value is, what it is now and where that comes from; its choices in a menu, or typed in place. One the person picked is heavier and has an Undo. The source goes under the value on a narrow card. A row is as tall whatever it says |
| Question | `uishell_settings_row`, in `uishell_settings_page.c` | A row of a card in Settings ([settings.md](settings.md#the-pages)): a label and help at the left; at the right where the value comes from, Undo while there is something to undo, what answers it by its kind (a switch, a slider with its amount, a choice's chip, a text box, a color's swatch, a button), and ⋯. Under one another on a narrow card. It is made of the parts here |
| Menu of choices | `uishell_menu_from`, `uishell_menu_choices`, `uishell_menu_dismissed` | What a chip or a setting opens: its choices, each with a note; dimmed, one can still be chosen unless `refused`. It goes over what it is open from when there is more room there, and scrolls past that room. A choice, Escape or a press elsewhere closes it, and the keyboard goes back where it was |
| Text, link | `uishell_text`, `uishell_link` | Wrapped text, and text that acts after it |
| Notice | `uishell_notice` | Something to tell the person: its text, wrapped, then where it is from and when, and links to act on it. It is laid out at a width, or only measured |
| Count | `uishell_count`, `uishell_count_width` | A pill with a red dot: how many problems there are, in words, or the number alone. Ringed while its list is open |
| Failure | `uishell_failure` | Something wrong that lasts: a warning sign, words, what is being done about it and a link to more, on a card tinted and edged in red. On one line where it fits, the link at its end |
| Menu | `uishell_menu_rect`, `uishell_menu`, `uishell_menu_row`, `uishell_menu_rule` | Raised and edged, a small gap from the box or chip it opens from, with flat rows, a line of secondary text per row, and dimmed rows that can still be chosen |
| List row | `uishell_list_row` | One row of a list a person searches ([lists.md](lists.md)): an icon, a label with what the query found marked, a line about it where the row is tall enough, and for a setting its value, where that comes from, and what changes it: a field, a switch, a slider or a button. A selected row offers "Only on this device"; one that differs always offers "Same as everywhere". Unlike the other parts it fills the width and height set for it, as the list's row height is a setting |

A text box is placed in two steps, because its height depends on the keys
it takes this frame: `uishell_text_box_keys` takes them and says how tall it
is, the page places it (usually in a card that holds its focus, named by
`uishell_card_key`), and `uishell_text_box_build` draws it there.

On a page built between `uishell_page_begin` and `uishell_page_end`, Tab,
Shift+Tab and the arrow keys go through the boxes in the order they are
built, ring the one they reach and scroll it into sight; Enter presses it. A
text box takes the keys when reached, Tab leaves it for the next box, and Esc
leaves it ringed until Enter. Give a text box the page's `UIShell_PageFocus`
for this, and use `uishell_page_focus` to move the keys to a box.

Parts are built in the order they should draw: a menu that opens over a
card is built before the card. `uishell_menu_choices` finds the box it is open
from where the last frame had it, so it is built first of all. That box may be
in a part of the page that scrolls by itself.

## Holding still

Nothing on a page moves unless the person asked for it. A menu lies over the
page. A row keeps its height and a chip its place whatever they say: leave room
for the longest. What only the person changes needs none, as they
asked for what moves then. What a page says about a choice goes under everything else.

`uishell_page_still_diagnostics.c` has two checks any page's diagnostics can run,
at the widths, text sizes and display scales it chooses:

| Check | Counts |
|---|---|
| `uishell_diag_labels_cut` | The labels cut off while their row has room for them |
| `uishell_diag_places`, then `uishell_diag_places_moved` | The boxes that are elsewhere, or controls that are gone, after a menu opens, a value is chosen or an answer comes. What is in `asked` may move |

## A table on a page

A table View whose link has a `limit`, or `rows=cards`, is drawn as part of a
page, as tall as it is, in place of a grid that fills its pane
(`uishell_table_page.c`, `wheelhouse-tables/src/page.rs`). What a row says comes from the
roles its table gives its fields, as the list layout's does.

| In the link | What it does |
|---|---|
| `rows=list`, `limit` | The first rows, each with its buttons, the likeliest last, under its text where they don't fit beside it. One that asks for something opens under its row |
| `rows=cards` | A card for each row: its caption, parent, state, what it is sorted to the front for, and its change requests and issues. All of them unless `limit` says |
| `title` | The heading. **Show all** beside it opens the whole table |
| `empty` | The one line there is with no rows |
| `opens` | The workspace template that **Show all** and choosing a row open. Without one, **Show all** opens the table, and a row what it is about |

It is read again when the table, its verbs or what its rows are about changed: an
idle frame allocates nothing.
