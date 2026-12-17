// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Managing local sections and groups (uishell_local_groups.c): titles borrow
// a single group's name, renames, new groups, deletes moving workspaces to
// the default group, New workspace here, and the header menus. Runs after
// the workspace lifecycle diagnostics on the same fixture window.

#define GroupsCheck(cond, msg) do { if(!(cond)) { ok = 0; fprintf(stderr, "FAIL local groups: %s\n", msg); } } while(0)

// The label, as the view has it, of the section or group published for `kind`/`id`.
internal String8
uishell_local_groups_label(Arena *arena, UIShell_SidebarState *state, String8 kind, String8 id)
{
  for(U64 i = 0; uishell_sidebar_viewing(state) && i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode n = {0}; uishell_sidebar_node(state, i, &n);
    if(str8_match(uishell_sidebar_string(n.entity.kind), kind, 0) && str8_match(uishell_sidebar_string(n.entity.id), id, 0))
    { return push_str8_copy(arena, uishell_sidebar_string(n.label)); }
  }
  return str8_zero();
}

internal void
uishell_local_groups_publish(UIShell_SidebarState *state, CFG_Node *window, Arena *arena)
{
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
  uishell_sidebar_publish(state, &split);
  uishell_sidebar_observe(state, &split);
  uishell_sidebar_refresh(state);
}

// The section Views the tests render, as docked Views render them: the
// first above, a second (when set) below.
global CFG_Node *uishell_local_groups_view = &cfg_nil_node;
global CFG_Node *uishell_local_groups_view2 = &cfg_nil_node;

// A narrower width for the Views, when set.
global F32 uishell_local_groups_narrow = 0;

internal void
uishell_local_groups_render(CFG_Node *window, UIShell_ControlledSplit *split)
{
  // As a frame does: the stores sync once both Views are drawn.
  uishell_sidebar_store_frame_begin();
  CFG_Node *views[] = {uishell_local_groups_view, uishell_local_groups_view2};
  for(U64 i = 0; i < ArrayCount(views); i++)
  {
    if(views[i] == &cfg_nil_node) { continue; }
    String8 section = cfg_node_child_from_string(views[i], str8_lit("section"))->first->string;
    Rng2F32 rect = r2f32p(0, 300.f*i, uishell_local_groups_narrow ? uishell_local_groups_narrow : 320, 300.f*(i+1));
    UIShell_RegsScope(.window = window->id, .view = rd_view_address_from_cfg(views[i]), .panel = rd_panel_from_cfg(views[i]))
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
    {
      UI_Box *parent;
      UI_Rect(rect) { parent = ui_build_box_from_stringf(UI_BoxFlag_Clip, "###local_groups_view_%I64u", i); }
      UI_Parent(parent) { uishell_sidebar_render(rect, split, (UIShell_SidebarRenderParams){UIShell_SidebarRenderMode_SectionPanel, section}); }
    }
  }
  uishell_sidebar_store_frame_end(rd_window_state_from_cfg__existing(window));
}

// The tests' clock: each frame takes 50ms, and a pause separates gestures,
// so two clicks are a double click only when meant to be.
global U64 uishell_local_groups_clock_us = 1000000;

internal void
uishell_local_groups_pause(void)
{
  uishell_local_groups_clock_us += 5000000;
}

// One frame of those Views, with `event` (if any) at the box keyed `suffix`,
// found in the last frame's layout. Returns whether it was found.
internal B32
uishell_local_groups_frame(RD_WindowState *ws, CFG_Node *window, Arena *arena, String8 suffix, UI_EventKind kind, WM_Key key)
{
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
  uishell_local_groups_clock_us += 50000;
  Vec2F32 at = suffix.size ? uishell_workspace_lifecycle_center(ui_state, suffix) : v2f32(-100, -100);
  UI_IconInfo icons = ws->ui->icon_info;
  UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
  if(kind != UI_EventKind_Null)
  {
    event.v = (UI_Event){.kind = kind, .key = key, .pos = at, .timestamp_us = uishell_local_groups_clock_us,
      .slot = key == WM_Key_Return ? UI_EventActionSlot_Accept : key == WM_Key_Esc ? UI_EventActionSlot_Cancel : UI_EventActionSlot_Null};
    events.first = events.last = &event; events.count = 1;
  }
  ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = at;
  uishell_local_groups_render(window, &split);
  ui_end_build();
  return !suffix.size || at.x != 0 || at.y != 0;
}

// The box keyed `suffix` under its nearest keyed ancestor, as last laid out.
internal UI_Box *
uishell_local_groups_box(String8 suffix)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    UI_Box *keyed = b->parent;
    while(!ui_box_is_nil(keyed) && ui_key_match(keyed->key, ui_key_zero())) { keyed = keyed->parent; }
    if(!ui_box_is_nil(keyed) && ui_key_match(b->key, ui_key_from_string(keyed->key, suffix))) { return b; }
  }
  return &ui_nil_box;
}

// Frames with the pointer at `at` (no events), as a hover.
internal void
uishell_local_groups_hover(RD_WindowState *ws, CFG_Node *window, Arena *arena, Vec2F32 at, U32 frames)
{
  for(U32 f = 0; f < frames; f++)
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
    UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
    uishell_local_groups_clock_us += 50000;
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = at;
    uishell_local_groups_render(window, &split);
    ui_end_build();
  }
}

// The make footer keyed `key` (uishell_sidebar_make_footer), as last laid out.
internal UI_Box *
uishell_local_groups_footer(String8 key)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *found = uishell_sidebar_reorder_box(ui_state->root, push_str8f(scratch.arena, "###make_%S", key));
  scratch_end(scratch);
  return found;
}

// Types `text` into the name field and presses Enter.
internal void
uishell_local_groups_type(RD_WindowState *ws, CFG_Node *window, Arena *arena, UIShell_SidebarState *state, char *text)
{
  U64 size = cstring8_length((U8 *)text);
  MemoryCopy(state->rename_text, text, size); state->rename_size = size;
  state->rename_cursor = state->rename_mark = txt_pt(1, size+1);
  uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Press, WM_Key_Return);
  uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
}

// A drag starting this far in from the left of the box it starts on, when
// set; else from its centre.
global F32 uishell_local_groups_drag_inset = 0;

// The refusal the last drag showed over its target, just before release.
global U8 uishell_local_groups_refusal[128];
global U64 uishell_local_groups_refusal_size = 0;
// A line the last drag should show over its target (its key), and whether it
// did, painted on top: in its section body's first child, the drop layer.
global UI_Key uishell_local_groups_line_key = {0};
global B32 uishell_local_groups_line_on_top = 0;

// The docking site a `dock` drag drops on in the first View's panel: below
// it, or with Dir2_Invalid its tab strip, after the tab given.
global Dir2 uishell_local_groups_dock_direction = Dir2_Down;
global RD_ViewAddress uishell_local_groups_dock_previous = {0};

// Drags the box keyed `from` onto the box keyed `to` (or, with `dock`, onto
// a docking site in the first View's panel): press, move past the
// threshold, release, finishing the drag each frame as a window does.
internal B32
uishell_local_groups_drag(RD_WindowState *ws, CFG_Node *window, Arena *arena, String8 from, String8 to, B32 dock)
{
  Vec2F32 start = {0}, target = {0};
  B32 started = 0;
  // A drag is its own gesture: its press never doubles an earlier click.
  uishell_local_groups_pause();
  for(U32 frame = 0; frame < 7; frame++)
  {
    uishell_local_groups_clock_us += 50000;
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
    UI_IconInfo icons = ws->ui->icon_info;
    UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
    Vec2F32 at = frame < 2 ? start : frame == 2 ? add_2f32(start, v2f32(0, 12)) : target;
    if(frame == 1 || frame == 5)
    {
      event.v = (UI_Event){.key = WM_Key_LeftMouseButton, .kind = frame == 1 ? UI_EventKind_Press : UI_EventKind_Release, .pos = at,
                           .timestamp_us = uishell_local_groups_clock_us};
      events.first = events.last = &event; events.count = 1;
    }
    if(frame == 5 && dock) { uishell_sidebar_drag_panel_drop(rd_panel_from_cfg(uishell_local_groups_view), uishell_local_groups_dock_direction, uishell_local_groups_dock_previous); }
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = at;
    uishell_local_groups_render(window, &split);
    uishell_sidebar_drag_finish(ws);
    ui_end_build();
    if(frame == 0)
    {
      start = uishell_workspace_lifecycle_center(ui_state, from);
      if(uishell_local_groups_drag_inset > 0) { start.x = uishell_local_groups_box(from)->rect.x0+uishell_local_groups_drag_inset; }
    }
    if(frame >= 2) { target = dock ? v2f32(-50, -50) : uishell_workspace_lifecycle_center(ui_state, to); }
    if(frame == 3) { started = rd_drag_is_active(); }
    // Over the target, before release: whether it refused, and why.
    if(frame == 4)
    {
      String8 refusal = rd_drag_refusal();
      uishell_local_groups_refusal_size = Min(refusal.size, sizeof(uishell_local_groups_refusal));
      MemoryCopy(uishell_local_groups_refusal, refusal.str, uishell_local_groups_refusal_size);
      UI_Box *line = ui_box_from_key(uishell_local_groups_line_key);
      uishell_local_groups_line_on_top = !ui_box_is_nil(line) && !ui_box_is_nil(line->parent) && line->parent->parent->first == line->parent;
    }
  }
  rd_drag_kill(); ui_kill_action();
  return started;
}

// Drags `view` (in `panel`) by its docking drag onto the centre of the box
// keyed `to`, and drops it there, as a section's title or tab drag does.
// A new empty panel at the end of `window`'s sidebar, at the share a saved
// one had.
internal RD_PanelAddress
uishell_local_groups_add_panel(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
  RD_PanelAddress panel = rd_panel_address(a->owner, rd_arrangement_add(a, a->root->id, 0.2f));
  rd_arrangement_set(a);
  scratch_end(scratch);
  return panel;
}

// Closes `panel`, with its Views, when it is still there.
internal void
uishell_local_groups_close_panel(RD_PanelAddress panel)
{
  if(!rd_panel_exists(panel)) { return; }
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
  rd_arrangement_close(a, panel.id);
  rd_arrangement_set(a);
  scratch_end(scratch);
}

