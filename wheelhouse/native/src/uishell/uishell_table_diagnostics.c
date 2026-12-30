// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Table View checks (#506): the core's canned tables driven through the
// real binnacle Grid as the View drives it, then the View itself built and
// painted. Prints TABLE_BENCH lines for each table's frame cost.

#define TableCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL table: %s\n", label); failures++; } } while(0)

internal BinnacleSnapshot
uishell_table_diag_frame(WheelhouseTable *table, F32 width, F32 height, U64 now_us)
{
  BinnacleSnapshot snap = {0};
  wheelhouse_table_frame(table, width, height, now_us);
  BinnacleGrid *grid = wheelhouse_table_grid(table);
  for(BinnacleEffect effect; binnacle_grid_poll_effect(grid, &effect);) {}
  binnacle_grid_snapshot(grid, &snap);
  return snap;
}

internal void
uishell_table_diag_click(BinnacleGrid *grid, F32 x, F32 y)
{
  binnacle_grid_pointer(grid, (BinnaclePointerEvent){BINNACLE_POINTER_DOWN, x, y, BINNACLE_BUTTON_PRIMARY, 0, 1});
  binnacle_grid_pointer(grid, (BinnaclePointerEvent){BINNACLE_POINTER_UP, x, y, BINNACLE_BUTTON_PRIMARY, 0, 0});
}

// Whether the drawn item at `position` on `axis` is selected whole.
internal B32
uishell_table_diag_selected(BinnacleSnapshot *snap, U32 axis, U64 position)
{
  BinnacleAxisSnapshot *a = &snap->axes[axis];
  for(size_t i = 0; i < a->strip_len; i += 1)
  {
    if(a->strip[i].position == position) { return !!(a->headers[i].flags & BINNACLE_HEADER_SELECTED); }
  }
  return 0;
}

// A key as the window hands it to the View: a navigation command's event,
// or a press or typed text with modifiers.
internal UI_Event
uishell_table_diag_nav(S32 x, S32 y, UI_EventDeltaUnit unit)
{
  return (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = unit, .delta_2s32 = v2s32(x, y)};
}

// A cell painter that paints nothing, for checks of the rest of the draw.
internal void
uishell_table_diag_no_text(void *user, UI_Box *box, Rng2F32 cell, Rng2F32 clip, String8 text, B32 right, Vec4F32 color)
{
  (void)user; (void)box; (void)cell; (void)clip; (void)text; (void)right; (void)color;
}

// The clipboard the copy checks write to, in place of the OS's.
typedef struct UIShell_TableDiagClip UIShell_TableDiagClip;
struct UIShell_TableDiagClip
{
  U8 bytes[4096];
  U64 size;
  U64 written; // before truncation, so an overlong copy fails as one
  U32 writes;
};

internal void
uishell_table_diag_clip_write(void *user, String8 text)
{
  UIShell_TableDiagClip *clip = user;
  clip->writes += 1;
  clip->written = text.size;
  clip->size = Min(sizeof(clip->bytes), text.size);
  MemoryCopy(clip->bytes, text.str, clip->size);
}

internal String8
uishell_table_diag_cell(Arena *arena, WheelhouseTable *table, U64 row, U64 col)
{
  return push_str8_copy(arena, uishell_table_text(wheelhouse_table_cell(table, row, col, 0)));
}

internal B32
uishell_table_diag_filled(BinnacleSnapshot *snap)
{
  B32 filled = snap->axes[0].strip_len > 0 && snap->axes[1].strip_len > 0;
  for EachIndex(a, 2) for(size_t i = 0; i < snap->axes[a].strip_len; i += 1) { filled &= snap->axes[a].strip[i].has_key; }
  return filled;
}

// Whether box was built from string, keyed under one of its ancestors.
internal B32
uishell_table_diag_keyed(UI_Box *box, String8 string)
{
  for(UI_Box *seed = box->parent; !ui_box_is_nil(seed); seed = seed->parent)
  {
    if(ui_key_match(box->key, ui_key_from_string(seed->key, string))) { return 1; }
  }
  return 0;
}

// The box built from string this frame, keyed under one of its ancestors;
// nil if none was.
internal UI_Box *
uishell_table_diag_box(String8 string)
{
  for(UI_Box *box = ui_state->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, ui_state->root).next)
  {
    if(box->last_touched_build_index+1 >= ui_state->build_index && uishell_table_diag_keyed(box, string)) { return box; }
  }
  return &ui_nil_box;
}

// Frame cost of a table: 2000 frames of fill, Snapshot and a one-row scroll.
internal F64
uishell_table_diag_bench(String8 name, F32 line, F32 digit)
{
  WheelhouseTable *table = wheelhouse_table_open((WheelhouseText){name.str, name.size}, line, digit, 0, 0);
  BinnacleGrid *grid = wheelhouse_table_grid(table);
  uishell_table_diag_frame(table, 1200, 800, 0);
  U64 frames = 2000, begin = now_time_us();
  for(U64 i = 0; i < frames; i += 1)
  {
    BinnacleAction a = {sizeof(a), BINNACLE_ACTION_SCROLL};
    a.args.scroll = (BinnacleScroll){0, (i/50)%2 ? -line : line};
    binnacle_grid_action(grid, &a);
    uishell_table_diag_frame(table, 1200, 800, 0);
  }
  F64 us = (F64)(now_time_us()-begin)/frames;
  printf("TABLE_BENCH table=%.*s frame_us=%.1f\n", str8_varg(name), us);
  wheelhouse_table_free(table);
  return us;
}

// The font size uishell_table_diag_view_frame builds the View at, as a
// zoom sets it.
global F32 uishell_table_diag_font_size = 12;

// One frame of the table View at 900x600 in `style`, with `event` at
// `mouse`. Returns the grid box (the scroll region's content, so its key is
// the region's); `part` gets the vertical bar's part named by `which`.
typedef enum { UIShell_TableDiagBar_Thumb, UIShell_TableDiagBar_Before, UIShell_TableDiagBar_After, UIShell_TableDiagBar_Down } UIShell_TableDiagBar;
internal UI_Box *
uishell_table_diag_view_frame(RD_WindowState *ws, CFG_Node *view, UI_ScrollBarStyle style, UI_Event event, Vec2F32 mouse,
                              UIShell_TableDiagBar which, UI_Box **part)
{
  UI_EventNode node = {.v = event};
  UI_EventList events = {0};
  if(event.kind != UI_EventKind_Null) { events.first = events.last = &node; events.count = 1; }
  UI_AnimationInfo animation = {0};
  animation.scroll_animation_rate = animation.hot_animation_rate = 1.f;
  ui_set_active_scroll_bar_style(style);
  ui_begin_build(ws->os, &events, &ws->ui->icon_info, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = mouse;
  // Overlay bars show only once scrolled, or always where reserved.
  ui_state->scroll_bars_reserved = 1;
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(uishell_table_diag_font_size)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("table")), rd_view_address_from_cfg(view), r2f32p(0, 0, 900, 600));
  }
  ui_end_build();
  UI_Box *grid_box = &ui_nil_box;
  for(UI_Box *box = ui_state->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, ui_state->root).next)
  {
    if(box->custom_draw == uishell_table_draw) { grid_box = box; }
  }
  *part = &ui_nil_box;
  if(!ui_box_is_nil(grid_box))
  {
    UI_Key bar_key = ui_key_from_stringf(grid_box->key, "scroll_region_bar_%i", Axis2_Y);
    UI_Key track_key = ui_key_from_stringf(bar_key, "##_scroll_area_%i", Axis2_Y);
    UI_Key key = which == UIShell_TableDiagBar_Thumb ? ui_key_from_stringf(track_key, "##_scroller_%i", Axis2_Y) :
      which == UIShell_TableDiagBar_Before ? ui_key_from_string(track_key, str8_lit("##scroll_area_before")) :
      which == UIShell_TableDiagBar_After ? ui_key_from_string(track_key, str8_lit("##scroll_area_after")) :
      ui_key_from_stringf(bar_key, "%S##_max_scroll_%i", ui_icon_string_from_kind(UI_IconKind_DownArrow), Axis2_Y);
    UI_Box *box = ui_box_from_key(key);
    if(!ui_box_is_nil(box) && box->last_touched_build_index+1 >= ui_state->build_index) { *part = box; }
  }
  return grid_box;
}

// Clicks the vertical bar's part `which` and returns the grid box of the
// frame after, whose draw data is that frame's (nil: the part isn't there).
internal UI_Box *
uishell_table_diag_click_bar(RD_WindowState *ws, CFG_Node *view, UI_ScrollBarStyle style, UIShell_TableDiagBar which, UI_Box **part)
{
  UI_Event none = {0};
  Vec2F32 away = v2f32(450, 300);
  uishell_table_diag_view_frame(ws, view, style, none, away, which, part);
  if(ui_box_is_nil(*part)) { return &ui_nil_box; }
  Vec2F32 at = center_2f32((*part)->rect);
  UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at};
  UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at};
  uishell_table_diag_view_frame(ws, view, style, press, at, which, part);
  uishell_table_diag_view_frame(ws, view, style, release, at, which, part);
  return uishell_table_diag_view_frame(ws, view, style, none, away, which, part);
}

// Whether the rows moved a page from `from` towards `dir` (-1 up, +1 down):
// the scrolling Strip's length in rows, give or take one, measured in `d`.
internal B32
uishell_table_diag_paged(UIShell_TableDraw *d, U64 from, S64 dir)
{
  BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS];
  if(rows->strip_len < 2) { return 0; }
  F32 row_size = rows->strip[1].size > 0 ? rows->strip[1].size : 1;
  S64 page_rows = (S64)((rows->scrolling_end - rows->scrolling_start)/row_size);
  S64 paged = dir*((S64)rows->anchor.position - (S64)from);
  return paged > 0 && paged + 1 >= page_rows && paged <= page_rows + 1;
}

