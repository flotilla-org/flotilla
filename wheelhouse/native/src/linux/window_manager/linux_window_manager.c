// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

////////////////////////////////
//~ rjf: Helpers

internal LNX_WM_Window *
lnx_window_from_x11window(Window window)
{
  LNX_WM_Window *result = 0;
  for(LNX_WM_Window *w = lnx_wm_state->first_window; w != 0; w = w->next)
  {
    if(w->window == window)
    {
      result = w;
      break;
    }
  }
  return result;
}

// The renderer supplies candidate visual IDs from configs it can draw to.
internal Visual *
lnx_wm_argb_visual(VisualID id)
{
  Display *display = lnx_wm_state->display;
  XVisualInfo query = {.visualid = id, .screen = DefaultScreen(display), .depth = 32};
  int count = 0;
  XVisualInfo *info = XGetVisualInfo(display, VisualIDMask|VisualScreenMask|VisualDepthMask, &query, &count);
  Visual *visual = 0;
  if(info != 0)
  {
    XRenderPictFormat *format = XRenderFindVisualFormat(display, info->visual);
    if(format != 0 && format->type == PictTypeDirect && format->direct.alphaMask != 0)
    {
      visual = info->visual;
    }
    XFree(info);
  }
  return visual;
}

internal B32
wm_x11_has_argb_visual(U64 visual_id)
{
  return lnx_wm_argb_visual((VisualID)visual_id) != 0;
}

internal void
wm_x11_set_popup_visual(U64 visual_id)
{
  // Renderer initialization registers a single visual for this display.
  lnx_wm_state->popup_visual = lnx_wm_argb_visual((VisualID)visual_id);
}

internal B32
lnx_wm_popup_origin(LNX_WM_Window *owner, Vec2S32 *origin)
{
  if(!owner->popup_origin_valid)
  {
    Display *display = lnx_wm_state->display;
    Window child = None;
    int x = 0, y = 0;
    if(!XTranslateCoordinates(display, owner->window, DefaultRootWindow(display), 0, 0, &x, &y, &child))
    {
      return 0;
    }
    owner->popup_origin = v2s32(x, y);
    owner->popup_origin_valid = 1;
  }
  *origin = owner->popup_origin;
  return 1;
}

internal void
lnx_wm_watch_compositor(void)
{
  Display *display = lnx_wm_state->display;
  // Keep XFixes optional, like Wayland's runtime libraries.
  void *library = dlopen("libXfixes.so.3", RTLD_NOW|RTLD_LOCAL);
  if(library != 0)
  {
    Bool (*query_extension)(Display *, int *, int *) = dlsym(library, "XFixesQueryExtension");
    Status (*query_version)(Display *, int *, int *) = dlsym(library, "XFixesQueryVersion");
    void (*select_input)(Display *, Window, Atom, unsigned long) = dlsym(library, "XFixesSelectSelectionInput");
    int event_base = 0, error_base = 0, major = 0, minor = 0;
    if(query_extension && query_version && select_input &&
       query_extension(display, &event_base, &error_base) && query_version(display, &major, &minor) && major >= 2)
    {
      select_input(display, DefaultRootWindow(display), lnx_wm_state->compositor_selection,
                   XFixesSetSelectionOwnerNotifyMask|XFixesSelectionWindowDestroyNotifyMask|XFixesSelectionClientCloseNotifyMask);
      lnx_wm_state->compositor_event_type = event_base + XFixesSelectionNotify;
      // Do not dlclose on success: Xlib retains the extension's event converters.
    }
    else { dlclose(library); }
  }
  lnx_wm_state->compositor = XGetSelectionOwner(display, lnx_wm_state->compositor_selection);
}

internal void
lnx_wm_popup_hide(LNX_WM_Window *popup)
{
  if(popup->popup_mapped)
  {
    XUnmapWindow(lnx_wm_state->display, popup->window);
    popup->popup_mapped = 0;
    popup->facts.shown = popup->facts.visible = 0;
  }
}

internal void
lnx_wm_refresh_compositor(Arena *arena, WM_EventList *events)
{
  Window previous = lnx_wm_state->compositor;
  lnx_wm_state->compositor = XGetSelectionOwner(lnx_wm_state->display, lnx_wm_state->compositor_selection);
  if(lnx_wm_state->compositor != previous)
  {
    if(lnx_wm_state->compositor == None)
    {
      for(LNX_WM_Window *w = lnx_wm_state->first_window; w != 0; w = w->next)
      {
        if(w->popup_owner != 0) { lnx_wm_popup_hide(w); }
      }
    }
    wm_event_list_push_new(arena, events, WM_EventKind_Wakeup);
  }
}

internal void
lnx_wm_hide_owner_popups(LNX_WM_Window *owner, B32 include_cards)
{
  for(LNX_WM_Window *popup = lnx_wm_state->first_window; popup != 0; popup = popup->next)
  {
    if(popup->popup_owner == owner && (include_cards || popup->popup_layer != WM_PopupLayer_Card))
    {
      lnx_wm_popup_hide(popup);
    }
  }
}

internal Window
lnx_wm_popup_frame(LNX_WM_Window *owner)
{
  Display *display = lnx_wm_state->display;
  Window root = DefaultRootWindow(display);
  if(owner->popup_frame == None)
  {
    for(Window frame = owner->window; frame != None;)
    {
      Window tree_root = None, parent = None, *children = 0;
      unsigned int count = 0;
      Status ok = XQueryTree(display, frame, &tree_root, &parent, &children, &count);
      if(children != 0) { XFree(children); }
      if(!ok) { break; }
      if(parent == root)
      {
        owner->popup_frame = frame;
        break;
      }
      frame = parent;
    }
  }
  return owner->popup_frame;
}

internal void
lnx_wm_restack_popups(void)
{
  Display *display = lnx_wm_state->display;
  for(U32 layer = WM_PopupLayer_Card; layer <= WM_PopupLayer_Tooltip; layer++)
  {
    for(LNX_WM_Window *popup = lnx_wm_state->first_window; popup != 0; popup = popup->next)
    {
      if(!popup->popup_mapped || popup->popup_layer != layer) { continue; }
      if(layer == WM_PopupLayer_Card)
      {
        // A reparenting WM stacks the owner's frame, which is the card's sibling.
        Window frame = lnx_wm_popup_frame(popup->popup_owner);
        if(frame != None)
        {
          XWindowChanges changes = {.sibling = frame, .stack_mode = Above};
          XConfigureWindow(display, popup->window, CWSibling|CWStackMode, &changes);
        }
      }
      else
      {
        XRaiseWindow(display, popup->window);
      }
    }
  }
}

// The shell asks for these states every frame, so they are cached and
// re-read only when the window manager changes the property.
internal void
lnx_wm_window_read_state(LNX_WM_Window *w, Atom property)
{
  Atom actual_type = 0;
  int actual_format = 0;
  unsigned long count = 0;
  unsigned long bytes_after = 0;
  if(property == lnx_wm_state->net_wm_state_atom)
  {
    B32 horz = 0, vert = 0;
    w->fullscreen = 0;
    Atom *props = 0;
    if(XGetWindowProperty(lnx_wm_state->display, w->window, property, 0, 1024, 0, XA_ATOM,
                          &actual_type, &actual_format, &count, &bytes_after, (U8 **)&props) == Success && props != 0)
    {
      for(unsigned long idx = 0; idx < count; idx += 1)
      {
        horz |= props[idx] == lnx_wm_state->net_wm_state_maximized_horz_atom;
        vert |= props[idx] == lnx_wm_state->net_wm_state_maximized_vert_atom;
        w->fullscreen |= props[idx] == lnx_wm_state->net_wm_state_fullscreen_atom;
      }
      XFree(props);
    }
    w->maximized = horz && vert;
  }
  else if(property == lnx_wm_state->wm_state_atom)
  {
    w->minimized = 0;
    long *state = 0;
    if(XGetWindowProperty(lnx_wm_state->display, w->window, property, 0, 2, 0, property,
                          &actual_type, &actual_format, &count, &bytes_after, (U8 **)&state) == Success && state != 0)
    {
      w->minimized = (count > 0 && state[0] == IconicState);
      XFree(state);
    }
  }
}

internal void
lnx_wm_window_send_net_wm_state(LNX_WM_Window *w, B32 set, Atom first, Atom second)
{
  XEvent evt = {0};
  evt.xclient.type = ClientMessage;
  evt.xclient.window = w->window;
  evt.xclient.message_type = lnx_wm_state->net_wm_state_atom;
  evt.xclient.format = 32;
  evt.xclient.data.l[0] = !!set;
  evt.xclient.data.l[1] = first;
  evt.xclient.data.l[2] = second;
  evt.xclient.data.l[3] = 1;
  XSendEvent(lnx_wm_state->display, DefaultRootWindow(lnx_wm_state->display), 0,
             SubstructureNotifyMask|SubstructureRedirectMask, &evt);
  XFlush(lnx_wm_state->display);
}

internal void
lnx_wm_read_window_facts(LNX_WM_Window *w, Window focused_window)
{
  XWindowAttributes atts = {0};
  XGetWindowAttributes(lnx_wm_state->display, w->window, &atts);
  WM_WindowFacts *facts = &w->facts;
  facts->client_rect = r2f32p(0, 0, (F32)atts.width, (F32)atts.height);
  facts->window_rect = r2f32p((F32)atts.x, (F32)atts.y, (F32)atts.x + (F32)atts.width, (F32)atts.y + (F32)atts.height);
  facts->layout_scale = 1.f;
  facts->backing_scale = 1.f;
  facts->refresh_hz = lnx_wm_state->gfx_info.default_refresh_rate;
  facts->draw_title_bar_controls = 1;
  // A popup has its owner's keyboard focus, read first: it opened first.
  facts->focused = w->popup_owner != 0 ? w->popup_owner->facts.focused : w->window == focused_window;
  facts->fullscreen = w->fullscreen;
  facts->maximized = w->maximized;
  facts->minimized = w->minimized;
  facts->shown = w->mapped || w->popup_mapped;
  facts->visible = facts->shown && !facts->minimized && !w->covered;
}

