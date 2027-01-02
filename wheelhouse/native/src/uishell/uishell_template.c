// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Opening a workspace from a template by its name
// (docs/core/sidebar-design/workspace-layouts.md).

// Shows the workspace of template `kind` on `id` (empty: on nothing), at
// `item` if one is given: the one open, or a new one named `name` (empty: as
// its template says).
internal void
uishell_template_open(CFG_Node *window, String8 kind, String8 id, String8 name, String8 item)
{
  RD_WindowState *ws = window != &cfg_nil_node ? rd_window_state_from_cfg__existing(window) : &rd_nil_window_state;
  if(ws == &rd_nil_window_state) { return; }
  Temp scratch = scratch_begin(0, 0);
  kind = push_str8_copy(scratch.arena, kind);
  item = push_str8_copy(scratch.arena, item);
  WheelhouseIntent intent = {.kind = WHEELHOUSE_INTENT_OPEN_TEMPLATE, .workspace_id = uishell_sidebar_workspace(uishell_workspace_id_make()),
    .name = uishell_sidebar_text(kind), .key = uishell_sidebar_text(id), .has_value = name.size != 0, .value = uishell_sidebar_text(name)};
  B32 opened = uishell_workspace_lifecycle_apply(window, &intent);
  UIShell_SidebarState *state = ws->sidebar;
  if(!opened && state) { uishell_sidebar_say(state, uishell_workspace_lifecycle_refusal); }
  CFG_Node *owner = opened ? cfg_node_from_id(ws->root_controlled_split_selected_workspace_id) : &cfg_nil_node;
  if(owner != &cfg_nil_node)
  {
    // Its Views are there to be told once it is arranged and planned.
    uishell_store_sync_owner(state, owner, 1);
    uishell_store_plan_owner(state, owner);
    WheelhouseBytes key = {0};
    if(wheelhouse_choosing_slot(state->core, uishell_sidebar_workspace(uishell_workspace_id_from_cfg(owner)), &key))
    {
      CFG_Node *view = rd_cfg_from_view(uishell_store_slot_view(owner, str8(key.data, key.len), RD_ViewInstance_Current));
      wheelhouse_bytes_free(key);
      if(view != &cfg_nil_node)
      {
        if(item.size)
        {
          uishell_store_set_setting(view, str8_lit("choose"), item);
          uishell_store_set_setting(view, str8_lit("enter"), str8_lit("1"));
        }
        // Now: what a command queues doesn't run where that command was
        // itself invoked over automation.
        RD_ViewAddress address = rd_view_address_from_cfg(view);
        if(rd_panel_exists(rd_panel_from_view(address))) { rd_panel_focus_mark(rd_panel_from_view(address)); }
        uishell_follow_focus(address);
      }
    }
  }
  rd_request_frame();
  scratch_end(scratch);
}

// Shows the workspace of template `kind`, which is on no subject, with its
// slot `slot` in front, and returns that View.
internal RD_ViewAddress
uishell_template_show(String8 kind, String8 slot)
{
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  if(window == &cfg_nil_node) { window = cfg_node_from_id(rd_state->last_focused_window); }
  uishell_template_open(window, kind, str8_zero(), str8_zero(), str8_zero());
  RD_WindowState *ws = window != &cfg_nil_node ? rd_window_state_from_cfg__existing(window) : &rd_nil_window_state;
  if(ws == &rd_nil_window_state) { return rd_nil_view_address; }
  CFG_Node *owner = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
  RD_ViewAddress view = uishell_store_placed_view(owner, slot);
  if(rd_view_address_is_nil(view))
  {
    uishell_store_show_slot(owner, 0, slot);
    view = uishell_store_placed_view(owner, slot);
  }
  if(!rd_view_address_is_nil(view))
  {
    if(rd_panel_exists(rd_panel_from_view(view))) { rd_panel_focus_mark(rd_panel_from_view(view)); }
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(view), .view = view, .tab = view) { uishell_push_cmd_current(str8_lit("focus_tab")); }
  }
  return view;
}

// Opens the inbox of `entity`, labelled `label` in the sidebar.
internal void
uishell_template_open_inbox_of(UIShell_SidebarState *state, CFG_Node *window, WheelhouseEntity entity, String8 label)
{
  Temp scratch = scratch_begin(0, 0);
  char *error = 0, *participant = wheelhouse_inbox_participant(state->core, entity, &error);
  if(uishell_sidebar_result(state, participant != 0, error))
  { uishell_template_open(window, str8_lit("inbox-of"), str8_cstring(participant), push_str8f(scratch.arena, "Inbox of %S", label), str8_zero()); }
  wheelhouse_string_free(participant);
  scratch_end(scratch);
}
