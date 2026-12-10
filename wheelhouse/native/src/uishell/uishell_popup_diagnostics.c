// Popup windows on Windows (#851), in the running application: a panel menu
// opened at the window's right edge shows in a popup that reaches past the
// window, and a click on the popup, outside the window, picks the menu item
// under it.
#if OS_WINDOWS
internal void
uishell_popup_frames(U64 count)
{
  for(U64 i = 0; i < count; i += 1) { rd_request_frame(); update(); }
}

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

internal B32
uishell_popup_windows_diagnostics(void)
{
#if OS_WINDOWS
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { return 0; }
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  HWND owner = w32_wm_window_from_handle(ws->os)->hwnd;
  // Narrow enough that a menu at the rightmost panel's ⋯ can't fit.
  SetWindowPos(owner, 0, 100, 100, 640, 720, SWP_NOZORDER);
  SetForegroundWindow(owner);
  uishell_popup_frames(20);
  B32 ok = 1;

  // The rightmost panel, by its ⋯.
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  RD_PanelAddress panel = rd_nil_panel_address;
  F32 right = 0;
  {
    Temp scratch = scratch_begin(0, 0);
    RD_PanelTree tree = uishell_workspace_mount_from_window(scratch.arena, window).panel_tree;
    for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
    {
      UI_Box *more = ui_box_from_key(ui_key_from_stringf(rd_panel_menu_key(p->address), "button"));
      if(!ui_box_is_nil(more) && more->rect.x1 > right) { right = more->rect.x1; panel = p->address; }
    }
    scratch_end(scratch);
  }
  ui_select_state(saved_ui);
  if(!rd_panel_exists(panel))
  { fprintf(stderr, "popup windows: FAIL no panel ⋯ is built\n"); return 0; }

  UIShell_RegsScope(.window = ws->cfg_id, .panel = panel) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
  uishell_popup_frames(10);
  RECT client; GetClientRect(owner, &client);
  U64 slot = ArrayCount(ws->popups);
  for(U64 i = 0; i < ArrayCount(ws->popups); i++)
  { if(ws->popups[i].shown && ws->popups[i].layer == WM_PopupLayer_Menu) { slot = i; } }
  B32 shown = slot < ArrayCount(ws->popups);
  HWND popup = shown ? w32_wm_window_from_handle(ws->popups[slot].os)->hwnd : 0;
  B32 past = shown && IsWindowVisible(popup) && ws->popups[slot].actual_rect.x1 > (F32)client.right;
  // Menus hide while another app is active, so a failure says whether one was.
  fprintf(stderr, "%s popup windows: the panel menu shows in a visible popup reaching past the window's right edge (%.0f > %ld%s)\n",
          past ? "PASS" : "FAIL", shown ? ws->popups[slot].actual_rect.x1 : 0.f, client.right,
          w32_wm_state->app_inactive ? "; Wheelhouse is not the active app" : "");
  ok = ok && past;

  // Click New Panel Right outside the window, left of its shortcut.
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
#else
  fprintf(stderr, "popup windows: Windows only\n");
  return 0;
#endif
}
