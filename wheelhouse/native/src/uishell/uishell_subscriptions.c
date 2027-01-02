// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- The Dashboard's provider subscriptions (CONTEXT.md, Dashboard; ADR 0012).
// Each names a Content Provider the Dashboard subscribes to: a subscription
// ID (UUIDv7), made when it is added, which is the provider the core stamps
// on every fact it publishes; its kind (only "flotilla" so far); and how to
// connect: the Tender publication of a host's flotillad, empty for
// Flotilla's own on this machine, as the daily driver's --publication chose
// it.
//
// They are kept in the Dashboard directory, in a file of Wheelhouse's own,
// in its config syntax:
//
//   <Dashboard>/subscriptions.wheelhouse
//     subscription:
//     {
//       id: "<subscription ID>"
//       kind: "flotilla"
//       publication: "tender/<fingerprint>:flotilla/http/<fleet>/<home>"
//     }
//
// not in the core's dashboard record, which is the core's alone: each
// window still has a core (and records) of its own while subscriptions
// belong to the process, and the subscription runner that will own them is
// a host-side crate, not the core (wheelhouse#305).
//
// Live (with --andamento_socket, or in Wheelhouse.app), each subscription's Content Provider
// reads its flotillad's described tables (wheelhouse-tables' provider.rs):
// Flotilla's own on this machine, or another host's through the Tender
// Binding of its publication. While the Binding isn't following, a table is
// refused or the listing can't be read, the provider isn't connected and its
// status says why: that takes over (uishell_notices.c). Retry Subscriptions,
// or Try again there, opens refused tables again. A subscription saved with a daemon endpoint (ssh://...),
// as older Dashboards have, starts nothing: its status says to subscribe to
// the host's publication instead, and it is stale, with no entities.
// Its facts are stamped with the subscription as their provider; the local
// endpoint's (one-off scripts, the git watcher) are the host's own
// ("wheelhouse"). Until its listing and every table's watch are up, and
// while their connection is down, its provider is stale: its facts are kept
// and marked, rather than taken for the whole fleet. Removing a
// subscription stops its provider and retracts its facts; workspaces open
// on them are kept, retained.

internal void
uishell_subscription_set_stale(UIShell_Subscription *s, B32 stale)
{
  s->stale = stale;
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    UIShell_SidebarState *state = uishell_sidebar_init(ws);
    if(state->core == 0) { continue; }
    char *error = 0;
    uishell_sidebar_result(state, wheelhouse_provider_set_stale(state->core, uishell_sidebar_text(s->id), stale, &error), error);
    uishell_sidebar_refresh(state);
  }
  rd_request_frame();
}

// Says which machine there is no route to, or that it isn't for want of one.
internal void
uishell_subscription_tell_unrouted(UIShell_Subscription *s, WheelhouseCore *core)
{
  WheelhouseText host = {0};
  if(s->unrouted) { wheelhouse_tables_provider_unrouted_host(s->tables, &host); }
  wheelhouse_provider_set_unrouted(core, uishell_sidebar_text(s->id), host);
}

typedef struct UIShell_SubscriptionCore UIShell_SubscriptionCore;
struct UIShell_SubscriptionCore
{
  UIShell_Subscription *subscription;
  WheelhouseCore *core;
};

// A subscription's patch, given to one core alone.
internal U32
uishell_subscription_apply_to_core(void *context, const U8 *data, size_t size)
{
  UIShell_SubscriptionCore *to = (UIShell_SubscriptionCore *)context;
  char *error = 0;
  B32 accepted = wheelhouse_apply_patch_json(to->core, wheelhouse_ingress_now_ms(), uishell_sidebar_text(to->subscription->id),
    (WheelhouseText){data, size}, &error);
  if(error) { fprintf(stderr, "Subscription %.*s: %s\n", str8_varg(to->subscription->id), error); }
  wheelhouse_string_free(error);
  return accepted ? 1 : 0;
}

