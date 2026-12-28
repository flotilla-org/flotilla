// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The Placement Tree's annotations and walk (#564, uishell_placement.c):
// the walk skips unannotated boxes and puts each annotated one under its
// nearest annotated ancestor, leaves out a hidden subtree, and says what a
// clip hides; annotations last one build. A seeded workspace (a split, two
// panels, a View focused) walks as a window holding its workspace, its
// panels with their bounds and tab strips, and the Selected View of each,
// the focused one focused. The overview walks as a tile per workspace, the
// current one selected, with no panels inside; its camera's flight is
// noted for the Rust side, which holds the window still meanwhile. An
// overlay's list names each row it builds as one of its items.

#define PlacementCheck(cond, msg) do { if(!(cond)) { ok = 0; fprintf(stderr, "FAIL placement: %s\n", msg); } else { fprintf(stderr, "PASS placement: %s\n", msg); } } while(0)

internal UI_AnnotatedNodeArray
uishell_placement_diagnostic_walk(Arena *arena, UI_State *state)
{
  return ui_annotated_nodes_from_root(arena, ui_root_from_state(state));
}

// The walked node of `kind` (WHEELHOUSE_PLACEMENT_*) whose record names
// `number` (a panel's), or the first of `kind` for max_U64; -1 for none.
internal S64
uishell_placement_diagnostic_find(UI_AnnotatedNodeArray walked, U32 kind, U64 number)
{
  for(U64 i = 0; i < walked.count; i++)
  {
    WheelhouseIngressPlacementNode *node = (WheelhouseIngressPlacementNode *)walked.v[i].annotation->user;
    if(walked.v[i].annotation->kind == kind && (number == max_U64 || node->id.number == number)) { return (S64)i; }
  }
  return -1;
}

internal U64
uishell_placement_diagnostic_count(UI_AnnotatedNodeArray walked, U32 kind)
{
  U64 count = 0;
  for(U64 i = 0; i < walked.count; i++) { count += walked.v[i].annotation->kind == kind; }
  return count;
}

// Whether `inner` has area and lies in `outer`, give or take `slack` px.
internal B32
uishell_placement_diagnostic_inside(Rng2F32 inner, Rng2F32 outer, F32 slack)
{
  return inner.x0 >= outer.x0-slack && inner.y0 >= outer.y0-slack && inner.x1 <= outer.x1+slack && inner.y1 <= outer.y1+slack &&
         inner.x1 > inner.x0 && inner.y1 > inner.y0;
}

