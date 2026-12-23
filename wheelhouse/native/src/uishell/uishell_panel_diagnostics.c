// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Every drop site box under `box`, except panels' catch-all sites, which
// cover their whole panel by design.
internal void
uishell_panel_drop_sites(Arena *arena, UI_Box *box, RD_PanelTree *tree, UI_Box ***sites, U64 *count)
{
  for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
  {
    B32 catchall = 0;
    for(RD_PanelNode *p = tree->root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree->root, p).next)
    { catchall |= ui_key_match(child->key, rd_panel_catchall_drop_site_key(p->address)); }
    if(child->flags & UI_BoxFlag_DropSite && !catchall)
    {
      UI_Box **grown = push_array(arena, UI_Box *, *count+1);
      MemoryCopy(grown, *sites, sizeof(UI_Box *)*(*count));
      grown[(*count)++] = child;
      *sites = grown;
    }
    uishell_panel_drop_sites(arena, child, tree, sites, count);
  }
}

// Docking sites that share a line nest instead of overlapping (#257). As in
// the sidebar, a column holds a row in its middle, so the row's end and the
// window's boundary beside the column lie on one line, both centred on it.
internal U32
uishell_panel_drop_site_overlap_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  Arena *arena = scratch.arena;
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress root = rd_fixture_leaf(rd_fixture_owner(owner));
  CFG_Node *tabs[5];
  for(U32 i = 0; i < ArrayCount(tabs); i++) { tabs[i] = rd_fixture_view(root, str8_lit("terminal_fixture"), str8_zero(), i == 0); }
  // root X [Y [t1, X [t2, t4], t3], t0]
  struct { U32 view, beside; Dir2 dir; } splits[] = {{1, 0, Dir2_Left}, {2, 1, Dir2_Down}, {3, 2, Dir2_Down}, {4, 2, Dir2_Right}};
  for(U32 i = 0; i < ArrayCount(splits); i++)
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_cfg(tabs[splits[i].view]), .dst_panel = rd_panel_from_cfg(tabs[splits[i].beside]),
                      .view = rd_view_address_from_cfg(tabs[splits[i].view]), .dir2 = splits[i].dir)
  { uishell_dispatch_panel_command(str8_lit("split_panel")); }
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(arena, window, owner);
  RD_PanelTree tree = mount.panel_tree;
  B32 nested = tree.root->child_count == 2 && tree.root->first->child_count == 3 && tree.root->first->first->next->child_count == 2;
  fprintf(stderr, "%s drop-site overlap layout: a row in the middle of a column\n", nested ? "PASS" : "FAIL");
  failures += !nested;
  Rng2F32 area = r2f32p(0, 0, 900, 600);
  for(RD_PanelNode *leaf = tree.root; nested && leaf != &rd_nil_panel_node; leaf = rd_panel_node_rec__depth_first_pre(tree.root, leaf).next)
  {
    if(leaf->first != &rd_nil_panel_node) { continue; }
    UI_State *test_ui = ui_state_alloc(), *saved_ui = ui_state;
    ui_select_state(test_ui);
    UI_Box **sites = 0; U64 count = 0;
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_cfg(tabs[0]), .view = rd_view_address_from_cfg(tabs[0]))
    {
      rd_drag_begin(UIShell_ContextRegSlot_View);
      UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      ui_state->mouse = center_2f32(rd_target_rect_from_panel_node(area, tree.root, leaf));
      UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
      { rd_panel_area_ui(scratch, area, area, ws, &mount, 1, 0, 0, 0, 0); }
      ui_end_build();
      uishell_panel_drop_sites(arena, test_ui->root, &tree, &sites, &count);
      rd_drag_kill();
    }
    U32 overlaps = 0;
    for(U64 i = 0; i < count; i++) for(U64 j = i+1; j < count; j++)
    {
      Rng2F32 both = intersect_2f32(sites[i]->rect, sites[j]->rect);
      if(both.x1 - both.x0 > 0.5f && both.y1 - both.y0 > 0.5f) { overlaps += 1; }
    }
    B32 ok = count >= 8 && overlaps == 0;
    fprintf(stderr, "%s drop sites don't overlap over panel %llu (%llu sites, %u overlaps)\n", ok ? "PASS" : "FAIL", (unsigned long long)leaf->address.id, (unsigned long long)count, overlaps);
    failures += !ok;
    ui_select_state(saved_ui);
    ui_state_release(test_ui);
  }
  cfg_node_release(rd_state->cfg, owner);
  scratch_end(scratch);
  return failures;
}

// Exercises production drop-site generation with an isolated workspace and UI state.
// Builds the panel area until its animations settle.
internal void
uishell_panel_header_settle(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, Vec2F32 mouse)
{
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  animation.menu_animation_rate = 1.f;
  UI_EventList events = {0};
  F32 saved_rate = rd_state->menu_animation_rate;
  rd_state->menu_animation_rate = 1.f;
  for(U32 frame = 0; frame < 8; frame++)
  {
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = mouse;
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &mount, 1, 0, 0, 0, 0); }
    ui_end_build();
  }
  rd_state->menu_animation_rate = saved_rate;
}

// Each tab's left and right edge, in tab order.
internal U32
uishell_panel_header_tab_edges(RD_PanelAddress panel, CFG_Node **views, U32 count, F32 *edges)
{
  U32 found = 0;
  UI_Key bar = ui_key_from_stringf(rd_panel_ui_key(panel), "tab_bar");
  for(U32 i = 0; i < count; i++)
  {
    U64 k = rd_view_ui_key(rd_view_address_from_cfg(views[i])).u64[0];
    UI_Box *tab = ui_box_from_key(ui_key_from_stringf(ui_key_from_stringf(bar, "tab_column_%I64x", k), "tab_%I64x", k));
    if(!ui_box_is_nil(tab)) { found++; }
    edges[2*i] = tab->rect.x0;
    edges[2*i+1] = tab->rect.x1;
  }
  return found;
}

// Panel focus, tab selection and the panel menu change no tab's place or
// size (#827): actions live in a fixed trailing slot, not in the selected tab.
internal U32
uishell_panel_header_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
  RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
  CFG_Node *views[3];
  for(U32 i = 0; i < ArrayCount(views); i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
  rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
  Vec2F32 away = v2f32(-100, -100);
  F32 before[6], after[6];
  struct { char *what; } steps[] = {{"focusing the panel"}, {"selecting another tab"}, {"focusing the other panel"}, {"opening the panel menu by command"}};
  UI_Key more_key = ui_key_from_stringf(rd_panel_menu_key(left), "button");
  Rng2F32 more_before = {0};
  UIShell_RegsScope(.window = ws->cfg_id)
  {
    rd_panel_focus_mark(right);
    uishell_panel_header_settle(scratch, ws, window, owner, away);
    U32 found = uishell_panel_header_tab_edges(left, views, 3, before);
    fprintf(stderr, "%s panel header: the fixture's three tabs are built (%u)\n", found == 3 ? "PASS" : "FAIL", found);
    failures += found != 3;
    UI_Box *more = ui_box_from_key(more_key);
    more_before = more->rect;
    B32 slot = !ui_box_is_nil(more) && !ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(rd_panel_menu_key(right), "button"))) &&
      more->rect.x0 >= before[5] && ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(left), "add_new_tab_button")));
    fprintf(stderr, "%s panel header: each panel has a trailing ⋯ after its tabs, and no + button\n", slot ? "PASS" : "FAIL");
    failures += !slot;
    for(U32 s = 0; s < ArrayCount(steps); s++)
    {
      if(s == 0) { rd_panel_focus_mark(left); }
      if(s == 1) { rd_fixture_select(views[1], 1); }
      if(s == 2) { rd_panel_focus_mark(right); }
      if(s == 3) UIShell_RegsScope(.panel = left) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
      uishell_panel_header_settle(scratch, ws, window, owner, away);
      uishell_panel_header_tab_edges(left, views, 3, after);
      B32 still = 1;
      for(U32 i = 0; i < 6; i++) { still &= abs_f32(after[i] - before[i]) < 0.5f; }
      fprintf(stderr, "%s panel header: %s moves no tab (first tab %.1f..%.1f, was %.1f..%.1f)\n", still ? "PASS" : "FAIL", steps[s].what,
              after[0], after[1], before[0], before[1]);
      failures += !still;
      Rng2F32 more_now = ui_box_from_key(more_key)->rect;
      B32 fixed = more_now.x0 == more_before.x0 && more_now.x1 == more_before.x1;
      fprintf(stderr, "%s panel header: %s leaves the ⋯ in place\n", fixed ? "PASS" : "FAIL", steps[s].what);
      failures += !fixed;
    }
    B32 open = ui_ctx_menu_is_open(rd_panel_menu_key(left)) && !ws->panel_menu_requested;
    fprintf(stderr, "%s panel header: panel_menu opens the focused panel's menu\n", open ? "PASS" : "FAIL");
    failures += !open;
    ui_ctx_menu_close();
  }
  cfg_node_release(rd_state->cfg, owner);
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// Whether the open menu offers the command `name`.
internal B32
uishell_panel_menu_offers(String8 name)
{
  Temp scratch = scratch_begin(0, 0);
  String8 id = push_str8f(scratch.arena, "###cmd_%S", name);
  B32 found = 0;
  for(UI_Box *b = ui_state->root; !found && !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    found = !ui_box_is_nil(b->parent) && ui_key_match(b->key, ui_key_from_string(b->parent->key, id));
  }
  scratch_end(scratch);
  return found;
}

// A panel shows tabs only with a View to switch to, or one dragged over it.
// With no tab bar, its ⋯ is at its top right and opens by command, and a
// drop anywhere on it adds the View.
internal U32
uishell_panel_bare_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
  RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
  CFG_Node *views[2] = {rd_fixture_view(left, str8_lit("text"), str8_zero(), 1), 0};
  CFG_Node *guest = rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
  Vec2F32 away = v2f32(-100, -100);
  UIShell_RegsScope(.window = ws->cfg_id)
  {
    rd_panel_focus_mark(left);
    uishell_panel_header_settle(scratch, ws, window, owner, away);
    F32 edges[4];
    U32 tabs = uishell_panel_header_tab_edges(left, views, 1, edges);
    Rng2F32 more = ui_box_from_key(ui_key_from_stringf(rd_panel_menu_key(left), "button"))->rect;
    B32 bare = tabs == 0 && more.x1 > 440 && more.x1 <= 500 && more.y0 < 30 && more.y1 > more.y0;
    fprintf(stderr, "%s bare panel: one View has no tab bar, and its ⋯ is at the panel's top right (%u tabs, ⋯ %.0f,%.0f)\n",
            bare ? "PASS" : "FAIL", tabs, more.x1, more.y0);
    failures += !bare;

    UIShell_RegsScope(.panel = left) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
    uishell_panel_header_settle(scratch, ws, window, owner, away);
    B32 open = ui_ctx_menu_is_open(rd_panel_menu_key(left));
    B32 bare_anchor = uishell_panel_menu_offers(str8_lit("tab_bar_bottom"));
    fprintf(stderr, "%s bare panel: panel_menu opens its menu with no tab bar, and no tab bar edge in it\n", open && !bare_anchor ? "PASS" : "FAIL");
    failures += !open || bare_anchor;
    ui_ctx_menu_close();

    views[1] = rd_fixture_view(left, str8_lit("text"), str8_zero(), 0);
    uishell_panel_header_settle(scratch, ws, window, owner, away);
    tabs = uishell_panel_header_tab_edges(left, views, 2, edges);
    fprintf(stderr, "%s bare panel: a second View gives it a tab bar (%u tabs)\n", tabs == 2 ? "PASS" : "FAIL", tabs);
    failures += tabs != 2;
    UIShell_RegsScope(.panel = left) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
    uishell_panel_header_settle(scratch, ws, window, owner, away);
    B32 anchor = uishell_panel_menu_offers(str8_lit("tab_bar_bottom"));
    fprintf(stderr, "%s bare panel: with a tab bar its menu offers the strip's other edges\n", anchor ? "PASS" : "FAIL");
    failures += !anchor;
    ui_ctx_menu_close();

    // The other panel's own View dragged over it, then the second View,
    // which is dropped there.
    Vec2F32 middle = v2f32(750, 240);
    CFG_Node *guest_only[1] = {guest};
    UIShell_RegsScope(.panel = right, .view = rd_view_address_from_cfg(guest), .tab = rd_view_address_from_cfg(guest))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    uishell_panel_header_settle(scratch, ws, window, owner, middle);
    U32 own = uishell_panel_header_tab_edges(right, guest_only, 1, edges);
    rd_drag_kill();
    UIShell_CmdNode *before = rd_state->cmds[0].last;
    UIShell_RegsScope(.panel = left, .view = rd_view_address_from_cfg(views[1]), .tab = rd_view_address_from_cfg(views[1]))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    uishell_panel_header_settle(scratch, ws, window, owner, middle);
    U32 shown = uishell_panel_header_tab_edges(right, guest_only, 1, edges);
    fprintf(stderr, "%s bare panel: another panel's View dragged over it shows its tabs, its own does not (%u, own %u)\n",
            shown == 1 && own == 0 ? "PASS" : "FAIL", shown, own);
    failures += shown != 1 || own != 0;
    rd_state->drag_drop_state = RD_DragDropState_Dropping;
    uishell_panel_header_settle(scratch, ws, window, owner, middle);
    rd_drag_kill();
    uishell_sidebar_docking_drain(before);
    B32 added = rd_panel_address_match(rd_panel_from_view(rd_view_address_from_cfg(views[1])), right);
    fprintf(stderr, "%s bare panel: a drop on its middle adds the View\n", added ? "PASS" : "FAIL");
    failures += !added;
  }
  cfg_node_release(rd_state->cfg, owner);
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// One window frame, with `events` and the pointer at `mouse`.
internal void
uishell_tool_strip_drag_frame(UI_EventList events, Vec2F32 mouse)
{
  rd_state->frame_replay.events = events;
  rd_state->frame_replay.mouse = mouse;
  fnt_frame(); dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons)); rd_window_frame();
}