// A new core: a subscription that is stale now is stale there too, and its
// Content Provider gives it what it has given the others.
internal void
uishell_subscriptions_prepare_core(WheelhouseCore *core)
{
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    if(s->stale) { wheelhouse_provider_set_stale(core, uishell_sidebar_text(s->id), 1, 0); }
    uishell_subscription_tell_unrouted(s, core);
    UIShell_SubscriptionCore to = {s, core};
    if(s->tables) { wheelhouse_tables_provider_snapshot(s->tables, uishell_subscription_apply_to_core, &to); }
  }
}

// Its Content Provider, when live and of a kind Wheelhouse connects, or the
// status it shows instead.
internal void
uishell_subscription_connect(UIShell_Subscription *s)
{
  if(!uishell_subscriptions.live || s->tables || s->status.size || !str8_match(s->kind, str8_lit("flotilla"), 0)) { return; }
  char *status = 0;
  s->tables = wheelhouse_tables_provider_start(uishell_sidebar_text(s->daemon), uishell_sidebar_text(s->publication),
    wm_send_wakeup_event, &status);
  if(uishell_joining_has_door(s->publication)) { wheelhouse_tables_provider_was_let_in(s->tables); }
  if(status)
  {
    uishell_subscription_set_status(s, str8_cstring(status));
    wheelhouse_string_free(status);
    // Nothing it has is the fleet's.
    uishell_subscription_set_stale(s, 1);
  }
}

// What the subscription shows now (empty when nothing needs saying), noted
// on stderr as it changes.
internal void
uishell_subscription_set_status(UIShell_Subscription *s, String8 status)
{
  s->standing = wheelhouse_tables_provider_standing(s->tables);
  if(str8_match(s->status, status, 0)) { return; }
  arena_clear(s->status_arena);
  s->status = push_str8_copy(s->status_arena, status);
  if(status.size) { fprintf(stderr, "Subscription %.*s: %.*s\n", str8_varg(s->id), str8_varg(s->status)); }
  rd_request_frame();
}

// How the logical state names it: its publication, its
// daemon endpoint, or Flotilla for Flotilla's own.
internal String8
uishell_subscription_name(UIShell_Subscription *s)
{
  return s->publication.size ? s->publication : s->daemon.size ? s->daemon : str8_lit("Flotilla");
}

// A publication's fleet, empty for one from before they carried it, and its
// home in `home_out`.
internal String8
uishell_subscription_fleet(UIShell_Subscription *s, String8 *home_out)
{
  String8 before = str8_lit("/http/");
  U64 at = str8_find_needle(s->publication, 0, before, 0);
  if(at + before.size >= s->publication.size) { return str8_zero(); }
  String8 name = str8_skip(s->publication, at + before.size);
  U64 slash = str8_find_needle(name, 0, str8_lit("/"), 0);
  *home_out = str8_skip(name, slash + 1);
  return slash < name.size ? str8_prefix(name, slash) : str8_zero();
}

// The same for a person to read: the fleet's name, with the home it is read
// from only where another subscription is to a fleet of that name.
internal String8
uishell_subscription_short_name(Arena *arena, UIShell_Subscription *s)
{
  String8 home = {0}, fleet = uishell_subscription_fleet(s, &home);
  if(home.size > 16) { home = str8_prefix(home, 8); }
  if(!fleet.size) { return home.size ? home : uishell_subscription_name(s); }
  for(UIShell_Subscription *other = uishell_subscriptions.first; other; other = other->next)
  {
    String8 other_home = {0};
    if(other != s && str8_match(uishell_subscription_fleet(other, &other_home), fleet, 0)) { return push_str8f(arena, "%S (%S)", fleet, home); }
  }
  return fleet;
}