internal Window
lnx_wm_focused_window(void)
{
  Window focused_window = 0;
  int revert_to = 0;
  XGetInputFocus(lnx_wm_state->display, &focused_window, &revert_to);
  return focused_window;
}

// Each window costs the server a round trip, so popups that aren't mapped
// are left out: placing one reads it.
internal void
lnx_wm_read_facts(void)
{
  Window focused_window = lnx_wm_focused_window();
  for(LNX_WM_Window *w = lnx_wm_state->first_window; w != 0; w = w->next)
  {
    if(w->popup_owner == 0 || w->popup_mapped) { lnx_wm_read_window_facts(w, focused_window); }
  }
}

internal int
lnx_wm_moveresize_code_from_pos(LNX_WM_Window *w, Vec2F32 pos)
{
  if(!w->custom_border) { return -1; }
  XWindowAttributes atts = {0};
  XGetWindowAttributes(lnx_wm_state->display, w->window, &atts);
  Rng2F32 client_rect = r2f32p(0, 0, (F32)atts.width, (F32)atts.height);
  B32 in_client_area = 0;
  for(LNX_WM_WindowClientArea *n = w->first_client_area; n != 0; n = n->next)
  {
    in_client_area |= contains_2f32(n->rect, pos);
  }
  return lnx_wm_moveresize_code_from_border(client_rect, w->custom_edge_thickness, w->custom_title_bar_thickness,
                                            w->maximized, in_client_area, pos);
}

internal WM_Modifiers
lnx_wm_modifiers_from_state(unsigned int state)
{
  WM_Modifiers modifiers = 0;
  if(state & ShiftMask)   { modifiers |= WM_Modifier_Shift; }
  if(state & ControlMask) { modifiers |= WM_Modifier_Ctrl; }
  if(state & Mod1Mask)    { modifiers |= WM_Modifier_Alt; }
  if(state & Mod4Mask)    { modifiers |= WM_Modifier_Super; }
  return modifiers;
}

internal void
lnx_wm_set_key_down(WM_Key key, B32 down)
{
  if(key == WM_Key_Null) { return; }
  if(down) { lnx_wm_state->key_down[key/64] |= (1ull << (key%64)); }
  else     { lnx_wm_state->key_down[key/64] &= ~(1ull << (key%64)); }
}

// XStoreName is Latin-1; window managers read _NET_WM_NAME as UTF-8.
internal void
lnx_wm_window_set_title(LNX_WM_Window *w, String8 title)
{
  Temp scratch = scratch_begin(0, 0);
  String8 title_copy = push_str8_copy(scratch.arena, title);
  XStoreName(lnx_wm_state->display, w->window, (char *)title_copy.str);
  XChangeProperty(lnx_wm_state->display, w->window, lnx_wm_state->net_wm_name_atom, lnx_wm_state->clipboard_utf8_atom,
                  8, PropModeReplace, title_copy.str, (int)title_copy.size);
  XChangeProperty(lnx_wm_state->display, w->window, lnx_wm_state->net_wm_icon_name_atom, lnx_wm_state->clipboard_utf8_atom,
                  8, PropModeReplace, title_copy.str, (int)title_copy.size);
  scratch_end(scratch);
}

internal void
lnx_wm_window_apply_icon(LNX_WM_Window *w)
{
  if(lnx_wm_state->icon_data_count != 0)
  {
    XChangeProperty(lnx_wm_state->display, w->window, lnx_wm_state->net_wm_icon_atom, XA_CARDINAL, 32, PropModeReplace,
                    (U8 *)lnx_wm_state->icon_data, (int)lnx_wm_state->icon_data_count);
  }
}

// The refresh rate of the primary output, or of the first lit one.
internal F32
lnx_wm_refresh_rate(void)
{
  F32 result = 0;
  Display *dpy = lnx_wm_state->display;
  Window root = DefaultRootWindow(dpy);
  // Without RandR the request is an error that Xlib's default handler exits on.
  int event_base = 0, error_base = 0;
  if(!XRRQueryExtension(dpy, &event_base, &error_base)) { return 0; }
  XRRScreenResources *res = XRRGetScreenResourcesCurrent(dpy, root);
  if(res != 0)
  {
    RROutput primary = XRRGetOutputPrimary(dpy, root);
    for(int idx = 0; idx < res->noutput; idx += 1)
    {
      XRROutputInfo *output = XRRGetOutputInfo(dpy, res, res->outputs[idx]);
      if(output == 0) { continue; }
      if(output->connection == RR_Connected && output->crtc != None && (result == 0 || res->outputs[idx] == primary))
      {
        XRRCrtcInfo *crtc = XRRGetCrtcInfo(dpy, res, output->crtc);
        for(int mode_idx = 0; crtc != 0 && mode_idx < res->nmode; mode_idx += 1)
        {
          XRRModeInfo *mode = &res->modes[mode_idx];
          if(mode->id == crtc->mode && mode->hTotal != 0 && mode->vTotal != 0)
          {
            result = (F32)((F64)mode->dotClock / ((F64)mode->hTotal * (F64)mode->vTotal));
          }
        }
        if(crtc != 0) { XRRFreeCrtcInfo(crtc); }
      }
      XRRFreeOutputInfo(output);
    }
    XRRFreeScreenResources(res);
  }
  return result;
}

typedef struct LNX_WM_PropertyMatch LNX_WM_PropertyMatch;
struct LNX_WM_PropertyMatch
{
  int type;
  Window window;
  Atom atom;
};

internal Bool
lnx_wm_event_matches(Display *display, XEvent *evt, XPointer user)
{
  LNX_WM_PropertyMatch *m = (LNX_WM_PropertyMatch *)user;
  if(evt->type != m->type || evt->xany.window != m->window) { return False; }
  if(m->type == PropertyNotify) { return evt->xproperty.atom == m->atom && evt->xproperty.state == PropertyNewValue; }
  return True;
}

// Waits for one event the clipboard read needs. Other events stay queued for wm_get_events.
internal B32
lnx_wm_wait_for_event(LNX_WM_PropertyMatch match, XEvent *out, U64 timeout_us)
{
  U64 deadline_us = now_time_us() + timeout_us;
  for(;;)
  {
    if(XCheckIfEvent(lnx_wm_state->display, out, lnx_wm_event_matches, (XPointer)&match)) { return 1; }
    U64 now = now_time_us();
    if(now >= deadline_us) { return 0; }
    struct pollfd fd = {ConnectionNumber(lnx_wm_state->display), POLLIN, 0};
    poll(&fd, 1, (int)((deadline_us - now + 999)/1000));
  }
}

////////////////////////////////
//~ rjf: @os_hooks Main Initialization API (Implemented Per-OS)

