// Fingers on a screen, made into what a mouse and a trackpad send before
// anything reads the frame's events. The core says what each gesture is
// (wheelhouse_touch_*); see docs/design/touch.md.

// A boundary this near a finger is under it.
#define UISHELL_TOUCH_REACH 12.f

// The nearest boundary to `pos` in `box` as last built, by the cursor it
// shows a mouse.
internal void
uishell_touch_find_handle(UI_Box *box, Rng2F32 clip, Vec2F32 pos, F32 *best, WheelhouseTouchUnder *under)
{
  Rng2F32 rect = intersect_2f32(box->rect, clip);
  if(box->flags & UI_BoxFlag_IgnoreInteraction) { return; }
  if(box->flags & UI_BoxFlag_Clip)
  {
    if(rect.x1 <= rect.x0 || rect.y1 <= rect.y0) { return; }
    clip = rect;
  }
  B32 x = 0, y = 0;
  switch(box->hover_cursor)
  {
    default:{}break;
    case WM_Cursor_LeftRight:       { x = 1; }break;
    case WM_Cursor_UpDown:          { y = 1; }break;
    case WM_Cursor_UpDownLeftRight:
    case WM_Cursor_DownRight:
    case WM_Cursor_UpRight:         { x = y = 1; }break;
  }
  if((x || y) && box->flags & UI_BoxFlag_MouseClickable && rect.x0 < rect.x1 && rect.y0 < rect.y1)
  {
    // Inside it: its far edges are no longer on it.
    Vec2F32 at = v2f32(Clamp(rect.x0, pos.x, Max(rect.x0, rect.x1 - 1.f)), Clamp(rect.y0, pos.y, Max(rect.y0, rect.y1 - 1.f)));
    F32 away = length_2f32(sub_2f32(at, pos));
    if(away <= UISHELL_TOUCH_REACH && (*best < 0 || away < *best))
    {
      *best = away;
      *under = (WheelhouseTouchUnder){.moves_x = x, .moves_y = y, .x = at.x, .y = at.y};
    }
  }
  for(UI_Box *child = box->first; !ui_box_is_nil(child); child = child->next)
  { uishell_touch_find_handle(child, clip, pos, best, under); }
}

internal WheelhouseTouchUnder
uishell_touch_under(RD_WindowState *ws, Vec2F32 pos)
{
  WheelhouseTouchUnder under = {0};
  // What floats over the window has its own content where a boundary is under it.
  UI_State *saved = ui_state;
  ui_select_state(ws->ui);
  B32 covered = ui_state->ctx_menu_open && contains_2f32(ui_state->ctx_menu_root->rect, pos);
  covered |= !ui_box_is_nil(ui_state->root) && ui_hover_card_blocks_pointer(ui_state->root, pos);
  if(!covered && !ui_box_is_nil(ui_state->root))
  {
    F32 best = -1;
    uishell_touch_find_handle(ui_state->root, r2f32p(-inf32(), -inf32(), inf32(), inf32()), pos, &best, &under);
  }
  ui_select_state(saved);
  return under;
}

internal void
uishell_touch_act(Arena *arena, RD_WindowState *ws, WheelhouseTouchActs acts, U64 timestamp_us, WM_EventList *out)
{
  for EachIndex(i, acts.count)
  {
    WheelhouseTouchAct act = acts.v[i];
    WM_EventKind kind = WM_EventKind_Null;
    WM_Key key = WM_Key_Null;
    Vec2F32 pos = v2f32(act.x, act.y), delta = {0};
    switch(act.kind)
    {
      default:{}break;
      case WHEELHOUSE_TOUCH_POINT:        { kind = WM_EventKind_MouseMove; ws->touch_pointing = 1; ws->touch_leaving = 0; ws->touch_pointer = pos; }break;
      case WHEELHOUSE_TOUCH_PRESS:        { kind = WM_EventKind_Press;   key = WM_Key_LeftMouseButton; }break;
      case WHEELHOUSE_TOUCH_RELEASE:      { kind = WM_EventKind_Release; key = WM_Key_LeftMouseButton; }break;
      case WHEELHOUSE_TOUCH_MENU_PRESS:   { kind = WM_EventKind_Press;   key = WM_Key_RightMouseButton; }break;
      case WHEELHOUSE_TOUCH_MENU_RELEASE: { kind = WM_EventKind_Release; key = WM_Key_RightMouseButton; }break;
      // A trackpad's delta is how far the view moves over its content.
      case WHEELHOUSE_TOUCH_SCROLL:       { kind = WM_EventKind_Scroll;  delta = v2f32(-act.dx, -act.dy); }break;
      case WHEELHOUSE_TOUCH_PINCH:        { kind = WM_EventKind_Magnify; delta = v2f32(act.dx, 0); }break;
      case WHEELHOUSE_TOUCH_CANCEL:
      {
        // Let go of far from everything, so that what was held clicks nothing.
        rd_drag_kill_from_window(ws->cfg_id);
        kind = WM_EventKind_Release;
        key = WM_Key_LeftMouseButton;
        pos = v2f32(-10000, -10000);
      }break;
      case WHEELHOUSE_TOUCH_LEAVE:        { ws->touch_leaving = 1; rd_request_frame(); }break;
    }
    if(kind == WM_EventKind_Null) { continue; }
    WM_Event *event = wm_event_list_push_new(arena, out, kind);
    event->window = ws->os;
    event->key = key;
    event->pos = pos;
    event->delta = delta;
    event->scroll_is_precise = 1;
    event->modifiers = wm_get_modifiers();
    event->timestamp_us = timestamp_us;
  }
}

