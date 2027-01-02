// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

////////////////////////////////
//~ Windows and Their Facts

internal RIG_WM_Window *
rig_wm_window_from_handle(WM_Window handle)
{
  return (RIG_WM_Window *)handle.u64[0];
}

internal WM_Window
rig_wm_handle_from_window(RIG_WM_Window *window)
{
  return (WM_Window){(U64)window};
}

internal RIG_WM_Window *
rig_wm_window_from_id(U32 id)
{
  for(RIG_WM_Window *window = rig_wm_state->first_window; id != 0 && window != 0; window = window->next)
  {
    if(window->id == id) { return window; }
    for(RIG_WM_Window *popup = window->first_popup; popup != 0; popup = popup->next_popup)
    { if(popup->id == id) { return popup; } }
  }
  return 0;
}

internal RIG_WM_Window *
rig_wm_focused_window(void)
{
  RIG_WM_Window *window = rig_wm_state->first_window;
  for(; window != 0 && !window->facts.focused;) { window = window->next; }
  return window;
}

internal RIG_WM_Window *
rig_wm_window_alloc(void)
{
  RIG_WM_Window *window = rig_wm_state->free_window;
  if(window != 0) { SLLStackPop(rig_wm_state->free_window); }
  else { window = push_array_no_zero(rig_wm_state->arena, RIG_WM_Window, 1); }
  MemoryZeroStruct(window);
  return window;
}

internal void
rig_wm_facts_from_layer(RIG_WM_Window *window, WheelhouseWindowFacts *from)
{
  WM_WindowFacts *to = &window->facts;
  RIG_WM_Window *owner = window->owner;
  to->client_rect = r2f32p(0, 0, from->width, from->height);
  // A popup is placed on its owner, whose own frame its content fills.
  Vec2F32 p = owner == 0 ? v2f32(from->place.x, rig_wm_state->system.primary_height - from->place.y - from->place.height)
                         : v2f32(owner->facts.window_rect.x0 + from->place.x, owner->facts.window_rect.y1 - from->place.y - from->place.height);
  to->window_rect = r2f32p(p.x, p.y, p.x + from->place.width, p.y + from->place.height);
  to->layout_scale = 1.f;
  to->backing_scale = from->scale;
  to->monitor.u64[0] = from->monitor;
  to->refresh_hz = from->refresh_hz;
  to->focused = from->focused;
  to->minimized = from->minimized;
  to->shown = from->shown;
  to->visible = from->visible && mac_wm_screen_is_seen();
  to->corner_radius = from->corner_radius;
  to->fullscreen = from->fullscreen;
  to->maximized = from->maximized;
  to->live_resize = from->resizing;
  B32 system_buttons = window->custom_border && rig_wm_state->system_buttons;
  to->draw_title_bar_controls = !system_buttons;
  to->title_bar_left_padding = system_buttons && !from->fullscreen ? Max(from->controls_right + 16.f, 88.f) : 0;
  window->mouse = v2f32(from->mouse_x, from->mouse_y);
}

internal void
rig_wm_read_facts(void)
{
  Temp scratch = scratch_begin(0, 0);
  U64 count = 0;
  for(RIG_WM_Window *w = rig_wm_state->first_window; w != 0; w = w->next)
  {
    count += 1;
    for(RIG_WM_Window *p = w->first_popup; p != 0; p = p->next_popup) { count += 1; }
  }
  RIG_WM_Window **windows = push_array(scratch.arena, RIG_WM_Window *, count + 1);
  U32 *ids = push_array(scratch.arena, U32, count + 1);
  WheelhouseWindowFacts *facts = push_array(scratch.arena, WheelhouseWindowFacts, count + 1);
  U64 i = 0;
  for(RIG_WM_Window *w = rig_wm_state->first_window; w != 0; w = w->next)
  {
    windows[i++] = w;
    for(RIG_WM_Window *p = w->first_popup; p != 0; p = p->next_popup) { windows[i++] = p; }
  }
  for(i = 0; i < count; i += 1) { ids[i] = windows[i]->id; }
  wheelhouse_window_read(ids, count, facts, &rig_wm_state->system);
  rig_wm_state->system_info.double_click_time = rig_wm_state->system.double_click;
  rig_wm_state->system_info.caret_blink_time = rig_wm_state->system.caret_blink;
  rig_wm_state->system_info.scroll_bars_always_shown = rig_wm_state->system.scroll_bars_always;
  for(i = 0; i < count; i += 1) { rig_wm_facts_from_layer(windows[i], &facts[i]); }
  scratch_end(scratch);
}

internal WheelhouseWindowText
rig_wm_text(String8 string)
{
  return (WheelhouseWindowText){string.str, string.size};
}

internal String8
rig_wm_string(WheelhouseWindowText text)
{
  return str8((U8 *)text.str, text.size);
}

internal WheelhouseWindowRect
rig_wm_rect(Rng2F32 rect)
{
  return (WheelhouseWindowRect){rect.x0, rect.y0, rect.x1 - rect.x0, rect.y1 - rect.y0};
}

internal WheelhouseWindowChrome
rig_wm_chrome(RIG_WM_Window *window)
{
  return (WheelhouseWindowChrome){window->title_thickness, window->controls, window->control_count, rig_wm_state->system_buttons};
}

internal void
rig_wm_place_popup(RIG_WM_Window *popup)
{
  popup->popup_dirty = 0;
  WheelhouseWindowPopup place =
  {
    .rect = rig_wm_rect(popup->popup_rect),
    .blur = rig_wm_rect(popup->popup_blur),
    .blur_radius = popup->popup_blur_radius,
    .blur_opacity = popup->popup_blur_opacity,
    .blur_dark = popup->popup_blur_dark,
    .input = popup->popup_input,
    .input_count = popup->popup_input_count,
  };
  wheelhouse_window_popup_place(popup->id, popup->popup_shown ? &place : 0);
}

internal void
rig_wm_commit(void)
{
  for(RIG_WM_Window *w = rig_wm_state->first_window; w != 0; w = w->next)
  {
    if(w->custom_border)
    {
      WheelhouseWindowChrome chrome = rig_wm_chrome(w);
      U64 hash = u64_djb2_hash_from_str8(str8_struct(&chrome.bar));
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&chrome.system_buttons));
      hash = u64_djb2_hash_from_seed_str8(hash, str8((U8 *)w->controls, w->control_count*sizeof(w->controls[0])));
      if(hash != w->chrome_hash) { w->chrome_hash = hash; wheelhouse_window_set_chrome(w->id, &chrome); }
    }
    for(RIG_WM_Window *p = w->first_popup; p != 0; p = p->next_popup) { if(p->popup_dirty) { rig_wm_place_popup(p); } }
  }
}

