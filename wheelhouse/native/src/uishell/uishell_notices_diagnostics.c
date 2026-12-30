// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The footer, the notices' count and list, in the running application
// (docs/design/notices.md). The core's tests have the store's own rules; these
// check what a window does with them, by commands and the pointer. The time is
// the diagnostic's.

#define NoticesCheck(pass, ...) do { B32 pass_ = (pass); d->failures += !pass_; fprintf(stderr, "%s notices: ", pass_ ? "PASS" : "FAIL"); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); } while(0)

internal B32 uishell_diag_write_bucket(Vec2S32 size, DR_Bucket *bucket, String8 path);

global String8 uishell_notices_diag_screenshots_dir;

typedef struct UIShell_NoticesDiagnostic UIShell_NoticesDiagnostic;
struct UIShell_NoticesDiagnostic
{
  UIShell_ArrangeDiagnostic a;
  U32 failures;
  // The pictures' theme and width.
  char *look;
};

// The box named `name` in `parent`'s, or the nil box.
internal UI_Box *
uishell_notices_diag_in(UIShell_NoticesDiagnostic *d, UI_Box *parent, char *name)
{
  return ui_box_is_nil(parent) ? parent : uishell_arrange_diag_box(&d->a, parent->key, name);
}

internal UI_Box *
uishell_notices_diag_root(UIShell_NoticesDiagnostic *d, char *name)
{
  return uishell_arrange_diag_box(&d->a, ui_key_zero(), name);
}

// The box built this frame showing `text`, under any parent.
internal UI_Box *
uishell_notices_diag_text(UIShell_NoticesDiagnostic *d, UI_Box *root, String8 text)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b->flags & UI_BoxFlag_DrawText && str8_match(ui_box_display_string(b), text, 0)) { return b; }
  }
  return &ui_nil_box;
}

// What stands in the window's footer.
internal UI_Box *
uishell_notices_diag_footer(UIShell_NoticesDiagnostic *d)
{
  UI_Box *root = d->a.ws->ui->root;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(ui_key_match(b->key, ui_key_from_string(b->ancestor_key, str8_lit("###sidebar_footer")))) { return b; }
  }
  return &ui_nil_box;
}

internal void
uishell_notices_diag_click(UIShell_NoticesDiagnostic *d, UI_Box *box)
{
  if(ui_box_is_nil(box)) { return; }
  uishell_arrange_diag_click(&d->a, center_2f32(box->rect));
  uishell_arrange_diag_frames(&d->a, 3);
}

// The window as its last frame drew it.
internal void
uishell_notices_diag_picture(UIShell_NoticesDiagnostic *d, char *state)
{
  Temp scratch = scratch_begin(0, 0);
  // Off everything, so nothing is lit.
  d->a.mouse = v2f32(-10000, -10000);
  uishell_arrange_diag_frames(&d->a, 3);
  String8 path = push_str8f(scratch.arena, "%S/%s-%s.ppm", uishell_notices_diag_screenshots_dir, state, d->look);
  Vec2F32 dim = dim_2f32(wm_window_facts(d->a.ws->os)->client_rect);
  NoticesCheck(uishell_diag_write_bucket(v2s32((S32)dim.x, (S32)dim.y), d->a.ws->draw_bucket, path), "a picture of %s, %s", state, d->look);
  scratch_end(scratch);
}

// The time notices are kept by, on by `us`.
internal void
uishell_notices_diag_wait(UIShell_NoticesDiagnostic *d, U64 us)
{
  rd_state->frame_replay.notice_time.us += us;
  rd_state->frame_replay.notice_time.local_s += us/1000000;
  uishell_arrange_diag_frames(&d->a, 2);
}

internal void
uishell_notices_diag_sidebar(UIShell_NoticesDiagnostic *d, B32 shown)
{
  CFG_Node *window = cfg_node_from_id(d->a.ws->cfg_id);
  CFG_Node *collapsed = cfg_node_child_from_string(window, str8_lit("control_split_collapsed"));
  if(shown) { cfg_node_release(rd_state->cfg, collapsed); }
  else if(collapsed == &cfg_nil_node) { cfg_node_new(rd_state->cfg, window, str8_lit("control_split_collapsed")); }
  uishell_arrange_diag_frames(&d->a, 4);
}