// A View dragged from the tool strip onto another panel goes there.
internal B32
uishell_tool_strip_drag_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  CFG_Node *workspace = split.inventory.selected ? cfg_node_from_id(split.inventory.selected->id) : &cfg_nil_node;
  B32 ok = workspace != &cfg_nil_node;
  if(!ok)
  {
    fprintf(stderr, "FAIL tool strip: a View dragged from it onto another panel goes there (no workspace)\n");
    scratch_end(scratch);
    return 0;
  }
  // Two panels, and a View behind another so the strip shows.
  RD_FixtureSaved saved = rd_fixture_isolate(scratch.arena, rd_fixture_owner(workspace));
  RD_PanelAddress from = rd_fixture_leaf(rd_fixture_owner(workspace));
  RD_PanelAddress to = rd_fixture_split(from, Dir2_Right);
  rd_fixture_view(from, str8_lit("text"), str8_zero(), 1);
  rd_fixture_view(to, str8_lit("text"), str8_zero(), 1);
  CFG_Node *behind = rd_fixture_view(from, str8_lit("text"), str8_zero(), 0);
  RD_ViewAddress address = rd_view_address_from_cfg(behind);
  rd_state->frame_replay.suppress_input = 0;
  rd_state->frame_replay.inject_input = 1;
  Vec2F32 away = v2f32(-10000, -10000);
  uishell_tool_strip_drag_frame((UI_EventList){0}, away);
  uishell_tool_strip_drag_frame((UI_EventList){0}, away);
  UIShell_StripViews views = uishell_store_strip_views(scratch.arena, workspace);
  U64 index = views.count;
  for(U64 i = 0; i < views.count; i++) { if(views.v[i].view == behind) { index = i; } }
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  Rng2F32 item = ui_box_from_key(ui_key_from_stringf(ui_key_zero(), "###tool_strip_item_%i_%I64u", UIShell_StripSection_Views, index))->rect;
  Rng2F32 body = ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(to), "panel_box"))->rect;
  ui_select_state(saved_ui);
  ok = ok && index < views.count && item.x1 > item.x0 && body.x1 > body.x0;
  if(ok)
  {
    Vec2F32 at = center_2f32(item), past = v2f32(at.x + 30, at.y), target = center_2f32(body);
    UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 9000000};
    UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = target, .timestamp_us = 9000500};
    UI_EventList pressed = {0}, released = {0};
    ui_event_list_push(scratch.arena, &pressed, &press);
    ui_event_list_push(scratch.arena, &released, &release);
    UIShell_CmdNode *before = rd_state->cmds[0].last;
    uishell_tool_strip_drag_frame((UI_EventList){0}, at);
    uishell_tool_strip_drag_frame(pressed, at);
    uishell_tool_strip_drag_frame((UI_EventList){0}, past);
    uishell_tool_strip_drag_frame((UI_EventList){0}, target);
    uishell_tool_strip_drag_frame((UI_EventList){0}, target);
    // The release kicks off the drop as the OS events are read.
    rd_state->drag_drop_state = RD_DragDropState_Dropping;
    uishell_tool_strip_drag_frame(released, target);
    uishell_tool_strip_drag_frame((UI_EventList){0}, away);
    uishell_sidebar_docking_drain(before);
  }
  B32 moved = ok && rd_panel_address_match(rd_panel_from_view(address), to);
  fprintf(stderr, "%s tool strip: a View dragged from it onto another panel goes there (item %.0f,%.0f, panel %.0f,%.0f)\n",
          moved ? "PASS" : "FAIL", item.x0, item.y0, body.x0, body.y0);
  rd_drag_kill();
  rd_state->frame_replay.inject_input = 0;
  rd_state->frame_replay.events = (UI_EventList){0};
  rd_state->frame_replay.suppress_input = 1;
  rd_fixture_restore(saved);
  scratch_end(scratch);
  return moved;
}

// The tab list renderer (#857, #858): what the prepass laid out for the
// panel under test, captured through rd_tab_list_plan_hook.
global RD_PanelAddress uishell_tab_list_watch = {0};
global Rng2F32 uishell_tab_list_strip = {0};
global Rng2F32 uishell_tab_list_body = {0};
global Axis2 uishell_tab_list_run = Axis2_X;
global Axis2 uishell_tab_list_across = Axis2_Y;
global Side uishell_tab_list_side = Side_Min;
global F32 uishell_tab_list_scroll = 0;
global F32 uishell_tab_list_thickness = 0;
global F32 uishell_tab_list_content = 0;
global U64 uishell_tab_list_count = 0;
global Rng1F32 uishell_tab_list_spans[32];
global Rng1F32 uishell_tab_list_shown[32];
global RD_ViewAddress uishell_tab_list_views[32];
global B32 uishell_tab_list_drop_slot = 0;
global U64 uishell_tab_list_drop_at = 0;
global RD_TabDensity uishell_tab_list_density = RD_TabDensity_Full;
global RD_TabDensity uishell_tab_list_densities[32];
global B32 uishell_tab_list_hidden[32];
global U64 uishell_tab_list_hidden_count = 0;
global F32 uishell_tab_list_lens[32];
global B32 uishell_tab_list_more = 0;
global U64 uishell_tab_list_unseen = 0;
global Rng2F32 uishell_tab_list_visible = {0};
global U64 uishell_tab_list_selected = 0;

internal void
uishell_tab_list_capture(RD_PanelAddress panel, RD_TabListParams *params, RD_TabListLayout *layout)
{
  if(!rd_panel_address_match(panel, uishell_tab_list_watch)) { return; }
  uishell_tab_list_strip = params->rect;
  uishell_tab_list_body = params->body_rect;
  uishell_tab_list_run = layout->run;
  uishell_tab_list_across = layout->across;
  uishell_tab_list_side = layout->side;
  uishell_tab_list_scroll = params->scroll_off;
  uishell_tab_list_thickness = layout->thickness;
  uishell_tab_list_content = layout->content_len;
  uishell_tab_list_count = Min(params->count, ArrayCount(uishell_tab_list_spans));
  for(U64 i = 0; i < uishell_tab_list_count; i++)
  {
    uishell_tab_list_spans[i] = layout->span[i];
    uishell_tab_list_shown[i] = layout->shown[i];
    uishell_tab_list_views[i] = params->items[i].view;
    uishell_tab_list_densities[i] = layout->item_density[i];
    uishell_tab_list_hidden[i] = layout->hidden[i];
    uishell_tab_list_lens[i] = layout->len[i];
  }
  uishell_tab_list_drop_slot = params->drop_slot;
  uishell_tab_list_drop_at = params->drop_at;
  uishell_tab_list_density = layout->density;
  uishell_tab_list_hidden_count = layout->hidden_count;
  uishell_tab_list_more = layout->more;
  uishell_tab_list_unseen = layout->unseen_count;
  uishell_tab_list_visible = layout->strip_rect;
  uishell_tab_list_selected = layout->selected;
}

// Builds the panel area `frames` times with the pointer at `mouse`, the
// first frame given `event` (none when its kind is Null).
internal void
uishell_tab_list_frames(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, U32 frames, Vec2F32 mouse, UI_Event event)
{
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  animation.menu_animation_rate = 1.f;
  animation.scroll_animation_rate = 1.f;
  F32 saved_rate = rd_state->menu_animation_rate;
  rd_state->menu_animation_rate = 1.f;
  for(U32 frame = 0; frame < frames; frame++)
  {
    UI_EventList events = {0};
    UI_EventNode node = {0};
    if(frame == 0 && event.kind != UI_EventKind_Null)
    {
      node.v = event;
      events.first = events.last = &node;
      events.count = 1;
    }
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = mouse;
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &mount, 1, 0, 0, 0, 0); }
    ui_end_build();
  }
  rd_state->menu_animation_rate = saved_rate;
}

// Builds the panel area until scrolling and animations settle.
internal void
uishell_tab_list_settle(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner)
{
  uishell_tab_list_frames(scratch, ws, window, owner, 8, v2f32(-100, -100), (UI_Event){0});
}

internal UI_Box *
uishell_tab_list_box(RD_PanelAddress panel, CFG_Node *view)
{
  UI_Key bar = ui_key_from_stringf(rd_panel_ui_key(panel), "tab_bar");
  U64 k = rd_view_ui_key(rd_view_address_from_cfg(view)).u64[0];
  return ui_box_from_key(ui_key_from_stringf(ui_key_from_stringf(bar, "tab_column_%I64x", k), "tab_%I64x", k));
}

// A press and release of `button` at `at`, with a frame of hover before and
// a quiet frame after. Returns how many close_tab commands for `view` it queued.
global U64 uishell_tab_list_clock_us = 0;
internal U32
uishell_tab_list_click_closes(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, Vec2F32 at, WM_Key button, CFG_Node *view)
{
  UIShell_CmdList saved = rd_state->cmds[0];
  rd_state->cmds[0] = (UIShell_CmdList){0};
  UI_EventKind kinds[] = {UI_EventKind_Null, UI_EventKind_Press, UI_EventKind_Release, UI_EventKind_Null};
  for EachElement(f, kinds)
  {
    uishell_tab_list_clock_us += 1000000;
    uishell_tab_list_frames(scratch, ws, window, owner, 1, at, (UI_Event){.kind = kinds[f], .key = button, .pos = at, .timestamp_us = uishell_tab_list_clock_us});
  }
  U32 closes = 0;
  for(UIShell_CmdNode *c = rd_state->cmds[0].first; c != 0; c = c->next)
  {
    closes += str8_match(c->cmd.name, str8_lit("close_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(view));
  }
  rd_state->cmds[0] = saved;
  return closes;
}

// Where `views[0..count)` stand among the panel's tabs: their indices into
// `views`, in the order the panel lists them. Returns how many it found.
internal U64
uishell_tab_list_order(Temp scratch, CFG_Node *window, CFG_Node *owner, RD_PanelAddress panel, CFG_Node **views, U64 count, U32 *order)
{
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
  RD_PanelNode *node = rd_panel_node_from_id(mount.panel_tree.root, panel.id);
  U64 found = 0;
  for(RD_ViewAddressNode *t = node->tabs.first; t != 0; t = t->next)
  {
    for(U64 k = 0; k < count; k++)
    {
      if(found < count && rd_view_address_match(t->v, rd_view_address_from_cfg(views[k]))) { order[found++] = (U32)k; }
    }
  }
  return found;
}

// The whole drag of a tab, as the pointer makes it: press at `from`, move
// past the drag threshold along the run (which begins the drag), move to
// `to`, release. The OS event handler turns a release into a drop; here the
// frame that sees the release is marked as dropping. Runs the move_view
// commands the drop queued, and returns how many there were.
internal U32
uishell_tab_list_drag(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, Axis2 run, Vec2F32 from, Vec2F32 to, B32 *began)
{
  UIShell_CmdList saved = rd_state->cmds[0];
  rd_state->cmds[0] = (UIShell_CmdList){0};
  RD_DragDropState saved_drop = rd_state->drag_drop_state;
  Vec2F32 past = from;
  past.v[run] += 2.f*UIShell_DragThresholdPT;
  uishell_tab_list_clock_us += 1000000;
  U64 t = uishell_tab_list_clock_us;
  uishell_tab_list_frames(scratch, ws, window, owner, 1, from, (UI_Event){0});
  uishell_tab_list_frames(scratch, ws, window, owner, 1, from, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = from, .timestamp_us = t});
  uishell_tab_list_frames(scratch, ws, window, owner, 2, past, (UI_Event){.kind = UI_EventKind_MouseMove, .pos = past, .timestamp_us = t + 20000});
  *began = rd_drag_is_active();
  uishell_tab_list_frames(scratch, ws, window, owner, 3, to, (UI_Event){.kind = UI_EventKind_MouseMove, .pos = to, .timestamp_us = t + 40000});
  rd_state->drag_drop_state = RD_DragDropState_Dropping;
  uishell_tab_list_frames(scratch, ws, window, owner, 1, to, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to, .timestamp_us = t + 60000});
  rd_drag_kill();
  rd_state->drag_drop_state = saved_drop;
  U32 moves = 0;
  for(UIShell_CmdNode *c = rd_state->cmds[0].first; c != 0; c = c->next)
  {
    if(!str8_match(c->cmd.name, str8_lit("move_view"), 0)) { continue; }
    moves += 1;
    UIShell_RegsScope() { MemoryCopyStruct(uishell_regs(), c->cmd.regs); uishell_dispatch_tab_command(str8_lit("move_view")); }
  }
  rd_state->cmds[0] = saved;
  return moves;
}

// Whether the look draws a frame of lines round each panel (ADR 0007).
internal B32
uishell_tab_list_framed(void)
{
  return floor_f32(rd_setting_f32_from_name(str8_lit("panel_border_px"))) >= 1.f && rd_setting_f32_from_name(str8_lit("panel_corner_radius")) == 0;
}

// The stretches of the body's edge facing the strip that its frame leaves
// open, as the panel's frame segments are built: the notch. Returns how
// many; the first is in `*open`.
internal U32
uishell_tab_list_open_seam(Rng1F32 *open)
{
  Axis2 run = uishell_tab_list_run, across = uishell_tab_list_across;
  Rng2F32 body = uishell_tab_list_body;
  F32 seam = (uishell_tab_list_side == Side_Min) ? body.p0.v[across] : body.p1.v[across];
  Rng1F32 span = r1f32(body.p0.v[run], body.p1.v[run]);
  Rng1F32 covered[64];
  U32 covered_count = 0;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(!ui_key_match(b->key, ui_key_zero()) || !(b->flags & UI_BoxFlag_DrawBackground)) { continue; }
    Rng2F32 r = b->rect;
    if(dim_2f32(r).v[across] > 4.f || r.p0.v[across] > seam + 2.f || r.p1.v[across] < seam - 2.f) { continue; }
    Rng1F32 c = intersect_1f32(r1f32(r.p0.v[run], r.p1.v[run]), span);
    if(dim_1f32(c) < 0.5f || covered_count == ArrayCount(covered)) { continue; }
    covered[covered_count++] = c;
  }
  // Walk the edge, skipping what is covered.
  U32 count = 0;
  F32 at = span.min;
  for(;;)
  {
    F32 next = at;
    for(U32 i = 0; i < covered_count; i++) { if(covered[i].min <= at + 0.5f && covered[i].max > next) { next = covered[i].max; } }
    if(next > at) { at = next; continue; }
    if(at >= span.max - 0.5f) { break; }
    F32 resume = span.max;
    for(U32 i = 0; i < covered_count; i++) { if(covered[i].min > at && covered[i].min < resume) { resume = covered[i].min; } }
    if(count == 0) { *open = r1f32(at, resume); }
    count += 1;
    at = resume;
  }
  return count;
}

