// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Generated Code

#include "window_manager/generated/window_manager.meta.c"

////////////////////////////////
//~ rjf: Handle Type Helpers

internal WM_Window
wm_window_zero(void)
{
  WM_Window result = {0};
  return result;
}

internal B32
wm_window_match(WM_Window a, WM_Window b)
{
  B32 result = MemoryMatchStruct(&a, &b);
  return result;
}

internal B32
wm_monitor_match(WM_Monitor a, WM_Monitor b)
{
  B32 result = MemoryMatchStruct(&a, &b);
  return result;
}

read_only global WM_WindowFacts wm_window_facts_nil =
{
  .layout_scale = 1.f,
  .backing_scale = 1.f,
  .draw_title_bar_controls = 1,
};

internal B32
wm_window_is_focused(WM_Window window)
{
  return wm_window_facts(window)->focused;
}

internal Rng2F32
wm_client_rect_from_window(WM_Window window)
{
  return wm_window_facts(window)->client_rect;
}

internal F32
wm_layout_scale_from_window(WM_Window window)
{
  return wm_window_facts(window)->layout_scale;
}

////////////////////////////////
//~ rjf: Event Functions (Helpers, Implemented Once)

// The latest the next blocking wm_get_events waits, on now_time_us's clock,
// or 0 to wait for an event. Main thread only.
global U64 wm_wait_deadline_us = 0;

// Bounds the next blocking wm_get_events: it returns, with or without events,
// by until_us. 0 clears the bound.
internal void
wm_set_wait_deadline(U64 until_us)
{
  wm_wait_deadline_us = until_us;
}

global struct { Arena *arena; U64 last_id; WM_RequestResult *first; WM_RequestResult *last; } wm_requests;

internal U64
wm_request_begin(void)
{
  wm_requests.last_id += 1;
  return wm_requests.last_id;
}

internal void
wm_request_end(U64 id, B32 accepted, String8 path)
{
  if(wm_requests.arena == 0) { wm_requests.arena = arena_alloc(); }
  WM_RequestResult *result = push_array(wm_requests.arena, WM_RequestResult, 1);
  result->id = id;
  result->accepted = accepted;
  result->path = push_str8_copy(wm_requests.arena, path);
  SLLQueuePush(wm_requests.first, wm_requests.last, result);
  wm_send_wakeup_event();
}

internal B32
wm_take_request_result(Arena *arena, WM_RequestResult *out)
{
  WM_RequestResult *result = wm_requests.first;
  if(result == 0) { return 0; }
  *out = *result;
  out->next = 0;
  out->path = push_str8_copy(arena, result->path);
  SLLQueuePop(wm_requests.first, wm_requests.last);
  if(wm_requests.first == 0) { arena_clear(wm_requests.arena); }
  return 1;
}

internal WM_EventList
wm_next_events(Arena *arena, WM_Wait wait)
{
  if(wait.kind == WM_WaitKind_Time) { wm_set_wait_deadline(wait.until_us); }
  return wm_get_events(arena, wait.kind != WM_WaitKind_Now);
}

// For a platform's blocking wait: the microseconds it may wait, or max_U64
// for no bound. The bound applies to one wait.
internal U64
wm_take_wait_timeout_us(void)
{
  U64 until = wm_wait_deadline_us;
  wm_wait_deadline_us = 0;
  if(until == 0) { return max_U64; }
  U64 now = now_time_us();
  return until > now ? until - now : 0;
}

// Every platform's wm_send_wakeup_event counts here, from any thread. X11,
// Wayland and Windows deliver a wake as a wait that returns no events, the
// same as one whose deadline ran out; the count tells them apart.
global U64 wm_wakeup_count = 0;

internal void
wm_count_wakeup(void)
{
  ins_atomic_u64_inc_eval(&wm_wakeup_count);
}

internal U64
wm_wakeups_sent(void)
{
  return ins_atomic_u64_eval(&wm_wakeup_count);
}

