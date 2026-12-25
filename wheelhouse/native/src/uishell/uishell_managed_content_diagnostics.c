// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Native managed-content diagnostic using the core's slot plans.
// Uses isolated configuration, real terminal view rendering and in-process Cleat.
#if (OS_MAC && !OS_IOS) || OS_LINUX
#include <unistd.h>

internal B32
uishell_managed_diagnostic_marker(cleat_session *session, U32 marker)
{
  for(U32 attempt = 0; session && attempt < 200; attempt++)
  {
    cleat_snapshot snapshot = {0};
    B32 found = 0;
    if(cleat_session_snapshot(session, &snapshot))
    {
      if(snapshot.cell_count && snapshot.cells[0].grapheme_count)
      { found = snapshot.cells[0].graphemes[0] == marker; }
      cleat_session_release_snapshot(session, &snapshot);
    }
    if(found) { return 1; }
    usleep(10000);
  }
  return 0;
}

// The View Dock toggle at or under `box`, if any.
internal UI_Box *
uishell_managed_diagnostic_dock(UI_Box *box)
{
  if(str8_find_needle(box->string, 0, str8_lit("view_dock_toggle_"), 0) < box->string.size) { return box; }
  for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
  {
    UI_Box *found = uishell_managed_diagnostic_dock(child);
    if(!ui_box_is_nil(found)) { return found; }
  }
  return &ui_nil_box;
}

// Where `workspace`'s View Dock is built when its panels are built as the
// overview builds them, into a surface spanning the window origin.
typedef enum UIShell_ManagedDockPlace
{
  UIShell_ManagedDockPlace_None,
  // A child of the surface, beside its panel's box: inside the surface, so
  // it scales into the tile, and not in the View, so a drag preview leaves
  // it out.
  UIShell_ManagedDockPlace_BesidePanel,
  UIShell_ManagedDockPlace_Elsewhere,
}
UIShell_ManagedDockPlace;

internal UIShell_ManagedDockPlace
uishell_managed_diagnostic_dock_place(RD_WindowState *ws, CFG_Node *workspace)
{
  Temp scratch = scratch_begin(0, 0);
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  UI_EventList events = {0};
  Rng2F32 rect = r2f32p(0, 0, 1280, 800);
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_set_next_rect(rect);
  UI_Box *surface = ui_build_box_from_key(UI_BoxFlag_RenderToSurface, ui_key_from_string(ui_key_zero(), str8_lit("###managed_diagnostic_surface")));
  UI_Parent(surface) UIShell_RegsScope(.window = ws->cfg_id) UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, cfg_node_from_id(ws->cfg_id), workspace);
    rd_panel_area_ui(scratch, rect, rect, ws, &mount, 0, 0, 0, 0, 0);
  }
  UI_Box *dock = uishell_managed_diagnostic_dock(surface);
  B32 outside = 0;
  for(UI_Box *child = ui_root_from_state(ui_state)->first; !ui_box_is_nil(child); child = child->next)
  {
    if(child != surface) { outside |= !ui_box_is_nil(uishell_managed_diagnostic_dock(child)); }
  }
  UIShell_ManagedDockPlace place = (ui_box_is_nil(dock) && !outside ? UIShell_ManagedDockPlace_None :
                                    dock->parent == surface && !outside ? UIShell_ManagedDockPlace_BesidePanel : UIShell_ManagedDockPlace_Elsewhere);
  ui_end_build();
  scratch_end(scratch);
  return place;
}

internal void
uishell_managed_diagnostic_frame(RD_WindowState *ws, CFG_Node *view)
{
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0};
  UI_EventList events = {0};
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_cfg(view), .view = rd_view_address_from_cfg(view))
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("terminal")), rd_view_address_from_cfg(view), r2f32p(0, 0, 640, 480));
  }
  ui_end_build();
}