// Every preset on every edge, in a crowded panel: the build puts every tab
// where the prepass's layout said, the selected tab is fully visible, the
// body's edge is notched under it (for the body treatment) and nowhere
// else, and focus and selection move no tab. On a side edge the strip also
// scrolls by wheel and trackpad, its divider sets its width, and a tab from
// another panel drops at the slot under the pointer.
internal U32
uishell_tab_list_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  CFG_Node *setting = cfg_node_child_from_string(user, str8_lit("tab_style"));
  B32 had_setting = setting != &cfg_nil_node;
  String8 old_setting = str8_copy(scratch.arena, setting->first->string);
  if(!had_setting) { setting = cfg_node_new(rd_state->cfg, user, str8_lit("tab_style")); }
  rd_tab_list_plan_hook = uishell_tab_list_capture;
  F32 border = Max(1.f, floor_f32(rd_setting_f32_from_name(str8_lit("panel_border_px"))));
  for EachElement(style_idx, rd_tab_style_presets)
  {
    RD_TabStyle *style_info = &rd_tab_style_presets[style_idx];
    String8 style = style_info->name;
    cfg_node_new_replacef(rd_state->cfg, setting, "%S", style);
    for EachIndex(edge_idx, RD_TabEdge_COUNT)
    {
      RD_TabEdge edge_kind = (RD_TabEdge)edge_idx;
      String8 edge = rd_tab_edge_names[edge_kind];
      B32 side_edge = rd_tab_edge_is_side(edge_kind);
      CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
      RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
      RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
      CFG_Node *views[20];
      for(U32 i = 0; i < ArrayCount(views); i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
      CFG_Node *right_views[2];
      for(U32 i = 0; i < ArrayCount(right_views); i++) { right_views[i] = rd_fixture_view(right, str8_lit("text"), str8_zero(), i == 0); }
      // By command, as the panel menu and Automation set it.
      UIShell_RegsScope(.window = ws->cfg_id, .panel = left)
      { uishell_dispatch_tab_command(push_str8f(scratch.arena, "tab_bar_%S", edge)); }
      B32 kept = rd_panel_presentation(left).tab_edge == edge_kind;
      uishell_tab_list_watch = left;
      UIShell_RegsScope(.window = ws->cfg_id)
      {
        // The last tab, past the strip's end, is selected: it scrolls into view.
        rd_panel_focus_mark(right);
        rd_fixture_select(views[ArrayCount(views)-1], 1);
        uishell_tab_list_settle(scratch, ws, window, owner);
        Axis2 run = uishell_tab_list_run, across = uishell_tab_list_across;
        Rng2F32 strip = uishell_tab_list_strip;
        B32 placed_edge = kept && rd_tab_edge_across(edge_kind) == across && rd_tab_edge_side(edge_kind) == uishell_tab_list_side &&
          (uishell_tab_list_side == Side_Min ? strip.p1.v[across] <= uishell_tab_list_body.p0.v[across] + 0.5f
                                             : strip.p0.v[across] >= uishell_tab_list_body.p1.v[across] - 0.5f);
        fprintf(stderr, "%s tab list %.*s %.*s: tab_bar_%.*s puts the strip on that edge of the body\n", placed_edge ? "PASS" : "FAIL",
                str8_varg(style), str8_varg(edge), str8_varg(edge));
        failures += !placed_edge;
        // Crowded: past what the strip shows, and a "+N" chip says so. A
        // sharing style hides what doesn't fit; the others scroll.
        B32 share = style_info->crowding == RD_TabCrowding_Share;
        B32 crowded = uishell_tab_list_count == ArrayCount(views) && uishell_tab_list_more && uishell_tab_list_unseen > 0 &&
          (share ? uishell_tab_list_hidden_count > 0 : uishell_tab_list_content > dim_2f32(uishell_tab_list_visible).v[run]);
        fprintf(stderr, "%s tab list %.*s %.*s: the strip is crowded (%.0f along %.0f, %llu hidden, +%llu)\n", crowded ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge),
                uishell_tab_list_content, dim_2f32(uishell_tab_list_visible).v[run], (unsigned long long)uishell_tab_list_hidden_count, (unsigned long long)uishell_tab_list_unseen);
        failures += !crowded;

        //- The "+N" chip's menu lists a tab that can't be seen by its whole
        // title, "##" and all.
        if(edge_kind == RD_TabEdge_Top)
        {
          // Scrolled off the start, or (sharing) hidden before the selected last.
          RD_ViewAddress first = rd_view_address_from_cfg(views[share ? ArrayCount(views)-2 : 0]);
          String8 title = str8_lit("Plan ## draft");
          rd_view_setting_set(first, str8_lit("label"), title);
          uishell_tab_list_settle(scratch, ws, window, owner);
          UI_Box *chip = ui_box_from_key(ui_key_from_stringf(ui_key_from_stringf(rd_panel_ui_key(left), "tab_bar"), "more"));
          Vec2F32 at = center_2f32(chip->rect);
          uishell_tab_list_frames(scratch, ws, window, owner, 1, at, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 50000000});
          uishell_tab_list_frames(scratch, ws, window, owner, 2, at, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 50020000});
          B32 listed = 0;
          for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
          { listed |= (b->flags & UI_BoxFlag_Clickable) && str8_match(ui_box_display_string(b), str8_lit("PLAN ## DRAFT"), StringMatchFlag_CaseInsensitive); }
          B32 ok = !ui_box_is_nil(chip) && ui_any_ctx_menu_is_open() && listed;
          fprintf(stderr, "%s tab list %.*s %.*s: the +N menu shows a hidden tab's whole title, \"##\" and all\n", ok ? "PASS" : "FAIL",
                  str8_varg(style), str8_varg(edge));
          failures += !ok;
          ui_ctx_menu_close();
          rd_view_setting_clear(first, str8_lit("label"));
          uishell_tab_list_settle(scratch, ws, window, owner);
        }

        //- The prepass's layout is where the build put each tab.
        U32 placed = 0;
        F32 origin = strip.p0.v[run] - floor_f32(uishell_tab_list_scroll);
        for(U64 i = 0; i < uishell_tab_list_count; i++)
        {
          UI_Box *tab = uishell_tab_list_box(left, views[i]);
          if(uishell_tab_list_hidden[i]) { placed += ui_box_is_nil(tab); continue; }
          B32 ok = !ui_box_is_nil(tab) && abs_f32(tab->rect.p0.v[run] - (origin + uishell_tab_list_spans[i].min)) < 0.5f &&
            abs_f32(tab->rect.p1.v[run] - (origin + uishell_tab_list_spans[i].max)) < 0.5f &&
            tab->rect.p0.v[across] >= strip.p0.v[across] - 1.f && tab->rect.p1.v[across] <= strip.p1.v[across] + 1.f &&
            dim_2f32(tab->rect).v[across] <= uishell_tab_list_thickness;
          placed += ok;
          if(!ok)
          {
            fprintf(stderr, "  tab %llu built at %.1f..%.1f x %.1f..%.1f; laid out at %.1f..%.1f along the strip %.1f,%.1f..%.1f,%.1f\n", (unsigned long long)i,
                    tab->rect.x0, tab->rect.x1, tab->rect.y0, tab->rect.y1, origin + uishell_tab_list_spans[i].min,
                    origin + uishell_tab_list_spans[i].max, strip.x0, strip.y0, strip.x1, strip.y1);
          }
        }
        B32 same = placed == ArrayCount(views);
        fprintf(stderr, "%s tab list %.*s %.*s: the build places every tab where the prepass laid it out, and no hidden one (%u of %u)\n", same ? "PASS" : "FAIL",
                str8_varg(style), str8_varg(edge), placed, (U32)ArrayCount(views));
        failures += !same;

        //- The selected tab is fully visible.
        UI_Box *last = uishell_tab_list_box(left, views[ArrayCount(views)-1]);
        B32 visible = !ui_box_is_nil(last) && last->rect.p0.v[run] >= uishell_tab_list_visible.p0.v[run] && last->rect.p1.v[run] <= uishell_tab_list_visible.p1.v[run];
        fprintf(stderr, "%s tab list %.*s %.*s: the selected tab is fully visible (%.1f..%.1f in %.1f..%.1f)\n", visible ? "PASS" : "FAIL",
                str8_varg(style), str8_varg(edge), last->rect.p0.v[run], last->rect.p1.v[run], strip.p0.v[run], strip.p1.v[run]);
        failures += !visible;

        //- The body's edge facing the strip is open under the selected tab,
        // and only there (ADR 0007); without the body treatment it is whole.
        {
          Rng1F32 open = {0};
          U32 opens = uishell_tab_list_open_seam(&open);
          Rng1F32 tab = r1f32(last->rect.p0.v[run], last->rect.p1.v[run]);
          B32 framed = uishell_tab_list_framed();
          B32 notched = !framed ? (opens == 1 && dim_1f32(open) >= dim_2f32(uishell_tab_list_body).v[run] - 1.f) : (style_info->selected == RD_TabTreatment_Body)
            ? (opens == 1 && open.min >= tab.min - 0.5f && open.max <= tab.max + 0.5f && dim_1f32(open) >= dim_1f32(tab) - 2*border - 2.f)
            : (opens == 0);
          fprintf(stderr, "%s tab list %.*s %.*s: %s (%u open, %.1f..%.1f; tab %.1f..%.1f)\n", notched ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge),
                  !framed ? "no line is drawn along the body's edge" : style_info->selected == RD_TabTreatment_Body ? "the body's edge is notched under the selected tab, and only there" : "the body's edge facing the strip is whole",
                  opens, open.min, open.max, tab.min, tab.max);
          failures += !notched;
        }

        //- Focus and selection move no tab. Where crowding gave the selected
        // tab more room than the rest, a newly selected one takes it instead:
        // it shows in full, wholly in view.
        B32 by_selection = uishell_tab_list_hidden_count > 0;
        for(U64 i = 0; i < uishell_tab_list_count; i++) { by_selection |= uishell_tab_list_densities[i] != uishell_tab_list_density; }
        F32 before[2*ArrayCount(views)], after[2*ArrayCount(views)];
        for(U32 i = 0; i < ArrayCount(views); i++)
        {
          Rng2F32 r = uishell_tab_list_box(left, views[i])->rect;
          before[2*i] = r.p0.v[run]; before[2*i+1] = r.p1.v[run];
        }
        char *steps[] = {"focusing the panel", "selecting another visible tab", "focusing the other panel"};
        for EachElement(s, steps)
        {
          if(s == 0) { rd_panel_focus_mark(left); }
          if(s == 1) { rd_fixture_select(views[ArrayCount(views)-3], 1); }
          if(s == 2) { rd_panel_focus_mark(right); }
          uishell_tab_list_settle(scratch, ws, window, owner);
          if(s == 1 && by_selection)
          {
            UI_Box *chosen = uishell_tab_list_box(left, views[ArrayCount(views)-3]);
            B32 shown = uishell_tab_list_selected == ArrayCount(views)-3 && uishell_tab_list_densities[ArrayCount(views)-3] == uishell_tab_list_density &&
              !ui_box_is_nil(chosen) && chosen->rect.p0.v[run] >= uishell_tab_list_visible.p0.v[run] - 0.5f && chosen->rect.p1.v[run] <= uishell_tab_list_visible.p1.v[run] + 0.5f;
            fprintf(stderr, "%s tab list %.*s %.*s: a newly selected tab in a crowded strip shows in full, in view\n", shown ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge));
            failures += !shown;
            for(U32 i = 0; i < ArrayCount(views); i++)
            {
              Rng2F32 r = uishell_tab_list_box(left, views[i])->rect;
              before[2*i] = r.p0.v[run]; before[2*i+1] = r.p1.v[run];
            }
            continue;
          }
          B32 still = 1;
          for(U32 i = 0; i < ArrayCount(views); i++)
          {
            Rng2F32 r = uishell_tab_list_box(left, views[i])->rect;
            after[2*i] = r.p0.v[run]; after[2*i+1] = r.p1.v[run];
            still &= abs_f32(after[2*i] - before[2*i]) < 0.5f && abs_f32(after[2*i+1] - before[2*i+1]) < 0.5f;
          }
          fprintf(stderr, "%s tab list %.*s %.*s: %s moves no tab\n", still ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), steps[s]);
          failures += !still;
        }

        //- A middle click closes a tab once, on its close button or on the tab.
        {
          CFG_Node *target = views[ArrayCount(views)-3];
          UI_Box *tab = uishell_tab_list_box(left, target);
          U64 k = rd_view_ui_key(rd_view_address_from_cfg(target)).u64[0];
          UI_Box *close = ui_box_from_key(ui_key_from_stringf(tab->key, "###close_view_%I64x", k));
          if(rd_tab_style_presets[style_idx].show_close)
          {
            U32 by_button = ui_box_is_nil(close) ? 0 : uishell_tab_list_click_closes(scratch, ws, window, owner, center_2f32(close->rect), WM_Key_MiddleMouseButton, target);
            U32 by_left = ui_box_is_nil(close) ? 0 : uishell_tab_list_click_closes(scratch, ws, window, owner, center_2f32(close->rect), WM_Key_LeftMouseButton, target);
            B32 once = by_button == 1 && by_left == 1;
            fprintf(stderr, "%s tab list %.*s %.*s: a middle or left click on the close button closes the tab once (%u, %u)\n", once ? "PASS" : "FAIL",
                    str8_varg(style), str8_varg(edge), by_button, by_left);
            failures += !once;
          }
          // On the tab, just short of its close button, clear of the label and grip.
          Vec2F32 on_tab = center_2f32(tab->rect);
          if(!ui_box_is_nil(close)) { on_tab.v[run] = (close->rect.p0.v[run] > tab->rect.p0.v[run] + 8.f) ? close->rect.p0.v[run] - 4.f : close->rect.p1.v[run] + 4.f; }
          U32 by_tab = uishell_tab_list_click_closes(scratch, ws, window, owner, on_tab, WM_Key_MiddleMouseButton, target);
          fprintf(stderr, "%s tab list %.*s %.*s: a middle click on the tab closes it once (%u)\n", by_tab == 1 ? "PASS" : "FAIL",
                  str8_varg(style), str8_varg(edge), by_tab);
          failures += (by_tab != 1);
        }

        if(side_edge)
        {
          UI_Key strip_key = ui_key_from_stringf(rd_panel_ui_key(left), "tab_bar");
          Vec2F32 middle = center_2f32(uishell_tab_list_strip);

          //- A wheel's vertical delta and a trackpad's sideways one both
          // scroll a side strip along its length. A sharing style hides what
          // doesn't fit instead, so has nothing to scroll.
          if(!share)
          {
            F32 at0 = ui_box_from_key(strip_key)->view_off_target.y;
            uishell_tab_list_frames(scratch, ws, window, owner, 1, middle, (UI_Event){.kind = UI_EventKind_Scroll, .pos = middle, .delta_2f32 = v2f32(0, -40)});
            F32 at1 = ui_box_from_key(strip_key)->view_off_target.y;
            uishell_tab_list_frames(scratch, ws, window, owner, 1, middle, (UI_Event){.kind = UI_EventKind_Scroll, .pos = middle, .delta_2f32 = v2f32(30, 0), .scroll_is_precise = 1});
            F32 at2 = ui_box_from_key(strip_key)->view_off_target.y;
            B32 scrolls = at0 > 40.f && abs_f32(at1 - (at0 - 40.f)) < 0.5f && abs_f32(at2 - (at1 + 30.f)) < 0.5f;
            fprintf(stderr, "%s tab list %.*s %.*s: a wheel and a trackpad scroll the strip along its length (%.1f, %.1f, %.1f)\n", scrolls ? "PASS" : "FAIL",
                    str8_varg(style), str8_varg(edge), at0, at1, at2);
            failures += !scrolls;
            uishell_tab_list_settle(scratch, ws, window, owner);
          }

          //- Dragging the divider on the strip's seam sets the strip's width,
          // kept in the panel's Presentation State when the drag ends.
          {
            F32 width0 = dim_2f32(uishell_tab_list_strip).x;
            UI_Box *divider = ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(left), "tab_strip_divider"));
            Vec2F32 grab = center_2f32(divider->rect);
            F32 outward = (edge_kind == RD_TabEdge_Left) ? 24.f : -24.f;
            Vec2F32 to = v2f32(grab.x + outward, grab.y);
            UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = grab, .timestamp_us = 30000000};
            UI_Event move = {.kind = UI_EventKind_MouseMove, .pos = to, .timestamp_us = 30020000};
            UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to, .timestamp_us = 30040000};
            uishell_tab_list_frames(scratch, ws, window, owner, 1, grab, press);
            uishell_tab_list_frames(scratch, ws, window, owner, 2, to, move);
            F32 dragging = dim_2f32(uishell_tab_list_strip).x;
            uishell_tab_list_frames(scratch, ws, window, owner, 1, to, release);
            uishell_tab_list_settle(scratch, ws, window, owner);
            F32 width1 = dim_2f32(uishell_tab_list_strip).x;
            F32 kept_em = rd_panel_presentation(left).tab_strip_em;
            B32 resized = !ui_box_is_nil(divider) && abs_f32(dragging - (width0 + 24.f)) <= 1.f && abs_f32(width1 - (width0 + 24.f)) <= 1.f &&
              abs_f32(kept_em*12.f - width1) <= 1.f;
            fprintf(stderr, "%s tab list %.*s %.*s: dragging the divider widens the strip and keeps its width (%.0f -> %.0f, %.0f; %.2fem)\n",
                    resized ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), width0, dragging, width1, kept_em);
            failures += !resized;

            //- A divider drag whose strip leaves the side mid-drag ends there:
            // the strip, back on the side, keeps its width.
            Vec2F32 grab2 = center_2f32(ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(left), "tab_strip_divider"))->rect);
            Vec2F32 to2 = v2f32(grab2.x + outward, grab2.y);
            uishell_tab_list_frames(scratch, ws, window, owner, 1, grab2, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = grab2, .timestamp_us = 40000000});
            uishell_tab_list_frames(scratch, ws, window, owner, 2, to2, (UI_Event){.kind = UI_EventKind_MouseMove, .pos = to2, .timestamp_us = 40020000});
            B32 was_dragging = rd_state->tab_strip_drag.active;
            rd_panel_tab_edge_set(left, RD_TabEdge_Top);
            uishell_tab_list_frames(scratch, ws, window, owner, 1, to2, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to2, .timestamp_us = 40040000});
            rd_panel_tab_edge_set(left, edge_kind);
            uishell_tab_list_settle(scratch, ws, window, owner);
            F32 width2 = dim_2f32(uishell_tab_list_strip).x;
            B32 ended = was_dragging && !rd_state->tab_strip_drag.active && abs_f32(width2 - width1) <= 1.f &&
              abs_f32(rd_panel_presentation(left).tab_strip_em - kept_em) < 0.01f;
            fprintf(stderr, "%s tab list %.*s %.*s: a divider drag ends when the strip leaves the side mid-drag (%.0f -> %.0f)\n",
                    ended ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), width1, width2);
            failures += !ended;
          }

          //- A tab dragged from the other panel opens a slot where the
          // pointer is, and lands there.
          {
            rd_fixture_select(views[0], 1);
            uishell_tab_list_settle(scratch, ws, window, owner);
            U64 slot_at = 3;
            Rng2F32 before_tab = uishell_tab_list_box(left, views[slot_at-1])->rect;
            Vec2F32 point = center_2f32(uishell_tab_list_strip);
            point.v[run] = before_tab.p1.v[run] + 1.f;
            UIShell_CmdNode *queued = rd_state->cmds[0].last;
            UIShell_RegsScope(.panel = right, .view = rd_view_address_from_cfg(right_views[0]), .tab = rd_view_address_from_cfg(right_views[0]))
            { rd_drag_begin(UIShell_ContextRegSlot_View); }
            uishell_tab_list_frames(scratch, ws, window, owner, 6, point, (UI_Event){0});
            UI_Box *slot = ui_box_from_key(ui_key_from_stringf(ui_key_from_stringf(rd_panel_ui_key(left), "tab_bar"), "drop_slot"));
            Rng2F32 after_tab = uishell_tab_list_box(left, views[slot_at])->rect;
            B32 opened = uishell_tab_list_drop_slot && uishell_tab_list_drop_at == slot_at && !ui_box_is_nil(slot) &&
              slot->rect.p0.v[run] >= before_tab.p1.v[run] - 0.5f && slot->rect.p1.v[run] <= after_tab.p0.v[run] + 0.5f &&
              !ui_box_is_nil(slot->first) && slot->first->next != &ui_nil_box && dim_2f32(slot->last->rect).v[across] > 0;
            fprintf(stderr, "%s tab list %.*s %.*s: a dragged tab opens a slot under the pointer (slot %d at %llu, %.1f..%.1f between %.1f and %.1f)\n",
                    opened ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), uishell_tab_list_drop_slot, (unsigned long long)uishell_tab_list_drop_at,
                    slot->rect.p0.v[run], slot->rect.p1.v[run], before_tab.p1.v[run], after_tab.p0.v[run]);
            failures += !opened;
            rd_state->drag_drop_state = RD_DragDropState_Dropping;
            uishell_tab_list_frames(scratch, ws, window, owner, 1, point, (UI_Event){0});
            rd_drag_kill();
            // Run the move it queued, and take it off the queue.
            UIShell_CmdNode *move = queued ? queued->next : rd_state->cmds[0].first;
            for(; move != 0 && !str8_match(move->cmd.name, str8_lit("move_view"), 0); move = move->next) {}
            if(move != 0) UIShell_RegsScope() { MemoryCopyStruct(uishell_regs(), move->cmd.regs); uishell_dispatch_tab_command(str8_lit("move_view")); }
            if(queued) { queued->next = 0; rd_state->cmds[0].last = queued; }
            else { MemoryZeroStruct(&rd_state->cmds[0]); }
            UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
            RD_PanelNode *node = rd_panel_node_from_id(mount.panel_tree.root, left.id);
            RD_ViewAddressNode *n = node->tabs.first;
            for(U64 i = 0; i < slot_at && n != 0; i++) { n = n->next; }
            B32 landed = move != 0 && n != 0 && rd_view_address_match(n->v, rd_view_address_from_cfg(right_views[0]));
            fprintf(stderr, "%s tab list %.*s %.*s: the dropped tab lands in the slot\n", landed ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge));
            failures += !landed;
          }

          //- Dragging a tab by the pointer reorders it: press on the tab, move
          // past the threshold, move over another place in the strip, release.
          // Released back over its own place, the order stays.
          {
            rd_fixture_select(views[0], 1);
            uishell_tab_list_settle(scratch, ws, window, owner);
            U32 order[6] = {0};
            Vec2F32 from = center_2f32(uishell_tab_list_box(left, views[1])->rect);
            Vec2F32 over = from;
            over.v[run] = uishell_tab_list_box(left, views[3])->rect.p1.v[run] + 1.f;
            B32 began = 0;
            U32 moves = uishell_tab_list_drag(scratch, ws, window, owner, run, from, over, &began);
            uishell_tab_list_settle(scratch, ws, window, owner);
            U64 found = uishell_tab_list_order(scratch, window, owner, left, views, ArrayCount(order), order);
            U32 want[6] = {0, 2, 3, 1, 4, 5};
            B32 reordered = began && moves == 1 && found == ArrayCount(order) && MemoryMatchArray(order, want);
            fprintf(stderr, "%s tab list %.*s %.*s: dragging a tab over another place reorders it (began %d, %u moves, order %u %u %u %u %u %u)\n",
                    reordered ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), began, moves, order[0], order[1], order[2], order[3], order[4], order[5]);
            failures += !reordered;

            // Back over its own place, where it now is.
            Vec2F32 own = center_2f32(uishell_tab_list_box(left, views[1])->rect);
            U32 before[6] = {0};
            uishell_tab_list_order(scratch, window, owner, left, views, ArrayCount(before), before);
            began = 0;
            moves = uishell_tab_list_drag(scratch, ws, window, owner, run, own, own, &began);
            uishell_tab_list_settle(scratch, ws, window, owner);
            found = uishell_tab_list_order(scratch, window, owner, left, views, ArrayCount(order), order);
            B32 stayed = began && moves == 0 && found == ArrayCount(order) && MemoryMatchArray(order, before);
            fprintf(stderr, "%s tab list %.*s %.*s: a drag released over its own place leaves the order (began %d, %u moves)\n",
                    stayed ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), began, moves);
            failures += !stayed;
          }
        }
      }
      uishell_tab_list_watch = (RD_PanelAddress){0};
      cfg_node_release(rd_state->cfg, owner);
    }
  }
  rd_tab_list_plan_hook = 0;
  if(had_setting) { cfg_node_new_replacef(rd_state->cfg, setting, "%S", old_setting); }
  else { cfg_node_release(rd_state->cfg, setting); }
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// Rotated labels follow the transform they draw under (#887). The labels of
// a left strip and a right strip draw into a bucket of their own, under an
// outer transform standing for a workspace preview or a squish, and every
// glyph they emit, taken through the transform the batch carries, lands in
// the tab it belongs to, as that tab is transformed. Read from the bucket's
// instances, not pixels, so it needs no window to render into and does not
// depend on a font's raster; the identity case shows the check can pass.
internal U32
uishell_tab_list_rotated_transform_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  CFG_Node *setting = cfg_node_child_from_string(user, str8_lit("tab_style"));
  B32 had_setting = setting != &cfg_nil_node;
  String8 old_setting = str8_copy(scratch.arena, setting->first->string);
  if(!had_setting) { setting = cfg_node_new(rd_state->cfg, user, str8_lit("tab_style")); }
  cfg_node_new_replacef(rd_state->cfg, setting, "rotated");
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress panels[2];
  panels[0] = rd_fixture_leaf(rd_fixture_owner(owner));
  panels[1] = rd_fixture_split(panels[0], Dir2_Right);
  String8 edges[2] = {str8_lit("tab_bar_left"), str8_lit("tab_bar_right")};
  CFG_Node *views[2][3];
  for EachIndex(p, 2) { for EachIndex(i, 3) { views[p][i] = rd_fixture_view(panels[p], str8_lit("text"), str8_zero(), i == 0); } }
  struct { String8 name; Mat3x3F32 xform; } outers[] =
  {
    {str8_lit("identity"), mat_3x3f32(1.f)},
    {str8_lit("preview"),  mul_3x3f32(make_translate_3x3f32(v2f32(200, 60)), make_scale_3x3f32(v2f32(0.5f, 0.5f)))},
    {str8_lit("squish"),   mul_3x3f32(make_translate_3x3f32(v2f32(40, 10)), make_scale_3x3f32(v2f32(0.8f, 0.8f)))},
  };
  UIShell_RegsScope(.window = ws->cfg_id)
  {
    for EachIndex(p, 2) UIShell_RegsScope(.panel = panels[p]) { uishell_dispatch_tab_command(edges[p]); }
    uishell_tab_list_settle(scratch, ws, window, owner);
    for EachIndex(p, 2)
    {
      UI_Key bar = ui_key_from_stringf(rd_panel_ui_key(panels[p]), "tab_bar");
      UI_Box *labels = ui_box_from_key(ui_key_from_stringf(bar, "rotated_labels"));
      B32 drawn = !ui_box_is_nil(labels) && labels->custom_draw != 0;
      for EachElement(o, outers)
      {
        U32 hits[3] = {0}, stray = 0, total = 0;
        if(drawn)
        {
          Mat3x3F32 outer = outers[o].xform;
          DR_Bucket *bucket = dr_bucket_make();
          UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
          DR_BucketScope(bucket) DR_XForm2DScope(outer)
          { labels->custom_draw(labels, labels->custom_draw_user_data); }
          for(R_PassNode *pass = bucket->passes.first; pass != 0; pass = pass->next)
          {
            if(pass->v.kind != R_PassKind_UI) { continue; }
            for(R_BatchGroup2DNode *group = pass->v.params_ui->rects.first; group != 0; group = group->next)
            for(R_BatchNode *batch = group->batches.first; batch != 0; batch = batch->next)
            {
              R_Rect2DInst *rects = (R_Rect2DInst *)batch->v.v;
              U64 n = batch->v.byte_count/group->batches.bytes_per_inst;
              for(U64 idx = 0; idx < n; idx++)
              {
                Rng2F32 d = rects[idx].dst;
                Vec2F32 a = xform_3f32(v3f32(d.x0, d.y0, 1), group->params.xform).xy;
                Vec2F32 b = xform_3f32(v3f32(d.x1, d.y1, 1), group->params.xform).xy;
                Vec2F32 at = scale_2f32(add_2f32(a, b), 0.5f);
                total += 1;
                B32 inside = 0;
                for EachIndex(i, 3)
                {
                  Rng2F32 tab = uishell_tab_list_box(panels[p], views[p][i])->rect;
                  Vec2F32 t0 = xform_3f32(v3f32(tab.x0, tab.y0, 1), outer).xy;
                  Vec2F32 t1 = xform_3f32(v3f32(tab.x1, tab.y1, 1), outer).xy;
                  Rng2F32 want = pad_2f32(r2f32p(Min(t0.x, t1.x), Min(t0.y, t1.y), Max(t0.x, t1.x), Max(t0.y, t1.y)), 1.f);
                  if(contains_2f32(want, at)) { hits[i] += 1; inside = 1; break; }
                }
                stray += !inside;
              }
            }
          }
        }
        B32 ok = drawn && total > 0 && stray == 0 && hits[0] > 0 && hits[1] > 0 && hits[2] > 0;
        fprintf(stderr, "%s tab list rotated %.*s strip under %.*s: every label glyph lands in its tab as transformed (%u glyphs, %u stray, per tab %u %u %u)\n",
                ok ? "PASS" : "FAIL", str8_varg(edges[p]), str8_varg(outers[o].name), total, stray, hits[0], hits[1], hits[2]);
        failures += !ok;
      }
    }
  }
  if(had_setting) { cfg_node_new_replacef(rd_state->cfg, setting, "%S", old_setting); }
  else { cfg_node_release(rd_state->cfg, setting); }
  cfg_node_release(rd_state->cfg, owner);
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// Density and crowding (#859), for body, line, side_list and rotated.
//
// A side strip's width, stepped across the style's thresholds, sets every
// tab's density: full, compact, icon, stripe for an upright strip; full,
// icon, stripe for a rotated one. Every tab shows, and a stripe has no
// notch.
//
// A strip's tab count, stepped up, crowds it through the style's policy, in
// order. Shrink (body, side_list, rotated along its length): full, shrunk
// (no shorter than the minimum), the unselected ones icons, then scrolling
// behind a "+N" chip. Share (line): full, shared evenly (no shorter than the
// minimum), then the first ones that fit and the rest hidden behind the
// chip. At each count the tabs built are exactly the ones not hidden.
typedef enum UIShell_TabCrowdPhase
{
  UIShell_TabCrowdPhase_Full,
  UIShell_TabCrowdPhase_Shrunk,
  UIShell_TabCrowdPhase_Icons,
  UIShell_TabCrowdPhase_Over,   // scrolled or hidden behind the chip
  UIShell_TabCrowdPhase_COUNT,
  UIShell_TabCrowdPhase_Invalid = UIShell_TabCrowdPhase_COUNT,
}
UIShell_TabCrowdPhase;