internal B32
wm_init(CmdLine *cmdln)
{
  //- rjf: initialize basics
  Arena *arena = arena_alloc();
  lnx_wm_state = push_array(arena, LNX_WM_State, 1);
  lnx_wm_state->arena = arena;
  lnx_wm_state->display = XOpenDisplay(0);
  if(lnx_wm_state->display == 0)
  {
    char *name = getenv("DISPLAY");
    fprintf(stderr, "Could not open X display \"%s\". Check DISPLAY and XAUTHORITY.\n", name ? name : "");
    arena_release(arena);
    lnx_wm_state = 0;
    return 0;
  }
  if(pipe2(lnx_wm_state->wake_pipe, O_NONBLOCK|O_CLOEXEC) != 0) { perror("window wake pipe"); abort(); }
  
  //- rjf: calculate atoms
  lnx_wm_state->wm_delete_window_atom        = XInternAtom(lnx_wm_state->display, "WM_DELETE_WINDOW", 0);
  lnx_wm_state->wm_sync_request_atom         = XInternAtom(lnx_wm_state->display, "_NET_WM_SYNC_REQUEST", 0);
  lnx_wm_state->wm_sync_request_counter_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_SYNC_REQUEST_COUNTER", 0);
  lnx_wm_state->motif_wm_hints_atom              = XInternAtom(lnx_wm_state->display, "_MOTIF_WM_HINTS", 0);
  lnx_wm_state->net_wm_moveresize_atom           = XInternAtom(lnx_wm_state->display, "_NET_WM_MOVERESIZE", 0);
  lnx_wm_state->net_wm_state_atom                = XInternAtom(lnx_wm_state->display, "_NET_WM_STATE", 0);
  lnx_wm_state->net_wm_state_maximized_horz_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_STATE_MAXIMIZED_HORZ", 0);
  lnx_wm_state->net_wm_state_maximized_vert_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_STATE_MAXIMIZED_VERT", 0);
  lnx_wm_state->net_wm_state_fullscreen_atom     = XInternAtom(lnx_wm_state->display, "_NET_WM_STATE_FULLSCREEN", 0);
  lnx_wm_state->wm_state_atom                    = XInternAtom(lnx_wm_state->display, "WM_STATE", 0);
  
  Display *display = lnx_wm_state->display;
  char selection[64];
  snprintf(selection, sizeof(selection), "_NET_WM_CM_S%d", DefaultScreen(display));
  lnx_wm_state->compositor_selection = XInternAtom(display, selection, False);
  lnx_wm_watch_compositor();
  lnx_wm_state->net_wm_window_type = XInternAtom(display, "_NET_WM_WINDOW_TYPE", False);
  lnx_wm_state->popup_types[WM_PopupLayer_Card] = XInternAtom(display, "_NET_WM_WINDOW_TYPE_UTILITY", False);
  lnx_wm_state->popup_types[WM_PopupLayer_Menu] = XInternAtom(display, "_NET_WM_WINDOW_TYPE_POPUP_MENU", False);
  lnx_wm_state->popup_types[WM_PopupLayer_Tooltip] = XInternAtom(display, "_NET_WM_WINDOW_TYPE_TOOLTIP", False);
  lnx_wm_state->net_workarea = XInternAtom(display, "_NET_WORKAREA", False);
  lnx_wm_state->net_current_desktop = XInternAtom(display, "_NET_CURRENT_DESKTOP", False);
  lnx_wm_state->net_client_list_stacking = XInternAtom(display, "_NET_CLIENT_LIST_STACKING", False);
  XSelectInput(display, DefaultRootWindow(display), PropertyChangeMask|StructureNotifyMask|SubstructureNotifyMask);
  int major = 0, minor = 0, event_base = 0, error_base = 0;
  lnx_wm_state->shape_input = XShapeQueryExtension(display, &event_base, &error_base) &&
                              XShapeQueryVersion(display, &major, &minor) && (major > 1 || (major == 1 && minor >= 1));
  lnx_wm_state->randr_monitors = XRRQueryExtension(display, &event_base, &error_base) &&
                                 XRRQueryVersion(display, &major, &minor) && (major > 1 || (major == 1 && minor >= 5));
  if(lnx_wm_state->randr_monitors)
  {
    lnx_wm_state->randr_event_base = event_base;
    XRRSelectInput(display, DefaultRootWindow(display), RRScreenChangeNotifyMask|RRCrtcChangeNotifyMask|
                   RROutputChangeNotifyMask|RRResourceChangeNotifyMask);
  }

  lnx_wm_state->clipboard_atom = XInternAtom(lnx_wm_state->display, "CLIPBOARD", 0);
  lnx_wm_state->clipboard_utf8_atom = XInternAtom(lnx_wm_state->display, "UTF8_STRING", 0);
  lnx_wm_state->clipboard_targets_atom = XInternAtom(lnx_wm_state->display, "TARGETS", 0);
  lnx_wm_state->clipboard_html_atom = XInternAtom(lnx_wm_state->display, "text/html", 0);
  lnx_wm_state->clipboard_incr_atom = XInternAtom(lnx_wm_state->display, "INCR", 0);
  lnx_wm_state->clipboard_property_atom = XInternAtom(lnx_wm_state->display, "WHEELHOUSE_CLIPBOARD", 0);
  lnx_wm_state->net_wm_name_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_NAME", 0);
  lnx_wm_state->net_wm_icon_name_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_ICON_NAME", 0);
  lnx_wm_state->net_wm_icon_atom = XInternAtom(lnx_wm_state->display, "_NET_WM_ICON", 0);
  // A private owner survives closing any one of the application's windows.
  lnx_wm_state->clipboard_owner = XCreateSimpleWindow(lnx_wm_state->display,
    DefaultRootWindow(lnx_wm_state->display), 0, 0, 1, 1, 0, 0, 0);
  // Reading a large clipboard (INCR) is driven by property changes on this window.
  XSelectInput(lnx_wm_state->display, lnx_wm_state->clipboard_owner, PropertyChangeMask);

  //- rjf: open im
  lnx_wm_state->xim = XOpenIM(lnx_wm_state->display, 0, 0, 0);
  
  //- rjf: held keys repeat as presses alone, as on Windows, instead of release+press pairs
  XkbSetDetectableAutoRepeat(lnx_wm_state->display, True, 0);
  
  //- rjf: fill out gfx info
  lnx_wm_state->gfx_info.double_click_time = 0.5f;
  lnx_wm_state->gfx_info.caret_blink_time = 0.5f;
  lnx_wm_state->gfx_info.default_refresh_rate = lnx_wm_refresh_rate();
  if(lnx_wm_state->gfx_info.default_refresh_rate < 1.f) { lnx_wm_state->gfx_info.default_refresh_rate = 60.f; }
  
  //- rjf: fill out cursors
  {
    struct
    {
      WM_Cursor cursor;
      unsigned int id;
    }
    map[] =
    {
      {WM_Cursor_Pointer,         XC_left_ptr},
      {WM_Cursor_IBar,            XC_xterm},
      {WM_Cursor_LeftRight,       XC_sb_h_double_arrow},
      {WM_Cursor_UpDown,          XC_sb_v_double_arrow},
      {WM_Cursor_DownRight,       XC_bottom_right_corner},
      {WM_Cursor_UpRight,         XC_top_right_corner},
      {WM_Cursor_UpDownLeftRight, XC_fleur},
      {WM_Cursor_HandPoint,       XC_hand1},
      {WM_Cursor_Disabled,        XC_X_cursor},
    };
    for EachElement(idx, map)
    {
      lnx_wm_state->cursors[map[idx].cursor] = XCreateFontCursor(lnx_wm_state->display, map[idx].id);
    }
  }
  return 1;
}

////////////////////////////////
//~ rjf: @os_hooks Graphics System Info (Implemented Per-OS)

internal WM_SystemInfo *
wm_get_system_info(void)
{
  return &lnx_wm_state->gfx_info;
}

////////////////////////////////
//~ rjf: @os_hooks Clipboards (Implemented Per-OS)

internal void
wm_set_clipboard_text_impl(String8 string, String8 html)
{
  if(lnx_wm_state->clipboard_arena == 0) { lnx_wm_state->clipboard_arena = arena_alloc(); }
  arena_clear(lnx_wm_state->clipboard_arena);
  lnx_wm_state->clipboard_text = push_str8_copy(lnx_wm_state->clipboard_arena, string);
  lnx_wm_state->clipboard_html = push_str8_copy(lnx_wm_state->clipboard_arena, html);
  lnx_wm_state->clipboard_ascii = 1;
  for(U64 i = 0; i < string.size; i++) { lnx_wm_state->clipboard_ascii &= string.str[i] < 128; }
  XSetSelectionOwner(lnx_wm_state->display, lnx_wm_state->clipboard_atom,
    lnx_wm_state->clipboard_owner, CurrentTime);
  lnx_wm_state->clipboard_owned = XGetSelectionOwner(lnx_wm_state->display, lnx_wm_state->clipboard_atom) == lnx_wm_state->clipboard_owner;
  XFlush(lnx_wm_state->display);
}

// Asks the CLIPBOARD owner for UTF8_STRING, then STRING, and waits up to a
// second for each step of the reply, including INCR transfers of large text.
internal String8
wm_get_clipboard_text_impl(Arena *arena)
{
  Display *dpy = lnx_wm_state->display;
  Window owner = XGetSelectionOwner(dpy, lnx_wm_state->clipboard_atom);
  if(owner == None) { return str8_zero(); }
  if(owner == lnx_wm_state->clipboard_owner) { return push_str8_copy(arena, lnx_wm_state->clipboard_text); }
  Window requestor = lnx_wm_state->clipboard_owner;
  Atom property = lnx_wm_state->clipboard_property_atom;
  Atom targets[] = {lnx_wm_state->clipboard_utf8_atom, XA_STRING};
  String8 result = {0};
  for EachElement(target_idx, targets)
  {
    Temp scratch = scratch_begin(&arena, 1);
    XDeleteProperty(dpy, requestor, property);
    XConvertSelection(dpy, lnx_wm_state->clipboard_atom, targets[target_idx], property, requestor, CurrentTime);
    XFlush(dpy);
    XEvent evt = {0};
    LNX_WM_PropertyMatch notify = {SelectionNotify, requestor, 0};
    if(!lnx_wm_wait_for_event(notify, &evt, 1000000)) { scratch_end(scratch); break; }
    if(evt.xselection.property == None) { scratch_end(scratch); continue; }
    String8List chunks = {0};
    B32 incr = 0, complete = 0;
    LNX_WM_PropertyMatch new_value = {PropertyNotify, requestor, property};
    for(B32 first = 1;; first = 0)
    {
      if(!first && !lnx_wm_wait_for_event(new_value, &evt, 1000000)) { break; }
      Atom type = None;
      int format = 0;
      unsigned long count = 0, bytes_after = 0;
      U8 *data = 0;
      // Deleting the property asks an INCR owner for its next chunk.
      if(XGetWindowProperty(dpy, requestor, property, 0, max_S32/4, True, AnyPropertyType,
                            &type, &format, &count, &bytes_after, &data) != Success) { break; }
      // A property-change event can arrive for a property already taken; INCR ends on an empty one.
      if(!first && type == None) { continue; }
      if(first && type == lnx_wm_state->clipboard_incr_atom) { incr = 1; }
      else if(format == 8 && count != 0) { str8_list_push(scratch.arena, &chunks, push_str8_copy(scratch.arena, str8(data, count))); }
      if(data != 0) { XFree(data); }
      if(!incr || (!first && count == 0)) { complete = 1; break; }
    }
    if(complete)
    {
      String8 text = str8_list_join(scratch.arena, &chunks, 0);
      if(targets[target_idx] == XA_STRING)
      {
        // STRING is Latin-1: each byte is its own code point.
        U8 *utf8 = push_array_no_zero(arena, U8, text.size*2);
        U64 size = 0;
        for(U64 i = 0; i < text.size; i += 1) { size += utf8_encode(utf8+size, text.str[i]); }
        result = str8(utf8, size);
      }
      else
      {
        result = push_str8_copy(arena, text);
      }
    }
    scratch_end(scratch);
    if(complete) { break; }
  }
  return result;
}

// Owns PRIMARY for other applications, small transfers only, as the
// clipboard is served; pasting reads the process-local copy, as reading
// another application's selection is still unimplemented (#150).
internal void
wm_set_selection_text(String8 string)
{
  if(lnx_wm_state->selection_arena == 0)
  {
    lnx_wm_state->selection_arena = arena_alloc();
  }
  arena_clear(lnx_wm_state->selection_arena);
  lnx_wm_state->selection_text = push_str8_copy(lnx_wm_state->selection_arena, string);
  lnx_wm_state->selection_ascii = 1;
  for(U64 i = 0; i < string.size; i++) { lnx_wm_state->selection_ascii &= string.str[i] < 128; }
  if(lnx_wm_state->display == 0) { return; }
  // A drag changes the selection each frame: while PRIMARY is still ours,
  // only its text changes.
  if(string.size != 0 && lnx_wm_state->selection_owned) { return; }
  Window owner = string.size != 0 ? lnx_wm_state->clipboard_owner : None;
  XSetSelectionOwner(lnx_wm_state->display, XA_PRIMARY, owner, CurrentTime);
  lnx_wm_state->selection_owned = owner != None && XGetSelectionOwner(lnx_wm_state->display, XA_PRIMARY) == owner;
  XFlush(lnx_wm_state->display);
}