internal B32
uishell_table_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  U32 failures = 0;
  F32 line = 20.f, digit = 8.f;
  TableCheck(binnacle_abi_version() == BINNACLE_ABI_VERSION, "the library's binnacle ABI is the header's");
  TableCheck(wheelhouse_table_open((WheelhouseText){(U8 *)"nope", 4}, line, digit, 0, 0) == 0, "an unknown table opens nothing");

  // Every canned table fills its first frame, with headers named.
  for(size_t i = 0; i < wheelhouse_table_count(); i += 1)
  {
    WheelhouseTable *table = wheelhouse_table_open(wheelhouse_table_name(i), line, digit, 0, 0);
    BinnacleSnapshot snap = uishell_table_diag_frame(table, 800, 600, 0);
    TableCheck(table != 0 && uishell_table_diag_filled(&snap), "a canned table fills its first frame");
    BinnacleAxisSnapshot *cols = &snap.axes[BINNACLE_COLS];
    B32 named = cols->headers_len > 0;
    for(size_t c = 0; c < cols->headers_len; c += 1)
    {
      named &= wheelhouse_table_header(table, BINNACLE_COLS, cols->headers[c].key, cols->headers[c].position).len > 0;
    }
    TableCheck(named, "every column header has a name");
    wheelhouse_table_free(table);
  }

  // Records: a header click sorts the column; a cell click focuses it, and
  // the arrow keys' action moves focus.
  {
    WheelhouseTable *table = wheelhouse_table_open((WheelhouseText){(U8 *)"records", 7}, line, digit, 0, 0);
    BinnacleGrid *grid = wheelhouse_table_grid(table);
    BinnacleSnapshot snap = uishell_table_diag_frame(table, 1200, 800, 0);
    BinnacleAxisSnapshot *cols = &snap.axes[BINNACLE_COLS];
    BinnacleRect crew = {0};
    U64 crew_index = 0;
    for(size_t c = 0; c < cols->headers_len; c += 1)
    {
      if(cols->headers[c].key == 3) { crew = cols->headers[c].rect; crew_index = c; }
    }
    TableCheck(crew.width > 0, "the crew column's header is shown");
    U32 id_align = 9, name_align = 9;
    wheelhouse_table_cell(table, 1, 0, &id_align);
    wheelhouse_table_cell(table, 1, 1, &name_align);
    TableCheck(id_align == WHEELHOUSE_TABLE_ALIGN_RIGHT && name_align == WHEELHOUSE_TABLE_ALIGN_LEFT, "numbers align right and text left");
    uishell_table_diag_click(grid, crew.x+crew.width/2, crew.y+crew.height/2);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(snap.axes[BINNACLE_COLS].headers[crew_index].flags & BINNACLE_HEADER_SORTED, "a header click sorts its column");
    BinnacleAxisSnapshot *rows = &snap.axes[BINNACLE_ROWS];
    B32 ascending = rows->strip_len > 1;
    S64 last = -1;
    for(size_t r = 0; r < rows->strip_len; r += 1)
    {
      String8 text = uishell_table_diag_cell(scratch.arena, table, rows->strip[r].key, 3);
      S64 value = (S64)u64_from_str8(text, 10);
      ascending &= value >= last;
      last = value;
    }
    TableCheck(ascending, "the sorted column's values ascend down the rows");
    BinnacleStripItem *third = &rows->strip[2];
    BinnacleStripItem *name_col = &snap.axes[BINNACLE_COLS].strip[1];
    uishell_table_diag_click(grid, name_col->offset+name_col->size/2, third->offset+third->size/2);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    U64 focused = snap.axes[BINNACLE_ROWS].focus.position;
    TableCheck(snap.has_focus && focused == third->position, "a cell click focuses its row");
    BinnacleAction down = {sizeof(down), BINNACLE_ACTION_MOVE_FOCUS};
    down.args.move_focus = (BinnacleMoveFocus){BINNACLE_ROWS, BINNACLE_FOCUS_ITEM, 1, 0};
    binnacle_grid_action(grid, &down);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(snap.axes[BINNACLE_ROWS].focus.position == focused+1, "moving focus down moves it one row");

    // The View's keys, as binnacle's web host binds them.
    U64 row = snap.axes[BINNACLE_ROWS].focus.position, row_count = snap.axes[BINNACLE_ROWS].count;
    UI_Event evt = uishell_table_diag_nav(0, 1, UI_EventDeltaUnit_Word);
    B32 taken = uishell_table_key(grid, &evt);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(taken && snap.axes[BINNACLE_ROWS].focus.position == row_count-1, "Cmd+Down goes to the last row");
    evt = uishell_table_diag_nav(1, 0, UI_EventDeltaUnit_Word);
    uishell_table_key(grid, &evt);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    U64 last_col = snap.axes[BINNACLE_COLS].focus.position;
    TableCheck(last_col == snap.axes[BINNACLE_COLS].count-1, "Cmd+Right goes to the last column");
    evt = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_PageUp, .modifiers = WM_Modifier_Alt};
    taken = uishell_table_key(grid, &evt);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(taken && snap.axes[BINNACLE_COLS].focus.position < last_col && snap.axes[BINNACLE_ROWS].focus.position == row_count-1,
               "Alt+Page Up pages back along the columns");
    evt = uishell_table_diag_nav(0, -1, UI_EventDeltaUnit_Word);
    uishell_table_key(grid, &evt);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    row = snap.axes[BINNACLE_ROWS].focus.position;
    U64 col = snap.axes[BINNACLE_COLS].focus.position;
    TableCheck(row == 0, "Cmd+Up goes to the first row");
    evt = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Space, .modifiers = WM_Modifier_Shift};
    taken = uishell_table_key(grid, &evt);
    UI_Event space = {.kind = UI_EventKind_Text, .string = str8_lit(" "), .modifiers = WM_Modifier_Shift};
    B32 space_taken = uishell_table_key(grid, &space);
    B32 typed = 0;
    for(BinnacleEffect effect; binnacle_grid_poll_effect(grid, &effect);) { typed |= effect.kind == BINNACLE_EFFECT_TEXT_TYPED; }
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(taken && uishell_table_diag_selected(&snap, BINNACLE_ROWS, row) && !uishell_table_diag_selected(&snap, BINNACLE_COLS, col),
               "Shift+Space selects the focused row");
    TableCheck(space_taken && !typed,
               "the space Shift+Space types is not text for the cell");
    evt = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Space, .modifiers = WM_Modifier_Ctrl};
    taken = uishell_table_key(grid, &evt);
    snap = uishell_table_diag_frame(table, 1200, 800, 0);
    TableCheck(taken && uishell_table_diag_selected(&snap, BINNACLE_COLS, col) && !uishell_table_diag_selected(&snap, BINNACLE_ROWS, row),
               "Ctrl+Space selects the focused column");
    wheelhouse_table_free(table);
  }

  // Huge: scrolling to the end shows the last of 10^15 rows, filled.
  {
    WheelhouseTable *table = wheelhouse_table_open((WheelhouseText){(U8 *)"huge", 4}, line, digit, 0, 0);
    BinnacleGrid *grid = wheelhouse_table_grid(table);
    uishell_table_diag_frame(table, 1200, 800, 0);
    BinnacleAction end = {sizeof(end), BINNACLE_ACTION_SCROLL_TO};
    end.args.scroll_to = (BinnacleScrollTo){BINNACLE_ROWS, 1.0};
    binnacle_grid_action(grid, &end);
    BinnacleSnapshot snap = uishell_table_diag_frame(table, 1200, 800, 0);
    BinnacleAxisSnapshot *rows = &snap.axes[BINNACLE_ROWS];
    TableCheck(rows->strip_len > 0 && rows->strip[rows->strip_len-1].position == rows->count-1 &&
               uishell_table_diag_filled(&snap), "scrolling to the end shows the last row, filled");
    wheelhouse_table_free(table);
  }

  // Live: values change and new tickers are listed as its clock runs, and
  // the frame says when it next changes.
  {
    WheelhouseTable *table = wheelhouse_table_open((WheelhouseText){(U8 *)"live", 4}, line, digit, 0, 0);
    BinnacleSnapshot snap = uishell_table_diag_frame(table, 1200, 800, 1000000);
    U64 count = snap.axes[BINNACLE_ROWS].count;
    String8 before = uishell_table_diag_cell(scratch.arena, table, 0, 1);
    B32 changed = 0;
    // The clock runs a tick at a time: after a long gap the table starts
    // its clock again rather than catching up.
    for(U64 t = 1; t <= 12; t += 1)
    {
      snap = uishell_table_diag_frame(table, 1200, 800, 1000000+t*250000);
      changed |= !str8_match(before, uishell_table_diag_cell(scratch.arena, table, 0, 1), 0);
    }
    TableCheck(changed, "a live ticker's price changes as the clock runs");
    TableCheck(snap.axes[BINNACLE_ROWS].count > count, "the live table lists new tickers");
    TableCheck(wheelhouse_table_frame(table, 1200, 800, 4000000) <= 250000, "a live table says when it next changes");
    wheelhouse_table_free(table);
  }

  // The View: built from a tab's expression and painted, it draws only the
  // cells in view, however big the table.
  {
    CFG_Node *window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *host = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(host));
    String8 names[] = {str8_lit("records"), str8_lit("huge"), str8_lit("live")};
    UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
    ui_select_state(test_ui);
    // The footer builds nothing without a sidebar state, which would leave
    // the Down below passing for want of a footer; an empty one serves: no
    // error, no notice, no sections, so the footer draws its bare row.
    UIShell_SidebarState *saved_sidebar = ws->sidebar, sidebar = {0};
    if(!ws->sidebar) { ws->sidebar = &sidebar; }
    // A described table's tab says its name as words, not its link; a canned
    // table's says its name.
    {
      Temp temp = temp_begin(scratch.arena);
      UI_EventList no_events = {0};
      UI_AnimationInfo no_animation = {0};
      ui_begin_build(ws->os, &no_events, &ws->ui->icon_info, ws->theme, &no_animation, 1.f/60, 1.f/60);
      CFG_Node *linked = rd_fixture_view(panel, str8_lit("table"), str8_lit("http+unix://%2Ftmp%2Fnone.sock/tables/convoys?namespace=flotilla"), 0);
      DR_FStrList linked_fstrs = rd_title_fstrs_from_cfg(temp.arena, linked, 0);
      String8 linked_title = dr_string_from_fstrs(temp.arena, &linked_fstrs);
      TableCheck(str8_find_needle(linked_title, 0, str8_lit("Convoys"), 0) < linked_title.size &&
                 str8_find_needle(linked_title, 0, str8_lit("http"), 0) == linked_title.size, "a described table's tab says its name as words, not its link");
      CFG_Node *canned = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 0);
      DR_FStrList canned_fstrs = rd_title_fstrs_from_cfg(temp.arena, canned, 0);
      String8 canned_title = dr_string_from_fstrs(temp.arena, &canned_fstrs);
      TableCheck(str8_find_needle(canned_title, 0, str8_lit("records"), 0) < canned_title.size, "a canned table's tab says its name");
      ui_end_build();
      rd_fixture_remove(linked);
      rd_fixture_remove(canned);
      temp_end(temp);
    }
    // A table smaller than its View ends at its last row and column, as on
    // the web: no band, rule or wash is drawn past them.
    {
      WheelhouseText cells[] = {{(U8 *)"A", 1}, {(U8 *)"B", 1}, {(U8 *)"1", 1}, {(U8 *)"2", 1}, {(U8 *)"3", 1}, {(U8 *)"4", 1}};
      WheelhouseTable *table = wheelhouse_table_open_cells(cells, 2, 3, 0, line, digit);
      UIShell_TableDraw d = {table, uishell_table_diag_frame(table, 900, 600, 0), uishell_table_diag_no_text, 0};
      BinnacleAxisSnapshot *rows = &d.snap.axes[BINNACLE_ROWS], *cols = &d.snap.axes[BINNACLE_COLS];
      F32 x_end = cols->header, y_end = rows->header;
      for(size_t i = 0; i < cols->strip_len; i += 1) { x_end = Max(x_end, cols->strip[i].offset+cols->strip[i].size); }
      for(size_t i = 0; i < rows->strip_len; i += 1) { y_end = Max(y_end, rows->strip[i].offset+rows->strip[i].size); }
      UI_EventList no_events = {0};
      UI_AnimationInfo no_animation = {0};
      ui_begin_build(ws->os, &no_events, &ws->ui->icon_info, ws->theme, &no_animation, 1.f/60, 1.f/60);
      UI_Box box = ui_nil_box;
      box.rect = r2f32p(0, 0, 900, 600);
      DR_Bucket *bucket = dr_bucket_make();
      DR_BucketScope(bucket) { uishell_table_draw(&box, &d); }
      ui_end_build();
      F32 x_max = 0, y_max = 0;
      U64 count = 0;
      for(R_PassNode *pass = bucket->passes.first; pass != 0; pass = pass->next)
      {
        if(pass->v.kind != R_PassKind_UI) { continue; }
        for(R_BatchGroup2DNode *group = pass->v.params_ui->rects.first; group != 0; group = group->next)
        for(R_BatchNode *batch = group->batches.first; batch != 0; batch = batch->next)
        {
          R_Rect2DInst *rects = (R_Rect2DInst *)batch->v.v;
          U64 n = batch->v.byte_count/group->batches.bytes_per_inst;
          for(U64 idx = 0; idx < n; idx += 1, count += 1)
          {
            x_max = Max(x_max, rects[idx].dst.x1);
            y_max = Max(y_max, rects[idx].dst.y1);
          }
        }
      }
      TableCheck(table != 0 && rows->count == 2 && cols->count == 2 && x_end < 900 && y_end < 600, "a small table's cells end inside its View");
      TableCheck(count != 0 && x_max <= x_end+1.f && y_max <= y_end+1.f, "a small table draws nothing past its last row and column");
      wheelhouse_table_free(table);
    }
    for EachElement(n, names)
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), names[n], 1);
      U64 drawn = 0, visible = 0;
      // Records: a press and release on the crew header, sent as UI events,
      // reach the Grid and sort the column.
      Vec2F32 header_pos = {0}, cell_pos = {0};
      B32 sorted = 0;
      U64 requested_after = 0, deadline_after = 0, built_at = 0;
      U64 saved_requested = rd_state->num_frames_requested, saved_deadline = rd_state->frame_deadline_us;
      U64 clicked_row = 0, focused_row = 0;
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = rd_view_address_from_cfg(view), .view = rd_view_address_from_cfg(view))
      for(U32 frame = 0; frame < 10; frame += 1)
      {
        UI_EventList events = {0};
        UI_EventNode click = {0};
        // Frames 3-4 click the crew header, 6-7 a cell, and 8 presses Down.
        Vec2F32 pos = frame <= 4 ? header_pos : cell_pos;
        B32 clicking = n == 0 && (frame == 3 || frame == 4 || frame == 6 || frame == 7) && pos.x > 0;
        if(clicking)
        {
          click.v = (UI_Event){.kind = frame == 3 || frame == 6 ? UI_EventKind_Press : UI_EventKind_Release,
                               .key = WM_Key_LeftMouseButton, .pos = pos};
          events.first = events.last = &click;
          events.count = 1;
        }
        // Down as its key binding sends it: the move_down command's event.
        if(n == 0 && frame == 8)
        {
          uishell_dispatch_ui_event_command(str8_lit("move_down"));
          events = ws->ui_events;
          MemoryZeroStruct(&ws->ui_events);
        }
        // Frame 9 has no input: what the View asks for then is its own.
        if(frame == 9) { rd_state->num_frames_requested = 0; rd_state->frame_deadline_us = 0; built_at = now_time_us(); }
        UI_AnimationInfo animation = {0};
        ui_begin_build(ws->os, &events, &ws->ui->icon_info, ws->theme, &animation, 1.f/60, 1.f/60);
        if(clicking) { ui_state->mouse = pos; }
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
        {
          // The sidebar footer builds before the workspace's panels, as in
          // the window: it must not take the View's keys.
          UIShell_ControlledSplit split = {.owner_cfg = window};
          uishell_sidebar_footer_ui(r2f32p(0, 600, 900, 640), &split);
          wh_view_ui_direct(wh_renderer_from_name(str8_lit("table")), rd_view_address_from_cfg(view), r2f32p(0, 0, 900, 600));
        }
        ui_end_build();
        if(frame == 9) { requested_after = rd_state->num_frames_requested; deadline_after = rd_state->frame_deadline_us; }
        UI_Box *grid_box = &ui_nil_box;
        for(UI_Box *box = ui_state->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, ui_state->root).next)
        {
          if(box->custom_draw == uishell_table_draw) { grid_box = box; }
        }
        if(frame == 2 && !ui_box_is_nil(grid_box))
        {
          UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          BinnacleAxisSnapshot *cols = &d->snap.axes[BINNACLE_COLS];
          for(size_t c = 0; c < cols->headers_len; c += 1)
          {
            BinnacleRect r = cols->headers[c].rect;
            if(cols->headers[c].key == 3) { header_pos = v2f32(grid_box->rect.x0+r.x+r.width/2, grid_box->rect.y0+r.y+r.height/2); }
          }
        }
        if(frame == 5 && !ui_box_is_nil(grid_box))
        {
          UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          BinnacleAxisSnapshot *cols = &d->snap.axes[BINNACLE_COLS];
          for(size_t c = 0; c < cols->headers_len; c += 1)
          {
            if(cols->headers[c].key == 3) { sorted = !!(cols->headers[c].flags & BINNACLE_HEADER_SORTED); }
          }
          BinnacleStripItem *row = &d->snap.axes[BINNACLE_ROWS].strip[3], *col = &cols->strip[1];
          cell_pos = v2f32(grid_box->rect.x0+col->offset+col->size/2, grid_box->rect.y0+row->offset+row->size/2);
          clicked_row = row->position;
        }
        if(frame == 9 && !ui_box_is_nil(grid_box))
        {
          UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          focused_row = d->snap.has_focus ? d->snap.axes[BINNACLE_ROWS].focus.position : 0;
        }
        if(frame == 2 && !ui_box_is_nil(grid_box))
        {
          UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          visible = (U64)d->snap.axes[0].strip_len*d->snap.axes[1].strip_len;
          uishell_table_cells_drawn = 0;
          DR_BucketScope(dr_bucket_make()) { grid_box->custom_draw(grid_box, grid_box->custom_draw_user_data); }
          drawn = uishell_table_cells_drawn;
        }
      }
      rd_state->num_frames_requested = saved_requested;
      rd_state->frame_deadline_us = saved_deadline;
      if(str8_match(names[n], str8_lit("live"), 0))
      {
        TableCheck(requested_after == 0 && deadline_after > built_at && deadline_after <= now_time_us() + 250000,
                   "a live table asks for one frame at its next tick, not every frame");
      }
      else
      {
        TableCheck(requested_after == 0 && deadline_after == 0, "a still table asks for no frames");
      }
      if(n == 0)
      {
        TableCheck(sorted, "a click on a header, through the View, sorts its column");
        TableCheck(clicked_row > 0 && focused_row == clicked_row+1, "a cell click then Down, through the View, focuses the next row");
      }
      TableCheck(drawn > 0, "the View paints cells");
      TableCheck(drawn <= visible && visible < 2000, "the View paints only the cells in view");
      printf("TABLE_PAINT table=%.*s drawn=%llu visible=%llu\n", str8_varg(names[n]), (unsigned long long)drawn, (unsigned long long)visible);
    }

    // The bars (#577): a huge table in either style shows a vertical bar
    // whose thumb, dragged to the end of its track, shows the last row; the
    // classic arrow scrolls one row and the track a page.
    UI_ScrollBarStyle saved_style = ui_active_scroll_bar_style();
    for(U32 style = 0; style < 2; style += 1)
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("huge"), 1);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = rd_view_address_from_cfg(view), .view = rd_view_address_from_cfg(view))
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *thumb = &ui_nil_box, *grid_box = &ui_nil_box;
        for(U32 frame = 0; frame < 4; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, style, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
        TableCheck(!ui_box_is_nil(thumb), "a huge table shows a vertical scroll bar");
        if(ui_box_is_nil(thumb) || ui_box_is_nil(grid_box)) { continue; }
        {
          UIShell_TableDraw *first = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          F32 scrolling_start = grid_box->rect.y0 + first->snap.axes[BINNACLE_ROWS].scrolling_start;
          TableCheck(thumb->parent->rect.y0 >= scrolling_start - 0.5f, "the vertical bar keeps clear of the column headers");
        }
        // Classic, from the top: the track below the thumb scrolls down a
        // page. (Near the end of a huge table the track below the thumb is
        // too thin to click, so this comes before the drag.)
        if(style == UI_ScrollBarStyle_Classic)
        {
          U64 from = ((UIShell_TableDraw *)grid_box->custom_draw_user_data)->snap.axes[BINNACLE_ROWS].anchor.position;
          UI_Box *after = &ui_nil_box;
          grid_box = uishell_table_diag_click_bar(ws, view, style, UIShell_TableDiagBar_After, &after);
          TableCheck(!ui_box_is_nil(grid_box) && uishell_table_diag_paged((UIShell_TableDraw *)grid_box->custom_draw_user_data, from, +1),
                     "the track below the thumb scrolls down a page");
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, style, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
          if(ui_box_is_nil(thumb) || ui_box_is_nil(grid_box)) { continue; }
        }
        // Drag the thumb past the end of its track.
        Vec2F32 grab = center_2f32(thumb->rect);
        Rng2F32 track = thumb->parent->rect;
        for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, style, none, grab, UIShell_TableDiagBar_Thumb, &thumb); }
        UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = grab};
        uishell_table_diag_view_frame(ws, view, style, press, grab, UIShell_TableDiagBar_Thumb, &thumb);
        Vec2F32 end = v2f32(grab.x, track.y1 + 40);
        for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, style, none, end, UIShell_TableDiagBar_Thumb, &thumb); }
        UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = end};
        uishell_table_diag_view_frame(ws, view, style, release, end, UIShell_TableDiagBar_Thumb, &thumb);
        for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, style, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
        UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS];
        B32 last_shown = rows->strip_len > 0 && rows->strip[rows->strip_len-1].position == rows->count-1;
        TableCheck(last_shown && d->snap.axes[BINNACLE_ROWS].thumb.fraction > 0.99, "dragging the thumb to the end shows the last row");
        // Under a classic bar the grid runs to the edge, and its End Gap
        // brings the last row clear of the bar.
        if(last_shown && !ui_box_is_nil(thumb))
        {
          BinnacleStripItem *last = &rows->strip[rows->strip_len-1];
          UI_Box *vbar = ui_box_from_key(ui_key_from_stringf(grid_box->key, "scroll_region_bar_%i", Axis2_Y));
          UI_Box *hbar = ui_box_from_key(ui_key_from_stringf(grid_box->key, "scroll_region_bar_%i", Axis2_X));
          if(style == UI_ScrollBarStyle_Classic)
          {
            TableCheck(!ui_box_is_nil(vbar) && vbar->rect.x0 < grid_box->rect.x1 && !ui_box_is_nil(hbar) && hbar->rect.y0 < grid_box->rect.y1,
                       "classic bars lie over the grid's edges");
            TableCheck(!ui_box_is_nil(hbar) && grid_box->rect.y0 + last->offset + last->size <= hbar->rect.y0 + 0.5f,
                       "scrolled to the end, the last row ends clear of the horizontal bar");
          }
        }
        if(style != UI_ScrollBarStyle_Classic) { continue; }
        // Back towards the top with the track above the thumb, a page at a
        // time. Each check reads the frame it follows: the draw data is
        // rebuilt every frame.
        U64 from = rows->anchor.position;
        UI_Box *before = &ui_nil_box;
        grid_box = uishell_table_diag_click_bar(ws, view, style, UIShell_TableDiagBar_Before, &before);
        TableCheck(!ui_box_is_nil(grid_box) && uishell_table_diag_paged((UIShell_TableDraw *)grid_box->custom_draw_user_data, from, -1),
                   "the track above the thumb scrolls up a page");
        if(ui_box_is_nil(grid_box)) { continue; }
        // The arrow below the track scrolls one row down.
        from = ((UIShell_TableDraw *)grid_box->custom_draw_user_data)->snap.axes[BINNACLE_ROWS].anchor.position;
        UI_Box *arrow = &ui_nil_box;
        grid_box = uishell_table_diag_click_bar(ws, view, style, UIShell_TableDiagBar_Down, &arrow);
        TableCheck(!ui_box_is_nil(grid_box) && ((UIShell_TableDraw *)grid_box->custom_draw_user_data)->snap.axes[BINNACLE_ROWS].anchor.position == from+1,
                   "the arrow below the track scrolls one row down");
      }
    }

    // A zoom (the font size grown by half) resizes the open table's rows,
    // columns and header bands with the text, and the first row shown
    // stays first.
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 1);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = rd_view_address_from_cfg(view), .view = rd_view_address_from_cfg(view))
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *thumb = &ui_nil_box, *grid_box = &ui_nil_box;
        for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Overlay, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
        UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        BinnacleAction scroll = {sizeof(scroll), BINNACLE_ACTION_SCROLL_TO};
        scroll.args.scroll_to = (BinnacleScrollTo){BINNACLE_ROWS, 0.5};
        if(d) { binnacle_grid_action(wheelhouse_table_grid(d->table), &scroll); }
        for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Overlay, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
        d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        // The Snapshot's arrays are the Grid's, so the sizes are kept as
        // values: [first row, row header band, first column, column header band].
        F32 before[4] = {0}, after[4] = {0};
        U64 first_before = 0, first_after = 0;
        B32 shown = d && d->snap.axes[BINNACLE_ROWS].strip_len > 1 && d->snap.axes[BINNACLE_COLS].strip_len > 0;
        if(shown)
        {
          BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS], *cols = &d->snap.axes[BINNACLE_COLS];
          F32 sizes[4] = {rows->strip[1].size, rows->header, cols->strip[0].size, cols->header};
          MemoryCopyArray(before, sizes);
          first_before = rows->anchor.position;
        }
        uishell_table_diag_font_size = 18;
        for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Overlay, none, away, UIShell_TableDiagBar_Thumb, &thumb); }
        uishell_table_diag_font_size = 12;
        d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        UIShell_RtCellText *zoomed_text = d ? (UIShell_RtCellText *)d->text_user : 0;
        TableCheck(zoomed_text && zoomed_text->theme->size == 18, "a zoom lays the cell text out at the View's new font size");
        shown = shown && d && d->snap.axes[BINNACLE_ROWS].strip_len > 1 && d->snap.axes[BINNACLE_COLS].strip_len > 0;
        if(shown)
        {
          BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS], *cols = &d->snap.axes[BINNACLE_COLS];
          F32 sizes[4] = {rows->strip[1].size, rows->header, cols->strip[0].size, cols->header};
          MemoryCopyArray(after, sizes);
          first_after = rows->anchor.position;
        }
        printf("TABLE_ZOOM row=%.1f->%.1f col=%.1f->%.1f first=%llu->%llu\n", before[0], after[0], before[2], after[2],
               (unsigned long long)first_before, (unsigned long long)first_after);
        TableCheck(shown && first_before > 0 && first_after == first_before, "a zoom keeps the first row shown");
        TableCheck(shown && abs_f32(after[0] - before[0]*1.5f) < 1.f && abs_f32(after[1] - before[1]*1.5f) < 1.f,
                   "a zoom resizes the rows and the header row with the text");
        TableCheck(shown && after[2] > before[2]*1.3f && after[3] > before[3]*1.3f,
                   "a zoom resizes the columns and the row numbers with the text");
      }
    }

    // Find (#535): the View's search row's text is the Find Query, with the
    // row's toggles. Enter's search and F3 step to the next match, and
    // Shift+Enter's and Shift+F3's find_prev back, wrapping; the row counts
    // them and the grid marks them; closing the row closes find.
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 1);
      RD_ViewAddress address = rd_view_address_from_cfg(view);
      RD_ViewState *vs = rd_view_state_from_view(address);
      CFG_Node *query = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("query"));
      cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, query, str8_lit("cmd")), str8_lit("search"));
      cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, query, str8_lit("input")), str8_lit("bergen"));
      vs->query_is_open = 1;
      UIShell_CmdList saved_cmds = rd_state->cmds[0];
      U64 saved_gen = rd_state->cmds_gen;
      rd_state->cmds_gen = 0;
      MemoryZeroStruct(&rd_state->cmds[0]);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *part = &ui_nil_box, *grid_box = &ui_nil_box;
        for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
        UIShell_TableState *state = (UIShell_TableState *)vs->user_data;
        TableCheck(vs->query_extras == uishell_table_query_extras, "the table adds its find bar to its query row");
        WheelhouseTableFind find = state && state->table ? wheelhouse_table_find(state->table) : (WheelhouseTableFind){0};
        U64 total = find.total;
        TableCheck(find.open && total > 1 && !find.stepped, "the search row's text finds, and counts the matches");
        TableCheck(!ui_box_is_nil(grid_box) && ((UIShell_TableDraw *)grid_box->custom_draw_user_data)->finding, "the grid marks the matches");
        TableCheck(str8_match(uishell_table_find_count(scratch.arena, find, 0), push_str8f(scratch.arena, "%llu matches", (unsigned long long)total), 0),
                   "before a step the row says how many match");
        // One step, run as its command, then a frame to show it.
        char *steps[] = {"search", "find_next", "find_prev", "find_prev"};
        U64 want[] = {0, 1, 0, total-1};
        for EachElement(i, steps)
        {
          uishell_push_stored_cmd(str8_cstring(steps[i]), uishell_regs());
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part);
          MemoryZeroStruct(&rd_state->cmds[0]);
          grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part);
          find = wheelhouse_table_find(state->table);
          String8 label = push_str8f(scratch.arena, "%s steps to match %llu of %llu", steps[i], (unsigned long long)want[i]+1, (unsigned long long)total);
          TableCheck(find.stepped && find.has_index && find.index == want[i] && state->find_current, (char *)label.str);
        }
        TableCheck(find.wrapped && state->find_dir < 0, "stepping back from the first match wraps to the last");
        TableCheck(!ui_box_is_nil(grid_box) && ((UIShell_TableDraw *)grid_box->custom_draw_user_data)->snap.has_find_match,
                   "the current match is in the Snapshot the grid draws");
        String8 last = push_str8f(scratch.arena, "%llu of %llu", (unsigned long long)total, (unsigned long long)total);
        TableCheck(str8_match(uishell_table_find_count(scratch.arena, find, state->find_current), last, 0), "after a step the row says which match");
        // Matching case: the data spells it Bergen.
        state->find_case = 1;
        for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
        find = wheelhouse_table_find(state->table);
        TableCheck(find.open && find.total == 0 && str8_match(uishell_table_find_count(scratch.arena, find, 0), str8_lit("No matches"), 0),
                   "matching case finds nothing for the wrong case");
        state->find_case = 0;
        // Closing the row closes find.
        vs->query_is_open = 0;
        for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
        find = wheelhouse_table_find(state->table);
        TableCheck(!find.open && !ui_box_is_nil(grid_box) && !((UIShell_TableDraw *)grid_box->custom_draw_user_data)->finding,
                   "closing the search row closes find");
      }
      rd_state->cmds[0] = saved_cmds;
      rd_state->cmds_gen = saved_gen;
    }
    // The filter bar (#535): a press on its field gives it the keys, typing
    // filters the rows and the bar counts them of the total, Escape clears
    // the text and then hands the keys back; a regex the source rejects is
    // not applied, the rows kept; find's Filter copies its text.
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 1);
      RD_ViewAddress address = rd_view_address_from_cfg(view);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *part = &ui_nil_box;
        for(U32 frame = 0; frame < 3; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
        UIShell_TableState *state = (UIShell_TableState *)rd_view_state_from_view(address)->user_data;
        UI_Box *bar = &ui_nil_box;
        UI_Box *field = &ui_nil_box;
        for(UI_Box *box = ui_state->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, ui_state->root).next)
        {
          if(uishell_table_diag_keyed(box, str8_lit("table_filter_bar"))) { bar = box; }
          if(uishell_table_diag_keyed(box, str8_lit("###table_filter"))) { field = box; }
        }
        U64 all = state ? state->rows_count : 0;
        TableCheck(state && (state->filter_support & BINNACLE_QUICK_FILTER) && !ui_box_is_nil(bar) && !ui_box_is_nil(field),
                   "a table whose rows take a quick filter has a filter bar");
        TableCheck(all > 1 && str8_match(uishell_table_row_count(scratch.arena, all, state->rows_has_total, state->rows_total),
                                         push_str8f(scratch.arena, "%S rows", str8_from_u64(scratch.arena, all, 10, 0, ',')), 0),
                   "unfiltered, the bar counts the rows");
        if(state && !ui_box_is_nil(field))
        {
          Vec2F32 at = center_2f32(field->rect);
          UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at};
          UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at};
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, press, at, UIShell_TableDiagBar_Thumb, &part);
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, release, at, UIShell_TableDiagBar_Thumb, &part);
          TableCheck(state->filter_focused, "a press on the field gives it the keys");
          UI_Event typed = {.kind = UI_EventKind_Text, .string = str8_lit("bergen")};
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, typed, away, UIShell_TableDiagBar_Thumb, &part);
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          U64 bergen = state->rows_count;
          TableCheck(str8_match(str8(state->filter_buffer, state->filter_size), str8_lit("bergen"), 0) && bergen > 0 && bergen < all,
                     "typing in the field filters the rows");
          TableCheck(str8_match(uishell_table_row_count(scratch.arena, bergen, state->rows_has_total, state->rows_total),
                                push_str8f(scratch.arena, "%S of %S", str8_from_u64(scratch.arena, bergen, 10, 0, ','),
                                           str8_from_u64(scratch.arena, all, 10, 0, ',')), 0),
                     "filtered, the bar counts the rows shown of the total");
          // Matching case: the data spells it Bergen.
          state->filter_case = 1;
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          TableCheck(state->rows_count == 0, "matching case keeps no rows for the wrong case");
          state->filter_case = 0;
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          // A regex the source rejects: the rows stay as they were.
          state->filter_regex = 1;
          state->filter_size = 5;
          MemoryCopy(state->filter_buffer, "berg(", 5);
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          TableCheck(state->filter_rejected && state->rows_count == bergen,
                     "an invalid regex is not applied, and the rows stay filtered");
          state->filter_regex = 0;
          UI_Event escape = {.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel};
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, escape, away, UIShell_TableDiagBar_Thumb, &part);
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          TableCheck(state->filter_size == 0 && state->filter_focused && state->rows_count == all && !state->filter_rejected,
                     "Escape clears the filter and keeps the keys");
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, escape, away, UIShell_TableDiagBar_Thumb, &part);
          TableCheck(!state->filter_focused, "Escape in an empty field hands the keys back to the Grid");
          uishell_table_filter_from_find(state, str8_lit("halifax"));
          for(U32 frame = 0; frame < 2; frame += 1) { uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          TableCheck(state->rows_count > 0 && state->rows_count < all, "find's Filter shows only the rows matching its text");
          U8 long_text[sizeof(state->filter_buffer) + 1];
          MemorySet(long_text, 'a', sizeof(long_text) - 2);
          long_text[sizeof(long_text) - 2] = 0xC3;
          long_text[sizeof(long_text) - 1] = 0xA9;
          uishell_table_filter_from_find(state, str8(long_text, sizeof(long_text)));
          TableCheck(state->filter_size == sizeof(long_text) - 2, "find's Filter cuts a long text on a character");
          state->filter_size = 0;
        }
      }
    }
    // Copy (#787): a block selected and copied with the platform's copy
    // command lands on the clipboard as its cells' text, tab-separated; on
    // the huge table, every cell is too many, so nothing is copied and the
    // status line says why.
    {
      UIShell_TableDiagClip clip = {0};
      WM_ClipboardIO saved_clip = wm_clipboard_io;
      wm_clipboard_io = (WM_ClipboardIO){&clip, uishell_table_diag_clip_write, 0, 0};
      String8 names[] = {str8_lit("records"), str8_lit("huge")};
      for EachElement(n, names)
      {
        B32 huge = n == 1;
        CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), names[n], 1);
        RD_ViewAddress address = rd_view_address_from_cfg(view);
        UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
        {
          UI_Event none = {0};
          Vec2F32 away = v2f32(450, 300);
          UI_Box *part = &ui_nil_box, *grid_box = &ui_nil_box;
          for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          UIShell_TableState *state = (UIShell_TableState *)rd_view_state_from_view(address)->user_data;
          BinnacleSnapshot *snap = ui_box_is_nil(grid_box) ? 0 : &((UIShell_TableDraw *)grid_box->custom_draw_user_data)->snap;
          TableCheck(state && state->table && snap && snap->axes[BINNACLE_ROWS].strip_len > 2 && snap->axes[BINNACLE_COLS].strip_len > 2,
                     "the copy checks' table shows a block to select");
          if(state && state->table && snap && snap->axes[BINNACLE_ROWS].strip_len > 2 && snap->axes[BINNACLE_COLS].strip_len > 2)
          {
            BinnacleGrid *grid = wheelhouse_table_grid(state->table);
            BinnacleStripItem *rows = snap->axes[BINNACLE_ROWS].strip, *cols = snap->axes[BINNACLE_COLS].strip;
            U64 row_keys[2] = {rows[1].key, rows[2].key}, col_keys[2] = {cols[1].key, cols[2].key};
            // A click through the View, so the Grid has the keys. Dated well
            // back: the next check's first press on this box must not read as
            // its second click.
            Vec2F32 cell = v2f32(grid_box->rect.x0 + cols[1].offset + cols[1].size/2, grid_box->rect.y0 + rows[1].offset + rows[1].size/2);
            UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = cell, .timestamp_us = now_time_us() - 60*1000000ull};
            UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = cell};
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, press, cell, UIShell_TableDiagBar_Thumb, &part);
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, release, cell, UIShell_TableDiagBar_Thumb, &part);
            BinnacleAction a = {sizeof(a), huge ? BINNACLE_ACTION_SELECT_ALL : BINNACLE_ACTION_MOVE_FOCUS};
            for(U32 axis = 0; axis < (huge ? 1 : 2); axis += 1)
            {
              if(!huge) { a.args.move_focus = (BinnacleMoveFocus){axis, BINNACLE_FOCUS_ITEM, 1, 1}; }
              binnacle_grid_action(grid, &a);
            }
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part);
            clip.writes = 0;
            UI_Event copy = {.kind = UI_EventKind_Edit, .flags = UI_EventFlag_Copy|UI_EventFlag_KeepMark};
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, copy, away, UIShell_TableDiagBar_Thumb, &part);
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part);
            if(huge)
            {
              String8 status = uishell_table_text(wheelhouse_table_status(state->table));
              TableCheck(clip.writes == 0, "copying every cell of the huge table puts nothing on the clipboard");
              TableCheck(str8_match(str8_prefix(status, 24), str8_lit("Too many cells to copy ("), 0), "and its status line says why");
            }
            else
            {
              String8List lines = {0};
              for EachElement(r, row_keys)
              {
                String8 left = uishell_table_diag_cell(scratch.arena, state->table, row_keys[r], col_keys[0]);
                String8 right = uishell_table_diag_cell(scratch.arena, state->table, row_keys[r], col_keys[1]);
                str8_list_pushf(scratch.arena, &lines, "%S\t%S", left, right);
              }
              String8 want = str8_list_join(scratch.arena, &lines, &(StringJoin){.sep = str8_lit("\n")});
              TableCheck(clip.writes == 1 && clip.written == want.size && str8_match(str8(clip.bytes, clip.size), want, 0),
                         "a copied block lands on the clipboard once, as tab-separated lines of its cells");
            }
          }
        }
      }
      wm_clipboard_io = saved_clip;
    }
    // Column sizes (#535): the records table starts with its columns fitted
    // to their first values; over a border the pointer shows a resize, a
    // drag resizes with a guide, and a double-click fits a column to its
    // values, puts a row back to a line, and fits the row numbers.
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 1);
      RD_ViewAddress address = rd_view_address_from_cfg(view);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *part = &ui_nil_box, *grid_box = &ui_nil_box;
        for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
        UIShell_TableState *state = (UIShell_TableState *)rd_view_state_from_view(address)->user_data;
        UIShell_TableDraw *d = ui_box_is_nil(grid_box) ? 0 : (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        TableCheck(d != 0 && d->snap.axes[BINNACLE_COLS].strip_len > 2, "the records table shows its columns");
        if(d != 0 && d->snap.axes[BINNACLE_COLS].strip_len > 2)
        {
          BinnacleGrid *grid = wheelhouse_table_grid(state->table);
          // The name column, the second.
          size_t c = 1;
          B32 complete = 0;
          WheelhouseTableWindow window = uishell_table_window(scratch.arena, state->table, &d->snap);
          F32 fit = uishell_table_fit_width(state, &d->snap, &window, c, &complete);
          // The window says what each cell and header says alone (flotilla#5059).
          {
            BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS], *cols = &d->snap.axes[BINNACLE_COLS];
            B32 same = window.rows_len == rows->strip_len && window.cols_len == cols->strip_len && rows->strip_len != 0;
            for(size_t r = 0; same && r < rows->strip_len; r += 1)
            {
              for(size_t cc = 0; same && cc < cols->strip_len; cc += 1)
              {
                if(!rows->strip[r].has_key || !cols->strip[cc].has_key) { continue; }
                WheelhouseTableCell *wc = &window.cells[r*window.cols_len + cc];
                String8 got = push_str8_copy(scratch.arena, uishell_table_text(wc->text));
                U32 align = 0;
                String8 want = uishell_table_text(wheelhouse_table_cell(state->table, rows->strip[r].key, cols->strip[cc].key, &align));
                same = str8_match(got, want, 0) && align == wc->align;
              }
            }
            for(size_t cc = 0; same && cc < cols->strip_len; cc += 1)
            {
              if(!cols->strip[cc].has_key) { continue; }
              String8 got = push_str8_copy(scratch.arena, uishell_table_text(window.col_headers[cc]));
              String8 want = uishell_table_text(wheelhouse_table_header(state->table, BINNACLE_COLS, cols->strip[cc].key, cols->strip[cc].position));
              same = str8_match(got, want, 0);
            }
            TableCheck(same, "a table's window holds the text of each cell and header it shows");
          }
          F32 start = ceil_f32(Clamp(UISHELL_TABLE_FIT_MIN_DIGITS*state->digit, fit, UISHELL_TABLE_FIT_MAX_DIGITS*state->digit));
          TableCheck(complete && d->snap.axes[BINNACLE_COLS].strip[c].size == start && start != 14.f*state->digit,
                     "a records table's columns start fitted to their first values");
          U64 key = d->snap.axes[BINNACLE_COLS].strip[c].key;
          F32 header_y = grid_box->rect.y0 + d->snap.axes[BINNACLE_ROWS].header/2;
          F32 border_x = grid_box->rect.x0 + d->snap.axes[BINNACLE_COLS].strip[c].offset + d->snap.axes[BINNACLE_COLS].strip[c].size + 0.5f;
          Vec2F32 border = v2f32(border_x, header_y);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, border, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          TableCheck(d->snap.cursor == BINNACLE_CURSOR_RESIZE_COLS && grid_box->hover_cursor == WM_Cursor_LeftRight,
                     "over a column's border the pointer shows a resize");
          // A drag of the border resizes the column, a guide at its edge.
          // Presses a second apart count as single clicks.
          U64 at = now_time_us();
          UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = border, .timestamp_us = at};
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, press, border, UIShell_TableDiagBar_Thumb, &part);
          Vec2F32 dragged = v2f32(border.x + 30, border.y);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, dragged, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          TableCheck(d->snap.has_resize_guide && d->snap.resize_guide.axis == BINNACLE_COLS &&
                     abs_f32(grid_box->rect.x0 + d->snap.resize_guide.offset - dragged.x) < 1.5f,
                     "a drag of a column's border draws a guide at the pointer");
          UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = dragged};
          uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, release, dragged, UIShell_TableDiagBar_Thumb, &part);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, dragged, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          F32 resized = d->snap.axes[BINNACLE_COLS].strip[c].size;
          TableCheck(!d->snap.has_resize_guide && abs_f32(resized - (start + 30)) < 1.5f, "the release leaves the column resized");
          // A double-click on the border fits the column, past the starting
          // fit's limits.
          border.x = dragged.x;
          for(U32 click = 0; click < 2; click += 1)
          {
            at += click == 0 ? 2000000 : 100000;
            UI_Event down = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = border, .timestamp_us = at};
            UI_Event up = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = border};
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, down, border, UIShell_TableDiagBar_Thumb, &part);
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, up, border, UIShell_TableDiagBar_Thumb, &part);
          }
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          window = uishell_table_window(scratch.arena, state->table, &d->snap);
          fit = uishell_table_fit_width(state, &d->snap, &window, c, &complete);
          TableCheck(d->snap.axes[BINNACLE_COLS].strip[c].key == key && d->snap.axes[BINNACLE_COLS].strip[c].size == fit,
                     "a double-click on a column's border fits it to its header and values");
          // A row made taller goes back to a line.
          BinnacleAxisSnapshot *rows = &d->snap.axes[BINNACLE_ROWS];
          size_t r = 2;
          binnacle_grid_set_size(grid, BINNACLE_ROWS, rows->strip[r].key, 3*state->line);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          rows = &d->snap.axes[BINNACLE_ROWS];
          Vec2F32 row_border = v2f32(grid_box->rect.x0 + d->snap.axes[BINNACLE_COLS].header/2,
                                     grid_box->rect.y0 + rows->strip[r].offset + rows->strip[r].size - 0.5f);
          F32 tall = rows->strip[r].size;
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, row_border, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          TableCheck(d->snap.cursor == BINNACLE_CURSOR_RESIZE_ROWS && grid_box->hover_cursor == WM_Cursor_UpDown,
                     "over a row's border the pointer shows a resize");
          for(U32 click = 0; click < 2; click += 1)
          {
            at += click == 0 ? 2000000 : 100000;
            UI_Event down = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = row_border, .timestamp_us = at};
            UI_Event up = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = row_border};
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, down, row_border, UIShell_TableDiagBar_Thumb, &part);
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, up, row_border, UIShell_TableDiagBar_Thumb, &part);
          }
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          rows = &d->snap.axes[BINNACLE_ROWS];
          TableCheck(tall == 3*state->line && rows->strip[r].size == state->line, "a double-click on a row's border puts it back to a line");
          // The row numbers, squeezed, fit their labels again.
          binnacle_grid_set_header(grid, BINNACLE_COLS, 6.f);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          // Its edge is grabbed where it meets the column headers.
          Vec2F32 band_edge = v2f32(grid_box->rect.x0 + 6.f + 0.5f, header_y);
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, band_edge, UIShell_TableDiagBar_Thumb, &part); }
          for(U32 click = 0; click < 2; click += 1)
          {
            at += click == 0 ? 2000000 : 100000;
            UI_Event down = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = band_edge, .timestamp_us = at};
            UI_Event up = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = band_edge};
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, down, band_edge, UIShell_TableDiagBar_Thumb, &part);
            uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, up, band_edge, UIShell_TableDiagBar_Thumb, &part);
          }
          for(U32 frame = 0; frame < 2; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, away, UIShell_TableDiagBar_Thumb, &part); }
          d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          rows = &d->snap.axes[BINNACLE_ROWS];
          F32 widest = 0;
          window = uishell_table_window(scratch.arena, state->table, &d->snap);
          for(size_t i = 0; i < rows->headers_len; i += 1)
          {
            if(!rows->headers[i].has_key) { continue; }
            String8 label = uishell_table_header_label(scratch.arena, uishell_table_text(window.row_headers[i]), &rows->headers[i]);
            widest = Max(widest, uishell_rt_table_cell_width(state->cell_text, label, 1));
          }
          TableCheck(widest > 6.f && d->snap.axes[BINNACLE_COLS].header == widest, "a double-click on the row numbers' edge fits their labels");
        }
      }
      rd_fixture_remove(view);
    }
    // Column menu (#577): a column that takes conditions has a caret at its
    // header's end, the ids none; the caret, or Alt+Down on the focused
    // column, opens the column's menu. Unticking a value in its checklist
    // writes `not OneOf` and a chip names it; the text row asks for a Text
    // condition; comparisons write once their field holds a value; the
    // chip's × and Clear remove conditions, and Escape closes the menu.
    {
      CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), str8_lit("records"), 1);
      RD_ViewAddress address = rd_view_address_from_cfg(view);
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
      {
        UI_Event none = {0};
        Vec2F32 away = v2f32(450, 300);
        UI_Box *part = &ui_nil_box, *grid_box = &ui_nil_box;
#define MenuFrames(n, at) for(U32 frame_ = 0; frame_ < (n); frame_ += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, none, (at), UIShell_TableDiagBar_Thumb, &part); }
#define MenuEvent(e, at) do { UI_Event e_ = (e); uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Classic, e_, (at), UIShell_TableDiagBar_Thumb, &part); } while(0)
#define MenuClick(string) do { UI_Box *b_ = uishell_table_diag_box(str8_lit(string)); TableCheck(!ui_box_is_nil(b_), "the menu shows " string); \
          if(!ui_box_is_nil(b_)) { Vec2F32 at_ = center_2f32(b_->rect); MenuFrames(1, at_); \
          MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at_}), at_); \
          MenuEvent(((UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at_}), at_); MenuFrames(2, away); } } while(0)
