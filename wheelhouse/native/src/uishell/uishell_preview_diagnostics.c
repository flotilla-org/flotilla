// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Count whole-panel scrims in the production panel builder's output.
internal U32
uishell_preview_dim_count(UI_Box *root, F32 alpha)
{
  U32 count = 0;
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  {
    if((box->flags & UI_BoxFlag_DrawBackground) &&
       abs_f32(box->background_color.w-alpha) < 0.0001f &&
       dim_2f32(box->rect).x > 100 && dim_2f32(box->rect).y > 100)
    { count++; }
  }
  return count;
}

internal B32
uishell_preview_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  RD_WorkspaceSurfaceEntry *saved_entry = ws->active_workspace_surface_entry;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owners[2];
  CFG_Node *views[2];
  UIShell_WorkspaceMount mounts[2];
  for(U32 i = 0; i < 2; i++)
  {
    owners[i] = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress first = rd_fixture_leaf(rd_fixture_owner(owners[i]));
    RD_PanelAddress second = rd_fixture_split(first, Dir2_Right);
    views[i] = rd_fixture_view(first, str8_lit("terminal_fixture"), str8_zero(), 1);
    rd_fixture_view(second, str8_lit("terminal_fixture"), str8_zero(), 1);
    rd_panel_focus_mark(first);
    mounts[i] = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owners[i]);
  }
  U32 failures = 0;