internal U32
uishell_tab_density_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  CFG_Node *setting = cfg_node_child_from_string(user, str8_lit("tab_style"));
  B32 had_setting = setting != &cfg_nil_node;
  String8 old_setting = str8_copy(scratch.arena, setting->first->string);
  if(!had_setting) { setting = cfg_node_new(rd_state->cfg, user, str8_lit("tab_style")); }
  rd_tab_list_plan_hook = uishell_tab_list_capture;
  String8 styles[] = {str8_lit("body"), str8_lit("line"), str8_lit("side_list"), str8_lit("rotated")};
  char *shrink_phases[] = {"full", "shrunk", "icons", "scrolled behind the chip", "not as the policy says"};
  char *share_phases[] = {"full", "shared", "icons", "hidden behind the chip", "not as the policy says"};
  F32 em = 12.f;
  for EachElement(style_idx, styles)
  {
    String8 style = styles[style_idx];
    RD_TabStyle *style_info = rd_tab_style_from_name(style);
    B32 rotated = style_info->side_text == RD_TabSideText_Rotated;
    B32 share = style_info->crowding == RD_TabCrowding_Share;
    cfg_node_new_replacef(rd_state->cfg, setting, "%S", style);

    //- A side strip's width steps across the thresholds.
    {
      CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
      RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
      rd_fixture_split(left, Dir2_Right);
      CFG_Node *views[4];
      for(U32 i = 0; i < ArrayCount(views); i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 1); }
      UIShell_RegsScope(.window = ws->cfg_id, .panel = left) { uishell_dispatch_tab_command(str8_lit("tab_bar_left")); }
      uishell_tab_list_watch = left;
      F32 upright_widths[] = {14.f, 7.f, 3.f, 1.f};
      RD_TabDensity upright_expect[] = {RD_TabDensity_Full, RD_TabDensity_Compact, RD_TabDensity_Icon, RD_TabDensity_Stripe};
      F32 rotated_widths[] = {3.f, 1.5f, 1.f};
      RD_TabDensity rotated_expect[] = {RD_TabDensity_Full, RD_TabDensity_Icon, RD_TabDensity_Stripe};
      F32 *widths = rotated ? rotated_widths : upright_widths;
      RD_TabDensity *expect = rotated ? rotated_expect : upright_expect;
      U32 width_count = rotated ? ArrayCount(rotated_widths) : ArrayCount(upright_widths);
      UIShell_RegsScope(.window = ws->cfg_id) for(U32 w = 0; w < width_count; w++)
      {
        rd_panel_tab_strip_set(left, widths[w]);
        uishell_tab_list_settle(scratch, ws, window, owner);
        Axis2 run = uishell_tab_list_run;
        B32 every = uishell_tab_list_density == expect[w] && uishell_tab_list_count == ArrayCount(views) &&
          uishell_tab_list_hidden_count == 0 && !uishell_tab_list_more && abs_f32(uishell_tab_list_thickness - floor_f32(widths[w]*em)) <= 1.f;
        F32 origin = uishell_tab_list_strip.p0.v[run] - floor_f32(uishell_tab_list_scroll);
        for(U32 i = 0; i < ArrayCount(views); i++)
        {
          UI_Box *tab = uishell_tab_list_box(left, views[i]);
          every = every && uishell_tab_list_densities[i] == expect[w] && !ui_box_is_nil(tab) &&
            abs_f32(tab->rect.p0.v[run] - (origin + uishell_tab_list_spans[i].min)) < 0.5f;
        }
        fprintf(stderr, "%s tab density %.*s: a %.1fem side strip shows every tab %.*s (%.*s, %.0fpx, %llu hidden)\n", every ? "PASS" : "FAIL",
                str8_varg(style), widths[w], str8_varg(rd_tab_density_names[expect[w]]), str8_varg(rd_tab_density_names[uishell_tab_list_density]),
                uishell_tab_list_thickness, (unsigned long long)uishell_tab_list_hidden_count);
        failures += !every;
        if(style_info->selected == RD_TabTreatment_Body && uishell_tab_list_framed())
        {
          Rng1F32 open = {0};
          U32 opens = uishell_tab_list_open_seam(&open);
          B32 notch = (expect[w] == RD_TabDensity_Stripe) ? (opens == 0) : (opens == 1);
          fprintf(stderr, "%s tab density %.*s: at %.1fem the body's edge %s (%u open)\n", notch ? "PASS" : "FAIL", str8_varg(style), widths[w],
                  expect[w] == RD_TabDensity_Stripe ? "is whole: a stripe has no notch" : "is notched under the selected tab", opens);
          failures += !notch;
        }
      }
      uishell_tab_list_watch = (RD_PanelAddress){0};
      cfg_node_release(rd_state->cfg, owner);
    }

    //- The tab count steps up along a strip: the top, or the left for a
    // rotated style, which crowds along its length.
    {
      U32 counts[] = {2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 20, 30};
      UIShell_TabCrowdPhase last_phase = UIShell_TabCrowdPhase_Full;
      B32 seen[UIShell_TabCrowdPhase_COUNT] = {0};
      B32 in_order = 1;
      F32 natural = 0;
      F32 min_len = floor_f32(em*style_info->min_len_em);
      for EachElement(c, counts)
      {
        U32 count = counts[c];
        CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
        RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
        rd_fixture_split(left, Dir2_Right);
        CFG_Node **views = push_array(scratch.arena, CFG_Node *, count);
        for(U32 i = 0; i < count; i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
        if(rotated) UIShell_RegsScope(.window = ws->cfg_id, .panel = left) { uishell_dispatch_tab_command(str8_lit("tab_bar_left")); }
        uishell_tab_list_watch = left;
        UIShell_RegsScope(.window = ws->cfg_id) { uishell_tab_list_settle(scratch, ws, window, owner); }
        Axis2 run = uishell_tab_list_run;
        U64 n = uishell_tab_list_count;
        RD_TabDensity strip_density = uishell_tab_list_density;
        if(c == 0) { for(U64 i = 0; i < n; i++) { natural = Max(natural, uishell_tab_list_lens[i]); } }

        //- What the layout did.
        U32 icons = 0, short_of_natural = 0, below_min = 0, hidden = 0;
        for(U64 i = 0; i < n; i++)
        {
          if(uishell_tab_list_hidden[i]) { hidden += 1; continue; }
          if(uishell_tab_list_densities[i] != strip_density) { icons += (uishell_tab_list_densities[i] == RD_TabDensity_Icon); continue; }
          short_of_natural += uishell_tab_list_lens[i] < natural - 0.5f;
          below_min += (i != uishell_tab_list_selected && uishell_tab_list_lens[i] < min_len - 0.5f);
        }
        B32 selected_full = uishell_tab_list_selected == 0 && !uishell_tab_list_hidden[0] && uishell_tab_list_densities[0] == strip_density;
        UIShell_TabCrowdPhase phase = UIShell_TabCrowdPhase_Invalid;
        if(n == count && strip_density == RD_TabDensity_Full && selected_full && below_min == 0)
        {
          if(!uishell_tab_list_more && icons == 0 && hidden == 0) { phase = short_of_natural ? UIShell_TabCrowdPhase_Shrunk : UIShell_TabCrowdPhase_Full; }
          else if(!share && !uishell_tab_list_more && icons == n-1 && hidden == 0) { phase = UIShell_TabCrowdPhase_Icons; }
          else if(!share && uishell_tab_list_more && icons == n-1 && hidden == 0 && uishell_tab_list_unseen > 0 &&
                  uishell_tab_list_content > dim_2f32(uishell_tab_list_visible).v[run]) { phase = UIShell_TabCrowdPhase_Over; }
          else if(share && uishell_tab_list_more && icons == 0 && hidden > 0 && uishell_tab_list_unseen == hidden) { phase = UIShell_TabCrowdPhase_Over; }
        }
        // A sharing style hides from the end: what shows is the first ones.
        B32 prefix = 1;
        for(U64 i = 1; i < n; i++) { prefix &= !(uishell_tab_list_hidden[i-1] && !uishell_tab_list_hidden[i]); }
        // The tabs built are exactly the ones shown, where the layout put them.
        U32 built_right = 0;
        F32 origin = uishell_tab_list_strip.p0.v[run] - floor_f32(uishell_tab_list_scroll);
        for(U64 i = 0; i < n; i++)
        {
          UI_Box *tab = uishell_tab_list_box(left, views[i]);
          built_right += uishell_tab_list_hidden[i] ? ui_box_is_nil(tab) :
            (!ui_box_is_nil(tab) && abs_f32(tab->rect.p0.v[run] - (origin + uishell_tab_list_spans[i].min)) < 0.5f &&
             abs_f32(tab->rect.p1.v[run] - (origin + uishell_tab_list_spans[i].max)) < 0.5f);
        }
        UI_Box *first = uishell_tab_list_box(left, views[0]);
        B32 selected_in_view = !ui_box_is_nil(first) && first->rect.p0.v[run] >= uishell_tab_list_visible.p0.v[run] - 0.5f &&
          first->rect.p1.v[run] <= uishell_tab_list_visible.p1.v[run] + 0.5f;
        B32 ok = phase != UIShell_TabCrowdPhase_Invalid && prefix && built_right == n && selected_in_view;
        if(phase != UIShell_TabCrowdPhase_Invalid)
        {
          in_order &= phase >= last_phase;
          last_phase = phase;
          seen[phase] = 1;
        }
        fprintf(stderr, "%s tab crowding %.*s: %u tabs along %.0fpx are %s (%u icons, %u hidden, +%llu; natural %.0f, min %.0f; %u of %llu built right)\n",
                ok ? "PASS" : "FAIL", str8_varg(style), count, dim_2f32(uishell_tab_list_strip).v[run], (share ? share_phases : shrink_phases)[phase], icons, hidden,
                (unsigned long long)uishell_tab_list_unseen, natural, min_len, built_right, (unsigned long long)n);
        failures += !ok;

        //- At the last count, pressing the chip opens the list of what
        // can't be seen.
        if(c == ArrayCount(counts)-1)
        {
          UI_Key bar = ui_key_from_stringf(rd_panel_ui_key(left), "tab_bar");
          UI_Box *chip = ui_box_from_key(ui_key_from_stringf(bar, "more"));
          Vec2F32 at = center_2f32(chip->rect);
          UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 40000000};
          UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 40020000};
          UIShell_RegsScope(.window = ws->cfg_id)
          {
            uishell_tab_list_frames(scratch, ws, window, owner, 1, at, press);
            uishell_tab_list_frames(scratch, ws, window, owner, 1, at, release);
            uishell_tab_list_frames(scratch, ws, window, owner, 1, at, (UI_Event){0});
          }
          UI_Key menu = ui_key_from_stringf(rd_panel_menu_key(left), "more");
          B32 opened = !ui_box_is_nil(chip) && ui_ctx_menu_is_open(menu);
          fprintf(stderr, "%s tab crowding %.*s: pressing the +%llu chip opens the list of what can't be seen\n", opened ? "PASS" : "FAIL", str8_varg(style),
                  (unsigned long long)uishell_tab_list_unseen);
          failures += !opened;
          ui_ctx_menu_close();
        }
        uishell_tab_list_watch = (RD_PanelAddress){0};
        cfg_node_release(rd_state->cfg, owner);
      }
      B32 every_phase = in_order && seen[UIShell_TabCrowdPhase_Full] && seen[UIShell_TabCrowdPhase_Shrunk] && seen[UIShell_TabCrowdPhase_Over] &&
        (share ? !seen[UIShell_TabCrowdPhase_Icons] : seen[UIShell_TabCrowdPhase_Icons]);
      fprintf(stderr, "%s tab crowding %.*s: more tabs step through %s, in order\n", every_phase ? "PASS" : "FAIL", str8_varg(style),
              share ? "full, shared and hidden, with no icons" : "full, shrunk, icons and scrolled");
      failures += !every_phase;
    }
  }
  rd_tab_list_plan_hook = 0;
  if(had_setting) { cfg_node_new_replacef(rd_state->cfg, setting, "%S", old_setting); }
  else { cfg_node_release(rd_state->cfg, setting); }
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// Motion (#870): opening a tab, reordering one and changing the selection in
// a crowded strip ease from the layout before to the new one, on every edge.
// The first frame after a change shows the old layout (a new tab with no
// length at its place); every frame after moves each span part of the way,
// from the layout's own numbers: scribbling over last frame's tab boxes
// changes nothing; the build and the notch follow the shown spans; and the
// strip settles exactly on the layout. With reduced motion, or animations
// off, the first frame is already the layout.

