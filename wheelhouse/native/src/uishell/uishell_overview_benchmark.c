// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Deterministic rendering workload; this intentionally bypasses PTY/VT parsing.
// Replay enters at the same render-update consumer as a live Cleat terminal.
// Inspect the actual build before the shell restores the last presented
// surface versions for windows without a drawable (including startup).
internal void
uishell_overview_benchmark_admission(RD_WindowState *ws)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  if(!b->enabled || !b->initialized) { return; }
  for(U64 i = 0; i < ws->workspace_surface_entry_count; i += 1)
  {
    RD_WorkspaceSurfaceEntry *entry = &ws->workspace_surface_entries[i];
    if(entry->full_res || entry->composite)
    {
      RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, entry->box_key);
      if(entry->defer_render || node == 0 || node->rendered_hash == 0 ||
         node->workspace_content_version != entry->content_version_accum)
      {
        fprintf(stderr, "selected workspace missed render admission at frame %u (ready=%d, deferred=%d)\n",
                b->frame, ws->render_ready, entry->defer_render);
        abort_self(2);
      }
    }
  }
}

internal void
uishell_overview_benchmark_init(CmdLine *cmd)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  b->directory = cmd_line_string(cmd, str8_lit("overview_benchmark"));
  if(b->directory.size == 0) { return; }
  b->count = (U32)u64_from_str8(cmd_line_string(cmd, str8_lit("overview_benchmark_count")), 10);
  if(b->count != 1 && b->count != 16 && b->count != 32 && b->count != 48 && b->count != 111)
  { fprintf(stderr, "overview benchmark count must be 1, 16, 32, 48 or 111\n"); abort_self(2); }
#if !OS_MAC
  fprintf(stderr, "overview benchmark native resize currently requires macOS\n");
  abort_self(2);
#endif
  if(!cmd_line_has_flag(cmd, str8_lit("user")) || !cmd_line_has_flag(cmd, str8_lit("project")) ||
     cmd_line_has_flag(cmd, str8_lit("andamento_socket")))
  { fprintf(stderr, "benchmark requires isolated --user/--project and no live ingress\n"); abort_self(2); }
  String8 rows = cmd_line_string(cmd, str8_lit("overview_benchmark_rows"));
  if(rows.size)
  {
    String8 data = data_from_file_path(rd_state->arena, rows);
    if(!data.size) { fprintf(stderr,"empty overview row stream\n"); abort_self(2); }
    b->row_events[0] = b->row_events[1] = data;
  }
  b->command = cmd_line_string(cmd, str8_lit("overview_benchmark_command"));
  b->live = b->command.size != 0;
  b->live_transitions = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_live_transitions"));
  b->reveal_grid = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_reveal_grid"));
  b->restore_wide = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_restore_wide"));
  b->resize_cycle = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_resize_cycle"));
  b->live_phase = max_U32;
  b->interactive = b->live || cmd_line_has_flag(cmd, str8_lit("overview_benchmark_interactive"));
  b->start_us = now_time_us();
  b->busy = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_busy"));
  b->interrupt = cmd_line_has_flag(cmd, str8_lit("overview_benchmark_interrupt"));
  b->enabled = 1;
  rd_state->frame_metrics = &b->shell_metrics;
  uishell_terminal_metrics = &b->terminal_metrics;
  rd_state->frame_replay.fixed_dt = b->interactive ? 0 : 1.f/60.f;
  rd_state->frame_replay.suppress_input = !b->interactive;
  rd_state->frame_replay.inspect_window = uishell_overview_benchmark_admission;
  rd_state->frame_replay.prepare_window = uishell_overview_benchmark_window;
  // A cold renderer may still be compiling pipelines when a short replay ends.
  U64 frames = u64_from_str8(cmd_line_string(cmd, str8_lit("overview_benchmark_phase_frames")), 10);
  b->phase_frames = !b->interactive && frames >= 30 && frames <= 600 ? (U32)frames : 30;
  b->screenshots = !cmd_line_has_flag(cmd, str8_lit("overview_benchmark_no_screenshots"));
  String8 path = push_str8f(rd_state->arena, "%S/frames.csv", b->directory);
  b->metrics = fopen((char *)path.str, "w");
  if(b->metrics == 0) { fprintf(stderr, "cannot open benchmark metrics\n"); abort_self(2); }
  fprintf(b->metrics, "frame,phase,frame_us,build_us,deferred,rebuilds,cells_built,terminal_visits,updates,surface_allocations,surface_pixels,zoom_t,width,height,surface_us,glyph_us,window_us,surface_admissions,surface_deferred,rect_instances,provider_starts,provider_start_us,background_starts,live_final_count,provider_resize_us,provider_update_us,empty_layout_resizes,event_wait_us,background_updates,snapshot_deferred,live_image_terminals,live_image_resources,live_image_seen,background_surface_redraws,live_exited\n");
}

