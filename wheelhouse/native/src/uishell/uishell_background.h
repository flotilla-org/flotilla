// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_BACKGROUND_H
#define UISHELL_BACKGROUND_H

// What is behind a window and its parts (docs/design/theme-backgrounds.md).

typedef struct UIShell_BackgroundSource UIShell_BackgroundSource;
struct UIShell_BackgroundSource
{
  U32 kind;   // WHEELHOUSE_BACKGROUND_*
  U32 moving; // Background_*
  B32 launched;
  String8 name;
  WheelhouseThemeGlow *lights;
  U64 light_count;
  // A wash's.
  F32 darkest, brightest;
};

typedef struct UIShell_ThemePart UIShell_ThemePart;
struct UIShell_ThemePart
{
  U32 fill; // WHEELHOUSE_FILL_*
  F32 tint, blur;
  UIShell_BackgroundSource own;
};

// What a theme says of them.
struct UI_ThemeBehind
{
  UIShell_BackgroundSource window;
  UIShell_ThemePart parts[WHEELHOUSE_PARTS];
  U32 sidebar; // WHEELHOUSE_SIDEBAR_*
};

// A background as it is drawn, once a frame: the window's, that blurred by
// one amount, or a part's own.
typedef struct UIShell_Slot UIShell_Slot;
struct UIShell_Slot
{
  UIShell_BackgroundSource *source;
  F32 blur;
  B32 own, wanted, changed;
  Vec4F32 ground, text;
  F32 em;
  Vec2F32 size, pointer;
  F32 darkest, brightest;
  R_Handle texture;
};

typedef struct UIShell_Behind UIShell_Behind;
struct UIShell_Behind
{
  RD_WindowState *window;
  UI_Theme *theme;
  // `off` and `chosen` are the person's word, over any theme's.
  B32 on, off, chosen, see_through, blurs, still, covered;
  U32 drawn;
  // The window's, then as many as are in use.
  UIShell_Slot slots[12];
  U32 slot_count;
};

// What boxes in `color` are made of: a slot's piece, under `tint` of it.
struct UI_Fill
{
  UIShell_Slot *slot;
  Vec4F32 color;
  F32 tint;
  Rng2F32 frame;
};

internal F32 uishell_fill_tint(UIShell_Look *l, UIShell_Slot *slot, Vec4F32 color, F32 tint);
internal UI_Fill *uishell_ground_fill(Vec4F32 color);
internal UI_Fill *uishell_tinted_fill(UIShell_Look *l, Vec4F32 color, F32 tint, F32 blur);
internal UI_Fill *uishell_part_fill(UIShell_Look *l, U32 part, Vec4F32 color, Rng2F32 frame);
internal UI_Fill *uishell_fill_over(UIShell_Look *l, UI_Fill *fill, Vec4F32 color);
internal Vec4F32 uishell_fill_seen(UI_Fill *fill, Vec4F32 color);
internal void uishell_fill_draw(UI_Fill *fill, Rng2F32 rect, Vec4F32 color, F32 *alphas, F32 *radii, F32 thickness, F32 softness);
internal U32 uishell_sidebar_style(void);
internal B32 uishell_sidebar_has_base(void);
internal UI_Fill *uishell_title_fill(Vec4F32 color);
internal B32 uishell_fill_is(UI_Fill *fill, Vec4F32 color);
internal void uishell_ground_edge_ui(UIShell_Look *l, Rng2F32 rect, F32 inset, B32 in_sidebar, B32 titled);
internal UI_ThemeBehind *uishell_theme_behind(Arena *arena, U32 sidebar);

#endif // UISHELL_BACKGROUND_H