#define MenuClickF(fmt, ...) do { UI_Box *b_ = uishell_table_diag_box(push_str8f(scratch.arena, fmt, __VA_ARGS__)); TableCheck(!ui_box_is_nil(b_), "the bar shows the chip"); \
          if(!ui_box_is_nil(b_)) { Vec2F32 at_ = center_2f32(b_->rect); MenuFrames(1, at_); \
          MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at_}), at_); \
          MenuEvent(((UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at_}), at_); MenuFrames(2, away); } } while(0)
#define MenuType(text) do { MenuEvent(((UI_Event){.kind = UI_EventKind_Text, .string = str8_lit(text)}), away); MenuFrames(2, away); } while(0)
        MenuFrames(3, away);
        UIShell_TableState *state = (UIShell_TableState *)rd_view_state_from_view(address)->user_data;
        U64 all = state->rows_count;
        TableCheck(!ui_box_is_nil(uishell_table_diag_box(str8_lit("###table_caret_4"))), "a column that takes conditions has a caret");
        TableCheck(ui_box_is_nil(uishell_table_diag_box(str8_lit("###table_caret_0"))), "the ids, which take none, have no caret");
        // The port column's caret opens its menu: the checklist's head,
        // then its values with counts, blanks first.
        MenuClick("###table_caret_4");
        TableCheck(state->menu_open && state->menu_key == 4 && ui_ctx_menu_is_open(uishell_table_menu_key(state)), "the caret opens its column's menu");
        WheelhouseTableMenu m = wheelhouse_table_menu(state->table);
        TableCheck(m.open && m.one_of && m.takes_text && m.listed && m.head_ticked && m.value_count > 2, "the menu lists the column's values, all ticked");
        TableCheck(str8_match(uishell_table_text(wheelhouse_table_menu_value(state->table, 0).label), str8_lit("(null)"), 0), "the blanks come first");
        size_t bergen = 0;
        U64 bergens = 0;
        for(size_t i = 0; i < m.value_count; i += 1)
        {
          WheelhouseTableMenuValue v = wheelhouse_table_menu_value(state->table, i);
          if(str8_match(uishell_table_text(v.label), str8_lit("Bergen"), 0)) { bergen = i; bergens = v.count; }
        }
        TableCheck(bergens > 0, "Bergen is listed with its count");
        // Unticking Bergen leaves the other rows, under a chip.
        {
          String8 row = push_str8f(scratch.arena, "###menu_value_%I64u", (U64)(bergen + 1));
          UI_Box *b = uishell_table_diag_box(row);
          TableCheck(!ui_box_is_nil(b), "Bergen's row is shown");
          if(!ui_box_is_nil(b))
          {
            Vec2F32 at = center_2f32(b->rect);
            MenuFrames(1, at);
            MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at}), at);
            MenuEvent(((UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at}), at);
            MenuFrames(3, away);
          }
        }
        TableCheck(state->rows_count == all - bergens, "unticking a value leaves the rows without it");
        TableCheck(wheelhouse_table_chips(state->table) == 1 &&
                   str8_match(uishell_table_text(wheelhouse_table_chip(state->table, 0).text), str8_lit("port: not Bergen"), 0),
                   "a chip names the condition");
        TableCheck(state->menu_open, "the menu stays open while its rows are used");
        // The text row: typed text asks for a Text condition.
        MenuClick("###menu_text");
        MenuType("en");
        TableCheck(wheelhouse_table_chips(state->table) == 2 &&
                   str8_match(uishell_table_text(wheelhouse_table_chip(state->table, 1).text), str8_lit("port: en"), 0),
                   "typing in the text row asks for a Text condition");
        // The first chip's × removes its condition (the click, outside the
        // menu, closes it); the other chip opens its column's menu, showing
        // the text still asked for.
        MenuClickF("###table_chip_x_%I64x", uishell_table_chip_id(state->table, 0));
        TableCheck(wheelhouse_table_chips(state->table) == 1 &&
                   str8_match(uishell_table_text(wheelhouse_table_chip(state->table, 0).text), str8_lit("port: en"), 0),
                   "a chip's × removes its condition");
        MenuClickF("###table_chip_%I64x", uishell_table_chip_id(state->table, 0));
        TableCheck(state->menu_open && state->menu_key == 4 &&
                   str8_match(uishell_table_field_text(&state->menu_text), str8_lit("en"), 0),
                   "a chip opens its column's menu, showing what is asked for");
        // Clear removes the column's conditions.
        MenuClick("###menu_clear");
        TableCheck(wheelhouse_table_chips(state->table) == 0 && state->rows_count == all && state->menu_text.size == 0,
                   "Clear removes the column's conditions");
        // Escape closes the menu.
        MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel}), away);
        MenuFrames(2, away);
        TableCheck(!state->menu_open, "Escape closes the menu");
        // Alt+Down opens the focused column's menu: the weight's, which
        // compares numbers; a comparison is asked for once its field holds
        // a number.
        UIShell_TableDraw *d = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
        BinnacleAxisSnapshot *cols = &d->snap.axes[BINNACLE_COLS], *rows = &d->snap.axes[BINNACLE_ROWS];
        for(size_t c = 0; c < cols->strip_len; c += 1)
        {
          if(cols->strip[c].key != 2) { continue; }
          Vec2F32 cell = v2f32(grid_box->rect.x0 + cols->strip[c].offset + cols->strip[c].size/2,
                               grid_box->rect.y0 + rows->strip[3].offset + rows->strip[3].size/2);
          MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = cell, .timestamp_us = now_time_us()}), cell);
          MenuEvent(((UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = cell}), cell);
          MenuFrames(2, away);
        }
        TableCheck(state->focus_col_has && state->focus_col_key == 2, "a cell click focuses its column");
        MenuEvent(((UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Down, .modifiers = WM_Modifier_Alt}), away);
        MenuFrames(2, away);
        TableCheck(state->menu_open && state->menu_key == 2, "Alt+Down opens the focused column's menu");
        m = wheelhouse_table_menu(state->table);
        TableCheck(m.compared == WHEELHOUSE_TABLE_COMPARE_NUMBERS, "the weight compares numbers");
        MenuClick("###menu_step_5");
        TableCheck(wheelhouse_table_chips(state->table) == 0 && state->menu_step == 5, "a comparison without a value asks for nothing");
        MenuClick("###menu_low");
        MenuType("500");
        TableCheck(wheelhouse_table_chips(state->table) == 1 &&
                   str8_match(uishell_table_text(wheelhouse_table_chip(state->table, 0).text), str8_lit("weight: > 500"), 0) &&
                   state->rows_count > 0 && state->rows_count < all,
                   "a number in the comparison's field asks for the comparison");
        MenuType("x");
        TableCheck(wheelhouse_table_chips(state->table) == 0 && state->menu_step == 5 &&
                   str8_match(uishell_table_field_text(&state->menu_low), str8_lit("500x"), 0),
                   "a field that holds no number drops the comparison and keeps what is typed");