// The two windows may enter the overview at different times. Each advances
// its own cursor over immutable, preloaded "milliseconds slot JSON" lines.
internal WheelhouseOverviewRows *
uishell_overview_benchmark_rows(RD_WindowState *ws, F64 now_ms)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  U32 peer = b->peer_window && ws->cfg_id == b->peer_window;
  String8 *events = &b->row_events[peer];
  WheelhouseOverviewRows *src = &b->source[peer];
  if(!src->revision)
  {
    if(!events->size) { return 0; }
    b->row_start[peer] = now_ms;
    src->provider = uishell_sidebar_text(str8_lit("fleet"));
    src->section = uishell_sidebar_text(str8_lit("Fleet"));
    src->rows = b->row_text[peer];
    src->len = b->count;
  }
  while(events->size)
  {
    U64 n = str8_find_needle(*events,0,str8_lit(" "),0);
    if(n == events->size) { abort_self(2); }
    U64 at = u64_from_str8(str8_prefix(*events,n),10);
    if(now_ms - b->row_start[peer] < at) { break; }
    String8 row = str8_skip(*events,n+1);
    n = str8_find_needle(row,0,str8_lit(" "),0);
    U64 index = u64_from_str8(str8_prefix(row,n),10);
    if(index >= b->count || n == row.size) { abort_self(2); }
    row = str8_skip(row,n+1);
    n = str8_find_needle(row,0,str8_lit("\n"),0);
    b->row_text[peer][index] = uishell_sidebar_text(str8_prefix(row,n));
    src->revision++;
    *events = str8_skip(row,n+1);
  }
  return src;
}

internal void
uishell_overview_benchmark_begin(void)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  if(!b->enabled) { return; }
  MemoryZeroStruct(&b->shell_metrics);
  MemoryZeroStruct(&b->terminal_metrics);
  b->shell_metrics.begin_us = now_time_us();
  b->source_frame = b->interactive ? (U32)((b->shell_metrics.begin_us-b->start_us)*60/1000000) : Min(b->frame, 7*b->phase_frames);
  if(!b->interactive && !b->live && getenv("WH_BENCH_PANEL_DRAIN"))
  {
    // Stop new content for the end of each camera pose, leaving both admission queues running.
    U32 within = b->frame % b->phase_frames;
    if(within >= b->phase_frames-15)
    {
      b->source_frame = Min(b->source_frame, b->frame-within+b->phase_frames-16);
    }
  }
  if(!b->live) { rd_request_frame(); }
}

