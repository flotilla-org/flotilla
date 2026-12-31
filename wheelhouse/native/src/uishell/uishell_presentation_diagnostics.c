// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Exercise real native presentation admission in a running application. No
// synthetic OS input: the existing mounted Jackstay diagnostics cover routing.
#if OS_MAC
// A CI runner's display can offer no drawable for seconds (#5440), so a check
// that needs one waits for it. This only ends a wait for one that never comes.
#define UISHELL_DISPLAY_WAIT_US 20000000

internal B32
uishell_presentation_wait(WM_Window window, R_Handle renderer)
{
  Temp scratch = scratch_begin(0, 0);
  U64 end = now_time_us()+UISHELL_DISPLAY_WAIT_US;
  while(!r_window_frame_ready(window, renderer) && now_time_us() < end)
  {
    wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now});
    r_window_request_frame(window, renderer, 1);
    sleep_ms(1);
  }
  B32 ready = r_window_frame_ready(window, renderer);
  scratch_end(scratch);
  return ready;
}

internal void
uishell_presentation_submit(WM_Window window, R_Handle renderer)
{
  R_PassList passes = {0};
  r_begin_frame();
  r_window_begin_frame(window, renderer);
  r_window_submit(window, renderer, &passes);
  r_window_end_frame(window, renderer);
  wm_window_presented(window);
  r_end_frame();
}
#endif

