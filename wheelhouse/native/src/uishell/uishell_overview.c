// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// A window's overview (docs/design/overview-scene.md): every workspace the
// sidebar shows live is a tile of one scene, and the workspace region is a
// camera on it. The core holds the scene and flies the camera
// (wheelhouse_overview_*); this feeds it the window's current workspace and
// region each frame, draws through the camera whenever the workspace isn't
// open and still, and passes on the user's moves.
//
// ws->workspace_zoom_open stays the overview toggle the rest of the shell
// flips (the chrome button, the tool strip, diagnostics): a change to it
// since the last frame opens or closes the overview; otherwise it follows
// the core's mode, which a switch, a pick or going back also change.

typedef struct UIShell_Overview UIShell_Overview;
struct UIShell_Overview
{
  UIShell_SidebarState *state;
  WheelhouseOverviewFrame *frame;
  Rng2F32 region;
  B32 inspector, catalog;
#if WH_PRISM
  F32 footer_reserved;
  WheelhousePresentationStyle style;
  WheelhousePanel *panels;
  U8 *panel_previews;
  WheelhouseProjection projection;
  WheelhouseChartMesh chart_mesh;
  void *chart;
  U32 panel_mode;
  B32 panel_nested;
  F32 panel_aspect, panel_yaw, panel_pitch, panel_zoom;
#endif
  F64 now_ms;
  // Whether the overview moves smoothly (uishell_overview_motion) or cuts.
  B32 motion;
  // Draw the region through the scene, not the current workspace as itself.
  B32 through_scene;
  // A drag or glide past an end, in pixels as drawn: the region's content
  // is shifted by `over`, across only for row `over_group` when a row
  // slides (max_U64 when everything pans). The frame has it drawn in
  // already; this says how far, for the diagnostics.
  Vec2F32 over;
  U64 over_group;
};

// The overview's clock: frame time, at the animation speed setting, so a
// slowed-down flight can be inspected and a replayed one is deterministic.
internal F64
uishell_overview_clock_ms(UIShell_SidebarState *state)
{
  if(state->overview_clock_frame != rd_state->frame_index)
  {
    state->overview_clock_frame = rd_state->frame_index;
    F32 speed = rd_setting_f32_from_name(str8_lit("animation_speed"));
    state->overview_clock_ms += 1000.0*rd_state->frame_dt*(speed > 0 ? speed : 1.f);
  }
  return state->overview_clock_ms;
}

// The overview's view mode, as the user's setting has it: rows unless it
// says grid. Read from the user's settings, where the switch writes it, so
// it needs no window to look from.
internal U32
uishell_overview_view_mode_setting(void)
{
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  String8 value = cfg_node_child_from_string(user, str8_lit("overview_view_mode"))->first->string;
  return str8_match(value, str8_lit("grid"), StringMatchFlag_CaseInsensitive) ? WHEELHOUSE_OVERVIEW_GRID : WHEELHOUSE_OVERVIEW_ROWS;
}

// The sidebar state's overview_view_mode_seen starts zeroed and so says
// rows, which is where the core's overview starts: a rows setting makes
// no call on the first frame, and a grid one does.
StaticAssert(WHEELHOUSE_OVERVIEW_ROWS == 0, uishell_overview_rows_is_zero);

// Write the user's setting; false when there is no user bucket to keep it
// in (nothing may be written under the read-only nil node).
internal B32
uishell_overview_set_view_mode_setting(U32 view_mode)
{
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  if(user == &cfg_nil_node) { return 0; }
  CFG_Node *node = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("overview_view_mode"));
  cfg_node_new_replacef(rd_state->cfg, node, "%s", view_mode == WHEELHOUSE_OVERVIEW_GRID ? "grid" : "rows");
  return 1;
}

// The grid's packing, as the user's setting has it: shelves unless it says
// treemap.
internal U32
uishell_overview_grid_packing_setting(void)
{
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  String8 value = cfg_node_child_from_string(user, str8_lit("overview_grid_packing"))->first->string;
  return str8_match(value, str8_lit("treemap"), StringMatchFlag_CaseInsensitive) ? WHEELHOUSE_OVERVIEW_TREEMAP : WHEELHOUSE_OVERVIEW_SHELVES;
}

// How wide, in points, a grid's tile needs to be to read: the user's
// setting, 160 without one.
internal F64
uishell_overview_readable_width_setting(void)
{
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  String8 value = cfg_node_child_from_string(user, str8_lit("overview_readable_tile_width"))->first->string;
  F64 width = value.size != 0 ? f64_from_str8(value) : 160.0;
  return width > 0 ? width : 0;
}

internal B32
uishell_overview_motion(void)
{
  return (rd_setting_b32_from_name(str8_lit("animations")) &&
          rd_setting_b32_from_name(str8_lit("workspace_animations")) &&
          !wm_reduce_motion());
}

internal void
uishell_overview_refresh(RD_WindowState *ws, UIShell_Overview *o)
{
#if WH_PRISM
  o->panels = 0;
#endif
  if(o->frame != 0) { wheelhouse_overview_frame_free(o->frame); }
  o->frame = wheelhouse_overview_frame(o->state->core, o->now_ms, 0);
  WheelhouseOverviewFrame *f = o->frame;
  // An overview with nothing in it closes.
  if(f != 0 && f->mode != WHEELHOUSE_OVERVIEW_WORKSPACE && f->cluster_count == 0)
  {
    wheelhouse_overview_close(o->state->core, o->now_ms, 0);
    wheelhouse_overview_frame_free(f);
    f = o->frame = wheelhouse_overview_frame(o->state->core, o->now_ms, 0);
  }
  // At rest on its workspace the region draws it as itself, whether or not
  // the sidebar shows it.
  o->through_scene = (f != 0 && f->has_view && !f->settled &&
                      (f->mode != WHEELHOUSE_OVERVIEW_WORKSPACE || f->flying));
  if(f != 0)
  {
    ws->workspace_zoom_open = (f->mode != WHEELHOUSE_OVERVIEW_WORKSPACE);
    if(f->flying) { rd_request_frame(); }
  }
  if(!ws->workspace_zoom_open)
  {
    o->state->overview_cursor.active=0;
#if WH_PRISM
    o->state->mark_request_size=0;
#endif
  }
  o->state->overview_toggle_seen = !!ws->workspace_zoom_open;
  o->state->overview_flying = (f != 0 && f->flying);
  // The stretch in pixels: a row moves with its slide; the content moves
  // against the camera.
  o->over = v2f32(0, 0);
  o->over_group = max_U64;
  if(f != 0 && f->has_view && (f->stretch_x != 0 || f->stretch_y != 0))
  {
    Vec2F32 dim = dim_2f32(o->region);
    F64 px_x = dim.x/Max(1e-9, f->view.x1 - f->view.x0), px_y = dim.y/Max(1e-9, f->view.y1 - f->view.y0);
    B32 row = (f->stretch_group != WHEELHOUSE_NONE);
    o->over_group = row ? (U64)f->stretch_group : max_U64;
    o->over = v2f32((F32)((row ? 1 : -1)*f->stretch_x*px_x), (F32)(-f->stretch_y*px_y));
  }
}

#if WH_PRISM
// All windows read the same user configuration on the UI thread.
global U64 wh_saved_book_revision;
#endif

