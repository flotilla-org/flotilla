// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The table View (#506): a binnacle Grid over a table the core owns. The
// core answers the Grid's source Effects and fills its Windows
// (wheelhouse_table_frame); this View forwards input to the Grid through
// binnacle.h and paints its Snapshot in one box, with no box per row or
// cell. Its expression names a canned table (#506) or is a described
// table's link, read live from its server (#529).

#include "binnacle.h"

// The cell text painter, Rich Text's (uishell_rich_text.c): cells laid out
// with parley, right-aligned ones in tabular figures (#624).
typedef struct UIShell_RtCellText UIShell_RtCellText;
internal UIShell_RtCellText *uishell_rt_cell_text_frame(UIShell_RtCellText *ct, F32 font_size);
internal void uishell_rt_cell_text_release(UIShell_RtCellText *ct);
internal void uishell_rt_table_cell_text(void *user, UI_Box *box, Rng2F32 cell, Rng2F32 clip, String8 text, B32 right, Vec4F32 color);
internal F32 uishell_rt_table_cell_width(UIShell_RtCellText *ct, String8 text, B32 right);

// The page parts, which this file is built before (uishell_parts.c).
internal UIShell_Look uishell_look(void);
internal F32 uishell_button_width(UIShell_Look *l, String8 label);
internal B32 uishell_tab(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 on);

// A text field: its text, and its cursor and mark.
typedef struct UIShell_TableField UIShell_TableField;
struct UIShell_TableField
{
  U8 buffer[256];
  U64 size;
  TxtPt cursor;
  TxtPt mark;
};

// Which of the column menu's fields has the keys.
typedef U32 UIShell_TableMenuField;
enum
{
  UIShell_TableMenuField_None,
  UIShell_TableMenuField_Text,
  UIShell_TableMenuField_Low,
  UIShell_TableMenuField_High,
  UIShell_TableMenuField_Search,
};

// A column header's caret, as of the last Snapshot: its column's Key, where
// it is in the Grid, and whether the column is filtered.
typedef struct UIShell_TableCaret UIShell_TableCaret;
struct UIShell_TableCaret
{
  U64 key;
  Rng2F32 rect;
  B32 filtered;
};

// The conditions a column header's caret opens a menu for.
#define UISHELL_TABLE_MENU_SUPPORT (BINNACLE_SUPPORT_TEXT|BINNACLE_SUPPORT_ONE_OF|BINNACLE_SUPPORT_COMPARE_NUMBERS|BINNACLE_SUPPORT_COMPARE_DATES)

typedef struct UIShell_TableState UIShell_TableState;
struct UIShell_TableState
{
  WheelhouseTable *table;
  // The text line and digit width the table was last sized for: a zoom or
  // layout scale changes them, and the table follows.
  F32 line;
  F32 digit;
  // Its cell text's layouts, kept while the View lives.
  UIShell_RtCellText *cell_text;
  // The table's name or link, as the View's expression has it.
  U8 name[1024];
  U64 name_size;
  // The frame it last took in what came.
  U64 frame;
  // The library's binnacle ABI isn't this header's: the View says so and
  // opens nothing.
  B32 abi_mismatch;
  // The pointer's last position sent to the Grid, viewport-relative.
  Vec2F32 last_pointer;
  B32 pointer_inside;
  // The name a failed open was tried with, so it isn't retried each frame.
  U8 failed[1024];
  U64 failed_size;
  // As of the last Snapshot, per UI axis: binnacle's Thumb, the content's
  // length it stands for, and the scrolling Strip's length (a page). The
  // bars are laid out from these, before this frame's Grid lays out.
  UI_ScrollThumb thumb[Axis2_COUNT];
  F32 content_px[Axis2_COUNT];
  F32 page_px[Axis2_COUNT];
  // Where the scrolling Strip draws, which the bar keeps to: it scrolls only
  // what moves, clear of the headers and pinned items.
  Rng1F32 scrolling[Axis2_COUNT];
  // Bumped when either Thumb moves, which keeps an overlay bar up a while.
  U64 scrolled;
  // The End Gap given each axis: the reserved gutter across its far end.
  F32 end_gap[Axis2_COUNT];
  F32 min_scrolling;
  // The fraction a thumb drag last asked for, so a held thumb asks once.
  F64 dragged_to[Axis2_COUNT];
  // Find, from the View's search row: its toggles, and which way the last
  // step went (1 next, -1 previous) for the wrap note.
  B32 find_case;
  B32 find_regex;
  B32 find_by_cols;
  S32 find_dir;
  // As of the last Snapshot: whether the source finds (BINNACLE_FIND* bits),
  // and whether a step's match is current.
  U32 find_support;
  B32 find_current;
  // The filter bar: the rows' quick filter's text and toggles, and whether
  // its field has the keys.
  U8 filter_buffer[1024];
  U64 filter_size;
  TxtPt filter_cursor;
  TxtPt filter_mark;
  B32 filter_case;
  B32 filter_regex;
  B32 filter_focused;
  // As of the last Snapshot: the rows' BINNACLE_QUICK_FILTER* bits, whether
  // the source left out the filter asked for, and their count and unfiltered
  // total for the bar.
  U32 filter_support;
  B32 filter_rejected;
  U64 rows_count;
  B32 rows_has_total;
  U64 rows_total;
  // The column menu (#577), while open: its column, which field has the
  // keys, the fields' text, the comparison's step and the text's toggles,
  // and the checklist's scroll. The conditions it last showed are kept so a
  // change made elsewhere (a chip's ×) is taken in without undoing what is
  // being typed.
  B32 menu_open;
  U64 menu_key;
  UIShell_TableMenuField menu_field;
  UIShell_TableField menu_text;
  UIShell_TableField menu_low;
  UIShell_TableField menu_high;
  UIShell_TableField menu_search;
  U32 menu_step;
  B32 menu_not;
  B32 menu_case;
  B32 menu_regex;
  UI_ScrollPt menu_scroll;
  U64 menu_seen_text;
  U64 menu_seen_compare;
  // The menu has been seen open: once it isn't, it was closed.
  B32 menu_shown;
  // As of the last Snapshot: the focused column, for Alt+Down, and where a
  // menu on it hangs in the Grid (under its header, if shown).
  B32 focus_col_has;
  U64 focus_col_key;
  Vec2F32 focus_col_at;
  // The carets of the column headers shown, as of the last Snapshot: built
  // before the Grid takes the pointer, so a press on one is the caret's.
  UIShell_TableCaret carets[64];
  U32 carets_count;
  // As part of a page (uishell_table_page.c): the row whose acts are open
  // under it, whether they get the keys once built, and the one the last
  // refusal is about; hashes of their addresses.
  UIShell_PageFocus page_focus;
  UIShell_ActsState page_acts;
  U64 page_asking;
  U64 page_said;
  B32 page_enter;
};

internal B32 uishell_table_page_link(String8 link);
internal void uishell_table_page(WH_ViewContext *ctx, UIShell_TableState *state, F32 line);
internal void uishell_table_page_waiting(WH_ViewContext *ctx, UIShell_TableState *state, String8 link);

// A column's starting fit stays within these, in digits, as a cells table's
// starting widths do (wheelhouse-tables' CELLS_MIN_DIGITS and
// CELLS_MAX_DIGITS); an autosize the user asks for is not held to them.
#define UISHELL_TABLE_FIT_MIN_DIGITS 4.f
#define UISHELL_TABLE_FIT_MAX_DIGITS 40.f

// Cells painted, counted by the table diagnostics.
global U64 uishell_table_cells_drawn;
// --table_screenshot: what writes the window once a table has painted a
// few frames (uishell_table_diagnostics.c sets it), and the frames painted.
global B32 (*uishell_table_screenshot_hook)(RD_WindowState *ws);
global U64 uishell_table_screenshot_frames;
// --table_menu: the column whose menu the screenshot shows open, its Key
// plus one (0 for none).
global U64 uishell_table_screenshot_menu;

internal void
uishell_table_close(UIShell_TableState *state)
{
  if(state->table) { wheelhouse_table_free(state->table); state->table = 0; }
  state->menu_open = 0;
}

internal void
uishell_table_release(void *user_data)
{
  UIShell_TableState *state = (UIShell_TableState *)user_data;
  uishell_table_close(state);
  uishell_rt_cell_text_release(state->cell_text);
  state->cell_text = 0;
}

internal String8
uishell_table_text(WheelhouseText text)
{
  return str8((U8 *)text.data, text.len);
}

// Seconds east of UTC that local time is now, for a described table's
// dates.
internal S32
uishell_table_utc_offset(void)
{
  DateTime utc = now_time_universal();
  DateTime local = local_from_universal_time(&utc);
  // The days differ by at most one, across a month's end too.
  S32 days = (S32)local.day - (S32)utc.day;
  if(days > 1) { days = -1; }
  if(days < -1) { days = 1; }
  return ((days*24 + ((S32)local.hour - (S32)utc.hour))*60 + ((S32)local.min - (S32)utc.min))*60;
}

// Defined with the sidebar, which this file is built before.
internal WheelhouseCore *uishell_sidebar_window_core(CFG_Node *window);

// The table named "subjects" is the debug table of the window's workspace
// subjects (wheelhouse#975), kept by their deltas each frame.
read_only global String8 uishell_table_subjects = str8_lit_comp("subjects");

internal WheelhouseCore *
uishell_table_core(void)
{
  return uishell_sidebar_window_core(cfg_node_from_id(uishell_regs()->window));
}

// What reads the table `link` names, where it names a subscription: the
// first, or one by its ID.
internal WheelhouseTablesProvider *
uishell_table_provider(String8 link)
{
  WheelhouseText text = {link.str, link.size};
  if(!wheelhouse_table_link_is_subscribed(text)) { return 0; }
  String8 source = uishell_table_text(wheelhouse_table_link_source(text));
  UIShell_Subscription *s = uishell_subscriptions.first;
  for(; s && source.size && !str8_match(s->id, source, 0); s = s->next) {}
  return s ? s->tables : 0;
}

internal WheelhouseTable *
uishell_table_open(String8 name, F32 line, F32 digit)
{
  if(str8_match(name, uishell_table_subjects, 0))
  {
    WheelhouseCore *core = uishell_table_core();
    return core != 0 ? wheelhouse_table_open_subjects(core, line, digit) : 0;
  }
  WheelhouseText link = {name.str, name.size};
  if(wheelhouse_table_link_is_subscribed(link))
  {
    return wheelhouse_tables_provider_open_table(uishell_table_provider(name), link, line, digit, uishell_table_utc_offset(), wm_send_wakeup_event);
  }
  return wheelhouse_table_open(link, line, digit, uishell_table_utc_offset(), wm_send_wakeup_event);
}

// Whether a table that didn't open may yet: one that waits for the window's
// core, or for its daemon to say who is reading.
internal B32
uishell_table_waits(String8 name)
{
  return str8_match(name, uishell_table_subjects, 0) || wheelhouse_table_link_is_subscribed((WheelhouseText){name.str, name.size});
}

internal WheelhouseTable *
uishell_table_from_view(RD_ViewAddress view)
{
  CFG_Node *cfg = rd_cfg_from_view(view);
  RD_ViewState *vs = cfg != &cfg_nil_node && str8_match(cfg->string, str8_lit("table"), 0) ? rd_view_state_from_view(view) : 0;
  if(vs == 0 || vs->user_data_size != sizeof(UIShell_TableState)) { return 0; }
  UIShell_TableState *state = (UIShell_TableState *)vs->user_data;
  if(state->table != 0 && state->frame + 1 < rd_state->frame_index)
  {
    uishell_table_prepare(view, state->table);
    U64 now = now_time_us();
    U64 wake = wheelhouse_table_frame(state->table, state->page_px[Axis2_X], state->page_px[Axis2_Y], now);
    for(BinnacleEffect effect; binnacle_grid_poll_effect(wheelhouse_table_grid(state->table), &effect);) {}
    uishell_table_report(view, state->table);
    if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  }
  return state->table;
}

// Where strip item index of axis draws along that axis: its pinned Strip's
// span or the scrolling Strip's.
internal Rng1F32
uishell_table_strip_clip(BinnacleAxisSnapshot *axis, size_t index)
{
  if(index < axis->pinned_len) { return r1f32(axis->leading_start, axis->leading_end); }
  if(index >= axis->strip_len - axis->trailing_len) { return r1f32(axis->trailing_start, axis->trailing_end); }
  return r1f32(axis->scrolling_start, axis->scrolling_end);
}

