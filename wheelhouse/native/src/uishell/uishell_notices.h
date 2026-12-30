// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What Wheelhouse has to tell the person (docs/design/notices.md). The core
// keeps the one store of them (wheelhouse_notices_*); this gives it what the
// host has to say, and shows it.

#ifndef UISHELL_NOTICES_H
#define UISHELL_NOTICES_H

typedef enum UIShell_NoticePlaceKind
{
  UIShell_NoticePlaceKind_None,
  UIShell_NoticePlaceKind_View,
  UIShell_NoticePlaceKind_File,
}
UIShell_NoticePlaceKind;

// Where Go there goes. Kept in the store as bytes: the kind, then the
// address or the path.
typedef struct UIShell_NoticePlace UIShell_NoticePlace;
struct UIShell_NoticePlace
{
  U32 kind;
  RD_ViewAddress view;
  String8 path;
};

typedef struct UIShell_Notices UIShell_Notices;
struct UIShell_Notices
{
  WheelhouseNotices *store;
  U64 last_id;
  // What errors logged meanwhile are from, in place of the command or View
  // that logged them (UIShell_NoticesFrom).
  String8 from;
  String8 from_file;
  // The last command of the person's that failed, for its notice's Try again.
  Arena *again_arena;
  UIShell_Cmd again;
  U64 again_id;
  // Rows from a fleet out of reach are dimmed.
  B32 failing;
};

internal UIShell_Notices *uishell_notices(void);
internal WheelhouseNoticeTime uishell_notices_now(void);

// Adds a notice. `just_done`: it answers what the person just did.
// Returns its ID.
internal U64 uishell_notice_post(CFG_ID window, String8 from, UIShell_NoticePlace place, String8 text, B32 just_done);
// The log's hook for user errors, once its outermost scope has them.
internal void uishell_notice_log_error(String8 text);
// Whether the command being run is the person's: none an app writes its files
// with, or an automation client asked for.
internal B32 uishell_notices_person_acting(void);

internal B32 uishell_notices_from_begin(String8 from, String8 file);
internal void uishell_notices_from_end(void);
// Errors logged in the block are from `from`, and about the file at `file`.
#define UIShell_NoticesFrom(from, file) DeferLoop(uishell_notices_from_begin((from), (file)), uishell_notices_from_end())

#endif // UISHELL_NOTICES_H
