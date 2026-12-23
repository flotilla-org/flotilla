// Arrange mode: each panel's temporary bar, and the keys while it shows. The
// core has its rules (wheelhouse_arrange_*); see docs/design/arrange-mode.md.

// A panel's bar before it is given its length: what each part asks for, and
// the command each control runs.
typedef struct UIShell_ArrangeBar UIShell_ArrangeBar;
struct UIShell_ArrangeBar
{
  WheelhouseArrangeRoom ask;
  F32 pad;
  // Empty where the panel's tabs already name what it holds.
  String8 name;
  String8 commands[WHEELHOUSE_ARRANGE_CONTROLS];
  // Its key, while the look keys show the bars.
  String8 keys[WHEELHOUSE_ARRANGE_CONTROLS];
  String8 abouts[WHEELHOUSE_ARRANGE_CONTROLS];
  B32 dock_open;
  B32 filled;
};

internal WM_Modifiers
uishell_arrange_look_modifiers(void)
{
  return WM_Modifier_Accel|WM_Modifier_Alt;
}

// The mouse is on something: a View, a boundary, a tab strip's divider.
internal B32
uishell_arrange_dragging(RD_WindowState *ws)
{
  return rd_drag_is_active() || !ui_key_match(ws->ui->active_box_key[UI_MouseButtonKind_Left], ui_key_zero());
}

// Settles the mode for a frame of `ws` that shows `mount`, before it builds.
internal void
uishell_arrange_frame(RD_WindowState *ws, UIShell_WorkspaceMount *mount, U64 now_us)
{
  if(!ws->arrange) { ws->arrange = wheelhouse_arrange_create(); }
  WheelhouseArrangeShown shown =
  {
    .workspace = ws->workspace_zoom_open ? 0 : mount->owner_cfg->id,
    .panel = mount->panel_tree.focused->address.id,
    .dragging = uishell_arrange_dragging(ws),
    .now_us = now_us,
  };
  ws->arrange_state = wheelhouse_arrange_frame(ws->arrange, shown);
  if(ws->arrange_state.due_us) { rd_request_frame_at(ws->arrange_state.due_us); }
}

// `command`'s first key, less the look keys, which are held.
internal String8
uishell_arrange_key(Arena *arena, String8 command)
{
  CFG_KeyMapNodePtrList nodes = cfg_key_map_node_ptr_list_from_name(arena, rd_state->key_map, command);
  if(!nodes.first || nodes.first->v->binding.key == WM_Key_Null) { return str8_zero(); }
  CFG_Binding binding = nodes.first->v->binding;
  WM_Modifiers held = uishell_arrange_look_modifiers();
  if((binding.modifiers & held) == held) { binding.modifiers &= ~held; }
  // A sign on its own is shorter than the key's name.
  U32 sign = wm_codepoint_from_modifiers_and_key(0, binding.key);
  if(binding.modifiers == 0 && sign > ' ' && !(sign >= 'a' && sign <= 'z')) { return str8_from_32(arena, str32(&sign, 1)); }
  return wm_string_from_modifiers_key(arena, binding.modifiers, binding.key);
}

