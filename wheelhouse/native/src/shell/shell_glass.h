// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef SHELL_GLASS_H
#define SHELL_GLASS_H

// Glass, the quality cap for floating surfaces (CONTEXT.md; #908). Plain data,
// so its rules test without a window.

typedef enum RD_Glass
{
  RD_Glass_Off,
  RD_Glass_Tint,
  RD_Glass_Blur,
  RD_Glass_Liquid,
  RD_Glass_COUNT
}
RD_Glass;

typedef U32 RD_GlassCaps;
enum
{
  RD_GlassCap_SoftwareRenderer   = (1<<0),
  RD_GlassCap_ReduceTransparency = (1<<1),
  RD_GlassCap_IncreaseContrast   = (1<<2),
};

typedef struct RD_GlassLevel RD_GlassLevel;
struct RD_GlassLevel
{
  RD_Glass glass;
  B32 more_opaque; // reduce transparency: a tint is drawn nearer opaque
  B32 opaque_menus; // the renderer cannot blur: text behind a menu would mix with its own
  B32 border;      // increase contrast: opaque surfaces get a border
};

read_only global String8 rd_glass_names[RD_Glass_COUNT] =
{
  str8_lit_comp("off"),
  str8_lit_comp("tint"),
  str8_lit_comp("blur"),
  str8_lit_comp("liquid"),
};

// Until the lens lands, `liquid` draws as `blur` and the Theme asks for `blur`.
#define RD_GLASS_THEME_DEFAULT RD_Glass_Blur

// The level `name` names; `fallback` for anything else, an empty name included.
internal RD_Glass rd_glass_from_name(String8 name, RD_Glass fallback);
internal RD_GlassLevel rd_glass_level_resolve(String8 theme_default, String8 setting, RD_GlassCaps caps);
// Translates the old keys (`background_blur = 0`, `opaque_backgrounds = 1`)
// into a `glass` value; empty when they ask for nothing below the default.
// An existing `glass` value wins over both.
internal String8 rd_glass_from_legacy(String8 glass, String8 background_blur, String8 opaque_backgrounds);

#endif // SHELL_GLASS_H
