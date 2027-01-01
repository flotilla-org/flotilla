// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Panel controls off the content, and Arrange mode, in the running
// application (docs/design/arrange-mode.md). The core's tests have the mode's
// own rules; these check what a window does with them.

typedef struct UIShell_ArrangeDiagnostic UIShell_ArrangeDiagnostic;
struct UIShell_ArrangeDiagnostic
{
  RD_WindowState *ws;
  RD_PanelAddress left, right;
  RD_ViewAddress terminal, text;
  Vec2F32 mouse;
  U64 event_time_us;
  U32 failures;
};

#define ArrangeCheck(pass, ...) do { B32 pass_ = (pass); d->failures += !pass_; fprintf(stderr, "%s arrange: ", pass_ ? "PASS" : "FAIL"); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); } while(0)

internal void
uishell_arrange_diag_frames(UIShell_ArrangeDiagnostic *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1)
  {
    rd_state->frame_replay.mouse = d->mouse;
    rd_request_frame();
    update();
    rd_state->frame_replay.events = (UI_EventList){0};
  }
}

// A mouse button event at `pos`, the pointer there from the frame before.
internal void
uishell_arrange_diag_button(UIShell_ArrangeDiagnostic *d, UI_EventKind kind, WM_Key button, Vec2F32 pos)
{
  local_persist UI_EventNode node;
  d->mouse = pos;
  uishell_arrange_diag_frames(d, 1);
  MemoryZeroStruct(&node);
  // Far enough apart that no two are a double click.
  d->event_time_us += 5000000;
  node.v = (UI_Event){.kind = kind, .key = button, .pos = pos, .timestamp_us = d->event_time_us};
  rd_state->frame_replay.events = (UI_EventList){.first = &node, .last = &node, .count = 1};
  uishell_arrange_diag_frames(d, 2);
}

internal void
uishell_arrange_diag_mouse(UIShell_ArrangeDiagnostic *d, UI_EventKind kind, Vec2F32 pos)
{
  uishell_arrange_diag_button(d, kind, WM_Key_LeftMouseButton, pos);
}

internal void
uishell_arrange_diag_click(UIShell_ArrangeDiagnostic *d, Vec2F32 pos)
{
  uishell_arrange_diag_mouse(d, UI_EventKind_Press, pos);
  uishell_arrange_diag_mouse(d, UI_EventKind_Release, pos);
}

internal void
uishell_arrange_diag_drag(UIShell_ArrangeDiagnostic *d, Vec2F32 from, Vec2F32 to)
{
  uishell_arrange_diag_mouse(d, UI_EventKind_Press, from);
  for(U32 i = 1; i <= 4; i += 1)
  {
    d->mouse = add_2f32(from, scale_2f32(sub_2f32(to, from), i/4.f));
    uishell_arrange_diag_frames(d, 2);
  }
}

internal void
uishell_arrange_diag_drop(UIShell_ArrangeDiagnostic *d)
{
  // The release kicks off the drop as the window's own events are read.
  if(rd_drag_is_active()) { rd_state->drag_drop_state = RD_DragDropState_Dropping; }
  uishell_arrange_diag_mouse(d, UI_EventKind_Release, d->mouse);
  uishell_arrange_diag_frames(d, 2);
}

// A key event through the window's own routing.
internal B32
uishell_arrange_diag_key(UIShell_ArrangeDiagnostic *d, WM_EventKind kind, WM_Key key, WM_Modifiers modifiers)
{
  Temp scratch = scratch_begin(0, 0);
  WM_Event event = {.kind = kind, .key = key, .modifiers = modifiers, .window = d->ws->os};
  if(kind == WM_EventKind_Text) { event.character = 'x'; }
  B32 take = 0;
  UIShell_RegsScope(.window = d->ws->cfg_id)
  {
    // The look keys are pressed long ago, so nothing waits for them.
    uishell_arrange_look_event(d->ws, &event, 1);
    take = uishell_arrange_event(scratch.arena, d->ws, &event, 1);
    if(!take) { uishell_route_edit_activation(scratch.arena, d->ws, &event, 1); }
  }
  scratch_end(scratch);
  return take;
}

internal void
uishell_arrange_diag_command(UIShell_ArrangeDiagnostic *d, char *name, RD_PanelAddress panel, RD_ViewAddress view)
{
  UIShell_RegsScope(.window = d->ws->cfg_id, .panel = panel, .view = view, .tab = view) { uishell_cmd("run_command", .cmd_name = str8_cstring(name)); }
  uishell_arrange_diag_frames(d, 4);
}

