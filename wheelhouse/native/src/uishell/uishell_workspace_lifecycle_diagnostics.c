// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Workspace close affordances (#229): detach keeps a subject workspace's layout
// for its row to reopen, close destroys a subjectless one, the last close
// leaves a fresh workspace, and new-workspace sits on the Other workspaces
// header. Runs after the sidebar host diagnostics on the same fixture window.

#define LifecycleCheck(cond, msg) do { if(!(cond)) { ok = 0; fprintf(stderr, "FAIL workspace lifecycle: %s\n", msg); } } while(0)

// A default group stored as is, first in `section` (a fixture's own data,
// not an edit).
internal void
uishell_workspace_lifecycle_put_default(UIShell_SidebarState *state, String8 id, String8 label, String8 section)
{
  WheelhouseLocalFact facts[4] = {0};
  facts[0].key = uishell_sidebar_text(str8_lit("display.label")); facts[0].kind = WHEELHOUSE_FACT_TEXT; facts[0].text = uishell_sidebar_text(label);
  facts[1].key = uishell_sidebar_text(str8_lit(".position")); facts[1].kind = WHEELHOUSE_FACT_TEXT; facts[1].text = uishell_sidebar_text(str8_lit("0"));
  facts[2].key = uishell_sidebar_text(str8_lit(".section")); facts[2].kind = WHEELHOUSE_FACT_ENTITY;
  facts[2].entity = uishell_sidebar_entity(uishell_sidebar_local_provider, str8_lit(".section"), section);
  facts[3].key = uishell_sidebar_text(str8_lit(".default")); facts[3].kind = WHEELHOUSE_FACT_BOOL; facts[3].integer = 1;
  char *error = 0;
  uishell_sidebar_result(state, wheelhouse_local_set(state->core, uishell_sidebar_text(str8_lit(".group")), uishell_sidebar_text(id), facts, ArrayCount(facts), &error), error);
  state->locals_sent = 1;
}

internal B32
uishell_workspace_lifecycle_find(UIShell_SidebarState *state, String8 entity_id, CFG_ID workspace_id, UIShell_SidebarNode *out)
{
  for(U64 i = 0; uishell_sidebar_viewing(state) && i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode node = {0}; uishell_sidebar_node(state, i, &node);
    if(node.is_section) { continue; }
    if((entity_id.size && str8_match(uishell_sidebar_string(node.entity.id), entity_id, 0)) ||
       (workspace_id && node.state == WHEELHOUSE_LIVE && uishell_sidebar_node_cfg(&node) == workspace_id))
    { *out = node; return 1; }
  }
  return 0;
}

internal U64
uishell_workspace_lifecycle_queued(String8 name, CFG_ID cfg)
{
  U64 count = 0;
  for(U64 list = 0; list < ArrayCount(rd_state->cmds); list++)
  {
    for(UIShell_CmdNode *n = rd_state->cmds[list].first; n; n = n->next)
    { count += str8_match(n->cmd.name, name, 0) && n->cmd.regs->cfg == cfg; }
  }
  return count;
}

// The center of the box keyed `suffix` under its nearest keyed ancestor, as
// last laid out in `ui`; zero when absent.
internal Vec2F32
uishell_workspace_lifecycle_center(UI_State *ui, String8 suffix)
{
  for(UI_Box *b = ui->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui->root).next)
  {
    UI_Box *keyed = b->parent;
    while(!ui_box_is_nil(keyed) && ui_key_match(keyed->key, ui_key_zero())) { keyed = keyed->parent; }
    if(!ui_box_is_nil(keyed) && ui_key_match(b->key, ui_key_from_string(keyed->key, suffix))) { return center_2f32(b->rect); }
  }
  return v2f32(0, 0);
}

// Drags the box keyed `from` onto the box keyed `to` through the rendered
// sidebar: press, move past the threshold, release; the shared drag finish
// runs each frame, as at the end of a window's build. Returns whether the
// drag started and the target lit up.
internal B32
uishell_workspace_lifecycle_drag(RD_WindowState *ws, CFG_Node *window, Arena *arena, String8 from, String8 to, String8 lit)
{
  UI_State *saved_ui = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  Vec2F32 start = {0}, target = {0};
  B32 lit_seen = 0;
  for(U32 frame = 0; frame < 7; frame++)
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
    UI_IconInfo icons = ws->ui->icon_info;
    UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
    Vec2F32 at = frame < 2 ? start : frame == 2 ? add_2f32(start, v2f32(0, 12)) : target;
    if(frame == 1 || frame == 5)
    {
      event.v = (UI_Event){.key = WM_Key_LeftMouseButton, .kind = frame == 1 ? UI_EventKind_Press : UI_EventKind_Release, .pos = at};
      events.first = events.last = &event; events.count = 1;
    }
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = at;
    UIShell_RegsScope(.window = window->id)
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
    { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
    uishell_sidebar_drag_finish(ws);
    ui_end_build();
    if(frame == 0) { start = uishell_workspace_lifecycle_center(test, from); }
    if(frame >= 2) { target = uishell_workspace_lifecycle_center(test, to); }
    if(frame == 4) { lit_seen = rd_drag_is_active() && !ui_box_is_nil(ui_box_from_key(ui_key_from_string(ui_key_zero(), lit))); }
  }
  rd_drag_kill(); ui_kill_action();
  ui_select_state(saved_ui); ui_state_release(test);
  return lit_seen;
}