internal String8
wm_string_from_event_kind(WM_EventKind kind)
{
  String8 result = {0};
  switch(kind)
  {
    case WM_EventKind_Null:
    case WM_EventKind_COUNT:
    {}break;
    case WM_EventKind_Press:                {result = str8_lit("Press");}break;
    case WM_EventKind_Release:              {result = str8_lit("Release");}break;
    case WM_EventKind_MouseMove:            {result = str8_lit("MouseMove");}break;
    case WM_EventKind_Text:                 {result = str8_lit("Text");}break;
    case WM_EventKind_Scroll:               {result = str8_lit("Scroll");}break;
    case WM_EventKind_WindowLoseFocus:      {result = str8_lit("WindowLoseFocus");}break;
    case WM_EventKind_WindowClose:          {result = str8_lit("WindowClose");}break;
    case WM_EventKind_FileDrop:             {result = str8_lit("FileDrop");}break;
    case WM_EventKind_Wakeup:               {result = str8_lit("Wakeup");}break;
    case WM_EventKind_MenuOpen:             {result = str8_lit("MenuOpen");}break;
    case WM_EventKind_MenuCommand:          {result = str8_lit("MenuCommand");}break;
    case WM_EventKind_ModifiersChange:      {result = str8_lit("ModifiersChange");}break;
    case WM_EventKind_Touch:                {result = str8_lit("Touch");}break;
    case WM_EventKind_PopupDismissed:      {result = str8_lit("PopupDismissed");}break;
    case WM_EventKind_Magnify:              {result = str8_lit("Magnify");}break;
  }
  return result;
}

internal String8List
wm_string_list_from_modifiers(Arena *arena, WM_Modifiers modifiers)
{
  String8List result = {0};
  if(modifiers & WM_Modifier_Ctrl)  { str8_list_push(arena, &result, str8_lit("Ctrl")); }
  if(modifiers & WM_Modifier_Shift) { str8_list_push(arena, &result, str8_lit("Shift")); }
  if(modifiers & WM_Modifier_Alt)   { str8_list_push(arena, &result, str8_lit("Alt")); }
  if(modifiers & WM_Modifier_Super) { str8_list_push(arena, &result, str8_lit("Super")); }
  return result;
}

// On macOS a shortcut reads the way the system menus write it: modifier
// glyphs in the order ⌃⌥⇧⌘, then the key, with no separators (⌥⌘.).
internal String8
wm_mac_key_glyph(WM_Key key)
{
  String8 result = {0};
  switch(key)
  {
    default:{}break;
    case WM_Key_Esc:          {result = str8_lit("⎋");}break;
    case WM_Key_Tick:         {result = str8_lit("`");}break;
    case WM_Key_Minus:        {result = str8_lit("-");}break;
    case WM_Key_Equal:        {result = str8_lit("=");}break;
    case WM_Key_Backspace:    {result = str8_lit("⌫");}break;
    case WM_Key_Tab:          {result = str8_lit("⇥");}break;
    case WM_Key_LeftBracket:  {result = str8_lit("[");}break;
    case WM_Key_RightBracket: {result = str8_lit("]");}break;
    case WM_Key_BackSlash:    {result = str8_lit("\\");}break;
    case WM_Key_Semicolon:    {result = str8_lit(";");}break;
    case WM_Key_Quote:        {result = str8_lit("'");}break;
    case WM_Key_Return:       {result = str8_lit("↩");}break;
    case WM_Key_Comma:        {result = str8_lit(",");}break;
    case WM_Key_Period:       {result = str8_lit(".");}break;
    case WM_Key_Slash:        {result = str8_lit("/");}break;
    case WM_Key_Delete:       {result = str8_lit("⌦");}break;
    case WM_Key_Home:         {result = str8_lit("↖");}break;
    case WM_Key_End:          {result = str8_lit("↘");}break;
    case WM_Key_PageUp:       {result = str8_lit("⇞");}break;
    case WM_Key_PageDown:     {result = str8_lit("⇟");}break;
    case WM_Key_Up:           {result = str8_lit("↑");}break;
    case WM_Key_Left:         {result = str8_lit("←");}break;
    case WM_Key_Down:         {result = str8_lit("↓");}break;
    case WM_Key_Right:        {result = str8_lit("→");}break;
  }
  return result;
}

internal String8
wm_string_from_modifiers_key(Arena *arena, WM_Modifiers modifiers, WM_Key key)
{
  String8 result = {0};
#if OS_MAC
  if(key != WM_Key_Null)
  {
    String8 key_string = wm_mac_key_glyph(key);
    if(key_string.size == 0) { key_string = wm_key_display_name_table[key]; }
    result = push_str8f(arena, "%s%s%s%s%S",
                        (modifiers & WM_Modifier_Ctrl)  ? "⌃" : "",
                        (modifiers & WM_Modifier_Alt)   ? "⌥" : "",
                        (modifiers & WM_Modifier_Shift) ? "⇧" : "",
                        (modifiers & WM_Modifier_Super) ? "⌘" : "",
                        key_string);
  }
#else
  if(key != WM_Key_Null)
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8List mods = wm_string_list_from_modifiers(scratch.arena, modifiers);
    String8 key_string = wm_key_display_name_table[key];
    str8_list_push(scratch.arena, &mods, key_string);
    StringJoin join = {0};
    join.sep = str8_lit(" + ");
    result = str8_list_join(arena, &mods, &join);
    scratch_end(scratch);
  }