// Paints a cell's or header's text in `cell`, clipped to `clip`.
typedef void UIShell_TableTextFunction(void *user, UI_Box *box, Rng2F32 cell, Rng2F32 clip, String8 text, B32 right, Vec4F32 color);

typedef struct UIShell_TableDraw UIShell_TableDraw;
struct UIShell_TableDraw
{
  WheelhouseTable *table;
  BinnacleSnapshot snap;
  // The text's painter: uishell_rt_table_cell_text, with its layouts.
  UIShell_TableTextFunction *draw_text;
  void *text_user;
  // Find is open: mark the cells that match, in match.
  B32 finding;
  Vec4F32 match;
  // The width a column header that opens a menu keeps clear for its caret.
  F32 caret;
};

internal Rng2F32
uishell_table_rect(Rng2F32 origin, BinnacleRect r)
{
  return r2f32p(origin.x0+r.x, origin.y0+r.y, origin.x0+r.x+r.width, origin.y0+r.y+r.height);
}

// What an empty table says in its body, as on the web: "No rows" once it
// has none, but nothing while its status line says why
// (connecting, loading, retrying, failed). Rows the filter leaves out are
// said to be.
internal String8
uishell_table_empty_message(BinnacleSnapshot *snap, String8 status)
{
  BinnacleAxisSnapshot *rows = &snap->axes[BINNACLE_ROWS];
  if(rows->count != 0 || status.size != 0) { return str8_zero(); }
  return rows->has_total && rows->total != 0 ? str8_lit("No rows match the filter") : str8_lit("No rows");
}

// A header's label as the View draws it: a sorted item's with its arrow,
// and its place among several sorts.
internal String8
uishell_table_header_label(Arena *arena, String8 label, BinnacleHeader *h)
{
  if(h->flags & BINNACLE_HEADER_SORTED)
  {
    String8 arrow = h->flags & BINNACLE_HEADER_DESCENDING ? str8_lit(" ▼") : str8_lit(" ▲");
    label = h->sort_place > 1 ? push_str8f(arena, "%S%S%u", label, arrow, h->sort_place)
                              : push_str8f(arena, "%S%S", label, arrow);
  }
  return label;
}

// The text of the cells and headers the Snapshot shows, in one call
// (flotilla#5059): borrowed from the table until the next call for it, and
// read anew only when the strips or the table's data changed.
internal WheelhouseTableWindow
uishell_table_window(Arena *arena, WheelhouseTable *table, BinnacleSnapshot *snap)
{
  WheelhouseTableItem *items[2] = {0};
  for EachIndex(axis_idx, 2)
  {
    BinnacleAxisSnapshot *axis = &snap->axes[axis_idx];
    items[axis_idx] = push_array_no_zero(arena, WheelhouseTableItem, Max(axis->strip_len, 1));
    for(size_t i = 0; i < axis->strip_len; i += 1)
    {
      BinnacleStripItem *it = &axis->strip[i];
      items[axis_idx][i] = (WheelhouseTableItem){it->key, it->position, it->has_key};
    }
  }
  return wheelhouse_table_window(table, items[BINNACLE_ROWS], snap->axes[BINNACLE_ROWS].strip_len,
                                 items[BINNACLE_COLS], snap->axes[BINNACLE_COLS].strip_len);
}

