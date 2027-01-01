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

// How the one fleet stands. A diagnostic's window reads none of its own.
internal void
uishell_notices_diag_fleet(UIShell_NoticesDiagnostic *d, B32 connected)
{
  wheelhouse_notices_fleet(uishell_notices()->store, uishell_notice_text(str8_lit("diagnostic")), uishell_notice_text(str8_lit("feta")),
                           uishell_notice_text(str8_lit("flotillad refused its convoys table (HTTP 400: no column started_by_name).")), connected, uishell_notices_now());
  UIShell_SidebarState *state = d->a.ws->sidebar;
  wheelhouse_provider_set_stale(state->core, uishell_sidebar_text(str8_lit("diagnostic")), !connected, 0);
  uishell_sidebar_refresh(state);
  uishell_arrange_diag_frames(&d->a, 2);
}

// How many of the boxes in the sidebar that say `text` are dimmed, of how many.
internal U32
uishell_notices_diag_dimmed(UIShell_NoticesDiagnostic *d, String8 text, U32 *of)
{
  U32 dimmed = 0;
  *of = 0;
  UI_Box *root = d->a.ws->ui->root;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(!(b->flags & UI_BoxFlag_DrawText) || !str8_match(ui_box_display_string(b), text, 0) || !contains_2f32(d->a.ws->sidebar->rect, center_2f32(b->rect))) { continue; }
    *of += 1;
    for(UI_Box *in = b; !ui_box_is_nil(in); in = in->parent) { if(in->transparency > 0.3f) { dimmed += 1; break; } }
  }
  return dimmed;
}

