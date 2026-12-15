//! binnacle-ratatui: the reference ratatui adapter for the binnacle Grid.
//!
//! Sizes are whole terminal cells. [`render`] draws a Snapshot into a ratatui
//! `Buffer` in a [`Theme`]'s palette; the host supplies the text through [`Content`], since the Grid
//! never reads cell values.

mod border;
mod chart;
mod chooser;
pub mod cli;
mod context;
mod copy;
mod corner;
mod filter;
mod find;
mod keymap;
mod layout;
mod marks;
mod menu;
mod mouse;
mod pin;
mod renderer;
mod scrollbar;
mod shimmer;
mod sizes;
mod theme;
mod value;
mod width;

pub use binnacle_memory::column_filter::{EMPTY_LABEL, NULL_LABEL, value_label};
pub use border::{BorderExtent, BorderStyle, BorderWeight};
pub use chart::{ChartTheme, Declared, render_chart};
pub use chooser::Chooser;
pub use context::{NextFrame, RenderContext};
pub use copy::{COPY_LIMIT, ContentText, Copied, CopiedRow, CopyText, copy_text, gather};
pub use corner::corner_level_at;
pub use filter::{
    ColumnFilter, Control, Controls, Preset, QuickFilter, TYPING_PAUSE, clear_filters, count,
    keep_value, remove_conditions, render_conditions, row_count,
};
pub use find::{FindBar, FindStatus};
pub use keymap::Keymap;
pub use layout::{LAYOUT_VERSION, SavedLayout, restore_layout, save_layout};
pub use marks::{MARK_DELAY, PendingMarks, column_disclosure_at, disclosure_at};
#[allow(deprecated)]
pub use menu::{
    Chosen, HeaderMenu, Hid, RowChoice, RowItem, RowTarget, cap_hint, hide_chosen, hide_focused,
    render_row_confirm, render_row_form, render_row_menu, row_menu_key, show_only_chosen,
};
pub use mouse::Mouse;
pub use pin::{freeze_focused, toggle_pin, unpin_focused};
pub use renderer::{
    Align, BAR, BarRenderer, CellCanvas, CellRenderer, CellStatus, FLASH, SPARK, SparklineRenderer,
    TextRenderer, fit_width, flashing,
};
pub use scrollbar::{BarEvent, Layout, MIN_SCROLLING, begin_frame, layout};
pub use shimmer::Shimmer;
pub use sizes::{InitialSize, InitialSizes};
pub use theme::{ColorSupport, Theme};
pub use value::{ValueRenderer, WARNING_MARK, hint_style};
use width::{fit, pad as pad_to, tail, width as text_width, write};

use binnacle_core::{
    Action, ActionMark, AggregateValue, Axis, Cursor, DropTarget, Edge, GRAND_TOTAL, Grouping,
    HeaderPlacement, HeaderSort, HeaderSpan, ItemKind, Key, Mode, MoveRefusal, OpenState, Outline,
    Snapshot, SortDirection, StripItem, VALUES_FIELD, Value,
};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::ops::Range;

/// Shown in a cell or header whose Key the Table Source has not filled yet.
const LOADING: &str = "…";

/// Cells one wheel notch scrolls.
const WHEEL_STEP: f32 = 3.0;

/// The scroll Action for a mouse wheel event, if it is one.
pub fn wheel(event: &MouseEvent) -> Option<Action> {
    let (dx, dy) = match event.kind {
        MouseEventKind::ScrollDown => (0.0, WHEEL_STEP),
        MouseEventKind::ScrollUp => (0.0, -WHEEL_STEP),
        MouseEventKind::ScrollRight => (WHEEL_STEP, 0.0),
        MouseEventKind::ScrollLeft => (-WHEEL_STEP, 0.0),
        _ => return None,
    };
    Some(Action::Scroll { dx, dy })
}

/// The host's text for the Keys the Grid places, and how each column draws.
pub trait Content {
    fn cell(&self, row: Key, col: Key) -> String;
    fn column_header(&self, col: Key) -> String;

    /// Which side column `col`'s header lines up on, over its cells:
    /// start unless overridden.
    fn column_align(&self, col: Key) -> binnacle_format::Align {
        let _ = col;
        binnacle_format::Align::Start
    }

    /// The row header label for the row with Key `row` at `position`:
    /// Position plus one unless overridden. A row whose Key the Table
    /// Source has not filled yet always shows Position plus one.
    fn row_header(&self, row: Key, position: u64) -> String {
        let _ = row;
        position.saturating_add(1).to_string()
    }

    /// The label of a Summary Item row in a grouped table, drawn in the row
    /// Header Band after its indent and disclosure mark, or of a pivot's
    /// column (its Key `row` then names the column): unless overridden,
    /// the group's value on a Group Item, the value and "total" on a
    /// Subtotal ("Bergen total"), and "Grand total". A host adds the count
    /// it gets from its Table Source (`GroupedMemory::summary`, say).
    fn group_label(&self, row: Key, outline: &Outline) -> String {
        let _ = row;
        let value = match outline.group.as_ref().map(|g| &g.value) {
            Some(value) => value_label(value).to_string(),
            None => String::new(),
        };
        match outline.kind {
            ItemKind::GrandTotal => "Grand total".into(),
            ItemKind::Subtotal => format!("{value} total"),
            _ => value,
        }
    }

    /// The label of a Summary Item of `axis`, by its Key `key`, where its
    /// header is drawn: `value` is the value it stands for, if it is a
    /// group of the values pseudo-level, a Subtotal of one value (of a
    /// group above the values pseudo-level) or a Grand Total split by
    /// value. Unless overridden, the value's [`Content::value_name`] for
    /// such a group; for such a Subtotal its group's
    /// [`Content::group_name`], if any, then the value's ("Q1 sum(weight)");
    /// a column Grand Total is "All", a row one "Grand total", each
    /// followed by its value's name if split; else [`Content::group_label`].
    fn summary_label(
        &self,
        axis: Axis,
        key: Key,
        outline: &Outline,
        value: Option<&AggregateValue>,
    ) -> String {
        let name = value.map(|v| self.value_name(v));
        let total = match axis {
            Axis::Rows => "Grand total",
            Axis::Cols => "All",
        };
        let group = || outline.parent().and_then(|g| self.group_name(axis, g));
        match (outline.kind, name) {
            (ItemKind::GrandTotal, Some(name)) => format!("{total} {name}"),
            (ItemKind::Subtotal, Some(name)) => match group() {
                Some(group) => format!("{group} {name}"),
                None => name,
            },
            (ItemKind::GrandTotal, None) if axis == Axis::Cols => total.into(),
            (_, Some(name)) => name,
            _ => self.group_label(key, outline),
        }
    }