////////////////////////////////
//~ Events

// USB's numbers for keys, as rigging-window names them.
internal WM_Key
rig_wm_key_from_usb(U32 usb, B32 *right_sided_out)
{
  local_persist read_only U8 keys[0x68] =
  {
    [0x04] = WM_Key_A, [0x05] = WM_Key_B, [0x06] = WM_Key_C, [0x07] = WM_Key_D, [0x08] = WM_Key_E, [0x09] = WM_Key_F,
    [0x0a] = WM_Key_G, [0x0b] = WM_Key_H, [0x0c] = WM_Key_I, [0x0d] = WM_Key_J, [0x0e] = WM_Key_K, [0x0f] = WM_Key_L,
    [0x10] = WM_Key_M, [0x11] = WM_Key_N, [0x12] = WM_Key_O, [0x13] = WM_Key_P, [0x14] = WM_Key_Q, [0x15] = WM_Key_R,
    [0x16] = WM_Key_S, [0x17] = WM_Key_T, [0x18] = WM_Key_U, [0x19] = WM_Key_V, [0x1a] = WM_Key_W, [0x1b] = WM_Key_X,
    [0x1c] = WM_Key_Y, [0x1d] = WM_Key_Z,
    [0x1e] = WM_Key_1, [0x1f] = WM_Key_2, [0x20] = WM_Key_3, [0x21] = WM_Key_4, [0x22] = WM_Key_5,
    [0x23] = WM_Key_6, [0x24] = WM_Key_7, [0x25] = WM_Key_8, [0x26] = WM_Key_9, [0x27] = WM_Key_0,
    [0x28] = WM_Key_Return, [0x29] = WM_Key_Esc, [0x2a] = WM_Key_Backspace, [0x2b] = WM_Key_Tab, [0x2c] = WM_Key_Space,
    [0x2d] = WM_Key_Minus, [0x2e] = WM_Key_Equal, [0x2f] = WM_Key_LeftBracket, [0x30] = WM_Key_RightBracket,
    [0x31] = WM_Key_BackSlash, [0x33] = WM_Key_Semicolon, [0x34] = WM_Key_Quote, [0x35] = WM_Key_Tick,
    [0x36] = WM_Key_Comma, [0x37] = WM_Key_Period, [0x38] = WM_Key_Slash, [0x39] = WM_Key_CapsLock,
    [0x3a] = WM_Key_F1, [0x3b] = WM_Key_F2, [0x3c] = WM_Key_F3, [0x3d] = WM_Key_F4, [0x3e] = WM_Key_F5, [0x3f] = WM_Key_F6,
    [0x40] = WM_Key_F7, [0x41] = WM_Key_F8, [0x42] = WM_Key_F9, [0x43] = WM_Key_F10, [0x44] = WM_Key_F11, [0x45] = WM_Key_F12,
    [0x49] = WM_Key_Insert, [0x4a] = WM_Key_Home, [0x4b] = WM_Key_PageUp, [0x4c] = WM_Key_Delete, [0x4d] = WM_Key_End, [0x4e] = WM_Key_PageDown,
    [0x4f] = WM_Key_Right, [0x50] = WM_Key_Left, [0x51] = WM_Key_Down, [0x52] = WM_Key_Up,
    [0x53] = WM_Key_NumLock, [0x54] = WM_Key_NumSlash, [0x55] = WM_Key_NumStar, [0x56] = WM_Key_NumMinus, [0x57] = WM_Key_NumPlus,
    [0x58] = WM_Key_Return,
    [0x59] = WM_Key_Num1, [0x5a] = WM_Key_Num2, [0x5b] = WM_Key_Num3, [0x5c] = WM_Key_Num4, [0x5d] = WM_Key_Num5,
    [0x5e] = WM_Key_Num6, [0x5f] = WM_Key_Num7, [0x60] = WM_Key_Num8, [0x61] = WM_Key_Num9, [0x62] = WM_Key_Num0, [0x63] = WM_Key_NumPeriod,
  };
  local_persist read_only U8 modifiers[4] = {WM_Key_Ctrl, WM_Key_Shift, WM_Key_Alt, WM_Key_Ctrl};
  StaticAssert(WM_Key_COUNT <= 256, rig_wm_keys_fit);
  *right_sided_out = 0;
  if(usb < ArrayCount(keys)) { return (WM_Key)keys[usb]; }
  // As the Mac's own layer has them: F17 and up are no key.
  if(0x68 <= usb && usb <= 0x6b) { return (WM_Key)(WM_Key_F13 + (usb - 0x68)); }
  if(0xe0 <= usb && usb <= 0xe7)
  {
    *right_sided_out = usb >= 0xe4;
    return (WM_Key)modifiers[usb & 3];
  }
  return WM_Key_Null;
}

internal WM_Modifiers
rig_wm_modifiers(U32 mods)
{
  WM_Modifiers result = 0;
  if(mods & WHEELHOUSE_WINDOW_CTRL)  { result |= WM_Modifier_Ctrl; }
  if(mods & WHEELHOUSE_WINDOW_SHIFT) { result |= WM_Modifier_Shift; }
  if(mods & WHEELHOUSE_WINDOW_ALT)   { result |= WM_Modifier_Alt; }
  if(mods & WHEELHOUSE_WINDOW_SUPER) { result |= WM_Modifier_Super; }
  return result;
}

internal WM_Event *
rig_wm_push_event(WM_EventKind kind, RIG_WM_Window *window, WM_Modifiers modifiers)
{
  WM_Event *event = wm_event_list_push_new(rig_wm_state->event_arena, &rig_wm_state->events, kind);
  event->window = rig_wm_handle_from_window(window);
  event->modifiers = modifiers;
  return event;
}

internal void
rig_wm_push_wakeup(void)
{
  rig_wm_push_event(WM_EventKind_Wakeup, rig_wm_focused_window(), 0);
}