// Every line `root` shows, with a space between them.
internal String8
uishell_notices_diag_words(Arena *arena, UI_Box *root)
{
  String8List lines = {0};
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b->flags & UI_BoxFlag_DrawText) { str8_list_push(arena, &lines, str8_skip_chop_whitespace(ui_box_display_string(b))); }
  }
  StringJoin space = {.sep = str8_lit(" ")};
  return str8_list_join(arena, &lines, &space);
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

    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    uishell_notices_diag_picture(d, "3-just-failed");
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));

    uishell_notices_diag_fleet(d, 1);
    uishell_notices_diag_fleet(d, 0);
    uishell_notices_diag_wait(d, 6*1000000);
    uishell_notices_diag_picture(d, "4-fleet-lost");
    B32 in_sidebar = uishell_notices_diag_in(d, ws->ui->root, "###notices_failure_menu")->rect.x1 <= ws->sidebar->rect.x1;
    NoticesCheck(in_sidebar == (w == 1), "a wide sidebar has it within its width, and a narrow one doesn't");
    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    uishell_notices_diag_picture(d, "4-fleet-lost-and-another");
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->root, str8_lit("Details")));
    uishell_notices_diag_picture(d, "4-fleet-lost-details");
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
    uishell_notices_diag_sidebar(d, 0);
    uishell_notices_diag_picture(d, "6-hidden-fleet-lost");
    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    uishell_notices_diag_picture(d, "6-hidden-fleet-lost-and-another");
    uishell_notices_dismiss_all();
    uishell_notices_diag_sidebar(d, 1);
    uishell_notices_diag_fleet(d, 1);

    CFG_Node *view = uishell_sidebar_region_view(window, key);
    uishell_cmd("close_tab", .window = ws->cfg_id, .panel = rd_panel_from_cfg(view), .tab = rd_view_address_from_cfg(view));
    uishell_shortcut_put(str8_lit("open_inbox"), 1);
    uishell_shortcut_put(str8_lit("connect"), 2);
    uishell_arrange_diag_frames(&d->a, 4);
    uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);
    uishell_notices_diag_picture(d, "5-arranging");
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, ws->ui->root, str8_lit("Bring back")));
    uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);
    rd_setting_change(str8_lit("footer_shortcuts"), WHEELHOUSE_CHANGE_TO, str8_zero());

    uishell_notices_diag_sidebar(d, 0);
    uishell_notices_diag_picture(d, "6-hidden");
  }
  uishell_notices_diag_sidebar(d, 1);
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
  // Rows a fleet gave.
  {
    String8List lines = str8_split(scratch.arena, str8_cstring((char *)uishell_sidebar_fixture_patches), (U8 *)"\n", 1, 0);
    for(String8Node *n = lines.first; n; n = n->next)
    { wheelhouse_apply_patch_json(ws->sidebar->core, 0, uishell_sidebar_text(str8_lit("diagnostic")), uishell_sidebar_text(n->string), 0); }
    uishell_sidebar_refresh(ws->sidebar);
  }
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
  String8 joined = uishell_notices_diag_words(scratch.arena, menu);
  U32 cut = 0;
  if(uishell_notices_list_is_open())
  {
    for(UI_Box *b = menu; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, menu).next)
    {
      if(!(b->flags & UI_BoxFlag_DrawText)) { continue; }
      cut += b->display_fruns.dim.x > dim_2f32(b->rect).x + 1;
    }
  }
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

  //- What a person just did, and failed, pops up; what anything else did doesn't.
  {
    UI_Box *popup = &ui_nil_box;
#define PopUp() (popup = uishell_notices_diag_in(d, ws->ui->root, "###notices_popup_menu"))
    uishell_notice_post(ws->cfg_id, str8_lit("Tools"), (UIShell_NoticePlace){0}, str8_lit("Something by itself."), 0);
    uishell_arrange_diag_frames(&d->a, 2);
    NoticesCheck(ui_box_is_nil(PopUp()) && ws->notices.count == 1, "what happened by itself is only counted");
    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    footer = uishell_notices_diag_footer(d);
    String8 said = uishell_notices_diag_words(scratch.arena, PopUp());
    NoticesCheck(str8_match(said, str8_lit("This view has no dock. From Toggle View Dock, just now Try again"), 0) && popup->rect.y1 <= footer->rect.y0 && ws->notices.count == 2,
                 "a command that failed pops up above the footer (%.*s)", str8_varg(said));
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, popup, str8_lit("Try again")));
    NoticesCheck(!ui_box_is_nil(PopUp()) && ws->notices.count == 2, "Try again runs it again, and it says so once more");
    d->a.mouse = center_2f32(popup->rect);
    uishell_notices_diag_wait(d, 1000000);
    uishell_notices_diag_wait(d, 7*1000000);
    NoticesCheck(!ui_box_is_nil(PopUp()), "it stays under the pointer");
    d->a.mouse = v2f32(-10000, -10000);
    uishell_arrange_diag_frames(&d->a, 2);
    uishell_notices_diag_wait(d, 8*1000000);
    NoticesCheck(ui_box_is_nil(PopUp()) && ws->notices.count == 2, "it goes by itself, and stays counted");
    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
    NoticesCheck(ui_box_is_nil(PopUp()) && uishell_notices_list_is_open(), "opening the list takes it down");
    uishell_notices_diag_click(d, uishell_notices_diag_root(d, "###notices_count"));