    /// The label of a group drawn in header form as a span over its items
    /// in a level column of the row Header Band, after its disclosure
    /// mark. Its Group Item is in no Window, so the host names it by its
    /// Key (`GroupedMemory::summary` gives its path): empty unless
    /// overridden.
    fn span_label(&self, span: &HeaderSpan) -> String {
        let _ = span;
        String::new()
    }

    /// The name of the group of `axis` whose Group Item has Key `group`, for
    /// the labels of its Subtotals of one value ("Q1 sum(weight)"). Unless
    /// overridden, none: they are labelled by their value alone.
    fn group_name(&self, axis: Axis, group: Key) -> Option<String> {
        let _ = (axis, group);
        None
    }

    /// The name of a value of a grouped table, drawn as its caption in the
    /// corner where the Header Bands meet when it is the only one: unless
    /// overridden, the aggregate over the field's column header, with any
    /// parameters after it ("sum(weight)", "percentile(weight, 0.9)"), or
    /// the aggregate alone for a count of items.
    fn value_name(&self, value: &AggregateValue) -> String {
        let args: Vec<String> = (value.field.map(|f| self.column_header(f)).into_iter())
            .chain(value.params.iter().cloned())
            .collect();
        match args.is_empty() {
            true => value.aggregate.clone(),
            false => format!("{}({})", value.aggregate, args.join(", ")),
        }
    }

    /// The name of a level of `axis` in the corner where the Header Bands
    /// meet: unless overridden, its field's column header (a base field is
    /// a column on either axis), or "Σ values" for the values pseudo-level
    /// (`None`).
    fn level_name(&self, axis: Axis, field: Option<Key>) -> String {
        let _ = axis;
        match field {
            None => "Σ values".into(),
            Some(f) => self.column_header(f),
        }
    }

    /// The name of the row with Key `row` away from its header, such as on
    /// a filter chip or popup title for a condition on it: "Grand total"
    /// for a grouped axis's Grand Total (a pivot's columns filter by it),
    /// else [`Content::row_header`] as if at Position `row.0` unless
    /// overridden, which suits rows keyed by Logical Index.
    fn row_label(&self, row: Key) -> String {
        match row == GRAND_TOTAL {
            true => "Grand total".into(),
            false => self.row_header(row, row.0),
        }
    }

    /// Whether the cell matches the Find Query in force, as the host's Table
    /// Source says for the cells shown: no cell unless overridden.
    fn marked(&self, row: Key, col: Key) -> bool {
        let _ = (row, col);
        false
    }

    /// Whether the item with `key` on `axis` is unmatched: kept in view by
    /// the host's Table Source after the user's edit though the filter drops
    /// it (`MemorySource::unmatched` says, for the items shown). Its cells
    /// are drawn in the Theme's `unmatched` style. No item unless overridden.
    fn unmatched(&self, axis: Axis, key: Key) -> bool {
        let _ = (axis, key);
        false
    }

    /// The Cell Renderer for the cell at `row`, `col`:
    /// [`Content::column_renderer`] unless overridden. A column-major table
    /// overrides this to choose by row. Return a renderer borrowed from
    /// `self` where you can, since it is asked once per cell drawn.
    fn renderer(&self, row: Key, col: Key) -> Box<dyn CellRenderer + '_> {
        let _ = row;
        self.column_renderer(col)
    }

    /// Column `col`'s Cell Renderer, for a table that chooses by column:
    /// left-aligned [`Content::cell`] text unless overridden.
    fn column_renderer(&self, col: Key) -> Box<dyn CellRenderer + '_> {
        let _ = col;
        Box::new(TextRenderer::new(move |row, col| self.cell(row, col)))
    }
}

/// Whether anything [`render_with`] draws from `snapshot` moves with time:
/// the Shimmer on a visible header whose requested sort is not applied yet
/// or whose move is unanswered, or on the visible focused cell while its
/// Locate is pending, and a toggled group's disclosure mark until its
/// answer (see [`PendingMarks`]). A host redraws on a timer only while
/// this is true, its own data ticks or a cell asked for a later frame (see
/// [`NextFrame`]).
pub fn animating(snapshot: &Snapshot) -> bool {
    let sorting = Axis::ALL.into_iter().any(|axis| {
        snapshot
            .headers(axis)
            .any(|h| h.sort.pending || h.move_pending)
    });
    let toggling = (snapshot.drawn(Axis::Rows)).any(|r| {
        r.key
            .is_some_and(|k| snapshot.toggle_pending(Axis::Rows, k))
    }) || Axis::ALL
        .into_iter()
        .any(|axis| (snapshot.spans(axis).iter()).any(|s| snapshot.toggle_pending(axis, s.key)));
    sorting || toggling || locating(snapshot) && snapshot.focus_rect().is_some()
}

/// Whether the focused cell is waiting for a Locate on either axis.
fn locating(snapshot: &Snapshot) -> bool {
    Axis::ALL.into_iter().any(|a| snapshot.locating(a))
}

/// Draws `snapshot` into `area` of `buf` in the `classic` Theme with
/// header-only lines: [`render_with`] for a host that picks neither.
pub fn render(snapshot: &Snapshot, content: &impl Content, area: Rect, buf: &mut Buffer) {
    let theme = Theme::classic();
    render_with(snapshot, content, &RenderContext::new(&theme), area, buf);
}

