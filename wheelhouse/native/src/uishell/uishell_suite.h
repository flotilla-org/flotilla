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

internal void uishell_page_tab_open(String8 kind);
// The page the next Settings built opens, as project_settings asks for.
global String8 uishell_settings_page_wanted;

#endif // UISHELL_SUITE_H