internal String8
wm_get_selection_text(Arena *arena)
{
  return push_str8_copy(arena, lnx_wm_state->selection_text);
}

internal B32
wm_apply_clipboard_write(U32 destination, B32 clear, String8 text)
{
  if(destination > 1 || !lnx_wm_state || !lnx_wm_state->display) { return 0; }
  // Owns PRIMARY; reading another application's isn't done (#150).
  if(destination == 1) { wm_set_selection_text(clear ? str8_zero() : text); return 1; }
  // UI-thread dispatch is serialized with SelectionClear/SelectionRequest
  // handling in wm_get_events; no provider worker touches the clipboard arena.
  if(clear)
  {
    XSetSelectionOwner(lnx_wm_state->display, lnx_wm_state->clipboard_atom, None, CurrentTime);
    lnx_wm_state->clipboard_owned = 0;
    if(lnx_wm_state->clipboard_arena) { arena_clear(lnx_wm_state->clipboard_arena); }
    lnx_wm_state->clipboard_text = str8_zero();
    lnx_wm_state->clipboard_html = str8_zero();
    XFlush(lnx_wm_state->display);
    return 1;
  }
  // Existing X11 adapter serves bounded UTF8_STRING requests without INCR.
  // Reject text it cannot serve before changing clipboard ownership/content.
  U64 max_bytes = (U64)Max(0, XMaxRequestSize(lnx_wm_state->display)-128)*4;
  if(text.size > Min(max_bytes, (U64)KB(64))) { return 0; }
  wm_set_clipboard_text(text);
  return lnx_wm_state->clipboard_owned;
}

////////////////////////////////
//~ rjf: @os_hooks Windows (Implemented Per-OS)

internal LNX_WM_Window *
lnx_wm_alloc_window(void)
{
  LNX_WM_Window *w = lnx_wm_state->free_window;
  if(w)
  {
    SLLStackPop(lnx_wm_state->free_window);
  }
  else
  {
    w = push_array_no_zero(lnx_wm_state->arena, LNX_WM_Window, 1);
  }
  MemoryZeroStruct(w);
  DLLPushBack(lnx_wm_state->first_window, lnx_wm_state->last_window, w);
  return w;
}

internal WM_Window
wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title)
{
  Vec2F32 resolution = dim_2f32(rect);
  
  LNX_WM_Window *w = lnx_wm_alloc_window();

  //- rjf: create window & equip with x11 info
  w->window = XCreateWindow(lnx_wm_state->display,
                            XDefaultRootWindow(lnx_wm_state->display),
                            0, 0, resolution.x, resolution.y,
                            0,
                            CopyFromParent,
                            InputOutput,
                            CopyFromParent,
                            0,
                            0);
  // A reparenting WM reports frame moves with a synthetic ConfigureNotify
  // on the client. The popup origin cache depends on that ICCCM notification.
  XSelectInput(lnx_wm_state->display, w->window,
               ExposureMask|
               PointerMotionMask|
               ButtonPressMask|
               ButtonReleaseMask|
               KeyPressMask|
               KeyReleaseMask|
               StructureNotifyMask|
               VisibilityChangeMask|
               PropertyChangeMask|
               FocusChangeMask);
  Atom protocols[] =
  {
    lnx_wm_state->wm_delete_window_atom,
    lnx_wm_state->wm_sync_request_atom,
  };
  XSetWMProtocols(lnx_wm_state->display, w->window, protocols, ArrayCount(protocols));
  {
    XSyncValue initial_value;
    XSyncIntToValue(&initial_value, 0);
    w->counter_xid = XSyncCreateCounter(lnx_wm_state->display, initial_value);
  }
  XChangeProperty(lnx_wm_state->display, w->window, lnx_wm_state->wm_sync_request_counter_atom, XA_CARDINAL, 32, PropModeReplace, (U8 *)&w->counter_xid, 1);
  w->configured_size = v2s32((S32)resolution.x, (S32)resolution.y);
  
  //- rjf: custom border -> ask the window manager for no decorations
  if(flags & WM_WindowFlag_CustomBorder)
  {
    w->custom_border = 1;
    // MWM_HINTS_DECORATIONS, with no decorations. Format-32 properties are longs in Xlib.
    long hints[5] = {1<<1, 0, 0, 0, 0};
    XChangeProperty(lnx_wm_state->display, w->window, lnx_wm_state->motif_wm_hints_atom, lnx_wm_state->motif_wm_hints_atom,
                    32, PropModeReplace, (U8 *)hints, ArrayCount(hints));
  }
  
  //- rjf: create xic
  w->xic = XCreateIC(lnx_wm_state->xim,
                     XNInputStyle, XIMPreeditNothing|XIMStatusNothing,
                     XNClientWindow, w->window,
                     XNFocusWindow, w->window,
                     NULL);
  
  //- rjf: attach name, class & icon
  // The class lets the desktop match the window to wheelhouse.desktop.
  XClassHint class_hint = {"wheelhouse", "Wheelhouse"};
  XSetClassHint(lnx_wm_state->display, w->window, &class_hint);
  lnx_wm_window_set_title(w, title);
  lnx_wm_window_apply_icon(w);
  lnx_wm_read_window_facts(w, lnx_wm_focused_window());
  
  //- rjf: convert to handle & return
  WM_Window handle = {(U64)w};
  return handle;
}

internal void
wm_window_close(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  for(LNX_WM_Window *popup = lnx_wm_state->first_window, *next; popup != 0; popup = next)
  {
    next = popup->next;
    if(popup->popup_owner == w) { wm_window_close((WM_Window){(U64)popup}); }
  }
  if(w->xic != 0) { XDestroyIC(w->xic); }
  if(w->counter_xid != None) { XSyncDestroyCounter(lnx_wm_state->display, w->counter_xid); }
  XDestroyWindow(lnx_wm_state->display, w->window);
  DLLRemove(lnx_wm_state->first_window, lnx_wm_state->last_window, w);
  w->facts = wm_window_facts_nil;
  // The WM arena retains owner records because queued events carry their
  // handles. Popup records can be reused since their events leave as owners.
  if(w->popup_owner != 0) { SLLStackPush(lnx_wm_state->free_window, w); }
}

internal void
wm_window_set_title(WM_Window handle, String8 title)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  lnx_wm_window_set_title(w, title);
}

internal B32
wm_set_application_icon(Vec2S32 dim, U8 *rgba)
{
  if(lnx_wm_state == 0 || dim.x <= 0 || dim.y <= 0 || rgba == 0) { return 0; }
  // _NET_WM_ICON is width, height, then ARGB pixels, each in a long, for
  // each size. A 256 px icon overflows a core X request, which Xlib then
  // sends empty, so the image is halved to every size from 128 down to 32.
  Temp scratch = scratch_begin(0, 0);
  S32 w = dim.x, h = dim.y;
  U8 *level = push_array_no_zero(scratch.arena, U8, (U64)w*h*4);
  MemoryCopy(level, rgba, (U64)w*h*4);
  // Both sides must fit, or a long, thin image could still overflow a request.
  U64 capacity = 0;
  for(S32 lw = w, lh = h;; lw /= 2, lh /= 2)
  {
    if(lw <= 128 && lh <= 128) { capacity += 2 + (U64)lw*lh; }
    if(lw/2 < 32 || lh/2 < 32) { break; }
  }
  U64 count = 0;
  long *data = push_array_no_zero(scratch.arena, long, capacity);
  for(;;)
  {
    if(w <= 128 && h <= 128)
    {
      data[count++] = w;
      data[count++] = h;
      for(U64 idx = 0; idx < (U64)w*h; idx += 1)
      {
        U8 *p = level + idx*4;
        data[count++] = ((unsigned long)p[3] << 24) | ((unsigned long)p[0] << 16) | ((unsigned long)p[1] << 8) | p[2];
      }
    }
    if(w/2 < 32 || h/2 < 32) { break; }
    // 2x2 box filter to the next size down.
    S32 hw = w/2, hh = h/2;
    U8 *half = push_array_no_zero(scratch.arena, U8, (U64)hw*hh*4);
    for(S32 y = 0; y < hh; y += 1) for(S32 x = 0; x < hw; x += 1) for(S32 c = 0; c < 4; c += 1)
    {
      U32 sum = level[((2*y)*w + 2*x)*4 + c] + level[((2*y)*w + 2*x+1)*4 + c] +
                level[((2*y+1)*w + 2*x)*4 + c] + level[((2*y+1)*w + 2*x+1)*4 + c];
      half[(y*hw + x)*4 + c] = (U8)((sum + 2)/4);
    }
    level = half; w = hw; h = hh;
  }
  if(count > lnx_wm_state->icon_data_capacity)
  {
    lnx_wm_state->icon_data = push_array_no_zero(lnx_wm_state->arena, long, count);
    lnx_wm_state->icon_data_capacity = count;
  }
  lnx_wm_state->icon_data_count = count;
  MemoryCopy(lnx_wm_state->icon_data, data, count*sizeof(long));
  scratch_end(scratch);
  for(LNX_WM_Window *window = lnx_wm_state->first_window; window != 0; window = window->next) { lnx_wm_window_apply_icon(window); }
  XFlush(lnx_wm_state->display);
  return 1;
}

internal void
wm_window_first_paint(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  if(w->popup_owner == 0) { XMapWindow(lnx_wm_state->display, w->window); }
}