internal void
rig_wm_push_key(RIG_WM_Window *window, WheelhouseWindowEvent *from)
{
  B32 right_sided = 0;
  WM_Key key = rig_wm_key_from_usb(from->key, &right_sided);
  WM_Modifiers modifiers = rig_wm_modifiers(from->mods);
  // Command sends no press of its own.
  if(from->key == 0xe3 || from->key == 0xe7) { rig_wm_push_event(WM_EventKind_ModifiersChange, window, modifiers); return; }
  B32 is_modifier = from->key >= 0xe0, down = from->down;
  if(is_modifier)
  {
    // The two sides are one key here: it is down while either is.
    WM_Modifiers held = key == WM_Key_Shift ? WM_Modifier_Shift : key == WM_Key_Alt ? WM_Modifier_Alt : WM_Modifier_Ctrl;
    down = !!(modifiers & held);
    if(rig_wm_state->key_is_down[key] == down) { return; }
  }
  WM_Event *event = rig_wm_push_event(down ? WM_EventKind_Press : WM_EventKind_Release, window, modifiers);
  event->key = key;
  event->right_sided = right_sided;
  event->is_repeat = from->repeat;
  event->repeat_count = !is_modifier;
  if(key != WM_Key_Null) { rig_wm_state->key_is_down[key] = down; }
}

internal void
rig_wm_push_text(RIG_WM_Window *window, WheelhouseWindowEvent *from)
{
  B32 right_sided = 0;
  WM_Key key = rig_wm_key_from_usb(from->key, &right_sided);
  String8 text = rig_wm_string(from->text);
  for(U64 off = 0; off < text.size;)
  {
    UnicodeDecode decode = utf8_decode(text.str + off, text.size - off);
    if(decode.inc == 0) { break; }
    off += decode.inc;
    WM_Event *event = rig_wm_push_event(WM_EventKind_Text, window, rig_wm_modifiers(from->mods));
    event->character = decode.codepoint;
    event->source_key = key;
  }
}

internal void
rig_wm_push_mouse(RIG_WM_Window *window, WheelhouseWindowEvent *from)
{
  WM_Key key = from->button == 1 ? WM_Key_LeftMouseButton : from->button == 2 ? WM_Key_RightMouseButton : WM_Key_MiddleMouseButton;
  WM_EventKind kind = WM_EventKind_MouseMove;
  if(from->phase == WHEELHOUSE_WINDOW_BEGIN) { kind = WM_EventKind_Press; }
  if(from->phase == WHEELHOUSE_WINDOW_END) { kind = WM_EventKind_Release; }
  if(kind != WM_EventKind_MouseMove || from->phase == WHEELHOUSE_WINDOW_CANCEL)
  { rig_wm_state->key_is_down[key] = kind == WM_EventKind_Press; }
  // A menu or a resize had its release: WM_EventKind_MenuOpen has said so.
  if(from->phase == WHEELHOUSE_WINDOW_CANCEL) { return; }
  WM_Event *event = rig_wm_push_event(kind, window, rig_wm_modifiers(from->mods));
  event->pos = v2f32(from->x, from->y);
  if(kind != WM_EventKind_MouseMove) { event->key = key; }
}

internal void
rig_wm_push_finger(RIG_WM_Window *window, WheelhouseWindowEvent *from)
{
  WM_TouchPhase phase = from->phase == WHEELHOUSE_WINDOW_BEGIN ? WM_TouchPhase_Begin :
                        from->phase == WHEELHOUSE_WINDOW_END ? WM_TouchPhase_End :
                        from->phase == WHEELHOUSE_WINDOW_CANCEL ? WM_TouchPhase_Cancel : WM_TouchPhase_Move;
  // One cancel is every finger's.
  WM_Event *last = rig_wm_state->events.last;
  if(phase == WM_TouchPhase_Cancel && last != 0 && last->kind == WM_EventKind_Touch && last->touch_phase == phase &&
     last->window.u64[0] == (U64)window) { return; }
  WM_Event *event = rig_wm_push_event(WM_EventKind_Touch, window, rig_wm_modifiers(from->mods));
  event->touch_phase = phase;
  event->finger = from->id;
  event->pos = v2f32(from->x, from->y);
  // Several come in one turn, and a glide's speed is in when each happened.
  event->timestamp_us -= (U64)(Clamp(0, from->age, 1.0)*1000000.0);
}

internal void
rig_wm_push_menu_command(RIG_WM_Window *window, String8 command_name, Vec2F32 pos)
{
  if(window == 0) { return; }
  WM_Event *event = rig_wm_push_event(WM_EventKind_MenuCommand, window, 0);
  event->string = command_name;
  event->pos = pos;
}

// A window's facts are other than its last events said. Its place alone needs
// no frame.
internal void
rig_wm_push_change(RIG_WM_Window *window)
{
  if(window->owner != 0) { return; }
  WM_WindowFacts told = window->told;
  window->told = window->facts;
  if(told.focused && !window->facts.focused) { rig_wm_push_event(WM_EventKind_WindowLoseFocus, window, 0); }
  told.window_rect = window->facts.window_rect;
  told.live_resize = window->facts.live_resize;
  if(!window->facts.focused) { told.focused = 0; }
  if(!MemoryMatchStruct(&told, &window->facts)) { rig_wm_push_wakeup(); }
}

// Builds a frame from inside AppKit's loop, which holds up the wait.
internal void
rig_wm_live_frame(void)
{
  if(rig_wm_state->in_live_frame || rig_wm_state->suppress_live_frames) { return; }
  U64 begin_us = now_time_us();
  rig_wm_state->in_live_frame = 1;
  rig_wm_read_facts();
  update_live();
  rig_wm_commit();
  rig_wm_state->in_live_frame = 0;
  rig_wm_state->live_us += now_time_us() - begin_us;
}

