// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- AccessKit: each window's adapter, and its actions routed (docs/accessibility.md).

#if defined(WHEELHOUSE_ACCESSKIT)
global WheelhouseAccessKit *uishell_accesskit = 0;

// The `accessibility` user setting: on (the default when missing) or off.
// Any other value is off, as `automation` reads its own. Read again only
// when the config changed, so an idle frame doesn't look it up.
internal B32
uishell_accessibility_enabled(void)
{
  local_persist U64 read_gen = 0;
  local_persist B32 enabled = 1;
  U64 gen = cfg_change_gen();
  if(gen != read_gen)
  {
    read_gen = gen;
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    String8 value = cfg_node_child_from_string(user, str8_lit("accessibility"))->first->string;
    enabled = value.size == 0 || str8_match(value, str8_lit("on"), StringMatchFlag_CaseInsensitive);
  }
  return enabled;
}

// From the adapters' threads: it may only wake the loop.
internal void
uishell_accesskit_wake(void)
{
  wm_send_wakeup_event();
}

internal String8
uishell_accesskit_string(WheelhouseIngressText text)
{
  return str8((U8 *)text.data, text.len);
}

internal String8
uishell_accesskit_panel_key(Arena *arena, const WheelhouseIngressAutomationId *panel)
{
  String8 key = uishell_accesskit_string(panel->view.key);
  return key.size ? key : push_str8f(arena, "%I64u", panel->number);
}

internal void
uishell_accesskit_apply(WheelhouseIngressIntent *intent)
{
  WheelhouseIngressIntentApplied applied = {0};
  WheelhouseIngressText reason = {0};
  U32 status = uishell_automation_apply(0, intent, &applied, &reason);
  if(status != 0)
  {
    fprintf(stderr, "Accessibility: %.*s refused: %.*s\n", (int)intent->name.len, (char *)intent->name.data, (int)reason.len, (char *)reason.data);
  }
}

internal void
uishell_accesskit_focus_panel(Arena *arena, const WheelhouseIngressAutomationId *panel)
{
  UIShell_WorkspaceId id = {0};
  MemoryCopy(id.v, panel->view.id, sizeof(id.v));
  B32 window_owned = panel->view.owner == WHEELHOUSE_AUTOMATION_OWNER_WINDOW;
  RD_PanelOwner owner = {window_owned ? RD_PanelOwnerKind_Sidebar : RD_PanelOwnerKind_Workspace, id};
  RD_ArrangementPanel *p = uishell_automation_panel(arena, owner, uishell_accesskit_panel_key(arena, panel));
  if(p == &rd_nil_arrangement_panel) { return; }
  CFG_Node *host = window_owned ? uishell_window_from_id(id) : cfg_node_from_id(uishell_workspace_cfg_id_from_id(id));
  CFG_Node *window = window_owned ? host : rd_window_from_cfg(host);
  uishell_cmd("focus_panel", .window = window->id, .panel = rd_panel_address(owner, p->id));
}

// A command's own query (a lister for its argument) takes the item as that
// argument, so only the palette's own query runs it first.
internal void
uishell_accesskit_run_item(const WheelhouseIngressAutomationId *overlay, String8 item)
{
  UIShell_WorkspaceId id = {0};
  MemoryCopy(id.v, overlay->view.id, sizeof(id.v));
  CFG_Node *window = uishell_window_from_id(id);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  if(ws == &rd_nil_window_state || !ws->query_is_active) { return; }
  B32 asked = !str8_match(uishell_accesskit_string(overlay->view.key), str8_lit("query"), 0);
  String8 command = str8_lit("command/"), file = str8_lit("file/");
  if(str8_match(str8_prefix(item, command.size), command, 0))
  {
    UIShell_RegsScope(.window = window->id, .cmd_name = str8_skip(item, command.size))
    {
      if(!asked) { uishell_cmd("run_command"); }
      uishell_cmd("complete_query");
    }
  }
  else if(str8_match(str8_prefix(item, file.size), file, 0))
  {
    UIShell_RegsScope(.window = window->id, .file_path = str8_skip(item, file.size))
    {
      if(!asked) { uishell_cmd("open"); }
      uishell_cmd("complete_query");
    }
  }
}

