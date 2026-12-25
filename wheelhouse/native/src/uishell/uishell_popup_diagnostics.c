// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Popup windows (#851, #875), in the running application: a panel menu opened
// at the window's right edge shows in a popup that reaches past the window.
// On Windows a click on the popup, outside the window, picks the menu item
// under it. On macOS the popup is see-through where nothing draws, and takes
// the pointer over the menu but not over its shadow.
#if OS_WINDOWS || (OS_MAC && !OS_IOS)
internal void
uishell_popup_frames(U64 count)
{
  for(U64 i = 0; i < count; i += 1) { rd_request_frame(); update(); }
}

// The rightmost panel.
internal RD_PanelAddress
uishell_popup_rightmost_panel(RD_WindowState *ws, CFG_Node *window)
{
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  RD_PanelAddress panel = rd_nil_panel_address;
  F32 right = 0;
  Temp scratch = scratch_begin(0, 0);
  RD_PanelTree tree = uishell_workspace_mount_from_window(scratch.arena, window).panel_tree;
  for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
  {
    UI_Box *box = ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(p->address), "panel_box"));
    if(!ui_box_is_nil(box) && box->rect.x1 > right) { right = box->rect.x1; panel = p->address; }
  }
  scratch_end(scratch);
  ui_select_state(saved_ui);
  return panel;
}

internal U64
uishell_popup_menu_slot(RD_WindowState *ws)
{
  U64 slot = ArrayCount(ws->popups);
  for(U64 i = 0; i < ArrayCount(ws->popups); i++)
  { if(ws->popups[i].shown && ws->popups[i].layer == WM_PopupLayer_Menu) { slot = i; } }
  return slot;
}
#endif

#if OS_WINDOWS
internal U64
uishell_popup_leaf_count(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  RD_PanelTree tree = uishell_workspace_mount_from_window(scratch.arena, window).panel_tree;
  U64 count = 0;
  for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
  { count += (p->first == &rd_nil_panel_node); }
  scratch_end(scratch);
  return count;
}

// A menu item, by its label.
internal UI_Box *
uishell_popup_item_labelled(UI_Box *root, String8 label)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if((b->flags & UI_BoxFlag_HasDisplayString) && str8_match(ui_box_display_string(b), label, 0) &&
       (b->parent->flags & UI_BoxFlag_Clickable))
    { return b; }
  }
  return &ui_nil_box;
}
#endif

#if (OS_MAC && !OS_IOS)
// A screen point (AppKit's, up from the bottom) from owner client coordinates.
internal NSPoint
uishell_popup_screen_point(MAC_WM_Window *owner, Vec2F32 pos)
{
  F32 owner_h = (F32)[[owner->ns_window contentView] bounds].size.height;
  return [owner->ns_window convertPointToScreen:NSMakePoint(pos.x, owner_h - pos.y)];
}

// The popup's pixels as the window server composites them, or null.
// CGWindowListCreateImage is gone from the SDK but not from the system, and
// an app may capture its own windows without the screen-recording permission.
internal CGImageRef
uishell_popup_window_image(NSWindow *window)
{
  typedef CGImageRef CaptureFn(CGRect, CGWindowListOption, CGWindowID, CGWindowImageOption);
  CaptureFn *capture = (CaptureFn *)dlsym(RTLD_DEFAULT, "CGWindowListCreateImage");
  if(capture == 0) { return 0; }
  return capture(CGRectNull, kCGWindowListOptionIncludingWindow, (CGWindowID)[window windowNumber],
                 kCGWindowImageBoundsIgnoreFraming|kCGWindowImageBestResolution);
}

// Alpha at a point in a captured window, in points from its top-left corner.
internal F32
uishell_popup_alpha_at(NSBitmapImageRep *image, F32 scale, Vec2F32 pos)
{
  NSInteger x = (NSInteger)(pos.x*scale), y = (NSInteger)(pos.y*scale);
  if(x < 0 || y < 0 || x >= [image pixelsWide] || y >= [image pixelsHigh]) { return -1; }
  return (F32)[[image colorAtX:x y:y] alphaComponent];
}
#endif