#endif
  return result;
}

internal U32
wm_codepoint_from_modifiers_and_key(WM_Modifiers modifiers, WM_Key key)
{
  U32 result = 0;
  
  // rjf: special-case map
  local_persist read_only struct {U32 character; WM_Key key; WM_Modifiers modifiers;} map[] =
  {
    {'!', WM_Key_1, WM_Modifier_Shift},
    {'@', WM_Key_2, WM_Modifier_Shift},
    {'#', WM_Key_3, WM_Modifier_Shift},
    {'$', WM_Key_4, WM_Modifier_Shift},
    {'%', WM_Key_5, WM_Modifier_Shift},
    {'^', WM_Key_6, WM_Modifier_Shift},
    {'&', WM_Key_7, WM_Modifier_Shift},
    {'*', WM_Key_8, WM_Modifier_Shift},
    {'(', WM_Key_9, WM_Modifier_Shift},
    {')', WM_Key_0, WM_Modifier_Shift},
    {'_', WM_Key_Minus, WM_Modifier_Shift},
    {'_', WM_Key_Minus, WM_Modifier_Shift},
    {'-', WM_Key_Minus, 0},
    {'=', WM_Key_Equal, 0},
    {'+', WM_Key_Equal, WM_Modifier_Shift},
    {'`', WM_Key_Tick, 0},
    {'~', WM_Key_Tick, WM_Modifier_Shift},
    {'[', WM_Key_LeftBracket, 0},
    {']', WM_Key_RightBracket, 0},
    {'{', WM_Key_LeftBracket, WM_Modifier_Shift},
    {'}', WM_Key_RightBracket, WM_Modifier_Shift},
    {'\\', WM_Key_BackSlash, 0},
    {'|', WM_Key_BackSlash, WM_Modifier_Shift},
    {';', WM_Key_Semicolon, 0},
    {':', WM_Key_Semicolon, WM_Modifier_Shift},
    {'\'', WM_Key_Quote, 0},
    {'"', WM_Key_Quote, WM_Modifier_Shift},
    {'.', WM_Key_Period, 0},
    {',', WM_Key_Comma, 0},
    {'<', WM_Key_Period, WM_Modifier_Shift},
    {'>', WM_Key_Comma, WM_Modifier_Shift},
    {'/', WM_Key_Slash, 0},
    {'?', WM_Key_Slash, WM_Modifier_Shift},
    {'a', WM_Key_A, 0},
    {'b', WM_Key_B, 0},
    {'c', WM_Key_C, 0},
    {'d', WM_Key_D, 0},
    {'e', WM_Key_E, 0},
    {'f', WM_Key_F, 0},
    {'g', WM_Key_G, 0},
    {'h', WM_Key_H, 0},
    {'i', WM_Key_I, 0},
    {'j', WM_Key_J, 0},
    {'k', WM_Key_K, 0},
    {'l', WM_Key_L, 0},
    {'m', WM_Key_M, 0},
    {'n', WM_Key_N, 0},
    {'o', WM_Key_O, 0},
    {'p', WM_Key_P, 0},
    {'q', WM_Key_Q, 0},
    {'r', WM_Key_R, 0},
    {'s', WM_Key_S, 0},
    {'t', WM_Key_T, 0},
    {'u', WM_Key_U, 0},
    {'v', WM_Key_V, 0},
    {'w', WM_Key_W, 0},
    {'x', WM_Key_X, 0},
    {'y', WM_Key_Y, 0},
    {'z', WM_Key_Z, 0},
    {'A', WM_Key_A, WM_Modifier_Shift},
    {'B', WM_Key_B, WM_Modifier_Shift},
    {'C', WM_Key_C, WM_Modifier_Shift},
    {'D', WM_Key_D, WM_Modifier_Shift},
    {'E', WM_Key_E, WM_Modifier_Shift},
    {'F', WM_Key_F, WM_Modifier_Shift},
    {'G', WM_Key_G, WM_Modifier_Shift},
    {'H', WM_Key_H, WM_Modifier_Shift},
    {'I', WM_Key_I, WM_Modifier_Shift},
    {'J', WM_Key_J, WM_Modifier_Shift},
    {'K', WM_Key_K, WM_Modifier_Shift},
    {'L', WM_Key_L, WM_Modifier_Shift},
    {'M', WM_Key_M, WM_Modifier_Shift},
    {'N', WM_Key_N, WM_Modifier_Shift},
    {'O', WM_Key_O, WM_Modifier_Shift},
    {'P', WM_Key_P, WM_Modifier_Shift},
    {'Q', WM_Key_Q, WM_Modifier_Shift},
    {'R', WM_Key_R, WM_Modifier_Shift},
    {'S', WM_Key_S, WM_Modifier_Shift},
    {'T', WM_Key_T, WM_Modifier_Shift},
    {'U', WM_Key_U, WM_Modifier_Shift},
    {'V', WM_Key_V, WM_Modifier_Shift},
    {'W', WM_Key_W, WM_Modifier_Shift},
    {'X', WM_Key_X, WM_Modifier_Shift},
    {'Y', WM_Key_Y, WM_Modifier_Shift},
    {'Z', WM_Key_Z, WM_Modifier_Shift},
    {' ', WM_Key_Space, 0},
  };
  
  // rjf: check numeric
  if(WM_Key_0 <= key && key <= WM_Key_9)
  {
    result = '0' + (key - WM_Key_0);
  }
  
  // rjf: check special-case map
  for(U64 idx = 0; idx < ArrayCount(map); idx += 1)
  {
    if(map[idx].key == key && map[idx].modifiers == modifiers)
    {
      result = map[idx].character;
      break;
    }
  }
  
  return result;
}