internal void
uishell_accesskit_open_workspace(const WheelhouseIngressAutomationId *tile)
{
  UIShell_WorkspaceId id = {0};
  MemoryCopy(id.v, tile->view.id, sizeof(id.v));
  CFG_Node *window = uishell_window_from_id(id);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  if(ws == &rd_nil_window_state) { return; }
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  if(state->core == 0) { return; }
  F64 now_ms = uishell_overview_clock_ms(state);
  WheelhouseOverviewFrame *f = wheelhouse_overview_frame(state->core, now_ms, 0);
  if(f == 0) { return; }
  // Resolve the accessibility target against the current frame. It may have disappeared.
  for(U64 i = 0; i < f->tile_count; i++)
  {
    WheelhouseWorkspaceId workspace = f->tiles[i].workspace_id;
    if(MemoryMatch(workspace.bytes, tile->other, sizeof(workspace.bytes)))
    {
      Temp scratch = scratch_begin(0, 0);
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
      uishell_overview_activate_item(state, &split, f->tiles[i].item_id, now_ms);
      scratch_end(scratch);
      rd_request_frame();
      break;
    }
  }
  wheelhouse_overview_frame_free(f);
}

internal void
uishell_accesskit_activate_mark(const WheelhouseIngressAutomationId *mark)
{
  UIShell_WindowId id={0};
  MemoryCopy(id.v,mark->view.id,sizeof(id.v));
  RD_WindowState *ws=rd_window_state_from_cfg__existing(uishell_window_from_id(id));
  if(ws==&rd_nil_window_state || !ws->workspace_zoom_open){return;}
  UIShell_SidebarState *s=uishell_sidebar_init(ws);
  String8 key=uishell_accesskit_string(mark->view.key);
  if(!s->core || !key.size || key.size>sizeof(s->mark_request)){return;}
  MemoryCopy(s->mark_request,key.str,key.size);
  s->mark_request_size=key.size;
  rd_request_frame();
}

internal void
uishell_accesskit_choose_strip_entry(const WheelhouseIngressAutomationId *entry)
{
  UIShell_WindowId id = {0};
  MemoryCopy(id.v, entry->view.id, sizeof(id.v));
  RD_WindowState *ws = rd_window_state_from_cfg__existing(uishell_window_from_id(id));
  if(ws != &rd_nil_window_state) { uishell_tool_strip_request(ws, uishell_accesskit_string(entry->view.key)); }
}

internal void
uishell_accesskit_press_button(const WheelhouseIngressAutomationId *button)
{
  UIShell_WorkspaceId id = {0};
  MemoryCopy(id.v, button->view.id, sizeof(id.v));
  RD_ViewOwnerKind owner = button->view.owner == WHEELHOUSE_AUTOMATION_OWNER_WINDOW ? RD_ViewOwnerKind_Window : RD_ViewOwnerKind_Workspace;
  RD_ViewAddress view = rd_view_address_make(owner, id, uishell_accesskit_string(button->view.key),
                                             button->view.previous ? RD_ViewInstance_Previous : RD_ViewInstance_Current);
  uishell_rt_request_press(view, uishell_accesskit_string(button->row));
}

// Runs inside wheelhouse_accesskit_drain, which refuses a call back into it.
// What it does is only asked for, by commands and intents, for a later frame.
internal void
uishell_accesskit_route(void *unused, const WheelhouseAccessKitAction *a)
{
  Temp scratch = scratch_begin(0, 0);
  if(uishell_automation_arena == 0) { uishell_automation_arena = arena_alloc(); }
  if(uishell_automation_runs == 0) { arena_clear(uishell_automation_arena); }
  WheelhouseIngressIntent intent = {0};
  switch(a->route)
  {
    case WHEELHOUSE_ACCESSKIT_SELECT_TAB:
    {
      intent.family = WHEELHOUSE_INGRESS_INTENT_ARRANGEMENT;
      intent.name = uishell_ingress_text(str8_lit("select-tab"));
      intent.owner = a->panel.view.owner;
      MemoryCopy(intent.owner_id, a->panel.view.id, sizeof(intent.owner_id));
      intent.panel = uishell_ingress_text(uishell_accesskit_panel_key(scratch.arena, &a->panel));
      intent.has_tab = 1;
      intent.tab = a->node.view;
      uishell_accesskit_apply(&intent);
      if(a->focus) { uishell_accesskit_focus_panel(scratch.arena, &a->panel); }
    }break;
    case WHEELHOUSE_ACCESSKIT_FOCUS_PANEL: { uishell_accesskit_focus_panel(scratch.arena, &a->node); }break;
    case WHEELHOUSE_ACCESSKIT_ACTIVATE_ROW:
    {
      intent.family = WHEELHOUSE_INGRESS_INTENT_SIDEBAR;
      intent.name = uishell_ingress_text(str8_lit("activate-placement"));
      intent.owner = WHEELHOUSE_AUTOMATION_OWNER_WINDOW;
      MemoryCopy(intent.owner_id, a->node.view.id, sizeof(intent.owner_id));
      intent.key = a->node.row;
      uishell_accesskit_apply(&intent);
    }break;
    case WHEELHOUSE_ACCESSKIT_RUN_ITEM: { uishell_accesskit_run_item(&a->node, uishell_accesskit_string(a->item)); }break;
    case WHEELHOUSE_ACCESSKIT_ACTIVATE_MARK: { uishell_accesskit_activate_mark(&a->node); }break;
    case WHEELHOUSE_ACCESSKIT_CHOOSE_STRIP_ENTRY: { uishell_accesskit_choose_strip_entry(&a->node); }break;
    case WHEELHOUSE_ACCESSKIT_PRESS_BUTTON: { uishell_accesskit_press_button(&a->node); }break;
    case WHEELHOUSE_ACCESSKIT_OPEN_WORKSPACE: { uishell_accesskit_open_workspace(&a->node); }break;
  }
  rd_request_frame();
  scratch_end(scratch);
}