/// Draws `snapshot` into `area` of `buf` as `ctx` says: column headers along
/// the top band, row header labels ([`Content::row_header`]) down the left
/// band, then
/// each cell. Text is clipped to its item, to `area`, and for cells to the
/// body past both header bands, so a part-scrolled item shows only its
/// visible part. Gaps are drawn as `ctx.border` says (by default the header
/// band's Gaps only, the handles a resize drag grabs); a resize in progress
/// draws its guide line across the area, a header move its drop indicator,
/// both over the borders. Unless `ctx` turns them off, scrollbars take the
/// area's right column and, when the columns overflow, its bottom line (see
/// [`layout`]; [`begin_frame`] gives the Grid the Viewport left over). A sorted column's header ends in its
/// direction (and place, in a multi-column sort), and `~` marks a sort
/// change still pending; so does a row header the columns sort by. Every style comes from the Theme. A Shimmer at
/// `ctx.now` sweeps across the headers of a pending sort and across the
/// focused cell while its Locate is pending (see [`animating`]).
pub fn render_with(
    snapshot: &Snapshot,
    content: &impl Content,
    ctx: &RenderContext,
    area: Rect,
    buf: &mut Buffer,
) {
    let theme = &ctx.theme.for_colors(ctx.colors);
    let area = area.intersection(buf.area);
    // The sweep keeps its pace across the whole area, scrollbars or not.
    let sweep = Shimmer::new(ctx, area.width);
    let bars = layout(snapshot, ctx, area);
    scrollbar::draw(snapshot, &bars, theme, buf);
    let area = bars.grid;
    let (top, left) = (snapshot.header(Axis::Rows), snapshot.header(Axis::Cols));
    // Pads `text` so a style fills its item; `put` clips it.
    let pad = |text: String| pad_to(&text, usize::from(area.width));
    let band = |style: Style, h: &HeaderPlacement| {
        let mut style = if theme.invert_headers {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        };
        if h.selected {
            style = style.patch(theme.header_selected);
        }
        if h.hovered {
            style = style.patch(theme.header_hovered);
        }
        style
    };
    let multi = snapshot.applied_view().rows.sort.columns().len() > 1;
    let area_end = i64::from(area.width);
    for (i, h) in snapshot.headers(Axis::Cols).enumerate() {
        let span = spans(snapshot, Axis::Cols)(i);
        // A pivot's columns are Summary Items, labelled as rows' are.
        let outline = snapshot.outline(Axis::Cols, h.position);
        let label = match (h.key, outline) {
            (None, _) => LOADING.to_string(),
            (Some(k), Some(o)) if o.kind.is_summary() => {
                let grouping = snapshot.applied_view().grouping.as_ref();
                content.summary_label(Axis::Cols, k, o, value_of(grouping, o))
            }
            (Some(k), _) => content.column_header(k),
        };
        let requested = snapshot.requested_view().map(|v| &v.rows.filter.conditions);
        let filtered = match (h.filter.pending, h.key, requested) {
            (true, Some(key), Some(conditions)) => conditions.on(key).next().is_some(),
            _ => h.filter.filtered,
        };
        let mut marker = header_marker(h.sort, filtered, h.filter.pending, multi);
        if h.filter.not_applied {
            marker.push('!');
        }
        // The marker keeps the header's last cells; the label gets the rest.
        let (start, end) = (h.rect.x, h.rect.x + h.rect.width);
        let width = usize::try_from(cell(end).saturating_sub(cell(start))).unwrap_or(0);
        let room = width.saturating_sub(text_width(&marker) as usize);
        let style = band(theme.header, &h);
        let clip = (span.start, end.min(span.end), 0.0, f32::INFINITY);
        let label = fit(&label, u32::try_from(room).unwrap_or(u32::MAX));
        let label = match h.key.map(|k| content.column_align(k)) {
            Some(binnacle_format::Align::End) => {
                let blank = room.saturating_sub(text_width(&label) as usize);
                format!("{}{label}", " ".repeat(blank)).into()
            }
            _ => label,
        };
        // In header form a header starts past the tiers its spans take,
        // and fills the lines down to its own row.
        let y = h.rect.y;
        let tiered = !snapshot.tiers(Axis::Cols).is_empty();
        for line in (cell(y) + 1..cell(y + h.rect.height)).filter(|_| tiered) {
            put(
                buf,
                area,
                (start, line as f32),
                clip,
                &pad(String::new()),
                style,
            );
        }
        if marker.is_empty() {
            put(buf, area, (start, y), clip, &pad(label.into_owned()), style);
        } else {
            let label = pad_to(&label, room);
            put(buf, area, (start, y), clip, &label, style);
            let at = start + room as f32;
            let style = style.patch(if h.filter.not_applied {
                theme.error
            } else {
                theme.sort_marker
            });
            put(buf, area, (at, y), clip, &marker, style);
        }
        if h.key.is_none() {
            let style = style.patch(theme.loading);
            put(buf, area, (start, y), clip, LOADING, style);
        }
        if h.sort.pending || h.move_pending {
            let (x0, x1) = (
                cell(start.max(span.start)),
                cell(end.min(span.end)).min(area_end),
            );
            shimmer(buf, area, (x0..x1, cell(y)), &sweep, 0);
        }
    }
    let grouping = snapshot.applied_view().grouping.as_ref();
    let grouped = grouping.filter(|g| !g.levels(Axis::Rows).is_empty());
    corner::render(snapshot, content, theme, area, buf);
    let locating = locating(snapshot);
    let picked = Axis::ALL.map(|a| snapshot.picked(a));
    let hovered_col = match snapshot.hovered_header() {
        Some((Axis::Cols, c)) => Some(c.position),
        _ => None,
    };
    let multi_rows = snapshot.applied_view().cols.sort.columns().len() > 1;
    let col_span = spans(snapshot, Axis::Cols);
    let cols: Vec<(&StripItem, Range<f32>)> = (snapshot.drawn(Axis::Cols).enumerate())
        .map(|(j, c)| (c, col_span(j)))
        .collect();
    let row_span = spans(snapshot, Axis::Rows);
    // Header form: the band's level columns, which spans fill.
    let tiers = snapshot.tiers(Axis::Rows);
    let rows = snapshot.drawn(Axis::Rows).enumerate();
    for ((i, r), h) in rows.zip(snapshot.headers(Axis::Rows)) {
        let span_y = row_span(i);
        // The lines of the row it may draw on.
        let ys = cell(r.offset.max(span_y.start))..cell(r.end().min(span_y.end));
        let outline = snapshot.outline(Axis::Rows, r.position);
        // An item a grouped axis's source has not answered yet draws
        // pending, as its cells do, rather than a row number.
        let unanswered = r.key.is_none() && grouped.is_some();
        // In header form a closed group's Subtotal sits under its span,
        // which names it, so it names only its value, if one.
        let under_span = |o: &Outline| {
            let tier = (o.depth as usize).checked_sub(1).and_then(|t| tiers.get(t));
            o.kind == ItemKind::Subtotal && tier.is_some_and(|t| h.rect.x > t.start)
        };
        let number = r.key.map_or_else(
            || match unanswered {
                true => LOADING.to_string(),
                false => r.position.saturating_add(1).to_string(),
            },
            |k| match outline {
                Some(o) if !tiers.is_empty() && under_span(o) => {
                    value_of(grouping, o).map_or_else(String::new, |v| content.value_name(v))
                }
                Some(o) if o.kind.is_summary() => {
                    content.summary_label(Axis::Rows, k, o, value_of(grouping, o))
                }
                _ => content.row_header(k, r.position),
            },
        );
        // Outline form: an indent per level, then the disclosure mark (`⋯`
        // once a toggle has waited a while for its answer), or its room on
        // a Leaf, a Subtotal or a group that can't open; the Grand Total
        // sits flush.
        let pending = (r.key.zip(ctx.marks)).is_some_and(|(k, m)| m.pending(k, ctx.now));
        let (indent, mark) = match outline {
            _ if !tiers.is_empty() => (String::new(), ""),
            Some(o) => (
                "  ".repeat(o.depth as usize),
                match (o.kind, o.open) {
                    (ItemKind::Group, OpenState::Open | OpenState::Closed) if pending => "⋯ ",
                    (ItemKind::Group, OpenState::Open) => "▾ ",
                    (ItemKind::Group, OpenState::Closed) => "▸ ",
                    (ItemKind::GrandTotal, _) => "",
                    _ => "  ",
                },
            ),
            None => (String::new(), ""),
        };
        // In the outline column focus is on the focused row's band cell.
        let band_focused = snapshot.outline_focused()
            && tiers.is_empty()
            && snapshot
                .focus(Axis::Rows)
                .is_some_and(|f| f.position == r.position);
        // An open Group Item whose Subtotal carries its figures draws blank
        // apart from its label.
        let figureless = outline.is_some_and(|o| grouped.is_some_and(|g| g.blank(Axis::Rows, o)));
        let role = outline.and_then(|o| match o.kind {
            ItemKind::Leaf => None,
            ItemKind::Group => Some(theme.group_item),
            ItemKind::Subtotal => Some(theme.subtotal),
            ItemKind::GrandTotal => Some(theme.grand_total),
        });
        // As on column headers, the marker keeps the header's last cells; a
        // row the columns are filtered by marks it too.
        let requested = snapshot.requested_view().map(|v| &v.cols.filter.conditions);
        let filtered = match (h.filter.pending, h.key, requested) {
            (true, Some(key), Some(conditions)) => conditions.on(key).next().is_some(),
            _ => h.filter.filtered,
        };
        let mut marker = header_marker(h.sort, filtered, h.filter.pending, multi_rows);
        if h.filter.not_applied {
            marker.push('!');
        }
        // A row's Action Mark leads its marker: `!` while Failed, `⋯` once
        // Pending a while.
        let acting = match r.key.and_then(|k| Some((k, snapshot.action_mark(k)?))) {
            Some((_, ActionMark::Failed { .. })) => Some(("!", theme.error)),
            Some((k, ActionMark::Pending { .. }))
                if ctx.marks.is_some_and(|m| m.action_pending(k, ctx.now)) =>
            {
                Some(("⋯", theme.loading))
            }
            _ => None,
        };
        let acting_width = acting.map_or(0, |(m, _)| text_width(m) as usize);
        // In header form the row's own header starts past its spans.
        let x0 = match tiers.is_empty() {
            true => 0.0,
            false => h.rect.x.min(left),
        };
        let width = usize::try_from(cell(left) - cell(x0)).unwrap_or(0);
        // The band keeps its last cell blank, so a label never runs into the
        // body, unless it has only the one cell.
        let room = width
            .saturating_sub(usize::from(width > 1))
            .saturating_sub(text_width(&marker) as usize + acting_width);
        let lead = (text_width(&indent) + text_width(mark)) as usize;
        let label_room = room.saturating_sub(lead);
        let number = fit(&number, u32::try_from(label_room).unwrap_or(u32::MAX));
        let mut style = band(theme.row_number, &h);
        if let Some(role) = role {
            style = style.patch(role);
        }
        if unanswered {
            style = style.patch(theme.loading);
        }
        // A Group Item's label that is the current match, as a cell would
        // be.
        let found = snapshot.find_match().is_some_and(|m| {
            Some(m.row) == r.key
                && outline
                    .and_then(|o| o.group.as_ref())
                    .is_some_and(|g| g.field == m.col)
        });
        if found {
            style = style.patch(theme.find_current);
        }
        if band_focused {
            style = style.patch(theme.focus);
        }
        let clip = (0.0, left, span_y.start, span_y.end);
        if x0 > 0.0 {
            put(
                buf,
                area,
                (0.0, r.offset),
                clip,
                &pad(String::new()),
                band(theme.row_number, &h),
            );
        }
        put(
            buf,
            area,
            (x0, r.offset),
            clip,
            &pad(format!("{indent}{mark}{}", pad_to(&number, label_room))),
            style,
        );
        // A null group's label reads dim, as a null cell does.
        let null = outline
            .and_then(|o| o.group.as_ref())
            .is_some_and(|g| g.value == Value::Blank);
        if null {
            let at = x0 + lead as f32;
            dim_null(
                buf,
                area,
                (at, r.offset),
                clip,
                &number,
                style.patch(theme.dim),
            );
        }
        if !mark.trim().is_empty() {
            let at = text_width(&indent) as f32;
            let style = style.patch(theme.disclosure);
            put(buf, area, (at, r.offset), clip, mark.trim_end(), style);
        }
        if let Some((mark, over)) = acting {
            let at = x0 + room as f32;
            put(buf, area, (at, r.offset), clip, mark, style.patch(over));
        }
        if !marker.is_empty() {
            let at = x0 + (room + acting_width) as f32;
            let style = style.patch(if h.filter.not_applied {
                theme.error
            } else {
                theme.sort_marker
            });
            put(buf, area, (at, r.offset), clip, &marker, style);
        }
        if h.sort.pending || h.move_pending {
            let x1 = cell(left).min(area_end);
            for y in ys.clone() {
                shimmer(buf, area, (0..x1, y), &sweep, 0);
            }
        }
        let mut row_style = theme.body;
        let zebra = theme.zebra.filter(|_| r.position % 2 == 1);
        if let Some(over) = zebra.into_iter().chain(role).reduce(|a, b| a.patch(b)) {
            row_style = row_style.patch(over);
            let blank = " ".repeat(usize::from(area.width));
            for y in ys.clone() {
                let clip = (left, f32::INFINITY, span_y.start, span_y.end);
                put(buf, area, (0.0, y as f32), clip, &blank, row_style);
            }
        }
        let row_picked = r.key.is_some_and(|k| picked[0].contains(&k));
        let row_hovered = h.hovered;
        for (c, span_x) in &cols {
            let state = snapshot.cell_state(r, c);
            let in_picked = row_picked || c.key.is_some_and(|k| picked[1].contains(&k));
            let status = CellStatus {
                focused: state.focused,
                selected: state.selected && !in_picked,
                picked: in_picked,
                hovered: row_hovered || hovered_col == Some(c.position),
            };
            let over = if status.focused {
                theme.focus
            } else if status.picked {
                theme.picks
            } else if status.selected {
                theme.selection
            } else {
                Style::default()
            };
            let (x0, y0) = (cell(c.offset), cell(r.offset));
            let (x1, y1) = (cell(c.end()), cell(r.end()));
            let clip = |lo: i64, hi: i64, span: &Range<f32>, max: u16| {
                let max = cell(span.end).min(i64::from(max));
                let lo = lo.max(cell(span.start)).max(0).min(max);
                (lo, hi.min(max).max(lo))
            };
            let (vx0, vx1) = clip(x0, x1, span_x, area.width);
            let (vy0, vy1) = clip(y0, y1, &span_y, area.height);
            let visible = Rect::new(
                area.x + vx0 as u16,
                area.y + vy0 as u16,
                (vx1 - vx0) as u16,
                (vy1 - vy0) as u16,
            );
            let size = |lo: i64, hi: i64| u32::try_from(hi - lo).unwrap_or(0);
            let mut canvas = CellCanvas {
                buf,
                origin: (i64::from(area.x) + x0, i64::from(area.y) + y0),
                size: (size(x0, x1), size(y0, y1)),
                visible,
                status,
                theme,
                now: ctx.now,
                colors: ctx.colors,
                next_frame: ctx.next_frame,
            };
            let blank = " ".repeat(visible.width.into());
            for y in canvas.visible_y() {
                let x = canvas.visible_x().start;
                canvas.print(x, y, &blank, row_style);
            }
            match (r.key, c.key) {
                (Some(row), Some(col)) => {
                    if !figureless {
                        content.renderer(row, col).draw(row, col, &mut canvas);
                    }
                    if let Some(role) = role {
                        canvas.patch(role);
                    }
                    if state.current_match {
                        canvas.patch(theme.find_current);
                    } else if content.marked(row, col) {
                        canvas.patch(theme.find_match);
                    }
                    if content.unmatched(Axis::Rows, row) || content.unmatched(Axis::Cols, col) {
                        canvas.patch(theme.unmatched);
                    }
                    canvas.patch(over);
                    if state.current_match {
                        let (x, y) = (canvas.visible_x(), canvas.visible_y());
                        let style = theme.body.patch(theme.find_current).patch(over);
                        if x.end > x.start && y.end > y.start {
                            canvas.print(x.end - 1, y.start, "◂", style);
                        }
                    }
                }
                _ => {
                    let y = canvas.visible_y().start;
                    canvas.patch(over);
                    canvas.print(0, y, LOADING, row_style.patch(over).patch(theme.loading));
                }
            }
            if state.focused && locating {
                let (x0, x1) = (
                    cell(c.offset.max(span_x.start)),
                    cell(c.end().min(span_x.end)).min(area_end),
                );
                let pulse = Shimmer::new(ctx, c.size.ceil().clamp(0.0, 65535.0) as u16);
                let y = ys.start;
                shimmer(buf, area, (x0..x1, y), &pulse, cell(c.offset));
            }
        }
    }
    draw_spans(snapshot, content, ctx, theme, area, buf);
    if Axis::ALL.into_iter().any(|a| snapshot.count(a) == 0) {
        empty(ctx.empty, theme, (left, top), area, buf);
    }
    border::draw(snapshot, ctx.border, theme, area, buf);
    // Restyles a cell, and writes `ch` into it if given.
    let mut mark = |x: i64, y: i64, ch: Option<char>, style: Style| {
        if (0..i64::from(area.width)).contains(&x) && (0..i64::from(area.height)).contains(&y) {
            let (x, y) = (area.x + x as u16, area.y + y as u16);
            if let Some(c) = buf.cell_mut((x, y)) {
                if let Some(ch) = ch {
                    c.set_char(ch);
                }
                c.set_style(style);
            }
        }
    };
    for zone in snapshot.pin_zones() {
        let style = if zone.hot {
            theme.pin_zone_hot
        } else {
            theme.pin_zone
        };
        let cells = cell(zone.offset)..cell(zone.offset + zone.size);
        let (w, h) = (i64::from(area.width), i64::from(area.height));
        for a in cells {
            match zone.axis {
                Axis::Cols => (0..h).for_each(|y| mark(a, y, None, style)),
                Axis::Rows => (0..w).for_each(|x| mark(x, a, None, style)),
            }
        }
    }
    if let Some(drop) = snapshot.drop_indicator() {
        // A refused drop draws its line as an error.
        let style = match drop.target {
            DropTarget::Refused { .. } => theme.drop_indicator.patch(theme.error),
            _ => theme.drop_indicator,
        };
        // The middle of a Gap rounds down onto the Gap's cell.
        let at = drop.offset.floor() as i64;
        // Dashed where an unpinned item returns to its own place.
        let returns = matches!(drop.target, DropTarget::Unpin { .. });
        match drop.axis {
            Axis::Cols => {
                let ch = if returns { '┇' } else { '┃' };
                for y in 0..i64::from(area.height) {
                    mark(at, y, Some(ch), style);
                }
            }
            // Rows without a Gap leave no cell between them, so the line
            // underlines the row above rather than hiding the row below.
            Axis::Rows if snapshot.rows().iter().any(|r| cell(r.offset) == at) => {
                let under = Style::new()
                    .add_modifier(Modifier::UNDERLINED)
                    .underline_color(style.fg.unwrap_or(Color::Reset));
                for x in 0..i64::from(area.width) {
                    mark(x, at - 1, None, under);
                }
            }
            Axis::Rows => {
                let ch = if returns { '╍' } else { '━' };
                for x in 0..i64::from(area.width) {
                    mark(x, at, Some(ch), style);
                }
            }
        }
    }
    if let Some(guide) = snapshot.resize_guide() {
        let style = theme.guide;
        let at = cell(guide.offset);
        match guide.axis {
            Axis::Cols if at >= cell(left) => {
                for y in 0..i64::from(area.height) {
                    mark(at, y, Some('│'), style);
                }
            }
            Axis::Rows if at >= cell(top) => {
                for x in 0..i64::from(area.width) {
                    mark(x, at, Some('─'), style);
                }
            }
            _ => {}
        }
    }
}