// Exercise the nested tracking-loop path without synthesizing OS input. The
// real AppKit window changes continuously, and the real resize/display clocks
// must present before the tracking scope ends, not only after mouse release.
internal B32
uishell_live_resize_diagnostics(void)
{
#if OS_MAC
  RD_WindowState *ws=rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  NSWindow *window=mac_wm_test_ns_window(ws->os);
  R_MTL_Window *renderer=r_mtl_window_from_handle(ws->r);
  if(!renderer->display_link) { return 0; }
  if(r_mtl_state->presentation_log_fd<0)
  { r_mtl_state->presentation_log_fd = open("/dev/null", O_WRONLY); }
  U64 first=r_mtl_state->presentation_log_serial;
  rd_request_frame();
  ws->render_pending = 1;
  NSSize original=window.contentView.frame.size;
  __block U32 step=0;
  NSTimer *timer=[NSTimer timerWithTimeInterval:.001 repeats:YES block:^(NSTimer *t) {
    step++;
    mac_wm_test_set_content_size(ws->os,700+step%180,500+step%100);
  }];
  [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
  [window.delegate windowWillStartLiveResize:[NSNotification notificationWithName:NSWindowWillStartLiveResizeNotification object:window]];
  // Long enough for many geometry changes, and for the display to offer frames.
  U64 begin=now_time_us();
  while(now_time_us()-begin<750000 || (r_mtl_state->presentation_log_serial-first<3 && now_time_us()-begin<UISHELL_DISPLAY_WAIT_US))
    [[NSRunLoop mainRunLoop] runMode:NSEventTrackingRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
  U64 during=r_mtl_state->presentation_log_serial-first;
  [timer invalidate];
  [window.delegate windowDidEndLiveResize:[NSNotification notificationWithName:NSWindowDidEndLiveResizeNotification object:window]];
  [window setContentSize:original];
  fprintf(stderr,"live resize: %llu submissions during %u geometry changes: %s\n",during,step,during>=3?"passed":"FAILED");
  return during>=3;
#else
  return 0;
#endif
}


// A built frame is presented, or it leaves no trace. Drive the real loop with
// the display link: a hover-like preview demand switches the visible workspace
// to a new full-window surface, whose first build must not be marked drawn
// unless it reached the screen.
internal B32 update(void);
internal R_Readback uishell_overview_benchmark_readback(Arena *arena, RD_WindowState *ws);
global U64 uishell_skipped_frame_step;
global U64 uishell_skipped_frame_demand_from;
global U64 uishell_skipped_frame_forced;
global U64 uishell_skipped_frame_unpresented;
global U64 uishell_skipped_frame_wait_us;
global U64 uishell_skipped_frame_early;

internal void
uishell_skipped_frame_prepare(RD_WindowState *ws)
{
  uishell_skipped_frame_step += 1;
  rd_request_frame();
  if(uishell_skipped_frame_demand_from && uishell_skipped_frame_step >= uishell_skipped_frame_demand_from)
  {
    // Any recent demand makes every workspace build through a surface.
    rd_workspace_preview_demand_push(ws, max_U64, 240.f);
    // Input that arrived between display callbacks, before this fix.
    if(uishell_skipped_frame_step == uishell_skipped_frame_demand_from && uishell_skipped_frame_forced)
    { ws->render_ready = 0; }
  }
  if(!ws->render_ready) { uishell_skipped_frame_unpresented += 1; }
#if OS_MAC
  // A visible window's build goes without a drawable only once the display has
  // had R_MTL_DISPLAY_WAIT_LIMIT_US to offer one. The wait for the next build
  // starts as this one does, or later if this one is presented.
  U64 now = now_time_us();
  B32 visible = wm_window_facts(ws->os)->visible;
  if(!ws->render_ready && visible && now-uishell_skipped_frame_wait_us < R_MTL_DISPLAY_WAIT_LIMIT_US) { uishell_skipped_frame_early += 1; }
  U64 pending_since_us = r_mtl_window_from_handle(ws->r)->pending_since_us;
  uishell_skipped_frame_wait_us = pending_since_us != 0 ? pending_since_us : now;
#endif
}

// Pixels brighter than the stage's clear colour.
internal U64
uishell_skipped_frame_lit_pixels(R_Readback image)
{
  U64 lit = 0;
  for(U64 i = 0; i+3 < image.data.size; i += 4)
  {
    U8 *p = image.data.str+i;
    if(p[0] > 8 || p[1] > 8 || p[2] > 8) { lit += 1; }
  }
  return lit;
}

internal B32
uishell_skipped_frame_diagnostics(void)
{
#if OS_MAC
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  if(!r_mtl_window_from_handle(ws->r)->display_link)
  { fprintf(stderr, "skipped frames: FAIL no display link\n"); return 0; }
  Temp scratch = scratch_begin(0, 0);
  B32 ok = 1;
  rd_state->frame_replay.prepare_window = uishell_skipped_frame_prepare;
  for(U64 i = 0; i < 30; i += 1) { update(); }
  U64 baseline = uishell_skipped_frame_lit_pixels(uishell_overview_benchmark_readback(scratch.arena, ws));

  // An unpresented build where the demand starts, then presented frames.
  uishell_skipped_frame_forced = 1;
  uishell_skipped_frame_demand_from = uishell_skipped_frame_step+1;
  for(U64 i = 0; i < 10; i += 1) { update(); }
  U64 after = uishell_skipped_frame_lit_pixels(uishell_overview_benchmark_readback(scratch.arena, ws));
  B32 kept = baseline > 0 && after*10 >= baseline*9;
  fprintf(stderr, "skipped frames: stage lit pixels %llu before demand, %llu after an unpresented first surface frame: %s\n",
          baseline, after, kept ? "passed" : "FAILED");
  ok = ok && kept;

  // Wakes far faster than the display: none may start a build before the
  // display has offered a drawable, or had its time to. How many it offers is
  // the machine's doing (#5440), so the builds without one aren't limited.
  uishell_skipped_frame_forced = 0;
  uishell_skipped_frame_unpresented = 0;
  uishell_skipped_frame_early = 0;
  NSTimer *timer = [NSTimer timerWithTimeInterval:.001 repeats:YES block:^(NSTimer *t) { wm_send_wakeup_event(); }];
  [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
  U64 steps = uishell_skipped_frame_step;
  for(U64 i = 0; i < 30; i += 1) { update(); }
  [timer invalidate];
  steps = uishell_skipped_frame_step-steps;
  B32 waited = uishell_skipped_frame_early == 0 && steps > 0;
  fprintf(stderr, "skipped frames: %llu of %llu builds under 1 kHz wakes had no drawable, %llu of them before the display had %u ms to offer one: %s\n",
          uishell_skipped_frame_unpresented, steps, uishell_skipped_frame_early, R_MTL_DISPLAY_WAIT_LIMIT_US/1000, waited ? "passed" : "FAILED");
  ok = ok && waited;

  // A covered window may get no display callbacks; its frames must not wait
  // for them, though with no drawable they come paced, as unseen frames do.
  NSWindow *native = mac_wm_test_ns_window(ws->os);
  NSWindow *cover = [[NSWindow alloc] initWithContentRect:[native frame] styleMask:NSWindowStyleMaskBorderless
                                                  backing:NSBackingStoreBuffered defer:NO];
  [cover setReleasedWhenClosed:NO];
  [cover setOpaque:YES];
  [cover setBackgroundColor:[NSColor blackColor]];
  [cover setLevel:NSFloatingWindowLevel];
  [cover orderFrontRegardless];
  U64 occlusion_deadline = now_time_us()+3000000;
  while(([native occlusionState] & NSWindowOcclusionStateVisible) && now_time_us() < occlusion_deadline)
  { [[NSRunLoop mainRunLoop] runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.01]]; }
  if([native occlusionState] & NSWindowOcclusionStateVisible)
  { fprintf(stderr, "skipped frames: occlusion not reported here; covered-window check skipped\n"); }
  else
  {
    // Shorter than the relink interval, so the link the later checks use
    // isn't one made while the window was covered.
    U64 begin = now_time_us(), builds = 0;
    while(now_time_us()-begin < R_MTL_DISPLAY_RELINK_INTERVAL_US/2) { update(); builds += 1; }
    U64 elapsed = now_time_us()-begin;
    B32 prompt = builds >= (elapsed/RD_UNSEEN_FRAME_INTERVAL_US)/2;
    fprintf(stderr, "skipped frames: a covered window built %llu times in %llu ms: %s\n", builds, elapsed/1000, prompt ? "passed" : "FAILED");
    ok = ok && prompt;
  }
  [cover close];
  [cover release];

  // A display link that stops firing for a visible window: builds wait for
  // it only up to the limit, so they neither stall nor spin.
  R_MTL_Window *mtl_window = r_mtl_window_from_handle(ws->r);
  U64 visible_deadline = now_time_us()+3000000;
  while(!([native occlusionState] & NSWindowOcclusionStateVisible) && now_time_us() < visible_deadline)
  { [[NSRunLoop mainRunLoop] runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.01]]; }
  // One that stays stopped past the relink interval is replaced, and its
  // window presents again once a link fires.
  CAMetalDisplayLink *stopped_link = [mtl_window->display_link retain];
  mtl_window->display_delegate->window = 0;
  {
    U64 begin = now_time_us();
    for(U64 i = 0; i < 20; i += 1) { update(); }
    U64 elapsed = now_time_us()-begin;
    B32 paced = elapsed >= 1000000 && elapsed < 4000000;
    fprintf(stderr, "skipped frames: 20 builds of a window whose display link stopped took %llu ms: %s\n", elapsed/1000, paced ? "passed" : "FAILED");
    ok = ok && paced;
  }
  B32 relinked = mtl_window->display_link != stopped_link;
  fprintf(stderr, "skipped frames: a display link stopped for over %llu ms is replaced: %s\n",
          (U64)R_MTL_DISPLAY_RELINK_INTERVAL_US/1000, relinked ? "passed" : "FAILED");
  ok = ok && relinked;
  [stopped_link release];
  mtl_window->display_delegate->window = mtl_window;
  {
    U64 steps_before = uishell_skipped_frame_step, unpresented_before = uishell_skipped_frame_unpresented;
    U64 begin = now_time_us();
    B32 resumed = 0;
    while(!resumed && now_time_us()-begin < UISHELL_DISPLAY_WAIT_US)
    {
      update();
      resumed = uishell_skipped_frame_step-steps_before > uishell_skipped_frame_unpresented-unpresented_before;
    }
    fprintf(stderr, "skipped frames: presentation resumes once the link fires, after %llu ms: %s\n", (now_time_us()-begin)/1000, resumed ? "passed" : "FAILED");
    ok = ok && resumed;
  }
  // A link that keeps firing is kept. Whether one fires is the machine's
  // display's doing, and CI's can go quiet for seconds: while no build is
  // presented, the check hears from the link in the display's place. A link
  // that fires unheard still presents, so it is replaced and fails.
  {
    CAMetalDisplayLink *firing_link = mtl_window->display_link;
    U64 steps_before = uishell_skipped_frame_step, unpresented_before = uishell_skipped_frame_unpresented;
    B32 visible = !!([native occlusionState] & NSWindowOcclusionStateVisible);
    U64 begin = now_time_us(), presented = 0, presented_us = begin, stood_in = 0;
    mtl_window->link_heard_us = begin;
    while(now_time_us()-begin < 2*R_MTL_DISPLAY_RELINK_INTERVAL_US)
    {
      update();
      U64 now = now_time_us();
      U64 presented_now = (uishell_skipped_frame_step-steps_before) - (uishell_skipped_frame_unpresented-unpresented_before);
      if(presented_now != presented) { presented = presented_now; presented_us = now; }
      else if(now-presented_us >= R_MTL_DISPLAY_RELINK_INTERVAL_US/2)
      {
        mtl_window->link_heard_us = presented_us = now;
        stood_in += 1;
      }
    }
    B32 kept = mtl_window->display_link == firing_link;
    U64 steps = uishell_skipped_frame_step-steps_before, unpresented = uishell_skipped_frame_unpresented-unpresented_before;
    fprintf(stderr, "skipped frames: a firing display link is kept (%llu of %llu builds unpresented, the display stood in for %llu times, visible %d then %d): %s\n",
            unpresented, steps, stood_in, visible, !!([native occlusionState] & NSWindowOcclusionStateVisible), kept ? "passed" : "FAILED");
    ok = ok && kept;
  }
  rd_state->frame_replay.prepare_window = 0;
  scratch_end(scratch);
  return ok;
#else
  fprintf(stderr, "skipped frame diagnostics require macOS\n");
  return 0;
#endif
}

// Frames no window can present (each covered, or its display asleep, with no
// drawable coming) build unseen, and an unseen build doesn't use up the
// request. They must come paced, about every RD_UNSEEN_FRAME_INTERVAL_US, not
// back to back; input still wakes the pump at once.
global U64 uishell_unseen_frame_builds;

internal void
uishell_unseen_frame_prepare(RD_WindowState *ws)
{
  // Input, such as the pointer passing over the window, rightly wakes builds.
  if(ws->ui_events.count == 0) { uishell_unseen_frame_builds += 1; }
  // Something on screen keeps asking, as an animation does.
  rd_request_frame();
}

internal B32
uishell_unseen_frame_diagnostics(void)
{
  if(rd_state->first_window_state == &rd_nil_window_state) { return 0; }
  B32 ok = 1;
  rd_state->frame_replay.prepare_window = uishell_unseen_frame_prepare;
  rd_state->frame_replay.no_presentation = 1;
  update();
  U64 expected = 1000000/RD_UNSEEN_FRAME_INTERVAL_US;
  {
    U64 builds_before = uishell_unseen_frame_builds;
    U64 begin = now_time_us();
    while(now_time_us()-begin < 1000000) { update(); }
    U64 builds = uishell_unseen_frame_builds-builds_before;
    B32 paced = builds >= expected/3 && builds <= expected*2;
    fprintf(stderr, "unseen frames: %llu builds in 1 s with no window able to present, about %llu expected: %s\n",
            (unsigned long long)builds, (unsigned long long)expected, paced ? "passed" : "FAILED");
    ok = ok && paced;
  }
  {
    wm_send_wakeup_event();
    U64 begin = now_time_us();
    update();
    U64 elapsed = now_time_us()-begin;
    B32 prompt = elapsed < RD_UNSEEN_FRAME_INTERVAL_US*3/4;
    fprintf(stderr, "unseen frames: a wake builds after %llu ms: %s\n", (unsigned long long)elapsed/1000, prompt ? "passed" : "FAILED");
    ok = ok && prompt;
  }
  rd_state->frame_replay.no_presentation = 0;
  rd_state->frame_replay.prepare_window = 0;
  return ok;
}

// An idle window builds no frames: nothing asks for one because time passed,
// only because something changed or is due. Builds are counted, not
// presentations, so the count doesn't depend on the display.
global U64 uishell_idle_frame_builds;
global U64 uishell_idle_frame_presented;
global U64 uishell_idle_frame_most_requested;
global U64 uishell_idle_frame_unseen;
global U64 uishell_idle_frame_until_us;

internal void
uishell_idle_frame_prepare(RD_WindowState *ws)
{
  uishell_idle_frame_presented += ws->render_ready;
  // The frame the run's own timed request builds at its end isn't counted.
  if(now_time_us() < uishell_idle_frame_until_us)
  {
    uishell_idle_frame_builds += 1;
    // What asked, and whether the build was seen: a request that no window
    // can present is built again until one can (wheelhouse#971), which many
    // unseen builds after one request show.
    if(rd_state->frame_requester_file != 0)
    {
      fprintf(stderr, "idle frames: build %llu, %llu ms before the run ends: %s:%u asked (last command \"%s\")\n",
              (unsigned long long)uishell_idle_frame_builds, (unsigned long long)(uishell_idle_frame_until_us-now_time_us())/1000,
              rd_state->frame_requester_file, rd_state->frame_requester_line, (char *)rd_state->frame_command);
      rd_state->frame_requester_file = 0;
    }
    uishell_idle_frame_unseen += !ws->render_ready;
    uishell_idle_frame_most_requested = Max(uishell_idle_frame_most_requested, rd_state->num_frames_requested);
  }
}

// Frames built in the real loop over the next `duration_us`. A timed request
// for its end lets the pump wait for nothing else.
internal U64
uishell_idle_frame_run(U64 duration_us)
{
  // A window that can't present (a CI runner's, with no display) never uses
  // up a request, and builds it again paced (RD_UNSEEN_FRAME_INTERVAL_US) for
  // as long as it waits. Requests left from before a run that presented
  // nothing are dropped, so a run counts only what is asked for in it.
  if(uishell_idle_frame_presented == 0)
  {
    rd_state->num_frames_requested = 0;
    for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next) { w->render_pending = 0; }
  }
  uishell_idle_frame_presented = 0;
  uishell_idle_frame_most_requested = 0;
  uishell_idle_frame_unseen = 0;
  // Requests the last run's closing frame made are built in this one: keep
  // who asked, so its builds are named (#5391).
  if(rd_state->num_frames_requested == 0)
  {
    rd_state->frame_requester_file = 0;
    rd_state->frame_command[0] = 0;
  }
  U64 before = uishell_idle_frame_builds;
  uishell_idle_frame_until_us = now_time_us()+duration_us;
  // The run ends once its own timed request is used up, not merely once its
  // time has passed: a request still pending would be the earliest in the
  // next run, come due at once there, and be counted as that run's build.
  for(;;)
  {
    rd_request_frame_at(uishell_idle_frame_until_us);
    update();
    B32 request_left = rd_state->frame_deadline_us != 0 && rd_state->frame_deadline_us <= uishell_idle_frame_until_us;
    if(now_time_us() >= uishell_idle_frame_until_us && !request_left) { break; }
  }
  return uishell_idle_frame_builds-before;
}