// `motion` is uishell_overview_motion(), read in the window's frame.
internal UIShell_Overview
uishell_overview_begin(RD_WindowState *ws, CFG_Node *current, Rng2F32 region, B32 motion)
{
  UIShell_Overview o = {0};
  o.region = region;
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  if(state->core == 0) { return o; }
  o.state = state;
  o.now_ms = uishell_overview_clock_ms(state);
  o.motion = motion;
  WheelhouseWorkspaceId id = {0};
  if(current != &cfg_nil_node) { id = uishell_sidebar_workspace(uishell_workspace_id_from_cfg(current)); }
#if WH_PRISM
  if(state->chart && (!ws->workspace_zoom_open || state->lens_mode!=2)) {wh_chart_close(state);}
  if(!state->adjust_init && getenv("WHEELHOUSE_PRISM_SURFACE") && state->prism_requested)
  {
    state->adjust_init=1;
    state->book_revision=wh_saved_book_revision;
    state->adjust_open=getenv("WH_OVERVIEW_ADJUST")!=0;
    CFG_Node *user=cfg_node_child_from_string(cfg_node_root(),str8_lit("user"));
    char *documents=getenv("WH_PRESENTATIONS");
    String8 saved=cfg_node_child_from_string(user,str8_lit("overview_documents"))->first->string;
    if(documents || saved.size)
    {
      String8 source=saved.size ? saved : str8_cstring(documents);
      state->book_active=wheelhouse_presentation_edit(state->core,WHEELHOUSE_PRESENTATION_LOAD,0,0,uishell_sidebar_text(source),o.now_ms,0);
      if(!state->book_active){fprintf(stderr,"Invalid Wheelhouse presentation document\n");}
    }
    String8 value=cfg_node_child_from_string(user,str8_lit("overview_presentation"))->first->string;
    U64 preset=value.size && value.size<=3 && str8_is_integer(value,10) ? u64_from_str8(value,10) : 2;
    if(preset>333 || preset%10>2 || (preset/10)%10>3){preset=2;}
    state->adjust_outer=preset/100;state->adjust_inner=(preset/10)%10;state->adjust_detail=preset%10;
    wheelhouse_overview_present(state->core,state->adjust_outer,state->adjust_inner,state->adjust_detail,o.now_ms,0);
  }
  B32 had_edit=state->book_pending!=0;
  if(had_edit)
  {
    U32 op=state->book_pending;
    state->book_pending=0;
    B32 saving=op==WHEELHOUSE_PRESENTATION_UPDATE || op==WHEELHOUSE_PRESENTATION_COPY;
    CFG_Node *user=saving ? cfg_node_child_from_string(cfg_node_root(),str8_lit("user")) : &cfg_nil_node;
    WheelhouseText latest={0};
    if(saving){latest=uishell_sidebar_text(cfg_node_child_from_string(user,str8_lit("overview_documents"))->first->string);}
    B32 applied=wheelhouse_presentation_edit(state->core,op,state->book_row,state->book_local,latest,o.now_ms,0);
    if(applied && (op==WHEELHOUSE_PRESENTATION_SELECT || op==WHEELHOUSE_PRESENTATION_NEXT ||
                   op==WHEELHOUSE_PRESENTATION_PREV || op==WHEELHOUSE_PRESENTATION_RESUME ||
                   op==WHEELHOUSE_PRESENTATION_WORKSPACES))
    {
      state->book_workspace=op==WHEELHOUSE_PRESENTATION_WORKSPACES;
      if(state->book_workspace){uishell_overview_set_view_mode_setting((U32)state->book_row);}
      state->book_first=0;
      state->adjust_pinned=0;
      wheelhouse_spatial_reset(state->core);
      state->lens_init=0;
    }
    if(applied && (op==WHEELHOUSE_PRESENTATION_FIELD || op==WHEELHOUSE_PRESENTATION_EARLIER ||
                   op==WHEELHOUSE_PRESENTATION_REMOVE || op==WHEELHOUSE_PRESENTATION_REVERT))
    {state->adjust_pinned=0;}
    if(applied && saving)
    {
      WheelhouseText book=wheelhouse_presentation_json(state->core);
      if(user!=&cfg_nil_node)
      {
        cfg_node_new_replace(rd_state->cfg,cfg_node_child_from_string_or_alloc(rd_state->cfg,user,str8_lit("overview_documents")),str8((U8 *)book.data,book.len));
        state->book_revision=++wh_saved_book_revision;
        state->book_deferred=0;
        rd_request_frame();
      }
    }
    if(state->prism_trace){fprintf(stderr,"Presentation op=%u row=%llu applied=%d\n",op,(unsigned long long)state->book_row,applied);}
  }
  // Consume queued edits against the catalogue that displayed them. A dirty
  // draft waits for the next local edit, including revert, before retrying.
  if(state->book_active && !state->book_workspace &&
     (state->book_revision!=wh_saved_book_revision || (state->book_deferred && had_edit)))
  {
    CFG_Node *user=cfg_node_child_from_string(cfg_node_root(),str8_lit("user"));
    String8 saved=cfg_node_child_from_string(user,str8_lit("overview_documents"))->first->string;
    WheelhousePresentationRow row={0};
    state->book_revision=wh_saved_book_revision;
    state->book_deferred=wheelhouse_presentation_row(state->core,max_U64,0,&row) && row.edited;
    if(!state->book_deferred && saved.size &&
       wheelhouse_presentation_edit(state->core,WHEELHOUSE_PRESENTATION_FOLLOW,0,0,uishell_sidebar_text(saved),o.now_ms,0))
    {
      if(state->prism_trace && wheelhouse_presentation_row(state->core,max_U64,0,&row))
      {fprintf(stderr,"Presentation followed revision=%llu levels=%llu\n",(unsigned long long)state->book_revision,(unsigned long long)row.count);}
    }
  }
  o.catalog=ws->workspace_zoom_open && state->book_active && wheelhouse_presentation_style(state->core,&o.style);

  o.inspector=ws->workspace_zoom_open && state->adjust_open && dim_2f32(region).x>=(o.catalog ? 300 : 720) && dim_2f32(region).y>=(o.catalog ? 535 : 555);
  if(o.inspector && !o.catalog) {region.x1-=280; o.region=region;}
#endif
  Vec2F32 dim = dim_2f32(region);
  wheelhouse_overview_update(state->core, id, dim.y > 0 ? dim.x/dim.y : 0, o.now_ms, motion, 0);
  U32 view_mode = uishell_overview_view_mode_setting();
#if WH_PRISM
  // The document path uses the core's free camera even when its layout is Rows.
  if(o.catalog && !state->book_workspace){view_mode=WHEELHOUSE_OVERVIEW_GRID;}
#endif
  if(view_mode != state->overview_view_mode_seen)
  {
    state->overview_view_mode_seen = view_mode;
    wheelhouse_overview_set_view_mode(state->core, view_mode, o.now_ms, 0);
  }
  // Both widths in points: the setting is, and moving to a display of
  // another scale changes neither.
  F32 scale = wm_layout_scale_from_window(ws->os);
  F64 region_pt = dim.x/(scale > 0 ? scale : 1.f);
  wheelhouse_overview_set_grid(state->core, uishell_overview_grid_packing_setting(), uishell_overview_readable_width_setting(), region_pt, o.now_ms, 0);
  if(!!ws->workspace_zoom_open != state->overview_toggle_seen)
  {
    if(ws->workspace_zoom_open) { wheelhouse_overview_open(state->core, o.now_ms, 0); }
    else                        { wheelhouse_overview_close(state->core, o.now_ms, 0); }
  }
  uishell_overview_refresh(ws, &o);
  return o;
}

internal void
uishell_overview_end(UIShell_Overview *o)
{
  if(o->frame != 0) { wheelhouse_overview_frame_free(o->frame); }
  o->frame = 0;
}

#if WH_PRISM
internal B32
wh_world_find(UIShell_SidebarState *s,U64 id,WheelhouseCaption *out)
{
  return id && wheelhouse_presentation_find_caption(s->core,id,out);
}

internal void
wh_world_moved(UIShell_SidebarState *s,U64 branch,U64 previous)
{
  if(uishell_overview_benchmark.enabled && s->prism && getenv("WH_PRISM_SOURCE"))
  {
    extern void wh_prism_source_move(U64 target,U64 previous,U64 branch);
    wh_prism_source_move(s->world_pose.target,previous,branch);
  }
  if(s->prism_trace){fprintf(stderr,"World branch=%llu previous=%llu\n",branch,previous);}
  rd_request_frame();
}

internal B32
wh_world_up(UIShell_SidebarState *s)
{
  if(!wheelhouse_spatial_up(s->core,&s->world_pose)){return 0;}
  wh_world_moved(s,s->world_pose.branch,s->world_pose.previous);
  return 1;
}
#endif