internal UI_BOX_CUSTOM_DRAW(uishell_table_draw)
{
  UIShell_TableDraw *d = (UIShell_TableDraw *)user_data;
  BinnacleSnapshot *snap = &d->snap;
  BinnacleAxisSnapshot *rows = &snap->axes[BINNACLE_ROWS], *cols = &snap->axes[BINNACLE_COLS];
  Rng2F32 o = box->rect;
  Vec4F32 text_color = ui_color_from_name(str8_lit("text"));
  Vec4F32 weak = text_color; weak.w *= 0.55f;
  Vec4F32 line = ui_color_from_name(str8_lit("border"));
  Vec4F32 selection = ui_color_from_name(str8_lit("selection"));
  Vec4F32 band = mix_4f32(ui_color_from_name(str8_lit("background")), text_color, 0.05f);
  // The border color can be near the band's own, so header rules are drawn
  // a step from the band towards the text.
  Vec4F32 header_line = mix_4f32(band, text_color, 0.2f);
  Vec4F32 accent = rd_accent_color();
  F32 col_band = cols->header, row_band = rows->header;
  UIShell_TableTextFunction *draw_text = d->draw_text;
  Rng2F32 body = r2f32p(o.x0+col_band, o.y0+row_band, o.x1, o.y1);

  // Which shown cells match the Find Query, row by row over the Strips.
  Temp scratch = scratch_begin(0, 0);
  WheelhouseTableWindow window = uishell_table_window(scratch.arena, d->table, snap);
  U8 *marks = 0;
  if(d->finding && rows->strip_len != 0 && cols->strip_len != 0)
  {
    U64 *row_keys = push_array(scratch.arena, U64, rows->strip_len);
    U64 *col_keys = push_array(scratch.arena, U64, cols->strip_len);
    for(size_t r = 0; r < rows->strip_len; r += 1) { row_keys[r] = rows->strip[r].key; }
    for(size_t c = 0; c < cols->strip_len; c += 1) { col_keys[c] = cols->strip[c].key; }
    marks = push_array(scratch.arena, U8, rows->strip_len*cols->strip_len);
    wheelhouse_table_find_marks(d->table, row_keys, rows->strip_len, col_keys, cols->strip_len, marks);
  }
  // Matches in the theme's match colour; the current one in the accent.
  Vec4F32 match = d->match, current = accent;
  current.w *= 0.4f;

  // Body cells: each row item crossing each column item, clipped to the
  // Strips they draw in; a match washed under its text, the current one
  // more strongly.
  for(size_t r = 0; r < rows->strip_len; r += 1)
  {
    BinnacleStripItem *ri = &rows->strip[r];
    Rng1F32 ry = uishell_table_strip_clip(rows, r);
    for(size_t c = 0; c < cols->strip_len; c += 1)
    {
      BinnacleStripItem *ci = &cols->strip[c];
      Rng1F32 cx = uishell_table_strip_clip(cols, c);
      Rng2F32 clip = intersect_2f32(body, r2f32p(o.x0+cx.min, o.y0+ry.min, o.x0+cx.max, o.y0+ry.max));
      Rng2F32 cell = r2f32p(o.x0+ci->offset, o.y0+ri->offset, o.x0+ci->offset+ci->size, o.y0+ri->offset+ri->size);
      if(clip.x1 <= clip.x0 || clip.y1 <= clip.y0) { continue; }
      if(!ri->has_key || !ci->has_key)
      {
        // Not filled yet: a faint loading wash.
        Vec4F32 loading = weak; loading.w *= 0.15f;
        dr_rect(intersect_2f32(cell, clip), loading, 0, 0, 1.f);
        continue;
      }
      if(marks != 0 && marks[r*cols->strip_len + c])
      {
        B32 is_current = snap->has_find_match && snap->find_match.row == ri->key && snap->find_match.col == ci->key;
        dr_rect(intersect_2f32(cell, clip), is_current ? current : match, 0, 0, 1.f);
      }
      WheelhouseTableCell *wc = &window.cells[r*window.cols_len + c];
      draw_text(d->text_user, box, cell, clip, uishell_table_text(wc->text), wc->align == WHEELHOUSE_TABLE_ALIGN_RIGHT, text_color);
      uishell_table_cells_drawn += 1;
    }
  }

  // Selection and picks, under the lines.
  DR_ClipScope(intersect_2f32(dr_top_clip(), body))
  {
    Vec4F32 wash = selection; wash.w *= 0.45f;
    for(size_t i = 0; i < snap->selection_rects_len; i += 1)
    {
      dr_rect(uishell_table_rect(o, snap->selection_rects[i]), wash, 0, 0, 1.f);
    }
  }

  // The table ends at its last row and column, as on the web: past them
  // the View is empty, with no band or rule.
  F32 x_end = o.x0+col_band, y_end = o.y0+row_band;
  for(size_t c = 0; c < cols->strip_len; c += 1) { x_end = Max(x_end, o.x0+cols->strip[c].offset+cols->strip[c].size); }
  for(size_t r = 0; r < rows->strip_len; r += 1) { y_end = Max(y_end, o.y0+rows->strip[r].offset+rows->strip[r].size); }
  x_end = Min(x_end, o.x1);
  y_end = Min(y_end, o.y1);

  // Header bands, then the rules after each item across them and the body,
  // so header cells are divided as the body's are.
  dr_rect(r2f32p(o.x0, o.y0, x_end, o.y0+row_band), band, 0, 0, 0.f);
  dr_rect(r2f32p(o.x0, o.y0+row_band, o.x0+col_band, y_end), band, 0, 0, 0.f);
  for(size_t c = 0; c < cols->strip_len; c += 1)
  {
    BinnacleStripItem *ci = &cols->strip[c];
    Rng1F32 cx = uishell_table_strip_clip(cols, c);
    F32 x = o.x0+ci->offset+ci->size;
    if(x > o.x0+cx.min && x <= o.x0+cx.max)
    {
      dr_rect(r2f32p(x, o.y0, x+1.f, o.y0+row_band), header_line, 0, 0, 0.f);
      dr_rect(r2f32p(x, o.y0+row_band, x+1.f, y_end), line, 0, 0, 0.f);
    }
  }
  for(size_t r = 0; r < rows->strip_len; r += 1)
  {
    BinnacleStripItem *ri = &rows->strip[r];
    Rng1F32 ry = uishell_table_strip_clip(rows, r);
    F32 y = o.y0+ri->offset+ri->size;
    if(y > o.y0+ry.min && y <= o.y0+ry.max)
    {
      dr_rect(r2f32p(o.x0, y-1.f, o.x0+col_band, y), header_line, 0, 0, 0.f);
      dr_rect(r2f32p(o.x0+col_band, y-1.f, x_end, y), line, 0, 0, 0.f);
    }
  }
  for EachIndex(axis_idx, 2)
  {
    BinnacleAxisSnapshot *axis = &snap->axes[axis_idx];
    Rng2F32 band_rect = axis_idx == BINNACLE_COLS ? r2f32p(o.x0+col_band, o.y0, o.x1, o.y0+row_band)
                                                  : r2f32p(o.x0, o.y0+row_band, o.x0+col_band, o.y1);
    for(size_t i = 0; i < axis->headers_len; i += 1)
    {
      BinnacleHeader *h = &axis->headers[i];
      Rng1F32 span = uishell_table_strip_clip(axis, i);
      Rng2F32 clip = band_rect;
      if(axis_idx == BINNACLE_COLS) { clip.x0 = Max(clip.x0, o.x0+span.min); clip.x1 = Min(clip.x1, o.x0+span.max); }
      else { clip.y0 = Max(clip.y0, o.y0+span.min); clip.y1 = Min(clip.y1, o.y0+span.max); }
      Rng2F32 rect = uishell_table_rect(o, h->rect);
      if(h->flags & (BINNACLE_HEADER_SELECTED|BINNACLE_HEADER_HOVERED))
      {
        Vec4F32 lit = h->flags & BINNACLE_HEADER_SELECTED ? selection : text_color;
        lit.w *= h->flags & BINNACLE_HEADER_SELECTED ? 0.45f : 0.06f;
        DR_ClipScope(intersect_2f32(dr_top_clip(), clip)) { dr_rect(rect, lit, 0, 0, 1.f); }
      }
      if(!h->has_key) { continue; }
      // A column's caret, a box of its own, sits at its header's end.
      if(axis_idx == BINNACLE_COLS && (h->support & UISHELL_TABLE_MENU_SUPPORT)) { rect.x1 = Max(rect.x0, rect.x1 - d->caret); }
      Temp scratch = scratch_begin(0, 0);
      WheelhouseText base = axis_idx == BINNACLE_COLS ? window.col_headers[i] : window.row_headers[i];
      String8 label = uishell_table_header_label(scratch.arena, uishell_table_text(base), h);
      B32 pending = !!(h->flags & (BINNACLE_HEADER_PENDING|BINNACLE_HEADER_MOVE_PENDING|BINNACLE_HEADER_FILTER_PENDING));
      draw_text(d->text_user, box, rect, clip, label, axis_idx == BINNACLE_ROWS, pending ? weak : text_color);
      scratch_end(scratch);
    }
  }
  // The bands' edges on whole pixels, where the scroll bars beside them
  // start (ui_scroll_region_build_thumbs), so neither bar covers a rule.
  F32 band_y = round_f32(o.y0+row_band), band_x = round_f32(o.x0+col_band);
  dr_rect(r2f32p(o.x0, band_y-1.f, x_end, band_y), header_line, 0, 0, 0.f);
  dr_rect(r2f32p(band_x-1.f, o.y0, band_x, y_end), header_line, 0, 0, 0.f);

  // Focus, then a drag's drop line.
  if(snap->has_focus_rect)
  {
    DR_ClipScope(intersect_2f32(dr_top_clip(), snap->outline_focused ? o : body))
    {
      dr_rect(uishell_table_rect(o, snap->focus_rect), accent, 0, 1.5f, 1.f);
    }
  }
  // A resize's guide: where the resized item's moving edge is.
  if(snap->has_resize_guide)
  {
    F32 at = snap->resize_guide.offset;
    Rng2F32 guide = snap->resize_guide.axis == BINNACLE_COLS ? r2f32p(o.x0+at-1.f, o.y0, o.x0+at+1.f, o.y1)
                                                          : r2f32p(o.x0, o.y0+at-1.f, o.x1, o.y0+at+1.f);
    dr_rect(guide, accent, 0, 0, 0.f);
  }
  if(snap->has_drop)
  {
    Rng2F32 drop = snap->drop_axis == BINNACLE_COLS ? r2f32p(o.x0+snap->drop_offset-1.f, o.y0, o.x0+snap->drop_offset+1.f, o.y1)
                                                     : r2f32p(o.x0, o.y0+snap->drop_offset-1.f, o.x1, o.y0+snap->drop_offset+1.f);
    dr_rect(drop, accent, 0, 0, 0.f);
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ A list: rows of two lines (docs/core/sidebar-design/inbox.md)

typedef struct UIShell_TableListDraw UIShell_TableListDraw;
struct UIShell_TableListDraw
{
  WheelhouseTable *table;
  BinnacleSnapshot snap;
  UIShell_Look look;
  FNT_Tag semibold;
  FNT_RasterFlags raster_flags;
  B32 has_keys;
};

// A line of text at `at`, cut with an ellipsis at `w`; returns its width.
internal F32
uishell_table_list_text(UIShell_TableListDraw *d, FNT_Tag font, F32 size, Vec2F32 at, F32 w, Vec4F32 color, String8 text)
{
  Temp scratch = scratch_begin(0, 0);
  DR_FStrList fstrs = {0};
  DR_FStrParams params = {font, d->raster_flags, color, size};
  dr_fstrs_push_new(scratch.arena, &fstrs, &params, text);
  DR_FRunList runs = dr_fruns_from_fstrs(scratch.arena, 0, &fstrs);
  FNT_Metrics m = fnt_metrics_from_tag_size(font, size);
  FNT_Run trailer = dr_fnt_run_from_string(font, size, 0, 0, d->raster_flags, str8_lit("…"));
  dr_truncated_fancy_run_list(v2f32(at.x, at.y + floor_f32(d->look.line/2.f + m.ascent/2.f - m.descent/2.f)), &runs, w, trailer);
  F32 width = Min(runs.dim.x, w);
  scratch_end(scratch);
  return width;
}

internal UI_BOX_CUSTOM_DRAW(uishell_table_list_draw)
{
  UIShell_TableListDraw *d = (UIShell_TableListDraw *)user_data;
  UIShell_Look *l = &d->look;
  BinnacleSnapshot *snap = &d->snap;
  BinnacleAxisSnapshot *rows = &snap->axes[BINNACLE_ROWS];
  Temp scratch = scratch_begin(0, 0);
  WheelhouseTableWindow window = uishell_table_window(scratch.arena, d->table, snap);
  F32 x0 = box->rect.x0 + l->space_xs, x1 = box->rect.x1 - l->space_xs, lead_size = l->size*0.9f;
  DR_ClipScope(intersect_2f32(dr_top_clip(), box->rect)) for(size_t r = 0; r < rows->strip_len; r += 1)
  {
    BinnacleStripItem *row = &rows->strip[r];
    F32 y0 = box->rect.y0 + row->offset;
    Rng2F32 rect = r2f32p(x0, y0, x1, y0 + row->size);
    if(!row->has_key || window.cols_len == 0) { continue; }
    if(rows->focus.has_key && rows->focus.key == row->key && snap->has_focus)
    {
      dr_rect(rect, l->selection, l->radius_small, 0, 1.f);
      if(d->has_keys) { dr_rect(rect, l->focus, l->radius_small, 1.f, 1.f); }
    }
    String8 first = uishell_table_text(window.row_headers[r]);
    U64 tab = str8_find_needle(first, 0, str8_lit("\t"), 0);
    String8 lead = str8_prefix(first, tab), trail = str8_skip(first, tab + 1);
    F32 text_x = x0 + l->space_s, room = x1 - l->space_s - text_x, y = y0 + floor_f32((row->size - 2*l->line)/2.f);
    F32 trail_w = trail.size ? fnt_dim_from_tag_size_string(l->font, lead_size, 0, 0, trail).x : 0;
    uishell_table_list_text(d, l->font, lead_size, v2f32(text_x, y), Max(room - trail_w - l->space_s, 0), l->muted, lead);
    if(trail.size) { uishell_table_list_text(d, l->font, lead_size, v2f32(text_x + room - trail_w, y), trail_w + 1, l->muted, trail); }
    uishell_table_list_text(d, d->semibold, l->size, v2f32(text_x, y + l->line), room, l->text, uishell_table_text(window.cells[r*window.cols_len].text));
  }
  scratch_end(scratch);
}

// A list's tabs, in one row, or as many as they need. Returns their height.
internal F32
uishell_table_tabs(UIShell_TableState *state, UI_Box *root, F32 width)
{
  UIShell_Look look = uishell_look(), *l = &look;
  F32 x = l->space_xs, y = l->space_xs;
  F32 x1 = width - l->space_xs;
  U64 count = 0;
  for(WheelhouseText tab; (tab = wheelhouse_table_tab(state->table, count)).data != 0; count += 1)
  {
    String8 label = uishell_table_text(tab);
    F32 w = Min(uishell_button_width(l, label), width - 2*l->space_xs);
    if(x > l->space_xs && x + w > x1) { x = l->space_xs; y += l->control_h + l->space_xs; }
    B32 on = wheelhouse_table_tab_is(state->table, count) != 0, clicked = 0;
    // Left and right go through them from the list.
    UI_Parent(root) UI_Focus(UI_FocusKind_Off)
    { clicked = uishell_tab(l, r2f32p(x, y, x + w, y + l->control_h), label, push_str8f(ui_build_arena(), "table_tab_%llu", (unsigned long long)count), on); }
    if(clicked && !on)
    {
      wheelhouse_table_tab_set(state->table, count);
      rd_request_frame();
    }
    x += w + l->space_xs;
  }
  return count ? y + l->control_h + l->space_xs : 0;
}

// Left and Right in a list go through its tabs.
internal B32
uishell_table_tab_key(UIShell_TableState *state, UI_Event *evt)
{
  if(evt->kind != UI_EventKind_Navigate || evt->delta_2s32.x == 0 || evt->delta_2s32.y != 0) { return 0; }
  for(U64 i = 0; wheelhouse_table_tab(state->table, i).data != 0; i += 1)
  {
    if(!wheelhouse_table_tab_is(state->table, i)) { continue; }
    if(evt->delta_2s32.x > 0) { i += 1; }
    else if(i > 0) { i -= 1; }
    if(wheelhouse_table_tab(state->table, i).data != 0) { wheelhouse_table_tab_set(state->table, i); }
    return 1;
  }
  return 0;
}

// The width a column header that opens a menu keeps clear for its caret.
internal F32
uishell_table_caret_width(void)
{
  return ui_top_font_size()*1.4f;
}

// The width that shows column strip item c's header and the values of the
// rows in the Strip whole, as the View draws them; *complete is 0 while the
// column or any of those rows is still to come.
internal F32
uishell_table_fit_width(UIShell_TableState *state, BinnacleSnapshot *snap, WheelhouseTableWindow *window, size_t c, B32 *complete)
{
  BinnacleAxisSnapshot *rows = &snap->axes[BINNACLE_ROWS], *cols = &snap->axes[BINNACLE_COLS];
  BinnacleStripItem *ci = &cols->strip[c];
  *complete = !!ci->has_key;
  if(!ci->has_key) { return 0; }
  Temp scratch = scratch_begin(0, 0);
  String8 label = uishell_table_header_label(scratch.arena, uishell_table_text(window->col_headers[c]), &cols->headers[c]);
  F32 width = uishell_rt_table_cell_width(state->cell_text, label, 0);
  if(cols->headers[c].support & UISHELL_TABLE_MENU_SUPPORT) { width += uishell_table_caret_width(); }
  for(size_t r = 0; r < rows->strip_len; r += 1)
  {
    BinnacleStripItem *ri = &rows->strip[r];
    if(!ri->has_key) { *complete = 0; continue; }
    WheelhouseTableCell *wc = &window->cells[r*window->cols_len + c];
    width = Max(width, uishell_rt_table_cell_width(state->cell_text, uishell_table_text(wc->text), wc->align == WHEELHOUSE_TABLE_ALIGN_RIGHT));
  }
  scratch_end(scratch);
  return width;
}

// The Snapshot's window, read the first time a fit asks for it this frame.
internal WheelhouseTableWindow *
uishell_table_window_once(Arena *arena, UIShell_TableState *state, BinnacleSnapshot *snap, WheelhouseTableWindow *window, B32 *have)
{
  if(!*have) { *window = uishell_table_window(arena, state->table, snap); *have = 1; }
  return window;
}

// Answers this frame's autosize requests (a double-click on a border or a
// band's edge), and gives each column shown that has no size yet its
// starting fit once the rows shown are all in, within the fit's limits: 1
// if any size changed.
internal B32
uishell_table_fit(UIShell_TableState *state, BinnacleGrid *grid, BinnacleSnapshot *snap, BinnacleEffect *asks, U64 asks_count)
{
  BinnacleAxisSnapshot *rows = &snap->axes[BINNACLE_ROWS], *cols = &snap->axes[BINNACLE_COLS];
  B32 changed = 0;
  // Read only when a fit needs the text: a frame with none asks nothing.
  Temp scratch = scratch_begin(0, 0);
  WheelhouseTableWindow window = {0};
  B32 have_window = 0;
  for(U64 i = 0; i < asks_count; i += 1)
  {
    BinnacleEffect *ask = &asks[i];
    if(ask->kind == BINNACLE_EFFECT_AUTO_SIZE_REQUESTED && ask->axis == BINNACLE_ROWS)
    {
      // Rows hold one line of text: fitting one is going back to the
      // default height.
      binnacle_grid_clear_size(grid, BINNACLE_ROWS, ask->key);
      changed = 1;
    }
    else if(ask->kind == BINNACLE_EFFECT_AUTO_SIZE_REQUESTED)
    {
      for(size_t c = 0; c < cols->strip_len; c += 1)
      {
        if(!cols->strip[c].has_key || cols->strip[c].key != ask->key) { continue; }
        B32 complete = 0;
        binnacle_grid_set_size(grid, BINNACLE_COLS, ask->key, uishell_table_fit_width(state, snap, uishell_table_window_once(scratch.arena, state, snap, &window, &have_window), c, &complete));
        changed = 1;
        break;
      }
    }
    else if(ask->kind == BINNACLE_EFFECT_BAND_AUTO_SIZE_REQUESTED && ask->axis == BINNACLE_ROWS)
    {
      // The column headers are a line of text, as they start.
      binnacle_grid_set_header(grid, BINNACLE_ROWS, state->line);
      changed = 1;
    }
    else if(ask->kind == BINNACLE_EFFECT_BAND_AUTO_SIZE_REQUESTED)
    {
      // The row numbers: the labels of the rows shown, whole.
      F32 width = 0;
      uishell_table_window_once(scratch.arena, state, snap, &window, &have_window);
      for(size_t r = 0; r < rows->headers_len; r += 1)
      {
        if(!rows->headers[r].has_key) { continue; }
        String8 label = uishell_table_header_label(scratch.arena, uishell_table_text(window.row_headers[r]), &rows->headers[r]);
        width = Max(width, uishell_rt_table_cell_width(state->cell_text, label, 1));
      }
      if(width > 0) { binnacle_grid_set_header(grid, BINNACLE_COLS, width); changed = 1; }
    }
  }
  // Starting fits, for a table that brings no widths, wait for rows to fit
  // to, and leave alone a column that has a size: its fit, or a resize.
  if(rows->strip_len != 0 && wheelhouse_table_fits_columns(state->table))
  {
    BinnacleSizeOverrides sized = {0};
    binnacle_grid_size_overrides(grid, BINNACLE_COLS, &sized);
    for(size_t c = 0; c < cols->strip_len; c += 1)
    {
      BinnacleStripItem *ci = &cols->strip[c];
      if(!ci->has_key) { continue; }
      // Overrides come in Key order.
      size_t lo = 0, hi = sized.len;
      while(lo < hi)
      {
        size_t mid = lo + (hi - lo)/2;
        if(sized.keys[mid] < ci->key) { lo = mid + 1; } else { hi = mid; }
      }
      if(lo < sized.len && sized.keys[lo] == ci->key) { continue; }
      B32 complete = 0;
      F32 width = uishell_table_fit_width(state, snap, uishell_table_window_once(scratch.arena, state, snap, &window, &have_window), c, &complete);
      if(!complete) { continue; }
      width = Clamp(UISHELL_TABLE_FIT_MIN_DIGITS*state->digit, width, UISHELL_TABLE_FIT_MAX_DIGITS*state->digit);
      binnacle_grid_set_size(grid, BINNACLE_COLS, ci->key, ceil_f32(width));
      changed = 1;
    }
  }
  scratch_end(scratch);
  return changed;
}

internal U32
uishell_table_mods(WM_Modifiers m)
{
  return ((m & WM_Modifier_Shift) ? BINNACLE_MOD_SHIFT : 0) | ((m & WM_Modifier_Ctrl) ? BINNACLE_MOD_CTRL : 0) |
         ((m & WM_Modifier_Alt) ? BINNACLE_MOD_ALT : 0) | ((m & WM_Modifier_Super) ? BINNACLE_MOD_META : 0);
}

internal void
uishell_table_act(BinnacleGrid *grid, BinnacleAction action)
{
  action.size = sizeof(action);
  binnacle_grid_action(grid, &action);
}

// One keyboard event for the Grid: 1 if the Grid took it. The keys follow
// binnacle's web host (web/src/keymap.ts) where Wheelhouse's own bindings
// leave them free.
internal B32
uishell_table_key(BinnacleGrid *grid, UI_Event *evt)
{
  BinnacleAction a = {0};
  if(evt->flags & UI_EventFlag_Copy) { a.kind = BINNACLE_ACTION_COPY; uishell_table_act(grid, a); return 1; }
  // Shift+Space and Ctrl+Space select, on their press: the space they also
  // type is not text for the cell. There is no cell editor yet (F2 only
  // asks for one); when there is, it takes the keys while open, as the web
  // host's textarea does, and none of these reach the Grid.
  if(evt->kind == UI_EventKind_Text && str8_match(evt->string, str8_lit(" "), 0) &&
     (evt->modifiers & (WM_Modifier_Shift|WM_Modifier_Ctrl)))
  {
    return 1;
  }
  if(evt->kind == UI_EventKind_Text && evt->string.size != 0)
  {
    a.kind = BINNACLE_ACTION_TYPE_TEXT;
    a.args.type_text = (BinnacleText){evt->string.str, evt->string.size};
    uishell_table_act(grid, a);
    return 1;
  }
  if(evt->kind == UI_EventKind_Navigate && (evt->delta_2s32.x != 0 || evt->delta_2s32.y != 0))
  {
    B32 extend = !!(evt->flags & UI_EventFlag_KeepMark);
    U32 by = BINNACLE_FOCUS_ITEM;
    switch(evt->delta_unit)
    {
      default:{}break;
      case UI_EventDeltaUnit_Page:{ by = BINNACLE_FOCUS_PAGE; }break;
      // Home and End (a line's ends) go to the row's first or last column,
      // Ctrl+Home and Ctrl+End (Whole) to the table's first or last row, and
      // Cmd (Ctrl elsewhere) with an arrow (Word) to that edge.
      case UI_EventDeltaUnit_Word:
      case UI_EventDeltaUnit_Line:
      case UI_EventDeltaUnit_Whole:{ by = BINNACLE_FOCUS_EDGE; }break;
    }
    for EachIndex(axis_idx, 2)
    {
      S32 delta = axis_idx == BINNACLE_ROWS ? evt->delta_2s32.y : evt->delta_2s32.x;
      if(delta == 0) { continue; }
      a.kind = BINNACLE_ACTION_MOVE_FOCUS;
      a.args.move_focus = (BinnacleMoveFocus){(U32)axis_idx, by, delta > 0, extend};
      uishell_table_act(grid, a);
    }
    return 1;
  }
  if(evt->kind != UI_EventKind_Press) { return 0; }
  if(evt->slot == UI_EventActionSlot_Accept || evt->key == WM_Key_Return) { a.kind = BINNACLE_ACTION_ACTIVATE; }
  else if(evt->slot == UI_EventActionSlot_Cancel || evt->key == WM_Key_Esc) { a.kind = BINNACLE_ACTION_CANCEL; }
  else if(evt->key == WM_Key_F2) { a.kind = BINNACLE_ACTION_BEGIN_EDIT; }
  else if(evt->key == WM_Key_A && (evt->modifiers & WM_Modifier_Accel)) { a.kind = BINNACLE_ACTION_SELECT_ALL; }
  else if(evt->key == WM_Key_Space && (evt->modifiers & WM_Modifier_Shift)) { a.kind = BINNACLE_ACTION_SELECT_ROW; }
  else if(evt->key == WM_Key_Space && (evt->modifiers & WM_Modifier_Ctrl)) { a.kind = BINNACLE_ACTION_SELECT_COLUMN; }
  // Alt with Page Up or Down pages along the columns.
  else if((evt->key == WM_Key_PageUp || evt->key == WM_Key_PageDown) && (evt->modifiers & WM_Modifier_Alt))
  {
    a.kind = BINNACLE_ACTION_MOVE_FOCUS;
    a.args.move_focus = (BinnacleMoveFocus){BINNACLE_COLS, BINNACLE_FOCUS_PAGE, evt->key == WM_Key_PageDown,
                                            !!(evt->modifiers & WM_Modifier_Shift)};
  }
  else { return 0; }
  uishell_table_act(grid, a);
  return 1;
}

// What the find bar says of the matches: "3 of 120" once a step has landed
// on a current match, else "120 matches"; "No matches"; "+" on a partial
// count, and how many lie in collapsed groups. Empty while find is closed.
internal String8
uishell_table_find_count(Arena *arena, WheelhouseTableFind find, B32 current)
{
  if(!find.open) { return str8_zero(); }
  if(find.total == 0 && !find.partial) { return str8_lit("No matches"); }
  String8 total = push_str8f(arena, "%S%s", str8_from_u64(arena, find.total, 10, 0, ','), find.partial ? "+" : "");
  String8 hidden = find.hidden == 0 ? str8_zero() :
                   push_str8f(arena, ", %S in collapsed groups", str8_from_u64(arena, find.hidden, 10, 0, ','));
  if(find.stepped && find.has_index && current)
  {
    return push_str8f(arena, "%S of %S%S", str8_from_u64(arena, find.index+1, 10, 0, ','), total, hidden);
  }
  return push_str8f(arena, "%S %s%S", total, find.total == 1 && !find.partial ? "match" : "matches", hidden);
}

// Whether the View's query row is a search, whose text is the table's
// Find Query.
internal B32
uishell_table_searching(RD_ViewState *vs)
{
  String8 cmd = rd_view_query_cmd();
  return vs->query_is_open && (str8_match(cmd, str8_lit("search"), 0) || str8_match(cmd, str8_lit("search_backwards"), 0));
}

// One find step, Next (1) or Previous (-1), noted for the wrap note.
internal void
uishell_table_find_step(UIShell_TableState *state, S32 dir)
{
  BinnacleAction a = {0};
  a.kind = dir > 0 ? BINNACLE_ACTION_FIND_NEXT : BINNACLE_ACTION_FIND_PREVIOUS;
  uishell_table_act(wheelhouse_table_grid(state->table), a);
  state->find_dir = dir;
  rd_request_frame();
}

// "Show only matching rows": the find text, matching as find does, becomes
// the rows' quick filter.
internal void
uishell_table_filter_from_find(UIShell_TableState *state, String8 text)
{
  state->filter_size = Min(text.size, sizeof(state->filter_buffer));
  // Cut on a character, not inside one.
  while(state->filter_size < text.size && state->filter_size > 0 && (text.str[state->filter_size] & 0xC0) == 0x80) { state->filter_size -= 1; }
  MemoryCopy(state->filter_buffer, text.str, state->filter_size);
  state->filter_cursor = state->filter_mark = txt_pt(1, state->filter_size+1);
  state->filter_case = state->find_case;
  state->filter_regex = state->find_regex;
  rd_request_frame();
}

// The table's part of its search row: the count, a note when a step wraps,
// matching case, regexes where the source takes them, the order steps go
// in, and Previous and Next.
internal void
uishell_table_query_extras(void *user_data)
{
  UIShell_TableState *state = (UIShell_TableState *)user_data;
  if(state->table == 0 || !uishell_table_searching(rd_view_state_from_view(uishell_regs()->view))) { return; }
  Temp scratch = scratch_begin(0, 0);
  // The buttons are for the mouse: Enter and Escape stay the field's.
  UI_PrefWidth(ui_text_dim(10, 1)) RD_Font(RD_FontSlot_Main) UI_Focus(UI_FocusKind_Off)
  {
    if(!(state->find_support & BINNACLE_FIND))
    {
      UI_TagF("weak") ui_labelf("This table has no find");
    }
    else
    {
      WheelhouseTableFind find = wheelhouse_table_find(state->table);
      String8 count = uishell_table_find_count(scratch.arena, find, state->find_current);
      ui_spacer(ui_em(0.5f, 1.f));
      if(count.size != 0)
      {
        if(find.total == 0 && !find.partial) UI_TagF("bad") { ui_label(count); }
        else UI_TagF("weak") { ui_label(count); }
      }
      if(find.open && find.stepped && find.wrapped)
      {
        UI_TagF("weak") ui_label(state->find_dir < 0 ? str8_lit("Wrapped to the end") : str8_lit("Wrapped to the start"));
      }
      ui_spacer(ui_em(0.5f, 1.f));
      UI_TagF(state->find_case ? "pop" : "")
      {
        UI_Signal sig = ui_buttonf("Aa###find_case");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Match case"); }
        if(ui_clicked(sig)) { state->find_case = !state->find_case; rd_request_frame(); }
      }
      if(state->find_support & BINNACLE_FIND_REGEX) UI_TagF(state->find_regex ? "pop" : "")
      {
        UI_Signal sig = ui_buttonf(".*###find_regex");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Use regular expression"); }
        if(ui_clicked(sig)) { state->find_regex = !state->find_regex; rd_request_frame(); }
      }
      {
        UI_Signal sig = ui_buttonf("%s###find_by", state->find_by_cols ? "By columns" : "By rows");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("The order find steps in"); }
        if(ui_clicked(sig)) { state->find_by_cols = !state->find_by_cols; rd_request_frame(); }
      }
      if(state->filter_support & BINNACLE_QUICK_FILTER)
      {
        UI_Signal sig = ui_buttonf("Filter###find_filter");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Show only matching rows"); }
        if(ui_clicked(sig)) { uishell_table_filter_from_find(state, rd_view_query_input()); }
      }
      RD_Font(RD_FontSlot_Icons)
      {
        UI_Signal previous = ui_buttonf("%S###find_previous", rd_icon_kind_text_table[RD_IconKind_UpArrow]);
        if(ui_hovering(previous)) UI_Tooltip RD_Font(RD_FontSlot_Main) { ui_labelf("Previous match (Shift+Enter)"); }
        if(ui_clicked(previous)) { uishell_table_find_step(state, -1); }
        UI_Signal next = ui_buttonf("%S###find_next", rd_icon_kind_text_table[RD_IconKind_DownArrow]);
        if(ui_hovering(next)) UI_Tooltip RD_Font(RD_FontSlot_Main) { ui_labelf("Next match (Enter)"); }
        if(ui_clicked(next)) { uishell_table_find_step(state, 1); }
      }
      ui_spacer(ui_em(0.5f, 1.f));
    }
  }
  scratch_end(scratch);
}

// What a table View's tab says in place of its expression: a described
// table's title, else its name as words, not its link (#577); a canned table's
// own name.
internal String8
uishell_table_title(Arena *arena, String8 expr)
{
  String8 titled = uishell_table_text(wheelhouse_tables_provider_title(uishell_table_provider(expr), (WheelhouseText){expr.str, expr.size}));
  if(titled.size) { return push_str8_copy(arena, titled); }
  U64 cap = expr.size;
  U8 *out = push_array_no_zero(arena, U8, cap);
  U64 size = wheelhouse_table_title((WheelhouseText){expr.str, expr.size}, out, cap);
  return str8(out, size);
}

// Shows the table `link` names in a new workspace called what the table is.
internal void
uishell_table_open_workspace(CFG_Node *window, String8 link)
{
  if(window == &cfg_nil_node || link.size == 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *workspace = uishell_new_workspace_in(window, uishell_table_title(scratch.arena, link), str8_zero(), str8_zero());
  if(workspace != &cfg_nil_node)
  {
    RD_PanelOwner owner = uishell_store_owner(workspace);
    RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, owner);
    RD_PanelID panel = rd_arrangement_clear(a);
    rd_new_view_tab(a, panel, str8_lit("table"), link);
    rd_arrangement_set(a);
    rd_panel_focus_mark(rd_panel_address(owner, panel));
  }
  scratch_end(scratch);
}

// What the filter bar says of the rows: "1,204 of 5,001" while a filter
// leaves some out, else "5,001 rows".
internal String8
uishell_table_row_count(Arena *arena, U64 count, B32 has_total, U64 total)
{
  String8 shown = str8_from_u64(arena, count, 10, 0, ',');
  if(has_total && total != count)
  {
    return push_str8f(arena, "%S of %S", shown, str8_from_u64(arena, total, 10, 0, ','));
  }
  return push_str8f(arena, "%S %s", shown, count == 1 ? "row" : "rows");
}

internal void uishell_table_menu_open(UIShell_TableState *state, U64 key, UI_Key anchor, Vec2F32 off);

// Chip index's id, as of the last wheelhouse_table_chips: what it names, and
// how many before it name the same. A click lands on the chip drawn where it
// was, not on whichever chip has moved into that place.
internal U64
uishell_table_chip_id(WheelhouseTable *table, size_t index)
{
  String8 text = uishell_table_text(wheelhouse_table_chip(table, index).text);
  U64 same = 0;
  for(size_t i = 0; i < index; i += 1)
  {
    if(str8_match(uishell_table_text(wheelhouse_table_chip(table, i).text), text, 0)) { same += 1; }
  }
  return u64_hash_from_seed_str8(same, text);
}

// The filter bar (#535), where the rows take a quick filter: its field,
// matching case, regexes where the source takes them, a clear button while
// there is text, "Not applied" while the source leaves the filter out, and
// the count. Escape in the field clears it, or with nothing to clear hands
// the keys back to the Grid, as Enter does.
internal void
uishell_table_filter_bar(UIShell_TableState *state, F32 width, F32 height)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *bar;
  UI_PrefWidth(ui_px(width, 1)) UI_PrefHeight(ui_px(height, 1)) UI_ChildLayoutAxis(Axis2_X)
  {
    bar = ui_build_box_from_string(UI_BoxFlag_DrawSideBottom, str8_lit("table_filter_bar"));
  }
  UI_Parent(bar) UI_PrefHeight(ui_pct(1, 1)) RD_Font(RD_FontSlot_Main)
  {
    ui_spacer(ui_em(0.5f, 1.f));
    UI_Focus(state->filter_focused ? UI_FocusKind_On : UI_FocusKind_Off)
    {
      if(ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Cancel))
      {
        if(state->filter_size != 0) { state->filter_size = 0; state->filter_cursor = state->filter_mark = txt_pt(1, 1); }
        else { state->filter_focused = 0; }
      }
      if(ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Accept)) { state->filter_focused = 0; }
      RD_CellParams params = {0};
      params.flags = RD_CellFlag_Border;
      params.cursor = &state->filter_cursor;
      params.mark = &state->filter_mark;
      params.edit_buffer = state->filter_buffer;
      params.edit_buffer_size = sizeof(state->filter_buffer);
      params.edit_string_size_out = &state->filter_size;
      params.pre_edit_value = str8(state->filter_buffer, state->filter_size);
      // Empty, it says what it is for.
      if(state->filter_size == 0) UI_TagF("weak")
      {
        DR_FStrParams fparams = {ui_top_font(), ui_top_text_raster_flags(), ui_color_from_name(str8_lit("text")), ui_top_font_size()};
        dr_fstrs_push_new(scratch.arena, &params.value_fstrs, &fparams, str8_lit("Filter rows…"));
      }
      UI_Signal sig;
      UI_PrefWidth(ui_em(20, 1)) { sig = rd_cellf(&params, "###table_filter"); }
      if(ui_pressed(sig))
      {
        state->filter_focused = 1;
        uishell_cmd("focus_panel");
      }
    }
    // The buttons are for the mouse: Enter and Escape stay the field's.
    UI_PrefWidth(ui_text_dim(10, 1)) UI_Focus(UI_FocusKind_Off)
    {
      UI_TagF(state->filter_case ? "pop" : "")
      {
        UI_Signal sig = ui_buttonf("Aa###filter_case");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Match case"); }
        if(ui_clicked(sig)) { state->filter_case = !state->filter_case; rd_request_frame(); }
      }
      if(state->filter_support & BINNACLE_QUICK_FILTER_REGEX) UI_TagF(state->filter_regex ? "pop" : "")
      {
        UI_Signal sig = ui_buttonf(".*###filter_regex");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Use regular expression"); }
        if(ui_clicked(sig)) { state->filter_regex = !state->filter_regex; rd_request_frame(); }
      }
      if(state->filter_size != 0) RD_Font(RD_FontSlot_Icons)
      {
        UI_Signal sig = ui_buttonf("%S###filter_clear", rd_icon_kind_text_table[RD_IconKind_X]);
        if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main) { ui_labelf("Clear filter"); }
        if(ui_clicked(sig))
        {
          state->filter_size = 0;
          state->filter_cursor = state->filter_mark = txt_pt(1, 1);
          state->filter_focused = 1;
          uishell_cmd("focus_panel");
          rd_request_frame();
        }
      }
      ui_spacer(ui_em(0.5f, 1.f));
      if(state->filter_rejected) UI_TagF("bad") { ui_labelf("Not applied"); }
      // A chip for each of the rows' conditions (#577): its text opens its
      // column's menu and its × removes it. One being added or removed is
      // drawn weak, one the source left out bad.
      size_t chips = wheelhouse_table_chips(state->table);
      for(size_t i = 0; i < chips; i += 1)
      {
        WheelhouseTableChip chip = wheelhouse_table_chip(state->table, i);
        char *tag = chip.state == BINNACLE_CONDITION_NOT_APPLIED ? "bad" : chip.state == BINNACLE_CONDITION_APPLIED ? "pop" : "weak";
        UI_TagF(tag)
        {
          String8 text = push_str8_copy(scratch.arena, uishell_table_text(chip.text));
          U64 id = uishell_table_chip_id(state->table, i);
          UI_Signal sig = ui_buttonf("%S###table_chip_%I64x", text, id);
          if(ui_hovering(sig)) UI_Tooltip
          {
            ui_label(chip.state == BINNACLE_CONDITION_NOT_APPLIED ? str8_lit("Not applied") :
                     chip.state == BINNACLE_CONDITION_ADDING ? str8_lit("Being applied") :
                     chip.state == BINNACLE_CONDITION_REMOVING ? str8_lit("Being removed") : str8_lit("Edit this column's filter"));
          }
          if(ui_clicked(sig)) { uishell_table_menu_open(state, chip.key, sig.box->key, v2f32(0, dim_2f32(sig.box->rect).y)); }
          RD_Font(RD_FontSlot_Icons)
          {
            UI_Signal x = ui_buttonf("%S###table_chip_x_%I64x", rd_icon_kind_text_table[RD_IconKind_X], id);
            if(ui_hovering(x)) UI_Tooltip RD_Font(RD_FontSlot_Main) { ui_labelf("Remove this condition"); }
            if(ui_clicked(x)) { wheelhouse_table_remove_chip(state->table, i); rd_request_frame(); }
          }
        }
        ui_spacer(ui_em(0.25f, 1.f));
      }
      UI_TagF("weak") ui_label(uishell_table_row_count(scratch.arena, state->rows_count, state->rows_has_total, state->rows_total));
    }
  }
  scratch_end(scratch);
}

