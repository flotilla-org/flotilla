// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_SUITE_H
#define UISHELL_SUITE_H

#include "wheelhouse.h"

//- What Wheelhouse.app carries, being set up (docs/mac-app.md). No handle
// in a bare build, which sets nothing up.
global struct
{
  WheelhouseSuite *handle;
  // As of the last poll; its texts are the handle's until the next.
  WheelhouseSuiteView view;
  U64 hash;
}
uishell_suite;

internal void uishell_suite_start(void);
internal void uishell_suite_stop(void);
internal void uishell_suite_poll(void);
internal void uishell_suite_link_tools(void);

internal RD_ViewAddress uishell_template_show(String8 kind, String8 slot);

//- Joining a fleet by an invite, and approving a reply (docs/mac-app.md).
// Live with the Dashboard's subscriptions.
global struct
{
  WheelhouseJoining *handle;
}
uishell_joining;

internal void uishell_joining_start(void);
internal void uishell_joining_stop(void);
internal void uishell_joining_poll(void);
// Whether the fleet read by `publication` let this machine in by an invite.
internal B32 uishell_joining_has_door(String8 publication);

#endif // UISHELL_SUITE_H