//- The walk, on boxes made for it.
internal B32
uishell_placement_walk_diagnostics(RD_WindowState *ws, Arena *arena)
{
  B32 ok = 1;
  UI_State *saved = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  // a (0,0)-(100,100)
  //   unannotated (10,10)-(90,90)
  //     b (20,20)-(30,30)
  //   hidden
  //     c: not walked
  // clip (200,0)-(250,50), unannotated
  //   d (300,0)-(310,10): clipped away
  //   e (210,10)-(220,20)
  UI_Annotation a = {1, UI_AnnotationFlag_Selected, 0}, b = {2, 0, 0}, c = {3, 0, 0}, d = {4, 0, 0}, e = {5, 0, 0};
  UI_Annotation hidden = {0, UI_AnnotationFlag_Hidden, 0};
  UI_Box *box;
  UI_Rect(r2f32p(0, 0, 100, 100)) box = ui_build_box_from_string(0, str8_lit("###a"));
  ui_box_equip_annotation(box, &a);
  UI_Parent(box)
  {
    UI_Box *plain;
    UI_Rect(r2f32p(10, 10, 90, 90)) plain = ui_build_box_from_string(0, str8_lit("###plain"));
    UI_Parent(plain) UI_Rect(r2f32p(10, 10, 20, 20)) ui_box_equip_annotation(ui_build_box_from_string(0, str8_lit("###b")), &b);
    UI_Box *under;
    UI_Rect(r2f32p(0, 0, 50, 50)) under = ui_build_box_from_string(0, str8_lit("###hidden"));
    ui_box_equip_annotation(under, &hidden);
    UI_Parent(under) UI_Rect(r2f32p(0, 0, 10, 10)) ui_box_equip_annotation(ui_build_box_from_string(0, str8_lit("###c")), &c);
  }
  UI_Box *clip;
  UI_Rect(r2f32p(200, 0, 250, 50)) clip = ui_build_box_from_string(UI_BoxFlag_Clip, str8_lit("###clip"));
  UI_Parent(clip)
  {
    UI_Rect(r2f32p(100, 0, 110, 10)) ui_box_equip_annotation(ui_build_box_from_string(0, str8_lit("###d")), &d);
    UI_Rect(r2f32p(10, 10, 20, 20)) ui_box_equip_annotation(ui_build_box_from_string(0, str8_lit("###e")), &e);
  }
  ui_end_build();
  UI_AnnotatedNodeArray walked = uishell_placement_diagnostic_walk(arena, test);
  U32 kinds[] = {1, 2, 4, 5};
  U64 parents[] = {max_U64, 0, max_U64, max_U64};
  B32 visible[] = {1, 1, 0, 1};
  Rng2F32 rects[] = {r2f32p(0, 0, 100, 100), r2f32p(20, 20, 30, 30), r2f32p(300, 0, 310, 10), r2f32p(210, 10, 220, 20)};
  B32 shape = walked.count == ArrayCount(kinds);
  B32 placed = shape, seen = shape, bounds = shape;
  for(U64 i = 0; shape && i < walked.count; i++)
  {
    placed &= walked.v[i].annotation->kind == kinds[i] && walked.v[i].parent == parents[i];
    seen &= walked.v[i].visible == visible[i];
    Rng2F32 r = walked.v[i].rect;
    bounds &= r.x0 == rects[i].x0 && r.y0 == rects[i].y0 && r.x1 == rects[i].x1 && r.y1 == rects[i].y1;
  }
  PlacementCheck(shape, "the walk skips unannotated boxes and hidden subtrees");
  PlacementCheck(placed, "each annotated box is under its nearest annotated ancestor, in build order");
  PlacementCheck(seen, "a box a clip hides is walked, not visible");
  PlacementCheck(bounds, "each node's rect is its box's, after layout");
  PlacementCheck(shape && (walked.v[0].annotation->flags & UI_AnnotationFlag_Selected), "a box keeps its annotation's flags");
  // A chain deeper than the walk's first stack, every other box annotated:
  // each annotated box is under the one two levels up.
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  UI_Annotation link = {6, 0, 0};
  U64 levels = 300;
  for(U64 i = 0; i < levels; i++)
  {
    UI_Box *level_box;
    UI_Rect(r2f32p(0, 0, 10, 10)) level_box = ui_build_box_from_stringf(0, "###deep_%I64u", i);
    if(i % 2 == 0) { ui_box_equip_annotation(level_box, &link); }
    ui_push_parent(level_box);
  }
  for(U64 i = 0; i < levels; i++) { ui_pop_parent(); }
  UI_Rect(r2f32p(0, 0, 10, 10)) ui_box_equip_annotation(ui_build_box_from_string(0, str8_lit("###after_deep")), &e);
  ui_end_build();
  walked = uishell_placement_diagnostic_walk(arena, test);
  B32 chain = walked.count == levels/2 + 1;
  for(U64 i = 0; chain && i < levels/2; i++) { chain = walked.v[i].parent == (i == 0 ? max_U64 : i-1); }
  chain = chain && walked.v[levels/2].parent == max_U64;
  PlacementCheck(chain, "a deep chain walks whole, and the walk comes back out of it to the next sibling");
  // An annotation lasts one build.
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  UI_Rect(r2f32p(0, 0, 100, 100)) ui_build_box_from_string(0, str8_lit("###a"));
  ui_end_build();
  PlacementCheck(uishell_placement_diagnostic_walk(arena, test).count == 0, "a box not annotated this build has no annotation");
  ui_select_state(saved);
  ui_state_release(test);
  return ok;
}