// Escape: back one level, from a group to the overview, from the overview
// to the current workspace.
internal void
uishell_overview_back(RD_WindowState *ws)
{
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  if(state->core == 0) { ws->workspace_zoom_open = 0; return; }
#if WH_PRISM
  if(!state->book_menu && !state->adjust_open && wh_world_up(state)){return;}
  if(state->book_menu || (state->book_active && state->adjust_open))
  {
    if(state->book_menu){state->book_menu=0;}
    else if(state->adjust_pinned){state->adjust_pinned=0;}
    else{state->adjust_open=0;}
    rd_request_frame();
    return;
  }
#endif
  UIShell_Overview o = {.state=state, .now_ms=uishell_overview_clock_ms(state)};
  wheelhouse_overview_back(state->core, o.now_ms, 0);
  uishell_overview_refresh(ws, &o);
  uishell_overview_end(&o);
  rd_request_frame();
}

// A scene rectangle in the region, relative to its top left.
internal Rng2F32
uishell_overview_rect(UIShell_Overview *o, WheelhouseOverviewRect r)
{
  WheelhouseOverviewRect v = o->frame->view;
  Vec2F32 dim = dim_2f32(o->region);
  F64 sx = dim.x/(v.x1 - v.x0);
  F64 sy = dim.y/(v.y1 - v.y0);
  return r2f32p((F32)((r.x0 - v.x0)*sx), (F32)((r.y0 - v.y0)*sy), (F32)((r.x1 - v.x0)*sx), (F32)((r.y1 - v.y0)*sy));
}

#if WH_PRISM
internal B32 wh_spatial_visible(UIShell_Overview *o, const WheelhouseOverviewTile *tile);
#endif

// Fitting a wide strip can expose every sibling in the camera frustum.
// Presentation drill-down scopes the scene and its hit targets together.
internal B32
wh_group_visible(UIShell_Overview *o,U64 group)
{
#if WH_PRISM
  WheelhouseOverviewFrame *f=o->frame;
  return !o->catalog || o->state->book_workspace || f->mode!=WHEELHOUSE_OVERVIEW_GROUP ||
         f->group>=f->group_count || group==f->group;
#else
  return 1;
#endif
}

// Whether a tile, with its label, is in the region: the scene draws only
// those. The label is under the tile, so it matters only at the top edge:
// a tile scrolled off the top still shows while its label does.
internal B32
uishell_overview_tile_in_view(UIShell_Overview *o, const WheelhouseOverviewTile *tile)
{
  if(!wh_group_visible(o,tile->group)){return 0;}
  Vec2F32 dim = dim_2f32(o->region);
  Rng2F32 rect = uishell_overview_rect(o, tile->rect);
  Rng2F32 label = uishell_overview_rect(o, tile->label);
  return !(rect.x1 < 0 || rect.x0 > dim.x || label.y1 < 0 || rect.y0 > dim.y);
}

// Whether the region shows a workspace this frame, so it needs building:
// the current one always (it has the keyboard, also mid-flight), and
// through the scene those drawn as live previews the camera sees. The
// others, cards and chips among them, wait, however many the window has.
internal B32
uishell_overview_shows(UIShell_Overview *o, CFG_Node *current, CFG_ID cfg_id)
{
  if(cfg_id == current->id) { return 1; }
  WheelhouseOverviewFrame *f = o->frame;
  // Defensive: at rest the camera fits the current tile, so no other tile
  // is in view anyway; this keeps it so without the geometry's say.
  if(f == 0 || !o->through_scene) { return 0; }
  for(U64 i = 0; i < f->tile_count; i++)
  {
    // Demand belongs to a workspace. Any visible occurrence can request it.
    const WheelhouseOverviewTile *tile = &f->tiles[i];
    if(tile->view != WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW ||
       uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(tile->workspace_id)) != cfg_id) { continue; }
#if WH_PRISM
    if(o->state->lens_mode && (f->mode == WHEELHOUSE_OVERVIEW_OVERVIEW ||
                                (f->mode == WHEELHOUSE_OVERVIEW_GROUP && o->state->nested_globe)))
    {
      if(wh_spatial_visible(o, tile)) { return 1; }
      continue;
    }
#endif
    if(uishell_overview_tile_in_view(o, tile)) { return 1; }
  }
  return 0;
}

// What the user did to the overview this frame. It changes the overview
// only once the region is drawn: the frame's text is borrowed from the
// overview, and a change frees it under the tiles still to draw.
typedef struct UIShell_OverviewMove UIShell_OverviewMove;
struct UIShell_OverviewMove
{
  B32 slides;
  U64 slide_group;
  F64 slide_by;
  B32 pans;
  F64 pan_dx;
  F64 pan_dy;
  B32 zooms;
  U64 zoom_group;
  B32 activates;
  U64 activate_item;
  CFG_ID keyboard_workspace;
  String8 requested_mark;
  B32 sets_view_mode;
  U32 view_mode;
  B32 backs;
  B32 up;
  // A press, its drag and its release, for the core to follow.
  B32 grabs;
  U64 grab_group;
  B32 drags;
  F64 drag_dx;
  F64 drag_dy;
  B32 releases;
  // A grid zoomed by hand, by `scale` about `scale_at` (shares of the
  // region), and the Fit all toggle.
  B32 scales;
  F64 scale;
  Vec2F32 scale_at;
  B32 fits_all;
};

// How far a pinch or a Cmd+scroll zooms: a pinch by its own growth, a
// scroll by about an eighth a wheel notch, in as it scrolls up.
internal F64
uishell_overview_scale_from_event(UI_Event *evt)
{
  // Within e^±4 an event, past any grid's zoom range, so a wild delta can't
  // overflow.
  if(evt->kind == UI_EventKind_Magnify) { return exp(Clamp(-4.0, evt->delta_2f32.x, 4.0)); }
  F32 d = evt->delta_2f32.y;
  if(!evt->scroll_is_precise)
  {
    // As boxes take a wheel: notches of 30, at least one.
    F32 notches = (F32)(S32)(d/30.f);
    if(notches == 0 && d != 0) { notches = d > 0 ? 1.f : -1.f; }
    d = notches*30.f;
  }
  return exp(Clamp(-4.0, -d*0.004, 4.0));
}

// Whether the overview is taller than the region, so it pans down, or (on
// Axis2_X) a grid wider than it, so it pans across; rows slide instead.
internal B32
uishell_overview_pans(WheelhouseOverviewFrame *f, Axis2 axis)
{
  if(f->mode != WHEELHOUSE_OVERVIEW_OVERVIEW) { return 0; }
  if(axis == Axis2_X && f->view_mode != WHEELHOUSE_OVERVIEW_GRID) { return 0; }
  return (axis == Axis2_X ? (f->bounds.x0 < f->view.x0 - 1e-6 || f->bounds.x1 > f->view.x1 + 1e-6)
                          : (f->bounds.y0 < f->view.y0 - 1e-6 || f->bounds.y1 > f->view.y1 + 1e-6));
}

// Scene units a pixel of the region, across or down.
internal F64
uishell_overview_units(UIShell_Overview *o, Axis2 axis)
{
  WheelhouseOverviewFrame *f = o->frame;
  Vec2F32 dim = dim_2f32(o->region);
  return axis == Axis2_X ? (f->view.x1 - f->view.x0)/Max(1.f, dim.x) : (f->view.y1 - f->view.y0)/Max(1.f, dim.y);
}