// The span shown for `view` in the last frame captured; `found` says whether
// the strip has it.
internal Rng1F32
uishell_tab_motion_shown(CFG_Node *view, B32 *found)
{
  RD_ViewAddress v = rd_view_address_from_cfg(view);
  for(U64 i = 0; i < uishell_tab_list_count; i++)
  {
    if(rd_view_address_match(uishell_tab_list_views[i], v)) { if(found) { *found = 1; } return uishell_tab_list_shown[i]; }
  }
  if(found) { *found = 0; }
  return r1f32(0, 0);
}

internal Rng1F32
uishell_tab_motion_target(CFG_Node *view)
{
  RD_ViewAddress v = rd_view_address_from_cfg(view);
  for(U64 i = 0; i < uishell_tab_list_count; i++)
  {
    if(rd_view_address_match(uishell_tab_list_views[i], v)) { return uishell_tab_list_spans[i]; }
  }
  return r1f32(0, 0);
}

// One frame at the menu animation rate `rate`, the pointer away.
internal void
uishell_tab_motion_frame(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, F32 rate)
{
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  animation.menu_animation_rate = rate;
  animation.scroll_animation_rate = 1.f;
  F32 saved_rate = rd_state->menu_animation_rate;
  rd_state->menu_animation_rate = rate;
  UI_EventList events = {0};
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = v2f32(-100, -100);
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &mount, 1, 0, 0, 0, 0); }
  ui_end_build();
  rd_state->menu_animation_rate = saved_rate;
}