internal uint32_t
rig_wm_turn(WheelhouseWindowEvent const *events, size_t count)
{
  rig_wm_read_facts();
  B32 end = 0;
  for(U64 i = 0; i < count; i += 1)
  {
    WheelhouseWindowEvent event = events[i];
    RIG_WM_Window *window = rig_wm_window_from_id(event.window);
    Vec2F32 pos = v2f32(event.x, event.y);
    switch(event.kind)
    {
      default:{}break;
      case WHEELHOUSE_WINDOW_EVENT_KEY:    {rig_wm_push_key(window, &event);}break;
      case WHEELHOUSE_WINDOW_EVENT_TEXT:   {rig_wm_push_text(window, &event);}break;
      case WHEELHOUSE_WINDOW_EVENT_MOUSE:  {rig_wm_push_mouse(window, &event);}break;
      case WHEELHOUSE_WINDOW_EVENT_FINGER: {rig_wm_push_finger(window, &event);}break;
      case WHEELHOUSE_WINDOW_EVENT_SCROLL:
      {
        WM_Event *to = rig_wm_push_event(WM_EventKind_Scroll, window, rig_wm_modifiers(event.mods));
        to->pos = pos;
        to->delta = v2f32(-event.dx, -event.dy);
        to->scroll_is_precise = event.precise;
      }break;
      case WHEELHOUSE_WINDOW_EVENT_MAGNIFY:
      {
        WM_Event *to = rig_wm_push_event(WM_EventKind_Magnify, window, rig_wm_modifiers(event.mods));
        to->pos = pos;
        to->delta = v2f32(event.dx, 0);
      }break;
      case WHEELHOUSE_WINDOW_EVENT_CHANGED: {if(window != 0) { rig_wm_push_change(window); }}break;
      case WHEELHOUSE_WINDOW_EVENT_EDITED:  {rig_wm_push_wakeup();}break;
      case WHEELHOUSE_WINDOW_EVENT_CLOSE:
      {
        // The last window's close button quits.
        if(rig_wm_state->first_window == rig_wm_state->last_window) { rig_wm_push_menu_command(window, str8_lit("exit"), v2f32(0, 0)); break; }
        if(window != 0) { wm_window_focus(rig_wm_handle_from_window(window)); }
        rig_wm_push_menu_command(window, str8_lit("window_close_menu"), v2f32(0, window != 0 ? Max(window->title_thickness, 28.f) : 0));
      }break;
      case WHEELHOUSE_WINDOW_EVENT_FILES:
      {
        String8List paths = {0};
        for(String8 rest = rig_wm_string(event.text); rest.size != 0;)
        {
          U64 size = 0;
          for(;size < rest.size && rest.str[size] != 0;) { size += 1; }
          if(size != 0) { str8_list_push(rig_wm_state->event_arena, &paths, path_normalized_from_string(rig_wm_state->event_arena, str8_prefix(rest, size))); }
          rest = str8_skip(rest, size + 1);
        }
        WM_Event *to = rig_wm_push_event(WM_EventKind_FileDrop, window, 0);
        to->pos = pos;
        to->strings = paths;
      }break;
      case WHEELHOUSE_WINDOW_EVENT_MENU_OPEN: {rig_wm_push_event(WM_EventKind_MenuOpen, 0, 0);}break;
      case WHEELHOUSE_WINDOW_EVENT_MENU:
      { if(event.id < rig_wm_state->command_count) { rig_wm_push_menu_command(window, rig_wm_state->commands[event.id], v2f32(0, 0)); } }break;
      case WHEELHOUSE_WINDOW_EVENT_QUIT:
      {
        if(window == 0) { window = rig_wm_state->first_window; }
        rig_wm_push_menu_command(window, str8_lit("exit"), v2f32(0, 0));
        // With no window there is no frame to run it.
        end |= window == 0;
      }break;
      case WHEELHOUSE_WINDOW_EVENT_WOKEN:
      {
        if(event.id & RIG_WM_FRAME) { rig_wm_state->events.frame_ready = 1; }
        if(event.id & RIG_WM_WAKE) { rig_wm_push_wakeup(); }
      }break;
    }
  }
  // The steps of a live resize, and one when it ends.
  B32 resizing = 0;
  for(RIG_WM_Window *window = rig_wm_state->first_window; window != 0; window = window->next) { resizing |= window->facts.live_resize; }
  if(resizing || rig_wm_state->was_resizing) { rig_wm_live_frame(); }
  rig_wm_state->was_resizing = resizing;
  return end;
}

// The Mac's own layer adds these after what came from AppKit's queue, in this
// order. The UI cancels what a menu's opening cancels before its command.
internal U64
rig_wm_event_class(WM_Event *event)
{
  switch(event->kind)
  {
    default:                           return 0;
    case WM_EventKind_Touch:           return 1;
    case WM_EventKind_WindowLoseFocus: return 2;
    case WM_EventKind_MenuOpen:        return 3;
    case WM_EventKind_MenuCommand:     return 4;
    case WM_EventKind_FileDrop:        return 5;
  }
}

internal WM_EventList
rig_wm_take_events(Arena *arena)
{
  WM_EventList *from = &rig_wm_state->events, result = {.frame_ready = from->frame_ready};
  for(U64 class = 0; class <= 5 && result.count < from->count; class += 1)
  {
    for(WM_Event *event = from->first; event != 0; event = event->next)
    {
      if(rig_wm_event_class(event) != class) { continue; }
      WM_Event *copy = push_array(arena, WM_Event, 1);
      MemoryCopyStruct(copy, event);
      copy->strings = str8_list_copy(arena, &event->strings);
      DLLPushBack(result.first, result.last, copy);
      result.count += 1;
    }
  }
  MemoryZeroStruct(from);
  arena_clear(rig_wm_state->event_arena);
  return result;
}

internal WM_EventList
wm_get_events(Arena *arena, B32 wait)
{
  U64 timeout_us = wait ? wm_take_wait_timeout_us() : 0;
  // A frame inside a live resize has the events there are.
  if(!wheelhouse_window_busy())
  {
    rig_wm_commit();
    rig_wm_state->live_us = 0;
    U64 begin_us = now_time_us();
    if(wheelhouse_window_step(timeout_us)) { exit(0); }
    U64 took_us = now_time_us() - begin_us;
    rig_wm_read_facts();
    WM_EventList result = rig_wm_take_events(arena);
    result.wait_time_us = wait ? took_us - Min(took_us, rig_wm_state->live_us) : 0;
    return result;
  }
  return rig_wm_take_events(arena);
}

internal void
wm_send_wakeup_event(void)
{
  wm_count_wakeup();
  wheelhouse_window_wake(RIG_WM_WAKE);
}

internal B32
wm_send_frame_ready_event(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  // AppKit's resize loop runs until the mouse is let go, so the frame is
  // built here.
  if(window != 0 && window->facts.live_resize && !wheelhouse_window_busy()) { rig_wm_live_frame(); }
  else { wheelhouse_window_wake(RIG_WM_FRAME); }
  return 1;
}

internal WM_Modifiers
wm_get_modifiers(void)
{
  return rig_wm_modifiers(rig_wm_state->system.mods);
}

internal B32
wm_key_is_down(WM_Key key)
{
  return key < WM_Key_COUNT && rig_wm_state->key_is_down[key];
}

internal Vec2F32
wm_mouse_from_window(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  return window != 0 ? window->mouse : v2f32(0, 0);
}

////////////////////////////////
//~ Text Input

internal WheelhouseWindowRange
rig_wm_range(Rng1U64 range)
{
  return range.min == max_U64 ? (WheelhouseWindowRange){max_U32, max_U32} : (WheelhouseWindowRange){(U32)range.min, (U32)range.max};
}

