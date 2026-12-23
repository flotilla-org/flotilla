// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- Wheelhouse.app's own parts, set up for this account (docs/mac-app.md;
// wheelhouse-suite does the work).

internal void
uishell_suite_start(void)
{
  Temp scratch = scratch_begin(0, 0);
  // A Dashboard that reads this machine's flotillad leaves `flotilla` to
  // find it as it does without Wheelhouse.
  UIShell_Subscription *own = uishell_subscription_from_text(str8_lit("default"));
  String8 link = own || !uishell_dashboard.dir.size ? str8_zero() : push_str8f(scratch.arena, "%S/flotilla.sock", uishell_dashboard.dir);
  uishell_suite.handle = wheelhouse_suite_start(uishell_sidebar_text(link), wm_send_wakeup_event);
  uishell_suite_route();
  scratch_end(scratch);
}

internal void
uishell_suite_stop(void)
{
  wheelhouse_suite_stop(uishell_suite.handle);
  MemoryZeroStruct(&uishell_suite);
}

// Terminals' `flotilla` reaches the one fleet the Dashboard subscribes to. With
// several it reaches none: which one to act on is the person's to say.
internal void
uishell_suite_route(void)
{
  if(!uishell_suite.handle) { return; }
  String8 publication = str8_zero();
  U64 fleets = 0;
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  { if(s->publication.size) { publication = s->publication; fleets += 1; } }
  wheelhouse_suite_route(uishell_suite.handle, uishell_sidebar_text(str8_zero()), uishell_sidebar_text(publication), fleets != 1);
}

// Between frames. What only the person can put right opens the connecting
// screen as it comes up, once.
internal void
uishell_suite_poll(void)
{
  if(!uishell_suite.handle) { return; }
  U32 before = uishell_suite.view.tender;
  WheelhouseSuiteView *view = &uishell_suite.view;
  wheelhouse_suite_show(uishell_suite.handle, view);
  U64 hash = u64_hash_from_seed_str8(view->tender*2 + view->answering, uishell_sidebar_string(view->trouble));
  hash = u64_hash_from_seed_str8(hash, uishell_sidebar_string(view->fingerprint));
  if(hash != uishell_suite.hash)
  {
    uishell_suite.hash = hash;
    rd_request_frame();
  }
  if(view->tender != before && (view->tender == WHEELHOUSE_TENDER_AWAITING_APPROVAL || view->tender == WHEELHOUSE_TENDER_FAILED))
  { uishell_cmd("connect"); }
}

internal void
uishell_suite_link_tools(void)
{
  if(!uishell_suite.handle)
  {
    log_user_errorf("Only Wheelhouse.app carries the command-line tools; this build doesn't.");
    return;
  }
  U32 linked = 0;
  char *said = wheelhouse_suite_link_tools(uishell_suite.handle, &linked);
  wm_graphical_message(!linked, linked ? str8_lit("Command-line tools installed") : str8_lit("Not every command-line tool was installed"), str8_cstring(said));
  wheelhouse_string_free(said);
}