// The View of the tab before `view`'s in its panel, or nil.
internal CFG_Node *
uishell_local_groups_tab_before(CFG_Node *view)
{
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  RD_PanelAddress panel = rd_panel_from_view(address);
  RD_ArrangementPanel *p = rd_arrangement_panel_from_id(rd_arrangement_live(panel.owner), panel.id);
  RD_ArrangementTab *tab = rd_arrangement_tab_from_view(p, address);
  return tab && tab->prev ? rd_cfg_from_view(tab->prev->view) : &cfg_nil_node;
}

// Whether `panel` shows a section View.
internal B32
uishell_local_groups_panel_has_section(RD_PanelAddress panel)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_NodePtrList tabs = uishell_sidebar_panel_tabs(scratch.arena, panel);
  B32 result = 0;
  for(CFG_NodePtrNode *n = tabs.first; n && !result; n = n->next) { result = str8_match(n->v->string, str8_lit("sidebar_section"), 0); }
  scratch_end(scratch);
  return result;
}

internal B32
uishell_local_groups_drag_view(RD_WindowState *ws, CFG_Node *window, Arena *arena, CFG_Node *view, RD_PanelAddress panel, String8 to)
{
  UIShell_RegsScope(.window = window->id, .view = rd_view_address_from_cfg(view), .panel = panel, .tab = rd_view_address_from_cfg(view))
  { rd_drag_begin(UIShell_ContextRegSlot_View); }
  B32 dragging = rd_drag_is_active();
  for(U64 frame = 0; frame < 3; frame++)
  {
    if(frame == 2) { rd_state->drag_drop_state = RD_DragDropState_Dropping; }
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
    Vec2F32 at = uishell_workspace_lifecycle_center(ui_state, to);
    UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ui_state->mouse = at;
    uishell_local_groups_render(window, &split);
    uishell_sidebar_drag_finish(ws);
    ui_end_build();
  }
  rd_drag_kill();
  return dragging;
}

// The `###entry_` suffix of the row presenting local entity `id`.
internal String8
uishell_local_groups_row(Arena *arena, UIShell_SidebarState *state, String8 id)
{
  return push_str8f(arena, "###entry_%S", uishell_sidebar_string(uishell_sidebar_reorder_node(state, id).key));
}

// A ghost of project `project:p` in group `group`, so the group has a row to drop on.
internal void
uishell_local_groups_seed(CFG_Node *window, String8 group, String8 ghost)
{
  UIShell_LocalPin seed = {.ghost = ghost, .compact = 1,
    .target = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit("project"), str8_lit("project:p"))};
  UIShell_LocalGroup *g = uishell_sidebar_local_group(window, group);
  uishell_sidebar_local_put_pin(uishell_sidebar_window_state(window), &seed, group, g ? g->pin_count : 0);
}

// Local group `id`'s section's id, label, and the id of the group before it
// in that section (empty when it's first, or there's no such group).
internal String8
uishell_local_groups_section_of(CFG_Node *window, String8 id)
{
  UIShell_LocalGroup *g = uishell_sidebar_local_group(window, id);
  return g ? g->section->id : str8_zero();
}

internal String8
uishell_local_groups_label_of(CFG_Node *window, String8 id)
{
  UIShell_LocalGroup *g = uishell_sidebar_local_group(window, id);
  return g ? g->label : str8_zero();
}

internal String8
uishell_local_groups_prev(CFG_Node *window, String8 id)
{
  UIShell_LocalGroup *g = uishell_sidebar_local_group(window, id);
  return g && g != g->section->groups ? g[-1].id : str8_zero();
}

// Local section `id`'s group count (0 without it), and its title.
internal U64
uishell_local_groups_count(CFG_Node *window, String8 id)
{
  UIShell_LocalSection *section = uishell_sidebar_local_section(window, id);
  return section ? section->group_count : 0;
}

internal String8
uishell_local_groups_title(Arena *arena, CFG_Node *window, String8 id)
{
  UIShell_LocalSection *section = uishell_sidebar_local_section(window, id);
  return section ? uishell_sidebar_local_title(arena, section) : str8_zero();
}

// The section View local group `id`'s section shows in.
internal CFG_Node *
uishell_local_groups_group_view(CFG_Node *window, String8 id)
{
  return uishell_sidebar_local_view(window, uishell_local_groups_section_of(window, id));
}

// Whether local group `id` has pins.
internal B32
uishell_local_groups_pinned(CFG_Node *window, String8 id)
{
  UIShell_LocalGroup *g = uishell_sidebar_local_group(window, id);
  return g && g->pin_count;
}

// Whether `box` is `ancestor` or inside it (neither nil).
internal B32
uishell_local_groups_in(UI_Box *box, UI_Box *ancestor)
{
  if(ui_box_is_nil(ancestor)) { return 0; }
  for(UI_Box *b = box; !ui_box_is_nil(b); b = b->parent) { if(b == ancestor) { return 1; } }
  return 0;
}

// The box in header entry `box` that draws its label (its rich text), or
// nil; not the header's editor, which the entry holds while renaming.
internal UI_Box *
uishell_local_groups_label_box(UI_Box *box)
{
  UI_Key editor = ui_key_from_string(box->key, str8_lit("editor"));
  for(UI_Box *b = box; !ui_box_is_nil(b);)
  {
    // Past the editor and all it holds.
    if(ui_key_match(b->key, editor)) { b = ui_box_rec_df_skip_children(b, box, OffsetOf(UI_Box, next)).next; continue; }
    if(b->display_fstrs.node_count != 0) { return b; }
    b = ui_box_rec_df_pre(b, box).next;
  }
  return &ui_nil_box;
}

// The text a header entry's label draws, or empty.
internal String8
uishell_local_groups_label_text(UI_Box *entry)
{
  UI_Box *label = uishell_local_groups_label_box(entry);
  return ui_box_is_nil(label) ? str8_zero() : label->string;
}

// Clicks the box keyed `suffix` with `button`, then lets a frame settle.
// With `again`, it follows the last click closely enough to double it.
internal B32
uishell_local_groups_click_(RD_WindowState *ws, CFG_Node *window, Arena *arena, String8 suffix, WM_Key button, B32 again)
{
  if(!again) { uishell_local_groups_pause(); }
  uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
  B32 found = uishell_local_groups_frame(ws, window, arena, suffix, UI_EventKind_Press, button);
  found = found && uishell_local_groups_frame(ws, window, arena, suffix, UI_EventKind_Release, button);
  uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
  return found;
}
#define uishell_local_groups_click(ws, window, arena, suffix, button) uishell_local_groups_click_((ws), (window), (arena), (suffix), (button), 0)
#define uishell_local_groups_double_click(ws, window, arena, suffix) \
  (uishell_local_groups_click_((ws), (window), (arena), (suffix), WM_Key_LeftMouseButton, 0), \
   uishell_local_groups_click_((ws), (window), (arena), (suffix), WM_Key_LeftMouseButton, 1))