// Hands each verb the fleet has answered back to the window that asked for
// it, and each state read; `closing` ends those it hasn't.
internal void
uishell_subscription_answers(UIShell_Subscription *s, B32 closing)
{
  WheelhouseVerbAnswer answer = {0};
  while(wheelhouse_tables_provider_answer(s->tables, closing, &answer))
  {
    RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(answer.window));
    UIShell_SidebarState *state = ws != &rd_nil_window_state ? ws->sidebar : 0;
    if(state == 0 || state->core == 0) { continue; }
    char *error = 0;
    B32 ok = wheelhouse_complete(state->core, answer.request, answer.done ? WHEELHOUSE_COMPLETE_VERB : WHEELHOUSE_COMPLETE_ERROR,
      (WheelhouseWorkspaceId){0}, answer.why, &error);
    uishell_sidebar_result(state, ok, error);
    rd_request_frame();
  }
  WheelhouseStateRead read = {0};
  while(wheelhouse_tables_provider_state(s->tables, closing, &read))
  {
    UIShell_SidebarState *state = uishell_sidebar_window_state(cfg_node_from_id(read.window));
    if(state == 0 || state->core == 0) { continue; }
    char *error = 0;
    B32 ok = wheelhouse_complete_outcome(state->core, read.request, read.answered, read.state, read.why, &error);
    uishell_sidebar_result(state, ok, error);
    rd_request_frame();
  }
}

internal void
uishell_subscription_disconnect(UIShell_Subscription *s)
{
  uishell_subscription_answers(s, 1);
  wheelhouse_notices_forget_fleet(uishell_notices()->store, uishell_sidebar_text(s->id));
  wheelhouse_tables_provider_stop(s->tables);
  s->tables = 0;
  arena_clear(s->status_arena);
  s->status = str8_zero();
  s->standing = WHEELHOUSE_STANDING_CLEAR;
}

internal UIShell_Subscription *
uishell_subscription_push(String8 id, String8 kind, String8 publication, String8 daemon)
{
  UIShell_Subscriptions *subs = &uishell_subscriptions;
  Arena *arena = arena_alloc();
  UIShell_Subscription *s = push_array(arena, UIShell_Subscription, 1);
  s->arena = arena;
  s->id = push_str8_copy(arena, id);
  s->kind = push_str8_copy(arena, kind);
  s->publication = push_str8_copy(arena, publication);
  s->daemon = push_str8_copy(arena, daemon);
  s->status_arena = arena_alloc();
  SLLQueuePush(subs->first, subs->last, s);
  subs->count++;
  return s;
}

// Stops every subscription's provider and forgets them.
internal void
uishell_subscriptions_close(void)
{
  UIShell_Subscriptions *subs = &uishell_subscriptions;
  for(UIShell_Subscription *s = subs->first, *next = 0; s; s = next)
  {
    next = s->next;
    uishell_subscription_disconnect(s);
    arena_release(s->status_arena);
    arena_release(s->arena);
  }
  subs->first = subs->last = 0;
  subs->count = 0;
}

internal String8
uishell_subscriptions_path(Arena *arena)
{
  return uishell_dashboard.dir.size ? push_str8f(arena, "%S/subscriptions.wheelhouse", uishell_dashboard.dir) : str8_zero();
}

// The Dashboard's subscriptions, in place of any it had (a launch, or
// another Dashboard opened), connected if live.
internal void
uishell_subscriptions_load(void)
{
  uishell_subscriptions_close();
  Temp scratch = scratch_begin(0, 0);
  String8 path = uishell_subscriptions_path(scratch.arena);
  String8 text = path.size ? data_from_file_path(scratch.arena, path) : str8_zero();
  MD_Node *root = text.size ? md_tree_from_string(scratch.arena, text) : &md_nil_node;
  for MD_EachNode(n, root->first)
  {
    String8 fields[4] = {0};
    String8 names[4] = {str8_lit("id"), str8_lit("kind"), str8_lit("publication"), str8_lit("daemon")};
    for(U64 i = 0; i < ArrayCount(names); i++)
    { fields[i] = raw_from_escaped_str8(scratch.arena, md_child_from_string(n, names[i], 0)->first->string); }
    if(!str8_match(n->string, str8_lit("subscription"), 0) || !uishell_dashboard_id_is_valid(fields[0])) { continue; }
    uishell_subscription_push(fields[0], fields[1].size ? fields[1] : str8_lit("flotilla"), fields[2], fields[3]);
  }
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next) { uishell_subscription_connect(s); }
  scratch_end(scratch);
}

