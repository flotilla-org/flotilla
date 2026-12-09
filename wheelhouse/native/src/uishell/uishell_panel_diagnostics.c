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

// The tab list renderer (#857): what the prepass laid out for the panel
// under test, captured through rd_tab_list_plan_hook.
global RD_PanelAddress uishell_tab_list_watch = {0};
global Rng2F32 uishell_tab_list_strip = {0};
global F32 uishell_tab_list_scroll = 0;
global F32 uishell_tab_list_thickness = 0;
global F32 uishell_tab_list_content = 0;
global U64 uishell_tab_list_count = 0;
global Rng1F32 uishell_tab_list_spans[16];

internal void
uishell_tab_list_capture(RD_PanelAddress panel, RD_TabListParams *params, RD_TabListLayout *layout)
{
  if(!rd_panel_address_match(panel, uishell_tab_list_watch)) { return; }
  uishell_tab_list_strip = params->rect;
  uishell_tab_list_scroll = params->scroll_off;
  uishell_tab_list_thickness = layout->thickness;
  uishell_tab_list_content = layout->content_len;
  uishell_tab_list_count = Min(params->count, ArrayCount(uishell_tab_list_spans));
  for(U64 i = 0; i < uishell_tab_list_count; i++) { uishell_tab_list_spans[i] = layout->span[i]; }
}