// Each state the design has, in both themes, with a narrow sidebar and a wide
// one.
internal void
uishell_notices_diag_pictures(UIShell_NoticesDiagnostic *d, RD_PanelAddress panel, RD_ViewAddress text)
{
  RD_WindowState *ws = d->a.ws;
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *pct = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("control_split_pct"));
  struct { char *theme, *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  struct { char *pct, *name; } widths[] = {{"0.12", "narrow"}, {"0.27", "wide"}};
  UIShell_SidebarState *state = ws->sidebar;
  uishell_sidebar_section_titles(state);
  String8 key = push_str8_copy(scratch.arena, state->titles[0].key);
  UIShell_Shortcuts shortcuts = uishell_shortcuts;
  for EachElement(t, themes) for EachElement(w, widths)
  {
    d->look = (char *)push_str8f(scratch.arena, "%s-%s", themes[t].name, widths[w].name).str;
    rd_cfg_setting_write(rd_user_cfg(), str8_lit("theme"), str8_cstring(themes[t].theme));
    cfg_node_release_all_children(rd_state->cfg, pct);
    cfg_node_new(rd_state->cfg, pct, str8_cstring(widths[w].pct));
    uishell_notices_diag_sidebar(d, 1);
    uishell_notices_dismiss_all();
    uishell_arrange_diag_frames(&d->a, 3);
    uishell_notices_diag_picture(d, "1-quiet");

    uishell_notice_post(ws->cfg_id, str8_lit("Tools by version"), (UIShell_NoticePlace){.kind = UIShell_NoticePlaceKind_View, .view = text},
                        str8_lit("The table versions couldn't be read: the fleet refused the query, because a field it names, release_channel, was removed."), 0);
    uishell_notice_post(ws->cfg_id, str8_lit("Settings"), (UIShell_NoticePlace){0}, str8_lit("The color \"amber\" isn't one Wheelhouse knows, so tags keep the one they had."), 0);
    uishell_notices_diag_wait(d, 120*1000000);
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
    uishell_notices_diag_picture(d, "2-list");
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));

    CFG_Node *view = uishell_sidebar_region_view(window, key);
    uishell_cmd("close_tab", .window = ws->cfg_id, .panel = rd_panel_from_cfg(view), .tab = rd_view_address_from_cfg(view));
    uishell_shortcut_add(1);
    uishell_shortcut_add(4);
    uishell_arrange_diag_frames(&d->a, 4);
    uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);
    uishell_notices_diag_picture(d, "5-arranging");
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->root, str8_lit("Bring back")));
    uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);
    uishell_shortcuts = shortcuts;

    uishell_notices_diag_sidebar(d, 0);
    uishell_notices_diag_picture(d, "6-hidden");
  }
  scratch_end(scratch);
}