// Whether every view's built box is where its span is shown, on screen.
internal B32
uishell_tab_motion_built_as_shown(RD_PanelAddress panel, CFG_Node **views, U32 count)
{
  Axis2 run = uishell_tab_list_run;
  F32 origin = uishell_tab_list_strip.p0.v[run] - floor_f32(uishell_tab_list_scroll);
  B32 ok = 1;
  for(U32 i = 0; i < count; i++)
  {
    B32 found = 0;
    Rng1F32 shown = uishell_tab_motion_shown(views[i], &found);
    UI_Box *tab = uishell_tab_list_box(panel, views[i]);
    if(!found || ui_box_is_nil(tab) || dim_1f32(shown) < 1.f) { continue; }
    B32 here = abs_f32(tab->rect.p0.v[run] - (origin + shown.min)) < 0.5f && abs_f32(tab->rect.p1.v[run] - (origin + shown.max)) < 0.5f;
    if(!here) { fprintf(stderr, "  tab %u built at %.1f..%.1f, shown at %.1f..%.1f\n", i, tab->rect.p0.v[run], tab->rect.p1.v[run], origin + shown.min, origin + shown.max); }
    ok = ok && here;
  }
  return ok;
}

// Steps frames after a change at `rate`, checking each against the one
// before: every span moves part of the way to its target (within a pixel or
// so of the eased value), the boxes are built where the spans show, the
// notch follows the selected tab as it shows, and this holds with last
// frame's tab boxes scribbled over. Returns the frames it took to settle on
// the layout, or 0 if it never did.
internal U32
uishell_tab_motion_follow(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner, RD_PanelAddress panel,
                          CFG_Node **views, U32 count, F32 rate, B32 *eased, B32 *built, B32 *notch_follows, B32 body)
{
  Rng1F32 prev[32];
  for(U32 i = 0; i < count; i++) { prev[i] = uishell_tab_motion_shown(views[i], 0); }
  for(U32 frame = 1; frame < 60; frame++)
  {
    // Last frame's boxes, scribbled over: anything reading them would show it.
    for(U32 i = 0; i < count; i++)
    {
      UI_Box *tab = uishell_tab_list_box(panel, views[i]);
      if(!ui_box_is_nil(tab)) { tab->rect = r2f32p(5000, 5000, 5001, 5001); tab->parent->rect = tab->rect; }
    }
    uishell_tab_motion_frame(scratch, ws, window, owner, rate);
    B32 settled = 1;
    for(U32 i = 0; i < count; i++)
    {
      Rng1F32 shown = uishell_tab_motion_shown(views[i], 0), target = uishell_tab_motion_target(views[i]);
      F32 want0 = prev[i].min + (target.min - prev[i].min)*rate, want1 = prev[i].max + (target.max - prev[i].max)*rate;
      B32 ok0 = abs_f32(shown.min - want0) <= 1.5f || shown.min == target.min;
      B32 ok1 = abs_f32(shown.max - want1) <= 1.5f || shown.max == target.max;
      if(!(ok0 && ok1))
      {
        *eased = 0;
        fprintf(stderr, "  frame %u tab %u shown %.1f..%.1f, from %.1f..%.1f toward %.1f..%.1f\n", frame, i, shown.min, shown.max, prev[i].min, prev[i].max, target.min, target.max);
      }
      settled = settled && shown.min == target.min && shown.max == target.max;
      prev[i] = shown;
    }
    *built = *built && uishell_tab_motion_built_as_shown(panel, views, count);
    if(body)
    {
      Rng1F32 open = {0};
      U32 opens = uishell_tab_list_open_seam(&open);
      Rng1F32 sel = (uishell_tab_list_selected < uishell_tab_list_count) ? uishell_tab_list_shown[uishell_tab_list_selected] : r1f32(0, 0);
      F32 origin = uishell_tab_list_strip.p0.v[uishell_tab_list_run] - floor_f32(uishell_tab_list_scroll);
      Rng1F32 vis = r1f32(uishell_tab_list_visible.p0.v[uishell_tab_list_run], uishell_tab_list_visible.p1.v[uishell_tab_list_run]);
      Rng1F32 tab = intersect_1f32(r1f32(origin + sel.min, origin + sel.max), vis);
      if(dim_1f32(tab) > 8.f)
      {
        B32 under = opens == 1 && open.min >= tab.min - 0.5f && open.max <= tab.max + 0.5f;
        if(!under) { fprintf(stderr, "  frame %u: notch %.1f..%.1f (%u open), selected tab shown at %.1f..%.1f\n", frame, open.min, open.max, opens, tab.min, tab.max); }
        *notch_follows = *notch_follows && under;
      }
    }
    if(settled) { return frame; }
  }
  return 0;
}

internal U32
uishell_tab_motion_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  U32 failures = 0;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  CFG_Node *setting = cfg_node_child_from_string(user, str8_lit("tab_style"));
  B32 had_setting = setting != &cfg_nil_node;
  String8 old_setting = str8_copy(scratch.arena, setting->first->string);
  if(!had_setting) { setting = cfg_node_new(rd_state->cfg, user, str8_lit("tab_style")); }
  rd_tab_list_plan_hook = uishell_tab_list_capture;
  F32 rate = 0.4f;
  struct { char *style; RD_TabEdge edge; } cases[] =
  {
    {"body", RD_TabEdge_Top}, {"body", RD_TabEdge_Bottom}, {"side_list", RD_TabEdge_Left}, {"side_list", RD_TabEdge_Right},
    {"rotated", RD_TabEdge_Left}, {"rotated", RD_TabEdge_Right}, {"line", RD_TabEdge_Top}, {"segmented", RD_TabEdge_Top},
  };
  for EachElement(c, cases)
  {
    String8 style = str8_cstring(cases[c].style);
    RD_TabEdge edge_kind = cases[c].edge;
    String8 edge = rd_tab_edge_names[edge_kind];
    B32 body = rd_tab_style_from_name(style)->selected == RD_TabTreatment_Body && uishell_tab_list_framed();
    cfg_node_new_replacef(rd_state->cfg, setting, "%S", style);
    CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
    RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
    rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
    CFG_Node *views[6];
    U32 count = 4;
    for(U32 i = 0; i < count; i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
    UIShell_RegsScope(.window = ws->cfg_id, .panel = left) { uishell_dispatch_tab_command(push_str8f(scratch.arena, "tab_bar_%S", edge)); }
    uishell_tab_list_watch = left;
    rd_tab_list_reduce_motion_force = 0;
    UIShell_RegsScope(.window = ws->cfg_id)
    {
      rd_panel_focus_mark(left);
      uishell_tab_list_settle(scratch, ws, window, owner);
      uishell_tab_motion_frame(scratch, ws, window, owner, rate);
      Rng1F32 before[6];
      for(U32 i = 0; i < count; i++) { before[i] = uishell_tab_motion_shown(views[i], 0); }

      //- Opening a tab: it grows from nothing at its place; the others start
      // where they were.
      views[count] = rd_fixture_view(left, str8_lit("text"), str8_zero(), 1);
      count += 1;
      uishell_tab_motion_frame(scratch, ws, window, owner, rate);
      {
        B32 found = 0;
        Rng1F32 grown = uishell_tab_motion_shown(views[count-1], &found);
        Rng1F32 target = uishell_tab_motion_target(views[count-1]);
        B32 old = 1;
        for(U32 i = 0; i < count-1; i++) { Rng1F32 s = uishell_tab_motion_shown(views[i], 0); old &= s.min == before[i].min && s.max == before[i].max; }
        B32 starts = found && old && dim_1f32(grown) == 0 && grown.min == target.min && dim_1f32(target) > 0;
        fprintf(stderr, "%s tab motion %.*s %.*s: an opened tab starts with no length at its place (%.0f..%.0f, to %.0f..%.0f), the rest where they were\n",
                starts ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), grown.min, grown.max, target.min, target.max);
        failures += !starts;
        B32 eased = 1, built = 1, notch = 1;
        U32 frames = uishell_tab_motion_follow(scratch, ws, window, owner, left, views, count, rate, &eased, &built, &notch, body);
        B32 ok = eased && frames > 1 && built && notch;
        fprintf(stderr, "%s tab motion %.*s %.*s: it grows into its place from the layouts alone, built%s where shown, and settles there (%u frames)\n",
                ok ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), body ? " and notched" : "", frames);
        failures += !ok;
      }

      //- Reordering: the second tab moves right, past the third. Both start
      // where they were and slide.
      for(U32 i = 0; i < count; i++) { before[i] = uishell_tab_motion_shown(views[i], 0); }
      UIShell_RegsScope(.panel = left, .tab = rd_view_address_from_cfg(views[1])) { uishell_dispatch_tab_command(str8_lit("move_tab_right")); }
      uishell_tab_motion_frame(scratch, ws, window, owner, rate);
      {
        Rng1F32 moved = uishell_tab_motion_shown(views[1], 0), passed = uishell_tab_motion_shown(views[2], 0);
        Rng1F32 moved_to = uishell_tab_motion_target(views[1]), passed_to = uishell_tab_motion_target(views[2]);
        B32 starts = moved.min == before[1].min && moved.max == before[1].max && passed.min == before[2].min && passed.max == before[2].max &&
          moved_to.min > before[1].min && passed_to.min < before[2].min;
        fprintf(stderr, "%s tab motion %.*s %.*s: a reordered tab and the one it passes start where they were (%.0f -> %.0f, %.0f -> %.0f)\n",
                starts ? "PASS" : "FAIL", str8_varg(style), str8_varg(edge), moved.min, moved_to.min, passed.min, passed_to.min);
        failures += !starts;
        B32 eased = 1, built = 1, notch = 1;
        U32 frames = uishell_tab_motion_follow(scratch, ws, window, owner, left, views, count, rate, &eased, &built, &notch, body);
        B32 ok = eased && frames > 1 && built && notch;
        fprintf(stderr, "%s tab motion %.*s %.*s: they slide to their new places from the layouts alone, and settle there (%u frames)\n", ok ? "PASS" : "FAIL",
                str8_varg(style), str8_varg(edge), frames);
        failures += !ok;
      }

      //- Reduced motion, and animations off: the first frame is the layout.
      for(U32 pass = 0; pass < 2; pass++)
      {
        rd_tab_list_reduce_motion_force = (pass == 0) ? 1 : 0;
        views[count] = rd_fixture_view(left, str8_lit("text"), str8_zero(), 1);
        CFG_Node *opened = views[count];
        uishell_tab_motion_frame(scratch, ws, window, owner, pass == 0 ? rate : 1.f);
        B32 at = 1;
        for(U32 i = 0; i <= count; i++)
        {
          Rng1F32 s = uishell_tab_motion_shown(views[i], 0), t = uishell_tab_motion_target(views[i]);
          at &= s.min == t.min && s.max == t.max;
        }
        Rng1F32 s = uishell_tab_motion_shown(opened, 0);
        at &= dim_1f32(s) > 0;
        fprintf(stderr, "%s tab motion %.*s %.*s: with %s, an opened tab's first frame is already the layout (%.0f..%.0f)\n", at ? "PASS" : "FAIL",
                str8_varg(style), str8_varg(edge), pass == 0 ? "reduced motion" : "animations off", s.min, s.max);
        failures += !at;
        rd_fixture_remove(opened);
        uishell_tab_list_settle(scratch, ws, window, owner);
      }
      rd_tab_list_reduce_motion_force = 0;
    }
    uishell_tab_list_watch = (RD_PanelAddress){0};
    cfg_node_release(rd_state->cfg, owner);
  }

  //- A crowded strip: selecting another tab gives it the selected tab's room,
  // and the shift eases.
  String8 crowd_styles[] = {str8_lit("body"), str8_lit("line"), str8_lit("rotated")};
  for EachElement(c, crowd_styles)
  {
    String8 style = crowd_styles[c];
    RD_TabStyle *style_info = rd_tab_style_from_name(style);
    B32 body = style_info->selected == RD_TabTreatment_Body && uishell_tab_list_framed();
    cfg_node_new_replacef(rd_state->cfg, setting, "%S", style);
    CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
    RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
    rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
    CFG_Node *views[12];
    for(U32 i = 0; i < ArrayCount(views); i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
    if(style_info->side_text == RD_TabSideText_Rotated) UIShell_RegsScope(.window = ws->cfg_id, .panel = left) { uishell_dispatch_tab_command(str8_lit("tab_bar_left")); }
    uishell_tab_list_watch = left;
    rd_tab_list_reduce_motion_force = 0;
    UIShell_RegsScope(.window = ws->cfg_id)
    {
      uishell_tab_list_settle(scratch, ws, window, owner);
      uishell_tab_motion_frame(scratch, ws, window, owner, rate);
      Rng1F32 before[ArrayCount(views)];
      for(U32 i = 0; i < ArrayCount(views); i++) { before[i] = uishell_tab_motion_shown(views[i], 0); }
      rd_fixture_select(views[2], 1);
      uishell_tab_motion_frame(scratch, ws, window, owner, rate);
      B32 old = 1, changes = 0;
      for(U32 i = 0; i < ArrayCount(views); i++)
      {
        Rng1F32 s = uishell_tab_motion_shown(views[i], 0), t = uishell_tab_motion_target(views[i]);
        old &= s.min == before[i].min && s.max == before[i].max;
        changes |= t.min != before[i].min || t.max != before[i].max;
      }
      B32 starts = old && changes && uishell_tab_list_more;
      fprintf(stderr, "%s tab motion %.*s crowded: selecting another tab moves tabs, starting from where they were\n", starts ? "PASS" : "FAIL", str8_varg(style));
      failures += !starts;
      B32 eased = 1, built = 1, notch = 1;
      U32 frames = uishell_tab_motion_follow(scratch, ws, window, owner, left, views, ArrayCount(views), rate, &eased, &built, &notch, body);
      B32 ok = eased && frames > 1 && built && notch;
      fprintf(stderr, "%s tab motion %.*s crowded: the shift eases and settles on the layout (%u frames)\n", ok ? "PASS" : "FAIL", str8_varg(style), frames);
      failures += !ok;
    }
    uishell_tab_list_watch = (RD_PanelAddress){0};
    cfg_node_release(rd_state->cfg, owner);
  }

  rd_tab_list_reduce_motion_force = -1;
  rd_tab_list_plan_hook = 0;
  if(had_setting) { cfg_node_new_replacef(rd_state->cfg, setting, "%S", old_setting); }
  else { cfg_node_release(rd_state->cfg, setting); }
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

global String8 uishell_tab_edge_phase = {0};
global U32 uishell_tab_edge_step = 0;
global U32 uishell_tab_edge_failures = 0;
global B32 uishell_tab_edge_acted = 0;

// --tab_edge_diagnostics: a panel's tab edge and side strip width persist
// across a relaunch. Run twice on one profile: --tab_edge_phase:set puts the
// window's first panel's strip on the right at 9em by command and autosaves;
// --tab_edge_phase:check, in a new process, finds them and the strip laid
// out so. Each waits for the launch to settle first, and the set phase for
// its writes to run, through the app's own frames.
internal B32
uishell_tab_edge_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  B32 set = str8_match(uishell_tab_edge_phase, str8_lit("set"), 0);
  B32 check = str8_match(uishell_tab_edge_phase, str8_lit("check"), 0);
  U32 step = uishell_tab_edge_step++;
  // The window's visible workspace, as its frame shows it.
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  UIShell_WorkspaceMount mount = split.inventory.selected ? split.inventory.selected->mount : uishell_workspace_mount_from_window(scratch.arena, window);
  RD_PanelNode *leaf = mount.panel_tree.root;
  while(leaf->first != &rd_nil_panel_node) { leaf = leaf->first; }
  RD_PanelAddress panel = leaf->address;
  B32 found = (set || check) && rd_panel_exists(panel);
  if(step == 0 || (!found && step < 30 && uishell_tab_edge_failures == 0 && !uishell_tab_edge_acted))
  {
    // The launch settles: a relaunch's arrangement can take a few frames.
    rd_state->frame_diagnostic_defer = 10;
  }
  else if(!uishell_tab_edge_acted)
  {
    uishell_tab_edge_acted = 1;
    fprintf(stderr, "%s tab edge %.*s: the window's first panel exists (%llu)\n", found ? "PASS" : "FAIL", str8_varg(uishell_tab_edge_phase), (unsigned long long)panel.id);
    uishell_tab_edge_failures += !found;
    if(found && set)
    {
      // A second View, so the panel shows its tabs.
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .view = leaf->selected_tab, .tab = leaf->selected_tab) { uishell_dispatch_tab_command(str8_lit("duplicate_tab")); }
      UIShell_RegsScope(.window = ws->cfg_id, .panel = panel) { uishell_dispatch_tab_command(str8_lit("tab_bar_right")); }
      rd_panel_tab_strip_set(panel, 9.f);
      // Its writes run in the frames to come.
      rd_autosave();
      rd_state->frame_diagnostic_defer = 10;
    }
    if(found && check)
    {
      RD_PanelPresentation p = rd_panel_presentation(panel);
      B32 kept = leaf->tab_edge == RD_TabEdge_Right && p.tab_edge == RD_TabEdge_Right && abs_f32(p.tab_strip_em - 9.f) < 0.01f;
      fprintf(stderr, "%s tab edge check: the relaunched panel's strip is on the right at 9em (edge %.*s, %.2fem)\n", kept ? "PASS" : "FAIL",
              str8_varg(rd_tab_edge_names[p.tab_edge]), p.tab_strip_em);
      uishell_tab_edge_failures += !kept;
      // And laid out so.
      UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
      ui_select_state(test_ui);
      rd_tab_list_plan_hook = uishell_tab_list_capture;
      uishell_tab_list_watch = panel;
      uishell_tab_list_strip = r2f32p(0, 0, 0, 0);
      UIShell_RegsScope(.window = ws->cfg_id)
      {
        UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        for(U32 frame = 0; frame < 3; frame++)
        {
          UIShell_ControlledSplit sp = uishell_root_controlled_split_from_window(scratch.arena, window);
        UIShell_WorkspaceMount m = sp.inventory.selected ? sp.inventory.selected->mount : uishell_workspace_mount_from_window(scratch.arena, window);
          ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
          UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
          { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &m, 1, 0, 0, 0, 0); }
          ui_end_build();
        }
      }
      B32 laid = uishell_tab_list_across == Axis2_X && uishell_tab_list_side == Side_Max && abs_f32(dim_2f32(uishell_tab_list_strip).x - 9.f*12.f) <= 1.f;
      fprintf(stderr, "%s tab edge check: the strip is laid out on the right, 9em wide (%.0f)\n", laid ? "PASS" : "FAIL", dim_2f32(uishell_tab_list_strip).x);
      uishell_tab_edge_failures += !laid;
      rd_tab_list_plan_hook = 0;
      uishell_tab_list_watch = (RD_PanelAddress){0};
      ui_select_state(saved_ui);
      ui_state_release(test_ui);
    }
  }
  else if(set)
  {
    // The writes have run; the core's records (the workspace's arrangement)
    // are written now, as quitting writes them.
    if(ws->sidebar != 0 && ws->sidebar->core != 0) { uishell_sidebar_records_save(ws->sidebar, 0, 1); }
    // The presentation file has the edge and width.
    String8 saved = data_from_file_path(scratch.arena, uishell_dashboard.presentation_path);
    B32 written = str8_find_needle(saved, 0, str8_lit("tab_edge"), 0) < saved.size && str8_find_needle(saved, 0, str8_lit("tab_strip_width"), 0) < saved.size;
    fprintf(stderr, "%s tab edge set: the strip is on the right at 9em, and saved (%.*s)\n", written ? "PASS" : "FAIL", str8_varg(uishell_dashboard.presentation_path));
    uishell_tab_edge_failures += !written;
  }
  scratch_end(scratch);
  return uishell_tab_edge_failures == 0;
}

