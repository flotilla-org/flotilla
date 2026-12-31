// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Adapted from RAD e8ecc3121b3e33e6ab12c55d327cf2c95460babb.
// Licensed under the MIT license (https://opensource.org/license/mit/)
#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "window_manager/window_manager_inc.h"
#include "base/base_inc.c"
#include "window_manager/window_manager_inc.c"
global U32 failures;
#define Check(test, name) do { B32 pass = (test); failures += !pass; fprintf(stderr, "%s: %s\n", pass ? "PASS" : "FAIL", name); } while(0)

internal void
entry_point(CmdLine *cmdline)
{
  Temp scratch = scratch_begin(0, 0);
  @autoreleasepool
  {
    WM_Window window = wm_window_open(r2f32p(200, 200, 600, 500), 0, str8_lit("Scroll tests"));
    for(U32 precise = 0; precise < 2; precise += 1)
    for(U32 horizontal = 0; horizontal < 2; horizontal += 1)
    {
      wm_get_events(scratch.arena, 0);
      CGEventRef cg = CGEventCreateScrollWheelEvent(0, precise ? kCGScrollEventUnitPixel : kCGScrollEventUnitLine, 2, horizontal ? 0 : 1, horizontal ? 1 : 0);
      CGEventSetFlags(cg, 0); // not the keyboard's own Shift
      CGEventSetIntegerValueField(cg, mac_wm_test_window_field, [mac_wm_test_ns_window(window) windowNumber]);
      NSEvent *native = [NSEvent eventWithCGEvent:cg];
      [NSApp postEvent:native atStart:NO];
      WM_EventList translated = wm_get_events(scratch.arena, 0);
      U64 count = 0;
      for(WM_Event *e = translated.first; e != 0; e = e->next)
      {
        if(e->kind == WM_EventKind_Scroll)
        {
          count += 1;
          Check(wm_window_match(e->window, window), "it is the window's under the pointer");
          Check(e->scroll_is_precise == precise && e->delta.y == -(F32)[native scrollingDeltaY] &&
                e->delta.x == -(F32)[native scrollingDeltaX],
                "AppKit scroll units and distance survive WM translation");
        }
      }
      Check(count == 1, "one local AppKit event produces one WM scroll event");
      CFRelease(cg);
    }
  }
  fprintf(stderr, "Scroll tests: %u failures\n", failures);
  exit(failures != 0);
}
