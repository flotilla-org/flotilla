// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The window's touch recognizer, given stand-ins for AppKit's touches: only
// AppKit makes real ones, and only for a touch screen on macOS 27.
#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "window_manager/window_manager_inc.h"
#include "base/base_inc.c"
#include "window_manager/window_manager_inc.c"
global U32 failures;
#define Check(test, name) do { B32 pass = (test); failures += !pass; fprintf(stderr, "%s: %s\n", pass ? "PASS" : "FAIL", name); } while(0)

@interface TestTouch : NSTouch
{
@public
  NSTouchPhase test_phase;
  NSPoint test_point; // in the window
  NSString *name;
}
@end
@implementation TestTouch
- (NSTouchPhase)phase { return test_phase; }
// A new object each time, as AppKit's may be: only isEqual: tells.
- (id)identity { return [NSString stringWithFormat:@"finger %@", name]; }
- (NSPoint)locationInView:(NSView *)view { return [view convertPoint:test_point fromView:0]; }
@end

@interface TestEvent : NSEvent
{
@public
  NSSet *test_touches;
}
@end
@implementation TestEvent
- (NSTimeInterval)timestamp { return [[NSProcessInfo processInfo] systemUptime] - 0.02; }
- (NSSet<NSTouch *> *)touchesMatchingPhase:(NSTouchPhase)phase inView:(NSView *)view
{
  NSMutableSet *result = [NSMutableSet set];
  for(TestTouch *touch in test_touches) { if([touch phase] & phase) { [result addObject:touch]; } }
  return result;
}
@end

global NSWindow *test_window;

// Client coordinates, from the top.
internal TestTouch *
finger(NSString *name, NSTouchPhase phase, F32 x, F32 y)
{
  TestTouch *touch = [[[TestTouch alloc] init] autorelease];
  touch->test_phase = phase;
  touch->test_point = NSMakePoint(x, [[test_window contentView] bounds].size.height - y);
  touch->name = name;
  return touch;
}

internal WM_EventList
told(Arena *arena)
{
  WM_EventList all = wm_get_events(arena, 0), result = {0};
  for(WM_Event *e = all.first; e != 0; e = e->next)
  {
    if(e->kind != WM_EventKind_Touch) { continue; }
    WM_Event *copy = wm_event_list_push_new(arena, &result, e->kind);
    copy->window = e->window; copy->pos = e->pos; copy->touch_phase = e->touch_phase;
    copy->finger = e->finger; copy->timestamp_us = e->timestamp_us;
  }
  return result;
}

internal WM_EventList
sent(Arena *arena, NSGestureRecognizer *recognizer, NSTouchPhase phase, NSArray *touches)
{
  TestEvent *event = [[[TestEvent alloc] init] autorelease];
  event->test_touches = [NSSet setWithArray:touches];
  switch(phase)
  {
    default:{}break;
    case NSTouchPhaseBegan:     { [recognizer touchesBeganWithEvent:event]; }break;
    case NSTouchPhaseMoved:     { [recognizer touchesMovedWithEvent:event]; }break;
    case NSTouchPhaseEnded:     { [recognizer touchesEndedWithEvent:event]; }break;
    case NSTouchPhaseCancelled: { [recognizer touchesCancelledWithEvent:event]; }break;
  }
  return told(arena);
}

internal B32
is(WM_Event *e, WM_TouchPhase phase, F32 x, F32 y)
{
  return e != 0 && e->touch_phase == phase && abs_f32(e->pos.x - x) < 0.01f && abs_f32(e->pos.y - y) < 0.01f;
}