//- A seeded workspace: two panels side by side, the first focused, each
// showing a View, built as the window builds a workspace.
internal B32
uishell_placement_layout_diagnostics(RD_WindowState *ws, Arena *arena)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(&arena, 1);
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  CFG_Node *owner = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  RD_PanelAddress first = rd_fixture_leaf(rd_fixture_owner(owner));
  RD_PanelAddress second = rd_fixture_split(first, Dir2_Right);
  rd_fixture_view(first, str8_lit("terminal_fixture"), str8_zero(), 1);
  rd_fixture_view(second, str8_lit("terminal_fixture"), str8_zero(), 1);
  rd_panel_focus_mark(first);
  UI_State *saved = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  Rng2F32 area = r2f32p(0, 0, 1000, 600);
  for(U32 frame = 0; frame < 2; frame++)
  {
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(scratch.arena, window, owner);
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    uishell_placement_annotate_window(ui_state->root, ws);
    UI_Box *holder;
    UI_Rect(area) holder = ui_build_box_from_string(0, str8_lit("###workspace"));
    uishell_placement_annotate_workspace(holder, owner, UI_AnnotationFlag_Selected);
    UI_Parent(holder) UIShell_RegsScope(.window = ws->cfg_id) UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    { rd_panel_area_ui(scratch, area, area, ws, &mount, 1, 0, 0, 0, 0); }
    ui_end_build();
  }
  UI_AnnotatedNodeArray walked = uishell_placement_diagnostic_walk(arena, test);
  S64 w = uishell_placement_diagnostic_find(walked, WHEELHOUSE_PLACEMENT_WINDOW, max_U64);
  S64 space = uishell_placement_diagnostic_find(walked, WHEELHOUSE_PLACEMENT_WORKSPACE, max_U64);
  S64 p1 = uishell_placement_diagnostic_find(walked, WHEELHOUSE_PLACEMENT_PANEL, first.id);
  S64 p2 = uishell_placement_diagnostic_find(walked, WHEELHOUSE_PLACEMENT_PANEL, second.id);
  PlacementCheck(w == 0 && walked.v[0].parent == max_U64, "the window is the walk's root");
  PlacementCheck(space > 0 && walked.v[space].parent == (U64)w, "the workspace is under its window");
  PlacementCheck(p1 > 0 && p2 > 0 && walked.v[p1].parent == (U64)space && walked.v[p2].parent == (U64)space, "both panels are under the workspace");
  if(p1 > 0 && p2 > 0)
  {
    Rng2F32 r1 = walked.v[p1].rect, r2 = walked.v[p2].rect;
    PlacementCheck(uishell_placement_diagnostic_inside(r1, area, 0) && uishell_placement_diagnostic_inside(r2, area, 0), "each panel has bounds inside its workspace");
    PlacementCheck(r1.x1 <= r2.x0 + 1 && r2.x1 > area.x1*0.75f, "the panels sit side by side, as split");
    PlacementCheck((walked.v[p1].annotation->flags & UI_AnnotationFlag_Active) && !(walked.v[p2].annotation->flags & UI_AnnotationFlag_Active),
                   "the focused panel is active, the other not");
  }
  U64 views = 0, strips = 0;
  B32 focused_right = 1, strips_right = 1;
  for(U64 i = 0; i < walked.count; i++)
  {
    UI_AnnotatedNode *n = &walked.v[i];
    if(n->annotation->kind == WHEELHOUSE_PLACEMENT_TAB_STRIP)
    {
      strips += 1;
      WheelhouseIngressPlacementNode *node = (WheelhouseIngressPlacementNode *)n->annotation->user;
      strips_right &= node->id.number == first.id || node->id.number == second.id;
    }
    if(n->annotation->kind != WHEELHOUSE_PLACEMENT_VIEW) { continue; }
    views += 1;
    B32 in_first = (S64)n->parent == p1;
    focused_right &= (S64)n->parent == p1 || (S64)n->parent == p2;
    focused_right &= !!(n->annotation->flags & UI_AnnotationFlag_Selected);
    focused_right &= !!(n->annotation->flags & UI_AnnotationFlag_Focused) == in_first;
    // The View's box sits a pixel over its panel's content box.
    focused_right &= p1 > 0 && p2 > 0 && uishell_placement_diagnostic_inside(n->rect, walked.v[in_first ? p1 : p2].rect, 1);
  }
  PlacementCheck(views == 2 && strips == 2 && strips_right, "a Selected View and a tab strip for each panel");
  PlacementCheck(focused_right, "each View is selected inside its panel, the focused panel's focused");
  ui_select_state(saved);
  ui_state_release(test);
  cfg_node_release(rd_state->cfg, owner);
  scratch_end(scratch);
  return ok;
}