// Replaces the frame's touches with what they mean. While a finger has the
// pointer the mouse does nothing, and while a mouse button is down fingers
// do nothing: the UI has one pointer.
internal void
uishell_touch_events(Arena *arena, WM_EventList *events)
{
  WM_EventList out = {0};
  // The pointer goes a frame after the last finger: what it lets go of is
  // dropped where the pointer is.
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    if(ws->touch_leaving) { ws->touch_leaving = 0; ws->touch_pointer = v2f32(-10000, -10000); }
  }
  for(WM_Event *event = events->first, *next = 0; event != 0; event = next)
  {
    next = event->next;
    RD_WindowState *ws = rd_window_state_from_os_handle(event->window);
    B32 known = ws != 0 && ws != &rd_nil_window_state && ws->ui != 0;
    if(event->kind == WM_EventKind_Touch)
    {
      if(!known) { continue; }
      if(!ws->touch) { ws->touch = wheelhouse_touch_create(); }
      WheelhouseTouchActs acts = {0};
      if(event->touch_phase == WM_TouchPhase_Cancel) { acts = wheelhouse_touch_cancel(ws->touch); }
      else
      {
        B32 begins = event->touch_phase == WM_TouchPhase_Begin;
        U32 phase = begins ? WHEELHOUSE_TOUCH_BEGIN : event->touch_phase == WM_TouchPhase_End ? WHEELHOUSE_TOUCH_END : WHEELHOUSE_TOUCH_MOVE;
        WheelhouseTouchUnder under = {0};
        if(begins) { under = uishell_touch_under(ws, event->pos); }
        B32 mouse_down = wm_key_is_down(WM_Key_LeftMouseButton) || wm_key_is_down(WM_Key_MiddleMouseButton) || wm_key_is_down(WM_Key_RightMouseButton);
        acts = wheelhouse_touch_finger(ws->touch, phase, event->finger, event->pos.x, event->pos.y, under, mouse_down, event->timestamp_us);
      }
      uishell_touch_act(arena, ws, acts, event->timestamp_us, &out);
      continue;
    }
    if(known && ws->touch)
    {
      B32 button = event->key == WM_Key_LeftMouseButton || event->key == WM_Key_MiddleMouseButton || event->key == WM_Key_RightMouseButton;
      B32 mouse = event->kind == WM_EventKind_MouseMove || event->kind == WM_EventKind_Scroll || event->kind == WM_EventKind_Magnify ||
                  (button && (event->kind == WM_EventKind_Press || event->kind == WM_EventKind_Release));
      if(mouse && wheelhouse_touch_down(ws->touch)) { continue; }
      if(mouse) { ws->touch_pointing = 0; }
    }
    DLLPushBack(out.first, out.last, event);
    out.count += 1;
  }
  out.wait_time_us = events->wait_time_us;
  out.frame_ready = events->frame_ready;
  U64 now_us = now_time_us();
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    if(!ws->touch) { continue; }
    uishell_touch_act(arena, ws, wheelhouse_touch_frame(ws->touch, now_us), now_us, &out);
    U64 due_us = wheelhouse_touch_due_us(ws->touch, now_us);
    if(due_us != 0 && due_us <= now_us) { rd_request_frame(); }
    else if(due_us != 0) { rd_request_frame_at(due_us); }
  }
  *events = out;
}

// Where the window's pointer is: a finger's place after a touch, until the
// mouse moves again.
internal Vec2F32
uishell_pointer_from_window(RD_WindowState *ws)
{
  return ws->touch_pointing ? ws->touch_pointer : wm_mouse_from_window(ws->os);
}