internal void
entry_point(CmdLine *cmdline)
{
  Temp scratch = scratch_begin(0, 0);
  Arena *arena = scratch.arena;
  @autoreleasepool
  {
    WM_Window handle = wm_window_open(r2f32p(100, 100, 700, 500), WM_WindowFlag_CustomBorder, str8_lit("touch"));
    NSWindow *ns_window = test_window = mac_wm_test_ns_window(handle);
    NSGestureRecognizer<NSGestureRecognizerDelegate> *recognizer = 0;
    for(NSGestureRecognizer *r in [[[ns_window contentView] superview] gestureRecognizers])
    { if([r delegate] == (id)r) { recognizer = (NSGestureRecognizer<NSGestureRecognizerDelegate> *)r; } }
    Check(recognizer != 0 && [recognizer allowedTouchTypes] == NSTouchTypeMaskDirect, "a window takes direct touches");
    Check(recognizer != 0 && ![recognizer gestureRecognizer:recognizer shouldAttemptToRecognizeWithEvent:0], "and leaves the mouse and trackpad alone");
    if(recognizer != 0)
    {
      wm_get_events(arena, 0);
      //- two fingers, one after the other
      WM_EventList e = sent(arena, recognizer, NSTouchPhaseBegan, @[finger(@"a", NSTouchPhaseBegan, 200, 150)]);
      U64 now_us = now_time_us();
      U64 a = e.first ? e.first->finger : 0;
      Check(e.count == 1 && is(e.first, WM_TouchPhase_Begin, 200, 150) && a != 0 && wm_window_match(e.first->window, handle), "a finger lands, in the window's coordinates");
      Check(e.count == 1 && e.first->timestamp_us + 15000 < now_us && now_us < e.first->timestamp_us + 1000000, "at the time AppKit saw it");
      e = sent(arena, recognizer, NSTouchPhaseBegan, @[finger(@"a", NSTouchPhaseStationary, 200, 150), finger(@"b", NSTouchPhaseBegan, 300, 250)]);
      U64 b = e.first ? e.first->finger : 0;
      Check(e.count == 1 && is(e.first, WM_TouchPhase_Begin, 300, 250) && b != 0 && b != a, "a second is another finger, and the still one sends nothing");
      e = sent(arena, recognizer, NSTouchPhaseMoved, @[finger(@"a", NSTouchPhaseMoved, 210, 160), finger(@"b", NSTouchPhaseMoved, 310, 260)]);
      B32 named = e.count == 2;
      for(WM_Event *m = e.first; m != 0; m = m->next)
      { named &= m->finger == a ? is(m, WM_TouchPhase_Move, 210, 160) : m->finger == b && is(m, WM_TouchPhase_Move, 310, 260); }
      Check(named, "each keeps its name as it moves");
      e = sent(arena, recognizer, NSTouchPhaseEnded, @[finger(@"a", NSTouchPhaseEnded, 210, 160), finger(@"b", NSTouchPhaseStationary, 310, 260)]);
      Check(e.count == 1 && is(e.first, WM_TouchPhase_End, 210, 160) && e.first->finger == a, "one lifts, the other stays");
      e = sent(arena, recognizer, NSTouchPhaseCancelled, @[finger(@"b", NSTouchPhaseCancelled, 310, 260)]);
      Check(e.count == 1 && e.first->touch_phase == WM_TouchPhase_Cancel, "a cancelled touch says so");
      [recognizer reset];
      Check(told(arena).count == 0, "nothing is left to tell after the last");

      //- AppKit ends it with a finger down
      sent(arena, recognizer, NSTouchPhaseBegan, @[finger(@"c", NSTouchPhaseBegan, 200, 150)]);
      [recognizer reset];
      e = wm_get_events(arena, 0);
      B32 cancelled = 0;
      for(WM_Event *m = e.first; m != 0; m = m->next) { cancelled |= m->kind == WM_EventKind_Touch && m->touch_phase == WM_TouchPhase_Cancel; }
      Check(cancelled, "a reset with a finger down cancels it");

      //- the title bar
      wm_window_clear_custom_border_data(handle);
      wm_window_push_custom_title_bar(handle, 30);
      wm_window_push_custom_title_bar_client_area(handle, r2f32p(300, 0, 400, 30));
      // A frame's title bar counts from the next events on.
      wm_get_events(arena, 0);
      NSPoint before = [ns_window frame].origin;
      e = sent(arena, recognizer, NSTouchPhaseBegan, @[finger(@"d", NSTouchPhaseBegan, 200, 10)]);
      U64 told = e.count;
      e = sent(arena, recognizer, NSTouchPhaseMoved, @[finger(@"d", NSTouchPhaseMoved, 230, 30)]);
      told += e.count;
      e = sent(arena, recognizer, NSTouchPhaseEnded, @[finger(@"d", NSTouchPhaseEnded, 200, 10)]);
      told += e.count;
      NSPoint after = [ns_window frame].origin;
      Check(told == 0 && fabs(after.x - before.x - 30) < 1 && fabs(before.y - after.y - 20) < 1, "a finger on the bare title bar moves the window, and the UI hears nothing");
      [recognizer reset];
      e = sent(arena, recognizer, NSTouchPhaseBegan, @[finger(@"e", NSTouchPhaseBegan, 350, 10)]);
      Check(e.count == 1 && is(e.first, WM_TouchPhase_Begin, 350, 10), "a button in the title bar is the UI's");
      sent(arena, recognizer, NSTouchPhaseEnded, @[finger(@"e", NSTouchPhaseEnded, 350, 10)]);
      [recognizer reset];
    }
    wm_window_close(handle);
  }
  fprintf(stderr, "Touch tests: %u failures\n", failures);
  exit(failures != 0);
}
