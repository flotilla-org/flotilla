// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_SUBSCRIPTIONS_H
#define UISHELL_SUBSCRIPTIONS_H

#include "wheelhouse.h"

//- The Dashboard's provider subscriptions (uishell_subscriptions.c).
typedef struct UIShell_Subscription UIShell_Subscription;
struct UIShell_Subscription
{
  UIShell_Subscription *next;
  Arena *arena;
  // Saved in the Dashboard: its subscription ID (a UUIDv7, made when it is
  // added), the provider its facts are stamped with; its kind; and how to
  // connect: the Tender publication of a host's flotillad
  // (tender/<fingerprint>:flotilla/http/<fleet>/<home>), empty for Flotilla's own on this
  // machine. A daemon endpoint (ssh://...) is what older Dashboards saved;
  // such a subscription is kept, and says it isn't read.
  String8 id;
  String8 kind;
  String8 publication;
  String8 daemon;
  // While live: the Content Provider reading its flotillad's tables, and
  // what it shows: where they can't be read from here, how its Binding
  // stands while it isn't following, or a table flotillad refused (in
  // status_arena); and whether its provider is stale: the tables aren't all
  // read, or their connection is down.
  WheelhouseTablesProvider *tables;
  Arena *status_arena;
  String8 status;
  // WHEELHOUSE_STANDING_*: what its status is about.
  U32 standing;
  B32 stale;
  // It is stale for want of a route to the one machine it is read through.
  B32 unrouted;
};

typedef struct UIShell_Subscriptions UIShell_Subscriptions;
struct UIShell_Subscriptions
{
  UIShell_Subscription *first, *last;
  U64 count;
  // Live once the local endpoint is up: subscriptions read their tables.
  B32 live;
  // How often their tables were asked for again.
  U64 retries;
};

global UIShell_Subscriptions uishell_subscriptions;

// The provider of what Wheelhouse publishes itself (its .workspace
// entities, its workspaces' facts) and of what its local endpoint receives
// (one-off scripts, the git watcher, fixtures). Each subscription is a
// provider of its own; "local" is the core's, for its local sections,
// groups and refs, and no host publishes as it.
read_only global String8 uishell_sidebar_host_provider = str8_lit_comp("wheelhouse");
read_only global String8 uishell_sidebar_local_provider = str8_lit_comp("local");

internal void uishell_subscriptions_load(void);
internal void uishell_subscriptions_go_live(void);
internal void uishell_subscriptions_close(void);
internal UIShell_Subscription *uishell_subscription_add(String8 kind, String8 publication);
internal UIShell_Subscription *uishell_subscription_ensure(String8 kind, String8 publication);
internal String8 uishell_subscription_name(UIShell_Subscription *subscription);
internal String8 uishell_subscription_short_name(Arena *arena, UIShell_Subscription *subscription);
internal void uishell_subscriptions_retry(void);
internal void uishell_subscriptions_tell(void);
internal UIShell_Subscription *uishell_subscription_from_id(String8 id);
internal UIShell_Subscription *uishell_subscription_from_text(String8 text);
internal void uishell_subscription_remove(UIShell_Subscription *subscription);
internal void uishell_subscriptions_poll(void);
internal void uishell_subscription_set_stale(UIShell_Subscription *subscription, B32 stale);
internal void uishell_subscription_set_status(UIShell_Subscription *subscription, String8 status);
internal void uishell_subscriptions_prepare_core(WheelhouseCore *core);
internal String8 uishell_subscription_label(Arena *arena, String8 provider);

#endif // UISHELL_SUBSCRIPTIONS_H
