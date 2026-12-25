// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: @os_hooks Main Initialization API (Implemented Per-OS)

internal B32
wm_init(CmdLine *cmdln)
{
  return 1;
}

////////////////////////////////
//~ rjf: @os_hooks Graphics System Info (Implemented Per-OS)

internal WM_SystemInfo *
wm_get_system_info(void)
{
  local_persist WM_SystemInfo g = {0};
  return &g;
}

////////////////////////////////
//~ rjf: @os_hooks Clipboards (Implemented Per-OS)

internal void
wm_set_clipboard_text_impl(String8 string, String8 html)
{
}

internal String8
wm_get_clipboard_text_impl(Arena *arena)
{
  return str8_zero();
}

internal void
wm_set_selection_text(String8 string)
{
}

internal String8
wm_get_selection_text(Arena *arena)
{
  return str8_zero();
}

////////////////////////////////
//~ rjf: @os_hooks Windows (Implemented Per-OS)

internal B32
wm_apply_clipboard_write(U32 destination, B32 clear, String8 text)
{
  return 0; // Headless builds never claim desktop delivery.
}

internal WM_Window
wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title)
{
  WM_Window handle = {1};
  return handle;
}

internal void
wm_window_close(WM_Window window)
{
}

internal void
wm_window_set_title(WM_Window window, String8 title)
{
}

internal void
wm_window_first_paint(WM_Window window)
{
}

internal void
wm_window_focus(WM_Window window)
{
}

// Whether the windows have the keys, for a test that types.
global B32 wm_stub_focused;
// How big the windows are.
global Vec2F32 wm_stub_size = {500, 500};
// Where the pointer is in a focused one.
global Vec2F32 wm_stub_mouse;

internal B32
wm_window_is_focused(WM_Window window)
{
  return wm_stub_focused;
}

internal B32
wm_window_is_fullscreen(WM_Window window)
{
  return 0;
}

internal void
wm_window_set_fullscreen(WM_Window window, B32 fullscreen)
{
}

internal B32
wm_window_is_maximized(WM_Window window)
{
  return 0;
}

internal void
wm_window_set_maximized(WM_Window window, B32 maximized)
{
}

internal B32
wm_window_is_minimized(WM_Window window)
{
  return 0;
}

internal void
wm_window_set_minimized(WM_Window window, B32 minimized)
{
}

internal void
wm_window_bring_to_front(WM_Window window)
{
}

internal void
wm_window_set_monitor(WM_Window window, WM_Monitor monitor)
{
}

internal void
wm_window_clear_custom_border_data(WM_Window handle)
{
}

internal void
wm_window_push_custom_title_bar(WM_Window handle, F32 thickness)
{
}

internal void
wm_window_push_custom_edges(WM_Window handle, F32 thickness)
{
}

internal void
wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect)
{
}

internal B32
wm_window_should_draw_custom_title_bar_controls(WM_Window window)
{
  return 1;
}

internal F32
wm_window_native_title_bar_left_padding(WM_Window window)
{
  return 0;
}

internal Rng2F32
wm_rect_from_window(WM_Window window)
{
  Rng2F32 rect = r2f32(v2f32(0, 0), wm_stub_size);
  return rect;
}

internal Rng2F32
wm_client_rect_from_window(WM_Window window)
{
  Rng2F32 rect = r2f32(v2f32(0, 0), wm_stub_size);
  return rect;
}

internal F32
wm_dpi_from_window(WM_Window window)
{
  return 96.f;
}

internal F32
wm_layout_scale_from_window(WM_Window window)
{
  return 1.f;
}

internal F32
wm_backing_scale_from_window(WM_Window window)
{
  return 1.f;
}

internal WM_NativeSurface
wm_native_surface(WM_Window window)
{
  WM_NativeSurface result = {0};
  return result;
}

internal void
wm_window_presented(WM_Window window)
{
}

internal B32
wm_window_frame_ready(WM_Window window)
{
  return 1;
}

internal B32
wm_window_frame_pending(WM_Window window)
{
  return 0;
}

