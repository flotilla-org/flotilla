// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef LINUX_WM_TEST_H
#define LINUX_WM_TEST_H

// For diagnostics only: all they reach of the X11 window manager past its
// hooks. The Display and a Window come from wm_native_surface.

// Whether X11 has us as PRIMARY's owner.
internal B32 lnx_wm_test_selection_owned(void);

#endif // LINUX_WM_TEST_H
