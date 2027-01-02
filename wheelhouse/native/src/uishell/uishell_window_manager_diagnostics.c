// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What the app costs over this run's window manager: frames built, frames
// presented, the process's wake-ups and its CPU time, idle and under made-up
// input. It only counts; tools/compare-mac-window-managers.py compares two.
#if OS_MAC
#include <libproc.h>
#include <mach/mach_time.h>

global U64 uishell_wm_cost_builds;

internal void
uishell_wm_cost_prepare(RD_WindowState *ws)
{
  uishell_wm_cost_builds += 1;
}

typedef struct UIShell_WMCost UIShell_WMCost;
struct UIShell_WMCost { U64 builds, presented, wakeups, cpu_us; };

internal UIShell_WMCost
uishell_wm_cost_now(void)
{
  struct rusage_info_v2 usage = {0};
  proc_pid_rusage(getpid(), RUSAGE_INFO_V2, (rusage_info_t *)&usage);
  mach_timebase_info_data_t base = {0};
  mach_timebase_info(&base);
  return (UIShell_WMCost){uishell_wm_cost_builds, r_mtl_state->presentation_log_serial, usage.ri_pkg_idle_wkups + usage.ri_interrupt_wkups,
                          (usage.ri_user_time + usage.ri_system_time)*base.numer/base.denom/1000};
}

// Runs the real loop while `post` posts `count` events, evenly spread, from
// another thread, as the system's come.
internal void
uishell_wm_cost_phase(char *name, U64 duration_us, U64 count, void (^post)(U64 index))
{
  UIShell_WMCost before = uishell_wm_cost_now();
  U64 begin = now_time_us(), end = begin + duration_us;
  dispatch_group_t posting = dispatch_group_create();
  if(count != 0)
  {
    dispatch_group_async(posting, dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0), ^{
      for(U64 i = 0; i < count; i += 1)
      {
        U64 at = begin + i*duration_us/count, now = now_time_us();
        if(at > now) { usleep((U32)(at - now)); }
        @autoreleasepool { post(i); }
      }
    });
  }
  for(;now_time_us() < end;)
  {
    rd_request_frame_at(end);
    update();
  }
  dispatch_group_wait(posting, DISPATCH_TIME_FOREVER);
  dispatch_release(posting);
  UIShell_WMCost after = uishell_wm_cost_now();
  fprintf(stdout, "%s builds=%llu presented=%llu wakeups=%llu cpu_us=%llu\n", name, after.builds - before.builds,
          after.presented - before.presented, after.wakeups - before.wakeups, after.cpu_us - before.cpu_us);
  fflush(stdout);
}

// What an assistive tool finds under an element, asked as AppKit asks.
internal void
uishell_wm_accessible_count(id element, U64 depth, U64 *count, U64 *named)
{
  *count += 1;
  *named += [[element accessibilityLabel] length] != 0 || [[element accessibilityTitle] length] != 0;
  if(depth == 0) { return; }
  for(id child in [element accessibilityChildren]) { uishell_wm_accessible_count(child, depth - 1, count, named); }
}

internal B32
uishell_window_manager_diagnostics(void)
{
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  if(r_mtl_state->presentation_log_fd < 0) { r_mtl_state->presentation_log_fd = open("/dev/null", O_WRONLY); }
  rd_state->frame_replay.prepare_window = uishell_wm_cost_prepare;
  // Startup's loads and animations, and what follows from its last frame.
  for(U64 end = now_time_us()+5000000; now_time_us() < end;) { rd_request_frame_at(end); update(); }
  NSWindow *window = mac_wm_test_ns_window(ws->os);
  NSInteger number = [window windowNumber];
  NSSize size = [[window contentView] frame].size;
  fprintf(stdout, "window_manager=%.*s visible=%d focused=%d\n", str8_varg(wm_backend_name()), wm_window_facts(ws->os)->visible, wm_window_facts(ws->os)->focused);

  uishell_wm_cost_phase("idle", 6000000, 0, 0);
  // Left and Right, press and release: nothing in a fresh window types.
  uishell_wm_cost_phase("keys", 2000000, 80, ^(U64 i){
    [NSApp postEvent:[NSEvent keyEventWithType:(i & 1) ? NSEventTypeKeyUp : NSEventTypeKeyDown location:NSZeroPoint
      modifierFlags:NSEventModifierFlagFunction timestamp:[[NSProcessInfo processInfo] systemUptime] windowNumber:number context:0
      characters:(i & 2) ? @"\uf703" : @"\uf702" charactersIgnoringModifiers:(i & 2) ? @"\uf703" : @"\uf702" isARepeat:NO keyCode:(i & 2) ? 124 : 123] atStart:NO];
  });
  uishell_wm_cost_phase("moves", 2000000, 240, ^(U64 i){
    [NSApp postEvent:[NSEvent mouseEventWithType:NSEventTypeMouseMoved location:NSMakePoint(size.width/2 + (i % 60), size.height/2) modifierFlags:0
      timestamp:[[NSProcessInfo processInfo] systemUptime] windowNumber:number context:0 eventNumber:0 clickCount:0 pressure:0] atStart:NO];
  });
  uishell_wm_cost_phase("idle_after_input", 3000000, 0, 0);

  // Between frames, as AppKit's own loop runs a live resize.
  UIShell_WMCost before = uishell_wm_cost_now();
  __block U32 step = 0;
  NSTimer *timer = [NSTimer timerWithTimeInterval:.004 repeats:YES block:^(NSTimer *t) {
    step += 1;
    mac_wm_test_set_content_size(ws->os, 700 + step%180, 500 + step%100);
  }];
  [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
  [window.delegate windowWillStartLiveResize:[NSNotification notificationWithName:NSWindowWillStartLiveResizeNotification object:window]];
  for(U64 end = now_time_us()+2000000; now_time_us() < end;)
  { [[NSRunLoop mainRunLoop] runMode:NSEventTrackingRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.01]]; }
  [timer invalidate];
  [window.delegate windowDidEndLiveResize:[NSNotification notificationWithName:NSWindowDidEndLiveResizeNotification object:window]];
  UIShell_WMCost after = uishell_wm_cost_now();
  fprintf(stdout, "live_resize builds=%llu presented=%llu wakeups=%llu cpu_us=%llu\n", after.builds - before.builds,
          after.presented - before.presented, after.wakeups - before.wakeups, after.cpu_us - before.cpu_us);
  for(U64 end = now_time_us()+1000000; now_time_us() < end;) { rd_request_frame_at(end); update(); }
  uishell_wm_cost_phase("idle_after_resize", 3000000, 0, 0);
  rd_state->frame_replay.prepare_window = 0;

  // The first question turns the tree on; the next frame has it.
  NSView *view = (NSView *)wm_native_surface(ws->os).cocoa.view;
  [view accessibilityChildren];
  for(U64 i = 0; i < 3; i += 1) { rd_request_frame(); update(); }
  U64 count = 0, named = 0;
  uishell_wm_accessible_count(view, 32, &count, &named);
  NSRect frame = [window frame];
  B32 hit = [view accessibilityHitTest:NSMakePoint(NSMidX(frame), NSMidY(frame))] != 0;
  fprintf(stdout, "accessibility elements=%llu named=%llu hit=%d\n", count, named, hit);
  return 1;
}
#else
internal B32 uishell_window_manager_diagnostics(void) { fprintf(stderr, "window manager diagnostics require macOS\n"); return 0; }
#endif
