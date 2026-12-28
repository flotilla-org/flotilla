// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

internal NSWindow *
mac_wm_test_ns_window(WM_Window handle)
{
  return mac_wm_window_from_handle(handle)->ns_window;
}

internal void
mac_wm_test_set_content_size(WM_Window handle, F32 width, F32 height)
{
  [mac_wm_window_from_handle(handle)->ns_window setContentSize:NSMakeSize(width, height)];
  mac_wm_read_facts();
}

internal B32
mac_wm_test_suppress_reentrant_frame(B32 suppress)
{
  if(mac_wm_state == 0) { return 0; }
  B32 result = mac_wm_state->suppress_reentrant_frame;
  mac_wm_state->suppress_reentrant_frame = suppress;
  return result;
}

internal void
mac_wm_test_focus(WM_Window handle)
{
  mac_wm_set_focused_window(mac_wm_window_from_handle(handle));
}

internal MAC_WM_MenuTarget *
mac_wm_test_menu_target(void)
{
  return mac_wm_state->menu_target;
}

internal B32 *
mac_wm_test_menu_key_held(WM_Key key)
{
  return &mac_wm_state->menu_key_held[key];
}

internal void
mac_wm_test_scroll_fields(WM_Event *event, NSEvent *ns_event)
{
  mac_wm_scroll_fields(event, ns_event);
}

internal B32
mac_wm_test_popup_pointer(WM_Window popup, NSPoint at)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(popup);
  mac_wm_popup_follow_pointer(window, at);
  return mac_wm_popup_takes_pointer_at(window, at);
}