//- The overview: a tile per workspace, the current one selected, no panels;
// a flight noted while the camera moves.
internal B32
uishell_placement_overview_diagnostics(RD_WindowState *ws, Arena *arena)
{
  B32 ok = 1;
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  PlacementCheck(state && state->core, "the window has its core, for the overview");
  if(!ok) { return 0; }
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
  for(U64 i = split.inventory.count; i < 3; i++)
  {
    uishell_new_workspace(window);
    split = uishell_root_controlled_split_from_window(arena, window);
  }
  uishell_sidebar_observe(state, &split);
  uishell_sidebar_refresh(state);
  CFG_Node *current = split.inventory.first ? cfg_node_from_id(split.inventory.first->id) : &cfg_nil_node;
  F32 scale = wm_window_facts(ws->os)->layout_scale;
  if(!(scale > 0)) { scale = 1.f; }
  Rng2F32 region = r2f32p(320*scale, 0, 1600*scale, 800*scale);
  B32 saved_toggle = ws->workspace_zoom_open;
  UIShell_Overview o = uishell_overview_diagnostic_step(ws, 1000, current, region);
  uishell_overview_end(&o);
  ws->workspace_zoom_open = 1;
  o = uishell_overview_diagnostic_step(ws, 16, current, region);
  PlacementCheck(o.frame && o.frame->flying && state->overview_flying, "opening the overview is a flight, noted for the walk");
  uishell_overview_end(&o);
  o = uishell_overview_diagnostic_step(ws, 1000, current, region);
  PlacementCheck(o.frame && !o.frame->flying && !state->overview_flying, "at rest the flight is over");
  UI_State *saved = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  UIShell_RegsScope(.window = window->id) UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
  { uishell_overview_ui(ws, &o, &split, current); }
  ui_end_build();
  UI_AnnotatedNodeArray walked = uishell_placement_diagnostic_walk(arena, test);
  U64 tiles = uishell_placement_diagnostic_count(walked, WHEELHOUSE_PLACEMENT_TILE);
  PlacementCheck(o.frame && tiles == o.frame->tile_count && tiles >= 3, "every workspace in the overview is a tile");
  B32 tiles_right = 1;
  U64 selected = 0;
  for(U64 i = 0; i < walked.count; i++)
  {
    UI_AnnotatedNode *n = &walked.v[i];
    if(n->annotation->kind != WHEELHOUSE_PLACEMENT_TILE) { continue; }
    WheelhouseIngressPlacementNode *node = (WheelhouseIngressPlacementNode *)n->annotation->user;
    UIShell_WorkspaceId id = {0};
    MemoryCopy(id.v, node->id.other, sizeof(id.v));
    B32 is_current = MemoryMatch(id.v, uishell_workspace_id_from_cfg(current).v, sizeof(id.v));
    selected += !!(n->annotation->flags & UI_AnnotationFlag_Selected);
    tiles_right &= !!(n->annotation->flags & UI_AnnotationFlag_Selected) == is_current;
    tiles_right &= node->props != 0 && node->props->has_workspace && MemoryMatch(node->props->workspace, id.v, sizeof(id.v));
    tiles_right &= n->rect.x1 > n->rect.x0 && n->rect.y1 > n->rect.y0;
  }
  PlacementCheck(tiles_right && selected == 1, "each tile names its workspace, has bounds, and the current one is selected");
  PlacementCheck(uishell_placement_diagnostic_count(walked, WHEELHOUSE_PLACEMENT_PANEL) == 0, "the overview places no panels inside its tiles");
  ui_select_state(saved);
  ui_state_release(test);
  uishell_overview_end(&o);
  ws->workspace_zoom_open = saved_toggle;
  return ok;
}