internal B32
uishell_notices_diagnostics(void)
{
  UIShell_NoticesDiagnostic diagnostic = {.a = {.ws = rd_state->first_window_state, .mouse = {{-10000, -10000}}, .event_time_us = 9000000}};
  UIShell_NoticesDiagnostic *d = &diagnostic;
  RD_WindowState *ws = d->a.ws;
  if(ws == &rd_nil_window_state) { return 0; }
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  RD_FrameReplay saved_replay = rd_state->frame_replay;
  rd_state->frame_replay.fixed_dt = 1.f;
  rd_state->frame_replay.inject_input = 1;
  // 14:02.
  rd_state->frame_replay.notice_time = (WheelhouseNoticeTime){1000000000, 20000*86400 + 14*3600 + 2*60};
  uishell_arrange_diag_frames(&d->a, 3);
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(workspace));
  RD_ViewAddress text = rd_view_address_from_cfg(rd_fixture_view(panel, str8_lit("text"), str8_zero(), 1));
  rd_panel_focus_mark(panel);
  uishell_arrange_diag_frames(&d->a, 8);
  uishell_notices_dismiss_all();
  uishell_arrange_diag_frames(&d->a, 3);

  //- Nothing to read: the footer is its shortcuts.
  UI_Box *footer = uishell_notices_diag_footer(d);
  Rng2F32 settings = uishell_notices_diag_in(d, footer, "shortcut_user_settings")->rect;
  NoticesCheck(dim_2f32(settings).x > 0 && ui_box_is_nil(uishell_notices_diag_root(d, "###notices_count")), "a footer with nothing to read has Settings and no count");

  //- An error a command raised is counted, and moves nothing.
  uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
  UI_Box *count = uishell_notices_diag_root(d, "###notices_count");
  footer = uishell_notices_diag_footer(d);
  NoticesCheck(!ui_box_is_nil(count) && contains_2f32(footer->rect, center_2f32(count->rect)) && !ui_box_is_nil(uishell_notices_diag_text(d, count, str8_lit("1 problem"))),
               "an error a command raised is counted in the footer");
  Rng2F32 settings_after = uishell_notices_diag_in(d, footer, "shortcut_user_settings")->rect;
  NoticesCheck(MemoryMatchStruct(&settings, &settings_after), "the count coming leaves the shortcuts where they were");

  //- Its list has each in full.
  String8 words = str8_lit("The table versions couldn't be read: the fleet refused the query because a field it names, release_channel, was removed. Rows from before the change are shown until then.");
  WheelhouseNoticePost held = {uishell_notice_text(words), uishell_notice_text(str8_lit("Tools by version")), ws->cfg_id, 0, 0, 0};
  wheelhouse_notices_hold(uishell_notices()->store, uishell_notice_text(str8_lit("diagnostic")), &held, 1, uishell_notices_now());
  uishell_notices_diag_wait(d, 120*1000000);
  uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
  UI_Box *menu = ws->ui->ctx_menu_root;
  String8 joined = {0};
  U32 cut = 0;
  if(uishell_notices_list_is_open())
  {
    String8List parts = {0};
    for(UI_Box *b = menu; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, menu).next)
    {
      if(!(b->flags & UI_BoxFlag_DrawText)) { continue; }
      str8_list_push(scratch.arena, &parts, ui_box_display_string(b));
      cut += b->display_fruns.dim.x > dim_2f32(b->rect).x + 1;
    }
    StringJoin join = {.sep = str8_lit(" ")};
    joined = str8_list_join(scratch.arena, &parts, &join);
  }
  // Wrapped, so any run of spaces is one.
  String8List pieces = str8_split(scratch.arena, joined, (U8 *)" ", 1, 0);
  StringJoin one_space = {.sep = str8_lit(" ")};
  joined = str8_list_join(scratch.arena, &pieces, &one_space);
  NoticesCheck(str8_find_needle(joined, 0, words, 0) < joined.size && str8_find_needle(joined, 0, str8_lit("This view has no dock."), 0) < joined.size && cut == 0,
               "the list has each notice in full (%u lines cut)", cut);
  NoticesCheck(str8_find_needle(joined, 0, str8_lit("From Tools by version, 2 min ago"), 0) < joined.size, "the list says where a notice came from, and when");
  Rng2F32 client = wm_window_facts(ws->os)->client_rect;
  NoticesCheck(menu->rect.y1 <= uishell_notices_diag_footer(d)->rect.y0 + 1 && menu->rect.x0 >= client.x0 && menu->rect.x1 <= client.x1, "the list opens above the footer, inside the window");

  //- Go there, then Dismiss.
  {
    RD_PanelAddress other = rd_fixture_split(panel, Dir2_Right);
    rd_fixture_view(other, str8_lit("text"), str8_zero(), 1);
    rd_panel_focus_mark(other);
    uishell_arrange_diag_frames(&d->a, 3);
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->ctx_menu_root, str8_lit("Go there")));
    RD_PanelTree tree = rd_panel_tree_from_arrangement(scratch.arena, panel.owner, rd_arrangement_live(panel.owner));
    NoticesCheck(rd_view_address_match(tree.focused->selected_tab, text) && !uishell_notices_list_is_open(), "Go there shows the View a notice is about, and closes the list");
  }
  uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
  for(U32 i = 0; i < 2; i += 1) { uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->ctx_menu_root, str8_lit("Dismiss"))); }
  NoticesCheck(ui_box_is_nil(uishell_notices_diag_root(d, "###notices_count")) && !uishell_notices_list_is_open(), "dismissing each takes the count and the list away");

  //- More than fits scrolls, and is still inside the window.
  for(U32 i = 0; i < 40; i += 1) { uishell_notice_post(ws->cfg_id, str8_lit("Tools"), (UIShell_NoticePlace){0}, push_str8f(scratch.arena, "Problem number %u.", i), 0); }
  uishell_arrange_diag_frames(&d->a, 2);
  uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
  NoticesCheck(uishell_notices_list_is_open() && dim_2f32(ws->ui->ctx_menu_root->rect).y < dim_2f32(client).y*0.8f && !ui_box_is_nil(uishell_notices_diag_text(d, ws->ui->ctx_menu_root, str8_lit("Problem number 39."))),
               "a long list is shorter than the window");
  uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
  NoticesCheck(!uishell_notices_list_is_open(), "the count closes the list it opened");

  //- With the sidebar hidden, the count is in the title bar.
  uishell_notices_dismiss_all();
  uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
  uishell_notices_diag_sidebar(d, 0);
  count = uishell_notices_diag_root(d, "###notices_count");
  NoticesCheck(!ui_box_is_nil(count) && count->rect.y1 < ui_top_font_size()*4 && center_2f32(count->rect).x > center_2f32(client).x, "with the sidebar hidden the count is at the title bar's right");
  uishell_notices_diag_click(d, count);
  NoticesCheck(uishell_notices_list_is_open() && ws->ui->ctx_menu_root->rect.y0 >= count->rect.y1 - 1, "and its list opens under it");
  uishell_notices_diag_click(d, count);
  uishell_notices_diag_sidebar(d, 1);
  uishell_notices_dismiss_all();
  uishell_arrange_diag_frames(&d->a, 3);

  //- Arranging: a section that was closed comes back, and one is made.
  {
    UIShell_SidebarState *state = ws->sidebar;
    uishell_sidebar_section_titles(state);
    String8 key = push_str8_copy(scratch.arena, state->titles[0].key);
    CFG_Node *view = uishell_sidebar_region_view(window, key);
    uishell_cmd("close_tab", .window = ws->cfg_id, .panel = rd_panel_from_cfg(view), .tab = rd_view_address_from_cfg(view));
    uishell_arrange_diag_frames(&d->a, 4);
    NoticesCheck(ui_box_is_nil(uishell_notices_diag_text(d, ws->ui->root, str8_lit("Bring back"))), "closed sections are listed only while arranging");
    uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);
    UI_Box *back = uishell_notices_diag_text(d, ws->ui->root, str8_lit("Bring back"));
    NoticesCheck(uishell_sidebar_region_view(window, key) == &cfg_nil_node && !ui_box_is_nil(back), "arranging lists a closed section");
    uishell_notices_diag_click(d, back);
    NoticesCheck(uishell_sidebar_region_view(window, key) != &cfg_nil_node && ui_box_is_nil(uishell_notices_diag_text(d, ws->ui->root, str8_lit("Bring back"))), "Bring back brings it back");
  }

  //- Arranging: shortcuts are added, dragged and removed; Settings stays.
  {
    footer = uishell_notices_diag_footer(d);
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, footer, str8_lit("+ Add shortcut")));
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->ctx_menu_root, rd_display_from_code_name(str8_lit("connect"))));
    UI_Box *added = uishell_notices_diag_in(d, uishell_notices_diag_footer(d), "shortcut_connect");
    NoticesCheck(uishell_shortcuts.count == 2 && !ui_box_is_nil(added), "a shortcut can be added");
    NoticesCheck(ui_box_is_nil(uishell_notices_diag_in(d, footer, "###remove_shortcut_user_settings")), "Settings has no ×");
    Rng2F32 first = uishell_notices_diag_in(d, uishell_notices_diag_footer(d), "shortcut_user_settings")->rect;
    uishell_arrange_diag_drag(&d->a, center_2f32(added->rect), center_2f32(first));
    uishell_arrange_diag_drop(&d->a);
    NoticesCheck(uishell_shortcuts.v[1] == 0, "a shortcut can be dragged before another");
    uishell_notices_diag_click(d, uishell_notices_diag_in(d, uishell_notices_diag_footer(d), "###remove_shortcut_connect"));
    NoticesCheck(uishell_shortcuts.count == 1 && uishell_shortcuts.v[0] == 0, "a shortcut can be removed");
  }
  uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);

  if(uishell_notices_diag_screenshots_dir.size) { uishell_notices_diag_pictures(d, panel, text); }

  fprintf(stderr, "notices diagnostics %s (%u failures)\n", d->failures == 0 ? "passed" : "failed", d->failures);
  rd_state->frame_replay = saved_replay;
  scratch_end(scratch);
  return d->failures == 0;
}
#undef NoticesCheck