internal B32
uishell_managed_content_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  U32 failures = 0;
#define ManagedCheck(c, label) do { B32 ok = (c); fprintf(stderr, "%s managed terminal: %s\n", ok ? "PASS" : "FAIL", label); failures += !ok; } while(0)
  String8 roles = str8_lit(
    "region \"tree\" root-template=\"roles\" form=\"compact\" placement=\"tree\"\n"
    "template \"roles\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Roles\"; }\n"
    "placement \"tree\" { for \"role\" kind=\"role\" { apply-template \"role/entry\"; }; }\n"
    "template \"role/entry\" { field \"label\" key=\"entity.id\"; }\n");
  WheelhouseFact facts[3] = {0};
  char *keys[] = {"workspace.primary.state", "workspace.primary.target", "action.primary.recipe"};
  char *values[] = {"ready", "one", "printf A; read answer"};
  for(U32 i = 0; i < 3; i++)
  {
    facts[i].key = uishell_sidebar_text(str8_cstring(keys[i]));
    facts[i].kind = WHEELHOUSE_FACT_TEXT;
    facts[i].text = uishell_sidebar_text(str8_cstring(values[i]));
  }

  // A role opened through the production effect path: its terminal is its
  // `primary` Slot, keyed as the workspace store keys it.
  UIShell_SidebarState state = {0};
  char *error = 0;
  state.core = wheelhouse_create(roles.str, roles.size, &error);
  ManagedCheck(state.core != 0, "shared core initializes");
  wheelhouse_string_free(error);
  error = 0;
  wheelhouse_apply_entity(state.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")), uishell_sidebar_text(str8_lit("p/governor")),
    uishell_sidebar_text(str8_lit("fixture")), facts, 3, &error);
  wheelhouse_string_free(error);
  uishell_sidebar_refresh(&state);
  UIShell_SidebarIntent activate = {0};
  for(U64 i = 0; i < uishell_sidebar_node_count(&state); i++)
  {
    UIShell_SidebarNode node = {0};
    if(uishell_sidebar_node(&state, i, &node) && str8_match(uishell_sidebar_string(node.entity.kind), str8_lit("role"), 0))
    { activate = uishell_sidebar_activate_intent(node); }
  }
  ManagedCheck(activate.some && uishell_sidebar_intend(&state, activate, 0), "role entry dispatches its opening");
  // As a frame does, the window's workspaces are observed before anything
  // plans them: a Slot is of a workspace the core knows.
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_effects(&state, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&state, &split);
  }
  CFG_Node *workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
  RD_PanelAddress panels = rd_fixture_leaf(rd_fixture_owner(workspace));
  RD_PanelTree opened_tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, workspace).panel_tree;
  CFG_Node *view = opened_tree.root != &rd_nil_panel_node && opened_tree.root->tabs.first ? rd_cfg_from_view(opened_tree.root->tabs.first->v) : &cfg_nil_node;
  rd_view_rekey(view, str8_lit("primary"));
  CFG_Node *slot = cfg_node_child_from_string(view, str8_lit("slot"));
  CFG_Node *personal = rd_fixture_view(panels, str8_lit("terminal_fixture"), str8_zero(), 0);
  CFG_ID workspace_id = workspace->id, view_id = view->id, personal_id = personal->id;
  uishell_managed_diagnostic_frame(ws, view);
  ManagedCheck(!rd_view_has_dock(rd_view_address_from_cfg(view)) && uishell_managed_diagnostic_dock_place(ws, workspace) == UIShell_ManagedDockPlace_None,
               "a terminal View without Facets builds no dock");
  UIShell_TerminalViewState *tv = rd_view_state_from_view(rd_view_address_from_cfg(view))->user_data;
  ManagedCheck(tv && uishell_managed_diagnostic_marker(tv->session, 'A'), "original live terminal emits A");
  UIShell_RegsScope(.window = window->id, .panel = panels, .dst_panel = panels,
                   .view = rd_view_address_from_cfg(view), .dir2 = Dir2_Right)
  { uishell_dispatch_panel_command(str8_lit("split_panel")); }
  RD_PanelAddress moved_panel = rd_panel_from_cfg(view);
  uishell_managed_diagnostic_frame(ws, view);
  ManagedCheck(!rd_panel_address_match(moved_panel, rd_panel_from_cfg(personal)), "production split command moves managed view beside user view");
  // Its first plan finds it showing its resolution already: nothing restarts.
  cleat_session *first = tv->session;
  uishell_sidebar_reconcile_workspace(&state, workspace);
  ManagedCheck(tv->session == first && cfg_node_child_from_string(view, str8_lit("applied")) != &cfg_nil_node,
               "first plan for freshly opened content applies without restarting it");

  // Exercise real producer facts -> slot plan -> native commit -> completion.
  CFG_Node *session = cfg_node_new(rd_state->cfg, view, str8_lit("session"));
  cfg_node_new(rd_state->cfg, session, str8_lit("obsolete-session"));
  facts[1].text = uishell_sidebar_text(str8_lit("two"));
  facts[2].text = uishell_sidebar_text(str8_lit("printf B; read answer"));
  error = 0;
  B32 applied = wheelhouse_apply_entity(state.core, 1, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")),
    uishell_sidebar_text(str8_lit("p/governor")), uishell_sidebar_text(str8_lit("fixture")), facts, 3, &error);
  ManagedCheck(applied, "desired replacement facts accepted");
  wheelhouse_string_free(error);
  uishell_sidebar_reconcile_workspace(&state, workspace);
  uishell_managed_diagnostic_frame(ws, view);
  ManagedCheck(uishell_managed_diagnostic_marker(tv->session, 'B'), "same terminal view now receives B via its slot plan");
  ManagedCheck(workspace->id == workspace_id && view->id == view_id && rd_panel_address_match(rd_panel_from_cfg(view), moved_panel),
               "workspace, view identity and moved panel survive replacement");
  ManagedCheck(cfg_node_from_id(personal_id) == personal && !rd_panel_address_match(rd_panel_from_cfg(personal), moved_panel),
               "user-added view remains in its panel");
  ManagedCheck(cfg_node_child_from_string(view, str8_lit("session")) == &cfg_nil_node &&
               str8_match(rd_expr_from_cfg(view), str8_lit("printf B; read answer"), 0),
               "saved config resolves new command without obsolete session ID");
  ManagedCheck(str8_match(slot->first->string, str8_lit("primary"), 0), "managed slot identity retained");
  cleat_session *unchanged = tv->session;
  uishell_sidebar_reconcile_workspace(&state, workspace);
  ManagedCheck(tv->session == unchanged, "repeated observation does not restart terminal");
  facts[0].text = uishell_sidebar_text(str8_lit("held"));
  error = 0;
  wheelhouse_apply_entity(state.core, 2, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")),
    uishell_sidebar_text(str8_lit("p/governor")), uishell_sidebar_text(str8_lit("fixture")), facts, 1, &error);
  wheelhouse_string_free(error);
  uishell_sidebar_reconcile_workspace(&state, workspace);
  ManagedCheck(tv->session == unchanged, "explicit held state retains existing content");
  facts[0].text = uishell_sidebar_text(str8_lit("ready"));
  error = 0;
  wheelhouse_apply_entity(state.core, 3, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")),
    uishell_sidebar_text(str8_lit("p/governor")), uishell_sidebar_text(str8_lit("fixture")), facts, 3, &error);
  wheelhouse_string_free(error);
  uishell_sidebar_reconcile_workspace(&state, workspace);
  ManagedCheck(tv->session == unchanged, "unchanged resolution after held interval does not restart");
  // A daemon-backed terminal is never replaced in place: it stays beside the
  // new View as the Slot's previous instance, its content and command intact.
  {
    CFG_Node *daemon = cfg_node_new(rd_state->cfg, view, str8_lit("daemon"));
    cfg_node_new(rd_state->cfg, daemon, str8_lit("1"));
    facts[1].text = uishell_sidebar_text(str8_lit("three"));
    facts[2].text = uishell_sidebar_text(str8_lit("printf D; read answer"));
    error = 0;
    wheelhouse_apply_entity(state.core, 4, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")),
      uishell_sidebar_text(str8_lit("p/governor")), uishell_sidebar_text(str8_lit("fixture")), facts, 3, &error);
    wheelhouse_string_free(error);
    uishell_sidebar_reconcile_workspace(&state, workspace);
    ManagedCheck(tv->session == unchanged && str8_match(rd_expr_from_cfg(view), str8_lit("printf B; read answer"), 0) &&
                 str8_match(rd_cfg_setting_child(view, str8_lit("managed_target"))->first->string, str8_lit("two"), 0) &&
                 str8_match(cfg_node_child_from_string(view, str8_lit("previous_of"))->first->string, str8_lit("primary"), 0),
                 "daemon-backed primary view is kept as the previous instance, not replaced");
    cfg_node_release(rd_state->cfg, daemon);
  }
  wheelhouse_destroy(state.core);
  state.core = 0;
  // Gone before the role opens again: a workspace of the same subject would
  // be found and focused rather than opened.
  uishell_terminal_runtime_release(tv);
  cfg_node_release(rd_state->cfg, workspace);

  // Opening an entity from its current resolution through the production effect
  // path records the managed target, and its first plan doesn't restart it.
  {
    String8 config = roles;
    UIShell_SidebarState opened = {0};
    error = 0;
    opened.core = wheelhouse_create(config.str, config.size, &error);
    wheelhouse_string_free(error);
    ManagedCheck(opened.core != 0, "role sidebar core initializes");
    values[1] = "two";
    values[2] = "printf C; read answer";
    facts[0].text = uishell_sidebar_text(str8_lit("ready"));
    for(U32 i = 1; i < 3; i++) { facts[i].text = uishell_sidebar_text(str8_cstring(values[i])); }
    error = 0;
    wheelhouse_apply_entity(opened.core, 4, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("role")),
      uishell_sidebar_text(str8_lit("p/governor")), uishell_sidebar_text(str8_lit("fixture")), facts, 3, &error);
    wheelhouse_string_free(error);
    uishell_sidebar_refresh(&opened);
    UIShell_SidebarIntent activate = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0};
      if(uishell_sidebar_node(&opened, i, &node) && str8_match(uishell_sidebar_string(node.entity.kind), str8_lit("role"), 0))
      { activate = uishell_sidebar_activate_intent(node); }
    }
    ManagedCheck(uishell_sidebar_intend(&opened, activate, 0), "role entry dispatches its opening");
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_effects(&opened, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    CFG_Node *role_workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    CFG_Node *role_view = &cfg_nil_node;
    RD_PanelTree tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, role_workspace).panel_tree;
    if(tree.root != &rd_nil_panel_node && tree.root->tabs.first) { role_view = rd_cfg_from_view(tree.root->tabs.first->v); }
    ManagedCheck(str8_match(cfg_node_child_from_string(role_workspace, str8_lit("sidebar_entity_kind"))->first->string, str8_lit("role"), 0) &&
                 str8_match(rd_cfg_setting_child(role_view, str8_lit("managed_target"))->first->string, str8_lit("two"), 0),
                 "opened workspace records its current managed target");
    // As the workspace store keys it, its first plan finds it current.
    rd_view_rekey(role_view, str8_lit("primary"));
    uishell_sidebar_reconcile_workspace(&opened, role_workspace);
    WheelhouseSlotContent *plan = wheelhouse_slot_plan(opened.core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(role_workspace)),
      uishell_sidebar_text(str8_lit("primary")), uishell_sidebar_text(cfg_node_child_from_string(role_view, str8_lit("applied"))->first->string), 0);
    ManagedCheck(plan && plan->state == WHEELHOUSE_CONTENT_CURRENT &&
                 str8_match(rd_expr_from_cfg(role_view), str8_lit("printf C; read answer"), 0),
                 "first plan for freshly opened content is current, without restarting it");
    wheelhouse_slot_plan_free(plan);
    uishell_sidebar_model_release(&opened.model);
    wheelhouse_destroy(opened.core);
    cfg_node_release(rd_state->cfg, role_workspace);
  }
  // Producer worktrees use the ordinary recipe/cwd path without opting into
  // managed replacement or introducing a git-specific host branch.
  {
    String8 config = str8_lit(
      "region \"git\" root-template=\"worktree/title\" form=\"compact\" placement=\"git\"\n"
      "template \"worktree/title\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Git\"; }\n"
      "placement \"git\" { for \"worktree\" kind=\"worktree\" { field \"label\" key=\"entity.id\"; }; }\n");
    UIShell_SidebarState opened = {0};
    opened.core = wheelhouse_create(config.str, config.size, 0);
    WheelhouseFact producer[2] = {0};
    producer[0].key = uishell_sidebar_text(str8_lit("git.root"));
    producer[0].kind = WHEELHOUSE_FACT_TEXT;
    producer[0].text = uishell_sidebar_text(str8_lit("/tmp"));
    producer[1].key = uishell_sidebar_text(str8_lit("action.primary.recipe"));
    producer[1].kind = WHEELHOUSE_FACT_TEXT;
    // /tmp may be a symlink (macOS); compare directory identity, not spelling.
    producer[1].text = uishell_sidebar_text(str8_lit("test \"$PWD\" -ef /tmp && printf W; read answer"));
    ManagedCheck(wheelhouse_apply_entity(opened.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("worktree")),
      uishell_sidebar_text(str8_lit("producer-worktree")), uishell_sidebar_text(str8_lit("fixture")), producer, 2, 0),
      "producer recipe and root accepted without managed state");
    uishell_sidebar_refresh(&opened);
    UIShell_SidebarIntent activate = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&opened, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit("producer-worktree"), 0))
      { ManagedCheck(node.state == WHEELHOUSE_LATENT, "producer worktree starts latent"); activate = uishell_sidebar_activate_intent(node); }
    }
    ManagedCheck(activate.some && uishell_sidebar_intend(&opened, activate, 0),
                 "producer worktree activation dispatches");
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_effects(&opened, &split);
    CFG_Node *worktree_workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    RD_PanelTree tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, worktree_workspace).panel_tree;
    CFG_Node *worktree_view = tree.root->tabs.first ? rd_cfg_from_view(tree.root->tabs.first->v) : &cfg_nil_node;
    ManagedCheck(str8_match(cfg_node_child_from_string(worktree_view, str8_lit("cwd"))->first->string, str8_lit("/tmp"), 0),
                 "materialized producer terminal saves git.root");
    uishell_managed_diagnostic_frame(ws, worktree_view);
    UIShell_TerminalViewState *worktree_tv = rd_view_state_from_view(rd_view_address_from_cfg(worktree_view))->user_data;
    ManagedCheck(worktree_tv && uishell_managed_diagnostic_marker(worktree_tv->session, 'W'),
                 "materialized producer terminal actually runs at git.root");
    // As in the UI frame, acknowledge the new topology before closing it.
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    uishell_terminal_runtime_release(worktree_tv);
    cfg_node_release(rd_state->cfg, worktree_workspace);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    CFG_Node *existing = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    CFG_Node *existing_view = rd_fixture_view(rd_fixture_leaf(rd_fixture_owner(existing)), str8_lit("terminal"), str8_lit("read original"), 1);
    uishell_managed_set(existing_view, str8_lit("cwd"), str8_lit("/tmp"));
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    U64 workspace_count = split.inventory.count;
    uishell_sidebar_observe(&opened, &split);
    B32 matched = 0;
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&opened, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit("producer-worktree"), 0))
      { matched = node.state == WHEELHOUSE_LIVE && uishell_sidebar_node_cfg(&node) == existing->id; activate = uishell_sidebar_activate_intent(node); }
    }
    ManagedCheck(matched, "existing terminal directory marks producer worktree open");
    ManagedCheck(uishell_sidebar_intend(&opened, activate, 0), "matched worktree dispatches focus");
    uishell_sidebar_effects(&opened, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    ManagedCheck(split.inventory.count == workspace_count && ws->root_controlled_split_selected_workspace_id == existing->id,
                 "matched worktree focuses existing workspace without creating another");
    uishell_sidebar_reconcile_workspace(&opened, existing);
    ManagedCheck(cfg_node_child_from_string(existing, str8_lit("sidebar_entity_id")) == &cfg_nil_node &&
                 str8_match(rd_expr_from_cfg(existing_view), str8_lit("read original"), 0),
                 "derived association does not enroll or overwrite the user's terminal");
    uishell_managed_set(existing_view, str8_lit("cwd"), str8_lit("/"));
    uishell_sidebar_observe(&opened, &split);
    B32 latent = 0;
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&opened, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit("producer-worktree"), 0))
      { latent = node.state == WHEELHOUSE_LATENT; if(!latent) { fprintf(stderr, "Unexpected worktree state=%u workspace=%lu after cwd change (existing=%lu)\n", node.state, uishell_sidebar_node_cfg(&node), existing->id); } }
    }
    ManagedCheck(latent, "directory change removes derived open association");
    cfg_node_release(rd_state->cfg, existing);
    uishell_sidebar_release(&opened);
  }
  // A subject publishing a direct Cleat endpoint (#104) opens its primary
  // as a terminal of that session, not by running its command recipe.
  {
    String8 config = str8_lit(
      "region \"git\" root-template=\"worktree/title\" form=\"compact\" placement=\"git\"\n"
      "template \"worktree/title\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Git\"; }\n"
      "placement \"git\" { for \"worktree\" kind=\"worktree\" { field \"label\" key=\"entity.id\"; }; }\n");
    UIShell_SidebarState opened = {0};
    opened.core = wheelhouse_create(config.str, config.size, 0);
    char *direct[][2] =
    {
      // Managed primary content, as a workspace subject's provider publishes it.
      {"workspace.primary.state", "ready"}, {"workspace.primary.target", "crew-7@1"},
      {"action.primary.recipe", "printf R; read answer"},
      {"action.primary.direct.publication.scope", "vessel/crew-7"}, {"action.primary.direct.publication.name", "cleat/work"},
      {"action.primary.direct.publication.label", "cleat"}, {"action.primary.direct.session", "crew-7"},
    };
    WheelhouseFact producer[ArrayCount(direct)] = {0};
    for(U64 i = 0; i < ArrayCount(direct); i++)
    {
      producer[i].key = uishell_sidebar_text(str8_cstring(direct[i][0]));
      producer[i].kind = WHEELHOUSE_FACT_TEXT;
      producer[i].text = uishell_sidebar_text(str8_cstring(direct[i][1]));
    }
    ManagedCheck(wheelhouse_apply_entity(opened.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8_lit("worktree")),
      uishell_sidebar_text(str8_lit("direct-worktree")), uishell_sidebar_text(str8_lit("fixture")), producer, ArrayCount(producer), 0),
      "direct endpoint facts accepted");
    uishell_sidebar_refresh(&opened);
    UIShell_SidebarIntent activate = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&opened, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit("direct-worktree"), 0)) { activate = uishell_sidebar_activate_intent(node); }
    }
    ManagedCheck(activate.some && uishell_sidebar_intend(&opened, activate, 0), "direct worktree activation dispatches");
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_effects(&opened, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    CFG_Node *direct_workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    RD_PanelTree tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, direct_workspace).panel_tree;
    CFG_Node *direct_view = tree.root->tabs.first ? rd_cfg_from_view(tree.root->tabs.first->v) : &cfg_nil_node;
    ManagedCheck(rd_expr_from_cfg(direct_view).size == 0 && str8_match(rd_cfg_setting_child(direct_view, str8_lit("content_state"))->first->string, str8_lit("unavailable"), 0),
                 "a direct primary opens waiting, not running the command recipe");
    rd_view_rekey(direct_view, str8_lit("primary"));
    uishell_sidebar_reconcile_workspace(&opened, direct_workspace);
    tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, direct_workspace).panel_tree;
    direct_view = tree.root->tabs.first ? rd_cfg_from_view(tree.root->tabs.first->v) : &cfg_nil_node;
    char *expected[][2] =
    {
      {"cleat_scope", "vessel/crew-7"}, {"cleat_name", "cleat/work"}, {"cleat_session", "crew-7"},
    };
    B32 endpoint = str8_match(direct_view->string, str8_lit("terminal"), 0) && rd_expr_from_cfg(direct_view).size == 0;
    for(U64 i = 0; i < ArrayCount(expected); i++)
    { endpoint = endpoint && str8_match(rd_cfg_setting_child(direct_view, str8_cstring(expected[i][0]))->first->string, str8_cstring(expected[i][1]), 0); }
    // The core computes the Binding's socket under this account's Tender
    // runtime directory: a socket path, or a pipe name on Windows.
    endpoint = endpoint && (rd_cfg_setting_child(direct_view, str8_lit("cleat_socket"))->first->string.size != 0);
    ManagedCheck(endpoint, "its first plan makes the primary a terminal of the endpoint's session");
    UIShell_ViewSpec spec = {0};
    String8 taken[UISHELL_STORE_TAKEN_MAX];
    U64 taken_count = 0;
    ManagedCheck(uishell_store_spec_from_view(scratch.arena, direct_view, &spec, taken, &taken_count) &&
                 spec.content == WHEELHOUSE_SLOT_CLEAT_BINDING && str8_match(spec.cleat_session, str8_lit("crew-7"), 0),
                 "the endpoint view's spec reads back as a Cleat session");
    UIShell_ViewSpec typo = spec;
    typo.cleat_socket = str8_zero();
    ManagedCheck(uishell_store_unshown(scratch.arena, str8_lit("primary"), &spec).size == 0 &&
                 uishell_store_unshown(scratch.arena, str8_lit("primary"), &typo).size != 0,
                 "an endpoint with no Binding socket on this machine is unshown");
    WheelhouseSlotContent *plan = wheelhouse_slot_plan(opened.core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(direct_workspace)),
      uishell_sidebar_text(str8_lit("primary")), uishell_sidebar_text(rd_cfg_setting_child(direct_view, str8_lit("applied"))->first->string), 0);
    ManagedCheck(plan && plan->state == WHEELHOUSE_CONTENT_CURRENT, "the next plan finds the endpoint view current");
    wheelhouse_slot_plan_free(plan);
    // Turning the Direct Cleat Attach setting off rebinds it to the recipe.
    {
      CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
      CFG_Node *setting = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("direct_cleat_attach"));
      cfg_node_new_replace(rd_state->cfg, setting, str8_lit("0"));
      uishell_sidebar_sync_direct_attach(&opened);
      plan = wheelhouse_slot_plan(opened.core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(direct_workspace)),
        uishell_sidebar_text(str8_lit("primary")), uishell_sidebar_text(rd_cfg_setting_child(direct_view, str8_lit("applied"))->first->string), 0);
      ManagedCheck(plan && plan->state == WHEELHOUSE_CONTENT_UPDATING && plan->recipe.content == WHEELHOUSE_SLOT_COMMAND &&
                   str8_match(uishell_sidebar_string(plan->recipe.command), str8_lit("printf R; read answer"), 0),
                   "with direct attach off, the primary rebinds to its command recipe");
      wheelhouse_slot_plan_free(plan);
      cfg_node_release(rd_state->cfg, setting);
      uishell_sidebar_sync_direct_attach(&opened);
    }
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    cfg_node_release(rd_state->cfg, direct_workspace);
    uishell_sidebar_release(&opened);
  }
  // A subject whose layout lists another slot has that slot as a Facet
  // (CONTEXT.md, "Facet"): switching its primary to it swaps the View's
  // Renderer in place, keeping its address, its Presentation State and no
  // previous instance; switching back drops the edit.
  {
    String8 config = str8_lit(
      "region \"git\" root-template=\"worktree/title\" form=\"compact\" placement=\"git\"\n"
      "template \"worktree/title\" slot=\"compact\" node-kind=\"entity\" { field \"label\" source=\"literal\" value=\"Git\"; }\n"
      "placement \"git\" { for \"worktree\" kind=\"worktree\" { field \"label\" key=\"entity.id\"; }; }\n");
    UIShell_SidebarState opened = {0};
    opened.core = wheelhouse_create(config.str, config.size, 0);
    String8 patch = str8_lit(
      "{\"type\":\"metadata-patch\",\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"worktree\",\"id\":\"facet-worktree\"}},"
      "\"source_id\":\"fixture\",\"unset\":[],\"set\":{"
      "\"display.label\":{\"value\":{\"type\":\"text\",\"value\":\"Facet agent\"}},"
      "\"workspace.primary.state\":{\"value\":{\"type\":\"text\",\"value\":\"ready\"}},"
      "\"workspace.primary.target\":{\"value\":{\"type\":\"text\",\"value\":\"facet@1\"}},"
      "\"action.primary.recipe\":{\"value\":{\"type\":\"text\",\"value\":\"printf F; read answer\"}},"
      "\"layout.version\":{\"value\":{\"type\":\"text\",\"value\":\"1\"}},"
      "\"layout.slots\":{\"value\":{\"type\":\"string-list\",\"value\":[\"primary\",\"conversation\"]}},"
      "\"layout.slot.conversation.state\":{\"value\":{\"type\":\"text\",\"value\":\"ready\"}},"
      "\"layout.slot.conversation.target\":{\"value\":{\"type\":\"text\",\"value\":\"facet@1\"}},"
      "\"layout.slot.conversation.kind\":{\"value\":{\"type\":\"text\",\"value\":\"agent-session\"}},"
      "\"layout.slot.conversation.endpoint\":{\"value\":{\"type\":\"text\",\"value\":\"/nonexistent/producer.sock\"}},"
      "\"layout.slot.conversation.thread\":{\"value\":{\"type\":\"text\",\"value\":\"t1\"}}}}");
    ManagedCheck(wheelhouse_apply_patch_json(opened.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), 0),
                 "facet facts accepted");
    uishell_sidebar_refresh(&opened);
    UIShell_SidebarIntent activate = {0};
    for(U64 i = 0; i < uishell_sidebar_node_count(&opened); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&opened, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit("facet-worktree"), 0)) { activate = uishell_sidebar_activate_intent(node); }
    }
    ManagedCheck(activate.some && uishell_sidebar_intend(&opened, activate, 0), "facet worktree activation dispatches");
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_effects(&opened, &split);
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    CFG_Node *facet_workspace = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    RD_PanelTree tree = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, facet_workspace).panel_tree;
    CFG_Node *facet_view = tree.root->tabs.first ? rd_cfg_from_view(tree.root->tabs.first->v) : &cfg_nil_node;
    rd_view_rekey(facet_view, str8_lit("primary"));
    uishell_sidebar_reconcile_workspace(&opened, facet_workspace);
    RD_ViewAddress address = uishell_store_slot_view(facet_workspace, str8_lit("primary"), RD_ViewInstance_Current);
    facet_view = rd_cfg_from_view(address);
    ManagedCheck(str8_match(facet_view->string, str8_lit("terminal"), 0) &&
                 str8_match(rd_cfg_setting_child(facet_view, str8_lit("facets"))->first->string, str8_lit("primary conversation"), 0) &&
                 str8_match(rd_cfg_setting_child(facet_view, str8_lit("facet"))->first->string, str8_lit("primary"), 0) &&
                 str8_match(rd_cfg_setting_child(facet_view, str8_lit("entity_label"))->first->string, str8_lit("Facet agent"), 0),
                 "the primary lists its entity's Facets and name");
    ManagedCheck(uishell_managed_diagnostic_dock_place(ws, facet_workspace) == UIShell_ManagedDockPlace_None, "a collapsed dock is built nowhere");
    rd_view_setting_set(address, str8_lit("dock_collapsed"), str8_lit("0"));
    ManagedCheck(uishell_managed_diagnostic_dock_place(ws, facet_workspace) == UIShell_ManagedDockPlace_BesidePanel,
                 "a View with Facets gets its dock beside its panel, inside the workspace's surface, not in the View");
    rd_view_setting_set(address, str8_lit("dock_width"), str8_lit("0.4"));
    uishell_store_set_facet(&opened, facet_workspace, str8_lit("primary"), str8_lit("conversation"));
    uishell_sidebar_reconcile_workspace(&opened, facet_workspace);
    facet_view = rd_cfg_from_view(uishell_store_slot_view(facet_workspace, str8_lit("primary"), RD_ViewInstance_Current));
    RD_ViewAddress previous = uishell_store_slot_view(facet_workspace, str8_lit("primary"), RD_ViewInstance_Previous);
    ManagedCheck(uishell_rt_view_is_conversation(uishell_store_slot_view(facet_workspace, str8_lit("primary"), RD_ViewInstance_Current)) &&
                 uishell_managed_diagnostic_dock_place(ws, facet_workspace) == UIShell_ManagedDockPlace_BesidePanel,
                 "the conversation Facet reads as a conversation from its settings, and keeps its dock beside its panel");
    ManagedCheck(str8_match(facet_view->string, str8_lit("rich_text"), 0) &&
                 str8_match(rd_cfg_setting_child(facet_view, str8_lit("agent_thread"))->first->string, str8_lit("t1"), 0) &&
                 str8_match(rd_cfg_setting_child(facet_view, str8_lit("facet"))->first->string, str8_lit("conversation"), 0),
                 "switching to the conversation Facet shows it in the same Slot");
    ManagedCheck(str8_match(rd_view_setting_from_view(address, str8_lit("dock_width")), str8_lit("0.4"), 0) && rd_cfg_from_view(previous) == &cfg_nil_node,
                 "a Facet switch keeps the View's Presentation State and no previous instance");
    uishell_store_set_facet(&opened, facet_workspace, str8_lit("primary"), str8_lit("primary"));
    uishell_sidebar_reconcile_workspace(&opened, facet_workspace);
    facet_view = rd_cfg_from_view(uishell_store_slot_view(facet_workspace, str8_lit("primary"), RD_ViewInstance_Current));
    ManagedCheck(str8_match(facet_view->string, str8_lit("terminal"), 0) && str8_match(rd_view_setting_from_view(address, str8_lit("dock_width")), str8_lit("0.4"), 0),
                 "switching back shows the terminal again");
    split = uishell_root_controlled_split_from_window(scratch.arena, window);
    uishell_sidebar_observe(&opened, &split);
    cfg_node_release(rd_state->cfg, facet_workspace);
    uishell_sidebar_release(&opened);
  }
  ui_select_state(saved);
  ui_state_release(test);
  scratch_end(scratch);
  fprintf(stderr, "Managed content diagnostics: %u failures\n", failures);
#undef ManagedCheck
  return failures == 0;
}
#endif
