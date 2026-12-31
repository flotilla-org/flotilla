// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

internal NSWindow *
mac_wm_test_ns_window(WM_Window handle)
{
  return [(NSView *)wm_native_surface(handle).cocoa.view window];
}

internal void
mac_wm_test_set_content_size(WM_Window handle, F32 width, F32 height)
{
  [mac_wm_test_ns_window(handle) setContentSize:NSMakeSize(width, height)];
  if(rig_wm_state != 0) { rig_wm_read_facts(); }
  else { mac_wm_read_facts(); }
}

internal B32
mac_wm_test_suppress_reentrant_frame(B32 suppress)
{
  B32 *flag = rig_wm_state != 0 ? &rig_wm_state->suppress_live_frames : mac_wm_state != 0 ? &mac_wm_state->suppress_reentrant_frame : 0;
  if(flag == 0) { return 0; }
  B32 result = *flag;
  *flag = suppress;
  return result;
}

internal void
mac_wm_test_focus(WM_Window handle)
{
  if(rig_wm_state == 0) { mac_wm_set_focused_window(mac_wm_window_from_handle(handle)); return; }
  NSNotification *note = [NSNotification notificationWithName:NSWindowDidBecomeKeyNotification object:mac_wm_test_ns_window(handle)];
  [[mac_wm_test_ns_window(handle) delegate] windowDidBecomeKey:note];
}

internal void
mac_wm_test_choose(NSMenuItem *item)
{
  [[item target] performSelector:[item action] withObject:item];
}

internal void
mac_wm_test_menu_will_open(NSMenu *menu)
{
  [[menu delegate] menuWillOpen:menu];
}

internal void
mac_wm_test_scroll_fields(WM_Event *event, NSEvent *ns_event)
{
  mac_wm_scroll_fields(event, ns_event);
}

internal B32
mac_wm_test_popup_pointer(WM_Window popup, NSPoint at)
{
  if(rig_wm_state != 0)
  {
    rig_wm_commit();
    [NSApp postEvent:[NSEvent mouseEventWithType:NSEventTypeMouseMoved location:at modifierFlags:0
      timestamp:[[NSProcessInfo processInfo] systemUptime] windowNumber:0 context:0 eventNumber:0 clickCount:0 pressure:0] atStart:YES];
    wheelhouse_window_step(0);
    return ![mac_wm_test_ns_window(popup) ignoresMouseEvents];
  }
  MAC_WM_Window *window = mac_wm_window_from_handle(popup);
  mac_wm_popup_follow_pointer(window, at);
  return mac_wm_popup_takes_pointer_at(window, at);
}