// Puts text in field, cut on a character, with the cursor at its end.
internal void
uishell_table_field_set(UIShell_TableField *field, String8 text)
{
  field->size = Min(text.size, sizeof(field->buffer));
  while(field->size < text.size && field->size > 0 && (text.str[field->size] & 0xC0) == 0x80) { field->size -= 1; }
  MemoryCopy(field->buffer, text.str, field->size);
  field->cursor = field->mark = txt_pt(1, field->size+1);
}

internal String8
uishell_table_field_text(UIShell_TableField *field)
{
  return str8(field->buffer, field->size);
}

internal UI_Key
uishell_table_menu_key(UIShell_TableState *state)
{
  return ui_key_from_stringf(ui_key_zero(), "table_column_menu_%p", state);
}

// What the column menu last showed of its Text condition and comparison.
internal U64
uishell_table_menu_text_hash(WheelhouseTableMenu *m)
{
  return u64_hash_from_seed_str8(m->not | m->case_sensitive<<1 | m->regex<<2, uishell_table_text(m->text));
}

internal U64
uishell_table_menu_compare_hash(WheelhouseTableMenu *m)
{
  return u64_hash_from_seed_str8(u64_hash_from_seed_str8(m->step, uishell_table_text(m->low)), uishell_table_text(m->high));
}