// Runs until what was changed has been drawn and its animations have finished,
// within 10 s; returns the frames built. A run can build nothing with an
// animation unfinished, as it drops the requests left from a run that
// presented nothing; the frame that closes the run then asks for more.
internal U64
uishell_idle_frame_settle(void)
{
  U64 result = 0;
  U64 begin = now_time_us();
  for(;;)
  {
    U64 builds = uishell_idle_frame_run(500000);
    result += builds;
    B32 settled = builds == 0 && rd_state->frame_requester_file == 0;
    if(settled || now_time_us()-begin > 10000000) { break; }
  }
  return result;
}

internal B32
uishell_idle_frame_diagnostics(void)
{
  if(rd_state->first_window_state == &rd_nil_window_state) { return 0; }
  B32 ok = 1;
  rd_state->frame_replay.prepare_window = uishell_idle_frame_prepare;
  // Startup settles: its loads, layout and animations finish.
  U64 settle_begin = now_time_us(), settle_builds = uishell_idle_frame_settle();
  fprintf(stderr, "idle frames: startup built %llu frames over %llu ms\n",
          (unsigned long long)settle_builds, (unsigned long long)(now_time_us()-settle_begin)/1000);
  // An idle window's polls (the sidebar's every 250 ms) and the OS's own
  // periodic events find nothing changed. Two builds allow for one stray OS
  // event, such as a focus change from the X server as the window settles.
  {
    U64 builds = uishell_idle_frame_run(3000000);
    B32 idle = builds <= 2;
    fprintf(stderr, "idle frames: %llu frames built in 3 s of idling (%llu unseen, at most %llu requested), at most 2 allowed: %s\n",
            (unsigned long long)builds, (unsigned long long)uishell_idle_frame_unseen,
            (unsigned long long)uishell_idle_frame_most_requested, idle ? "passed" : "FAILED");
    ok = ok && idle;
  }
  // So does one whose tool strip shows, wide, with the keys in it: nothing
  // about it changes by itself.
  {
    RD_WindowState *ws = rd_state->first_window_state;
    CFG_Node *user = rd_user_cfg();
    Temp scratch = scratch_begin(0, 0);
    // It shows where a View is behind another.
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
    CFG_Node *workspace = split.inventory.selected ? cfg_node_from_id(split.inventory.selected->id) : &cfg_nil_node;
    RD_PanelAddress leaf = rd_fixture_leaf(rd_fixture_owner(workspace));
    CFG_Node *behind[] = {rd_fixture_view(leaf, str8_lit("text"), str8_zero(), 0), rd_fixture_view(leaf, str8_lit("text"), str8_zero(), 1)};
    scratch_end(scratch);
    rd_device_setting_write(user, str8_lit("show_tool_strip"), str8_lit("1"));
    rd_device_setting_write(user, UISHELL_TOOL_STRIP_WIDE, str8_lit("1"));
    ws->tool_strip_focused = 1;
    rd_request_frame();
    uishell_idle_frame_settle();
    B32 shown = ws->tool_strip_focused && ws->sidebar && ws->sidebar->strip_wide;
    U64 builds = uishell_idle_frame_run(2000000);
    B32 idle = shown && builds <= 2;
    fprintf(stderr, "idle frames: %llu frames built in 2 s with the tool strip wide and the keys in it (%s), at most 2 allowed: %s\n",
            (unsigned long long)builds, shown ? "shown" : ws->tool_strip_focused ? "NARROW" : ws->tool_strip_shown ? "NOT IN IT" : "NOT SHOWN", idle ? "passed" : "FAILED");
    ok = ok && idle;
    ws->tool_strip_focused = 0;
    rd_device_setting_write(user, str8_lit("show_tool_strip"), str8_zero());
    rd_device_setting_write(user, UISHELL_TOOL_STRIP_WIDE, str8_zero());
    for EachElement(i, behind) { rd_fixture_remove(behind[i]); }
    rd_request_frame();
    uishell_idle_frame_settle();
  }
  // A wake from another thread with nothing behind it builds the frame it
  // woke, and asks for no more. (macOS delivers it as an event; X11 and
  // Windows as a wait that returns none.) Requests are counted, not builds:
  // a window that can't present builds a wake's frame again, paced.
  {
    wm_send_wakeup_event();
    U64 builds = uishell_idle_frame_run(500000);
    B32 quiet = builds >= 1 && uishell_idle_frame_most_requested == 0;
    fprintf(stderr, "idle frames: a bare wake built %llu frames, asking for at most %llu more: %s\n",
            (unsigned long long)builds, (unsigned long long)uishell_idle_frame_most_requested, quiet ? "passed" : "FAILED");
    ok = ok && quiet;
  }
  // An autosave with a change to write writes it, and asks for no frames:
  // nothing drawn changes as the files are written (#5391).
  {
    Temp scratch = scratch_begin(0, 0);
    String8 change = str8_lit("idle_frame_autosave");
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    cfg_node_child_from_string_or_alloc(rd_state->cfg, user, change);
    rd_state->autosave_due_us = 1;
    wm_send_wakeup_event();
    U64 builds = uishell_idle_frame_run(500000);
    String8 written = data_from_file_path(scratch.arena, rd_state->user_path);
    B32 saved = str8_find_needle(written, 0, change, 0) < written.size;
    B32 quiet = saved && uishell_idle_frame_most_requested == 0;
    fprintf(stderr, "idle frames: an autosave (%s) built %llu frames, asking for at most %llu more: %s\n",
            saved ? "written" : "NOT WRITTEN", (unsigned long long)builds,
            (unsigned long long)uishell_idle_frame_most_requested, quiet ? "passed" : "FAILED");
    ok = ok && quiet;
    scratch_end(scratch);
  }
  // A change made just before a window goes idle is written about 5 s later by
  // the clock, though no frame but the change's own is built (#5396). The
  // frame that ends the run would save it too, so the file must be older than
  // one written just after that frame.
  {
    Temp scratch = scratch_begin(0, 0);
    String8 change = str8_lit("idle_frame_last_change");
    CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
    cfg_node_child_from_string_or_alloc(rd_state->cfg, user, change);
    wm_send_wakeup_event();
    U64 builds = uishell_idle_frame_run(500000);
    U64 idle_builds = uishell_idle_frame_run(5500000);
    String8 marker = push_str8f(scratch.arena, "%S.idle_frame", rd_state->user_path);
    write_data_to_file_path(marker, change);
    U64 marker_ms = properties_from_file_path(marker).modified, written_ms = properties_from_file_path(rd_state->user_path).modified;
    delete_file_at_path(marker);
    U64 before_ms = marker_ms > written_ms ? marker_ms-written_ms : 0;
    String8 written = data_from_file_path(scratch.arena, rd_state->user_path);
    B32 saved = str8_find_needle(written, 0, change, 0) < written.size;
    B32 quiet = saved && before_ms >= 250 && idle_builds == 0;
    fprintf(stderr, "idle frames: a change (%llu frames), then 5.5 s idle (%llu frames): %s, %llu ms before the end: %s\n",
            (unsigned long long)builds, (unsigned long long)idle_builds, saved ? "written" : "NOT WRITTEN",
            (unsigned long long)before_ms, quiet ? "passed" : "FAILED");
    ok = ok && quiet;
    scratch_end(scratch);
  }
#if OS_WINDOWS
  // Windows sends a mouse move when something changes under a still pointer,
  // such as another app's window closing. Nothing moved, so nothing is built;
  // a move to a new position still is. The pointer's own position is used, as
  // a frame that finds it elsewhere makes the next move count.
  {
    WM_Window os = rd_state->first_window_state->os;
    HWND hwnd = (HWND)wm_native_surface(os).win32.hwnd;
    Vec2F32 mouse = wm_mouse_from_window(os);
    LPARAM still = MAKELPARAM((S32)mouse.x, (S32)mouse.y);
    LPARAM moved = MAKELPARAM((S32)mouse.x+1, (S32)mouse.y);
    PostMessageW(hwnd, WM_MOUSEMOVE, 0, still);
    uishell_idle_frame_run(500000);
    U64 still_builds = 0;
    for(U64 i = 0; i < 10; i += 1)
    {
      PostMessageW(hwnd, WM_MOUSEMOVE, 0, still);
      still_builds += uishell_idle_frame_run(200000);
    }
    PostMessageW(hwnd, WM_MOUSEMOVE, 0, moved);
    U64 moved_builds = uishell_idle_frame_run(500000);
    B32 quiet = still_builds == 0 && moved_builds > 0;
    fprintf(stderr, "idle frames: 10 mouse moves under a still pointer built %llu frames, a real one %llu: %s\n",
            (unsigned long long)still_builds, (unsigned long long)moved_builds, quiet ? "passed" : "FAILED");
    ok = ok && quiet;
  }
#endif
  // What the sidebar's poll watches changes: a fact lapses a second in, and
  // the poll's tick finds it gone.
  {
    String8 patch = str8_lit("{\"target\":{\"kind\":\"root\"},\"source_id\":\"idle-frame\","
                             "\"set\":{\"idle-frame.lapsing\":{\"value\":{\"type\":\"text\",\"value\":\"lapsing\"},\"ttl_ms\":1000}},\"unset\":[]}");
    B32 applied = uishell_sidebar_apply_live(0, patch.str, patch.size) == 1;
    U64 applied_builds = uishell_idle_frame_run(500000);
    U64 builds = uishell_idle_frame_run(1500000);
    B32 woke = applied && builds > 0;
    fprintf(stderr, "idle frames: a fact applied (%s, %llu frames, automation endpoint %s) then lapsing builds %llu frames: %s\n",
            applied ? "applied" : "NOT APPLIED", (unsigned long long)applied_builds, uishell_ingress ? "running" : "NOT RUNNING",
            (unsigned long long)builds, woke ? "passed" : "FAILED");
    ok = ok && woke;
  }
  rd_state->frame_replay.prepare_window = 0;
  return ok;
}

