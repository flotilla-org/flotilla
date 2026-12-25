// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Fingers on a window of the running application (docs/design/touch.md), from
// the window manager's events on. The core's tests have the gestures; these
// check what the UI does with them.

typedef struct UIShell_TouchDiagnostic UIShell_TouchDiagnostic;
struct UIShell_TouchDiagnostic
{
  RD_WindowState *ws;
  U64 finger;
  U32 failures;
};

#define TouchCheck(pass, ...) do { B32 pass_ = (pass); d->failures += !pass_; fprintf(stderr, "%s touch: ", pass_ ? "PASS" : "FAIL"); fprintf(stderr, __VA_ARGS__); fprintf(stderr, "\n"); } while(0)

internal void
uishell_touch_diag_frames(U32 count)
{
  for(U32 i = 0; i < count; i += 1) { rd_request_frame(); update(); }
}

// A frame in which the finger did this, so long ago.
internal void
uishell_touch_diag_finger(UIShell_TouchDiagnostic *d, WM_TouchPhase phase, Vec2F32 pos, U64 ago_us)
{
  local_persist WM_Event event;
  if(phase == WM_TouchPhase_Begin) { d->finger += 1; }
  event = (WM_Event){.kind = WM_EventKind_Touch, .window = d->ws->os, .touch_phase = phase, .finger = d->finger, .pos = pos, .timestamp_us = now_time_us() - ago_us};
  rd_state->frame_replay.wm_events = (WM_EventList){.first = &event, .last = &event, .count = 1};
  uishell_touch_diag_frames(1);
}

internal UI_Box *
uishell_touch_diag_box(UIShell_TouchDiagnostic *d, RD_PanelAddress panel, String8 name)
{
  UI_State *saved = ui_state;
  ui_select_state(d->ws->ui);
  UI_Box *box = ui_box_from_key(ui_key_from_string(rd_panel_ui_key(panel), name));
  ui_select_state(saved);
  return box;
}

internal B32
uishell_touch_diag_idle(UIShell_TouchDiagnostic *d)
{
  return ui_key_match(d->ws->ui->active_box_key[UI_MouseButtonKind_Left], ui_key_zero());
}

// What a finger's whole gesture is to the UI: it lands `held_us` before it
// moves by `by`, and lifts there.
internal WM_EventList
uishell_touch_diag_gesture(Arena *arena, UIShell_TouchDiagnostic *d, Vec2F32 at, Vec2F32 by, U64 held_us)
{
  U64 now_us = now_time_us();
  WM_EventList events = {0};
  WM_TouchPhase phases[] = {WM_TouchPhase_Begin, WM_TouchPhase_Move, WM_TouchPhase_Move, WM_TouchPhase_End};
  F32 share[] = {0, 0.5f, 1, 1};
  d->finger += 1;
  for EachElement(i, phases)
  {
    WM_Event *event = wm_event_list_push_new(arena, &events, WM_EventKind_Touch);
    event->window = d->ws->os;
    event->touch_phase = phases[i];
    event->finger = d->finger;
    event->pos = add_2f32(at, scale_2f32(by, share[i]));
    event->timestamp_us = i == 0 ? now_us - held_us - 1000 : now_us;
  }
  uishell_touch_events(arena, &events);
  return events;
}