// Pressing the overview catches whatever glides or springs back there, and
// a press that moves past half a line drags: the core slides a row or pans,
// following the mouse and stretching past the ends, and glides on once let
// go of. A press short of a drag is still a click. `group` is the row under
// the press, or none (f->group_count) between rows.
internal void
uishell_overview_drag(UIShell_Overview *o, UI_Signal sig, U64 group, UIShell_OverviewMove *move)
{
  UIShell_SidebarState *state = o->state;
  if(ui_pressed(sig))
  {
    state->overview_dragged = 0;
    state->overview_caught = 0;
    move->grabs = 1;
    move->grab_group = group < o->frame->group_count ? group : WHEELHOUSE_NONE;
  }
  if(ui_dragging(sig))
  {
    Vec2F32 d = ui_drag_delta();
    if(Max(abs_f32(d.x), abs_f32(d.y)) >= ui_top_font_size()*0.5f) { state->overview_dragged = 1; }
    if(state->overview_dragged)
    {
      Vec2F32 dim = dim_2f32(o->region);
      move->drags = 1;
      move->drag_dx = d.x/Max(1.f, dim.x);
      move->drag_dy = d.y/Max(1.f, dim.y);
    }
  }
  if(ui_released(sig)) { move->releases = 1; }
}

internal String8
uishell_overview_text(Arena *arena, WheelhouseText text)
{
  return push_str8_copy(arena, str8((U8 *)text.data, text.len));
}

internal B32
uishell_overview_activate_item(UIShell_SidebarState *state, UIShell_ControlledSplit *split, U64 item, F64 now_ms)
{
  char *error = 0;
  B32 ok = wheelhouse_overview_activate(state->core, item, now_ms, &error);
  if(error != 0) { uishell_sidebar_result(state, 0, error); }
  else if(ok)    { uishell_sidebar_effects(state, split); }
  uishell_sidebar_refresh(state);
  return ok;
}

typedef struct UIShell_OverviewMarks
{
  WheelhouseOverviewRect *rects;
  WheelhouseOverviewCursor *keys;
  UI_Annotation **annotations;
  U64 count;
  B32 accepted, pending;
} UIShell_OverviewMarks;

#if WH_PRISM
internal UIShell_OverviewMarks
wh_marks(Arena *a,U64 capacity)
{
  UIShell_OverviewMarks m={0};
  m.rects=push_array_no_zero(a,WheelhouseOverviewRect,capacity);
  if(uishell_placement_annotating){m.annotations=push_array(a,UI_Annotation *,capacity);}
  m.keys=push_array_no_zero(a,WheelhouseOverviewCursor,capacity);
  return m;
}

internal String8
wh_mark_key(WheelhouseOverviewCursor key)
{
  return push_str8f(ui_build_arena(),"%I64u.%I64u.%I64u",key.group,key.cluster,key.item);
}

internal void
wh_mark(UIShell_OverviewMarks *m,Vec2F32 size,Rng2F32 box,U64 group,U64 cluster,U64 item,
        RD_WindowState *ws,UI_Box *button,String8 title)
{
  m->keys[m->count]=(WheelhouseOverviewCursor){group,cluster,item,1};
  if(m->annotations && !ui_box_is_nil(button))
  {
    WheelhouseIngressPlacementNode *node=uishell_placement_node(WHEELHOUSE_PLACEMENT_MARK,0,uishell_placement_window_id(ws));
    node->id.view.key=uishell_placement_text(wh_mark_key(m->keys[m->count]));
    node->name=uishell_placement_copy(title);
    uishell_placement_annotate(button,node,0);
    m->annotations[m->count]=button->annotation;
  }
  m->rects[m->count++]=(WheelhouseOverviewRect){Max(0,box.x0/size.x),Max(0,box.y0/size.y),
                                                Min(1,box.x1/size.x),Min(1,box.y1/size.y)};
}
#endif

// The overview owns ordinary navigation only while its canvas is available.
// Retain an occurrence key across draws, never an index into a borrowed frame.
internal U64
uishell_overview_keyboard(RD_WindowState *ws, UIShell_Overview *o, UIShell_OverviewMove *move,
                          WheelhouseOverviewRect *projected, UIShell_OverviewMarks *marks)
{
  UIShell_SidebarState *state = o->state;
  WheelhouseOverviewCursor *cursor = &state->overview_cursor;
  WheelhouseOverviewFrame *f = o->frame;
  Vec2F32 size = dim_2f32(o->region);
  U64 count=marks ? marks->count : f->tile_count;
  if((!count && !(marks && marks->pending)) || size.x<=0 || size.y<=0 || f->mode==WHEELHOUSE_OVERVIEW_WORKSPACE ||
     ws->query_is_active || ws->menu_bar_focused || rd_state->popup_active || ui_any_ctx_menu_is_open() ||
     state->rename_node || state->make_key || state->confirm_delete
#if WH_PRISM
     || o->inspector || state->book_menu
#endif
    )
  {
    cursor->active = 0;
    return max_U64;
  }
  WheelhouseOverviewRect *targets = marks ? marks->rects : projected;
  U64 index = max_U64;
#if WH_PRISM
  if(marks && move->requested_mark.size)
  {
    for(U64 i=0;i<count;i++)
    {
      WheelhouseOverviewRect r=targets[i];
      if(r.x0<r.x1 && r.y0<r.y1 && str8_match(wh_mark_key(marks->keys[i]),move->requested_mark,0))
      {
        marks->accepted=1;
        cursor->active=0;
        return i;
      }
    }
  }
#endif
  // Avoid a target pass on idle frames until a keyboard cursor is visible.
  UI_Event *event = 0;
  for(;;)
  {
    B32 last = !ui_next_event(&event);
    S32 dx=0,dy=0;
    B32 accept=0;
    if(!last)
    {
      if(event->kind==UI_EventKind_Press && event->key==WM_Key_LeftMouseButton)
      { cursor->active=0; return max_U64; }
      if(event->modifiers || (event->flags & UI_EventFlag_KeepMark)) { continue; }
      if(event->kind==UI_EventKind_Navigate && event->delta_unit==UI_EventDeltaUnit_Char)
      { dx=event->delta_2s32.x; dy=event->delta_2s32.y; }
      else if(event->kind==UI_EventKind_Press)
      {
        dx=(event->key==WM_Key_Right)-(event->key==WM_Key_Left);
        dy=(event->key==WM_Key_Down)-(event->key==WM_Key_Up);
        accept=event->slot==UI_EventActionSlot_Accept || event->key==WM_Key_Return;
      }
      if(!dx && !dy && !(accept && cursor->active)) { continue; }
    }
    else if(!cursor->active) { return max_U64; }
    if(!count)
    {
      // No interactive projection yet. Never replay input on a later frame.
      if(last){return max_U64;}
      ui_eat_event(event);
      continue;
    }
    if(!targets)
    {
      targets=push_array(ui_build_arena(),WheelhouseOverviewRect,f->tile_count);
      for(U64 i=0;i<f->tile_count;i++)
      {
        if(!wh_group_visible(o,f->tiles[i].group)) {continue;}
        Rng2F32 r=uishell_overview_rect(o,f->tiles[i].rect);
        targets[i]=(WheelhouseOverviewRect){Max(0,r.x0/size.x),Max(0,r.y0/size.y),Min(1,r.x1/size.x),Min(1,r.y1/size.y)};
      }
    }
    index=marks ? wheelhouse_overview_mark_focus(marks->keys,targets,count,cursor,size.x/size.y,dx,dy)
                : wheelhouse_overview_focus(f,targets,count,cursor,size.x/size.y,dx,dy);
    if(last || index>=count) {break;}
    ui_eat_event(event);
    rd_request_frame();
#if WH_PRISM
    if(state->prism_trace && marks)
      fprintf(stderr,"Overview mark dx=%d dy=%d accept=%d group=%llu cluster=%llu item=%llu\n",dx,dy,accept,
              (unsigned long long)cursor->group,(unsigned long long)cursor->cluster,(unsigned long long)cursor->item);
    else if(state->prism_trace)
      fprintf(stderr,"Overview key dx=%d dy=%d accept=%d item=%llu index=%llu\n",dx,dy,accept,
              (unsigned long long)cursor->item,(unsigned long long)index);
#endif
    if(accept)
    {
      if(marks)
      {
        marks->accepted=1;
        cursor->active=0;
        return index;
      }
      move->activates=1;
      move->activate_item=cursor->item;
      move->keyboard_workspace=uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(f->tiles[index].workspace_id));
      cursor->active=0;
      return max_U64;
    }
  }
  if(index<count)
  {
    if(marks && marks->annotations && marks->annotations[index])
    {marks->annotations[index]->flags|=UI_AnnotationFlag_Focused;}
    WheelhouseOverviewRect r=targets[index];
    Rng2F32 rect=r2f32p(r.x0*size.x,r.y0*size.y,r.x1*size.x,r.y1*size.y);
    for(U32 i=0;i<2;i++)
    {
      ui_set_next_rect(pad_2f32(rect,2+i));
      ui_set_next_border_color(ui_color_from_name(str8_lit("text")));
      ui_build_box_from_key(UI_BoxFlag_DrawBorder,ui_key_zero());
    }
  }
  return index;
}