// `panel`'s bar, one of its area's `panel_count`. `named`: no tab names what
// it holds.
internal UIShell_ArrangeBar
uishell_arrange_bar_from_panel(Arena *arena, UIShell_Look *l, RD_WindowState *ws, RD_PanelNode *panel, U64 panel_count, B32 named, F32 view_width)
{
  UIShell_ArrangeBar bar = {0};
  B32 docks = !rd_view_address_is_nil(panel->selected_tab) && rd_view_dock_fits(panel->selected_tab, view_width);
  B32 fills = panel->address.owner.kind == RD_PanelOwnerKind_Workspace;
  U32 offered = wheelhouse_arrange_offered(panel_count, docks, fills);
  bar.dock_open = docks && !rd_view_dock_collapsed(panel->selected_tab);
  bar.filled = ws->arrange_state.filled != 0 && ws->arrange_state.filled == panel->address.id && fills;
  bar.commands[WHEELHOUSE_ARRANGE_SWAP] = str8_lit("swap_panel");
  bar.commands[WHEELHOUSE_ARRANGE_DOCK] = str8_lit("toggle_dock");
  bar.commands[WHEELHOUSE_ARRANGE_FILL] = str8_lit("fill_workspace");
  bar.commands[WHEELHOUSE_ARRANGE_MORE] = str8_lit("panel_menu");
  bar.commands[WHEELHOUSE_ARRANGE_CLOSE] = panel_count > 1 ? str8_lit("close_panel") : str8_lit("close_tab");
  bar.pad = l->space_xs;
  bar.ask.grip = l->control_h;
  bar.ask.handle = l->control_h;
  if(named)
  {
    CFG_Node *view = rd_cfg_from_view(panel->selected_tab);
    DR_FStrList title = rd_title_fstrs_from_cfg_ex(arena, view, 0, 0);
    bar.name = view == &cfg_nil_node ? str8_lit("Empty panel") : dr_string_from_fstrs(arena, &title);
    bar.ask.handle += l->px*5;
  }
  for(U64 i = 0; i < WHEELHOUSE_ARRANGE_CONTROLS; i += 1)
  {
    if(!(offered & (1u << i))) { continue; }
    if(ws->arrange_state.looking) { bar.keys[i] = uishell_arrange_key(arena, bar.commands[i]); }
    bar.abouts[i] = rd_display_from_code_name(bar.commands[i]);
    bar.ask.controls[i] = uishell_button_icon_width(l, RD_IconKind_X, bar.keys[i]);
  }
  return bar;
}

internal F32
uishell_arrange_bar_height(UIShell_Look *l)
{
  return l->control_h + l->space_xs*2;
}

// How long a bar that ends a tab strip is: all it asks for, but at most half
// the strip, so its tabs stay in reach, unless the handle and Close need more.
internal F32
uishell_arrange_strip_length(UIShell_ArrangeBar *bar, F32 strip_length)
{
  F32 all = bar->ask.handle + bar->pad*2;
  for(U64 i = 0; i < WHEELHOUSE_ARRANGE_CONTROLS; i += 1) { all += bar->ask.controls[i]; }
  F32 least = bar->ask.grip + bar->ask.controls[WHEELHOUSE_ARRANGE_CLOSE] + bar->pad*2;
  F32 length = Min(strip_length, Min(all, Max(least, floor_f32(strip_length*0.5f))));
  if(length >= all) { return length; }
  // The room of a control that went into ⋯ is the tabs'.
  WheelhouseArrangeRoom room = bar->ask;
  room.length = length - bar->pad*2;
  WheelhouseArrangeBar laid = wheelhouse_arrange_bar(room);
  return length - Max(0.f, laid.handle - bar->ask.handle);
}