/// Draws the spans of rows in header form, each in its level column: on
/// the first line it shows, its disclosure mark (`⋯` once a toggle has
/// waited a while for its answer) and label, kept in view while it
/// scrolls; a thin rule on the lines below; and `›` on a side that goes on
/// past the view or a pinned edge. A group's label that is the current
/// match is styled as a cell would be. Then focus in the band, on a whole
/// span or a row's own header.
fn draw_spans(
    snapshot: &Snapshot,
    content: &impl Content,
    ctx: &RenderContext,
    theme: &Theme,
    area: Rect,
    buf: &mut Buffer,
) {
    let mut base = theme.header.patch(theme.row_number);
    if theme.invert_headers {
        base = base.add_modifier(Modifier::REVERSED);
    }
    let group_style = base.patch(theme.group_item);
    let spans = snapshot.spans(Axis::Rows);
    let found = snapshot.find_match().and_then(|m| {
        let row = snapshot.drawn(Axis::Rows).find(|r| r.key == Some(m.row))?;
        Some((m.col, row.position))
    });
    for span in spans {
        let found = found.is_some_and(|(col, p)| {
            span.field == Some(col) && (span.first..=span.last).contains(&p)
        });
        let style = match found {
            true => group_style.patch(theme.find_current),
            false => group_style,
        };
        let (x, w) = (span.rect.x, span.rect.width);
        let clip = (
            x,
            x + w,
            span.visible.y,
            span.visible.y + span.visible.height,
        );
        let lines = cell(span.visible.y)..cell(span.visible.y + span.visible.height);
        let pending = ctx.marks.is_some_and(|m| m.pending(span.key, ctx.now));
        let mark = match span.open {
            _ if pending => "⋯",
            OpenState::Open => "▾",
            _ => "▸",
        };
        let width = usize::try_from(cell(x + w) - cell(x)).unwrap_or(0);
        for y in lines.clone() {
            let y = y as f32;
            put(buf, area, (x, y), clip, &" ".repeat(width), style);
            if y == lines.start as f32 {
                let label = content.span_label(span);
                let room = width.saturating_sub(3 + usize::from(span.cut_before));
                let label = fit(&label, u32::try_from(room).unwrap_or(0));
                put(buf, area, (x + 3.0, y), clip, &label, style);
                dim_null(
                    buf,
                    area,
                    (x + 3.0, y),
                    clip,
                    &label,
                    style.patch(theme.dim),
                );
                put(
                    buf,
                    area,
                    (x + 1.0, y),
                    clip,
                    mark,
                    style.patch(theme.disclosure),
                );
            } else {
                put(
                    buf,
                    area,
                    (x + 1.0, y),
                    clip,
                    "│",
                    style.patch(theme.border),
                );
            }
        }
        let end = x + w - 1.0;
        if span.cut_before {
            put(
                buf,
                area,
                (end, lines.start as f32),
                clip,
                "›",
                style.patch(theme.loading),
            );
        }
        if span.cut_after {
            let y = (lines.end - 1) as f32;
            put(buf, area, (end, y), clip, "›", style.patch(theme.loading));
        }
    }
    draw_column_spans(snapshot, content, ctx, theme, area, buf);
    let Some((rect, along)) = tiers_focus(snapshot) else {
        return;
    };
    let (xs, ys) = match snapshot.band_focused(Axis::Cols) {
        false => (rect.x..rect.x + rect.width, along),
        true => (along, rect.y..rect.y + rect.height),
    };
    let lines = cell(rect.y.max(ys.start))..cell((rect.y + rect.height).min(ys.end));
    for y in lines {
        for x in cell(rect.x.max(xs.start))..cell((rect.x + rect.width).min(xs.end)) {
            let inside =
                (0..i64::from(area.width)).contains(&x) && (0..i64::from(area.height)).contains(&y);
            if inside && let Some(c) = buf.cell_mut((area.x + x as u16, area.y + y as u16)) {
                c.set_style(c.style().patch(theme.focus));
            }
        }
    }
}