// Takes the menu's conditions into its rows where they changed since it
// last showed them (all of them, with force): a change made elsewhere. What
// the rows asked for is what it last showed, so typing isn't undone, even
// while a field holds no value the condition can take.
internal void
uishell_table_menu_adopt(UIShell_TableState *state, WheelhouseTableMenu *m, B32 force)
{
  U64 text_hash = uishell_table_menu_text_hash(m);
  if(force || text_hash != state->menu_seen_text)
  {
    uishell_table_field_set(&state->menu_text, uishell_table_text(m->text));
    state->menu_not = m->not;
    state->menu_case = m->case_sensitive;
    state->menu_regex = m->regex;
    state->menu_seen_text = text_hash;
  }
  U64 compare_hash = uishell_table_menu_compare_hash(m);
  if(force || compare_hash != state->menu_seen_compare)
  {
    state->menu_step = m->step;
    uishell_table_field_set(&state->menu_low, uishell_table_text(m->low));
    uishell_table_field_set(&state->menu_high, uishell_table_text(m->high));
    state->menu_seen_compare = compare_hash;
  }
}

// Opens the column menu on the column with key, if it takes conditions,
// hung from anchor's corner at off.
internal void
uishell_table_menu_open(UIShell_TableState *state, U64 key, UI_Key anchor, Vec2F32 off)
{
  if(!wheelhouse_table_menu_open(state->table, key)) { return; }
  state->menu_open = 1;
  state->menu_shown = 0;
  state->menu_key = key;
  state->menu_field = UIShell_TableMenuField_None;
  uishell_table_field_set(&state->menu_search, str8_zero());
  state->menu_scroll = ui_scroll_pt(0, 0);
  WheelhouseTableMenu m = wheelhouse_table_menu(state->table);
  uishell_table_menu_adopt(state, &m, 1);
  ui_ctx_menu_open(uishell_table_menu_key(state), anchor, off);
  rd_request_frame();
}

internal void
uishell_table_menu_close(UIShell_TableState *state)
{
  if(state->menu_open && state->table) { wheelhouse_table_menu_close(state->table); }
  state->menu_open = 0;
  state->menu_field = UIShell_TableMenuField_None;
}

// One of the menu's fields, edited in place, with a placeholder while
// empty; a press gives it the keys. 1 when its text changed.
internal B32
uishell_table_menu_field(UIShell_TableState *state, UIShell_TableField *field, UIShell_TableMenuField which, String8 placeholder, String8 id)
{
  Temp scratch = scratch_begin(0, 0);
  U64 hash = u64_hash_from_str8(uishell_table_field_text(field));
  UI_Focus(state->menu_field == which ? UI_FocusKind_On : UI_FocusKind_Off)
  {
    RD_CellParams params = {0};
    params.flags = RD_CellFlag_Border;
    params.cursor = &field->cursor;
    params.mark = &field->mark;
    params.edit_buffer = field->buffer;
    params.edit_buffer_size = sizeof(field->buffer);
    params.edit_string_size_out = &field->size;
    params.pre_edit_value = uishell_table_field_text(field);
    if(field->size == 0) UI_TagF("weak")
    {
      DR_FStrParams fparams = {ui_top_font(), ui_top_text_raster_flags(), ui_color_from_name(str8_lit("text")), ui_top_font_size()};
      dr_fstrs_push_new(scratch.arena, &params.value_fstrs, &fparams, placeholder);
    }
    UI_Signal sig = rd_cellf(&params, "%S", id);
    if(ui_pressed(sig)) { state->menu_field = which; }
  }
  scratch_end(scratch);
  return u64_hash_from_str8(uishell_table_field_text(field)) != hash;
}