internal B32
uishell_local_groups_diagnostics(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  Arena *arena = scratch.arena;
  B32 ok = 1;
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  UIShell_SidebarState *state = ws != &rd_nil_window_state ? uishell_sidebar_init(ws) : 0;
  GroupsCheck(state && state->core, "sidebar fixture core");
  if(!ok) { scratch_end(scratch); return 0; }

  //- One group: the section borrows its name, and renaming either renames both.
  UIShell_LocalGroup *made_builds = uishell_sidebar_local_new_group(window, str8_lit("Builds"));
  String8 section_id = push_str8_copy(arena, made_builds->section->id);
  String8 builds_id = push_str8_copy(arena, made_builds->id);
  uishell_local_groups_publish(state, window, arena);
  GroupsCheck(str8_match(uishell_local_groups_label(arena, state, str8_lit(".section"), section_id), str8_lit("Builds"), 0),
              "a section with one group and no name of its own shows the group's name");
  uishell_sidebar_local_rename_section(window, section_id, str8_lit("Nightly"));
  GroupsCheck(str8_match(uishell_local_groups_label_of(window, builds_id), str8_lit("Nightly"), 0) &&
              !uishell_sidebar_local_section(window, section_id)->named,
              "renaming a section that borrows its only group's name renames the group");

  //- A second group: the section shows both groups' names, and groups show their own.
  UIShell_LocalGroup *made_tests = uishell_sidebar_local_add_group(window, section_id, str8_lit("Tests"));
  String8 tests_id = push_str8_copy(arena, made_tests->id);
  uishell_local_groups_publish(state, window, arena);
  GroupsCheck(str8_match(uishell_local_groups_label(arena, state, str8_lit(".section"), section_id), str8_lit("Nightly, Tests"), 0) &&
              str8_match(uishell_local_groups_label(arena, state, str8_lit(".group"), tests_id), str8_lit("Tests"), 0),
              "with several groups and no name of its own, a section shows their names, joined");
  uishell_sidebar_local_rename_section(window, section_id, str8_zero());
  GroupsCheck(str8_match(uishell_local_groups_title(arena, window, section_id), str8_lit("Nightly, Tests"), 0) &&
              !uishell_sidebar_local_section(window, section_id)->named,
              "clearing the name of a section showing its groups' names changes nothing");
  uishell_sidebar_local_rename_section(window, section_id, str8_lit("CI"));
  GroupsCheck(str8_match(uishell_local_groups_title(arena, window, section_id), str8_lit("CI"), 0) &&
              str8_match(uishell_local_groups_label_of(window, builds_id), str8_lit("Nightly"), 0),
              "with several groups, renaming the section names the section only");

  //- New workspace here lives in the group; deleting the group moves it home.
  CFG_Node *made = &cfg_nil_node;
  {
    UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
    U64 before = split.inventory.count;
    uishell_sidebar_local_new_workspace(window, uishell_sidebar_local_group(window, tests_id));
    split = uishell_root_controlled_split_from_window(arena, window);
    for(UIShell_MaterializedWorkspace *w = split.inventory.first; w; w = w->next)
    { if(str8_match(uishell_sidebar_local_lives_in(w->mount.owner_cfg), tests_id, 0)) { made = w->mount.owner_cfg; } }
    GroupsCheck(split.inventory.count == before+1 && made != &cfg_nil_node, "New workspace here opens a workspace living in the group");
  }
  GroupsCheck(uishell_sidebar_local_homed_count(window, 0, uishell_sidebar_local_group(window, tests_id)) == 1 &&
              uishell_sidebar_local_homed_count(window, uishell_sidebar_local_section(window, section_id), 0) == 1,
              "deleting the group or its section would move one workspace");
  uishell_sidebar_local_delete_group(window, tests_id);
  GroupsCheck(!uishell_sidebar_local_group(window, tests_id) &&
              !uishell_sidebar_local_lives_in(made).size,
              "deleting a group moves its workspaces to the default group");
  uishell_local_groups_publish(state, window, arena);
  B32 retracted = 1;
  for(U64 i = 0; i < uishell_sidebar_node_count(state); i++)
  {
    UIShell_SidebarNode n = {0}; uishell_sidebar_node(state, i, &n);
    retracted &= !str8_match(uishell_sidebar_string(n.entity.id), tests_id, 0);
  }
  GroupsCheck(retracted, "a deleted group's entity leaves the core's view");
  GroupsCheck(str8_match(uishell_local_groups_title(arena, window, section_id), str8_lit("CI"), 0), "a name you gave the section sticks with one group again");
  uishell_sidebar_local_rename_section(window, section_id, str8_zero());
  GroupsCheck(str8_match(uishell_local_groups_title(arena, window, section_id), str8_lit("Nightly"), 0), "clearing the section's name makes it show its group's again");

  //- The default section and group can't be deleted.
  String8 workspaces_section = push_str8_copy(arena, uishell_local_groups_section_of(window, uishell_sidebar_default_local_id));
  uishell_sidebar_local_delete_group(window, uishell_sidebar_default_local_id);
  uishell_sidebar_local_delete_section(window, workspaces_section);
  GroupsCheck(uishell_sidebar_local_group(window, uishell_sidebar_default_local_id) && uishell_sidebar_local_section(window, workspaces_section),
              "the default section and group stay");
  uishell_sidebar_local_move_group(window, uishell_sidebar_default_local_id, section_id, str8_zero());
  GroupsCheck(str8_match(uishell_local_groups_section_of(window, uishell_sidebar_default_local_id), workspaces_section, 0),
              "the default group stays in its section: it can't be moved out");

  //- The section menu: right-click its title. New group adds a group and
  //  opens its rename; Enter applies the name typed.
  {
    UI_State *saved_ui = ui_state, *test = ui_state_alloc();
    ui_select_state(test);
    // The core docked the section's View once it was published; a second
    // View of it would be a duplicate, which it drops.
    uishell_local_groups_publish(state, window, arena);
    String8 key = uishell_sidebar_local_key(arena, section_id);
    uishell_local_groups_view = uishell_sidebar_region_view(window, key);
    GroupsCheck(uishell_local_groups_view != &cfg_nil_node, "a published section is docked");
    // The title is the header's selected entry, drawn by the tab list renderer.
    String8 title = uishell_sidebar_header_entry_name(arena, uishell_local_groups_view);
    //- Double-clicking the title renames in place, leaving the section open;
    //  Esc cancels, Enter applies.
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_double_click(ws, window, arena, title);
    // The field, holding the name, in the title's place: in the selected
    // entry, which the renderer leaves to the header's editor.
    B32 field = uishell_local_groups_in(uishell_sidebar_reorder_box(ui_state->root, str8_lit("Nightly")), uishell_local_groups_box(title)) &&
      ui_box_is_nil(uishell_local_groups_label_box(uishell_local_groups_box(title)));
    GroupsCheck(field && uishell_sidebar_local_renaming(state, uishell_sidebar_local_handle(str8_lit(".section"), section_id)) &&
                !uishell_sidebar_section_collapsed(uishell_local_groups_view),
                "double-clicking a section's title swaps it for a name field, leaving the section open");
    char cancelled[] = "Discarded";
    MemoryCopy(state->rename_text, cancelled, sizeof(cancelled)-1); state->rename_size = sizeof(cancelled)-1;
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Press, WM_Key_Esc);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    GroupsCheck(state->rename_node == 0 && str8_match(uishell_local_groups_label_of(window, builds_id), str8_lit("Nightly"), 0),
                "Esc in the name field cancels the rename");
    uishell_local_groups_double_click(ws, window, arena, title);
    char applied[] = "Builds";
    MemoryCopy(state->rename_text, applied, sizeof(applied)-1); state->rename_size = sizeof(applied)-1;
    state->rename_cursor = state->rename_mark = txt_pt(1, state->rename_size+1);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Press, WM_Key_Return);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    GroupsCheck(state->rename_node == 0 && str8_match(uishell_local_groups_label_of(window, builds_id), str8_lit("Builds"), 0),
                "Enter applies the name: here, the section's only group's");
    //- The menu: New group adds a group and renames it in its own header.
    B32 found = uishell_local_groups_click(ws, window, arena, title, WM_Key_RightMouseButton);
    GroupsCheck(found && ui_any_ctx_menu_is_open(), "right-clicking a section's title opens its menu");
    UI_Box *title_box = uishell_local_groups_box(title);
    Vec2F32 opened_at = add_2f32(title_box->rect.p0, ui_state->ctx_menu_anchor_off);
    GroupsCheck(length_2f32(sub_2f32(opened_at, center_2f32(title_box->rect))) < 1.f, "the menu opens where the pointer was");
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    F32 menu_width = dim_2f32(ui_state->ctx_menu_root->rect).x;
    F32 item_width = 0;
    for(UI_Box *b = ui_state->ctx_menu_root->first; !ui_box_is_nil(b); b = b->next)
    { if(b->flags & UI_BoxFlag_Clickable) { item_width = Max(item_width, dim_2f32(b->rect).x); } }
    GroupsCheck(item_width > 0 && abs_f32(menu_width-item_width) < 1.f, "the menu is as wide as its items, with no margin to the right");
    U64 groups_before = uishell_local_groups_count(window, section_id);
    found = uishell_local_groups_click(ws, window, arena, str8_lit("New group"), WM_Key_LeftMouseButton);
    // The group being renamed: the section's new last group.
    UIShell_LocalSection *grown = uishell_sidebar_local_section(window, section_id);
    String8 added_id = grown && grown->group_count ? push_str8_copy(arena, grown->groups[grown->group_count-1].id) : str8_zero();
    GroupsCheck(found && uishell_local_groups_count(window, section_id) == groups_before+1 &&
                state->rename_node == uishell_sidebar_local_handle(str8_lit(".group"), added_id) &&
                !ui_any_ctx_menu_is_open(), "New group adds a group and starts renaming it");
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    UIShell_SidebarNode added_node = uishell_sidebar_reorder_node(state, added_id);
    String8 added_entry = push_str8f(arena, "###entry_%S", uishell_sidebar_string(added_node.key));
    UI_Box *added_header = uishell_sidebar_reorder_box(ui_state->root, added_entry);
    GroupsCheck(!ui_box_is_nil(added_header) && !ui_box_is_nil(uishell_sidebar_reorder_box(added_header->first, str8_lit("New group"))),
                "the new group's header holds the name field");
    char typed[] = "Releases";
    MemoryCopy(state->rename_text, typed, sizeof(typed)-1); state->rename_size = sizeof(typed)-1;
    state->rename_cursor = state->rename_mark = txt_pt(1, state->rename_size+1);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Press, WM_Key_Return);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    GroupsCheck(str8_match(uishell_local_groups_label_of(window, added_id), str8_lit("Releases"), 0),
                "Enter in the header's field names the new group");
    // Two groups now: each has a header, whose menu deletes it.
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    UIShell_SidebarNode group_node = uishell_sidebar_reorder_node(state, added_id);
    String8 group_row = push_str8f(arena, "###entry_%S", uishell_sidebar_string(group_node.key));
    found = uishell_local_groups_click(ws, window, arena, group_row, WM_Key_RightMouseButton);
    GroupsCheck(found && ui_any_ctx_menu_is_open(), "right-clicking a group's header opens its menu");
    found = uishell_local_groups_click(ws, window, arena, str8_lit("Delete group"), WM_Key_LeftMouseButton);
    GroupsCheck(found && !uishell_sidebar_local_group(window, added_id), "Delete group with no workspaces deletes it at once");
    ui_ctx_menu_close();
    ui_select_state(saved_ui); ui_state_release(test);

    //- Deleting the section closes its View and deletes its groups.
    uishell_sidebar_local_delete_section(window, section_id);
    GroupsCheck(!uishell_sidebar_local_section(window, section_id) &&
                !uishell_sidebar_local_group(window, builds_id) &&
                uishell_sidebar_region_view(window, key) == &cfg_nil_node,
                "deleting a section deletes its groups and closes its View");
    uishell_local_groups_view = &cfg_nil_node;
  }
  //- Dragging a group's header moves the group: into another section after
  //  the group dropped on, or to a docking site as a section of its own.
  {
    UI_State *saved_ui = ui_state, *test = ui_state_alloc();
    ui_select_state(test);
    RD_PanelAddress top = uishell_local_groups_add_panel(window);
    RD_PanelAddress bottom = uishell_local_groups_add_panel(window);
    String8 alpha_id = push_str8_copy(arena, uishell_sidebar_local_new_group(window, str8_lit("Alpha"))->id);
    String8 first = push_str8_copy(arena, uishell_local_groups_section_of(window, alpha_id));
    String8 beta_id = push_str8_copy(arena, uishell_sidebar_local_add_group(window, first, str8_lit("Beta"))->id);
    String8 gamma_id = push_str8_copy(arena, uishell_sidebar_local_new_group(window, str8_lit("Gamma"))->id);
    String8 second = push_str8_copy(arena, uishell_local_groups_section_of(window, gamma_id));
    uishell_local_groups_seed(window, alpha_id, str8_lit("groups-alpha"));
    uishell_local_groups_seed(window, beta_id, str8_lit("groups-beta"));
    uishell_local_groups_seed(window, gamma_id, str8_lit("groups-gamma"));
    uishell_local_groups_view = uishell_sidebar_local_new_view(top, first);
    uishell_local_groups_view2 = uishell_sidebar_local_new_view(bottom, second);
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    //- Make footers (sidebar-headers.md), with the dev toggle
    //  sidebar_footer_rows: a group's opens when the pointer reaches its last
    //  row, not its header; the section's last group also offers New group,
    //  below its card. Choosing one names it in place.
    B32 saved_footer_rows = DEV_sidebar_footer_rows;
    DEV_sidebar_footer_rows = 1;
    {
      String8 beta_key = push_str8_copy(arena, uishell_sidebar_string(uishell_sidebar_reorder_node(state, beta_id).key));
      String8 alpha_key = push_str8_copy(arena, uishell_sidebar_string(uishell_sidebar_reorder_node(state, alpha_id).key));
      String8 beta_footer = push_str8f(arena, "workspace_%S", beta_key);
      String8 section_footer = push_str8f(arena, "group_%S", uishell_sidebar_local_key(arena, first));
      UI_Box *beta_header = uishell_local_groups_box(push_str8f(arena, "###entry_%S", beta_key));
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(beta_header->rect).x, beta_header->rect.y0+2.f), 8);
      GroupsCheck(dim_2f32(uishell_local_groups_footer(beta_footer)->rect).y < 1, "a group's header alone leaves its footer closed");
      UI_Box *footer = uishell_local_groups_footer(beta_footer);
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(footer->rect).x, footer->rect.y0-6.f), 10);
      GroupsCheck(dim_2f32(uishell_local_groups_footer(beta_footer)->rect).y >= 1 && dim_2f32(uishell_local_groups_footer(section_footer)->rect).y >= 1,
                  "at the last group's last row, its New workspace footer and the section's New group open");
      GroupsCheck(uishell_local_groups_footer(section_footer)->rect.y0 >= uishell_local_groups_box(push_str8f(arena, "###project_%S", beta_key))->rect.y1,
                  "New group opens below the card, at the section's level");
      {
        Rng2F32 card = uishell_local_groups_box(push_str8f(arena, "###project_%S", beta_key))->rect;
        F32 below = uishell_local_groups_footer(section_footer)->rect.y0;
        uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(card).x, below > card.y1+1.f ? (card.y1+below)*0.5f : card.y1+0.5f), 10);
        GroupsCheck(dim_2f32(uishell_local_groups_footer(section_footer)->rect).y >= 1 &&
                    dim_2f32(uishell_local_groups_footer(beta_footer)->rect).y < 1,
                    "below the last card, only New group opens");
      }
      // New group, named in place.
      U64 groups_before = uishell_local_groups_count(window, first);
      String8 group_button = push_str8f(arena, "###make_%S_0", section_footer);
      Vec2F32 at = uishell_workspace_lifecycle_center(ui_state, group_button);
      uishell_local_groups_hover(ws, window, arena, at, 2);
      uishell_local_groups_frame(ws, window, arena, group_button, UI_EventKind_Press, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, group_button, UI_EventKind_Release, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      GroupsCheck(ui_text_field_focus(), "an open name field takes the keyboard from a focused terminal");
      uishell_local_groups_type(ws, window, arena, state, "Delta");
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      GroupsCheck(!ui_text_field_focus(), "a closed name field gives the keyboard back");
      UIShell_LocalSection *grown = uishell_sidebar_local_section(window, first);
      UIShell_LocalGroup *delta = grown && grown->group_count ? &grown->groups[grown->group_count-1] : 0;
      GroupsCheck(uishell_local_groups_count(window, first) == groups_before+1 && delta &&
                  str8_match(delta->label, str8_lit("Delta"), 0),
                  "New group, named in its footer, adds a group with that name");
      if(delta) { uishell_sidebar_local_delete_group(window, push_str8_copy(arena, delta->id)); }
      // New workspace in Alpha (not the last group: no New group there).
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      String8 alpha_footer = push_str8f(arena, "workspace_%S", alpha_key);
      footer = uishell_local_groups_footer(alpha_footer);
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(footer->rect).x, footer->rect.y0-6.f), 10);
      String8 ws_button = push_str8f(arena, "###make_%S_0", alpha_footer);
      at = uishell_workspace_lifecycle_center(ui_state, ws_button);
      GroupsCheck(at.x > 0 && ui_box_is_nil(uishell_local_groups_box(push_str8f(arena, "###make_%S_1", alpha_footer))),
                  "a group that isn't the last offers only New workspace");
      uishell_local_groups_hover(ws, window, arena, at, 2);
      uishell_local_groups_frame(ws, window, arena, ws_button, UI_EventKind_Press, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, ws_button, UI_EventKind_Release, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_type(ws, window, arena, state, "built");
      CFG_Node *built = &cfg_nil_node;
      for(CFG_Node *w = window->first; w != &cfg_nil_node; w = w->next)
      {
        if(str8_match(w->string, str8_lit("workspace"), 0) && str8_match(cfg_node_child_from_string(w, str8_lit("label"))->first->string, str8_lit("built"), 0)) { built = w; }
      }
      GroupsCheck(built != &cfg_nil_node && str8_match(uishell_sidebar_local_lives_in(built), alpha_id, 0),
                  "New workspace, named in its footer, opens a workspace with that name living in the group");
      if(built != &cfg_nil_node) { UIShell_RegsScope(.window = window->id, .cfg = built->id) { uishell_dispatch_window_command(str8_lit("close_workspace")); } }
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      // A name field whose footer stops showing (its section closed, say)
      // is done: shown again, the footer is closed.
      footer = uishell_local_groups_footer(alpha_footer);
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(footer->rect).x, footer->rect.y0-6.f), 10);
      at = uishell_workspace_lifecycle_center(ui_state, ws_button);
      uishell_local_groups_hover(ws, window, arena, at, 2);
      uishell_local_groups_frame(ws, window, arena, ws_button, UI_EventKind_Press, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, ws_button, UI_EventKind_Release, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      B32 was_naming = state->make_key != 0;
      for(U32 f = 0; f < 2; f++)
      {
        UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_end_build();
      }
      uishell_local_groups_hover(ws, window, arena, v2f32(-100, -100), 10);
      GroupsCheck(was_naming && state->make_key == 0 && dim_2f32(uishell_local_groups_footer(alpha_footer)->rect).y < 1,
                  "a name field whose footer stopped showing is closed when it shows again");
      // A one-group section's footer offers both, side by side.
      String8 single_footer = push_str8f(arena, "section_%S", uishell_sidebar_local_key(arena, second));
      footer = uishell_local_groups_footer(single_footer);
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(footer->rect).x, footer->rect.y0-6.f), 10);
      Vec2F32 ws_at = uishell_workspace_lifecycle_center(ui_state, push_str8f(arena, "###make_%S_0", single_footer));
      Vec2F32 group_at = uishell_workspace_lifecycle_center(ui_state, push_str8f(arena, "###make_%S_1", single_footer));
      GroupsCheck(ws_at.x > 0 && group_at.x > ws_at.x && abs_f32(group_at.y-ws_at.y) < 1.f,
                  "a one-group section's footer offers New workspace and New group side by side");
      uishell_local_groups_hover(ws, window, arena, v2f32(-100, -100), 10);
    }
    DEV_sidebar_footer_rows = saved_footer_rows;

    //- Without the toggle (sidebar-headers.md, One row, one workspace): the
    //  footer stays closed at a group's last row; a hovered header's + names
    //  a new workspace in that footer instead.
    {
      String8 beta_key = push_str8_copy(arena, uishell_sidebar_string(uishell_sidebar_reorder_node(state, beta_id).key));
      String8 beta_footer = push_str8f(arena, "workspace_%S", beta_key);
      UI_Box *footer = uishell_local_groups_footer(beta_footer);
      uishell_local_groups_hover(ws, window, arena, v2f32(center_2f32(footer->rect).x, footer->rect.y0-6.f), 10);
      GroupsCheck(dim_2f32(uishell_local_groups_footer(beta_footer)->rect).y < 1, "without the dev toggle, a group's last row leaves its footer closed");
      String8 beta_header = uishell_local_groups_row(arena, state, beta_id);
      uishell_local_groups_frame(ws, window, arena, beta_header, UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, beta_header, UI_EventKind_Null, 0);
      String8 add = push_str8f(arena, "###header_add_%S", beta_key);
      B32 add_found = uishell_local_groups_frame(ws, window, arena, add, UI_EventKind_Press, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, add, UI_EventKind_Release, WM_Key_LeftMouseButton);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      GroupsCheck(add_found && ui_text_field_focus() && dim_2f32(uishell_local_groups_footer(beta_footer)->rect).y >= 1,
                  "a hovered group header's + opens a name field in its footer");
      uishell_local_groups_type(ws, window, arena, state, "plussed");
      CFG_Node *built = &cfg_nil_node;
      for(CFG_Node *w = window->first; w != &cfg_nil_node; w = w->next)
      {
        if(str8_match(w->string, str8_lit("workspace"), 0) && str8_match(cfg_node_child_from_string(w, str8_lit("label"))->first->string, str8_lit("plussed"), 0)) { built = w; }
      }
      GroupsCheck(built != &cfg_nil_node && str8_match(uishell_sidebar_local_lives_in(built), beta_id, 0),
                  "naming it opens a workspace with that name living in the group");
      if(built != &cfg_nil_node) { UIShell_RegsScope(.window = window->id, .cfg = built->id) { uishell_dispatch_window_command(str8_lit("close_workspace")); } }
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_hover(ws, window, arena, v2f32(-100, -100), 10);
    }

    //- The group header (sidebar-headers.md): a click anywhere on it
    //  collapses the group and shows its count; double-clicking renames it
    //  and leaves it open; ⋯ opens its menu.
    String8 alpha_header = uishell_local_groups_row(arena, state, alpha_id);
    UI_Box *header_box = uishell_local_groups_box(alpha_header);
    GroupsCheck(!ui_box_is_nil(header_box) && ui_box_is_nil(uishell_sidebar_reorder_box(header_box->first, str8_lit("###identity_"))),
                "a group header is a row with no icon");
    UI_Box *alpha_title = !ui_box_is_nil(header_box) ? uishell_sidebar_reorder_box(header_box->first, str8_lit("Alpha")) : &ui_nil_box;
    GroupsCheck(!ui_box_is_nil(alpha_title) && dim_2f32(alpha_title->rect).x+0.5f >= alpha_title->display_fruns.dim.x+2*alpha_title->text_padding,
                "a group header's title has its full width in a wide row");
    // Click its middle: empty space past the short title, short of ⋯.
    F32 saved_inset = uishell_local_groups_drag_inset;
    {
      UI_Box *hb = uishell_local_groups_box(alpha_header);
      Vec2F32 at = center_2f32(hb->rect);
      for(U32 f = 0; f < 4; f++)
      {
        UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
        UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0}; UI_EventNode event = {0};
        uishell_local_groups_clock_us += 50000;
        if(f == 1 || f == 2)
        {
          event.v = (UI_Event){.kind = f == 1 ? UI_EventKind_Press : UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at, .timestamp_us = uishell_local_groups_clock_us};
          events.first = events.last = &event; events.count = 1;
        }
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        ui_state->mouse = at;
        uishell_local_groups_render(window, &split);
        ui_end_build();
      }
    }
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    UIShell_SidebarNode alpha_node = uishell_sidebar_reorder_node(state, alpha_id);
    header_box = uishell_local_groups_box(alpha_header);
    GroupsCheck(alpha_node.collapsed && !ui_box_is_nil(uishell_sidebar_reorder_box(header_box->first, str8_lit("1"))),
                "a click on the header's empty part collapses the group, which shows its count");
    uishell_local_groups_click(ws, window, arena, alpha_header, WM_Key_LeftMouseButton);
    uishell_local_groups_publish(state, window, arena);
    GroupsCheck(!uishell_sidebar_reorder_node(state, alpha_id).collapsed, "another click opens it again");
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_double_click(ws, window, arena, alpha_header);
    uishell_local_groups_publish(state, window, arena);
    GroupsCheck(uishell_sidebar_local_renaming(state, uishell_sidebar_local_handle(str8_lit(".group"), alpha_id)) && !uishell_sidebar_reorder_node(state, alpha_id).collapsed,
                "double-clicking a group header renames it in place and leaves it open");
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Press, WM_Key_Esc);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    // ⋯ shows in the header's status slot while it is hovered, as a row's does.
    uishell_local_groups_frame(ws, window, arena, alpha_header, UI_EventKind_Null, 0);
    uishell_local_groups_frame(ws, window, arena, alpha_header, UI_EventKind_Null, 0);
    String8 more = push_str8f(arena, "###more_%S", uishell_sidebar_string(uishell_sidebar_reorder_node(state, alpha_id).key));
    B32 more_found = uishell_local_groups_frame(ws, window, arena, more, UI_EventKind_Press, WM_Key_LeftMouseButton);
    uishell_local_groups_frame(ws, window, arena, more, UI_EventKind_Release, WM_Key_LeftMouseButton);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    GroupsCheck(more_found && ui_any_ctx_menu_is_open(), "a hovered group header's ⋯ opens its menu");
    ui_ctx_menu_close();
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_drag_inset = 3.f; // from the header's left edge, not its title (#261)
    B32 started = uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, beta_id),
                                            uishell_local_groups_row(arena, state, str8_lit("groups-gamma")), 0);
    uishell_local_groups_drag_inset = saved_inset;
    GroupsCheck(started && str8_match(uishell_local_groups_section_of(window, beta_id), second, 0) &&
                str8_match(uishell_local_groups_prev(window, beta_id), gamma_id, 0) && uishell_local_groups_count(window, first) == 1 &&
                uishell_local_groups_pinned(window, beta_id),
                "a group's header, dragged from its edge, dropped on a group in another section moves it there, after that group, with its items");
    GroupsCheck(str8_match(uishell_local_groups_title(arena, window, second), str8_lit("Gamma, Beta"), 0),
                "the section it joined shows both groups' names");
    // Back to the first section, then out to a docking site.
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, beta_id),
                              uishell_local_groups_row(arena, state, str8_lit("groups-alpha")), 0);
    GroupsCheck(str8_match(uishell_local_groups_section_of(window, beta_id), first, 0), "and dropped back, it returns");
    // Dropped on a section's tab strip, a group joins as a tab at the gap
    // (#282): a section of its own, its View after the tab the gap follows.
    {
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      RD_PanelAddress strip = rd_panel_from_cfg(uishell_local_groups_view);
      uishell_local_groups_dock_direction = Dir2_Invalid; uishell_local_groups_dock_previous = rd_view_address_from_cfg(uishell_local_groups_view);
      B32 strip_started = uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, beta_id), str8_zero(), 1);
      uishell_local_groups_dock_direction = Dir2_Down; uishell_local_groups_dock_previous = rd_nil_view_address;
      CFG_Node *strip_view = uishell_local_groups_group_view(window, beta_id);
      String8 beta_section = uishell_local_groups_section_of(window, beta_id);
      GroupsCheck(strip_started && !str8_match(beta_section, first, 0) && uishell_local_groups_count(window, beta_section) == 1 &&
                  rd_panel_address_match(rd_panel_from_cfg(strip_view), strip) && uishell_local_groups_tab_before(strip_view) == uishell_local_groups_view &&
                  uishell_local_groups_pinned(window, beta_id),
                  "a group dropped on a section's tab strip joins as a tab at the gap, with its items");
      // Moving it back empties its section, which goes with its View.
      uishell_sidebar_local_move_group(window, beta_id, first, alpha_id);
      GroupsCheck(str8_match(uishell_local_groups_section_of(window, beta_id), first, 0) &&
                  uishell_local_groups_group_view(window, beta_id) == uishell_local_groups_view,
                  "and moved back, it returns, and the tab goes");
      // A gap after a tab that no longer exists puts it first.
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      // A previous tab that has gone.
      uishell_local_groups_dock_direction = Dir2_Invalid; uishell_local_groups_dock_previous = (RD_ViewAddress){RD_ViewOwnerKind_Window, .key = {.u64 = {0x7fffffff}}};
      uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, beta_id), str8_zero(), 1);
      uishell_local_groups_dock_direction = Dir2_Down; uishell_local_groups_dock_previous = rd_nil_view_address;
      CFG_Node *stale_view = uishell_local_groups_group_view(window, beta_id);
      GroupsCheck(!str8_match(uishell_local_groups_section_of(window, beta_id), first, 0) && rd_panel_address_match(rd_panel_from_cfg(stale_view), strip) &&
                  uishell_local_groups_tab_before(stale_view) == &cfg_nil_node,
                  "dropped after a tab that no longer exists, it goes first");
      uishell_sidebar_local_move_group(window, beta_id, first, alpha_id);
    }
    U64 sections_before = uishell_sidebar_window_locals(window)->section_count;
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    started = uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, beta_id), str8_zero(), 1);
    String8 own = push_str8_copy(arena, uishell_local_groups_section_of(window, beta_id));
    U64 sections_after = uishell_sidebar_window_locals(window)->section_count;
    GroupsCheck(started && !str8_match(own, first, 0) && sections_after == sections_before+1 && uishell_local_groups_count(window, own) == 1 &&
                str8_match(uishell_local_groups_title(arena, window, own), str8_lit("Beta"), 0) &&
                uishell_local_groups_group_view(window, beta_id) != &cfg_nil_node,
                "dropped on a docking site, a group becomes a section of its own, shown there, borrowing its name");
    GroupsCheck(str8_match(uishell_local_groups_title(arena, window, first), str8_lit("Alpha"), 0), "the section it left borrows its remaining group's name");
    uishell_local_groups_publish(state, window, arena);
    { UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window); uishell_sidebar_dock_layout(&split); }
    CFG_Node *beta_view = uishell_local_groups_group_view(window, beta_id);
    GroupsCheck(str8_match(cfg_node_child_from_string(beta_view, str8_lit("label"))->first->string, str8_lit("Beta"), 0),
                "its View's tab label follows the section's title, not the placeholder it was made with");
    CFG_Node *own_view = uishell_local_groups_group_view(window, beta_id);
    if(own_view != &cfg_nil_node) { rd_fixture_remove(own_view); }

    //- A section showing one group is that group: dragging its title onto a
    //  group in another section moves the group there, and the emptied
    //  section and its View go.
    String8 second_id = second;
    uishell_local_groups_publish(state, window, arena);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    String8 alpha_row = uishell_local_groups_row(arena, state, str8_lit("groups-alpha"));
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    UIShell_RegsScope(.window = window->id, .view = rd_view_address_from_cfg(uishell_local_groups_view2), .panel = bottom, .tab = rd_view_address_from_cfg(uishell_local_groups_view2))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    B32 dragging = rd_drag_is_active();
    for(U64 frame = 0; frame < 3; frame++)
    {
      if(frame == 2) { rd_state->drag_drop_state = RD_DragDropState_Dropping; }
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
      Vec2F32 at = uishell_workspace_lifecycle_center(ui_state, alpha_row);
      UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      ui_state->mouse = at;
      uishell_local_groups_render(window, &split);
      uishell_sidebar_drag_finish(ws);
      ui_end_build();
    }
    rd_drag_kill();
    GroupsCheck(dragging && str8_match(uishell_local_groups_section_of(window, gamma_id), first, 0) &&
                str8_match(uishell_local_groups_prev(window, gamma_id), alpha_id, 0) &&
                !uishell_sidebar_local_section(window, second_id) &&
                !uishell_local_groups_panel_has_section(bottom),
                "a one-group section's title dropped on another section's group moves its group there, and the section and its View go");
    uishell_local_groups_view2 = &cfg_nil_node;

    //- A section of several groups, dragged by its title, drops its groups
    //  between another section's groups, in order, and the section goes;
    //  dropped into a section showing one group, that becomes a list (#282).
    {
      String8 delta_id = push_str8_copy(arena, uishell_sidebar_local_new_group(window, str8_lit("Delta"))->id);
      String8 pair_id = push_str8_copy(arena, uishell_local_groups_section_of(window, delta_id));
      String8 epsilon_id = push_str8_copy(arena, uishell_sidebar_local_add_group(window, pair_id, str8_lit("Epsilon"))->id);
      uishell_local_groups_seed(window, delta_id, str8_lit("groups-delta"));
      uishell_local_groups_seed(window, epsilon_id, str8_lit("groups-epsilon"));
      bottom = rd_panel_exists(bottom) ? bottom : uishell_local_groups_add_panel(window);
      uishell_local_groups_view2 = uishell_sidebar_local_new_view(bottom, pair_id);
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      B32 pair_dragged = uishell_local_groups_drag_view(ws, window, arena, uishell_local_groups_view2, bottom,
                                                        uishell_local_groups_row(arena, state, str8_lit("groups-alpha")));
      GroupsCheck(pair_dragged && str8_match(uishell_local_groups_section_of(window, delta_id), first, 0) &&
                  str8_match(uishell_local_groups_prev(window, delta_id), alpha_id, 0) &&
                  str8_match(uishell_local_groups_prev(window, epsilon_id), delta_id, 0) &&
                  str8_match(uishell_local_groups_prev(window, gamma_id), epsilon_id, 0) && !uishell_sidebar_local_section(window, pair_id) &&
                  !uishell_local_groups_panel_has_section(bottom),
                  "a section's groups, dropped between another section's groups, join it there in order, and the section and its View go");
      // Into a section showing one group: it becomes a list of two.
      String8 zeta_group = push_str8_copy(arena, uishell_sidebar_local_new_group(window, str8_lit("Zeta"))->id);
      String8 eta_group = push_str8_copy(arena, uishell_sidebar_local_new_group(window, str8_lit("Eta"))->id);
      uishell_local_groups_seed(window, zeta_group, str8_lit("groups-zeta"));
      uishell_local_groups_seed(window, eta_group, str8_lit("groups-eta"));
      String8 zeta_id = push_str8_copy(arena, uishell_local_groups_section_of(window, zeta_group));
      String8 eta_id = push_str8_copy(arena, uishell_local_groups_section_of(window, eta_group));
      bottom = rd_panel_exists(bottom) ? bottom : uishell_local_groups_add_panel(window);
      RD_PanelAddress extra = uishell_local_groups_add_panel(window);
      uishell_local_groups_view2 = uishell_sidebar_local_new_view(bottom, zeta_id);
      CFG_Node *eta_view = uishell_sidebar_local_new_view(extra, eta_id);
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      B32 flat_dragged = uishell_local_groups_drag_view(ws, window, arena, eta_view, extra,
                                                        uishell_local_groups_row(arena, state, str8_lit("groups-zeta")));
      GroupsCheck(flat_dragged && str8_match(uishell_local_groups_section_of(window, eta_group), zeta_id, 0) &&
                  str8_match(uishell_local_groups_prev(window, eta_group), zeta_group, 0) &&
                  uishell_local_groups_count(window, zeta_id) == 2 && !uishell_sidebar_local_section(window, eta_id),
                  "a one-group section dropped into a section showing one group makes it a list of two groups");
      // A row dropped into a group shown as a card: the line shows over the
      // card, not beneath it (#282).
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_line_key = ui_key_from_stringf(ui_key_zero(), "group_drop_line_%S", gamma_id);
      uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, str8_lit("groups-delta")),
                                uishell_local_groups_row(arena, state, str8_lit("groups-gamma")), 0);
      GroupsCheck(uishell_local_groups_line_on_top, "a row over a group card shows its insertion line over the card, in the section's drop layer");
      uishell_local_groups_line_key = ui_key_zero();
      // A ghost row over Workspaces is refused there, with a reason (#282).
      // The core docks Workspaces: its View.
      CFG_Node *workspaces_view = uishell_sidebar_region_view(window, uishell_sidebar_local_key(arena, str8_lit("workspaces")));
      GroupsCheck(workspaces_view != &cfg_nil_node, "Workspaces is docked");
      CFG_Node *zeta_view = uishell_local_groups_view2;
      uishell_local_groups_view2 = workspaces_view;
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_drag(ws, window, arena, uishell_local_groups_row(arena, state, str8_lit("groups-alpha")),
                                str8_lit("###local_groups_view_1"), 0);
      UIShell_LocalPin *ghost_card = uishell_sidebar_pin_by_ghost(window, str8_lit("groups-alpha"));
      GroupsCheck(str8_match(str8(uishell_local_groups_refusal, uishell_local_groups_refusal_size), str8_lit("only workspaces go in Workspaces"), 0) &&
                  ghost_card && str8_match(ghost_card->group->id, alpha_id, 0),
                  "a ghost row over Workspaces is refused, says why, and stays where it was");
      uishell_local_groups_view2 = zeta_view;
      if(uishell_local_groups_view2 != &cfg_nil_node) { rd_fixture_remove(uishell_local_groups_view2); }
      uishell_sidebar_local_forget_section(window, zeta_id);
      uishell_local_groups_close_panel(extra);
      uishell_local_groups_view2 = &cfg_nil_node;
    }
    // Each section that remains, once.
    String8 made_ids[] = {own, first, second_id};
    for(U64 i = 0; i < ArrayCount(made_ids); i++) { uishell_sidebar_local_forget_section(window, made_ids[i]); }
    uishell_local_groups_close_panel(top);
    uishell_local_groups_close_panel(bottom);
    uishell_sidebar_manual_sizing(window, 0);
    uishell_local_groups_view = uishell_local_groups_view2 = &cfg_nil_node;
    ui_select_state(saved_ui); ui_state_release(test);
  }

  //- Sections… → New section: an empty section of its own at the sidebar's
  //  end, selected, its name field open.
  {
    RD_PanelAddress filler = uishell_local_groups_add_panel(window);
    CFG_Node *view = uishell_sidebar_new_section(state, window);
    String8 key = cfg_node_child_from_string(view, str8_lit("section"))->first->string;
    UIShell_LocalSection *made_section = uishell_sidebar_local_section(window, uishell_sidebar_local_key_id(key));
    RD_PanelAddress made_panel = rd_panel_from_cfg(view);
    RD_Arrangement *sidebar = rd_arrangement_live(filler.owner);
    GroupsCheck(made_panel.id == sidebar->root->last->id && made_section &&
                rd_view_address_match(sidebar->root->last->selected, rd_view_address_from_cfg(view)) &&
                uishell_sidebar_local_renaming(state, uishell_sidebar_section_handle(made_section)),
                "Sections…'s New section makes a section of its own at the sidebar's end, with its name field open");
    state->rename_node = 0;
    if(made_section) { uishell_sidebar_local_forget_section(window, push_str8_copy(arena, made_section->id)); }
    uishell_local_groups_close_panel(made_panel);
    uishell_local_groups_close_panel(filler);
  }

  //- A sidebar panel's header holds all its Views (sidebar-headers.md): the
  //  others sit beside the selected title in tab order; a click selects one,
  //  opening it; a tab drop lands in the gap under the pointer; too narrow,
  //  the rest go behind "+N".
  {
    UI_State *saved_ui = ui_state, *test = ui_state_alloc();
    ui_select_state(test);
    RD_PanelAddress panel = uishell_local_groups_add_panel(window);
    RD_PanelAddress elsewhere = uishell_local_groups_add_panel(window);
    char *names[] = {"North", "South", "West", "East"};
    CFG_Node *views[4];
    for(U64 i = 0; i < ArrayCount(views); i++)
    {
      UIShell_LocalGroup *group = uishell_sidebar_local_new_group(window, str8_cstring(names[i]));
      views[i] = uishell_sidebar_local_new_view(i < 3 ? panel : elsewhere, push_str8_copy(arena, group->section->id));
    }
    // South shows; North sits before it, West after.
    uishell_sidebar_select_view(views[1]);
    uishell_sidebar_section_set_collapsed(views[1], 1);
    uishell_local_groups_publish(state, window, arena);
    CFG_Node *saved_view = uishell_local_groups_view;
    uishell_local_groups_view = views[1];
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    // Every entry, the selected title among them, is the renderer's.
    String8 north = uishell_sidebar_header_entry_name(arena, views[0]);
    String8 west = uishell_sidebar_header_entry_name(arena, views[2]);
    String8 south = uishell_sidebar_header_entry_name(arena, views[1]);
    UI_Box *north_box = uishell_local_groups_box(north), *west_box = uishell_local_groups_box(west);
    UI_Box *south_box = uishell_local_groups_box(south);
    GroupsCheck(!ui_box_is_nil(north_box) && !ui_box_is_nil(west_box) && !ui_box_is_nil(south_box) &&
                north_box->rect.x1 <= south_box->rect.x0 && south_box->rect.x1 <= west_box->rect.x0,
                "a panel's other Views sit beside its selected title, in tab order");
    // Collapsed, the count sits in the selected entry, after its title and
    // before the next entry.
    {
      UI_Box *count_box = &ui_nil_box;
      for(UI_Box *b = south_box; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, south_box).next)
      {
        String8 shown = ui_box_display_string(b);
        B32 number = (b != south_box && shown.size > 0);
        for(U64 c = 0; c < shown.size; c++) { number &= (shown.str[c] >= '0' && shown.str[c] <= '9'); }
        if(number) { count_box = b; }
      }
      UI_Box *label = uishell_local_groups_label_box(south_box);
      GroupsCheck(!ui_box_is_nil(count_box) && !ui_box_is_nil(label) && count_box->rect.x0 >= label->rect.x0 &&
                  count_box->rect.x1 <= west_box->rect.x0 && dim_2f32(count_box->rect).x > 0,
                  "collapsed, the section's count sits beside its selected title, before the entries after it");
    }
    UIShell_CmdNode *before = rd_state->cmds[0].last;
    uishell_local_groups_click(ws, window, arena, north, WM_Key_LeftMouseButton);
    B32 selects = 0;
    for(UIShell_CmdNode *c = before ? before->next : rd_state->cmds[0].first; c; c = c->next)
    { selects |= str8_match(c->cmd.name, str8_lit("focus_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(views[0])); }
    GroupsCheck(selects && !uishell_sidebar_section_collapsed(views[0]),
                "clicking a compact title selects its View, opening a collapsed section");
    // A right click on a compact title shows that View and opens its
    // section's menu, built by its header once it's selected.
    before = rd_state->cmds[0].last;
    uishell_local_groups_click(ws, window, arena, north, WM_Key_RightMouseButton);
    selects = 0;
    for(UIShell_CmdNode *c = before ? before->next : rd_state->cmds[0].first; c; c = c->next)
    { selects |= str8_match(c->cmd.name, str8_lit("focus_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(views[0])); }
    B32 menu_open = ui_any_ctx_menu_is_open();
    uishell_sidebar_select_view(views[0]);
    uishell_local_groups_view = views[0];
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    GroupsCheck(selects && menu_open && !ui_box_is_nil(uishell_sidebar_reorder_box(ui_state->ctx_menu_root, str8_lit("Rename…"))),
                "right-clicking a compact title shows its View and opens its section's menu");
    ui_ctx_menu_close();
    uishell_sidebar_select_view(views[1]);
    uishell_local_groups_view = views[1];
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    north_box = uishell_local_groups_box(north);
    south_box = uishell_local_groups_box(south);
    // East, from another panel, dropped on the gap between North and South.
    UIShell_RegsScope(.window = window->id, .panel = elsewhere, .view = rd_view_address_from_cfg(views[3]), .tab = rd_view_address_from_cfg(views[3]))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    Vec2F32 gap = v2f32((north_box->rect.x1 + south_box->rect.x0)*0.5f, center_2f32(south_box->rect).y);
    before = rd_state->cmds[0].last;
    for(U64 frame = 0; frame < 2; frame++)
    {
      if(frame == 1) { rd_state->drag_drop_state = RD_DragDropState_Dropping; }
      UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(arena, window);
      UI_IconInfo icons = ws->ui->icon_info; UI_AnimationInfo animation = {0}; UI_EventList events = {0};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      ui_state->mouse = gap;
      // The shell's tab drop site over the header row has the pointer.
      ui_state->drop_hot_box_key = rd_panel_catchall_drop_site_key(panel);
      uishell_local_groups_render(window, &split);
      ui_end_build();
    }
    rd_drag_kill();
    B32 moved = 0;
    for(UIShell_CmdNode *c = before ? before->next : rd_state->cmds[0].first; c; c = c->next)
    {
      moved |= str8_match(c->cmd.name, str8_lit("move_view"), 0) && rd_view_address_match(c->cmd.regs->view, rd_view_address_from_cfg(views[3])) &&
        rd_panel_address_match(c->cmd.regs->dst_panel, panel) && rd_view_address_match(c->cmd.regs->prev_tab, rd_view_address_from_cfg(views[0]));
    }
    GroupsCheck(moved, "a View dropped on the header row goes in the gap under the pointer");
    // Narrow, the entries that don't fit are hidden: the first ones and
    // the selected one stay. The header's own "+N" chip counts what the
    // renderer hid, in the place it left; the renderer draws none of its own.
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    String8 more = push_str8f(arena, "###header_more_%I64u", panel.id);
    B32 roomy = ui_box_is_nil(uishell_local_groups_box(more));
    CFG_NodePtrList listed = uishell_sidebar_panel_tabs(arena, panel);
    uishell_local_groups_narrow = 205.f;
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
    // What shows is the selected entry and a prefix of the others.
    U64 hidden_count = 0, shown_count = 0;
    B32 prefix = 1, gone = 0;
    for(CFG_NodePtrNode *v = listed.first; v; v = v->next)
    {
      B32 shown = !ui_box_is_nil(uishell_local_groups_box(uishell_sidebar_header_entry_name(arena, v->v)));
      if(v->v == views[1]) { prefix &= shown; continue; }
      if(shown) { shown_count += 1; prefix &= !gone; } else { hidden_count += 1; gone = 1; }
    }
    UI_Box *more_box = uishell_local_groups_box(more);
    // One chip: the header's. The renderer's would read "+N" too.
    U64 chips = 0;
    for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
    {
      String8 shown = ui_box_display_string(b);
      chips += (shown.size > 1 && shown.str[0] == '+' && shown.str[1] >= '0' && shown.str[1] <= '9');
    }
    GroupsCheck(roomy && !ui_box_is_nil(more_box) && hidden_count > 0 && shown_count > 0 && prefix &&
                str8_match(ui_box_display_string(more_box), push_str8f(arena, "+%I64u", hidden_count), 0) &&
                chips == 1,
                "too narrow, the titles that don't fit are hidden, the first ones and the selected one stay, and one +N chip counts them");
    // The chip's menu lists the hidden Views; choosing one selects it.
    CFG_Node *last_hidden = &cfg_nil_node;
    for(CFG_NodePtrNode *v = listed.first; v; v = v->next)
    { if(v->v != views[1] && ui_box_is_nil(uishell_local_groups_box(uishell_sidebar_header_entry_name(arena, v->v)))) { last_hidden = v->v; } }
    uishell_local_groups_click(ws, window, arena, more, WM_Key_LeftMouseButton);
    B32 more_menu = ui_any_ctx_menu_is_open();
    before = rd_state->cmds[0].last;
    String8 choice = push_str8f(arena, "###more_%I64x", rd_view_ui_key(rd_view_address_from_cfg(last_hidden)).u64[0]);
    B32 chose = uishell_local_groups_click(ws, window, arena, choice, WM_Key_LeftMouseButton);
    selects = 0;
    for(UIShell_CmdNode *c = before ? before->next : rd_state->cmds[0].first; c; c = c->next)
    { selects |= str8_match(c->cmd.name, str8_lit("focus_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(last_hidden)); }
    GroupsCheck(more_menu && chose && selects && !ui_any_ctx_menu_is_open(), "the +N chip's menu lists the hidden Views, and choosing one selects it");
    // At any width, the list (and its chip) ends before the header's parts
    // after it, and those end inside the header: the room left for the
    // list is what they take.
    {
      String8 south_key = cfg_node_child_from_string(views[1], str8_lit("section"))->first->string;
      String8 toggle = push_str8f(arena, "###section_toggle_%S", south_key);
      String8 controls = push_str8f(arena, "###controls_%S", south_key);
      F32 widths[] = {160.f, 185.f, 205.f, 260.f, 320.f};
      B32 fits = 1;
      for EachElement(w, widths)
      {
        uishell_local_groups_narrow = widths[w];
        uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
        uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
        UI_Box *toggle_box = uishell_local_groups_box(toggle);
        UI_Box *controls_box = uishell_local_groups_box(controls);
        UI_Box *chip = uishell_local_groups_box(more);
        // The list's end: its chip, or else its last shown entry.
        F32 list_x1 = ui_box_is_nil(chip) ? 0 : chip->rect.x1;
        for(CFG_NodePtrNode *v = listed.first; v; v = v->next)
        {
          UI_Box *entry = uishell_local_groups_box(uishell_sidebar_header_entry_name(arena, v->v));
          if(!ui_box_is_nil(entry)) { list_x1 = Max(list_x1, entry->rect.x1); }
        }
        F32 after_x0 = ui_box_is_nil(controls_box) ? toggle_box->rect.x0 : controls_box->rect.x0;
        // The row's last part, after ×.
        F32 row_x1 = toggle_box->parent->last->rect.x1;
        // Crowded, the list takes all the room: only the chip's centring
        // in its slot is left between them.
        B32 ok = !ui_box_is_nil(toggle_box) && list_x1 <= after_x0 + 0.5f && row_x1 <= widths[w] + 0.5f &&
          (ui_box_is_nil(chip) || after_x0 - list_x1 < 6.f);
        if(!ok) { fprintf(stderr, "  at %.0f: list ends at %.1f, the parts after it start at %.1f, the row ends at %.1f\n", widths[w], list_x1, after_x0, row_x1); }
        fits &= ok;
      }
      GroupsCheck(fits, "at every width the header's list ends before its controls, +, disclosure and ×, they stay inside the header, and a crowded list takes all the room left");
      uishell_local_groups_narrow = 205.f;
    }
    uishell_local_groups_narrow = 0;
    // Renaming a section of several Views: its title's place in the list
    // goes to the name field, the other entries stay, and Enter applies.
    {
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      String8 south_id = push_str8_copy(arena, uishell_sidebar_local_key_id(cfg_node_child_from_string(views[1], str8_lit("section"))->first->string));
      UIShell_LocalSection *south_section = uishell_sidebar_local_section(window, south_id);
      String8 south_name = south_section ? push_str8_copy(arena, uishell_sidebar_local_title(arena, south_section)) : str8_zero();
      uishell_local_groups_double_click(ws, window, arena, south);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      UI_Box *entry = uishell_local_groups_box(south);
      UI_Box *field_box = uishell_sidebar_reorder_box(ui_state->root, south_name);
      UI_Box *north_now = uishell_local_groups_box(north), *west_now = uishell_local_groups_box(west);
      GroupsCheck(south_section && uishell_sidebar_local_renaming(state, uishell_sidebar_section_handle(south_section)) &&
                  uishell_local_groups_in(field_box, entry) && ui_box_is_nil(uishell_local_groups_label_box(entry)) &&
                  !ui_box_is_nil(north_now) && !ui_box_is_nil(west_now) &&
                  north_now->rect.x1 <= entry->rect.x0 && entry->rect.x1 <= west_now->rect.x0 && !uishell_sidebar_section_collapsed(views[1]),
                  "double-clicking the selected title of a section of several Views puts the name field in its place, between the others");
      uishell_local_groups_type(ws, window, arena, state, "Southern");
      uishell_local_groups_publish(state, window, arena);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      uishell_local_groups_frame(ws, window, arena, str8_zero(), UI_EventKind_Null, 0);
      GroupsCheck(state->rename_node == 0 && str8_match(uishell_local_groups_label_text(uishell_local_groups_box(south)), str8_lit("SOUTHERN"), 0),
                  "Enter names the section, and its title shows in the list again");
    }
    // Collapse is the section's: clicking the selected title stores it as
    // the panel's Presentation State, and no View keeps its own.
    uishell_local_groups_click(ws, window, arena, south, WM_Key_LeftMouseButton);
    GroupsCheck(rd_panel_flag(panel, str8_lit("section_collapsed")) && uishell_sidebar_section_collapsed(views[2]),
                "collapsing stores it on the section's panel, so every View in it shows collapsed");
    uishell_sidebar_section_set_collapsed(views[1], 0);
    // × closes the whole section: every View in it.
    uishell_local_groups_hover(ws, window, arena, center_2f32(south_box->rect), 2);
    before = rd_state->cmds[0].last;
    uishell_local_groups_click(ws, window, arena, str8_lit("###section_close"), WM_Key_LeftMouseButton);
    U64 closes = 0;
    for(UIShell_CmdNode *c = before ? before->next : rd_state->cmds[0].first; c; c = c->next)
    { for(U64 i = 0; i < 3; i++) { closes += str8_match(c->cmd.name, str8_lit("close_tab"), 0) && rd_view_address_match(c->cmd.regs->tab, rd_view_address_from_cfg(views[i])); } }
    GroupsCheck(closes == 3, "the section's × closes every View in it");
    // The grip drags the whole section: dropped on East's header after East,
    // its three Views join as four, in order.
    UIShell_RegsScope(.window = window->id, .panel = panel, .view = rd_view_address_from_cfg(views[1]), .tab = rd_view_address_from_cfg(views[1]))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    rd_state->drag_drop_commit = uishell_sidebar_section_drop_commit;
    GroupsCheck(str8_match(uishell_sidebar_section_drag_refusal(window), str8_lit("a section of several tabs can't join a list"), 0) &&
                !uishell_sidebar_section_drag_section(window),
                "a section of several tabs, dragged by its grip, can't join a list, and says why (#282)");
    rd_panel_drag_drop(elsewhere, Dir2_Invalid, rd_view_address_from_cfg(views[3]));
    rd_drag_kill();
    uishell_sidebar_section_drop_apply(ws);
    CFG_NodePtrList order = uishell_sidebar_panel_tabs(arena, elsewhere);
    GroupsCheck(order.count == 4 && order.first->v == views[3] && order.first->next->v == views[0] &&
                order.first->next->next->v == views[1] && order.last->v == views[2],
                "a whole section dropped on a header joins it in order at the gap: three Views and one make four");
    GroupsCheck(!rd_panel_exists(panel), "the panel a whole section left is closed by the drop");
    // At an edge, they make the new panel there together.
    UIShell_RegsScope(.window = window->id, .panel = elsewhere, .view = rd_view_address_from_cfg(views[3]), .tab = rd_view_address_from_cfg(views[3]))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    rd_state->drag_drop_commit = uishell_sidebar_section_drop_commit;
    RD_PanelAddress third = uishell_local_groups_add_panel(window);
    CFG_Node *held = rd_fixture_view(third, str8_lit("sidebar_section"), str8_zero(), 1);
    rd_panel_drag_drop(third, Dir2_Down, rd_nil_view_address);
    rd_drag_kill();
    uishell_sidebar_section_drop_apply(ws);
    RD_PanelAddress moved_panel = rd_panel_from_cfg(views[3]);
    B32 together = !rd_panel_address_match(moved_panel, elsewhere) && !rd_panel_address_match(moved_panel, third);
    for(U64 i = 0; i < 3; i++) { together &= rd_panel_address_match(rd_panel_from_cfg(views[i]), moved_panel); }
    GroupsCheck(together && !rd_panel_exists(elsewhere),
                "a whole section dropped at an edge makes the new panel there with all its Views, closing the one it left");
    // A section of data (not one of yours) can't join a list either.
    UIShell_RegsScope(.window = window->id, .panel = third, .view = rd_view_address_from_cfg(held), .tab = rd_view_address_from_cfg(held))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    GroupsCheck(str8_match(uishell_sidebar_section_drag_refusal(window), str8_lit("this section's rows stay in it"), 0),
                "a section of data, dragged, can't join a list, and says why (#282)");
    rd_drag_kill();
    // A source released before the drop is applied moves nothing.
    RD_PanelAddress brief = uishell_local_groups_add_panel(window);
    CFG_Node *brief_view = rd_fixture_view(brief, str8_lit("sidebar_section"), str8_zero(), 1);
    UIShell_RegsScope(.window = window->id, .panel = brief, .view = rd_view_address_from_cfg(brief_view), .tab = rd_view_address_from_cfg(brief_view))
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    rd_state->drag_drop_commit = uishell_sidebar_section_drop_commit;
    rd_panel_drag_drop(third, Dir2_Invalid, rd_view_address_from_cfg(held));
    rd_drag_kill();
    uishell_local_groups_close_panel(brief);
    uishell_sidebar_section_drop_apply(ws);
    U64 third_tabs = uishell_sidebar_panel_tabs(arena, third).count;
    GroupsCheck(third_tabs == 1 && !ws->sidebar->section_drop, "a section drop whose source was released moves nothing");
    rd_fixture_remove(held);
    RD_PanelAddress made_panels[] = {panel, elsewhere, moved_panel, third};
    uishell_local_groups_view = saved_view;
    for(U64 i = 0; i < ArrayCount(views); i++)
    {
      String8 made = push_str8_copy(arena, uishell_sidebar_local_key_id(cfg_node_child_from_string(views[i], str8_lit("section"))->first->string));
      uishell_sidebar_local_forget_section(window, made);
    }
    for(U64 i = 0; i < ArrayCount(made_panels); i++) { uishell_local_groups_close_panel(made_panels[i]); }
    ui_select_state(saved_ui); ui_state_release(test);
  }

  //- Collapsed sections give their space back in any layout, without
  //  touching saved sizes: a collapsed leaf keeps its header, a side-by-side
  //  row shrinks only once all of it is collapsed.
  {
    // Its own config, selected while in use: arrangements name their nodes by
    // ID, looked up in the selected config.
    CFG_State *cfg = cfg_state_alloc(), *saved_cfg = rd_state->cfg;
    CFG_Ctx *saved_ctx = cfg_ctx;
    cfg_ctx_select(cfg_state_ctx(cfg));
    rd_state->cfg = cfg;
    // A window in the config's tree, so its sections' addresses resolve.
    CFG_Node *owner = cfg_node_new(cfg, cfg_node_new(cfg, cfg_node_root(), str8_lit("user")), str8_lit("window"));
    cfg_node_new(cfg, owner, str8_lit("sidebar_layout_sized"));
    // Saved shares needn't sum to one (these sum to two); sizes still fill
    // exactly the space there is: a leaf, a row of two, a leaf.
    RD_Arrangement *sidebar = rd_arrangement_alloc(arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, owner));
    RD_PanelID leaves[4] = {0};
    leaves[0] = rd_arrangement_add(sidebar, 0, 0.5f);
    RD_PanelID row = rd_arrangement_add(sidebar, sidebar->root->id, 0.5f);
    leaves[3] = rd_arrangement_add(sidebar, sidebar->root->id, 1.f);
    for(U64 k = 0; k < 2; k++) { leaves[1+k] = rd_arrangement_add(sidebar, row, 0.5f); }
    CFG_Node *section_views[4] = {0};
    for(U64 i = 0; i < 4; i++)
    {
      CFG_Node *view = cfg_node_new(cfg, rd_view_namespace(owner, RD_ViewOwnerKind_Dashboard), str8_lit("sidebar_section"));
      cfg_node_new(cfg, cfg_node_new(cfg, view, str8_lit("section")), push_str8f(arena, "test_%I64u", i));
      rd_arrangement_move_tab(sidebar, rd_view_address_from_cfg(view), leaves[i], rd_nil_view_address);
      section_views[i] = view;
    }
    rd_arrangement_set(sidebar);
    for(U64 i = 0; i < 2; i++) { uishell_sidebar_section_set_collapsed(section_views[i], 1); }
    UIShell_ControlledSplit owner_split = {.owner_cfg = owner};
    Rng2F32 rect = r2f32p(0, 0, 300, 600);
    F32 header = 0, collapsed_h = 0;
    for(U32 pass = 0; pass < 3; pass++)
    {
      if(pass == 1) { uishell_sidebar_section_set_collapsed(section_views[2], 1); }
      if(pass == 2) { uishell_sidebar_section_set_collapsed(section_views[3], 1); }
      UIShell_WorkspaceMount mount = uishell_workspace_mount_from_sidebar(arena, owner);
      F32 row_h = 0, last_h = 0;
      UI_FontSize(11)
      {
        uishell_sidebar_size_panels(&owner_split, &mount, rect);
        header = floor_f32(ui_top_font_size()*2.2f);
        uishell_sidebar_panel_collapsed(mount.panel_tree.root->first, header, &collapsed_h);
        uishell_sidebar_panel_collapsed(mount.panel_tree.root->first->next, header, &row_h);
        uishell_sidebar_panel_collapsed(mount.panel_tree.root->last, header, &last_h);
      }
      RD_PanelNode *a = mount.panel_tree.root->first, *r = a->next, *d = r->next;
      F32 sum = a->pct_of_parent + r->pct_of_parent + d->pct_of_parent;
      if(pass == 0)
      {
        GroupsCheck(abs_f32(a->pct_of_parent*600.f - collapsed_h) < 1.f && abs_f32(sum-1.f) < .001f &&
                    abs_f32(d->pct_of_parent - 0.5f) < .001f,
                    "a collapsed section shrinks to its header and gives the rest to the next open one below");
      }
      else if(pass == 1)
      {
        GroupsCheck(abs_f32(r->pct_of_parent*600.f - row_h) < 1.f && abs_f32(sum-1.f) < .001f &&
                    abs_f32(d->pct_of_parent*600.f - (600.f-collapsed_h-row_h)) < 1.f,
                    "a side-by-side row shrinks once all of it is collapsed");
      }
      else
      {
        GroupsCheck(abs_f32(a->pct_of_parent*600.f - collapsed_h) < 1.f && abs_f32(r->pct_of_parent*600.f - row_h) < 1.f &&
                    abs_f32(sum-1.f) < .001f && d->pct_of_parent*600.f > last_h,
                    "once all are collapsed, the last takes what's left");
      }
    }
    RD_Arrangement *kept = rd_arrangement_live(sidebar->owner);
    GroupsCheck(kept->root->first->weight == 0.5f && rd_arrangement_panel_from_id(kept, row)->weight == 0.5f && kept->root->last->weight == 1.f,
                "collapsing never rewrites the sizes saved by hand");
    rd_state->cfg = saved_cfg;
    cfg_ctx_select(saved_ctx);
    cfg_state_release(cfg);
  }

  if(made != &cfg_nil_node) { UIShell_RegsScope(.window = window->id, .cfg = made->id) { uishell_dispatch_window_command(str8_lit("close_workspace")); } }
  uishell_local_groups_publish(state, window, arena);

  //- The leftover section, standing aside for Workspaces, takes no share of
  //  the sidebar, sized by content or by hand: collapsed away, its share
  //  would pad Workspaces with space no boundary can take back.
  {
    UIShell_ControlledSplit owner_split = uishell_root_controlled_split_from_window(arena, window);
    B32 had_sized = cfg_node_child_from_string(window, str8_lit("sidebar_layout_sized")) != &cfg_nil_node;
    B32 seen = 0, none = 1, filled = 1;
    for(U32 by_hand = 0; by_hand < 2; by_hand++)
    {
      if(by_hand && !had_sized) { cfg_node_new(rd_state->cfg, window, str8_lit("sidebar_layout_sized")); }
      UIShell_WorkspaceMount mount = uishell_workspace_mount_from_sidebar(arena, window);
      UI_FontSize(11) { uishell_sidebar_size_panels_saved(&owner_split, &mount, r2f32p(0, 0, 300, 600)); }
      F32 shown = 0;
      for(RD_PanelNode *panel = mount.panel_tree.root->first; panel != &rd_nil_panel_node; panel = panel->next)
      {
        if(panel->tabs.count != 0 && uishell_sidebar_panel_absent(panel)) { seen = 1; none &= panel->pct_of_parent == 0; }
        else { shown += panel->pct_of_parent; }
      }
      filled &= abs_f32(shown-1.f) < .001f;
    }
    if(!had_sized) { cfg_node_release(rd_state->cfg, cfg_node_child_from_string(window, str8_lit("sidebar_layout_sized"))); }
    GroupsCheck(seen && none && filled, "the leftover section, standing aside, takes no share of the sidebar");
  }

  fprintf(stderr, "Local groups diagnostics: %s (borrowed titles, rename, second group, new workspace here, delete group, delete section, default kept, rename in place, Esc, section menu, new group renamed in its header, group menu, make footers, header click, count, rename and ⋯, group drag between sections from the header edge, group to a docking site, one-group section title drag, default group stays, View label follows, New section, header holds its panel's Views through the tab list renderer, collapsed count beside the title, one +N chip for the hidden, +N menu selects, list ends before the header controls, rename among several, right click on a tab, section collapse, × and drag, collapse gives space back, hidden leftover takes no space)\n",
          ok ? "passed" : "FAILED");
  scratch_end(scratch);
  return ok;
}

#undef GroupsCheck
