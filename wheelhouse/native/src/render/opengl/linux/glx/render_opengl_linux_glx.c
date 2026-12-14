// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

internal VoidProc *
r_ogl_os_load_procedure(char *name)
{
  VoidProc *result = (VoidProc *)glXGetProcAddressARB((U8 *)name);
  return result;
}

global int r_ogl_lnx_popup_probe_error;
global XErrorHandler r_ogl_lnx_previous_error_handler;

internal int
r_ogl_lnx_popup_probe_error_handler(Display *display, XErrorEvent *event)
{
  if(display != r_ogl_lnx_display) { return r_ogl_lnx_previous_error_handler(display, event); }
  r_ogl_lnx_popup_probe_error = event->error_code;
  return 0;
}

internal B32
r_ogl_lnx_can_bind_popup(GLXFBConfig config)
{
  Display *display = r_ogl_lnx_display;
  XVisualInfo *visual = glXGetVisualFromFBConfig(display, config);
  if(visual == 0) { return 0; }

  // Some drivers reject a different visual even when the framebuffer
  // formats match. Validate an actual GLXWindow before advertising popups.
  GLXContext context = glXGetCurrentContext();
  GLXDrawable draw = glXGetCurrentDrawable(), read = glXGetCurrentReadDrawable();
  XSync(display, False);
  r_ogl_lnx_popup_probe_error = 0;
  r_ogl_lnx_previous_error_handler = XSetErrorHandler(r_ogl_lnx_popup_probe_error_handler);

  Window root = RootWindow(display, visual->screen);
  XSetWindowAttributes attributes = {.override_redirect = True,
                                    .colormap = XCreateColormap(display, root, visual->visual, AllocNone)};
  Window window = XCreateWindow(display, root, 0, 0, 1, 1, 0, visual->depth, InputOutput, visual->visual,
                                CWOverrideRedirect|CWColormap|CWBorderPixel, &attributes);
  GLXWindow drawable = glXCreateWindow(display, config, window, 0);
  B32 bound = drawable != 0 && glXMakeContextCurrent(display, drawable, drawable, r_ogl_lnx_ctx);
  XSync(display, False);
  B32 supported = bound && r_ogl_lnx_popup_probe_error == 0;

  B32 restored = glXMakeContextCurrent(display, draw, read, context);
  if(drawable != 0) { glXDestroyWindow(display, drawable); }
  XDestroyWindow(display, window);
  XFreeColormap(display, attributes.colormap);
  XFree(visual);
  XSync(display, False);
  XSetErrorHandler(r_ogl_lnx_previous_error_handler);
  if(!restored)
  {
    wm_graphical_message(1, str8_lit("Fatal Error"), str8_lit("Couldn't restore the OpenGL context after testing X11 popups."));
    abort_self(1);
  }
  return supported;
}