internal void
uishell_subscriptions_save(void)
{
  if(!uishell_dashboard.dir.size) { return; }
  Temp scratch = scratch_begin(0, 0);
  String8List lines = {0};
  str8_list_push(scratch.arena, &lines, str8_lit("// The Dashboard's provider subscriptions, kept by Wheelhouse (uishell_subscriptions.c).\n"));
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    str8_list_pushf(scratch.arena, &lines, "subscription:\n{\n  id: \"%S\"\n  kind: \"%S\"\n", escaped_from_raw_str8(scratch.arena, s->id),
      escaped_from_raw_str8(scratch.arena, s->kind));
    if(s->publication.size)
    { str8_list_pushf(scratch.arena, &lines, "  publication: \"%S\"\n", escaped_from_raw_str8(scratch.arena, s->publication)); }
    if(s->daemon.size) { str8_list_pushf(scratch.arena, &lines, "  daemon: \"%S\"\n", escaped_from_raw_str8(scratch.arena, s->daemon)); }
    str8_list_push(scratch.arena, &lines, str8_lit("}\n"));
  }
  uishell_dashboard_save_identity();
  if(!uishell_dashboard_make_directories(uishell_dashboard.dir) ||
     !uishell_sidebar_record_write(uishell_subscriptions_path(scratch.arena), str8_list_join(scratch.arena, &lines, 0)))
  { log_user_errorf("Couldn't save the Dashboard's subscriptions in \"%S\".", uishell_dashboard.dir); }
  scratch_end(scratch);
}

internal void
uishell_subscriptions_go_live(void)
{
  uishell_subscriptions.live = 1;
  uishell_joining_start();
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next) { uishell_subscription_connect(s); }
}

internal UIShell_Subscription *
uishell_subscription_add(String8 kind, String8 publication)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_Subscription *s =
    uishell_subscription_push(uishell_string_from_workspace_id(scratch.arena, uishell_workspace_id_make()), kind, publication, str8_zero());
  scratch_end(scratch);
  uishell_subscriptions_save();
  uishell_subscription_connect(s);
  return s;
}

// The subscription of `kind` to `publication`, added if the Dashboard has none.
internal UIShell_Subscription *
uishell_subscription_ensure(String8 kind, String8 publication)
{
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  { if(str8_match(s->kind, kind, 0) && !s->daemon.size && str8_match(s->publication, publication, 0)) { return s; } }
  return uishell_subscription_add(kind, publication);
}

internal UIShell_Subscription *
uishell_subscription_from_id(String8 id)
{
  UIShell_Subscription *s = uishell_subscriptions.first;
  for(; s && !str8_match(s->id, id, 0); s = s->next) {}
  return s;
}

// The subscription a person named: its ID, its publication or daemon
// endpoint, or "default" for Flotilla's own.
internal UIShell_Subscription *
uishell_subscription_from_text(String8 text)
{
  text = str8_skip_chop_whitespace(text);
  B32 own = str8_match(text, str8_lit("default"), 0);
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    if(str8_match(s->id, text, StringMatchFlag_CaseInsensitive)) { return s; }
    if(own ? (!s->publication.size && !s->daemon.size) : (str8_match(s->publication, text, 0) || str8_match(s->daemon, text, 0))) { return s; }
  }
  return 0;
}

// Retry Subscriptions: every provider opens the tables flotillad refused
// again, and reads its listing again.
internal void
uishell_subscriptions_retry(void)
{
  uishell_subscriptions.retries += 1;
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next) { wheelhouse_tables_provider_retry(s->tables); }
}