internal B32
wm_window_focus(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return 0;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  if(w->popup_owner != 0) { w = w->popup_owner; }
  XSetInputFocus(lnx_wm_state->display, w->window, RevertToNone, CurrentTime);
  lnx_wm_read_facts();
  return 1;
}

internal B32
wm_window_set_fullscreen(WM_Window handle, B32 fullscreen)
{
  if(wm_window_match(handle, wm_window_zero())) {return 0;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  lnx_wm_window_send_net_wm_state(w, fullscreen, lnx_wm_state->net_wm_state_fullscreen_atom, 0);
  return 1;
}

internal B32
wm_window_set_maximized(WM_Window handle, B32 maximized)
{
  if(wm_window_match(handle, wm_window_zero())) {return 0;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  lnx_wm_window_send_net_wm_state(w, maximized, lnx_wm_state->net_wm_state_maximized_horz_atom, lnx_wm_state->net_wm_state_maximized_vert_atom);
  return 1;
}

internal B32
wm_window_set_minimized(WM_Window handle, B32 minimized)
{
  if(wm_window_match(handle, wm_window_zero())) {return 0;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  if(minimized)
  {
    lnx_wm_hide_owner_popups(w, 1);
    XIconifyWindow(lnx_wm_state->display, w->window, DefaultScreen(lnx_wm_state->display));
  }
  else { XMapWindow(lnx_wm_state->display, w->window); }
  XFlush(lnx_wm_state->display);
  return 1;
}

internal B32
wm_window_set_monitor(WM_Window handle, WM_Monitor monitor)
{
  return 0;
}

internal void
wm_window_clear_custom_border_data(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  if(w->last_client_area != 0)
  {
    w->last_client_area->next = lnx_wm_state->free_client_area;
    lnx_wm_state->free_client_area = w->first_client_area;
  }
  w->first_client_area = w->last_client_area = 0;
  w->custom_title_bar_thickness = 0;
  w->custom_edge_thickness = 0;
}

internal void
wm_window_push_custom_title_bar(WM_Window handle, F32 thickness)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  w->custom_title_bar_thickness = thickness;
}

internal void
wm_window_push_custom_edges(WM_Window handle, F32 thickness)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  w->custom_edge_thickness = thickness;
}

internal void
wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  LNX_WM_WindowClientArea *n = lnx_wm_state->free_client_area;
  if(n != 0) { SLLStackPop(lnx_wm_state->free_client_area); }
  else       { n = push_array_no_zero(lnx_wm_state->arena, LNX_WM_WindowClientArea, 1); }
  n->next = 0;
  n->rect = rect;
  SLLQueuePush(w->first_client_area, w->last_client_area, n);
}

internal WM_WindowFacts *
wm_window_facts(WM_Window handle)
{
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  return w != 0 ? &w->facts : &wm_window_facts_nil;
}

internal WM_NativeSurface
wm_native_surface(WM_Window handle)
{
  WM_NativeSurface result = {WM_NativeSurfaceKind_X11};
  result.x11.display = lnx_wm_state->display;
  result.x11.visual_id = XVisualIDFromVisual(DefaultVisual(lnx_wm_state->display, DefaultScreen(lnx_wm_state->display)));
  if(!wm_window_match(handle, wm_window_zero()))
  {
    LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
    result.x11.window = w->window;
    if(w->popup_owner != 0)
    {
      result.x11.visual_id = w->popup_visual_id;
      result.x11.transparent = 1;
    }
  }
  return result;
}

// _NET_WM_SYNC_REQUEST: the window manager holds the next step of an
// interactive resize until the counter reaches the value it sent, so the
// counter moves only once a frame at the new size has been swapped.
// X11 has no display-opportunity signal: the swap paces frames.
internal B32
wm_window_frame_ready(WM_Window handle)
{
  return 1;
}

internal B32
wm_window_frame_pending(WM_Window handle)
{
  return 0;
}

internal WM_Window
wm_window_popup_open(WM_Window owner, U32 layer)
{
  LNX_WM_Window *parent = (LNX_WM_Window *)owner.u64[0];
  Display *display = lnx_wm_state->display;
  // The renderer registers a visual only after it can present ARGB popups.
  Visual *visual = lnx_wm_state->popup_visual;
  if(parent == 0 || parent->popup_owner != 0 || layer >= ArrayCount(lnx_wm_state->popup_types) ||
     visual == 0 || lnx_wm_state->compositor == None)
  {
    return wm_window_zero();
  }

  Window root = DefaultRootWindow(display);
  // The shared colormap lives for the X connection, like the default cursors.
  if(lnx_wm_state->popup_colormap == None)
  {
    lnx_wm_state->popup_colormap = XCreateColormap(display, root, visual, AllocNone);
  }
  XSetWindowAttributes attrs = {0};
  attrs.override_redirect = True;
  attrs.colormap = lnx_wm_state->popup_colormap;
  attrs.event_mask = ExposureMask|PointerMotionMask|ButtonPressMask|ButtonReleaseMask;
  LNX_WM_Window *popup = lnx_wm_alloc_window();
  popup->popup_owner = parent;
  popup->popup_visual_id = XVisualIDFromVisual(visual);
  popup->popup_layer = layer;
  popup->window = XCreateWindow(display, root, 0, 0, 1, 1, 0, 32, InputOutput, visual,
                                CWOverrideRedirect|CWColormap|CWBackPixel|CWBorderPixel|CWEventMask, &attrs);
  XSetTransientForHint(display, popup->window, parent->window);
  XChangeProperty(display, popup->window, lnx_wm_state->net_wm_window_type, XA_ATOM, 32, PropModeReplace,
                  (U8 *)&lnx_wm_state->popup_types[layer], 1);
  if(layer == WM_PopupLayer_Tooltip && lnx_wm_state->shape_input)
  {
    // A tooltip must leave the pointer on the control that triggered it.
    XShapeCombineRectangles(display, popup->window, ShapeInput, 0, 0, 0, 0, ShapeSet, Unsorted);
  }
  lnx_wm_read_window_facts(popup, None);
  return (WM_Window){(U64)popup};
}

internal void
lnx_wm_popup_update(LNX_WM_Window *popup)
{
  Display *display = lnx_wm_state->display;
  LNX_WM_Window *owner = popup->popup_owner;
  // FocusOut hides mapped menus and tooltips. Only mapping needs a focus query.
  if(!popup->popup_shown || !owner->mapped || owner->minimized ||
     (popup->popup_layer != WM_PopupLayer_Card && !popup->popup_mapped && lnx_wm_focused_window() != owner->window))
  {
    lnx_wm_popup_hide(popup);
    return;
  }

  Rng2F32 rect = popup->popup_rect;
  B32 had_valid_bounds = owner->popup_bounds_valid;
  Vec2S32 previous_origin = owner->popup_origin;
  Vec2S32 origin;
  // Revalidate the root-level stack sibling and client origin before mapping.
  if(!popup->popup_mapped)
  {
    lnx_wm_popup_frame(owner);
    owner->popup_origin_valid = 0;
  }
  if(lnx_wm_state->compositor == None || !lnx_wm_popup_origin(owner, &origin))
  {
    lnx_wm_popup_hide(popup);
    return;
  }
  if(had_valid_bounds && (origin.x != previous_origin.x || origin.y != previous_origin.y))
  {
    owner->popup_bounds_valid = 0;
  }
  Vec2S32 pos = v2s32(origin.x + (S32)rect.x0, origin.y + (S32)rect.y0);
  Vec2S32 size = v2s32((S32)(rect.x1 - rect.x0), (S32)(rect.y1 - rect.y0));
  if(pos.x != popup->popup_root_pos.x || pos.y != popup->popup_root_pos.y ||
     size.x != popup->configured_size.x || size.y != popup->configured_size.y)
  {
    XMoveResizeWindow(display, popup->window, pos.x, pos.y, size.x, size.y);
    popup->popup_root_pos = pos;
    popup->configured_size = size;
  }
  if(!popup->popup_mapped)
  {
    XMapWindow(display, popup->window);
    popup->popup_mapped = 1;
    lnx_wm_restack_popups();
  }
}

internal B32
wm_window_popup_place(WM_Window popup_handle, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust)
{
  LNX_WM_Window *popup = (LNX_WM_Window *)popup_handle.u64[0];
  if(popup == 0 || popup->popup_owner == 0) { return 0; }
  F32 x = floor_f32(rect.x0), y = floor_f32(rect.y0);
  popup->popup_rect = r2f32p(x, y, Max(x + 1, ceil_f32(rect.x1)), Max(y + 1, ceil_f32(rect.y1)));
  popup->popup_shown = shown;
  lnx_wm_popup_update(popup);
  if(popup->popup_mapped) { lnx_wm_read_window_facts(popup, None); }
  return 1;
}

internal Rng2F32
wm_window_popup_rect(WM_Window popup_handle)
{
  LNX_WM_Window *popup = (LNX_WM_Window *)popup_handle.u64[0];
  return popup != 0 && popup->popup_owner != 0 ? popup->popup_rect : r2f32p(0, 0, 0, 0);
}

internal B32
wm_window_popup_blur(WM_Window popup, Rng2F32 rect, F32 radius, F32 opacity, B32 dark)
{
  return 0;
}

internal B32
wm_window_popup_input(WM_Window popup, Rng2F32 *rects, U64 count)
{
  return 0;
}

internal void
wm_window_open_text_menu(WM_Window window, WM_Menu *menu, Vec2F32 pos)
{
}

internal void
wm_window_set_text_input(WM_Window window, WM_TextInput *input)
{
}

internal B32
lnx_wm_read_cardinals(Window window, Atom property, long offset, long count, unsigned long *out)
{
  Atom type = None;
  int format = 0;
  unsigned long length = 0, remaining = 0;
  unsigned char *data = 0;
  B32 ok = XGetWindowProperty(lnx_wm_state->display, window, property, offset, count,
                            False, XA_CARDINAL, &type, &format, &length, &remaining, &data) == Success &&
           type == XA_CARDINAL && format == 32 && length == count;
  if(ok) { MemoryCopy(out, data, count*sizeof(*out)); }
  if(data != 0) { XFree(data); }
  return ok;
}