internal void
uishell_overview_benchmark_window(RD_WindowState *ws)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  if(!b->enabled) { return; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  B32 peer=b->initialized && ws->cfg_id!=b->first_window;
  CFG_ID *owners=peer ? b->peer_owners : b->owners;
  CFG_ID *views=peer ? b->peer_views : b->views;
  if(peer && (!getenv("WH_PEER_INPUT") || b->live || b->interactive ||
              (b->peer_window && ws->cfg_id!=b->peer_window)))
  { fprintf(stderr,"unexpected benchmark window\n"); abort_self(2); }
  if(!b->initialized || (peer && !b->peer_window))
  {
    // Refuse existing workspace content rather than mutating a user's layout.
    if(cfg_node_child_from_string(window, str8_lit("workspace")) != &cfg_nil_node ||
       rd_arrangement_live(rd_fixture_owner(window))->root != &rd_nil_arrangement_panel)
    { fprintf(stderr, "benchmark needs an empty fixture window\n"); abort_self(2); }
    for(U32 i=0; i<b->count; i++)
    {
      CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
      RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(owner));
      CFG_Node *view = rd_fixture_view(panel, str8_lit("terminal"), b->command, 1);
      rd_panel_focus_mark(panel);
      cfg_node_new(rd_state->cfg, view, b->live ? str8_lit("overview_live") : str8_lit("overview_fixture"));
      owners[i] = owner->id; views[i] = view->id;
    }
    ws->root_controlled_split_initialized = 1;
    ws->root_controlled_split_selected_workspace_id = owners[0];
    if(peer) { b->peer_window=ws->cfg_id; }
    else { b->first_window=ws->cfg_id; }
    b->initialized = 1;
    if(b->live || (b->interactive && b->row_events[peer].size)) { ws->workspace_zoom_open = 1; }
  }
  if(b->live && b->live_transitions)
  {
    U32 phase = Min(b->resize_cycle ? 6 : 5, (b->shell_metrics.begin_us-b->start_us)/2000000);
    if(phase != b->live_phase)
    {
      b->live_phase = phase;
      ws->workspace_zoom_open = phase != 2;
      if(phase == 1) { ws->root_controlled_split_selected_workspace_id = owners[b->count-1]; }
      if(phase == 3) { ws->root_controlled_split_selected_workspace_id = owners[0]; }
#if OS_MAC
      if(phase >= 4)
      {
        Vec2F32 restored = (b->restore_wide || phase == 6) ? v2f32(1540, 980) : v2f32(1200, 800);
        Vec2F32 size = phase == 4 ? v2f32(900, 600) : restored;
        mac_wm_test_set_content_size(ws->os, size.x, size.y);
      }
#endif
    }
  }
  if(b->interactive) { return; }
  // Optional input replay in the isolated benchmark only. Frame, kind, x, y, scroll.
  S32 overview_override = -1;
  char *events=getenv(peer ? "WH_PEER_INPUT" : "WH_SPATIAL_INPUT");
  rd_state->frame_replay.inject_input=0;
  if(events)
  {
    rd_state->frame_replay.inject_input=1;
    rd_state->frame_replay.mouse=b->pointers[peer];
    rd_state->frame_replay.events=(UI_EventList){0};
    while(events && *events)
    {
      unsigned frame; char kind; float x,y,dy;
      if(sscanf(events,"%u %c %f %f %f",&frame,&kind,&x,&y,&dy)!=5) {abort_self(2);}
      if(b->frame==frame && kind=='v') {b->viewport_offsets[peer]=v2f32(x,y);}
      // A second window can enter an existing presentation between phase boundaries.
      else if(b->frame==frame && kind=='o') {overview_override=x!=0;}
      // Replay a UI build without replacing the displayed surface.
      else if(b->frame==frame && kind=='u') {ws->render_ready=0;}
      else if(b->frame==frame)
      {
        rd_state->frame_replay.mouse=b->pointers[peer]=v2f32(x,y);
        UI_Event event={.pos=v2f32(x,y),.timestamp_us=1000000+frame*16667};
        if(kind=='s'){event.kind=UI_EventKind_Scroll;event.delta_2f32.y=dy;}
        else if(kind=='z'){event.kind=UI_EventKind_Magnify;event.delta_2f32.x=dy;}
        else if(kind=='k')
        {
          if(x || y)
          {
            event.kind=UI_EventKind_Navigate;
            event.delta_unit=UI_EventDeltaUnit_Char;
            event.flags=UI_EventFlag_ExplicitDirectional;
            event.delta_2s32=v2s32((S32)x,(S32)y);
          }
          else {event.kind=UI_EventKind_Press;event.slot=UI_EventActionSlot_Accept;}
        }
        else if(kind=='m'){event.kind=UI_EventKind_MouseMove;}
        else { event.kind=kind=='p'?UI_EventKind_Press:UI_EventKind_Release;event.key=WM_Key_LeftMouseButton; }
        ui_event_list_push(rd_frame_arena(),&rd_state->frame_replay.events,&event);
      }
      events=strchr(events,';');
      if(events) {events++;}
    }
  }
  if(b->interrupt)
  {
    if(b->frame == 32 || b->frame == 36)
    {
      ws->root_controlled_split_selected_workspace_id = owners[b->frame == 32 ? Min(1, b->count-1) : b->count/2];
      ws->workspace_zoom_open = 0;
    }
    if(b->frame == 34 || b->frame == 39) { ws->workspace_zoom_open = 1; }
  }
  U32 phase = b->frame/b->phase_frames;
  if(b->frame % b->phase_frames == 0)
  {
    // These are the same state changes made by overview activation/selection.
    ws->workspace_zoom_open = (phase == 1 || phase == 2 || phase >= 4);
    if(phase == 2) { ws->root_controlled_split_selected_workspace_id = owners[b->count-1]; }
    if(phase == 4) { ws->root_controlled_split_selected_workspace_id = owners[0]; }
#if OS_MAC
    if(phase == 5 || phase == 6)
    {
      mac_wm_test_set_content_size(ws->os, phase == 5 ? 900 : 1200, phase == 5 ? 600 : 800);
    }
#endif
  }
  if(overview_override>=0) {ws->workspace_zoom_open=overview_override;}
}

