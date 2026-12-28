// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef MAC_FONT_PROVIDER_H
#define MAC_FONT_PROVIDER_H

#pragma push_macro("internal")
#pragma push_macro("global")
#pragma push_macro("FileInfo")
#undef internal
#undef global
#define FileInfo MACOS_SDK_FileInfo
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <CoreText/CoreText.h>
#undef FileInfo
#pragma pop_macro("FileInfo")
#pragma pop_macro("global")
#pragma pop_macro("internal")
#if defined(nil)
# undef nil
#endif

typedef struct MAC_FP_Font MAC_FP_Font;
struct MAC_FP_Font
{
  MAC_FP_Font *next;
  CGDataProviderRef provider;
  CGFontRef cg_font;
  // Borrowed by the UI font cache. Bounded even during continuous zoom.
  CTFontRef coverage_font;
  CTFontRef raster_font;
  F32 raster_size;
  B32 has_color_tables;
  // The colour tables, borrowed in place, read on first use.
  B32 color_tables_read;
  CFDataRef colr;
  CFDataRef cblc;
  CFDataRef cbdt;
  B32 has_sbix;
  // A font CoreGraphics won't open because it has no outlines, such as Noto
  // Color Emoji's CBDT build: its bytes, which cblc and cbdt point into. It
  // has no cg_font and draws only its bitmaps, through fp_raster_glyph; the
  // metrics, codepoint and string raster hooks skip it, as they need cg_font.
  CFDataRef bitmap_only;
};

typedef struct MAC_FP_State MAC_FP_State;
struct MAC_FP_State
{
  Arena *arena;
  MAC_FP_Font *free_font;
  B32 system_color_emoji_fonts_resolved;
  FP_SystemFontArray system_color_emoji_fonts;
};

global MAC_FP_State *mac_fp_state = 0;

internal MAC_FP_Font *mac_fp_font_from_handle(FP_Handle handle);
internal FP_Handle mac_fp_handle_from_font(MAC_FP_Font *font);
internal MAC_FP_Font *mac_fp_font_alloc(void);
internal void mac_fp_font_release(MAC_FP_Font *font);
internal B32 mac_fp_cg_font_has_color_tables(CGFontRef cg_font);
internal FP_Handle mac_fp_open_bitmap_only(CFDataRef data, U32 face_index);
internal String8 mac_fp_system_font_path_from_family(Arena *arena, String8 family);

#endif // MAC_FONT_PROVIDER_H