internal Rng2F32
wm_window_popup_bounds(WM_Window owner)
{
  LNX_WM_Window *w = (LNX_WM_Window *)owner.u64[0];
  if(w == 0 || lnx_wm_state->popup_visual == 0 || lnx_wm_state->compositor == None) { return r2f32p(0, 0, 0, 0); }
  Display *display = lnx_wm_state->display;
  Window root = DefaultRootWindow(display);
  if(w->popup_bounds_valid) { return w->popup_bounds; }
  Vec2S32 origin;
  if(!lnx_wm_popup_origin(w, &origin)) { return r2f32p(0, 0, 0, 0); }
  Vec2F32 offset = v2f32(origin.x, origin.y);
  Rng2F32 result = r2f32p(0, 0, DisplayWidth(display, DefaultScreen(display)),
                                DisplayHeight(display, DefaultScreen(display)));
  if(lnx_wm_state->randr_monitors)
  {
    Rng2F32 owner_rect = r2f32p(offset.x, offset.y, offset.x + w->configured_size.x, offset.y + w->configured_size.y);
    int count = 0;
    XRRMonitorInfo *monitors = XRRGetMonitors(display, root, True, &count);
    F32 best_area = -1;
    for(int i = 0; i < count; i++)
    {
      XRRMonitorInfo *m = &monitors[i];
      Rng2F32 monitor = r2f32p(m->x, m->y, m->x + m->width, m->y + m->height);
      Vec2F32 overlap = dim_2f32(intersect_2f32(monitor, owner_rect));
      F32 area = Max(0, overlap.x)*Max(0, overlap.y);
      if(area > best_area || (area == best_area && m->primary))
      {
        best_area = area;
        result = monitor;
      }
    }
    if(monitors != 0) { XRRFreeMonitors(monitors); }
  }
  unsigned long desktop = 0, workarea[4] = {0};
  lnx_wm_read_cardinals(root, lnx_wm_state->net_current_desktop, 0, 1, &desktop);
  if(desktop <= max_S32/4 && lnx_wm_read_cardinals(root, lnx_wm_state->net_workarea, desktop*4, 4, workarea))
  {
    F32 x = (S32)workarea[0], y = (S32)workarea[1];
    Rng2F32 usable = intersect_2f32(result, r2f32p(x, y, x + workarea[2], y + workarea[3]));
    if(usable.x1 > usable.x0 && usable.y1 > usable.y0) { result = usable; }
  }
  w->popup_bounds = shift_2f32(result, v2f32(-offset.x, -offset.y));
  w->popup_bounds_valid = 1;
  return w->popup_bounds;
}

internal void
wm_window_presented(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return;}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  if(w->sync_pending)
  {
    w->sync_pending = 0;
    XSyncValue value;
    XSyncIntsToValue(&value, (unsigned int)(w->counter_value & 0xffffffffu), (int)(w->counter_value >> 32));
    XSyncSetCounter(lnx_wm_state->display, w->counter_xid, value);
    XFlush(lnx_wm_state->display);
  }
}

////////////////////////////////
//~ rjf: @os_hooks Monitors (Implemented Per-OS)

internal WM_MonitorArray
wm_push_monitors_array(Arena *arena)
{
  WM_MonitorArray result = {0};
  // TODO(rjf)
  return result;
}

internal WM_Monitor
wm_primary_monitor(void)
{
  WM_Monitor result = {0};
  // TODO(rjf)
  return result;
}

internal String8
wm_name_from_monitor(Arena *arena, WM_Monitor monitor)
{
  // TODO(rjf)
  return str8_zero();
}

internal Vec2F32
wm_dim_from_monitor(WM_Monitor monitor)
{
  // TODO(rjf)
  return v2f32(0, 0);
}

internal F32
wm_dpi_from_monitor(WM_Monitor monitor)
{
  // TODO(rjf)
  return 96.f;
}

////////////////////////////////
//~ rjf: @os_hooks Events (Implemented Per-OS)

internal void
wm_send_wakeup_event(void)
{
  wm_count_wakeup();
  // A full pipe already guarantees a wakeup. No Xlib calls from worker threads.
  if(lnx_wm_state != 0)
  {
    char byte = 1;
    ssize_t result;
    do { result = write(lnx_wm_state->wake_pipe[1], &byte, 1); } while(result < 0 && errno == EINTR);
  }
}

internal LNX_WM_Window *
lnx_wm_pointer_owner(LNX_WM_Window *window, Window root, int root_x, int root_y, Vec2F32 *pos)
{
  if(window != 0 && window->popup_owner != 0)
  {
    window = window->popup_owner;
    Vec2S32 origin;
    if(root != DefaultRootWindow(lnx_wm_state->display) || !lnx_wm_popup_origin(window, &origin)) { return 0; }
    *pos = v2f32(root_x - origin.x, root_y - origin.y);
  }
  return window;
}

internal B32
lnx_wm_owner_geometry_changed(LNX_WM_Window *owner)
{
  owner->popup_origin_valid = 0;
  owner->popup_bounds_valid = 0;
  B32 moved_popups = 0;
  for(LNX_WM_Window *popup = lnx_wm_state->first_window; popup != 0; popup = popup->next)
  {
    if(popup->popup_owner == owner && popup->popup_shown)
    {
      lnx_wm_popup_update(popup);
      moved_popups = 1;
    }
  }
  return moved_popups;
}

internal B32
wm_send_frame_ready_event(WM_Window window)
{
  return 0;
}