internal void
uishell_overview_benchmark_feed(CFG_Node *view, UIShell_TerminalCellCache *cache, UIShell_TerminalImageCache *images, U16 cols, U16 rows)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  U32 id = 0;
  for(; id < b->count && b->views[id] != view->id && b->peer_views[id] != view->id; id++) {}
  if(id == b->count) { return; }
  U32 kind = b->busy ? 3 : id % 4;
  // Static, cursor-only at 2 Hz, row update at 10 Hz, scrolling at 30 Hz.
  U32 source_frame = b->source_frame; // scripted replay stops output in its final phase
  U64 tick = kind == 0 ? 0 : source_frame/(kind == 1 ? 30 : kind == 2 ? 6 : 2);
  U64 generation = tick + 1;
  B32 full = cache->cells == 0 || cache->cols != cols || cache->rows != rows ||
    (kind == 3 && generation > cache->render_generation + 1);
  if(!full && cache->render_generation == generation) { return; }
  Temp scratch = scratch_begin(0, 0);
  cleat_render_update update = {.size=sizeof(update), .cols=cols, .rows=rows,
    .render_generation=generation, .dirty=full ? CLEAT_DIRTY_FULL : CLEAT_DIRTY_PARTIAL,
    .cursor={.row=rows-1, .col=(U16)(tick%cols), .visible=kind==1, .style=CLEAT_CURSOR_STYLE_BLOCK}};
  cleat_render_update_op ops[2] = {0};
  if(full || kind != 1)
  {
    U32 row_count = full ? rows : 1;
    cleat_render_cell *cells = push_array(scratch.arena, cleat_render_cell, row_count*cols);
    U32 *text = push_array(scratch.arena, U32, row_count*cols);
    for(U32 row=0; row<row_count; row++)
    {
      for(U32 col=0; col<cols; col++)
      {
        U32 n=row*cols+col;
        U32 logical_row = full ? row : kind == 3 ? rows-1 : rows/2;
        U32 content_tick = (kind == 3 || (kind == 2 && logical_row == rows/2)) ? (U32)tick : 0;
        text[n] = col%16 == 15 ? ' ' : 'a'+(col+logical_row+id+content_tick)%26;
        cells[n] = (cleat_render_cell){.size=sizeof(*cells), .graphemes=&text[n], .grapheme_count=1,
          .style={.size=sizeof(cleat_render_style), .width=CLEAT_CELL_WIDTH_NARROW,
                  .fg={(U8)(140+id%8*12),200,180}, .bg={12,16,20}}};
      }
    }
    U32 op_count=0;
    if(!full && kind==3)
    { ops[op_count++] = (cleat_render_update_op){.size=sizeof(ops[0]), .kind=CLEAT_RENDER_OP_SCROLL_COPY,
        .src_row=1, .dst_row=0, .row_count=rows-1}; }
    ops[op_count++] = (cleat_render_update_op){.size=sizeof(ops[0]),
      .kind=full ? CLEAT_RENDER_OP_FULL_VISIBLE_REPLACE : CLEAT_RENDER_OP_ROW_REPLACE,
      .first_row=full ? 0 : kind==3 ? rows-1 : rows/2, .row_count=row_count,
      .col_count=cols, .cells=cells, .cell_count=row_count*cols};
    update.ops=ops; update.op_count=op_count;
  }
  uishell_terminal_cell_cache_apply_render_update(cache, &update);
  uishell_terminal_image_cache_apply_render_update(images, 0, &update);
  b->terminal_metrics.updates++;
  scratch_end(scratch);
}

