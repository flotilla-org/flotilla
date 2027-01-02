// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- The Placement Tree's annotations (#564; docs/protocol/automation-endpoint.md).
// The UI toolkit keeps an annotation on a box and walks them after layout
// (ui_annotated_nodes_from_root); what each annotated box is, said here, is
// a record on the build arena: its kind, the parts Rust makes its
// Automation ID from, its name and props. uishell_automation_observe fills
// in each one's place from the walk and hands them on. Boxes are annotated
// only on frames that build for a client wanting the tree
// (uishell_placement_annotating); on every other frame each helper returns
// at once.

// Whether this frame's build annotates its boxes: a client wanted the
// Placement Tree when it began.
global B32 uishell_placement_annotating;

internal WheelhouseIngressText
uishell_placement_text(String8 text)
{
  return (WheelhouseIngressText){text.str, text.size};
}

// Text kept on the build arena, so it holds until the walk at the frame's end.
internal WheelhouseIngressText
uishell_placement_copy(String8 text)
{
  return uishell_placement_text(push_str8_copy(ui_build_arena(), text));
}

// A node of `kind` named by `owner` and `id`, on the build arena; its ID is
// durable.
internal WheelhouseIngressPlacementNode *
uishell_placement_node(U32 kind, U32 owner, UIShell_WorkspaceId id)
{
  WheelhouseIngressPlacementNode *node = push_array(ui_build_arena(), WheelhouseIngressPlacementNode, 1);
  node->kind = kind;
  node->id.view.owner = owner;
  MemoryCopy(node->id.view.id, id.v, sizeof(node->id.view.id));
  return node;
}

// The node's props, made on first use: its ID durable or not.
internal WheelhouseIngressPlacementProps *
uishell_placement_props(WheelhouseIngressPlacementNode *node, B32 durable)
{
  WheelhouseIngressPlacementProps *props = (WheelhouseIngressPlacementProps *)node->props;
  if(props == 0)
  {
    props = push_array(ui_build_arena(), WheelhouseIngressPlacementProps, 1);
    node->props = props;
  }
  props->durable = !!durable;
  return props;
}

internal void
uishell_placement_annotate(UI_Box *box, WheelhouseIngressPlacementNode *node, UI_AnnotationFlags flags)
{
  if(ui_box_is_nil(box)) { return; }
  UI_Annotation annotation = {node->kind, flags, node};
  ui_box_equip_annotation(box, &annotation);
}

internal UIShell_WindowId
uishell_placement_window_id(RD_WindowState *ws)
{
  return uishell_window_id_from_cfg(cfg_node_from_id(ws->cfg_id));
}

internal void
uishell_placement_annotate_window(UI_Box *box, RD_WindowState *ws)
{
  if(!uishell_placement_annotating) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_WINDOW, 0, uishell_placement_window_id(ws));
  WheelhouseIngressPlacementProps *props = uishell_placement_props(node, 1);
  // The UI lays out in points times the layout scale; the tree is in points.
  F32 layout = wm_window_facts(ws->os)->layout_scale;
  layout = layout > 0 ? layout : 1.f;
  Rng2F32 screen = wm_window_facts(ws->os)->window_rect;
  props->has_screen = 1;
  props->screen_x = screen.x0/layout;
  props->screen_y = screen.y0/layout;
  props->scale = layout*wm_window_facts(ws->os)->backing_scale;
  // Made afresh, not rd_state->last_window_title: that is on a frame arena
  // a nested frame (Windows paints inside its message pump) may have cleared.
  node->name = uishell_placement_text(rd_push_window_title(ui_build_arena()));
  uishell_placement_annotate(box, node, wm_window_facts(ws->os)->focused ? UI_AnnotationFlag_Active : 0);
}

// A workspace; with UI_AnnotationFlag_Hidden, one built only for its
// preview, so nothing under it is placed, though an image of it walks it
// (ui_annotated_nodes_from_subtree).
internal void
uishell_placement_annotate_workspace(UI_Box *box, CFG_Node *workspace, UI_AnnotationFlags flags)
{
  if(!uishell_placement_annotating || workspace == &cfg_nil_node) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_WORKSPACE, 0, uishell_workspace_id_from_cfg(workspace));
  node->name = uishell_placement_copy(cfg_node_child_from_string(workspace, str8_lit("label"))->first->string);
  uishell_placement_annotate(box, node, flags);
}

