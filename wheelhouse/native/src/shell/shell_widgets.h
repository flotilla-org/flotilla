// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef SHELL_WIDGETS_H
#define SHELL_WIDGETS_H

////////////////////////////////
//~ rjf: Cell Types

typedef U32 RD_CellFlags;
enum
{
  RD_CellFlag_CodeContents = (1<<0),
  RD_CellFlag_Border       = (1<<1),
  // Its row is drawn as selected, so it is not filled again.
  RD_CellFlag_InRow        = (1<<2),
};

typedef struct RD_CellParams RD_CellParams;
struct RD_CellParams
{
  RD_CellFlags flags;
  String8 pre_edit_value;
  // Shown instead of the value while it isn't being edited.
  DR_FStrList value_fstrs;
  TxtPt *cursor;
  TxtPt *mark;
  U8 *edit_buffer;
  U64 edit_buffer_size;
  U64 *edit_string_size_out;
};

////////////////////////////////
//~ rjf: UI Building Helpers

#define RD_Font(slot) UI_Font(rd_font_from_slot(slot)) UI_TextRasterFlags(rd_raster_flags_from_slot((slot)))

////////////////////////////////
//~ rjf: UI Widgets: Fancy Title Strings

// Where what `query` finds is in `text`.
internal FuzzyMatchRangeList rd_match_ranges_from_string(Arena *arena, String8 query, String8 text);
internal DR_FStrList rd_title_fstrs_from_cfg(Arena *arena, CFG_Node *cfg, B32 include_extras);
internal DR_FStrList rd_title_fstrs_from_cfg_ex(Arena *arena, CFG_Node *cfg, B32 include_extras, B32 include_icon);
internal RD_IconKind rd_icon_kind_from_cfg(CFG_Node *cfg);
internal DR_FStrList rd_title_fstrs_from_code_name(Arena *arena, String8 code_name);

////////////////////////////////
//~ rjf: UI Widgets: Loading Overlay

internal void rd_loading_overlay(Rng2F32 rect, F32 loading_t, U64 progress_v, U64 progress_v_target);

////////////////////////////////
//~ rjf: UI Widgets: Fancy Buttons

internal void rd_cmd_binding_buttons(String8 name, String8 filter, B32 add_new);
internal UI_Signal rd_menu_bar_button(String8 string);
internal UI_Signal rd_cmd_spec_button(String8 name);
internal void rd_cmd_list_menu_buttons(U64 count, String8 *cmd_names, U32 *fastpath_codepoints);
internal UI_Signal rd_icon_button(RD_IconKind kind, FuzzyMatchRangeList *matches, String8 string);
internal UI_Signal rd_icon_buttonf(RD_IconKind kind, FuzzyMatchRangeList *matches, char *fmt, ...);

////////////////////////////////
//~ rjf: UI Widgets: Text View

internal B32 rd_do_txt_controls(TXT_TextInfo *info, String8 data, U64 line_count_per_page, TxtPt *cursor, TxtPt *mark, S64 *preferred_column);

////////////////////////////////
//~ rjf: UI Widgets: Fancy Labels

internal DR_FStrList rd_fstrs_from_rich_string(Arena *arena, String8 string);
internal UI_Signal rd_label(String8 string);
internal UI_Signal rd_error_label(String8 string);
internal B32 rd_help_label(String8 string);
internal DR_FStrList rd_fstrs_from_code_string(Arena *arena, F32 alpha, B32 indirection_size_change, Vec4F32 base_color, String8 string);

////////////////////////////////
//~ rjf: UI Widgets: Line Edit

internal UI_Signal rd_cell(RD_CellParams *params, String8 string);
internal UI_Signal rd_cellf(RD_CellParams *params, char *fmt, ...);

#endif // SHELL_WIDGETS_H
