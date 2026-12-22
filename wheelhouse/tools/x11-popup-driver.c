// Xvfb-side operations for test-x11-popup.py, using the build's X11 dependency.
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/Xutil.h>
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static XErrorHandler previous_snapshot_error_handler;

static int
snapshot_error_handler(Display *display, XErrorEvent *event)
{
  // Disconnecting clients can lose their windows even during a server grab.
  if(event->error_code == BadWindow) { return 0; }
  return previous_snapshot_error_handler(display, event);
}

static void
snapshot(Display *display, Window root)
{
  Atom type = XInternAtom(display, "_NET_WM_WINDOW_TYPE", False);
  Atom menu = XInternAtom(display, "_NET_WM_WINDOW_TYPE_POPUP_MENU", False);
  Window root_return, parent, *children = NULL;
  unsigned int count = 0;
  // An owner can close between the tree query and the attribute reads.
  XGrabServer(display);
  previous_snapshot_error_handler = XSetErrorHandler(snapshot_error_handler);
  assert(XQueryTree(display, root, &root_return, &parent, &children, &count));
  for(unsigned int i = 0; i < count; i++)
  {
    Window window = children[i], transient = None;
    XClassHint class = {0};
    char kind = '?';
    if(XGetClassHint(display, window, &class))
    {
      if(class.res_name && strcmp(class.res_name, "wheelhouse") == 0) { kind = 'w'; }
      if(class.res_name) { XFree(class.res_name); }
      if(class.res_class) { XFree(class.res_class); }
    }
    if(XGetTransientForHint(display, window, &transient))
    {
      Atom property_type;
      int format;
      unsigned long length, remaining;
      unsigned char *data = NULL;
      if(XGetWindowProperty(display, window, type, 0, 1, False, XA_ATOM,
                            &property_type, &format, &length, &remaining, &data) == Success &&
         property_type == XA_ATOM && format == 32 && length == 1 && *(Atom *)data == menu)
      {
        kind = 'm';
      }
      if(data) { XFree(data); }
    }
    XWindowAttributes attrs;
    if(kind != '?' && XGetWindowAttributes(display, window, &attrs))
    {
      printf("%c %lu %lu %d %d %d %d %d %d %d\n", kind, window, transient,
             attrs.x, attrs.y, attrs.width, attrs.height, attrs.depth,
             attrs.override_redirect, attrs.map_state == IsViewable);
    }
  }
  if(children) { XFree(children); }
  XSync(display, False);
  XSetErrorHandler(previous_snapshot_error_handler);
  XUngrabServer(display);
}