// A panel, or its tab strip, by its owner as an Automation ID names it: a
// workspace's, or a window's sidebar's. A View Dock's panels have no IDs.
internal void
uishell_placement_annotate_panel_part(UI_Box *box, U32 kind, RD_PanelAddress panel, UI_AnnotationFlags flags)
{
  if(!uishell_placement_annotating) { return; }
  U32 owner = (panel.owner.kind == RD_PanelOwnerKind_Workspace ? WHEELHOUSE_AUTOMATION_OWNER_WORKSPACE :
               panel.owner.kind == RD_PanelOwnerKind_Sidebar ? WHEELHOUSE_AUTOMATION_OWNER_WINDOW : WHEELHOUSE_AUTOMATION_OWNER_NONE);
  if(owner == WHEELHOUSE_AUTOMATION_OWNER_NONE) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(kind, owner, panel.owner.id);
  // Its key: the word its provider's document named it by, else its number.
  RD_ArrangementPanel *p = rd_arrangement_panel_from_id(rd_arrangement_live(panel.owner), panel.id);
  if(p != &rd_nil_arrangement_panel && p->doc_id.size) { node->id.view.key = uishell_placement_copy(p->doc_id); }
  node->id.number = panel.id;
  uishell_placement_annotate(box, node, flags);
}

internal void
uishell_placement_annotate_panel(UI_Box *box, RD_PanelAddress panel, UI_AnnotationFlags flags)
{
  uishell_placement_annotate_panel_part(box, WHEELHOUSE_PLACEMENT_PANEL, panel, flags);
}

internal void
uishell_placement_annotate_tab_strip(UI_Box *box, RD_PanelAddress panel)
{
  uishell_placement_annotate_panel_part(box, WHEELHOUSE_PLACEMENT_TAB_STRIP, panel, 0);
}

internal B32 uishell_automation_terminal_text(void);

// A Renderer not named here is never sensitive.
internal UI_BoxFlags
uishell_placement_content(String8 renderer)
{
  if(str8_match(renderer, str8_lit("terminal"), 0) || str8_match(renderer, str8_lit("terminal_fixture"), 0))
  { return UI_BoxFlag_TerminalContent; }
  if(str8_match(renderer, str8_lit("jackstay"), 0) || str8_match(renderer, str8_lit("web"), 0))
  { return UI_BoxFlag_ForeignContent; }
  return 0;
}

// What an image may read: `automation_terminal_text: screen` gives it
// terminals' screens. Nothing gives it another process's pixels.
typedef enum UIShell_Access
{
  UIShell_Access_Placeholders,
  UIShell_Access_Screens,
} UIShell_Access;

internal UIShell_Access
uishell_access(void)
{
  return uishell_automation_terminal_text() ? UIShell_Access_Screens : UIShell_Access_Placeholders;
}

// The Placement Tree's `sensitive` state and the capture walk both ask
// this, so they can't disagree.
internal B32
uishell_sensitive(UI_BoxFlags content, UIShell_Access access)
{
  if(content & UI_BoxFlag_ForeignContent) { return 1; }
  return (content & UI_BoxFlag_TerminalContent) && access != UIShell_Access_Screens;
}

// A terminal View's size once drawn (uishell_views.c, after this file).
internal B32 uishell_terminal_view_size(RD_ViewState *vs, U32 *cols, U32 *rows);

internal void
uishell_placement_placeholder(WheelhouseIngressPlacementProps *props, RD_ViewAddress view, CFG_Node *cfg)
{
  Arena *arena = ui_build_arena();
  String8 name = rd_view_label_from_cfg(cfg);
  if(name.size == 0) { name = cfg_node_child_from_string(cfg, str8_lit("cwd"))->first->string; }
  String8 label = name.size ? push_str8f(arena, "%S \xc2\xb7 %S", cfg->string, name) : push_str8_copy(arena, cfg->string);
  RD_ViewState *vs = rd_view_state_from_view(view);
  U32 cols = 0, rows = 0;
  if(str8_match(cfg->string, str8_lit("terminal"), 0) && uishell_terminal_view_size(vs, &cols, &rows))
  { label = push_str8f(arena, "%S \xc2\xb7 %u\xc3\x97%u", label, cols, rows); }
  props->placeholder = uishell_placement_text(label);
  props->placeholder_color = u32_from_rgba(ui_color_from_name(str8_lit("background")));
}

