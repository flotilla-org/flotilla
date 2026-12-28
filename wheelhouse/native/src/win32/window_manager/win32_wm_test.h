// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef WIN32_WM_TEST_H
#define WIN32_WM_TEST_H

// For diagnostics only: all they reach of the Win32 window manager past its
// hooks. A window's HWND comes from wm_native_surface.

// The key a WM_CHAR's lParam says it came from; Null for one no key made.
internal WM_Key w32_wm_test_source_key(LPARAM lparam);
internal B32 w32_wm_test_app_inactive(void);

#endif // WIN32_WM_TEST_H