// Builds `bar` at `rect`. Returns its ⋯, nil where it has none, for the panel
// to open its menu at; `more_clicked` when that was pressed.
internal UI_Box *
uishell_arrange_bar_ui(UIShell_Look *l, UIShell_ArrangeBar *bar, Rng2F32 rect, RD_PanelNode *panel, B32 *more_clicked)
{
  UI_Box *more = &ui_nil_box;
  UI_Key seed = rd_panel_menu_key(panel->address);
  F32 pad_x = Min(bar->pad, floor_f32(dim_2f32(rect).x*0.05f));
  F32 h = Min(l->control_h, dim_2f32(rect).y);
  F32 y = floor_f32((rect.y0 + rect.y1 - h)*0.5f);
  WheelhouseArrangeRoom room = bar->ask;
  room.length = dim_2f32(rect).x - pad_x*2;
  WheelhouseArrangeBar laid = wheelhouse_arrange_bar(room);
  F32 x = rect.x0 + pad_x;
  UIShell_RegsScope(.panel = panel->address, .view = panel->selected_tab, .tab = panel->selected_tab)
  {
    B32 name_fits = laid.handle >= room.grip*2;
    UI_Signal handle = uishell_handle(l, r2f32p(x, y, x + laid.handle, y + h), name_fits ? bar->name : str8_zero(), ui_key_from_stringf(seed, "arrange_handle"));
    if(ui_pressed(handle)) { uishell_cmd("focus_panel"); }
    // Only a View can be shown at the pointer, so an empty panel stays put.
    if(ui_dragging(handle) && !rd_drag_is_active() && !rd_view_address_is_nil(panel->selected_tab) && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT)
    {
      rd_drag_begin(UIShell_ContextRegSlot_View);
      rd_state->drag_drop_whole_panel = 1;
    }
    x += laid.handle;
    RD_IconKind icons[WHEELHOUSE_ARRANGE_CONTROLS] = {RD_IconKind_Refresh, RD_IconKind_XSplit, bar->filled ? RD_IconKind_WindowRestore : RD_IconKind_Window, RD_IconKind_Null, RD_IconKind_X};
    for(U64 i = 0; i < WHEELHOUSE_ARRANGE_CONTROLS; i += 1)
    {
      if(laid.controls[i] <= 0) { continue; }
      Rng2F32 at = r2f32p(x, y, x + laid.controls[i], y + h);
      x += laid.controls[i];
      B32 is_more = i == WHEELHOUSE_ARRANGE_MORE;
      B32 on = (i == WHEELHOUSE_ARRANGE_DOCK && bar->dock_open) || (i == WHEELHOUSE_ARRANGE_FILL && bar->filled);
      String8 text = !is_more ? bar->keys[i] : bar->keys[i].size ? push_str8f(ui_build_arena(), "⋯ %S", bar->keys[i]) : str8_lit("⋯");
      // The panel menu's own key, so it opens here as it does at a strip's ⋯.
      UI_Key key = is_more ? ui_key_from_stringf(seed, "button") : ui_key_from_stringf(seed, "arrange_%S", bar->commands[i]);
      UI_Signal sig = uishell_button_icon(l, at, icons[i], text, bar->abouts[i], on, key);
      if(is_more) { more = sig.box; *more_clicked = ui_pressed(sig); }
      else if(ui_clicked(sig)) { uishell_cmd("run_command", .cmd_name = bar->commands[i]); }
    }
  }
  UI_Rect(rect) UI_BackgroundColor(l->surface) { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable, ui_key_from_stringf(seed, "arrange_bar")); }
  return more;
}

// Where a View laid out at `laid_out` is shown in `shown`: scaled down until
// it fits, never up, at the top and centred.
internal Rng2F32
uishell_arrange_fit(Rng2F32 laid_out, Rng2F32 shown)
{
  Vec2F32 from = dim_2f32(laid_out), to = dim_2f32(shown);
  F32 scale = Min(1.f, Min(to.x/Max(1.f, from.x), to.y/Max(1.f, from.y)));
  Vec2F32 size = v2f32(Max(1.f, floor_f32(from.x*scale)), Max(1.f, floor_f32(from.y*scale)));
  Vec2F32 at = v2f32(floor_f32(shown.x0 + Max(0.f, to.x - size.x)*0.5f), shown.y0);
  return r2f32(at, add_2f32(at, size));
}