internal Rng1U64
rig_wm_rng(WheelhouseWindowRange range)
{
  return range.start == max_U32 ? r1u64(max_U64, max_U64) : r1u64(range.start, range.end);
}

// The layer asks for one only where there is one.
internal WM_TextInput *
rig_wm_text_input(U32 id)
{
  return &rig_wm_window_from_id(id)->text_input;
}

internal uint32_t
rig_wm_text_state(uint32_t id, WheelhouseWindowTextState *out)
{
  RIG_WM_Window *window = rig_wm_window_from_id(id);
  if(window == 0 || window->text_input.user == 0) { return 0; }
  WM_TextInputState state = window->text_input.state(window->text_input.user);
  *out = (WheelhouseWindowTextState)
  {
    .input = (U64)window->text_input.user,
    .len = (U32)state.count,
    .selected = rig_wm_range(state.selected),
    .marked = rig_wm_range(state.marked),
    .caret = rig_wm_rect(window->text_input.caret),
  };
  return 1;
}

internal WheelhouseWindowText
rig_wm_text_text(uint32_t id, WheelhouseWindowRange range, WheelhouseWindowRange *actual)
{
  WM_TextInput *input = rig_wm_text_input(id);
  Rng1U64 found = {0};
  String8 text = input->text(input->user, rig_wm_rng(range), &found);
  *actual = rig_wm_range(found);
  return rig_wm_text(text);
}

internal WheelhouseWindowRect
rig_wm_text_rect(uint32_t id, WheelhouseWindowRange range, WheelhouseWindowRange *actual)
{
  WM_TextInput *input = rig_wm_text_input(id);
  Rng1U64 found = {0};
  Rng2F32 rect = input->rect(input->user, rig_wm_rng(range), &found);
  *actual = rig_wm_range(found);
  return rig_wm_rect(rect);
}

internal uint32_t
rig_wm_text_index_at(uint32_t id, float x, float y)
{
  WM_TextInput *input = rig_wm_text_input(id);
  return (U32)input->index_at(input->user, v2f32(x, y));
}

internal void
rig_wm_text_insert(uint32_t id, WheelhouseWindowText text, WheelhouseWindowRange over)
{
  WM_TextInput *input = rig_wm_text_input(id);
  input->insert(input->user, rig_wm_string(text), rig_wm_rng(over));
}

internal void
rig_wm_text_mark(uint32_t id, WheelhouseWindowText text, WheelhouseWindowRange selected, WheelhouseWindowRange clause, WheelhouseWindowRange over)
{
  WM_TextInput *input = rig_wm_text_input(id);
  input->mark(input->user, rig_wm_string(text), rig_wm_rng(selected), rig_wm_rng(clause), rig_wm_rng(over));
}

internal void
rig_wm_text_finish(uint32_t id)
{
  WM_TextInput *input = rig_wm_text_input(id);
  input->finish(input->user);
}

internal void
wm_window_set_text_input(WM_Window handle, WM_TextInput *input)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window == 0 || window->id == 0 || window->owner != 0) { return; }
  WM_TextInput old = window->text_input;
  window->text_input = input != 0 ? *input : (WM_TextInput){0};
  if(old.user != 0 && old.user != window->text_input.user && old.state(old.user).marked.min != max_U64)
  {
    old.finish(old.user);
    wm_send_wakeup_event();
  }
  wheelhouse_window_text_acted();
}

////////////////////////////////
//~ @os_hooks Main Initialization API (Implemented Per-OS)

internal B32
wm_init(CmdLine *cmdln)
{
  Arena *arena = arena_alloc();
  rig_wm_state = push_array(arena, RIG_WM_State, 1);
  rig_wm_state->arena = arena;
  rig_wm_state->event_arena = arena_alloc();
  rig_wm_state->system_buttons = 1;
  rig_wm_state->system_info.default_refresh_rate = 60.f;
  WheelhouseWindowHost host =
  {
    .turn = rig_wm_turn,
    .text_state = rig_wm_text_state,
    .text = rig_wm_text_text,
    .text_rect = rig_wm_text_rect,
    .text_index_at = rig_wm_text_index_at,
    .text_insert = rig_wm_text_insert,
    .text_mark = rig_wm_text_mark,
    .text_finish = rig_wm_text_finish,
  };
  if(!wheelhouse_window_start(&host)) { return 0; }
  mac_wm_watch_screen(wm_send_wakeup_event);
  rig_wm_read_facts();
  wm_set_main_menu((WM_MenuArray){0});
  return 1;
}

internal B32
wm_quit_finished(void)
{
  // The text inputs are gone with the UI, and the layer would ask them.
  for(RIG_WM_Window *window = rig_wm_state != 0 ? rig_wm_state->first_window : 0; window != 0; window = window->next)
  { window->text_input = (WM_TextInput){0}; }
  wheelhouse_window_finish();
  return 1;
}

////////////////////////////////
//~ @os_hooks Graphics System Info (Implemented Per-OS)

internal WM_SystemInfo *wm_get_system_info(void) { return &rig_wm_state->system_info; }
internal B32 wm_reduce_motion(void)              { return !!rig_wm_state->system.reduce_motion; }
internal B32 wm_reduce_transparency(void)        { return !!rig_wm_state->system.reduce_transparency; }
internal B32 wm_increase_contrast(void)          { return !!rig_wm_state->system.increase_contrast; }
internal B32 wm_on_battery(void)                 { return mac_wm_on_battery(wm_send_wakeup_event); }

////////////////////////////////
//~ @os_hooks Clipboards (Implemented Per-OS)

internal void
wm_set_clipboard_text_impl(String8 string, String8 html)
{
  wheelhouse_window_copy(0, rig_wm_text(string), rig_wm_text(html));
}

internal String8
wm_get_clipboard_text_impl(Arena *arena)
{
  return push_str8_copy(arena, rig_wm_string(wheelhouse_window_paste(0)));
}

internal void
wm_set_selection_text(String8 string)
{
  wheelhouse_window_copy(1, rig_wm_text(string), rig_wm_text(str8_zero()));
}

internal String8
wm_get_selection_text(Arena *arena)
{
  return push_str8_copy(arena, rig_wm_string(wheelhouse_window_paste(1)));
}