internal UI_Box *
uishell_arrange_diag_box(UIShell_ArrangeDiagnostic *d, UI_Key seed, char *name)
{
  UI_State *saved = ui_state;
  ui_select_state(d->ws->ui);
  UI_Box *box = ui_box_from_key(ui_key_from_stringf(seed, "%s", name));
  ui_select_state(saved);
  return box;
}

internal UI_Box *
uishell_arrange_diag_bar(UIShell_ArrangeDiagnostic *d, RD_PanelAddress panel, char *part)
{
  return uishell_arrange_diag_box(d, rd_panel_menu_key(panel), part);
}

internal UI_Box *
uishell_arrange_diag_panel(UIShell_ArrangeDiagnostic *d, RD_PanelAddress panel)
{
  return uishell_arrange_diag_box(d, rd_panel_ui_key(panel), "panel_box");
}

// How wide the terminal is laid out.
internal F32
uishell_arrange_diag_terminal_width(UIShell_ArrangeDiagnostic *d)
{
  UI_Box *panel = uishell_arrange_diag_panel(d, d->left);
  for(UI_Box *b = panel; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, panel).next)
  {
    UI_Box *keyed = b->parent;
    while(!ui_box_is_nil(keyed) && ui_key_match(keyed->key, ui_key_zero())) { keyed = keyed->parent; }
    if(ui_key_match(b->key, ui_key_from_string(keyed->key, str8_lit("terminal_root")))) { return dim_2f32(b->rect).x; }
  }
  return 0;
}

// Whether what the pointer is on, once it is at `pos`, is in `panel`'s View.
internal B32
uishell_arrange_diag_view_has(UIShell_ArrangeDiagnostic *d, RD_PanelAddress panel, Vec2F32 pos)
{
  d->mouse = pos;
  uishell_arrange_diag_frames(d, 2);
  UI_State *saved = ui_state;
  ui_select_state(d->ws->ui);
  B32 in_view = 0;
  UI_Box *panel_box = ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(panel), "panel_box"));
  for(UI_Box *b = ui_box_from_key(ui_hot_key()); !ui_box_is_nil(b); b = b->parent) { in_view |= b == panel_box; }
  ui_select_state(saved);
  return in_view;
}

