// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

fp_hook void
fp_init(void)
{
}

fp_hook FP_Handle
fp_font_open(String8 path)
{
  FP_Handle result = {0};
  return result;
}

fp_hook FP_Handle
fp_font_open_from_static_data_string(String8 *data_ptr)
{
  FP_Handle result = {0};
  return result;
}

fp_hook void
fp_font_close(FP_Handle handle)
{
}

fp_hook FP_Metrics
fp_metrics_from_font(FP_Handle font)
{
  FP_Metrics result = {0};
  result.design_units_per_em = 1;
  return result;
}

fp_hook B32
fp_font_has_codepoint(FP_Handle font, U32 codepoint)
{
  B32 result = 0;
  return result;
}

fp_hook ASAN_NO_ADDR FP_RasterResult
fp_raster(Arena *arena, FP_Handle font, F32 size, FP_RasterFlags flags, String8 string)
{
  FP_RasterResult result = {0};
  return result;
}

fp_hook FP_SystemFontArray
fp_system_color_emoji_fonts(void)
{
  FP_SystemFontArray result = {0};
  return result;
}

fp_hook FP_Handle
fp_font_open_face(String8 path, U32 face_index)
{
  FP_Handle result = {0};
  return result;
}

fp_hook FP_Handle
fp_font_open_face_from_memory(String8 data, U32 face_index)
{
  FP_Handle result = {0};
  return result;
}

fp_hook FP_GlyphRaster
fp_raster_glyph(Arena *arena, FP_Handle font, FP_GlyphRasterParams *params)
{
  FP_GlyphRaster result = {0};
  return result;
}