internal B32
wm_apply_clipboard_write(U32 destination, B32 clear, String8 text)
{
  if(destination > 1) { return 0; }
  for(U64 off = 0; !clear && off < text.size;)
  {
    UnicodeDecode decode = utf8_decode(text.str + off, text.size - off);
    if(decode.inc == 0 || decode.codepoint == max_U32) { return 0; }
    off += decode.inc;
  }
  wheelhouse_window_copy(destination, rig_wm_text(clear ? str8_zero() : text), rig_wm_text(str8_zero()));
  return 1;
}

////////////////////////////////
//~ @os_hooks Windows (Implemented Per-OS)

internal WM_Window
wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title)
{
  RIG_WM_Window *window = rig_wm_window_alloc();
  window->custom_border = !!(flags & WM_WindowFlag_CustomBorder);
  Vec2F32 dim = dim_2f32(rect);
  NSRect content = NSMakeRect(rect.x0, rect.y0, dim.x, dim.y);
  // The rect is what is drawn in, on AppKit's desktop, which runs up.
  F32 top = (F32)NSMaxY(window->custom_border ? content : [NSWindow frameRectForContentRect:content styleMask:NSWindowStyleMaskTitled]);
  WheelhouseWindowRect place = {(F32)content.origin.x, rig_wm_state->system.primary_height - top, dim.x, dim.y};
  WheelhouseWindowChrome chrome = rig_wm_chrome(window);
  window->id = wheelhouse_window_open(rig_wm_text(title), &place, window->custom_border ? &chrome : 0);
  if(window->id == 0)
  {
    SLLStackPush(rig_wm_state->free_window, window);
    return wm_window_zero();
  }
  DLLPushBack(rig_wm_state->first_window, rig_wm_state->last_window, window);
  window->view = wheelhouse_window_view(window->id);
  rig_wm_read_facts();
  window->told = window->facts;
  return rig_wm_handle_from_window(window);
}

internal void
rig_wm_window_release(RIG_WM_Window *window)
{
  U32 id = window->id;
  MemoryZeroStruct(window);
  window->facts = wm_window_facts_nil;
  SLLStackPush(rig_wm_state->free_window, window);
  wheelhouse_window_close(id);
}

internal void
wm_window_close(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window == 0 || window->id == 0) { return; }
  if(window->owner != 0)
  {
    for(RIG_WM_Window **p = &window->owner->first_popup; *p != 0; p = &(*p)->next_popup)
    { if(*p == window) { *p = window->next_popup; break; } }
  }
  else
  {
    for(RIG_WM_Window *popup = window->first_popup, *next = 0; popup != 0; popup = next)
    {
      next = popup->next_popup;
      rig_wm_window_release(popup);
    }
    DLLRemove(rig_wm_state->first_window, rig_wm_state->last_window, window);
  }
  rig_wm_window_release(window);
  rig_wm_read_facts();
}

internal void
wm_window_set_title(WM_Window handle, String8 title)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { wheelhouse_window_set_title(window->id, rig_wm_text(title)); }
}

internal B32 wm_set_application_icon(Vec2S32 dim, U8 *rgba) { return 0; }

internal void
wm_window_first_paint(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window == 0) { return; }
  wheelhouse_window_show(window->id);
  rig_wm_read_facts();
}

internal B32
wm_window_focus(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0)
  {
    wheelhouse_window_focus(window->id);
    rig_wm_read_facts();
  }
  return window != 0;
}

internal B32
wm_window_set_fullscreen(WM_Window handle, B32 fullscreen)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { wheelhouse_window_set_fullscreen(window->id, fullscreen); rig_wm_read_facts(); }
  return window != 0;
}

internal B32
wm_window_set_maximized(WM_Window handle, B32 maximized)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { wheelhouse_window_set_maximized(window->id, maximized); rig_wm_read_facts(); }
  return window != 0;
}

internal B32
wm_window_set_minimized(WM_Window handle, B32 minimized)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { wheelhouse_window_set_minimized(window->id, minimized); rig_wm_read_facts(); }
  return window != 0;
}

internal B32
wm_window_set_monitor(WM_Window handle, WM_Monitor monitor)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window == 0 || monitor.u64[0] == 0) { return 0; }
  wheelhouse_window_set_monitor(window->id, (U32)monitor.u64[0]);
  rig_wm_read_facts();
  return 1;
}

internal void
wm_window_clear_custom_border_data(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { window->title_thickness = 0; window->control_count = 0; }
}

internal void
wm_window_push_custom_title_bar(WM_Window handle, F32 thickness)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0) { window->title_thickness = thickness; }
}

// AppKit sees to the edges itself.
internal void wm_window_push_custom_edges(WM_Window handle, F32 thickness) {}

internal void
wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0 && window->control_count < RIG_WM_CONTROL_CAP) { window->controls[window->control_count++] = rig_wm_rect(rect); }
}

internal WM_WindowFacts *
wm_window_facts(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  return window != 0 ? &window->facts : &wm_window_facts_nil;
}

internal WM_NativeSurface
wm_native_surface(WM_Window handle)
{
  WM_NativeSurface result = {WM_NativeSurfaceKind_Cocoa};
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window != 0)
  {
    result.cocoa.view = window->view;
    result.cocoa.popup = window->owner != 0;
  }
  return result;
}

internal void wm_window_presented(WM_Window handle) {}
internal B32 wm_window_frame_ready(WM_Window handle) { return 1; }
internal B32 wm_window_frame_pending(WM_Window handle) { return 0; }

////////////////////////////////
//~ Popups

internal WM_Window
wm_window_popup_open(WM_Window owner_handle, U32 layer)
{
  StaticAssert(WM_PopupLayer_Card == WHEELHOUSE_WINDOW_LAYER_CARD && WM_PopupLayer_Menu == WHEELHOUSE_WINDOW_LAYER_MENU &&
               WM_PopupLayer_Tooltip == WHEELHOUSE_WINDOW_LAYER_TOOLTIP, rig_wm_layers_match);
  RIG_WM_Window *owner = rig_wm_window_from_handle(owner_handle);
  if(owner == 0 || owner->owner != 0) { return wm_window_zero(); }
  U32 id = wheelhouse_window_popup_open(owner->id, layer);
  if(id == 0) { return wm_window_zero(); }
  RIG_WM_Window *popup = rig_wm_window_alloc();
  popup->id = id;
  popup->owner = owner;
  popup->next_popup = owner->first_popup;
  owner->first_popup = popup;
  popup->view = wheelhouse_window_view(id);
  rig_wm_read_facts();
  return rig_wm_handle_from_window(popup);
}

internal RIG_WM_Window *
rig_wm_popup_from_handle(WM_Window handle)
{
  RIG_WM_Window *popup = rig_wm_window_from_handle(handle);
  return popup != 0 && popup->owner != 0 ? popup : 0;
}