// The region drawn through the scene: cluster washes, group headings, a
// summary for each closed cluster and the tiles, each drawn as its Item
// View (a live preview of its workspace's surface, a card or a chip), and
// the controls. Clicking a tile runs its item's action, as its sidebar row
// does; a closed cluster's summary, like a heading, fits its group.
// Fitting a group and backing out of one are flights; scrolling pans the
// overview or slides a row, as dragging a row does. Input waits for the
// overview: a switch's flight is only drawn.
#if WH_PRISM
#include "uishell/uishell_prism.c"
internal void wh_pick_group(UIShell_SidebarState *s,U64 id);
#include "uishell/uishell_spatial.c"
#include "uishell/uishell_adjust.c"
#include "uishell/uishell_world.c"
#endif

internal void
uishell_overview_ui(RD_WindowState *ws, UIShell_Overview *o, UIShell_ControlledSplit *split, CFG_Node *current)
{
  WheelhouseOverviewFrame *f = o->frame;
#if WH_PRISM
  String8 request=str8(o->state->mark_request,o->state->mark_request_size);
  o->state->mark_request_size=0;
#endif
  if(f == 0 || !o->through_scene) { return; }
  Temp scratch = scratch_begin(0, 0);
  B32 spatial = 0;
  B32 interactive = (f->mode != WHEELHOUSE_OVERVIEW_WORKSPACE);
  // Fitting a group leaves the overview's own mode, so no grid zooms then.
  B32 zoomable = (interactive && f->zoomable);
  B32 moved = 0;
  UIShell_OverviewMove move = {0};
#if WH_PRISM
  move.requested_mark=request;
#endif
  Vec2F32 dim = dim_2f32(o->region);
  Rng2F32 visible = r2f32p(0, 0, dim.x, dim.y);
  F32 label_alpha = 1.f;
  const WheelhouseOverviewTile *tiles = f->tiles;
  const WheelhouseOverviewGroup *groups = f->groups;
  const WheelhouseOverviewRegion *regions = f->regions;
  const WheelhouseOverviewCluster *clusters = f->clusters;
  // Titles fade as the camera closes on one tile, and are gone by the time
  // it fills the region.
  for(U64 i = 0; i < f->tile_count; i++)
  {
    if(tiles[i].current)
    {
      F32 fill = dim_2f32(uishell_overview_rect(o, tiles[i].rect)).y/Max(1.f, dim.y);
      label_alpha = 1.f - Clamp(0.f, (fill - 0.5f)/0.4f, 1.f);
    }
  }

#if WH_PRISM
  // Shell drawing visits siblings last to first. Build the overlay first
  // so its controls also claim input before the scene beneath it.
  if(interactive && o->catalog){wh_presentations_overlay(o,&move);}
  else if(interactive && o->inspector){wh_adjust_panel(o);}
#endif
  ui_set_next_rect(o->region);
  UI_Box *scene_box = ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_DrawBackground|
                                                (interactive ? UI_BoxFlag_Clickable|UI_BoxFlag_Scroll|UI_BoxFlag_ScrollPrecise : 0),
                                                "###workspace_overview");
  UI_Parent(scene_box)
  {
    //- the overview's controls, in the top right: the view mode switch,
    // Rows and Grid, and beside it back out of a fitted group, or, on a grid,
    // the Fit all toggle. They read input before anything under them and are
    // drawn last, over the scene.
    F32 switch_size = floor_f32(ui_top_font_size()*2.2f);
    F32 switch_margin = floor_f32(ui_top_font_size()*0.6f);
    F32 switch_gap = floor_f32(ui_top_font_size()*0.4f);
    B32 fitted = (f->mode == WHEELHOUSE_OVERVIEW_GROUP);
    U32 switch_modes[2] = {WHEELHOUSE_OVERVIEW_ROWS, WHEELHOUSE_OVERVIEW_GRID};
    UI_Signal switch_sigs[2] = {0};
    Rng2F32 switch_rects[2] = {0};
    UI_Signal side_sig = {0};
    Rng2F32 side_rect = {0};
    for(U64 i = 0; interactive && !o->catalog && i < 2; i++)
    {
      F32 x1 = dim.x - switch_margin - (1 - i)*switch_size;
      switch_rects[i] = r2f32p(x1 - switch_size, switch_margin, x1, switch_margin + switch_size);
      ui_set_next_rect(switch_rects[i]);
      UI_Box *hit = ui_build_box_from_stringf(UI_BoxFlag_Clickable, "###overview_view_mode_%I64u", i);
      switch_sigs[i] = ui_signal_from_box(hit);
      uishell_tool_strip_tooltip(switch_sigs[i], i == 0 ? str8_lit("Rows") : str8_lit("Grid"));
      if(ui_clicked(switch_sigs[i]) && f->view_mode != switch_modes[i])
      {
        move.sets_view_mode = 1;
        move.view_mode = switch_modes[i];
      }
    }
    if(!o->catalog && ((interactive && fitted) || zoomable))
    {
      F32 x1 = switch_rects[0].x0 - switch_gap;
      side_rect = r2f32p(x1 - switch_size, switch_margin, x1, switch_margin + switch_size);
      ui_set_next_rect(side_rect);
      UI_Box *hit = ui_build_box_from_stringf(UI_BoxFlag_Clickable, fitted ? "###overview_back" : "###overview_fit_all");
      side_sig = ui_signal_from_box(hit);
      uishell_tool_strip_tooltip(side_sig, fitted ? str8_lit("All groups (Esc)") : str8_lit("Fit all"));
      if(ui_clicked(side_sig) && fitted) { move.backs = 1; }
      if(ui_clicked(side_sig) && !fitted) { move.fits_all = 1; }
    }
    B32 side = (side_rect.x1 > side_rect.x0);

#if WH_PRISM
    if(interactive && !o->catalog && o->state->adjust_init && !o->inspector && dim.x>=720 && dim.y>=555 &&
       wh_adjust_cell(10,7,82,str8_lit("Adjust"),0,0))
    {o->state->adjust_open=1;rd_request_frame();}
    B32 summary=0, world_pending=0;
    if(o->catalog && interactive)
    {
      if(!o->state->book_workspace)
      {
        U32 world=wh_world_mode(o);
        if(!world){wheelhouse_spatial_reset(o->state->core);}
        if(world)
        {
          summary=wh_world_ui(ws,o,scene_box,&move,world);
          world_pending=o->state->prism_stalled;
        }
        if(!summary)
        {
          U32 lens=wh_document_lens(o,fitted);
          if(!o->state->lens_init || lens!=o->state->lens_mode || fitted!=o->state->nested_globe)
          {
            wh_lens_reset(o->state,lens);
            o->state->nested_globe=fitted;
            o->state->lens_init=1;
            if(lens==2 && fitted){o->state->lens_zoom=1;o->state->lens_pitch=1.1f;}
          }
          spatial=lens!=0;
          if(spatial){wh_lens_frame(o);}
          if(!spatial && !fitted){summary=wh_summary(ws,o,&move);}
        }
      }
      else {o->state->lens_mode=0;}
    }
    else {spatial=interactive && wh_lens_switch(o,(side ? side_rect.x0 : switch_rects[0].x0)-switch_gap);}
    if(!summary && !world_pending){uishell_prism_layer(o, scene_box);}
    if(summary){spatial=1;}
    else if(spatial)
    {
      wh_spatial_ui(ws,o,scene_box,&move);
      if(ui_clicked(switch_sigs[0]) || ui_clicked(switch_sigs[1])) { wh_lens_reset(o->state,0); rd_request_frame(); }
      if(move.fits_all) { wh_lens_reset(o->state,o->state->lens_mode);move.fits_all=0;rd_request_frame(); }
    }
#endif
    if(!spatial)
    {
    U64 focus_index=uishell_overview_keyboard(ws,o,&move,0,0);
    //- rows too long for the region: dragging one, between its tiles or
    // on them, slides it. A row lies under its tiles and takes input after
    // them, so a press on a tile is the tile's.
    UI_Box **rows = push_array(scratch.arena, UI_Box *, f->group_count);
    for(U64 i = 0; interactive && f->view_mode == WHEELHOUSE_OVERVIEW_ROWS && i < f->group_count; i++)
    {
      if(groups[i].slide_min >= 0) { continue; }
      Rng2F32 rect = uishell_overview_rect(o, groups[i].bounds);
      if(rect.x1 < visible.x0 || rect.x0 > visible.x1 || rect.y1 < visible.y0 || rect.y0 > visible.y1) { continue; }
      ui_set_next_rect(rect);
      rows[i] = ui_build_box_from_stringf(UI_BoxFlag_Clickable, "###overview_row_%I64u", i);
    }

    //- clusters: a faint wash behind each, one hover step over the region
    Vec4F32 wash = ui_color_from_name(str8_lit("hover"));
    wash.w *= rd_hover_alpha(wash, ui_color_from_name(str8_lit("background")), RD_HoverBrightnessStep)*label_alpha;
    for(U64 i = 0; i < f->region_count; i++)
    {
      if(!wh_group_visible(o,regions[i].group)){continue;}
      Rng2F32 rect = uishell_overview_rect(o, regions[i].rect);
      if(rect.x1 < visible.x0 || rect.x0 > visible.x1 || rect.y1 < visible.y0 || rect.y0 > visible.y1) { continue; }
      ui_set_next_rect(rect);
      ui_set_next_background_color(wash);
      UI_CornerRadius(f->view_mode == WHEELHOUSE_OVERVIEW_GRID ? 0 : floor_f32(ui_top_font_size()*0.4f))
      {
        ui_build_box_from_stringf(UI_BoxFlag_DrawBackground, "###overview_region_%I64u", i);
      }
    }

    //- group headings: clicking one fits the group
    for(U64 i = 0; i < f->group_count; i++)
    {
      if(!wh_group_visible(o,i)){continue;}
      Rng2F32 rect = uishell_overview_rect(o, groups[i].heading_rect);
      if(rect.x1 < visible.x0 || rect.x0 > visible.x1 || rect.y1 < visible.y0 || rect.y0 > visible.y1) { continue; }
      String8 heading = uishell_overview_text(scratch.arena, groups[i].heading);
      F32 text_w = fnt_dim_from_tag_size_string(ui_top_font(), ui_top_font_size(), 0, 0, heading).x + ui_top_font_size();
      rect.x1 = Min(rect.x1, rect.x0 + text_w);
      ui_set_next_rect(rect);
      B32 selected=0;
#if WH_PRISM
      selected=o->catalog && o->inspector && o->state->adjust_pinned && o->state->adjust_group==groups[i].group_id;
      if(selected){ui_set_next_background_color(uishell_sidebar_selection_fill(1));}
#endif
      UI_Transparency(1.f - label_alpha) UI_TagF(selected ? "" : "weak")
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawText|(selected ? UI_BoxFlag_DrawBackground : 0)|(interactive ? UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects : 0),
                                                "###overview_heading_%I64u", i);
        ui_box_equip_display_string(box, heading);
        if(interactive && ui_clicked(ui_signal_from_box(box)))
        {
#if WH_PRISM
          if(o->catalog && o->inspector){wh_pick_group(o->state,groups[i].group_id);}
          else
#endif
          {move.zooms = 1;move.zoom_group = i;}
        }
      }
    }