internal B32
uishell_arrange_diagnostics(void)
{
  UIShell_ArrangeDiagnostic diagnostic = {.ws = rd_state->first_window_state, .mouse = {{-10000, -10000}}, .event_time_us = 9000000};
  UIShell_ArrangeDiagnostic *d = &diagnostic;
  RD_WindowState *ws = d->ws;
  if(ws == &rd_nil_window_state) { return 0; }
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_TerminalMetrics metrics = {0};
  uishell_terminal_metrics = &metrics;
  RD_FrameReplay saved_replay = rd_state->frame_replay;
  // One frame settles every animation.
  rd_state->frame_replay.fixed_dt = 1.f;
  rd_state->frame_replay.inject_input = 1;
  uishell_arrange_diag_frames(d, 3);
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  // Without its sidebar, the smallest window CI opens has room for a dock.
  cfg_node_new(rd_state->cfg, window, str8_lit("control_split_collapsed"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  d->left = rd_fixture_leaf(rd_fixture_owner(workspace));
  d->right = rd_fixture_split(d->left, Dir2_Right);
  d->terminal = rd_view_address_from_cfg(rd_fixture_view(d->left, str8_lit("terminal"), str8_zero(), 1));
  d->text = rd_view_address_from_cfg(rd_fixture_view(d->right, str8_lit("text"), str8_zero(), 1));
  rd_panel_focus_mark(d->left);
  uishell_arrange_diag_frames(d, 10);
  UIShell_TerminalViewState *tv = rd_view_state_from_view(d->terminal)->user_data;
  B32 has_session = tv != 0 && uishell_terminal_session(tv) != 0 && tv->cols != 0;
  if(!has_session) { fprintf(stderr, "SKIP arrange: a terminal's own size: it has no session (a build without a VT engine)\n"); }

  //- In normal use the View has every pixel of its panel, corner included.
  {
    Rng2F32 r = uishell_arrange_diag_panel(d, d->left)->rect;
    U32 missed = 0;
    for(U32 i = 0; i < 12; i += 1)
    {
      missed += !uishell_arrange_diag_view_has(d, d->left, v2f32(r.x1 - 1.f - 6.f*i, r.y0 + 1.f));
      missed += !uishell_arrange_diag_view_has(d, d->left, v2f32(r.x1 - 1.f, r.y0 + 1.f + 6.f*i));
    }
    ArrangeCheck(dim_2f32(r).x > 0 && missed == 0, "a panel with no tab strip gives its View the pointer into its top right corner (%u of 24 points missed)", missed);
  }

  //- A collapsed dock takes no width: the terminal is as wide as with none.
  {
    F32 none = uishell_arrange_diag_terminal_width(d);
    U16 cols = tv ? tv->cols : 0;
    rd_view_setting_set(d->terminal, str8_lit("facets"), str8_lit("terminal conversation"));
    uishell_arrange_diag_frames(d, 4);
    F32 collapsed = uishell_arrange_diag_terminal_width(d);
    ArrangeCheck(rd_view_dock_collapsed(d->terminal) && none > 0 && none == collapsed && (!tv || tv->cols == cols), "a View with a collapsed dock is as wide as one with no dock (%.0f, %.0f, %u columns)", none, collapsed, cols);
    uishell_arrange_diag_command(d, "toggle_dock", d->left, d->terminal);
    F32 open = uishell_arrange_diag_terminal_width(d);
    uishell_arrange_diag_command(d, "toggle_dock", d->left, d->terminal);
    F32 closed = uishell_arrange_diag_terminal_width(d);
    ArrangeCheck(open < none && closed == none, "toggle_dock opens a View's dock and closes it again (%.0f, %.0f)", open, closed);
  }

  //- A View's icon in the tool strip has its panel's menu. The strip shows
  // once a View is behind another.
  rd_fixture_view(d->right, str8_lit("text"), str8_zero(), 0);
  uishell_arrange_diag_frames(d, 6);
  {
    const WheelhouseStrip *strip = uishell_store_strip(workspace);
    String8 entry = str8_zero();
    for(U64 i = 0; strip && i < strip->section_count; i += 1)
    {
      for(U64 j = 0; j < strip->sections[i].entry_count; j += 1)
      {
        const WheelhouseStripEntry *e = &strip->sections[i].entries[j];
        if(rd_view_address_match(uishell_store_placed_view(workspace, uishell_sidebar_string(e->slot)), d->terminal)) { entry = uishell_sidebar_string(e->key); }
      }
    }
    char *name = (char *)push_str8f(scratch.arena, "###tool_strip_entry_%S", entry).str;
    Vec2F32 at = center_2f32(uishell_arrange_diag_box(d, ui_key_zero(), name)->rect);
    uishell_arrange_diag_button(d, UI_EventKind_Press, WM_Key_RightMouseButton, at);
    uishell_arrange_diag_button(d, UI_EventKind_Release, WM_Key_RightMouseButton, at);
    uishell_arrange_diag_frames(d, 3);
    UI_State *saved = ui_state;
    ui_select_state(ws->ui);
    B32 offers = uishell_panel_menu_offers(str8_lit("close_tab")) && uishell_panel_menu_offers(str8_lit("toggle_dock")) &&
      uishell_panel_menu_offers(str8_lit("show_conversation")) && !uishell_panel_menu_offers(str8_lit("show_page"));
    ui_ctx_menu_close();
    ui_select_state(saved);
    uishell_arrange_diag_frames(d, 3);
    ArrangeCheck(offers, "a right click on a View's icon in the tool strip offers Close, its dock and its other Facets");
  }

  //- The mode shows each panel's bar, and draws its View smaller without
  // telling it.
  Rng2F32 left_before = uishell_arrange_diag_panel(d, d->left)->rect;
  U64 resizes = metrics.provider_resizes;
  U16 cols = tv ? tv->cols : 0, rows = tv ? tv->rows : 0;
  uishell_arrange_diag_command(d, "toggle_arrange", d->left, d->terminal);
  {
    UI_Box *panel = uishell_arrange_diag_panel(d, d->left);
    UI_Box *bar = uishell_arrange_diag_bar(d, d->left, "arrange_bar");
    B32 bars = !ui_box_is_nil(bar) && !ui_box_is_nil(uishell_arrange_diag_bar(d, d->right, "arrange_bar"));
    ArrangeCheck(ws->arrange_state.arranging && bars, "toggle_arrange shows every panel's bar");
    ArrangeCheck(dim_2f32(panel->rect).x == dim_2f32(left_before).x && dim_2f32(panel->rect).y == dim_2f32(left_before).y &&
                 panel->shown_rect.y0 >= bar->rect.y1 && dim_2f32(panel->shown_rect).y < dim_2f32(panel->rect).y,
                 "the View keeps its size and is drawn smaller, below the bar");
    Rng2F32 tabs = uishell_arrange_diag_box(d, rd_panel_ui_key(d->right), "tab_bar")->rect;
    Rng2F32 joined = uishell_arrange_diag_bar(d, d->right, "arrange_bar")->rect;
    UI_Box *tabbed = uishell_arrange_diag_panel(d, d->right);
    ArrangeCheck(joined.y1 <= tabbed->rect.y0 && joined.y0 >= tabs.y0 && joined.y1 <= tabs.y1 && joined.x0 >= tabs.x1 - 1 && !ui_box_is_scaled(tabbed),
                 "a panel's bar ends its tab strip and takes nothing from its View (%.0f..%.0f, tabs to %.0f)", joined.x0, joined.x1, tabs.x1);
    ArrangeCheck(!uishell_arrange_diag_view_has(d, d->left, center_2f32(panel->shown_rect)), "the View gets no pointer while arranging");
    ArrangeCheck(uishell_arrange_diag_key(d, WM_EventKind_Text, WM_Key_Null, 0) && uishell_arrange_diag_key(d, WM_EventKind_Press, WM_Key_X, 0), "the View gets no typing while arranging");
    uishell_arrange_diag_key(d, WM_EventKind_Release, WM_Key_X, 0);
  }
  B32 esc = uishell_arrange_diag_key(d, WM_EventKind_Press, WM_Key_Esc, 0);
  uishell_arrange_diag_key(d, WM_EventKind_Release, WM_Key_Esc, 0);
  uishell_arrange_diag_frames(d, 4);
  ArrangeCheck(esc && !ws->arrange_state.arranging && ui_box_is_nil(uishell_arrange_diag_bar(d, d->left, "arrange_bar")), "Esc leaves");
  if(has_session)
  {
    ArrangeCheck(metrics.provider_resizes == resizes && tv->cols == cols && tv->rows == rows,
                 "entering and leaving sends the terminal no resize (%llu, %ux%u)", (unsigned long long)(metrics.provider_resizes - resizes), tv->cols, tv->rows);
  }

  //- Held look keys show the bars with their keys until let go, but a drag
  // begun meanwhile ends first.
  {
    WM_Key first = (uishell_arrange_look_modifiers() & WM_Modifier_Ctrl) ? WM_Key_Ctrl : WM_Key_Null;
    WM_Modifiers accel = uishell_arrange_look_modifiers() & ~WM_Modifier_Alt;
    if(first != WM_Key_Null) { uishell_arrange_diag_key(d, WM_EventKind_Press, first, 0); }
    uishell_arrange_diag_key(d, WM_EventKind_Press, WM_Key_Alt, accel);
    uishell_arrange_diag_frames(d, 3);
    UI_Box *close = uishell_arrange_diag_bar(d, d->left, "arrange_close_panel");
    F32 keyed = dim_2f32(close->rect).x;
    ArrangeCheck(ws->arrange_state.looking && keyed > 0, "holding the look keys shows the bars");
    Vec2F32 handle = center_2f32(uishell_arrange_diag_bar(d, d->left, "arrange_handle")->rect);
    uishell_arrange_diag_drag(d, handle, add_2f32(handle, v2f32(0, 40)));
    B32 dragging = rd_drag_is_active();
    uishell_arrange_diag_key(d, WM_EventKind_Release, WM_Key_Alt, accel|WM_Modifier_Alt);
    uishell_arrange_diag_frames(d, 3);
    B32 stayed = ws->arrange_state.arranging;
    // A held drag that does not move asks for no more frames; its end does.
    for(U32 i = 0; i < 60 && rd_state->num_frames_requested != 0; i += 1) { update(); }
    B32 idle = rd_state->num_frames_requested == 0;
    uishell_arrange_diag_key(d, WM_EventKind_Release, WM_Key_LeftMouseButton, 0);
    ArrangeCheck(idle && rd_state->num_frames_requested > 1, "a drag held still while looking asks for no frames, and its release asks for the ones that end it");
    uishell_arrange_diag_drop(d);
    ArrangeCheck(dragging && stayed && !ws->arrange_state.arranging, "letting go of the look keys leaves once the drag under way ends (dragging %u, stayed %u)", dragging, stayed);
    uishell_arrange_diag_command(d, "toggle_arrange", d->left, d->terminal);
    ArrangeCheck(dim_2f32(uishell_arrange_diag_bar(d, d->left, "arrange_close_panel")->rect).x < keyed, "a control shows its key only while the look keys are held");
  }

  //- A boundary drag resizes once, as it ends; at the least width a panel
  // may have, the handle and Close are still in its bar.
  {
    UI_Box *boundary = uishell_arrange_diag_box(d, rd_panel_ui_key(d->left), (char *)push_str8f(scratch.arena, "boundary_%I64u", d->right.id).str);
    Vec2F32 from = center_2f32(boundary->rect);
    F32 left_x = uishell_arrange_diag_panel(d, d->left)->rect.x0;
    U64 before = metrics.provider_resizes;
    uishell_arrange_diag_drag(d, from, v2f32(left_x - 100, from.y));
    U64 during = metrics.provider_resizes - before;
    F32 laid_out = dim_2f32(uishell_arrange_diag_panel(d, d->left)->rect).x;
    uishell_arrange_diag_drop(d);
    uishell_arrange_diag_frames(d, 4);
    U64 after = metrics.provider_resizes - before;
    F32 width = dim_2f32(uishell_arrange_diag_panel(d, d->left)->rect).x;
    ArrangeCheck(laid_out == dim_2f32(left_before).x && width < laid_out, "a dragged boundary resizes the panels when let go (%.0f, then %.0f)", laid_out, width);
    if(has_session) { ArrangeCheck(during == 0 && after == 1, "a boundary drag sends the terminal one resize, at its end (%llu during, %llu in all)", (unsigned long long)during, (unsigned long long)after); }
    Rng2F32 bar = uishell_arrange_diag_bar(d, d->left, "arrange_bar")->rect;
    Rng2F32 handle = uishell_arrange_diag_bar(d, d->left, "arrange_handle")->rect;
    Rng2F32 close = uishell_arrange_diag_bar(d, d->left, "arrange_close_panel")->rect;
    ArrangeCheck(dim_2f32(bar).x <= 50 && dim_2f32(handle).x >= 10 && dim_2f32(close).x >= 10 && handle.x0 >= bar.x0 && close.x1 <= bar.x1 && handle.x1 <= close.x0,
                 "the narrowest panel keeps its handle and Close (bar %.0f, handle %.0f, Close %.0f)", dim_2f32(bar).x, dim_2f32(handle).x, dim_2f32(close).x);
    boundary = uishell_arrange_diag_box(d, rd_panel_ui_key(d->left), (char *)push_str8f(scratch.arena, "boundary_%I64u", d->right.id).str);
    uishell_arrange_diag_drag(d, center_2f32(boundary->rect), from);
    uishell_arrange_diag_drop(d);
  }

  //- The bar's own actions.
  {
    uishell_arrange_diag_click(d, center_2f32(uishell_arrange_diag_bar(d, d->left, "arrange_swap_panel")->rect));
    uishell_arrange_diag_frames(d, 4);
    ArrangeCheck(uishell_arrange_diag_panel(d, d->left)->rect.x0 > uishell_arrange_diag_panel(d, d->right)->rect.x0, "swap changes places with the next panel");
    uishell_arrange_diag_click(d, center_2f32(uishell_arrange_diag_bar(d, d->right, "arrange_swap_panel")->rect));
    uishell_arrange_diag_frames(d, 4);
    U64 before = metrics.provider_resizes;
    uishell_arrange_diag_click(d, center_2f32(uishell_arrange_diag_bar(d, d->left, "arrange_fill_workspace")->rect));
    uishell_arrange_diag_frames(d, 4);
    B32 alone = ui_box_is_nil(uishell_arrange_diag_panel(d, d->right)) && !ui_box_is_nil(uishell_arrange_diag_panel(d, d->left));
    uishell_arrange_diag_click(d, center_2f32(uishell_arrange_diag_bar(d, d->left, "arrange_fill_workspace")->rect));
    uishell_arrange_diag_frames(d, 4);
    ArrangeCheck(alone && !ui_box_is_nil(uishell_arrange_diag_panel(d, d->right)), "fill shows one panel alone, and shows the rest again (%llu resizes)", (unsigned long long)(metrics.provider_resizes - before));
  }

  //- A View dropped at the right edge of one with a collapsed dock opens it.
  {
    Rng2F32 host = uishell_arrange_diag_panel(d, d->left)->rect;
    Vec2F32 handle = center_2f32(uishell_arrange_diag_bar(d, d->right, "arrange_handle")->rect);
    uishell_arrange_diag_drag(d, handle, v2f32(host.x1 - 6, center_2f32(host).y));
    uishell_arrange_diag_drop(d);
    ArrangeCheck(!rd_view_dock_collapsed(d->terminal) && rd_dock_hosted_by(rd_panel_from_view(d->text).owner, d->terminal),
                 "a View dropped at the edge of a collapsed dock's View opens the dock with it");
  }

  //- The mode is this workspace's.
  if(ws->arrange_state.arranging)
  {
    CFG_Node *other = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    rd_fixture_view(rd_fixture_leaf(rd_fixture_owner(other)), str8_lit("text"), str8_zero(), 1);
    ws->root_controlled_split_selected_workspace_id = other->id;
    uishell_arrange_diag_frames(d, 4);
    ArrangeCheck(!ws->arrange_state.arranging, "showing another workspace leaves");

    //- Of a list and what follows it, the one with the room for both keeps
    // its size while a boundary beside it is dragged.
    RD_PanelAddress list = rd_fixture_leaf(rd_fixture_owner(other));
    RD_PanelAddress follower = rd_fixture_split(list, Dir2_Right);
    RD_PanelAddress beside = rd_fixture_split(follower, Dir2_Right);
    CFG_Node *followed = rd_cfg_from_view(rd_arrangement_panel_from_id(rd_arrangement_live(list.owner), list.id)->first_tab->view);
    CFG_Node *follows = rd_fixture_view(follower, str8_lit("text"), str8_zero(), 1);
    rd_fixture_view(beside, str8_lit("text"), str8_zero(), 1);
    rd_panel_focus_mark(list);
    uishell_arrange_diag_frames(d, 4);
    uishell_store_set_setting(follows, str8_lit("follows"), push_str8_copy(scratch.arena, uishell_store_setting(followed, str8_lit("slot"))));
    // Panels beside the pair until it has no room for both, however wide the
    // window is.
    uishell_arrange_diag_frames(d, 4);
    for(U32 i = 0; i < 16 && !ui_box_is_nil(uishell_arrange_diag_panel(d, follower)); i += 1)
    {
      rd_fixture_view(rd_fixture_split(beside, Dir2_Right), str8_lit("text"), str8_zero(), 1);
      rd_panel_focus_mark(list);
      uishell_arrange_diag_frames(d, 4);
    }
    uishell_arrange_diag_command(d, "toggle_arrange", list, rd_view_address_from_cfg(followed));
    B32 one = ui_box_is_nil(uishell_arrange_diag_panel(d, follower)) && ui_box_is_nil(uishell_arrange_diag_bar(d, follower, "arrange_bar"));
    F32 laid_out = dim_2f32(uishell_arrange_diag_panel(d, list)->rect).x;
    UI_Box *boundary = uishell_arrange_diag_box(d, rd_panel_ui_key(list), (char *)push_str8f(scratch.arena, "boundary_%I64u", beside.id).str);
    Vec2F32 from = center_2f32(boundary->rect);
    uishell_arrange_diag_drag(d, from, sub_2f32(from, v2f32(60, 0)));
    F32 during = dim_2f32(uishell_arrange_diag_panel(d, list)->rect).x;
    B32 dragging = rd_state->boundary_resize.moved && rd_state->boundary_resize.panel == list.id;
    uishell_arrange_diag_drop(d);
    ArrangeCheck(one && dragging && laid_out > 0 && during == laid_out, "a list with the room of what follows it keeps its size while a boundary is dragged (%.0f, %.0f)", laid_out, during);
  }
  else { ArrangeCheck(0, "the mode lasts until it is left"); }

  uishell_terminal_metrics = 0;
  rd_state->frame_replay = saved_replay;
  scratch_end(scratch);
  return d->failures == 0;
}