internal void *
uishell_accesskit_handle(RD_WindowState *ws)
{
  WM_NativeSurface native = wm_native_surface(ws->os);
  switch(native.kind)
  {
    default:{return 0;}
    case WM_NativeSurfaceKind_Cocoa:{return native.cocoa.view;}
    case WM_NativeSurfaceKind_Win32:{return native.win32.hwnd;}
  }
}

#if OS_WINDOWS && !WM_STUB
internal B32
uishell_accesskit_get_object(HWND hwnd, WPARAM wparam, LPARAM lparam, LRESULT *result)
{
  if(uishell_accesskit == 0) { return 0; }
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    if(uishell_accesskit_handle(ws) != (void *)hwnd) { continue; }
    intptr_t answer = 0;
    if(!wheelhouse_accesskit_get_object(uishell_accesskit, ws->cfg_id, (uintptr_t)wparam, (intptr_t)lparam, &answer)) { return 0; }
    *result = (LRESULT)answer;
    return 1;
  }
  return 0;
}
#endif

// Before the frame pumps its events, so a window made last frame has its
// adapter before a WM_GETOBJECT can reach it. Whether this frame annotates.
internal B32
uishell_accesskit_frame_begin(void)
{
  if(!uishell_accessibility_enabled())
  {
    if(uishell_accesskit != 0)
    {
      wheelhouse_accesskit_free(uishell_accesskit);
      uishell_accesskit = 0;
    }
    return 0;
  }
  if(uishell_accesskit == 0)
  {
    uishell_accesskit = wheelhouse_accesskit_new(uishell_accesskit_wake);
#if OS_WINDOWS && !WM_STUB
    wm_win32_set_get_object(uishell_accesskit_get_object);
#endif
  }
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    WheelhouseAccessKitWindow spec = {.key = ws->cfg_id, .handle = uishell_accesskit_handle(ws)};
    UIShell_WindowId id = uishell_placement_window_id(ws);
    MemoryCopy(spec.id, id.v, sizeof(spec.id));
    wheelhouse_accesskit_open(uishell_accesskit, &spec);
  }
  if(wheelhouse_accesskit_pending(uishell_accesskit)) { rd_request_frame(); }
  wheelhouse_accesskit_drain(uishell_accesskit, uishell_accesskit_route, 0);
  return wheelhouse_accesskit_active(uishell_accesskit) != 0;
}

internal void
uishell_accesskit_frame_end(B32 annotated)
{
  if(uishell_accesskit == 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  U64 count = 0;
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next) { count += 1; }
  U64 *keys = push_array(scratch.arena, U64, count);
  B32 active = wheelhouse_accesskit_active(uishell_accesskit) != 0;
  U64 i = 0;
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next, i += 1)
  {
    keys[i] = ws->cfg_id;
    // Placed even with no tool, so one that comes finds the window where it
    // is; only a change reaches the adapter. A window made this frame has
    // none until the next begins, so this does nothing for it.
    // Under Wayland the rect is at the origin: no window knows its place.
    WM_WindowFacts *facts = wm_window_facts(ws->os);
    Rng2F32 rect = facts->window_rect;
    WheelhouseAccessKitPlace place = {{rect.x0, rect.y0, rect.x1, rect.y1}, {rect.x0, rect.y0, rect.x1, rect.y1}, facts->focused};
    wheelhouse_accesskit_place(uishell_accesskit, ws->cfg_id, &place);
    if(!active || !annotated) { continue; }
    U64 walked = 0;
    WheelhouseIngressPlacementNode *nodes = uishell_placement_walk(ws, &walked);
    wheelhouse_accesskit_update(uishell_accesskit, ws->cfg_id, nodes, walked);
  }
  wheelhouse_accesskit_keep(uishell_accesskit, keys, count);
  scratch_end(scratch);
}
#else
internal B32 uishell_accesskit_frame_begin(void) { return 0; }
internal void uishell_accesskit_frame_end(B32 annotated) {}
#endif