// The comparison row's steps as its buttons say them; their tooltips say
// them in full (wheelhouse_table_compare_step).
read_only global char *uishell_table_compare_marks[WHEELHOUSE_TABLE_COMPARE_STEPS] = {"Any", "=", "≠", "<", "≤", ">", "≥", "Between"};

// The column menu (#577), as binnacle's web menu has it: the column's Text
// condition ("Contains" or "Does not contain", matching case, regexes where
// the column takes them), its comparison where it compares numbers or dates,
// and the checklist of its values with counts, "(null)" first, searched
// and narrowed by the other columns' filters; then Clear and Close. Each
// change asks for its conditions at once, written by binnacle's rules.
internal void
uishell_table_menu(UIShell_TableState *state)
{
  WheelhouseTable *t = state->table;
  WheelhouseTableMenu m = wheelhouse_table_menu(t);
  if(!m.open) { uishell_table_menu_close(state); return; }
  uishell_table_menu_adopt(state, &m, 0);
  B32 text_changed = 0, compare_changed = 0, changed = 0, close = 0;
  F32 em = ui_top_font_size();
  Temp scratch = scratch_begin(0, 0);
  UI_CtxMenu(uishell_table_menu_key(state)) RD_Font(RD_FontSlot_Main) UI_PrefWidth(ui_em(24, 1)) UI_PrefHeight(ui_em(2, 1))
  {
    String8 name = push_str8_copy(scratch.arena, uishell_table_text(wheelhouse_table_header(t, BINNACLE_COLS, m.key, 0)));
    UI_Row UI_PrefWidth(ui_text_dim(10, 1))
    {
      UI_TagF("weak") ui_labelf("Filter");
      ui_label(name);
    }
    if(m.takes_text) UI_Row
    {
      UI_PrefWidth(ui_text_dim(10, 1))
      {
        UI_Signal sig = ui_buttonf("%s###menu_not", state->menu_not ? "Does not contain" : "Contains");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Keep the rows that contain the text, or those that don't"); }
        if(ui_clicked(sig)) { state->menu_not = !state->menu_not; text_changed = 1; }
      }
      UI_PrefWidth(ui_pct(1, 0))
      {
        String8 placeholder = m.text_regex ? str8_lit("Text or regex") : str8_lit("Text");
        text_changed |= uishell_table_menu_field(state, &state->menu_text, UIShell_TableMenuField_Text, placeholder, str8_lit("###menu_text"));
      }
      UI_PrefWidth(ui_text_dim(10, 1)) UI_Focus(UI_FocusKind_Off)
      {
        UI_TagF(state->menu_case ? "pop" : "")
        {
          UI_Signal sig = ui_buttonf("Aa###menu_case");
          if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Match case"); }
          if(ui_clicked(sig)) { state->menu_case = !state->menu_case; text_changed = 1; }
        }
        if(m.text_regex) UI_TagF(state->menu_regex ? "pop" : "")
        {
          UI_Signal sig = ui_buttonf(".*###menu_regex");
          if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Use regular expression"); }
          if(ui_clicked(sig)) { state->menu_regex = !state->menu_regex; text_changed = 1; }
        }
      }
    }
    if(m.compared != WHEELHOUSE_TABLE_COMPARE_NONE)
    {
      UI_Row UI_PrefWidth(ui_text_dim(10, 1)) UI_Focus(UI_FocusKind_Off)
      {
        for(U32 step = 0; step < WHEELHOUSE_TABLE_COMPARE_STEPS; step += 1) UI_TagF(state->menu_step == step ? "pop" : "")
        {
          UI_Signal sig = ui_buttonf("%s###menu_step_%u", uishell_table_compare_marks[step], step);
          if(ui_hovering(sig)) UI_Tooltip { ui_label(uishell_table_text(wheelhouse_table_compare_step(step))); }
          if(ui_clicked(sig) && state->menu_step != step)
          {
            state->menu_step = step;
            compare_changed = 1;
            if(step != 0) { state->menu_field = UIShell_TableMenuField_Low; }
          }
        }
      }
      if(state->menu_step != 0) UI_Row
      {
        String8 placeholder = m.compared == WHEELHOUSE_TABLE_COMPARE_DATES ? str8_lit("YYYY-MM-DD") : str8_lit("Number");
        UI_PrefWidth(ui_pct(1, 0))
        {
          compare_changed |= uishell_table_menu_field(state, &state->menu_low, UIShell_TableMenuField_Low, placeholder, str8_lit("###menu_low"));
        }
        if(state->menu_step == WHEELHOUSE_TABLE_COMPARE_BETWEEN)
        {
          UI_PrefWidth(ui_text_dim(10, 1)) UI_TagF("weak") ui_labelf("and");
          UI_PrefWidth(ui_pct(1, 0))
          {
            compare_changed |= uishell_table_menu_field(state, &state->menu_high, UIShell_TableMenuField_High, placeholder, str8_lit("###menu_high"));
          }
        }
      }
    }
    if(m.one_of)
    {
      UI_Row UI_PrefWidth(ui_pct(1, 0))
      {
        if(uishell_table_menu_field(state, &state->menu_search, UIShell_TableMenuField_Search, str8_lit("Search values"), str8_lit("###menu_search")))
        {
          String8 search = uishell_table_field_text(&state->menu_search);
          wheelhouse_table_menu_search(t, (WheelhouseText){search.str, search.size});
          state->menu_scroll = ui_scroll_pt(0, 0);
          m = wheelhouse_table_menu(t);
        }
      }
      if(!m.listed)
      {
        UI_TagF("weak") ui_labelf("Loading values…");
      }
      else
      {
        // The head, then each value: ticked or not, those a Text condition
        // rejects dimmed, each with its count.
        String8 search = uishell_table_field_text(&state->menu_search);
        F32 row_h = em*1.8f;
        S64 rows = 1 + (S64)m.value_count;
        UI_ScrollListParams list = {0};
        list.dim_px = v2f32(em*24, row_h*Min(rows, 8));
        list.row_height_px = row_h;
        list.item_range = r1s64(0, rows);
        Rng1S64 visible = {0};
        UI_ScrollList(&list, &state->menu_scroll, 0, 0, &visible, 0)
        {
          for(S64 row = visible.min; row < visible.max; row += 1)
          {
            String8 label;
            B32 ticked, excluded = 0, has_count = 0;
            U64 count = 0;
            if(row == 0)
            {
              label = search.size == 0 ? str8_lit("(Select all)") : push_str8f(scratch.arena, "(Select all matching \"%S\")", search);
              ticked = m.head_ticked;
            }
            else
            {
              WheelhouseTableMenuValue v = wheelhouse_table_menu_value(t, (size_t)(row-1));
              label = push_str8_copy(scratch.arena, uishell_table_text(v.label));
              ticked = v.ticked;
              excluded = v.excluded;
              has_count = v.has_count;
              count = v.count;
            }
            UI_Box *item;
            UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_px(row_h, 1)) UI_ChildLayoutAxis(Axis2_X)
            {
              item = ui_build_box_from_stringf((excluded ? UI_BoxFlag_Disabled : UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects),
                                               "###menu_value_%I64d", row);
            }
            UI_Parent(item) UI_PrefHeight(ui_pct(1, 1)) UI_TagF(excluded ? "weak" : "")
            {
              UI_PrefWidth(ui_em(1.8f, 1)) RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center)
              {
                ui_label(rd_icon_kind_text_table[ticked ? RD_IconKind_CheckFilled : RD_IconKind_CheckHollow]);
              }
              UI_PrefWidth(ui_pct(1, 0)) ui_label(label);
              if(has_count) UI_PrefWidth(ui_text_dim(10, 1)) UI_TagF("weak")
              {
                ui_label(str8_from_u64(scratch.arena, count, 10, 0, ','));
              }
            }
            if(!excluded && ui_clicked(ui_signal_from_box(item)))
            {
              wheelhouse_table_menu_tick(t, (size_t)row);
              changed = 1;
            }
          }
        }
        if(m.partial) UI_TagF("weak") { ui_labelf("Only the first values are listed"); }
        if(m.narrowed) UI_TagF("weak") { ui_labelf("Narrowed by the other filters"); }
      }
    }
    UI_Row UI_PrefWidth(ui_text_dim(10, 1)) UI_Focus(UI_FocusKind_Off)
    {
      UI_Flags(m.filtered ? 0 : UI_BoxFlag_Disabled)
      {
        UI_Signal sig = ui_buttonf("Clear###menu_clear");
        if(ui_hovering(sig)) UI_Tooltip { ui_labelf("Remove this column's conditions"); }
        if(m.filtered && ui_clicked(sig))
        {
          // The fields show what's left: none.
          wheelhouse_table_menu_clear(t);
          WheelhouseTableMenu cleared = wheelhouse_table_menu(t);
          uishell_table_menu_adopt(state, &cleared, 1);
          changed = 1;
        }
      }
      ui_spacer(ui_pct(1, 0));
      if(ui_clicked(ui_buttonf("Close###menu_close"))) { close = 1; }
    }
    // Enter keeps the conditions and closes the menu, as Escape does.
    if(state->menu_field != UIShell_TableMenuField_None && ui_slot_press(UI_EventActionSlot_Accept)) { close = 1; }
  }
  if(text_changed)
  {
    String8 text = uishell_table_field_text(&state->menu_text);
    wheelhouse_table_menu_set_text(t, (WheelhouseText){text.str, text.size}, state->menu_not, state->menu_case, state->menu_regex);
    changed = 1;
  }
  if(compare_changed)
  {
    String8 low = uishell_table_field_text(&state->menu_low), high = uishell_table_field_text(&state->menu_high);
    wheelhouse_table_menu_set_compare(t, state->menu_step, (WheelhouseText){low.str, low.size}, (WheelhouseText){high.str, high.size});
    changed = 1;
  }
  if(changed)
  {
    // What was asked for is what the menu shows from here: not a change to
    // take in.
    m = wheelhouse_table_menu(t);
    state->menu_seen_text = uishell_table_menu_text_hash(&m);
    state->menu_seen_compare = uishell_table_menu_compare_hash(&m);
    rd_request_frame();
  }
  if(close)
  {
    ui_ctx_menu_close();
    uishell_table_menu_close(state);
  }
  scratch_end(scratch);
}