internal WM_EventList
wm_get_events(Arena *arena, B32 wait)
{
  WM_EventList evts = {0};
  U64 timeout_us = wait ? wm_take_wait_timeout_us() : 0;
  U64 until_us = timeout_us == max_U64 ? max_U64 : now_time_us() + timeout_us;
  // With an ARGB visual but no XFixes, check selection ownership once a second
  // even while idle, so an in-window popup can migrate when compositing starts.
  // An unchanged selection does not schedule a frame.
  const U64 compositor_poll_interval_us = 1000000;
  B32 poll_compositor = lnx_wm_state->popup_visual != 0 && lnx_wm_state->compositor_event_type == 0;
  U64 now = now_time_us();
  if(poll_compositor && now >= lnx_wm_state->compositor_check_us)
  {
    lnx_wm_refresh_compositor(arena, &evts);
    lnx_wm_state->compositor_check_us = now + compositor_poll_interval_us;
  }
  for(;XPending(lnx_wm_state->display) > 0 || (wait && evts.count == 0);)
  {
    if(XPending(lnx_wm_state->display) == 0)
    {
      struct pollfd fds[] = {{ConnectionNumber(lnx_wm_state->display), POLLIN, 0}, {lnx_wm_state->wake_pipe[0], POLLIN, 0}};
      int result;
      do
      {
        int timeout_ms = -1;
        U64 deadline = poll_compositor ? Min(until_us, lnx_wm_state->compositor_check_us) : until_us;
        if(deadline != max_U64)
        {
          U64 now = now_time_us();
          timeout_ms = deadline > now ? (int)Min((deadline - now + 999)/1000, (U64)max_S32) : 0;
        }
        result = poll(fds, 2, timeout_ms);
      } while(result < 0 && errno == EINTR);
      if(result == 0 && poll_compositor)
      {
        U64 now = now_time_us();
        if(now >= lnx_wm_state->compositor_check_us)
        {
          lnx_wm_refresh_compositor(arena, &evts);
          lnx_wm_state->compositor_check_us = now + compositor_poll_interval_us;
        }
        if(now < until_us && evts.count == 0) { continue; }
      }
      if(result <= 0) { break; }
      if(fds[1].revents & POLLIN)
      {
        char bytes[128];
        while(read(lnx_wm_state->wake_pipe[0], bytes, sizeof(bytes)) > 0) {}
        break;
      }
      if(XPending(lnx_wm_state->display) == 0) { continue; }
    }
    XEvent evt = {0};
    XNextEvent(lnx_wm_state->display, &evt);
    if(lnx_wm_state->compositor_event_type != 0 && evt.type == lnx_wm_state->compositor_event_type)
    {
      lnx_wm_refresh_compositor(arena, &evts);
      continue;
    }
    Window root = DefaultRootWindow(lnx_wm_state->display);
    B32 randr_change = lnx_wm_state->randr_monitors &&
                       (evt.type == lnx_wm_state->randr_event_base + RRScreenChangeNotify ||
                        evt.type == lnx_wm_state->randr_event_base + RRNotify);
    B32 root_resize = evt.type == ConfigureNotify && evt.xconfigure.window == root;
    if(root_resize || (randr_change && evt.type == lnx_wm_state->randr_event_base + RRScreenChangeNotify))
    {
      XRRUpdateConfiguration(&evt);
    }
    if(randr_change || root_resize ||
       (evt.type == PropertyNotify && evt.xproperty.window == root &&
        (evt.xproperty.atom == lnx_wm_state->net_workarea || evt.xproperty.atom == lnx_wm_state->net_current_desktop)))
    {
      for(LNX_WM_Window *w = lnx_wm_state->first_window; w != 0; w = w->next) { w->popup_bounds_valid = 0; }
      wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
    }
    B32 set_mouse_cursor = 0;
    switch(evt.type)
    {
      default:{}break;
      
      case SelectionClear:
      {
        if(evt.xselectionclear.selection == lnx_wm_state->clipboard_atom)
        {
          lnx_wm_state->clipboard_owned = 0;
          if(lnx_wm_state->clipboard_arena) { arena_clear(lnx_wm_state->clipboard_arena); }
          lnx_wm_state->clipboard_text = str8_zero();
          lnx_wm_state->clipboard_html = str8_zero();
        }
        // Another application's selection: ours stays for pasting here.
        if(evt.xselectionclear.selection == XA_PRIMARY)
        {
          lnx_wm_state->selection_owned = 0;
        }
      }break;

      // Serve small copied references directly. Large transfers require INCR,
      // so reject them rather than overflowing the server's request limit.
      // Handled before window-table lookup: clipboard_owner is a private window.
      // XMaxRequestSize is in four-byte units; reserve 128 bytes for request overhead.
      case SelectionRequest:
      {
        XSelectionRequestEvent *request = &evt.xselectionrequest;
        XEvent response = {0};
        response.xselection.type = SelectionNotify;
        response.xselection.display = request->display;
        response.xselection.requestor = request->requestor;
        response.xselection.selection = request->selection;
        response.xselection.target = request->target;
        response.xselection.time = request->time;
        response.xselection.property = None;
        Atom property = request->property != None ? request->property : request->target;
        B32 primary = request->selection == XA_PRIMARY;
        String8 text = primary ? lnx_wm_state->selection_text : lnx_wm_state->clipboard_text;
        String8 html = primary ? str8_zero() : lnx_wm_state->clipboard_html;
        B32 ascii = primary ? lnx_wm_state->selection_ascii : lnx_wm_state->clipboard_ascii;
        B32 owned = primary ? lnx_wm_state->selection_owned :
          (request->selection == lnx_wm_state->clipboard_atom && lnx_wm_state->clipboard_owned);
        U64 max_bytes = (U64)XMaxRequestSize(lnx_wm_state->display)*4-128;
        if(owned && request->owner == lnx_wm_state->clipboard_owner)
        {
          if(request->target == lnx_wm_state->clipboard_targets_atom)
          {
            Atom targets[4] = {lnx_wm_state->clipboard_targets_atom, lnx_wm_state->clipboard_utf8_atom};
            int count = 2;
            if(html.size != 0) { targets[count++] = lnx_wm_state->clipboard_html_atom; }
            if(ascii) { targets[count++] = XA_STRING; }
            XChangeProperty(lnx_wm_state->display, request->requestor, property,
              XA_ATOM, 32, PropModeReplace, (U8 *)targets, count);
            response.xselection.property = property;
          }
          else if((request->target == lnx_wm_state->clipboard_utf8_atom || (ascii && request->target == XA_STRING)) &&
                  text.size < max_bytes)
          {
            XChangeProperty(lnx_wm_state->display, request->requestor, property,
              request->target, 8, PropModeReplace, text.str, (int)text.size);
            response.xselection.property = property;
          }
          else if(html.size != 0 && request->target == lnx_wm_state->clipboard_html_atom && html.size < max_bytes)
          {
            XChangeProperty(lnx_wm_state->display, request->requestor, property,
              request->target, 8, PropModeReplace, html.str, (int)html.size);
            response.xselection.property = property;
          }
        }
        XSendEvent(lnx_wm_state->display, request->requestor, False, 0, &response);
        XFlush(lnx_wm_state->display);
      }break;

      //- rjf: key presses/releases
      case KeyPress:
      case KeyRelease:
      {
        // rjf: determine flags
        WM_Modifiers modifiers = lnx_wm_modifiers_from_state(evt.xkey.state);
        
        // rjf: map keycode -> keysym & codepoint
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xkey.window);
        if(window == 0 || window->popup_owner != 0) { break; }
        KeySym keysym = 0;
        U8 text[256] = {0};
        // Xutf8LookupString is undefined for KeyRelease and yields no keysym,
        // which left every key looking held; releases carry no text anyway.
        U64 text_size = 0;
        if(evt.type == KeyPress && window->xic != 0) { text_size = Xutf8LookupString(window->xic, &evt.xkey, (char *)text, sizeof(text), &keysym, 0); }
        else                     { XLookupString(&evt.xkey, 0, 0, &keysym, 0); }
        
        // rjf: map keysym -> WM_Key
        B32 is_right_sided = 0;
        WM_Key key = lnx_wm_key_from_keysym((U32)keysym, &is_right_sided);
        
        // rjf: track key & modifier state. The event's state is from before
        // this key, so a modifier key adds or removes its own bit.
        lnx_wm_set_key_down(key, evt.type == KeyPress);
        WM_Modifiers key_modifier = 0;
        switch(keysym)
        {
          default:{}break;
          case XK_Shift_L:case XK_Shift_R:{key_modifier = WM_Modifier_Shift;}break;
          case XK_Control_L:case XK_Control_R:{key_modifier = WM_Modifier_Ctrl;}break;
          case XK_Alt_L:case XK_Alt_R:{key_modifier = WM_Modifier_Alt;}break;
          case XK_Super_L:case XK_Super_R:{key_modifier = WM_Modifier_Super;}break;
        }
        lnx_wm_state->modifiers = evt.type == KeyPress ? (modifiers|key_modifier) : (modifiers & ~key_modifier);
        
        // rjf: push key event
        {
          WM_Event *e = wm_event_list_push_new(arena, &evts, evt.type == KeyPress ? WM_EventKind_Press : WM_EventKind_Release);
          e->window.u64[0] = (U64)window;
          e->modifiers = modifiers;
          e->key = key;
          e->right_sided = is_right_sided;
        }
        // rjf: push text event
        if(evt.type == KeyPress && text_size != 0)
        {
          for(U64 off = 0; off < text_size;)
          {
            UnicodeDecode decode = utf8_decode(text+off, text_size-off);
            if(decode.codepoint != 0 && (decode.codepoint >= 32 || decode.codepoint == '\t'))
            {
              WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Text);
              e->window.u64[0] = (U64)window;
              e->character = decode.codepoint;
              e->source_key = key;
              e->modifiers = modifiers;
            }
            if(decode.inc == 0)
            {
              break;
            }
            off += decode.inc;
          }
        }
        
      }break;
      
      //- rjf: mouse button presses/releases
      case ButtonPress:
      case ButtonRelease:
      {
        // rjf: determine flags
        WM_Modifiers modifiers = lnx_wm_modifiers_from_state(evt.xbutton.state);
        lnx_wm_state->modifiers = modifiers;
        
        // rjf: map button -> WM_Key
        WM_Key key = WM_Key_Null;
        switch(evt.xbutton.button)
        {
          default:{}break;
          case Button1:{key = WM_Key_LeftMouseButton;}break;
          case Button2:{key = WM_Key_MiddleMouseButton;}break;
          case Button3:{key = WM_Key_RightMouseButton;}break;
        }
        
        // rjf: left press on the title bar or an edge -> the window manager moves or resizes
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xbutton.window);
        if(window == 0) { break; }
        if(window->popup_owner == 0 && evt.type == ButtonPress && evt.xbutton.button == Button1)
        {
          int moveresize_code = lnx_wm_moveresize_code_from_pos(window, v2f32((F32)evt.xbutton.x, (F32)evt.xbutton.y));
          if(moveresize_code == _NET_WM_MOVERESIZE_MOVE &&
             evt.xbutton.time - window->last_title_bar_press_time < (Time)(lnx_wm_state->gfx_info.double_click_time*1000))
          {
            window->last_title_bar_press_time = 0;
            WM_Window handle = {(U64)window};
            wm_window_set_maximized(handle, !window->maximized);
            break;
          }
          if(moveresize_code >= 0)
          {
            if(moveresize_code == _NET_WM_MOVERESIZE_MOVE) { window->last_title_bar_press_time = evt.xbutton.time; }
            // The press holds an implicit pointer grab, which the window manager needs.
            XUngrabPointer(lnx_wm_state->display, evt.xbutton.time);
            XEvent xev = {0};
            xev.xclient.type = ClientMessage;
            xev.xclient.window = window->window;
            xev.xclient.message_type = lnx_wm_state->net_wm_moveresize_atom;
            xev.xclient.format = 32;
            xev.xclient.data.l[0] = evt.xbutton.x_root;
            xev.xclient.data.l[1] = evt.xbutton.y_root;
            xev.xclient.data.l[2] = moveresize_code;
            xev.xclient.data.l[3] = Button1;
            xev.xclient.data.l[4] = 1; // source: application
            XSendEvent(lnx_wm_state->display, DefaultRootWindow(lnx_wm_state->display), 0,
                       SubstructureRedirectMask|SubstructureNotifyMask, &xev);
            XFlush(lnx_wm_state->display);
            break;
          }
        }
        
        Vec2F32 pos = v2f32(evt.xbutton.x, evt.xbutton.y);
        window = lnx_wm_pointer_owner(window, evt.xbutton.root, evt.xbutton.x_root, evt.xbutton.y_root, &pos);
        if(window == 0) { break; }

        // rjf: push event
        if(key != WM_Key_Null)
        {
          lnx_wm_set_key_down(key, evt.type == ButtonPress);
          WM_Event *e = wm_event_list_push_new(arena, &evts, evt.type == ButtonPress ? WM_EventKind_Press : WM_EventKind_Release);
          e->window.u64[0] = (U64)window;
          e->modifiers = modifiers;
          e->key = key;
          e->pos = pos;
        }
        // Buttons 4-7 are wheel notches, sent as a press and a release; one
        // notch scrolls 120 units, as WM_MOUSEWHEEL does on Windows.
        else if(evt.type == ButtonPress && evt.xbutton.button >= Button4 && evt.xbutton.button <= 7)
        {
          WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Scroll);
          e->window.u64[0] = (U64)window;
          e->modifiers = modifiers;
          F32 notch = (evt.xbutton.button == Button4 || evt.xbutton.button == 6) ? -120.f : +120.f;
          e->delta = evt.xbutton.button <= Button5 ? v2f32(0, notch) : v2f32(notch, 0);
          e->pos = pos;
        }
      }break;
      
      //- rjf: mouse motion
      case MotionNotify:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xmotion.window);
        if(window == 0) { break; }
        Vec2F32 pos = v2f32(evt.xmotion.x, evt.xmotion.y);
        int code = window->popup_owner == 0 ? lnx_wm_moveresize_code_from_pos(window, pos) : -1;
        window = lnx_wm_pointer_owner(window, evt.xmotion.root, evt.xmotion.x_root, evt.xmotion.y_root, &pos);
        if(window == 0) { break; }
        WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_MouseMove);
        e->window.u64[0] = (U64)window;
        e->pos = pos;
        lnx_wm_state->modifiers = lnx_wm_modifiers_from_state(evt.xmotion.state);
        set_mouse_cursor = 1;
        lnx_wm_state->last_set_cursor = lnx_wm_cursor_from_moveresize_code(code, lnx_wm_state->last_set_cursor);
      }break;
      
      //- rjf: resizes & exposures -> draw a frame
      // Every ConfigureNotify in the queue is drained before the frame, so a
      // drag's burst of sizes coalesces into one frame at the latest size.
      case ConfigureNotify:
      {
        if(evt.xconfigure.event == root && evt.xconfigure.window != root)
        {
          // Root substructure notifications see frame moves even when a WM
          // skips the synthetic ConfigureNotify on the client. Walking only
          // live owners also ignores notifications queued before a close.
          for(LNX_WM_Window *owner = lnx_wm_state->first_window; owner != 0; owner = owner->next)
          {
            if(owner->popup_frame == evt.xconfigure.window && owner->window != owner->popup_frame &&
               lnx_wm_owner_geometry_changed(owner))
            {
              WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
              e->window.u64[0] = (U64)owner;
            }
          }
          break;
        }
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xconfigure.window);
        Vec2S32 size = v2s32(evt.xconfigure.width, evt.xconfigure.height);
        if(window == 0 || window->popup_owner != 0) { break; }
        B32 moved_popups = lnx_wm_owner_geometry_changed(window);
        if(moved_popups || size.x != window->configured_size.x || size.y != window->configured_size.y)
        {
          window->configured_size = size;
          WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
          e->window.u64[0] = (U64)window;
        }
      }break;
      case PropertyNotify:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xproperty.window);
        if(window != 0 && window->popup_owner == 0)
        {
          lnx_wm_window_read_state(window, evt.xproperty.atom);
          if(evt.xproperty.atom == lnx_wm_state->wm_state_atom)
          {
            if(window->minimized) { lnx_wm_hide_owner_popups(window, 1); }
            WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
            e->window.u64[0] = (U64)window;
          }
        }
        if(evt.xproperty.window == DefaultRootWindow(lnx_wm_state->display) &&
           evt.xproperty.atom == lnx_wm_state->net_client_list_stacking)
        {
          lnx_wm_restack_popups();
        }
      }break;
      case Expose:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xexpose.window);
        if(window != 0 && evt.xexpose.count == 0)
        {
          WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
          e->window.u64[0] = (U64)(window->popup_owner != 0 ? window->popup_owner : window);
        }
      }break;
      case ReparentNotify:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xreparent.window);
        if(window == 0 || window->popup_owner != 0) { break; }
        window->popup_frame = None;
        window->popup_origin_valid = 0;
        window->popup_bounds_valid = 0;
        wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
      }break;
      case MapNotify:
      case UnmapNotify:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xany.window);
        if(window == 0 || window->popup_owner != 0) { break; }
        window->popup_origin_valid = 0;
        window->popup_bounds_valid = 0;
        window->mapped = evt.type == MapNotify;
        window->covered = 0;
        if(!window->mapped) { lnx_wm_hide_owner_popups(window, 1); }
        WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
        e->window.u64[0] = (U64)window;
      }break;

      case VisibilityNotify:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xvisibility.window);
        B32 covered = evt.xvisibility.state == VisibilityFullyObscured;
        if(window == 0 || window->popup_owner != 0 || window->covered == covered) { break; }
        window->covered = covered;
        WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
        e->window.u64[0] = (U64)window;
      }break;

      //- rjf: window focus/unfocus
      case FocusIn:
      {
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xfocus.window);
        if(window != 0 && window->popup_owner == 0)
        {
          WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
          e->window.u64[0] = (U64)window;
        }
      }break;
      case FocusOut:
      {
        if(evt.xfocus.mode == NotifyGrab || evt.xfocus.mode == NotifyUngrab ||
           evt.xfocus.detail == NotifyInferior) { break; }
        LNX_WM_Window *window = lnx_window_from_x11window(evt.xfocus.window);
        if(window != 0 && window->popup_owner != 0) { break; }
        // Keys released while another window has focus never reach us.
        MemoryZeroArray(lnx_wm_state->key_down);
        lnx_wm_state->modifiers = 0;
        if(window != 0) { lnx_wm_hide_owner_popups(window, 0); }
        WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_WindowLoseFocus);
        e->window.u64[0] = (U64)window;
      }break;
      
      //- rjf: client messages
      case ClientMessage:
      {
        if((Atom)evt.xclient.data.l[0] == lnx_wm_state->wm_delete_window_atom)
        {
          LNX_WM_Window *window = lnx_window_from_x11window(evt.xclient.window);
          if(window == 0 || window->popup_owner != 0) { break; }
          WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_WindowClose);
          e->window.u64[0] = (U64)window;
        }
        else if((Atom)evt.xclient.data.l[0] == lnx_wm_state->wm_sync_request_atom)
        {
          LNX_WM_Window *window = lnx_window_from_x11window(evt.xclient.window);
          if(window != 0 && window->popup_owner == 0)
          {
            // Xlib sign-extends the 32-bit halves into longs.
            window->counter_value = (U64)(U32)evt.xclient.data.l[2] | ((U64)(U32)evt.xclient.data.l[3] << 32);
            window->sync_pending = 1;
            WM_Event *e = wm_event_list_push_new(arena, &evts, WM_EventKind_Wakeup);
            e->window.u64[0] = (U64)window;
          }
        }
      }break;
    }
    if(set_mouse_cursor)
    {
      Window root_window = 0;
      Window child_window = 0;
      int root_rel_x = 0;
      int root_rel_y = 0;
      int child_rel_x = 0;
      int child_rel_y = 0;
      unsigned int mask = 0;
      if(XQueryPointer(lnx_wm_state->display, XDefaultRootWindow(lnx_wm_state->display), &root_window, &child_window, &root_rel_x, &root_rel_y, &child_rel_x, &child_rel_y, &mask))
      {
        XDefineCursor(lnx_wm_state->display, root_window, lnx_wm_state->cursors[lnx_wm_state->last_set_cursor]);
        XFlush(lnx_wm_state->display);
      }
    }
  }
