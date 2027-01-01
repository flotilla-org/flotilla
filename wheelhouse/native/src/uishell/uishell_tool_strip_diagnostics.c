// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The tool strip (uishell_tool_strip.c) over a canned list, at each width in a
// dark and a light theme: its names fit, what it says and where it is
// scrolled move no entry, and the keys stay on theirs as it widens.

#define StripCheck(condition, label) do { B32 pass_ = (condition); failures += !pass_; fprintf(stderr, "%s tool strip: %s, %s\n", pass_ ? "PASS" : "FAIL", label, where); } while(0)

typedef struct UIShell_StripDiag UIShell_StripDiag;
struct UIShell_StripDiag
{
  RD_WindowState *ws;
  UI_Theme *theme;
  WheelhouseStrip strip;
  Vec2F32 size;
};

#define StripText(s) {(U8 *)(s), sizeof(s)-1}
#define StripEntryOf(k, n, s, i, st, f, c) {.key = StripText(k), .name = StripText(n), .says = StripText(s), .icon = StripText(i), .status = StripText(st), .flags = (f), .count = (c)}

internal UI_Box *
uishell_tool_strip_diag_frame(UIShell_StripDiag *d, UI_Event *event)
{
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event) { node.v = *event; events = (UI_EventList){&node, &node, 1}; }
  // Animations land at once: only where things come to rest is checked.
  UI_AnimationInfo animation = {.scroll_animation_rate = 1, .hot_animation_rate = 1};
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = event && event->kind == UI_EventKind_Scroll ? event->pos : v2f32(-100, -100);
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(rd_font_size())
  { uishell_tool_strip_build(d->ws, r2f32p(0, 0, d->size.x, d->size.y), &cfg_nil_node, &d->strip); }
  ui_end_build();
  return ui_box_from_key(ui_key_from_stringf(ui_state->root->key, "###tool_strip_%I64u", cfg_nil_node.id));
}

internal UI_Box *
uishell_tool_strip_diag_frames(UIShell_StripDiag *d, U32 count)
{
  UI_Box *root = &ui_nil_box;
  for(U32 i = 0; i < count; i += 1) { root = uishell_tool_strip_diag_frame(d, 0); }
  return root;
}

// The name of the first entry with its middle in sight.
internal String8
uishell_tool_strip_diag_top(UIShell_StripDiag *d, UI_Box *list)
{
  for(U64 s = 0; s < d->strip.section_count; s += 1)
  {
    for(U64 i = 0; i < d->strip.sections[s].entry_count; i += 1)
    {
      const WheelhouseStripEntry *entry = &d->strip.sections[s].entries[i];
      if(center_2f32(ui_box_from_key(uishell_tool_strip_entry_key(uishell_sidebar_string(entry->key)))->rect).y > list->rect.y0) { return uishell_sidebar_string(entry->name); }
    }
  }
  return str8_zero();
}