// Stops its provider, retracts its facts from every window's core (a
// workspace open on one keeps it, retained) and forgets it.
internal void
uishell_subscription_remove(UIShell_Subscription *s)
{
  UIShell_Subscriptions *subs = &uishell_subscriptions;
  uishell_subscription_disconnect(s);
  wheelhouse_joining_leave(uishell_joining.handle, uishell_sidebar_text(s->publication));
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    UIShell_SidebarState *state = uishell_sidebar_init(ws);
    if(state->core == 0) { continue; }
    char *error = 0;
    uishell_sidebar_result(state, wheelhouse_provider_retract(state->core, uishell_sidebar_text(s->id), &error), error);
    uishell_sidebar_refresh(state);
  }
  UIShell_Subscription *prev = 0;
  for(UIShell_Subscription *c = subs->first; c && c != s; c = c->next) { prev = c; }
  if(prev) { prev->next = s->next; } else { subs->first = s->next; }
  if(subs->last == s) { subs->last = prev; }
  subs->count--;
  arena_release(s->status_arena);
  arena_release(s->arena);
  uishell_subscriptions_save();
  rd_request_frame();
}

// Between frames: each Content Provider's patches applied as its
// subscription's, its status as it says, and its provider stale while its
// tables aren't all read.
internal void
uishell_subscriptions_poll(void)
{
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    if(!s->tables) { continue; }
    wheelhouse_tables_provider_poll(s->tables, uishell_sidebar_apply_provided, s);
    uishell_subscription_answers(s, 0);
    char *status = wheelhouse_tables_provider_status(s->tables);
    uishell_subscription_set_status(s, status ? str8_cstring(status) : str8_zero());
    wheelhouse_string_free(status);
    B32 stale = !wheelhouse_tables_provider_connected(s->tables);
    if(stale != s->stale) { uishell_subscription_set_stale(s, stale); }
    B32 unrouted = stale && s->standing == WHEELHOUSE_STANDING_NO_ROUTE;
    if(unrouted != s->unrouted)
    {
      s->unrouted = unrouted;
      for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
      {
        UIShell_SidebarState *state = uishell_sidebar_init(ws);
        if(state->core) { uishell_subscription_tell_unrouted(s, state->core); uishell_sidebar_refresh(state); }
      }
    }
  }
  uishell_subscriptions_tell();
}

// What the person is told of them. A fleet that is out of reach takes over
// (docs/design/notices.md); what one says while it can be read, such as a
// table it refused, or that it is saved in a form no longer read, is a notice.
internal void
uishell_subscriptions_tell(void)
{
  if(!uishell_subscriptions.live) { return; }
  Temp scratch = scratch_begin(0, 0);
  WheelhouseNotices *store = uishell_notices()->store;
  WheelhouseNoticeTime now = uishell_notices_now();
  WheelhouseNoticePost *posts = push_array(scratch.arena, WheelhouseNoticePost, uishell_subscriptions.count);
  U64 count = 0;
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next)
  {
    if(s->tables)
    {
      B32 out = s->standing == WHEELHOUSE_STANDING_TAKEN_OUT;
      String8 why = out ? str8_lit("Someone in the fleet can let this computer back in.") : s->status;
      wheelhouse_notices_fleet(store, uishell_sidebar_text(s->id), uishell_sidebar_text(uishell_subscription_short_name(scratch.arena, s)), uishell_sidebar_text(why), !s->stale, now);
      wheelhouse_notices_taken_out(store, uishell_sidebar_text(s->id), out);
    }
    if(s->status.size && !(s->tables && s->stale))
    { posts[count++] = (WheelhouseNoticePost){.text = uishell_sidebar_text(s->status), .from = uishell_sidebar_text(uishell_subscription_short_name(scratch.arena, s))}; }
  }
  wheelhouse_notices_hold(store, uishell_sidebar_text(str8_lit("subscriptions")), posts, count, now);
  scratch_end(scratch);
}

// How the logical state names a provider: its subscription's position in
// the Dashboard, "local" for the core's or the host's own, or "removed" for
// one it no longer has.
internal String8
uishell_subscription_label(Arena *arena, String8 provider)
{
  if(!provider.size || str8_match(provider, uishell_sidebar_local_provider, 0) || str8_match(provider, uishell_sidebar_host_provider, 0))
  { return str8_lit("local"); }
  U64 index = 1;
  for(UIShell_Subscription *s = uishell_subscriptions.first; s; s = s->next, index++)
  { if(str8_match(s->id, provider, 0)) { return push_str8f(arena, "%I64u", index); } }
  return str8_lit("removed");
}