int
main(int argc, char **argv)
{
  assert(argc >= 2);
  Display *display = XOpenDisplay(NULL);
  if(display == NULL)
  {
    fprintf(stderr, "x11-popup-driver %s: cannot connect to the X server at %s\n", argv[1], XDisplayName(NULL));
    return 1;
  }
  Window root = DefaultRootWindow(display);
  char name[64];
  snprintf(name, sizeof(name), "_NET_WM_CM_S%d", DefaultScreen(display));
  Atom selection = XInternAtom(display, name, False);
  const char *action = argv[1];
  Window window = argc >= 3 ? strtoul(argv[2], NULL, 10) : None;
  if(strcmp(action, "selection") == 0)
  {
    printf("%lu\n", XGetSelectionOwner(display, selection));
  }
  else if(strcmp(action, "claim") == 0)
  {
    // Bare Xvfb can exercise ARGB rendering and input routing. Claiming the
    // selection enables that path without adding a compositor to the CI image.
    assert(XGetSelectionOwner(display, selection) == None);
    Window manager = XCreateSimpleWindow(display, root, 0, 0, 1, 1, 0, 0, 0);
    XSetSelectionOwner(display, selection, manager, CurrentTime);
    XSync(display, False);
    for(;;) { pause(); }
  }
  else if(strcmp(action, "workarea") == 0)
  {
    Atom workarea = XInternAtom(display, "_NET_WORKAREA", False);
    if(argc == 3)
    {
      unsigned long bounds[] = {0, 0, window, (unsigned long)DisplayHeight(display, DefaultScreen(display))};
      XChangeProperty(display, root, workarea, XA_CARDINAL, 32, PropModeReplace, (unsigned char *)bounds, 4);
    }
    else { XDeleteProperty(display, root, workarea); }
  }
  else if(strcmp(action, "snapshot") == 0)
  {
    snapshot(display, root);
  }
  else if(strcmp(action, "focused") == 0)
  {
    Window focused;
    int revert;
    XGetInputFocus(display, &focused, &revert);
    printf("%lu\n", focused);
  }
  else if(strcmp(action, "focus") == 0)
  {
    XSetInputFocus(display, window != None ? window : root, RevertToParent, CurrentTime);
  }
  else if(strcmp(action, "move") == 0)
  {
    assert(argc == 5);
    XMoveWindow(display, window, atoi(argv[3]), atoi(argv[4]));
  }
  else if(strcmp(action, "reparent") == 0)
  {
    XWindowAttributes attrs;
    assert(XGetWindowAttributes(display, window, &attrs));
    Window frame = XCreateSimpleWindow(display, root, attrs.x, attrs.y, attrs.width, attrs.height, 0, 0, 0);
    // Later driver invocations move the frame without notifying its client.
    XSetCloseDownMode(display, RetainTemporary);
    XReparentWindow(display, window, frame, 0, 0);
    XMapWindow(display, frame);
    printf("%lu\n", frame);
  }
  else if(strcmp(action, "destroy") == 0)
  {
    XDestroyWindow(display, window);
  }
  else if(strcmp(action, "unmap") == 0)
  {
    XUnmapWindow(display, window);
  }
  else if(strcmp(action, "close") == 0)
  {
    XEvent event = {0};
    event.xclient.type = ClientMessage;
    event.xclient.window = window;
    event.xclient.message_type = XInternAtom(display, "WM_PROTOCOLS", False);
    event.xclient.format = 32;
    event.xclient.data.l[0] = XInternAtom(display, "WM_DELETE_WINDOW", False);
    XSendEvent(display, window, False, NoEventMask, &event);
  }
  else if(strcmp(action, "key") == 0 || strcmp(action, "key-direct") == 0)
  {
    assert(argc == 4);
    XEvent event = {0};
    event.xkey = (XKeyEvent){.type = KeyPress, .root = root, .window = window, .same_screen = True,
                             .keycode = XKeysymToKeycode(display, XStringToKeysym(argv[3]))};
    Bool direct = strcmp(action, "key-direct") == 0;
    XSendEvent(display, window, False, direct ? NoEventMask : KeyPressMask, &event);
    event.xkey.type = KeyRelease;
    XSendEvent(display, window, False, direct ? NoEventMask : KeyReleaseMask, &event);
  }
  else if(strcmp(action, "click") == 0)
  {
    assert(argc == 5);
    int x = atoi(argv[3]), y = atoi(argv[4]);
    XWarpPointer(display, None, root, 0, 0, 0, 0, x, y);
    Window actual_root, under_pointer;
    unsigned int mask;
    int x_root, y_root, local_x, local_y;
    assert(XQueryPointer(display, root, &actual_root, &under_pointer, &x_root, &y_root, &local_x, &local_y, &mask));
    // Ask the server which window receives the click, then send the same
    // root and client positions a real button event carries.
    assert(under_pointer == window);
    Window child;
    assert(XTranslateCoordinates(display, root, under_pointer, x_root, y_root, &local_x, &local_y, &child));
    XEvent event = {0};
    event.xbutton = (XButtonEvent){.type = ButtonPress, .root = actual_root, .window = under_pointer, .button = Button1,
                                  .x = local_x, .y = local_y, .x_root = x_root, .y_root = y_root, .same_screen = True};
    XSendEvent(display, under_pointer, False, ButtonPressMask, &event);
    event.xbutton.type = ButtonRelease;
    XSendEvent(display, under_pointer, False, ButtonReleaseMask, &event);
  }
  else if(strcmp(action, "pixel") == 0)
  {
    assert(argc == 5);
    XImage *image = XGetImage(display, window, atoi(argv[3]), atoi(argv[4]), 1, 1, AllPlanes, ZPixmap);
    assert(image != NULL);
    printf("%lu\n", XGetPixel(image, 0, 0));
    XDestroyImage(image);
  }
  else { abort(); }
  XSync(display, False);
  XCloseDisplay(display);
  return 0;
}