internal B32
uishell_tool_strip_diagnostics(RD_WindowState *ws)
{
  U32 failures = 0;
  Temp scratch = scratch_begin(0, 0);
  WheelhouseStripEntry agents[] = {
    StripEntryOf("slot/coder", "coder", "Waiting", "agent", "Live", WHEELHOUSE_STRIP_ATTENTION|WHEELHOUSE_STRIP_FOCUSED, 0),
    StripEntryOf("slot/reviewer", "reviewer", "Working", "agent", "Live", 0, 0),
  };
  WheelhouseStripEntry empty[] = {
    StripEntryOf("document/tasks", "Tasks", "None yet", "tasks", "", WHEELHOUSE_STRIP_WEAK, 0),
    StripEntryOf("document/checklist", "Checklist", "Not read yet", "checklist", "", WHEELHOUSE_STRIP_WEAK, 0),
    StripEntryOf("slot/files", "Files", "Not shown", "folder", "", WHEELHOUSE_STRIP_WEAK, 0),
  };
  WheelhouseStripEntry filled[] = {
    StripEntryOf("document/tasks", "Tasks", "3 of 120", "tasks", "", WHEELHOUSE_STRIP_HAS_COUNT, 117),
    StripEntryOf("document/checklist", "Checklist", "2 of 4", "checklist", "", WHEELHOUSE_STRIP_HAS_COUNT, 2),
    StripEntryOf("slot/files", "Files", "", "folder", "", 0, 0),
  };
  WheelhouseStripEntry places[] = {
    StripEntryOf("entity/project", "Wheelhouse", "Active", "folder", "Active", 0, 0),
    StripEntryOf("entity/cr", "#6110", "CI failing", "merge", "ci_failing", 0, 0),
    StripEntryOf("entity/issue", "#484", "Issue", "issue", "", 0, 0),
    StripEntryOf("entity/buoy", "North buoy", "Buoy", "nobody knows this", "", 0, 0),
  };
  WheelhouseStripSection sections[] = {
    {StripText("Agents"), agents, ArrayCount(agents)}, {StripText("Views"), empty, ArrayCount(empty)}, {StripText("Go to"), places, ArrayCount(places)},
  };
  UIShell_StripDiag diag = {.ws = ws}, *d = &diag;
  d->strip = (WheelhouseStrip){.sections = sections, .section_count = ArrayCount(sections), .has_layout = 1, .layout_title = StripText("Layout"),
                               .layout_name = StripText("Agents and overview"), .layout_says = StripText(""), .shown = 1};
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui;
  B32 saved_focus = ws->tool_strip_focused;
  F32 em = rd_font_size(), narrow = uishell_tool_strip_narrow_px(em), wide = ceil_f32(em*19);
  struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  for EachElement(t, themes) for(U32 w = 0; w < 2; w += 1)
  {
    char *where = (char *)push_str8f(scratch.arena, "%s, %s", w ? "wide" : "narrow", themes[t].name).str;
    ws->ui = ui_state_alloc();
    ui_select_state(ws->ui);
    ws->tool_strip_focused = 0;
    d->theme = rd_theme_from_name_and_colors(str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
    d->size = v2f32(w ? wide : narrow, em*50);
    sections[1].entries = empty;
    UI_Box *root = uishell_tool_strip_diag_frames(d, 3);
    UIShell_Look look = {0};
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(em) { look = uishell_look(); }

    U64 cut = uishell_diag_labels_cut(&look, root, where), short_of_room = 0;
    for(UI_Box *b = root; w && !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
    {
      if(!(b->flags & UI_BoxFlag_DrawText) || b->flags & UI_BoxFlag_DisableTextTrunc) { continue; }
      F32 needs = b->display_fruns.dim.x, has = dim_2f32(b->rect).x;
      String8 text = ui_box_display_string(b);
      if(needs > has) { short_of_room += 1; fprintf(stderr, "  %s: \"%.*s\" needs %.2f and has %.2f\n", where, str8_varg(text), needs, has); }
    }
    StripCheck(cut == 0 && short_of_room == 0, "every name and state fits");
    B32 icon_font = 0;
    String8 mark = uishell_tool_strip_glyph(str8_lit("nobody knows this"), &icon_font);
    UI_Box *unknown = ui_box_from_key(ui_key_from_string(uishell_tool_strip_entry_key(str8_lit("entity/buoy")), str8_lit("icon")));
    StripCheck(mark.size && icon_font && str8_match(ui_box_display_string(unknown), mark, 0), "a kind with no icon has the plain mark");

    UIShell_DiagPlaces still = uishell_diag_places(scratch.arena, root);
    sections[1].entries = filled;
    root = uishell_tool_strip_diag_frames(d, 2);
    // What an entry says ends at the edge, so a longer one starts sooner.
    for(U64 i = 0; i < still.count; i += 1)
    {
      for EachElement(e, empty)
      {
        UI_Key entry = uishell_tool_strip_entry_key(uishell_sidebar_string(empty[e].key));
        if(ui_key_match(still.v[i].key, ui_key_from_string(entry, str8_lit("says")))) { still.v[i].key = ui_key_zero(); }
      }
    }
    StripCheck(uishell_diag_places_moved(still, root, &ui_nil_box, where) == 0, "a count moves nothing");

    // Widened or narrowed in a short window, the entry at the top stays there
    // and the keys stay where they are.
    d->size.y = em*16;
    ws->tool_strip_focused = 1;
    uishell_tool_strip_diag_frames(d, 2);
    UI_Box *list = ui_box_from_key(ui_key_from_string(root->key, str8_lit("list")));
    UI_Event scroll = {.kind = UI_EventKind_Scroll, .pos = v2f32(em, em*4), .delta_2f32 = v2f32(0, em*3)};
    for(U32 i = 0; i < 2; i += 1) { uishell_tool_strip_diag_frame(d, &scroll); }
    uishell_tool_strip_diag_frames(d, 2);
    UI_Key keyed = root->default_nav_focus_hot_key;
    String8 before = uishell_tool_strip_diag_top(d, list);
    F32 off = list->view_off.y;
    d->size.x = w ? narrow : wide;
    root = uishell_tool_strip_diag_frames(d, 3);
    String8 after = uishell_tool_strip_diag_top(d, list);
    if(!str8_match(before, after, 0)) { fprintf(stderr, "  \"%.*s\" was at the top, then \"%.*s\"\n", str8_varg(before), str8_varg(after)); }
    StripCheck(off > 0 && !str8_match(before, str8_lit("coder"), 0) && str8_match(before, after, 0), "its place in the list is kept as its width changes");
    StripCheck(!ui_key_match(keyed, ui_key_zero()) && ui_key_match(keyed, root->default_nav_focus_hot_key), "the keys stay on their entry as its width changes");
    ui_state_release(ws->ui);
  }
  ws->tool_strip_focused = saved_focus;
  if(ws->sidebar) { ws->sidebar->strip_drawn = ws->sidebar->strip_had_keys = 0; }
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  scratch_end(scratch);
  fprintf(stderr, "tool strip diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  return failures == 0;
}
#undef StripCheck
#undef StripText
#undef StripEntryOf