// Read the actual composed stage, after normal surface rendering. The generic
// pass-list readback diagnostic only supports flat UI and cannot replay overview
// surface brackets. Keep this macOS test adapter out of production rendering.
internal R_Readback
uishell_overview_benchmark_readback(Arena *arena, RD_WindowState *ws)
{
  R_Readback result = {0};
#if OS_MAC
  MutexScopeW(r_mtl_state->device_rw_mutex)
  {
    R_MTL_Window *window = r_mtl_window_from_handle(ws->r);
    id<MTLTexture> stage = window->stage_color;
    if(stage != 0)
    {
      U64 width = [stage width], height = [stage height];
      MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm_sRGB width:width height:height mipmapped:NO];
      desc.usage = MTLTextureUsageRenderTarget;
      desc.storageMode = MTLStorageModeShared;
      id<MTLTexture> final = [r_mtl_state->device newTextureWithDescriptor:desc];
      id<MTLCommandBuffer> command = [r_mtl_state->command_queue commandBuffer];
      MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
      pass.colorAttachments[0].texture = final;
      pass.colorAttachments[0].loadAction = MTLLoadActionClear;
      pass.colorAttachments[0].storeAction = MTLStoreActionStore;
      id<MTLRenderCommandEncoder> encoder = [command renderCommandEncoderWithDescriptor:pass];
      [encoder setRenderPipelineState:r_mtl_state->finalize_pipeline];
      [encoder setFragmentTexture:stage atIndex:0];
      [encoder setFragmentSamplerState:r_mtl_state->samplers[R_Tex2DSampleKind_Nearest] atIndex:0];
      [encoder drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
      [encoder endEncoding];
      [command commit];
      [command waitUntilCompleted];
      if([command status] == MTLCommandBufferStatusCompleted)
      {
        U8 *pixels = push_array_no_zero(arena, U8, width*height*4);
        [final getBytes:pixels bytesPerRow:width*4 fromRegion:MTLRegionMake2D(0,0,width,height) mipmapLevel:0];
        result = (R_Readback){v2s32(width,height), R_Tex2DFormat_BGRA8, str8(pixels,width*height*4)};
      }
      [final release];
    }
  }
#endif
  return result;
}