// No popups yet: menus, tooltips and cards stay inside their window.
internal WM_Window
wm_window_popup_open(WM_Window owner, U32 layer)
{
  return wm_window_zero();
}

internal void
wm_window_popup_place(WM_Window popup, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust)
{
}

internal Rng2F32
wm_window_popup_rect(WM_Window popup)
{
  return r2f32p(0, 0, 0, 0);
}

internal void
wm_window_popup_blur(WM_Window popup, Rng2F32 rect, F32 radius, F32 opacity)
{
}

internal void
wm_window_popup_input(WM_Window popup, Rng2F32 *rects, U64 count)
{
}

internal Rng2F32
wm_window_popup_bounds(WM_Window owner)
{
  return wm_client_rect_from_window(owner);
}

////////////////////////////////
//~ rjf: @os_hooks External Windows (Implemented Per-OS)

internal WM_ExtWindow
wm_focused_external_window(void)
{
  WM_ExtWindow result = {0};
  return result;
}

internal void
wm_focus_external_window(WM_ExtWindow handle)
{
}

////////////////////////////////
//~ rjf: @os_hooks Monitors (Implemented Per-OS)

internal WM_MonitorArray
wm_push_monitors_array(Arena *arena)
{
  WM_MonitorArray arr = {0};
  return arr;
}

internal WM_Monitor
wm_primary_monitor(void)
{
  WM_Monitor handle = {1};
  return handle;
}

internal WM_Monitor
wm_monitor_from_window(WM_Window window)
{
  WM_Monitor handle = {1};
  return handle;
}

internal String8
wm_name_from_monitor(Arena *arena, WM_Monitor monitor)
{
  return str8_zero();
}

internal Vec2F32
wm_dim_from_monitor(WM_Monitor monitor)
{
  Vec2F32 v = v2f32(1000, 1000);
  return v;
}

internal F32
wm_dpi_from_monitor(WM_Monitor monitor)
{
  return 96.f;
}

////////////////////////////////
//~ rjf: @os_hooks Events (Implemented Per-OS)

internal void
wm_send_wakeup_event(void)
{
}

internal WM_EventList
wm_get_events(Arena *arena, B32 wait)
{
  if(wait) { wm_take_wait_timeout_us(); }
  WM_EventList evts = {0};
  return evts;
}

internal WM_Modifiers
wm_get_modifiers(void)
{
  WM_Modifiers f = 0;
  return f;
}

internal B32
wm_key_is_down(WM_Key key)
{
  return 0;
}

internal Vec2F32
wm_mouse_from_window(WM_Window window)
{
  return wm_stub_mouse;
}

////////////////////////////////
//~ @os_hooks Application Menu (Implemented Per-OS)

internal void
wm_set_main_menu(WM_MenuArray menu_array)
{
}

internal B32
wm_application_menu_bar_is_native(void)
{
  return 0;
}

internal void
wm_set_preferred_window_decorations(B32 enabled)
{
}

internal void
wm_set_application_icon(Vec2S32 dim, U8 *rgba)
{
}

internal void
wm_set_preferred_native_menu_bar(B32 enabled)
{
}

////////////////////////////////
//~ rjf: @os_hooks Cursors (Implemented Per-OS)

internal void
wm_set_cursor(WM_Cursor cursor)
{
}

////////////////////////////////
//~ rjf: @os_hooks Native User-Facing Graphical Messages (Implemented Per-OS)

internal void
wm_graphical_message(B32 error, String8 title, String8 message)
{
}

internal String8
wm_graphical_pick_file(Arena *arena, String8 initial_path)
{
  return str8_zero();
}

////////////////////////////////
//~ rjf: @os_hooks Shell Operations

internal void
wm_show_in_filesystem_ui(String8 path)
{
}

internal void
wm_open_in_browser(String8 url)
{
}

internal B32
wm_reduce_motion(void)
{
  return 0;
}

// On Linux our own `glass` setting stands in (#908).
internal B32
wm_reduce_transparency(void)
{
  return 0;
}

internal B32
wm_increase_contrast(void)
{
  return 0;
}