// Also for a View no node places (floating, dragged, unaddressable).
internal void
uishell_placement_mark_content(UI_Box *box, CFG_Node *view)
{
  if(!ui_box_is_nil(box) && view != &cfg_nil_node) { box->flags |= uishell_placement_content(view->string); }
}

// A View, `@previous` included; one on a transient host isn't durable, and
// one its address can't name (a Dashboard's) isn't placed.
internal void
uishell_placement_annotate_view(UI_Box *box, RD_ViewAddress view, UI_AnnotationFlags flags)
{
  if(!uishell_placement_annotating) { return; }
  U32 owner = (view.owner == RD_ViewOwnerKind_Workspace ? WHEELHOUSE_AUTOMATION_OWNER_WORKSPACE :
               view.owner == RD_ViewOwnerKind_Window ? WHEELHOUSE_AUTOMATION_OWNER_WINDOW : WHEELHOUSE_AUTOMATION_OWNER_NONE);
  CFG_Node *cfg = rd_cfg_from_view(view);
  uishell_placement_mark_content(box, cfg);
  if(owner == WHEELHOUSE_AUTOMATION_OWNER_NONE || cfg == &cfg_nil_node) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_VIEW, owner, view.id);
  node->id.view.key = uishell_placement_copy(rd_view_key_from_cfg(cfg, 0));
  node->id.view.previous = (view.instance == RD_ViewInstance_Previous);
  WheelhouseIngressPlacementProps *props = uishell_placement_props(node, !uishell_workspace_id_is_zero(view.id));
  if(uishell_sensitive(box->flags, uishell_access()))
  {
    flags |= UI_AnnotationFlag_Sensitive;
    uishell_placement_placeholder(props, view, cfg);
  }
  uishell_placement_annotate(box, node, flags);
}

// A tab in a panel's tab strip, standing for its View: its ID is the View's
// with `/tab`, so a View one can't name has none. label is kept, not copied:
// it must last the build (the build arena).
internal void
uishell_placement_annotate_tab(UI_Box *box, RD_ViewAddress view, String8 label, B32 selected)
{
  if(!uishell_placement_annotating) { return; }
  U32 owner = (view.owner == RD_ViewOwnerKind_Workspace ? WHEELHOUSE_AUTOMATION_OWNER_WORKSPACE :
               view.owner == RD_ViewOwnerKind_Window ? WHEELHOUSE_AUTOMATION_OWNER_WINDOW : WHEELHOUSE_AUTOMATION_OWNER_NONE);
  CFG_Node *cfg = rd_cfg_from_view(view);
  if(owner == WHEELHOUSE_AUTOMATION_OWNER_NONE || cfg == &cfg_nil_node) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_TAB, owner, view.id);
  node->id.view.key = uishell_placement_copy(rd_view_key_from_cfg(cfg, 0));
  node->id.view.previous = (view.instance == RD_ViewInstance_Previous);
  node->name = uishell_placement_text(label);
  uishell_placement_props(node, !uishell_workspace_id_is_zero(view.id));
  uishell_placement_annotate(box, node, selected ? UI_AnnotationFlag_Selected : 0);
}