// Follows the look keys. Nothing is taken: the keys still reach whatever
// they are for.
internal void
uishell_arrange_look_event(RD_WindowState *ws, WM_Event *event, U64 now_us)
{
  if(!ws || ws == &rd_nil_window_state || !ws->arrange) { return; }
  B32 dragging = uishell_arrange_dragging(ws);
  if(event->kind == WM_EventKind_WindowLoseFocus)
  {
    wheelhouse_arrange_look_keys(ws->arrange, 0, dragging, now_us);
    rd_request_frame();
    return;
  }
  if(event->kind != WM_EventKind_Press && event->kind != WM_EventKind_Release && event->kind != WM_EventKind_ModifiersChange) { return; }
  WM_Modifiers own = event->key == WM_Key_Ctrl ? WM_Modifier_Ctrl : event->key == WM_Key_Alt ? WM_Modifier_Alt : event->key == WM_Key_Shift ? WM_Modifier_Shift : 0;
  WM_Modifiers held = event->modifiers;
  // An event's modifiers leave out the key it is for, except where the
  // window system reports only what is held now.
  if(event->kind == WM_EventKind_Press) { held |= own; }
  if(event->kind == WM_EventKind_Release) { held &= ~own; }
  B32 down = held == uishell_arrange_look_modifiers();
#if OS_WINDOWS
  // AltGr is sent as Ctrl and the right Alt.
  if(event->key == WM_Key_Alt && event->right_sided) { down = 0; }
#endif
  B32 is_mouse = event->key == WM_Key_LeftMouseButton || event->key == WM_Key_MiddleMouseButton || event->key == WM_Key_RightMouseButton;
  B32 was_arranging = wheelhouse_arrange_state(ws->arrange).arranging;
  if(own || event->kind == WM_EventKind_ModifiersChange || !down) { wheelhouse_arrange_look_keys(ws->arrange, down, dragging, now_us); }
  if(event->kind == WM_EventKind_Press && !own && !is_mouse) { wheelhouse_arrange_key_pressed(ws->arrange, now_us); }
  WheelhouseArrangeState state = wheelhouse_arrange_state(ws->arrange);
  if(down) { ws->menu_bar_focus_press_started = 0; }
  // A release ends the drag that keeps the bars only as its frame builds, so
  // they go in a later one.
  B32 drag_ends = is_mouse && event->kind == WM_EventKind_Release && state.looking;
  if(state.due_us || was_arranging != state.arranging || drag_ends) { rd_request_frame(); }
}

// While panels are arranged their content gets no keys: Esc leaves, bound
// commands run, and the rest goes nowhere. Returns whether it took `event`.
internal B32
uishell_arrange_event(Arena *arena, RD_WindowState *ws, WM_Event *event, B32 allow_text)
{
  if(!ws || ws == &rd_nil_window_state || !ws->arrange || !wheelhouse_arrange_state(ws->arrange).arranging) { return 0; }
  // A palette, a page over the workspace or a menu keeps its own keys.
  if(rd_state->popup_active || ws->query_is_active || ws->menu_bar_focused || ws->ui->ctx_menu_open) { return 0; }
  if(event->kind == WM_EventKind_Text) { return 1; }
  if(event->kind == WM_EventKind_MenuCommand)
  { return uishell_is_edit_command(cfg_command_from_menu_or_binding(arena, rd_state->key_map, event)); }
  if(event->kind != WM_EventKind_Press || event->key <= WM_Key_Null || event->key >= WM_Key_COUNT ||
     event->key == WM_Key_LeftMouseButton || event->key == WM_Key_MiddleMouseButton || event->key == WM_Key_RightMouseButton) { return 0; }
  if(event->key == WM_Key_Ctrl || event->key == WM_Key_Alt || event->key == WM_Key_Shift) { return 0; }
  // A held key runs its command once, or the key that enters would leave.
  if(event->is_repeat || ws->edit_chord_held[event->key]) { return 1; }
  if(event->key == WM_Key_Esc && event->modifiers == 0)
  {
    // A drag under way is what Esc ends first.
    if(rd_drag_is_active()) { return 0; }
    wheelhouse_arrange_leave(ws->arrange);
    ws->edit_chord_held[event->key] = UIShell_ConsumedChord_GlobalCommand;
    rd_request_frame();
    return 1;
  }
  String8 command = cfg_command_from_menu_or_binding(arena, rd_state->key_map, event);
  if(!uishell_is_edit_command(command) && !uishell_shell_ui_event_cmd_pack_cmd_info_from_string(command).string.size)
  { uishell_route_command_activation(arena, ws, event, 0, allow_text); }
  ws->edit_chord_held[event->key] = UIShell_ConsumedChord_GlobalCommand;
  return 1;
}