/// The value a group of the values pseudo-level, or a Grand Total split by
/// value, stands for under `grouping`.
fn value_of<'a>(grouping: Option<&'a Grouping>, outline: &Outline) -> Option<&'a AggregateValue> {
    let group = outline.group.as_ref().filter(|g| g.field == VALUES_FIELD)?;
    let Value::Text(identity) = &group.value else {
        return None;
    };
    grouping?.value_of(identity).map(|(_, v)| v)
}

/// The width the row Header Band needs for the rows `snapshot` draws: the
/// widest label with its indent and disclosure mark, and a blank cell after
/// it so the label never runs into the body. `None` with no rows, or in
/// header form, where the spans' tiers lead the band.
pub fn row_band_fit(snapshot: &Snapshot, content: &impl Content) -> Option<f32> {
    if !snapshot.tiers(Axis::Rows).is_empty() {
        return None;
    }
    let grouping = snapshot.applied_view().grouping.as_ref();
    let widest = snapshot
        .drawn(Axis::Rows)
        .map(|r| {
            let outline = snapshot.outline(Axis::Rows, r.position);
            let label = r.key.map_or_else(
                || r.position.saturating_add(1).to_string(),
                |k| match outline {
                    Some(o) if o.kind.is_summary() => {
                        content.summary_label(Axis::Rows, k, o, value_of(grouping, o))
                    }
                    _ => content.row_header(k, r.position),
                },
            );
            let lead = match outline {
                Some(o) if o.kind == ItemKind::GrandTotal => 0,
                Some(o) => 2 * o.depth as usize + 2,
                None => 0,
            };
            lead + text_width(&label) as usize
        })
        .max()?;
    Some(widest as f32 + 1.0)
}

