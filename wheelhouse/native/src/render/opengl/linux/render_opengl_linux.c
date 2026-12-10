// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Backend Includes

global U64 r_ogl_lnx_popup_visual_id = 0;

internal B32
r_ogl_lnx_has_extension(const char *extensions, String8 name)
{
  String8 list = extensions != 0 ? str8_cstring((char *)extensions) : str8_zero();
  for(U64 start = 0; start < list.size;)
  {
    U64 end = str8_find_needle(list, start, str8_lit(" "), 0);
    if(str8_match(str8_substr(list, r1u64(start, end)), name, 0)) { return 1; }
    start = end + 1;
  }
  return 0;
}

#if R_OPENGL_LINUX_BACKEND == R_OPENGL_LINUX_BACKEND_GLX
# include "glx/render_opengl_linux_glx.c"
#elif R_OPENGL_LINUX_BACKEND == R_OPENGL_LINUX_BACKEND_EGL
# include "egl/render_opengl_linux_egl.c"
#else
# error Linux OpenGL backend not specified.
#endif
