// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef MAC_WM_TEST_H
#define MAC_WM_TEST_H

// For diagnostics and benchmarks only: all they reach of the Mac's window
// managers past their hooks, to stand in for AppKit's input and window
// changes. Each does the same for whichever this run uses.

// Its delegate is the window manager's, for a diagnostic that sends it
// AppKit's notifications.
internal NSWindow *mac_wm_test_ns_window(WM_Window handle);
internal void mac_wm_test_set_content_size(WM_Window handle, F32 width, F32 height);
// Whether AppKit's callbacks may build a frame inside themselves; returns
// what it was.
internal B32 mac_wm_test_suppress_reentrant_frame(B32 suppress);
// The window menu commands and keys go to, as if it had become key.
internal void mac_wm_test_focus(WM_Window handle);
// A menu item's action, sent even if AppKit would not send it.
internal void mac_wm_test_choose(NSMenuItem *item);
internal void mac_wm_test_menu_will_open(NSMenu *menu);
// The conversion of the Mac's own layer; rigging-window's is its own tests'.
internal void mac_wm_test_scroll_fields(WM_Event *event, NSEvent *ns_event);
// The pointer moves to a screen point: whether the popup takes it there. Its
// NSWindow ignoresMouseEvents to match.
internal B32 mac_wm_test_popup_pointer(WM_Window popup, NSPoint at);

// The window a made-up CGEvent is for: AppKit reads it, and Core Graphics
// names no such field.
#define mac_wm_test_window_field ((CGEventField)51)

#endif // MAC_WM_TEST_H