#define PreviewCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL preview: %s\n", label); failures++; } } while(0)
  // Exercise the production snapshot queue's ordering and lifetime edges.
  {
    UIShell_TerminalPreviewQueue saved_updates = uishell_terminal_preview_updates;
    UIShell_TerminalPreviewQueue saved_starts = uishell_terminal_preview_starts;
    U64 saved_frame = rd_state->frame_index;
    B32 saved_budget = rd_state->preview_render_budget;
    UIShell_TerminalViewState queued[8] = {0};
    uishell_terminal_preview_updates = (UIShell_TerminalPreviewQueue){.frame = max_U64};
    uishell_terminal_preview_starts = (UIShell_TerminalPreviewQueue){.frame = max_U64};
    rd_state->preview_render_budget = 1;
    // Model two windows visited in order. An older request from the second
    // window must precede a fresh start from the first on the next frame.
    rd_state->frame_index = 90;
    PreviewCheck(uishell_terminal_preview_admit_start(&queued[0], 1), "first window starts one provider");
    PreviewCheck(!uishell_terminal_preview_admit_start(&queued[4], 1), "second window start waits");
    rd_state->frame_index = 91;
    PreviewCheck(!uishell_terminal_preview_admit_start(&queued[1], 1), "new first-window start cannot bypass second-window request");
    PreviewCheck(uishell_terminal_preview_admit_start(&queued[4], 1), "older second-window provider start is served");
    rd_state->frame_index = 100;
    for(U32 i = 0; i < 8; i += 1)
    { PreviewCheck(uishell_terminal_preview_admit_update(&queued[i], 1) == (i < 4), "first snapshot admission round"); }
    rd_state->frame_index = 101;
    for(U32 i = 0; i < 8; i += 1)
    {
      B32 admitted = uishell_terminal_preview_admit_update(&queued[i], i != 6);
      PreviewCheck(admitted == (i >= 4), "older requests precede recurring producers; selected view bypasses queue");
    }
    // Releasing an actual queued view must unlink it before its state is zeroed.
    uishell_terminal_runtime_release(&queued[1]);
    PreviewCheck(queued[0].preview_update.next == &queued[2].preview_update && queued[2].preview_update.prev == &queued[0].preview_update,
                 "released view removed from middle of snapshot queue");
    rd_state->frame_index = 102;
    for(U32 i = 0; i < 4; i += 1)
    {
      if(i != 1) { PreviewCheck(uishell_terminal_preview_admit_update(&queued[i], 1), "queued producer eventually served"); }
    }
    PreviewCheck(uishell_terminal_preview_updates.first == 0, "snapshot queue drained");
    rd_state->frame_index = 200;
    for(U32 i = 0; i < 8; i += 1) { uishell_terminal_preview_admit_update(&queued[i], 1); }
    rd_state->frame_index = 202;
    PreviewCheck(uishell_terminal_preview_admit_update(&queued[0], 1), "undemanded queue heads cannot block a visible preview");
    for(U32 i = 0; i < 8; i += 1) { uishell_terminal_runtime_release(&queued[i]); }
    PreviewCheck(uishell_terminal_preview_updates.first == 0 && uishell_terminal_preview_updates.last == 0,
                 "release leaves no queued terminal pointers");
    PreviewCheck(uishell_terminal_preview_starts.first == 0 && uishell_terminal_preview_starts.last == 0,
                 "release leaves no provider-start request pointers");
    uishell_terminal_preview_updates = saved_updates;
    uishell_terminal_preview_starts = saved_starts;
    rd_state->frame_index = saved_frame;
    rd_state->preview_render_budget = saved_budget;
  }
  // Surface admission: four previews per frame, oldest first, and the next
  // frame's four chosen now so their views can build what will be drawn.
  {
    RD_WorkspaceSurfaceEntry *saved_entries = ws->workspace_surface_entries;
    U64 saved_count = ws->workspace_surface_entry_count;
    RD_SurfaceCacheNode *saved_nodes = ws->first_surface_cache_node;
    U64 saved_frame = rd_state->frame_index;
    B32 saved_budget = rd_state->preview_render_budget;
    U64 saved_admit_frame = ws->workspace_surface_admit_frame, saved_admit_count = ws->workspace_surface_admit_count;
    RD_FrameMetrics *saved_metrics = rd_state->frame_metrics;
    RD_WorkspaceSurfaceEntry entries[10] = {0};
    RD_SurfaceCacheNode nodes[10] = {0};
    for(U32 i = 0; i < 10; i += 1)
    {
      entries[i] = (RD_WorkspaceSurfaceEntry){.box_key = 7001+i, .workspace_id = 7001+i};
      nodes[i] = (RD_SurfaceCacheNode){.next = i < 9 ? &nodes[i+1] : 0, .key = 7001+i, .last_render_frame_index = 10+i};
    }
    ws->workspace_surface_entries = entries;
    ws->workspace_surface_entry_count = 10;
    ws->first_surface_cache_node = &nodes[0];
    rd_state->preview_render_budget = 1;
    rd_state->frame_metrics = 0;
    rd_state->frame_index = 300;
    PreviewCheck(!rd_workspace_surface_admitted(ws, &entries[0]), "a queued preview is not promised before scheduling");
    rd_workspace_surface_schedule(ws);
    for(U32 i = 0; i < 10; i += 1)
    { PreviewCheck(entries[i].defer_render == (i >= 4), "the four oldest previews are admitted"); }
    PreviewCheck(ws->workspace_surface_admit_count == 4, "four previews are chosen for the next frame");
    PreviewCheck(!rd_workspace_surface_admitted(ws, &entries[4]), "a choice applies to the next frame only");
    rd_state->frame_index = 301;
    for(U32 i = 0; i < 10; i += 1)
    { PreviewCheck(rd_workspace_surface_admitted(ws, &entries[i]) == (i >= 4 && i < 8), "the next four oldest are promised"); }
    // The drawn four become newest; the last becomes oldest of all, but the
    // promised four still go first.
    for(U32 i = 0; i < 4; i += 1) { nodes[i].last_render_frame_index = 300; }
    nodes[9].last_render_frame_index = 0;
    rd_workspace_surface_schedule(ws);
    for(U32 i = 0; i < 10; i += 1)
    { PreviewCheck(entries[i].defer_render == !(i >= 4 && i < 8), "promised previews are admitted first"); }
    U64 expected[4] = {7010, 7009, 7001, 7002};
    PreviewCheck(ws->workspace_surface_admit_count == 4, "four previews are chosen again");
    for(U32 k = 0; k < 4 && k < ws->workspace_surface_admit_count; k += 1)
    { PreviewCheck(ws->workspace_surface_admit_keys[k] == expected[k], "the next choice is oldest first"); }
    RD_WorkspaceSurfaceEntry composite = {.box_key = 7001, .composite = 1};
    PreviewCheck(rd_workspace_surface_admitted(ws, &composite), "a composited surface is always drawn");
    ws->workspace_surface_entries = saved_entries;
    ws->workspace_surface_entry_count = saved_count;
    ws->first_surface_cache_node = saved_nodes;
    rd_state->frame_index = saved_frame;
    rd_state->preview_render_budget = saved_budget;
    ws->workspace_surface_admit_frame = saved_admit_frame;
    ws->workspace_surface_admit_count = saved_admit_count;
    rd_state->frame_metrics = saved_metrics;
  }
  ui_select_state(test_ui);
  UIShell_RegsScope(.window = ws->cfg_id)
  {
    F32 dim = rd_setting_f32_from_name(str8_lit("inactive_panel_dim"));
    PreviewCheck(dim > 0.001f, "fixture requires inactive-panel dimming enabled");
    ui_begin_build(ws->os, &(UI_EventList){0}, &ws->ui->icon_info, ws->theme, &(UI_AnimationInfo){0}, 1.f/60, 1.f/60);
    dim = uishell_look_fade_alpha(ui_color_from_name(str8_lit("background")), ui_color_from_name(str8_lit("text")), dim);
    ui_end_build();
    for(U32 frame = 0; frame < 12; frame++)
    {
      B32 overview = frame >= 4 && frame < 8;
      B32 press = frame == 2 || frame == 6;
      B32 file_drop = frame == 5 || frame == 9;
      if(frame == 9) { ws->drop_completion_panel = rd_nil_panel_address; }
      if(frame == 6)
      {
        for(U32 i = 0; i < 2; i++) { rd_view_state_from_view(rd_view_address_from_cfg(views[i]))->contents_are_focused = 0; }
      }
      UI_IconInfo icons = ws->ui->icon_info;
      UI_AnimationInfo animation = {0};
      UI_EventNode event = {.v = press ?
                            (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = v2f32(200, 150)} :
                            file_drop ? (UI_Event){.kind = UI_EventKind_FileDrop, .pos = v2f32(200, 150)} :
                                        (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("x")}};
      UI_EventList events = {.first = &event, .last = &event, .count = 1};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      ui_state->mouse = v2f32(200, 150);
      UI_Box *wrappers[2];
      for(U32 i = 0; i < 2; i++)
      {
        B32 preview = overview || i != 0;
        // Same full-size layout coordinates, as in the live + hover-preview path.
        ui_set_next_rect(r2f32p(0, 0, 640, 480));
        wrappers[i] = ui_build_box_from_key(preview ? UI_BoxFlag_IgnoreInteraction : 0, ui_key_make(100+i));
        RD_WorkspaceSurfaceEntry entry = {.workspace_id = owners[i]->id, .composite = !preview};
        // Returning from overview also exercises the direct, non-surface path.
        ws->active_workspace_surface_entry = frame >= 8 && !preview ? 0 : &entry;
        UIShell_Regs before = *uishell_regs();
        UI_Key hot = ui_hot_key(), active = ui_active_key(UI_MouseButtonKind_Left);
        U64 event_count = events.count;
        RD_PanelAddress drop_completion_panel = ws->drop_completion_panel;
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
        UI_Parent(wrappers[i]) UI_Focus(preview ? UI_FocusKind_Off : UI_FocusKind_On)
        {
          rd_panel_area_ui(scratch, r2f32p(0, 0, 640, 480), r2f32p(0, 0, 640, 480), ws, &mounts[i], !preview, 0, 0, 0, 0);
        }
        if(preview)
        {
          PreviewCheck(rd_view_address_match(uishell_regs()->view, before.view) && rd_panel_address_match(uishell_regs()->panel, before.panel), "preview preserves live command target");
          PreviewCheck(ui_key_match(hot, ui_hot_key()) && ui_key_match(active, ui_active_key(UI_MouseButtonKind_Left)), "preview preserves live hot/active keys");
          PreviewCheck(events.count == event_count, "preview does not consume remaining input");
          if(press) { PreviewCheck(!rd_view_state_from_view(rd_view_address_from_cfg(views[i]))->contents_are_focused, "overlapping preview press does not focus view contents"); }
          if(file_drop) { PreviewCheck(rd_panel_address_match(ws->drop_completion_panel, drop_completion_panel), "preview file drop does not retarget completion"); }
        }
        else if(press) { PreviewCheck(rd_view_state_from_view(rd_view_address_from_cfg(views[i]))->contents_are_focused, "live view accepts press focus"); }
        else if(file_drop)
        {
          PreviewCheck(events.count == 0, "direct live workspace accepts file drop");
          PreviewCheck(!rd_panel_address_match(ws->drop_completion_panel, drop_completion_panel), "direct live file drop targets panel");
        }
      }
      ws->active_workspace_surface_entry = 0;
      ui_end_build();
      if(frame == 3 || frame == 7 || frame == 11)
      {
        U32 live_dims = uishell_preview_dim_count(wrappers[0], dim);
        U32 preview_dims = uishell_preview_dim_count(wrappers[1], dim);
        fprintf(stderr, "Panel scrims, phase %u: selected=%u other=%u (expected %u,0)\n", frame/4, live_dims, preview_dims, overview ? 0 : 1);
        PreviewCheck(live_dims == (overview ? 0 : 1), "selected workspace dimming follows live/overview presentation");
        PreviewCheck(preview_dims == 0, "preview omits inactive-panel dimming");
      }
    }
  }
  ws->active_workspace_surface_entry = saved_entry;
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  for(U32 i = 0; i < 2; i++) { cfg_node_release(rd_state->cfg, owners[i]); }
  rd_arrangements_release_unowned();
  scratch_end(scratch);
  failures += !uishell_scroll_preview_diagnostics(ws);
#if defined(WHEELHOUSE_JACKSTAY)
  failures += !uishell_jackstay_preview_diagnostics(ws);
#endif
  fprintf(stderr, "Preview diagnostics: %u failures\n", failures);
#undef PreviewCheck
  return failures == 0;
}
