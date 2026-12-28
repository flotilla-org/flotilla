// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef MAC_WM_TEST_H
#define MAC_WM_TEST_H

// For diagnostics and benchmarks only: all they reach of the Mac window
// manager past its hooks, to stand in for AppKit's input and window changes.

// Its delegate is the window manager's, for a diagnostic that sends it
// AppKit's notifications.
internal NSWindow *mac_wm_test_ns_window(WM_Window handle);
internal void mac_wm_test_set_content_size(WM_Window handle, F32 width, F32 height);
// Whether AppKit's callbacks may build a frame inside themselves; returns
// what it was.
internal B32 mac_wm_test_suppress_reentrant_frame(B32 suppress);
// The window menu commands and keys go to, as if it had become key.
internal void mac_wm_test_focus(WM_Window handle);
internal MAC_WM_MenuTarget *mac_wm_test_menu_target(void);
// Whether a key pressed while a menu tracked is still held.
internal B32 *mac_wm_test_menu_key_held(WM_Key key);
internal void mac_wm_test_scroll_fields(WM_Event *event, NSEvent *ns_event);
// The pointer moves to a screen point: whether the popup takes it there. Its
// NSWindow ignoresMouseEvents to match.
internal B32 mac_wm_test_popup_pointer(WM_Window popup, NSPoint at);

#endif // MAC_WM_TEST_H