// Builds the panel area until scrolling and animations settle.
internal void
uishell_tab_list_settle(Temp scratch, RD_WindowState *ws, CFG_Node *window, CFG_Node *owner)
{
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  animation.menu_animation_rate = 1.f;
  animation.scroll_animation_rate = 1.f;
  UI_EventList events = {0};
  F32 saved_rate = rd_state->menu_animation_rate;
  rd_state->menu_animation_rate = 1.f;
  for(U32 frame = 0; frame < 8; frame++)
  {
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = v2f32(-100, -100);
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &mount, 1, 0, 0, 0, 0); }
    ui_end_build();
  }
  rd_state->menu_animation_rate = saved_rate;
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
  UI_IconInfo icons = ws->ui->icon_info;
  UI_EventKind kinds[] = {UI_EventKind_Null, UI_EventKind_Press, UI_EventKind_Release, UI_EventKind_Null};
  for EachElement(f, kinds)
  {
    UI_AnimationInfo animation = {0};
    UI_EventList events = {0}; UI_EventNode event = {0};
    uishell_tab_list_clock_us += 1000000;
    if(kinds[f] != UI_EventKind_Null)
    {
      event.v = (UI_Event){.kind = kinds[f], .key = button, .pos = at, .timestamp_us = uishell_tab_list_clock_us};
      events.first = events.last = &event; events.count = 1;
    }
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = at;
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    { rd_panel_area_ui(scratch, r2f32p(0, 0, 1000, 480), r2f32p(0, 0, 1000, 480), ws, &mount, 1, 0, 0, 0, 0); }
    ui_end_build();
  }
  U32 closes = 0;
  for(UIShell_CmdNode *c = rd_state->cmds[0].first; c != 0; c = c->next)
  {
    closes += str8_match(c->cmd.name, str8_lit("close_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(view));
  }
  rd_state->cmds[0] = saved;
  return closes;
}

// A crowded strip under each preset, top and bottom: the build puts every
// tab where the prepass's layout said, the selected tab is fully visible,
// and focus and selection move no tab.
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
  for EachElement(style_idx, rd_tab_style_presets)
  {
    String8 style = rd_tab_style_presets[style_idx].name;
    cfg_node_new_replacef(rd_state->cfg, setting, "%S", style);
    for(U32 bottom = 0; bottom < 2; bottom++)
    {
      char *edge = bottom ? "bottom" : "top";
      CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
      RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
      RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
      CFG_Node *views[12];
      for(U32 i = 0; i < ArrayCount(views); i++) { views[i] = rd_fixture_view(left, str8_lit("text"), str8_zero(), i == 0); }
      rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
      if(bottom) { rd_panel_flag_set(left, str8_lit("tabs_on_bottom"), 1); }
      uishell_tab_list_watch = left;
      UIShell_RegsScope(.window = ws->cfg_id)
      {
        // The last tab, past the strip's end, is selected: it scrolls into view.
        rd_panel_focus_mark(right);
        rd_fixture_select(views[ArrayCount(views)-1], 1);
        uishell_tab_list_settle(scratch, ws, window, owner);
        Rng2F32 strip = uishell_tab_list_strip;
        B32 crowded = uishell_tab_list_count == ArrayCount(views) && uishell_tab_list_content > dim_2f32(strip).x;
        fprintf(stderr, "%s tab list %.*s %s: the strip is crowded (%.0f along %.0f)\n", crowded ? "PASS" : "FAIL", str8_varg(style), edge,
                uishell_tab_list_content, dim_2f32(strip).x);
        failures += !crowded;

        //- The prepass's layout is where the build put each tab.
        U32 placed = 0;
        F32 origin = strip.x0 - floor_f32(uishell_tab_list_scroll);
        for(U64 i = 0; i < uishell_tab_list_count; i++)
        {
          UI_Box *tab = uishell_tab_list_box(left, views[i]);
          B32 ok = !ui_box_is_nil(tab) && abs_f32(tab->rect.x0 - (origin + uishell_tab_list_spans[i].min)) < 0.5f &&
            abs_f32(tab->rect.x1 - (origin + uishell_tab_list_spans[i].max)) < 0.5f &&
            tab->rect.y0 >= strip.y0 - 1.f && tab->rect.y1 <= strip.y1 + 1.f && dim_2f32(tab->rect).y <= uishell_tab_list_thickness;
          placed += ok;
          if(!ok)
          {
            fprintf(stderr, "  tab %llu built at %.1f..%.1f, %.1f..%.1f; laid out at %.1f..%.1f in %.1f..%.1f\n", (unsigned long long)i,
                    tab->rect.x0, tab->rect.x1, tab->rect.y0, tab->rect.y1, origin + uishell_tab_list_spans[i].min,
                    origin + uishell_tab_list_spans[i].max, strip.y0, strip.y1);
          }
        }
        B32 same = placed == ArrayCount(views);
        fprintf(stderr, "%s tab list %.*s %s: the build places every tab where the prepass laid it out (%u of %u)\n", same ? "PASS" : "FAIL",
                str8_varg(style), edge, placed, (U32)ArrayCount(views));
        failures += !same;

        //- The selected tab is fully visible.
        UI_Box *last = uishell_tab_list_box(left, views[ArrayCount(views)-1]);
        B32 visible = !ui_box_is_nil(last) && last->rect.x0 >= strip.x0 && last->rect.x1 <= strip.x1;
        fprintf(stderr, "%s tab list %.*s %s: the selected tab is fully visible (%.1f..%.1f in %.1f..%.1f)\n", visible ? "PASS" : "FAIL",
                str8_varg(style), edge, last->rect.x0, last->rect.x1, strip.x0, strip.x1);
        failures += !visible;

        //- Focus and selection move no tab.
        F32 before[2*ArrayCount(views)], after[2*ArrayCount(views)];
        for(U32 i = 0; i < ArrayCount(views); i++)
        {
          Rng2F32 r = uishell_tab_list_box(left, views[i])->rect;
          before[2*i] = r.x0; before[2*i+1] = r.x1;
        }
        char *steps[] = {"focusing the panel", "selecting another visible tab", "focusing the other panel"};
        for EachElement(s, steps)
        {
          if(s == 0) { rd_panel_focus_mark(left); }
          if(s == 1) { rd_fixture_select(views[ArrayCount(views)-3], 1); }
          if(s == 2) { rd_panel_focus_mark(right); }
          uishell_tab_list_settle(scratch, ws, window, owner);
          B32 still = 1;
          for(U32 i = 0; i < ArrayCount(views); i++)
          {
            Rng2F32 r = uishell_tab_list_box(left, views[i])->rect;
            after[2*i] = r.x0; after[2*i+1] = r.x1;
            still &= abs_f32(after[2*i] - before[2*i]) < 0.5f && abs_f32(after[2*i+1] - before[2*i+1]) < 0.5f;
          }
          fprintf(stderr, "%s tab list %.*s %s: %s moves no tab\n", still ? "PASS" : "FAIL", str8_varg(style), edge, steps[s]);
          failures += !still;
        }

        //- A middle click closes a tab once, on its close button or on the tab.
        CFG_Node *target = views[ArrayCount(views)-3];
        UI_Box *tab = uishell_tab_list_box(left, target);
        U64 k = rd_view_ui_key(rd_view_address_from_cfg(target)).u64[0];
        UI_Box *close = ui_box_from_key(ui_key_from_stringf(tab->key, "###close_view_%I64x", k));
        F32 y = center_2f32(tab->rect).y;
        if(rd_tab_style_presets[style_idx].show_close)
        {
          U32 by_button = ui_box_is_nil(close) ? 0 : uishell_tab_list_click_closes(scratch, ws, window, owner, center_2f32(close->rect), WM_Key_MiddleMouseButton, target);
          U32 by_left = ui_box_is_nil(close) ? 0 : uishell_tab_list_click_closes(scratch, ws, window, owner, center_2f32(close->rect), WM_Key_LeftMouseButton, target);
          B32 once = by_button == 1 && by_left == 1;
          fprintf(stderr, "%s tab list %.*s %s: a middle or left click on the close button closes the tab once (%u, %u)\n", once ? "PASS" : "FAIL",
                  str8_varg(style), edge, by_button, by_left);
          failures += !once;
        }
        F32 x = ui_box_is_nil(close) ? tab->rect.x1 - 4.f : close->rect.x0 - 4.f;
        U32 by_tab = uishell_tab_list_click_closes(scratch, ws, window, owner, v2f32(x, y), WM_Key_MiddleMouseButton, target);
        fprintf(stderr, "%s tab list %.*s %s: a middle click on the tab closes it once (%u)\n", by_tab == 1 ? "PASS" : "FAIL",
                str8_varg(style), edge, by_tab);
        failures += (by_tab != 1);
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

internal B32
uishell_panel_diagnostics(RD_WindowState *ws)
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
  failures += uishell_tab_list_diagnostics(ws);
  failures += !uishell_sidebar_docking_diagnostics(ws);
  failures += !uishell_border_diagnostics(ws);
  fprintf(stderr, "Panel diagnostics: %u failures\n", failures);
  return failures == 0;
}