// The keys of the items an overlay `height` px tall gets from a list of
// `expr` for `input`, copied to `arena`.
internal String8Array
uishell_placement_diagnostic_items(RD_WindowState *ws, Arena *arena, String8 expr, String8 input, F32 height)
{
  CFG_Node *owner = cfg_node_new(rd_state->cfg, cfg_node_from_id(ws->cfg_id), str8_lit("workspace"));
  CFG_Node *list = rd_fixture_view(rd_fixture_leaf(rd_fixture_owner(owner)), str8_lit("watch"), expr, 1);
  cfg_node_new(rd_state->cfg, list, str8_lit("lister"));
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, list, str8_lit("query")), str8_lit("input")), input);
  RD_ViewAddress address = rd_view_address_from_cfg(list);
  UI_State *saved = ui_state, *test = ui_state_alloc();
  ui_select_state(test);
  UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
  Rng2F32 area = r2f32p(0, 0, 400, height);
  String8Array keys = {0};
  for(U32 frame = 0; frame < 2; frame++)
  {
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    UI_Box *box;
    UI_Rect(area) box = ui_build_box_from_string(0, str8_lit("###overlay"));
    WheelhouseIngressPlacementProps *props = uishell_placement_annotate_overlay(box, ws, str8_lit("query"), str8_zero());
    UI_Parent(box) UIShell_RegsScope(.window = ws->cfg_id, .view = address, .tab = address)
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
    {
      uishell_placement_items = props;
      wh_view_ui_direct(wh_renderer_from_name(str8_lit("watch")), address, area);
      uishell_placement_items = 0;
    }
    keys.count = props ? props->item_count : 0;
    keys.v = push_array(arena, String8, keys.count);
    for(U64 i = 0; i < keys.count; i++) { keys.v[i] = push_str8_copy(arena, str8((U8 *)props->items[i].data, props->items[i].len)); }
    ui_end_build();
  }
  ui_select_state(saved);
  ui_state_release(test);
  cfg_node_release(rd_state->cfg, owner);
  rd_arrangements_release_unowned();
  return keys;
}

// Whether every key starts with `prefix` and has more after it, and no two
// are the same.
internal B32
uishell_placement_diagnostic_keys_are(String8Array keys, String8 prefix)
{
  B32 ok = keys.count > 0;
  for(U64 i = 0; i < keys.count; i++)
  {
    ok &= str8_match(str8_prefix(keys.v[i], prefix.size), prefix, 0) && keys.v[i].size > prefix.size;
    for(U64 j = 0; j < i; j++) { ok &= !str8_match(keys.v[i], keys.v[j], 0); }
  }
  return ok;
}