internal void
uishell_overview_benchmark_end(void)
{
  UIShell_OverviewBenchmark *b = &uishell_overview_benchmark;
  if(!b->enabled || !b->initialized) { return; }
  U64 elapsed = now_time_us()-b->shell_metrics.begin_us;
  RD_WindowState *ws = rd_state->first_window_state;
  RD_WindowState *peer = &rd_nil_window_state;
  if(b->peer_window)
  {
    for(RD_WindowState *w=ws; w!=&rd_nil_window_state; w=w->order_next)
    {
      if(w->cfg_id==b->first_window) { ws=w; }
      if(w->cfg_id==b->peer_window) { peer=w; }
    }
    if(peer==&rd_nil_window_state || ws->cfg_id!=b->first_window) { abort_self(2); }
  }
  if(ws == &rd_nil_window_state)
  {
    if(b->interactive) { fclose(b->metrics); b->metrics = 0; b->enabled = 0; return; }
    fprintf(stderr, "benchmark window lost\n"); abort_self(2);
  }
  if(getenv("WH_BENCH_PLACEMENT"))
  {
    U64 count=0;
    WheelhouseIngressPlacementNode *nodes=uishell_placement_walk(ws,&count);
    U32 visible=0,selected=0,focused=0,marks=0;
    char *copies=(!b->interactive && !b->live) ? getenv("WH_BENCH_COPIES") : 0;
    WheelhouseIngressPlacementNode *mark=0;
    WheelhouseIngressPlacementNode *candidate=0;
    CFG_ID wanted=0;
    for(U64 i=0;i<count;i++)
    {
      WheelhouseIngressPlacementNode *n=nodes+i;
      if(n->kind==WHEELHOUSE_PLACEMENT_MARK && (n->state&WHEELHOUSE_PLACEMENT_VISIBLE))
      {
        if(!n->name.len || !n->id.view.key.len || !(n->x1>n->x0 && n->y1>n->y0)){abort_self(2);}
        marks++;
        if(copies && (b->frame==169 || b->frame==440 || b->frame==529))
          fprintf(stderr,"Occurrence frame=%u key=%.*s\n",b->frame,(int)n->id.view.key.len,(char *)n->id.view.key.data);
        if(n->state&WHEELHOUSE_PLACEMENT_FOCUSED)
        {
          if(mark){abort_self(2);}
          mark=n;
        }
      }
      if(n->kind!=WHEELHOUSE_PLACEMENT_TILE || !(n->state&WHEELHOUSE_PLACEMENT_VISIBLE)) {continue;}
      UIShell_WorkspaceId id={0};
      MemoryCopy(id.v,n->id.other,sizeof(id.v));
      CFG_ID owner=uishell_workspace_cfg_id_from_id(id);
      U32 j=0;
      while(j<b->count && b->owners[j]!=owner) {j++;}
      if(j==b->count || !n->props || !n->props->has_workspace || !MemoryMatch(n->props->workspace,id.v,sizeof(id.v)) ||
         !(n->x1>n->x0 && n->y1>n->y0))
      {fprintf(stderr,"Invalid overview placement at %u\n",b->frame);abort_self(2);}
      if(!b->interactive && !b->live && getenv("WH_BENCH_PANEL_AGE"))
      { fprintf(stderr,"Visible frame=%u slot=%u\n", b->frame,j); }
      visible++;
      focused+=!!(n->state&WHEELHOUSE_PLACEMENT_FOCUSED);
      selected+=!!(n->state&WHEELHOUSE_PLACEMENT_SELECTED);
      if(!candidate && owner!=ws->root_controlled_split_selected_workspace_id)
      {
        candidate=n;
        wanted=owner;
      }
    }
#if defined(WHEELHOUSE_ACCESSKIT)
    if(marks)
      fprintf(stderr,"Mark frame=%u visible=%u focus=%.*s\n",b->frame,marks,
              mark ? (int)mark->id.view.key.len : 0,mark ? (char *)mark->id.view.key.data : "");
    // Send a real key from the other branch, then its visible counterpart.
    if(copies && (b->frame==442 || b->frame==529))
    {
      char *key=getenv(b->frame==442 ? "WH_BENCH_SIBLING" : "WH_BENCH_CURRENT");
      if(key)
      {
        if(!mark){abort_self(2);}
        WheelhouseAccessKitAction action={.route=WHEELHOUSE_ACCESSKIT_ACTIVATE_MARK,.node=mark->id};
        action.node.view.key=uishell_ingress_text(str8_cstring(key));
        fprintf(stderr,"Occurrence request=%u key=%s\n",b->frame,key);
        uishell_accesskit_route(0,&action);
      }
    }
    if(!b->interactive && !b->live && getenv("WH_BENCH_MARK") && (b->frame==391 || b->frame==399))
    {
      if(!mark){abort_self(2);}
      WheelhouseAccessKitAction action={.route=WHEELHOUSE_ACCESSKIT_ACTIVATE_MARK,.node=mark->id};
      if(b->frame==391){action.node.view.key=uishell_ingress_text(str8_lit("expired"));}
      uishell_accesskit_route(0,&action);
    }
    if(!b->interactive && !b->live && b->frame==120 && getenv("WH_BENCH_INVOKE"))
    {
      if(!candidate) {fprintf(stderr,"No visible alternate workspace\n");abort_self(2);}
      CFG_ID before=ws->root_controlled_split_selected_workspace_id;
      WheelhouseIngressAutomationId expired=candidate->id;
      MemorySet(expired.other,0xff,sizeof(expired.other));
      uishell_accesskit_open_workspace(&expired);
      if(before!=ws->root_controlled_split_selected_workspace_id) {abort_self(2);}
      uishell_accesskit_open_workspace(&candidate->id);
      if(ws->root_controlled_split_selected_workspace_id!=wanted) {abort_self(2);}
      fprintf(stderr,"Placement stale ignored, visible workspace activated\n");
    }
#endif
    fprintf(stderr,"Placement frame=%u visible=%u selected=%u focused=%u\n",b->frame,visible,selected,focused);
  }
  B32 pending[111] = {0};
  for(U64 i = 0; i < ws->workspace_surface_entry_count; i += 1)
  {
    RD_WorkspaceSurfaceEntry *entry = &ws->workspace_surface_entries[i];
    for(U32 j = 0; j < b->count; j += 1)
    {
      if(b->owners[j] == entry->workspace_id) { pending[j] = entry->defer_render; break; }
    }
  }
  for(U32 i = 0; i < b->count; i += 1)
  {
    if(!pending[i]) { b->pending_since[i] = 0; }
    else
    {
      if(b->pending_since[i] == 0) { b->pending_since[i] = b->frame+1; }
      if(b->frame+1-b->pending_since[i] > (b->count+3)/4+2)
      { fprintf(stderr, "preview render queue starved workspace %u\n", i); abort_self(2); }
    }
  }
  U64 instances = 0;
  for(R_PassNode *p = ws->draw_bucket->passes.first; p != 0; p = p->next)
  {
    if(p->v.kind == R_PassKind_UI && !p->v.params_ui->preserve)
    {
      for(R_BatchGroup2DNode *g = p->v.params_ui->rects.first; g != 0; g = g->next)
      { instances += g->batches.byte_count/g->batches.bytes_per_inst; }
    }
  }
  U64 live_exited = 0, live_final_count = 0, live_image_terminals = 0, live_image_resources = 0, live_image_seen = 0;
  if(b->live)
  {
    String8 marker = str8_lit("FINAL UPDATE");
    for(U32 i = 0; i < b->count; i += 1)
    {
      RD_ViewState *view = rd_view_state_from_view(rd_view_address_from_cfg(cfg_node_from_id(b->views[i])));
      UIShell_TerminalViewState *terminal = (UIShell_TerminalViewState *)view->user_data;
      if(terminal != 0)
      {
        U32 program = uishell_terminal_program_state(terminal, 0);
        live_exited += program == CLEAT_PROGRAM_EXITED || program == CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN;
        live_image_terminals += terminal->image_cache.placement_count != 0;
        b->live_image_seen[i] |= terminal->image_cache.placement_count != 0;
        live_image_seen += b->live_image_seen[i];
        for(UIShell_TerminalImageResource *r = terminal->image_cache.first_resource; r; r = r->next)
        { live_image_resources += r->valid != 0; }
      }
      if(terminal == 0 || terminal->cell_cache.cols < marker.size) { continue; }
      UIShell_TerminalCellCache *cache = &terminal->cell_cache;
      for(U32 row = 0; row < cache->rows; row += 1)
      {
        B32 matches = 1;
        for(U32 col = 0; col < marker.size; col += 1)
        {
          UIShell_TerminalCell *cell = &cache->cells[row*cache->cols+col];
          matches = matches && cell->grapheme_count != 0 && cell->graphemes[0] == marker.str[col];
        }
        if(matches)
        {
          if(getenv("WH_BENCH_PANEL_AGE"))
          {
            fprintf(stderr,"Final frame=%u slot=%u generation=%llu\n", b->frame,i,(unsigned long long)cache->render_generation);
          }
          live_final_count += 1;
          break;
        }
      }
    }
  }
  // Trigger demand from a real terminal update, even when the app would go idle.
  if(b->live && b->reveal_grid && live_final_count > 0)
  {
    b->reveal_grid = 0;
    if(!uishell_overview_set_view_mode_setting(WHEELHOUSE_OVERVIEW_GRID)) { abort_self(2); }
    fprintf(stderr, "Revealing grid after %llu final updates\n", (unsigned long long)live_final_count);
    rd_request_frame();
  }
  U64 pixels=0;
  for(RD_SurfaceCacheNode *n=ws->first_surface_cache_node; n; n=n->next)
  { pixels += (U64)n->size.x*n->size.y; }
  Vec2F32 dim=dim_2f32(wm_window_facts(ws->os)->client_rect);
  U32 phase=b->live ? (b->live_transitions ? b->live_phase : 0) : b->frame/b->phase_frames;
  // How far open the overview is. The cover flow eases workspace_zoom_t; the
  // camera overview leaves it alone and writes its open state back into
  // workspace_zoom_open each frame.
  F32 zoom_t=DEV_coverflow_overview ? ws->workspace_zoom_t : (F32)!!ws->workspace_zoom_open;
  fprintf(b->metrics, "%u,%u,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%.6f,%.0f,%.0f,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu,%llu\n",
    b->frame,phase,(unsigned long long)elapsed,(unsigned long long)b->shell_metrics.build_us,(unsigned long long)b->terminal_metrics.deferred,(unsigned long long)b->terminal_metrics.rebuilds,
    (unsigned long long)b->terminal_metrics.cells_built,(unsigned long long)b->terminal_metrics.terminal_visits,
    (unsigned long long)b->terminal_metrics.updates,(unsigned long long)b->shell_metrics.surface_allocations,
    (unsigned long long)pixels,zoom_t,dim.x,dim.y,
    (unsigned long long)b->shell_metrics.surface_us,(unsigned long long)b->terminal_metrics.glyph_us,(unsigned long long)b->shell_metrics.window_us,
    (unsigned long long)b->shell_metrics.surface_admissions,(unsigned long long)b->shell_metrics.surface_deferred,(unsigned long long)instances,
    (unsigned long long)b->terminal_metrics.provider_starts,(unsigned long long)b->terminal_metrics.provider_start_us,
    (unsigned long long)b->terminal_metrics.background_starts,(unsigned long long)live_final_count,
    (unsigned long long)b->terminal_metrics.provider_resize_us,(unsigned long long)b->terminal_metrics.provider_update_us,
    (unsigned long long)b->terminal_metrics.empty_layout_resizes,(unsigned long long)b->shell_metrics.event_wait_us,
    (unsigned long long)b->terminal_metrics.background_updates,(unsigned long long)b->terminal_metrics.snapshot_deferred,
    (unsigned long long)live_image_terminals,(unsigned long long)live_image_resources,(unsigned long long)live_image_seen,
    (unsigned long long)b->shell_metrics.background_surface_redraws, (unsigned long long)live_exited);
  fflush(b->metrics);
  if(b->interactive && (!b->live || !b->screenshots)) { b->frame += 1; return; }
  B32 phase_checkpoint = b->frame%b->phase_frames == b->phase_frames-1;
  if(b->live)
  {
    B32 drained = live_final_count == b->count && b->terminal_metrics.deferred == 0 &&
                  b->shell_metrics.surface_deferred == 0 && b->terminal_metrics.snapshot_deferred == 0 &&
                  b->terminal_metrics.updates == 0 && b->terminal_metrics.rebuilds == 0 && b->shell_metrics.surface_admissions == 0;
    // A final update can leave the app idle before the capture gets a
    // drawable. Only the screenshot run requests extra presentation ticks.
    drained = drained && ws->render_ready;
#if WH_PRISM_PAGES
    if(drained && getenv("WH_BENCH_LIVE_PAGES"))
    {
      UIShell_SidebarState *s = uishell_sidebar_init(ws);
      drained = s->page_draw_frame == b->frame && s->page_source >= s->page_dirty_frame;
    }
#endif
    U32 final_phase = b->resize_cycle ? 7 : 6;
    if(drained) { phase = final_phase; }
    else if(live_final_count == b->count && !(b->live_checkpoint_mask & (1u<<final_phase)) &&
            b->drain_requests < 2 + (b->count+3)/4)
    {
      b->drain_requests += 1;
      rd_request_frame();
    }
    phase_checkpoint = !(b->live_checkpoint_mask & (1u << phase)) &&
                       (drained || now_time_us()-b->start_us >= (2*phase+1)*1000000ull);
    if(phase_checkpoint) { b->live_checkpoint_mask |= 1u << phase; }
  }
  if(b->screenshots && (phase_checkpoint || (!b->live && (b->frame == 31 || b->frame == 33 || b->frame == 37))))
  {
    for(U32 n=0; n<1+(peer!=&rd_nil_window_state && phase_checkpoint); n++)
    {
      Temp scratch=scratch_begin(0,0);
      R_Readback rb=uishell_overview_benchmark_readback(scratch.arena, n ? peer : ws);
      if(rb.format != R_Tex2DFormat_BGRA8 || rb.data.size != (U64)rb.size.x*rb.size.y*4)
      { fprintf(stderr,"benchmark checkpoint readback failed\n"); abort_self(2); }
      U64 count=(U64)rb.size.x*rb.size.y;
      U8 *rgb=push_array_no_zero(scratch.arena,U8,count*3);
      for(U64 i=0;i<count;i++) { rgb[3*i]=rb.data.str[4*i+2]; rgb[3*i+1]=rb.data.str[4*i+1]; rgb[3*i+2]=rb.data.str[4*i]; }
      String8List output={0};
      str8_list_push(scratch.arena,&output,push_str8f(scratch.arena,"P6\n%i %i\n255\n",rb.size.x,rb.size.y));
      str8_list_push(scratch.arena,&output,str8(rgb,count*3));
      String8 path = phase_checkpoint ? push_str8f(scratch.arena,"%S/%sphase-%u.ppm",b->directory,n ? "peer-" : "",phase) :
                                       push_str8f(scratch.arena,"%S/frame-%u.ppm",b->directory,b->frame);
      if(!write_data_list_to_file_path(path,output))
      { fprintf(stderr,"benchmark checkpoint write failed\n"); abort_self(2); }
      scratch_end(scratch);
    }
  }
  b->frame++;
  if(!b->interactive && b->frame==8*b->phase_frames)
  {
    fclose(b->metrics); b->metrics=0;
#if WH_PRISM_PAGES
    // The last loan can still be crossing the GPU when the scripted
    // interval ends. This wait is outside all frame measurements.
    extern U32 wh_pages_finish_captures(void);
    if(!wh_pages_finish_captures())
    {
      fprintf(stderr,"unwritten Prism capture at replay shutdown\n");
      abort_self(2);
    }
#endif
    // All terminal data is in-process fixture storage; there are no child sessions.
    abort_self(0);
  }
}