/// Draws the columns' spans in header form, a pivot's: each group one cell
/// over its columns in its tier of the column Header Band, its disclosure
/// mark (`⋯` once a toggle has waited a while for its answer) and label
/// kept in view as it scrolls, `‹` or `›` where it goes on past the view or
/// a pinned edge.
fn draw_column_spans(
    snapshot: &Snapshot,
    content: &impl Content,
    ctx: &RenderContext,
    theme: &Theme,
    area: Rect,
    buf: &mut Buffer,
) {
    let mut style = theme.header.patch(theme.group_item);
    if theme.invert_headers {
        style = style.add_modifier(Modifier::REVERSED);
    }
    for span in snapshot.spans(Axis::Cols) {
        let v = span.visible;
        let clip = (
            v.x,
            v.x + v.width,
            span.rect.y,
            span.rect.y + span.rect.height,
        );
        let width = usize::try_from(cell(v.x + v.width) - cell(v.x)).unwrap_or(0);
        for y in cell(v.y)..cell(v.y + v.height) {
            put(buf, area, (v.x, y as f32), clip, &" ".repeat(width), style);
        }
        let y = v.y;
        let cut = usize::from(span.cut_before) + usize::from(span.cut_after);
        let label = content.span_label(span);
        let label = fit(
            &label,
            u32::try_from(width.saturating_sub(cut + 2)).unwrap_or(0),
        );
        let at = v.x + f32::from(u8::from(span.cut_before));
        let pending = ctx.marks.is_some_and(|m| m.pending(span.key, ctx.now));
        let mark = match span.open {
            _ if pending => "⋯",
            OpenState::Open => "▾",
            _ => "▸",
        };
        put(
            buf,
            area,
            (at, y),
            clip,
            mark,
            style.patch(theme.disclosure),
        );
        put(buf, area, (at + 2.0, y), clip, &label, style);
        dim_null(
            buf,
            area,
            (at + 2.0, y),
            clip,
            &label,
            style.patch(theme.dim),
        );
        let loading = style.patch(theme.loading);
        if span.cut_before {
            put(buf, area, (v.x, y), clip, "‹", loading);
        }
        if span.cut_after {
            put(buf, area, (v.x + v.width - 1.0, y), clip, "›", loading);
        }
    }
}

