// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_YOU_H
#define UISHELL_YOU_H

#define UISHELL_YOU_FILE_NAME "you.kdl"

internal void uishell_you_import(CFG_Node *user);
internal void uishell_you_open(CFG_Node *user);
internal void uishell_you_save(void);
internal String8 uishell_you_report(void);

#endif // UISHELL_YOU_H