WH_VIEW_UI_FUNCTION_DEF(table)
{
  Temp scratch = scratch_begin(0, 0);
  Rng2F32 rect = ctx->rect;
  UIShell_TableState *state = wh_view_state(ctx, UIShell_TableState);
  CFG_Node *view = rd_cfg_from_view(ctx->settings.view);
  String8 name = str8_skip_chop_whitespace(rd_expr_from_cfg(view));
  F32 line = ui_top_font_size()*1.6f;
  // A font that measures nothing still gives columns a width.
  F32 digit = Max(fnt_dim_from_tag_size_string(ui_top_font(), ui_top_font_size(), 0, 0, str8_lit("0")).x, 1.f);

  // The table follows the View's expression: open, reopen or close.
  if(state->table && !str8_match(name, str8(state->name, state->name_size), 0))
  {
    uishell_table_close(state);
  }
  RD_ViewState *vs = rd_view_state_from_view(ctx->settings.view);
  vs->release_user_data = uishell_table_release;
  vs->query_extras = uishell_table_query_extras;
  if(!state->table && name.size != 0 && name.size <= sizeof(state->name) &&
     !str8_match(name, str8(state->failed, state->failed_size), 0))
  {
    state->abi_mismatch = binnacle_abi_version() != BINNACLE_ABI_VERSION;
    if(!state->abi_mismatch)
    {
      state->table = uishell_table_open(name, line, digit);
      String8 selected = wh_view_setting(ctx, str8_lit("selected"));
      if(state->table && selected.size) { wheelhouse_table_select(state->table, (WheelhouseText){selected.str, selected.size}); }
      state->line = line;
      state->digit = digit;
      MemoryCopy(state->name, name.str, name.size);
      state->name_size = name.size;
    }
    if(!state->table && !uishell_table_waits(name))
    {
      MemoryCopy(state->failed, name.str, name.size);
      state->failed_size = name.size;
    }
  }

  if(!state->table && !state->abi_mismatch && uishell_table_waits(name) && uishell_table_page_link(name))
  {
    uishell_table_page_waiting(ctx, state, name);
    scratch_end(scratch);
    return;
  }
  if(state->table && wheelhouse_table_is_page(state->table))
  {
    uishell_table_page(ctx, state, line);
    scratch_end(scratch);
    return;
  }

  Vec2F32 dim = dim_2f32(rect);
  UI_Box *root;
  UI_FixedWidth(dim.x) UI_FixedHeight(dim.y) UI_ChildLayoutAxis(Axis2_Y)
  {
    root = ui_build_box_from_string(0, str8_lit("table_view"));
  }
  if(!state->table)
  {
    // No table yet: choosing one opens it in a tab of its own.
    UI_Parent(root) UI_PrefHeight(ui_em(2.f, 1)) UI_PrefWidth(ui_em(16, 1))
    {
      if(state->abi_mismatch)
      {
        ui_labelf("binnacle ABI %u is required; this library has ABI %u", BINNACLE_ABI_VERSION, binnacle_abi_version());
      }
      else if(uishell_table_waits(name))
      {
        ui_labelf("Connecting…");
        scratch_end(scratch);
        return;
      }
      else if(name.size != 0)
      {
        ui_labelf("No table named \"%S\"", name);
      }
      if(ui_clicked(ui_buttonf("Open Table…"))) { uishell_cmd("run_command", .cmd_name = str8_lit("open_table")); }
    }
    scratch_end(scratch);
    return;
  }

  if(line != state->line || digit != state->digit)
  {
    wheelhouse_table_set_metrics(state->table, line, digit);
    state->line = line;
    state->digit = digit;
  }

  BinnacleGrid *grid = wheelhouse_table_grid(state->table);
  // Find follows the View's search row: its text, with the row's toggles, is
  // the Find Query while it is open, and closing it closes find. Enter (the
  // search command), F3 and the row's buttons step; Shift+Enter, Shift+F3
  // and Cmd+F3 step back.
  B32 finding = uishell_table_searching(vs) && (state->find_support & BINNACLE_FIND);
  String8 find_text = finding ? rd_view_query_input() : str8_zero();
  if(find_text.size != 0)
  {
    BinnacleFindQuery query = {0};
    query.query.text = (BinnacleText){find_text.str, find_text.size};
    query.query.flags = (state->find_case ? BINNACLE_TEXT_CASE_SENSITIVE : 0) |
                        (state->find_regex && (state->find_support & BINNACLE_FIND_REGEX) ? BINNACLE_TEXT_REGEX : 0);
    query.by = state->find_by_cols ? BINNACLE_COLS : BINNACLE_ROWS;
    binnacle_grid_set_find(grid, &query);
  }
  else
  {
    binnacle_grid_set_find(grid, 0);
  }
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    if(str8_match(cmd->name, str8_lit("search"), 0) || str8_match(cmd->name, str8_lit("find_next"), 0))
    {
      uishell_table_find_step(state, 1);
    }
    else if(str8_match(cmd->name, str8_lit("search_backwards"), 0) || str8_match(cmd->name, str8_lit("find_prev"), 0))
    {
      uishell_table_find_step(state, -1);
    }
  }
  // The filter bar's text, with its toggles, is the rows' quick filter.
  // It has the keys until the Grid or the search row takes them.
  B32 row_focused = vs->query_is_open && !vs->contents_are_focused;
  if(row_focused) { state->filter_focused = 0; }
  F32 bar_h = 0;
  B32 list = wheelhouse_table_is_list(state->table) != 0;
  if(list) { bar_h = uishell_table_tabs(state, root, dim.x); }
  else if(state->filter_support & BINNACLE_QUICK_FILTER)
  {
    bar_h = line;
    UI_Parent(root) { uishell_table_filter_bar(state, dim.x, bar_h); }
    BinnacleTextQuery quick = {0};
    quick.text = (BinnacleText){state->filter_buffer, state->filter_size};
    quick.flags = (state->filter_case ? BINNACLE_TEXT_CASE_SENSITIVE : 0) |
                  (state->filter_regex && (state->filter_support & BINNACLE_QUICK_FILTER_REGEX) ? BINNACLE_TEXT_REGEX : 0);
    quick.searched = BINNACLE_SEARCHED_SHOWN;
    binnacle_grid_set_quick_filter(grid, BINNACLE_ROWS, &quick);
  }
  // A described table's state (connecting, loading, retrying, failed, partly shown)
  // takes a line above the Grid, as of the last frame.
  String8 status = push_str8_copy(scratch.arena, uishell_table_text(wheelhouse_table_status(state->table)));
  F32 status_h = status.size != 0 ? line : 0;
  if(list && bar_h != 0) UI_Parent(root) { ui_spacer(ui_px(bar_h, 1)); }
  if(status.size != 0) UI_Parent(root) UI_PrefWidth(ui_px(dim.x, 1)) UI_PrefHeight(ui_px(status_h, 1))
  {
    ui_label(status);
  }
  F32 top = bar_h + status_h;
  // The Grid in a scroll region, with either style's bars, as other Views
  // have. Its Thumbs are estimates in no units, so the bars take them as
  // they are, from the last Snapshot.
  UI_ScrollRegionParams params = ui_scroll_region_params(r2f32p(0, top, dim.x, Max(dim.y, top)),
                                                        UI_ScrollAxisPolicy_Auto, UI_ScrollAxisPolicy_Auto);
  params.content_dim_px = v2f32(state->content_px[Axis2_X], state->content_px[Axis2_Y]);
  // The Grid runs to the edge under reserved gutters, so its headers and
  // pinned items carry on beside a bar kept to what scrolls; an End Gap the
  // gutter's size keeps the last item clear of the bar.
  params.content_under_gutters = 1;
  UI_ScrollRegion region = ui_scroll_region_layout(params);
  UI_ScrollRegionThumbAxis axes[Axis2_COUNT] = {0};
  for EachEnumVal(Axis2, axis)
  {
    // The bar only compares activity for a change, so the count wraps: kept
    // to 16 bits, every bump stays a distinct F32.
    axes[axis] = (UI_ScrollRegionThumbAxis){state->thumb[axis], (F32)(state->scrolled & 0xffff),
                                            &state->thumb[axis].fraction, sizeof(state->thumb[axis].fraction),
                                            state->scrolling[axis]};
  }
  UI_ScrollRegionThumbSignal bars = ui_scroll_region_build_thumbs(root, ui_key_from_string(root->key, str8_lit("table_grid")), &region, axes,
                                                                  UI_BoxFlag_Clickable|UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise|UI_BoxFlag_Clip);
  UI_Box *box = bars.content_box;
  Vec2F32 grid_dim = dim_2f32(region.content);
  // However long a pinned caption, half the width scrolls.
  F32 min_scrolling = floor_f32(grid_dim.x/2);
  if(min_scrolling != state->min_scrolling)
  {
    state->min_scrolling = min_scrolling;
    binnacle_grid_set_min_scrolling(grid, BINNACLE_COLS, min_scrolling);
  }
  for EachEnumVal(Axis2, axis)
  {
    F32 gap = region.content.p1.v[axis] - region.viewport.p1.v[axis];
    if(gap != state->end_gap[axis])
    {
      state->end_gap[axis] = gap;
      binnacle_grid_set_end_gap(grid, axis == Axis2_Y ? BINNACLE_ROWS : BINNACLE_COLS, gap);
    }
  }

  // Each column that takes conditions has a caret at its header's end that
  // opens its menu, in the accent once the column is filtered. They take a
  // press before the Grid does, laid out as of the last frame, as the
  // Grid's input is.
  UI_Parent(box) RD_Font(RD_FontSlot_Icons) UI_Focus(UI_FocusKind_Off) UI_TextAlignment(UI_TextAlign_Center)
  {
    for(U32 i = 0; i < state->carets_count; i += 1)
    {
      UIShell_TableCaret *caret = &state->carets[i];
      B32 open = state->menu_open && state->menu_key == caret->key;
      Vec4F32 color = caret->filtered || open ? rd_accent_color() : ui_color_from_name(str8_lit("text"));
      if(!caret->filtered && !open) { color.w *= 0.45f; }
      ui_set_next_fixed_x(caret->rect.x0);
      ui_set_next_fixed_y(caret->rect.y0);
      ui_set_next_fixed_width(dim_2f32(caret->rect).x);
      ui_set_next_fixed_height(dim_2f32(caret->rect).y);
      ui_set_next_text_color(color);
      ui_set_next_hover_cursor(WM_Cursor_HandPoint);
      UI_Box *caret_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects, "###table_caret_%I64u", caret->key);
      ui_box_equip_display_string(caret_box, rd_icon_kind_text_table[RD_IconKind_DownCaret]);
      UI_Signal caret_sig = ui_signal_from_box(caret_box);
      if(ui_hovering(caret_sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
      {
        ui_labelf(caret->filtered ? "Filtered: edit the filter (Alt+Down)" : "Filter this column (Alt+Down)");
      }
      if(ui_clicked(caret_sig)) { uishell_table_menu_open(state, caret->key, box->key, v2f32(caret->rect.x0, caret->rect.y1)); }
    }
  }

  // Input from this frame, against last frame's layout.
  UI_Signal sig = ui_signal_from_box(box);
  Vec2F32 mouse = sub_2f32(ui_mouse(), box->rect.p0);
  U32 mods = uishell_table_mods(wm_get_modifiers());
  B32 inside = ui_hovering(sig) || ui_dragging(sig);
  B32 clicked_row = 0;
  if(ui_pressed(sig))
  {
    uishell_cmd("focus_panel");
    state->filter_focused = 0;
    clicked_row = mouse.y >= state->scrolling[Axis2_Y].min && mouse.y < state->scrolling[Axis2_Y].max;
    if(clicked_row) { wheelhouse_table_choose(state->table); }
    BinnaclePointerEvent e = {BINNACLE_POINTER_DOWN, mouse.x, mouse.y, BINNACLE_BUTTON_PRIMARY, mods, ui_double_clicked(sig) ? 2u : 1u};
    binnacle_grid_pointer(grid, e);
  }
  else if(inside && (!state->pointer_inside || mouse.x != state->last_pointer.x || mouse.y != state->last_pointer.y))
  {
    BinnaclePointerEvent e = {BINNACLE_POINTER_MOVE, mouse.x, mouse.y, BINNACLE_BUTTON_PRIMARY, mods, 0};
    binnacle_grid_pointer(grid, e);
  }
  else if(!inside && state->pointer_inside)
  {
    // The pointer left: binnacle has no leave event, so a move outside the
    // viewport clears what it was hovering.
    BinnaclePointerEvent e = {BINNACLE_POINTER_MOVE, -1.f, -1.f, BINNACLE_BUTTON_PRIMARY, mods, 0};
    binnacle_grid_pointer(grid, e);
  }
  if(ui_released(sig))
  {
    BinnaclePointerEvent e = {BINNACLE_POINTER_UP, mouse.x, mouse.y, BINNACLE_BUTTON_PRIMARY, mods, 0};
    binnacle_grid_pointer(grid, e);
  }
  state->last_pointer = mouse;
  state->pointer_inside = inside;
  if(sig.scroll_px.x != 0 || sig.scroll_px.y != 0 || sig.scroll.x != 0 || sig.scroll.y != 0)
  {
    BinnacleAction a = {0};
    a.kind = BINNACLE_ACTION_SCROLL;
    a.args.scroll = (BinnacleScroll){sig.scroll_px.x + sig.scroll.x*line*3, sig.scroll_px.y + sig.scroll.y*line*3};
    uishell_table_act(grid, a);
  }
  // The bars: a drag puts the thumb at its fraction, an arrow scrolls an
  // item and the track a page.
  for EachEnumVal(Axis2, axis)
  {
    UI_ScrollBarSignal bar = bars.bar[axis];
    U32 binnacle_axis = axis == Axis2_Y ? BINNACLE_ROWS : BINNACLE_COLS;
    BinnacleAction a = {0};
    if(bar.kind != UI_ScrollBarActionKind_Drag) { state->dragged_to[axis] = -1; }
    else if(bar.drag_moved)
    {
      F64 origin = 0;
      if(bar.drag_origin != 0) { MemoryCopy(&origin, bar.drag_origin, sizeof(origin)); }
      F64 fraction = Clamp(0.0, origin + bar.drag_pct, 1.0);
      if(fraction != state->dragged_to[axis])
      {
        state->dragged_to[axis] = fraction;
        a.kind = BINNACLE_ACTION_SCROLL_TO;
        a.args.scroll_to = (BinnacleScrollTo){binnacle_axis, fraction};
        uishell_table_act(grid, a);
      }
    }
    if(bar.step != 0 && bar.page)
    {
      F32 page = bar.step*state->page_px[axis];
      a.kind = BINNACLE_ACTION_SCROLL;
      a.args.scroll = axis == Axis2_Y ? (BinnacleScroll){0, page} : (BinnacleScroll){page, 0};
      uishell_table_act(grid, a);
    }
    else if(bar.step != 0)
    {
      a.kind = BINNACLE_ACTION_SCROLL_BY;
      a.args.scroll_by = (BinnacleScrollBy){binnacle_axis, bar.step};
      uishell_table_act(grid, a);
    }
  }
  // Keys go to the Grid unless its query row has them (Enter there steps
  // find, and Escape closes it) or its filter bar does.
  UI_Focus(UI_FocusKind_On) if(ui_is_focus_active() && !row_focused && !state->filter_focused && !state->menu_open)
  {
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      // Alt+Down opens the focused column's menu, as on the web.
      B32 alt_down = (evt->modifiers & (WM_Modifier_Alt|WM_Modifier_Shift|WM_Modifier_Ctrl|WM_Modifier_Super)) == WM_Modifier_Alt &&
                     ((evt->kind == UI_EventKind_Press && evt->key == WM_Key_Down) ||
                      (evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y > 0 && evt->delta_2s32.x == 0));
      if(alt_down)
      {
        if(evt->kind == UI_EventKind_Press && state->focus_col_has)
        {
          uishell_table_menu_open(state, state->focus_col_key, box->key, state->focus_col_at);
        }
        ui_eat_event(evt);
        continue;
      }
      // Enter goes on into the View that follows this one, if any does.
      if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Accept || evt->key == WM_Key_Return) && evt->modifiers == 0)
      {
        wheelhouse_table_choose(state->table);
        if(uishell_follow_enter(ctx->settings.view)) { ui_eat_event(evt); continue; }
      }
      if((list && uishell_table_tab_key(state, evt)) || uishell_table_key(grid, evt)) { ui_eat_event(evt); }
    }
  }

  // The frame: the core answers and fills, then the Grid lays out.
  U64 now = now_time_us();
  if(str8_match(name, uishell_table_subjects, 0)) { wheelhouse_table_sync_subjects(state->table, uishell_table_core()); }
  uishell_table_prepare(ctx->settings.view, state->table);
  U64 wake = wheelhouse_table_frame(state->table, grid_dim.x, grid_dim.y, now);
  state->frame = rd_state->frame_index;
  uishell_table_report(ctx->settings.view, state->table);
  if(clicked_row) { uishell_follow_clicked(ctx->settings.view); }
  WheelhouseText copied = wheelhouse_table_take_copy(state->table);
  if(copied.data != 0) { wm_set_clipboard_text(uishell_table_text(copied)); }
  // What came this frame can change the status line laid out above.
  if(!str8_match(status, uishell_table_text(wheelhouse_table_status(state->table)), 0)) { rd_request_frame(); }
  UIShell_TableDraw *draw = push_array(ui_build_arena(), UIShell_TableDraw, 1);
  draw->table = state->table;
  state->cell_text = uishell_rt_cell_text_frame(state->cell_text, ui_top_font_size());
  draw->draw_text = uishell_rt_table_cell_text;
  draw->text_user = state->cell_text;
  draw->finding = find_text.size != 0;
  // Matches in the theme's match colour, its "match background"; a
  // theme without one marks them in its selection colour.
  UI_TagF("match") { draw->match = ui_color_from_name(str8_lit("background")); }
  if(draw->match.w == 0) { draw->match = ui_color_from_name(str8_lit("selection")); }
  // Effects for the host: autosize requests, answered from the cells the
  // Snapshot shows. Nothing acts on the rest yet (#506 has no actions), so
  // they are drained to keep the queue bounded.
  BinnacleEffect asks[16];
  U64 asks_count = 0;
  for(BinnacleEffect effect; binnacle_grid_poll_effect(grid, &effect);)
  {
    if((effect.kind == BINNACLE_EFFECT_AUTO_SIZE_REQUESTED || effect.kind == BINNACLE_EFFECT_BAND_AUTO_SIZE_REQUESTED) &&
       asks_count < ArrayCount(asks))
    {
      asks[asks_count] = effect;
      asks_count += 1;
    }
  }
  binnacle_grid_snapshot(grid, &draw->snap);
  if(list)
  {
    // Its one column is as wide as the View.
    BinnacleAxisSnapshot *cols = &draw->snap.axes[BINNACLE_COLS];
    if(cols->strip_len != 0 && cols->strip[0].has_key && cols->strip[0].size != grid_dim.x && grid_dim.x > 0)
    {
      binnacle_grid_set_size(grid, BINNACLE_COLS, cols->strip[0].key, grid_dim.x);
      binnacle_grid_snapshot(grid, &draw->snap);
    }
  }
  // Sizes fitted now are drawn now.
  else if(uishell_table_fit(state, grid, &draw->snap, asks, asks_count)) { binnacle_grid_snapshot(grid, &draw->snap); }
  switch(draw->snap.cursor)
  {
    case BINNACLE_CURSOR_RESIZE_COLS:{ box->hover_cursor = WM_Cursor_LeftRight; }break;
    case BINNACLE_CURSOR_RESIZE_ROWS:{ box->hover_cursor = WM_Cursor_UpDown; }break;
    case BINNACLE_CURSOR_MOVE:{ box->hover_cursor = WM_Cursor_HandPoint; }break;
    default:{ box->hover_cursor = WM_Cursor_Pointer; }break;
  }
  // Each column that takes conditions has a caret at its header's end
  // (built next frame, before the Grid takes the pointer).
  draw->caret = uishell_table_caret_width();
  if(!list)
  {
    BinnacleAxisSnapshot *cols = &draw->snap.axes[BINNACLE_COLS];
    state->focus_col_has = 0;
    if(draw->snap.has_focus && cols->focus.has_key)
    {
      state->focus_col_has = 1;
      state->focus_col_key = cols->focus.key;
      state->focus_col_at = v2f32(cols->header, draw->snap.axes[BINNACLE_ROWS].header);
    }
    state->carets_count = 0;
    for(size_t c = 0; c < cols->headers_len; c += 1)
    {
      BinnacleHeader *h = &cols->headers[c];
      if(!h->has_key) { continue; }
      if(state->focus_col_has && h->key == state->focus_col_key) { state->focus_col_at = v2f32(h->rect.x, h->rect.y + h->rect.height); }
      if(!(h->support & UISHELL_TABLE_MENU_SUPPORT) || state->carets_count == ArrayCount(state->carets)) { continue; }
      // Only where the whole caret shows in its Strip, clear of the row
      // numbers.
      Rng1F32 span = uishell_table_strip_clip(cols, c);
      F32 x1 = h->rect.x + h->rect.width, x0 = x1 - draw->caret;
      if(x0 < Max(span.min, cols->header) || x1 > span.max || x0 < h->rect.x) { continue; }
      UIShell_TableCaret *caret = &state->carets[state->carets_count++];
      caret->key = h->key;
      caret->rect = r2f32p(x0, h->rect.y, x1, h->rect.y + h->rect.height);
      caret->filtered = !!(h->flags & BINNACLE_HEADER_FILTERED);
    }
  }
  // The column menu, while open; closed from outside (a click elsewhere,
  // Escape), it lets go of its column.
  if(state->menu_open)
  {
    B32 shown = ui_ctx_menu_is_open(uishell_table_menu_key(state));
    if(shown) { state->menu_shown = 1; }
    if(!shown && state->menu_shown) { uishell_table_menu_close(state); }
    else { uishell_table_menu(state); }
  }
  state->find_support = draw->snap.find_support;
  state->find_current = draw->snap.has_find_match;
  // The bar, laid out above, shows these as of the last frame: a change
  // shows next frame.
  {
    BinnacleAxisSnapshot *rows = &draw->snap.axes[BINNACLE_ROWS];
    B32 rejected = !wheelhouse_table_quick_filter_applied(state->table);
    if(rows->quick_filter != state->filter_support || rejected != state->filter_rejected || rows->count != state->rows_count ||
       !!rows->has_total != state->rows_has_total || rows->total != state->rows_total)
    {
      rd_request_frame();
    }
    state->filter_support = rows->quick_filter;
    state->filter_rejected = rejected;
    state->rows_count = rows->count;
    state->rows_has_total = !!rows->has_total;
    state->rows_total = rows->total;
  }
  // Next frame's bars: a Thumb stands for the scrolling Strip's share of the
  // content it scrolls through; the pinned Strips stay put.
  for EachEnumVal(Axis2, axis)
  {
    BinnacleAxisSnapshot *a = &draw->snap.axes[axis == Axis2_Y ? BINNACLE_ROWS : BINNACLE_COLS];
    UI_ScrollThumb thumb = {a->thumb.fraction, a->thumb.size};
    F32 body = Max(a->scrolling_end - a->scrolling_start, 0);
    if(thumb.fraction != state->thumb[axis].fraction) { state->scrolled += 1; }
    state->thumb[axis] = thumb;
    state->page_px[axis] = body;
    state->scrolling[axis] = r1f32(a->scrolling_start, a->scrolling_end);
    state->content_px[axis] = !(thumb.size > 0 && thumb.size < 1) ? 0 : a->extent - body + (F32)(body/thumb.size);
  }
  if(list)
  {
    UIShell_TableListDraw *rows = push_array(ui_build_arena(), UIShell_TableListDraw, 1);
    *rows = (UIShell_TableListDraw){state->table, draw->snap, uishell_look(), rd_font_from_slot(RD_FontSlot_MainSemibold), rd_raster_flags_from_slot(RD_FontSlot_Main)};
    UI_Focus(UI_FocusKind_On) { rows->has_keys = ui_is_focus_active() != 0; }
    ui_box_equip_custom_draw(box, uishell_table_list_draw, rows);
  }
  else { ui_box_equip_custom_draw(box, uishell_table_draw, draw); }
  String8 empty = uishell_table_empty_message(&draw->snap, uishell_table_text(wheelhouse_table_status(state->table)));
  if(list && empty.size != 0) { empty = uishell_table_text(wheelhouse_table_list_empty(state->table)); }
  if(empty.size != 0) UI_Parent(box) UI_TagF("weak") UI_TextAlignment(UI_TextAlign_Center)
  {
    F32 left = draw->snap.axes[BINNACLE_COLS].header, top = draw->snap.axes[BINNACLE_ROWS].header;
    ui_set_next_fixed_x(left);
    ui_set_next_fixed_y(top);
    ui_set_next_fixed_width(Max(grid_dim.x - left, 0));
    ui_set_next_fixed_height(Max(grid_dim.y - top, 0));
    UI_Box *message = ui_build_box_from_string(UI_BoxFlag_DrawText, str8_lit("table_empty"));
    ui_box_equip_display_string(message, empty);
  }
  // A drag can autoscroll and a pending view fills next frame; a live
  // table only changes at its next tick.
  if(draw->snap.capturing || draw->snap.view_pending) { rd_request_frame(); }
  else if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  if(uishell_table_screenshot_hook != 0)
  {
    uishell_table_screenshot_frames += 1;
    BinnacleAxisSnapshot *cols = &draw->snap.axes[BINNACLE_COLS];
    if(uishell_table_screenshot_frames == 5 && uishell_table_screenshot_menu != 0)
    {
      for(size_t c = 0; c < cols->headers_len; c += 1)
      {
        BinnacleHeader *h = &cols->headers[c];
        if(h->has_key && h->key + 1 == uishell_table_screenshot_menu)
        {
          uishell_table_menu_open(state, h->key, box->key, v2f32(h->rect.x, h->rect.y + h->rect.height));
        }
      }
    }
    // A menu opening animates in.
    U64 shot = uishell_table_screenshot_menu != 0 ? 40 : 10;
    if(uishell_table_screenshot_frames == shot) { rd_state->frame_diagnostic = uishell_table_screenshot_hook; }
    rd_request_frame();
  }
  scratch_end(scratch);
}