/// Draws over the start of a group's label `dim`ly if it reads [`NULL_LABEL`]:
/// a null group, which a host's label may follow with more (a count). A span
/// label is only text, so one for a value spelled `(null)` draws dim too.
fn dim_null(
    buf: &mut Buffer,
    area: Rect,
    at: (f32, f32),
    clip: (f32, f32, f32, f32),
    label: &str,
    dim: Style,
) {
    if label.starts_with(NULL_LABEL) {
        put(buf, area, at, clip, NULL_LABEL, dim);
    }
}

/// The focused band cell in header form, if drawn: its rectangle and
/// where along its axis it may draw (a span's visible part, or the
/// focused item's Strip), for the rows' level columns or the columns'
/// tiers.
fn tiers_focus(snapshot: &Snapshot) -> Option<(binnacle_core::Rect, Range<f32>)> {
    let axis = Axis::ALL
        .into_iter()
        .find(|&a| snapshot.band_focused(a) && !snapshot.tiers(a).is_empty())?;
    let rect = snapshot.focus_rect()?;
    let span =
        (snapshot.spans(axis).iter()).find(|s| s.rect == rect && s.tier == snapshot.focused_tier());
    let along = match (span, axis) {
        (Some(s), Axis::Rows) => s.visible.y..s.visible.y + s.visible.height,
        (Some(s), Axis::Cols) => s.visible.x..s.visible.x + s.visible.width,
        (None, _) => {
            let key = snapshot.focus(axis)?.key?;
            span_of(snapshot, axis, key)
        }
    };
    Some((rect, along))
}

/// Draws a minimal inline editor over the edited cell, if it is visible:
/// `text` in black on yellow across the cell, ending in a `▏` caret, showing
/// its end when it is too long. Clipped like [`render`]'s cells. Call it
/// after [`render`]; the host keeps the text and its own key handling.
pub fn render_editor(snapshot: &Snapshot, text: &str, area: Rect, buf: &mut Buffer) {
    let Some(rect) = snapshot.editor_rect() else {
        return;
    };
    let area = area.intersection(buf.area);
    let Mode::Editing { row, col } = snapshot.mode() else {
        return;
    };
    let (rows, cols) = (
        span_of(snapshot, Axis::Rows, row),
        span_of(snapshot, Axis::Cols, col),
    );
    let (x0, x1) = (cell(rect.x), cell(rect.x + rect.width));
    let y = cell(rect.y);
    let width = usize::try_from(x1 - x0).unwrap_or(0);
    if width == 0 || y < cell(rows.start) || y >= cell(rows.end).min(i64::from(area.height)) {
        return;
    }
    let shown = tail(text, u32::try_from(width - 1).unwrap_or(0));
    let line = format!("{shown}▏");
    let style = Style::default().fg(Color::Black).bg(Color::Yellow);
    let line = pad_to(&line, width);
    let clip = (cols.start, cols.end, rows.start, rows.end);
    put(buf, area, (rect.x, rect.y), clip, &line, style);
}

/// Where each drawn item of `axis`, by its index in drawn order, may draw
/// along it: a pinned item in its pinned Strip's region, a scrolling item
/// within the scrolling Strip, so it slides under the pinned Strips.
fn spans<'a>(snapshot: &Snapshot<'a>, axis: Axis) -> impl Fn(usize) -> Range<f32> + 'a {
    let leading = snapshot.pinned(axis, Edge::Leading).len();
    let scrolling = snapshot.scrolling(axis);
    let end = leading + snapshot.strip(axis).len();
    let [lead, trail] = Edge::ALL.map(|edge| snapshot.pinned_region(axis, edge));
    move |i| {
        if i < leading {
            lead.clone()
        } else if i < end {
            scrolling.clone()
        } else {
            trail.clone()
        }
    }
}

/// Where the item with `key` on `axis` may draw: in its pinned Strip's
/// region if it is pinned, else within the scrolling Strip.
fn span_of(snapshot: &Snapshot, axis: Axis, key: Key) -> Range<f32> {
    let pinned = |&edge: &Edge| {
        snapshot
            .pinned(axis, edge)
            .iter()
            .any(|i| i.key == Some(key))
    };
    match Edge::ALL.into_iter().find(pinned) {
        Some(edge) => snapshot.pinned_region(axis, edge),
        None => snapshot.scrolling(axis),
    }
}

/// Writes `message` centred in the body, the part of `area` past the header
/// bands that end at `(left, top)`, on its middle line.
fn empty(message: &str, theme: &Theme, (left, top): (f32, f32), area: Rect, buf: &mut Buffer) {
    let (x0, y0) = (cell(left).max(0), cell(top).max(0));
    let (width, height) = (i64::from(area.width) - x0, i64::from(area.height) - y0);
    if width <= 0 || height <= 0 {
        return;
    }
    let message = fit(message, u32::try_from(width).unwrap_or(u32::MAX));
    let room = width - i64::from(text_width(&message));
    let at = ((x0 + room / 2) as f32, (y0 + (height - 1) / 2) as f32);
    let style = theme.body.patch(theme.loading);
    put(
        buf,
        area,
        at,
        (left, f32::INFINITY, top, f32::INFINITY),
        &message,
        style,
    );
}