internal B32
uishell_touch_diagnostics(void)
{
  UIShell_TouchDiagnostic diagnostic = {.ws = rd_state->first_window_state};
  UIShell_TouchDiagnostic *d = &diagnostic;
  RD_WindowState *ws = d->ws;
  if(ws == &rd_nil_window_state) { return 0; }
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  RD_FrameReplay saved_replay = rd_state->frame_replay;
  // One frame settles every animation.
  rd_state->frame_replay.fixed_dt = 1.f;
  uishell_touch_diag_frames(3);
  CFG_Node *workspace = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  cfg_node_new(rd_state->cfg, window, str8_lit("control_split_collapsed"));
  ws->root_controlled_split_initialized = 1;
  ws->root_controlled_split_selected_workspace_id = workspace->id;
  RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(workspace));
  RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
  rd_fixture_view(left, str8_lit("text"), str8_zero(), 1);
  rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
  rd_panel_focus_mark(left);
  uishell_touch_diag_frames(10);
  String8 panel = str8_lit("panel_box");
  String8 boundary = push_str8f(scratch.arena, "boundary_%I64u", right.id);
  Vec2F32 in_right = center_2f32(uishell_touch_diag_box(d, right, panel)->rect);

  //- A tap clicks what it is on, and leaves nothing under the pointer.
  {
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, in_right, 0);
    B32 pointed = ws->touch_pointing && ws->touch_pointer.x == in_right.x;
    uishell_touch_diag_finger(d, WM_TouchPhase_End, in_right, 0);
    uishell_touch_diag_frames(4);
    TouchCheck(pointed && rd_panel_flag(right, str8_lit("focused")), "a tap in a panel focuses it");
    TouchCheck(uishell_touch_diag_idle(d) && ws->touch_pointer.x < 0, "nothing is pressed or pointed at after it");
  }

  //- A boundary moves with a finger beside it, however thin it is.
  {
    Rng2F32 on = uishell_touch_diag_box(d, left, boundary)->rect;
    F32 before = dim_2f32(uishell_touch_diag_box(d, left, panel)->rect).x;
    Vec2F32 at = v2f32(on.x0 - 8.f, center_2f32(on).y);
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, at, 0);
    for(U32 i = 1; i <= 4; i += 1) { uishell_touch_diag_finger(d, WM_TouchPhase_Move, sub_2f32(at, v2f32(15.f*i, 0)), 0); }
    uishell_touch_diag_finger(d, WM_TouchPhase_End, sub_2f32(at, v2f32(60, 0)), 0);
    uishell_touch_diag_frames(4);
    F32 after = dim_2f32(uishell_touch_diag_box(d, left, panel)->rect).x;
    TouchCheck(before > 0 && abs_f32(before - 60.f - after) <= 1.5f && uishell_touch_diag_idle(d), "a boundary follows a finger 8 points beside it (%.0f, then %.0f)", before, after);

    //- The other way it is a scroll, and moves no boundary.
    on = uishell_touch_diag_box(d, left, boundary)->rect;
    at = v2f32(on.x0 - 8.f, center_2f32(on).y);
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, at, 0);
    for(U32 i = 1; i <= 4; i += 1) { uishell_touch_diag_finger(d, WM_TouchPhase_Move, sub_2f32(at, v2f32(0, 15.f*i)), 0); }
    uishell_touch_diag_finger(d, WM_TouchPhase_End, sub_2f32(at, v2f32(0, 60)), 0);
    uishell_touch_diag_frames(4);
    F32 still = dim_2f32(uishell_touch_diag_box(d, left, panel)->rect).x;
    TouchCheck(still == after, "a finger moving along a boundary leaves it (%.0f, %.0f)", after, still);

    //- A cancelled drag lets go. (Two presses on a boundary close together
    // are a double click, which puts it back in the middle.)
    MemoryZeroArray(ws->ui->press_timestamp_history_us);
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, at, 0);
    uishell_touch_diag_finger(d, WM_TouchPhase_Move, sub_2f32(at, v2f32(15, 0)), 0);
    uishell_touch_diag_frames(1);
    B32 held = !uishell_touch_diag_idle(d);
    uishell_touch_diag_finger(d, WM_TouchPhase_Cancel, at, 0);
    uishell_touch_diag_frames(2);
    TouchCheck(held && uishell_touch_diag_idle(d), "a cancelled touch lets go of the boundary");
  }

  //- A long press on a tab takes it, and it lands where the finger lifts.
  {
    CFG_Node *dragged = rd_fixture_view(right, str8_lit("text"), str8_zero(), 0);
    RD_ViewAddress view = rd_view_address_from_cfg(dragged);
    uishell_touch_diag_frames(10);
    UI_State *saved = ui_state;
    ui_select_state(ws->ui);
    UI_Box *tab = ui_box_from_key(rd_tab_list_item_key(ui_key_from_stringf(rd_panel_ui_key(right), "tab_bar"), view));
    ui_select_state(saved);
    Vec2F32 from = center_2f32(tab->rect), to = center_2f32(uishell_touch_diag_box(d, left, panel)->rect);
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, from, 600000);
    uishell_touch_diag_finger(d, WM_TouchPhase_End, from, 0);
    uishell_touch_diag_frames(4);
    Vec2F32 menu = ws->ui->ctx_menu_anchor_off;
    TouchCheck(ws->ui->ctx_menu_open && length_2f32(sub_2f32(menu, from)) < 1.f, "a long press on a tab opens its menu at the finger (%.0f, %.0f)", menu.x, menu.y);
    ui_select_state(ws->ui);
    ui_ctx_menu_close();
    ui_select_state(saved);
    uishell_touch_diag_frames(4);
    uishell_touch_diag_finger(d, WM_TouchPhase_Begin, from, 600000);
    uishell_touch_diag_frames(2);
    for(U32 i = 1; i <= 6; i += 1) { uishell_touch_diag_finger(d, WM_TouchPhase_Move, add_2f32(from, scale_2f32(sub_2f32(to, from), i/6.f)), 0); }
    uishell_touch_diag_frames(3);
    B32 dragging = rd_drag_is_active();
    uishell_touch_diag_finger(d, WM_TouchPhase_End, to, 0);
    uishell_touch_diag_frames(4);
    TouchCheck(dragging && !rd_drag_is_active() && rd_panel_address_match(rd_panel_from_view(view), left), "a tab held and moved to another panel lands there (dragged %u)", dragging);
  }

  //- What each gesture is to the rest of the frame.
  in_right = center_2f32(uishell_touch_diag_box(d, right, panel)->rect);
  {
    WM_EventList events = uishell_touch_diag_gesture(scratch.arena, d, in_right, v2f32(0, -60), 0);
    F32 down = 0;
    B32 pressed = 0;
    for(WM_Event *e = events.first; e != 0; e = e->next)
    {
      if(e->kind == WM_EventKind_Scroll) { down += e->delta.y; }
      pressed |= e->kind == WM_EventKind_Press;
    }
    TouchCheck(down > 0 && !pressed, "a finger moving up scrolls down, as a trackpad does, and presses nothing (%.0f)", down);
    events = uishell_touch_diag_gesture(scratch.arena, d, in_right, v2f32(0, 0), 600000);
    WM_Key keys[2] = {0};
    U32 count = 0;
    for(WM_Event *e = events.first; e != 0; e = e->next)
    { if(e->kind == WM_EventKind_Press || e->kind == WM_EventKind_Release) { keys[count++ & 1] = e->key; } }
    TouchCheck(count == 2 && keys[0] == WM_Key_RightMouseButton && keys[1] == WM_Key_RightMouseButton, "a long press is a right click");
    events = uishell_touch_diag_gesture(scratch.arena, d, in_right, v2f32(40, 0), 600000);
    Vec2F32 from = {0}, to = {0};
    for(WM_Event *e = events.first; e != 0; e = e->next)
    {
      if(e->key != WM_Key_LeftMouseButton) { continue; }
      if(e->kind == WM_EventKind_Press) { from = e->pos; }
      if(e->kind == WM_EventKind_Release) { to = e->pos; }
    }
    TouchCheck(from.x == in_right.x && to.x == in_right.x + 40.f, "a long press that moves drags from where it landed");
  }
  uishell_touch_diag_frames(3);

  rd_state->frame_replay = saved_replay;
  scratch_end(scratch);
  return d->failures == 0;
}