// A button the View `view` draws among its content, by `key`: what it does,
// and to what. `name` is its tooltip's text.
internal void
uishell_placement_annotate_button(UI_Box *box, RD_ViewAddress view, String8 key, String8 name, B32 keyed)
{
  if(!uishell_placement_annotating) { return; }
  U32 owner = (view.owner == RD_ViewOwnerKind_Workspace ? WHEELHOUSE_AUTOMATION_OWNER_WORKSPACE :
               view.owner == RD_ViewOwnerKind_Window ? WHEELHOUSE_AUTOMATION_OWNER_WINDOW : WHEELHOUSE_AUTOMATION_OWNER_NONE);
  CFG_Node *cfg = rd_cfg_from_view(view);
  if(owner == WHEELHOUSE_AUTOMATION_OWNER_NONE || cfg == &cfg_nil_node) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_BUTTON, owner, view.id);
  node->id.view.key = uishell_placement_copy(rd_view_key_from_cfg(cfg, 0));
  node->id.view.previous = (view.instance == RD_ViewInstance_Previous);
  node->id.row = uishell_placement_copy(key);
  node->name = uishell_placement_copy(name);
  uishell_placement_props(node, 0);
  uishell_placement_annotate(box, node, keyed ? UI_AnnotationFlag_Focused : 0);
}

// A Detached Card, by the key of the row it came from; its ID lasts while
// it does, and across a relaunch when it is pinned.
internal void
uishell_placement_annotate_card(UI_Box *box, RD_WindowState *ws, String8 key, B32 pinned)
{
  if(!uishell_placement_annotating || key.size == 0) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_CARD, 0, uishell_placement_window_id(ws));
  node->id.view.key = uishell_placement_copy(key);
  uishell_placement_props(node, pinned);
  uishell_placement_annotate(box, node, 0);
}

// A window's overlay, by name, with what has been typed into it. Its ID
// lasts while it is open. Its props, which take its items while its
// contents build (uishell_placement_items); 0 when not annotating.
internal WheelhouseIngressPlacementProps *
uishell_placement_annotate_overlay(UI_Box *box, RD_WindowState *ws, String8 name, String8 query)
{
  if(!uishell_placement_annotating) { return 0; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_OVERLAY, 0, uishell_placement_window_id(ws));
  node->id.view.key = uishell_placement_copy(name);
  // Named by the command whose query it is; the palette's own ("query") has
  // no prompt text to give it.
  node->name = uishell_placement_copy(uishell_app_cmd_info_from_string(name).display_name);
  WheelhouseIngressPlacementProps *props = uishell_placement_props(node, 0);
  props->has_query = 1;
  props->query = uishell_placement_copy(query);
  uishell_placement_annotate(box, node, UI_AnnotationFlag_Focused);
  return props;
}

// The overlay whose contents are building, set only meanwhile: each row a
// list in it builds, and so shows, is one of its items.
global WheelhouseIngressPlacementProps *uishell_placement_items;

// A row as an item of the building overlay, by `key`: what it stands for,
// never what it displays. Rust puts the key under the overlay's ID. `name`
// is what it displays, which only AccessKit reads.
internal void
uishell_placement_item(String8 key, String8 name, B32 highlighted)
{
  WheelhouseIngressPlacementProps *props = uishell_placement_items;
  if(props == 0) { return; }
  Arena *arena = ui_build_arena();
  // The array's capacity follows from its count: 16, doubling each time a
  // power of two from 16 up fills it.
  U64 count = props->item_count;
  if(count == 0 || (count >= 16 && (count & (count-1)) == 0))
  {
    WheelhouseIngressText *grown = push_array_no_zero(arena, WheelhouseIngressText, Max(16, count*2));
    WheelhouseIngressText *grown_names = push_array_no_zero(arena, WheelhouseIngressText, Max(16, count*2));
    if(count) { MemoryCopy(grown, props->items, sizeof(*grown)*count); }
    if(count) { MemoryCopy(grown_names, props->item_names, sizeof(*grown_names)*count); }
    props->items = grown;
    props->item_names = grown_names;
  }
  if(highlighted) { props->item_highlighted = props->item_count + 1; }
  ((WheelhouseIngressText *)props->item_names)[props->item_count] = uishell_placement_copy(name);
  ((WheelhouseIngressText *)props->items)[props->item_count++] = uishell_placement_copy(key);
}

