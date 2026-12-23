// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef FONT_PROVIDER_INC_H
#define FONT_PROVIDER_INC_H

////////////////////////////////
//~ rjf: Backend Constants

#define FP_BACKEND_STUB 0
#define FP_BACKEND_DWRITE 1
#define FP_BACKEND_FREETYPE 2
#define FP_BACKEND_CORETEXT 3

////////////////////////////////
//~ rjf: Decide On Backend

#if !defined(FP_BACKEND)
# if OS_WINDOWS
#  define FP_BACKEND FP_BACKEND_DWRITE
# elif OS_LINUX
#  define FP_BACKEND FP_BACKEND_FREETYPE
# elif OS_MAC
#  define FP_BACKEND FP_BACKEND_CORETEXT
# endif
#endif

// Colour-bitmap glyphs (PNG in CBDT or sbix) decode through the core
// library's wh_image_decode (wheelhouse.h). A standalone build that does not
// link it sets FP_PNG_GLYPHS 0, and those glyphs take the outline path.
#if !defined(FP_PNG_GLYPHS)
# define FP_PNG_GLYPHS 1
#endif

////////////////////////////////
//~ rjf: Main Includes

#include "font_provider.h"

////////////////////////////////
//~ rjf: Backend Includes

#if FP_BACKEND == FP_BACKEND_STUB
# include "stub/font_provider_stub.h"
#elif FP_BACKEND == FP_BACKEND_DWRITE
# include "dwrite/font_provider_dwrite.h"
#elif FP_BACKEND == FP_BACKEND_FREETYPE
# include "freetype/font_provider_freetype.h"
#elif FP_BACKEND == FP_BACKEND_CORETEXT
# include "mac/font_provider/mac_font_provider.h"
#else
# error Font provider backend not specified.
#endif

#endif // FONT_PROVIDER_INC_H