#if WH_PRISM
    if(o->state->book_active && interactive && !f->flying)
    {
      WheelhouseCaption cap={0};
      for(U64 i=0;i<wheelhouse_presentation_caption(o->state->core,i,&cap);i++)
      {
        if(!wh_group_visible(o,cap.group)){continue;}
        Rng2F32 rect=uishell_overview_rect(o,cap.rect);
        if(rect.y0<40 || dim_2f32(rect).y<ui_top_font_size()*.76f || rect.y1<0 || rect.y0>dim.y){continue;}
        ui_set_next_rect(rect);
        B32 selected=o->inspector && o->state->adjust_pinned && o->state->adjust_group==cap.id;
        if(selected){ui_set_next_background_color(uishell_sidebar_selection_fill(1));}
        UI_TagF(selected ? "" : "weak") UI_FontSize(Min(ui_top_font_size(),dim_2f32(rect).y*.83f))
        {
          UI_Box *box=ui_build_box_from_stringf(UI_BoxFlag_DrawText|UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects|
                                               (selected ? UI_BoxFlag_DrawBackground : 0),"###level_caption_%I64u",cap.id);
          ui_box_equip_display_string(box,uishell_overview_text(scratch.arena,cap.text));
          if(ui_clicked(ui_signal_from_box(box))){wh_pick_group(o->state,cap.id);}
        }
      }
    }