//- An overlay's items: each row its list builds is an item, by the key of
// what the row stands for, never by what it displays.
internal B32
uishell_placement_overlay_diagnostics(RD_WindowState *ws, Arena *arena)
{
  B32 ok = 1;
  Temp scratch = scratch_begin(&arena, 1);
  String8Array short_list = uishell_placement_diagnostic_items(ws, scratch.arena, str8_lit("query:commands"), str8_zero(), 200);
  String8Array tall_list = uishell_placement_diagnostic_items(ws, scratch.arena, str8_lit("query:commands"), str8_zero(), 400);
  PlacementCheck(short_list.count > 0 && tall_list.count > short_list.count, "an overlay's items are the rows its list shows: more show, more items");
  PlacementCheck(uishell_placement_diagnostic_keys_are(tall_list, str8_lit("command/")), "a command row's item is its command's ID, one per row");
  // A folder of two files lists them by path.
  String8 base = str8_chop_last_slash(uishell_launch_user_path);
  if(base.size == 0) { base = get_current_path(scratch.arena); }
  String8 folder = push_str8f(scratch.arena, "%S/placement-items", base);
  make_directory(folder);
  String8 a = push_str8f(scratch.arena, "%S/a.txt", folder), b = push_str8f(scratch.arena, "%S/b.txt", folder);
  write_data_to_file_path(a, str8_lit("a"));
  write_data_to_file_path(b, str8_lit("b"));
  String8Array files = uishell_placement_diagnostic_items(ws, scratch.arena, str8_lit("query:files"), push_str8f(scratch.arena, "%S/", folder), 400);
  delete_file_at_path(a);
  delete_file_at_path(b);
  // remove() takes an empty folder; Windows' DeleteFileW leaves it in the run's user folder.
  delete_file_at_path(folder);
  B32 has_a = 0, has_b = 0;
  StringMatchFlags same_path = StringMatchFlag_SlashInsensitive|StringMatchFlag_CaseInsensitive;
  String8 want_a = path_normalized_from_string(scratch.arena, a), want_b = path_normalized_from_string(scratch.arena, b);
  for(U64 i = 0; i < files.count; i++)
  {
    String8 path = path_normalized_from_string(scratch.arena, str8_skip(files.v[i], 5));
    has_a |= str8_match(path, want_a, same_path);
    has_b |= str8_match(path, want_b, same_path);
  }
  PlacementCheck(uishell_placement_diagnostic_keys_are(files, str8_lit("file/")) && has_a && has_b && files.count == 2, "a file row's item is file/ and its path");
  if(!(has_a && has_b && files.count == 2))
  {
    fprintf(stderr, "  listed %.*s: %llu items\n", str8_varg(folder), (unsigned long long)files.count);
    for(U64 i = 0; i < files.count; i++) { fprintf(stderr, "    %.*s\n", str8_varg(files.v[i])); }
  }
  String8Array settings = uishell_placement_diagnostic_items(ws, scratch.arena, push_str8f(scratch.arena, "query:config.$%I64x", ws->cfg_id), str8_zero(), 400);
  PlacementCheck(uishell_placement_diagnostic_keys_are(settings, str8_lit("setting/window/")), "a setting row's item is setting/, whose it is and its name, one per row");
  scratch_end(scratch);
  return ok;
}

// A client that comes to want the Placement Tree during a frame begun
// without one gets nothing from that frame, which didn't annotate; another
// frame is asked for, and a frame begun wanting it serves it. A frame no one
// wants it from goes ahead without annotating.
internal B32
uishell_placement_handshake_diagnostics(void)
{
  B32 ok = 1;
  uishell_placement_annotating = 0;
  rd_state->num_frames_requested = 0;
  PlacementCheck(!uishell_automation_placement_ready(1) && rd_state->num_frames_requested > 0,
                 "a frame that didn't annotate serves no placement, and asks for one that does");
  rd_state->num_frames_requested = 0;
  PlacementCheck(uishell_automation_placement_ready(0) && rd_state->num_frames_requested == 0,
                 "a frame no one wants placement from goes ahead");
  uishell_placement_annotating = 1;
  PlacementCheck(uishell_automation_placement_ready(1), "a frame begun wanting placement serves it");
  return ok;
}

internal B32
uishell_placement_diagnostics(RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  B32 saved = uishell_placement_annotating;
  uishell_placement_annotating = 1;
  B32 ok = uishell_placement_walk_diagnostics(ws, scratch.arena);
  ok = uishell_placement_layout_diagnostics(ws, scratch.arena) && ok;
  ok = uishell_placement_overview_diagnostics(ws, scratch.arena) && ok;
  ok = uishell_placement_overlay_diagnostics(ws, scratch.arena) && ok;
  ok = uishell_placement_handshake_diagnostics() && ok;
  uishell_placement_annotating = saved;
  scratch_end(scratch);
  return ok;
}