internal B32
uishell_popup_windows_diagnostics(void)
{
#if OS_WINDOWS
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  HWND owner = w32_wm_window_from_handle(ws->os)->hwnd;
  // Narrow enough that a menu at the rightmost panel's corner can't fit.
  SetWindowPos(owner, 0, 100, 100, 640, 720, SWP_NOZORDER);
  SetForegroundWindow(owner);
  uishell_popup_frames(20);
  B32 ok = 1;

  RD_PanelAddress panel = uishell_popup_rightmost_panel(ws, window);
  if(!rd_panel_exists(panel))
  { fprintf(stderr, "popup windows: FAIL no panel is built\n"); return 0; }

  UIShell_RegsScope(.window = ws->cfg_id, .panel = panel) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
  uishell_popup_frames(10);
  RECT client; GetClientRect(owner, &client);
  U64 slot = uishell_popup_menu_slot(ws);
  B32 shown = slot < ArrayCount(ws->popups);
  HWND popup = shown ? w32_wm_window_from_handle(ws->popups[slot].os)->hwnd : 0;
  B32 past = shown && IsWindowVisible(popup) && ws->popups[slot].actual_rect.x1 > (F32)client.right;
  // Menus hide while another app is active, so a failure says whether one was.
  fprintf(stderr, "%s popup windows: the panel menu shows in a visible popup reaching past the window's right edge (%.0f > %ld%s)\n",
          past ? "PASS" : "FAIL", shown ? ws->popups[slot].actual_rect.x1 : 0.f, client.right,
          w32_wm_state->app_inactive ? "; Wheelhouse is not the active app" : "");
  ok = ok && past;

  // Click New Panel Right outside the window, left of its shortcut.
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  UI_Box *label = uishell_popup_item_labelled(ui_state->ctx_menu_root, rd_display_from_code_name(str8_lit("new_panel_right")));
  UI_Box *item = label->parent;
  F32 x1 = item->rect.x1;
  for(UI_Box *c = item->first; !ui_box_is_nil(c); c = c->next)
  { if(c != label && (c->flags & UI_BoxFlag_Clickable)) { x1 = c->rect.x0; } }
  ui_select_state(saved_ui);
  F32 x0 = Max(item->rect.x0, (F32)client.right) + 4.f;
  B32 reachable = popup && !ui_box_is_nil(label) && x0 < x1 - 2.f;
  if(!reachable)
  {
    fprintf(stderr, "FAIL popup windows: New Panel Right has no part past the window's edge to click (item %.0f..%.0f, label to %.0f, shortcut at %.0f, window %ld)\n",
            item->rect.x0, item->rect.x1, label->rect.x1, x1, client.right);
    return 0;
  }
  POINT at = {(LONG)((x0 + Min(x1, x0 + 40.f)) / 2), (LONG)((item->rect.y0 + item->rect.y1) / 2)};
  MapWindowPoints(owner, popup, &at, 1);
  LPARAM lp = MAKELPARAM(at.x, at.y);
  U64 before = uishell_popup_leaf_count(window);
  PostMessageW(popup, WM_MOUSEMOVE, 0, lp);
  uishell_popup_frames(5);
  PostMessageW(popup, WM_LBUTTONDOWN, MK_LBUTTON, lp);
  uishell_popup_frames(3);
  PostMessageW(popup, WM_LBUTTONUP, 0, lp);
  uishell_popup_frames(10);
  U64 after = uishell_popup_leaf_count(window);
  B32 clicked = after == before + 1;
  fprintf(stderr, "%s popup windows: a click on the popup past the window's edge runs New Panel Right (%llu panels, was %llu)\n",
          clicked ? "PASS" : "FAIL", after, before);
  ok = ok && clicked;

  B32 closed = popup != 0 && !IsWindowVisible(popup);
  fprintf(stderr, "%s popup windows: the menu's popup hides once the item is picked\n", closed ? "PASS" : "FAIL");
  ok = ok && closed;
  return ok;
#elif (OS_MAC && !OS_IOS)
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  MAC_WM_Window *owner = mac_wm_window_from_handle(ws->os);
  // Narrow enough that a menu at the rightmost panel's corner can't fit.
  NSRect frame = [owner->ns_window frame];
  frame.size = NSMakeSize(640, 720);
  [owner->ns_window setFrame:frame display:YES];
  uishell_popup_frames(20);
  B32 ok = 1;

  RD_PanelAddress panel = uishell_popup_rightmost_panel(ws, window);
  if(!rd_panel_exists(panel))
  { fprintf(stderr, "popup windows: FAIL no panel is built\n"); return 0; }
  UIShell_RegsScope(.window = ws->cfg_id, .panel = panel) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
  U64 slot = ArrayCount(ws->popups);
  for(U64 i = 0; i < 60 && slot >= ArrayCount(ws->popups); i++) { uishell_popup_frames(1); slot = uishell_popup_menu_slot(ws); }
  if(slot >= ArrayCount(ws->popups))
  { fprintf(stderr, "FAIL popup windows: the panel menu shows in no popup (menu %s)\n", ws->ui->ctx_menu_open ? "open" : "closed"); return 0; }
  MAC_WM_Window *popup = mac_wm_window_from_handle(ws->popups[slot].os);
  // Menus hide while another app is active; a launched diagnostic usually
  // isn't the active app, and the checks below need the popup on screen.
  [popup->ns_window setHidesOnDeactivate:NO];
  uishell_popup_frames(10);
  Rng2F32 client = wm_client_rect_from_window(ws->os);
  Rng2F32 actual = ws->popups[slot].actual_rect;
  B32 past = ws->popups[slot].shown && [popup->ns_window isVisible] && actual.x1 > client.x1;
  fprintf(stderr, "%s popup windows: the panel menu shows in a visible popup reaching past the window's right edge (%.0f > %.0f%s%s)\n",
          past ? "PASS" : "FAIL", actual.x1, client.x1, ws->ui->ctx_menu_open ? "" : "; the menu has closed",
          [NSApp isActive] ? "" : "; Wheelhouse is not the active app");
  if(!past) { return 0; }

  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  Rng2F32 menu = ui_state->ctx_menu_root->rect;
  ui_select_state(saved_ui);
  Vec2F32 on_menu = center_2f32(menu);
  // Halfway into the shadow margin right of the menu: past the window's edge.
  Vec2F32 on_shadow = v2f32((menu.x1 + actual.x1)/2, on_menu.y);
  if(!(actual.x1 - menu.x1 > 4.f && contains_2f32(actual, on_shadow)))
  {
    fprintf(stderr, "FAIL popup windows: the popup has no shadow margin right of the menu (menu to %.0f, popup to %.0f)\n",
            menu.x1, actual.x1);
    return 0;
  }

  // #876: the popup's finalize keeps coverage, so its corner, where nothing
  // draws, is see-through and the menu is not.
  {
    CGImageRef image = uishell_popup_window_image(popup->ns_window);
    F32 corner = -1, centre = -1;
    if(image != 0)
    {
      NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:image];      F32 scale = (F32)CGImageGetWidth(image) / dim_2f32(actual).x;
      corner = uishell_popup_alpha_at(rep, scale, v2f32(1, 1));
      centre = uishell_popup_alpha_at(rep, scale, sub_2f32(on_menu, actual.p0));
      [rep release];
      CGImageRelease(image);
    }
    B32 see_through = image != 0 && corner >= 0 && corner < 0.1f && centre > 0.9f;
    fprintf(stderr, "%s popup windows: the popup is see-through where nothing draws (alpha %.3f at its corner, %.3f on the menu%s)\n",
            see_through ? "PASS" : "FAIL", corner, centre, image == 0 ? "; the popup could not be captured" : "");
    ok = ok && see_through;
  }

  // #875: the popup takes the pointer over the menu but leaves its shadow to
  // whatever lies below. Asked of the popup, not by moving the pointer.
  {
    NSPoint menu_at = uishell_popup_screen_point(owner, on_menu);
    NSPoint shadow_at = uishell_popup_screen_point(owner, on_shadow);
    mac_wm_popup_follow_pointer(popup, menu_at);
    B32 menu_takes = mac_wm_popup_takes_pointer_at(popup, menu_at) && ![popup->ns_window ignoresMouseEvents];
    mac_wm_popup_follow_pointer(popup, shadow_at);
    B32 shadow_passes = !mac_wm_popup_takes_pointer_at(popup, shadow_at) && [popup->ns_window ignoresMouseEvents];
    mac_wm_popup_follow_pointer(popup, [NSEvent mouseLocation]);
    fprintf(stderr, "%s popup windows: the popup takes the pointer on the menu (%.0f,%.0f)\n",
            menu_takes ? "PASS" : "FAIL", on_menu.x, on_menu.y);
    fprintf(stderr, "%s popup windows: the popup ignores the pointer on the menu's shadow past the window's edge (%.0f,%.0f)\n",
            shadow_passes ? "PASS" : "FAIL", on_shadow.x, on_shadow.y);
    ok = ok && menu_takes && shadow_passes;
  }
  return ok;
#else
  fprintf(stderr, "popup windows: Windows and macOS only\n");
  return 0;
#endif
}
