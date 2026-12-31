// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Managed content: a terminal's runtime half of an update the core plans.
// Reconciliation policy and tokens are owned by the core; this adapter owns
// configuration and terminal runtime operations.
internal void
uishell_managed_set(CFG_Node *node, String8 key, String8 value)
{
  CFG_Node *field = cfg_node_child_from_string_or_alloc(rd_state->cfg, node, key);
  cfg_node_new_replace(rd_state->cfg, field, value);
}

// A terminal update's new in-process session, started before the update's
// token is checked so the current one is untouched until it commits; one that
// isn't installed ends with the frame. Nothing to prepare (0 out) when the
// View hasn't started its terminal yet: it starts from its config, which
// committing rewrites. Returns 0 when it couldn't start one.
typedef struct UIShell_ManagedPrepared UIShell_ManagedPrepared;
struct UIShell_ManagedPrepared
{
  UIShell_CleatAttachment *attachment;
  U16 cols, rows;
  F32 cell_width_px, cell_height_px;
  cleat_session_colors colors;
};

internal B32
uishell_managed_prepare(UIShell_TerminalViewState *tv, String8 command, B32 has_cwd, String8 cwd, UIShell_ManagedPrepared *out)
{
  MemoryZeroStruct(out);
  if(!tv || !tv->initialized) { return 1; }
  out->colors = tv->session_colors;
  out->cols = Max(tv->cols, 1);
  out->rows = Max(tv->rows, 1);
  out->cell_width_px = tv->cell_width_px;
  out->cell_height_px = tv->cell_height_px;
  out->attachment = uishell_cleat_session_start((UIShell_CleatRoute){.in_process = 1}, (cleat_session_desc){.cols = out->cols, .rows = out->rows,
    .cell_width_px = out->cell_width_px, .cell_height_px = out->cell_height_px,
    .colors = &out->colors, .vt_engine = CLEAT_PROVIDER_VT_GHOSTTY, .command = command.str, .command_len = command.size,
    .cwd = has_cwd ? cwd.str : 0, .cwd_len = has_cwd ? cwd.size : 0});
  return out->attachment != 0;
}

// Commits a prepared update: the View's config runs `command` in `cwd`, its
// old session (and the session ID that named it) goes, and the prepared one
// takes its place.
internal void
uishell_managed_install(CFG_Node *view, UIShell_ManagedPrepared *prepared, String8 command, B32 has_cwd, String8 cwd,
                        B32 has_target, String8 target)
{
  RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
  UIShell_TerminalViewState *tv = vs->user_data;
  // All mutation and token validation happen on the UI thread; no ingress patch
  // can intervene between validation, installation and acknowledgement.
  if(tv) { uishell_terminal_runtime_release(tv); }
  UIShell_RegsScope(.view = rd_view_address_from_cfg(view)) { rd_store_view_expr_string(command); }
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(view, str8_lit("session")));
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(view, str8_lit("daemon_name")));
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(view, str8_lit("cwd")));
  if(has_cwd) { uishell_managed_set(view, str8_lit("cwd"), cwd); }
  // The target this device applied is a machine-local Target Resolution.
  if(has_target) { rd_view_setting_set(rd_view_address_from_cfg(view), str8_lit("managed_target"), target); }
  if(prepared->attachment)
  {
    tv->session_colors = prepared->colors;
    tv->initialized = 1;
    tv->shared = uishell_cleat_view_acquire(prepared->attachment, prepared->cols, prepared->rows, prepared->cell_width_px, prepared->cell_height_px);
    uishell_terminal_automation_touch();
    uishell_terminal_clipboard_register(tv, rd_view_address_from_cfg(view), uishell_regs()->window);
    vs->release_user_data = uishell_terminal_runtime_release;
  }
  MemoryZeroStruct(prepared);
  rd_request_frame();
}

// Whether `view`'s terminal is hosted by a Cleat daemon, whose session is the
// daemon's rather than the View's, so an update never replaces it in place.
// A Cleat endpoint (`cleat_session`, local or remote) always is.
internal B32
uishell_managed_daemon_backed(CFG_Node *view)
{
  RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
  UIShell_TerminalViewState *tv = vs->user_data;
  if(cfg_node_child_from_string(view, str8_lit("daemon")) != &cfg_nil_node) { return 1; }
  if(cfg_node_child_from_string(view, str8_lit("cleat_session"))->first->string.size != 0) { return 1; }
  if(tv && tv->initialized) { return tv->daemon_backend; }
  return cfg_node_child_from_string(view, str8_lit("session"))->first->string.size != 0;
}

internal void uishell_store_plan_owner(UIShell_SidebarState *state, CFG_Node *owner);

// Plans a workspace's managed content: each of its Slots follows the slot
// protocol (uishell_workspace_store.c, "Slot plans").
internal void
uishell_sidebar_reconcile_workspace(UIShell_SidebarState *state, CFG_Node *workspace)
{
  uishell_store_plan_owner(state, workspace);
}
