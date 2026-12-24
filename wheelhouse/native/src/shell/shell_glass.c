// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

internal RD_Glass
rd_glass_from_name(String8 name, RD_Glass fallback)
{
  RD_Glass result = fallback;
  name = str8_skip_chop_whitespace(name);
  for EachEnumVal(RD_Glass, g)
  {
    if(str8_match(name, rd_glass_names[g], StringMatchFlag_CaseInsensitive)) { result = g; }
  }
  return result;
}

internal RD_GlassLevel
rd_glass_level_resolve(String8 theme_default, String8 setting, RD_GlassCaps caps)
{
  RD_GlassLevel result = {0};
  result.glass = rd_glass_from_name(setting, rd_glass_from_name(theme_default, RD_GLASS_THEME_DEFAULT));
  if(caps & RD_GlassCap_SoftwareRenderer)
  {
    result.opaque_menus = result.glass > RD_Glass_Tint;
    result.glass = Min(result.glass, RD_Glass_Tint);
  }
  if(caps & RD_GlassCap_ReduceTransparency)
  {
    result.glass = Min(result.glass, RD_Glass_Tint);
    result.more_opaque = 1;
  }
  if(caps & RD_GlassCap_IncreaseContrast)
  {
    result.glass = RD_Glass_Off;
    result.border = 1;
  }
  return result;
}

// A bool setting's value: 1 or 0, as the config writes them, or true or false.
internal B32
rd_glass_legacy_bool(String8 value, B32 *out)
{
  value = str8_skip_chop_whitespace(value);
  B32 is_true = (str8_match(value, str8_lit("1"), 0) || str8_match(value, str8_lit("true"), StringMatchFlag_CaseInsensitive));
  B32 is_false = (str8_match(value, str8_lit("0"), 0) || str8_match(value, str8_lit("false"), StringMatchFlag_CaseInsensitive));
  *out = is_true;
  return is_true || is_false;
}

internal String8
rd_glass_from_legacy(String8 glass, String8 background_blur, String8 opaque_backgrounds)
{
  String8 result = glass;
  B32 blur = 1, opaque = 0;
  if(glass.size == 0)
  {
    if(rd_glass_legacy_bool(opaque_backgrounds, &opaque) && opaque)
    {
      result = rd_glass_names[RD_Glass_Off];
    }
    else if(rd_glass_legacy_bool(background_blur, &blur) && !blur)
    {
      result = rd_glass_names[RD_Glass_Tint];
    }
  }
  return result;
}