internal B32
uishell_workspace_lifecycle_diagnostics(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  B32 ok = 1;
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  UIShell_SidebarState *state = ws != &rd_nil_window_state ? uishell_sidebar_init(ws) : 0;
  LifecycleCheck(state && state->core, "sidebar fixture core");
  if(!ok) { scratch_end(scratch); return 0; }
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  uishell_sidebar_observe(state, &split);
  uishell_sidebar_refresh(state);

  //- Open the fixture subject workspace and give it a user layout change.
  //  The host diagnostics ended its subject; its provider says it is live
  //  again, so the core lets a close keep it.
  {
    WheelhouseFact live[3] = {0};
    String8 keys[3] = {str8_lit("subject.state"), str8_lit("entity.kind"), str8_lit("entity.id")};
    String8 values[3] = {str8_lit("Active"), str8_lit("convoy"), str8_lit(UIShell_FixtureMulti)};
    for(U64 i = 0; i < ArrayCount(live); i++)
    { live[i].key = uishell_sidebar_text(keys[i]); live[i].kind = WHEELHOUSE_FACT_TEXT; live[i].text = uishell_sidebar_text(values[i]); }
    LifecycleCheck(wheelhouse_apply_entity(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("convoy")),
                                          uishell_sidebar_text(str8_lit(UIShell_FixtureMulti)), uishell_sidebar_text(str8_lit("flotilla-tables")), live, ArrayCount(live), 0),
                   "the fixture subject is live");
    uishell_sidebar_refresh(state);
  }
  UIShell_SidebarNode node = {0};
  LifecycleCheck(uishell_workspace_lifecycle_find(state, str8_lit(UIShell_FixtureMulti), 0, &node), "fixture subject row");
  if(node.state != WHEELHOUSE_LIVE)
  {
    LifecycleCheck(uishell_sidebar_intend(state, uishell_sidebar_activate_intent(node), 0), "open subject");
    uishell_sidebar_effects(state, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    uishell_workspace_lifecycle_find(state, str8_lit(UIShell_FixtureMulti), 0, &node);
  }
  CFG_Node *subject = cfg_node_from_id(uishell_sidebar_node_cfg(&node));
  LifecycleCheck(node.state == WHEELHOUSE_LIVE && subject != &cfg_nil_node, "subject workspace live");
  CFG_Node *marker = cfg_node_new(rd_state->cfg, subject, str8_lit("lifecycle_marker"));
  CFG_ID subject_id = subject->id, marker_id = marker->id;
  U64 open_count = split.inventory.count;
  LifecycleCheck(uishell_sidebar_close_kind(node) == UIShell_SidebarCloseKind_Detach,
                 "a live subject workspace offers detach");

  //- Detach from the palette (no explicit workspace) acts on the Visible Workspace.
  ws->root_controlled_split_selected_workspace_id = subject_id;
  UIShell_RegsScope(.window = window->id) { uishell_dispatch_window_command(str8_lit("detach_workspace")); }
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  LifecycleCheck(cfg_node_from_id(subject_id) == subject && str8_match(subject->string, str8_lit("detached_workspace"), 0),
                 "detach keeps the workspace node, marked detached");
  LifecycleCheck(split.inventory.count == open_count-1, "detached workspace leaves the inventory");
  for(UIShell_MaterializedWorkspace *w = split.inventory.first; w; w = w->next)
  { LifecycleCheck(w->id != subject_id, "detached workspace is not materialized"); }
  uishell_sidebar_observe(state, &split);
  uishell_sidebar_refresh(state);
  uishell_workspace_lifecycle_find(state, str8_lit(UIShell_FixtureMulti), 0, &node);
  LifecycleCheck(node.state == WHEELHOUSE_LATENT && node.openable, "detached subject row goes latent and stays openable");

  //- Reopening the row reattaches the same layout.
  LifecycleCheck(uishell_sidebar_intend(state, uishell_sidebar_activate_intent(node), 0), "reopen subject");
  uishell_sidebar_effects(state, &split);
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  LifecycleCheck(str8_match(subject->string, str8_lit("workspace"), 0) &&
                 cfg_node_from_id(marker_id) == marker && marker->parent == subject,
                 "reopen reattaches the detached node and its layout");
  LifecycleCheck(split.inventory.count == open_count && ws->root_controlled_split_selected_workspace_id == subject_id,
                 "reopened workspace is materialized and selected");
  cfg_node_release(rd_state->cfg, marker);

  //- A subjectless workspace offers ×, and closing it destroys it.
  CFG_Node *loose = uishell_new_workspace(window);
  CFG_ID loose_id = loose->id;
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  uishell_sidebar_observe(state, &split);
  uishell_sidebar_refresh(state);
  UIShell_SidebarNode loose_node = {0};
  LifecycleCheck(uishell_workspace_lifecycle_find(state, str8_zero(), loose_id, &loose_node) &&
                 uishell_sidebar_close_kind(loose_node) == UIShell_SidebarCloseKind_Destroy,
                 "a subjectless workspace offers close");
  LifecycleCheck(!uishell_workspace_cfg_has_subject(loose), "new workspaces have no subject");

  //- A local workspace is its own host entity: it has details (a hover card).
  String8 local_id = push_str8_copy(scratch.arena, uishell_sidebar_local_entity(loose));
  {
    LifecycleCheck(str8_match(uishell_sidebar_string(loose_node.entity.kind), str8_lit(".workspace"), 0) &&
                   str8_match(uishell_sidebar_string(loose_node.entity.id), local_id, 0),
                   "a local workspace's row is its host entity");
    WheelhouseEntity local = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit(".workspace"), local_id);
    LifecycleCheck(uishell_sidebar_card_find(state, local, 0) != WHEELHOUSE_NONE, "a local workspace has details for its hover card");
    B32 lit = 0;

    //- Dropped on another local group with Option/Alt held, a workspace stays
    //  at home and that group gets a ghost of it; without, it moves there.
    {
      UIShell_LocalGroup *builds = uishell_sidebar_local_new_group(window, str8_lit("Builds"));
      String8 builds_id = push_str8_copy(scratch.arena, builds->id);
      String8 builds_section = push_str8_copy(scratch.arena, builds->section->id);
      UIShell_LocalPin seed = {.ghost = str8_lit("lifecycle-seed"), .compact = 1,
        .target = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit("project"), str8_lit("project:p"))};
      uishell_sidebar_local_add_pin(state, &seed, builds_id, 0);
      uishell_sidebar_observe(state, &split);
      uishell_sidebar_refresh(state);
      UIShell_SidebarNode seed_node = {0}, row_node = {0};
      uishell_workspace_lifecycle_find(state, str8_lit("lifecycle-seed"), 0, &seed_node);
      uishell_workspace_lifecycle_find(state, str8_zero(), loose_id, &row_node);
      String8 seed_row = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(seed_node.key));
      String8 loose_row = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(row_node.key));
      String8 line = push_str8f(scratch.arena, "group_drop_line_%S", builds_id);
      uishell_sidebar_test_modifiers = WM_Modifier_Alt;
      lit = uishell_workspace_lifecycle_drag(ws, window, scratch.arena, loose_row, seed_row, line);
      uishell_sidebar_test_modifiers = 0;
      B32 ghosted = 0;
      builds = uishell_sidebar_local_group(window, builds_id);
      for(U64 p = 0; builds && p < builds->pin_count; p++)
      {
        WheelhouseEntity target = uishell_sidebar_pin_entity(&builds->pins[p]);
        ghosted |= str8_match(uishell_sidebar_string(target.id), local_id, 0) && str8_match(uishell_sidebar_string(target.kind), str8_lit(".workspace"), 0);
      }
      LifecycleCheck(lit && ghosted && !str8_match(uishell_sidebar_local_lives_in(loose), builds_id, 0),
                     "Option-dropping a workspace on another group adds a ghost of it there and leaves it at home");
      uishell_sidebar_observe(state, &split);
      uishell_sidebar_refresh(state);
      uishell_workspace_lifecycle_find(state, str8_zero(), loose_id, &row_node);
      loose_row = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(row_node.key));
      uishell_workspace_lifecycle_find(state, str8_lit("lifecycle-seed"), 0, &seed_node);
      seed_row = push_str8f(scratch.arena, "###entry_%S", uishell_sidebar_string(seed_node.key));
      lit = uishell_workspace_lifecycle_drag(ws, window, scratch.arena, loose_row, seed_row, line);
      LifecycleCheck(lit && str8_match(uishell_sidebar_local_lives_in(loose), builds_id, 0),
                     "dropping a workspace on another group moves it there");
      // Forgetting its group's section removes the group, and the core moves
      // the workspace back to the default group.
      uishell_sidebar_local_forget_section(window, builds_section);
      LifecycleCheck(!uishell_sidebar_local_lives_in(loose).size, "a workspace whose group goes has no group of its own");
      split = uishell_root_controlled_split_from_window(scratch.arena, window);
      uishell_sidebar_observe(state, &split);
      uishell_sidebar_refresh(state);
      uishell_workspace_lifecycle_find(state, str8_zero(), loose_id, &loose_node);
    }
  }
  // Match every placement of the subject and use whichever renders as a row.
  String8 row_keys[8] = {push_str8_copy(scratch.arena, uishell_sidebar_string(loose_node.key))};
  U64 row_key_count = 1;
  for(U64 i = 0; i < uishell_sidebar_node_count(state) && row_key_count < ArrayCount(row_keys); i++)
  {
    UIShell_SidebarNode n = {0}; uishell_sidebar_node(state, i, &n);
    if(!n.is_section && str8_match(uishell_sidebar_string(n.entity.id), str8_lit(UIShell_FixtureMulti), 0))
    { row_keys[row_key_count++] = push_str8_copy(scratch.arena, uishell_sidebar_string(n.key)); }
  }

  //- A project's header is its project workspace (sidebar-headers.md, One
  //  row, one workspace): a click on it opens the workspace, leaving the
  //  project open (its disclosure collapses it). ⋯ in its status slot, as
  //  a row's, opens the project workspace's menu and its level's view, so it
  //  shows before the workspace opens: the project's level offers sorts.
  {
    UIShell_SidebarNode project = {0};
    LifecycleCheck(uishell_workspace_lifecycle_find(state, str8_lit("project:p"), 0, &project) && project.state != WHEELHOUSE_LIVE,
                   "the fixture project isn't open");
    String8 key = push_str8_copy(scratch.arena, uishell_sidebar_string(project.key));
    UI_State *saved_ui = ui_state, *test = ui_state_alloc();
    ui_select_state(test);
    Vec2F32 title = {0};
    B32 more_closed = 0, more_open = 0, more_inside = 0, menu_opened = 0;
    Vec2F32 more_at = {0};
    // Frames: 0-1 hover the header (⋯, for its view), 2 presses its title, 3 releases,
    // 4-5 hover it again (⋯, the workspace open), 6 presses ⋯, 7 releases,
    // 8 settles with its menu open.
    for(U32 frame = 0; frame < 9; frame++)
    {
      split = uishell_root_controlled_split_from_window(scratch.arena, window);
      UI_IconInfo icons = ws->ui->icon_info;
      UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
      if(frame == 2 || frame == 3 || frame == 6 || frame == 7)
      {
        event.v = (UI_Event){.key = WM_Key_LeftMouseButton, .kind = frame % 2 == 0 ? UI_EventKind_Press : UI_EventKind_Release,
                             .pos = frame < 6 ? title : more_at};
        events.first = events.last = &event; events.count = 1;
      }
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      U64 built = test->build_index;
      ui_state->mouse = frame == 0 ? v2f32(-100, -100) : frame >= 6 ? more_at : title;
      UIShell_RegsScope(.window = window->id)
      UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
      { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
      uishell_sidebar_drag_finish(ws);
      ui_end_build();
      if(frame == 0)
      {
        // Just inside the row's start: its title, short of + and ⋯.
        UI_Box *row = ui_box_from_key(ui_key_zero());
        for(UI_Box *b = test->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, test->root).next)
        { if(!ui_box_is_nil(b->parent) && ui_key_match(b->key, ui_key_from_stringf(b->parent->key, "###entry_%S", key))) { row = b; break; } }
        title = v2f32(row->rect.x0+20.f, (row->rect.y0+row->rect.y1)*0.5f);
      }
      B32 more = 0;
      UI_Box *row = &ui_nil_box;
      for(UI_Box *b = test->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, test->root).next)
      {
        if(!ui_box_is_nil(b->parent) && ui_key_match(b->key, ui_key_from_stringf(b->parent->key, "###entry_%S", key))) { row = b; }
        if(str8_ends_with(b->string, push_str8f(scratch.arena, "###more_%S", key), 0) && b->last_touched_build_index == built)
        {
          more = 1;
          if(frame == 5)
          {
            more_at = center_2f32(b->rect);
            more_inside = !ui_box_is_nil(row) && b->rect.x0 >= row->rect.x0 && b->rect.x1 <= row->rect.x1+0.5f;
          }
        }
      }
      if(frame == 8) { menu_opened = ui_any_ctx_menu_is_open(); ui_ctx_menu_close(); }
      // As a window's frame does, the sidebar observes what the click opened.
      if(frame >= 3)
      {
        split = uishell_root_controlled_split_from_window(scratch.arena, window);
        uishell_sidebar_observe(state, &split);
        uishell_sidebar_refresh(state);
      }
      if(frame == 1) { more_closed = more; }
      if(frame == 5) { more_open = more; }
    }
    ui_select_state(saved_ui); ui_state_release(test);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    uishell_workspace_lifecycle_find(state, str8_lit("project:p"), 0, &project);
    LifecycleCheck(title.x > 0 && more_closed, "a project with no open workspace or order shows ⋯ for its level's view");
    LifecycleCheck(project.state == WHEELHOUSE_LIVE && !project.collapsed, "a click on its header opens its workspace, and leaves it open");
    LifecycleCheck(more_open && more_inside && uishell_sidebar_close_kind(project) != UIShell_SidebarCloseKind_None,
                   "once open, it shows ⋯ in its status slot, as a row does, for the workspace's menu, which leads with its close");
    LifecycleCheck(menu_opened, "⋯ opens the project workspace's menu");
    CFG_Node *opened = cfg_node_from_id(uishell_sidebar_node_cfg(&project));
    if(opened != &cfg_nil_node) { uishell_workspace_close(window, uishell_workspace_id_from_cfg(opened), 0); }
  }

  //- Hovering a row swaps its status mark for ⋯, inside the row, and ⋯ opens
  //  the row's menu, which leads with the close the core chooses: Detach
  //  workspace for a subject, Close workspace for none. The Workspaces group
  //  hosts chrome: its header's + makes a workspace, and its New workspace
  //  footer opens on hover only with the dev toggle sidebar_footer_rows
  //  (sidebar-headers.md, One row, one workspace).
  {
    UI_State *saved_ui = ui_state, *test = ui_state_alloc();
    ui_select_state(test);
    RD_ChromeNiche saved_niche = ws->chrome_niche[RD_ChromeElementKind_NewWorkspace];
    ws->chrome_niche[RD_ChromeElementKind_NewWorkspace] = RD_ChromeNiche_SectionHeader;
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    B32 entry_row = 0, titled = 0, footer_open[3] = {0};
    // Frames: 0-1 settle with no hover, 2-3 hover the subject row, 4-5 hover
    // the subjectless row. Each hover reads the previous frame's row rect.
    Vec2F32 row_centers[2] = {0}; // [0] subject, [1] subjectless
    Rng2F32 row_rects[2] = {0};
    // Boxes not rebuilt are recycled, so record what each hover phase drew.
    B32 more_seen[3] = {0}, more_inside[3] = {0};
    F32 more_faint[3] = {0};
    for(U32 frame = 0; frame < 6; frame++)
    {
      UI_IconInfo icons = ws->ui->icon_info;
      UI_AnimationInfo animation = {0}; UI_EventList events = {0};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      U32 hover = frame/2;
      ui_state->mouse = hover == 0 ? v2f32(-100, -100) : row_centers[hover-1];
      UIShell_RegsScope(.window = window->id)
      UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
      { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
      ui_end_build();
      for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
      {
        if(ui_box_is_nil(box->parent)) { continue; }
        if(str8_match(box->string, str8_lit("###make_section_.section:workspaces"), 0))
        {
          entry_row = 1;
          if(dim_2f32(box->rect).y >= 1 && frame % 2 == 1) { footer_open[hover] = 1; }
        }
        // The header's title is its list's one entry, of no View.
        if(ui_key_match(box->key, ui_key_from_string(box->parent->key, uishell_sidebar_header_entry_name(scratch.arena, &cfg_nil_node))))
        {
          for(UI_Box *b = box; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, box).next)
          { titled |= str8_match(ui_box_display_string(b), str8_lit("WORKSPACES"), 0); }
        }
        for(U64 r = 0; r < row_key_count; r++)
        {
          U64 slot = r == 0 ? 1 : 0;
          if(ui_key_match(box->key, ui_key_from_stringf(box->parent->key, "###sidebar_row_%S", row_keys[r])) &&
             row_centers[slot].x == 0)
          { row_centers[slot] = center_2f32(box->rect); row_rects[slot] = box->rect; }
          if(frame % 2 == 1 && str8_ends_with(box->string, push_str8f(scratch.arena, "###more_%S", row_keys[r]), 0))
          {
            more_seen[hover] = 1;
            more_faint[hover] = box->transparency;
            Rng2F32 row = row_rects[slot];
            more_inside[hover] = box->rect.x0 >= row.x0 && box->rect.x1 <= row.x1+0.5f;
          }
        }
      }
    }
    LifecycleCheck(row_centers[0].x > 0 && row_centers[1].x > 0, "subject and subjectless rows are rendered");
    LifecycleCheck(more_seen[0] && more_inside[0] && more_faint[0] == uishell_control_transparency(0) && more_faint[0] > 0, "⋯ is faint without hover");
    LifecycleCheck(more_seen[1] && more_inside[1], "hovering a subject row shows ⋯ inside it");
    LifecycleCheck(more_seen[2] && more_inside[2], "hovering a subjectless row shows ⋯ inside it");
    LifecycleCheck(ws->chrome_section_header_frame == rd_state->frame_index+1, "Workspaces records the frame it hosted chrome");
    LifecycleCheck(titled, "the local workspace section is titled Workspaces");
    LifecycleCheck(entry_row && !footer_open[0] && !footer_open[1] && !footer_open[2],
                   "without the dev toggle the Workspaces footer is built closed");

    // ⋯ opens the row's menu; its first item is the close, and choosing it
    // queues that command for the row's workspace.
    // Frames: 0-1 hover the row, 2 presses ⋯, 3 releases, 4-5 settle with
    // the menu open, 6 presses its first item, 7 releases, 8 settles.
    for(U32 target = 0; target < 2; target++)
    {
      String8 command = target == 0 ? str8_lit("detach_workspace") : str8_lit("close_workspace");
      String8 label = target == 0 ? str8_lit("Detach workspace") : str8_lit("Close workspace");
      CFG_ID expected = target == 0 ? subject_id : loose_id;
      U64 queued_before = uishell_workspace_lifecycle_queued(command, expected);
      Vec2F32 more = {0}, item = {0};
      B32 menu_open = 0, leads = 0;
      for(U32 frame = 0; frame < 9; frame++)
      {
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
        Vec2F32 at = frame < 2 || more.x == 0 ? row_centers[target] : frame < 6 || item.x == 0 ? more : item;
        if(frame == 2 || frame == 3 || frame == 6 || frame == 7)
        {
          event.v = (UI_Event){.key = WM_Key_LeftMouseButton, .kind = frame % 2 == 0 ? UI_EventKind_Press : UI_EventKind_Release,
                               .pos = at, .timestamp_us = 5000000+(target*10+frame)*50000};
          events.first = events.last = &event; events.count = 1;
        }
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = at;
        UIShell_RegsScope(.window = window->id)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
        ui_end_build();
        for(UI_Box *box = test->root; frame == 1 && !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
        {
          for(U64 r = target == 0 ? 1 : 0; r < (target == 0 ? row_key_count : 1); r++)
          {
            if(str8_ends_with(box->string, push_str8f(scratch.arena, "###more_%S", row_keys[r]), 0))
            { more = center_2f32(box->rect); }
          }
        }
        if(frame == 5)
        {
          menu_open = ui_any_ctx_menu_is_open();
          UI_Box *first = &ui_nil_box;
          for(UI_Box *b = test->ctx_menu_root; !ui_box_is_nil(b) && ui_box_is_nil(first); b = ui_box_rec_df_pre(b, test->ctx_menu_root).next)
          { if(b->flags & UI_BoxFlag_Clickable && ui_box_display_string(b).size && b != test->ctx_menu_root) { first = b; } }
          leads = str8_match(ui_box_display_string(first), label, 0);
          if(leads) { item = center_2f32(first->rect); }
        }
      }
      LifecycleCheck(more.x > 0, target == 0 ? "a subject row's ⋯ has a hit rect" : "a subjectless row's ⋯ has a hit rect");
      LifecycleCheck(menu_open, "clicking ⋯ opens the row's menu");
      LifecycleCheck(leads, target == 0 ? "a subject's menu leads with Detach workspace" : "a subjectless row's menu leads with Close workspace");
      LifecycleCheck(uishell_workspace_lifecycle_queued(command, expected) > queued_before,
                     target == 0 ? "choosing Detach queues detach_workspace" : "choosing Close queues close_workspace");
      ui_ctx_menu_close();
    }

    // The local Workspaces header's + offers New workspace and New group;
    // New workspace opens a name field in the section's footer. Frames: 0-1
    // hover the header, 2 presses +, 3 releases, 4-5 settle with the menu
    // open, 6 presses its first item, 7 releases, 8-11 settle.
    {
      Vec2F32 header = {0}, add = {0}, item = {0};
      B32 leads = 0, naming = 0, footer_shown = 0;
      for(U32 frame = 0; frame < 12; frame++)
      {
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
        Vec2F32 at = frame < 2 || add.x == 0 ? header : frame < 6 || item.x == 0 ? add : item;
        if(frame == 2 || frame == 3 || frame == 6 || frame == 7)
        {
          event.v = (UI_Event){.key = WM_Key_LeftMouseButton, .kind = frame % 2 == 0 ? UI_EventKind_Press : UI_EventKind_Release,
                               .pos = at, .timestamp_us = 6000000+frame*50000};
          events.first = events.last = &event; events.count = 1;
        }
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = at;
        UIShell_RegsScope(.window = window->id)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
        ui_end_build();
        for(UI_Box *box = test->root; frame < 2 && !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
        {
          if(ui_box_is_nil(box->parent)) { continue; }
          if(ui_key_match(box->key, ui_key_from_string(box->parent->key, str8_lit("###section_header_.section:workspaces"))))
          { header = center_2f32(box->rect); }
          if(str8_ends_with(box->string, str8_lit("###section_add_.section:workspaces"), 0)) { add = center_2f32(box->rect); }
        }
        if(frame == 5)
        {
          UI_Box *first = &ui_nil_box;
          for(UI_Box *b = test->ctx_menu_root; !ui_box_is_nil(b) && ui_box_is_nil(first); b = ui_box_rec_df_pre(b, test->ctx_menu_root).next)
          { if(b->flags & UI_BoxFlag_Clickable && ui_box_display_string(b).size && b != test->ctx_menu_root) { first = b; } }
          leads = str8_match(ui_box_display_string(first), str8_lit("New workspace"), 0);
          if(leads) { item = center_2f32(first->rect); }
        }
        if(frame == 11)
        {
          naming = state->make_key == u64_hash_from_str8(str8_lit("section_.section:workspaces"));
          for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
          { if(str8_match(box->string, str8_lit("###make_section_.section:workspaces"), 0) && dim_2f32(box->rect).y >= 1) { footer_shown = 1; } }
        }
      }
      LifecycleCheck(add.x > 0, "hovering the Workspaces header shows +");
      LifecycleCheck(leads, "the Workspaces header's + offers New workspace first");
      LifecycleCheck(naming && footer_shown, "choosing it names a new workspace in the Workspaces footer");
      state->make_key = 0;
      ui_ctx_menu_close();
    }

    // With the dev toggle, the footer animates open when the pointer reaches
    // the group's last row (just above the footer, where it is now).
    {
      B32 saved_toggle = DEV_sidebar_footer_rows;
      DEV_sidebar_footer_rows = 1;
      B32 opened = 0;
      for(U32 frame = 0; frame < 8; frame++)
      {
        Vec2F32 last_row = row_centers[1];
        for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
        {
          if(str8_match(box->string, str8_lit("###make_section_.section:workspaces"), 0))
          { last_row = v2f32(center_2f32(box->rect).x, box->rect.y0-6.f); }
        }
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = last_row;
        UIShell_RegsScope(.window = window->id)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
        ui_end_build();
      }
      for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
      { if(str8_match(box->string, str8_lit("###make_section_.section:workspaces"), 0) && dim_2f32(box->rect).y >= 1) { opened = 1; } }
      LifecycleCheck(opened, "with the dev toggle, the footer opens when the pointer reaches the Workspaces group's last row");
      DEV_sidebar_footer_rows = saved_toggle;
      // Let the footer close again before the checks below.
      for(U32 frame = 0; frame < 8; frame++)
      {
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = v2f32(-100, -100);
        UIShell_RegsScope(.window = window->id)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
        ui_end_build();
      }
    }

    // Collapsed, the Workspaces group draws no entry row and doesn't claim
    // the niche, so new-workspace moves to the sidebar action row.
    {
      UIShell_SidebarSection *workspaces = state->sections;
      for(; workspaces && !str8_match(workspaces->key, str8_lit(".section:workspaces"), 0); workspaces = workspaces->next) {}
      LifecycleCheck(workspaces != 0, "Workspaces section state exists");
      if(workspaces)
      {
        workspaces->collapsed = 1;
        ws->chrome_section_header_frame = 0;
        B32 entry_drawn = 0;
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = v2f32(-100, -100);
        UIShell_RegsScope(.window = window->id)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, 320, 900), &split); }
        ui_end_build();
        for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
        {
          if(str8_match(box->string, str8_lit("###make_section_.section:workspaces"), 0)) { entry_drawn = 1; }
        }
        LifecycleCheck(!entry_drawn, "collapsed Workspaces draws no New workspace footer");
        LifecycleCheck(ws->chrome_section_header_frame == 0, "collapsed Workspaces leaves the niche to the action row");
        workspaces->collapsed = 0;
      }
    }
    ws->chrome_niche[RD_ChromeElementKind_NewWorkspace] = saved_niche;
    ui_select_state(saved_ui); ui_state_release(test);
  }

  UIShell_RegsScope(.window = window->id, .cfg = loose_id) { uishell_dispatch_window_command(str8_lit("detach_workspace")); }
  LifecycleCheck(cfg_node_from_id(loose_id) == &cfg_nil_node, "detaching a subjectless workspace destroys it");
  {
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    UIShell_SidebarNode gone = {0};
    WheelhouseEntity local = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit(".workspace"), local_id);
    LifecycleCheck(!uishell_workspace_lifecycle_find(state, local_id, 0, &gone) && uishell_sidebar_card_find(state, local, 0) == WHEELHOUSE_NONE,
                   "a destroyed local workspace's entity is retracted");
  }

  //- A detached workspace keeps its name reserved: it reopens under it.
  {
    LifecycleCheck(cfg_node_child_from_string(subject, str8_lit("label")) != &cfg_nil_node, "subject workspace has a label");
    // The name is the core's: the label is native's copy of it. A convoy's
    // is its title (renamed at its home, #4962), so it is published here.
    {
      WheelhouseFact titled[4] = {0};
      String8 keys[4] = {str8_lit("subject.state"), str8_lit("entity.kind"), str8_lit("entity.id"), str8_lit("display.label")};
      String8 values[4] = {str8_lit("Active"), str8_lit("convoy"), str8_lit(UIShell_FixtureMulti), str8_lit("Workspace 1")};
      for(U64 i = 0; i < ArrayCount(titled); i++)
      { titled[i].key = uishell_sidebar_text(keys[i]); titled[i].kind = WHEELHOUSE_FACT_TEXT; titled[i].text = uishell_sidebar_text(values[i]); }
      LifecycleCheck(uishell_store_send_name(state, subject, str8_lit("label"), str8_zero(), 0, 0, 0), "clear the user's name");
      LifecycleCheck(wheelhouse_apply_entity(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("convoy")),
                                            uishell_sidebar_text(str8_lit(UIShell_FixtureMulti)), uishell_sidebar_text(str8_lit("flotilla-tables")), titled, ArrayCount(titled), 0),
                     "the convoy's title is published");
      uishell_sidebar_refresh(state);
      split = uishell_root_controlled_split_from_window(scratch.arena, window);
      uishell_sidebar_observe(state, &split);
      uishell_store_read_overlay(state, window, 1);
    }
    LifecycleCheck(str8_match(rd_label_from_cfg(subject), str8_lit("Workspace 1"), 0), "name the subject workspace");
    UIShell_RegsScope(.window = window->id, .cfg = subject_id) { uishell_dispatch_window_command(str8_lit("detach_workspace")); }
    CFG_Node *fresh = uishell_new_workspace(window);
    LifecycleCheck(str8_match(subject->string, str8_lit("detached_workspace"), 0) &&
                   !str8_match(rd_label_from_cfg(fresh), str8_lit("Workspace 1"), 0),
                   "a new default name skips a detached workspace's name");
    UIShell_RegsScope(.window = window->id, .cfg = fresh->id) { uishell_dispatch_window_command(str8_lit("close_workspace")); }
    uishell_store_send_name(state, subject, str8_lit("label"), str8_zero(), 0, 0, 0);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    uishell_workspace_lifecycle_find(state, str8_lit(UIShell_FixtureMulti), 0, &node);
    LifecycleCheck(uishell_sidebar_intend(state, uishell_sidebar_activate_intent(node), 0), "reopen subject after name check");
    uishell_sidebar_effects(state, &split);
    LifecycleCheck(str8_match(subject->string, str8_lit("workspace"), 0), "subject reopened after name check");
  }

  //- Detaching a workspace whose subject ended destroys it, even from the palette:
  //  its row will never open it again.
  {
    WheelhouseFact end_fact = {0};
    end_fact.key = uishell_sidebar_text(str8_lit("subject.state"));
    end_fact.kind = WHEELHOUSE_FACT_TEXT;
    end_fact.text = uishell_sidebar_text(str8_lit("Landed"));
    LifecycleCheck(wheelhouse_apply_entity(state->core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("convoy")), uishell_sidebar_text(str8_lit(UIShell_FixtureMulti)),
                                          uishell_sidebar_text(str8_lit("flotilla-tables")), &end_fact, 1, 0), "end the fixture subject");
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    UIShell_SidebarNode ended = {0};
    LifecycleCheck(uishell_workspace_lifecycle_find(state, str8_zero(), subject_id, &ended) &&
                   uishell_sidebar_close_kind(ended) == UIShell_SidebarCloseKind_Destroy, "an ended subject's row offers close, not detach");
    ws->root_controlled_split_selected_workspace_id = subject_id;
    UIShell_RegsScope(.window = window->id) { uishell_dispatch_window_command(str8_lit("detach_workspace")); }
    LifecycleCheck(cfg_node_from_id(subject_id) == &cfg_nil_node, "detaching an ended subject's workspace destroys it");

    //- An ended row no open workspace stands for offers Remove (sidebar-
    //  headers.md, One row, one workspace; the core's lifecycle tests cover
    //  what it destroys). With nothing keeping the row it is refused, and
    //  nothing changes.
    UIShell_SidebarNode removable = {.close = WHEELHOUSE_CLOSE_REMOVE};
    LifecycleCheck(uishell_sidebar_close_kind(removable) == UIShell_SidebarCloseKind_Remove &&
                   str8_match(uishell_sidebar_close_label(UIShell_SidebarCloseKind_Remove), str8_lit("Remove"), 0), "an ended row's close is Remove");
    UIShell_SidebarNode gone = {0};
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    U64 before = split.inventory.count;
    LifecycleCheck(uishell_workspace_lifecycle_find(state, str8_lit(UIShell_FixtureMulti), 0, &gone) && !uishell_workspace_remove_ended(window, gone.entity) &&
                   uishell_root_controlled_split_from_window(scratch.arena, window).inventory.count == before,
                   "removing a row nothing keeps is refused, changing nothing");
  }

  //- Default names never repeat an open workspace's name, even after a close.
  {
    CFG_Node *first = uishell_new_workspace(window);
    uishell_new_workspace(window);
    cfg_node_release(rd_state->cfg, first);
    uishell_new_workspace(window);
    CFG_NodePtrList named = cfg_node_child_list_from_string(scratch.arena, window, str8_lit("workspace"));
    B32 distinct = 1;
    for(CFG_NodePtrNode *a = named.first; a; a = a->next)
      for(CFG_NodePtrNode *b = a->next; b; b = b->next)
    { distinct = distinct && !str8_match(rd_label_from_cfg(a->v), rd_label_from_cfg(b->v), 0); }
    LifecycleCheck(distinct, "new workspace names are unique among open workspaces");
  }

  //- Closing every workspace leaves exactly one fresh subjectless workspace.
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  U64 closing_count = split.inventory.count;
  CFG_ID *closing = push_array(scratch.arena, CFG_ID, closing_count);
  U64 idx = 0;
  for(UIShell_MaterializedWorkspace *w = split.inventory.first; w; w = w->next) { closing[idx++] = w->id; }
  for(U64 i = 0; i < closing_count; i++)
  { UIShell_RegsScope(.window = window->id, .cfg = closing[i]) { uishell_dispatch_window_command(str8_lit("close_workspace")); } }
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  B32 fresh = split.inventory.count == 1 && split.inventory.selected == split.inventory.first;
  for(U64 i = 0; fresh && i < closing_count; i++) { fresh = split.inventory.first->id != closing[i]; }
  LifecycleCheck(fresh && split.inventory.first->mount.workspace_cfg != &cfg_nil_node &&
                 !uishell_workspace_cfg_has_subject(split.inventory.first->mount.workspace_cfg),
                 "closing the last workspace leaves one fresh subjectless workspace");

  //- The window-backed legacy workspace can be the last one too: closing it
  //  removes the window's panels and leaves a fresh workspace child.
  cfg_node_release(rd_state->cfg, split.inventory.first->mount.workspace_cfg);
  uishell_default_workspace_panels(window, window);
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  LifecycleCheck(split.inventory.count == 1 && split.inventory.first->id == window->id, "legacy window workspace is the only one");
  UIShell_RegsScope(.window = window->id, .cfg = window->id) { uishell_dispatch_window_command(str8_lit("close_workspace")); }
  split = uishell_root_controlled_split_from_window(scratch.arena, window);
  LifecycleCheck(split.inventory.count == 1 && split.inventory.first->mount.workspace_cfg != &cfg_nil_node &&
                 rd_arrangement_live(rd_fixture_owner(window))->root == &rd_nil_arrangement_panel,
                 "closing the last, window-backed workspace leaves one fresh workspace");

  //- A workspace whose group is gone lives in the default group, whatever id
  //  the default group has: as one of its items, not a leftover the core
  //  covers there (its key shows which loop placed it).
  {
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    CFG_Node *workspace = split.inventory.first->mount.owner_cfg;
    // The default group, as "home": stored as is, marked default before
    // the old one goes, so the core never makes one of its own meanwhile.
    UIShell_LocalGroup *home = uishell_sidebar_local_group(window, uishell_sidebar_default_local_id);
    String8 home_section = home ? push_str8_copy(scratch.arena, home->section->id) : str8_zero();
    String8 home_label = home ? push_str8_copy(scratch.arena, home->label) : str8_zero();
    uishell_workspace_lifecycle_put_default(state, str8_lit("home"), home_label, home_section);
    wheelhouse_local_remove(state->core, uishell_sidebar_text(str8_lit(".group")), uishell_sidebar_text(uishell_sidebar_default_local_id), 0);
    LifecycleCheck(uishell_workspace_set_home(window, workspace, 1, str8_lit("gone"), str8_zero()), "home a workspace in a group that doesn't exist");
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
    UIShell_SidebarNode row = {0};
    B32 found = uishell_workspace_lifecycle_find(state, uishell_sidebar_local_entity(workspace), 0, &row);
    UIShell_SidebarNode parent = {0};
    B32 placed = found && row.parent != WHEELHOUSE_NONE && uishell_sidebar_node(state, row.parent, &parent) &&
      str8_match(uishell_sidebar_string(parent.entity.id), str8_lit("home"), 0) &&
      str8_find_needle(uishell_sidebar_string(row.key), 0, str8_lit(".unplaced"), 0) == uishell_sidebar_string(row.key).size;
    LifecycleCheck(placed, "a workspace whose group is gone lives in the default group, whatever its id");
    uishell_workspace_lifecycle_put_default(state, uishell_sidebar_default_local_id, home_label, home_section);
    wheelhouse_local_remove(state->core, uishell_sidebar_text(str8_lit(".group")), uishell_sidebar_text(str8_lit("home")), 0);
    uishell_workspace_set_home(window, workspace, 1, uishell_sidebar_default_local_id, str8_zero());
    uishell_sidebar_observe(state, &split);
    uishell_sidebar_refresh(state);
  }

  fprintf(stderr, "Workspace lifecycle diagnostics: %s (detach/reopen, palette target, project header opens its workspace, row ⋯ menu and section +, destroy, Workspaces entry row, reserved names, ended detach and Remove, unique names, last close, legacy last close, default group by mark)\n",
          ok ? "passed" : "FAILED");
  scratch_end(scratch);
  return ok;
}

#undef LifecycleCheck
