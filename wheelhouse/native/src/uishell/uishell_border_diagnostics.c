// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

typedef struct UIShell_BorderDiagnosticGroup UIShell_BorderDiagnosticGroup;
struct UIShell_BorderDiagnosticGroup
{
  UIShell_BorderDiagnosticGroup *next;
  R_BatchGroup2DNode *group;
  R_BatchGroup2DParams params;
};

// Compare production-frame seam pixels, not a copy of the border geometry.
internal B32
uishell_border_diagnostics(RD_WindowState *ws)
{
  Temp saved = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *pct = cfg_node_child_from_string(window, str8_lit("control_split_pct"));
  B32 had_pct = pct != &cfg_nil_node;
  String8 old_pct = str8_copy(saved.arena, pct->first->string);
  if(!had_pct) { pct = cfg_node_new(rd_state->cfg, window, str8_lit("control_split_pct")); }
  B32 ok = 1;
  // A zero allocation must stay zero even when snapping an absolute boundary
  // would otherwise round its fractional origin to the next logical pixel.
  CFG_Node *zero_owner = cfg_node_new(rd_state->cfg, window, str8_lit("border_diagnostic_owner"));
  UIShell_ControlledSplit zero_split = {.owner_cfg = zero_owner};
  UI_FontSize(12)
  {
    ok &= uishell_controlled_split_control_width_px(&zero_split, r2f32p(3.75f, 0, 83.75f, 200)) == 0.f;
    CFG_Node *closed_owner = cfg_node_new(rd_state->cfg, window, str8_lit("border_diagnostic_closed"));
    cfg_node_new(rd_state->cfg, closed_owner, str8_lit("control_split_collapsed"));
    UIShell_ControlledSplit closed_split = {.owner_cfg = closed_owner};
    ok &= uishell_controlled_split_control_width_px(&closed_split, r2f32p(3.75f, 0, 1203.75f, 200)) == 0.f;
    cfg_node_release(rd_state->cfg, closed_owner);
  }
  if(!ok) { fprintf(stderr, "FAIL zero-width controlled-split allocation\n"); }
  // Commands and rendered geometry must share an aligned, in-range seam.
  UI_FontSize(12)
  {
    CFG_Node *test_pct = cfg_node_new(rd_state->cfg, zero_owner, str8_lit("control_split_pct"));
    F32 ratios[] = {0.f, 0.2f, 1.f};
    for(U32 phase = 0; phase < 9; phase++)
    {
      Rng2F32 rect = r2f32p(phase/8.f, 0, 1200.f + phase/8.f, 200);
      Rng1F32 range = uishell_controlled_split_control_width_range_px(&zero_split, rect, 12);
      for(U32 i = 0; i < ArrayCount(ratios); i++)
      {
        cfg_node_new_replacef(rd_state->cfg, test_pct, "%f", ratios[i]);
        F32 settled = uishell_controlled_split_settled_control_width(&zero_split, rect, 12);
        F32 rendered = uishell_controlled_split_control_width_px(&zero_split, rect);
        F32 edge = rect.x0 + settled;
        ok &= settled >= range.min && settled <= range.max;
        ok &= settled == rendered && edge == round_f32(edge);
      }
    }
  }
  cfg_node_release(rd_state->cfg, zero_owner);
  if(!ok) { fprintf(stderr, "FAIL controlled-split allocation alignment/range\n"); }
  // A View behind another gives the tool strip something to hold, so the
  // seam samples below sit between the sidebar and the strip.
  CFG_Node *behind = &cfg_nil_node;
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(saved.arena, window);
    UIShell_WorkspaceMount *m = uishell_controlled_split_selected_mount(&split);
    RD_PanelNode *leaf = m ? m->panel_tree.root : &rd_nil_panel_node;
    while(leaf->first != &rd_nil_panel_node) { leaf = leaf->first; }
    if(leaf != &rd_nil_panel_node) { behind = rd_fixture_view(leaf->address, str8_lit("text"), str8_zero(), 0); }
    // The strip shows from the frame after the one that stores the View.
    for(U32 frame = 0; frame < 2; frame++)
    {
      fnt_frame();
      dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
      rd_window_frame();
    }
  }
  U8 baseline[2][128] = {0};
  B32 saved_suppress = rd_state->frame_replay.suppress_input;
  rd_state->frame_replay.suppress_input = 1;
  for(U32 phase = 0; phase < 9; phase++)
  {
    Temp scratch = scratch_begin(&saved.arena, 1);
    Rng2F32 client = wm_window_facts(ws->os)->client_rect;
    F32 available = dim_2f32(client).x - 2.f*rd_window_edge_inset_px(ws);
    F32 width = floor_f32(available*0.2f) + phase/8.f;
    cfg_node_new_replacef(rd_state->cfg, pct, "%.9f", width/available);
    fnt_frame();
    dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
    rd_window_frame();
    F32 edge = ws->sidebar->rect.x1;
    UIShell_BorderDiagnosticGroup *groups = 0;
    for(R_PassNode *p = ws->draw_bucket->passes.first; p; p = p->next)
    {
      if(p->v.kind != R_PassKind_UI) { continue; }
      for(R_BatchGroup2DNode *g = p->v.params_ui->rects.first; g; g = g->next)
      {
        UIShell_BorderDiagnosticGroup *saved_group = push_array(scratch.arena, UIShell_BorderDiagnosticGroup, 1);
        saved_group->group = g;
        saved_group->params = g->params;
        SLLStackPush(groups, saved_group);
      }
    }
    for(U32 scale = 1; scale <= 2; scale++)
    {
      // Readback has its own viewport. Scale transforms and scissors, as
      // window submission does for a backing scale, without changing layout.
      for(UIShell_BorderDiagnosticGroup *g = groups; g; g = g->next)
      {
        g->group->params.xform = mul_3x3f32(make_scale_3x3f32(v2f32(scale, scale)), g->params.xform);
        g->group->params.clip.p0 = scale_2f32(g->params.clip.p0, scale);
        g->group->params.clip.p1 = scale_2f32(g->params.clip.p1, scale);
      }
      R_Readback pixels = r_pass_list_readback(scratch.arena,
        v2s32((S32)ceil_f32(client.x1*scale), (S32)ceil_f32(client.y1*scale)), &ws->draw_bucket->passes);
      U8 profile[128] = {0};
      // This isolated startup frame has no floating cards/menus. Sample the
      // control host's continuous vertical seam below the title bar.
      S32 y = (S32)(client.y1*0.6f*scale), anchor = (S32)floor_f32(edge)*scale;
      if(pixels.format != R_Tex2DFormat_BGRA8 ||
         pixels.data.size < (U64)pixels.size.x*pixels.size.y*4 ||
         anchor < 16 || anchor+15 >= pixels.size.x || y < 0 || y >= pixels.size.y)
      { fprintf(stderr, "FAIL border diagnostics: no BGRA readback at %ux\n", scale); ok = 0; }
      else
      {
        for(S32 dx = -16; dx < 16; dx++)
        { MemoryCopy(profile+(dx+16)*4, pixels.data.str+((U64)y*pixels.size.x+anchor+dx)*4, 4); }
        if(phase == 0)
        {
          MemoryCopyArray(baseline[scale-1], profile);
          // GL reads linear stage bytes; Metal/D3D read their final color
          // target. Require actual RGB contrast, not a fixed encoded brightness.
          U8 contrast = 0;
          for(U32 channel = 0; channel < 3; channel++)
          {
            U8 lo = 255, hi = 0;
            for(U32 i = channel; i < sizeof(profile); i += 4)
            {
              lo = Min(lo, profile[i]);
              hi = Max(hi, profile[i]);
            }
            contrast = Max(contrast, hi-lo);
          }
          if(contrast == 0)
          {
            fprintf(stderr, "FAIL border diagnostics: no visible seam at %ux\n", scale);
            ok = 0;
          }
        }
        else if(!MemoryMatchArray(baseline[scale-1], profile))
        {
          fprintf(stderr, "FAIL border raster profile changed at phase %u, %ux\n", phase, scale);
          ok = 0;
        }
      }
      // Restore exact values even after an invalid readback; no inverse scaling.
      for(UIShell_BorderDiagnosticGroup *g = groups; g; g = g->next)
      {
        g->group->params = g->params;
      }
    }
    scratch_end(scratch);
  }
  // The Workspace Region starts where the tool strip ends, in the frame and
  // in the docking checker's geometry alike; without the strip, just past
  // the sidebar's seam.
  {
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    CFG_Node *show = cfg_node_child_from_string(user, str8_lit("show_tool_strip"));
    B32 had_show = show != &cfg_nil_node;
    String8 old_show = str8_copy(saved.arena, show->first->string);
    for(U32 shown = 0; shown < 2; shown++)
    {
      Temp scratch = scratch_begin(&saved.arena, 1);
      show = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("show_tool_strip"));
      cfg_node_new_replace(rd_state->cfg, show, shown ? str8_lit("1") : str8_lit("0"));
      for(U32 frame = 0; frame < 2; frame++)
      {
        fnt_frame();
        dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
        rd_window_frame();
      }
      F32 font_size = 0;
      UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_nil_panel_address, .view = rd_nil_view_address, .tab = rd_nil_view_address)
      { font_size = rd_font_size(); }
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
      UIShell_WorkspaceMount *mount = uishell_controlled_split_selected_mount(&split);
      Rng2F32 strip = ws->sidebar->strip_rect;
      RD_DockGeometry geometry = mount ? rd_dock_geometry_from_mount(mount) : (RD_DockGeometry){0};
      B32 width_ok = dim_2f32(strip).x == (shown ? ceil_f32(font_size*3.5f) : 0.f);
      B32 seam_ok = strip.x0 == ws->sidebar->rect.x1 + 1.f;
      B32 region_ok = mount && geometry.area.x0 == strip.x1;
      if(!width_ok || !seam_ok || !region_ok)
      {
        fprintf(stderr, "FAIL tool strip geometry (%s): strip %.2f..%.2f, sidebar ends %.2f, docking region starts %.2f\n",
                shown ? "shown" : "hidden", strip.x0, strip.x1, ws->sidebar->rect.x1, geometry.area.x0);
        ok = 0;
      }
      scratch_end(scratch);
    }
    if(had_show) { cfg_node_new_replace(rd_state->cfg, show, old_show); }
    else { cfg_node_release(rd_state->cfg, show); }
  }
  // The sidebar's seam takes a press anywhere in its reach, over the
  // sidebar's rows on one side and the tool strip on the other (the first
  // box under the pointer takes it), and the drag moves the seam with the
  // pointer.
  {
    F32 font_size = 0;
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_nil_panel_address, .view = rd_nil_view_address, .tab = rd_nil_view_address)
    { font_size = rd_font_size(); }
    F32 reach = font_size/3.f;
    rd_state->frame_replay.suppress_input = 0;
    rd_state->frame_replay.inject_input = 1;
    for(U32 probe = 0; probe < 4; probe++)
    {
      Temp scratch = scratch_begin(&saved.arena, 1);
      Rng2F32 client = wm_window_facts(ws->os)->client_rect;
      F32 available = dim_2f32(client).x - 2.f*rd_window_edge_inset_px(ws);
      cfg_node_new_replacef(rd_state->cfg, pct, "%.9f", floor_f32(available*0.2f)/available);
      rd_state->frame_replay.events = (UI_EventList){0};
      rd_state->frame_replay.mouse = v2f32(-10000, -10000);
      fnt_frame(); dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons)); rd_window_frame();
      F32 edge = ws->sidebar->rect.x1;
      Rng2F32 side = ws->sidebar->rect;
      // Inside the sidebar, then inside the tool strip; near the top, where
      // the rows are, and halfway down.
      F32 x = probe & 1 ? edge + 1.f + reach*0.5f : edge - reach*0.5f;
      F32 y = probe & 2 ? (side.y0 + side.y1)*0.5f : side.y0 + font_size*3.f;
      Vec2F32 at = v2f32(x, y), to = v2f32(x + 40.f, y);
      for(U32 step = 0; step < 4; step++)
      {
        UI_EventList events = {0};
        Vec2F32 mouse = step < 2 ? at : to;
        if(step == 1)
        {
          UI_Event press = {.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = 1000000 + probe*1000000};
          ui_event_list_push(scratch.arena, &events, &press);
        }
        if(step == 3)
        {
          UI_Event release = {.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to, .timestamp_us = 1000100 + probe*1000000};
          ui_event_list_push(scratch.arena, &events, &release);
        }
        rd_state->frame_replay.events = events;
        rd_state->frame_replay.mouse = mouse;
        fnt_frame(); dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons)); rd_window_frame();
      }
      rd_state->frame_replay.events = (UI_EventList){0};
      rd_state->frame_replay.mouse = v2f32(-10000, -10000);
      fnt_frame(); dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons)); rd_window_frame();
      F32 moved = ws->sidebar->rect.x1 - edge;
      if(abs_f32(moved - 40.f) > 1.5f)
      {
        fprintf(stderr, "FAIL sidebar seam press %s at y %.0f: the seam moved %.1fpx for a 40px drag\n",
                probe & 1 ? "over the tool strip" : "over the sidebar", y, moved);
        ok = 0;
      }
      scratch_end(scratch);
    }
    rd_state->frame_replay.inject_input = 0;
    rd_state->frame_replay.events = (UI_EventList){0};
    rd_state->frame_replay.suppress_input = 1;
  }
  // A user error's border shows only beside the status bar that says what
  // it was and fades it (#536); without the bar there is no border.
  {
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    CFG_Node *show = cfg_node_child_from_string(user, str8_lit("show_status_bar"));
    B32 had_show = show != &cfg_nil_node;
    String8 old_show = str8_copy(saved.arena, show->first->string);
    for(U32 shown = 0; shown < 2; shown++)
    {
      show = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("show_status_bar"));
      cfg_node_new_replace(rd_state->cfg, show, shown ? str8_lit("1") : str8_lit("0"));
      String8 error = str8_lit("Couldn't open a new tab because no panel was available.");
      MemoryCopy(ws->error_buffer, error.str, error.size);
      ws->error_string_size = error.size;
      ws->error_t = 1.f;
      fnt_frame();
      dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
      rd_window_frame();
      if(shown ? !(ws->error_t > 0.5f && ws->error_t < 1.f) : ws->error_t != 0)
      {
        fprintf(stderr, "FAIL user error border (status bar %s): error_t %.3f\n", shown ? "shown" : "hidden", ws->error_t);
        ok = 0;
      }
      ws->error_t = 0;
    }
    if(had_show) { cfg_node_new_replace(rd_state->cfg, show, old_show); }
    else { cfg_node_release(rd_state->cfg, show); }
  }
  // A divider drag resizes smoothly with the pointer from where the section
  // ended, never below none or above the setting's range.
  {
    struct { F32 start; F32 delta; F32 size; } drags[] = {
      {2, 0, 2}, {2, 15, 2.5f}, {2, -45, 0.5f}, {1.5f, 30, 2.5f}, {2, -200, 0},
      {6, 30*UISHELL_TOOL_STRIP_SECTION_MAX, UISHELL_TOOL_STRIP_SECTION_MAX},
    };
    for(U64 i = 0; i < ArrayCount(drags); i++)
    {
      F32 size = uishell_tool_strip_size_from_drag(drags[i].start, drags[i].delta, 30.f);
      if(abs_f32(size - drags[i].size) > 0.001f)
      {
        fprintf(stderr, "FAIL tool strip divider drag: %.2f items dragged %.0fpx gives %.2f, not %.2f\n",
                drags[i].start, drags[i].delta, size, drags[i].size);
        ok = 0;
      }
    }
  }
  if(had_pct) { cfg_node_new_replace(rd_state->cfg, pct, old_pct); }
  else { cfg_node_release(rd_state->cfg, pct); }
  if(behind != &cfg_nil_node && cfg_node_from_id(behind->id) == behind) { rd_fixture_remove(behind); }
  rd_state->frame_replay.suppress_input = saved_suppress;
  fprintf(stderr, "Controlled-split border raster diagnostics: %s (fractional positions, 1x/2x)\n", ok ? "passed" : "FAILED");
  scratch_end(saved);
  return ok;
}