internal void
r_ogl_os_init(CmdLine *cmdln)
{
  WM_NativeSurface native = wm_native_surface(wm_window_zero());
  if(native.kind != WM_NativeSurfaceKind_X11)
  {
    wm_graphical_message(1, str8_lit("Fatal Error"), str8_lit("OpenGL through GLX needs an X11 window manager."));
    abort_self(1);
  }
  r_ogl_lnx_display = (Display *)native.x11.display;
  
  //- rjf: require GLX 1.3+
  int glx_version_major = 0;
  int glx_version_minor = 0;
  if(!glXQueryVersion(r_ogl_lnx_display, &glx_version_major, &glx_version_minor) ||
     (glx_version_major == 1 && glx_version_minor < 3) ||
     glx_version_major < 1)
  {
    Temp scratch = scratch_begin(0, 0);
    String8 message = push_str8f(scratch.arena, "Unsupported GLX version (%i.%i, need at least 1.3)", glx_version_major, glx_version_minor);
    wm_graphical_message(1, str8_lit("Fatal Error"), message);
    abort_self(1);
    scratch_end(scratch);
  }
  
  //- rjf: get frame buffer configs
  local_persist int framebuffer_config_options[] =
  {
    GLX_X_RENDERABLE,   1,
    GLX_DRAWABLE_TYPE,  GLX_WINDOW_BIT,
    GLX_RENDER_TYPE,    GLX_RGBA_BIT,
    GLX_X_VISUAL_TYPE,  GLX_TRUE_COLOR,
    GLX_RED_SIZE,       8,
    GLX_GREEN_SIZE,     8,
    GLX_BLUE_SIZE,      8,
    GLX_ALPHA_SIZE,     8,
    GLX_DEPTH_SIZE,     24,
    GLX_STENCIL_SIZE,   8,
    GLX_DOUBLEBUFFER,   1,
    None
  };
  int framebuffer_configs_count = 0;
  GLXFBConfig *framebuffer_configs = glXChooseFBConfig(r_ogl_lnx_display, DefaultScreen(r_ogl_lnx_display), framebuffer_config_options, &framebuffer_configs_count);
  if(framebuffer_configs == 0)
  {
    wm_graphical_message(1, str8_lit("Fatal Error"), str8_lit("Could not find a suitable framebuffer configuration."));
    abort_self(1);
  }
  GLXFBConfig framebuffer_config = framebuffer_configs[0];
  const char *extensions = glXQueryExtensionsString(r_ogl_lnx_display, DefaultScreen(r_ogl_lnx_display));
  if(r_ogl_lnx_has_extension(extensions, str8_lit("GLX_EXT_swap_control")))
  {
    r_ogl_lnx_swap_interval_ext = (void *)glXGetProcAddressARB((U8 *)"glXSwapIntervalEXT");
  }
  else if(r_ogl_lnx_has_extension(extensions, str8_lit("GLX_MESA_swap_control")))
  {
    r_ogl_lnx_swap_interval_mesa = (void *)glXGetProcAddressARB((U8 *)"glXSwapIntervalMESA");
  }
  for(int i = 0; i < framebuffer_configs_count; i++)
  {
    int visual_id = 0;
    glXGetFBConfigAttrib(r_ogl_lnx_display, framebuffer_configs[i], GLX_VISUAL_ID, &visual_id);
    if(visual_id != 0 && wm_x11_has_argb_visual(visual_id))
    {
      r_ogl_lnx_popup_visual_id = visual_id;
      r_ogl_lnx_popup_config = framebuffer_configs[i];
      break;
    }
  }
  XFree(framebuffer_configs);

  //- rjf: construct context
  {
    B32 debug_mode = cmd_line_has_flag(cmdln, str8_lit("opengl_debug"));
#if BUILD_DEBUG
    debug_mode = 1;
#endif
    glXCreateContextAttribsARBProc glXCreateContextAttribsARB = 0;
    glXCreateContextAttribsARB = (glXCreateContextAttribsARBProc)glXGetProcAddressARB((U8 *)"glXCreateContextAttribsARB");
    int context_options[] =
    {
      GLX_CONTEXT_MAJOR_VERSION_ARB, 3,
      GLX_CONTEXT_MINOR_VERSION_ARB, 3,
      GLX_CONTEXT_FLAGS_ARB,         !!debug_mode*GLX_CONTEXT_DEBUG_BIT_ARB,
      None
    };
    r_ogl_lnx_ctx = glXCreateContextAttribsARB(r_ogl_lnx_display, framebuffer_config, 0, 1, context_options);
  }
  
  // Bind a 1x1 pbuffer until the first window: NVIDIA's GLX never gives a window a working
  // framebuffer once the context has been current with no drawable (#605).
  // A config without GLX_PBUFFER_BIT would raise BadMatch, which Xlib's default handler exits on.
  int drawable_type = 0;
  if(glXGetFBConfigAttrib(r_ogl_lnx_display, framebuffer_config, GLX_DRAWABLE_TYPE, &drawable_type) == Success &&
     (drawable_type & GLX_PBUFFER_BIT))
  {
    int pbuffer_options[] = {GLX_PBUFFER_WIDTH, 1, GLX_PBUFFER_HEIGHT, 1, None};
    r_ogl_lnx_pbuffer = glXCreatePbuffer(r_ogl_lnx_display, framebuffer_config, pbuffer_options);
  }
  glXMakeCurrent(r_ogl_lnx_display, r_ogl_lnx_pbuffer, r_ogl_lnx_ctx);
  if(r_ogl_lnx_popup_config != 0 && !r_ogl_lnx_can_bind_popup(r_ogl_lnx_popup_config))
  {
    fprintf(stderr, "X11 popups will draw inside their owner: GLX rejected the ARGB drawable.\n");
    r_ogl_lnx_popup_visual_id = 0;
    r_ogl_lnx_popup_config = 0;
  }
}

internal R_Handle
r_ogl_os_window_equip(WM_Window window)
{
  WM_NativeSurface native = wm_native_surface(window);
  GLXWindow popup = 0;
  if(native.x11.transparent)
  {
    popup = glXCreateWindow(r_ogl_lnx_display, r_ogl_lnx_popup_config, (Window)native.x11.window, 0);
    if(r_ogl_lnx_swap_interval_ext != 0) { r_ogl_lnx_swap_interval_ext(r_ogl_lnx_display, popup, 0); }
  }
  return (R_Handle){(U64)popup};
}

internal void
r_ogl_os_window_unequip(WM_Window os, R_Handle r)
{
  if(r.u64[0] != 0)
  {
    if(glXGetCurrentDrawable() == (GLXDrawable)r.u64[0])
    {
      glXMakeCurrent(r_ogl_lnx_display, r_ogl_lnx_pbuffer, r_ogl_lnx_pbuffer != 0 ? r_ogl_lnx_ctx : 0);
    }
    glXDestroyWindow(r_ogl_lnx_display, (GLXWindow)r.u64[0]);
  }
}

internal void
r_ogl_os_select_window(WM_Window os, R_Handle r)
{
  GLXDrawable drawable = r.u64[0] != 0 ? (GLXDrawable)r.u64[0] : (Window)wm_native_surface(os).x11.window;
  if(glXMakeCurrent(r_ogl_lnx_display, drawable, r_ogl_lnx_ctx) &&
     r.u64[0] != 0 && r_ogl_lnx_swap_interval_mesa != 0)
  {
    r_ogl_lnx_swap_interval_mesa(0);
  }
}

internal void
r_ogl_os_window_swap(WM_Window os, R_Handle r)
{
  glXSwapBuffers(r_ogl_lnx_display, glXGetCurrentDrawable());
}

// Admission comes from the surface where the window manager has a signal
// for it (Wayland's frame callbacks); the swap paces frames otherwise.
internal B32
r_ogl_os_window_frame_ready(WM_Window os)
{
  return wm_window_frame_ready(os);
}

internal B32
r_ogl_os_window_frame_pending(WM_Window os)
{
  return wm_window_frame_pending(os);
}