#undef MenuFrames
#undef MenuEvent
#undef MenuClick
#undef MenuClickF
#undef MenuType
      }
      rd_fixture_remove(view);
    }
    // What the row says of a count, partial or in collapsed groups.
    {
      WheelhouseTableFind one = {.open = 1, .total = 1};
      WheelhouseTableFind many = {.open = 1, .total = 12345, .partial = 1, .hidden = 2, .stepped = 1, .has_index = 1, .index = 1233};
      TableCheck(str8_match(uishell_table_find_count(scratch.arena, one, 0), str8_lit("1 match"), 0), "one match");
      TableCheck(str8_match(uishell_table_find_count(scratch.arena, many, 1), str8_lit("1,234 of 12,345+, 2 in collapsed groups"), 0),
                 "a partial count with matches in collapsed groups");
      TableCheck(str8_match(uishell_table_find_count(scratch.arena, many, 0), str8_lit("12,345+ matches, 2 in collapsed groups"), 0),
                 "a step whose match left counts again");
      TableCheck(uishell_table_find_count(scratch.arena, (WheelhouseTableFind){0}, 0).size == 0, "nothing while find is closed");
    }

    // Cell text (#624): laid out with parley, right-aligned cells in
    // tabular figures, so a column of numbers lines up; and what painting a
    // scrolling table costs, its layouts cached.
    {
      String8 bench_names[] = {str8_lit("records"), str8_lit("huge")};
      for EachElement(n, bench_names)
      {
        CFG_Node *view = rd_fixture_view(panel, str8_lit("table"), bench_names[n], 1);
        UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = rd_view_address_from_cfg(view), .view = rd_view_address_from_cfg(view))
        {
          UI_Event none = {0};
          Vec2F32 away = v2f32(450, 300);
          UI_Box *part = &ui_nil_box, *grid_box = &ui_nil_box;
          for(U32 frame = 0; frame < 3; frame += 1) { grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Overlay, none, away, UIShell_TableDiagBar_Thumb, &part); }
          if(ui_box_is_nil(grid_box)) { TableCheck(0, "the table View builds its grid"); continue; }
          UIShell_TableDraw *td = (UIShell_TableDraw *)grid_box->custom_draw_user_data;
          UIShell_RtCellText *ct = (UIShell_RtCellText *)td->text_user;
          TableCheck(td->draw_text == uishell_rt_table_cell_text && ct != 0, "the table View paints its text with the cell painter");
          if(ct == 0) { continue; }
          if(n == 0)
          {
            F32 width[2][2] = {0};
            String8 figures[2] = {str8_lit("1111"), str8_lit("8888")};
            for EachIndex(right, 2) for EachIndex(f, 2)
            {
              UIShell_RtLayoutEntry *e = uishell_rt_cell_layout(ct->layouts, ct->theme, figures[f], 400, (B32)right);
              width[right][f] = e && e->layout->text.line_count ? e->layout->text.lines[0].width : 0;
            }
            TableCheck(width[1][0] > 0 && width[1][0] == width[1][1], "right-aligned cells set figures at one width");
            printf("TABLE_FIGURES proportional=%.2f/%.2f tabular=%.2f/%.2f\n", width[0][0], width[0][1], width[1][0], width[1][1]);
          }
          BinnacleGrid *grid = wheelhouse_table_grid(td->table);
          U64 frames = 300, paint_us = 0, layouts = ct->layouts->layouts;
          for(U64 i = 0; i < frames; i += 1)
          {
            BinnacleAction a = {sizeof(a), BINNACLE_ACTION_SCROLL};
            a.args.scroll = (BinnacleScroll){0, (i/100)%2 ? -13.f : 13.f};
            binnacle_grid_action(grid, &a);
            grid_box = uishell_table_diag_view_frame(ws, view, UI_ScrollBarStyle_Overlay, none, away, UIShell_TableDiagBar_Thumb, &part);
            if(ui_box_is_nil(grid_box)) { break; }
            U64 begin = now_time_us();
            DR_BucketScope(dr_bucket_make()) { grid_box->custom_draw(grid_box, grid_box->custom_draw_user_data); }
            paint_us += now_time_us() - begin;
          }
          U64 laid_out = ct->layouts->layouts - layouts;
          printf("TABLE_PAINT_BENCH table=%.*s paint_us=%.1f layouts=%llu\n", str8_varg(bench_names[n]), (F64)paint_us/frames,
                 (unsigned long long)laid_out);
          // About 500 cells come into view over the scroll; a layout per
          // cell per frame would be tens of thousands.
          TableCheck(laid_out < 2000, "a scrolling table lays out only the cells that come into view");
        }
      }
    }

    ui_set_active_scroll_bar_style(saved_style);
    ws->sidebar = saved_sidebar;
    ui_select_state(saved_ui);
  }

  // A timed frame request bounds the event wait: a blocking wait returns by
  // its deadline, and the bound applies to one wait.
  {
    wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now});
    U64 begin = now_time_us(), deadline = begin + 40000;
    U64 waits = 0, empty = 0;
    while(now_time_us() < deadline && now_time_us() < begin + 1000000)
    {
      WM_EventList got = wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Time, deadline});
      waits += 1; empty += got.count == 0;
    }
    U64 end = now_time_us();
    printf("TABLE_WAIT waits=%llu empty=%llu us=%llu\n", (unsigned long long)waits, (unsigned long long)empty, (unsigned long long)(end-begin));
    TableCheck(end >= deadline && end < deadline + 50000, "a blocking wait returns at its deadline");
    wm_set_wait_deadline(end + 1000);
    wm_take_wait_timeout_us();
    TableCheck(wm_take_wait_timeout_us() == max_U64, "a wait deadline bounds one wait");
  }

  // An empty table says "No rows" in its body, unless its status line is
  // saying why it has none; a table with rows says nothing.
  {
    WheelhouseText header[] = {{(U8 *)"A", 1}, {(U8 *)"B", 1}};
    WheelhouseTable *headed = wheelhouse_table_open_cells(header, 2, 1, 0, line, digit);
    BinnacleSnapshot none = uishell_table_diag_frame(headed, 900, 600, 0);
    TableCheck(headed != 0 && str8_match(uishell_table_empty_message(&none, str8_zero()), str8_lit("No rows"), 0),
               "an empty table says No rows");
    TableCheck(uishell_table_empty_message(&none, str8_lit("Connecting…")).size == 0,
               "a table still connecting leaves it to the status line");
    wheelhouse_table_free(headed);
    WheelhouseTable *records = wheelhouse_table_open((WheelhouseText){(U8 *)"records", 7}, line, digit, 0, 0);
    BinnacleSnapshot some = uishell_table_diag_frame(records, 900, 600, 0);
    TableCheck(some.axes[BINNACLE_ROWS].count != 0 && uishell_table_empty_message(&some, str8_zero()).size == 0,
               "a table with rows says nothing in its body");
    BinnacleTextQuery nothing = {.text = {(U8 *)"no such text", 12}};
    binnacle_grid_set_quick_filter(wheelhouse_table_grid(records), BINNACLE_ROWS, &nothing);
    BinnacleSnapshot filtered = uishell_table_diag_frame(records, 900, 600, 0);
    TableCheck(str8_match(uishell_table_empty_message(&filtered, str8_zero()), str8_lit("No rows match the filter"), 0),
               "a table whose filter keeps no rows says so");
    wheelhouse_table_free(records);
  }

  // Frame cost: the 10^15-row table costs about what 1,000 rows do.
  F64 records_us = uishell_table_diag_bench(str8_lit("records"), line, digit);
  F64 huge_us = uishell_table_diag_bench(str8_lit("huge"), line, digit);
  uishell_table_diag_bench(str8_lit("live"), line, digit);
  TableCheck(huge_us <= records_us*3 + 50, "a huge table's frame costs about a small one's");

  if(failures == 0) { printf("table diagnostics passed\n"); }
  scratch_end(scratch);
  return failures == 0;
}