#endif
    //- closed clusters: a summary over their slots, their label, how many
    // workspaces and how many want attention; clicking one fits its group,
    // where it opens once big enough
    for(U64 i = 0; i < f->cluster_count; i++)
    {
      const WheelhouseOverviewCluster *cluster = &clusters[i];
      if(cluster->open) { continue; }
      if(!wh_group_visible(o,cluster->group)){continue;}
      Rng2F32 rect = uishell_overview_rect(o, cluster->bounds);
      if(rect.x1 < visible.x0 || rect.x0 > visible.x1 || rect.y1 < visible.y0 || rect.y0 > visible.y1) { continue; }
      String8 label = uishell_overview_text(scratch.arena, cluster->label);
      String8 count = push_str8f(scratch.arena, "%I64u", (U64)cluster->count);
      String8 attention = cluster->attention ? push_str8f(scratch.arena, "%I64u need you", (U64)cluster->attention) : str8_zero();
      B32 roomy = dim_2f32(rect).y >= ui_top_font_size()*3.f && dim_2f32(rect).x >= ui_top_font_size()*4.f;
      ui_set_next_rect(rect);
      UI_Box *box = &ui_nil_box;
      UI_CornerRadius(floor_f32(ui_top_font_size()*0.3f)) UI_TagF("tab") UI_TagF("inactive")
      {
        box = ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_Clip|
                                        (interactive ? UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects : 0),
                                        "###overview_summary_%I64x", cluster->cluster_id);
      }
      UI_Parent(box) UI_Transparency(1.f - label_alpha) UI_TextAlignment(UI_TextAlign_Center)
      {
        F32 line = ui_top_font_size()*1.4f;
        F32 top = roomy ? dim_2f32(rect).y/2 - line*1.5f : dim_2f32(rect).y/2 - line/2;
        if(roomy)
        {
          ui_set_next_rect(r2f32p(0, top, dim_2f32(rect).x, top + line));
          UI_TagF("weak") { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###label"), label); }
          top += line;
        }
        ui_set_next_rect(r2f32p(0, top, dim_2f32(rect).x, top + line));
        ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###count"), count);
        if(roomy && attention.size)
        {
          ui_set_next_rect(r2f32p(0, top + line, dim_2f32(rect).x, top + 2*line));
          UI_TagF("bad") { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###attention"), attention); }
        }
      }
      UI_Signal sig = interactive ? ui_signal_from_box(box) : (UI_Signal){0};
      if(interactive) { uishell_overview_drag(o, sig, cluster->group, &move); }
      if(interactive && ui_clicked(sig) && !o->state->overview_dragged && !o->state->overview_caught)
      {
        move.zooms = 1;
        move.zoom_group = cluster->group;
      }
    }

    // Plain workspaces retain their existing interaction keys. A presentation
    // can show the same workspace under several independently moving parents.
#if WH_PRISM
    U64 *cluster_base=0;
    if(o->catalog && !o->state->book_workspace)
    {
      cluster_base=push_array(scratch.arena,U64,f->group_count);
      for(U64 i=0;i<f->cluster_count;i++)
      {
        const WheelhouseOverviewCluster *c=&f->clusters[i];
        if(c->group<f->group_count && c->cluster==0){cluster_base[c->group]=i;}
      }
    }
#endif

    //- tiles, the current one last so it draws over the others it passes
    for(U64 pass = 0; pass < 2; pass++)
    {
      for(U64 i = 0; i < f->tile_count; i++)
      {
        const WheelhouseOverviewTile *tile = &tiles[i];
        if((pass == 1) != (tile->current != 0)) { continue; }
        if(!uishell_overview_tile_in_view(o, tile)) { continue; }
        Rng2F32 rect = uishell_overview_rect(o, tile->rect);
        Rng2F32 label_rect = uishell_overview_rect(o, tile->label);
        CFG_ID cfg_id = uishell_workspace_cfg_id_from_id(uishell_workspace_id_from_core(tile->workspace_id));
        String8 occurrence=str8_zero();
#if WH_PRISM
        if(cluster_base && tile->group<f->group_count)
        {
          U64 index=cluster_base[tile->group]+tile->cluster;
          if(index<f->cluster_count)
          {
            occurrence=push_str8f(scratch.arena,"_%I64u_%I64u",(U64)f->groups[tile->group].group_id,(U64)f->clusters[index].cluster_id);
          }
        }
#endif
        UI_TagF("tab") UI_TagF(tile->current ? "" : "inactive")
        {
          ui_set_next_rect(rect);
          UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|
                                                  (interactive ? UI_BoxFlag_Clickable|UI_BoxFlag_DrawHotEffects : 0),
                                                  "###overview_tile_%I64u%S", cfg_id,occurrence);
          if(uishell_placement_annotating)
          {
            uishell_placement_annotate_tile(box, split->owner_cfg, cfg_node_from_id(cfg_id), uishell_overview_text(scratch.arena, tile->title),
                                            (tile->current ? UI_AnnotationFlag_Selected : 0)|(focus_index==i ? UI_AnnotationFlag_Focused : 0));
          }
          B32 live = (tile->view == WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW);
          if(!live)
          {
            // A card: its title and status; a chip: an attention dot.
            B32 card = (tile->view == WHEELHOUSE_ITEM_VIEW_CARD);
            UI_Parent(box) UI_TextAlignment(UI_TextAlign_Center)
            {
              F32 line = ui_top_font_size()*1.4f;
              F32 mid = dim_2f32(rect).y/2;
              if(card)
              {
                ui_set_next_rect(r2f32p(0, mid - line, dim_2f32(rect).x, mid));
                ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###title"), uishell_overview_text(scratch.arena, tile->title));
                ui_set_next_rect(r2f32p(0, mid, dim_2f32(rect).x, mid + line));
                UI_TagF(tile->attention ? "bad" : "weak")
                {
                  ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###status"), uishell_overview_text(scratch.arena, tile->status));
                }
              }
#if WH_PRISM
              else if(o->catalog && tile->status.len && dim_2f32(rect).x<=56 && mid>6)
              {
                // Below word size keep the subject family and the status legible.
                String8 kind=uishell_overview_text(scratch.arena,tile->kind);
                String8 status=uishell_overview_text(scratch.arena,tile->status);
                String8 mark=str8_match(status,str8_lit("failed"),0) ? str8_lit("!") :
                             str8_match(status,str8_lit("waiting"),0) ? str8_lit("?") :
                             str8_match(status,str8_lit("working"),0) ? str8_lit(">") : str8_lit("-");
                ui_set_next_rect(r2f32p(0,0,dim_2f32(rect).x,2*mid));
                UI_FontSize(Min(ui_top_font_size(),mid)) UI_TagF(tile->attention ? "bad" : "weak")
                  ui_labelf("%S %S",str8_prefix(kind,Min(kind.size,1)),mark);
              }
              else if(o->state->adjust_init && tile->status.len && dim_2f32(rect).x>40 && mid>line*.55f)
              {
                ui_set_next_rect(r2f32p(0,mid-line*.5f,dim_2f32(rect).x,mid+line*.5f));
                UI_TagF(tile->attention ? "bad" : "weak")
                  ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###chip_state"),uishell_overview_text(scratch.arena,tile->status));
              }
#endif
              else if(tile->attention)
              {
                F32 dot = Min(dim_2f32(rect).x, dim_2f32(rect).y)*0.4f;
                ui_set_next_rect(r2f32p(dim_2f32(rect).x/2 - dot/2, mid - dot/2, dim_2f32(rect).x/2 + dot/2, mid + dot/2));
                UI_CornerRadius(dot/2) UI_TagF("bad")
                {
                  ui_build_box_from_stringf(UI_BoxFlag_DrawBackground, "###attention");
                }
              }
            }
          }
          if(cfg_id != 0 && live)
          {
            rd_workspace_preview_demand_push(ws, cfg_id, dim_2f32(rect).x);
            UI_Key wrapper_key = rd_workspace_surface_key(cfg_id);
            RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, wrapper_key.u64[0]);
            B32 workspace_surface = node != 0 && node->rendered_hash != 0;
            if(!workspace_surface) { node = rd_window_surface_node_lookup(ws, rd_workspace_preview_surface_key(cfg_id)); }
            if(node != 0)
            {
              RD_WorkspacePreviewDraw *draw = push_array(ui_build_arena(), RD_WorkspacePreviewDraw, 1);
              draw->node = node;
              draw->workspace_surface = workspace_surface;
              draw->src_uv = r2f32p(0, 0, 1, 1);
              draw->source = wrapper_key;
              draw->source_is_workspace = 1;
              ui_box_equip_custom_draw(box, rd_workspace_preview_box_draw, draw);
            }
          }
          UI_Signal sig = interactive ? ui_signal_from_box(box) : (UI_Signal){0};
#if WH_PRISM
          if(interactive && o->state->adjust_init && ui_hovering(sig))
          {
            for(UIShell_MaterializedWorkspace *w=split->inventory.first;w;w=w->next)
            {
              if(!uishell_workspace_id_match(w->workspace_id,uishell_workspace_id_from_core(tile->workspace_id))){continue;}
              uishell_tool_strip_tooltip(sig,push_str8f(ui_build_arena(),"%S  /  %S  /  %S",w->display_name,
                                        uishell_overview_text(scratch.arena,tile->title),uishell_overview_text(scratch.arena,tile->status)));
              break;
            }
          }
#endif
          if(interactive) { uishell_overview_drag(o, sig, tile->group, &move); }
          if(interactive && ui_clicked(sig) && !o->state->overview_dragged && !o->state->overview_caught)
          {
            move.activates = 1;
            move.activate_item = tile->item_id;
          }
        }
        if(label_alpha > 0 && dim_2f32(label_rect).y >= ui_top_font_size())
        {
          ui_set_next_rect(label_rect);
          UI_TextAlignment(UI_TextAlign_Center) UI_Transparency(1.f - label_alpha) UI_TagF(tile->current ? "" : "weak")
          {
            UI_Box *label = ui_build_box_from_stringf(UI_BoxFlag_DrawText, "###overview_tile_label_%I64u%S", cfg_id,occurrence);
            ui_box_equip_display_string(label, uishell_overview_text(scratch.arena, tile->title));
          }
        }
      }
    }
    for(U64 i = 0; i < f->group_count; i++)
    {
      if(rows[i] != 0) { uishell_overview_drag(o, ui_signal_from_box(rows[i]), i, &move); }
    }

    }
    //- the controls, drawn over the scene: a plate behind each set of flat
    // buttons, the current mode's marked with a faint wash
    if(interactive && !o->catalog)
    {
      F32 pad = floor_f32(ui_top_font_size()*0.2f);
      for(U64 plate = 0; plate < (side ? 2 : 1); plate++)
      {
        Rng2F32 rect = plate == 0 ? r2f32p(switch_rects[0].x0, switch_rects[0].y0, switch_rects[1].x1, switch_rects[1].y1) : side_rect;
        ui_set_next_rect(pad_2f32(rect, pad));
        UI_CornerRadius(floor_f32(ui_top_font_size()*0.4f)) UI_TagF("floating")
        {
          ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow, "###overview_controls_plate_%I64u", plate);
        }
      }
      for(U64 i = 0; i < (side ? 3 : 2); i++)
      {
        B32 back = (i == 2 && fitted);
        B32 fit_all = (i == 2 && !fitted);
        B32 marked = fit_all ? !!f->fits_all : !back && (f->view_mode == switch_modes[i]);
        UI_Signal sig = i == 2 ? side_sig : switch_sigs[i];
        Vec4F32 wash = ui_color_from_name(str8_lit("hover"));
        F32 steps = (marked ? 1.f : 0.f) + (ui_hovering(sig) ? 1.f : 0.f);
        wash.w *= rd_hover_alpha(wash, ui_color_from_name(str8_lit("background")), RD_HoverBrightnessStep)*steps;
        ui_set_next_rect(i == 2 ? side_rect : switch_rects[i]);
        ui_set_next_background_color(wash);
        UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(ui_top_font_size()*0.25f) RD_Font(RD_FontSlot_Icons)
          UI_TagF(marked || back ? "" : "weak")
        {
          UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc,
                                                  "###overview_control_icon_%I64u", i);
          RD_IconKind icon = back ? RD_IconKind_LeftArrow : fit_all ? RD_IconKind_Thumbnails : i == 0 ? RD_IconKind_List : RD_IconKind_Grid;
          ui_box_equip_display_string(box, rd_icon_kind_text_table[icon]);
        }
      }
    }
  }
  //- scrolling: down and up pan the overview when it is taller than the
  // region, else slide the row under the mouse; sideways pans it when it is
  // wider, else slides the row too
  if(interactive && !spatial)
  {
    UI_Signal sig = ui_signal_from_box(scene_box);
    uishell_overview_drag(o, sig, f->group_count, &move);
    // A click outside a fitted group, where nothing else took it, backs out
    // to the whole overview.
    if(f->mode == WHEELHOUSE_OVERVIEW_GROUP && f->group < f->group_count && ui_clicked(sig) &&
       !o->state->overview_dragged && !o->state->overview_caught)
    {
      Rng2F32 group_rect = uishell_overview_rect(o, groups[f->group].bounds);
      if(!contains_2f32(group_rect, sub_2f32(ui_mouse(), o->region.p0))) { move.backs = 1; }
    }
    Vec2F32 px = add_2f32(sig.scroll_px, v2f32(sig.scroll.x*30.f, sig.scroll.y*30.f));
    if(px.x != 0 || px.y != 0)
    {
      F64 units = uishell_overview_units(o, Axis2_Y);
      B32 pans = uishell_overview_pans(f, Axis2_Y);
      B32 pans_across = uishell_overview_pans(f, Axis2_X);
      Vec2F32 mouse = sub_2f32(ui_mouse(), o->region.p0);
      F32 slide_px = pans_across ? 0 : px.x;
      if(pans) { move.pans = 1; move.pan_dy = px.y*units; }
      else if(slide_px == 0 && !pans_across) { slide_px = px.y; }
      if(pans_across) { move.pans = 1; move.pan_dx = px.x*uishell_overview_units(o, Axis2_X); }
      if(slide_px != 0)
      {
        for(U64 i = 0; i < f->group_count; i++)
        {
          Rng2F32 bounds = uishell_overview_rect(o, groups[i].bounds);
          if(bounds.y0 <= mouse.y && mouse.y < bounds.y1)
          {
            move.slides = 1;
            move.slide_group = i;
            move.slide_by = -slide_px*units;
            break;
          }
        }
      }
    }
  }

  //- zooming a grid by hand: a pinch, or Cmd+scroll (Ctrl+scroll off
  // macOS), about the pointer
  if(zoomable && !spatial)
  {
    Vec2F32 dim_safe = v2f32(Max(1.f, dim.x), Max(1.f, dim.y));
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      B32 pinch = (evt->kind == UI_EventKind_Magnify);
      B32 accel_scroll = (evt->kind == UI_EventKind_Scroll && evt->modifiers == WM_Modifier_Accel);
      if(!(pinch || accel_scroll) || !contains_2f32(o->region, evt->pos)) { continue; }
      Vec2F32 at = sub_2f32(evt->pos, o->region.p0);
      move.scale = (move.scales ? move.scale : 1.0)*uishell_overview_scale_from_event(evt);
      move.scale_at = v2f32(at.x/dim_safe.x, at.y/dim_safe.y);
      move.scales = 1;
      ui_eat_event(evt);
    }
  }
  scratch_end(scratch);

  //- the moves, now the region is drawn: a press first, so it catches
  // what glides before anything else stops it
  if(move.grabs)
  {
    U32 caught = 0;
    wheelhouse_overview_grab(o->state->core, move.grab_group, o->now_ms, &caught, 0);
    o->state->overview_caught = !!caught;
    moved = 1;
  }
  if(move.drags)
  {
    wheelhouse_overview_drag(o->state->core, move.drag_dx, move.drag_dy, o->now_ms, 0);
    moved = 1;
  }
  if(move.releases)
  {
    wheelhouse_overview_release(o->state->core, o->now_ms, 0);
    moved = 1;
  }
  if(move.slides && move.slide_by != 0)
  {
    moved = wheelhouse_overview_slide(o->state->core, move.slide_group, move.slide_by, o->now_ms, 0) || moved;
  }
  if(move.pans && (move.pan_dx != 0 || move.pan_dy != 0))
  {
    moved = wheelhouse_overview_pan(o->state->core, move.pan_dx, move.pan_dy, 0) || moved;
  }