// A workspace in a window's overview: not durable, as the overview isn't.
internal void
uishell_placement_annotate_tile(UI_Box *box, CFG_Node *window, CFG_Node *workspace, String8 name, UI_AnnotationFlags flags)
{
  if(!uishell_placement_annotating || workspace == &cfg_nil_node) { return; }
  UIShell_WorkspaceId id = uishell_workspace_id_from_cfg(workspace);
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_TILE, 0, uishell_window_id_from_cfg(window));
  MemoryCopy(node->id.other, id.v, sizeof(node->id.other));
  node->name = uishell_placement_copy(name);
  WheelhouseIngressPlacementProps *props = uishell_placement_props(node, 0);
  props->has_workspace = 1;
  MemoryCopy(props->workspace, id.v, sizeof(props->workspace));
  uishell_placement_annotate(box, node, flags);
}

// A sidebar region in a window: its header and its body, each a piece of
// the one node (Rust joins the pieces).
internal void
uishell_placement_annotate_section(UI_Box *box, RD_WindowState *ws, String8 region, String8 title)
{
  if(!uishell_placement_annotating || region.size == 0) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_SECTION, 0, uishell_placement_window_id(ws));
  node->id.view.key = uishell_placement_copy(region);
  node->name = uishell_placement_copy(title);
  uishell_placement_annotate(box, node, 0);
}

// Rects in points: the UI lays out in points times `layout`.
internal WheelhouseIngressPlacementNode *
uishell_placement_records(Arena *arena, UI_AnnotatedNodeArray walked, F32 layout)
{
  WheelhouseIngressPlacementNode *nodes = push_array(arena, WheelhouseIngressPlacementNode, walked.count);
  layout = layout > 0 ? layout : 1.f;
  for(U64 i = 0; i < walked.count; i++)
  {
    UI_AnnotatedNode *n = &walked.v[i];
    UI_Annotation *a = n->annotation;
    WheelhouseIngressPlacementNode *node = &nodes[i];
    *node = *(WheelhouseIngressPlacementNode *)a->user;
    node->parent = n->parent == max_U64 ? WHEELHOUSE_PLACEMENT_ROOT : (size_t)n->parent;
    node->x0 = n->rect.x0/layout;
    node->y0 = n->rect.y0/layout;
    node->x1 = n->rect.x1/layout;
    node->y1 = n->rect.y1/layout;
    node->state = ((n->visible ? WHEELHOUSE_PLACEMENT_VISIBLE : 0)|
                   (a->flags & UI_AnnotationFlag_Active ? WHEELHOUSE_PLACEMENT_ACTIVE : 0)|
                   (a->flags & UI_AnnotationFlag_Focused ? WHEELHOUSE_PLACEMENT_FOCUSED : 0)|
                   (a->flags & UI_AnnotationFlag_Selected ? WHEELHOUSE_PLACEMENT_SELECTED : 0)|
                   (a->flags & UI_AnnotationFlag_Sensitive ? WHEELHOUSE_PLACEMENT_SENSITIVE : 0));
  }
  return nodes;
}

// This frame's walk of each window, made once for whoever reads it: the
// Placement Tree's clients and AccessKit (#948). On the frame arena, and
// forgotten when the next frame begins.
typedef struct UIShell_PlacementWalk UIShell_PlacementWalk;
struct UIShell_PlacementWalk
{
  UIShell_PlacementWalk *next;
  RD_WindowState *ws;
  WheelhouseIngressPlacementNode *nodes;
  U64 count;
};
global UIShell_PlacementWalk *uishell_placement_walks = 0;

internal WheelhouseIngressPlacementNode *
uishell_placement_walk(RD_WindowState *ws, U64 *count)
{
  for(UIShell_PlacementWalk *w = uishell_placement_walks; w != 0; w = w->next)
  {
    if(w->ws == ws) { *count = w->count; return w->nodes; }
  }
  Arena *arena = rd_frame_arena();
  UI_AnnotatedNodeArray walked = ui_annotated_nodes_from_root(arena, ui_root_from_state(ws->ui));
  UIShell_PlacementWalk *w = push_array(arena, UIShell_PlacementWalk, 1);
  w->ws = ws;
  w->nodes = uishell_placement_records(arena, walked, wm_window_facts(ws->os)->layout_scale);
  w->count = walked.count;
  SLLStackPush(uishell_placement_walks, w);
  *count = w->count;
  return w->nodes;
}