/// Patches `sweep` over the cells `xs` of line `y` in `area` (relative to
/// it), each by its place from `origin`.
fn shimmer(
    buf: &mut Buffer,
    area: Rect,
    (xs, y): (std::ops::Range<i64>, i64),
    sweep: &Shimmer,
    origin: i64,
) {
    if !(0..i64::from(area.height)).contains(&y) {
        return;
    }
    for x in xs.start.max(0)..xs.end.min(i64::from(area.width)) {
        let at = u16::try_from(x - origin).unwrap_or(u16::MAX);
        if let Some(c) = buf.cell_mut((area.x + x as u16, area.y + y as u16)) {
            c.set_style(sweep.style(at));
        }
    }
}

/// Writes `text` from `(x, y)` into `area` of `buf`, keeping the characters
/// in `[x_min, x_end)` on a line in `[y_min, y_end)` (moving `y` down to
/// `y_min`), all in cells relative to `area`.
pub(crate) fn put(
    buf: &mut Buffer,
    area: Rect,
    (x, y): (f32, f32),
    (x_min, x_end, y_min, y_end): (f32, f32, f32, f32),
    text: &str,
    style: Style,
) {
    let y = cell(y.max(y_min));
    let (x, x_min, x_end) = (cell(x), cell(x_min), cell(x_end).min(i64::from(area.width)));
    if y >= cell(y_end).min(i64::from(area.height)) {
        return;
    }
    let Ok(row) = u16::try_from(area.y as i64 + y) else {
        return;
    };
    let origin = i64::from(area.x);
    let (min, max) = (x_min.max(0) + origin, x_end + origin);
    write(buf, (x + origin, row), (min, max), text, style);
}

/// A status line for `snapshot`: the gesture in progress, else why the
/// Table Source refused the last move, the focused row's Action Mark (why
/// it failed, or its progress), or that a move waits for its answer, else a
/// hint when the pointer is over a header border. A terminal cannot
/// change the pointer's shape, so this stands in for the cursor hint. Empty
/// when there is nothing to say.
pub fn status(snapshot: &Snapshot) -> String {
    let noun = |axis| match axis {
        Axis::Rows => "row",
        Axis::Cols => "column",
    };
    match snapshot.mode() {
        Mode::Resizing { axis, key, .. } => match snapshot.resize_guide() {
            Some(guide) => format!("resizing {} {}: {}", noun(axis), key.0, guide.size),
            None => format!("resizing {} {}", noun(axis), key.0),
        },
        Mode::ResizingBand { axis, .. } => {
            let band = match axis {
                Axis::Rows => "column header",
                Axis::Cols => "row-number",
            };
            format!("resizing the {band} band: {}", snapshot.header(axis))
        }
        Mode::DraggingSelection => "selecting".to_string(),
        Mode::Editing { row, col } => format!("editing row {} column {}", row.0, col.0),
        Mode::MovingHeaders { axis, target, .. } => {
            let keys: Vec<String> = snapshot
                .moving_keys()
                .iter()
                .map(|k| k.0.to_string())
                .collect();
            let plural = if keys.len() == 1 { "" } else { "s" };
            let what = format!("{}{plural} {}", noun(axis), keys.join(","));
            match target {
                DropTarget::Move { to, unpin: false } => format!("moving {what} to {to}"),
                DropTarget::Move { to, unpin: true } => format!("unpin {what} and move to {to}"),
                DropTarget::Unpin { .. } => format!("unpin {what}: returns to its place"),
                DropTarget::Pin { reorder: true, .. } => format!("reorder pinned {what}"),
                DropTarget::Pin { edge, .. } => {
                    let side = match (axis, edge) {
                        (Axis::Cols, Edge::Leading) => "left",
                        (Axis::Cols, Edge::Trailing) => "right",
                        (Axis::Rows, Edge::Leading) => "top",
                        (Axis::Rows, Edge::Trailing) => "bottom",
                    };
                    format!("pin {what} {side}")
                }
                DropTarget::Stay => format!("{what} can't move: drag to an edge to pin"),
                DropTarget::Refused {
                    why: MoveRefusal::BetweenGroups,
                    ..
                } => "can't move between groups".to_string(),
                DropTarget::Refused { .. } => "group rows and totals can't move".to_string(),
            }
        }
        Mode::Idle => {
            if let Some((_, reason)) = snapshot.move_refusal() {
                return reason.to_string();
            }
            let focused = snapshot.focus(Axis::Rows).and_then(|f| f.key);
            match focused.and_then(|k| snapshot.action_mark(k)) {
                Some(ActionMark::Failed { reason }) => return format!("failed: {reason}"),
                Some(ActionMark::Pending {
                    progress: Some(progress),
                }) => return progress.clone(),
                _ => {}
            }
            if let Some((axis, keys)) = snapshot.pending_move() {
                let plural = if keys.len() == 1 { "" } else { "s" };
                return format!("moving {}{plural}…", noun(axis));
            }
            let axis = match snapshot.cursor() {
                Cursor::ResizeCol => Axis::Cols,
                Cursor::ResizeRow => Axis::Rows,
                Cursor::Default | Cursor::Move => return String::new(),
            };
            format!("drag to resize the {}, double-click to fit", noun(axis))
        }
    }
}

/// How a column header shows its conditions and the sort: `▿` while the
/// column is filtered (or will be, once a pending request is answered), `▲`
/// ascending or `▼` descending, with the column's place when several columns
/// sort, then `~` while a request that changes either is unanswered. A
/// condition asked for and not applied adds `!`, drawn in the error style.
fn header_marker(sort: HeaderSort, filtered: bool, filter_pending: bool, multi: bool) -> String {
    let mut marker = String::new();
    if filtered {
        marker.push('▿');
    }
    if let Some((direction, order)) = sort.applied {
        marker.push(match direction {
            SortDirection::Ascending => '▲',
            SortDirection::Descending => '▼',
        });
        if multi {
            marker += &(order + 1).to_string();
        }
    }
    if sort.pending || filter_pending {
        marker.push('~');
    }
    marker
}

/// A viewport-relative coordinate as a whole terminal cell (negative when
/// before the area's edge). Rounding up maps contiguous part-scrolled items to
/// distinct cells, each starting at the first cell it reaches.
pub(crate) fn cell(v: f32) -> i64 {
    if v.is_finite() {
        v.ceil() as i64
    } else if v > 0.0 {
        i64::MAX
    } else {
        i64::MIN
    }
}