#undef PopUp
  }

  //- A fleet out of reach takes over, until it is back.
  for(U32 hidden = 0; hidden < 2; hidden += 1)
  {
    uishell_notices_dismiss_all();
    uishell_notices_diag_sidebar(d, !hidden);
    char *where = hidden ? "sidebar hidden" : "sidebar shown";
#define Failure() uishell_notices_diag_in(d, ws->ui->root, "###notices_failure_menu")
    F32 footer_top = uishell_notices_diag_footer(d)->rect.y0, panel_top = uishell_arrange_diag_panel(&d->a, panel)->rect.y0;
    uishell_notices_diag_fleet(d, 1);
    uishell_notices_diag_fleet(d, 0);
    String8 row = str8_lit("Example workspace");
    U32 rows = 0, own = 0;
    NoticesCheck(ui_box_is_nil(Failure()) && uishell_notices_diag_dimmed(d, row, &rows) == 0, "a fleet gone for a moment says nothing (%s)", where);
    uishell_notices_diag_wait(d, 6*1000000);
    uishell_arrange_diag_command(&d->a, "toggle_dock", panel, text);
    UI_Box *failure = Failure(), *popup = uishell_notices_diag_in(d, ws->ui->root, "###notices_popup_menu");
    String8 said = uishell_notices_diag_words(scratch.arena, failure);
    NoticesCheck(str8_find_needle(said, 0, str8_lit("Not following the fleet since 14:0"), 0) < said.size && str8_find_needle(said, 0, str8_lit(". What you see may be out of date. Try again Details"), 0) < said.size,
                 "then it is said in words (%s: %.*s)", where, str8_varg(said));
    NoticesCheck(failure->rect.y1 - failure->rect.y0 > 0 && MemoryMatchStruct(&failure->background_color, &popup->background_color) && uishell_arrange_diag_panel(&d->a, panel)->rect.y0 == panel_top,
                 "it is a pop-up like any other, and moves nothing (%s)", where);
    NoticesCheck(ui_box_is_nil(uishell_notices_diag_text(d, failure, str8_lit("Dismiss"))) && !ui_box_is_nil(popup) && dim_2f32(intersect_2f32(popup->rect, failure->rect)).y <= 0,
                 "it can't be dismissed, and a pop-up doesn't cover it (%s)", where);
    if(hidden)
    { NoticesCheck(failure->rect.y0 >= ui_top_font_size()*3 && failure->rect.y1 <= popup->rect.y0 && failure->rect.x1 > center_2f32(client).x, "under the title bar, at the right"); }
    else
    {
      NoticesCheck(failure->rect.y1 <= uishell_notices_diag_footer(d)->rect.y0 && popup->rect.y1 <= failure->rect.y0 && uishell_notices_diag_footer(d)->rect.y0 == footer_top, "over the footer, with the pop-up over it");
      U32 dimmed = uishell_notices_diag_dimmed(d, row, &rows), own_dimmed = uishell_notices_diag_dimmed(d, str8_lit("Workspace"), &own);
      NoticesCheck(rows != 0 && dimmed == rows && own != 0 && own_dimmed == 0, "the fleet's rows are dimmed (%u of %u), and the person's own aren't (%u of %u)", dimmed, rows, own_dimmed, own);
    }
    U64 retries = uishell_subscriptions.retries;
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, failure, str8_lit("Try again")));
    NoticesCheck(uishell_subscriptions.retries == retries + 1 && !uishell_notices_list_is_open() && !ui_box_is_nil(Failure()), "Try again reads the fleet again, and it stays until that is followed (%s)", where);
    uishell_notices_diag_click(d, uishell_notices_diag_text(d, Failure(), str8_lit("Details")));
    Rng2F32 list = ws->ui->ctx_menu_root->rect;
    said = uishell_notices_diag_words(scratch.arena, ws->ui->ctx_menu_root);
    NoticesCheck(uishell_notices_list_is_open() && str8_find_needle(said, 0, str8_lit("flotillad refused its convoys table (HTTP 400: no column started_by_name). From feta Try again"), 0) == 0 && dim_2f32(intersect_2f32(list, Failure()->rect)).y <= 0,
                 "Details opens the list beside it, why first (%s: %.*s)", where, str8_varg(said));
    uishell_notices_dismiss_all();
    uishell_arrange_diag_frames(&d->a, 3);
    NoticesCheck(!ui_box_is_nil(Failure()) && uishell_notices_list_is_open(), "dismissing every notice leaves it (%s)", where);
    uishell_notices_diag_fleet(d, 1);
    uishell_arrange_diag_frames(&d->a, 2);
    NoticesCheck(ui_box_is_nil(Failure()) && !uishell_notices_list_is_open() && uishell_arrange_diag_panel(&d->a, panel)->rect.y0 == panel_top, "it goes when the fleet is back (%s)", where);