internal B32
uishell_presentation_diagnostics(void)
{
#if OS_MAC
  B32 ok = 1;
#define PresentationCheck(test, text) do { if(!(test)) { fprintf(stderr, "presentation: FAIL %s\n", text); ok = 0; } } while(0)
  Temp scratch = scratch_begin(0, 0);
  for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
  { r_window_request_frame(w->os, w->r, 0); }
  WM_Window windows[2] = {wm_window_open(r2f32p(60, 80, 400, 300), 0, str8_lit("Presentation A")),
                          wm_window_open(r2f32p(500, 80, 400, 300), 0, str8_lit("Presentation B"))};
  R_Handle renderers[2] = {r_window_equip(windows[0]), r_window_equip(windows[1])};
  for(U64 i = 0; i < 2; i += 1)
  {
    PresentationCheck(!r_window_frame_ready(windows[i], renderers[i]), "first frame waits for display admission");
    wm_window_first_paint(windows[i]);
    R_MTL_Window *native = r_mtl_window_from_handle(renderers[i]);
    PresentationCheck(native->display_link != 0, "native display link exists");
    r_window_request_frame(windows[i], renderers[i], 0);
    PresentationCheck(!r_window_frame_ready(windows[i], renderers[i]), "cancel leaves no drawable");
    PresentationCheck(native->display_link.paused, "idle link is paused");
    r_window_request_frame(windows[i], renderers[i], 1);
  }
  for(U64 i = 0; i < 2; i += 1)
  {
    PresentationCheck(uishell_presentation_wait(windows[i], renderers[i]), "both windows independently become ready");
    uishell_presentation_submit(windows[i], renderers[i]);
    PresentationCheck(!r_window_frame_ready(windows[i], renderers[i]), "submit consumes the opportunity");
    r_window_request_frame(windows[i], renderers[i], 0);
  }
  // The same pump can return input/content wakes while no drawable is ready.
  wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now});
  wm_send_wakeup_event();
  WM_EventList events = wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Event});
  PresentationCheck(events.count > 0, "ordinary wake does not wait for presentation");
  PresentationCheck(!events.frame_ready, "paused links do not generate display wakes");

  NSWindow *window = mac_wm_test_ns_window(windows[0]);
  mac_wm_test_set_content_size(windows[0], 460, 320);
  r_window_request_frame(windows[0], renderers[0], 1);
  PresentationCheck(uishell_presentation_wait(windows[0], renderers[0]), "resize produces a new opportunity");
  R_MTL_Window *native = r_mtl_window_from_handle(renderers[0]);
  PresentationCheck(native->ready_drawable.texture.width == (NSUInteger)native->drawable_size.x &&
                    native->ready_drawable.texture.height == (NSUInteger)native->drawable_size.y,
                    "drawable geometry follows resize");
  uishell_presentation_submit(windows[0], renderers[0]);

  WM_MonitorArray monitors = wm_push_monitors_array(scratch.arena);
  for(U64 i = 0; i < monitors.count; i += 1)
  {
    wm_window_set_monitor(windows[0], monitors.v[i]);
    r_window_request_frame(windows[0], renderers[0], 1);
    PresentationCheck(uishell_presentation_wait(windows[0], renderers[0]), "display move resumes presentation");
    PresentationCheck(native->display_hz == [[window screen] maximumFramesPerSecond], "display rate follows window");
    PresentationCheck(native->ready_drawable.texture.width == (NSUInteger)native->drawable_size.x &&
                      native->ready_drawable.texture.height == (NSUInteger)native->drawable_size.y,
                      "drawable follows backing scale");
    uishell_presentation_submit(windows[0], renderers[0]);
  }
  wm_window_set_minimized(windows[0], 1);
  // Miniaturization is an asynchronous AppKit/Dock transition.
  U64 minimize_deadline = now_time_us()+3000000;
  while(!wm_window_facts(windows[0])->minimized && now_time_us() < minimize_deadline)
  { wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now}); sleep_ms(1); }
  PresentationCheck(wm_window_facts(windows[0])->minimized, "native minimization completed");
  r_window_request_frame(windows[0], renderers[0], 1);
  PresentationCheck(!r_window_frame_ready(windows[0], renderers[0]) && native->display_link.paused,
                    "minimized window pauses without admitting a frame");
  wm_window_set_minimized(windows[0], 0);
  r_window_request_frame(windows[0], renderers[0], 1);
  PresentationCheck(uishell_presentation_wait(windows[0], renderers[0]), "restored window becomes ready");

  // A dialog of the system's takes its window's input, holds up nothing, and
  // gives one answer.
  for(U64 file = 0; file < 2; file += 1)
  {
    U64 id = file ? wm_request_file(windows[1], str8_lit("/tmp")) :
                    wm_request_message(windows[1], 0, str8_lit("Presentation diagnostics"), str8_lit("Closes itself."));
    WM_RequestResult answer = {0};
    PresentationCheck(id != 0 && !wm_take_request_result(scratch.arena, &answer), "a dialog opens without an answer");
    PresentationCheck(wm_request_message(windows[1], 0, str8_lit("Second"), str8_zero()) == 0, "a window has one dialog at a time");
    NSWindow *parent = mac_wm_test_ns_window(windows[1]);
    NSEvent *press = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:0
      timestamp:[[NSProcessInfo processInfo] systemUptime] windowNumber:[parent windowNumber]
      context:0 characters:@"k" charactersIgnoringModifiers:@"k" isARepeat:NO keyCode:40];
    [NSApp postEvent:press atStart:NO];
    WM_EventList under = wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now});
    B32 pressed = 0;
    for(WM_Event *e = under.first; e != 0; e = e->next) { pressed |= e->kind == WM_EventKind_Press; }
    PresentationCheck(!pressed, "a window under a dialog takes no keys");
    if([parent attachedSheet] != 0) { [parent endSheet:[parent attachedSheet] returnCode:NSModalResponseCancel]; }
    B32 answered = 0;
    for(U64 end = now_time_us()+3000000; !answered && now_time_us() < end;)
    {
      wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Time, end});
      answered = wm_take_request_result(scratch.arena, &answer);
    }
    PresentationCheck(answered && answer.id == id && answer.accepted == !file && answer.path.size == 0, "a dialog's answer comes later, once");
    PresentationCheck(!wm_take_request_result(scratch.arena, &answer), "and only once");
  }
  for(U64 i = 0; i < 2; i += 1)
  {
    // Close with an outstanding request/drawable; callbacks must be invalidated
    // before the native renderer's window allocation can be reused.
    r_window_unequip(windows[i], renderers[i]);
    wm_window_close(windows[i]);
  }
  wm_next_events(scratch.arena, (WM_Wait){WM_WaitKind_Now});
  scratch_end(scratch);
#undef PresentationCheck
  fprintf(stderr, "presentation diagnostics %s\n", ok ? "passed" : "failed");
  return ok;
#else
  fprintf(stderr, "presentation diagnostics require macOS\n");
  return 0;
#endif
}