#if WH_PRISM
  // Apply Up after drawing, just like entering a branch. Both observers
  // must finish the current sample before a new movement can start.
  if(move.up && !wh_world_up(o->state)) { move.backs = 1; }
#endif
  if(move.backs)
  {
    moved = wheelhouse_overview_back(o->state->core, o->now_ms, 0) || moved;
  }
  if(move.scales && move.scale != 1.0)
  {
    moved = wheelhouse_overview_zoom(o->state->core, move.scale, move.scale_at.x, move.scale_at.y, 0) || moved;
  }
  if(move.fits_all)
  {
    moved = wheelhouse_overview_fit_all(o->state->core, o->now_ms, 0) || moved;
  }
  if(move.sets_view_mode)
  {
    // `seen` follows the setting, so the next frame doesn't apply it again;
    // a mode that couldn't be kept lasts until the setting changes.
    if(uishell_overview_set_view_mode_setting(move.view_mode)) { o->state->overview_view_mode_seen = move.view_mode; }
    moved = wheelhouse_overview_set_view_mode(o->state->core, move.view_mode, o->now_ms, 0) || moved;
  }
  if(move.zooms)
  {
    moved = wheelhouse_overview_zoom_group(o->state->core, move.zoom_group, o->now_ms, 0) || moved;
  }
  if(move.activates)
  {
    B32 ok = uishell_overview_activate_item(o->state, split, move.activate_item, o->now_ms);
#if WH_PRISM
    if(o->state->prism_trace && move.keyboard_workspace)
    {
      fprintf(stderr,"Overview key opened=%d item=%llu\n",
              (int)(ok && ws->root_controlled_split_selected_workspace_id == move.keyboard_workspace),
              (unsigned long long)move.activate_item);
    }
#endif
    moved = moved || ok;
  }

  // A move this frame: draw what it did next frame, and keep the toggle in
  // step with the mode now rather than then.
  if(moved)
  {
    uishell_overview_refresh(ws, o);
    rd_request_frame();
  }
}