#undef Failure
  }
  uishell_notices_diag_sidebar(d, 1);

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
    NoticesCheck(uishell_shortcut_count() == 2 && !ui_box_is_nil(added), "a shortcut can be added");
    NoticesCheck(ui_box_is_nil(uishell_notices_diag_in(d, footer, "###remove_shortcut_user_settings")), "Settings has no ×");
    Rng2F32 first = uishell_notices_diag_in(d, uishell_notices_diag_footer(d), "shortcut_user_settings")->rect;
    uishell_arrange_diag_drag(&d->a, center_2f32(added->rect), center_2f32(first));
    uishell_arrange_diag_drop(&d->a);
    NoticesCheck(str8_match(uishell_shortcut_at(1), str8_lit("user_settings"), 0), "a shortcut can be dragged before another");
    uishell_notices_diag_click(d, uishell_notices_diag_in(d, uishell_notices_diag_footer(d), "###remove_shortcut_connect"));
    NoticesCheck(uishell_shortcut_count() == 1 && str8_match(uishell_shortcut_at(0), str8_lit("user_settings"), 0), "a shortcut can be removed");
  }
  uishell_arrange_diag_command(&d->a, "toggle_arrange", panel, text);

  //- The arrange button is on every page: with no Tool Strip too. The overview's is greyed out.
  {
    String8 strip = str8_lit("show_tool_strip");
    rd_cfg_setting_write(rd_user_cfg(), strip, str8_lit("0"));
    uishell_arrange_diag_frames(&d->a, 4);
#define ArrangeButton() uishell_notices_diag_text(d, ws->ui->root, rd_icon_kind_text_table[RD_IconKind_Arrange])
    UI_Box *button = ArrangeButton();
    NoticesCheck(!ws->tool_strip_shown && !ui_box_is_nil(button) && button->rect.y1 < ui_top_font_size()*4, "the arrange button is in the title bar with no Tool Strip");
    uishell_notices_diag_click(d, button);
    B32 on = ws->arrange_state.arranging;
    uishell_notices_diag_click(d, ArrangeButton());
    NoticesCheck(on && !ws->arrange_state.arranging, "it turns arranging on and off");
    ws->workspace_zoom_open = 1;
    uishell_arrange_diag_frames(&d->a, 6);
    button = ArrangeButton();
    F32 faded = 0;
    for(UI_Box *b = button; !ui_box_is_nil(b); b = b->parent) { faded = Max(faded, b->transparency); }
    uishell_notices_diag_click(d, button);
    NoticesCheck(!ui_box_is_nil(button) && faded > 0.3f && !ws->arrange_state.arranging && ws->workspace_zoom_open, "the overview's is greyed out, and does nothing");
    ws->workspace_zoom_open = 0;
    rd_cfg_setting_write(rd_user_cfg(), strip, str8_zero());
    uishell_arrange_diag_frames(&d->a, 6);
  }

  if(uishell_notices_diag_screenshots_dir.size) { uishell_notices_diag_pictures(d, panel, text); }

  //- With no workspace, a page has only the sidebar to arrange.
  {
    CFG_NodePtrList workspaces = cfg_node_child_list_from_string(scratch.arena, window, str8_lit("workspace"));
    for(CFG_NodePtrNode *n = workspaces.first; n; n = n->next) { cfg_node_release(rd_state->cfg, n->v); }
    uishell_arrange_diag_frames(&d->a, 6);
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_notices_diag_click(d, ArrangeButton());
    NoticesCheck(split.inventory.selected->id == window->id && ws->arrange_state.arranging && !ui_box_is_nil(uishell_notices_diag_text(d, ws->ui->root, str8_lit("Closed sections"))),
                 "a page with only the sidebar can be arranged (%u tabs)", (U32)split.inventory.selected->mount.panel_tree.focused->tabs.count);
    uishell_notices_diag_click(d, ArrangeButton());
    NoticesCheck(!ws->arrange_state.arranging, "and left");
  }
#undef ArrangeButton

  fprintf(stderr, "notices diagnostics %s (%u failures)\n", d->failures == 0 ? "passed" : "failed", d->failures);
  rd_state->frame_replay = saved_replay;
  scratch_end(scratch);
  return d->failures == 0;
}
#undef NoticesCheck