internal U32
uishell_panel_diagnostics_in_look(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress panels = rd_fixture_leaf(rd_fixture_owner(owner));
  CFG_Node *view = rd_fixture_view(panels, str8_lit("terminal_fixture"), str8_zero(), 1);
  rd_fixture_view(panels, str8_lit("terminal_fixture"), str8_zero(), 0);
  rd_panel_focus_mark(panels);
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
  U32 failures = 0;
  ui_select_state(test_ui);
  UIShell_RegsScope(.window = ws->cfg_id, .panel = panels, .view = rd_view_address_from_cfg(view))
  {
    rd_drag_begin(UIShell_ContextRegSlot_View);
    UI_IconInfo icons = ws->ui->icon_info;
    UI_AnimationInfo animation = {0};
    UI_EventList events = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = v2f32(320, 240);
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    {
      rd_panel_area_ui(scratch, r2f32p(0, 0, 640, 480), r2f32p(0, 0, 640, 480), ws, &mount, 1, 0, 0, 0, 0);
    }
    ui_end_build();
    // Its middle is the View's: no centre pill, and tabs drop on the strip.
    char *names[] = {"up", "down", "left", "right"};
    for(U32 i = 0; i < ArrayCount(names); i++)
    {
      UI_Key key = ui_key_from_stringf(rd_panel_ui_key(mount.panel_tree.root->address), "drop_split_%s", names[i]);
      B32 exists = !ui_box_is_nil(ui_box_from_key(key));
      fprintf(stderr, "%s single-panel drop target: %s\n", exists ? "PASS" : "FAIL", names[i]);
      failures += !exists;
    }
    B32 no_centre = ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(mount.panel_tree.root->address), "drop_split_center")));
    UI_Box *strip = ui_box_from_key(rd_panel_catchall_drop_site_key(mount.panel_tree.root->address));
    B32 on_strip = !ui_box_is_nil(strip) && !contains_2f32(strip->rect, ui_state->mouse) && dim_2f32(strip->rect).y < 100;
    fprintf(stderr, "%s single panel: no centre pill; tabs drop on its strip\n", no_centre && on_strip ? "PASS" : "FAIL");
    failures += !(no_centre && on_strip);
    // A dragged View keeps its size and draws to a texture (#253)...
    UI_Box *surface_box = ui_box_from_key(rd_view_surface_key(rd_view_address_from_cfg(view)));
    B32 real_size = !ui_box_is_nil(surface_box) && surface_box->flags & UI_BoxFlag_RenderToSurface && dim_2f32(surface_box->rect).x > 500;
    fprintf(stderr, "%s a dragged View draws to a texture at its real size\n", real_size ? "PASS" : "FAIL");
    failures += !real_size;
    // ...which the floater shows scaled, without laying the View out again.
    rd_window_surface_node_from_key(ws, rd_view_surface_key(rd_view_address_from_cfg(view)).u64[0], v2s32(800, 400));
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { rd_drag_view_floater_ui(ws, rd_view_address_from_cfg(view)); }
    ui_end_build();
    UI_Box *preview = ui_box_from_key(ui_key_from_string(ui_key_zero(), str8_lit("###view_preview_container")));
    for(UI_Box *b = test_ui->root; ui_box_is_nil(preview) && !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, test_ui->root).next)
    { if(b->custom_draw == rd_workspace_preview_box_draw) { preview = b; } }
    B32 floater = !ui_box_is_nil(preview) && preview->custom_draw == rd_workspace_preview_box_draw && ui_box_is_nil(preview->first) &&
      ui_box_is_nil(ui_box_from_key(rd_view_surface_key(rd_view_address_from_cfg(view)))) && abs_f32(dim_2f32(preview->rect).y - 180.f) < 1.f;
    fprintf(stderr, "%s the drag floater shows the View's texture, scaled, without laying it out\n", floater ? "PASS" : "FAIL");
    failures += !floater;
    rd_drag_kill();
  }
  // A View that opts in to a live preview (text, binary) is laid out again in
  // the floater rather than drawn to a texture.
  CFG_Node *text_view = rd_fixture_view(panels, str8_lit("text"), str8_zero(), 0);
  UIShell_RegsScope(.window = ws->cfg_id, .panel = panels, .view = rd_view_address_from_cfg(text_view))
  {
    rd_drag_begin(UIShell_ContextRegSlot_View);
    UI_IconInfo icons = ws->ui->icon_info;
    UI_AnimationInfo animation = {0};
    UI_EventList events = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { rd_drag_view_floater_ui(ws, rd_view_address_from_cfg(text_view)); }
    // Accents take the theme's focus border, not its faint selection wash.
    String8 focus_border[] = {str8_lit("focus"), str8_lit("border")};
    Vec4F32 accent = rd_accent_color(), wash = ui_color_from_name(str8_lit("selection"));
    Vec4F32 focus = ui_color_from_tags_key_extras(ui_top_tags_key(), (String8Array){focus_border, ArrayCount(focus_border)});
    B32 themed = accent.x == focus.x && accent.y == focus.y && accent.z == focus.z && accent.w == 1.f &&
      (accent.x != wash.x || accent.y != wash.y || accent.z != wash.z);
    ui_end_build();
    fprintf(stderr, "%s accents take the theme's focus border, not its selection wash\n", themed ? "PASS" : "FAIL");
    failures += !themed;
    // Hover moves the visible brightness by the same step on light and dark
    // backgrounds; a fixed opacity of black is invisible on a light one.
    Vec4F32 white = v4f32(1, 1, 1, 1), black = v4f32(0, 0, 0, 1);
    Vec4F32 dark = linear_from_srgba(v4f32(0x1f/255.f, 0x1f/255.f, 0x1f/255.f, 1));
    Vec4F32 light = linear_from_srgba(v4f32(0xf4/255.f, 0xf4/255.f, 0xf4/255.f, 1));
    F32 dark_a = rd_hover_alpha(white, dark, RD_HoverBrightnessStep), light_a = rd_hover_alpha(black, light, RD_HoverBrightnessStep);
    F32 dark_step = srgba_from_linear(mix_4f32(dark, white, dark_a)).x - srgba_from_linear(dark).x;
    F32 light_step = srgba_from_linear(light).x - srgba_from_linear(mix_4f32(light, black, light_a)).x;
    B32 hover = abs_f32(dark_step - RD_HoverBrightnessStep) < 0.005f && abs_f32(light_step - RD_HoverBrightnessStep) < 0.005f && light_a > 4*dark_a;
    fprintf(stderr, "%s hover changes light and dark backgrounds by the same visible step (alpha %.3f dark, %.3f light)\n", hover ? "PASS" : "FAIL", dark_a, light_a);
    failures += !hover;
    UI_Box *preview = &ui_nil_box;
    for(UI_Box *b = test_ui->root; ui_box_is_nil(preview) && !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, test_ui->root).next)
    {
      UI_Box *seed = b->parent;
      while(!ui_box_is_nil(seed) && ui_key_match(seed->key, ui_key_zero())) { seed = seed->parent; }
      if(!ui_box_is_nil(seed) && ui_key_match(b->key, ui_key_from_string(seed->key, str8_lit("###view_preview_container")))) { preview = b; }
    }
    B32 live = rd_view_drag_preview_is_live(text_view) && !rd_view_drag_preview_is_live(view) &&
      !ui_box_is_nil(preview) && preview->custom_draw == 0 && !ui_box_is_nil(preview->first);
    fprintf(stderr, "%s a text View's drag floater shows it live\n", live ? "PASS" : "FAIL");
    failures += !live;
    // A button cell in a floating view keeps hover effects but paints no
    // background, so it adds no layer over the view's blur.
    UI_Signal button_sig = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    UI_TagF("floating") UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) UI_PrefWidth(ui_px(200, 1)) UI_PrefHeight(ui_px(24, 1))
    {
      RD_CellParams params = {0};
      params.flags = RD_CellFlag_Button;
      button_sig = rd_cell(&params, str8_lit("Open###diag_button_cell"));
    }
    UI_Signal docked_sig = {0};
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) UI_PrefWidth(ui_px(200, 1)) UI_PrefHeight(ui_px(24, 1))
    {
      RD_CellParams params = {0};
      params.flags = RD_CellFlag_Button;
      docked_sig = rd_cell(&params, str8_lit("Open###diag_docked_button_cell"));
    }
    ui_end_build();
    // Outside a floating view, a button cell keeps its themed fill.
    B32 one_layer = (button_sig.box->flags & UI_BoxFlag_DrawBackground) && (button_sig.box->flags & UI_BoxFlag_DrawHotEffects) &&
      button_sig.box->background_color.w == 0 && docked_sig.box->background_color.w > 0;
    fprintf(stderr, "%s a floating button cell shows hover without painting a background layer; a docked one keeps its fill\n", one_layer ? "PASS" : "FAIL");
    failures += !one_layer;
    rd_drag_kill();
  }
  // Closing the empty source panel is also part of moving its last tab.
  // Use a workspace separate from the window's selected workspace so a
  // window-level lookup cannot accidentally supply the correct panel tree.
  CFG_Node *other = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress destination = rd_fixture_leaf(rd_fixture_owner(other));
  RD_PanelAddress middle = rd_fixture_split(destination, Dir2_Right);
  RD_PanelAddress last = rd_fixture_split(middle, Dir2_Right);
  CFG_Node *moving_view = rd_fixture_view(middle, str8_lit("terminal_fixture"), str8_zero(), 1);
  rd_fixture_view(destination, str8_lit("terminal_fixture"), str8_zero(), 1);
  rd_fixture_view(last, str8_lit("terminal_fixture"), str8_zero(), 1);
  UIShell_RegsScope(.window = ws->cfg_id, .panel = middle, .view = rd_view_address_from_cfg(moving_view),
                   .dst_panel = destination, .prev_tab = rd_nil_view_address)
  { uishell_dispatch_tab_command(str8_lit("move_view")); }
  failures += rd_panel_exists(middle);
  RD_PanelTree remaining = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, other).panel_tree;
  F32 total = 0;
  for(RD_PanelNode *p = remaining.root->first; p != &rd_nil_panel_node; p = p->next)
  { total += p->pct_of_parent; }
  B32 filled = remaining.root->child_count == 2 && abs_f32(total-1.f) < 0.0001f;
  fprintf(stderr, "%s remaining panels fill workspace: %.6f\n", filled ? "PASS" : "FAIL", total);
  failures += !filled;
  cfg_node_release(rd_state->cfg, other);
  Dir2 directions[] = {Dir2_Left, Dir2_Right, Dir2_Up, Dir2_Down};
  for(U32 i = 0; i < ArrayCount(directions); i++)
  {
    CFG_Node *split_owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress root = rd_fixture_leaf(rd_fixture_owner(split_owner));
    CFG_Node *moving = rd_fixture_view(root, str8_lit("terminal_fixture"), str8_zero(), 1);
    rd_fixture_view(root, str8_lit("terminal_fixture"), str8_zero(), 0);
    UIShell_RegsScope(.window = ws->cfg_id, .panel = root, .dst_panel = root,
                     .view = rd_view_address_from_cfg(moving), .dir2 = directions[i])
    { uishell_dispatch_panel_command(str8_lit("split_panel")); }
    RD_PanelTree tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, split_owner).panel_tree;
    B32 valid = tree.root->child_count == 2 && tree.root->split_axis == axis2_from_dir2(directions[i]) &&
      tree.root->first->tabs.count == 1 && tree.root->last->tabs.count == 1;
    fprintf(stderr, "%s split/move direction %u preserves both views\n", valid ? "PASS" : "FAIL", i);
    failures += !valid;
    cfg_node_release(rd_state->cfg, split_owner);
  }
  // A split carries a strip that runs along it into the new panel: a bottom
  // strip split side by side, a side strip split one above the other.
  for EachIndex(e, RD_TabEdge_COUNT) for(U32 i = 0; i < ArrayCount(directions); i++)
  {
    CFG_Node *split_owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress root = rd_fixture_leaf(rd_fixture_owner(split_owner));
    CFG_Node *moving = rd_fixture_view(root, str8_lit("terminal_fixture"), str8_zero(), 1);
    rd_fixture_view(root, str8_lit("terminal_fixture"), str8_zero(), 0);
    rd_panel_tab_edge_set(root, (RD_TabEdge)e);
    UIShell_CmdList saved = rd_state->cmds[0];
    rd_state->cmds[0] = (UIShell_CmdList){0};
    UIShell_RegsScope(.window = ws->cfg_id, .panel = root, .dst_panel = root,
                     .view = rd_view_address_from_cfg(moving), .dir2 = directions[i])
    { uishell_dispatch_panel_command(str8_lit("split_panel")); }
    String8 carried = {0};
    for(UIShell_CmdNode *c = rd_state->cmds[0].first; c != 0; c = c->next)
    {
      if(str8_match(str8_prefix(c->cmd.name, 8), str8_lit("tab_bar_"), 0) && !rd_panel_address_match(c->cmd.regs->panel, root)) { carried = c->cmd.name; }
    }
    rd_state->cmds[0] = saved;
    Axis2 run = (e == RD_TabEdge_Left || e == RD_TabEdge_Right) ? Axis2_Y : Axis2_X;
    B32 expect = e != RD_TabEdge_Top && axis2_from_dir2(directions[i]) == run;
    B32 right = expect ? str8_match(carried, push_str8f(scratch.arena, "tab_bar_%S", rd_tab_edge_names[e]), 0) : carried.size == 0;
    fprintf(stderr, "%s split direction %u of a %.*s strip %s (%.*s)\n", right ? "PASS" : "FAIL", i, str8_varg(rd_tab_edge_names[e]),
            expect ? "carries the edge to the new panel" : "leaves the new panel's edge alone", str8_varg(carried));
    failures += !right;
    cfg_node_release(rd_state->cfg, split_owner);
  }
  // Commands must enforce the same validity as drag queries. Exercise real
  // create, duplicate, close, move and drag-split dispatchers, not helper mocks.
  CFG_Node *commands_owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelOwner commands = rd_fixture_owner(commands_owner);
  RD_PanelAddress commands_panel = rd_fixture_leaf(commands);
  UIShell_RegsScope(.window = window->id, .panel = commands_panel, .string = str8_lit("text"), .expr = str8_zero())
  { uishell_dispatch_tab_command(str8_lit("build_tab")); }
  CFG_Node *created = rd_fixture_find(commands, str8_lit("text"));
  failures += created == &cfg_nil_node;
  UIShell_RegsScope(.tab = rd_view_address_from_cfg(created))
  { uishell_dispatch_tab_command(str8_lit("duplicate_tab")); }
  failures += rd_fixture_count(commands, str8_lit("text")) != 2;
  CFG_ID created_id = created->id;
  UIShell_RegsScope(.tab = rd_view_address_from_cfg(cfg_node_from_id(created_id)))
  { uishell_dispatch_tab_command(str8_lit("close_tab")); }
  failures += cfg_node_from_id(created_id) != &cfg_nil_node;
  RD_PanelOwner control = rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window);
  CFG_Node *selector = rd_fixture_view(rd_fixture_leaf(control), str8_lit("workspace_selector"), str8_zero(), 0);
  CFG_ID selector_id = selector->id;
  log_scope_begin();
  UIShell_RegsScope(.window = window->id, .panel = commands_panel, .string = str8_lit("unknown_saved_view"))
  { uishell_dispatch_tab_command(str8_lit("build_tab")); }
  failures += rd_fixture_count(commands, str8_lit("unknown_saved_view")) != 0;
  CFG_Node *unknown = rd_fixture_view(commands_panel, str8_lit("unknown_saved_view"), str8_zero(), 0);
  CFG_ID unknown_id = unknown->id;
  // An unknown saved View cannot duplicate, but closing must remove it so a
  // typo or unavailable extension never traps content in the saved layout.
  UIShell_RegsScope(.tab = rd_view_address_from_cfg(cfg_node_from_id(unknown_id)))
  { uishell_dispatch_tab_command(str8_lit("duplicate_tab")); }
  failures += cfg_node_from_id(unknown_id) != unknown;
  failures += rd_fixture_count(commands, str8_lit("unknown_saved_view")) != 1;
  UIShell_RegsScope(.tab = rd_view_address_from_cfg(cfg_node_from_id(unknown_id)))
  { uishell_dispatch_tab_command(str8_lit("close_tab")); }
  failures += cfg_node_from_id(unknown_id) != &cfg_nil_node;
  UIShell_RegsScope(.tab = rd_view_address_from_cfg(cfg_node_from_id(selector_id)))
  {
    uishell_dispatch_tab_command(str8_lit("duplicate_tab"));
    uishell_dispatch_tab_command(str8_lit("close_tab"));
  }
  UIShell_RegsScope(.view = rd_view_address_from_cfg(cfg_node_from_id(selector_id)), .dst_panel = commands_panel, .prev_tab = rd_nil_view_address)
  { uishell_dispatch_tab_command(str8_lit("move_view")); }
  UIShell_RegsScope(.view = rd_view_address_from_cfg(cfg_node_from_id(selector_id)), .dst_panel = commands_panel, .dir2 = Dir2_Left)
  { uishell_dispatch_panel_command(str8_lit("split_panel")); }
  LogScopeResult rejected = log_scope_end(scratch.arena);
  // Every refusal names its action and the returned validity rule.
  String8 errors = rejected.strings[LogMsgKind_UserError];
  char *actions[] = {"Cannot create", "Cannot duplicate", "Cannot close", "Cannot move", "Cannot split with", "not registered"};
  for(U64 i = 0; i < ArrayCount(actions); i++)
  { failures += str8_find_needle(errors, 0, str8_cstring(actions[i]), 0) == errors.size; }
  failures += cfg_node_from_id(selector_id) != selector || rd_panel_from_cfg(selector).owner.kind != RD_PanelOwnerKind_Sidebar;
  failures += rd_fixture_count(control, str8_lit("workspace_selector")) != 1;
  RD_PanelTree command_tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, commands_owner).panel_tree;
  failures += command_tree.root->child_count != 0;
  // Reading mounts must not repair or release Views retained by a caller.
  CFG_Node *invalid_copy = rd_fixture_view(commands_panel, str8_lit("workspace_selector"), str8_zero(), 0);
  CFG_ID invalid_id = invalid_copy->id;
  U64 before_read = cfg_change_gen();
  uishell_workspace_mount_from_owner_cfg(scratch.arena, window, commands_owner);
  failures += cfg_change_gen() != before_read || cfg_node_from_id(invalid_id) != invalid_copy || !rd_panel_address_match(rd_panel_from_cfg(invalid_copy), commands_panel);
  // Explicit repair prefers the valid selector and settles its generation.
  rd_dock_restore_layouts();
  failures += cfg_node_from_id(invalid_id) != &cfg_nil_node || cfg_node_from_id(selector_id) != selector;
  U64 after_repair = cfg_change_gen();
  rd_dock_restore_layouts();
  failures += cfg_change_gen() != after_repair;
  rd_fixture_remove(selector);
  cfg_node_release(rd_state->cfg, commands_owner);
  // A workspace View moves into a View Dock and back out, and closing it
  // there sends it home.
  {
    CFG_Node *dock_ws = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress ws_panel = rd_fixture_leaf(rd_fixture_owner(dock_ws));
    CFG_Node *host = rd_fixture_view(ws_panel, str8_lit("terminal_fixture"), str8_zero(), 1);
    CFG_Node *guest = rd_fixture_view(ws_panel, str8_lit("terminal_fixture"), str8_zero(), 0);
    RD_ViewAddress guest_address = rd_view_address_from_cfg(guest);
    RD_PanelOwner dock = rd_dock_owner_from_view(rd_view_address_from_cfg(host));
    RD_PanelAddress dock_panel = rd_fixture_leaf(dock);
    B32 target = rd_panel_drag_target(guest_address, dock_panel, 400);
    fprintf(stderr, "%s dock: a workspace tab may drop into the dock\n", target ? "PASS" : "FAIL");
    failures += !target;
    UIShell_RegsScope(.window = ws->cfg_id, .panel = ws_panel, .view = guest_address, .dst_panel = dock_panel, .prev_tab = rd_nil_view_address)
    { uishell_dispatch_tab_command(str8_lit("move_view")); }
    RD_ViewAddress moved = rd_view_address_from_cfg(guest);
    B32 in_dock = rd_panel_owner_match(rd_panel_from_view(moved).owner, dock);
    fprintf(stderr, "%s dock: move_view puts it in the dock (owner kind %d, same address %d)\n", in_dock ? "PASS" : "FAIL",
            rd_panel_from_view(moved).owner.kind, rd_view_address_match(moved, guest_address));
    failures += !in_dock;
    UIShell_RegsScope(.window = ws->cfg_id, .panel = dock_panel, .view = moved, .dst_panel = ws_panel, .prev_tab = rd_nil_view_address)
    { uishell_dispatch_tab_command(str8_lit("move_view")); }
    B32 out = rd_panel_owner_match(rd_panel_from_view(rd_view_address_from_cfg(guest)).owner, rd_fixture_owner(dock_ws));
    fprintf(stderr, "%s dock: move_view takes it back out\n", out ? "PASS" : "FAIL");
    failures += !out;
    UIShell_RegsScope(.window = ws->cfg_id, .tab = rd_view_address_from_cfg(guest))
    { uishell_dispatch_tab_command(str8_lit("close_tab")); }
    B32 home = cfg_node_from_id(guest->id) == guest && rd_panel_owner_match(rd_panel_from_view(rd_view_address_from_cfg(guest)).owner, dock);
    fprintf(stderr, "%s dock: closing it sends it back to its dock\n", home ? "PASS" : "FAIL");
    failures += !home;
    cfg_node_release(rd_state->cfg, dock_ws);
  }
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  cfg_node_release(rd_state->cfg, owner);
  scratch_end(scratch);
  failures += uishell_panel_drop_site_overlap_diagnostics(ws);
  failures += uishell_panel_header_diagnostics(ws);
  failures += uishell_panel_bare_diagnostics(ws);
  failures += uishell_tab_list_diagnostics(ws);
  failures += uishell_tab_list_rotated_transform_diagnostics(ws);
  failures += uishell_tab_density_diagnostics(ws);
  failures += uishell_tab_motion_diagnostics(ws);
  failures += !uishell_sidebar_docking_diagnostics(ws);
  if(uishell_tab_list_framed()) { failures += !uishell_border_diagnostics(ws); }
  failures += !uishell_tool_strip_drag_diagnostics(ws);
  return failures;
}

// --panel_look: the look to check the panels in, else the user's.
global String8 uishell_panel_look;

internal B32
uishell_panel_diagnostics(RD_WindowState *ws)
{
  if(uishell_panel_look.size)
  {
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("look")), uishell_panel_look);
  }
  U32 failures = 0;
  UIShell_RegsScope(.window = ws->cfg_id) { failures = uishell_panel_diagnostics_in_look(ws); }
  fprintf(stderr, "Panel diagnostics: %u failures\n", failures);
  return failures == 0;
}
