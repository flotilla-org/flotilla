// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Headless tests of Glass (native/src/shell/shell_glass.c; CONTEXT.md, #908).
#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "shell/shell_glass.h"
#include "base/base_inc.c"
#include "shell/shell_glass.c"

#define Check(x) do { if(!(x)) { fprintf(stderr, "FAIL line %d: %s\n", __LINE__, #x); failures++; } } while(0)
global U32 failures;

internal RD_Glass
cap_level(RD_Glass glass, RD_GlassCaps caps)
{
  return rd_glass_level_resolve(str8_zero(), rd_glass_names[glass], caps).glass;
}

internal void
entry_point(CmdLine *cmd_line)
{
  // The setting: unset takes the Theme's, the Theme's unset or unknown takes
  // blur, and a user value replaces the Theme's in either direction.
  Check(rd_glass_level_resolve(str8_zero(), str8_zero(), 0).glass == RD_Glass_Blur);
  Check(rd_glass_level_resolve(str8_lit("bogus"), str8_zero(), 0).glass == RD_Glass_Blur);
  Check(rd_glass_level_resolve(str8_lit("tint"), str8_zero(), 0).glass == RD_Glass_Tint);
  Check(rd_glass_level_resolve(str8_lit("tint"), str8_lit("liquid"), 0).glass == RD_Glass_Liquid);
  Check(rd_glass_level_resolve(str8_lit("liquid"), str8_lit("off"), 0).glass == RD_Glass_Off);
  Check(rd_glass_level_resolve(str8_lit("liquid"), str8_lit(" Tint "), 0).glass == RD_Glass_Tint);
  Check(rd_glass_level_resolve(str8_lit("off"), str8_lit("bogus"), 0).glass == RD_Glass_Off);

  // Each cap alone: software renderer and reduce transparency at tint,
  // increase contrast at off. Below its cap a level is left as it is.
  RD_Glass software[] = {RD_Glass_Off, RD_Glass_Tint, RD_Glass_Tint, RD_Glass_Tint};
  RD_Glass contrast[] = {RD_Glass_Off, RD_Glass_Off, RD_Glass_Off, RD_Glass_Off};
  for EachEnumVal(RD_Glass, g)
  {
    Check(cap_level(g, 0) == g);
    Check(cap_level(g, RD_GlassCap_SoftwareRenderer) == software[g]);
    Check(cap_level(g, RD_GlassCap_ReduceTransparency) == software[g]);
    Check(cap_level(g, RD_GlassCap_IncreaseContrast) == contrast[g]);
  }

  // Every setting under every set of caps: a cap never raises the level, the
  // result is the lowest cap that applies, and the accessibility caps say
  // how the capped level draws.
  for EachEnumVal(RD_Glass, g)
  for(RD_GlassCaps caps = 0; caps < 8; caps += 1)
  {
    RD_GlassLevel level = rd_glass_level_resolve(str8_zero(), rd_glass_names[g], caps);
    RD_Glass expect = g;
    if(caps & (RD_GlassCap_SoftwareRenderer|RD_GlassCap_ReduceTransparency)) { expect = Min(expect, RD_Glass_Tint); }
    if(caps & RD_GlassCap_IncreaseContrast) { expect = RD_Glass_Off; }
    Check(level.glass == expect);
    Check(level.glass <= g);
    for(RD_GlassCaps fewer = 0; fewer < 8; fewer += 1)
    {
      if((fewer & caps) == fewer) { Check(level.glass <= cap_level(g, fewer)); }
    }
    Check(level.more_opaque == !!(caps & RD_GlassCap_ReduceTransparency));
    Check(level.border == !!(caps & RD_GlassCap_IncreaseContrast));
  }

  // The old keys: background_blur = 0 is tint, opaque_backgrounds = 1 is off
  // and wins over it, and a glass value already there wins over both.
  Check(str8_match(rd_glass_from_legacy(str8_zero(), str8_lit("0"), str8_zero()), str8_lit("tint"), 0));
  Check(str8_match(rd_glass_from_legacy(str8_zero(), str8_zero(), str8_lit("1")), str8_lit("off"), 0));
  Check(str8_match(rd_glass_from_legacy(str8_zero(), str8_lit("0"), str8_lit("1")), str8_lit("off"), 0));
  Check(str8_match(rd_glass_from_legacy(str8_zero(), str8_lit("false"), str8_lit("0")), str8_lit("tint"), 0));
  Check(str8_match(rd_glass_from_legacy(str8_zero(), str8_lit("1"), str8_lit("true")), str8_lit("off"), 0));
  Check(rd_glass_from_legacy(str8_zero(), str8_lit("1"), str8_lit("0")).size == 0);
  Check(rd_glass_from_legacy(str8_zero(), str8_zero(), str8_zero()).size == 0);
  Check(rd_glass_from_legacy(str8_zero(), str8_lit("bogus"), str8_lit("bogus")).size == 0);
  Check(str8_match(rd_glass_from_legacy(str8_lit("liquid"), str8_lit("0"), str8_lit("1")), str8_lit("liquid"), 0));

  fprintf(stderr, "Glass: %u failures\n", failures);
  exit(failures != 0);
}