internal void
wm_eat_event(WM_EventList *events, WM_Event *event)
{
  DLLRemove(events->first, events->last, event);
  events->count -= 1;
}

internal B32
wm_key_press(WM_EventList *events, WM_Window window, WM_Modifiers modifiers, WM_Key key)
{
  B32 result = 0;
  for(WM_Event *event = events->first; event != 0; event = event->next)
  {
    if((wm_window_match(event->window, window) || wm_window_match(window, wm_window_zero())) &&
       event->kind == WM_EventKind_Press && event->key == key && event->modifiers == modifiers)
    {
      result = 1;
      wm_eat_event(events, event);
      break;
    }
  }
  return result;
}

internal B32
wm_key_release(WM_EventList *events, WM_Window window, WM_Modifiers modifiers, WM_Key key)
{
  B32 result = 0;
  for(WM_Event *event = events->first; event != 0; event = event->next)
  {
    if((wm_window_match(event->window, window) || wm_window_match(window, wm_window_zero())) &&
       event->kind == WM_EventKind_Release && event->key == key && event->modifiers == modifiers)
    {
      result = 1;
      wm_eat_event(events, event);
      break;
    }
  }
  return result;
}

internal B32
wm_text(WM_EventList *events, WM_Window window, U32 character)
{
  B32 result = 0;
  for(WM_Event *event = events->first; event != 0; event = event->next)
  {
    if((wm_window_match(event->window, window) || wm_window_match(window, wm_window_zero())) &&
       event->kind == WM_EventKind_Text && event->character == character)
    {
      result = 1;
      wm_eat_event(events, event);
      break;
    }
  }
  return result;
}

internal WM_EventList
wm_event_list_copy(Arena *arena, WM_EventList *src)
{
  WM_EventList dst = {0};
  for(WM_Event *s = src->first; s != 0; s = s->next)
  {
    WM_Event *d = push_array(arena, WM_Event, 1);
    MemoryCopyStruct(d, s);
    d->strings = str8_list_copy(arena, &s->strings);
    DLLPushBack(dst.first, dst.last, d);
    dst.count += 1;
  }
  return dst;
}

internal void
wm_event_list_concat_in_place(WM_EventList *dst, WM_EventList *to_push)
{
  U64 wait_time_us = dst->wait_time_us + to_push->wait_time_us;
  if(dst->last && to_push->first)
  {
    dst->last->next = to_push->first;
    to_push->first->prev = dst->last;
    dst->last = to_push->last;
    dst->count += to_push->count;
  }
  else if(!dst->last && to_push->first)
  {
    MemoryCopyStruct(dst, to_push);
  }
  dst->wait_time_us = wait_time_us;
  MemoryZeroStruct(to_push);
}

internal WM_Event *
wm_event_list_push_new(Arena *arena, WM_EventList *evts, WM_EventKind kind)
{
  WM_Event *evt = push_array(arena, WM_Event, 1);
  DLLPushBack(evts->first, evts->last, evt);
  evts->count += 1;
  evt->timestamp_us = now_time_us();
  evt->kind = kind;
  return evt;
}