// --table_screenshot: once the table View has painted a few frames, write
// the window to a PPM and exit (macOS).
global String8 uishell_table_screenshot_path;

internal B32
uishell_table_screenshot(RD_WindowState *ws)
{
  B32 ok = 0;
#if OS_MAC
  Temp scratch = scratch_begin(0, 0);
  R_Readback rb = uishell_overview_benchmark_readback(scratch.arena, ws);
  if(rb.format == R_Tex2DFormat_BGRA8 && rb.data.size == (U64)rb.size.x*rb.size.y*4)
  {
    U64 count = (U64)rb.size.x*rb.size.y;
    U8 *rgb = push_array_no_zero(scratch.arena, U8, count*3);
    for(U64 i = 0; i < count; i += 1) { rgb[3*i] = rb.data.str[4*i+2]; rgb[3*i+1] = rb.data.str[4*i+1]; rgb[3*i+2] = rb.data.str[4*i]; }
    String8List output = {0};
    str8_list_push(scratch.arena, &output, push_str8f(scratch.arena, "P6\n%i %i\n255\n", rb.size.x, rb.size.y));
    str8_list_push(scratch.arena, &output, str8(rgb, count*3));
    ok = write_data_list_to_file_path(uishell_table_screenshot_path, output);
  }
  scratch_end(scratch);
#endif
  return ok;
}