internal B32
wm_window_popup_place(WM_Window handle, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust)
{
  RIG_WM_Window *popup = rig_wm_popup_from_handle(handle);
  if(popup == 0) { return 0; }
  // Every frame says it again. It goes with its owner, unless that resizes.
  Rng2F32 owner_rect = popup->owner->facts.window_rect;
  if(!shown && !popup->popup_shown) { return 1; }
  if(shown && popup->popup_shown && MemoryMatchStruct(&popup->popup_rect, &rect) && MemoryMatchStruct(&popup->popup_owner_rect, &owner_rect)) { return 1; }
  popup->popup_shown = shown;
  popup->popup_owner_rect = owner_rect;
  if(shown) { popup->popup_rect = rect; }
  rig_wm_place_popup(popup);
  rig_wm_read_facts();
  return 1;
}

internal Rng2F32
wm_window_popup_rect(WM_Window handle)
{
  RIG_WM_Window *popup = rig_wm_popup_from_handle(handle);
  return popup != 0 ? popup->popup_rect : r2f32p(0, 0, 0, 0);
}

internal B32
wm_window_popup_blur(WM_Window handle, Rng2F32 rect, F32 radius, F32 opacity, B32 dark)
{
  RIG_WM_Window *popup = rig_wm_popup_from_handle(handle);
  if(popup == 0) { return 0; }
  if(MemoryMatchStruct(&popup->popup_blur, &rect) && popup->popup_blur_radius == radius &&
     popup->popup_blur_opacity == opacity && popup->popup_blur_dark == dark) { return 1; }
  popup->popup_blur = rect;
  popup->popup_blur_radius = radius;
  popup->popup_blur_opacity = opacity;
  popup->popup_blur_dark = dark;
  popup->popup_dirty = 1;
  return 1;
}

internal B32
wm_window_popup_input(WM_Window handle, Rng2F32 *rects, U64 count)
{
  RIG_WM_Window *popup = rig_wm_popup_from_handle(handle);
  if(popup == 0) { return 0; }
  Rng2F32 input[RIG_WM_POPUP_INPUT_CAP] = {0};
  for(U64 i = 0; i < count; i += 1)
  {
    U64 slot = Min(i, (U64)RIG_WM_POPUP_INPUT_CAP-1);
    input[slot] = i > slot ? union_2f32(input[slot], rects[i]) : rects[i];
  }
  WheelhouseWindowRect next[RIG_WM_POPUP_INPUT_CAP] = {0};
  for EachElement(i, next) { next[i] = rig_wm_rect(input[i]); }
  U64 next_count = Min(count, (U64)RIG_WM_POPUP_INPUT_CAP);
  if(next_count == popup->popup_input_count && MemoryMatch(next, popup->popup_input, sizeof(next))) { return 1; }
  MemoryCopy(popup->popup_input, next, sizeof(next));
  popup->popup_input_count = next_count;
  popup->popup_dirty = 1;
  return 1;
}

internal Rng2F32
wm_window_popup_bounds(WM_Window owner_handle)
{
  RIG_WM_Window *owner = rig_wm_window_from_handle(owner_handle);
  if(owner == 0) { return r2f32p(0, 0, 0, 0); }
  WheelhouseWindowRect bounds = wheelhouse_window_popup_bounds(owner->id);
  return r2f32p(bounds.x, bounds.y, bounds.x + bounds.width, bounds.y + bounds.height);
}

////////////////////////////////
//~ @os_hooks Monitors (Implemented Per-OS)

internal WheelhouseWindowMonitor
rig_wm_monitor(WM_Monitor monitor)
{
  WheelhouseWindowMonitor result = {0};
  for(U64 i = 0; wheelhouse_window_monitor(i, &result); i += 1) { if(result.id == monitor.u64[0]) { return result; } }
  return (WheelhouseWindowMonitor){.scale = 1.f};
}

internal WM_MonitorArray
wm_push_monitors_array(Arena *arena)
{
  WM_MonitorArray result = {0};
  WheelhouseWindowMonitor monitor = {0};
  for(;wheelhouse_window_monitor(result.count, &monitor);) { result.count += 1; }
  result.v = push_array(arena, WM_Monitor, result.count);
  for(U64 i = 0; i < result.count && wheelhouse_window_monitor(i, &monitor); i += 1) { result.v[i].u64[0] = monitor.id; }
  return result;
}

// The one in use, as AppKit's main screen is, else the desktop's first.
internal WM_Monitor
wm_primary_monitor(void)
{
  RIG_WM_Window *window = rig_wm_focused_window();
  if(window != 0 && window->facts.monitor.u64[0] != 0) { return window->facts.monitor; }
  WheelhouseWindowMonitor monitor = {0};
  for(U64 i = 0; wheelhouse_window_monitor(i, &monitor) && !monitor.primary;) { i += 1; }
  return (WM_Monitor){monitor.id};
}

internal String8
wm_name_from_monitor(Arena *arena, WM_Monitor monitor)
{
  return push_str8_copy(arena, rig_wm_string(rig_wm_monitor(monitor).name));
}

internal Vec2F32
wm_dim_from_monitor(WM_Monitor monitor)
{
  WheelhouseWindowRect rect = rig_wm_monitor(monitor).rect;
  return v2f32(rect.width, rect.height);
}

internal F32
wm_dpi_from_monitor(WM_Monitor monitor)
{
  return 96.f*rig_wm_monitor(monitor).scale;
}

////////////////////////////////
//~ @os_hooks Application Menu (Implemented Per-OS)

internal U32
rig_wm_number_from_command(String8 name)
{
  RIG_WM_State *s = rig_wm_state;
  for(U64 i = 0; i < s->command_count; i += 1) { if(str8_match(s->commands[i], name, 0)) { return (U32)i; } }
  if(s->command_count == s->command_cap)
  {
    U64 cap = Max(64, s->command_cap*2);
    String8 *commands = push_array(s->arena, String8, cap);
    MemoryCopy(commands, s->commands, s->command_count*sizeof(String8));
    s->commands = commands;
    s->command_cap = cap;
  }
  s->commands[s->command_count] = push_str8_copy(s->arena, name);
  s->command_count += 1;
  return (U32)(s->command_count - 1);
}