// Native menu characters follow AppKit's stable function-key Unicode values.
// Adapted from RAD c4895d6a (MIT); kept shared so eligibility and display agree.
internal U32
wm_menu_codepoint_from_key(WM_Key key)
{
  U32 result = wm_codepoint_from_modifiers_and_key(0, key);
  if(WM_Key_F1 <= key && key <= WM_Key_F24) { result = 0xf704 + key - WM_Key_F1; }
  switch(key)
  {
    default: break;
    case WM_Key_Backspace: result = 0x08; break;
    case WM_Key_Delete: result = 0x7f; break;
    case WM_Key_Return: result = 0x0d; break;
    case WM_Key_Tab: result = 0x09; break;
    case WM_Key_Esc: result = 0x1b; break;
    case WM_Key_Left: result = 0xf702; break;
    case WM_Key_Right: result = 0xf703; break;
    case WM_Key_Up: result = 0xf700; break;
    case WM_Key_Down: result = 0xf701; break;
    case WM_Key_Home: result = 0xf729; break;
    case WM_Key_End: result = 0xf72b; break;
    case WM_Key_PageUp: result = 0xf72c; break;
    case WM_Key_PageDown: result = 0xf72d; break;
  }
  // Keypad equivalents lose their physical identity in NSMenuItem.
  if(WM_Key_NumLock <= key && key <= WM_Key_Num9) { result = 0; }
  return result;
}

internal B32
wm_key_event_is_shell_owned(B32 native_menu_tracking)
{
  return !native_menu_tracking;
}

internal B32
wm_events_cancel_key_recording(WM_EventList *events)
{
  for(WM_Event *event = events->first; event != 0; event = event->next)
  {
    if(event->kind == WM_EventKind_MenuOpen) { return 1; }
  }
  return 0;
}

// Value-based fingerprint: transient arena addresses must not force rebuilds.
internal U64
wm_menu_hash(WM_MenuArray menus, B32 native)
{
  U64 hash = u64_djb2_hash_from_str8(str8_struct(&native));
  hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&menus.count));
  for(U64 i = 0; i < menus.count; i++)
  {
    WM_Menu *menu = &menus.menus[i];
    hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&menu->label.size));
    hash = u64_djb2_hash_from_seed_str8(hash, menu->label);
    hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&menu->item_count));
    for(U64 j = 0; j < menu->item_count; j++)
    {
      WM_MenuItem *item = &menu->items[j];
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->kind));
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->disabled));
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->command_name.size));
      hash = u64_djb2_hash_from_seed_str8(hash, item->command_name);
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->label.size));
      hash = u64_djb2_hash_from_seed_str8(hash, item->label);
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->shortcut_key));
      hash = u64_djb2_hash_from_seed_str8(hash, str8_struct(&item->shortcut_modifiers));
    }
  }
  return hash;
}

// The standard clipboard crosses an OS boundary. Production uses the native
// implementation; headless diagnostics may supply an in-memory clipboard.
internal void
wm_set_clipboard_text(String8 text)
{
  wm_set_clipboard_rich_text(text, str8_zero());
}

internal void
wm_set_clipboard_rich_text(String8 text, String8 html)
{
  if(wm_clipboard_io.write_rich && html.size) { wm_clipboard_io.write_rich(wm_clipboard_io.user, text, html); }
  else if(wm_clipboard_io.write) { wm_clipboard_io.write(wm_clipboard_io.user, text); }
  else { wm_set_clipboard_text_impl(text, html); }
}

internal String8
wm_cf_html_from_fragment(Arena *arena, String8 fragment)
{
  // Every offset is ten digits, so the header's length is known before them.
  char *header_format = "Version:0.9\r\nStartHTML:%010llu\r\nEndHTML:%010llu\r\nStartFragment:%010llu\r\nEndFragment:%010llu\r\n";
  String8 before = str8_lit("<html><body>\r\n<!--StartFragment-->");
  String8 after = str8_lit("<!--EndFragment-->\r\n</body></html>");
  U64 header_size = push_str8f(arena, header_format, 0ull, 0ull, 0ull, 0ull).size;
  U64 start_html = header_size;
  U64 start_fragment = start_html + before.size;
  U64 end_fragment = start_fragment + fragment.size;
  U64 end_html = end_fragment + after.size;
  return push_str8f(arena, "%S%S%S%S",
                    push_str8f(arena, header_format, (unsigned long long)start_html, (unsigned long long)end_html,
                               (unsigned long long)start_fragment, (unsigned long long)end_fragment),
                    before, fragment, after);
}

internal String8
wm_get_clipboard_text(Arena *arena)
{
  return wm_clipboard_io.read ? wm_clipboard_io.read(wm_clipboard_io.user, arena) : wm_get_clipboard_text_impl(arena);
}
