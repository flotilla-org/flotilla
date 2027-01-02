// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef MAC_WM_SHARED_H
#define MAC_WM_SHARED_H

// What both of the Mac's window managers do with AppKit in the same way.

internal NSString *mac_wm_ns_string_from_string8(Arena *arena, String8 string);

internal void mac_graphical_message(String8 title, String8 message);
// The wm_request_* hooks, as sheets of `parent`.
internal U64 mac_request_message(NSWindow *parent, String8 title, String8 message);
internal U64 mac_request_file(NSWindow *parent, String8 initial_path);
internal B32 mac_show_in_filesystem_ui(String8 path);
internal B32 mac_open_in_browser(String8 url);

// Whether anything on the screen can be seen: not while it is locked or asleep,
// or another user's. A change calls `wake`, once it is watched.
internal void mac_wm_watch_screen(VoidProc *wake);
internal B32 mac_wm_screen_is_seen(void);
// wm_on_battery: watched from the first call on.
internal B32 mac_wm_on_battery(VoidProc *wake);

// WHEELHOUSE_WINDOW_BACKGROUND=x,y: for checks on a Mac someone is using. The
// app never comes forward or takes the keyboard, its windows stay under every
// other app's, each opening with its bottom left at x,y on AppKit's desktop,
// its clipboard is its own, and it opens no menu of the system's. It is done to
// AppKit, not to a window manager, so what runs is what always runs.
internal void mac_wm_stay_in_background_if_asked(void);

#endif // MAC_WM_SHARED_H