internal WheelhouseWindowMenuItem
rig_wm_menu_item(WM_MenuItem *item, U32 level)
{
  if(item->kind == WM_MenuItemKind_Separator) { return (WheelhouseWindowMenuItem){.level = level}; }
  WheelhouseWindowMenuItem result =
  {
    .title = rig_wm_text(item->label),
    .level = level,
    .command = rig_wm_number_from_command(item->command_name),
    .shortcut = wm_menu_codepoint_from_key(item->shortcut_key),
    .disabled = item->disabled,
  };
  if(item->shortcut_modifiers & WM_Modifier_Ctrl)  { result.mods |= WHEELHOUSE_WINDOW_CTRL; }
  if(item->shortcut_modifiers & WM_Modifier_Shift) { result.mods |= WHEELHOUSE_WINDOW_SHIFT; }
  if(item->shortcut_modifiers & WM_Modifier_Alt)   { result.mods |= WHEELHOUSE_WINDOW_ALT; }
  if(item->shortcut_modifiers & WM_Modifier_Super) { result.mods |= WHEELHOUSE_WINDOW_SUPER; }
  return result;
}

internal B32
wm_set_main_menu(WM_MenuArray menu_array)
{
  Temp scratch = scratch_begin(0, 0);
  U64 cap = 2, count = 0;
  for(U64 i = 0; i < menu_array.count; i += 1) { cap += 1 + menu_array.menus[i].item_count; }
  WheelhouseWindowMenuItem *items = push_array(scratch.arena, WheelhouseWindowMenuItem, cap);
  // The program's own menu has Quit, with the keys the other menus give it.
  WM_MenuItem quit = {WM_MenuItemKind_Command, str8_lit("Quit " BUILD_TITLE), str8_lit("exit")};
  for(U64 i = 0; i < menu_array.count; i += 1)
  {
    for(U64 j = 0; j < menu_array.menus[i].item_count; j += 1)
    {
      WM_MenuItem *item = &menu_array.menus[i].items[j];
      if(!str8_match(item->command_name, quit.command_name, 0)) { continue; }
      quit.shortcut_key = item->shortcut_key;
      quit.shortcut_modifiers = item->shortcut_modifiers;
    }
  }
  items[count++] = (WheelhouseWindowMenuItem){.title = rig_wm_text(str8_lit(BUILD_TITLE))};
  items[count++] = rig_wm_menu_item(&quit, 1);
  for(U64 i = 0; rig_wm_state->native_menus && i < menu_array.count; i += 1)
  {
    WM_Menu *menu = &menu_array.menus[i];
    items[count++] = (WheelhouseWindowMenuItem){.title = rig_wm_text(menu->label)};
    for(U64 j = 0; j < menu->item_count; j += 1)
    {
      WM_MenuItem *item = &menu->items[j];
      if(item->kind == WM_MenuItemKind_Null || str8_match(item->command_name, quit.command_name, 0)) { continue; }
      items[count++] = rig_wm_menu_item(item, 1);
    }
  }
  wheelhouse_window_set_menus(items, count);
  scratch_end(scratch);
  return 1;
}

internal void
wm_window_open_text_menu(WM_Window handle, WM_Menu *menu, Vec2F32 pos)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  if(window == 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  WheelhouseWindowMenuItem *items = push_array(scratch.arena, WheelhouseWindowMenuItem, menu->item_count);
  for(U64 i = 0; i < menu->item_count; i += 1) { items[i] = rig_wm_menu_item(&menu->items[i], 1); }
  wheelhouse_window_open_menu(window->id, items, menu->item_count, pos.x, pos.y);
  scratch_end(scratch);
}

internal B32 wm_application_menu_bar_is_native(void) { return rig_wm_state->native_menus; }

internal B32
wm_set_preferred_native_menu_bar(B32 enabled)
{
  if(rig_wm_state->native_menus != enabled)
  {
    rig_wm_state->native_menus = enabled;
    if(!enabled) { wm_set_main_menu((WM_MenuArray){0}); }
  }
  return 1;
}

internal B32
wm_set_preferred_window_decorations(B32 enabled)
{
  if(rig_wm_state->system_buttons != enabled)
  {
    rig_wm_state->system_buttons = enabled;
    rig_wm_commit();
    rig_wm_read_facts();
  }
  return 1;
}

////////////////////////////////
//~ @os_hooks Cursors (Implemented Per-OS)

internal void
wm_set_cursor(WM_Cursor cursor)
{
  local_persist read_only U8 cursors[WM_Cursor_COUNT] =
  {
    [WM_Cursor_Pointer]         = WHEELHOUSE_WINDOW_CURSOR_ARROW,
    [WM_Cursor_IBar]            = WHEELHOUSE_WINDOW_CURSOR_TEXT,
    [WM_Cursor_LeftRight]       = WHEELHOUSE_WINDOW_CURSOR_LEFT_RIGHT,
    [WM_Cursor_UpDown]          = WHEELHOUSE_WINDOW_CURSOR_UP_DOWN,
    [WM_Cursor_DownRight]       = WHEELHOUSE_WINDOW_CURSOR_DOWN_RIGHT,
    [WM_Cursor_UpRight]         = WHEELHOUSE_WINDOW_CURSOR_UP_RIGHT,
    [WM_Cursor_UpDownLeftRight] = WHEELHOUSE_WINDOW_CURSOR_MOVE,
    [WM_Cursor_HandPoint]       = WHEELHOUSE_WINDOW_CURSOR_HAND,
    [WM_Cursor_Disabled]        = WHEELHOUSE_WINDOW_CURSOR_NO,
  };
  wheelhouse_window_set_cursor(cursor < WM_Cursor_COUNT ? cursors[cursor] : 0);
}

////////////////////////////////
//~ @os_hooks Native User-Facing Graphical Messages, Shell Operations

internal void
wm_graphical_message(B32 error, String8 title, String8 message)
{
  mac_graphical_message(title, message);
  rig_wm_read_facts();
}

internal NSWindow *
rig_wm_ns_window(WM_Window handle)
{
  RIG_WM_Window *window = rig_wm_window_from_handle(handle);
  return window != 0 ? [(NSView *)window->view window] : 0;
}

internal U64
wm_request_message(WM_Window window, B32 error, String8 title, String8 message)
{
  return mac_request_message(rig_wm_ns_window(window), title, message);
}

internal U64
wm_request_file(WM_Window window, String8 initial_path)
{
  return mac_request_file(rig_wm_ns_window(window), initial_path);
}

internal B32 wm_show_in_filesystem_ui(String8 path) { return mac_show_in_filesystem_ui(path); }
internal B32 wm_open_in_browser(String8 url) { return mac_open_in_browser(url); }