#if BUILD_DEBUG
  // Returned events can outlive a popup's recyclable backend record.
  for(WM_Event *event = evts.first; event != 0; event = event->next)
  {
    LNX_WM_Window *window = (LNX_WM_Window *)event->window.u64[0];
    Assert(window == 0 || window->popup_owner == 0);
  }
#endif
  lnx_wm_read_facts();
  return evts;
}

internal WM_Modifiers
wm_get_modifiers(void)
{
  return lnx_wm_state->modifiers;
}

internal B32
wm_key_is_down(WM_Key key)
{
  return key < WM_Key_COUNT && !!(lnx_wm_state->key_down[key/64] & (1ull << (key%64)));
}

internal Vec2F32
wm_mouse_from_window(WM_Window handle)
{
  if(wm_window_match(handle, wm_window_zero())) {return v2f32(0, 0);}
  LNX_WM_Window *w = (LNX_WM_Window *)handle.u64[0];
  Vec2F32 result = {0};
  {
    Window root_window = 0;
    Window child_window = 0;
    int root_rel_x = 0;
    int root_rel_y = 0;
    int child_rel_x = 0;
    int child_rel_y = 0;
    unsigned int mask = 0;
    if(XQueryPointer(lnx_wm_state->display, w->window, &root_window, &child_window, &root_rel_x, &root_rel_y, &child_rel_x, &child_rel_y, &mask))
    {
      result.x = child_rel_x;
      result.y = child_rel_y;
    }
  }
  return result;
}

////////////////////////////////
//~ @os_hooks Application Menu (Implemented Per-OS)

internal B32
wm_set_main_menu(WM_MenuArray menu_array)
{
  return 0;
}

internal B32
wm_application_menu_bar_is_native(void)
{
  return 0;
}

internal B32
wm_set_preferred_window_decorations(B32 enabled)
{
  return 0;
}

internal B32
wm_set_preferred_native_menu_bar(B32 enabled)
{
  return 0;
}

////////////////////////////////
//~ rjf: @os_hooks Cursors (Implemented Per-OS)

internal void
wm_set_cursor(WM_Cursor cursor)
{
  lnx_wm_state->last_set_cursor = cursor;
}

////////////////////////////////
//~ rjf: @os_hooks Native User-Facing Graphical Messages (Implemented Per-OS)

internal void
wm_graphical_message(B32 error, String8 title, String8 message)
{
  if(error)
  {
    fprintf(stderr, "[X] ");
  }
  fprintf(stderr, "%.*s\n", str8_varg(title));
  fprintf(stderr, "%.*s\n\n", str8_varg(message));
}

// Neither X11 nor Wayland has a dialog of its own.
internal U64
wm_request_message(WM_Window window, B32 error, String8 title, String8 message)
{
  wm_graphical_message(error, title, message);
  return 0;
}

internal U64
wm_request_file(WM_Window window, String8 initial_path)
{
  return 0;
}

////////////////////////////////
//~ rjf: @os_hooks Shell Operations

internal B32
wm_show_in_filesystem_ui(String8 path)
{
  return 0;
}

internal B32
wm_open_in_browser(String8 url)
{
  lnx_wm_open_in_browser(url);
  return 1;
}

// No portable query; desktops differ.
internal B32
wm_quit_finished(void)
{
  return 0;
}

internal B32
wm_reduce_motion(void)
{
  return 0;
}

// On Linux our own `glass` setting stands in (#908).
internal B32
wm_reduce_transparency(void)
{
  return 0;
}

internal B32
wm_increase_contrast(void)
{
  return 0;
}

internal B32
wm_on_battery(void)
{
  return lnx_wm_on_battery(wm_send_wakeup_event);
}
