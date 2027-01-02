// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#undef LAYER_COLOR
#define LAYER_COLOR 0xf0a215ff

#include "shell_app_hooks.h"
#include "shell_arrangement.c"
#include "shell_docking.c"
#include "shell_workspace_id.c"

////////////////////////////////
//~ rjf: Generated Code

#include "generated/shell.meta.c"

////////////////////////////////
//~ rjf: Registers Type Functions

internal void
uishell_regs_copy_contents(Arena *arena, UIShell_Regs *dst, UIShell_Regs *src)
{
  dst[0] = uishell_regs_copy(arena, src);
}
////////////////////////////////
//~ rjf: Commands Type Functions

internal void
uishell_cmd_list_push_new(Arena *arena, UIShell_CmdList *cmds, String8 name, UIShell_Regs *regs)
{
  UIShell_CmdNode *n = push_array(arena, UIShell_CmdNode, 1);
  n->cmd.name = push_str8_copy(arena, name);
  n->cmd.regs = push_array(arena, UIShell_Regs, 1);
  n->cmd.regs[0] = uishell_regs_copy(arena, regs);
  DLLPushBack(cmds->first, cmds->last, n);
  cmds->count += 1;
}

////////////////////////////////
//~ Renderer Registry (uishell/uishell_renderers.h)

#define WH_RENDERER_DECLARE(name, ui, state, content, traits, width, host, placeholder) \
  {str8_lit_comp(#name), WH_VIEW_UI_FUNCTION_NAME(ui), state, content, placeholder, &rd_view_registrations[WH_RendererIndex_##name]},
read_only global WH_Renderer wh_renderers[] =
{
  WH_RENDERERS(WH_RENDERER_DECLARE)
};
#undef WH_RENDERER_DECLARE
StaticAssert(ArrayCount(wh_renderers) == ArrayCount(rd_view_registrations), wh_renderer_registration_count);

internal WH_Renderer *
wh_renderer_from_name(String8 name)
{
  for EachElement(idx, wh_renderers)
  {
    if(str8_match(wh_renderers[idx].name, name, 0)) { return &wh_renderers[idx]; }
  }
  return &wh_nil_renderer;
}

internal WH_Renderer *
wh_renderer_from_content(WH_ContentKinds content)
{
  for EachElement(idx, wh_renderers)
  {
    if(wh_renderers[idx].content & content) { return &wh_renderers[idx]; }
  }
  return &wh_nil_renderer;
}

#define WH_HANDLER_DECLARE(name, content, schemes, media, renderer, program, args) \
  {str8_lit_comp(#name), content, str8_lit_comp(schemes), str8_lit_comp(media), str8_lit_comp(#renderer), \
   str8_lit_comp(program), str8_lit_comp(args)},
read_only global WH_Handler wh_handlers[] =
{
  WH_HANDLERS(WH_HANDLER_DECLARE)
};
#undef WH_HANDLER_DECLARE
read_only global WH_Handler wh_nil_handler = {0};

// The Handler for a URL: the first that takes its scheme, or nil.
internal WH_Handler *
wh_handler_from_url(String8 url)
{
  U64 colon = str8_find_needle(url, 0, str8_lit(":"), 0);
  if(colon == 0 || colon >= url.size) { return &wh_nil_handler; }
  String8 scheme = str8_prefix(url, colon);
  for EachElement(idx, wh_handlers)
  {
    if(!(wh_handlers[idx].content & WH_Content_Url)) { continue; }
    String8 schemes = wh_handlers[idx].schemes;
    for(U64 start = 0; start < schemes.size;)
    {
      U64 end = str8_find_needle(schemes, start, str8_lit(" "), 0);
      if(str8_match(str8_substr(schemes, r1u64(start, end)), scheme, StringMatchFlag_CaseInsensitive)) { return &wh_handlers[idx]; }
      start = end + 1;
    }
  }
  return &wh_nil_handler;
}

// A file's media type by its extension, for the Handlers; empty for one
// no Handler is told about.
internal String8
wh_media_type_from_path(String8 path)
{
  String8 name = str8_skip_last_slash(path);
  String8 ext = str8_skip_last_dot(name);
  if(ext.size == name.size) { return str8_zero(); }
  String8 events = str8_lit(".events.jsonl");
  if(name.size > events.size && str8_match(str8_postfix(name, events.size), events, StringMatchFlag_CaseInsensitive))
  {
    return str8_lit(WH_CONVERSATION_MEDIA_TYPE);
  }
  String8 markdown[] = {str8_lit("md"), str8_lit("markdown"), str8_lit("mdown"), str8_lit("mkd"), str8_lit("mkdn")};
  for EachElement(i, markdown)
  {
    if(str8_match(ext, markdown[i], StringMatchFlag_CaseInsensitive)) { return str8_lit("text/markdown"); }
  }
  return str8_zero();
}

// The Handler for content of `content` with `media_type`: the first that
// lists it, or nil.
internal WH_Handler *
wh_handler_from_media_type(WH_ContentKinds content, String8 media_type)
{
  if(media_type.size == 0) { return &wh_nil_handler; }
  for EachElement(idx, wh_handlers)
  {
    if(!(wh_handlers[idx].content & content)) { continue; }
    String8 media = wh_handlers[idx].media;
    for(U64 start = 0; start < media.size;)
    {
      U64 end = str8_find_needle(media, start, str8_lit(" "), 0);
      if(str8_match(str8_substr(media, r1u64(start, end)), media_type, StringMatchFlag_CaseInsensitive)) { return &wh_handlers[idx]; }
      start = end + 1;
    }
  }
  return &wh_nil_handler;
}

// An address as typed, made a URL: one without a scheme is https.
internal String8
wh_url_from_address(Arena *arena, String8 address)
{
  address = str8_skip_chop_whitespace(address);
  if(!address.size || str8_find_needle(address, 0, str8_lit("://"), 0) < address.size ||
     str8_match(str8_prefix(address, 5), str8_lit("file:"), StringMatchFlag_CaseInsensitive) ||
     str8_match(str8_prefix(address, 6), str8_lit("about:"), StringMatchFlag_CaseInsensitive)) { return address; }
  return push_str8f(arena, "https://%S", address);
}

// A file: URL's path, percent-decoded: its host empty or localhost. Empty for
// another URL, another host, or a %00 (a path has no NUL).
internal String8
wh_path_from_file_url(Arena *arena, String8 url)
{
  String8 scheme = str8_lit("file://"), localhost = str8_lit("localhost");
  if(!str8_match(str8_prefix(url, scheme.size), scheme, StringMatchFlag_CaseInsensitive)) { return str8_zero(); }
  String8 path = str8_skip(url, scheme.size);
  if(str8_match(str8_prefix(path, localhost.size), localhost, StringMatchFlag_CaseInsensitive)) { path = str8_skip(path, localhost.size); }
  if(!path.size || path.str[0] != '/') { return str8_zero(); }
  U8 *out = push_array(arena, U8, path.size);
  U64 size = 0;
  for(U64 i = 0; i < path.size; i++)
  {
    U8 c = path.str[i];
    if(c == '%' && i + 2 < path.size && char_is_digit(path.str[i+1], 16) && char_is_digit(path.str[i+2], 16))
    {
      c = (U8)u64_from_str8(str8(path.str + i + 1, 2), 16);
      if(c == 0) { return str8_zero(); }
      i += 2;
    }
    out[size++] = c;
  }
  return str8(out, size);
}

// A Handler's arguments: its template split at spaces (runs of them make no
// empty argument), with each `{name}` of `values` (name, value pairs) replaced.
internal String8List
wh_handler_arguments(Arena *arena, WH_Handler *handler, String8 (*values)[2], U64 count)
{
  String8List args = {0};
  String8 text = handler->args;
  for(U64 start = 0; start < text.size;)
  {
    U64 end = str8_find_needle(text, start, str8_lit(" "), 0);
    String8 arg = str8_substr(text, r1u64(start, end));
    start = end + 1;
    if(!arg.size) { continue; }
    String8List parts = {0};
    for(U64 i = 0; i < arg.size;)
    {
      B32 replaced = 0;
      for(U64 v = 0; v < count && !replaced; v++)
      {
        String8 name = values[v][0];
        if(str8_match(str8_substr(arg, r1u64(i, i + name.size)), name, 0))
        { str8_list_push(arena, &parts, values[v][1]); i += name.size; replaced = 1; }
      }
      if(!replaced) { str8_list_push(arena, &parts, str8_substr(arg, r1u64(i, i + 1))); i += 1; }
    }
    str8_list_push(arena, &args, str8_list_join(arena, &parts, 0));
  }
  return args;
}

internal WH_Renderer *
wh_renderer_from_index(U64 idx)
{
  return idx < ArrayCount(wh_renderers) ? &wh_renderers[idx] : &wh_nil_renderer;
}

internal B32
wh_renderer_has_trait(WH_Renderer *renderer, RD_ViewTraits traits)
{
  return (renderer->registration->traits & traits) != 0;
}

internal WH_Renderer *
wh_visualizer_from_name(String8 name)
{
  WH_Renderer *renderer = wh_renderer_from_name(name);
  if(rd_state->headless_views || !wh_renderer_has_trait(renderer, RD_ViewTrait_Visualizer)) { renderer = &wh_nil_renderer; }
  return renderer;
}

#if !defined(RD_APP_VOCAB_INFO_TABLE)
#  define RD_APP_VOCAB_INFO_TABLE uishell_vocab_info_table
#endif

#if !defined(RD_APP_BINDING_VERSION_REMAP_OLD_NAME_TABLE)
#  define RD_APP_BINDING_VERSION_REMAP_OLD_NAME_TABLE uishell_binding_version_remap_old_name_table
#endif

#if !defined(RD_APP_BINDING_VERSION_REMAP_NEW_NAME_TABLE)
#  define RD_APP_BINDING_VERSION_REMAP_NEW_NAME_TABLE uishell_binding_version_remap_new_name_table
#endif

#define UISHELL_APP_REG_SLOT_X_LIST \
X(Null) \
X(Window) \
X(Panel) \
X(Tab) \
X(View) \
X(PrevTab) \
X(DstPanel) \
X(Cfg) \
X(CfgList) \
X(FilePath) \
X(Cursor) \
X(Mark) \
X(TextKey) \
X(LangKind) \
X(Vaddr) \
X(Expr) \
X(UIKey) \
X(OffPx) \
X(RegSlot) \
X(ForceConfirm) \
X(ForceFocus) \
X(DoLister) \
X(DoBigRows) \
X(NonGraphical) \
X(PreferNewTab) \
X(ActivateWithSingleClick) \
X(Dir2) \
X(String) \
X(CmdName) \
X(WMEvent)

internal UIShell_ContextRegSlot
uishell_context_reg_slot_from_app_reg_slot(UIShell_AppRegSlot slot)
{
  UIShell_ContextRegSlot result = UIShell_ContextRegSlot_Null;
  switch(slot)
  {
    default: break;
#define X(name) case UIShell_AppRegSlot_##name: {result = UIShell_ContextRegSlot_##name;}break;
    UISHELL_APP_REG_SLOT_X_LIST
#undef X
  }
  return result;
}

#undef UISHELL_APP_REG_SLOT_X_LIST

////////////////////////////////
//~ rjf: Global Cross-Window UI Interaction State Functions

internal B32
rd_drag_is_active(void)
{
  return ((rd_state->drag_drop_state == RD_DragDropState_Dragging) ||
          (rd_state->drag_drop_state == RD_DragDropState_Dropping));
}

// Why the drop under the pointer is refused, if it is (#282): a target that
// would take the drag but can't records a reason as it builds; the dragged
// item shows it next build, since it builds before the targets.
global U8 rd_drag_refusal_buffer[128];
global U64 rd_drag_refusal_size = 0;
global U64 rd_drag_refusal_build = 0;

internal void
rd_drag_refuse(String8 reason)
{
  rd_drag_refusal_size = Min(reason.size, sizeof(rd_drag_refusal_buffer));
  MemoryCopy(rd_drag_refusal_buffer, reason.str, rd_drag_refusal_size);
  rd_drag_refusal_build = ui_state->build_index;
}

// The refusal recorded this build or the last. One not renewed lapses after
// a build, so the badge trails the pointer by at most one. With nested
// refusing areas (a project in a section), the last one built wins.
internal String8
rd_drag_refusal(void)
{
  if(!rd_drag_is_active() || !rd_drag_refusal_build || rd_drag_refusal_build+1 < ui_state->build_index) { return str8_zero(); }
  return str8(rd_drag_refusal_buffer, rd_drag_refusal_size);
}

// The refusal as the dragged item shows it.
internal String8
rd_drag_refusal_text(Arena *arena)
{
  String8 reason = rd_drag_refusal();
  return reason.size ? push_str8f(arena, "Not allowed: %S", reason) : str8_zero();
}

// The refusal's colour: the theme's bad_pop, as Close Panel's.
internal Vec4F32
rd_drag_refusal_color(void)
{
  Vec4F32 color = {0};
  UI_TagF("bad_pop") { color = ui_color_from_name(str8_lit("background")); }
  color.w = 1.f;
  return color;
}

// A "not allowed" badge with the refusal's reason, just below `anchor`
// (screen space), on the window root.
internal void
rd_drag_refusal_badge_ui(Rng2F32 anchor)
{
  Temp scratch = scratch_begin(0, 0);
  String8 text = rd_drag_refusal_text(scratch.arena);
  if(!text.size) { scratch_end(scratch); return; }
  F32 height = floor_f32(ui_top_font_size()*1.8f);
  UI_Parent(ui_state->root) UI_TagF("bad_pop") UI_CornerRadius(height*0.5f) UI_TextAlignment(UI_TextAlign_Center)
    UI_FixedX(anchor.x0) UI_FixedY(anchor.y1 + 4.f) UI_PrefWidth(ui_text_dim(ui_top_font_size(), 1)) UI_PrefHeight(ui_px(height, 1))
  {
    UI_Box *badge = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawDropShadow,
                                              "%S###drag_refusal_badge", text);
    (void)badge;
  }
  scratch_end(scratch);
}

internal void
rd_drag_begin(UIShell_ContextRegSlot slot)
{
  if(!rd_drag_is_active())
  {
    arena_clear(rd_state->drag_drop_arena);
    rd_state->drag_drop_regs = push_array(rd_state->drag_drop_arena, UIShell_Regs, 1);
    rd_state->drag_drop_regs[0] = uishell_regs_copy(rd_state->drag_drop_arena, uishell_regs());
    rd_state->drag_drop_creation_name = str8_zero();
    rd_state->drag_drop_commit = 0;
    rd_state->drag_drop_whole_panel = 0;
    rd_state->drag_drop_regs_slot = slot;
    // Build counts are each window's own, so the last drag's may not have lapsed.
    rd_drag_refusal_build = 0;
    rd_state->drag_drop_state = RD_DragDropState_Dragging;
  }
}

internal B32
rd_drag_drop(void)
{
  B32 result = 0;
  if(rd_state->drag_drop_state == RD_DragDropState_Dropping)
  {
    result = 1;
    rd_state->drag_drop_state = RD_DragDropState_Null;
  }
  return result;
}

internal void
rd_drag_kill(void)
{
  rd_state->drag_drop_state = RD_DragDropState_Null;
  rd_state->drag_drop_creation_name = str8_zero();
  rd_state->drag_drop_commit = 0;
}

internal void
rd_drag_kill_from_window(CFG_ID window)
{
  if(rd_state->drag_drop_regs && rd_state->drag_drop_regs->window == window)
  { rd_drag_kill(); }
}

internal void
rd_set_hover_regs(UIShell_ContextRegSlot slot)
{
  rd_state->next_hover_regs = push_array(rd_frame_arena(), UIShell_Regs, 1);
  rd_state->next_hover_regs[0] = uishell_regs_copy(rd_frame_arena(), uishell_regs());
  rd_state->next_hover_regs_slot = slot;
}

////////////////////////////////
//~ rjf: Config Functions

internal B32
rd_cfg_is_project_filtered(CFG_Node *cfg)
{
  CFG_Node *project = cfg_node_child_from_string(cfg, str8_lit("project"));
  B32 result = (project != &cfg_nil_node && project->first->string.size != 0 && !path_match_normalized(rd_state->project_path, project->first->string));
  return result;
}

internal B32
rd_view_is_project_filtered(RD_ViewAddress view)
{
  return rd_cfg_is_project_filtered(rd_cfg_from_view(view));
}

internal B32
rd_tab_is_shown(RD_ViewAddress view)
{
  return !rd_view_is_project_filtered(view);
}

internal Vec4F32
rd_hsva_from_cfg(CFG_Node *cfg)
{
  Vec4F32 hsva = {0};
  CFG_Node *hsva_root = cfg_node_child_from_string(cfg, str8_lit("hsva"));
  CFG_Node *h = hsva_root->first;
  CFG_Node *s = h->next;
  CFG_Node *v = s->next;
  CFG_Node *a = v->next;
  hsva.x = (F32)f64_from_str8(h->string);
  hsva.y = (F32)f64_from_str8(s->string);
  hsva.z = (F32)f64_from_str8(v->string);
  hsva.w = (F32)f64_from_str8(a->string);
  return hsva;
}

internal Vec4F32
rd_color_from_cfg(CFG_Node *cfg)
{
  Vec4F32 hsva = rd_hsva_from_cfg(cfg);
  Vec4F32 rgba = linear_from_srgba(rgba_from_hsva(hsva));
  return rgba;
}

internal B32
rd_disabled_from_cfg(CFG_Node *cfg)
{
  String8 enabled = cfg_node_child_from_string(cfg, str8_lit("enabled"))->first->string;
  return enabled.size != 0 && !rd_setting_b32_from_string(enabled);
}

internal RD_Location
rd_location_from_cfg(CFG_Node *cfg)
{
  RD_Location dst_loc = {0};
  {
    CFG_Node *src_loc = cfg_node_child_from_string(cfg, str8_lit("source_location"));
    CFG_Node *addr_loc = cfg_node_child_from_string(cfg, str8_lit("address_location"));
    if(src_loc != &cfg_nil_node)
    {
      String8TxtPtPair loc_description = str8_txt_pt_pair_from_string(src_loc->first->string);
      dst_loc.file_path = loc_description.string;
      dst_loc.pt = loc_description.pt;
    }
    else if(addr_loc != &cfg_nil_node)
    {
      dst_loc.expr = addr_loc->first->string;
    }
  }
  return dst_loc;
}

internal String8
rd_name_from_cfg(CFG_Node *cfg)
{
  CFG_Node *name_root = cfg_node_child_from_string(cfg, str8_lit("name"));
  String8 result = name_root->first->string;
  return result;
}

internal String8
rd_label_from_cfg(CFG_Node *cfg)
{
  CFG_Node *label_root = cfg_node_child_from_string(cfg, str8_lit("label"));
  String8 result = label_root->first->string;
  return result;
}

internal String8
rd_expr_from_cfg(CFG_Node *cfg)
{
  CFG_Node *expr_root = cfg_node_child_from_string(cfg, str8_lit("expression"));
  String8 result = expr_root->first->string;
  return result;
}

internal String8
rd_path_from_cfg(CFG_Node *cfg)
{
  CFG_Node *root = cfg_node_child_from_string(cfg, str8_lit("path"));
  String8 result = root->first->string;
  return result;
}

////////////////////////////////
//~ Settings
//
// A setting is a typed value: what there is, its type, its default and the
// order of what may keep it are wheelhouse-core's settings.rs. Here each
// level's saved text is found and handed over, but for "You": what the person
// changed is in rd_state->settings, from their own file (uishell_you.c).
//
// The user file holds what is this device's. A setting that is only ever a
// device's is a node of its own, and one of the person's that differs here
// is under `this_device`:
//
//   code_font: "/fonts/mono.ttf"
//   this_device: {font_size: 15}
//
// What else an older build saved there is kept for it, and not read.

internal WheelhouseText
rd_setting_text(String8 string)
{
  return (WheelhouseText){string.str, string.size};
}

internal CFG_Node *
rd_user_cfg(void)
{
  return cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
}

// The node this device's own value of a user setting is under.
internal CFG_Node *
rd_device_setting_home(CFG_Node *user, String8 name)
{
  return wheelhouse_setting_is_devices(rd_setting_text(name)) ? user : cfg_node_child_from_string(user, str8_lit("this_device"));
}

// This device's own value of a user setting, or empty.
internal String8
rd_device_setting(CFG_Node *user, String8 name)
{
  CFG_Node *own = cfg_node_child_from_string(rd_device_setting_home(user, name), name);
  if(own == &cfg_nil_node && str8_match(name, str8_lit("theme"), 0))
  {
    // An older file's theme that is itself a file was never the person's.
    String8 theme = cfg_node_child_from_string(user, name)->first->string;
    WheelhouseThemeName known = {0};
    return wheelhouse_theme_named(rd_state->settings, rd_setting_text(theme), &known) && known.built_in ? str8_zero() : theme;
  }
  return own->first->string;
}

// An empty `value` leaves this device with none of its own.
internal void
rd_device_setting_write(CFG_Node *user, String8 name, String8 value)
{
  if(user == &cfg_nil_node) { return; }
  CFG_Node *home = rd_device_setting_home(user, name);
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(home, name));
  // An older file's theme is left there, so an empty node says it isn't used.
  B32 says_none = value.size == 0 && rd_device_setting(user, name).size != 0;
  if(value.size != 0 || says_none)
  {
    if(home == &cfg_nil_node) { home = cfg_node_new(rd_state->cfg, user, str8_lit("this_device")); }
    CFG_Node *own = cfg_node_new(rd_state->cfg, home, name);
    if(value.size != 0) { cfg_node_new(rd_state->cfg, own, value); }
  }
  else if(home != user && home->first == &cfg_nil_node) { cfg_node_release(rd_state->cfg, home); }
}

internal WheelhouseSettingQuery
rd_setting_query(String8 name)
{
  WheelhouseSettingQuery query = {0};
  query.name = rd_setting_text(name);
  return query;
}

// `cfg` takes part as `level`, with what it has saved for the setting.
internal void
rd_setting_query_level(WheelhouseSettingQuery *query, U32 level, CFG_Node *cfg)
{
  if(cfg == &cfg_nil_node) { return; }
  query->levels |= 1u << level;
  String8 saved = cfg_node_child_from_string(cfg, str8((U8 *)query->name.data, query->name.len))->first->string;
  if(saved.size != 0) { query->saved[level] = rd_setting_text(saved); }
}

// The user's settings take part: this device's, then the person's.
internal void
rd_setting_query_user(WheelhouseSettingQuery *query, CFG_Node *user)
{
  if(user == &cfg_nil_node) { return; }
  query->levels |= 1u << WHEELHOUSE_SETTING_DEVICE | 1u << WHEELHOUSE_SETTING_YOU;
  query->saved[WHEELHOUSE_SETTING_DEVICE] = rd_setting_text(rd_device_setting(user, str8((U8 *)query->name.data, query->name.len)));
}

// A View's own: its node's, then over it its Presentation State's.
internal void
rd_setting_query_view(WheelhouseSettingQuery *query, RD_ViewAddress view)
{
  CFG_Node *node = rd_cfg_from_view(view);
  query->kind = rd_setting_text(node->string);
  rd_setting_query_level(query, WHEELHOUSE_SETTING_VIEW, node);
  rd_setting_query_level(query, WHEELHOUSE_SETTING_VIEW, rd_view_presentation_from_view(view));
}

// Setting `name` where `view`, `panel` and `window` point. Without a View, or
// for a transient one, the Workspace and window are the panel's host's, else
// `window`. With none of those (before any window builds) no level takes part.
internal WheelhouseSettingQuery
rd_setting_query_from_place(String8 name, RD_ViewAddress view, RD_PanelAddress panel, CFG_Node *window)
{
  WheelhouseSettingQuery query = rd_setting_query(name);
  CFG_Node *view_cfg = rd_cfg_from_view(view);
  CFG_Node *start = view.owner != RD_ViewOwnerKind_Transient ? view_cfg : &cfg_nil_node;
  if(start == &cfg_nil_node) { start = rd_cfg_from_panel_owner(panel.owner); }
  if(start == &cfg_nil_node) { start = window; }
  if(view_cfg != &cfg_nil_node || start != &cfg_nil_node)
  {
    CFG_Node *workspace = &cfg_nil_node;
    for(CFG_Node *c = start; c != &cfg_nil_node && workspace == &cfg_nil_node; c = c->parent)
    {
      if(str8_match(c->string, str8_lit("workspace"), 0) || str8_match(c->string, str8_lit("detached_workspace"), 0)) { workspace = c; }
    }
    CFG_Node *own_window = rd_window_from_cfg(start);
    if(own_window != &cfg_nil_node) { window = own_window; }
    // A window is a tree of the user bucket it was loaded into.
    CFG_Node *user = str8_match(window->parent->string, str8_lit("user"), 0) ? window->parent : rd_user_cfg();
    rd_setting_query_view(&query, view);
    rd_setting_query_level(&query, WHEELHOUSE_SETTING_PANEL, rd_panel_presentation_from_panel(panel));
    rd_setting_query_level(&query, WHEELHOUSE_SETTING_WORKSPACE, workspace);
    rd_setting_query_level(&query, WHEELHOUSE_SETTING_WINDOW, window);
    rd_setting_query_user(&query, user);
    rd_setting_query_level(&query, WHEELHOUSE_SETTING_PROJECT, cfg_node_child_from_string(cfg_node_root(), str8_lit("project")));
  }
  return query;
}

internal WheelhouseSettingQuery
rd_setting_query_from_regs(String8 name)
{
  UIShell_Regs *regs = uishell_regs();
  RD_ViewAddress view = rd_view_address_is_nil(regs->view) ? regs->tab : regs->view;
  return rd_setting_query_from_place(name, view, regs->panel, cfg_node_from_id(regs->window));
}

// What an editor of config node `cfg`'s settings shows for `name`.
internal WheelhouseSettingQuery
rd_setting_query_from_cfg(String8 name, CFG_Node *cfg)
{
  WheelhouseSettingQuery query = {0};
  RD_ViewAddress view = rd_view_address_from_cfg(cfg);
  if(!rd_view_address_is_nil(view))
  {
    query = rd_setting_query_from_place(name, view, (RD_PanelAddress){0}, &cfg_nil_node);
  }
  else
  {
    local_persist struct { String8 name; U32 level; } levels[] =
    {
      {str8_lit_comp("workspace"), WHEELHOUSE_SETTING_WORKSPACE},
      {str8_lit_comp("window"),    WHEELHOUSE_SETTING_WINDOW},
      {str8_lit_comp("project"),   WHEELHOUSE_SETTING_PROJECT},
    };
    U32 level = WHEELHOUSE_SETTING_VIEW;
    for EachElement(i, levels) { if(str8_match(levels[i].name, cfg->string, 0)) { level = levels[i].level; } }
    query = rd_setting_query(name);
    query.kind = rd_setting_text(cfg->string);
    // A window has the user's where it has none of its own.
    if(str8_match(cfg->string, str8_lit("user"), 0)) { rd_setting_query_user(&query, cfg); }
    else
    {
      rd_setting_query_level(&query, level, cfg);
      if(level == WHEELHOUSE_SETTING_WINDOW) { rd_setting_query_user(&query, rd_user_cfg()); }
    }
  }
  query.own = 1;
  return query;
}

internal WheelhouseSettingValue
rd_setting_read(WheelhouseSettingQuery *query, U32 want)
{
  WheelhouseSettingValue value = {0};
  B32 good = query->levels == 0 || wheelhouse_setting_read(rd_state->settings, query, want, &value);
  // Reading a setting as a type it isn't is a bug.
  AssertAlways(good);
  if(value.message.len != 0)
  { UIShell_NoticesFrom(str8_lit("Settings"), str8_zero()) { log_user_errorf("%S\n", str8((U8 *)value.message.data, value.message.len)); } }
  return value;
}

internal String8
rd_setting_from_name(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_regs(name);
  WheelhouseSettingValue value = rd_setting_read(&query, WHEELHOUSE_SETTING_TEXT);
  return str8((U8 *)value.text.data, value.text.len);
}

// A setting as the user has it, whatever window or View asks.
internal String8
rd_user_setting(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_cfg(name, rd_user_cfg());
  WheelhouseSettingValue value = rd_setting_read(&query, WHEELHOUSE_SETTING_TEXT);
  return str8((U8 *)value.text.data, value.text.len);
}

internal B32
rd_user_setting_b32(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_cfg(name, rd_user_cfg());
  return (B32)rd_setting_read(&query, WHEELHOUSE_SETTING_SWITCH).on;
}

internal B32
rd_setting_b32_from_name(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_regs(name);
  return (B32)rd_setting_read(&query, WHEELHOUSE_SETTING_SWITCH).on;
}

internal U64
rd_setting_u64_from_name(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_regs(name);
  return rd_setting_read(&query, WHEELHOUSE_SETTING_COUNT).count;
}

internal F32
rd_setting_f32_from_name(String8 name)
{
  WheelhouseSettingQuery query = rd_setting_query_from_regs(name);
  return rd_setting_read(&query, WHEELHOUSE_SETTING_AMOUNT).amount;
}

// Diagnostics set this to stand in for the renderer and the system's
// accessibility settings: -1 reads them, else it is the RD_GlassCaps to apply.
global S32 rd_glass_caps_force = -1;
// The system's accessibility caps, re-read at most once a second: they change
// rarely, and reading them costs a registry read on Windows every frame.
global RD_GlassCaps rd_glass_system_caps;
global U64 rd_glass_system_caps_read_us;

// The window's glass: the Theme's default, the `glass` setting where the
// registers point, then the hard caps (shell_glass.h).
internal RD_GlassLevel
rd_glass_level(UI_Theme *theme)
{
  RD_GlassCaps caps = 0;
  if(rd_glass_caps_force >= 0)
  {
    caps = (RD_GlassCaps)rd_glass_caps_force;
  }
  else
  {
    U64 now_us = now_time_us();
    if(rd_glass_system_caps_read_us == 0 || now_us - rd_glass_system_caps_read_us >= Million(1))
    {
      rd_glass_system_caps_read_us = now_us;
      rd_glass_system_caps = ((wm_reduce_transparency() ? RD_GlassCap_ReduceTransparency : 0) |
                              (wm_increase_contrast() ? RD_GlassCap_IncreaseContrast : 0));
    }
    caps = rd_glass_system_caps;
    if(rd_state->glass_software_renderer) { caps |= RD_GlassCap_SoftwareRenderer; }
  }
  String8 theme_default = (theme != 0 ? theme->glass : str8_zero());
  return rd_glass_level_resolve(theme_default, rd_setting_from_name(str8_lit("glass")), caps);
}

////////////////////////////////
//~ Shortcuts

StaticAssert((U32)WM_Modifier_Ctrl == WHEELHOUSE_MODIFIER_CTRL && (U32)WM_Modifier_Shift == WHEELHOUSE_MODIFIER_SHIFT &&
             (U32)WM_Modifier_Alt == WHEELHOUSE_MODIFIER_ALT && (U32)WM_Modifier_Super == WHEELHOUSE_MODIFIER_SUPER, rd_shortcut_modifiers);

// Changes one of a command's shortcuts: without a key, `was` adds one and
// `now` removes one.
internal void
rd_shortcut_change(String8 command, CFG_Binding was, CFG_Binding now)
{
  WheelhouseText name = rd_setting_text(command);
  WheelhouseShortcut from = {name, rd_setting_text(wm_key_cfg_name_table[was.key]), was.modifiers};
  WheelhouseShortcut to = {name, rd_setting_text(wm_key_cfg_name_table[now.key]), now.modifiers};
  wheelhouse_shortcut_change(rd_state->settings, name, was.key != WM_Key_Null ? &from : 0, now.key != WM_Key_Null ? &to : 0);
}

internal void
rd_key_map_refresh(void)
{
  U64 generation = wheelhouse_you_generation(rd_state->settings);
  if(rd_state->key_map != 0 && rd_state->key_map_generation == generation) { return; }
  if(rd_state->key_map_arena == 0) { rd_state->key_map_arena = arena_alloc(); }
  arena_clear(rd_state->key_map_arena);
  Temp scratch = scratch_begin(0, 0);
  CFG_NamedBindingArray bindings = {0};
  WheelhouseShortcut shortcut = {0};
  while(wheelhouse_shortcut(rd_state->settings, bindings.count, &shortcut)) { bindings.count += 1; }
  bindings.v = push_array(scratch.arena, CFG_NamedBinding, bindings.count);
  for EachIndex(i, bindings.count)
  {
    wheelhouse_shortcut(rd_state->settings, i, &shortcut);
    bindings.v[i].name = str8((U8 *)shortcut.command.data, shortcut.command.len);
    bindings.v[i].binding = (CFG_Binding){cfg_key_from_name(str8((U8 *)shortcut.key.data, shortcut.key.len)), (WM_Modifiers)shortcut.modifiers};
  }
  rd_state->key_map = cfg_key_map_from_bindings(rd_state->key_map_arena, bindings);
  rd_state->key_map_generation = generation;
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Tweaks

internal RD_TweakNode *
rd_tweak_node_from_name(String8 name, F32 default_value, String8 file)
{
  U64 hash = u64_djb2_hash_from_str8(name);
  U64 slot_idx = hash%ArrayCount(rd_state->tweak_slots);
  RD_TweakNode *node = 0;
  for(RD_TweakNode *n = rd_state->tweak_slots[slot_idx]; n != 0; n = n->hash_next)
  {
    if(str8_match(n->name, name, 0))
    {
      node = n;
      break;
    }
  }
  if(node == 0)
  {
    node = push_array(rd_state->arena, RD_TweakNode, 1);
    node->name = push_str8_copy(rd_state->arena, name);
    node->file = push_str8_copy(rd_state->arena, file);
    node->default_value = default_value;
    node->hash_next = rd_state->tweak_slots[slot_idx];
    rd_state->tweak_slots[slot_idx] = node;
    SLLQueuePush_N(rd_state->first_tweak, rd_state->last_tweak, node, order_next);
    rd_state->tweak_gen += 1;
  }
  node->last_use_frame_index = rd_state->frame_index;
  return node;
}

internal RD_TweakNode *
rd_tweak_node_lookup(String8 name)
{
  U64 hash = u64_djb2_hash_from_str8(name);
  U64 slot_idx = hash%ArrayCount(rd_state->tweak_slots);
  RD_TweakNode *node = 0;
  for(RD_TweakNode *n = rd_state->tweak_slots[slot_idx]; n != 0; n = n->hash_next)
  {
    if(str8_match(n->name, name, 0))
    {
      node = n;
      break;
    }
  }
  return node;
}

internal F32
rd_tweak_f32_value(String8 name, F32 default_value, String8 file)
{
  rd_tweak_node_from_name(name, default_value, file);
  WheelhouseSettingQuery query = rd_setting_query_from_regs(name);
  query.declared = &default_value;
  return query.levels != 0 ? rd_setting_read(&query, WHEELHOUSE_SETTING_AMOUNT).amount : default_value;
}

internal F32
rd_tweak_f32_range_value(String8 name, F32 default_value, F32 range_min, F32 range_max, String8 file)
{
  RD_TweakNode *node = rd_tweak_node_from_name(name, default_value, file);
  if(!node->has_range)
  {
    node->has_range = 1;
    node->range_min = range_min;
    node->range_max = range_max;
    rd_state->tweak_gen += 1;
  }
  return rd_tweak_f32_value(name, default_value, file);
}

internal B32
rd_tweak_write_default_to_source(RD_TweakNode *tweak, F32 value)
{
  // rewrites the default literal at the tweak's call site, making `value` the
  // new compiled default. the unique name string anchors the site (not
  // file:line, so the file may have shifted around it); the current literal
  // must still parse to the running build's default, otherwise the file has
  // diverged from this binary & we refuse rather than clobber.
  Temp scratch = scratch_begin(0, 0);
  B32 good = 0;
  String8 error = {0};

  //- resolve the recorded __FILE__ against the working directory: the unity
  // build compiles from <repo>/build, so recorded paths look like
  // "../native/src/..."; probe as-is, then the "native/src/..." tail walking upward, so
  // launching from the repo root, build/, or a subdirectory all resolve
  String8 resolved = {0};
  String8 data = {0};
  {
    String8 tail = tweak->file;
    while(str8_match(str8_prefix(tail, 3), str8_lit("../"), 0))
    {
      tail = str8_skip(tail, 3);
    }
    String8 candidates[6];
    U64 candidate_count = 0;
    candidates[candidate_count] = tweak->file;
    candidate_count += 1;
    String8 up = str8_lit("");
    for(U64 idx = 0; idx < 5; idx += 1)
    {
      candidates[candidate_count] = push_str8f(scratch.arena, "%S%S", up, tail);
      candidate_count += 1;
      up = push_str8f(scratch.arena, "%S../", up);
    }
    for(U64 idx = 0; idx < candidate_count; idx += 1)
    {
      data = data_from_file_path(scratch.arena, candidates[idx]);
      if(data.size != 0)
      {
        resolved = candidates[idx];
        break;
      }
    }
    if(resolved.size == 0)
    {
      error = push_str8f(scratch.arena, "Could not locate source file \"%S\" from the current directory.", tweak->file);
    }
  }

  //- find the unique call site & the extent of its default literal (the
  // second argument: comma -> next comma for the ranged variant, else the
  // closing paren)
  U64 lit_off = 0;
  U64 lit_opl = 0;
  if(error.size == 0)
  {
    String8 markers[] =
    {
      push_str8f(scratch.arena, "rd_tweak_f32(\"%S\"", tweak->name),
      push_str8f(scratch.arena, "rd_tweak_f32_range(\"%S\"", tweak->name),
    };
    U64 match_count = 0;
    U64 match_off = 0;
    U64 match_marker_size = 0;
    for EachElement(marker_idx, markers)
    {
      String8 marker = markers[marker_idx];
      for(U64 off = 0; off < data.size;)
      {
        U64 pos = str8_find_needle(data, off, marker, 0);
        if(pos >= data.size) { break; }
        match_off = pos;
        match_marker_size = marker.size;
        match_count += 1;
        off = pos + marker.size;
      }
    }
    if(match_count != 1)
    {
      error = push_str8f(scratch.arena, "%s call site%s for \"%S\" in %S.",
                         match_count == 0 ? "No" : "Multiple", match_count == 0 ? "" : "s",
                         tweak->name, resolved);
    }
    else
    {
      U64 comma = str8_find_needle(data, match_off + match_marker_size, str8_lit(","), 0);
      U64 close = str8_find_needle(data, match_off + match_marker_size, str8_lit(")"), 0);
      U64 next_comma = (comma < data.size ? str8_find_needle(data, comma+1, str8_lit(","), 0) : data.size);
      if(next_comma < close) { close = next_comma; }
      if(comma >= data.size || close >= data.size || close < comma)
      {
        error = push_str8f(scratch.arena, "Could not parse the call site for \"%S\" in %S.", tweak->name, resolved);
      }
      else
      {
        lit_off = comma + 1;
        for(;lit_off < close && char_is_space(data.str[lit_off]); lit_off += 1) {}
        lit_opl = close;
        for(;lit_opl > lit_off && char_is_space(data.str[lit_opl-1]); lit_opl -= 1) {}
      }
    }
  }

  //- the literal in the file must still match this binary's compiled default
  if(error.size == 0)
  {
    String8 old_literal = str8_substr(data, r1u64(lit_off, lit_opl));
    F32 parsed = (F32)f64_from_str8(old_literal);
    F32 eps = 1e-5f*ClampBot(abs_f32(tweak->default_value), 1.f);
    if(abs_f32(parsed - tweak->default_value) > eps)
    {
      error = push_str8f(scratch.arena,
                         "Default for \"%S\" in %S is \"%S\", but this build compiled %g — the file changed since this build; rebuild first.",
                         tweak->name, resolved, old_literal, tweak->default_value);
    }
  }

  //- splice the new literal in & write back
  if(error.size == 0)
  {
    String8 num = push_str8f(scratch.arena, "%g", value);
    B32 has_point = 0;
    for(U64 idx = 0; idx < num.size; idx += 1)
    {
      if(num.str[idx] == '.' || num.str[idx] == 'e' || num.str[idx] == 'E')
      {
        has_point = 1;
        break;
      }
    }
    String8 new_literal = push_str8f(scratch.arena, "%S%sf", num, has_point ? "" : ".");
    String8List parts = {0};
    str8_list_push(scratch.arena, &parts, str8_prefix(data, lit_off));
    str8_list_push(scratch.arena, &parts, new_literal);
    str8_list_push(scratch.arena, &parts, str8_skip(data, lit_opl));
    if(write_data_list_to_file_path(resolved, parts))
    {
      tweak->default_value = value;
      rd_state->tweak_gen += 1;
      good = 1;
    }
    else
    {
      error = push_str8f(scratch.arena, "Could not write %S.", resolved);
    }
  }

  if(error.size != 0)
  {
    log_user_error(error);
  }
  scratch_end(scratch);
  return good;
}

internal CFG_Node *
rd_immediate_cfg_from_key(String8 string)
{
  CFG_Node *transient = cfg_node_child_from_string(cfg_node_root(), str8_lit("transient"));
  CFG_Node *immediate = &cfg_nil_node;
  CFG_Node *cfg = &cfg_nil_node;
  for(CFG_Node *child = transient->first; child != &cfg_nil_node; child = child->next)
  {
    if(str8_match(child->string, str8_lit("immediate"), 0))
    {
      cfg = cfg_node_child_from_string(child, string);
      if(cfg != &cfg_nil_node)
      {
        immediate = child;
        break;
      }
    }
  }
  if(cfg == &cfg_nil_node)
  {
    immediate = cfg_node_new(rd_state->cfg, transient, str8_lit("immediate"));
    cfg = cfg_node_new(rd_state->cfg, immediate, string);
  }
  rd_immediate_cfg_mark_hot(immediate);
  return cfg;
}

internal void
rd_immediate_cfg_mark_hot(CFG_Node *immediate)
{
  U64 count = rd_state->hot_immediates_count;
  if(count > ArrayCount(rd_state->hot_immediates)) { return; }
  for(U64 i = 0; i < count; i++)
  {
    if(rd_state->hot_immediates[i] == immediate->id) { return; }
  }
  if(count < ArrayCount(rd_state->hot_immediates)) { rd_state->hot_immediates[count] = immediate->id; }
  else { log_infof("more than %u immediate trees used in a frame: none are released this frame", (U32)ArrayCount(rd_state->hot_immediates)); }
  rd_state->hot_immediates_count = count + 1;
}

internal CFG_Node *
rd_immediate_cfg_from_keyf(char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 key = push_str8fv(scratch.arena, fmt, args);
  CFG_Node *result = rd_immediate_cfg_from_key(key);
  va_end(args);
  scratch_end(scratch);
  return result;
}

////////////////////////////////
//~ View Sources (docs/design/view-sources.md)

internal RD_Source
rd_source_from_expr(Arena *arena, String8 expr)
{
  RD_Source result = {0};
  U8 *name = push_array_no_zero(arena, U8, expr.size);
  size_t size = 0;
  result.kind = wheelhouse_source_read(rd_setting_text(expr), name, expr.size, &size);
  result.name = str8(name, size);
  return result;
}

internal String8
rd_file_path_from_expr(Arena *arena, String8 expr)
{
  RD_Source source = rd_source_from_expr(arena, expr);
  return source.kind == WHEELHOUSE_SOURCE_FILE || source.kind == WHEELHOUSE_SOURCE_FOLDER ? source.name : str8_zero();
}

internal String8
rd_expr_from_file_path(Arena *arena, String8 path)
{
  String8 result = {0};
  result.size = wheelhouse_source_of_file(rd_setting_text(path), 0, 0);
  result.str = push_array_no_zero(arena, U8, result.size);
  wheelhouse_source_of_file(rd_setting_text(path), result.str, result.size);
  return result;
}

internal C_Key
rd_key_from_source_range(RD_Source source, Rng1U64 range)
{
  C_Key result = {0};
  if(source.kind == WHEELHOUSE_SOURCE_QUERY && str8_match(source.name, str8_lit("output"), 0)) { result = rd_state->shell_output_key; }
  if(source.kind == WHEELHOUSE_SOURCE_FILE) { result = fs_key_from_path_range(source.name, range, 0); }
  return result;
}

////////////////////////////////
//~ rjf: View Functions

internal RD_ViewState *
rd_view_state_from_view__existing(RD_ViewAddress view)
{
  RD_ViewState *view_state = &rd_nil_view_state;
  if(rd_state->view_state_last_accessed != 0 && rd_state->view_state_last_accessed != &rd_nil_view_state &&
     rd_view_address_match(rd_state->view_state_last_accessed->view, view))
  {
    view_state = rd_state->view_state_last_accessed;
  }
  else
  {
    U64 hash = u64_djb2_hash_from_str8(str8_struct(&view));
    U64 slot_idx = hash%rd_state->view_state_slots_count;
    RD_ViewStateSlot *slot = &rd_state->view_state_slots[slot_idx];
    for(RD_ViewState *v = slot->first; v != 0; v = v->hash_next)
    {
      if(rd_view_address_match(v->view, view))
      {
        view_state = v;
        break;
      }
    }
  }
  return view_state;
}

internal RD_ViewState *
rd_view_state_from_view(RD_ViewAddress view)
{
  RD_ViewState *view_state = rd_view_state_from_view__existing(view);
  if(view_state == &rd_nil_view_state)
  {
    view_state = rd_state->free_view_state;
    if(view_state)
    {
      SLLStackPop_N(rd_state->free_view_state, hash_next);
    }
    else
    {
      view_state = push_array(rd_state->arena, RD_ViewState, 1);
    }
    MemoryCopyStruct(view_state, &rd_nil_view_state);
    U64 hash = u64_djb2_hash_from_str8(str8_struct(&view));
    U64 slot_idx = hash%rd_state->view_state_slots_count;
    RD_ViewStateSlot *slot = &rd_state->view_state_slots[slot_idx];
    DLLPushBack_NP(slot->first, slot->last, view_state, hash_next, hash_prev);
    view_state->view = view;
    view_state->arena = arena_alloc();
    view_state->arena_reset_pos = arena_pos(view_state->arena);
  }
  if(view_state != &rd_nil_view_state)
  {
    view_state->last_frame_index_touched = rd_state->frame_index;
  }
  rd_state->view_state_last_accessed = view_state;
  return view_state;
}

//- View state lifetime
//
// A View's state is its runtime instance's: a terminal's session, a query's
// cursor. It is keyed by the View's address, whose instance tells a Slot's
// View from the previous instance kept beside it, so a Slot that keeps its
// previous instance has a state for each. The state is made when the View
// first needs it, and lives while its address resolves to a View somewhere
// live, drawn or not:
// - a Slot's View, while its workspace is materialized. A tab that isn't
//   selected or is filtered out by project keeps its state. Removing the Slot, closing or keeping the
//   workspace, and closing the window release it. A Kept Workspace's Views
//   start again when it reopens: a terminal with a session re-attaches.
// - a View that isn't a Slot, with its owner: the sidebar's with its window,
//   and an immediate tree's
//   (command palette, queries) with that tree, which lives
//   while it is hot (rd_immediate_cfg_from_key).
// A move that changes a View's address (into another owner, which may give
// it another key) takes its state along (rd_view_moved), as a keep-previous
// rebind takes the replaced instance's to the previous instance's address.

internal B32
rd_view_node_is_live(CFG_Node *view)
{
  CFG_Node *root = cfg_node_root();
  for(CFG_Node *n = view; n != &cfg_nil_node; n = n->parent)
  {
    if(str8_match(n->string, str8_lit("detached_workspace"), 0)) { return 0; }
    if(n == root) { return 1; }
  }
  return 0;
}

internal void
rd_view_state_release(RD_ViewState *vs)
{
  U64 hash = u64_djb2_hash_from_str8(str8_struct(&vs->view));
  RD_ViewStateSlot *slot = &rd_state->view_state_slots[hash%rd_state->view_state_slots_count];
  DLLRemove_NP(slot->first, slot->last, vs, hash_next, hash_prev);
  if(rd_state->view_state_last_accessed == vs)
  {
    rd_state->view_state_last_accessed = &rd_nil_view_state;
  }
  // Its arenas can hold draw data this frame already links (a retained bucket
  // under dr_sub_bucket shares its batches), so they're freed after submit.
  SLLStackPush_N(rd_state->released_view_state, vs, hash_next);
}

internal void
rd_view_states_free_released(void)
{
  for(RD_ViewState *vs = rd_state->released_view_state, *next; vs != 0; vs = next)
  {
    next = vs->hash_next;
    if(vs->release_user_data) { vs->release_user_data(vs->user_data); }
    if(vs->held_cmd_arena) { arena_release(vs->held_cmd_arena); }
    if(vs->places_arena) { arena_release(vs->places_arena); }
    if(vs->place_asked_arena) { arena_release(vs->place_asked_arena); }
    for(RD_ArenaExt *ext = vs->first_arena_ext; ext != 0; ext = ext->next)
    {
      arena_release(ext->arena);
    }
    arena_release(vs->arena);
    SLLStackPush_N(rd_state->free_view_state, vs, hash_next);
  }
  rd_state->released_view_state = 0;
}

internal void
rd_view_states_release_unowned(void)
{
  for EachIndex(slot_idx, rd_state->view_state_slots_count)
  {
    for(RD_ViewState *vs = rd_state->view_state_slots[slot_idx].first, *next; vs != 0; vs = next)
    {
      next = vs->hash_next;
      B32 live = rd_view_node_is_live(rd_cfg_from_view(vs->view));
      if(!live) { rd_view_state_release(vs); }
    }
  }
}

internal void
rd_view_states_rekey(RD_ViewAddress from, RD_ViewAddress to)
{
  if(rd_view_address_match(from, to) || rd_state->view_state_slots_count == 0) { return; }
  U64 from_hash = u64_djb2_hash_from_str8(str8_struct(&from));
  U64 to_hash = u64_djb2_hash_from_str8(str8_struct(&to));
  RD_ViewStateSlot *from_slot = &rd_state->view_state_slots[from_hash%rd_state->view_state_slots_count];
  RD_ViewStateSlot *to_slot = &rd_state->view_state_slots[to_hash%rd_state->view_state_slots_count];
  for(RD_ViewState *vs = from_slot->first, *next; vs != 0; vs = next)
  {
    next = vs->hash_next;
    if(!rd_view_address_match(vs->view, from)) { continue; }
    // The View at `to` already has a state under this sub-key: it keeps it.
    B32 taken = 0;
    for(RD_ViewState *other = to_slot->first; other != 0 && !taken; other = other->hash_next)
    { taken = rd_view_address_match(other->view, to); }
    if(taken) { rd_view_state_release(vs); continue; }
    DLLRemove_NP(from_slot->first, from_slot->last, vs, hash_next, hash_prev);
    vs->view = to;
    DLLPushBack_NP(to_slot->first, to_slot->last, vs, hash_next, hash_prev);
  }
  rd_state->view_state_last_accessed = &rd_nil_view_state;
}

internal void
rd_view_states_release_view(RD_ViewAddress view)
{
  U64 hash = u64_djb2_hash_from_str8(str8_struct(&view));
  RD_ViewStateSlot *slot = &rd_state->view_state_slots[hash%rd_state->view_state_slots_count];
  for(RD_ViewState *vs = slot->first, *next; vs != 0; vs = next)
  {
    next = vs->hash_next;
    if(rd_view_address_match(vs->view, view)) { rd_view_state_release(vs); }
  }
}

internal void *
rd_view_user_data(RD_ViewState *vs, U64 size)
{
  if(size == 0) { return 0; }
  if(vs->user_data == 0)
  {
    vs->user_data = push_array(vs->arena, U8, size);
    vs->user_data_size = size;
  }
  // A View's state is its Renderer's, of the size the registry declares.
  AssertAlways(vs->user_data_size == size);
  return vs->user_data;
}

//- Renderer contexts

internal WH_ViewContext
wh_view_context_from_view(Arena *arena, RD_ViewAddress view, WH_Renderer *renderer, void *state, Rng2F32 rect)
{
  WH_ViewContext ctx = {0};
  uishell_store_view_slot(arena, rd_cfg_from_view(view), &ctx.slot, &ctx.spec, &ctx.status, &ctx.wait, &ctx.resolution);
  if(view.owner == RD_ViewOwnerKind_Transient) { ctx.status |= WH_SlotStatus_Floating; }
  ctx.state = state;
  ctx.state_size = state ? renderer->state_size : 0;
  ctx.settings.view = view;
  ctx.rect = rect;
  return ctx;
}

internal void
wh_view_ui_direct(WH_Renderer *renderer, RD_ViewAddress view, Rng2F32 rect)
{
  Temp scratch = scratch_begin(0, 0);
  RD_ViewState *vs = rd_view_state_from_view(view);
  WH_ViewContext ctx = wh_view_context_from_view(scratch.arena, view, renderer, rd_view_user_data(vs, renderer->state_size), rect);
  wh_slot_host_ui(renderer, &ctx, vs);
  scratch_end(scratch);
}

//- Slot Host
//
// Every Slot's View is drawn through its Slot Host (docs/design/
// subject-workspaces.md, "Slot Host"). A Slot that shows its content gets its
// Renderer with nothing around it. A Slot still waiting for content, with
// nothing of its own to show yet, gets a placeholder its Renderer words (its
// placeholder hook) instead of the Renderer, so nothing starts from a View
// Spec that isn't resolved; commands sent to it are held and replayed to the
// Renderer once it shows, unfiltered and in order, as the file view's
// `pending` replays them. A live instance whose content stops resolving keeps running, marked
// unverified by a line over its top edge and its tab's badge
// (uishell_store_notices).

// The most commands a waiting Slot holds; later ones are dropped, as input
// sent to content that never showed.
#define WH_SLOT_HOST_HELD_CMD_CAP 64

internal void
wh_slot_host_hold_cmds(RD_ViewState *vs)
{
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    if(vs->held_cmd_arena == 0)
    {
      vs->held_cmd_arena = arena_alloc();
      vs->held_cmds = push_array(vs->held_cmd_arena, UIShell_CmdList, 1);
    }
    if(vs->held_cmds->count < WH_SLOT_HOST_HELD_CMD_CAP)
    {
      uishell_cmd_list_push_new(vs->held_cmd_arena, vs->held_cmds, cmd->name, cmd->regs);
    }
  }
}

// Sends the commands a waiting Slot held, in order, to its View's Renderer;
// it gets them with the commands of the next frame.
internal void
wh_slot_host_replay_cmds(RD_ViewState *vs)
{
  if(vs->held_cmd_arena == 0) { return; }
  for(UIShell_CmdNode *n = vs->held_cmds->first; n; n = n->next) { uishell_push_stored_cmd(n->cmd.name, n->cmd.regs); }
  arena_release(vs->held_cmd_arena);
  vs->held_cmd_arena = 0;
  vs->held_cmds = 0;
}

// What a waiting Slot's placeholder says: its Renderer's words, with the
// Slot Host's generic ones for any it leaves empty.
internal WH_SlotPlaceholder
wh_slot_placeholder_from_ctx(Arena *arena, WH_Renderer *renderer, WH_ViewContext *ctx)
{
  WH_SlotPlaceholder p = {0};
  if(renderer->placeholder) { renderer->placeholder(arena, ctx, &p); }
  switch(ctx->wait)
  {
    default:
    case WH_SlotWait_Unavailable:
    {
      if(!p.title.size) { p.title = str8_lit("Waiting for this View's content"); }
      if(!p.detail.size) { p.detail = str8_lit("Its provider hasn't said what to show here yet. It fills in on its own once it does."); }
    } break;
    case WH_SlotWait_Held:
    {
      if(!p.title.size) { p.title = str8_lit("This View's content is held"); }
      if(!p.detail.size) { p.detail = str8_lit("Its provider is holding it. It fills in once the provider lets it go."); }
    } break;
    case WH_SlotWait_Failed:
    {
      if(!p.title.size) { p.title = str8_lit("This View's content couldn't be shown"); }
      if(!p.detail.size) { p.detail = str8_lit("Updating it failed."); }
    } break;
  }
  return p;
}

internal void
wh_slot_host_placeholder_ui(Arena *arena, WH_Renderer *renderer, WH_ViewContext *ctx)
{
  WH_SlotPlaceholder p = wh_slot_placeholder_from_ctx(arena, renderer, ctx);
  CFG_Node *view = rd_cfg_from_view(ctx->settings.view);
  Rng2F32 rect = ctx->rect;
  ui_set_next_pref_width(ui_px(dim_2f32(rect).x, 1));
  ui_set_next_pref_height(ui_px(dim_2f32(rect).y, 1));
  UI_Column UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_em(1.8f, 1)) UI_TextAlignment(UI_TextAlign_Center)
  {
    ui_spacer(ui_pct(1, 0));
    ui_label(p.title);
    UI_TagF("weak") { ui_label(p.detail); }
    if(ctx->wait == WH_SlotWait_Failed) UI_PrefWidth(ui_text_dim(8, 1))
    {
      UI_Row
      {
        ui_spacer(ui_pct(1, 0));
        if(ui_clicked(ui_buttonf("Retry###slot_host_retry"))) { uishell_store_act(view, UIShell_SlotAction_Retry); }
        ui_spacer(ui_pct(1, 0));
      }
    }
    ui_spacer(ui_pct(1, 0));
  }
}

internal void
wh_slot_host_content_ui(WH_Renderer *renderer, WH_ViewContext *ctx, RD_ViewState *vs)
{
  if(ctx->status & WH_SlotStatus_Waiting)
  {
    wh_slot_host_hold_cmds(vs);
    Temp scratch = scratch_begin(0, 0);
    wh_slot_host_placeholder_ui(scratch.arena, renderer, ctx);
    scratch_end(scratch);
    return;
  }
  wh_slot_host_replay_cmds(vs);
  renderer->ui(ctx);
  // An unverified instance gets a thin line over its top edge, drawn over
  // the content rather than beside it: its provider's resolution can come
  // and go often, and the content shouldn't resize each time. Its tab's
  // badge says what it means.
  if(ctx->status & WH_SlotStatus_Unverified)
  {
    F32 thickness = Max(2.f, floor_f32(ui_top_font_size()*0.15f));
    UI_TagF("bad_pop") UI_Rect(r2f32p(0, 0, dim_2f32(ctx->rect).x, thickness))
    { ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###slot_host_unverified"); }
  }
}

internal void
wh_slot_host_ui(WH_Renderer *renderer, WH_ViewContext *ctx, RD_ViewState *vs)
{
  // A Slot that follows a selection has its item's header over its content.
  UIShell_FollowFrame follow = {0};
  B32 follows = uishell_follow_begin(&follow, ctx);
  if(!follow.empty) { wh_slot_host_content_ui(renderer, ctx, vs); }
  if(follows) { uishell_follow_end(&follow, ctx); }
}

internal void *
wh_view_state_checked(WH_ViewContext *ctx, U64 size)
{
  // The registry declares each Renderer's state type; reading another is a bug.
  AssertAlways(ctx->state != 0 && ctx->state_size == size);
  return ctx->state;
}

internal String8
wh_view_setting(WH_ViewContext *ctx, String8 name)
{
  return rd_view_setting_from_view(ctx->settings.view, name);
}

internal B32
wh_view_setting_b32(WH_ViewContext *ctx, String8 name)
{
  return rd_view_setting_b32_from_view(ctx->settings.view, name);
}

internal U64
wh_view_setting_u64(WH_ViewContext *ctx, String8 name)
{
  return rd_view_setting_u64_from_view(ctx->settings.view, name);
}

WH_VIEW_UI_FUNCTION_DEF(null)
{
  (void)ctx;
}


internal UI_Key
rd_view_surface_key(RD_ViewAddress view)
{
  return ui_key_from_stringf(rd_view_ui_key(view), "###view_surface");
}

internal B32
rd_view_drag_preview_is_live(CFG_Node *view)
{
  RD_ViewRegistration *registration = rd_dock_view_from_name(view->string);
  return registration != 0 && (registration->traits & RD_ViewTrait_LiveDragPreview) != 0;
}

// The shell's own pages (RD_ViewTrait_QueryFocus): a new window's empty
// View, and a file View waiting to learn whether it is text or binary.

WH_VIEW_UI_FUNCTION_DEF(getting_started)
{
  Temp scratch = scratch_begin(0, 0);
  ui_set_next_flags(UI_BoxFlag_DefaultFocusNav);
  UI_Focus(UI_FocusKind_On) UI_WidthFill UI_HeightFill UI_NamedColumn(str8_lit("empty_view"))
    UI_Padding(ui_pct(1, 0)) UI_Focus(UI_FocusKind_Null)
  {
    //- rjf: icon & info
    UI_Padding(ui_em(2.f, 1.f)) UI_TagF("weak")
    {
      //- rjf: icon
      {
        F32 icon_dim = ui_top_font_size()*10.f;
        UI_PrefHeight(ui_px(icon_dim, 1.f))
          UI_Row
          UI_Padding(ui_pct(1, 0))
          UI_PrefWidth(ui_px(icon_dim, 1.f))
        {
          R_Handle texture = rd_state->icon_texture;
          Vec2S32 texture_dim = r_size_from_tex2d(texture);
          ui_image(texture, R_Tex2DSampleKind_Linear, r2f32p(0, 0, texture_dim.x, texture_dim.y), v4f32(1, 1, 1, 1), 0, str8_lit(""));
        }
      }
      
      //- rjf: info
      UI_Padding(ui_em(2.f, 1.f))
        UI_WidthFill UI_PrefHeight(ui_em(2.f, 1.f))
        UI_Row
        UI_Padding(ui_pct(1, 0))
        UI_TextAlignment(UI_TextAlign_Center)
        UI_PrefWidth(ui_text_dim(10, 1))
      {
        ui_label(str8_lit(BUILD_TITLE_STRING_LITERAL));
      }
    }
    
    //- rjf: targets state dependent helper
    B32 helper_built = 0;
    
    //- rjf: or text
    if(helper_built)
    {
      UI_TagF("weak")
        UI_PrefHeight(ui_em(2.25f, 1.f))
        UI_Row
        UI_Padding(ui_pct(1, 0))
        UI_TextAlignment(UI_TextAlign_Center)
        UI_WidthFill
        ui_labelf("- or -");
    }
    
    //- rjf: helper text for command lister activation
    UI_TagF("weak")
      UI_PrefHeight(ui_em(2.25f, 1.f)) UI_Row
      UI_PrefWidth(ui_text_dim(10, 1))
      UI_TextAlignment(UI_TextAlign_Center)
      UI_Padding(ui_pct(1, 0))
    {
      ui_labelf("use");
      UI_TextAlignment(UI_TextAlign_Center) rd_cmd_binding_buttons(str8_lit("open_palette"), str8_zero(), 1);
      ui_labelf("to search for commands and options");
    }
  }
  scratch_end(scratch);
}

WH_VIEW_UI_FUNCTION_DEF(pending)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_PendingViewState *state = wh_view_state(ctx, UIShell_PendingViewState);
  if(state->deferred_cmd_arena == 0)
  {
    state->deferred_cmd_arena = rd_push_view_arena();
  }
  rd_store_view_loading_info(1, 0, 0);
  
  // rjf: any commands sent to this view need to be deferred until loading is complete
  for(UIShell_Cmd *cmd = 0; uishell_next_view_cmd(&cmd);)
  {
    if(str8_match(cmd->name, str8_lit("goto_line"), 0) ||
       str8_match(cmd->name, str8_lit("goto_address"), 0) ||
       str8_match(cmd->name, str8_lit("center_cursor"), 0) ||
       str8_match(cmd->name, str8_lit("contain_cursor"), 0))
    {
      uishell_cmd_list_push_new(state->deferred_cmd_arena, &state->deferred_cmds, cmd->name, cmd->regs);
    }
  }
  
  // rjf: unpack view's target & hash
  RD_Source source = wh_view_source(scratch.arena, ctx);
  Rng1U64 range = r1u64(0, 1024);
  C_Key key = rd_key_from_source_range(source, range);
  U128 hash = c_hash_from_key(key, 0);
  
  // rjf: determine if hash's blob is ready, and which viewer to use
  B32 data_is_ready = 0;
  String8 new_view_name = {0};
  {
    Access *access = access_open();
    if(!u128_match(hash, u128_zero()))
    {
      String8 data = c_data_from_hash(access, hash);
      U64 num_utf8_bytes = 0;
      U64 num_unknown_bytes = 0;
      for(U64 idx = 0; idx < data.size && idx < range.max;)
      {
        UnicodeDecode decode = utf8_decode(data.str+idx, data.size-idx);
        if(decode.codepoint != max_U32 && (decode.inc > 1 ||
                                           (10 <= decode.codepoint && decode.codepoint <= 13) ||
                                           (32 <= decode.codepoint && decode.codepoint <= 126)))
        {
          num_utf8_bytes += decode.inc;
          idx += decode.inc;
        }
        else
        {
          num_unknown_bytes += 1;
          idx += 1;
        }
      }
      data_is_ready = 1;
      new_view_name = uishell_file_view_name_from_probe(num_utf8_bytes, num_unknown_bytes);
      // Text whose media type a Handler takes is that Handler's Renderer's
      // (markdown is Rich Text's).
      WH_Handler *handler = wh_handler_from_media_type(WH_Content_File, wh_media_type_from_path(source.name));
      if(str8_match(new_view_name, str8_lit("text"), 0) && handler->renderer.size) { new_view_name = handler->renderer; }
    }
    access_close(access);
  }
  
  // rjf: if we don't have a viewer, use the app's binary-data fallback.
  if(new_view_name.size == 0)
  {
    new_view_name = uishell_fallback_file_view_name();
  }
  
  // rjf: if data is ready and we have the name of a new visualizer,
  // dispatch deferred commands & change this view's string to be
  // that of the new visualizer.
  if(data_is_ready && new_view_name.size != 0)
  {
    for(UIShell_CmdNode *cmd_node = state->deferred_cmds.first;
        cmd_node != 0;
        cmd_node = cmd_node->next)
    {
      UIShell_Cmd *cmd = &cmd_node->cmd;
      uishell_push_stored_cmd(cmd->name, cmd->regs);
    }
    RD_ViewState *vs = rd_view_state_from_view(uishell_regs()->view);
    cfg_node_equip_string(rd_state->cfg, rd_cfg_from_view(uishell_regs()->view), new_view_name);
    for(RD_ArenaExt *ext = vs->first_arena_ext; ext != 0; ext = ext->next)
    {
      arena_release(ext->arena);
    }
    if(vs->release_user_data) { vs->release_user_data(vs->user_data); vs->release_user_data = 0; }
    vs->query_extras = 0;
    vs->place_count = 0;
    MemoryZeroStruct(&vs->place_asked);
    vs->places_listed = 0;
    arena_pop_to(vs->arena, vs->arena_reset_pos);
    vs->user_data = 0;
    vs->user_data_size = 0;
    vs->first_arena_ext = vs->last_arena_ext = 0;
  }
  
  // rjf: if we don't have a viewer, for whatever reason, then just
  // close the tab.
  if(data_is_ready && new_view_name.size == 0)
  {
    uishell_cmd("close_tab");
  }
  
  scratch_end(scratch);
}

internal void
rd_view_ui(Rng2F32 rect)
{
  ProfBeginFunction();
  RD_ViewAddress address = uishell_regs()->view;
  CFG_Node *view = rd_cfg_from_view(address);
  RD_ViewState *vs = rd_view_state_from_view(address);
  String8 expr_string = rd_expr_from_cfg(view);
  WH_Renderer *renderer = wh_renderer_from_name(view->string);

  // only views that declare a producer version are safe for shape-only
  // workspace preservation; any other view kind keeps its workspace on full
  // byte hashing
  if(!wh_renderer_has_trait(renderer, RD_ViewTrait_VersionedSurface))
  {
    rd_workspace_surface_mark_unversioned_view();
  }
  B32 view_is_floating = address.owner == RD_ViewOwnerKind_Transient;
  
  //////////////////////////////
  //- rjf: query extension
  //
  CFG_Node *query_root = cfg_node_child_from_string(view, str8_lit("query"));
  CFG_Node *input_root = cfg_node_child_from_string(query_root, str8_lit("input"));
  CFG_Node *cmd_root = cfg_node_child_from_string(query_root, str8_lit("cmd"));
  String8 current_input = input_root->first->string;
  B32 search_row_is_open = (vs->query_is_open);
  F32 search_row_open_t = ui_anim(ui_key_from_stringf(rd_view_ui_key(address), "search_row_open"),
                                  (F32)!!search_row_is_open,
                                  .initial = (F32)!!search_row_is_open,
                                  .epsilon = 0.01f,
                                  .rate    = rd_state->menu_animation_rate);
  if(search_row_open_t > 0.001f)
  {
    String8 cmd_name = cmd_root->first->string;
    RD_IconKind icon = rd_icon_kind_from_code_name(cmd_name);
    UIShell_AppCmdInfo cmd_info = uishell_app_cmd_info_from_string(cmd_name);
    
    //- rjf: store cfg's string into view's
    vs->query_string_size = Min(sizeof(vs->query_buffer), current_input.size);
    MemoryCopy(vs->query_buffer, current_input.str, vs->query_string_size);
    
    //- rjf: clamp cursor
    if(vs->query_cursor.column == 0)
    {
      vs->query_mark = txt_pt(1, 1);
      vs->query_cursor = txt_pt(1, vs->query_string_size+1);
    }
    
    //- rjf: determine dimensions
    F32 search_row_height_target = ui_top_px_height();
    F32 search_row_height = search_row_open_t*search_row_height_target;
    search_row_height = Min(search_row_height, dim_2f32(rect).y);
    rect.y0 += search_row_height;
    rect.y0 = floor_f32(rect.y0);
    
    //- rjf: build container
    UI_Box *search_row = &ui_nil_box;
    UI_PrefHeight(ui_px(search_row_height, 1.f))
    {
      search_row = ui_build_box_from_stringf(UI_BoxFlag_DrawSideBottom|UI_BoxFlag_DrawDropShadow, "###search");
    }
    
    //- rjf: build contents
    UI_Parent(search_row) UI_WidthFill UI_HeightFill UI_Focus(vs->query_is_open && !vs->contents_are_focused ? UI_FocusKind_On : UI_FocusKind_Off)
      RD_Font(cmd_info.query_flags & UIShell_QueryFlag_CodeInput ? RD_FontSlot_Code : RD_FontSlot_Main)
    {
      if(cmd_name.size != 0)
      {
        ui_spacer(ui_em(0.5f, 1.f));
        UI_TextAlignment(UI_TextAlign_Center)
          UI_Transparency(1-search_row_open_t)
          UI_PrefWidth(ui_em(3.f, 1.f))
          UI_TagF("weak")
          RD_Font(RD_FontSlot_Icons)
          ui_label(rd_icon_kind_text_table[icon == RD_IconKind_Null ? RD_IconKind_Find : icon]);
        UI_Transparency(1-search_row_open_t)
          RD_Font(RD_FontSlot_Main) UI_PrefWidth(ui_text_dim(1, 1))
          ui_label(rd_display_from_code_name(cmd_name));
        ui_spacer(ui_em(0.5f, 1.f));
      }
      RD_CellParams params = {0};
      {
        params.flags |= !!(cmd_info.query_flags & UIShell_QueryFlag_CodeInput) * RD_CellFlag_CodeContents;
        params.flags |= RD_CellFlag_Border;
        params.cursor               = &vs->query_cursor;
        params.mark                 = &vs->query_mark;
        params.edit_buffer          = vs->query_buffer;
        params.edit_string_size_out = &vs->query_string_size;
        params.edit_buffer_size     = sizeof(vs->query_buffer);
        params.pre_edit_value       = current_input;
      }
      UI_Transparency(1-search_row_open_t)
      {
        UI_Signal sig = rd_cellf(&params, "###search");
        if(ui_pressed(sig))
        {
          vs->query_is_open = 1;
          vs->contents_are_focused = 0;
          uishell_cmd("focus_panel");
        }
      }
      if(vs->query_extras != 0 && vs->user_data != 0) UI_Transparency(1-search_row_open_t)
      {
        vs->query_extras(vs->user_data);
      }
    }
    
    //- rjf: commit string to view
    if(input_root == &cfg_nil_node)
    {
      input_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, query_root, str8_lit("input"));
    }
    cfg_node_new_replace(rd_state->cfg, input_root, str8(vs->query_buffer, vs->query_string_size));
  }
  
  //////////////////////////////
  //- rjf: build main view container
  //
  UI_Box *view_container = &ui_nil_box;
  UI_WidthFill UI_HeightFill
  {
    UI_BoxFlags container_flags = 0;
    UI_Key container_key = ui_key_zero();
    // A dragged View keeps its size and draws into a texture, which the drag
    // floater shows scaled (#253); laying it out in the floater would resize
    // a terminal's session.
    B32 dragged = rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View &&
      rd_view_address_match(rd_state->drag_drop_regs->view, address) && !rd_view_drag_preview_is_live(view);
    if(DEV_draw_view_surfaces || DEV_crt_views || dragged)
    {
      container_flags |= UI_BoxFlag_RenderToSurface;
      container_key = rd_view_surface_key(address);
    }
    view_container = ui_build_box_from_key(container_flags, container_key);
    // Its content marked on the box that holds it, not only on a parent:
    // a dragged View's floater, a preview of it, walks from this box.
    uishell_placement_mark_content(view_container, view);
    if(DEV_crt_views)
    {
      view_container->surface_effect = str8_lit("crt");
      view_container->surface_effect_params[0] = v4f32(rd_tweak_f32_range("crt_scanline_intensity", 0.4f, 0.f, 1.f),
                                                       rd_tweak_f32_range("crt_curvature", 0.016981f, 0.f, 0.5f),
                                                       rd_tweak_f32_range("crt_vignette", 0.35f, 0.f, 2.f),
                                                       rd_tweak_f32_range("crt_aperture_mask", 0.5f, 0.f, 1.f));
      view_container->surface_effect_params[1] = v4f32(rd_tweak_f32_range("crt_rgb_shift_px", 0.75f, 0.f, 2.f),
                                                       rd_tweak_f32_range("crt_brightness", 1.15f, 0.5f, 1.8f),
                                                       0, 0);
    }
  }
  
  //////////////////////////////
  //- rjf: fill view container
  //
  UI_Parent(view_container)
    UI_FontSize(rd_font_size())
    UI_PrefHeight(ui_px(floor_f32(ui_top_font_size()*rd_setting_f32_from_name(str8_lit("row_height"))), 1.f))
  {
    Temp scratch = scratch_begin(0, 0);
    WH_ViewContext ctx = wh_view_context_from_view(scratch.arena, address, renderer, rd_view_user_data(vs, renderer->state_size), rect);
    
    ////////////////////////////
    //- rjf: the shell's own pages keep focus on their query bar
    //
    if(wh_renderer_has_trait(renderer, RD_ViewTrait_QueryFocus))
    {
      renderer->ui(&ctx);
    }
    
    ////////////////////////////
    //- rjf: a View's content
    //
    else
    {
      // rjf: peek presses, steal focus from query bar. This reads events
      // directly, so respect inert preview ancestors just as UI signals do.
      B32 interaction_ignored = 0;
      for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
      {
        if(p->flags & UI_BoxFlag_IgnoreInteraction) { interaction_ignored = 1; break; }
      }
      for(UI_Event *evt = 0; !interaction_ignored && ui_next_event(&evt);)
      {
        if(evt->kind == UI_EventKind_Press && contains_2f32(rect, evt->pos))
        {
          vs->contents_are_focused = 1;
          break;
        }
      }
      
      // rjf: 'pull out' button, if floating
      if(view_is_floating)
      {
        UI_Signal pull_out_sig = {0};
        UI_TagF(".") UI_TagF("tab") UI_Rect(r2f32p(floor_f32(ui_top_font_size()*1.5f),
                                                   floor_f32(ui_top_font_size()*1.5f),
                                                   floor_f32(ui_top_font_size()*1.5f + ui_top_font_size()*3.f),
                                                   floor_f32(ui_top_font_size()*1.5f + ui_top_font_size()*3.f)))
          UI_CornerRadius(floor_f32(ui_top_font_size()*1.5f))
          UI_TextAlignment(UI_TextAlign_Center)
          RD_Font(RD_FontSlot_Icons)
          UI_FontSize(floor_f32(ui_top_font_size()*0.9f))
        {
          UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|
                                                  UI_BoxFlag_Floating|
                                                  UI_BoxFlag_DrawText|
                                                  UI_BoxFlag_DrawBorder|
                                                  UI_BoxFlag_DrawBackground|
                                                  UI_BoxFlag_DrawActiveEffects|
                                                  UI_BoxFlag_DrawHotEffects,
                                                  "%S###pull_out",
                                                  rd_icon_kind_text_table[RD_IconKind_Window]);
          pull_out_sig = ui_signal_from_box(box);
        }
        if(ui_dragging(pull_out_sig) && !contains_2f32(pull_out_sig.box->rect, ui_mouse()))
        {
          rd_drag_begin(UIShell_ContextRegSlot_View);
        }
        if(ui_hovering(pull_out_sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
        {
          ui_state->tooltip_anchor_key = pull_out_sig.box->key;
          ui_labelf("Pull Out As New Tab");
        }
      }
      
      // rjf: build ui via hook
      if(!rd_state->headless_views || !wh_renderer_has_trait(renderer, RD_ViewTrait_Visualizer) ||
         (rd_state->headless_sections && wh_renderer_has_trait(renderer, RD_ViewTrait_Section)))
      {
        wh_slot_host_ui(renderer, &ctx, vs);
      }
    }
    scratch_end(scratch);
  }
  
  ////////////////////////////
  //- rjf: catchall completion controls
  //
  if(vs->query_is_open) UI_Focus(UI_FocusKind_On)
  {
    if(ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Cancel))
    {
      vs->query_is_open = 0;
      vs->query_string_size = 0;
    }
    // Shift+Enter in a search finds the previous match; the row stays open,
    // as Enter's search keeps it.
    if(ui_is_focus_active() && str8_match(rd_view_query_cmd(), str8_lit("search"), 0))
    {
      for(UI_Event *evt = 0; ui_next_event(&evt);)
      {
        if(evt->kind == UI_EventKind_Press && evt->key == WM_Key_Return && evt->modifiers == WM_Modifier_Shift)
        {
          ui_eat_event(evt);
          uishell_cmd("find_prev", .string = rd_view_query_input());
        }
      }
    }
    if(ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Accept))
    {
      String8 cmd_name = rd_view_query_cmd();
      String8 input = rd_view_query_input();
      UIShell_AppCmdInfo cmd_info = uishell_app_cmd_info_from_string(cmd_name);
      UIShell_RegsScope()
      {
        uishell_regs_fill_slot_from_string(uishell_context_reg_slot_from_app_reg_slot(cmd_info.query_slot), str8_zero(), input);
        uishell_cmd("complete_query");
      }
    }
  }
  
  vs->last_frame_index_built = rd_state->frame_index;
  ProfEnd();
}

////////////////////////////////
//~ rjf: View Building API

//- rjf: view info extraction

internal Arena *
rd_view_arena(void)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  return view_state->arena;
}

internal UI_ScrollPt2
rd_view_scroll_pos(void)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  return view_state->scroll_pos;
}

internal String8
rd_view_query_cmd(void)
{
  CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
  CFG_Node *query = cfg_node_child_from_string(view, str8_lit("query"));
  CFG_Node *cmd = cfg_node_child_from_string(query, str8_lit("cmd"));
  String8 string = cmd->first->string;
  return string;
}

internal String8
rd_view_query_input(void)
{
  CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
  CFG_Node *query = cfg_node_child_from_string(view, str8_lit("query"));
  CFG_Node *input = cfg_node_child_from_string(query, str8_lit("input"));
  String8 string = input->first->string;
  return string;
}

internal String8
rd_view_setting_from_name(String8 name)
{
  return rd_view_setting_from_view(uishell_regs()->view, name);
}

internal B32
rd_setting_b32_from_string(String8 string)
{
  WheelhouseSettingQuery query = {.saved = {rd_setting_text(string)}, .levels = 1u << WHEELHOUSE_SETTING_VIEW};
  return (B32)rd_setting_read(&query, WHEELHOUSE_SETTING_SWITCH).on;
}

internal U64
rd_setting_u64_from_string(String8 string)
{
  WheelhouseSettingQuery query = {.saved = {rd_setting_text(string)}, .levels = 1u << WHEELHOUSE_SETTING_VIEW};
  return (U64)rd_setting_read(&query, WHEELHOUSE_SETTING_COUNT).count;
}

internal B32
rd_view_setting_b32_from_name(String8 name)
{
  return rd_view_setting_b32_from_view(uishell_regs()->view, name);
}

internal U64
rd_view_setting_u64_from_name(String8 name)
{
  return rd_view_setting_u64_from_view(uishell_regs()->view, name);
}

internal RD_Source
wh_view_source(Arena *arena, WH_ViewContext *ctx)
{
  return rd_source_from_expr(arena, rd_expr_from_cfg(rd_cfg_from_view(ctx->settings.view)));
}

//- rjf: pushing/attaching view resources

internal void *
rd_view_state_by_size(U64 size)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  return rd_view_user_data(view_state, size);
}

internal Arena *
rd_push_view_arena(void)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  RD_ArenaExt *ext = push_array(view_state->arena, RD_ArenaExt, 1);
  ext->arena = arena_alloc();
  SLLQueuePush(view_state->first_arena_ext, view_state->last_arena_ext, ext);
  return ext->arena;
}

//- rjf: storing view-attached state

internal void
rd_store_view_expr_string(String8 string)
{
  CFG_Node *view = rd_cfg_from_view(uishell_regs()->view);
  CFG_Node *expr = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("expression"));
  cfg_node_new_replace(rd_state->cfg, expr, string);
}

internal void
rd_store_view_loading_info(B32 is_loading, U64 progress_u64, U64 progress_u64_target)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  B32 loading_state_is_new = (is_loading && view_state->loading_t_target != (F32)!!is_loading);
  view_state->loading_t_target = (F32)!!is_loading;
  view_state->loading_progress_v = progress_u64;
  view_state->loading_progress_v_target = progress_u64_target;
  if(loading_state_is_new || view_state->last_frame_index_built+1 < rd_state->frame_index)
  {
    view_state->loading_t = view_state->loading_t_target;
  }
}

internal void
rd_store_view_scroll_pos(UI_ScrollPt2 pos)
{
  RD_ViewState *view_state = rd_view_state_from_view(uishell_regs()->view);
  view_state->scroll_pos = pos;
}

internal void
rd_store_view_param(String8 key, String8 value)
{
  rd_view_setting_set(uishell_regs()->view, key, value);
}

internal void
rd_store_view_paramf(String8 key, char *fmt, ...)
{
  Temp scratch = scratch_begin(0, 0);
  va_list args;
  va_start(args, fmt);
  String8 string = push_str8fv(scratch.arena, fmt, args);
  rd_store_view_param(key, string);
  va_end(args);
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Window Functions

internal String8
rd_push_window_title(Arena *arena)
{
  CFG_Node *root = cfg_node_root();
  CFG_Node *project = cfg_node_child_from_string(root, str8_lit("project"));
  CFG_Node *name = cfg_node_child_from_string(project, str8_lit("name"));
  String8 project_name = name->first->string;
  if(project_name.size == 0)
  {
    String8 prof_path = rd_state->project_path;
    prof_path = str8_chop_last_dot(prof_path);
    project_name = str8_skip_last_slash(prof_path);
  }
  String8 result = push_str8f(arena, "%S%s%s", project_name, project_name.size != 0 ? " - " : "", BUILD_TITLE " (" BUILD_VERSION_STRING_LITERAL " " BUILD_RELEASE_PHASE_STRING_LITERAL ")");
  return result;
}

internal CFG_Node *
rd_window_from_cfg(CFG_Node *cfg)
{
  CFG_Node *result = &cfg_nil_node;
  for(CFG_Node *c = cfg; c != &cfg_nil_node; c = c->parent)
  {
    if(c->parent->parent == cfg_node_root() && str8_match(c->string, str8_lit("window"), 0))
    {
      result = c;
      break;
    }
  }
  return result;
}

// Whether keys go to the window's own controls or an open menu, not its content.
internal B32
rd_window_chrome_has_keys(RD_WindowState *ws)
{
  return ws->menu_bar_focused || ws->tool_strip_focused || (ws->ui && ws->ui->menus[0].open);
}

internal RD_WindowState *
rd_window_state_from_cfg__existing(CFG_Node *cfg)
{
  CFG_Node *window_cfg = rd_window_from_cfg(cfg);
  CFG_ID id = window_cfg->id;
  RD_WindowState *ws = &rd_nil_window_state;
  if(id != 0)
  {
    if(id == rd_state->window_state_last_accessed_id &&
       id == rd_state->window_state_last_accessed->cfg_id)
    {
      ws = rd_state->window_state_last_accessed;
    }
    else
    {
      U64 hash = u64_djb2_hash_from_str8(str8_struct(&id));
      U64 slot_idx = hash%rd_state->window_state_slots_count;
      RD_WindowStateSlot *slot = &rd_state->window_state_slots[slot_idx];
      for(RD_WindowState *w = slot->first; w != 0; w = w->hash_next)
      {
        if(w->cfg_id == id)
        {
          ws = w;
          break;
        }
      }
    }
  }
  return ws;
}

////////////////////////////////
//~ rjf: View Surface Effects

// each effect, generated from native/src/effects/*.slang by tools/generate-shaders.py;
// only this build's backend gets real sources
#include "effects/generated/effects_embed.h"

internal R_Handle
rd_effect_from_name(String8 name)
{
  // effects are global & few; a tiny lazily-filled table suffices. misses are
  // remembered too, so a bad name doesn't retry compilation every frame.
  local_persist struct {U64 name_hash; R_Handle handle; B32 attempted;} cache[16] = {0};
  U64 name_hash = u64_hash_from_seed_str8(5381, name);
  R_Handle result = {0};
  for(U64 idx = 0; idx < ArrayCount(cache); idx += 1)
  {
    if(cache[idx].attempted && cache[idx].name_hash == name_hash)
    {
      result = cache[idx].handle;
      break;
    }
    if(!cache[idx].attempted)
    {
      for(U64 efx_idx = 0; efx_idx < ArrayCount(efx_embedded_effects); efx_idx += 1)
      {
        if(str8_match(efx_embedded_effects[efx_idx].name, name, 0))
        {
          result = r_effect_alloc(name, &efx_embedded_effects[efx_idx].sources);
          break;
        }
      }
      cache[idx].name_hash = name_hash;
      cache[idx].handle = result;
      cache[idx].attempted = 1;
      break;
    }
  }
  return result;
}

internal RD_SurfaceCacheNode *
rd_window_surface_node_from_key(RD_WindowState *ws, U64 key, Vec2S32 size)
{
  U64 surface_begin_us = rd_state->frame_metrics != 0 ? now_time_us() : 0;
  RD_SurfaceCacheNode *node = 0;
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next)
  {
    if(n->key == key)
    {
      node = n;
      break;
    }
  }
  if(node != 0 && (node->size.x != size.x || node->size.y != size.y))
  {
    r_tex2d_release(node->texture);
    node->texture = r_tex2d_alloc_render_target(size);
    if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->surface_allocations++; }
    node->size = size;
    node->rendered_hash = 0;
  }
  if(node == 0)
  {
    node = ws->free_surface_cache_node;
    if(node != 0)
    {
      SLLStackPop(ws->free_surface_cache_node);
    }
    else
    {
      node = push_array(ws->arena, RD_SurfaceCacheNode, 1);
    }
    node->key = key;
    node->workspace_content_version = 0;
    node->last_render_frame_index = 0;
    node->texture = r_tex2d_alloc_render_target(size);
    if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->surface_allocations++; }
    node->size = size;
    node->rendered_hash = 0;
    node->last_was_preserved = 0;
    node->retained = 0;
    SLLStackPush(ws->first_surface_cache_node, node);
  }
  node->last_use_frame_index = rd_state->frame_index;
  if(rd_state->frame_metrics != 0)
  { rd_state->frame_metrics->surface_us += now_time_us()-surface_begin_us; }
  return node;
}

internal RD_SurfaceCacheNode *
rd_window_surface_node_lookup(RD_WindowState *ws, U64 key)
{
  RD_SurfaceCacheNode *node = 0;
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next)
  {
    if(n->key == key)
    {
      node = n;
      break;
    }
  }
  return node;
}

// What a window's surface cache believes is drawn. A build whose frame is not
// presented draws nothing, so it must not change that belief: a texture first
// filled by such a build would otherwise be composited empty, until its content
// changed again.
typedef struct RD_SurfaceDrawnMark RD_SurfaceDrawnMark;
struct RD_SurfaceDrawnMark
{
  RD_SurfaceCacheNode *node;
  U64 key;
  R_Handle texture;
  U64 rendered_hash;
  B32 last_was_preserved;
  U64 workspace_content_version;
  U64 last_render_frame_index;
};

typedef struct RD_SurfaceDrawnMarks RD_SurfaceDrawnMarks;
struct RD_SurfaceDrawnMarks
{
  RD_SurfaceDrawnMark *v;
  U64 count;
};

internal RD_SurfaceDrawnMarks
rd_window_surface_drawn_marks(Arena *arena, RD_WindowState *ws)
{
  RD_SurfaceDrawnMarks marks = {0};
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next) { marks.count += 1; }
  marks.v = push_array(arena, RD_SurfaceDrawnMark, marks.count);
  U64 idx = 0;
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next, idx += 1)
  {
    marks.v[idx] = (RD_SurfaceDrawnMark){n, n->key, n->texture, n->rendered_hash,
      n->last_was_preserved, n->workspace_content_version, n->last_render_frame_index};
  }
  return marks;
}

internal void
rd_window_surface_drawn_marks_restore(RD_WindowState *ws, RD_SurfaceDrawnMarks marks)
{
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next)
  {
    RD_SurfaceDrawnMark *mark = 0;
    for(U64 idx = 0; idx < marks.count && mark == 0; idx += 1)
    {
      if(marks.v[idx].node == n && marks.v[idx].key == n->key && r_handle_match(marks.v[idx].texture, n->texture))
      { mark = &marks.v[idx]; }
    }
    if(mark != 0)
    {
      n->rendered_hash = mark->rendered_hash;
      n->last_was_preserved = mark->last_was_preserved;
      n->workspace_content_version = mark->workspace_content_version;
      n->last_render_frame_index = mark->last_render_frame_index;
    }
    else
    {
      // Allocated or resized by this build: its texture holds nothing yet.
      // (A node the build freed is no longer in the list, so it is skipped.)
      n->rendered_hash = 0;
      n->last_was_preserved = 0;
      n->workspace_content_version = 0;
      n->last_render_frame_index = 0;
    }
  }
}

internal RD_WorkspaceSurfaceEntry *
rd_workspace_surface_entry_from_box_key(RD_WindowState *ws, U64 box_key)
{
  RD_WorkspaceSurfaceEntry *entry = 0;
  if(box_key != 0)
  {
    for(U64 i = 0; i < ws->workspace_surface_entry_count; i += 1)
    {
      if(ws->workspace_surface_entries[i].box_key == box_key)
      {
        entry = &ws->workspace_surface_entries[i];
        break;
      }
    }
  }
  return entry;
}

internal void
rd_workspace_surface_contribute_version(U64 version)
{
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window));
  if(ws != &rd_nil_window_state && ws->active_workspace_surface_entry != 0)
  {
    U64 buffer[2] = {ws->active_workspace_surface_entry->content_version_accum, version};
    ws->active_workspace_surface_entry->content_version_accum = u64_hash_from_str8(str8((U8 *)buffer, sizeof(buffer)));
  }
}

internal void
rd_workspace_surface_mark_unversioned_view(void)
{
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window));
  if(ws != &rd_nil_window_state && ws->active_workspace_surface_entry != 0)
  {
    ws->active_workspace_surface_entry->has_unversioned_views = 1;
  }
}

internal void
rd_workspace_preview_demand_push(RD_WindowState *ws, U64 workspace_id, F32 width_pt)
{
  RD_WorkspacePreviewDemand *demand = 0;
  for(RD_WorkspacePreviewDemand *d = ws->first_workspace_preview_demand; d != 0; d = d->next)
  {
    if(d->workspace_id == workspace_id)
    {
      demand = d;
      break;
    }
  }
  if(demand == 0)
  {
    demand = push_array(ws->arena, RD_WorkspacePreviewDemand, 1);
    demand->workspace_id = workspace_id;
    SLLStackPush(ws->first_workspace_preview_demand, demand);
  }
  if(demand->frame_index != rd_state->frame_index)
  {
    demand->width_pt = 0;
    demand->frame_index = rd_state->frame_index;
  }
  demand->width_pt = Max(demand->width_pt, width_pt);
}

internal B32
rd_workspace_preview_is_demanded(RD_WindowState *ws, U64 workspace_id)
{
  for(RD_WorkspacePreviewDemand *d = ws->first_workspace_preview_demand; d; d = d->next)
  {
    if(d->workspace_id == workspace_id && d->width_pt > 0 && d->frame_index + 2 >= rd_state->frame_index)
    { return 1; }
  }
  return 0;
}

internal F32
rd_workspace_preview_demand_width(RD_WindowState *ws, U64 workspace_id)
{
  // default when nothing registered recently; demands registered during build
  // are read at draw time the same frame, & last frame's demand bridges gaps
  F32 width_pt = 256.f;
  for(RD_WorkspacePreviewDemand *d = ws->first_workspace_preview_demand; d != 0; d = d->next)
  {
    if(d->workspace_id == workspace_id &&
       d->width_pt > 0 &&
       d->frame_index + 2 >= rd_state->frame_index)
    {
      width_pt = d->width_pt;
      break;
    }
  }
  // quantize to avoid realloc churn while e.g. dragging the sidebar boundary
  width_pt = ceil_f32(width_pt/64.f)*64.f;
  width_pt = Clamp(128.f, width_pt, 1024.f);
  return width_pt;
}

internal Vec2S32
rd_workspace_surface_size(RD_WindowState *ws, RD_WorkspaceSurfaceEntry *ws_entry, Rng2F32 surface_rect)
{
  F32 backing_scale = wm_window_facts(ws->os)->backing_scale;
  // non-visible workspace surfaces render at reduced resolution: they're
  // only ever consumed as previews, & this quarters their memory
  if(ws_entry != 0 && !ws_entry->composite && !ws_entry->full_res)
  {
    if(rd_state->preview_surface_budget)
    {
      // Keep the workspace's logical layout unchanged. Only its offscreen
      // target follows quantized display demand; the selected workspace
      // stays full resolution throughout the zoom transition.
      F32 content_width = dim_2f32(surface_rect).x*(ws->workspace_content_uv.x1 - ws->workspace_content_uv.x0);
      F32 demand_width = rd_workspace_preview_demand_width(ws, ws_entry->workspace_id);
      backing_scale *= Min(1.f, demand_width/Max(1.f, content_width));
    }
    else
    {
      backing_scale *= 0.5f;
    }
  }
  Vec2F32 surface_dim = dim_2f32(surface_rect);
  Vec2S32 result = v2s32((S32)ceil_f32(surface_dim.x*backing_scale),
                          (S32)ceil_f32(surface_dim.y*backing_scale));
  return result;
}

// Producer versions do not describe the workspace chrome's layout/animation.
// Fold that state in after layout so those redraws use the same admission queue.
internal U64
rd_workspace_surface_layout_version(UI_Box *root, U64 version)
{
  for(UI_Box *box = root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, root).next)
  {
    F32 animation[] = {box->squish, box->transparency, box->hot_t, box->active_t,
                       box->disabled_t, box->focus_hot_t, box->focus_active_t,
                       box->focus_active_disabled_t};
    version = u64_hash_from_seed_str8(version, str8_struct(&box->rect));
    version = u64_hash_from_seed_str8(version, str8_struct(&animation));
  }
  return version;
}

// Admit the oldest pending previews first. UI/provider work is independent of
// this decision; only conversion of a workspace subtree into pixels is queued.
// The previews chosen last frame for this one go first: their views built new
// content this frame on that promise (rd_workspace_surface_admitted).
internal void
rd_workspace_surface_schedule(RD_WindowState *ws)
{
  for(U64 i = 0; i < ws->workspace_surface_entry_count; i += 1)
  {
    RD_WorkspaceSurfaceEntry *entry = &ws->workspace_surface_entries[i];
    entry->defer_render = 0;
    UI_Box *box = ui_box_from_key((UI_Key){{entry->box_key}});
    entry->content_version_accum = rd_workspace_surface_layout_version(box, entry->content_version_accum);
    if(entry->composite || entry->full_res) { continue; }
    RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, entry->box_key);
    Vec2S32 size = rd_workspace_surface_size(ws, entry, pad_2f32(box->rect, 2.f));
    entry->defer_render = node == 0 || node->rendered_hash == 0 ||
                          node->size.x != size.x || node->size.y != size.y ||
                          (!entry->has_unversioned_views && node->workspace_content_version != entry->content_version_accum);
  }
  U64 admitted = 0;
  if(ws->workspace_surface_admit_frame == rd_state->frame_index)
  {
    for(U64 k = 0; k < ws->workspace_surface_admit_count; k += 1)
    {
      RD_WorkspaceSurfaceEntry *entry = rd_workspace_surface_entry_from_box_key(ws, ws->workspace_surface_admit_keys[k]);
      // A promised preview that no longer needs drawing gives its slot to the
      // queue below; nothing is lost.
      if(entry == 0 || !entry->defer_render) { continue; }
      entry->defer_render = 0;
      admitted += 1;
      if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->surface_admissions++; }
    }
  }
  // Fill this frame's remaining slots, then choose next frame's first ones
  // from what still waits.
  ws->workspace_surface_admit_count = 0;
  ws->workspace_surface_admit_frame = rd_state->frame_index + 1;
  for(U64 slot = admitted; slot < 2*RD_WORKSPACE_SURFACE_ADMISSIONS; slot += 1)
  {
    RD_WorkspaceSurfaceEntry *oldest = 0;
    U64 oldest_frame = max_U64;
    for(U64 i = 0; i < ws->workspace_surface_entry_count; i += 1)
    {
      RD_WorkspaceSurfaceEntry *entry = &ws->workspace_surface_entries[i];
      if(!entry->defer_render) { continue; }
      B32 chosen = 0;
      for(U64 k = 0; k < ws->workspace_surface_admit_count; k += 1)
      {
        if(ws->workspace_surface_admit_keys[k] == entry->box_key) { chosen = 1; break; }
      }
      if(chosen) { continue; }
      RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, entry->box_key);
      U64 frame = node != 0 ? node->last_render_frame_index : 0;
      if(oldest == 0 || frame < oldest_frame)
      {
        oldest = entry;
        oldest_frame = frame;
      }
    }
    if(oldest == 0) { break; }
    if(slot < RD_WORKSPACE_SURFACE_ADMISSIONS)
    {
      oldest->defer_render = 0;
      if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->surface_admissions++; }
    }
    else
    {
      ws->workspace_surface_admit_keys[ws->workspace_surface_admit_count++] = oldest->box_key;
    }
  }
}

// Whether the surface being built is certain to be drawn this frame: it isn't
// a queued preview, or last frame's schedule chose it to go first.
internal B32
rd_workspace_surface_admitted(RD_WindowState *ws, RD_WorkspaceSurfaceEntry *entry)
{
  if(entry == 0 || entry->composite || entry->full_res || !rd_state->preview_render_budget) { return 1; }
  if(uishell_capture_renders(ws, entry->workspace_id)) { return 1; }
  if(ws->workspace_surface_admit_frame != rd_state->frame_index) { return 0; }
  for(U64 k = 0; k < ws->workspace_surface_admit_count; k += 1)
  {
    if(ws->workspace_surface_admit_keys[k] == entry->box_key) { return 1; }
  }
  return 0;
}

internal U64
rd_workspace_preview_surface_key(U64 workspace_id)
{
  // surface cache keys are usually box keys; previews are cached per workspace
  // rather than per box, so derive the key the same way box keys are made, from
  // a namespacing key string
  return ui_key_from_stringf(ui_key_zero(), "workspace_preview_surface_%I64u", workspace_id).u64[0];
}

typedef struct RD_WorkspacePreviewDraw RD_WorkspacePreviewDraw;
struct RD_WorkspacePreviewDraw
{
  RD_SurfaceCacheNode *node;
  B32 keep_aspect;
  B32 workspace_surface;
  Rng2F32 src_uv; // subrect of the surface to show ({0,0,1,1} = whole)
  // The box whose subtree the texture holds, for an image's capture walk
  // to draw instead (uishell_capture_nest_begin): a workspace's wrapper,
  // the texture its content (ws->workspace_content_uv); or a View's.
  UI_Key source;
  B32 source_is_workspace;
};

internal UI_BOX_CUSTOM_DRAW(rd_workspace_preview_box_draw)
{
  RD_WorkspacePreviewDraw *draw = (RD_WorkspacePreviewDraw *)user_data;
  if(draw != 0 && draw->node != 0 && !r_handle_match(draw->node->texture, r_handle_zero()))
  {
    Rng2F32 dst = pad_2f32(box->rect, -1.f);
    if(draw->keep_aspect && draw->node->size.x > 0 && draw->node->size.y > 0)
    {
      Vec2F32 available = dim_2f32(dst);
      F32 aspect = (F32)draw->node->size.x/(F32)draw->node->size.y;
      Vec2F32 size = v2f32(Min(available.x, available.y*aspect), Min(available.y, available.x/aspect));
      dst.p0 = add_2f32(dst.p0, scale_2f32(sub_2f32(available, size), 0.5f));
      dst.p1 = add_2f32(dst.p0, size);
    }
    DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
    {
      dr_surface_img_sub(draw->node->texture, dst, draw->workspace_surface ? draw->node->workspace_content_uv : draw->src_uv, v4f32(1, 1, 1, 1), 0, 0, 0);
    }
  }
}

// The drag floater for a dragged View: its title over its own texture,
// scaled (#253). The View keeps drawing at its real size in its panel
// (rd_view_ui renders it to a surface while dragged); a View not on screen,
// such as a background tab, shows its title alone. A View that is harmless
// to lay out again (RD_ViewTrait_LiveDragPreview) is shown live instead.
internal void
rd_drag_view_floater_ui(RD_WindowState *ws, RD_ViewAddress address)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *view = rd_cfg_from_view(address);
  UI_Size main_width = ui_top_pref_width();
  UI_Size main_height = ui_top_pref_height();
  UI_TextAlign main_text_align = ui_top_text_alignment();
  RD_SurfaceCacheNode *surface = rd_window_surface_node_lookup(ws, rd_view_surface_key(address).u64[0]);
  if(surface != 0 && (r_handle_match(surface->texture, r_handle_zero()) || surface->size.x <= 0 || surface->size.y <= 0)) { surface = 0; }
  B32 live = rd_view_drag_preview_is_live(view);
  if(live) { surface = 0; }
  F32 preview_width = ui_top_font_size()*(live ? 60.f : 30.f);
  F32 preview_height = surface ? Clamp(ui_top_font_size()*6.f, preview_width*surface->size.y/surface->size.x, ui_top_font_size()*22.f) : 0;
  UI_Tooltip
    UI_PrefWidth(main_width)
    UI_PrefHeight(main_height)
    UI_TextAlignment(main_text_align)
  {
    ui_state->tooltip_can_overflow_window = 1;
    ui_set_next_pref_width(ui_px(preview_width, 1.f));
    ui_set_next_pref_height(ui_children_sum(1.f));
    ui_set_next_child_layout_axis(Axis2_Y);
    UI_Box *container = ui_build_box_from_key(0, ui_key_zero());
    UI_Parent(container)
    {
      UI_Row UI_PrefWidth(ui_text_dim(10, 1))
      {
        DR_FStrList fstrs = rd_title_fstrs_from_cfg(scratch.arena, view, 0);
        UI_Box *name_box = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
        ui_box_equip_display_fstrs(name_box, &fstrs);
      }
      // Where it's over can't take it (#282): say why.
      String8 refusal = rd_drag_refusal_text(scratch.arena);
      if(refusal.size) UI_TagF("bad_pop") UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_em(1.8f, 1)) UI_TextPadding(ui_top_font_size()*0.5f)
      {
        ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText, "%S###drag_refusal_row", refusal);
      }
      if(live)
      {
        ui_set_next_pref_width(ui_pct(1, 0));
        ui_set_next_pref_height(ui_em(40.f, 1.f));
        ui_set_next_child_layout_axis(Axis2_Y);
        UI_Box *view_preview_container = ui_build_box_from_stringf(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clip, "###view_preview_container");
        uishell_placement_mark_content(view_preview_container, view);
        UI_Parent(view_preview_container) UI_Focus(UI_FocusKind_Off) UI_WidthFill
        {
          rd_view_ui(view_preview_container->rect);
        }
      }
      else if(surface)
      {
        ui_set_next_pref_width(ui_pct(1, 0));
        ui_set_next_pref_height(ui_px(preview_height, 1.f));
        UI_Box *view_preview = ui_build_box_from_stringf(UI_BoxFlag_DrawBorder|UI_BoxFlag_Clip, "###view_preview_container");
        RD_WorkspacePreviewDraw *preview = push_array(ui_build_arena(), RD_WorkspacePreviewDraw, 1);
        preview->node = surface; preview->src_uv = r2f32p(0, 0, 1, 1); preview->keep_aspect = 1;
        preview->source = rd_view_surface_key(address);
        ui_box_equip_custom_draw(view_preview, rd_workspace_preview_box_draw, preview);
      }
    }
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Workspace Cover Flow

typedef struct RD_CoverFlowCard RD_CoverFlowCard;
struct RD_CoverFlowCard
{
  U64 workspace_id;
  R_Handle texture;
  Mat4x4F32 xform;
  Mat4x4F32 refl_xform;
  F32 row_p;
};

typedef struct RD_CoverFlowDrawData RD_CoverFlowDrawData;
struct RD_CoverFlowDrawData
{
  Mat4x4F32 view;
  Mat4x4F32 projection;
  R_Handle card_vertices;
  R_Handle refl_vertices;
  R_Handle quad_indices;
  Vec4F32 tex_remap; // workspace-content subrect of the wrapper surface
  RD_CoverFlowCard *cards;
  U64 *draw_order;   // far-to-near, for deterministic blending
  U64 card_count;
};

// transform a point by a column-major-stored matrix, exactly as the mesh
// vertex shader does (clip = (P*V) * (inst * v))
internal Vec4F32
rd_coverflow_transform(Mat4x4F32 *m, Vec4F32 v)
{
  Vec4F32 result;
  result.x = m->v[0][0]*v.x + m->v[1][0]*v.y + m->v[2][0]*v.z + m->v[3][0]*v.w;
  result.y = m->v[0][1]*v.x + m->v[1][1]*v.y + m->v[2][1]*v.z + m->v[3][1]*v.w;
  result.z = m->v[0][2]*v.x + m->v[1][2]*v.y + m->v[2][2]*v.z + m->v[3][2]*v.w;
  result.w = m->v[0][3]*v.x + m->v[1][3]*v.y + m->v[2][3]*v.z + m->v[3][3]*v.w;
  return result;
}

// lazily-built shared card geometry. MeshVertex layout: pos3, normal3, tex2, col3.
// the card quad is a unit square centered on the origin (y up, texcoord v=0 at the
// top); the reflection quad shares positions but flips v & fades its vertex colors
// toward black, so it reads as a mirror on a dark floor with no shader support
internal void
rd_coverflow_meshes(R_Handle *card_vertices_out, R_Handle *refl_vertices_out, R_Handle *quad_indices_out)
{
  local_persist B32 made = 0;
  local_persist R_Handle card_vertices = {0};
  local_persist R_Handle refl_vertices = {0};
  local_persist R_Handle quad_indices = {0};
  if(!made)
  {
    made = 1;
    F32 card[] =
    {
      // x      y     z    nx ny nz   u  v    r    g    b
      -0.5f,  0.5f, 0.f,  0, 0, 1,   0, 0,  1.f, 1.f, 1.f,
       0.5f,  0.5f, 0.f,  0, 0, 1,   1, 0,  1.f, 1.f, 1.f,
       0.5f, -0.5f, 0.f,  0, 0, 1,   1, 1,  1.f, 1.f, 1.f,
      -0.5f, -0.5f, 0.f,  0, 0, 1,   0, 1,  1.f, 1.f, 1.f,
    };
    F32 refl_top = 0.16f;
    F32 refl_bot = 0.0f;
    F32 refl[] =
    {
      -0.5f,  0.5f, 0.f,  0, 0, 1,   0, 1,  refl_top, refl_top, refl_top,
       0.5f,  0.5f, 0.f,  0, 0, 1,   1, 1,  refl_top, refl_top, refl_top,
       0.5f, -0.5f, 0.f,  0, 0, 1,   1, 0,  refl_bot, refl_bot, refl_bot,
      -0.5f, -0.5f, 0.f,  0, 0, 1,   0, 0,  refl_bot, refl_bot, refl_bot,
    };
    U32 indices[] = {0, 1, 2, 0, 2, 3};
    card_vertices = r_buffer_alloc(R_ResourceKind_Static, sizeof(card), card);
    refl_vertices = r_buffer_alloc(R_ResourceKind_Static, sizeof(refl), refl);
    quad_indices = r_buffer_alloc(R_ResourceKind_Static, sizeof(indices), indices);
  }
  *card_vertices_out = card_vertices;
  *refl_vertices_out = refl_vertices;
  *quad_indices_out = quad_indices;
}

internal UI_BOX_CUSTOM_DRAW(rd_workspace_coverflow_box_draw)
{
  RD_CoverFlowDrawData *data = (RD_CoverFlowDrawData *)user_data;
  R_PassParams_Geo3D *pass = dr_geo3d_begin(box->rect, data->view, data->projection);
  pass->clip = box->rect;
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    // far-to-near so alpha blending composites correctly: all reflections
    // first (they sit behind the row), then cards, outermost deck inward
    for(U64 order_idx = 0; order_idx < data->card_count; order_idx += 1)
    {
      RD_CoverFlowCard *card = &data->cards[data->draw_order[order_idx]];
      R_Mesh3DInst *inst = dr_mesh(data->refl_vertices, data->quad_indices, R_GeoTopologyKind_Triangles, R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB, card->texture, 1, card->refl_xform);
      inst->albedo_tex_remap = data->tex_remap;
    }
    for(U64 order_idx = 0; order_idx < data->card_count; order_idx += 1)
    {
      RD_CoverFlowCard *card = &data->cards[data->draw_order[order_idx]];
      R_Mesh3DInst *inst = dr_mesh(data->card_vertices, data->quad_indices, R_GeoTopologyKind_Triangles, R_GeoVertexFlag_TexCoord|R_GeoVertexFlag_RGB, card->texture, 1, card->xform);
      inst->albedo_tex_remap = data->tex_remap;
    }
  }
}

internal void
rd_window_surface_cache_evict(RD_WindowState *ws)
{
  for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node, *next = 0, **prev_next = &ws->first_surface_cache_node;
      n != 0;
      n = next)
  {
    next = n->next;
    if(!n->retained && n->last_use_frame_index < rd_state->frame_index)
    {
      r_tex2d_release(n->texture);
      *prev_next = n->next;
      SLLStackPush(ws->free_surface_cache_node, n);
    }
    else
    {
      prev_next = &n->next;
    }
  }
}

internal RD_WindowState *
rd_window_state_from_cfg(CFG_Node *cfg)
{
  //- rjf: unpack
  CFG_Node *window_cfg = rd_window_from_cfg(cfg);
  CFG_ID id = window_cfg->id;
  
  //- rjf: scan for existing window
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg);
  
  //- rjf: allocate/open new window if one was not found
  if(window_cfg != &cfg_nil_node && ws == &rd_nil_window_state)
  {
    Temp scratch = scratch_begin(0, 0);
    
    // rjf: unpack configuration options
    B32 has_pos = 0;
    Vec2F32 pos = {0};
    Vec2F32 size = {0};
    WM_Monitor preferred_monitor = {0};
    {
      CFG_Node *pos_cfg = cfg_node_child_from_string(window_cfg, str8_lit("pos"));
      has_pos = (pos_cfg != &cfg_nil_node);
      CFG_Node *size_cfg = cfg_node_child_from_string(window_cfg, str8_lit("size"));
      CFG_Node *monitor_cfg = cfg_node_child_from_string(window_cfg, str8_lit("monitor"));
      pos.x = (F32)f64_from_str8(pos_cfg->first->string);
      pos.y = (F32)f64_from_str8(pos_cfg->first->next->string);
      size.x = (F32)f64_from_str8(size_cfg->first->string);
      size.y = (F32)f64_from_str8(size_cfg->first->next->string);
      WM_MonitorArray monitors = wm_push_monitors_array(scratch.arena);
      for EachIndex(idx, monitors.count)
      {
        String8 monitor_name = wm_name_from_monitor(scratch.arena, monitors.v[idx]);
        if(str8_match(monitor_name, monitor_cfg->first->string, StringMatchFlag_CaseInsensitive))
        {
          preferred_monitor = monitors.v[idx];
          break;
        }
      }
    }
    
    // rjf: allocate window
    ws = rd_state->free_window_state;
    if(ws != 0)
    {
      SLLStackPop_N(rd_state->free_window_state, order_next);
    }
    else
    {
      ws = push_array_no_zero(rd_state->arena, RD_WindowState, 1);
    }
    MemoryZeroStruct(ws);
    
    // rjf: fill out window
    ws->cfg_id = id;
    // A window has its Window ID from when it opens.
    uishell_window_id_from_cfg(window_cfg);
    ws->arena = arena_alloc();
    ws->root_controlled_split_initialized = 1;
    ws->root_controlled_split_selected_workspace_id = id;
    {
      String8 title = rd_push_window_title(scratch.arena);
      ws->os = wm_window_open(r2f32p(pos.x, pos.y, pos.x+size.x, pos.y+size.y), (!has_pos*WM_WindowFlag_UseDefaultPosition)|WM_WindowFlag_CustomBorder, title);
    }
    ws->r = r_window_equip(ws->os);
    ws->ui = ui_state_alloc();
    ws->drop_completion_arena = arena_alloc();
    ws->query_arena = arena_alloc();
    ws->completion_arena = arena_alloc();
    ws->last_layout_scale = wm_window_facts(ws->os)->layout_scale;
    ws->last_backing_scale = wm_window_facts(ws->os)->backing_scale;
    WM_Monitor zero_monitor = {0};
    if(!wm_monitor_match(zero_monitor, preferred_monitor))
    {
      wm_window_set_monitor(ws->os, preferred_monitor);
    }
    if(cfg_node_child_from_string(window_cfg, str8_lit("fullscreen")) != &cfg_nil_node)
    {
      wm_window_set_fullscreen(ws->os, 1);
    }
    if(cfg_node_child_from_string(window_cfg, str8_lit("maximized")) != &cfg_nil_node)
    {
      wm_window_set_maximized(ws->os, 1);
    }
    
    // rjf: hook up window links
    U64 hash = u64_djb2_hash_from_str8(str8_struct(&id));
    U64 slot_idx = hash%rd_state->window_state_slots_count;
    RD_WindowStateSlot *slot = &rd_state->window_state_slots[slot_idx];
    DLLPushBack_NPZ(&rd_nil_window_state, rd_state->first_window_state, rd_state->last_window_state, ws, order_next, order_prev);
    DLLPushBack_NP(slot->first, slot->last, ws, hash_next, hash_prev);
    rd_window_restore_presentation(ws);
    
    scratch_end(scratch);
  }
  
  //- rjf: touch window for this frame
  if(ws != &rd_nil_window_state)
  {
    ws->last_frame_index_touched = rd_state->frame_index;
  }
  
  rd_state->window_state_last_accessed_id = ws->cfg_id;
  rd_state->window_state_last_accessed = ws;
  return ws;
}

internal RD_WindowState *
rd_window_state_from_os_handle(WM_Window os)
{
  RD_WindowState *ws = &rd_nil_window_state;
  {
    for(RD_WindowState *w = rd_state->first_window_state;
        w != &rd_nil_window_state;
        w = w->order_next)
    {
      if(wm_window_match(w->os, os))
      {
        ws = w;
        break;
      }
    }
  }
  return ws;
}

internal CFG_Node *
uishell_workspace_cfg_from_cfg(CFG_Node *cfg)
{
  CFG_Node *workspace = &cfg_nil_node;
  for(CFG_Node *c = cfg; c != &cfg_nil_node; c = c->parent)
  {
    CFG_Node *parent = c->parent;
    if(parent != &cfg_nil_node &&
       parent->parent != &cfg_nil_node &&
       parent->parent->parent == cfg_node_root() &&
       str8_match(parent->string, str8_lit("window"), 0) &&
       str8_match(c->string, str8_lit("workspace"), 0))
    {
      workspace = c;
      break;
    }
  }
  return workspace;
}

// Repair only at explicit mutation boundaries, before callers build trees or
// retain addresses. Mount accessors themselves never mutate layouts.
internal void
rd_dock_restore_layouts(void)
{
  if(rd_state->docking_restore_version != rd_state->arrangement_version)
  {
    Temp restore = scratch_begin(0, 0);
    CFG_NodePtrList windows = cfg_node_top_level_list_from_string(restore.arena, str8_lit("window"));
    for(CFG_NodePtrNode *n = windows.first; n; n = n->next) { rd_dock_restore_window(n->v); }
    rd_state->docking_restore_version = rd_state->arrangement_version;
    scratch_end(restore);
  }
}

//~ Panel addresses (shell_arrangement.h). An owner is found by its host's
// node: a window by its Window ID, a workspace by its Workspace ID.

// The owner of `host`'s arrangement of `kind`. A window that shows
// workspaces of its own is given no Workspace ID for panels of its own until
// it has some (uishell_root_controlled_split_from_window).
internal RD_PanelOwner
rd_panel_owner_from_host(RD_PanelOwnerKind kind, CFG_Node *host)
{
  RD_PanelOwner owner = {kind};
  B32 window = str8_match(host->string, str8_lit("window"), 0);
  if(kind != RD_PanelOwnerKind_Workspace && window) { owner.id = uishell_window_id_from_cfg(host); }
  // Only a window has a sidebar.
  else if(kind == RD_PanelOwnerKind_Sidebar || host == &cfg_nil_node) {}
  else if(!window || cfg_node_child_from_string(host, str8_lit("workspace_id")) != &cfg_nil_node ||
          cfg_node_child_from_string(host, str8_lit("workspace")) == &cfg_nil_node)
  { owner.id = uishell_workspace_id_from_cfg(host); }
  return owner;
}

// A View Dock's owner, by its host View (CONTEXT.md, "View Dock"): a hash of
// the host's View Address, which a workspace View keeps across relaunch (its
// key is its Slot key). The host is remembered so the owner leads back to it;
// the list only grows, by one node per host View seen this run.
internal RD_PanelOwner
rd_dock_owner_from_view(RD_ViewAddress host)
{
  RD_PanelOwner owner = {RD_PanelOwnerKind_Dock};
  U128 hash = u128_hash_from_str8(str8_struct(&host));
  MemoryCopy(owner.id.v, &hash, sizeof(owner.id.v));
  if(rd_view_address_is_nil(rd_dock_host_from_owner_id(owner)))
  {
    RD_DockHostNode *n = push_array(rd_state->arena, RD_DockHostNode, 1);
    n->owner = owner;
    n->host = host;
    SLLStackPush(rd_state->first_dock_host, n);
  }
  return owner;
}

internal RD_DockHostNode *
rd_dock_host_node(RD_PanelOwner owner)
{
  for(RD_DockHostNode *n = rd_state->first_dock_host; n != 0; n = n->next)
  {
    if(rd_panel_owner_match(n->owner, owner)) { return n; }
  }
  return 0;
}

internal RD_ViewAddress
rd_dock_host_from_owner_id(RD_PanelOwner owner)
{
  RD_DockHostNode *n = rd_dock_host_node(owner);
  return n ? n->host : rd_nil_view_address;
}

// Whether `view` is the host of dock `owner`, or of a dock that host is in:
// docking it there would put it inside itself.
internal B32
rd_dock_hosted_by(RD_PanelOwner owner, RD_ViewAddress view)
{
  for(U32 depth = 0; owner.kind == RD_PanelOwnerKind_Dock && depth < 64; depth++)
  {
    RD_ViewAddress host = rd_dock_host_from_owner_id(owner);
    if(rd_view_address_match(host, view)) { return 1; }
    owner = rd_panel_from_view(host).owner;
  }
  return 0;
}

// Sets arrangements that Views move between, a workspace's main panels and
// its View Docks: a View one of them takes from another is kept, whichever
// is set first.
internal void
rd_arrangements_set(RD_Arrangement **arrangements, U64 count)
{
  rd_state->arrangements_setting = arrangements;
  rd_state->arrangements_setting_count = count;
  for(U64 i = 0; i < count; i++) { rd_arrangement_set(arrangements[i]); }
  rd_state->arrangements_setting = 0;
  rd_state->arrangements_setting_count = 0;
}

// Sends `view` back to the View Dock it left (`dock_home`), as a new section
// at the bottom. False when it has no dock to go back to.
internal B32
rd_dock_return(RD_ViewAddress view)
{
  String8 home = cfg_node_child_from_string(rd_cfg_from_view(view), str8_lit("dock_home"))->first->string;
  if(!home.size || view.owner != RD_ViewOwnerKind_Workspace || rd_panel_from_view(view).owner.kind == RD_PanelOwnerKind_Dock) { return 0; }
  RD_ViewAddress host = rd_view_address_make(RD_ViewOwnerKind_Workspace, view.id, home, RD_ViewInstance_Current);
  if(rd_cfg_from_view(host) == &cfg_nil_node) { return 0; }
  RD_PanelOwner dock = rd_dock_owner_from_view(host);
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, dock);
  RD_ArrangementPanel *last = rd_dock_restore_leaf(a);
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  { if(p->child_count == 0) { last = p; } }
  RD_PanelID panel = last->tab_count == 0 ? last->id : rd_arrangement_split(a, last->id, Dir2_Down);
  rd_arrangement_insert_tab(a, view, panel, rd_nil_view_address, 1);
  rd_arrangement_set(a);
  scratch_end(scratch);
  return 1;
}

internal CFG_Node *
rd_cfg_from_panel_owner(RD_PanelOwner owner)
{
  CFG_Node *host = &cfg_nil_node;
  // A dock's Views are where its host View is.
  if(owner.kind == RD_PanelOwnerKind_Dock)
  {
    rd_view_owner_kind_from_cfg(rd_cfg_from_view(rd_dock_host_from_owner_id(owner)), &host);
    return host;
  }
  if(owner.kind != RD_PanelOwnerKind_Workspace && owner.kind != RD_PanelOwnerKind_Null) { host = uishell_window_from_id(owner.id); }
  if(host == &cfg_nil_node && owner.kind != RD_PanelOwnerKind_Null) { host = cfg_node_from_id(uishell_workspace_cfg_id_from_id(owner.id)); }
  return host;
}

internal B32
rd_panel_exists(RD_PanelAddress panel)
{
  return panel.id != 0 && rd_arrangement_panel_from_id(rd_arrangement_live(panel.owner), panel.id) != &rd_nil_arrangement_panel;
}

//~ Live arrangements (ADR 0012)
//
// Each owner's arrangement is kept here whole, typed (shell_arrangement.h):
// what the renderer lays out and what the stores commit to the core
// (uishell_workspace_store.c, uishell_sidebar_store.c). A command edits a
// copy and sets it. Each set has a version, by which the stores and repair
// know what changed; setting an arrangement the owner has already changes
// nothing. A View is in one place: an owner that takes one gives it its
// namespace, and the arrangement it came from loses its tab.

read_only global RD_Arrangement rd_nil_arrangement = {0, {RD_PanelOwnerKind_Null}, &rd_nil_arrangement_panel, Axis2_Y};

internal RD_LiveArrangement *
rd_live_arrangement_find(RD_PanelOwner owner)
{
  for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0; l = l->next)
  {
    if(rd_panel_owner_match(l->arrangement->owner, owner)) { return l; }
  }
  return 0;
}

internal RD_Arrangement *
rd_arrangement_live(RD_PanelOwner owner)
{
  RD_LiveArrangement *live = rd_live_arrangement_find(owner);
  return live ? live->arrangement : (RD_Arrangement *)&rd_nil_arrangement;
}

internal RD_Arrangement *
rd_arrangement_from_panel_owner(Arena *arena, RD_PanelOwner owner)
{
  RD_LiveArrangement *live = rd_live_arrangement_find(owner);
  return live ? rd_arrangement_copy(arena, live->arrangement) : rd_arrangement_alloc(arena, owner);
}

internal U64
rd_arrangement_version(RD_PanelOwner owner)
{
  RD_LiveArrangement *live = rd_live_arrangement_find(owner);
  return live ? live->version : 0;
}

// A View node goes, with the Presentation State its host keeps for it,
// unless another View there has its address (one that took its place, as a
// rebind's new instance does).
internal void
rd_view_release(CFG_Node *view)
{
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  CFG_Node *host = &cfg_nil_node;
  RD_ViewOwnerKind kind = rd_view_owner_kind_from_cfg(view, &host);
  B32 taken = 0;
  Temp scratch = scratch_begin(0, 0);
  CFG_NodePtrList others = rd_view_namespace_views(scratch.arena, host, kind);
  for(CFG_NodePtrNode *n = others.first; n != 0 && !taken; n = n->next)
  { taken = n->v != view && rd_view_address_match(rd_view_address_from_cfg(n->v), address); }
  scratch_end(scratch);
  if(!taken) { rd_view_presentation_release(address); }
  cfg_node_release(rd_state->cfg, view);
}

// Moves `view` into the namespace of the Views `owner`'s panels have, if it
// isn't there, keeping its key while no View there has it. What is keyed by
// its address follows it. Returns its address.
internal RD_ViewAddress
rd_view_take(CFG_Node *view, RD_PanelOwner owner)
{
  CFG_Node *host = &cfg_nil_node;
  RD_ViewOwnerKind kind = rd_view_owner_kind_from_panel_owner(owner, view, &host);
  RD_ViewAddress from = rd_view_address_from_cfg(view);
  if(kind == RD_ViewOwnerKind_Null || host == &cfg_nil_node) { return from; }
  CFG_Node *home = rd_view_namespace(host, kind);
  if(view->parent == home) { return from; }
  cfg_node_insert_child(rd_state->cfg, home, home->last, view);
  rd_view_key_assign(view, 1);
  RD_ViewAddress to = rd_view_address_from_cfg(view);
  rd_view_readdress(from, to);
  return to;
}

// rd_dock_instance_count: the tabs of `registration`'s Views among the
// arrangements of the window `controlled_split`, kept workspaces aside.
internal U32
rd_dock_instances(CFG_ID controlled_split, RD_ViewRegistration *registration)
{
  U32 count = 0;
  for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0; l = l->next)
  {
    CFG_Node *host = rd_cfg_from_panel_owner(l->arrangement->owner);
    if(rd_window_from_cfg(host)->id != controlled_split || str8_match(host->string, str8_lit("detached_workspace"), 0)) { continue; }
    RD_Arrangement *a = l->arrangement;
    for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
    {
      for(RD_ArrangementTab *tab = p->first_tab; tab != 0; tab = tab->next)
      { count += rd_dock_view_from_name(rd_cfg_from_view(tab->view)->string) == registration; }
    }
  }
  return count;
}

internal void rd_panel_presentation_arranged(RD_Arrangement *arrangement);

internal void
rd_arrangement_set(RD_Arrangement *arrangement)
{
  RD_PanelOwner owner = arrangement->owner;
  if(owner.kind == RD_PanelOwnerKind_Null || uishell_workspace_id_is_zero(owner.id)) { return; }
  Temp scratch = scratch_begin(0, 0);
  // Each tab's View is this owner's, and nowhere else. A tab whose View has
  // gone is dropped.
  for(RD_ArrangementPanel *p = arrangement->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(arrangement->root, p))
  {
    for(RD_ArrangementTab *tab = p->first_tab, *next = 0; tab != 0; tab = next)
    {
      next = tab->next;
      RD_ViewAddress from = tab->view;
      CFG_Node *view = rd_cfg_from_view(from);
      if(view == &cfg_nil_node)
      {
        if(rd_view_address_match(p->selected, from)) { p->selected = rd_nil_view_address; }
        DLLRemove_NPZ((RD_ArrangementTab *)0, p->first_tab, p->last_tab, tab, next, prev);
        p->tab_count -= 1;
        continue;
      }
      RD_ViewAddress to = rd_view_take(view, owner);
      if(!rd_view_address_match(from, to)) { rd_arrangement_readdress(arrangement, from, to); }
      for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0; l = l->next)
      {
        RD_Arrangement *other = l->arrangement;
        if(rd_panel_owner_match(other->owner, owner)) { continue; }
        rd_arrangement_readdress(other, from, to);
        if(rd_arrangement_detach_tab(other, to))
        {
          l->version = ++rd_state->arrangement_version;
          // A View leaving a View Dock remembers it by its host's Slot key,
          // so closing it sends it back (rd_dock_return).
          if(other->owner.kind == RD_PanelOwnerKind_Dock && owner.kind != RD_PanelOwnerKind_Dock)
          {
            String8 host = cfg_node_child_from_string(rd_cfg_from_view(rd_dock_host_from_owner_id(other->owner)), str8_lit("slot"))->first->string;
            if(host.size) { cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("dock_home")), host); }
          }
        }
      }
    }
  }
  // The Views of removed tabs go, but those an arrangement has.
  for(RD_ArrangementTab *tab = arrangement->first_removed; tab != 0; tab = tab->next)
  {
    B32 kept = rd_arrangement_panel_from_view(arrangement, tab->view) != &rd_nil_arrangement_panel;
    for(U64 i = 0; i < rd_state->arrangements_setting_count && !kept; i++)
    { kept = rd_arrangement_panel_from_view(rd_state->arrangements_setting[i], tab->view) != &rd_nil_arrangement_panel; }
    for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0 && !kept; l = l->next)
    { kept = !rd_panel_owner_match(l->arrangement->owner, owner) && rd_arrangement_panel_from_view(l->arrangement, tab->view) != &rd_nil_arrangement_panel; }
    CFG_Node *view = rd_cfg_from_view(tab->view);
    if(!kept && view != &cfg_nil_node) { rd_view_release(view); }
  }
  arrangement->first_removed = 0;
  // Its panels' Presentation State.
  rd_panel_presentation_arranged(arrangement);
  for(RD_ArrangementPanel *p = arrangement->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(arrangement->root, p)) { p->options_from = 0; }
  RD_LiveArrangement *live = rd_live_arrangement_find(owner);
  if(!live || !rd_arrangement_match(live->arrangement, arrangement))
  {
    Arena *arena = arena_alloc();
    RD_Arrangement *copy = rd_arrangement_copy(arena, arrangement);
    if(live) { arena_release(live->arena); }
    else
    {
      live = rd_state->free_live_arrangement;
      if(live) { SLLStackPop(rd_state->free_live_arrangement); }
      else
      {
        if(!rd_state->live_arrangement_arena) { rd_state->live_arrangement_arena = arena_alloc(); }
        live = push_array(rd_state->live_arrangement_arena, RD_LiveArrangement, 1);
      }
      SLLStackPush(rd_state->first_live_arrangement, live);
    }
    live->arena = arena;
    live->arrangement = copy;
    live->version = ++rd_state->arrangement_version;
  }
  scratch_end(scratch);
}

//~ Arrangement intents (#516)

internal WheelhouseArrangementIntent
rd_arrangement_intent(U32 kind, RD_PanelOwner owner)
{
  WheelhouseArrangementIntent intent = {0};
  intent.kind = kind;
  intent.owner_kind = owner.kind == RD_PanelOwnerKind_Sidebar ? WHEELHOUSE_OWNER_SIDEBAR :
                      owner.kind == RD_PanelOwnerKind_Dock ? WHEELHOUSE_OWNER_DOCK : WHEELHOUSE_OWNER_WORKSPACE;
  MemoryCopy(intent.owner.bytes, owner.id.v, sizeof(intent.owner.bytes));
  intent.dir = WHEELHOUSE_DIR_NONE;
  return intent;
}

internal void
rd_arrangement_intent_tab(WheelhouseArrangementIntent *intent, RD_ViewAddress tab)
{
  intent->has_tab = !rd_view_address_is_nil(tab);
  intent->tab = rd_core_tab(tab);
}

internal void
rd_arrangement_intent_after(WheelhouseArrangementIntent *intent, RD_ViewAddress after)
{
  intent->has_after = !rd_view_address_is_nil(after);
  intent->after = rd_core_tab(after);
}

internal RD_ArrangementIntentResult
rd_arrangement_apply_intent(WheelhouseArrangementIntent intent)
{
  RD_ArrangementIntentResult result = {0};
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner owner = {intent.owner_kind == WHEELHOUSE_OWNER_SIDEBAR ? RD_PanelOwnerKind_Sidebar :
                         intent.owner_kind == WHEELHOUSE_OWNER_DOCK ? RD_PanelOwnerKind_Dock : RD_PanelOwnerKind_Workspace};
  MemoryCopy(owner.id.v, intent.owner.bytes, sizeof(owner.id.v));
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, owner);
  RD_ViewAddress view = intent.has_tab ? rd_view_from_core_tab(&intent.tab) : rd_nil_view_address;
  CFG_Node *view_cfg = rd_cfg_from_view(view);
  // A dropped View's panel in another owner's arrangement is settled there,
  // as it was before the View left it.
  RD_Arrangement *source = 0;
  if(intent.kind == WHEELHOUSE_INTENT_DROP_TAB)
  {
    RD_PanelAddress from = rd_panel_from_view(view);
    if(from.id != 0 && !rd_panel_owner_match(from.owner, owner)) { source = rd_arrangement_from_panel_owner(scratch.arena, from.owner); }
  }
  WheelhouseEditDoc doc = rd_core_doc_from_arrangement(scratch.arena, arrangement);
  WheelhouseEditDoc source_doc = {0};
  if(source) { source_doc = rd_core_doc_from_arrangement(scratch.arena, source); }
  RD_ArrangementRuleContext rule = {rd_tab_is_shown};
  char *error = 0;
  WheelhouseEditResult *edited = wheelhouse_arrangement_apply_intent(&doc, &intent, source ? &source_doc : 0, rd_arrangement_hidden, &rule, &error);
  if(edited)
  {
    result.applied = edited->outcome.applied != 0;
    result.panel = edited->outcome.panel;
    result.source = edited->outcome.source;
    result.heir = edited->outcome.heir;
    if(result.applied)
    {
      rd_arrangement_take(arrangement, &edited->doc);
      rd_arrangement_set(arrangement);
      if(source && edited->has_source)
      {
        rd_arrangement_take(source, &edited->source_doc);
        rd_arrangement_set(source);
      }
    }
    wheelhouse_edit_result_free(edited);
  }
  else
  {
    fprintf(stderr, "Arrangement intent %u not applied: %s\n", intent.kind, error ? error : "unknown error");
    wheelhouse_string_free(error);
  }
  // A moved View's address may change as its new owner takes it; a closed
  // one's node is gone.
  B32 moves = intent.kind == WHEELHOUSE_INTENT_DROP_TAB || intent.kind == WHEELHOUSE_INTENT_MOVE_TAB;
  result.moved = moves && result.applied && view_cfg != &cfg_nil_node ? rd_view_address_from_cfg(view_cfg) : view;
  scratch_end(scratch);
  return result;
}

internal void
rd_arrangement_present_weight(RD_PanelAddress panel, F32 weight)
{
  RD_LiveArrangement *live = rd_live_arrangement_find(panel.owner);
  RD_ArrangementPanel *p = live ? rd_arrangement_panel_from_id(live->arrangement, panel.id) : &rd_nil_arrangement_panel;
  if(p != &rd_nil_arrangement_panel && p->parent != &rd_nil_arrangement_panel) { p->weight = weight; }
}

// The live arrangements of owners that have gone (a workspace closed, a
// window released) go too.
internal void
rd_arrangements_release_unowned(void)
{
  for(RD_LiveArrangement **link = &rd_state->first_live_arrangement; *link != 0;)
  {
    RD_LiveArrangement *l = *link;
    if(rd_cfg_from_panel_owner(l->arrangement->owner) == &cfg_nil_node)
    {
      *link = l->next;
      arena_release(l->arena);
      SLLStackPush(rd_state->free_live_arrangement, l);
    }
    else { link = &l->next; }
  }
}

internal RD_PanelAddress
rd_panel_from_view(RD_ViewAddress view)
{
  RD_PanelAddress result = {0};
  if(rd_view_address_is_nil(view) || view.owner == RD_ViewOwnerKind_Transient) { return result; }
  for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0 && result.id == 0; l = l->next)
  {
    RD_Arrangement *a = l->arrangement;
    // A dock's Views are its host View's owner's.
    UIShell_WorkspaceId views_id = a->owner.kind == RD_PanelOwnerKind_Dock ? rd_dock_host_from_owner_id(a->owner).id : a->owner.id;
    if(!uishell_workspace_id_match(views_id, view.id)) { continue; }
    RD_ArrangementPanel *panel = rd_arrangement_panel_from_view(a, view);
    if(panel != &rd_nil_arrangement_panel) { result = rd_panel_address(a->owner, panel->id); }
  }
  return result;
}

internal RD_PanelAddress
rd_panel_from_cfg(CFG_Node *cfg)
{
  return rd_panel_from_view(rd_view_address_from_cfg(cfg));
}

internal B32
rd_view_is_selected(RD_ViewAddress view)
{
  RD_PanelAddress panel = rd_panel_from_view(view);
  RD_ArrangementPanel *p = rd_arrangement_panel_from_id(rd_arrangement_live(panel.owner), panel.id);
  return panel.id != 0 && rd_view_address_match(p->selected, view);
}

//- View addresses
//
// A View's node is in its owner's namespace, beside its host's other Views
// and in no panel: a workspace's are its `views` (a window's own panels'
// too), and a window's sidebar's are its `window_views`. The arrangement that has its tab says where it is shown.

#define RD_VIEW_NAMESPACE_WORKSPACE str8_lit("views")
#define RD_VIEW_NAMESPACE_WINDOW str8_lit("window_views")

// An immediate tree's View (rd_immediate_cfg_from_key) is the tree's: keyed
// by the tree's key and its kind, as a tree can show one kind after another.
internal B32
rd_view_is_transient(CFG_Node *view)
{
  CFG_Node *immediate = view->parent->parent;
  return str8_match(immediate->string, str8_lit("immediate"), 0) && immediate->parent->parent == cfg_node_root() &&
    str8_match(immediate->parent->string, str8_lit("transient"), 0);
}

// A sidebar section View, keyed by the section it shows. One that names no
// section is keyed as any other View of its window.
internal B32
rd_view_is_section(CFG_Node *view)
{
  return str8_match(view->string, str8_lit("sidebar_section"), 0) &&
    cfg_node_child_from_string(view, str8_lit("section"))->first->string.size != 0;
}

internal String8
rd_view_key_from_cfg(CFG_Node *view, RD_ViewInstance *instance_out)
{
  RD_ViewInstance instance = RD_ViewInstance_Current;
  String8 key = str8_zero();
  if(rd_view_is_section(view)) { key = cfg_node_child_from_string(view, str8_lit("section"))->first->string; }
  else
  {
    key = cfg_node_child_from_string(view, str8_lit("slot"))->first->string;
    if(!key.size)
    {
      key = cfg_node_child_from_string(view, str8_lit("previous_of"))->first->string;
      if(key.size) { instance = RD_ViewInstance_Previous; }
    }
    // A workspace View made for a provider's slot, until the workspace store
    // keys it (which knows whether the core has that slot): that slot's key.
    if(!key.size) { key = cfg_node_child_from_string(view, str8_lit("resource_id"))->first->string; }
  }
  if(instance_out) { *instance_out = instance; }
  return key;
}

internal RD_ViewOwnerKind
rd_view_owner_kind_from_cfg(CFG_Node *view, CFG_Node **host_out)
{
  RD_ViewOwnerKind kind = RD_ViewOwnerKind_Null;
  CFG_Node *home = view->parent, *host = &cfg_nil_node;
  if(str8_match(home->string, RD_VIEW_NAMESPACE_WORKSPACE, 0)) { kind = RD_ViewOwnerKind_Workspace; host = home->parent; }
  else if(str8_match(home->string, RD_VIEW_NAMESPACE_WINDOW, 0))
  {
    kind = rd_view_is_section(view) ? RD_ViewOwnerKind_Dashboard : RD_ViewOwnerKind_Window;
    host = home->parent;
  }
  if(host_out) { *host_out = host; }
  return kind;
}

internal RD_ViewOwnerKind
rd_view_owner_kind_from_panel_owner(RD_PanelOwner owner, CFG_Node *view, CFG_Node **host_out)
{
  CFG_Node *host = rd_cfg_from_panel_owner(owner);
  RD_ViewOwnerKind kind = RD_ViewOwnerKind_Null;
  if(owner.kind == RD_PanelOwnerKind_Workspace) { kind = RD_ViewOwnerKind_Workspace; }
  else if(owner.kind == RD_PanelOwnerKind_Dock) { kind = rd_view_owner_kind_from_cfg(rd_cfg_from_view(rd_dock_host_from_owner_id(owner)), 0); }
  else if(owner.kind != RD_PanelOwnerKind_Null) { kind = rd_view_is_section(view) ? RD_ViewOwnerKind_Dashboard : RD_ViewOwnerKind_Window; }
  if(host_out) { *host_out = host; }
  return kind;
}

internal CFG_Node *
rd_view_namespace(CFG_Node *host, RD_ViewOwnerKind owner)
{
  String8 name = owner == RD_ViewOwnerKind_Workspace ? RD_VIEW_NAMESPACE_WORKSPACE : RD_VIEW_NAMESPACE_WINDOW;
  return host == &cfg_nil_node ? &cfg_nil_node : cfg_node_child_from_string_or_alloc(rd_state->cfg, host, name);
}

internal CFG_NodePtrList
rd_view_namespace_views(Arena *arena, CFG_Node *host, RD_ViewOwnerKind owner)
{
  CFG_NodePtrList list = {0};
  if(owner == RD_ViewOwnerKind_Null || owner == RD_ViewOwnerKind_Transient) { return list; }
  String8 name = owner == RD_ViewOwnerKind_Workspace ? RD_VIEW_NAMESPACE_WORKSPACE : RD_VIEW_NAMESPACE_WINDOW;
  for(CFG_Node *c = cfg_node_child_from_string(host, name)->first; c != &cfg_nil_node; c = c->next)
  {
    // Sections are the Dashboard's; any other View of a window is its own.
    if(owner != RD_ViewOwnerKind_Workspace && (owner == RD_ViewOwnerKind_Dashboard) != rd_view_is_section(c)) { continue; }
    cfg_node_ptr_list_push(arena, &list, c);
  }
  return list;
}

// The n of a "u:<n>" key, else 0.
internal U64
rd_view_user_number(String8 key)
{
  String8 digits = str8_skip(key, 2);
  B32 user = str8_match(str8_prefix(key, 2), str8_lit("u:"), 0) && digits.size != 0 && digits.size < 18 && str8_is_integer(digits, 10);
  return user ? u64_from_str8(digits, 10) : 0;
}

internal U64
rd_view_user_number_max(CFG_Node *host, RD_ViewOwnerKind owner)
{
  Temp scratch = scratch_begin(0, 0);
  U64 max = 0;
  CFG_NodePtrList views = rd_view_namespace_views(scratch.arena, host, owner);
  for(CFG_NodePtrNode *n = views.first; n != 0; n = n->next) { max = Max(max, rd_view_user_number(rd_view_key_from_cfg(n->v, 0))); }
  // A key whose Presentation State is still kept isn't reused, so a new
  // View never takes over another's settings.
  String8 name = rd_view_owner_kind_name(owner);
  for(CFG_Node *c = cfg_node_child_from_string(host, RD_VIEW_PRESENTATION_ROOT)->first; c != &cfg_nil_node; c = c->next)
  {
    if(str8_match(c->string, name, 0)) { max = Max(max, rd_view_user_number(cfg_node_child_from_string(c, str8_lit("key"))->first->string)); }
  }
  scratch_end(scratch);
  return max;
}

// Gives `view`, a View of a workspace's or a window's namespace, the next
// free "u:<n>" key there when it has no key or, with `unique`, when another
// View there has its key. Sections keep theirs. Returns whether it did.
internal B32
rd_view_key_assign(CFG_Node *view, B32 unique)
{
  CFG_Node *host = &cfg_nil_node;
  RD_ViewOwnerKind owner = rd_view_owner_kind_from_cfg(view, &host);
  if(owner != RD_ViewOwnerKind_Workspace && owner != RD_ViewOwnerKind_Window) { return 0; }
  RD_ViewInstance instance = RD_ViewInstance_Current;
  String8 key = rd_view_key_from_cfg(view, &instance);
  B32 assign = key.size == 0;
  if(!assign && unique)
  {
    Temp scratch = scratch_begin(0, 0);
    CFG_NodePtrList views = rd_view_namespace_views(scratch.arena, host, owner);
    for(CFG_NodePtrNode *n = views.first; n != 0 && !assign; n = n->next)
    {
      RD_ViewInstance other = RD_ViewInstance_Current;
      assign = n->v != view && str8_match(rd_view_key_from_cfg(n->v, &other), key, 0) && other == instance;
    }
    scratch_end(scratch);
  }
  if(!assign) { return 0; }
  // A previous instance whose Slot isn't here is a View of its own.
  CFG_Node *previous_of = cfg_node_child_from_string(view, str8_lit("previous_of"));
  if(previous_of != &cfg_nil_node) { cfg_node_release(rd_state->cfg, previous_of); }
  Temp scratch = scratch_begin(0, 0);
  String8 next = push_str8f(scratch.arena, "u:%I64u", rd_view_user_number_max(host, owner)+1);
  cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("slot")), next);
  scratch_end(scratch);
  return 1;
}

internal CFG_Node *
rd_view_alloc(RD_PanelOwner owner, String8 kind, String8 expr)
{
  CFG_Node *host = &cfg_nil_node;
  RD_ViewOwnerKind view_owner = rd_view_owner_kind_from_panel_owner(owner, &cfg_nil_node, &host);
  CFG_Node *home = rd_view_namespace(host, view_owner);
  if(home == &cfg_nil_node) { return &cfg_nil_node; }
  CFG_Node *view = cfg_node_new(rd_state->cfg, home, kind);
  if(expr.size) { cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, view, str8_lit("expression")), expr); }
  rd_view_key_assign(view, 0);
  // A key a released View had this frame is this one's: none of that
  // View's state is.
  if(rd_state->view_state_slots_count) { rd_view_states_release_view(rd_view_address_from_cfg(view)); }
  return view;
}

internal RD_ViewAddress
rd_view_address_from_cfg(CFG_Node *view)
{
  RD_ViewAddress result = {0};
  if(view == &cfg_nil_node) { return result; }
  if(rd_view_is_transient(view))
  {
    Temp scratch = scratch_begin(0, 0);
    result.owner = RD_ViewOwnerKind_Transient;
    result.key = rd_view_key_hash(push_str8f(scratch.arena, "%S/%S", view->parent->string, view->string));
    scratch_end(scratch);
    return result;
  }
  CFG_Node *host = &cfg_nil_node;
  RD_ViewOwnerKind kind = rd_view_owner_kind_from_cfg(view, &host);
  if(kind == RD_ViewOwnerKind_Null) { return result; }
  RD_ViewInstance instance = RD_ViewInstance_Current;
  String8 key = rd_view_key_from_cfg(view, &instance);
  UIShell_WorkspaceId id = kind == RD_ViewOwnerKind_Workspace ? uishell_workspace_id_from_cfg(host) : uishell_window_id_from_cfg(host);
  return rd_view_address_make(kind, id, key, instance);
}

internal CFG_Node *
rd_cfg_from_view(RD_ViewAddress view)
{
  if(rd_view_address_is_nil(view)) { return &cfg_nil_node; }
  U64 hash = u64_djb2_hash_from_str8(str8_struct(&view));
  RD_ViewCfgCacheSlot *slot = &rd_state->view_cfg_cache[hash%ArrayCount(rd_state->view_cfg_cache)];
  U64 tree_gen = cfg_tree_gen();
  if(rd_view_address_match(slot->view, view) && slot->ctx == cfg_ctx)
  {
    CFG_Node *cached = cfg_node_from_id(slot->cfg);
    if(cached != &cfg_nil_node && (slot->tree_gen == tree_gen || rd_view_address_match(rd_view_address_from_cfg(cached), view)))
    {
      slot->tree_gen = tree_gen;
      return cached;
    }
  }
  Temp scratch = scratch_begin(0, 0);
  CFG_NodePtrList candidates = {0};
  switch(view.owner)
  {
    default:{}break;
    case RD_ViewOwnerKind_Workspace:
    {
      CFG_Node *host = cfg_node_from_id(uishell_workspace_cfg_id_from_id(view.id));
      candidates = rd_view_namespace_views(scratch.arena, host, view.owner);
    }break;
    case RD_ViewOwnerKind_Dashboard:
    case RD_ViewOwnerKind_Window:
    {
      candidates = rd_view_namespace_views(scratch.arena, uishell_window_from_id(view.id), view.owner);
    }break;
    case RD_ViewOwnerKind_Transient:
    {
      CFG_Node *transient = cfg_node_child_from_string(cfg_node_root(), str8_lit("transient"));
      for(CFG_Node *immediate = transient->first; immediate != &cfg_nil_node; immediate = immediate->next)
      {
        if(!str8_match(immediate->string, str8_lit("immediate"), 0)) { continue; }
        for(CFG_Node *tree = immediate->first; tree != &cfg_nil_node; tree = tree->next)
        {
          for(CFG_Node *c = tree->first; c != &cfg_nil_node; c = c->next) { cfg_node_ptr_list_push(scratch.arena, &candidates, c); }
        }
      }
    }break;
  }
  CFG_Node *result = &cfg_nil_node;
  for(CFG_NodePtrNode *n = candidates.first; n != 0 && result == &cfg_nil_node; n = n->next)
  {
    if(view.owner != RD_ViewOwnerKind_Transient)
    {
      RD_ViewInstance instance = RD_ViewInstance_Current;
      String8 key = rd_view_key_from_cfg(n->v, &instance);
      if(instance != view.instance || !u128_match(rd_view_key_hash(key), view.key)) { continue; }
    }
    if(rd_view_address_match(rd_view_address_from_cfg(n->v), view)) { result = n->v; }
  }
  scratch_end(scratch);
  if(result != &cfg_nil_node)
  {
    slot->view = view;
    slot->ctx = cfg_ctx;
    slot->cfg = result->id;
    slot->tree_gen = tree_gen;
  }
  return result;
}

internal UI_Key
rd_view_ui_key(RD_ViewAddress view)
{
  U64 id[2] = {0};
  MemoryCopy(id, view.id.v, sizeof(id));
  return ui_key_from_stringf(ui_key_zero(), "view_%i_%i_%I64x_%I64x_%I64x_%I64x", view.owner, view.instance, id[0], id[1], view.key.u64[0], view.key.u64[1]);
}

internal void
rd_view_readdress(RD_ViewAddress from, RD_ViewAddress to)
{
  if(rd_view_address_is_nil(from) || rd_view_address_is_nil(to) || rd_view_address_match(from, to)) { return; }
  rd_view_states_rekey(from, to);
  rd_view_presentation_readdress(from, to);
  uishell_jackstay_rekey(from, to);
}

internal void
rd_view_rekey(CFG_Node *view, String8 key)
{
  Temp scratch = scratch_begin(0, 0);
  key = push_str8_copy(scratch.arena, key);
  RD_ViewAddress from = rd_view_address_from_cfg(view);
  cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("slot")), key);
  RD_ViewAddress to = rd_view_address_from_cfg(view);
  rd_view_readdress(from, to);
  for(RD_LiveArrangement *l = rd_state->first_live_arrangement; l != 0; l = l->next)
  {
    if(rd_arrangement_readdress(l->arrangement, from, to)) { l->version = ++rd_state->arrangement_version; }
  }
  scratch_end(scratch);
}

// The host the panels of `owner` are in, `width` wide, as the docking
// checker sees it: a level of its own for each workspace and for a window's
// own panels, and the window's for its sidebar.
internal RD_DockHost
rd_dock_host_from_owner(RD_PanelOwner owner, F32 width)
{
  RD_DockHost host = {RD_DockHostKind_COUNT};
  CFG_Node *host_cfg = rd_cfg_from_panel_owner(owner);
  CFG_Node *window = rd_window_from_cfg(host_cfg);
  if(window == &cfg_nil_node) { return host; }
  B32 in_window = host_cfg == window;
  host.kind = rd_dock_host_kind_from_panel_owner(owner);
  host.controlled_split = window->id;
  // The current root Controlled Split owns every Workspace Mount in this
  // window. Its region identity stays fixed when Visible Workspace changes.
  if(host.kind == RD_DockHostKind_WorkspaceRegion) { host.workspace_region = window->id; }
  host.has_workspace_subject = !in_window && cfg_node_child_from_string(host_cfg, str8_lit("subject")) != &cfg_nil_node;
  host.available_width = width;
  // A window's own panels are a level apart from its sidebar's.
  // A dock is at its host's level, so its Views move to and from there.
  host.level = !in_window ? host_cfg->id : owner.kind != RD_PanelOwnerKind_Sidebar ? ~window->id : window->id;
  return host;
}

internal RD_DockView
rd_dock_view_from_address(RD_ViewAddress view)
{
  RD_DockView result = {0};
  CFG_Node *node = rd_cfg_from_view(view);
  if(node == &cfg_nil_node) { return result; }
  result.exists = 1;
  result.registration = rd_dock_view_from_name(node->string);
  RD_PanelAddress panel = rd_panel_from_view(view);
  RD_PanelOwner owner = panel.owner;
  // A View in no panel is where its namespace is.
  if(panel.id == 0)
  {
    CFG_Node *host = &cfg_nil_node;
    RD_ViewOwnerKind kind = rd_view_owner_kind_from_cfg(node, &host);
    owner = rd_panel_owner_from_host(kind == RD_ViewOwnerKind_Workspace ? RD_PanelOwnerKind_Workspace : RD_PanelOwnerKind_Sidebar, host);
  }
  result.source = rd_dock_host_from_owner(owner, RD_DOCK_UNMEASURED_WIDTH);
  result.level = rd_dock_view_level(result.registration, result.source);
  return result;
}

// rd_dock_restore over a window's arrangements: its sidebar, its own panels,
// and each open workspace's. A section restore moved is placed by its hints once the sidebar
// commits (`section_hint_pending`, uishell_sidebar_store.c).
internal RD_ViewRegistration *
rd_dock_registration(RD_ViewAddress view)
{
  return rd_dock_view_from_name(rd_cfg_from_view(view)->string);
}

internal RD_DockDocument *
rd_dock_documents_add_owner(RD_DockDocuments *documents, RD_PanelOwner owner)
{
  return rd_dock_documents_add(documents, rd_arrangement_from_panel_owner(documents->arena, owner), rd_dock_host_from_owner(owner, RD_DOCK_UNMEASURED_WIDTH));
}

internal void
rd_dock_restore_window(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  RD_DockDocuments documents = {scratch.arena};
  documents.sidebar = rd_dock_documents_add_owner(&documents, rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window));
  RD_PanelOwner own = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, window);
  RD_DockDocument *own_document = uishell_workspace_id_is_zero(own.id) ? 0 : rd_dock_documents_add_owner(&documents, own);
  for(CFG_Node *c = window->first; c != &cfg_nil_node; c = c->next)
  {
    if(!str8_match(c->string, str8_lit("workspace"), 0)) { continue; }
    RD_DockDocument *workspace = rd_dock_documents_add_owner(&documents, rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, c));
    if(!documents.workspace) { documents.workspace = workspace; }
  }
  if(!documents.workspace) { documents.workspace = own_document; }
  RD_ViewAddressList pending = rd_dock_restore(&documents, rd_dock_registration);
  // Marked while they still have the addresses restore found them by.
  for(RD_ViewAddressNode *n = pending.first; n != 0; n = n->next)
  {
    CFG_Node *view = rd_cfg_from_view(n->v);
    if(view != &cfg_nil_node) { cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("section_hint_pending")); }
  }
  for(RD_DockDocument *d = documents.first; d != 0; d = d->next) { if(d->dirty) { rd_arrangement_set(d->arrangement); } }
  scratch_end(scratch);
}

//- View Presentation State (CONTEXT.md, "Presentation State")
//
// A View's settings are logical, or this device's. Its logical settings are
// its node's, as the core has them: its key, its View Spec, its portable
// Target Resolution, its Slot's plan progress, and what docking and queries
// keep on it (rd_view_logical_settings). Every other setting (a label, a
// font size, a cursor or scroll position, a machine-local Target Resolution
// such as `attach_token`) is Presentation State, kept by View Address in its
// owner's host, which the Dashboard's presentation file saves with it: a
// workspace's in its node, the Dashboard's and a window's own in the window:
//
//   view_presentation: {
//     workspace: {key: "u:3" font_size: 14}
//     workspace: {key: "partner" previous attach_token: "..."}
//   }
//
// A transient View keeps everything on its node. Settings resolve
// explicitly (rd_setting_from_name): the View's own, its Workspace's, its
// window's, the user's (then the project's), then those scopes'
// defaults.

read_only global String8 rd_view_logical_settings[] =
{
  // Identity, and the arrangement's mark.
  str8_lit_comp("slot"), str8_lit_comp("previous_of"), str8_lit_comp("section"), str8_lit_comp("resource_id"), str8_lit_comp("selected"),
  // The View Spec (uishell_workspace_store.c, "View Specs").
  str8_lit_comp("expression"), str8_lit_comp("cwd"), str8_lit_comp("content"), str8_lit_comp("url"), str8_lit_comp("text"),
  str8_lit_comp("source_endpoint"), str8_lit_comp("source_socket"), str8_lit_comp("input_endpoint"), str8_lit_comp("input_socket"),
  str8_lit_comp("media_endpoint"), str8_lit_comp("media_socket"), str8_lit_comp("d3d11_endpoint"), str8_lit_comp("porthole_endpoint"),
  // The portable Target Resolutions, and the daemon hosting a terminal.
  str8_lit_comp("session"), str8_lit_comp("daemon_name"), str8_lit_comp("daemon"), str8_lit_comp("web_url"),
  // The Slot's plan progress (uishell_workspace_store.c, "Slot plans").
  str8_lit_comp("follows_provider"), str8_lit_comp("applied"), str8_lit_comp("asks"), str8_lit_comp("declined"),
  str8_lit_comp("update_failed"), str8_lit_comp("portable"), str8_lit_comp("applied_spec"),
  // A tab's project, docking's restore mark, and queries' state.
  str8_lit_comp("project"), str8_lit_comp("section_hint_pending"),
  str8_lit_comp("query"), str8_lit_comp("lister"), str8_lit_comp("autocomplete"),
  str8_lit_comp("activate_with_single_click"),
};

internal B32
rd_view_setting_is_logical(String8 name)
{
  for EachElement(i, rd_view_logical_settings) { if(str8_match(rd_view_logical_settings[i], name, 0)) { return 1; } }
  return 0;
}

internal CFG_Node *
rd_view_presentation_host(RD_ViewAddress view)
{
  CFG_Node *host = &cfg_nil_node;
  switch(view.owner)
  {
    default:{}break;
    case RD_ViewOwnerKind_Workspace:{host = cfg_node_from_id(uishell_workspace_cfg_id_from_id(view.id));}break;
    case RD_ViewOwnerKind_Dashboard:
    case RD_ViewOwnerKind_Window:{host = uishell_window_from_id(view.id);}break;
  }
  return host;
}

internal CFG_Node *
rd_view_presentation_from_view(RD_ViewAddress view)
{
  if(rd_view_address_is_nil(view) || view.owner == RD_ViewOwnerKind_Transient) { return &cfg_nil_node; }
  U64 hash = u64_djb2_hash_from_str8(str8_struct(&view));
  RD_ViewCfgCacheSlot *slot = &rd_state->view_presentation_cache[hash%ArrayCount(rd_state->view_presentation_cache)];
  U64 tree_gen = cfg_tree_gen();
  // Misses are cached too: making, releasing, renaming or moving any node
  // bumps the tree's generation, so a record changed since is never hidden.
  if(rd_view_address_match(slot->view, view) && slot->ctx == cfg_ctx && slot->tree_gen == tree_gen) { return cfg_node_from_id(slot->cfg); }
  CFG_Node *result = &cfg_nil_node;
  String8 owner = rd_view_owner_kind_name(view.owner);
  CFG_Node *root = cfg_node_child_from_string(rd_view_presentation_host(view), RD_VIEW_PRESENTATION_ROOT);
  for(CFG_Node *c = root->first; c != &cfg_nil_node && result == &cfg_nil_node; c = c->next)
  {
    B32 previous = cfg_node_child_from_string(c, str8_lit("previous")) != &cfg_nil_node;
    if(str8_match(c->string, owner, 0) && previous == (view.instance == RD_ViewInstance_Previous) &&
       u128_match(rd_view_key_hash(cfg_node_child_from_string(c, str8_lit("key"))->first->string), view.key))
    { result = c; }
  }
  slot->view = view;
  slot->ctx = cfg_ctx;
  slot->cfg = result->id;
  slot->tree_gen = tree_gen;
  return result;
}

internal CFG_Node *
rd_view_presentation_alloc(RD_ViewAddress view)
{
  CFG_Node *record = rd_view_presentation_from_view(view);
  if(record != &cfg_nil_node || rd_view_address_is_nil(view) || view.owner == RD_ViewOwnerKind_Transient) { return record; }
  String8 key = rd_view_key_from_cfg(rd_cfg_from_view(view), 0);
  CFG_Node *host = rd_view_presentation_host(view);
  if(key.size == 0 || host == &cfg_nil_node) { return record; }
  Temp scratch = scratch_begin(0, 0);
  key = push_str8_copy(scratch.arena, key);
  CFG_Node *root = cfg_node_child_from_string_or_alloc(rd_state->cfg, host, RD_VIEW_PRESENTATION_ROOT);
  record = cfg_node_new(rd_state->cfg, root, rd_view_owner_kind_name(view.owner));
  cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, record, str8_lit("key")), key);
  if(view.instance == RD_ViewInstance_Previous) { cfg_node_new(rd_state->cfg, record, str8_lit("previous")); }
  scratch_end(scratch);
  return record;
}

internal void
rd_view_presentation_readdress(RD_ViewAddress from, RD_ViewAddress to)
{
  CFG_Node *record = rd_view_presentation_from_view(from);
  if(record == &cfg_nil_node) { return; }
  CFG_Node *host = rd_view_presentation_host(to);
  String8 key = rd_view_key_from_cfg(rd_cfg_from_view(to), 0);
  // Where the View can keep none, it goes.
  if(host == &cfg_nil_node || key.size == 0)
  {
    cfg_node_release(rd_state->cfg, record);
    return;
  }
  // A record already at the new address is no live View's (the View moving
  // there has it now), so the View's own replaces it.
  rd_view_presentation_release(to);
  Temp scratch = scratch_begin(0, 0);
  key = push_str8_copy(scratch.arena, key);
  CFG_Node *root = cfg_node_child_from_string_or_alloc(rd_state->cfg, host, RD_VIEW_PRESENTATION_ROOT);
  if(record->parent != root) { cfg_node_insert_child(rd_state->cfg, root, root->last, record); }
  cfg_node_equip_string(rd_state->cfg, record, rd_view_owner_kind_name(to.owner));
  cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, record, str8_lit("key")), key);
  CFG_Node *previous = cfg_node_child_from_string(record, str8_lit("previous"));
  if(to.instance == RD_ViewInstance_Previous && previous == &cfg_nil_node) { cfg_node_new(rd_state->cfg, record, str8_lit("previous")); }
  if(to.instance != RD_ViewInstance_Previous && previous != &cfg_nil_node) { cfg_node_release(rd_state->cfg, previous); }
  scratch_end(scratch);
}

internal void
rd_view_presentation_release(RD_ViewAddress view)
{
  CFG_Node *record = rd_view_presentation_from_view(view);
  if(record != &cfg_nil_node) { cfg_node_release(rd_state->cfg, record); }
}

// The node is read for every setting, as rd_cfg_setting_child reads it: a
// transient View keeps all its settings there, and a test or diagnostic may
// set one there directly. Store loads put only logical settings on a
// Workspace's View nodes (uishell_store_follow), so nothing saved before
// Presentation State is read back from a node.
internal WheelhouseSettingValue
rd_view_setting_read(RD_ViewAddress view, String8 name, U32 want)
{
  WheelhouseSettingQuery query = {.name = rd_setting_text(name)};
  rd_setting_query_view(&query, view);
  return rd_setting_read(&query, want);
}

internal String8
rd_view_setting_from_view(RD_ViewAddress view, String8 name)
{
  WheelhouseText text = rd_view_setting_read(view, name, WHEELHOUSE_SETTING_TEXT).text;
  return str8((U8 *)text.data, text.len);
}

internal B32
rd_view_setting_b32_from_view(RD_ViewAddress view, String8 name)
{
  return (B32)rd_view_setting_read(view, name, WHEELHOUSE_SETTING_SWITCH).on;
}

internal U64
rd_view_setting_u64_from_view(RD_ViewAddress view, String8 name)
{
  return rd_view_setting_read(view, name, WHEELHOUSE_SETTING_COUNT).count;
}

internal F32
rd_view_setting_f32_from_view(RD_ViewAddress view, String8 name)
{
  return rd_view_setting_read(view, name, WHEELHOUSE_SETTING_AMOUNT).amount;
}

internal String8 uishell_store_page_param(Arena *arena, String8 url, String8 name);

internal String8
rd_view_label_from_cfg(CFG_Node *view)
{
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  CFG_Node *label = cfg_node_child_from_string(rd_view_presentation_from_view(address), str8_lit("label"));
  if(label != &cfg_nil_node) { return label->first->string; }
  // Else the title its producer reports, live and never saved; else the name
  // of the entity it shows a Facet of, or a conversation's kind, which says
  // more than a Rich Text View's blank title.
  String8 live = uishell_jackstay_title(address);
  if(live.size) { return live; }
  // A part of a page is named for what it is, not for the page.
  if(str8_match(view->string, str8_lit("table"), 0))
  {
    String8 titled = uishell_store_page_param(rd_frame_arena(), rd_expr_from_cfg(view), str8_lit("title"));
    if(titled.size) { return titled; }
  }
  String8 entity = cfg_node_child_from_string(view, str8_lit("entity_label"))->first->string;
  if(entity.size) { return str8_match(view->string, str8_lit("picker"), 0) ? str8_lit("Start something") : entity; }
  String8 own = rd_label_from_cfg(view);
  if(own.size) { return own; }
  // A state document's or a task output's View says which it shows (#700).
  if((wh_renderer_from_name(view->string)->content & WH_Content_AgentDocument) || str8_match(view->string, str8_lit("agent_output"), 0))
  { return rd_display_from_code_name(view->string); }
  if(cfg_node_child_from_string(view, str8_lit("agent_endpoint"))->first->string.size) { return str8_lit("Conversation"); }
  return own;
}

internal void
rd_view_setting_set(RD_ViewAddress view, String8 name, String8 value)
{
  CFG_Node *home = rd_view_setting_is_logical(name) || view.owner == RD_ViewOwnerKind_Transient ? rd_cfg_from_view(view) : rd_view_presentation_alloc(view);
  if(home == &cfg_nil_node) { return; }
  cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, home, name), value);
}

internal void
rd_view_setting_clear(RD_ViewAddress view, String8 name)
{
  CFG_Node *homes[] = {rd_view_presentation_from_view(view), rd_cfg_from_view(view)};
  for EachElement(i, homes)
  {
    CFG_Node *setting = cfg_node_child_from_string(homes[i], name);
    if(setting != &cfg_nil_node) { cfg_node_release(rd_state->cfg, setting); }
  }
}

// The child holding config node `cfg`'s setting `name`: for a View, its
// Presentation State's, then its node's.
internal CFG_Node *
rd_cfg_setting_child(CFG_Node *cfg, String8 name)
{
  CFG_Node *setting = &cfg_nil_node;
  if(!rd_view_setting_is_logical(name)) { setting = cfg_node_child_from_string(rd_view_presentation_from_view(rd_view_address_from_cfg(cfg)), name); }
  if(setting == &cfg_nil_node) { setting = cfg_node_child_from_string(cfg, name); }
  return setting;
}

// Where a write of config node `cfg`'s setting `name` goes: a View's
// Presentation State for one of its presentation settings, else the node.
internal CFG_Node *
rd_cfg_setting_home(CFG_Node *cfg, String8 name)
{
  RD_ViewAddress view = rd_view_address_from_cfg(cfg);
  if(rd_view_address_is_nil(view) || view.owner == RD_ViewOwnerKind_Transient || rd_view_setting_is_logical(name)) { return cfg; }
  return rd_view_presentation_alloc(view);
}

// Saves `value` as config node `cfg`'s own `name`; an empty one goes back to
// what it has without. The user's goes to the person's settings, unless it is
// this device's or this device already differs. Returns whether it is a value
// the setting can have.
internal B32
rd_cfg_setting_write(CFG_Node *cfg, String8 name, String8 value)
{
  return rd_cfg_setting_change(cfg, name, WHEELHOUSE_CHANGE_TO, value);
}

// As WHEELHOUSE_CHANGE_TO, or as _ALONG: one more step of the change before
// it, which is undone with it.
internal B32
rd_cfg_setting_change(CFG_Node *cfg, String8 name, U32 change, String8 value)
{
  if(cfg == &cfg_nil_node || UISHELL_APP_SETTING_WRITE(cfg, name, value, value.size != 0)) { return 1; }
  String8 key = rd_setting_key(cfg, name);
  if(key.size != 0) { return rd_setting_change(key, change, value); }
  if(value.size != 0)
  {
    cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, rd_cfg_setting_home(cfg, name), name), value);
    return 1;
  }
  // A View's is in its Presentation State, and may be in its node too.
  CFG_Node *setting = rd_cfg_setting_child(cfg, name);
  if(setting->parent != cfg) { cfg_node_release(rd_state->cfg, setting); }
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(cfg, name));
  return 1;
}

////////////////////////////////
//~ Changing the user's and the project's settings

read_only global String8 rd_project_key_prefix = str8_lit_comp("project.");

// What the core calls config node `cfg`'s setting `name`; empty for one that
// is neither the user's nor the project's.
internal String8
rd_setting_key(CFG_Node *cfg, String8 name)
{
  if(cfg->parent != cfg_node_root()) { return str8_zero(); }
  if(str8_match(cfg->string, str8_lit("user"), 0)) { return name; }
  if(str8_match(cfg->string, str8_lit("project"), 0)) { return push_str8f(rd_frame_arena(), "%S%S", rd_project_key_prefix, name); }
  return str8_zero();
}

// What is held here for the setting `key`: this device's own value, or the
// project's.
internal String8
rd_setting_held(String8 key)
{
  if(!str8_match(str8_prefix(key, rd_project_key_prefix.size), rd_project_key_prefix, 0)) { return rd_device_setting(rd_user_cfg(), key); }
  CFG_Node *project = cfg_node_child_from_string(cfg_node_root(), str8_lit("project"));
  return cfg_node_child_from_string(project, str8_skip(key, rd_project_key_prefix.size))->first->string;
}

// Saves what the core's last change left to the host.
internal void
rd_setting_keep(void)
{
  WheelhouseText k = {0}, v = {0};
  for(U64 i = 0; wheelhouse_setting_keep(rd_state->settings, i, &k, &v); i += 1)
  {
    String8 key = str8((U8 *)k.data, k.len), value = str8((U8 *)v.data, v.len);
    if(str8_match(rd_setting_held(key), value, 0)) { continue; }
    if(str8_match(str8_prefix(key, rd_project_key_prefix.size), rd_project_key_prefix, 0))
    {
      CFG_Node *project = cfg_node_child_from_string(cfg_node_root(), str8_lit("project"));
      String8 name = str8_skip(key, rd_project_key_prefix.size);
      if(value.size == 0) { cfg_node_release(rd_state->cfg, cfg_node_child_from_string(project, name)); }
      else if(project != &cfg_nil_node) { cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, project, name), value); }
    }
    else { rd_device_setting_write(rd_user_cfg(), key, value); }
  }
  rd_request_frame();
}

internal WheelhouseText
rd_setting_held_text(void *host, WheelhouseText key)
{
  return rd_setting_text(rd_setting_held(str8((U8 *)key.data, key.len)));
}

// Every change to the user's or the project's settings: `change` is a
// WHEELHOUSE_CHANGE_*. Returns whether `value` is one the setting can have.
internal B32
rd_setting_change(String8 key, U32 change, String8 value)
{
  B32 changed = wheelhouse_setting_change(rd_state->settings, rd_setting_text(key), change, rd_setting_text(value), rd_setting_text(rd_setting_held(key)));
  rd_setting_keep();
  return changed;
}

// Chooses the theme `name`, just saved from what is seen.
internal B32
rd_setting_choose_saved_theme(String8 name)
{
  B32 chosen = wheelhouse_setting_choose_saved_theme(rd_state->settings, rd_setting_held_text, 0, rd_setting_text(name));
  rd_setting_keep();
  return chosen;
}

// Gives this device its own value of one of the person's settings, starting
// from the one it has, or takes it away.
internal void
rd_user_setting_differs(CFG_Node *user, String8 name, B32 differs)
{
  if(user == rd_user_cfg()) { rd_setting_change(name, differs ? WHEELHOUSE_CHANGE_ONLY_HERE : WHEELHOUSE_CHANGE_EVERYWHERE, str8_zero()); }
}

//- Panel Presentation State (CONTEXT.md, "Presentation State")
//
// What a panel shows is its arrangement's; how this device shows it is kept
// beside the arrangement, by panel address, in its owner's host (a
// workspace's node, the window for a window's own panels and its sidebar),
// which the Dashboard's presentation file saves with it:
//
//   panel_presentation: {
//     workspace: {panel: 3 focused tab_edge: left tab_strip_width: 12}
//     sidebar: {panel: 2 section_collapsed}
//   }
//
// `focused` is the focus mark (the last marked panel in tree order has
// focus). `tab_edge` is the edge its tab strip sits on (top when absent), and
// `tab_strip_width` a side strip's width in ems (the style's default when
// absent). A record saved before #858 marks a bottom edge with the flag
// `tabs_on_bottom`; it reads as `tab_edge: bottom`, and is rewritten so
// before the presentation file is saved (rd_panel_presentation_migrate).
// A panel's record goes when its arrangement is saved without it,
// and moves with the tabs of a panel lifted into a split
// (rd_arrangement_add). A `floating` record, from before Floating Panels
// were removed, goes at the next sweep (rd_presentation_sweep).

internal U64
rd_panel_presentation_number(CFG_Node *record, String8 name)
{
  String8 n = cfg_node_child_from_string(record, name)->first->string;
  return n.size && n.size < 18 && str8_is_integer(n, 10) ? u64_from_str8(n, 10) : 0;
}

internal B32
rd_panel_presentation_is(CFG_Node *record, RD_PanelOwner owner)
{
  return str8_match(record->string, rd_panel_owner_kind_name(owner.kind), 0);
}

internal RD_PanelID
rd_panel_presentation_id(CFG_Node *record)
{
  return rd_panel_presentation_number(record, str8_lit("panel"));
}

internal CFG_Node *
rd_panel_presentation_from_panel(RD_PanelAddress panel)
{
  CFG_Node *root = cfg_node_child_from_string(rd_cfg_from_panel_owner(panel.owner), RD_PANEL_PRESENTATION_ROOT);
  for(CFG_Node *c = root->first; c != &cfg_nil_node && panel.id != 0; c = c->next)
  {
    if(rd_panel_presentation_is(c, panel.owner) && rd_panel_presentation_id(c) == panel.id) { return c; }
  }
  return &cfg_nil_node;
}

internal CFG_Node *
rd_panel_presentation_alloc(RD_PanelAddress panel)
{
  CFG_Node *record = rd_panel_presentation_from_panel(panel);
  CFG_Node *host = rd_cfg_from_panel_owner(panel.owner);
  if(record != &cfg_nil_node || host == &cfg_nil_node || panel.id == 0) { return record; }
  CFG_Node *root = cfg_node_child_from_string_or_alloc(rd_state->cfg, host, RD_PANEL_PRESENTATION_ROOT);
  record = cfg_node_new(rd_state->cfg, root, rd_panel_owner_kind_name(panel.owner.kind));
  cfg_node_newf(rd_state->cfg, cfg_node_new(rd_state->cfg, record, str8_lit("panel")), "%I64u", panel.id);
  return record;
}

internal B32
rd_panel_flag(RD_PanelAddress panel, String8 name)
{
  return cfg_node_child_from_string(rd_panel_presentation_from_panel(panel), name) != &cfg_nil_node;
}

// A record left with only what names it goes.
internal void
rd_panel_presentation_release_if_empty(CFG_Node *record)
{
  B32 empty = 1;
  for(CFG_Node *c = record->first; c != &cfg_nil_node && empty; c = c->next)
  { empty = str8_match(c->string, str8_lit("panel"), 0); }
  if(empty && record != &cfg_nil_node) { cfg_node_release(rd_state->cfg, record); }
}

internal void
rd_panel_flag_set(RD_PanelAddress panel, String8 name, B32 on)
{
  if(on == rd_panel_flag(panel, name)) { return; }
  CFG_Node *record = rd_panel_presentation_alloc(panel);
  if(on) { cfg_node_new(rd_state->cfg, record, name); return; }
  cfg_node_release(rd_state->cfg, cfg_node_child_from_string(record, name));
  rd_panel_presentation_release_if_empty(record);
}

// A value of the panel's Presentation State, such as `tab_edge: left`; empty
// when it has none.
internal String8
rd_panel_value(RD_PanelAddress panel, String8 name)
{
  return cfg_node_child_from_string(rd_panel_presentation_from_panel(panel), name)->first->string;
}

// Setting an empty value removes it.
internal void
rd_panel_value_set(RD_PanelAddress panel, String8 name, String8 value)
{
  // Nothing to do when the value is already there: the same non-empty value,
  // or an empty one with no entry. (An entry with an empty value still goes.)
  if(str8_match(value, rd_panel_value(panel, name), 0) &&
     (value.size != 0 || cfg_node_child_from_string(rd_panel_presentation_from_panel(panel), name) == &cfg_nil_node)) { return; }
  if(value.size == 0)
  {
    CFG_Node *record = rd_panel_presentation_from_panel(panel);
    cfg_node_release(rd_state->cfg, cfg_node_child_from_string(record, name));
    rd_panel_presentation_release_if_empty(record);
    return;
  }
  CFG_Node *record = rd_panel_presentation_alloc(panel);
  if(record == &cfg_nil_node) { return; }
  cfg_node_new_replacef(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, record, name), "%S", value);
}

//- The tab edge

read_only global String8 rd_tab_edge_names[RD_TabEdge_COUNT] =
{
  str8_lit_comp("top"), str8_lit_comp("bottom"), str8_lit_comp("left"), str8_lit_comp("right"),
};

// Unknown names are the top edge.
internal RD_TabEdge
rd_tab_edge_from_name(String8 name)
{
  for EachIndex(e, RD_TabEdge_COUNT) { if(str8_match(rd_tab_edge_names[e], name, StringMatchFlag_CaseInsensitive)) { return (RD_TabEdge)e; } }
  return RD_TabEdge_Top;
}

// A record saved before #858 marks a bottom edge with `tabs_on_bottom`; it
// becomes `tab_edge: bottom`.
internal void
rd_panel_presentation_migrate(CFG_Node *record)
{
  CFG_Node *old = cfg_node_child_from_string(record, str8_lit("tabs_on_bottom"));
  if(old == &cfg_nil_node) { return; }
  cfg_node_release(rd_state->cfg, old);
  if(cfg_node_child_from_string(record, str8_lit("tab_edge")) == &cfg_nil_node)
  { cfg_node_new(rd_state->cfg, cfg_node_new(rd_state->cfg, record, str8_lit("tab_edge")), rd_tab_edge_names[RD_TabEdge_Bottom]); }
}

internal void
rd_panel_tab_edge_set(RD_PanelAddress panel, RD_TabEdge edge)
{
  CFG_Node *record = rd_panel_presentation_from_panel(panel);
  if(record != &cfg_nil_node) { rd_panel_presentation_migrate(record); }
  rd_panel_value_set(panel, str8_lit("tab_edge"), edge == RD_TabEdge_Top ? str8_zero() : rd_tab_edge_names[edge]);
}

internal UI_Key
rd_tab_strip_divider_key(RD_PanelAddress panel)
{
  return ui_key_from_stringf(rd_panel_ui_key(panel), "tab_strip_divider");
}

// A side strip's width, in ems; 0 goes back to the style's default.
internal void
rd_panel_tab_strip_set(RD_PanelAddress panel, F32 em)
{
  Temp scratch = scratch_begin(0, 0);
  rd_panel_value_set(panel, str8_lit("tab_strip_width"), em > 0 ? push_str8f(scratch.arena, "%.2f", em) : str8_zero());
  scratch_end(scratch);
}

internal void
rd_panel_focus_mark(RD_PanelAddress panel)
{
  CFG_Node *root = cfg_node_child_from_string(rd_cfg_from_panel_owner(panel.owner), RD_PANEL_PRESENTATION_ROOT);
  for(CFG_Node *c = root->first, *next = &cfg_nil_node; c != &cfg_nil_node; c = next)
  {
    next = c->next;
    RD_PanelID id = rd_panel_presentation_id(c);
    if(rd_panel_presentation_is(c, panel.owner) && id != panel.id) { rd_panel_flag_set(rd_panel_address(panel.owner, id), str8_lit("focused"), 0); }
  }
  rd_panel_flag_set(panel, str8_lit("focused"), 1);
}

// rd_panel_presentation_hook.
internal RD_PanelPresentation
rd_panel_presentation(RD_PanelAddress panel)
{
  RD_PanelPresentation result = {0};
  CFG_Node *record = rd_panel_presentation_from_panel(panel);
  result.focused = cfg_node_child_from_string(record, str8_lit("focused")) != &cfg_nil_node;
  String8 edge = cfg_node_child_from_string(record, str8_lit("tab_edge"))->first->string;
  result.tab_edge = rd_tab_edge_from_name(edge);
  if(edge.size == 0 && cfg_node_child_from_string(record, str8_lit("tabs_on_bottom")) != &cfg_nil_node) { result.tab_edge = RD_TabEdge_Bottom; }
  String8 width = cfg_node_child_from_string(record, str8_lit("tab_strip_width"))->first->string;
  result.tab_strip_em = width.size ? (F32)f64_from_str8(width) : 0.f;
  if(!(result.tab_strip_em > 0.f && result.tab_strip_em < 1000.f)) { result.tab_strip_em = 0.f; }
  return result;
}

// As `arrangement` is set: a lifted panel takes the Presentation State of
// the panel whose tabs it took, and a panel the arrangement no longer has
// loses its own.
internal void
rd_panel_presentation_arranged(RD_Arrangement *arrangement)
{
  RD_PanelOwner owner = arrangement->owner;
  CFG_Node *root = cfg_node_child_from_string(rd_cfg_from_panel_owner(owner), RD_PANEL_PRESENTATION_ROOT);
  if(root == &cfg_nil_node) { return; }
  for(RD_ArrangementPanel *p = arrangement->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(arrangement->root, p))
  {
    CFG_Node *from = rd_panel_presentation_from_panel(rd_panel_address(owner, p->options_from));
    if(p->options_from == 0 || from == &cfg_nil_node) { continue; }
    CFG_Node *to = rd_panel_presentation_from_panel(rd_panel_address(owner, p->id));
    if(to != &cfg_nil_node) { cfg_node_release(rd_state->cfg, to); }
    cfg_node_new_replacef(rd_state->cfg, cfg_node_child_from_string(from, str8_lit("panel")), "%I64u", p->id);
  }
  for(CFG_Node *c = root->first, *next = &cfg_nil_node; c != &cfg_nil_node; c = next)
  {
    next = c->next;
    if(rd_panel_presentation_is(c, owner) && rd_arrangement_panel_from_id(arrangement, rd_panel_presentation_id(c)) == &rd_nil_arrangement_panel)
    { cfg_node_release(rd_state->cfg, c); }
  }
  if(root->first == &cfg_nil_node) { cfg_node_release(rd_state->cfg, root); }
}

//- Orphaned Presentation State
//
// A View's Presentation State goes with it (rd_view_release), and a panel's
// with the panel when its arrangement is set without it; a record left by
// an older build, a hand edit or a crash has nothing to go with. Before the
// presentation file is saved, the records of `host` (a window, or an open
// workspace) whose View or panel is nowhere go. Only owners whose
// arrangements are live are judged: a kept workspace's Views are its
// record's until it reopens.
internal void
rd_presentation_sweep(CFG_Node *host)
{
  B32 window = str8_match(host->string, str8_lit("window"), 0);
  if(!window && !str8_match(host->string, str8_lit("workspace"), 0)) { return; }
  // Views, by the address each record names.
  CFG_Node *views = cfg_node_child_from_string(host, RD_VIEW_PRESENTATION_ROOT);
  for(CFG_Node *c = views->first, *next = &cfg_nil_node; c != &cfg_nil_node; c = next)
  {
    next = c->next;
    RD_ViewOwnerKind kinds[] = {RD_ViewOwnerKind_Workspace, RD_ViewOwnerKind_Dashboard, RD_ViewOwnerKind_Window};
    RD_ViewOwnerKind kind = RD_ViewOwnerKind_Null;
    for(U64 i = 0; i < ArrayCount(kinds); i++) { if(str8_match(c->string, rd_view_owner_kind_name(kinds[i]), 0)) { kind = kinds[i]; } }
    if(kind == RD_ViewOwnerKind_Null) { continue; }
    // A window's own Views are a Workspace's once it has a Workspace ID.
    if(kind == RD_ViewOwnerKind_Workspace && window && cfg_node_child_from_string(host, str8_lit("workspace_id")) == &cfg_nil_node) { continue; }
    if(kind != RD_ViewOwnerKind_Workspace && !window) { continue; }
    RD_PanelOwner owner = kind == RD_ViewOwnerKind_Workspace ? rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, host) :
                                                               rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, host);
    if(rd_arrangement_version(owner) == 0) { continue; }
    UIShell_WorkspaceId id = kind == RD_ViewOwnerKind_Workspace ? owner.id : uishell_window_id_from_cfg(host);
    RD_ViewInstance instance = cfg_node_child_from_string(c, str8_lit("previous")) != &cfg_nil_node ? RD_ViewInstance_Previous : RD_ViewInstance_Current;
    RD_ViewAddress address = rd_view_address_make(kind, id, cfg_node_child_from_string(c, str8_lit("key"))->first->string, instance);
    if(rd_cfg_from_view(address) == &cfg_nil_node) { cfg_node_release(rd_state->cfg, c); }
  }
  if(views != &cfg_nil_node && views->first == &cfg_nil_node) { cfg_node_release(rd_state->cfg, views); }
  // Panels, by owner and Panel ID.
  CFG_Node *panels = cfg_node_child_from_string(host, RD_PANEL_PRESENTATION_ROOT);
  for(CFG_Node *c = panels->first, *next = &cfg_nil_node; c != &cfg_nil_node; c = next)
  {
    next = c->next;
    // A Floating Panel's, saved before they were removed, goes.
    if(str8_match(c->string, str8_lit("floating"), 0)) { cfg_node_release(rd_state->cfg, c); continue; }
    rd_panel_presentation_migrate(c);
    RD_PanelOwnerKind kinds[] = {RD_PanelOwnerKind_Workspace, RD_PanelOwnerKind_Sidebar};
    RD_PanelOwnerKind kind = RD_PanelOwnerKind_Null;
    for(U64 i = 0; i < ArrayCount(kinds); i++) { if(str8_match(c->string, rd_panel_owner_kind_name(kinds[i]), 0)) { kind = kinds[i]; } }
    if(kind == RD_PanelOwnerKind_Null || (kind == RD_PanelOwnerKind_Sidebar && !window)) { continue; }
    if(kind == RD_PanelOwnerKind_Workspace && window && cfg_node_child_from_string(host, str8_lit("workspace_id")) == &cfg_nil_node) { continue; }
    RD_PanelOwner owner = rd_panel_owner_from_host(kind, host);
    if(rd_arrangement_version(owner) == 0) { continue; }
    if(!rd_panel_exists(rd_panel_address(owner, rd_panel_presentation_id(c)))) { cfg_node_release(rd_state->cfg, c); }
  }
  if(panels != &cfg_nil_node && panels->first == &cfg_nil_node) { cfg_node_release(rd_state->cfg, panels); }
}

//- Fixtures: arrangements diagnostics and tests build directly, through the
// same operations commands use.

// `host`'s (a workspace's, or a window's own) panels' owner.
internal RD_PanelOwner
rd_fixture_owner(CFG_Node *host)
{
  return rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, host);
}

// The first leaf of `owner`'s arrangement, which is made a single empty
// panel when it has none.
internal RD_PanelAddress
rd_fixture_leaf(RD_PanelOwner owner)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, owner);
  B32 empty = a->root == &rd_nil_arrangement_panel;
  RD_ArrangementPanel *leaf = rd_dock_restore_leaf(a);
  RD_PanelAddress result = rd_panel_address(owner, leaf->id);
  if(empty) { rd_arrangement_set(a); }
  scratch_end(scratch);
  return result;
}

// A new View of `kind` showing `expr` as `panel`'s last tab, its Selected
// View if `select`.
internal CFG_Node *
rd_fixture_view(RD_PanelAddress panel, String8 kind, String8 expr, B32 select)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
  RD_ArrangementPanel *p = rd_arrangement_panel_from_id(a, panel.id);
  CFG_Node *view = rd_view_alloc(panel.owner, kind, expr);
  rd_arrangement_insert_tab(a, rd_view_address_from_cfg(view), panel.id, p->last_tab ? p->last_tab->view : rd_nil_view_address, select);
  rd_arrangement_set(a);
  scratch_end(scratch);
  return view;
}

// The panel splitting `panel` along `dir` makes.
internal RD_PanelAddress
rd_fixture_split(RD_PanelAddress panel, Dir2 dir)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
  RD_PanelAddress result = rd_panel_address(panel.owner, rd_arrangement_split(a, panel.id, dir));
  rd_arrangement_set(a);
  scratch_end(scratch);
  return result;
}

// The tabs of `owner`'s arrangement whose View is of `kind`.
internal U64
rd_fixture_count(RD_PanelOwner owner, String8 kind)
{
  U64 count = 0;
  RD_Arrangement *a = rd_arrangement_live(owner);
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  {
    for(RD_ArrangementTab *t = p->first_tab; t; t = t->next) { count += str8_match(rd_cfg_from_view(t->view)->string, kind, 0); }
  }
  return count;
}

// The View of `owner`'s first tab of `kind`, or nil.
internal CFG_Node *
rd_fixture_find(RD_PanelOwner owner, String8 kind)
{
  RD_Arrangement *a = rd_arrangement_live(owner);
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  {
    for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
    {
      CFG_Node *view = rd_cfg_from_view(t->view);
      if(str8_match(view->string, kind, 0)) { return view; }
    }
  }
  return &cfg_nil_node;
}

// Removes `view`'s tab, which releases it.
internal void
rd_fixture_remove(CFG_Node *view)
{
  Temp scratch = scratch_begin(0, 0);
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, rd_panel_from_view(address).owner);
  if(rd_arrangement_remove_tab(a, address)) { rd_arrangement_set(a); }
  scratch_end(scratch);
}

// Makes `view` its panel's Selected View; with `on` 0, its panel has none.
internal void
rd_fixture_select(CFG_Node *view, B32 on)
{
  Temp scratch = scratch_begin(0, 0);
  RD_ViewAddress address = rd_view_address_from_cfg(view);
  RD_PanelAddress panel = rd_panel_from_view(address);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
  if(rd_arrangement_select(a, panel.id, on ? address : rd_nil_view_address)) { rd_arrangement_set(a); }
  scratch_end(scratch);
}

// Removes `panel` and its Views, its siblings keeping their weights.
internal void
rd_fixture_remove_panel(RD_PanelAddress panel)
{
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel.owner);
  if(rd_arrangement_remove(a, panel.id)) { rd_arrangement_set(a); }
  scratch_end(scratch);
}

// Sets `owner`'s arrangement aside, with its host's Views and Presentation
// State, leaving it empty for a fixture to build; rd_fixture_restore puts it
// back as it was, and drops whatever the fixture made.
internal RD_FixtureSaved
rd_fixture_isolate(Arena *arena, RD_PanelOwner owner)
{
  RD_FixtureSaved saved = {0};
  saved.layout = rd_arrangement_from_panel_owner(arena, owner);
  saved.host = rd_cfg_from_panel_owner(owner);
  B32 workspace = owner.kind == RD_PanelOwnerKind_Workspace || str8_match(saved.host->string, str8_lit("workspace"), 0);
  String8 names[] = {workspace ? RD_VIEW_NAMESPACE_WORKSPACE : RD_VIEW_NAMESPACE_WINDOW, RD_PANEL_PRESENTATION_ROOT, RD_VIEW_PRESENTATION_ROOT};
  CFG_Node **nodes[] = {&saved.views, &saved.panel_presentation, &saved.view_presentation};
  for(U64 i = 0; i < ArrayCount(names); i++)
  {
    *nodes[i] = cfg_node_child_from_string(saved.host, names[i]);
    cfg_node_unhook(rd_state->cfg, saved.host, *nodes[i]);
  }
  rd_arrangement_set(rd_arrangement_alloc(arena, owner));
  return saved;
}

internal void
rd_fixture_restore(RD_FixtureSaved saved)
{
  Temp scratch = scratch_begin(0, 0);
  CFG_Node *host = saved.host;
  B32 workspace = saved.layout->owner.kind == RD_PanelOwnerKind_Workspace || str8_match(host->string, str8_lit("workspace"), 0);
  String8 names[] = {workspace ? RD_VIEW_NAMESPACE_WORKSPACE : RD_VIEW_NAMESPACE_WINDOW, RD_PANEL_PRESENTATION_ROOT, RD_VIEW_PRESENTATION_ROOT};
  CFG_Node *nodes[] = {saved.views, saved.panel_presentation, saved.view_presentation};
  // The layout's Views are back before it is set, which keeps its tabs; its
  // Presentation State after, which setting it leaves alone.
  for(U64 i = 0; i < ArrayCount(names); i++) { cfg_node_release(rd_state->cfg, cfg_node_child_from_string(host, names[i])); }
  if(nodes[0] != &cfg_nil_node) { cfg_node_insert_child(rd_state->cfg, host, host->last, nodes[0]); }
  RD_Arrangement *layout = rd_arrangement_copy(scratch.arena, saved.layout);
  rd_arrangement_set(layout);
  for(U64 i = 1; i < ArrayCount(names); i++)
  {
    if(nodes[i] != &cfg_nil_node) { cfg_node_insert_child(rd_state->cfg, host, host->last, nodes[i]); }
  }
  scratch_end(scratch);
}

//~ Workspace mounts

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_owner_cfg(Arena *arena, CFG_Node *window, CFG_Node *owner)
{
  RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, owner);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(arena, panel_owner);
  UIShell_WorkspaceMount mount = {0};
  mount.owner_cfg = owner;
  mount.window_cfg = window;
  mount.workspace_cfg = str8_match(owner->string, str8_lit("workspace"), 0) ? owner : &cfg_nil_node;
  mount.arrangement = arrangement;
  mount.owner = panel_owner;
  mount.panel_tree = rd_panel_tree_from_arrangement(arena, panel_owner, arrangement);
  return mount;
}

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_sidebar(Arena *arena, CFG_Node *window)
{
  RD_PanelOwner panel_owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Sidebar, window);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(arena, panel_owner);
  UIShell_WorkspaceMount mount = {0};
  mount.owner_cfg = window;
  mount.window_cfg = window;
  mount.workspace_cfg = &cfg_nil_node;
  mount.arrangement = arrangement;
  mount.owner = panel_owner;
  mount.panel_tree = rd_panel_tree_from_arrangement(arena, panel_owner, arrangement);
  return mount;
}

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_dock(Arena *arena, RD_PanelOwner owner)
{
  CFG_Node *host = rd_cfg_from_panel_owner(owner);
  UIShell_WorkspaceMount mount = {0};
  mount.owner_cfg = host;
  mount.window_cfg = rd_window_from_cfg(host);
  mount.workspace_cfg = str8_match(host->string, str8_lit("workspace"), 0) ? host : &cfg_nil_node;
  mount.arrangement = rd_arrangement_from_panel_owner(arena, owner);
  mount.owner = owner;
  mount.panel_tree = rd_panel_tree_from_arrangement(arena, owner, mount.arrangement);
  return mount;
}

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_panel_owner(Arena *arena, RD_PanelOwner owner)
{
  CFG_Node *host = rd_cfg_from_panel_owner(owner);
  if(owner.kind == RD_PanelOwnerKind_Sidebar) { return uishell_workspace_mount_from_sidebar(arena, host); }
  if(owner.kind == RD_PanelOwnerKind_Dock) { return uishell_workspace_mount_from_dock(arena, owner); }
  return uishell_workspace_mount_from_owner_cfg(arena, rd_window_from_cfg(host), host);
}

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_window(Arena *arena, CFG_Node *window)
{
  CFG_NodePtrList workspaces = cfg_node_child_list_from_string(arena, window, str8_lit("workspace"));
  CFG_Node *owner = window;
  if(workspaces.count != 0)
  {
    RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
    CFG_ID selected_workspace_id = ws != &rd_nil_window_state ? ws->root_controlled_split_selected_workspace_id : 0;
    if(selected_workspace_id != window->id)
    {
      owner = workspaces.first->v;
      for(CFG_NodePtrNode *n = workspaces.first; n != 0; n = n->next)
      {
        if(n->v->id == selected_workspace_id)
        {
          owner = n->v;
          break;
        }
      }
    }
  }
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_owner_cfg(arena, window, owner);
  return mount;
}

// The mount of the panels View `cfg` is in, else of the workspace (or the
// window) `cfg` is in.
internal UIShell_WorkspaceMount
uishell_workspace_mount_from_cfg(Arena *arena, CFG_Node *cfg)
{
  RD_PanelAddress panel = rd_panel_from_cfg(cfg);
  if(panel.id != 0) { return uishell_workspace_mount_from_panel_owner(arena, panel.owner); }
  CFG_Node *window = rd_window_from_cfg(cfg);
  CFG_Node *workspace = uishell_workspace_cfg_from_cfg(cfg);
  return uishell_workspace_mount_from_owner_cfg(arena, window, workspace != &cfg_nil_node ? workspace : window);
}

internal UIShell_WorkspaceMount
uishell_workspace_mount_from_current_regs(Arena *arena)
{
  CFG_Node *cfg = rd_cfg_from_view(uishell_regs()->view);
  if(cfg == &cfg_nil_node)
  {
    cfg = rd_cfg_from_view(uishell_regs()->tab);
  }
  if(cfg == &cfg_nil_node && rd_cfg_from_panel_owner(uishell_regs()->panel.owner) != &cfg_nil_node)
  {
    return uishell_workspace_mount_from_panel_owner(arena, uishell_regs()->panel.owner);
  }
  if(cfg == &cfg_nil_node)
  {
    cfg = cfg_node_from_id(uishell_regs()->window);
  }
  if(cfg == &cfg_nil_node)
  {
    cfg = cfg_node_from_id(rd_state->last_focused_window);
  }
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_cfg(arena, cfg);
  return mount;
}

internal UIShell_ControlledSplit
uishell_root_controlled_split_from_window(Arena *arena, CFG_Node *window)
{
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  CFG_ID selected_workspace_id = window->id;
  CFG_NodePtrList workspace_cfgs = cfg_node_child_list_from_string(arena, window, str8_lit("workspace"));
  if(workspace_cfgs.count != 0)
  {
    selected_workspace_id = workspace_cfgs.first->v->id;
  }
  if(ws != &rd_nil_window_state)
  {
    if(!ws->root_controlled_split_initialized)
    {
      ws->root_controlled_split_initialized = 1;
      ws->root_controlled_split_selected_workspace_id = selected_workspace_id;
    }
    selected_workspace_id = ws->root_controlled_split_selected_workspace_id;
  }
  
  UIShell_MaterializedWorkspaceInventory inventory = {0};
  // A window shows panels of its own beside its workspaces when it has an
  // arrangement of its own, or the core keeps one for it, which a window
  // saved since has none of until its records are read
  // (uishell_workspace_store.c).
  B32 own_panels = cfg_node_child_from_string(window, str8_lit("workspace_id")) != &cfg_nil_node &&
    rd_arrangement_live(rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, window))->root != &rd_nil_arrangement_panel;
  B32 own_committed = cfg_node_child_from_string(window, str8_lit("arrangement_generation")) != &cfg_nil_node;
  if(workspace_cfgs.count == 0 || own_panels || own_committed)
  {
    UIShell_MaterializedWorkspace *workspace = push_array(arena, UIShell_MaterializedWorkspace, 1);
    workspace->id = window->id;
    // The window's own layout is a workspace too, with its ID on the window.
    // Workspaces from files saved before IDs get theirs on first read.
    workspace->workspace_id = uishell_workspace_id_from_cfg(window);
    workspace->display_name = rd_label_from_cfg(window);
    if(workspace->display_name.size == 0)
    {
      workspace->display_name = str8_lit("Workspace");
    }
    workspace->mount = uishell_workspace_mount_from_owner_cfg(arena, window, window);
    DLLPushBack(inventory.first, inventory.last, workspace);
    inventory.count += 1;
    if(workspace->id == selected_workspace_id)
    {
      inventory.selected = workspace;
    }
  }
  if(workspace_cfgs.count != 0)
  {
    for(CFG_NodePtrNode *n = workspace_cfgs.first; n != 0; n = n->next)
    {
      CFG_Node *workspace_cfg = n->v;
      UIShell_MaterializedWorkspace *workspace = push_array(arena, UIShell_MaterializedWorkspace, 1);
      workspace->id = workspace_cfg->id;
      workspace->workspace_id = uishell_workspace_id_from_cfg(workspace_cfg);
      workspace->display_name = rd_label_from_cfg(workspace_cfg);
      if(workspace->display_name.size == 0)
      {
        workspace->display_name = push_str8f(arena, "Workspace %I64u", inventory.count+1);
      }
      workspace->mount = uishell_workspace_mount_from_owner_cfg(arena, window, workspace_cfg);
      DLLPushBack(inventory.first, inventory.last, workspace);
      inventory.count += 1;
      if(workspace->id == selected_workspace_id)
      {
        inventory.selected = workspace;
      }
    }
  }
  if(inventory.selected == 0)
  {
    inventory.selected = inventory.first;
    if(ws != &rd_nil_window_state && inventory.selected != 0)
    {
      ws->root_controlled_split_selected_workspace_id = inventory.selected->id;
    }
  }
  
  UIShell_ControlledSplit split =
  {
    window,
    inventory,
  };
  return split;
}

//- Presentation State: each window's Visible Workspace and input host.
//
// Until workspaces have IDs (state model step 1 re-keys these by Workspace
// ID), the user file marks the visible workspace's node `visible`, and the
// window's `input_host` names the panel tree whose focused panel takes
// input: `sidebar` or `workspace`. Each tree's focus mark is its panels'
// Presentation State already. The window state is the live copy; it is written to config before
// each save rather than wherever it changes, and only where it differs.

internal String8
rd_window_input_host(RD_WindowState *ws, CFG_Node *window)
{
  String8 host = str8_zero();
  if(rd_panel_exists(ws->active_panel) && rd_window_from_cfg(rd_cfg_from_panel_owner(ws->active_panel.owner)) == window)
  {
    RD_DockHostKind kind = rd_dock_host_kind_from_panel_owner(ws->active_panel.owner);
    if(kind == RD_DockHostKind_Sidebar) { host = str8_lit("sidebar"); }
    else if(kind == RD_DockHostKind_WorkspaceRegion) { host = str8_lit("workspace"); }
  }
  return host;
}

internal void
rd_window_save_presentation(RD_WindowState *ws)
{
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  if(window == &cfg_nil_node) { return; }
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, window);
  CFG_ID visible = split.inventory.selected ? split.inventory.selected->id : 0;
  for(CFG_Node *n = window->first; n != &cfg_nil_node; n = n->next)
  {
    if(!str8_match(n->string, str8_lit("workspace"), 0)) { continue; }
    CFG_Node *marker = cfg_node_child_from_string(n, str8_lit("visible"));
    if(n->id == visible && marker == &cfg_nil_node) { cfg_node_new(rd_state->cfg, n, str8_lit("visible")); }
    else if(n->id != visible && marker != &cfg_nil_node) { cfg_node_release(rd_state->cfg, marker); }
  }
  String8 host = rd_window_input_host(ws, window);
  CFG_Node *host_cfg = cfg_node_child_from_string(window, str8_lit("input_host"));
  if(host.size == 0 && host_cfg != &cfg_nil_node) { cfg_node_release(rd_state->cfg, host_cfg); }
  else if(host.size != 0 && !str8_match(host_cfg->first->string, host, 0))
  {
    cfg_node_new_replace(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("input_host")), host);
  }
  scratch_end(scratch);
}

// A new window state starts from what the user file saved.
internal void
rd_window_restore_presentation(RD_WindowState *ws)
{
  CFG_Node *window = cfg_node_from_id(ws->cfg_id);
  for(CFG_Node *n = window->first; n != &cfg_nil_node; n = n->next)
  {
    if(str8_match(n->string, str8_lit("workspace"), 0) && cfg_node_child_from_string(n, str8_lit("visible")) != &cfg_nil_node)
    {
      ws->root_controlled_split_selected_workspace_id = n->id;
      break;
    }
  }
  Temp scratch = scratch_begin(0, 0);
  String8 host = cfg_node_child_from_string(window, str8_lit("input_host"))->first->string;
  RD_PanelTree tree = {&rd_nil_panel_node, &rd_nil_panel_node};
  if(str8_match(host, str8_lit("sidebar"), 0))
  {
    tree = uishell_workspace_mount_from_sidebar(scratch.arena, window).panel_tree;
  }
  else if(str8_match(host, str8_lit("workspace"), 0))
  {
    tree = uishell_workspace_mount_from_window(scratch.arena, window).panel_tree;
  }
  if(tree.focused != &rd_nil_panel_node) { ws->active_panel = tree.focused->address; }
  scratch_end(scratch);
}

internal void
rd_save_presentation(void)
{
  for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
  {
    rd_window_save_presentation(ws);
  }
}

// Moves whenever something an autosave writes may have changed.
internal U64
rd_autosave_gen(void)
{
  return cfg_change_gen() + wheelhouse_you_generation(rd_state->settings);
}

// Writes the user's and project's files if config changed since the last
// autosave, counting Presentation State saved just before. Returns whether
// it wrote.
internal B32
rd_autosave(void)
{
  rd_save_presentation();
  B32 changed = (rd_autosave_gen() != rd_state->autosave_change_gen);
  if(changed)
  {
    UISHELL_APP_AUTOSAVE();
    rd_state->autosave_change_gen = rd_autosave_gen();
  }
  return changed;
}

// Autosaves by the clock, not by frames, so a window that goes idle still
// saves its last change (#5396). Runs at each frame's end (`built`) and at
// each idle poll. A frame can change config, or Presentation State only
// rd_autosave sees, after its own autosave: one is always due after it.
internal void
rd_autosave_when_due(B32 built, U64 now_us)
{
  if(rd_state->autosave_due_us != 0 && now_us >= rd_state->autosave_due_us)
  {
    rd_autosave();
    rd_state->autosave_due_us = 0;
  }
  if(rd_state->autosave_due_us == 0 && (built || rd_autosave_gen() != rd_state->autosave_change_gen))
  {
    rd_state->autosave_due_us = now_us + (rd_state->autosave_change_gen == 0 ? RD_FIRST_AUTOSAVE_DELAY_US : RD_AUTOSAVE_DELAY_US);
  }
  if(rd_state->autosave_due_us != 0) { rd_request_idle_poll_at(rd_state->autosave_due_us); }
}

// Closing the last workspace is allowed: the close command replaces it with a
// fresh subjectless workspace until a permanent home workspace exists.
internal B32
uishell_controlled_split_workspace_can_close(UIShell_ControlledSplit *split, UIShell_MaterializedWorkspace *workspace)
{
  B32 result = (split != 0 &&
                workspace != 0 &&
                (workspace->mount.workspace_cfg != &cfg_nil_node ||
                 workspace->mount.owner_cfg == split->owner_cfg));
  return result;
}

// A subject workspace was materialized for a sidebar entity, so detaching can
// keep its layout for that entity's next materialization.
internal B32
uishell_workspace_cfg_has_subject(CFG_Node *workspace)
{
  // A missing child is cfg_nil_node, whose first is also nil with an empty string.
  return (cfg_node_child_from_string(workspace, str8_lit("sidebar_entity_kind"))->first->string.size != 0 &&
          cfg_node_child_from_string(workspace, str8_lit("sidebar_entity_id"))->first->string.size != 0);
}

// The provider of a subject workspace's entity: the Dashboard subscription
// it came from, or (not stored) the host's own, for one-off scripts and
// fixtures.
internal String8
uishell_workspace_cfg_subject_provider(CFG_Node *workspace)
{
  String8 provider = cfg_node_child_from_string(workspace, str8_lit("sidebar_entity_provider"))->first->string;
  return provider.size ? provider : uishell_sidebar_host_provider;
}

internal UIShell_WorkspaceMount *
uishell_controlled_split_selected_mount(UIShell_ControlledSplit *split)
{
  UIShell_WorkspaceMount *mount = 0;
  if(split->inventory.selected != 0)
  {
    mount = &split->inventory.selected->mount;
  }
  return mount;
}

internal F32
uishell_controlled_split_default_control_width_px(UIShell_ControlledSplit *split, Rng2F32 rect, F32 font_size)
{
  F32 rect_width = dim_2f32(rect).x;
  F32 min_width = floor_f32(font_size*4.f);
  F32 desired_width = floor_f32(font_size*32.f);
  F32 max_width = floor_f32(rect_width*0.32f);
  F32 width = 0;
  if(rect_width >= min_width*2.f)
  {
    width = Max(min_width, Min(desired_width, max_width));
  }
  return width;
}

internal Rng1F32
uishell_controlled_split_control_width_range_px(UIShell_ControlledSplit *split, Rng2F32 rect, F32 font_size)
{
  (void)split;
  F32 rect_width = dim_2f32(rect).x;
  F32 min_width = floor_f32(font_size*4.f);
  F32 max_width = Max(min_width, floor_f32(rect_width*0.32f));
  Rng1F32 result = r1f32(min_width, max_width);
  if(rect_width < min_width*2.f)
  {
    result = r1f32(0, 0);
  }
  return result;
}

// Keep the shared absolute boundary on the pixel grid and inside its allocation
// range. Clamping a width after rounding could reintroduce a fractional seam.
internal F32
uishell_controlled_split_snap_control_width(Rng2F32 rect, F32 width, Rng1F32 range)
{
  if(width <= 0.f) { return 0.f; }
  F32 min_edge = ceil_f32(rect.x0 + range.min);
  F32 max_edge = floor_f32(rect.x0 + range.max);
  if(max_edge < min_edge) { return 0.f; }
  return Max(0.f, Clamp(min_edge, round_f32(rect.x0 + width), max_edge) - rect.x0);
}

// Settled allocation is also available to commands before any UI build, and
// shares the rendered seam's pixel alignment when collapse is not animating.
internal F32
uishell_controlled_split_settled_control_width(UIShell_ControlledSplit *split, Rng2F32 rect, F32 font_size)
{
  F32 rect_width = Max(0.f, dim_2f32(rect).x);
  Rng1F32 range = uishell_controlled_split_control_width_range_px(split, rect, font_size);
  if(range.max <= range.min) { return 0; }
  F32 width = uishell_controlled_split_default_control_width_px(split, rect, font_size);
  CFG_Node *pct = cfg_node_child_from_string(split->owner_cfg, str8_lit("control_split_pct"));
  if(pct->first != &cfg_nil_node) { width = rect_width*(F32)f64_from_str8(pct->first->string); }
  return uishell_controlled_split_snap_control_width(rect, Clamp(range.min, width, range.max), range);
}

internal F32
uishell_controlled_split_control_width_px(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  // collapsed (sidebar-collapse chrome element): the control surface is hidden &
  // the workspace takes the full width. persisted next to control_split_pct.
  B32 collapsed = (cfg_node_child_from_string(split->owner_cfg, str8_lit("control_split_collapsed")) != &cfg_nil_node);
  F32 width = uishell_controlled_split_settled_control_width(split, rect, ui_top_font_size());
  // animate collapse/expand: the open width above is instant (so divider drags
  // don't lag), and a separate 0..1 factor slides the sidebar in/out from the
  // left. downstream the workspace edge (main_workspace_rect.p0.x) follows this,
  // so the title-bar tab strip follows the same moving boundary.
  F32 collapse_t = ui_anim(ui_key_from_stringf(ui_key_zero(), "control_split_collapse_t_%p", split->owner_cfg),
                           collapsed ? 0.f : 1.f, .initial = collapsed ? 0.f : 1.f, .rate = rd_state->menu_animation_rate);
  // The seam, panel layout and workspace surface must agree on one pixel
  // boundary. Independently flooring UI boxes and rounding frame edges can
  // otherwise paint over the seam at fractional drag/collapse positions.
  F32 animated_width = width*collapse_t;
  Rng1F32 range = uishell_controlled_split_control_width_range_px(split, rect, ui_top_font_size());
  // Collapse may allocate less than the settled minimum; exact zero stays zero.
  return uishell_controlled_split_snap_control_width(rect, animated_width, r1f32(0, range.max));
}

internal Rng2F32
uishell_controlled_split_control_rect(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  F32 control_width = uishell_controlled_split_control_width_px(split, rect);
  Rng2F32 result = r2f32p(rect.x0, rect.y0, rect.x0+control_width, rect.y1);
  if(control_width == 0)
  {
    result = r2f32p(rect.x0, rect.y0, rect.x0, rect.y0);
  }
  return result;
}

// uishell_tool_strip.c
internal F32 uishell_tool_strip_width_px(RD_WindowState *ws, F32 font_size, F32 room);
internal B32 uishell_tool_strip_edge_drag(RD_WindowState *ws, F32 font_size);
internal B32 uishell_tool_strip_edge_ui(RD_WindowState *ws, Rng2F32 rect);

// The strip, between the sidebar and the workspace; empty when it's hidden.
internal Rng2F32
uishell_tool_strip_rect(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  F32 control_width = uishell_controlled_split_control_width_px(split, rect);
  F32 x0 = rect.x0 + (control_width != 0 ? control_width + 1.f : 0.f);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(split->owner_cfg);
  return r2f32p(x0, rect.y0, Min(rect.x1, x0 + uishell_tool_strip_width_px(ws, rd_font_size(), rect.x1 - x0)), rect.y1);
}

internal Rng2F32
uishell_controlled_split_workspace_rect(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  Rng2F32 result = rect;
  result.x0 = uishell_tool_strip_rect(split, rect).x1;
  return result;
}

internal UI_Key
uishell_controlled_split_boundary_key(UIShell_ControlledSplit *split)
{
  return ui_key_from_stringf(ui_key_zero(), "###control_split_boundary_%I64u", split->owner_cfg->id);
}

// Moves a boundary being dragged to the pointer. Call it before anything is
// laid out by the boundary: the title bar, the sidebar, the workspace and the
// boundary's own line are built at different times, and all go by its width.
internal B32
uishell_controlled_split_boundary_drag(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  F32 rect_width = dim_2f32(rect).x;
  if(rect_width <= 0 || !ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], uishell_controlled_split_boundary_key(split))) { return 0; }
  Rng1F32 range = uishell_controlled_split_control_width_range_px(split, rect, ui_top_font_size());
  F32 width = Clamp(range.min, *ui_get_drag_struct(F32) + ui_drag_delta().x, range.max);
  CFG_Node *pct_cfg = cfg_node_child_from_string_or_alloc(rd_state->cfg, split->owner_cfg, str8_lit("control_split_pct"));
  cfg_node_new_replacef(rd_state->cfg, pct_cfg, "%f", width/rect_width);
  return 1;
}

internal B32
uishell_controlled_split_boundary_ui(UIShell_ControlledSplit *split, Rng2F32 rect)
{
  B32 is_changing = 0;
  F32 rect_width = dim_2f32(rect).x;
  F32 control_width = uishell_controlled_split_control_width_px(split, rect);
  if(control_width != 0 && rect_width > 0)
  {
    F32 hit_radius = ui_top_font_size()/3.f;
    Rng2F32 boundary_rect = r2f32p(rect.x0+control_width-hit_radius, rect.y0,
                                   rect.x0+control_width+hit_radius, rect.y1);
    UI_Rect(boundary_rect)
    {
      ui_set_next_hover_cursor(WM_Cursor_LeftRight);
      UI_Box *box = ui_build_box_from_key(UI_BoxFlag_Clickable, uishell_controlled_split_boundary_key(split));
      UI_Signal sig = ui_signal_from_box(box);
      rd_boundary_highlight(sig, Axis2_X, boundary_rect);
      if(ui_double_clicked(sig))
      {
        ui_kill_action();
        cfg_node_release(rd_state->cfg, cfg_node_child_from_string(split->owner_cfg, str8_lit("control_split_pct")));
        is_changing = 1;
      }
      else if(ui_pressed(sig))
      {
        ui_store_drag_struct(&control_width);
      }
    }
  }
  return is_changing;
}


////////////////////////////////
//~ rjf: Panel Chrome Frame Segments

typedef struct RD_PanelFrameSegment RD_PanelFrameSegment;
struct RD_PanelFrameSegment
{
  RD_PanelFrameSegment *next;
  RD_PanelNode *panel;
  Axis2 axis;
  Side side;
  F32 p;
  Rng1F32 span;
  Rng2F32 rect;
};

typedef struct RD_PanelFrameSegmentList RD_PanelFrameSegmentList;
struct RD_PanelFrameSegmentList
{
  RD_PanelFrameSegment *first;
  RD_PanelFrameSegment *last;
  U64 count;
};

typedef struct RD_SelectedTabFrameDrawData RD_SelectedTabFrameDrawData;
struct RD_SelectedTabFrameDrawData
{
  Rng2F32 clip_rect;
  Vec4F32 color;
  F32 border_thickness;
  F32 edge_softness;
  Axis2 across;       // the axis the strip's thickness is on
  Side tab_side;      // which end of it the strip is at
  F32 body_edge_p;    // the body's edge facing the strip, on `across`
};

// The selected tab's open outline: its rounded frame, cut where it meets the
// body, and two joins down the body's edge at its ends.
internal UI_BOX_CUSTOM_DRAW(rd_selected_tab_frame_draw)
{
  RD_SelectedTabFrameDrawData *data = (RD_SelectedTabFrameDrawData *)user_data;
  Rng2F32 top_clip = dr_top_clip();
  Rng2F32 clip = data->clip_rect;
  Rng2F32 cap_clip = clip;
  F32 thickness = data->border_thickness;
  Axis2 a = data->across, run = axis2_flip(a);
  if(data->tab_side == Side_Max)
  {
    cap_clip.p0.v[a] = Max(cap_clip.p0.v[a], data->body_edge_p + thickness);
  }
  else
  {
    cap_clip.p1.v[a] = Min(cap_clip.p1.v[a], data->body_edge_p - thickness);
  }
  if(top_clip.x1 != 0 || top_clip.y1 != 0)
  {
    // `dr_top_clip` uses a zero rect as the no-active-clip sentinel.
    clip = intersect_2f32(clip, top_clip);
    cap_clip = intersect_2f32(cap_clip, top_clip);
  }
  Rng2F32 draw_rect = pad_2f32(box->rect, 1.f);
  DR_ClipScope(cap_clip)
  {
    F32 rounded_corner_amount = rd_setting_f32_from_name(str8_lit("rounded_corner_amount"));
    R_Rect2DInst *inst = dr_rect(draw_rect, data->color, 0, thickness, data->edge_softness);
    for EachIndex(idx, Corner_COUNT)
    {
      inst->corner_radii[idx] = box->corner_radii[idx]*rounded_corner_amount;
    }
  }
  DR_ClipScope(clip)
  {
    Rng2F32 j0 = box->rect, j1 = box->rect;
    j0.p0.v[a] = j1.p0.v[a] = data->body_edge_p - thickness;
    j0.p1.v[a] = j1.p1.v[a] = data->body_edge_p + thickness;
    j0.p1.v[run] = box->rect.p0.v[run] + thickness;
    j1.p0.v[run] = box->rect.p1.v[run] - thickness;
    dr_rect(j0, data->color, 0, 0, 0);
    dr_rect(j1, data->color, 0, 0, 0);
  }
}

internal Rng2F32
rd_panel_frame_segment_rect(Axis2 axis, Side side, F32 p, Rng1F32 span, F32 thickness)
{
  Rng2F32 rect = {0};
  if(axis == Axis2_X)
  {
    rect.x0 = (side == Side_Min ? p : p - thickness);
    rect.x1 = (side == Side_Min ? p + thickness : p);
    rect.y0 = span.min;
    rect.y1 = span.max;
  }
  else
  {
    rect.x0 = span.min;
    rect.x1 = span.max;
    rect.y0 = (side == Side_Min ? p : p - thickness);
    rect.y1 = (side == Side_Min ? p + thickness : p);
  }
  return rect;
}

internal void
rd_panel_frame_segment_list_push(Arena *arena, RD_PanelFrameSegmentList *list, RD_PanelNode *panel, Axis2 axis, Side side, F32 p, Rng1F32 span, F32 thickness)
{
  span.min = round_f32(span.min);
  span.max = round_f32(span.max);
  p = round_f32(p);
  if(span.max - span.min >= 0.5f && thickness >= 0.5f)
  {
    RD_PanelFrameSegment *n = push_array(arena, RD_PanelFrameSegment, 1);
    n->panel = panel;
    n->axis = axis;
    n->side = side;
    n->p = p;
    n->span = span;
    n->rect = rd_panel_frame_segment_rect(axis, side, p, span, thickness);
    SLLQueuePush(list->first, list->last, n);
    list->count += 1;
  }
}

internal void
rd_panel_frame_segment_list_push_edge(Arena *arena, RD_PanelFrameSegmentList *list, RD_PanelNode *panel, Axis2 axis, Side side, F32 p, Rng1F32 span, F32 thickness, Rng2F32 panel_area_rect, F32 edge_tol, B32 omit_workspace_edges)
{
  B32 on_workspace_edge = (abs_f32(p - panel_area_rect.p0.v[axis]) <= edge_tol ||
                           abs_f32(p - panel_area_rect.p1.v[axis]) <= edge_tol);
  if(!omit_workspace_edges || !on_workspace_edge)
  {
    rd_panel_frame_segment_list_push(arena, list, panel, axis, side, p, span, thickness);
  }
}

internal void
rd_panel_frame_segment_list_push_unique(Arena *arena, RD_PanelFrameSegmentList *dst, RD_PanelFrameSegment *src, F32 thickness)
{
  Rng1F32 remaining[16] = {0};
  U64 remaining_count = 1;
  remaining[0] = src->span;
  for(RD_PanelFrameSegment *accepted = dst->first; accepted != 0 && remaining_count != 0; accepted = accepted->next)
  {
    if(accepted->axis == src->axis && abs_f32(accepted->p - src->p) < 0.5f)
    {
      Rng1F32 next_remaining[16] = {0};
      U64 next_remaining_count = 0;
      for(U64 idx = 0; idx < remaining_count; idx += 1)
      {
        Rng1F32 r = remaining[idx];
        F32 overlap_min = Max(r.min, accepted->span.min);
        F32 overlap_max = Min(r.max, accepted->span.max);
        if(overlap_max <= overlap_min)
        {
          if(next_remaining_count < ArrayCount(next_remaining))
          {
            next_remaining[next_remaining_count++] = r;
          }
          else
          {
            Assert(!"too many frame segment fragments");
          }
        }
        else
        {
          if(r.min < overlap_min && next_remaining_count < ArrayCount(next_remaining))
          {
            next_remaining[next_remaining_count++] = r1f32(r.min, overlap_min);
          }
          else if(r.min < overlap_min)
          {
            Assert(!"too many frame segment fragments");
          }
          if(overlap_max < r.max && next_remaining_count < ArrayCount(next_remaining))
          {
            next_remaining[next_remaining_count++] = r1f32(overlap_max, r.max);
          }
          else if(overlap_max < r.max)
          {
            Assert(!"too many frame segment fragments");
          }
        }
      }
      MemoryCopyArray(remaining, next_remaining);
      remaining_count = next_remaining_count;
    }
  }
  for(U64 idx = 0; idx < remaining_count; idx += 1)
  {
    rd_panel_frame_segment_list_push(arena, dst, src->panel, src->axis, src->side, src->p, remaining[idx], thickness);
  }
}

// The host `panel` is in, `width` wide, as the docking checker sees it; one
// with no host kind when there is no such panel.
internal RD_DockHost
rd_dock_host_from_panel(RD_PanelAddress panel, F32 width)
{
  RD_DockHost host = {RD_DockHostKind_COUNT};
  if(panel.id != 0 && rd_arrangement_live(panel.owner)->root != &rd_nil_arrangement_panel) { host = rd_dock_host_from_owner(panel.owner, width); }
  return host;
}

internal B32
rd_panel_drag_target(RD_ViewAddress view, RD_PanelAddress destination, F32 width)
{
  if(rd_dock_hosted_by(destination.owner, view)) { return 0; }
  if(rd_state->drag_drop_whole_panel && rd_panel_address_match(destination, rd_state->drag_drop_regs->panel)) { return 0; }
  RD_DockHost host = rd_dock_host_from_panel(destination, width);
  if(rd_view_address_is_nil(view) && rd_state->drag_drop_creation_name.size)
  {
    RD_ViewRegistration *registration = rd_dock_view_from_name(rd_state->drag_drop_creation_name);
    RD_DockProposal p = {0};
    p.host = host;
    p.view_level = rd_state->drag_drop_regs->window;
    p.selected_workspace_region = rd_state->drag_drop_regs->window;
    p.instances_after = registration && (registration->traits & RD_ViewTrait_Singleton) ?
      rd_dock_instances(host.controlled_split, registration)+1 : 1;
    p.control_surfaces_after = registration && (registration->traits & RD_ViewTrait_SelectsWorkspaces) ? 2 : 1;
    return host.kind < RD_DockHostKind_COUNT && rd_dock_check(registration, p) == RD_DockRule_Valid;
  }
  return rd_dock_drag_target(rd_dock_view_from_address(view), host);
}

// A panel's UI key seed: its boxes and animations are keyed from it, so they
// follow the panel by its address.
// The panel menu's key: its ⋯ slot and its context menu (#827).
internal UI_Key
rd_panel_menu_key(RD_PanelAddress panel)
{
  return ui_key_from_stringf(rd_panel_ui_key(panel), "panel_menu");
}

internal UI_Key
rd_panel_ui_key(RD_PanelAddress panel)
{
  U64 id[2] = {0};
  MemoryCopy(id, panel.owner.id.v, sizeof(id));
  return ui_key_from_stringf(ui_key_zero(), "panel_%i_%I64x_%I64x_%I64u", panel.owner.kind, id[0], id[1], panel.id);
}

// A panel's tab drop site, by key. It covers the panel's tab strip, or a
// sidebar section's header row, which is its strip (sidebar-headers.md).
internal UI_Key
rd_panel_catchall_drop_site_key(RD_PanelAddress panel)
{ return ui_key_from_stringf(rd_panel_ui_key(panel), "catchall_drop_site"); }

// Existing Views and creation drags use the same sites, geometry and commands.
internal void
rd_panel_drag_drop(RD_PanelAddress destination, Dir2 direction, RD_ViewAddress previous_tab)
{
  if(rd_state->drag_drop_commit)
  { rd_state->drag_drop_commit(destination, direction, previous_tab); }
  else if(rd_state->drag_drop_whole_panel)
  { uishell_cmd("move_panel", .dst_panel = destination, .panel = rd_state->drag_drop_regs->panel, .dir2 = direction, .prev_tab = previous_tab); }
  else if(direction != Dir2_Invalid)
  { uishell_cmd("split_panel", .dst_panel = destination, .panel = rd_state->drag_drop_regs->panel,
                .view = rd_state->drag_drop_regs->view, .dir2 = direction); }
  else
  { uishell_cmd("move_view", .dst_panel = destination, .panel = rd_state->drag_drop_regs->panel,
                .view = rd_state->drag_drop_regs->view, .prev_tab = previous_tab); }
}

//~ Panel boundary drags (ADR 0012: an arrangement is committed when its
// gesture ends)
//
// A boundary drag resizes a copy of the arrangement each frame, and the
// panel areas render from that copy (rd_boundary_resize_show). It sets once,
// when the mouse is released. A drag that ends any other way (its boundary
// went away, the action was killed) set nothing, so there is nothing to put
// back.

// Gives the panels of a column that fitted what they show the shares they were
// laid out with.
internal void
rd_boundary_resize_from_fitted(RD_Arrangement *arrangement)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  for EachIndex(i, resize->fitted_count)
  {
    RD_ArrangementPanel *p = rd_arrangement_panel_from_id(arrangement, resize->fitted_panels[i]);
    if(p != &rd_nil_arrangement_panel) { p->weight = resize->fitted_shares[i]; }
  }
}

internal void
rd_boundary_resize_end(void)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  if(resize->arena) { arena_release(resize->arena); }
  MemoryZeroStruct(resize);
}

// Copies the owner's arrangement, copying it again first if it was set
// under the drag (a command, a section appearing), and applies the drag to
// the copy.
internal void
rd_boundary_resize_apply(void)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  if(resize->base == 0 || resize->version != rd_arrangement_version(resize->owner))
  {
    arena_pop_to(resize->arena, resize->held_pos);
    resize->base = rd_arrangement_from_panel_owner(resize->arena, resize->owner);
    if(resize->base->root == &rd_nil_arrangement_panel) { rd_boundary_resize_end(); return; }
    resize->base_pos = arena_pos(resize->arena);
    resize->version = rd_arrangement_version(resize->owner);
  }
  arena_pop_to(resize->arena, resize->base_pos);
  resize->live = rd_arrangement_copy(resize->arena, resize->base);
  // Until the boundary first moves the copy is as loaded: drifted saved
  // sizes are put right by the move, so a click changes nothing.
  if(resize->moved)
  {
    rd_boundary_resize_from_fitted(resize->live);
    WheelhouseEdit edit = rd_arrangement_edit(WHEELHOUSE_EDIT_RESIZE);
    edit.panel = resize->panel;
    edit.delta = resize->delta;
    edit.floor = resize->floor;
    edit.held = resize->held;
    edit.held_count = resize->held_count;
    rd_arrangement_apply(resize->live, edit, 0);
  }
}

// The sibling after `child` that its boundary pairs it with: the next with
// space, by the core's rule; nil when it has no boundary.
internal RD_PanelNode *
rd_panel_node_boundary_partner(RD_PanelNode *parent, RD_PanelNode *child)
{
  Temp scratch = scratch_begin(0, 0);
  U64 count = 0, index = 0;
  for(RD_PanelNode *c = parent->first; c != &rd_nil_panel_node; c = c->next) { count += 1; }
  F32 *weights = push_array(scratch.arena, F32, count);
  count = 0;
  for(RD_PanelNode *c = parent->first; c != &rd_nil_panel_node; c = c->next)
  {
    if(c == child) { index = count; }
    weights[count++] = c->pct_of_parent;
  }
  U64 partner = wheelhouse_arrangement_boundary_partner(weights, count, index);
  scratch_end(scratch);
  RD_PanelNode *result = &rd_nil_panel_node;
  if(partner < count)
  {
    result = parent->first;
    for(U64 k = 0; k < partner; k += 1) { result = result->next; }
  }
  return result;
}

internal void
rd_boundary_resize_begin(UI_Key key, UIShell_WorkspaceMount *mount, RD_PanelNode *panel, RD_PanelNode *partner)
{
  // `partner` is what rd_panel_node_boundary_partner gives `panel`, as the
  // core's resize pairs it; a sidebar's sections always have space, so it is
  // their next sibling.
  rd_boundary_resize_end();
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  resize->arena = arena_alloc();
  resize->key = key;
  resize->owner = mount->owner;
  resize->panel = panel->address.id;
  resize->laid_out = v2f32(panel->pct_of_parent, partner->pct_of_parent);
  resize->held = push_array(resize->arena, WheelhouseHeldRoom, mount->held_count);
  MemoryCopy(resize->held, mount->held, sizeof(*mount->held)*mount->held_count);
  resize->held_count = mount->held_count;
  RD_PanelNode *column = panel->parent;
  B32 fitted = 0;
  F32 shares = 0;
  for(RD_PanelNode *c = column->first; c != &rd_nil_panel_node; c = c->next) { fitted |= c->fitted; shares += c->pct_of_parent; }
  if(fitted && column->split_axis == Axis2_Y && mount->owner.kind == RD_PanelOwnerKind_Workspace)
  {
    resize->column = column->address.id;
    resize->fitted_panels = push_array(resize->arena, RD_PanelID, column->child_count);
    resize->fitted_shares = push_array(resize->arena, F32, column->child_count);
    // What is empty below them all goes to the last one that shows.
    RD_PanelNode *last = &rd_nil_panel_node;
    for(RD_PanelNode *c = column->first; c != &rd_nil_panel_node; c = c->next) { if(c->pct_of_parent > 0) { last = c; } }
    for(RD_PanelNode *c = column->first; c != &rd_nil_panel_node; c = c->next, resize->fitted_count += 1)
    {
      F32 share = c->pct_of_parent + (c == last ? Max(0.f, 1 - shares) : 0);
      resize->fitted_panels[resize->fitted_count] = c->address.id;
      resize->fitted_shares[resize->fitted_count] = share;
      if(c == partner) { resize->laid_out.y = share; }
    }
  }
  resize->held_pos = arena_pos(resize->arena);
  resize->frame_index = rd_state->frame_index;
  rd_boundary_resize_apply();
}

// The drag in flight on `key`, or 0.
internal RD_BoundaryResize *
rd_boundary_resize_from_key(UI_Key key)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  return resize->arena != 0 && ui_key_match(resize->key, key) ? resize : 0;
}

// Still dragging, now by `delta` of the boundary's parent from where it
// began; `moved` once the mouse has.
internal void
rd_boundary_resize_move(F32 delta, F32 floor, B32 moved)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  resize->frame_index = rd_state->frame_index;
  resize->moved |= moved;
  resize->delta = delta;
  resize->floor = floor;
  rd_boundary_resize_apply();
}

// The mouse was released: save the moved boundary, once, as a resize-panel
// intent, which the core applies to the live arrangement as each frame
// applied it to the copy.
internal void
rd_boundary_resize_commit(void)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  if(resize->moved) { rd_boundary_resize_apply(); }
  if(resize->moved && resize->arena)
  {
    for EachIndex(i, resize->fitted_count) { rd_arrangement_present_weight(rd_panel_address(resize->owner, resize->fitted_panels[i]), resize->fitted_shares[i]); }
    if(resize->fitted_count) { rd_column_sized_set(rd_panel_address(resize->owner, resize->column), 1); }
    WheelhouseArrangementIntent intent = rd_arrangement_intent(WHEELHOUSE_INTENT_RESIZE_PANEL, resize->owner);
    intent.panel = resize->panel;
    intent.delta = resize->delta;
    intent.floor = resize->floor;
    intent.held = resize->held;
    intent.held_count = resize->held_count;
    rd_arrangement_apply_intent(intent);
  }
  rd_boundary_resize_end();
}

// The boundary after `panel` was double clicked: both its sides, as shown,
// get equal shares.
internal void
rd_boundary_equalize(UIShell_WorkspaceMount *mount, RD_PanelNode *panel)
{
  WheelhouseArrangementIntent intent = rd_arrangement_intent(WHEELHOUSE_INTENT_EQUALIZE_PANEL, mount->owner);
  intent.panel = panel->address.id;
  intent.held = mount->held;
  intent.held_count = mount->held_count;
  rd_arrangement_apply_intent(intent);
}

// Gives each hidden panel's room to the one that holds it.
internal void
rd_panel_tree_hold_room(RD_PanelTree tree, WheelhouseHeldRoom *held, U64 count)
{
  for EachIndex(i, count)
  {
    RD_PanelNode *hidden = rd_panel_node_from_id(tree.root, held[i].panel), *shown = rd_panel_node_from_id(tree.root, held[i].by);
    if(hidden == &rd_nil_panel_node || shown == &rd_nil_panel_node || hidden->parent != shown->parent) { continue; }
    shown->pct_of_parent += hidden->pct_of_parent;
    hidden->pct_of_parent = 0;
  }
}

// Says how tall what `view` shows is. In a workspace, stacked with others, its
// panel is that tall where there is room (rd_panel_tree_fit).
internal void
rd_view_fit_height(RD_ViewAddress view, F32 height)
{
  RD_ViewState *vs = rd_view_state_from_view(view);
  if(vs->fit_height != height) { vs->fit_height = height; rd_request_frame(); }
}

//- A column sized by hand
//
// A drag of a boundary in a column that fits what its panels show gives them
// the sizes they then have, until the boundary is double clicked or the layout
// reset. `sized` in the column's Presentation State names the layouts it is so
// in: layouts share Panel IDs.

internal CFG_Node *
rd_column_sized_node(RD_PanelAddress column)
{
  CFG_Node *sized = cfg_node_child_from_string(rd_panel_presentation_from_panel(column), str8_lit("sized"));
  if(sized == &cfg_nil_node) { return sized; }
  Temp scratch = scratch_begin(0, 0);
  String8 layout = uishell_store_layout_name(scratch.arena, rd_cfg_from_panel_owner(column.owner));
  CFG_Node *result = cfg_node_child_from_string(sized, layout);
  scratch_end(scratch);
  return result;
}

internal void
rd_column_sized_set(RD_PanelAddress column, B32 on)
{
  CFG_Node *was = rd_column_sized_node(column);
  if(on == (was != &cfg_nil_node)) { return; }
  CFG_Node *record = rd_panel_presentation_alloc(column);
  if(on)
  {
    Temp scratch = scratch_begin(0, 0);
    cfg_node_new(rd_state->cfg, cfg_node_child_from_string_or_alloc(rd_state->cfg, record, str8_lit("sized")),
                 uishell_store_layout_name(scratch.arena, rd_cfg_from_panel_owner(column.owner)));
    scratch_end(scratch);
    return;
  }
  CFG_Node *sized = was->parent;
  cfg_node_release(rd_state->cfg, was);
  if(sized->first == &cfg_nil_node) { cfg_node_release(rd_state->cfg, sized); }
  rd_panel_presentation_release_if_empty(record);
}

// Whether the panels of `column` have the sizes they were dragged to, now or in
// the drag in flight.
internal B32
rd_column_sized(RD_PanelAddress column)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  if(resize->arena && resize->moved && resize->fitted_count && resize->column == column.id && rd_panel_owner_match(resize->owner, column.owner)) { return 1; }
  return rd_column_sized_node(column) != &cfg_nil_node;
}

// No column of `owner` is sized by hand any more, in the layout it shows.
internal void
rd_columns_fit(RD_PanelOwner owner)
{
  RD_Arrangement *a = rd_arrangement_live(owner);
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  { rd_column_sized_set(rd_panel_address(owner, p->id), 0); }
}

// The height `panel` fits at, 0 where what it shows doesn't say.
internal F32
rd_panel_node_fit_height(RD_PanelNode *panel, F32 inset)
{
  if(panel->first == &rd_nil_panel_node)
  {
    F32 height = panel->tabs.count == 1 ? rd_view_state_from_view(panel->selected_tab)->fit_height : 0;
    return height > 0 ? height + 2*inset : 0;
  }
  F32 height = 0;
  if(panel->split_axis == Axis2_Y && rd_column_sized(panel->address)) { return 0; }
  for(RD_PanelNode *c = panel->first; c != &rd_nil_panel_node; c = c->next)
  {
    if(c->pct_of_parent <= 0) { continue; }
    F32 one = rd_panel_node_fit_height(c, inset);
    if(one <= 0) { return 0; }
    height = panel->split_axis == Axis2_Y ? height + one : Max(height, one);
  }
  return height;
}

// Gives each panel of a column that fits what it shows that height. The rest
// share what is left, and keep at least the share of the column they were
// given; those that fit then give up the room of the tallest first.
internal void
rd_panel_tree_fit(Arena *arena, RD_PanelTree tree, Rng2F32 area, F32 inset)
{
  for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
  {
    if(p->first == &rd_nil_panel_node)
    {
      if(p->tabs.count) { rd_view_state_from_view(p->selected_tab)->stacked = p->fitted; }
      continue;
    }
    F32 height = dim_2f32(rd_target_rect_from_panel_node(area, tree.root, p)).y;
    if(p->split_axis != Axis2_Y || height <= 0)
    {
      for(RD_PanelNode *c = p->first; c != &rd_nil_panel_node; c = c->next) { c->fitted = p->fitted; }
      continue;
    }
    if(rd_column_sized(p->address)) { continue; }
    F32 *wants = push_array(arena, F32, p->child_count);
    F32 kept = 0, most = 0, room = height;
    U64 i = 0, left = 0;
    for(RD_PanelNode *c = p->first; c != &rd_nil_panel_node; c = c->next, i += 1)
    {
      wants[i] = c->pct_of_parent > 0 ? rd_panel_node_fit_height(c, inset) : 0;
      if(wants[i] > 0) { left += 1; }
      else { kept += c->pct_of_parent; }
    }
    if(!left) { continue; }
    room -= kept*height;
    // What each may take at most: the same for all that want more.
    for(B32 settled = 0; !settled;)
    {
      settled = 1;
      most = left ? room/left : 0;
      for(i = 0; i < p->child_count; i += 1)
      {
        if(wants[i] <= 0 || wants[i] > most) { continue; }
        room -= wants[i];
        wants[i] = -wants[i];
        left -= 1;
        settled = 0;
      }
    }
    F32 rest = kept > 0 ? (kept*height + (left ? 0 : Max(room, 0)))/(kept*height) : 1;
    i = 0;
    for(RD_PanelNode *c = p->first; c != &rd_nil_panel_node; c = c->next, i += 1)
    {
      c->fitted = wants[i] != 0;
      c->pct_of_parent = c->fitted ? (wants[i] < 0 ? -wants[i] : most)/height : c->pct_of_parent*rest;
    }
  }
}

// Shows the drag in flight on `mount`'s arrangement, if there is one: its
// arrangement and panel tree become copies of the drag's. Everything that
// lays panels out calls this before reading weights. Commands copy the live
// arrangement, never this. A drag not seen since last frame has ended
// without a release, and is dropped.
internal void
rd_boundary_resize_show(Arena *arena, UIShell_WorkspaceMount *mount)
{
  RD_BoundaryResize *resize = &rd_state->boundary_resize;
  if(resize->arena && resize->frame_index+1 < rd_state->frame_index) { rd_boundary_resize_end(); }
  if(mount->resizing || resize->arena == 0 || !rd_panel_owner_match(mount->owner, resize->owner)) { return; }
  if(resize->version != rd_arrangement_version(resize->owner)) { rd_boundary_resize_apply(); }
  if(resize->arena == 0) { return; }
  mount->arrangement = rd_arrangement_copy(arena, resize->live);
  mount->panel_tree = rd_panel_tree_from_arrangement(arena, mount->owner, mount->arrangement);
  rd_panel_tree_hold_room(mount->panel_tree, resize->held, resize->held_count);
  mount->held = push_array(arena, WheelhouseHeldRoom, resize->held_count);
  MemoryCopy(mount->held, resize->held, sizeof(*mount->held)*resize->held_count);
  mount->held_count = resize->held_count;
  mount->resizing = 1;
}

//~ Docking drop targets (drag-model.md, "Drop-target visuals")
//
// A boundary site is a thin bar along its line. Where sites share a line, the
// shallowest split's straddles it, or sits just inside the window's edge, and
// deeper ones stack inward on their own split's side, each a little shorter,
// so nested targets never overlap. A panel's split pills stack just inside
// its edges' bars. Everything takes the selection accent, as the sidebar's
// insertion lines do.

typedef struct RD_DropBar RD_DropBar;
struct RD_DropBar
{
  UI_Key key;
  RD_PanelAddress dst; // the panel the drop splits beside
  Dir2 dir;
  Axis2 axis;          // the split axis; the bar runs across it
  F32 pos;             // the line, on `axis`
  Rng2F32 split_rect;  // the split's rect: the area its drop divides
  S32 depth;           // the split's depth; -1 for the window's own top and bottom
  Rng2F32 rect;        // laid out by rd_drop_bars_layout
};

typedef struct RD_DropBars RD_DropBars;
struct RD_DropBars
{
  RD_DropBar *v;
  U64 count;
};

internal F32
rd_drop_target_gap(void)
{ return ceil_f32(ui_top_font_size()*0.25f); }

// The theme's accent: its focus border colour. The selection colour is a
// faint wash, the same pale blue in most themes, so at full strength it
// ignored the theme.
internal Vec4F32
rd_accent_color(void)
{
  String8 extras[] = {str8_lit("focus"), str8_lit("border")};
  String8Array extras_array = {extras, ArrayCount(extras)};
  Vec4F32 color = ui_color_from_tags_key_extras(ui_top_tags_key(), extras_array);
  color.w = 1.f;
  return color;
}

// A resize boundary's line in the accent colour, shown while a press there
// would start a drag and while it drags. Build it after the boundary's box and
// before what the boundary sits over, so it draws on top, but at where a drag
// has moved the boundary this frame, as what it divides is.
internal void
rd_boundary_highlight(UI_Signal sig, Axis2 split_axis, Rng2F32 hit_rect)
{
  F32 t = ui_anim(ui_key_from_stringf(sig.box->key, "highlight_t"), (F32)(ui_hovering(sig) || ui_dragging(sig)),
                  .rate = rd_state->menu_animation_rate);
  if(t < 0.01f) { return; }
  F32 thickness = Max(2.f, floor_f32(ui_top_font_size()*0.15f));
  F32 mid = (hit_rect.p0.v[split_axis] + hit_rect.p1.v[split_axis])*0.5f;
  Rng2F32 line = hit_rect;
  line.p0.v[split_axis] = floor_f32(mid - thickness*0.5f);
  line.p1.v[split_axis] = line.p0.v[split_axis] + thickness;
  Vec4F32 color = rd_accent_color();
  color.w = t;
  UI_Rect(line) UI_BackgroundColor(color)
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_stringf(sig.box->key, "highlight")); }
}

// Where the boundary between two of `panel`'s children takes a press.
internal Rng2F32
rd_boundary_rect_from_panel_children(Rng2F32 panel_rect, RD_PanelNode *panel, RD_PanelNode *min_child, RD_PanelNode *max_child)
{
  Axis2 axis = panel->split_axis;
  F32 radius = ui_top_font_size()/3;
  Rng2F32 rect = panel_rect;
  rect.p0.v[axis] = rd_target_rect_from_panel_node_child(panel_rect, panel, min_child).p1.v[axis] - radius;
  rect.p1.v[axis] = rd_target_rect_from_panel_node_child(panel_rect, panel, max_child).p0.v[axis] + radius;
  return rect;
}

internal Vec4F32
rd_drop_accent(F32 alpha)
{
  Vec4F32 color = rd_accent_color();
  color.w = alpha;
  return color;
}

// The hover fill's opacity: enough to move the visible brightness of `under`
// by `step` (in sRGB) toward `hover`. Colours blend in linear light, where a
// fixed opacity of black barely changes a light background, though the same
// opacity of white clearly lifts a dark one.
internal F32
rd_hover_alpha(Vec4F32 hover, Vec4F32 under, F32 step)
{
  F32 l_hover = 0.2126f*hover.x + 0.7152f*hover.y + 0.0722f*hover.z;
  F32 l_under = 0.2126f*under.x + 0.7152f*under.y + 0.0722f*under.z;
  if(abs_f32(l_hover - l_under) < 0.0001f) { return 0; }
  F32 s_under = srgba_from_linear(v4f32(l_under, l_under, l_under, 1)).x;
  F32 s_target = Clamp(0.f, s_under + (l_hover > l_under ? step : -step), 1.f);
  F32 l_target = linear_from_srgba(v4f32(s_target, s_target, s_target, 1)).x;
  return Clamp(0.f, (l_target - l_under)/(l_hover - l_under), 1.f);
}

internal B32
rd_drop_bar_shares_line(RD_DropBar *a, RD_DropBar *b)
{
  Axis2 across = axis2_flip(a->axis);
  return a->axis == b->axis && abs_f32(a->pos - b->pos) < 1.5f &&
    a->split_rect.p0.v[across] < b->split_rect.p1.v[across] - 1.f &&
    b->split_rect.p0.v[across] < a->split_rect.p1.v[across] - 1.f;
}

// Which side of its line a bar stacks on: inward at the window's edges,
// otherwise its split's side.
internal S32
rd_drop_bar_side(RD_DropBar *bar, Rng2F32 area)
{
  if(abs_f32(bar->pos - area.p0.v[bar->axis]) < 1.5f) { return 1; }
  if(abs_f32(bar->pos - area.p1.v[bar->axis]) < 1.5f) { return -1; }
  return (bar->split_rect.p0.v[bar->axis] + bar->split_rect.p1.v[bar->axis])*0.5f < bar->pos ? -1 : 1;
}

internal B32
rd_drop_bar_shallower(RD_DropBars *bars, U64 a, U64 b)
{ return bars->v[a].depth < bars->v[b].depth || (bars->v[a].depth == bars->v[b].depth && a < b); }

internal void
rd_drop_bars_layout(RD_DropBars *bars, Rng2F32 area)
{
  F32 em = ui_top_font_size(), gap = rd_drop_target_gap();
  F32 thickness = ceil_f32(em*0.8f), length = em*11.f;
  for(U64 i = 0; i < bars->count; i++)
  {
    RD_DropBar *bar = &bars->v[i];
    Axis2 axis = bar->axis, across = axis2_flip(axis);
    S32 side = rd_drop_bar_side(bar, area);
    // The line's base is its shallowest bar; this one stacks past the base
    // and every shallower bar on its side.
    U64 base = i, level = 0;
    for(U64 j = 0; j < bars->count; j++)
    {
      if(j == i || !rd_drop_bar_shares_line(bar, &bars->v[j])) { continue; }
      if(rd_drop_bar_shallower(bars, j, base)) { base = j; }
    }
    for(U64 j = 0; j < bars->count; j++)
    {
      if(j == i || j == base || !rd_drop_bar_shares_line(bar, &bars->v[j])) { continue; }
      if(rd_drop_bar_shallower(bars, j, i) && rd_drop_bar_side(&bars->v[j], area) == side) { level += 1; }
    }
    RD_DropBar *line = &bars->v[base];
    S32 line_side = rd_drop_bar_side(line, area);
    B32 at_edge = abs_f32(line->pos - area.p0.v[axis]) < 1.5f || abs_f32(line->pos - area.p1.v[axis]) < 1.5f;
    F32 base0 = at_edge ? (line_side > 0 ? line->pos : line->pos - thickness) : line->pos - thickness*0.5f;
    F32 a0 = base0;
    if(base != i)
    {
      level += 1;
      F32 start = side > 0 ? base0 + thickness + gap : base0 - gap;
      a0 = side > 0 ? start + (level-1)*(thickness+gap) : start - level*thickness - (level-1)*gap;
    }
    F32 span0 = bar->split_rect.p0.v[across], span1 = bar->split_rect.p1.v[across];
    F32 bar_length = Max(0.f, Min(Max(em*3.f, length*(1.f - 0.22f*level)), span1 - span0 - 2*gap));
    F32 centre = (span0 + span1)*0.5f;
    bar->rect.p0.v[axis] = a0;
    bar->rect.p1.v[axis] = a0 + thickness;
    bar->rect.p0.v[across] = centre - bar_length*0.5f;
    bar->rect.p1.v[across] = centre + bar_length*0.5f;
  }
}

// Where a pill stacked inward from `line` begins: past every bar on that
// line beside `span`.
internal F32
rd_drop_bars_inner_edge(RD_DropBars *bars, Axis2 axis, F32 line, Rng1F32 span, S32 inward)
{
  F32 gap = rd_drop_target_gap(), edge = line + inward*gap;
  Axis2 across = axis2_flip(axis);
  for(U64 i = 0; i < bars->count; i++)
  {
    RD_DropBar *bar = &bars->v[i];
    if(bar->axis != axis || abs_f32(bar->pos - line) >= 1.5f ||
       bar->rect.p1.v[across] <= span.min || span.max <= bar->rect.p0.v[across]) { continue; }
    edge = inward > 0 ? Max(edge, bar->rect.p1.v[axis] + gap) : Min(edge, bar->rect.p0.v[axis] - gap);
  }
  return edge;
}

// The area a hot target's drop will fill, growing out from its middle.
internal void
rd_drop_preview(Rng2F32 target)
{
  target = pad_2f32(target, -ui_top_font_size()*0.5f);
  Vec2F32 centre = center_2f32(target);
  Rng2F32 rect =
  {
    .x0 = ui_anim(ui_key_from_stringf(ui_key_zero(), "drop_site_v0"), target.x0, .initial = centre.x, .rate = rd_state->menu_animation_rate),
    .y0 = ui_anim(ui_key_from_stringf(ui_key_zero(), "drop_site_v1"), target.y0, .initial = centre.y, .rate = rd_state->menu_animation_rate),
    .x1 = ui_anim(ui_key_from_stringf(ui_key_zero(), "drop_site_v2"), target.x1, .initial = centre.x, .rate = rd_state->menu_animation_rate),
    .y1 = ui_anim(ui_key_from_stringf(ui_key_zero(), "drop_site_v3"), target.y1, .initial = centre.y, .rate = rd_state->menu_animation_rate),
  };
  UI_Rect(rect) UI_CornerRadius(ui_top_font_size()) UI_BackgroundColor(rd_drop_accent(0.12f))
    DeferLoop(ui_push_border_color(rd_drop_accent(0.7f)), ui_pop_border_color())
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero()); }
}

// A drop site at `rect` that fades in; returns whether it has the drop.
internal UI_Box *
rd_drop_site_box(UI_Key key, Rng2F32 rect)
{
  UI_Box *site = &ui_nil_box;
  F32 open_t = ui_anim(ui_key_from_stringf(key, "open_t"), 1.f, .rate = rd_state->menu_animation_rate);
  UI_Rect(rect) UI_Squish(0.1f-0.1f*open_t) UI_Transparency(1-open_t)
  {
    site = ui_build_box_from_key(UI_BoxFlag_DropSite, key);
    ui_signal_from_box(site);
  }
  return site;
}

internal void
rd_drop_bar_ui(RD_DropBar *bar)
{
  UI_Box *site = rd_drop_site_box(bar->key, bar->rect);
  B32 hot = ui_key_match(bar->key, ui_drop_hot_key());
  UI_Parent(site) UI_WidthFill UI_HeightFill UI_CornerRadius(dim_2f32(bar->rect).v[bar->axis]*0.5f)
    UI_BackgroundColor(rd_drop_accent(hot ? 0.75f : 0.18f))
    DeferLoop(ui_push_border_color(rd_drop_accent(hot ? 1.f : 0.55f)), ui_pop_border_color())
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero()); }
  if(hot)
  {
    F32 reach = ui_top_font_size()*7.f;
    Rng2F32 target = bar->split_rect;
    target.p0.v[bar->axis] = Max(target.p0.v[bar->axis], bar->pos - reach);
    target.p1.v[bar->axis] = Min(target.p1.v[bar->axis], bar->pos + reach);
    rd_drop_preview(target);
    if(rd_drag_drop()) { rd_panel_drag_drop(bar->dst, bar->dir, rd_nil_view_address); }
  }
}

// A panel's split pill shows two boxes along the split, the new half filled;
// its centre pill (`dir` invalid) shows one, filled.
internal B32
rd_drop_pill_ui(UI_Key key, Rng2F32 rect, Dir2 dir)
{
  UI_Box *site = rd_drop_site_box(key, rect);
  B32 hot = ui_key_match(key, ui_drop_hot_key());
  Axis2 axis = dir == Dir2_Invalid ? Axis2_X : axis2_from_dir2(dir);
  F32 em = ui_top_font_size(), padding = ceil_f32(em*0.3f);
  Vec4F32 fill = ui_color_from_name(str8_lit("background"));
  fill.w = 0.9f;
  Vec4F32 outline = ui_color_from_name(str8_lit("text"));
  outline.w = 0.35f;
  UI_Box *viz = &ui_nil_box;
  UI_Parent(site) UI_WidthFill UI_HeightFill UI_CornerRadius(em*0.5f) UI_BackgroundColor(fill)
    DeferLoop(ui_push_border_color(rd_drop_accent(hot ? 1.f : 0.5f)), ui_pop_border_color())
  {
    ui_set_next_child_layout_axis(axis2_flip(axis));
    viz = ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow|UI_BoxFlag_DrawBackgroundBlur, ui_key_zero());
  }
  UI_Parent(viz) UI_WidthFill UI_HeightFill UI_Padding(ui_px(padding, 1.f))
  {
    ui_set_next_child_layout_axis(axis);
    UI_Box *row = ui_build_box_from_key(0, ui_key_zero());
    UI_Parent(row) UI_Padding(ui_px(padding, 1.f)) UI_CornerRadius(em*0.3f)
      DeferLoop(ui_push_border_color(outline), ui_pop_border_color())
    {
      U64 count = dir == Dir2_Invalid ? 1 : 2;
      U64 filled = dir == Dir2_Invalid || side_from_dir2(dir) == Side_Min ? 0 : 1;
      for(U64 i = 0; i < count; i++)
      {
        if(i) { ui_spacer(ui_px(padding, 1.f)); }
        if(i == filled) UI_BackgroundColor(rd_drop_accent(hot ? 1.f : 0.35f))
        { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero()); }
        else
        { ui_build_box_from_key(UI_BoxFlag_DrawBorder, ui_key_zero()); }
      }
    }
  }
  return hot;
}

// Rendering and docking share these chrome allocations.
internal F32
rd_window_edge_inset_px(RD_WindowState *ws)
{
  return 96.f*wm_window_facts(ws->os)->layout_scale*0.035f;
}

internal F32
rd_panel_inset_px(F32 font_size)
{
  return floor_f32(font_size*Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_gap")), 1.f)*0.5f);
}

internal B32
rd_panels_on_ground(void)
{
  return rd_setting_b32_from_name(str8_lit("panel_ground"));
}

// A panel's inset in `owner`'s area. On a ground only a workspace's panels are
// cards, and one alone (`lone`) fills its area; where a theme makes the
// sidebar's sections cards, they are as the workspace's are beside others.
internal B32
rd_panels_are_cards(RD_PanelOwnerKind kind)
{
  return kind == RD_PanelOwnerKind_Workspace || (kind == RD_PanelOwnerKind_Sidebar && uishell_sidebar_style() == WHEELHOUSE_SIDEBAR_CARDS);
}

internal F32
rd_panel_area_inset_px(RD_PanelOwner owner, B32 lone, F32 font_size)
{
  if(owner.kind == RD_PanelOwnerKind_Sidebar && uishell_sidebar_style() != WHEELHOUSE_SIDEBAR_FLAT) { return rd_panels_are_cards(owner.kind) ? rd_panel_inset_px(font_size) : 0; }
  if(rd_panels_on_ground() && (lone || owner.kind != RD_PanelOwnerKind_Workspace)) { return 0; }
  return rd_panel_inset_px(font_size);
}

typedef struct RD_DockGeometry RD_DockGeometry;
struct RD_DockGeometry
{
  UIShell_WorkspaceMount *mount;
  B32 measured;
  Rng2F32 area;
  F32 inset;
  F32 lone_inset;
};

// Build one measured geometry context per panel area during a drag. Only the
// controlled split's owner is needed; do not build another workspace inventory.
internal RD_DockGeometry
rd_dock_geometry_from_mount(UIShell_WorkspaceMount *mount)
{
  RD_DockGeometry result = {.mount = mount, .measured = 1};
  RD_WindowState *ws = rd_window_state_from_cfg__existing(mount->owner_cfg);
  if(ws == &rd_nil_window_state) { return result; }
  UIShell_RegsScope(.window = mount->window_cfg->id, .panel = rd_nil_panel_address, .view = rd_nil_view_address, .tab = rd_nil_view_address)
  {
    // Window build pushes this same window-level rd_font_size before control
    // chrome/panel layout; per-View font scopes start inside those panel bodies.
    F32 font_size = rd_font_size();
    result.area = pad_2f32(wm_window_facts(ws->os)->client_rect, -rd_window_edge_inset_px(ws));
    UIShell_ControlledSplit split = {.owner_cfg = mount->window_cfg};
    F32 control_width = uishell_controlled_split_settled_control_width(&split, result.area, font_size);
    if(cfg_node_child_from_string(split.owner_cfg, str8_lit("control_split_collapsed")) != &cfg_nil_node) { control_width = 0; }
    RD_DockHostKind kind = rd_dock_host_kind_from_panel_owner(mount->owner);
    RD_DockHostNode *dock = mount->owner.kind == RD_PanelOwnerKind_Dock ? rd_dock_host_node(mount->owner) : 0;
    if(dock) { result.area = dock->rect; }
    else if(kind == RD_DockHostKind_Sidebar) { result.area.x1 = result.area.x0+control_width; }
    else if(kind == RD_DockHostKind_WorkspaceRegion)
    {
      if(control_width != 0) { result.area.x0 += control_width+1.f; }
      result.area.x0 = Min(result.area.x1, result.area.x0 + uishell_tool_strip_width_px(ws, font_size, dim_2f32(result.area).x));
    }
    // Any other host has no rendered body to measure. Zero-minimum Views
    // remain accepted; constrained Views require a rendered allocation.
    else { result.area.x1 = result.area.x0; }
    result.inset = rd_panel_area_inset_px(mount->owner, 0, font_size);
    result.lone_inset = rd_panel_area_inset_px(mount->owner, 1, font_size);
  }
  return result;
}

internal F32
rd_dock_width_from_geometry_for_view(RD_DockGeometry *geometry, RD_PanelAddress destination, Dir2 dir, RD_ViewAddress moving_view)
{
  // A View can begin a drag midway through the panel-area build. Measure on
  // the first target query, including queries from later leaves in that frame.
  if(!geometry->measured) { *geometry = rd_dock_geometry_from_mount(geometry->mount); }
  // A nil View, which no tab has, selects insertion-only measurement below,
  // as does a destination the measured mount does not show. The mount's
  // arrangement is read again as it is now:
  // sizing may have set its weights since.
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, geometry->mount->owner);
  RD_PanelID panel = rd_panel_owner_match(destination.owner, geometry->mount->owner) ? destination.id : 0;
  F32 width = rd_dock_moving_width(arrangement, panel, moving_view, rd_tab_is_shown, geometry->area, dir, geometry->inset, geometry->lone_inset);
  scratch_end(scratch);
  return width;
}

internal F32
rd_dock_width_from_geometry(RD_DockGeometry *geometry, RD_PanelAddress destination, Dir2 dir)
{
  // Only measurements are cached; read the arrangement and active View anew
  // and simulate the proposal on a copy on every query, including a
  // cancelled/restarted drag this frame.
  RD_ViewAddress view = rd_drag_is_active() ? rd_state->drag_drop_regs->view : rd_nil_view_address;
  return rd_dock_width_from_geometry_for_view(geometry, destination, dir, view);
}

// Commands build and release their temporary tree and remeasure current size.
internal F32
rd_dock_target_width(Arena *arena, RD_PanelAddress destination, Dir2 dir, RD_ViewAddress view, B32 *unavailable)
{
  Temp temp = temp_begin(arena);
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_panel_owner(arena, destination.owner);
  if(unavailable) { *unavailable = rd_window_state_from_cfg__existing(mount.owner_cfg) == &rd_nil_window_state; }
  RD_DockGeometry geometry = rd_dock_geometry_from_mount(&mount);
  F32 width = rd_dock_width_from_geometry_for_view(&geometry, destination, dir, view);
  temp_end(temp);
  return width;
}

// The margin around a terminal in a rounded panel, in the terminal's color.
typedef struct RD_ViewMarginDraw RD_ViewMarginDraw;
struct RD_ViewMarginDraw
{
  F32 margin;
  Vec4F32 color;
};

internal UI_BOX_CUSTOM_DRAW(rd_view_margin_draw)
{
  RD_ViewMarginDraw *d = (RD_ViewMarginDraw *)user_data;
  dr_rect(pad_2f32(box->rect, d->margin), d->color, 0, 0, 0);
}

// A panel's corners, over all it holds: the ground shows through them, so
// whatever draws in the panel is clipped to its rounding. And its border.
typedef struct RD_PanelCornersDraw RD_PanelCornersDraw;
struct RD_PanelCornersDraw
{
  F32 radius;
  F32 border_px;
  Vec4F32 ground;
  Vec4F32 border;
  UI_Fill *behind;
};

internal UI_BOX_CUSTOM_DRAW(rd_panel_corners_draw)
{
  RD_PanelCornersDraw *d = (RD_PanelCornersDraw *)user_data;
  Rng2F32 rect = box->rect;
  F32 radius = ui_corner_radius_fit(rect, d->radius);
  // A ring whose hole is the rounded panel, thick enough to reach its
  // corners; the box clips the rest away.
  F32 t = ceil_f32(radius*0.5f) + 1.f;
  if(radius > 0)
  {
    F32 radii[Corner_COUNT] = {radius + t, radius + t, radius + t, radius + t};
    uishell_fill_draw(d->behind, pad_2f32(rect, t), d->ground, 0, radii, t, 0.5f);
  }
  if(d->border_px >= 1.f) { dr_rect(rect, d->border, radius, d->border_px, 0.5f); }
}

#include "shell/shell_tab_list.c"
// After the tab list renderer: section headers draw their lists with it.
#include "uishell/uishell_notices.c"
#include "uishell/uishell_sidebar.c"
#include "uishell/uishell_picker.c"
#include "uishell/uishell_follow.c"
#include "uishell/uishell_row_menu.c"
#include "uishell/uishell_table_variables.c"
#include "uishell/uishell_template.c"
#include "uishell/uishell_table_page.c"
#include "uishell/uishell_section_table.c"
#include "uishell/uishell_arrange.c"
#include "uishell/uishell_touch.c"
#include "uishell/uishell_connect.c"
#include "uishell/uishell_settings_page.c"

// How `panel` stands in its area, whose size is `area`, given its share of it
// there (`rect`): inside the gaps between panels, on whole pixels.
internal Rng2F32
rd_panel_rect_in_area(RD_PanelNode *panel, Rng2F32 rect, Vec2F32 area, F32 inset)
{
  Rng2F32 result = pad_2f32(rect, -inset);
  // A View Dock's pills stand apart; a sectioned pill keeps its sections
  // together inside one margin (rd_view_dock_style).
  if(panel->address.owner.kind == RD_PanelOwnerKind_Dock && rd_state->dock_style != 0)
  {
    F32 gap = floor_f32(ui_top_font_size()*0.4f);
    if(rd_state->dock_style == 1) { result = pad_2f32(result, -gap); }
    else
    {
      result = rect;
      if(rect.x0 <= area.x*0.001f) { result.x0 += gap; }
      if(rect.x1 >= area.x*0.999f) { result.x1 -= gap; }
      if(rect.y0 <= area.y*0.001f) { result.y0 += gap; }
      if(rect.y1 >= area.y*0.999f) { result.y1 -= gap; }
    }
  }
  return r2f32p(round_f32(result.x0), round_f32(result.y0), round_f32(result.x1), round_f32(result.y1));
}

// The tab strip of a panel: its edge, and its thickness across that edge.
// Only tabs go on a side: a panel shown any other way keeps its strip top or
// bottom. A bare panel has none, unless it is the window's title bar.
typedef struct RD_PanelStrip RD_PanelStrip;
struct RD_PanelStrip
{
  RD_TabEdge edge;
  // A top strip's thickness, 0 without a strip.
  F32 vheight;
  F32 thickness;
};

// A side strip's width is the panel's own, set by its divider (`side_em`),
// or 0 for the style's default.
internal RD_PanelStrip
rd_panel_strip(RD_PanelNode *panel, RD_DockPresentation presentation, B32 title_row, RD_TabStyle *style, F32 panel_width, F32 side_em)
{
  RD_PanelStrip strip = {panel->tab_edge, rd_tab_style_height_px(style)};
  if(presentation != RD_DockPresentation_Tabs)
  {
    if(presentation == RD_DockPresentation_SectionHeader || !title_row) { strip.vheight = 0; }
    strip.edge = RD_TabEdge_Top;
  }
  strip.thickness = strip.vheight;
  if(rd_tab_edge_is_side(strip.edge))
  {
    F32 em = ui_top_font_size();
    if(side_em <= 0) { side_em = rd_tab_style_side_default_em(style); }
    strip.thickness = floor_f32(Clamp(em, em*side_em, Max(em, floor_f32(panel_width*0.7f))));
  }
  return strip;
}

// What a panel at `rect` has left for its View beside its strip.
internal Rng2F32
rd_panel_content_rect(Rng2F32 rect, RD_PanelStrip strip)
{
  Rng2F32 content = rect;
  Axis2 across = rd_tab_edge_across(strip.edge);
  if(rd_tab_edge_side(strip.edge) == Side_Min) { content.p0.v[across] += strip.thickness; }
  else                                         { content.p1.v[across] -= strip.thickness; }
  return intersect_2f32(content, rect);
}

// The panel menu for `panel`, one of its area's `panel_count`, and its View
// `view`: the View's actions, then the panel's, every item a named command.
// Built in the menu's parent; commands on a box go to `anchor`.
internal void
rd_panel_menu_items(RD_PanelNode *panel, U64 panel_count, RD_ViewAddress view, B32 has_strip, UI_Key anchor)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_RegsScope(.panel = panel->address, .view = view, .tab = view, .ui_key = anchor)
  {
    if(!rd_view_address_is_nil(view))
    {
      String8 view_cmds[] = {str8_lit("tab_settings"), str8_lit("duplicate_tab"), str8_lit("copy_tab_full_path")};
      U32 view_codepoints[ArrayCount(view_cmds)] = {'s', 'd', 'c'};
      rd_cmd_list_menu_buttons(ArrayCount(view_cmds), view_cmds, view_codepoints);
      RD_ViewAddress host = rd_view_dock_host(view);
      if(!rd_view_address_is_nil(host))
      {
        String8 dock_cmds[] = {str8_lit("toggle_dock")};
        U32 dock_codepoints[ArrayCount(dock_cmds)] = {'k'};
        rd_cmd_list_menu_buttons(ArrayCount(dock_cmds), dock_cmds, dock_codepoints);
        String8 shown = rd_view_setting_from_view(host, str8_lit("facet"));
        String8List facets = rd_view_facets(scratch.arena, host);
        for(String8Node *n = facets.first; n != 0; n = n->next)
        {
          if(str8_match(n->string, shown, 0)) { continue; }
          String8 command = push_str8f(scratch.arena, "show_%S", n->string);
          U32 no_codepoint = 0;
          if(uishell_app_cmd_info_from_string(command).string.size) { rd_cmd_list_menu_buttons(1, &command, &no_codepoint); }
          else if(ui_clicked(ui_buttonf("Show %S###show_facet_%S", rd_display_from_code_name(n->string), n->string)))
          {
            uishell_store_switch_facet(rd_cfg_from_view(host), n->string);
            ui_ctx_menu_close();
          }
        }
      }
      String8 close_cmds[] = {str8_lit("close_tab"), {0}};
      U32 close_codepoints[ArrayCount(close_cmds)] = {'x', 0};
      rd_cmd_list_menu_buttons(ArrayCount(close_cmds), close_cmds, close_codepoints);
    }
    // Every edge but the strip's own, when it has a strip.
    String8 edge_cmds[RD_TabEdge_COUNT] = {str8_lit("tab_bar_top"), str8_lit("tab_bar_bottom"), str8_lit("tab_bar_left"), str8_lit("tab_bar_right")};
    U32 edge_codepoints[RD_TabEdge_COUNT] = {'t', 'b', 'l', 'i'};
    String8 panel_cmds[4 + RD_TabEdge_COUNT] = {str8_lit("new_panel_right"), str8_lit("new_panel_down")};
    U32 panel_codepoints[ArrayCount(panel_cmds)] = {'r', 'w'};
    U64 panel_cmd_count = 2;
    U32 offered = wheelhouse_arrange_offered(panel_count, 0, panel->address.owner.kind == RD_PanelOwnerKind_Workspace);
    if(offered & (1u << WHEELHOUSE_ARRANGE_SWAP))
    {
      panel_codepoints[panel_cmd_count] = 'p';
      panel_cmds[panel_cmd_count++] = str8_lit("swap_panel");
    }
    if(offered & (1u << WHEELHOUSE_ARRANGE_FILL))
    {
      panel_codepoints[panel_cmd_count] = 'f';
      panel_cmds[panel_cmd_count++] = str8_lit("fill_workspace");
    }
    for EachIndex(e, RD_TabEdge_COUNT)
    {
      if(!has_strip || e == panel->tab_edge) { continue; }
      panel_codepoints[panel_cmd_count] = edge_codepoints[e];
      panel_cmds[panel_cmd_count++] = edge_cmds[e];
    }
    rd_cmd_list_menu_buttons(panel_cmd_count, panel_cmds, panel_codepoints);
    // A Workspace Layout's slots it leaves out: shown in this panel.
    CFG_Node *layout_host = panel->address.owner.kind == RD_PanelOwnerKind_Workspace ? rd_cfg_from_panel_owner(panel->address.owner) : &cfg_nil_node;
    if(layout_host != &cfg_nil_node)
    {
      String8Array unplaced = uishell_store_unplaced(scratch.arena, layout_host);
      for(U64 i = 0; i < unplaced.count; i++)
      {
        if(ui_clicked(ui_buttonf("Show %S###show_slot_%S", uishell_store_slot_title(unplaced.v[i]), unplaced.v[i])))
        {
          uishell_store_show_slot(layout_host, panel->address.id, unplaced.v[i]);
          ui_ctx_menu_close();
        }
      }
    }
    // A conversation's dock: the state documents its thread has (#700).
    if(panel->address.owner.kind == RD_PanelOwnerKind_Dock)
    {
      String8Array documents = uishell_store_dock_documents(scratch.arena, panel->address);
      for(U64 i = 0; i < documents.count; i++)
      {
        String8 kind = uishell_store_document_kind(documents.v[i]);
        if(ui_clicked(ui_buttonf("Show %S###show_document_%S", rd_display_from_code_name(kind), documents.v[i])))
        {
          uishell_store_show_document(panel->address, documents.v[i]);
          ui_ctx_menu_close();
        }
      }
    }
    String8 close_cmds[] = {{0}, str8_lit("close_panel")};
    U32 close_codepoints[ArrayCount(close_cmds)] = {0, 'o'};
    rd_cmd_list_menu_buttons(ArrayCount(close_cmds), close_cmds, close_codepoints);
  }
  scratch_end(scratch);
}

// How many of `tree`'s panels hold tabs, or could.
internal U64
rd_panel_leaf_count(RD_PanelTree *tree)
{
  U64 count = 0;
  for(RD_PanelNode *p = tree->root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(tree->root, p).next)
  { count += p->first == &rd_nil_panel_node; }
  return count;
}

// Fades what is in `rect`, drawn on `background`, toward it.
internal void
rd_panel_fade_ui(Rng2F32 rect, Vec4F32 background, Vec4F32 text, F32 fade)
{
  if(rect.x1 <= rect.x0 || rect.y1 <= rect.y0) { return; }
  background.w = uishell_look_fade_alpha(background, text, fade);
  UI_Rect(rect) UI_BackgroundColor(background) { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
}

internal void
rd_panel_area_ui(Temp scratch, Rng2F32 content_rect, Rng2F32 window_rect, RD_WindowState *ws, UIShell_WorkspaceMount *mount, B32 window_is_focused, B32 query_is_open, F32 tab_strip_inset_left, F32 tab_strip_inset_right, B32 tabs_in_title_bar)
{
  rd_boundary_resize_show(scratch.arena, mount);
  uishell_follow_make_room(scratch.arena, mount, content_rect);
  F32 fit_inset = rd_panel_area_inset_px(mount->owner, mount->panel_tree.root->first == &rd_nil_panel_node, ui_top_font_size());
  if(mount->owner.kind == RD_PanelOwnerKind_Workspace) { rd_panel_tree_fit(scratch.arena, mount->panel_tree, content_rect, fit_inset); }
  RD_PanelTree panel_tree = mount->panel_tree;
  U64 panel_count = rd_panel_leaf_count(&panel_tree);
  // Lazy measurement handles drags started by a View during this build and
  // keeps non-drag frames free of docking geometry work.
  RD_DockGeometry dock_geometry = {.mount = mount};
  B32 is_preview = ws->active_workspace_surface_entry != 0 && !ws->active_workspace_surface_entry->composite;
  B32 window_layout_reset = ws->window_layout_reset;
  // While arranging, Views keep the size they had: they are laid out as they
  // were (`laid_out`) and shown scaled in what the bars and drags leave.
  B32 arranging = !is_preview && ws->arrange_state.arranging && mount->owner.kind != RD_PanelOwnerKind_Sidebar;
  RD_PanelTree laid_out_tree = panel_tree;
  Rng2F32 laid_out_area = mount->laid_out.x1 > mount->laid_out.x0 ? mount->laid_out : content_rect;
  if(arranging && mount->resizing)
  {
    laid_out_tree = rd_panel_tree_from_arrangement(scratch.arena, mount->owner, rd_state->boundary_resize.base);
    rd_panel_tree_hold_room(laid_out_tree, mount->held, mount->held_count);
    rd_panel_tree_fit(scratch.arena, laid_out_tree, laid_out_area, fit_inset);
  }
  // One panel filling the workspace is shown as if it were the only one.
  if(!is_preview && ws->arrange_state.filled && mount->owner.kind == RD_PanelOwnerKind_Workspace)
  {
    RD_PanelNode *filled = rd_panel_node_from_id(panel_tree.root, ws->arrange_state.filled);
    if(filled != &rd_nil_panel_node)
    {
      RD_PanelNode *only = push_array(scratch.arena, RD_PanelNode, 1);
      *only = *filled;
      only->parent = only->next = only->prev = &rd_nil_panel_node;
      only->pct_of_parent = 1.f;
      panel_tree = laid_out_tree = (RD_PanelTree){only, only};
    }
  }
  // A focused panel takes input when the Active Panel is in its kind of host;
  // with no Active Panel, a workspace's does.
  RD_DockHostKind active_host_kind = rd_panel_exists(ws->active_panel) ?
    rd_dock_host_kind_from_panel_owner(ws->active_panel.owner) : RD_DockHostKind_WorkspaceRegion;
  Rng2F32 panel_area_rect = content_rect; // captured before the per-panel `content_rect` shadows it (for tabs-in-title-bar edge detection)

  typedef struct RD_PanelChromePlan RD_PanelChromePlan;
  struct RD_PanelChromePlan
  {
    RD_PanelChromePlan *next;
    RD_PanelNode *panel;
    Rng2F32 panel_rect;
    Rng2F32 settled_panel_rect;
    Rng2F32 tab_bar_rect;
    Rng2F32 header_rect;   // the tab strip and its trailing slot together
    Rng2F32 actions_rect;  // the trailing slot: the panel menu's ⋯
    Rng2F32 content_rect;
    // While arranging: where its View is laid out, less its View Dock's
    // column, and shown. Otherwise both are `content_rect`.
    Rng2F32 laid_out_rect;
    Rng2F32 shown_rect;
    F32 laid_out_dock_width;
    F32 shown_dock_width;
    UIShell_ArrangeBar bar;
    Rng2F32 bar_rect;
    // What is rounded: the panel, less a tab strip in the title bar.
    Rng2F32 card_rect;
    Rng2F32 selected_tab_rect;
    B32 selected_tab_visible;
    B32 register_title_bar_tab_strip;
    F32 panel_inset_px;
    F32 tab_bar_vheight;
    // The tab list renderer's records and layout, made before anything is
    // built (shell_tab_list.c), and where a dragged tab would drop.
    RD_TabListParams tab_list;
    RD_TabListLayout tab_layout;
    RD_TabEdge tab_edge;   // the panel's, or the top for a panel not shown as tabs
    B32 tab_drop_active;
    RD_ViewAddress tab_drop_prev;
    RD_DockPresentation presentation;
    // A View dragged over a panel with nothing to switch to: it shows its
    // tabs, and a drop anywhere on it adds the View.
    B32 tabs_for_drop;
  };
  
    ////////////////////////////
    //- Docking drop sites on panel boundaries: gathered from every split and
    // the window's own top and bottom, then laid out together so sites on one
    // line nest (rd_drop_bars_layout).
    //
    RD_DropBars drop_bars = {0};
    if(rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View) ProfScope("boundary drop sites")
    {
      RD_ViewAddress drag_view = rd_state->drag_drop_regs->view;
      U64 cap = 2;
      for(RD_PanelNode *panel = panel_tree.root; panel != &rd_nil_panel_node; panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
      { for(RD_PanelNode *child = panel->first; child != &rd_nil_panel_node; child = child->next) { cap += 2; } }
      drop_bars.v = push_array(scratch.arena, RD_DropBar, cap);
      for(RD_PanelNode *panel = panel_tree.root; panel != &rd_nil_panel_node; panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
      {
        if(panel->first == &rd_nil_panel_node) { continue; }
        Axis2 split_axis = panel->split_axis;
        Rng2F32 panel_rect = rd_target_rect_from_panel_node(content_rect, panel_tree.root, panel);
        if(!rd_panel_drag_target(drag_view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, Dir2_Invalid))) { continue; }
        S32 depth = 0;
        for(RD_PanelNode *p = panel->parent; p != &rd_nil_panel_node; p = p->parent) { depth += 1; }
        // The root splits only on X, so its top and bottom are sites of their own.
        if(panel == panel_tree.root)
        {
          Axis2 axis = axis2_flip(split_axis);
          for EachEnumVal(Side, side)
          {
            Dir2 dir = axis == Axis2_X ? (side == Side_Min ? Dir2_Left : Dir2_Right) : (side == Side_Min ? Dir2_Up : Dir2_Down);
            // Measure the resulting leaf allocation, including insets.
            if(!rd_panel_drag_target(drag_view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, dir))) { continue; }
            drop_bars.v[drop_bars.count++] = (RD_DropBar){ui_key_from_stringf(ui_key_zero(), "root_extra_split_%i", side),
              panel->address, dir, axis, panel_rect.v[side].v[axis], panel_rect, -1};
          }
        }
        for(RD_PanelNode *child = panel->first;; child = child->next)
        {
          Rng2F32 child_rect = rd_target_rect_from_panel_node_child(panel_rect, panel, child);
          // Query the same insertion that the boundary drop command commits.
          RD_PanelNode *target = child == &rd_nil_panel_node ? panel->last : child;
          Dir2 dir = split_axis == Axis2_X ? (child == &rd_nil_panel_node ? Dir2_Right : Dir2_Left) :
            (child == &rd_nil_panel_node ? Dir2_Down : Dir2_Up);
          if(rd_panel_drag_target(drag_view, panel->address, rd_dock_width_from_geometry(&dock_geometry, target->address, dir)))
          {
            // The boundary before `child`; after the last child, its end.
            drop_bars.v[drop_bars.count++] = (RD_DropBar){ui_key_from_stringf(rd_panel_ui_key(panel->address), "drop_boundary_%I64u", child->address.id),
              target->address, dir, split_axis, child_rect.p0.v[split_axis], panel_rect, depth};
          }
          if(child == &rd_nil_panel_node) { break; }
        }
      }
      rd_drop_bars_layout(&drop_bars, content_rect);
      for(U64 i = 0; i < drop_bars.count; i++) { rd_drop_bar_ui(&drop_bars.v[i]); }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part panel non-leaf UI (drag boundaries, drag/drop sites)
    //
    B32 is_changing_panel_boundaries = 0;
    ProfScope("non-leaf panel UI")
      for(RD_PanelNode *panel = panel_tree.root;
          panel != &rd_nil_panel_node;
          panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
    {
      //////////////////////////
      //- rjf: continue on leaf panels
      //
      if(panel->first == &rd_nil_panel_node)
      {
        continue;
      }
      
      //////////////////////////
      //- rjf: grab info
      //
      Axis2 split_axis = panel->split_axis;
      Rng2F32 panel_rect = rd_target_rect_from_panel_node(content_rect, panel_tree.root, panel);
      
      //////////////////////////
      //- rjf: do UI for drag boundaries between all children
      //
      for(RD_PanelNode *child = panel->first;
          child != &rd_nil_panel_node;
          child = child->next)
      {
        RD_PanelNode *min_child = child;
        RD_PanelNode *max_child = min_child->next;
        // A collapsed sidebar section's height is its header's, not a size
        // to drag: a boundary beside one would only eat into the size it
        // returns to when expanded.
        if(split_axis == Axis2_Y && rd_dock_host_kind_from_panel_owner(panel->address.owner) == RD_DockHostKind_Sidebar)
        {
          // Saved sections always have space (a document's weights are
          // positive), so the core pairs each with its next sibling.
          if(max_child == &rd_nil_panel_node) { continue; }
          F32 header = uishell_sidebar_row_height(), h = 0;
          if(uishell_sidebar_panel_collapsed(min_child, header, &h) || uishell_sidebar_panel_collapsed(max_child, header, &h)) { continue; }
        }
        // A workspace panel shown without space (an empty one its layout
        // keeps for slots to land in) has no boundary to drag, and the
        // panels either side of it share one: the core pairs each with the
        // next sibling that has space.
        else
        {
          max_child = rd_panel_node_boundary_partner(panel, min_child);
          if(max_child == &rd_nil_panel_node) { continue; }
        }
        Rng2F32 boundary_rect = rd_boundary_rect_from_panel_children(panel_rect, panel, min_child, max_child);
        
        UI_Rect(boundary_rect)
        {
          ui_set_next_hover_cursor(split_axis == Axis2_X ? WM_Cursor_LeftRight : WM_Cursor_UpDown);
          UI_Box *box = ui_build_box_from_key(UI_BoxFlag_Clickable, ui_key_from_stringf(rd_panel_ui_key(min_child->address), "boundary_%I64u", max_child->address.id));
          UI_Signal sig = ui_signal_from_box(box);
          B32 sidebar_boundary = rd_dock_host_kind_from_panel_owner(panel->address.owner) == RD_DockHostKind_Sidebar;
          RD_BoundaryResize *resize = rd_boundary_resize_from_key(box->key);
          if(ui_double_clicked(sig))
          {
            ui_kill_action();
            if(sidebar_boundary) { uishell_sidebar_manual_sizing(mount->window_cfg, 0); }
            // A column sized by hand fits what it shows again, and one that
            // does has no shares to even out.
            if(!sidebar_boundary && split_axis == Axis2_Y && rd_column_sized(panel->address)) { rd_column_sized_set(panel->address, 0); rd_request_frame(); }
            else if(split_axis != Axis2_Y || (!min_child->fitted && !max_child->fitted)) { rd_boundary_equalize(mount, min_child); }
          }
          else if(ui_pressed(sig))
          {
            rd_boundary_resize_begin(box->key, mount, min_child, max_child);
          }
          else if(ui_dragging(sig) && resize != 0)
          {
            // What's laid out can differ from what's saved (a sidebar's
            // collapsed sections give their space away in memory), so the
            // drag moves the saved sizes by what it moves the laid out ones.
            Vec2F32 mouse_delta      = ui_drag_delta();
            F32 total_size           = dim_2f32(panel_rect).v[split_axis];
            F32 min_pct__before      = resize->laid_out.v[0];
            F32 min_pixels__before   = min_pct__before * total_size;
            F32 min_pixels__after    = min_pixels__before + mouse_delta.v[split_axis];
            // Neither side gets smaller than this, or than it began: one that
            // is smaller already mustn't jump as the drag starts.
            F32 floor_px = Min(50.f, Min(resize->laid_out.v[0], resize->laid_out.v[1])*total_size);
            if(min_pixels__after < floor_px)
            {
              min_pixels__after = floor_px;
            }
            F32 min_pct__after       = min_pixels__after / total_size;
            F32 pct_delta            = min_pct__after - min_pct__before;
            F32 max_pct__before      = resize->laid_out.v[1];
            F32 max_pct__after       = max_pct__before - pct_delta;
            F32 max_pixels__after    = max_pct__after * total_size;
            if(max_pixels__after < floor_px)
            {
              max_pixels__after = floor_px;
              max_pct__after = max_pixels__after / total_size;
              pct_delta = -(max_pct__after - max_pct__before);
              min_pct__after = min_pct__before + pct_delta;
            }
            min_child->pct_of_parent = min_pct__after;
            max_child->pct_of_parent = max_pct__after;
            // Saved sizes keep the drag's minimum too, so a section expanded
            // later still shows its header. Later frames lay out from the
            // resized copy (rd_boundary_resize_show).
            if(sidebar_boundary && !resize->moved && mouse_delta.v[split_axis] != 0 && uishell_sidebar_boundary_moved(mount, min_child, max_child, total_size)) { resize->base = 0; }
            // A sidebar's absent section has a saved share, which the shown ones
            // divide between them: of all the shares, the drag moves less.
            F32 shown_share = 1;
            if(sidebar_boundary)
            {
              F32 shown = 0, all = 0;
              for(RD_PanelNode *p = panel->first; p != &rd_nil_panel_node; p = p->next)
              {
                F32 saved = Max(0.f, rd_arrangement_panel_from_id(rd_arrangement_live(mount->owner), p->address.id)->weight);
                all += saved;
                if(p->pct_of_parent > 0) { shown += saved; }
              }
              if(shown > 0) { shown_share = shown/all; }
            }
            rd_boundary_resize_move(pct_delta*shown_share, floor_px/Max(1.f, total_size)*shown_share, mouse_delta.v[split_axis] != 0);
            is_changing_panel_boundaries = 1;
          }
          else if(ui_released(sig) && resize != 0)
          {
            // Dragging a sidebar boundary opts into saved sizes; until now
            // the sidebar laid out the drag's copy as saved sizes.
            if(sidebar_boundary) { uishell_sidebar_manual_sizing(mount->window_cfg, 1); }
            rd_boundary_resize_commit();
          }
          rd_boundary_highlight(sig, split_axis, rd_boundary_rect_from_panel_children(panel_rect, panel, min_child, max_child));
        }
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part animate panels
    //
    {
      B32 window_is_resizing = (ws->last_window_rect.x1 != window_rect.x1 ||
                                ws->last_window_rect.y1 != window_rect.y1);
      Vec2F32 content_rect_dim = dim_2f32(content_rect);
      if(content_rect_dim.x > 0 && content_rect_dim.y > 0)
      {
        for(RD_PanelNode *panel = panel_tree.root;
            panel != &rd_nil_panel_node;
            panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
        {
          Rng2F32 target_rect_px = rd_target_rect_from_panel_node(content_rect, panel_tree.root, panel);
          Rng2F32 target_rect_pct = r2f32p(target_rect_px.x0/content_rect_dim.x,
                                           target_rect_px.y0/content_rect_dim.y,
                                           target_rect_px.x1/content_rect_dim.x,
                                           target_rect_px.y1/content_rect_dim.y);
          B32 reset = (window_is_resizing || window_layout_reset || ws->frames_alive < 5 || is_changing_panel_boundaries);
          ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "x0"), target_rect_pct.x0, .initial = target_rect_pct.x0, .reset = reset, .rate = rd_state->menu_animation_rate);
          ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "y0"), target_rect_pct.y0, .initial = target_rect_pct.y0, .reset = reset, .rate = rd_state->menu_animation_rate);
          ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "x1"), target_rect_pct.x1, .initial = target_rect_pct.x1, .reset = reset, .rate = rd_state->menu_animation_rate);
          ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "y1"), target_rect_pct.y1, .initial = target_rect_pct.y1, .reset = reset, .rate = rd_state->menu_animation_rate);
        }
      }
    }

    ////////////////////////////
    //- uishell: plan leaf-panel chrome & resolve frame segments
    //
    RD_PanelChromePlan *first_chrome_plan = 0;
    RD_PanelChromePlan *last_chrome_plan = 0;
    RD_PanelFrameSegmentList raw_frame_segments = {0};
    RD_PanelFrameSegmentList frame_segments = {0};
    F32 panel_border_px = floor_f32(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_border_px")), 4.f));
    F32 edge_tol = ui_top_font_size()*0.5f;
    Vec4F32 panel_body_bg     = ui_color_from_name(str8_lit("background"));
    Vec4F32 panel_frame_color = ui_color_from_name(str8_lit("border"));
    // Cards: a workspace's panels, when there are several, on the ground.
    UIShell_Look look = uishell_look();
    B32 cards = rd_panels_are_cards(mount->owner.kind);
    B32 on_ground = look.on_ground && cards;
    U32 sidebar_style = uishell_sidebar_style();
    B32 in_sidebar = mount->owner.kind == RD_PanelOwnerKind_Sidebar;
    UI_Fill *ground_fill = on_ground ? uishell_ground_fill(look.ground) : 0;
    B32 lone = panel_tree.root->first == &rd_nil_panel_node;
    B32 rounded = cards && (!lone || in_sidebar) && look.radius_panel > 0;
    F32 panel_inset_px = rd_panel_area_inset_px(mount->owner, lone, ui_top_font_size());
    RD_TabStyle *tab_style = rd_tab_style_from_name(rd_setting_from_name(str8_lit("tab_style")));
    // A side strip's divider drag ends, keeping nothing, if its panel closes
    // mid-drag (or, below, its strip leaves the side): nothing builds the
    // divider to end it.
    if(rd_state->tab_strip_drag.active && !rd_panel_exists(rd_state->tab_strip_drag.panel)) { rd_state->tab_strip_drag.active = 0; }
    if(content_rect.x1 > content_rect.x0 && content_rect.y1 > content_rect.y0)
    {
      Vec2F32 content_rect_dim = dim_2f32(content_rect);
      for(RD_PanelNode *panel = panel_tree.root;
          panel != &rd_nil_panel_node;
          panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
      {
        if(panel->first != &rd_nil_panel_node)
        {
          continue;
        }

        RD_PanelChromePlan *plan = push_array(scratch.arena, RD_PanelChromePlan, 1);
        plan->panel = panel;
        SLLQueuePush(first_chrome_plan, last_chrome_plan, plan);

        Rng2F32 target_rect_px = rd_target_rect_from_panel_node(content_rect, panel_tree.root, panel);
        Rng2F32 target_rect_pct = r2f32p(target_rect_px.x0 / content_rect_dim.x,
                                         target_rect_px.y0 / content_rect_dim.y,
                                         target_rect_px.x1 / content_rect_dim.x,
                                         target_rect_px.y1 / content_rect_dim.y);
        Rng2F32 panel_rect_pct = r2f32p(ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "x0"), target_rect_pct.x0, .initial = target_rect_pct.x0, .rate = rd_state->menu_animation_rate),
                                        ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "y0"), target_rect_pct.y0, .initial = target_rect_pct.y0, .rate = rd_state->menu_animation_rate),
                                        ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "x1"), target_rect_pct.x1, .initial = target_rect_pct.x1, .rate = rd_state->menu_animation_rate),
                                        ui_anim(ui_key_from_stringf(rd_panel_ui_key(panel->address), "y1"), target_rect_pct.y1, .initial = target_rect_pct.y1, .rate = rd_state->menu_animation_rate));
        plan->panel_rect = r2f32p(panel_rect_pct.x0*content_rect_dim.x,
                                  panel_rect_pct.y0*content_rect_dim.y,
                                  panel_rect_pct.x1*content_rect_dim.x,
                                  panel_rect_pct.y1*content_rect_dim.y);
        plan->panel_rect = rd_panel_rect_in_area(panel, plan->panel_rect, content_rect_dim, panel_inset_px);

        plan->settled_panel_rect = r2f32p(target_rect_pct.x0*content_rect_dim.x,
                                          target_rect_pct.y0*content_rect_dim.y,
                                          target_rect_pct.x1*content_rect_dim.x,
                                          target_rect_pct.y1*content_rect_dim.y);
        plan->settled_panel_rect = pad_2f32(plan->settled_panel_rect, -panel_inset_px);
        plan->settled_panel_rect = r2f32p(round_f32(plan->settled_panel_rect.x0), round_f32(plan->settled_panel_rect.y0), round_f32(plan->settled_panel_rect.x1), round_f32(plan->settled_panel_rect.y1));

        RD_DockHostKind host_kind = rd_dock_host_kind_from_panel_owner(panel->address.owner);
        // A View already in the panel adds no tab to it: dragging a bare
        // panel's own View over it leaves the panel, and the View, as they are.
        B32 view_dragged_over = rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View &&
          contains_2f32(plan->panel_rect, ui_mouse()) &&
          !rd_panel_address_match(rd_panel_from_view(rd_state->drag_drop_regs->view), panel->address) &&
          rd_panel_drag_target(rd_state->drag_drop_regs->view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, Dir2_Invalid));
        plan->presentation = rd_dock_presentation(host_kind, panel->tabs.count, view_dragged_over);
        plan->tabs_for_drop = plan->presentation == RD_DockPresentation_Tabs && rd_dock_presentation(host_kind, panel->tabs.count, 0) == RD_DockPresentation_Bare;
        plan->panel_inset_px = panel_inset_px;
        B32 title_row = tabs_in_title_bar && plan->settled_panel_rect.p0.y <= panel_area_rect.p0.y + edge_tol;
        B32 strip_dragged = rd_state->tab_strip_drag.active && rd_panel_address_match(rd_state->tab_strip_drag.panel, panel->address);
        RD_PanelStrip strip = rd_panel_strip(panel, plan->presentation, title_row, tab_style, dim_2f32(plan->panel_rect).x,
                                             strip_dragged ? rd_state->tab_strip_drag.em : panel->tab_strip_em);
        if(rd_tab_edge_is_side(strip.edge) && ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], rd_tab_strip_divider_key(panel->address)))
        {
          F32 em = ui_top_font_size();
          F32 width = *ui_get_drag_struct(F32) + (strip.edge == RD_TabEdge_Left ? 1.f : -1.f)*ui_drag_delta().x;
          rd_state->tab_strip_drag.active = strip_dragged = 1;
          rd_state->tab_strip_drag.panel = panel->address;
          rd_state->tab_strip_drag.em = Max(1.f, Clamp(em, width, Max(em, floor_f32(dim_2f32(plan->panel_rect).x*0.7f)))/em);
          strip = rd_panel_strip(panel, plan->presentation, title_row, tab_style, dim_2f32(plan->panel_rect).x, rd_state->tab_strip_drag.em);
        }
        if(strip_dragged && !rd_tab_edge_is_side(strip.edge)) { rd_state->tab_strip_drag.active = 0; }
        RD_TabEdge tab_edge = plan->tab_edge = strip.edge;
        plan->tab_bar_vheight = strip.vheight;
        F32 tab_thickness = strip.thickness;
        Axis2 tab_across = rd_tab_edge_across(tab_edge);
        Side tab_side = rd_tab_edge_side(tab_edge);
        plan->tab_bar_rect = plan->panel_rect;
        if(tab_side == Side_Min) { plan->tab_bar_rect.p1.v[tab_across] = plan->panel_rect.p0.v[tab_across] + tab_thickness; }
        else                     { plan->tab_bar_rect.p0.v[tab_across] = plan->panel_rect.p1.v[tab_across] - tab_thickness; }
        plan->tab_bar_rect = intersect_2f32(plan->tab_bar_rect, plan->panel_rect);
        plan->content_rect = rd_panel_content_rect(plan->panel_rect, strip);
        plan->laid_out_rect = plan->shown_rect = plan->content_rect;
        if(arranging)
        {
          RD_PanelNode *laid_out_panel = rd_panel_node_from_id(laid_out_tree.root, panel->address.id);
          Rng2F32 laid_out = rd_panel_rect_in_area(panel, rd_target_rect_from_panel_node(laid_out_area, laid_out_tree.root, laid_out_panel), dim_2f32(laid_out_area), panel_inset_px);
          // Its own presentation: a View dragged over it changes only what is shown.
          RD_PanelStrip laid_out_strip = rd_panel_strip(panel, rd_dock_presentation(host_kind, panel->tabs.count, 0), title_row, tab_style, dim_2f32(laid_out).x, panel->tab_strip_em);
          plan->laid_out_rect = rd_panel_content_rect(laid_out, laid_out_strip);
          RD_ViewAddress host = panel->selected_tab;
          if(rd_view_has_dock(host))
          {
            rd_view_dock_seam_drag(host, dim_2f32(plan->content_rect).x);
            B32 seam_dragged = rd_state->dock_seam_drag.active && rd_view_address_match(rd_state->dock_seam_drag.host, host);
            F32 share = rd_view_dock_share(host);
            plan->laid_out_dock_width = rd_view_dock_width(host, dim_2f32(plan->laid_out_rect).x, share);
            plan->shown_dock_width = rd_view_dock_width(host, dim_2f32(plan->content_rect).x, seam_dragged ? rd_state->dock_seam_drag.share : share);
            plan->laid_out_rect.x1 -= plan->laid_out_dock_width;
            plan->shown_rect.x1 -= plan->shown_dock_width;
          }
          plan->bar = uishell_arrange_bar_from_panel(scratch.arena, &look, ws, panel, panel_count, plan->presentation == RD_DockPresentation_Bare, dim_2f32(plan->content_rect).x);
          if(plan->tab_bar_vheight == 0)
          {
            plan->bar_rect = plan->shown_rect;
            plan->bar_rect.y1 = Min(plan->shown_rect.y1, plan->shown_rect.y0 + uishell_arrange_bar_height(&look));
            plan->shown_rect.y0 = plan->bar_rect.y1;
          }
        }

        if(tabs_in_title_bar && tab_edge == RD_TabEdge_Top && plan->settled_panel_rect.p0.y <= panel_area_rect.p0.y + edge_tol)
        {
          plan->tab_bar_rect.p0.x = plan->settled_panel_rect.p0.x;
          plan->tab_bar_rect.p1.x = plan->settled_panel_rect.p1.x;
          if(tab_strip_inset_left  > 0 && plan->settled_panel_rect.p0.x <= panel_area_rect.p0.x + edge_tol) { plan->tab_bar_rect.p0.x += tab_strip_inset_left;  }
          if(tab_strip_inset_right > 0 && plan->settled_panel_rect.p1.x >= panel_area_rect.p1.x - edge_tol) { plan->tab_bar_rect.p1.x -= tab_strip_inset_right; }
          plan->tab_bar_rect.p0.x = Min(plan->tab_bar_rect.p0.x, plan->tab_bar_rect.p1.x);
          plan->register_title_bar_tab_strip = 1;
        }

        plan->card_rect = plan->register_title_bar_tab_strip ? plan->content_rect : plan->panel_rect;

        // The trailing slot keeps its width whatever has focus or is
        // selected, so actions never push tabs along (#827).
        // It ends the strip's run: at the right of a top or bottom strip,
        // the foot of a side one, as long as a top strip is thick.
        plan->header_rect = plan->tab_bar_rect;
        if(plan->presentation != RD_DockPresentation_SectionHeader && plan->tab_bar_vheight > 0)
        {
          Axis2 tab_run = axis2_flip(tab_across);
          F32 actions_len = floor_f32(plan->tab_bar_vheight);
          // While arranging, the panel's bar takes the slot's place. At a side
          // strip's foot it lies across the strip.
          if(arranging && tab_run == Axis2_X)
          {
            F32 run = dim_2f32(plan->tab_bar_rect).x;
            actions_len = plan->presentation == RD_DockPresentation_Bare ? run : uishell_arrange_strip_length(&plan->bar, run);
          }
          plan->actions_rect = plan->tab_bar_rect;
          plan->actions_rect.p0.v[tab_run] = Max(plan->tab_bar_rect.p0.v[tab_run], plan->tab_bar_rect.p1.v[tab_run] - actions_len);
          plan->tab_bar_rect.p1.v[tab_run] = plan->actions_rect.p0.v[tab_run];
        }
        if(arranging && plan->tab_bar_vheight > 0) { plan->bar_rect = plan->actions_rect; }

        //- The tab records: every field the renderer draws, supplied here.
        RD_TabListParams *tl = &plan->tab_list;
        tl->key = ui_key_from_stringf(rd_panel_ui_key(panel->address), "tab_bar");
        tl->rect = plan->tab_bar_rect;
        tl->edge = tab_edge;
        tl->style = tab_style;
        tl->grip = uishell_sidebar_tab_grip;
        tl->body_rect = plan->content_rect;
        tl->body_bg = panel_body_bg;
        tl->frame_color = panel_frame_color;
        tl->border_px = rounded ? 0 : panel_border_px;
        tl->items = push_array(scratch.arena, RD_TabItem, panel->tabs.count+1);
        if(plan->presentation != RD_DockPresentation_Bare && plan->content_rect.x1 > plan->content_rect.x0 && plan->content_rect.y1 > plan->content_rect.y0) UI_TagF("tab")
        {
          for(RD_ViewAddressNode *n = panel->tabs.first; n != 0; n = n->next)
          {
            RD_ViewAddress tab = n->v;
            if(rd_view_is_project_filtered(tab))
            {
              continue;
            }
            CFG_Node *cfg = rd_cfg_from_view(tab);
            RD_TabItem *item = &tl->items[tl->count++];
            item->view = tab;
            item->selected = rd_view_address_match(tab, panel->selected_tab);
            // Selected tabs are integrated with the panel body, so title text
            // resolves from body text rather than tab text.
            UI_TagF(item->selected ? "." : "inactive")
            { item->title = rd_title_fstrs_from_cfg_ex(scratch.arena, cfg, 0, 0); }
            item->icon = rd_icon_kind_from_cfg(cfg);
            // No short title or lifecycle has a source yet. An Agent Tasks
            // tab counts its running tasks (#700).
            item->lifecycle = RD_TabLifecycle_Live;
            U64 running = uishell_agent_tasks_running(tab);
            if(running)
            {
              item->signal.tone = RD_TabTone_Active;
              item->signal.kind = RD_TabSignalKind_Count;
              item->signal.count = running;
            }
            UIShell_RegsScope(.panel = panel->address, .view = tab, .tab = tab)
            { item->transient = rd_view_setting_b32_from_name(str8_lit("auto")); }
            item->closable = rd_dock_can_close(rd_dock_view_from_address(tab));
          }
        }
        tl->dragged = tl->count;
        tl->drop_at = tl->count;
        // An empty strip still lays out: it is where tabs drop into an empty panel.
        if(plan->presentation != RD_DockPresentation_SectionHeader) UI_TagF("tab")
        {
          UI_Box *prev_strip = ui_box_from_key(tl->key);
          tl->scroll_off = ui_box_is_nil(prev_strip) ? 0.f : prev_strip->view_off.v[axis2_flip(tab_across)];
          if(rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View)
          {
            for(U64 i = 0; i < tl->count; i++)
            {
              if(rd_view_address_match(tl->items[i].view, rd_state->drag_drop_regs->view)) { tl->dragged = i; }
            }
          }
          plan->tab_layout = rd_tab_list_layout(scratch.arena, tl);

          //- A tab dragged over the strip lands in the gap nearest the
          // pointer, unless that would leave it where it is. The strip's drop
          // site is built later this frame, and the drop-hot key is cleared as
          // a build begins, so the pointer is tested against the site's rect
          // (the header) and the panel's own drop rule here.
          UI_Key catchall_drop_site_key = rd_panel_catchall_drop_site_key(panel->address);
          if(rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View &&
             contains_2f32(plan->tabs_for_drop ? plan->panel_rect : plan->header_rect, ui_mouse()) &&
             rd_panel_drag_target(rd_state->drag_drop_regs->view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, Dir2_Invalid)))
          {
            U64 at = rd_tab_list_drop_at(tl, &plan->tab_layout, ui_mouse().v[plan->tab_layout.run]);
            plan->tab_drop_prev = at > 0 ? tl->items[at-1].view : rd_nil_view_address;
            plan->tab_drop_active = 1;
            if(rd_panel_address_match(rd_state->drag_drop_regs->panel, panel->address) && tl->dragged < tl->count &&
               (at == tl->dragged || at == tl->dragged+1))
            {
              plan->tab_drop_active = 0;
            }
            if(plan->tab_drop_active)
            {
              tl->drop_slot = 1;
              tl->drop_at = at;
              tl->drop_group_key = catchall_drop_site_key;
              plan->tab_layout = rd_tab_list_layout(scratch.arena, tl);
            }
          }

          // The build and the notch take the shown spans: eased from the
          // layouts before toward this one.
          rd_tab_list_animate(scratch.arena, tl, &plan->tab_layout);

          if(rd_tab_list_plan_hook != 0) { rd_tab_list_plan_hook(panel->address, tl, &plan->tab_layout); }

          //- The selected tab's notch in the body edge facing the strip, from
          // the layout (ADR 0007). A stripe has none.
          RD_TabListLayout *lay = &plan->tab_layout;
          if(tab_style->selected == RD_TabTreatment_Body && panel_border_px >= 1.f && !rounded && lay->selected < tl->count &&
             lay->item_density[lay->selected] != RD_TabDensity_Stripe)
          {
            Axis2 run = lay->run, across = lay->across;
            Rng2F32 r = rd_tab_list_item_rect(tl, lay, lay->selected);
            F32 visible0 = Max(r.p0.v[run], lay->strip_rect.p0.v[run]);
            F32 visible1 = Min(r.p1.v[run], lay->strip_rect.p1.v[run]);
            if(visible1 > visible0)
            {
              F32 notch0 = Max(visible0 + panel_border_px, plan->content_rect.p0.v[run]);
              F32 notch1 = Min(visible1 - panel_border_px, plan->content_rect.p1.v[run]);
              if(notch1 < notch0)
              {
                F32 notch_center = (notch0 + notch1)*0.5f;
                notch0 = notch_center;
                notch1 = notch_center;
              }
              Rng2F32 notch = {0};
              notch.p0.v[run] = notch0;
              notch.p1.v[run] = notch1;
              if(lay->side == Side_Max)
              {
                notch.p0.v[across] = plan->content_rect.p1.v[across] - panel_border_px;
                notch.p1.v[across] = plan->tab_bar_rect.p1.v[across] - 1.f;
              }
              else
              {
                notch.p0.v[across] = plan->tab_bar_rect.p0.v[across] + 1.f;
                notch.p1.v[across] = plan->content_rect.p0.v[across] + panel_border_px;
              }
              plan->selected_tab_rect = notch;
              plan->selected_tab_visible = 1;
            }
          }
        }
      }

      for(RD_PanelChromePlan *plan = first_chrome_plan; plan != 0; plan = plan->next)
      {
        RD_PanelNode *panel = plan->panel;
        Rng2F32 body = plan->content_rect;
        if(panel_border_px < 1.f || rounded || body.x1 <= body.x0 || body.y1 <= body.y0 || (in_sidebar && !cards && sidebar_style != WHEELHOUSE_SIDEBAR_FLAT))
        {
          continue;
        }

        // A pill-styled View Dock draws its own shapes.
        if(panel->address.owner.kind == RD_PanelOwnerKind_Dock && rd_state->dock_style != 0) { continue; }
        // The body's four edges; the one facing the strip splits around the
        // selected tab's notch (ADR 0007).
        B32 omit_workspace_edges = (panel_inset_px < 0.5f);
        Axis2 strip_axis = rd_tab_edge_across(plan->tab_edge);
        Side strip_side = rd_tab_edge_side(plan->tab_edge);
        for EachIndex(ax_idx, Axis2_COUNT)
        {
          Axis2 ax = (Axis2)ax_idx, along = axis2_flip(ax);
          for EachIndex(sd_idx, Side_COUNT)
          {
            Side sd = (Side)sd_idx;
            F32 p = body.v[sd].v[ax];
            Rng1F32 span = r1f32(body.p0.v[along], body.p1.v[along]);
            if(ax == strip_axis && sd == strip_side && plan->selected_tab_visible)
            {
              rd_panel_frame_segment_list_push_edge(scratch.arena, &raw_frame_segments, panel, ax, sd, p, r1f32(span.min, plan->selected_tab_rect.p0.v[along]), panel_border_px, panel_area_rect, edge_tol, omit_workspace_edges);
              rd_panel_frame_segment_list_push_edge(scratch.arena, &raw_frame_segments, panel, ax, sd, p, r1f32(plan->selected_tab_rect.p1.v[along], span.max), panel_border_px, panel_area_rect, edge_tol, omit_workspace_edges);
            }
            else
            {
              rd_panel_frame_segment_list_push_edge(scratch.arena, &raw_frame_segments, panel, ax, sd, p, span, panel_border_px, panel_area_rect, edge_tol, omit_workspace_edges);
            }
          }
        }
      }

      for(RD_PanelFrameSegment *seg = raw_frame_segments.first; seg != 0; seg = seg->next)
      {
        rd_panel_frame_segment_list_push_unique(scratch.arena, &frame_segments, seg, panel_border_px);
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part panel leaf UI
    //
    if(content_rect.x1 > content_rect.x0 && content_rect.y1 > content_rect.y0)
    {
      RD_PanelChromePlan *chrome_plan_cursor = first_chrome_plan;
      ProfScope("leaf panel UI")
        for(RD_PanelNode *panel = panel_tree.root;
            panel != &rd_nil_panel_node;
            panel = rd_panel_node_rec__depth_first_pre(panel_tree.root, panel).next)
      {
        if(panel->first != &rd_nil_panel_node) {continue;}
        B32 panel_is_focused = (window_is_focused &&
                                !rd_window_chrome_has_keys(ws) &&
                                !query_is_open &&
                                !ui_any_ctx_menu_is_open() &&
                                panel_tree.focused == panel &&
                                rd_dock_host_kind_from_panel_owner(panel->address.owner) == active_host_kind);
        // A workspace's focused panel: its Selected View is where keys go
        // in the window, as the Automation Endpoint's trees say focused.
        B32 panel_has_keys = (panel_tree.focused == panel && panel->address.owner.kind == RD_PanelOwnerKind_Workspace);
        RD_ViewAddress selected_tab = panel->selected_tab;
        CFG_Node *selected_tab_cfg = rd_cfg_from_view(selected_tab);
        RD_ViewState *selected_tab_view_state = rd_view_state_from_view(selected_tab);
        // The sidebar's sections have its fill: it is one part. A page with
        // nothing opened yet is an empty panel, as is one with no View.
        B32 is_empty = rd_view_address_is_nil(selected_tab) || str8_match(selected_tab_cfg->string, str8_lit("getting_started"), 0);
        UI_Fill *panel_fill = mount->owner.kind != RD_PanelOwnerKind_Workspace ? ui_state->fill :
          uishell_part_fill(&look, is_empty ? WHEELHOUSE_PART_EMPTY_PANEL : WHEELHOUSE_PART_PANEL, panel_body_bg, (Rng2F32){0});
        ProfScope("leaf panel UI work - %.*s: %.*s", str8_varg(selected_tab_cfg->string), str8_varg(rd_expr_from_cfg(selected_tab_cfg)))
          UI_FillScope(panel_fill)
          UI_Focus(panel_is_focused ? UI_FocusKind_Null : UI_FocusKind_Off)
        {
          //////////////////////////
          //- rjf: unpack planned UI rectangles
          //
          RD_PanelChromePlan *chrome_plan = chrome_plan_cursor;
          if(chrome_plan != 0 && chrome_plan->panel == panel)
          {
            chrome_plan_cursor = chrome_plan_cursor->next;
          }
          else
          {
            // If the cursor is non-null but points at another panel, the prepass
            // and build loop no longer share their expected leaf-panel order.
            Assert(chrome_plan == 0 && "chrome plan cursor order mismatch");
            chrome_plan = 0;
            for(RD_PanelChromePlan *p = first_chrome_plan; p != 0; p = p->next)
            {
              if(p->panel == panel)
              {
                chrome_plan = p;
                break;
              }
            }
          }
          if(chrome_plan == 0) { continue; }
          if(panel_fill && (!in_sidebar || cards)) { panel_fill->frame = chrome_plan->card_rect; }
          Rng2F32 panel_rect = chrome_plan->panel_rect;
          Rng2F32 tab_bar_rect = chrome_plan->tab_bar_rect;
          Rng2F32 content_rect = chrome_plan->laid_out_rect;
          B32 register_title_bar_tab_strip = chrome_plan->register_title_bar_tab_strip;
          
          //////////////////////////
          //- rjf: decide to skip this panel (e.g. if it is too small
          //
          B32 build_panel = (chrome_plan->content_rect.x1 > chrome_plan->content_rect.x0 && chrome_plan->content_rect.y1 > chrome_plan->content_rect.y0 &&
                             content_rect.x1 > content_rect.x0 && content_rect.y1 > content_rect.y0);
          
          //////////////////////////
          //- The panel's tab strip: where its tab drops land. A sidebar
          // section has no strip; its header row is one (sidebar-headers.md).
          //
          Rng2F32 tab_drop_strip = chrome_plan->header_rect;
          Axis2 tab_drop_axis = rd_tab_edge_across(chrome_plan->tab_edge);
          Side tab_drop_side = rd_tab_edge_side(chrome_plan->tab_edge);
          if(chrome_plan->presentation == RD_DockPresentation_SectionHeader)
          {
            tab_drop_strip = r2f32p(panel_rect.x0, panel_rect.y0, panel_rect.x1, Min(panel_rect.y1, panel_rect.y0 + uishell_sidebar_row_height()));
            tab_drop_axis = Axis2_Y;
            tab_drop_side = Side_Min;
          }
          
          //////////////////////////
          //- Docking drop sites in the panel under the pointer: a split pill
          // just inside each edge it can split along, stacked past that edge's
          // bars and clear of its tab strip. Its middle belongs to its View
          // (drag-model.md, "Drop-target visuals").
          //
          if(build_panel && rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View && contains_2f32(panel_rect, ui_mouse()))
          {
            RD_ViewAddress view = rd_state->drag_drop_regs->view;
            if(rd_panel_drag_target(view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, Dir2_Invalid)))
            {
              F32 em = ui_top_font_size(), gap = rd_drop_target_gap();
              F32 pill_length = ceil_f32(em*3.4f), pill_thickness = ceil_f32(em*2.7f);
              Rng2F32 edges = rd_target_rect_from_panel_node(panel_area_rect, panel_tree.root, panel);
              Dir2 dirs[] = {Dir2_Up, Dir2_Down, Dir2_Left, Dir2_Right};
              char *names[] = {"up", "down", "left", "right"};
              for(U64 idx = 0; idx < ArrayCount(dirs); idx += 1)
              {
                Dir2 dir = dirs[idx];
                Axis2 axis = axis2_from_dir2(dir), across = axis2_flip(axis);
                Side side = side_from_dir2(dir);
                // The parent's boundary sites already split along its axis.
                if(panel->parent != &rd_nil_panel_node && axis == panel->parent->split_axis) { continue; }
                if(!rd_panel_drag_target(view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, dir))) { continue; }
                S32 inward = side == Side_Min ? 1 : -1;
                F32 edge = rd_drop_bars_inner_edge(&drop_bars, axis, edges.v[side].v[axis], r1f32(edges.p0.v[across], edges.p1.v[across]), inward);
                edge = inward > 0 ? Max(edge, panel_rect.p0.v[axis] + gap) : Min(edge, panel_rect.p1.v[axis] - gap);
                if(axis == tab_drop_axis && side == tab_drop_side && dim_2f32(tab_drop_strip).v[axis] > 0)
                { edge = inward > 0 ? Max(edge, tab_drop_strip.p1.v[axis] + gap) : Min(edge, tab_drop_strip.p0.v[axis] - gap); }
                F32 centre = (panel_rect.p0.v[across] + panel_rect.p1.v[across])*0.5f;
                Rng2F32 rect = {0};
                rect.p0.v[axis] = inward > 0 ? edge : edge - pill_thickness;
                rect.p1.v[axis] = rect.p0.v[axis] + pill_thickness;
                rect.p0.v[across] = centre - pill_length*0.5f;
                rect.p1.v[across] = centre + pill_length*0.5f;
                if(rd_drop_pill_ui(ui_key_from_stringf(rd_panel_ui_key(panel->address), "drop_split_%s", names[idx]), rect, dir))
                {
                  Rng2F32 target = panel_rect;
                  target.v[side_flip(side)].v[axis] = (panel_rect.p0.v[axis] + panel_rect.p1.v[axis])*0.5f;
                  rd_drop_preview(target);
                  if(rd_drag_drop()) { rd_panel_drag_drop(panel->address, dir, rd_nil_view_address); }
                }
              }
            }
          }
          
          //////////////////////////
          //- A collapsed View Dock's drop site, at the View's right edge:
          // before the panel's own, which a bare panel's View is under.
          //
          if(build_panel && rd_view_has_dock(selected_tab)) { rd_view_dock_edge_drop_ui(selected_tab, chrome_plan->content_rect); }

          //////////////////////////
          //- rjf: build the tab drop site, over the tab strip
          //
          UI_Key catchall_drop_site_key = rd_panel_catchall_drop_site_key(panel->address);
          if(build_panel && dim_2f32(tab_drop_strip).x > 0 && dim_2f32(tab_drop_strip).y > 0 && rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View &&
             rd_panel_drag_target(rd_state->drag_drop_regs->view, panel->address, rd_dock_width_from_geometry(&dock_geometry, panel->address, Dir2_Invalid)))
            UI_Rect(chrome_plan->tabs_for_drop ? panel_rect : tab_drop_strip)
          {
            UI_Box *catchall_drop_site = ui_build_box_from_key(UI_BoxFlag_DropSite, catchall_drop_site_key);
            ui_signal_from_box(catchall_drop_site);
          }
          
          //////////////////////////
          //- The panel's rounding, over the scrim and everything in it.
          //
          if(build_panel && rounded)
          {
            RD_PanelCornersDraw *corners = push_array(ui_build_arena(), RD_PanelCornersDraw, 1);
            *corners = (RD_PanelCornersDraw){look.radius_panel, panel_border_px, look.ground, panel_frame_color, ground_fill};
            UI_Box *corners_box;
            UI_Rect(chrome_plan->card_rect) { corners_box = ui_build_box_from_key(UI_BoxFlag_Clip|UI_BoxFlag_ClipToRect, ui_key_zero()); }
            ui_box_equip_custom_draw(corners_box, rd_panel_corners_draw, corners);
          }

          //////////////////////////
          //- Arranging: the panel's bar, and under it what keeps presses from
          // the content, whichever part of the panel that is shown in.
          //
          UI_Key menu_key = rd_panel_menu_key(panel->address);
          UI_Box *actions_box = &ui_nil_box;
          B32 actions_pressed = 0;
          if(build_panel && arranging)
          {
            actions_box = uishell_arrange_bar_ui(&look, &chrome_plan->bar, chrome_plan->bar_rect, panel, &actions_pressed);
            Rng2F32 cover_rect = chrome_plan->content_rect;
            cover_rect.x1 -= chrome_plan->shown_dock_width;
            UI_Rect(cover_rect)
            {
              UI_Box *cover = ui_build_box_from_key(UI_BoxFlag_MouseClickable|UI_BoxFlag_Scroll, ui_key_from_stringf(rd_panel_ui_key(panel->address), "arrange_cover"));
              if(ui_pressed(ui_signal_from_box(cover))) { uishell_cmd("focus_panel", .panel = panel->address); }
            }
          }

          //////////////////////////
          //- rjf: panel not selected? -> darken
          //
          if(build_panel && !is_preview && rd_dock_host_kind_from_panel_owner(panel->address.owner) != RD_DockHostKind_Sidebar) if(panel != panel_tree.focused && !uishell_follow_shows(panel->selected_tab, panel_tree.focused->selected_tab) &&
             // Nor the parts of a page: they are read together.
             !(panel->tabs.count && rd_view_state_from_view(panel->selected_tab)->fit_height > 0))
          {
            // uishell: dim non-Active panels: a scrim in front (built before
            // panel_box, and siblings paint in reverse), non-clickable. Each part
            // fades toward the background it is drawn on, so its contrast falls
            // and its background stays: a dark terminal stays dark in a light theme.
            F32 fade = Clamp(0.f, rd_setting_f32_from_name(str8_lit("inactive_panel_dim")), 0.8f);
            if(fade > 0.001f)
            {
              Vec4F32 text = ui_color_from_name(str8_lit("text"));
              Vec4F32 surface = ui_color_from_name(str8_lit("background"));
              Rng2F32 card = on_ground ? chrome_plan->card_rect : panel_rect;
              Vec4F32 view = surface;
              if(uishell_terminal_view_background(selected_tab_view_state, &view))
              {
                // The View, then what is around it: its strip, its banner and its dock.
                Rng2F32 shown = chrome_plan->content_rect;
                shown.y0 = Min(shown.y1, shown.y0 + uishell_slot_banner_height(selected_tab_cfg));
                shown.x1 -= rd_view_has_dock(selected_tab) && !arranging ? rd_view_dock_width(selected_tab, dim_2f32(shown).x, rd_view_dock_share(selected_tab)) : chrome_plan->shown_dock_width;
                UI_FillScope(0) { rd_panel_fade_ui(shown, view, text, fade); }
                rd_panel_fade_ui(r2f32p(card.x0, card.y0, card.x1, shown.y0), surface, text, fade);
                rd_panel_fade_ui(r2f32p(card.x0, shown.y1, card.x1, card.y1), surface, text, fade);
                rd_panel_fade_ui(r2f32p(card.x0, shown.y0, shown.x0, shown.y1), surface, text, fade);
                rd_panel_fade_ui(r2f32p(shown.x1, shown.y0, card.x1, shown.y1), surface, text, fade);
              }
              else { rd_panel_fade_ui(card, surface, text, fade); }
              if(on_ground && chrome_plan->register_title_bar_tab_strip) { UI_FillScope(ground_fill) { rd_panel_fade_ui(chrome_plan->header_rect, look.ground, text, fade); } }
            }
          }
          
          //////////////////////////
          //- uishell: dock-drawn panel frame (ADR-0007) — resolved from the
          // frame-bearing regions (body + selected tab handle), not from whole
          // panel rectangles. This removes tab-strip|tab-strip dividers while
          // preserving one owned border for content-bearing boundaries.
          // Emitted here, rather than in one global pass, to preserve the current
          // sibling paint order: inactive-panel scrim below, frame segments above,
          // and panel contents clipped by panel_box.
          //
          if(build_panel)
          {
            for(RD_PanelFrameSegment *seg = frame_segments.first; seg != 0; seg = seg->next)
            {
              if(seg->panel == panel)
              {
                ui_set_next_background_color(panel_frame_color);
                UI_Rect(seg->rect) ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero());
              }
            }
          }

          //////////////////////////
          //- rjf: build panel container box
          //
          // A clip box draws a pixel inside its rect, so a View would never
          // draw the body's top row, and under the selected tab's notch that
          // row showed as a strip of bare background, which read as the tab
          // reaching into the View (#586). With top tabs the panel box clips
          // to its rect and shifts its contents up a pixel, so the View's own
          // clip lands on that row; the frame, built before the panel box and
          // so painted over it, covers the row except under the notch. The
          // panel box keeps its rect, so the tab bar keeps its clicks. The same
          // holds on the left, across. Not for bottom or right tabs: there the
          // row would show whatever scrolls past the View's last pixel, and a
          // table's row rule would close the notch.
          Axis2 tab_across = rd_tab_edge_across(chrome_plan->tab_edge);
          B32 view_reaches_tab = (panel_border_px >= 1.f && chrome_plan->selected_tab_visible && rd_tab_edge_side(chrome_plan->tab_edge) == Side_Min);
          Rng2F32 view_rect = content_rect;
          if(view_reaches_tab) { view_rect.p0.v[tab_across] -= 1.f; }
          //- The panel menu's ⋯ shows while its menu is open or the pointer
          // is over its header, or the panel has focus.
          B32 bare = chrome_plan->presentation == RD_DockPresentation_Bare && chrome_plan->tab_bar_vheight == 0;
          B32 actions_shown = str8_match(rd_setting_from_name(str8_lit("panel_actions")), str8_lit("always"), StringMatchFlag_CaseInsensitive) ||
            ui_ctx_menu_is_open(menu_key) || panel_tree.focused == panel;
          UI_Key header_parts[] = {chrome_plan->tab_list.key, ui_key_from_stringf(chrome_plan->tab_list.key, "more"), ui_key_from_stringf(menu_key, "button")};
          for EachElement(i, header_parts) { actions_shown = actions_shown || ui_engaged(ui_box_from_key(header_parts[i])); }
          F32 actions_shown_t = ui_anim(ui_key_from_stringf(menu_key, "shown_t"), (F32)!!actions_shown, .rate = rd_state->menu_animation_rate);
          Rng2F32 placed_rect = arranging ? uishell_arrange_fit(content_rect, chrome_plan->shown_rect) : content_rect;
          B32 scaled = arranging && !MemoryMatchStruct(&placed_rect, &content_rect);
          UI_Box *panel_box = &ui_nil_box;
          if(build_panel) UI_Rect(content_rect) UI_ChildLayoutAxis(Axis2_Y) UI_CornerRadius(0) UI_Focus(UI_FocusKind_On)
          {
            UI_Key panel_key = ui_key_from_stringf(rd_panel_ui_key(panel->address), "panel_box");
            // uishell: panel frame is now drawn by the dock as thin edge segments
            // (above), so the box no longer draws its own border; the focus accent
            // is retired in favour of inactive-panel dimming (always DisableFocusBorder).
            panel_box = ui_build_box_from_key(UI_BoxFlag_MouseClickable|
                                              UI_BoxFlag_Clip|
                                              view_reaches_tab*UI_BoxFlag_ClipToRect|
                                              UI_BoxFlag_DisableFocusOverlay|
                                              UI_BoxFlag_DisableFocusBorder|
                                              ((scaled || (DEV_draw_panel_surface && panel_tree.focused == panel))*UI_BoxFlag_RenderToSurface),
                                              panel_key);
            if(scaled) { panel_box->shown_rect = placed_rect; }
            uishell_placement_annotate_panel(panel_box, panel->address, (panel_tree.focused == panel ? UI_AnnotationFlag_Active : 0)|
                                             (panel_has_keys ? UI_AnnotationFlag_Focused : 0));
            panel_box->view_off.x = panel_box->view_off_target.x = (view_reaches_tab && tab_across == Axis2_X) ? 1.f : 0.f;
            panel_box->view_off.y = panel_box->view_off_target.y = (view_reaches_tab && tab_across == Axis2_Y) ? 1.f : 0.f;
          }
          
          //////////////////////////
          //- rjf: loading animation for stable view
          //
          UI_Box *loading_overlay_container = &ui_nil_box;
          if(build_panel) UI_Parent(panel_box) UI_WidthFill UI_HeightFill
          {
            loading_overlay_container = ui_build_box_from_key(UI_BoxFlag_Floating, ui_key_zero());
          }
          
          //////////////////////////
          //- rjf: build selected tab view
          //
          if(build_panel)
            UI_Parent(panel_box)
            UI_Focus(panel_is_focused ? UI_FocusKind_Null : UI_FocusKind_Off)
            UI_WidthFill
          {
            //- rjf: push interaction registers, fill with per-view states
            uishell_push_regs(.panel = panel->address,
                         .tab = selected_tab,
                         .view = selected_tab);
            {
              String8 view_expr = rd_expr_from_cfg(selected_tab_cfg);
              String8 view_file_path = rd_file_path_from_expr(rd_frame_arena(), view_expr);
              // NOTE(rjf): we want to only fill out this view's file path slot if it
              // has one - this way, a view can use the slot to know the selected
              // file path (if there is one). this is useful when pushing commandas which
              // apply to a cursor, for example.
              if(view_file_path.size != 0)
              {
                uishell_regs()->file_path = view_file_path;
              }
            }
            
            //- rjf: visualizers -> accept expression drops
            UI_Box *view_drop_site = &ui_nil_box;
            {
              WH_Renderer *renderer = wh_visualizer_from_name(selected_tab_cfg->string);
              if(wh_renderer_has_trait(renderer, RD_ViewTrait_ExpressionDrop) &&
                 rd_drag_is_active() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_Expr)
              {
                UI_FixedSize(dim_2f32(view_rect))
                  view_drop_site = ui_build_box_from_key(UI_BoxFlag_DropSite|UI_BoxFlag_Floating, ui_key_from_stringf(rd_view_ui_key(selected_tab), "drop_site"));
              }
            }
            
            //- uishell: a Slot's notice, in a banner above its View
            if(!rd_view_address_is_nil(selected_tab))
            {
              Rng2F32 below_banner = uishell_slot_banner(selected_tab_cfg, view_rect);
              content_rect.y0 += below_banner.y0 - view_rect.y0;
              view_rect = below_banner;
            }
            
            if(!rd_view_address_is_nil(selected_tab) && rd_view_has_dock(selected_tab)) UI_Parent(panel_box->parent) UI_FontSize(rd_font_size())
            {
              Rng2F32 laid_out = view_rect, shown = view_rect;
              if(arranging)
              {
                laid_out.x1 += chrome_plan->laid_out_dock_width;
                shown = chrome_plan->content_rect;
                shown.y0 += view_rect.y0 - chrome_plan->laid_out_rect.y0;
                rd_view_dock_ui(selected_tab, laid_out, shown);
              }
              else
              {
                rd_view_dock_seam_drag(selected_tab, dim_2f32(view_rect).x);
                view_rect.x1 -= rd_view_dock_width(selected_tab, dim_2f32(view_rect).x, rd_view_dock_share(selected_tab));
                rd_view_dock_ui(selected_tab, laid_out, shown);
              }
            }
            
            // A terminal's cells would start in a card's corners: it keeps a
            // margin there, as one alone does not need to.
            F32 margin = 0;
            if(rounded && str8_match(selected_tab_cfg->string, str8_lit("terminal"), 0))
            {
              margin = floor_f32(look.radius_panel*0.5f);
              view_rect = pad_2f32(view_rect, -margin);
              ui_spacer(ui_px(margin, 1));
              ui_set_next_fixed_x(margin);
            }

            //- rjf: build view container
            UI_Box *view_container_box = &ui_nil_box;
            UI_FixedWidth(dim_2f32(view_rect).x)
              UI_FixedHeight(dim_2f32(view_rect).y)
              UI_ChildLayoutAxis(Axis2_Y)
            {
              view_container_box = ui_build_box_from_key(0, ui_key_zero());
            }
            uishell_placement_annotate_view(view_container_box, selected_tab, UI_AnnotationFlag_Selected|(panel_has_keys ? UI_AnnotationFlag_Focused : 0));
            
            //- rjf: build empty view
            UI_Parent(view_container_box) if(rd_view_address_is_nil(selected_tab) && panel->parent != &rd_nil_panel_node)
            {
              ui_set_next_flags(UI_BoxFlag_DefaultFocusNav);
              UI_Focus(UI_FocusKind_On) UI_WidthFill UI_HeightFill UI_NamedColumn(str8_lit("empty_view")) UI_TagF("weak")
                UI_Padding(ui_pct(1, 0)) UI_Focus(UI_FocusKind_Null)
              {
                UI_PrefHeight(ui_em(3.f, 1.f))
                  UI_Row
                  UI_Padding(ui_pct(1, 0))
                  UI_TextAlignment(UI_TextAlign_Center)
                  UI_PrefWidth(ui_em(15.f, 1.f))
                  UI_CornerRadius(ui_top_font_size()/2.f)
                  UI_TagF("bad_pop")
                {
                  if(ui_clicked(rd_icon_buttonf(RD_IconKind_X, 0, "Close Panel")))
                  {
                    uishell_cmd("close_panel");
                  }
                }
              }
            }
            
            //- rjf: build tab view
            UI_Parent(view_container_box) if(!rd_view_address_is_nil(selected_tab)) ProfScope("build tab view")
            {
              // Some views read the pointer and the events themselves, whatever
              // their boxes are given: while arranging there are none.
              UI_EventList no_events = {0}, *events = ui_state->events;
              Vec2F32 mouse = ui_state->mouse;
              if(arranging) { ui_state->events = &no_events; ui_state->mouse = v2f32(-10000, -10000); }
              // A terminal's cells stay solid.
              B32 is_terminal = str8_match(selected_tab_cfg->string, str8_lit("terminal"), 0);
              UI_FillScope(is_terminal ? 0 : ui_state->fill) { rd_view_ui(view_rect); }
              ui_state->events = events;
              ui_state->mouse = mouse;
              RD_ViewMarginDraw drawn = {margin};
              if((margin > 0 || ui_state->fill) && uishell_terminal_view_background(rd_view_state_from_view(selected_tab), &drawn.color))
              {
                RD_ViewMarginDraw *draw = push_array(ui_build_arena(), RD_ViewMarginDraw, 1);
                *draw = drawn;
                ui_box_equip_custom_draw(view_container_box, rd_view_margin_draw, draw);
              }
            }
            
            //- rjf: accept expression drops
            if(view_drop_site != &ui_nil_box)
            {
              UI_Signal sig = ui_signal_from_box(view_drop_site);
              if(ui_key_match(view_drop_site->key, ui_drop_hot_key()))
              {
                UI_Parent(view_drop_site) UI_WidthFill UI_HeightFill UI_TagF("drop_site")
                {
                  ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero());
                }
                if(rd_drag_drop())
                {
                  rd_store_view_expr_string(rd_state->drag_drop_regs->expr);
                }
              }
            }
            
            //- rjf: pop interaction registers; commit if this is the selected view
            UIShell_Regs *view_regs = uishell_pop_regs();
            if(panel_is_focused)
            {
              MemoryCopyStruct(uishell_regs(), view_regs);
            }
          }
          
          ////////////////////////
          //- rjf: loading? -> fill loading overlay container
          //
          if(build_panel)
          {
            F32 selected_tab_loading_t = selected_tab_view_state->loading_t;
            if(selected_tab_loading_t > 0.01f) UI_Parent(loading_overlay_container)
            {
              rd_loading_overlay(panel_rect, selected_tab_loading_t, selected_tab_view_state->loading_progress_v, selected_tab_view_state->loading_progress_v_target);
            }
          }
          
          //////////////////////////
          //- rjf: consume panel fallthrough interaction events
          //
          if(build_panel)
          {
            UI_Signal panel_sig = ui_signal_from_box(panel_box);
            if(ui_pressed(panel_sig))
            {
              uishell_cmd("focus_panel", .panel = panel->address);
            }
          }
          
          //////////////////////////
          //- The tab strip: the renderer draws it from the plan's records and
          // layout, and the panel turns what it reports into commands.
          //
          UI_Key panel_menu_key = rd_panel_menu_key(panel->address);
          B32 tab_drop_is_active = chrome_plan->tab_drop_active && rd_drag_is_active() &&
            chrome_plan->presentation != RD_DockPresentation_SectionHeader;
          RD_ViewAddress tab_drop_prev = chrome_plan->tab_drop_prev;
          if(build_panel && chrome_plan->presentation != RD_DockPresentation_SectionHeader) UI_TagF("tab")
          {
            //- A side strip's divider, on its seam with the body: dragging it
            // sets the strip's width, kept in the panel's Presentation State
            // when the drag ends (as a boundary drag sets its arrangement).
            // Built before the strip, so the tabs beside it don't take its
            // press.
            if(rd_tab_edge_is_side(chrome_plan->tab_list.edge))
            {
              Rng2F32 header = chrome_plan->header_rect;
              B32 left = (chrome_plan->tab_list.edge == RD_TabEdge_Left);
              // On the strip's side of the seam: the panel's body, built
              // earlier, takes presses on its own side.
              F32 seam = left ? header.x1 : header.x0;
              Rng2F32 grab = left ? r2f32p(seam - 5.f, header.y0, seam, header.y1) : r2f32p(seam, header.y0, seam + 5.f, header.y1);
              ui_set_next_hover_cursor(WM_Cursor_LeftRight);
              UI_Rect(grab)
              {
                UI_Box *divider = ui_build_box_from_key(UI_BoxFlag_Clickable, rd_tab_strip_divider_key(panel->address));
                UI_Signal dsig = ui_signal_from_box(divider);
                if(ui_pressed(dsig))
                {
                  F32 initial = dim_2f32(header).x;
                  ui_store_drag_struct(&initial);
                }
                // The drag moves it as the strip is laid out, above.
                if(!ui_dragging(dsig) && rd_state->tab_strip_drag.active && rd_panel_address_match(rd_state->tab_strip_drag.panel, panel->address))
                {
                  rd_panel_tab_strip_set(panel->address, rd_state->tab_strip_drag.em);
                  rd_state->tab_strip_drag.active = 0;
                }
              }
            }

            RD_TabListParams *tl = &chrome_plan->tab_list;
            RD_TabListLayout *lay = &chrome_plan->tab_layout;
            RD_TabListSignal sig = rd_tab_list_ui(scratch.arena, tl, lay);
            if(uishell_placement_annotating)
            {
              UI_Box *strip_box = ui_box_from_key(tl->key);
              // Its tabs' titles are built only for a strip this frame placed.
              if(strip_box->last_touched_build_index == ui_state->build_index)
              {
                uishell_placement_annotate_tab_strip(strip_box, panel->address);
                for(U64 i = 0; i < tl->count; i++)
                {
                  RD_TabItem *item = &tl->items[i];
                  uishell_placement_annotate_tab(sig.boxes[i], item->view, dr_string_from_fstrs(ui_build_arena(), &item->title), item->selected);
                }
              }
            }

            //- The "+N" chip lists the tabs that can't be seen; choosing one
            // selects it, which brings it into view.
            UI_Key more_menu_key = ui_key_from_stringf(panel_menu_key, "more");
            if(sig.more_clicked)
            {
              if(ui_ctx_menu_is_open(more_menu_key)) { ui_ctx_menu_close(); }
              else { ui_ctx_menu_open(more_menu_key, sig.more->key, v2f32(0, dim_2f32(sig.more->rect).y)); }
            }
            UI_CtxMenu(more_menu_key) UI_TagF("implicit") UI_PrefWidth(ui_em(22.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
            {
              for(U64 i = 0; i < tl->count; i++)
              {
                if(!lay->unseen[i]) { continue; }
                RD_TabItem *item = &tl->items[i];
                String8 title = dr_string_from_fstrs(scratch.arena, &item->title);
                // Keyed by the View; the title is only shown, so a "##" in it
                // is part of the title, not the start of a key.
                UI_Signal choice = ui_buttonf("###more_%I64x", rd_view_ui_key(item->view).u64[0]);
                choice.box->flags |= UI_BoxFlag_DisableIDString;
                ui_box_equip_display_string(choice.box, title);
                if(ui_clicked(choice))
                {
                  UIShell_RegsScope(.panel = panel->address, .view = item->view, .tab = item->view) { uishell_cmd("focus_tab"); uishell_cmd("focus_panel"); }
                  ui_ctx_menu_close();
                }
              }
            }
            enum { Hit_Press, Hit_Drag, Hit_Menu, Hit_Middle, Hit_Close, Hit_COUNT };
            U64 hits[Hit_COUNT] = {sig.pressed, sig.drag_started, sig.right_clicked, sig.middle_clicked, sig.close_clicked};
            for EachElement(h, hits)
            {
              U64 i = hits[h];
              if(i >= tl->count) { continue; }
              RD_ViewAddress tab = tl->items[i].view;
              UIShell_RegsScope(.panel = panel->address, .view = tab, .tab = tab)
              {
                switch(h)
                {
                  case Hit_Press: { uishell_cmd("focus_tab"); uishell_cmd("focus_panel"); }break;
                  case Hit_Drag: { rd_drag_begin(UIShell_ContextRegSlot_View); }break;
                  case Hit_Menu:
                  {
                    // The panel menu, for this tab's View, without selecting it.
                    ws->panel_menu_view = tab;
                    ui_ctx_menu_open(panel_menu_key, ui_key_zero(), ui_mouse());
                  }break;
                  case Hit_Middle: case Hit_Close: { uishell_cmd("close_tab"); }break;
                }
              }
            }
            // Right-click on empty strip space opens the panel menu for the
            // selected View.
            if(sig.strip_right_clicked)
            {
              ws->panel_menu_view = panel->selected_tab;
              ui_ctx_menu_open(panel_menu_key, ui_key_zero(), ui_mouse());
            }

            // register the title-bar tab strip's interactive extent as custom
            // client area: from the strip's left edge out to the right edge of
            // the last tab (the panel menu's slot registers its own). the empty
            // space between stays a window-drag handle (like a browser tab strip). only the visible workspace (or
            // the direct, non-surface render) owns the real title bar — preview
            // children render the same layout but must NOT register on the OS
            // window, or their (differing) strips would blanket the drag space.
            B32 render_is_title_bar_host = (ws->active_workspace_surface_entry == 0 ||
                                            ws->active_workspace_surface_entry->composite);
            if(register_title_bar_tab_strip && render_is_title_bar_host)
            {
              F32 occupied_x1 = Clamp(tab_bar_rect.x0, sig.content_end, tab_bar_rect.x1);
              Rng2F32 strip_client_rect = r2f32p(tab_bar_rect.x0, tab_bar_rect.y0, occupied_x1, tab_bar_rect.y1);
              wm_window_push_custom_title_bar_client_area(ws->os, strip_client_rect);
              if(lay->more) { wm_window_push_custom_title_bar_client_area(ws->os, lay->more_rect); }
            }
          }
          
          //////////////////////////
          //- The panel menu (#827). A fixed trailing ⋯ fades in while the
          // panel has focus or the pointer is over its header; only its opacity
          // changes, never the strip's layout. One menu: the View's actions,
          // then the panel's, every item a named command. Right-click on a tab
          // opens it for that tab's View without selecting it.
          //
          if(build_panel)
          {
            Rng2F32 actions_rect = chrome_plan->actions_rect;
            B32 has_slot = chrome_plan->presentation != RD_DockPresentation_SectionHeader && actions_rect.x1 > actions_rect.x0;
            if(has_slot)
            {
              if(!arranging)
              {
                F32 inner = floor_f32(dim_2f32(actions_rect).y*0.7f);
                F32 margin_x = Max(0.f, floor_f32((dim_2f32(actions_rect).x - inner)*0.5f));
                F32 margin_y = Max(0.f, floor_f32((dim_2f32(actions_rect).y - inner)*0.5f));
                UI_Rect(actions_rect) UI_Transparency(1.f - actions_shown_t)
                  UI_TextAlignment(UI_TextAlign_Center)
                  UI_TagF(".") UI_TagF("tab") UI_TagF("weak") UI_TagF("implicit")
                  UI_VisualMarginX(margin_x) UI_VisualMarginY(margin_y)
                  UI_CornerRadius(inner*0.5f)
                {
                  actions_box = ui_build_box_from_key(UI_BoxFlag_Clickable|
                                                      UI_BoxFlag_DrawText|
                                                      UI_BoxFlag_DrawBorder|
                                                      UI_BoxFlag_DrawBackground|
                                                      UI_BoxFlag_DrawHotEffects|
                                                      UI_BoxFlag_DrawActiveEffects|
                                                      UI_BoxFlag_DisableTextTrunc,
                                                      ui_key_from_stringf(panel_menu_key, "button"));
                  ui_box_equip_display_string(actions_box, str8_lit("⋯"));
                }
                actions_pressed = ui_pressed(ui_signal_from_box(actions_box));
              }
              B32 render_is_title_bar_host = (ws->active_workspace_surface_entry == 0 ||
                                              ws->active_workspace_surface_entry->composite);
              if(register_title_bar_tab_strip && render_is_title_bar_host)
              {
                wm_window_push_custom_title_bar_client_area(ws->os, actions_rect);
              }
            }
            if(actions_pressed)
            {
              uishell_cmd("focus_panel", .panel = panel->address);
              if(ui_ctx_menu_is_open(panel_menu_key)) { ui_ctx_menu_close(); }
              else
              {
                ws->panel_menu_view = panel->selected_tab;
                ui_ctx_menu_open(panel_menu_key, actions_box->key, v2f32(0, dim_2f32(actions_box->rect).y));
              }
            }
            // `panel_menu`, from a key or Automation, opens it at its ⋯.
            if(ws->panel_menu_requested && rd_panel_address_match(ws->panel_menu_request, panel->address))
            {
              ws->panel_menu_requested = 0;
              ws->panel_menu_view = panel->selected_tab;
              if(!ui_box_is_nil(actions_box)) { ui_ctx_menu_open(panel_menu_key, actions_box->key, v2f32(0, dim_2f32(actions_box->rect).y)); }
              else { ui_ctx_menu_open(panel_menu_key, ui_key_zero(), v2f32(panel_rect.x1 - look.control_h, panel_rect.y0)); }
            }
            RD_ViewAddress menu_view = ws->panel_menu_view;
            B32 view_here = 0;
            for(RD_ViewAddressNode *n = panel->tabs.first; n != 0; n = n->next) { view_here |= rd_view_address_match(n->v, menu_view); }
            if(!view_here) { menu_view = panel->selected_tab; }
            UI_CtxMenu(panel_menu_key) UI_TagF("implicit") UI_PrefWidth(ui_em(28.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
            { rd_panel_menu_items(panel, panel_count, menu_view, !bare, ui_box_is_nil(actions_box) ? ui_key_zero() : actions_box->key); }
          }
          
          //////////////////////////
          //- rjf: accept tab drops
          //
          // Over a bare panel the split sites come first: they are inside it.
          B32 tab_drop_here = !chrome_plan->tabs_for_drop || ui_key_match(ui_drop_hot_key(), catchall_drop_site_key);
          if(tab_drop_is_active && tab_drop_here && rd_drag_drop() && rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View)
          {
            rd_panel_drag_drop(panel->address, Dir2_Invalid, tab_drop_prev);
          }
          
          //////////////////////////
          //- rjf: accept file drops only in the live workspace. Preview
          // layouts overlap live coordinates and must not consume OS input.
          //
          if(!is_preview)
          {
            for(UI_Event *evt = 0; ui_next_event(&evt);)
            {
              if(evt->kind == UI_EventKind_FileDrop && contains_2f32(chrome_plan->content_rect, evt->pos))
              {
                B32 need_drop_completion = 0;
                arena_clear(ws->drop_completion_arena);
                ws->top_drop_completion_task = 0;
                ws->drop_completion_panel = panel->address;
                String8List exe_paths = {0};
                String8List dbg_paths = {0};
                for(String8Node *n = evt->paths.first; n != 0; n = n->next)
                {
                  Temp scratch = scratch_begin(0, 0);
                  String8 path = n->string;
                  String8 ext = str8_skip_last_dot(path);
                  if(str8_match(ext, str8_lit("exe"), StringMatchFlag_CaseInsensitive))
                  {
                    str8_list_push(ws->drop_completion_arena, &exe_paths, str8_copy(ws->drop_completion_arena, path));
                  }
                  else if(str8_match(ext, str8_lit("pdb"), StringMatchFlag_CaseInsensitive) ||
                          str8_match(ext, str8_lit("rdi"), StringMatchFlag_CaseInsensitive))
                  {
                    str8_list_push(ws->drop_completion_arena, &dbg_paths, str8_copy(ws->drop_completion_arena, path));
                  }
                  else
                  {
                    uishell_cmd("open", .file_path = path, .panel = panel->address);
                  }
                  scratch_end(scratch);
                }
                if(dbg_paths.node_count != 0)
                {
                  RD_DropCompletionTask *t = push_array(ws->drop_completion_arena, RD_DropCompletionTask, 1);
                  SLLStackPush(ws->top_drop_completion_task, t);
                  t->dbg = 1;
                  t->paths = dbg_paths;
                }
                if(exe_paths.node_count != 0)
                {
                  RD_DropCompletionTask *t = push_array(ws->drop_completion_arena, RD_DropCompletionTask, 1);
                  SLLStackPush(ws->top_drop_completion_task, t);
                  t->exe = 1;
                  t->paths = exe_paths;
                }
                if(ws->top_drop_completion_task != 0)
                {
                  ui_ctx_menu_open(rd_state->drop_completion_key, ui_key_zero(), evt->pos);
                }
                ui_eat_event(evt);
              }
            }
          }
          // A pill-styled View Dock's section shape, built last so it paints
          // under the panel (siblings paint in reverse order). A
          // sectioned pill rounds only its outer corners and rules off the
          // sections below the first.
          if(build_panel && panel->address.owner.kind == RD_PanelOwnerKind_Dock && rd_state->dock_style != 0)
          {
            Vec4F32 bg = ui_color_from_name(str8_lit("background")), fg = ui_color_from_name(str8_lit("text"));
            F32 radius = floor_f32(ui_top_font_size()*0.7f);
            Rng2F32 shape = panel_rect;
            F32 r00 = radius, r01 = radius, r10 = radius, r11 = radius;
            if(rd_state->dock_style == 2)
            {
              Rng2F32 pct = rd_target_rect_from_panel_node(r2f32p(0, 0, 1, 1), panel_tree.root, panel);
              if(pct.y0 > 0.001f) { r00 = r10 = 0; }
              if(pct.y1 < 0.999f) { r01 = r11 = 0; }
              if(pct.x0 > 0.001f) { r00 = r01 = 0; }
              if(pct.x1 < 0.999f) { r10 = r11 = 0; }
            }
            UI_Rect(shape) UI_BackgroundColor(mix_4f32(bg, fg, 0.07f)) UI_CornerRadius00(r00) UI_CornerRadius01(r01) UI_CornerRadius10(r10) UI_CornerRadius11(r11)
            { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
            if(rd_state->dock_style == 2 && r00 == 0 && r10 == 0)
            {
              UI_Rect(r2f32p(shape.x0, shape.y0, shape.x1, shape.y0 + 1.f)) UI_BackgroundColor(mix_4f32(bg, fg, 0.2f))
              { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
            }
          }
          // On a ground, the panel's own surface, under all it holds.
          if(build_panel && (on_ground || (in_sidebar ? cards : panel_fill != 0)))
          {
            UI_Rect(chrome_plan->card_rect) UI_BackgroundColor(panel_body_bg)
            { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
          }
        }
      }
      // The ground under the panels, for a workspace drawn anywhere: its theme
      // may not be the window's.
      if(on_ground)
      {
        uishell_ground_edge_ui(&look, content_rect, panel_inset_px, in_sidebar, tabs_in_title_bar);
        UI_Rect(content_rect) UI_BackgroundColor(look.ground) UI_FillScope(ground_fill) { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
      }
    }
    
    ws->window_layout_reset = 0;
    
}

//- View Docks (CONTEXT.md, "View Dock")
//
// The dock is a column at the right of its host's View: a share of it
// (`dock_width`), or nothing while collapsed (`dock_collapsed`; a dock no
// View is in starts so); both are the host's Presentation State. Its panels
// are the panel area's, as the workspace's and the sidebar's are, so its
// Views drag out to the workspace and back like any tab, and anywhere else in
// the column, or a collapsed dock's edge of the View, takes a dropped View as
// a new section. Its panel builds it right after the panel's own box, under
// the same parent, in window coordinates: so it renders into whatever surface
// the workspace does (the overview's tile), reads next to its View, and stays
// out of the View's drag preview, which is the View's container alone.

// Whether `view` has a View Dock: an entity's View with Facets keeps one
// whichever Facet shows, and a conversation has one.
internal B32
rd_view_has_dock(RD_ViewAddress view)
{
  return rd_view_setting_from_view(view, str8_lit("facets")).size != 0 || uishell_rt_view_is_conversation(view);
}

// The View whose dock a command on `view` is for: itself, or for a View in a
// dock that dock's host. Nil when there is none.
internal RD_ViewAddress
rd_view_dock_host(RD_ViewAddress view)
{
  if(rd_view_address_is_nil(view) || rd_view_has_dock(view)) { return view; }
  RD_PanelOwner owner = rd_panel_from_view(view).owner;
  return owner.kind == RD_PanelOwnerKind_Dock ? rd_dock_host_from_owner_id(owner) : rd_nil_view_address;
}

internal B32
rd_view_dock_has_views(RD_PanelOwner owner)
{
  RD_ArrangementPanel *root = rd_arrangement_live(owner)->root;
  for(RD_ArrangementPanel *p = root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(root, p))
  { if(p->tab_count != 0) { return 1; } }
  return 0;
}

internal B32
rd_view_dock_collapsed(RD_ViewAddress host)
{
  String8 setting = rd_view_setting_from_view(host, str8_lit("dock_collapsed"));
  return setting.size ? str8_match(setting, str8_lit("1"), 0) : !rd_view_dock_has_views(rd_dock_owner_from_view(host));
}

internal void
rd_view_dock_set_collapsed(RD_ViewAddress host, B32 collapsed)
{
  rd_view_setting_set(host, str8_lit("dock_collapsed"), collapsed ? str8_lit("1") : str8_lit("0"));
}

// The names of the Facets `host`'s entity has, when it has several.
internal String8List
rd_view_facets(Arena *arena, RD_ViewAddress host)
{
  String8List names = str8_split(arena, rd_view_setting_from_view(host, str8_lit("facets")), (U8 *)" ", 1, 0);
  if(names.node_count <= 1) { MemoryZeroStruct(&names); }
  return names;
}

internal F32
rd_view_dock_share(RD_ViewAddress host)
{
  F32 share = (F32)f64_from_str8(rd_view_setting_from_view(host, str8_lit("dock_width")));
  return share > 0 && share < 1 ? share : 0.3f;
}

// The widths an open dock can have in a View `width` wide. Its host keeps 20
// ems, unless that leaves the dock less than its 14.
internal Rng1F32
rd_view_dock_width_range(F32 width)
{
  F32 em = rd_font_size();
  return r1f32(em*14, Max(em*14, width - em*20));
}

// The width an open dock takes of a View `width` wide, or 0 where there is no
// room for one.
internal F32
rd_view_dock_open_width(F32 width, F32 share)
{
  Rng1F32 range = rd_view_dock_width_range(width);
  return width < rd_font_size()*24 ? 0 : floor_f32(Clamp(range.min, share*width, range.max));
}

internal B32
rd_view_dock_fits(RD_ViewAddress host, F32 width)
{
  return rd_view_has_dock(host) && rd_view_dock_open_width(width, rd_view_dock_share(host)) > 0;
}

internal F32
rd_view_dock_width(RD_ViewAddress host, F32 width, F32 share)
{
  return rd_view_dock_collapsed(host) ? 0 : rd_view_dock_open_width(width, share);
}

// How docks draw their panels (rd_state->dock_style): 0 tab strips with the
// workspace's borders, 1 a pill per section, 2 one sectioned pill.
internal U32
rd_view_dock_style(void)
{
  String8 style = rd_setting_from_name(str8_lit("view_dock_style"));
  return str8_match(style, str8_lit("tabs"), 0) ? 0 : str8_match(style, str8_lit("pills"), 0) ? 1 : 2;
}

// A dragged View dropped over `site` goes into dock `owner`: into its panel
// while that is its only one and empty, else into a new panel below its last.
// Returns whether it was dropped.
internal B32
rd_view_dock_drop_site(RD_PanelOwner owner, Rng2F32 site, Rng2F32 preview)
{
  if(!rd_drag_is_active() || rd_state->drag_drop_regs_slot != UIShell_ContextRegSlot_View || !contains_2f32(site, ui_mouse())) { return 0; }
  RD_Arrangement *a = rd_arrangement_live(owner);
  RD_ArrangementPanel *last = &rd_nil_arrangement_panel;
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p)) { if(p->child_count == 0) { last = p; } }
  RD_ViewAddress view = rd_state->drag_drop_regs->view;
  RD_PanelAddress destination = rd_panel_address(owner, last->id);
  if(last == &rd_nil_arrangement_panel || rd_arrangement_panel_from_view(a, view) != &rd_nil_arrangement_panel ||
     !rd_panel_drag_target(view, destination, dim_2f32(preview).x)) { return 0; }
  B32 dropped = 0;
  UI_Rect(site)
  {
    UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DropSite, ui_key_from_stringf(rd_panel_ui_key(destination), "view_dock_drop_site"));
    ui_signal_from_box(box);
    if(ui_key_match(box->key, ui_drop_hot_key()))
    {
      rd_drop_preview(preview);
      if(rd_drag_drop())
      {
        B32 empty = a->root->first == &rd_nil_arrangement_panel && last->tab_count == 0;
        rd_panel_drag_drop(destination, empty ? Dir2_Invalid : Dir2_Down, rd_nil_view_address);
        dropped = 1;
      }
    }
  }
  return dropped;
}

// A dock no View is in has one empty panel, for drops.
internal void
rd_view_dock_ensure_panel(RD_PanelOwner owner)
{
  if(rd_arrangement_live(owner)->root != &rd_nil_arrangement_panel) { return; }
  Temp scratch = scratch_begin(0, 0);
  RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, owner);
  rd_dock_restore_leaf(a);
  rd_arrangement_set(a);
  scratch_end(scratch);
}

// While a View is dragged, the right edge of `rect`, where `host` is shown,
// takes it into `host`'s collapsed dock, and opens the dock with it.
internal void
rd_view_dock_edge_drop_ui(RD_ViewAddress host, Rng2F32 rect)
{
  if(!rd_drag_is_active() || rd_state->drag_drop_regs_slot != UIShell_ContextRegSlot_View || !rd_view_dock_collapsed(host)) { return; }
  F32 width = rd_view_dock_open_width(dim_2f32(rect).x, rd_view_dock_share(host));
  Rng2F32 edge = r2f32p(rect.x1 - uishell_look().control_h, rect.y0, rect.x1, rect.y1);
  if(width <= 0 || !contains_2f32(edge, ui_mouse())) { return; }
  RD_PanelOwner owner = rd_dock_owner_from_view(host);
  rd_dock_host_node(owner);
  rd_view_dock_ensure_panel(owner);
  if(rd_view_dock_drop_site(owner, edge, r2f32p(rect.x1 - width, rect.y0, rect.x1, rect.y1))) { rd_view_dock_set_collapsed(host, 0); }
}

internal UI_Key
rd_view_dock_key(RD_PanelOwner owner)
{
  return ui_key_from_stringf(ui_key_zero(), "view_dock_%I64x_%I64x", *(U64 *)owner.id.v, *(U64 *)(owner.id.v+8));
}

// Moves the seam of `host`'s dock to the pointer while it is dragged, before
// the View, `width` wide, and its dock are laid out. While arranging, the drag
// is only shown until it is let go.
internal void
rd_view_dock_seam_drag(RD_ViewAddress host, F32 width)
{
  UI_Key seam = ui_key_from_stringf(rd_view_dock_key(rd_dock_owner_from_view(host)), "seam");
  if(width <= 0 || !ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], seam)) { return; }
  Temp scratch = scratch_begin(0, 0);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(uishell_regs()->window));
  Rng1F32 range = rd_view_dock_width_range(width);
  F32 share = Clamp(range.min, *ui_get_drag_struct(F32) - ui_drag_delta().x, range.max)/width;
  if(!ws->arrange_state.arranging) { rd_view_setting_set(host, str8_lit("dock_width"), push_str8f(scratch.arena, "%f", share)); }
  else if(ui_drag_delta().x != 0)
  {
    rd_state->dock_seam_drag.active = 1;
    rd_state->dock_seam_drag.host = host;
    rd_state->dock_seam_drag.share = share;
  }
  scratch_end(scratch);
}

// Builds `host`'s open dock at the right of `shown`. Its Views are laid out
// as for `laid_out`, which differs only while arranging.
internal void
rd_view_dock_ui(RD_ViewAddress host, Rng2F32 laid_out, Rng2F32 shown)
{
  F32 em = ui_top_font_size();
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  if(rd_view_address_is_nil(host) || ws == &rd_nil_window_state) { return; }
  B32 arranging = ws->arrange_state.arranging;
  B32 seam_dragged = rd_state->dock_seam_drag.active && rd_view_address_match(rd_state->dock_seam_drag.host, host);
  F32 share = rd_view_dock_share(host);
  Vec2F32 dim = dim_2f32(shown);
  F32 width = rd_view_dock_width(host, dim.x, seam_dragged ? rd_state->dock_seam_drag.share : share);
  if(width <= 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner owner = rd_dock_owner_from_view(host);
  F32 strip = ceil_f32(em*1.8f);
  Rng2F32 column = r2f32p(shown.x1 - width, shown.y0, shown.x1, shown.y1);
  RD_DockHostNode *node = rd_dock_host_node(owner);
  if(node) { node->rect = column; }
  UI_Key key = rd_view_dock_key(owner);
  UIShell_RegsScope(.view = rd_nil_view_address, .tab = rd_nil_view_address)
  {
    // The toggle, at the column's foot.
    UI_Rect(r2f32p(column.x0, column.y1 - strip, column.x0 + strip, column.y1))
      RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center) UI_FontSize(em*0.75f) UI_TagF("weak")
    {
      UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects,
                                              "%S###view_dock_toggle_%I64x", rd_icon_kind_text_table[RD_IconKind_RightCaret], key.u64[0]);
      if(ui_clicked(ui_signal_from_box(box))) { uishell_cmd("toggle_dock", .view = host); }
    }
    // The host's Facets, when its entity has several, beside it. The one
    // shown is marked.
    String8 facet = rd_view_setting_from_view(host, str8_lit("facet"));
    String8List names = rd_view_facets(scratch.arena, host);
    U64 index = 1;
    for(String8Node *n = names.first; n != 0; n = n->next, index += 1)
    {
      Rng2F32 at = r2f32p(column.x0 + strip*index, column.y1 - strip, column.x0 + strip*(index+1), column.y1);
      B32 current = str8_match(n->string, facet, 0);
      RD_IconKind icon = str8_match(n->string, str8_lit("terminal"), 0) ? RD_IconKind_Machine :
                         str8_match(n->string, str8_lit("conversation"), 0) ? RD_IconKind_Conversation :
                         str8_match(n->string, str8_lit("page"), 0) ? RD_IconKind_Window : RD_IconKind_Dot;
      UI_Signal sig = {0};
      // The one shown sits on an accent wash; a border alone is too faint
      // to find.
      Vec4F32 wash = rd_accent_color();
      wash.w *= 0.3f;
      F32 inset = floor_f32(strip*0.12f);
      UI_Rect(pad_2f32(at, -inset)) RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center) UI_FontSize(em*0.8f)
        UI_TagF(current ? "" : "weak") UI_BackgroundColor(wash) UI_CornerRadius(floor_f32(strip*0.2f))
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                                (current ? UI_BoxFlag_DrawBackground : 0),
                                                "%S###view_dock_facet_%I64x_%S", rd_icon_kind_text_table[icon], key.u64[0], n->string);
        sig = ui_signal_from_box(box);
      }
      if(ui_hovering(sig)) UI_Tooltip { ui_label(n->string); }
      if(ui_clicked(sig) && !current) { uishell_store_switch_facet(rd_cfg_from_view(host), n->string); }
    }
    // The seam: drag to resize; a double-click gives the default share back.
    F32 hit = Max(2.f, floor_f32(em*0.25f));
    Rng2F32 seam_rect = r2f32p(column.x0 - hit, column.y0, column.x0 + hit, column.y1 - strip);
    UI_Rect(seam_rect)
    {
      ui_set_next_hover_cursor(WM_Cursor_LeftRight);
      UI_Box *seam = ui_build_box_from_key(UI_BoxFlag_Clickable, ui_key_from_stringf(key, "seam"));
      UI_Signal sig = ui_signal_from_box(seam);
      rd_boundary_highlight(sig, Axis2_X, seam_rect);
      if(ui_double_clicked(sig)) { ui_kill_action(); rd_view_setting_clear(host, str8_lit("dock_width")); }
      else if(ui_pressed(sig)) { ui_store_drag_struct(&width); }
      else if(seam_dragged && !ui_dragging(sig))
      {
        rd_view_setting_set(host, str8_lit("dock_width"), push_str8f(scratch.arena, "%f", rd_state->dock_seam_drag.share));
        rd_state->dock_seam_drag.active = 0;
        rd_request_frame();
      }
    }
    rd_view_dock_ensure_panel(owner);
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_dock(scratch.arena, owner);
    Rng2F32 panels = r2f32p(column.x0, column.y0, column.x1, column.y1 - strip);
    if(arranging)
    {
      F32 laid_out_width = rd_view_dock_width(host, dim_2f32(laid_out).x, share);
      mount.laid_out = r2f32p(laid_out.x1 - laid_out_width, laid_out.y0, laid_out.x1, laid_out.y1 - strip);
    }
    rd_state->dock_style = rd_view_dock_style();
    if(mount.panel_tree.root != &rd_nil_panel_node)
    { rd_panel_area_ui(scratch, panels, panels, ws, &mount, wm_window_facts(ws->os)->focused, 0, 0, 0, 0); }
    rd_state->dock_style = 0;
    Rng2F32 preview = panels;
    if(rd_view_dock_has_views(owner)) { preview.y0 = panels.y1 - dim_2f32(panels).y*0.3f; }
    rd_view_dock_drop_site(owner, panels, preview);
  }
  scratch_end(scratch);
}

internal void
uishell_control_surface_ui(Rng2F32 rect, UIShell_ControlledSplit *split)
{
  if(dim_2f32(rect).x <= 0 || dim_2f32(rect).y <= 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  uishell_sidebar_dock_layout(split);
  UIShell_WorkspaceMount mount = uishell_workspace_mount_from_sidebar(scratch.arena, split->owner_cfg);
  // The sidebar's sections' renders leave the stores' syncs for the end, so
  // the arrangement laid out is the one drawn.
  uishell_sidebar_store_frame_begin();
  // Sizing reads the weights too.
  rd_boundary_resize_show(scratch.arena, &mount);
  RD_WindowState *ws = rd_window_state_from_cfg__existing(split->owner_cfg);
  U32 style = uishell_sidebar_style();
  B32 cards = style == WHEELHOUSE_SIDEBAR_CARDS, floating = style == WHEELHOUSE_SIDEBAR_FLOATING;
  F32 gap = rd_panel_inset_px(ui_top_font_size());
  Rng2F32 whole = rect;
  if(floating) { rect = pad_2f32(rect, -gap); }
  UIShell_Look look = uishell_look();
  UI_Fill *fill = uishell_part_fill(&look, WHEELHOUSE_PART_SIDEBAR, look.background, rect);
  ui_push_fill(fill);
  ws->sidebar->rect = rect;
  F32 footer_height = Min(dim_2f32(rect).y, uishell_sidebar_footer_height(ws, dim_2f32(rect)));
  Rng2F32 panels_rect = rect;
  panels_rect.y1 -= footer_height;
  ws->sidebar->pin_before = 0;
  if(mount.arrangement->root != &rd_nil_arrangement_panel)
  {
    if(ws->sidebar->drag_card && mount.panel_tree.root != &rd_nil_panel_node)
    {
      for(RD_PanelNode *p = mount.panel_tree.root->first; p != &rd_nil_panel_node; p = p->next)
      {
        Rng2F32 target = rd_target_rect_from_panel_node(panels_rect, mount.panel_tree.root, p);
        if(ui_mouse().y < center_2f32(target).y) { ws->sidebar->pin_before = p->address.id; break; }
      }
    }
    uishell_sidebar_size_panels(split, &mount, panels_rect);
    if(uishell_footer_arranging(ws) && mount.panel_tree.root != &rd_nil_panel_node)
    {
      for(RD_PanelNode *p = mount.panel_tree.root->first; p != &rd_nil_panel_node; p = p->next)
      {
        Rng2F32 section = pad_2f32(rd_target_rect_from_panel_node(panels_rect, mount.panel_tree.root, p), -look.space_xs);
        if(dim_2f32(section).y > look.line) { uishell_dashed_edge(&look, section); }
      }
    }
    rd_panel_area_ui(scratch, panels_rect, rect, ws, &mount, wm_window_facts(ws->os)->focused, 0, 0, 0, 0);
  }
  Rng2F32 footer_rect = r2f32p(rect.x0, rect.y1 - footer_height, rect.x1, rect.y1);
  if(cards) { footer_rect = r2f32p(rect.x0 + gap, footer_rect.y0, rect.x1 - gap, rect.y1 - gap); }
  uishell_sidebar_footer_ui(footer_rect, split);
  // These are control-surface edges, not outer workspace edges. The panel
  // resolver omits its boundary; the control host owns the top and resize seam.
  F32 border = floor_f32(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_border_px")), 4.f));
  if(border >= 1.f && style == WHEELHOUSE_SIDEBAR_FLAT)
  {
    // The footer has a section's line over it, except while arranging, when it
    // has an outline of its own.
    Rng2F32 edges[] = {
      rd_panel_frame_segment_rect(Axis2_Y, Side_Min, rect.y0, r1f32(rect.x0, rect.x1), border),
      rd_panel_frame_segment_rect(Axis2_X, Side_Max, rect.x1, r1f32(rect.y0, rect.y1), border),
      rd_panel_frame_segment_rect(Axis2_Y, Side_Min, rect.y1 - footer_height, r1f32(rect.x0, rect.x1), border),
    };
    for(U64 i = 0; i < ArrayCount(edges) - !!uishell_footer_arranging(ws); i++)
    {
      ui_set_next_background_color(ui_color_from_name(str8_lit("border")));
      UI_Rect(edges[i]) { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
    }
  }
  // What it is all on, built last to be drawn first. The ground is under cards.
  if(uishell_sidebar_has_base())
  {
    UI_BoxFlags flags = UI_BoxFlag_DrawBackground|(floating ? UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow : 0);
    // Else it reaches the window's edges, and under what stands beside it.
    Rng2F32 window_rect = wm_window_facts(ws->os)->client_rect;
    F32 beside = dim_2f32(uishell_tool_strip_rect(split, whole)).x > 0 ? 4.f : 0.f;
    Rng2F32 base = cards ? footer_rect : floating ? rect : r2f32p(window_rect.x0 - 4.f, whole.y0 - 4.f, whole.x1 + beside, window_rect.y1 + 4.f);
    UI_Rect(base) UI_CornerRadius(cards || floating ? look.radius_panel : 0) UI_BackgroundColor(look.background)
    {
      ui_set_next_border_color(look.edge);
      ui_build_box_from_key(flags, ui_key_zero());
    }
  }
  ui_pop_fill();
  uishell_sidebar_store_frame_end(ws);
  scratch_end(scratch);
}

////////////////////////////////
//~ rjf: Chrome Placement (ADR-0006)
//
// Measured placement resolution: shell controls (Chrome Elements) compete for a
// chrome host's width. Each starts at its placement chain's first niche; when a
// host overflows, its lowest-priority element advances down its chain to the
// next niche — another (roomier) host, or Hidden — replacing the hardcoded
// 60em/80em title-bar gates. Widths are measured analytically before the build,
// because in this immediate-mode UI layout runs after the build, so which-niche
// (which parent to build an element under) must be decided up front (ADR-0006).
//
// Only the title bar is a constrained host today; the sidebar action row is the
// roomy fallback (treated as effectively unbounded) and Hidden absorbs the rest.
// When a second constrained host appears, give it a real budget here.

internal RD_ChromeNiche
rd_chrome_niche_host_is_title_bar(RD_ChromeNiche niche)
{
  return (niche == RD_ChromeNiche_TitleBarLeading ||
          niche == RD_ChromeNiche_TitleBarTrailing);
}

internal void
rd_chrome_resolve(RD_ChromeElement *elements, U64 count, F32 title_bar_budget_px, RD_ChromeNiche *niche_out)
{
  // rjf: every element starts at the head of its chain
  U64 chain_pos[RD_ChromeElementKind_COUNT] = {0};
  for(U64 idx = 0; idx < count; idx += 1)
  {
    chain_pos[idx] = 0;
    niche_out[elements[idx].kind] = (elements[idx].chain_count > 0 ? elements[idx].chain[0] : RD_ChromeNiche_Hidden);
  }

  // rjf: while the title bar (the only bounded host) overflows, advance its
  // lowest-priority *advanceable* element down its chain. an element whose chain
  // terminates in a representation (no further link) is never a victim, so it
  // stays in its terminal niche (clipped if it must) rather than vanishing —
  // this is how a must-always-be-reachable control (the sidebar re-open button)
  // is kept on screen. terminates: every advance is monotonic & only taken when
  // a next link exists; the loop breaks when nothing advanceable remains.
  for(;;)
  {
    F32 title_bar_used = 0;
    U64 victim = max_U64;
    S32 victim_priority = 0;
    for(U64 idx = 0; idx < count; idx += 1)
    {
      if(rd_chrome_niche_host_is_title_bar(niche_out[elements[idx].kind]))
      {
        title_bar_used += elements[idx].width_px;
        B32 can_advance = (chain_pos[idx] + 1 < elements[idx].chain_count);
        if(can_advance && (victim == max_U64 || elements[idx].priority < victim_priority))
        {
          victim = idx;
          victim_priority = elements[idx].priority;
        }
      }
    }
    if(title_bar_used <= title_bar_budget_px || victim == max_U64) { break; }
    chain_pos[victim] += 1;
    niche_out[elements[victim].kind] = elements[victim].chain[chain_pos[victim]];
  }
}

// element build callbacks: each emits its control under the current UI parent,
// so the same element can be built in whichever niche resolution chose for it
// (a title-bar niche, or the sidebar action row).

internal UI_Signal
rd_chrome_build_new_workspace(CFG_Node *owner_cfg)
{
  UI_Signal sig = rd_icon_button(RD_IconKind_Add, 0, str8_lit("###new_workspace"));
  if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(str8_lit("New…"));
  }
  if(ui_clicked(sig))
  {
    uishell_cmd("new", .window = owner_cfg->id);
  }
  return sig;
}

internal UI_Signal
rd_chrome_build_overview_toggle(RD_WindowState *ws)
{
  UI_Signal sig = {0};
  UI_TagF(ws != &rd_nil_window_state && ws->workspace_zoom_open ? "" : "weak")
  {
    sig = rd_icon_button(RD_IconKind_Grid, 0, str8_lit("###workspace_zoom_toggle"));
    if(ui_clicked(sig) && ws != &rd_nil_window_state)
    {
      ws->workspace_zoom_open ^= 1;
    }
  }
  if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(str8_lit("Workspace Overview"));
  }
  return sig;
}

// A separated plug/socket distinguishes workspace detachment from window close.
// 12 units wide so it fits the sidebar's 1.2em status slot.
internal UI_BOX_CUSTOM_DRAW(rd_workspace_detach_icon_draw)
{
  F32 unit = Max(1.f, floor_f32(box->font_size/12.f));
  Vec2F32 origin = v2f32(floor_f32((box->rect.x0+box->rect.x1-12.f*unit)*0.5f),
                         floor_f32((box->rect.y0+box->rect.y1-12.f*unit)*0.5f));
  String8 color_tags[] = {str8_lit("weak"), str8_lit("text")};
  Vec4F32 color = ui_color_from_tags_key_extras(box->tags_key, (String8Array){color_tags, ArrayCount(color_tags)});
  Rng2F32 parts[] = {
    r2f32p(0, 2, 4, 10), r2f32p(4, 3, 7, 4), r2f32p(4, 8, 7, 9),
    r2f32p(9, 2, 10, 10), r2f32p(10, 2, 12, 3), r2f32p(10, 9, 12, 10),
  };
  for(U64 i = 0; i < ArrayCount(parts); i++)
  {
    Rng2F32 r = parts[i];
    dr_rect(r2f32p(origin.x+r.x0*unit, origin.y+r.y0*unit,
                  origin.x+r.x1*unit, origin.y+r.y1*unit), color, 0, 0, 0);
  }
}

// The window with its sidebar at the left, filled while the sidebar is shown.
internal UI_BOX_CUSTOM_DRAW(rd_sidebar_icon_draw)
{
  F32 unit = Max(1.f, floor_f32(box->font_size/12.f));
  Vec2F32 origin = v2f32(floor_f32((box->rect.x0+box->rect.x1-12.f*unit)*0.5f),
                         floor_f32((box->rect.y0+box->rect.y1-10.f*unit)*0.5f));
  String8 color_tags[] = {str8_lit("weak"), str8_lit("text")};
  Vec4F32 color = ui_color_from_tags_key_extras(box->tags_key, (String8Array){color_tags, ArrayCount(color_tags)});
  B32 collapsed = user_data != 0;
  Rng2F32 parts[] = {
    r2f32p(0, 0, 12, 1), r2f32p(0, 9, 12, 10), r2f32p(0, 1, 1, 9), r2f32p(11, 1, 12, 9),
    collapsed ? r2f32p(4, 1, 5, 9) : r2f32p(1, 1, 5, 9),
  };
  for EachElement(i, parts)
  {
    Rng2F32 r = parts[i];
    dr_rect(r2f32p(origin.x+r.x0*unit, origin.y+r.y0*unit, origin.x+r.x1*unit, origin.y+r.y1*unit), color, 0, 0, 0);
  }
}

// `parts`, outermost first, as one line no wider than `width` if that can be:
// the parts between the first and the last shorten first, then the first, and
// then parts go from the front. The last is whole; what still has no room for
// it cuts its end.
internal String8
rd_path_fit(Arena *arena, FNT_Tag font, F32 size, String8Array parts, F32 width)
{
  String8 sep = str8_lit("  ›  "), cut = str8_lit("…");
  if(parts.count == 0) { return str8_zero(); }
  Temp scratch = scratch_begin(&arena, 1);
  F32 sep_w = fnt_dim_from_tag_size_string(font, size, 0, 0, sep).x, cut_w = fnt_dim_from_tag_size_string(font, size, 0, 0, cut).x;
  F32 *w = push_array(scratch.arena, F32, parts.count);
  F32 total = sep_w*(parts.count-1);
  for EachIndex(i, parts.count) { w[i] = fnt_dim_from_tag_size_string(font, size, 0, 0, parts.v[i]).x; total += w[i]; }
  // Each round takes from a range of parts, down to a mark that they go on.
  U64 last = parts.count-1;
  Rng1U64 rounds[] = {r1u64(1, Max(1, last)), r1u64(0, Min(1, last))};
  F32 *allowed = push_array(scratch.arena, F32, parts.count);
  for EachIndex(i, parts.count) { allowed[i] = w[i]; }
  for EachElement(r, rounds)
  {
    F32 rest = total;
    for(U64 i = rounds[r].min; i < rounds[r].max; i += 1) { rest -= w[i]; }
    F32 room = width - rest;
    if(total <= width || rounds[r].max <= rounds[r].min) { continue; }
    // The widest give first: what the narrow ones leave is shared again.
    U64 left = rounds[r].max - rounds[r].min;
    F32 share = room/left;
    for(B32 again = 1; again && left > 0;)
    {
      again = 0;
      F32 free_w = room;
      U64 wide = 0;
      for(U64 i = rounds[r].min; i < rounds[r].max; i += 1) { if(w[i] <= share) { free_w -= w[i]; } else { wide += 1; } }
      F32 next = wide ? free_w/wide : share;
      if(next > share+0.5f) { share = next; again = 1; }
    }
    total = rest;
    for(U64 i = rounds[r].min; i < rounds[r].max; i += 1)
    {
      allowed[i] = Min(w[i], Max(share, Min(w[i], cut_w)));
      total += allowed[i];
    }
  }
  U64 first = 0;
  for(; first < last && total > width; first += 1) { total -= allowed[first] + sep_w; }
  String8List strs = {0};
  for(U64 i = first; i < parts.count; i += 1)
  {
    String8 part = parts.v[i];
    if(i != last && allowed[i] < w[i])
    {
      U64 keep = fnt_char_pos_from_tag_size_string_p(font, size, 0, 0, part, Max(0, allowed[i] - cut_w));
      for(;keep > 0 && (fnt_dim_from_tag_size_string(font, size, 0, 0, str8_prefix(part, keep)).x > allowed[i] - cut_w ||
                        (keep < part.size && (part.str[keep] & 0xC0) == 0x80)); keep -= 1) {}
      part = push_str8f(scratch.arena, "%S%S", str8_skip_chop_whitespace(str8_prefix(part, keep)), cut);
    }
    if(i != first) { str8_list_push(scratch.arena, &strs, sep); }
    str8_list_push(scratch.arena, &strs, part);
  }
  String8 result = str8_list_join(arena, &strs, 0);
  scratch_end(scratch);
  return result;
}

// The workspace whose name the title bar is editing in place (0: none).
global CFG_ID rd_workspace_path_renaming;

// The selected workspace's path; double-clicking it renames the workspace
// in place, as Workspace Settings does (a convoy's, through convoy rename).
internal UI_Signal
rd_chrome_build_workspace_path(CFG_Node *owner_cfg, F32 width_px)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, owner_cfg);
  UIShell_MaterializedWorkspace *workspace = split.inventory.selected;
  RD_WindowState *ws = rd_window_state_from_cfg(owner_cfg);
  UIShell_SidebarState *sidebar = uishell_sidebar_init(ws);
  if(sidebar->core)
  {
    uishell_sidebar_observe(sidebar, &split);
    uishell_sidebar_refresh(sidebar);
  }
  String8Array parts = {0};
  if(workspace) { parts = uishell_sidebar_workspace_path_parts(scratch.arena, sidebar, workspace->id, workspace->display_name); }
  else { parts.v = push_array(scratch.arena, String8, 1); parts.v[parts.count++] = str8_lit("Workspace"); }
  if(rd_state->frame_replay.title_path.count) { parts = rd_state->frame_replay.title_path; }
  // The box is as wide as what it says, so the rest of the bar moves the window.
  FNT_Tag font = rd_font_from_slot(RD_FontSlot_Main);
  F32 padding = 8.f, font_size = ui_top_font_size();
  String8 path = rd_path_fit(scratch.arena, font, font_size, parts, inf32());
  String8 display = rd_path_fit(scratch.arena, font, font_size, parts, width_px - 2*padding);
  B32 shortened = !str8_match(path, display, 0);
  F32 display_w = ceil_f32(fnt_dim_from_tag_size_string(font, font_size, 0, 0, display).x) + 2*padding;
  shortened |= display_w > width_px;
  ui_set_next_pref_width(ui_px(Min(width_px, rd_workspace_path_renaming ? Max(display_w, font_size*20.f) : display_w), 1.f));
  UI_Signal sig = {0};
  // The sidebar's name field: one at a time, so a sidebar rename ends this.
  B32 renaming = workspace && sidebar->core && rd_workspace_path_renaming == workspace->id &&
    !sidebar->rename_node && !sidebar->make_key;
  if(renaming)
  {
    U32 outcome = 0;
    UI_HeightFill UI_TextPadding(padding)
    { sig = uishell_sidebar_name_field(sidebar, str8_lit("###workspace_path_rename"), &outcome); }
    String8 typed = str8_skip_chop_whitespace(str8(sidebar->rename_text, sidebar->rename_size));
    if(outcome == 1 && typed.size && !str8_match(typed, workspace->display_name, 0))
    { uishell_store_send_name(sidebar, cfg_node_from_id(workspace->id), str8_lit("label"), typed, 0, 0, 0); }
    if(outcome) { rd_workspace_path_renaming = 0; }
  }
  else UI_TagF("weak") UI_HeightFill UI_TextPadding(padding) UI_TextAlignment(UI_TextAlign_Left)
  {
    rd_workspace_path_renaming = 0;
    UI_Box *box = ui_build_box_from_string(UI_BoxFlag_DrawText|UI_BoxFlag_DisableTruncatedHover|UI_BoxFlag_Clickable,
      push_str8f(scratch.arena, "%S###workspace_path", display));
    sig = ui_signal_from_box(box);
  }
  if(!renaming && workspace && sidebar->core && ui_double_clicked(sig))
  {
    String8 name = workspace->display_name;
    sidebar->rename_size = Min(name.size, sizeof(sidebar->rename_text));
    MemoryCopy(sidebar->rename_text, name.str, sidebar->rename_size);
    sidebar->rename_mark = txt_pt(1, 1);
    sidebar->rename_cursor = txt_pt(1, 1 + sidebar->rename_size);
    sidebar->rename_focus = 1;
    sidebar->rename_node = 0;
    sidebar->make_key = 0;
    rd_workspace_path_renaming = workspace->id;
    rd_request_frame();
  }
  if(!renaming && ui_pointed_at(sig.box) && workspace) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    if(shortened) { ui_label(path); }
    UI_TagF("weak") ui_label(str8_lit("Double-click to rename"));
  }
  scratch_end(scratch);
  return sig;
}

internal UI_Signal
rd_chrome_build_reveal_workspace(CFG_Node *owner_cfg)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_ControlledSplit split = uishell_root_controlled_split_from_window(scratch.arena, owner_cfg);
  UIShell_MaterializedWorkspace *workspace = split.inventory.selected;
  B32 enabled = workspace != 0;
  UI_Signal sig = {0};
  UI_TagF(enabled ? "" : "weak")
  {
    sig = rd_icon_button(RD_IconKind_Target, 0, str8_lit("###toolbar_reveal_workspace"));
  }
  if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_labelf("Reveal workspace in sidebar: %S", workspace ? workspace->display_name : str8_lit("None"));
  }
  if(enabled && ui_clicked(sig))
  {
    RD_WindowState *ws = rd_window_state_from_cfg(owner_cfg);
    UIShell_SidebarState *sidebar = uishell_sidebar_init(ws);
    sidebar->reveal_workspace_id = workspace->id;
    CFG_Node *collapsed = cfg_node_child_from_string(owner_cfg, str8_lit("control_split_collapsed"));
    if(collapsed != &cfg_nil_node) { cfg_node_release(rd_state->cfg, collapsed); }
    ws->workspace_zoom_open = 0;
    rd_request_frame();
  }
  scratch_end(scratch);
  return sig;
}

// Arrange mode's button. The overview has nothing to arrange.
internal UI_Signal
rd_chrome_build_arrange(RD_WindowState *ws)
{
  B32 enabled = !ws->workspace_zoom_open;
  UI_Signal sig = {0};
  UI_TagF(ws->arrange_state.arranging ? "" : "weak") UI_Transparency(enabled ? 0.f : 0.5f)
  {
    sig = rd_icon_button(uishell_app_cmd_info_from_string(str8_lit("toggle_arrange")).icon_kind, 0, str8_lit("###toolbar_arrange"));
  }
  if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(!enabled ? str8_lit("The overview has nothing to arrange") : ws->arrange_state.arranging ? str8_lit("Done arranging") : rd_display_from_code_name(str8_lit("toggle_arrange")));
  }
  if(enabled && ui_clicked(sig)) { uishell_cmd("toggle_arrange", .window = ws->cfg_id); }
  return sig;
}

internal F32
rd_app_menu_width(RD_AppMenuSpec *spec)
{
  FNT_Tag font = rd_font_from_slot(RD_FontSlot_Main);
  F32 em = ui_top_font_size(), widest = em*20.f;
  for EachIndex(i, spec->item_count)
  {
    if(spec->items[i].separator) { continue; }
    widest = Max(widest, rd_cmd_spec_button_width(spec->items[i].command_name));
  }
  // Help has lines of its own (rd_app_menu_spec_content).
  if(spec->item_count == 0) { widest = Max(em*24.f, fnt_dim_from_tag_size_string(font, em, 0, 0, str8_lit(BUILD_TITLE_STRING_LITERAL)).x + em*3.f); }
  return ceil_f32(widest);
}

// An entry of the list of menus.
internal UI_Signal
rd_app_menu_entry(RD_AppMenuSpec *spec, UI_Key key)
{
  ui_set_next_child_layout_axis(Axis2_X);
  ui_set_next_fastpath_codepoint(spec->codepoint);
  UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects|
                                      UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_Clickable, key);
  UI_Parent(box) UI_HeightFill UI_Padding(ui_em(1.f, 1.f))
  {
    UI_PrefWidth(ui_text_dim(10, 1.f)) UI_Flags(UI_BoxFlag_DrawTextFastpathCodepoint) UI_FastpathCodepoint(box->fastpath_codepoint) { ui_label(spec->label); }
    ui_spacer(ui_pct(1, 0));
    UI_PrefWidth(ui_em(1.5f, 1.f)) RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak") UI_FastpathCodepoint(0)
    { ui_label(rd_icon_kind_text_table[RD_IconKind_RightCaret]); }
  }
  return ui_signal_from_box(box);
}

// The main menus' list, each menu beside its entry, where the button has it
// open. Apart from the button, whose bar has a style of its own.
internal void
rd_app_menus_ui(RD_WindowState *ws, UI_Key list_key)
{
  if(!ui_ctx_menu_is_open(list_key))
  {
    if(!ui_state->menus[0].next_open) { ws->menu_requested = 0; }
    return;
  }
  RD_AppMenuSpecList menus = rd_app_menu_specs();
  UI_CtxMenu(list_key) RD_Font(RD_FontSlot_Main) UI_TagF("implicit") UI_PrefWidth(ui_em(20.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
    for EachIndex(i, menus.count)
  {
    UI_Signal entry = rd_app_menu_entry(&menus.v[i], ui_key_from_stringf(list_key, "entry_%I64u", i));
    ui_submenu(entry, ui_key_from_stringf(list_key, "menu_%I64u", i), ws->menu_requested == i+1);
  }
  ws->menu_requested = 0;
  for EachIndex(i, menus.count)
  {
    UI_Key menu_key = ui_key_from_stringf(list_key, "menu_%I64u", i);
    if(!ui_ctx_menu_is_open(menu_key)) { continue; }
    UI_CtxMenu(menu_key) RD_Font(RD_FontSlot_Main) UI_TagF("implicit") UI_PrefWidth(ui_px(rd_app_menu_width(&menus.v[i]), 1)) UI_PrefHeight(ui_em(2.25f, 1))
    { rd_app_menu_spec_content(&menus.v[i]); }
  }
}

internal UI_Key
rd_app_menus_list_key(UI_Key button)
{
  return ui_key_from_string(button, str8_lit("list"));
}

// The button for the main menus (docs/adr/0006-chrome-placement-system.md).
internal UI_Signal
rd_chrome_build_menu_button(RD_WindowState *ws)
{
  String8 name = str8_lit("###menu_button");
  UI_Key key = ui_key_from_string(ui_active_seed_key(), name);
  UI_Key list_key = rd_app_menus_list_key(key);
  RD_AppMenuSpecList menus = rd_app_menu_specs();
  B32 open = ui_ctx_menu_is_open(list_key);
  UI_Signal sig = {0};
  UI_TagF(open ? "" : "weak")
  {
    // Alt brings the keys to the button, whatever they were last on.
    if(ws->menu_bar_focused && !ws->menu_button_had_keys)
    {
      ui_set_auto_focus_hot_key(key);
      for(UI_Box *p = ui_top_parent(); !ui_box_is_nil(p); p = p->parent)
      { if(p->flags & UI_BoxFlag_DefaultFocusNav) { p->default_nav_focus_hot_key = key; break; } }
    }
    ws->menu_button_had_keys = ws->menu_bar_focused;
    sig = rd_icon_button(RD_IconKind_List, 0, name);
  }
  B32 ask = ui_pressed(sig);
  B32 has_keys = sig.box->flags & UI_BoxFlag_FocusHot && !(sig.box->flags & UI_BoxFlag_FocusHotDisabled);
  B32 alt = rd_setting_b32_from_name(str8_lit("focus_menu_bar_with_alt"));
  for(UI_Event *evt = 0; !ask && !ui_any_ctx_menu_is_open() && ui_next_event(&evt);)
  {
    ask = has_keys && evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y > 0;
    for(U64 i = 0; i < menus.count && !ask; i += 1)
    {
      U32 letter = menus.v[i].codepoint;
      B32 typed = ws->menu_bar_focused && evt->kind == UI_EventKind_Text && evt->string.size == 1 && evt->string.str[0] == letter;
      B32 with_alt = alt && evt->kind == UI_EventKind_Press && evt->modifiers == WM_Modifier_Alt && evt->key == menus.v[i].key;
      if(typed || with_alt) { ws->menu_requested = i+1; ask = 1; }
    }
    if(ask) { ui_eat_event(evt); }
  }
  if(ask && open) { ui_ctx_menu_close(); }
  else if(ask) { ui_ctx_menu_open(list_key, sig.box->key, v2f32(0, dim_2f32(sig.box->rect).y)); }
  if(ui_hovering(sig) && !ui_any_ctx_menu_is_open()) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(str8_lit("Menus"));
  }
  return sig;
}

internal UI_Signal
rd_chrome_build_sidebar_collapse(CFG_Node *owner_cfg)
{
  B32 collapsed = (cfg_node_child_from_string(owner_cfg, str8_lit("control_split_collapsed")) != &cfg_nil_node);
  UI_Signal sig = {0};
  UI_TagF(collapsed ? "" : "weak")
  {
    sig = rd_icon_button(RD_IconKind_Null, 0, str8_lit("###sidebar_collapse"));
    ui_box_equip_custom_draw(sig.box, rd_sidebar_icon_draw, collapsed ? sig.box : 0);
  }
  if(ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(collapsed ? str8_lit("Show Sidebar") : str8_lit("Hide Sidebar"));
  }
  if(ui_clicked(sig))
  {
    CFG_Node *node = cfg_node_child_from_string(owner_cfg, str8_lit("control_split_collapsed"));
    if(node != &cfg_nil_node) { cfg_node_release(rd_state->cfg, node); }
    else                      { cfg_node_new(rd_state->cfg, owner_cfg, str8_lit("control_split_collapsed")); }
    // this is a layout-changing cfg mutation with no command or animation behind
    // it, so under frame-on-demand nothing would re-render it until the next
    // incidental wake — request the frame ourselves (the drag path gets this via
    // continuous motion events).
    rd_request_frame();
  }
  return sig;
}

#if COMPILER_MSVC && !BUILD_DEBUG
NO_OPTIMIZE_BEGIN
#endif

internal void
rd_claim_text_input(WM_TextInput *input)
{
  RD_WindowState *ws = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
  // Arranging takes every key, and typed text with them.
  if(ws == &rd_nil_window_state || (ws->arrange && wheelhouse_arrange_state(ws->arrange).arranging)) { return; }
  ws->text_input = *input;
  ws->text_input_claimed = 1;
}

internal void
rd_forget_text_input(void *user)
{
  for(RD_WindowState *ws = rd_state ? rd_state->first_window_state : &rd_nil_window_state;
      ws && ws != &rd_nil_window_state; ws = ws->order_next)
  {
    if(ws->text_input.user != user) { continue; }
    ws->text_input_claimed = 0;
    MemoryZeroStruct(&ws->text_input);
    wm_window_set_text_input(ws->os, 0);
  }
}

internal void
rd_window_frame(void)
{
  Temp scratch = scratch_begin(0, 0);
  ProfBeginFunction();
  
  //////////////////////////////
  //- rjf: @window_frame_part unpack context
  //
  CFG_Node *window          = cfg_node_from_id(uishell_regs()->window);
  RD_WindowState *ws      = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
  uishell_theme_follow(rd_window_theme_name_from_settings());
  // From here the frame's panel trees point into the config: the
  // arrangement stores sync at its end.
  uishell_sidebar_store_frame_begin();
  UIShell_ControlledSplit root_controlled_split = uishell_root_controlled_split_from_window(scratch.arena, window);
  UIShell_WorkspaceMount *workspace_mount = uishell_controlled_split_selected_mount(&root_controlled_split);
  RD_PanelTree panel_tree = workspace_mount->panel_tree;
  ws->tool_strip_shown = rd_setting_b32_from_name(str8_lit("show_tool_strip")) &&
    uishell_store_strip_shown(root_controlled_split.inventory.selected ? cfg_node_from_id(root_controlled_split.inventory.selected->id) : &cfg_nil_node);
  uishell_arrange_frame(ws, workspace_mount, now_time_us());
  B32 window_is_focused   = (wm_window_facts(ws->os)->focused || ws->window_temporarily_focused_ipc);
  B32 popup_is_open       = (rd_state->popup_active);
  B32 query_is_open       = (ws->query_is_active);
  if(!window_is_focused || popup_is_open)
  {
  }
  ws->window_temporarily_focused_ipc = 0;
  ws->text_input_claimed = 0;
  ui_select_state(ws->ui);
  RD_ThemeColorArray theme_colors = rd_theme_colors_from_user_project(scratch.arena);
  
  //////////////////////////////
  //- rjf: @window_frame_part fill panel/view interaction registers
  //
  uishell_regs()->panel = panel_tree.focused->address;
  uishell_regs()->tab   = panel_tree.focused->selected_tab;
  uishell_regs()->view = panel_tree.focused->selected_tab;
  
  //////////////////////////////
  //- rjf: @window_frame_part compute window's theme
  //
  {
    Access *access = access_open();
    ws->theme = rd_theme_from_name_and_colors(rd_window_theme_name_from_settings(), theme_colors, 1);
    access_close(access);
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part compute window's font raster flags
  //
  {
    ws->font_slot_raster_flags[RD_FontSlot_Icons] = FNT_RasterFlag_Smooth;
    ws->font_slot_raster_flags[RD_FontSlot_Main] = FNT_RasterFlag_Smooth|FNT_RasterFlag_Hinted;
    ws->font_slot_raster_flags[RD_FontSlot_MainSemibold] = ws->font_slot_raster_flags[RD_FontSlot_Main];
    ws->font_slot_raster_flags[RD_FontSlot_Code] = FNT_RasterFlag_Hinted;
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part pre-emptively rasterize common glyphs on the first frame
  //
  if(rd_state->first_window_state == ws && rd_state->last_window_state == ws && ws->frames_alive == 0)
  {
    F32 font_size = rd_font_size();
    F32 raster_scale = wm_window_facts(ws->os)->backing_scale;
    RD_FontSlot english_font_slots[] = {RD_FontSlot_Main, RD_FontSlot_Code};
    RD_FontSlot icon_font_slot = RD_FontSlot_Icons;
    for(U64 idx = 0; idx < ArrayCount(english_font_slots); idx += 1)
    {
      Temp scratch = scratch_begin(0, 0);
      RD_FontSlot slot = english_font_slots[idx];
      String8 sample_text = str8_lit("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz1234567890~!@#$%^&*()-_+=[{]}\\|;:'\",<.>/?");
      fnt_run_from_string_scaled(rd_font_from_slot(slot),
                                 font_size,
                                 raster_scale,
                                 0, 0, 0,
                                 sample_text);
      fnt_run_from_string_scaled(rd_font_from_slot(slot),
                                 font_size,
                                 raster_scale,
                                 0, 0, 0,
                                 sample_text);
      scratch_end(scratch);
    }
    for(RD_IconKind icon_kind = RD_IconKind_Null; icon_kind < RD_IconKind_COUNT; icon_kind = (RD_IconKind)(icon_kind+1))
    {
      Temp scratch = scratch_begin(0, 0);
      fnt_run_from_string_scaled(rd_font_from_slot(icon_font_slot),
                                 font_size,
                                 raster_scale,
                                 0, 0, FNT_RasterFlag_Smooth,
                                 rd_icon_kind_text_table[icon_kind]);
      fnt_run_from_string_scaled(rd_font_from_slot(icon_font_slot),
                                 font_size,
                                 raster_scale,
                                 0, 0, FNT_RasterFlag_Smooth,
                                 rd_icon_kind_text_table[icon_kind]);
      fnt_run_from_string_scaled(rd_font_from_slot(icon_font_slot),
                                 font_size,
                                 raster_scale,
                                 0, 0, FNT_RasterFlag_Smooth,
                                 rd_icon_kind_text_table[icon_kind]);
      scratch_end(scratch);
    }
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part commit window's position/status to underlying cfg tree
  //
  {
    Temp scratch = scratch_begin(0, 0);
    B32 is_fullscreen = wm_window_facts(ws->os)->fullscreen;
    B32 is_maximized = wm_window_facts(ws->os)->maximized;
    B32 is_minimized = wm_window_facts(ws->os)->minimized;
    if(is_fullscreen)
    {
      cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("fullscreen"));
    }
    else
    {
      cfg_node_release(rd_state->cfg, cfg_node_child_from_string(window, str8_lit("fullscreen")));
    }
    if(is_maximized)
    {
      cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("maximized"));
    }
    else
    {
      cfg_node_release(rd_state->cfg, cfg_node_child_from_string(window, str8_lit("maximized")));
    }
    
    //- rjf: scale changes -> xform layout font size and refresh raster caches
    F32 layout_scale = wm_window_facts(ws->os)->layout_scale;
    F32 backing_scale = wm_window_facts(ws->os)->backing_scale;
    if(layout_scale != ws->last_layout_scale)
    {
      fnt_reset();
      if(ws->last_layout_scale != 0)
      {
        F32 current_font_size = rd_font_size();
        F32 new_font_size = current_font_size * (layout_scale / ws->last_layout_scale);
        new_font_size = Clamp(6.f, new_font_size, 72.f);
        CFG_Node *font_size_cfg = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("font_size"));
        cfg_node_new_replacef(rd_state->cfg, font_size_cfg, "%I64u", (U64)new_font_size);
      }
      ws->last_layout_scale = layout_scale;
    }
    if(backing_scale != ws->last_backing_scale)
    {
      fnt_reset();
      ws->last_backing_scale = backing_scale;
    }
    
    //- rjf: commit position
    Rng2F32 window_rect = wm_window_facts(ws->os)->window_rect;
    if(!is_fullscreen && !is_maximized && !is_minimized)
    {
      Vec2F32 pos = window_rect.p0;
      CFG_Node *pos_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("pos"));
      if((S32)pos.x != (S32)f64_from_str8(pos_root->first->string) ||
         (S32)pos.y != (S32)f64_from_str8(pos_root->last->string))
      {
        CFG_Node *x = pos_root->first;
        if(x == &cfg_nil_node)
        {
          x= cfg_node_alloc(rd_state->cfg);
          cfg_node_insert_child(rd_state->cfg, pos_root, &cfg_nil_node, x);
        }
        CFG_Node *y = x->next;
        if(y == &cfg_nil_node)
        {
          y = cfg_node_alloc(rd_state->cfg);
          cfg_node_insert_child(rd_state->cfg, pos_root, x, y);
        }
        cfg_node_equip_stringf(rd_state->cfg, x, "%i", (S32)pos.x);
        cfg_node_equip_stringf(rd_state->cfg, y, "%i", (S32)pos.y);
      }
    }
    
    //- rjf: commit size
    if(!is_fullscreen && !is_maximized && !is_minimized)
    {
      Vec2F32 size = dim_2f32(window_rect);
      CFG_Node *size_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("size"));
      if((S32)size.x != (S32)f64_from_str8(size_root->first->string) ||
         (S32)size.y != (S32)f64_from_str8(size_root->last->string))
      {
        CFG_Node *width = size_root->first;
        if(width == &cfg_nil_node)
        {
          width = cfg_node_alloc(rd_state->cfg);
          cfg_node_insert_child(rd_state->cfg, size_root, &cfg_nil_node, width);
        }
        CFG_Node *height = width->next;
        if(height == &cfg_nil_node)
        {
          height = cfg_node_alloc(rd_state->cfg);
          cfg_node_insert_child(rd_state->cfg, size_root, width, height);
        }
        cfg_node_equip_stringf(rd_state->cfg, width, "%i", (S32)size.x);
        cfg_node_equip_stringf(rd_state->cfg, height, "%i", (S32)size.y);
      }
    }
    
    //- rjf: commit monitor
    if(!is_minimized)
    {
      WM_Monitor monitor = wm_window_facts(ws->os)->monitor;
      String8 monitor_name = wm_name_from_monitor(scratch.arena, monitor);
      CFG_Node *monitor_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, window, str8_lit("monitor"));
      if(!str8_match(monitor_root->first->string, monitor_name, 0))
      {
        cfg_node_new_replace(rd_state->cfg, monitor_root, monitor_name);
      }
    }
    scratch_end(scratch);
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part build UI
  //
  UI_Box *lister_box = &ui_nil_box;
  ProfScope("build UI")
  {
    ////////////////////////////
    //- rjf: @window_ui_part set up
    //
    {
      // rjf: get top-level font size info
      F32 top_level_font_size = 0;
      UIShell_RegsScope(.view = rd_nil_view_address, .tab = rd_nil_view_address) top_level_font_size = rd_font_size();
      
      // rjf: build icon info
      UI_IconInfo icon_info = {0};
      {
        icon_info.icon_font = rd_font_from_slot(RD_FontSlot_Icons);
        icon_info.icon_kind_text_map[UI_IconKind_RightArrow]     = rd_icon_kind_text_table[RD_IconKind_RightScroll];
        icon_info.icon_kind_text_map[UI_IconKind_DownArrow]      = rd_icon_kind_text_table[RD_IconKind_DownScroll];
        icon_info.icon_kind_text_map[UI_IconKind_LeftArrow]      = rd_icon_kind_text_table[RD_IconKind_LeftScroll];
        icon_info.icon_kind_text_map[UI_IconKind_UpArrow]        = rd_icon_kind_text_table[RD_IconKind_UpScroll];
        icon_info.icon_kind_text_map[UI_IconKind_RightCaret]     = rd_icon_kind_text_table[RD_IconKind_RightCaret];
        icon_info.icon_kind_text_map[UI_IconKind_DownCaret]      = rd_icon_kind_text_table[RD_IconKind_DownCaret];
        icon_info.icon_kind_text_map[UI_IconKind_LeftCaret]      = rd_icon_kind_text_table[RD_IconKind_LeftCaret];
        icon_info.icon_kind_text_map[UI_IconKind_UpCaret]        = rd_icon_kind_text_table[RD_IconKind_UpCaret];
        icon_info.icon_kind_text_map[UI_IconKind_CheckHollow]    = rd_icon_kind_text_table[RD_IconKind_CheckHollow];
        icon_info.icon_kind_text_map[UI_IconKind_CheckFilled]    = rd_icon_kind_text_table[RD_IconKind_CheckFilled];
      }
      
      // rjf: build animation info
      UI_AnimationInfo animation_info = {0};
      {
        animation_info.hot_animation_rate      = rd_state->catchall_animation_rate;
        animation_info.active_animation_rate   = rd_state->catchall_animation_rate;
        animation_info.focus_animation_rate    = 1.f;
        animation_info.tooltip_animation_rate  = rd_state->tooltip_animation_rate;
        animation_info.menu_animation_rate     = rd_state->menu_animation_rate;
        animation_info.scroll_animation_rate   = rd_state->scrolling_animation_rate;
      }
      
      // uishell: select the scroll-bar rendering style for this frame. Global
      // setting for now; a candidate to become workspace/theme-scoped later.
      ui_set_active_scroll_bar_style(rd_setting_b32_from_name(str8_lit("overlay_scrollbars")) ? UI_ScrollBarStyle_Overlay : UI_ScrollBarStyle_Classic);

      ui_state->popup_offset_count = 0;
      if(rd_setting_b32_from_name(str8_lit("popup_windows")))
      {
        for(U64 i = 0; i < ArrayCount(ws->popups); i++)
        {
          if(!ws->popups[i].shown) { continue; }
          U32 layer = ws->popups[i].layer;
          Rng2F32 actual = wm_window_popup_rect(ws->popups[i].os);
          if(actual.x1 <= actual.x0 || actual.y1 <= actual.y0) { continue; }
          U64 j = ui_state->popup_offset_count++;
          ui_state->popup_offsets[j].group = ws->popups[i].group;
          ui_state->popup_offsets[j].layer = layer;
          ui_state->popup_offsets[j].delta = sub_2f32(actual.p0, ws->popups[i].requested_rect.p0);
        }
      }
      // rjf: begin & push initial stack values
      if(rd_state->frame_replay.suppress_input) { MemoryZeroStruct(&ws->ui_events); }
      if(rd_state->frame_replay.inject_input) { ws->ui_events = rd_state->frame_replay.events; }
      ui_begin_build(ws->os, &ws->ui_events, &icon_info, ws->theme, &animation_info, rd_state->frame_dt, rd_state->frame_dt);
      ui_state->pointer_carries = rd_drag_is_active();
      uishell_placement_annotate_window(ui_state->root, ws);
      ui_state->scroll_bars_reserved = wm_get_system_info()->scroll_bars_always_shown;
      // With popup windows, menus, tooltips and cards may
      // reach past the window to the screen's edges.
      B32 popups_enabled = rd_setting_b32_from_name(str8_lit("popup_windows"));
      B32 x11_popups = 0;
#if OS_LINUX && !WM_STUB
      x11_popups = wm_native_surface(ws->os).kind == WM_NativeSurfaceKind_X11;
#endif
      if(popups_enabled && !x11_popups && !ws->popups_probed)
      {
        ws->popups_probed = 1;
        WM_Window probe = wm_window_popup_open(ws->os, WM_PopupLayer_Menu);
        ws->popups_supported = !wm_window_match(probe, wm_window_zero());
        if(ws->popups_supported) { ws->popups[0].os = probe; ws->popups[0].layer = WM_PopupLayer_Menu; }
      }
      {
        B32 popups = popups_enabled && (x11_popups || ws->popups_supported);
        Rng2F32 bounds = popups ? wm_window_popup_bounds(ws->os) : r2f32p(0, 0, 0, 0);
        if(x11_popups) { ws->popups_supported = bounds.x1 > bounds.x0; }
        ui_state->menu_bounds = bounds;
        ui_state->tooltip_bounds = bounds;
        ui_state->popup_bounds = bounds;
      }
      if(ws->touch_pointing) { ui_state->mouse = ws->touch_pointer; }
      if(rd_state->frame_replay.suppress_input) { ui_state->mouse = v2f32(-10000, -10000); }
      if(rd_state->frame_replay.inject_input || rd_state->frame_replay.inject_pointer) { ui_state->mouse = rd_state->frame_replay.mouse; }
      ui_menus_track_pointer();
      ui_push_font(rd_font_from_slot(RD_FontSlot_Main));
      ui_push_font_size(top_level_font_size);
      ui_push_text_padding(floor_f32(ui_top_font_size()*0.3f));
      ui_push_pref_width(ui_px(floor_f32(ui_top_font_size()*20.f), 1.f));
      ui_push_pref_height(ui_px(floor_f32(ui_top_font_size()*3.f), 1.f));
      ui_push_blur_size(10.f);
      ui_push_text_raster_flags(ws->font_slot_raster_flags[RD_FontSlot_Main]);
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part calculate top-level rectangles/sizes
    //
    uishell_behind_begin(ws, ws->theme, rd_font_size());
    Rng2F32 window_rect = wm_window_facts(ws->os)->client_rect;
    Vec2F32 window_rect_dim = dim_2f32(window_rect);
    F32 top_bar_dim_px = floor_f32(ui_top_font_size()*3.f);
    Rng2F32 top_bar_rect = r2f32p(window_rect.x0, window_rect.y0, window_rect.x0+window_rect_dim.x+1, window_rect.y0+top_bar_dim_px);
    Rng2F32 content_rect = r2f32p(window_rect.x0, top_bar_rect.y1, window_rect.x0+window_rect_dim.x, window_rect_dim.y);
    B32 on_ground = rd_panels_on_ground();
    F32 window_edge_px = rd_window_edge_inset_px(ws);
    content_rect = pad_2f32(content_rect, -window_edge_px);
    // Window-edge padding belongs at the outer edges, not at the internal seams
    // with title-bar chrome. Panel spacing is applied by
    // the panel layout.
    content_rect.y0 = top_bar_rect.y1;
    B32 control_split_is_changing = uishell_controlled_split_boundary_drag(&root_controlled_split, content_rect);
    control_split_is_changing |= uishell_tool_strip_edge_drag(ws, rd_font_size());
    Rng2F32 control_surface_rect = uishell_controlled_split_control_rect(&root_controlled_split, content_rect);
    F32 control_surface_border = floor_f32(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_border_px")), 4.f));
    B32 sidebar_shown = dim_2f32(control_surface_rect).x > control_surface_border && dim_2f32(control_surface_rect).y > control_surface_border;
    uishell_notices_frame(ws);
    uishell_notices_list_ui(ws);
    ws->notices_in_title_bar = !sidebar_shown || cfg_node_child_from_string(window, str8_lit("control_split_collapsed")) != &cfg_nil_node;
    // Where they come from: the sidebar's footer, or the title bar.
    Rng2F32 notices_edge = ws->notices_in_title_bar ? top_bar_rect : control_surface_rect;
    if(!ws->notices_in_title_bar) { notices_edge.y0 = Max(notices_edge.y0, notices_edge.y1 - uishell_sidebar_footer_height(ws, dim_2f32(notices_edge))); }
    uishell_notices_popup_ui(ws, window_rect, notices_edge);
    // The tool strip is a source too: its cards stay while the sidebar is collapsed.
    uishell_row_menu_ui(ws);
    uishell_sidebar_cards_ui(ws, sidebar_shown || dim_2f32(uishell_tool_strip_rect(&root_controlled_split, content_rect)).x > 0);

    
    ////////////////////////////
    //- rjf: @window_ui_part truncated string hover
    //
    if(ui_string_hover_active()) UI_Tooltip
    {
      Temp scratch = scratch_begin(0, 0);
      DR_FStrList fstrs = ui_string_hover_fstrs(scratch.arena);
      UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
      ui_box_equip_display_fstrs(box, &fstrs);
      scratch_end(scratch);
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part rich hover / drag/drop tooltips
    //
    if((rd_state->hover_regs_slot != UIShell_ContextRegSlot_Null) || (rd_state->drag_drop_regs_slot != UIShell_ContextRegSlot_Null && rd_drag_is_active()))
    {
      Temp scratch = scratch_begin(0, 0);
      B32 use_drag_regs = (rd_state->drag_drop_regs_slot != UIShell_ContextRegSlot_Null && rd_drag_is_active());
      UIShell_ContextRegSlot slot = use_drag_regs ? rd_state->drag_drop_regs_slot : rd_state->hover_regs_slot;
      UIShell_Regs *regs = use_drag_regs ? rd_state->drag_drop_regs : rd_state->hover_regs;
      ui_state->tooltip_anchor_key = regs->ui_key;
      ui_state->tooltip_can_overflow_window = rd_drag_is_active();
      switch(slot)
      {
        default:{}break;
        
        ////////////////////////
        //- rjf: command tooltips
        //
        case UIShell_ContextRegSlot_CmdName:
        UI_Tooltip
        {
          String8 cmd_name = regs->cmd_name;
          DR_FStrList fstrs = rd_title_fstrs_from_code_name(scratch.arena, cmd_name);
          UI_PrefWidth(ui_children_sum(1)) UI_Row UI_PrefWidth(ui_text_dim(5, 1))
          {
            UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
            ui_box_equip_display_fstrs(box, &fstrs);
            rd_cmd_binding_buttons(cmd_name, str8_zero(), 0);
          }
        }break;
        
        ////////////////////////
        //- rjf: file path tooltips
        //
        case UIShell_ContextRegSlot_FilePath:
        UI_Tooltip
        {
          FileProperties props = properties_from_file_path(regs->file_path);
          ui_set_next_pref_width(ui_children_sum(1));
          UI_Row
          {
            RD_Font(RD_FontSlot_Icons) ui_label(rd_icon_kind_text_table[props.flags & FilePropertyFlag_IsFolder ? RD_IconKind_FolderClosedFilled : RD_IconKind_FileOutline]);
            ui_label(regs->file_path);
          }
        }break;
        
        ////////////////////////
        //- rjf: cfg tooltips
        //
        case UIShell_ContextRegSlot_Cfg:
        UI_Tooltip
        {
          // rjf: unpack
          CFG_Node *cfg = cfg_node_from_id(regs->cfg);
          DR_FStrList fstrs = rd_title_fstrs_from_cfg(scratch.arena, cfg, 0);
          
          // rjf: title
          UI_PrefWidth(ui_children_sum(1)) UI_Row UI_PrefWidth(ui_text_dim(5, 1))
          {
            UI_Box *box = ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero());
            ui_box_equip_display_fstrs(box, &fstrs);
          }
        }break;
        
      }
      scratch_end(scratch);
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part drag/drop visualization tooltips
    //
    if(rd_drag_is_active() && window_is_focused)
      UIShell_RegsScope(.window = rd_state->drag_drop_regs->window,
                   .panel = rd_state->drag_drop_regs->panel,
                   .tab = rd_nil_view_address,
                   .view = rd_state->drag_drop_regs->view)
    {
      Temp scratch = scratch_begin(0, 0);
      CFG_Node *view = rd_cfg_from_view(rd_state->drag_drop_regs->view);
      {
        //- rjf: tab dragging
        if(rd_state->drag_drop_regs_slot == UIShell_ContextRegSlot_View && view != &cfg_nil_node)
        {
          CFG_Node *immediate_parent = &cfg_nil_node;
          for(CFG_Node *p = view->parent; p != &cfg_nil_node; p = p->parent)
          {
            if(str8_match(p->parent->string, str8_lit("immediate"), 0))
            {
              immediate_parent = p->parent;
              break;
            }
          }
          if(immediate_parent != &cfg_nil_node)
          {
            rd_immediate_cfg_mark_hot(immediate_parent);
          }
          rd_drag_view_floater_ui(ws, rd_state->drag_drop_regs->view);
        }
      }
      scratch_end(scratch);
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part developer menu
    //
    if(ws->dev_menu_is_open) RD_Font(RD_FontSlot_Code)
    {
      ui_set_next_flags(UI_BoxFlag_ViewScrollY|UI_BoxFlag_AllowOverflowY|UI_BoxFlag_ViewClamp);
      UI_PaneF(r2f32p(30, 30, 30+ui_top_font_size()*100, ui_top_font_size()*60), "###dev_ctx_menu")
      {
        //- close
        if(ui_clicked(ui_buttonf("Close###dev_menu_close")) || ui_slot_press(UI_EventActionSlot_Cancel))
        {
          ws->dev_menu_is_open = 0;
        }

        //- rjf: capture
        if(!ProfIsCapturing() && ui_clicked(ui_buttonf("Begin Profiler Capture###prof_cap")))
        {
          ProfBeginCapture("uishell");
        }
        else if(ProfIsCapturing() && ui_clicked(ui_buttonf("End Profiler Capture###prof_cap")))
        {
          ProfEndCapture();
        }
        
        //- rjf: toggles
        for(U64 idx = 0; idx < ArrayCount(DEV_toggle_table); idx += 1)
        {
          if(ui_clicked(rd_icon_button(*DEV_toggle_table[idx].value_ptr ? RD_IconKind_CheckFilled : RD_IconKind_CheckHollow, 0, DEV_toggle_table[idx].name)))
          {
            *DEV_toggle_table[idx].value_ptr ^= 1;
          }
        }
        
        ui_divider(ui_em(1.f, 1.f));
        
        //- rjf: draw registers
        ui_labelf("hover_reg_slot: %i", rd_state->hover_regs_slot);
        UIShell_Regs top_regs = uishell_regs_copy(scratch.arena, uishell_regs());
        struct
        {
          String8 name;
          UIShell_Regs *regs;
        }
        regs_info[] =
        {
          {str8_lit("regs"),       &top_regs},
          {str8_lit("hover_regs"), rd_state->hover_regs},
        };
        for EachElement(idx, regs_info)
        {
          ui_divider(ui_em(1.f, 1.f));
          ui_label(regs_info[idx].name);
          UIShell_Regs *regs = regs_info[idx].regs;
#define ID(name) ui_labelf("%s: $0x%I64x", #name, (regs->name))
          ID(window);
          ID(panel);
          ID(view);
#undef ID
          ui_labelf("file_path: \"%S\"", regs->file_path);
          ui_labelf("cursor: (L:%I64d, C:%I64d)", regs->cursor.line, regs->cursor.column);
          ui_labelf("mark: (L:%I64d, C:%I64d)", regs->mark.line, regs->mark.column);
          ui_labelf("text_key: [0x%I64x / 0x%I64x:0x%I64x]", regs->text_key.root.u64[0], regs->text_key.id.u128[0].u64[0], regs->text_key.id.u128[0].u64[1]);
          ui_labelf("lang_kind: '%S'", txt_extension_from_lang_kind(regs->lang_kind));
        }
        
        ui_divider(ui_em(1.f, 1.f));
        
        //- rjf: draw per-window stats
        for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
        {
          // rjf: calc ui hash chain length
          F64 avg_ui_hash_chain_length = 0;
          {
            F64 chain_count = 0;
            F64 chain_length_sum = 0;
            for(U64 idx = 0; idx < w->ui->box_table_size; idx += 1)
            {
              F64 chain_length = 0;
              for(UI_Box *b = w->ui->box_table[idx].hash_first; !ui_box_is_nil(b); b = b->hash_next)
              {
                chain_length += 1;
              }
              if(chain_length > 0)
              {
                chain_length_sum += chain_length;
                chain_count += 1;
              }
            }
            avg_ui_hash_chain_length = chain_length_sum / chain_count;
          }
          ui_labelf("Target Hz: %.2f", 1.f/rd_state->frame_dt);
          ui_labelf("Window %p", w);
          ui_set_next_pref_width(ui_children_sum(1));
          ui_set_next_pref_height(ui_children_sum(1));
          UI_Row
          {
            ui_spacer(ui_em(2.f, 1.f));
            ui_labelf("Box Count: %I64u", w->ui->last_build_box_count);
          }
          ui_set_next_pref_width(ui_children_sum(1));
          ui_set_next_pref_height(ui_children_sum(1));
          UI_Row
          {
            ui_spacer(ui_em(2.f, 1.f));
            ui_labelf("Average UI Hash Chain Length: %f", avg_ui_hash_chain_length);
          }
        }
        
        ui_divider(ui_em(1.f, 1.f));
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part drop-completion context menu
    //
    if(ws->top_drop_completion_task != 0)
    {
      RD_DropCompletionTask *task = ws->top_drop_completion_task;
      B32 done = 0;
      UI_CtxMenu(rd_state->drop_completion_key) UI_PrefWidth(ui_em(40.f, 1.f)) UI_TagF("implicit")
      {
        // rjf: file names
        UI_TagF("weak") UI_Row UI_Padding(ui_em(1.25f, 1.f))
        {
          String8List strings = {0};
          U64 idx = 0;
          for(String8Node *n = task->paths.first; n != 0 && idx < 20; n = n->next, idx += 1)
          {
            str8_list_push(scratch.arena, &strings, str8_skip_last_slash(n->string));
            if(idx+1 == 20)
            {
              str8_list_push(scratch.arena, &strings, str8_lit("..."));
            }
          }
          StringJoin join = {.sep = str8_lit(", ")};
          String8 string = str8_list_join(scratch.arena, &strings, &join);
          UI_PrefWidth(ui_pct(1, 0)) ui_label(string);
        }
        
	        
        
        // rjf: option to just open & view the file contents
        if(ui_clicked(rd_icon_buttonf(RD_IconKind_FileOutline, 0, "View file%s contents", (task->paths.node_count > 1) ? "s'" : "")))
        {
          for(String8Node *n = task->paths.first; n != 0; n = n->next)
          {
            uishell_cmd("open", .file_path = n->string);
          }
          done = 1;
        }
      }
      
      // rjf: pop task, close context menu if needed, when done
      if(done)
      {
        SLLStackPop(ws->top_drop_completion_task);
        if(ws->top_drop_completion_task == 0)
        {
          ui_ctx_menu_close();
        }
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part popup
    //
    {
      if(rd_state->popup_t > 0.005f) UI_TextAlignment(UI_TextAlign_Center) UI_Focus(rd_state->popup_active ? UI_FocusKind_Root : UI_FocusKind_Off)
      {
        Vec2F32 window_dim = dim_2f32(window_rect);
        UI_Box *bg_box = &ui_nil_box;
        UI_Rect(window_rect)
          UI_ChildLayoutAxis(Axis2_X)
          UI_Focus(UI_FocusKind_On)
          UI_BlurSize(10*rd_state->popup_t)
          UI_Transparency(1-rd_state->popup_t)
          UI_TagF("floating")
        {
          bg_box = ui_build_box_from_stringf(UI_BoxFlag_FixedSize|
                                             UI_BoxFlag_Floating|
                                             UI_BoxFlag_Clickable|
                                             UI_BoxFlag_Scroll|
                                             UI_BoxFlag_DefaultFocusNav|
                                             UI_BoxFlag_DisableFocusOverlay|
                                             UI_BoxFlag_DrawBackgroundBlur|
                                             UI_BoxFlag_DrawBackground, "###popup_%p", ws);
        }
        if(rd_state->popup_active) UI_Parent(bg_box) UI_Transparency(1-rd_state->popup_t)
        {
          ui_ctx_menu_close();
          UI_WidthFill UI_PrefHeight(ui_children_sum(1.f)) UI_Column UI_Padding(ui_pct(1, 0))
          {
            UI_TextRasterFlags(rd_raster_flags_from_slot(RD_FontSlot_Main)) UI_FontSize(ui_top_font_size()*2.f) UI_PrefHeight(ui_em(3.f, 1.f)) ui_label(rd_state->popup_title);
            UI_PrefHeight(ui_em(3.f, 1.f)) UI_TagF("weak") ui_label(rd_state->popup_desc);
            ui_spacer(ui_em(1.5f, 1.f));
            UI_Row UI_Padding(ui_pct(1.f, 0.f)) UI_PrefWidth(ui_em(16.f, 1.f)) UI_PrefHeight(ui_em(3.5f, 1.f)) UI_CornerRadius(ui_top_font_size()*0.5f)
            {
              UI_TagF("pop")
                if(ui_clicked(ui_buttonf("OK")) || (ui_key_match(bg_box->default_nav_focus_hot_key, ui_key_zero()) && ui_slot_press(UI_EventActionSlot_Accept)))
              {
                uishell_cmd("popup_accept");
              }
              ui_spacer(ui_em(1.f, 1.f));
              if(ui_clicked(ui_buttonf("Cancel")) || ui_slot_press(UI_EventActionSlot_Cancel))
              {
                uishell_cmd("popup_cancel");
              }
            }
            ui_spacer(ui_em(3.f, 1.f));
          }
        }
        ui_signal_from_box(bg_box);
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part gather all tasks to build floating views
    //
    typedef struct FloatingViewTask FloatingViewTask;
    struct FloatingViewTask
    {
      FloatingViewTask *next;
      CFG_Node *view;
      UIShell_Regs *regs;
      Rng2F32 rect;
      B32 is_focused;
      B32 is_anchored;
      B32 force_inside_window_x;
      B32 force_inside_window_y;
      B32 only_secondary_navigation;
      B32 reset_open;
      UI_Signal signal; // NOTE(rjf): output, from build
      B32 pressed;
      B32 pressed_outside;
    };
    FloatingViewTask *completion_floating_view_task = 0;
    FloatingViewTask *query_floating_view_task = 0;
    FloatingViewTask *first_floating_view_task = 0;
    FloatingViewTask *last_floating_view_task = 0;
    RD_Font(RD_FontSlot_Code)
    {
      // The list a field completes from, under it.
      UI_Box *completed_field = ui_box_from_key(ws->completion_field);
      if(ws->completion_frame+1 >= rd_state->frame_index && !ui_box_is_nil(completed_field))
      {
        CFG_Node *root = rd_immediate_cfg_from_keyf("autocomp_view_%I64x", window->id);
        CFG_Node *view = cfg_node_child_from_string_or_alloc(rd_state->cfg, root, str8_lit("watch"));
        cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("autocomplete"));
        CFG_Node *query = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("query"));
        CFG_Node *input = cfg_node_child_from_string_or_alloc(rd_state->cfg, query, str8_lit("input"));
        cfg_node_new_replace(rd_state->cfg, input, ws->completion_query);
        CFG_Node *expr = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("expression"));
        cfg_node_new_replace(rd_state->cfg, expr, ws->completion_sources);
        
        F32 row_height_px = ui_top_px_height();
        U64 most_rows = (U64)floor_f32(ui_top_font_size()*30.f / row_height_px);
        U64 rows = Min(most_rows, wheelhouse_list_count(uishell_list_from_view(view)->core));
        if(rows != 0)
        {
          FloatingViewTask *t = push_array(scratch.arena, FloatingViewTask, 1);
          SLLQueuePush(first_floating_view_task, last_floating_view_task, t);
          completion_floating_view_task = t;
          t->view          = view;
          t->rect          = r2f32p(completed_field->rect.x0, completed_field->rect.y1,
                                    completed_field->rect.x0 + floor_f32(30.f*ui_top_font_size()), completed_field->rect.y1 + rows*row_height_px);
          t->is_focused    = 1;
          t->is_anchored   = 1;
          t->only_secondary_navigation = 1;
        }
      }
      
      //- rjf: force-close query, if it's anchored, but box is gone
      if(query_is_open)
      {
        UI_Box *box = ui_box_from_key(ws->query_regs->ui_key);
        if(!ui_key_match(ui_key_zero(), ws->query_regs->ui_key) && ui_box_is_nil(box))
        {
          query_is_open = 0;
          uishell_cmd("cancel_query");
        }
      }
      
      if(query_is_open && uishell_list_sources_gone(ws->query_regs->expr))
      {
        query_is_open = 0;
        uishell_cmd("cancel_query");
      }
      
      //- rjf: try to add opened query
      if(query_is_open)
      {
        // rjf: unpack view for query
        CFG_Node *root = rd_immediate_cfg_from_keyf("window_query_%p", window);
        CFG_Node *view = cfg_node_child_from_string_or_alloc(rd_state->cfg, root, str8_lit("watch"));
        CFG_Node *query = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("query"));
        RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
        
        // rjf: did this view ID change? -> reset open animation
        B32 reset_open = 0;
        if(view->id != ws->query_last_view_id)
        {
          ws->query_last_view_id = view->id;
          reset_open = 1;
        }
        
        // rjf: unpack query info
        String8 cmd_name = ws->query_regs->cmd_name;
        UIShell_AppCmdInfo cmd_info = uishell_app_cmd_info_from_string(cmd_name);
        String8 query_expr = ws->query_regs->expr;
        if(query_expr.size == 0 && cmd_name.size != 0)
        {
          query_expr = cmd_info.query_expr;
        }
        B32 query_is_anchored = (!ui_box_is_nil(ui_box_from_key(ws->query_regs->ui_key)));
        CFG_Node *expr = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("expression"));
        cfg_node_new_replace(rd_state->cfg, expr, query_expr);
        
        // rjf: determine & store row-height setting
        if(ws->query_regs->do_big_rows)
        {
          F32 row_height = 5.f;
          F32 row_height_px = row_height * ui_top_font_size();
          CFG_Node *row_height_root = cfg_node_child_from_string_or_alloc(rd_state->cfg, view, str8_lit("row_height"));
          cfg_node_new_replacef(rd_state->cfg, row_height_root, "%f", row_height);
        }
        
        // rjf: compute query view's top-level rectangle
        Rng2F32 rect = {0};
        UIShell_RegsScope(.view = rd_view_address_from_cfg(view), .tab = rd_nil_view_address)
        {
          F32 row_height_px = ui_top_font_size() * rd_setting_f32_from_name(str8_lit("row_height"));
          Vec2F32 content_rect_center = center_2f32(content_rect);
          Vec2F32 content_rect_dim = dim_2f32(content_rect);
          F32 query_width_px = floor_f32(content_rect_dim.x * 0.35f);
          F32 max_query_height_px = content_rect_dim.y*0.8f;
          F32 query_height_px = max_query_height_px;
          if(query_is_anchored)
          {
            F32 search_row_open_t = ui_anim(ui_key_from_stringf(rd_view_ui_key(rd_view_address_from_cfg(view)), "search_row_open"),
                                            (F32)!!vs->query_is_open,
                                            .initial = (F32)!!vs->query_is_open,
                                            .epsilon = 0.01f,
                                            .rate    = rd_state->menu_animation_rate);
            query_height_px = row_height_px * wheelhouse_list_count(uishell_list_from_view(view)->core) + ui_top_px_height()*search_row_open_t;
            query_height_px = Min(query_height_px, max_query_height_px);
          }
          rect = r2f32p(content_rect_center.x - query_width_px/2,
                        content_rect_center.y - max_query_height_px/2.f,
                        content_rect_center.x + query_width_px/2,
                        content_rect_center.y - max_query_height_px/2.f + query_height_px);
          if(!ui_key_match(ui_key_zero(), ws->query_regs->ui_key))
          {
            UI_Box *anchor_box = ui_box_from_key(ws->query_regs->ui_key);
            if(anchor_box != &ui_nil_box)
            {
              rect.x0 = anchor_box->rect.x0 + ws->query_regs->off_px.x;
              rect.y0 = anchor_box->rect.y1 + ws->query_regs->off_px.y;
              rect.x1 = rect.x0 + ui_top_font_size()*60.f;
              rect.y1 = rect.y0 + query_height_px;
            }
          }
        }
        
        // rjf: push query task
        {
          FloatingViewTask *t = push_array(scratch.arena, FloatingViewTask, 1);
          SLLQueuePush(first_floating_view_task, last_floating_view_task, t);
          query_floating_view_task = t;
          t->view          = view;
          t->regs          = ws->query_regs;
          t->rect          = rect;
          t->is_focused    = 1;
          t->is_anchored   = query_is_anchored;
          t->reset_open    = reset_open;
          t->force_inside_window_x = 1;
          t->force_inside_window_y = 1;
        }
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part build all floating views
    //
    ui_state->edit_menu_focus = ui_any_ctx_menu_is_open() || rd_window_chrome_has_keys(ws);
    ProfScope("build all floating views")
      RD_Font(RD_FontSlot_Code)
      UI_TagF("floating")
      UI_Focus(ui_state->edit_menu_focus ? UI_FocusKind_Off : UI_FocusKind_Null)
    {
      F32 fast_open_rate = rd_state->menu_animation_rate;
      F32 slow_open_rate = rd_state->menu_animation_rate__slow;
      for(FloatingViewTask *t = first_floating_view_task; t != 0; t = t->next)
      {
        // rjf: unpack
        CFG_Node *view      = t->view;    
        Rng2F32 rect      = t->rect;
        B32 is_focused    = t->is_focused;
        B32 is_anchored   = t->is_anchored;
        B32 only_secondary_navigation = t->only_secondary_navigation;
        F32 open_t        = ui_anim(ui_key_from_stringf(rd_view_ui_key(rd_view_address_from_cfg(view)), "floating_view_open"), 1.f,
                                    .rate = is_anchored ? fast_open_rate : slow_open_rate,
                                    .reset = t->reset_open,
                                    .initial = 0.f);
        
        // rjf: force rect inside window if needed
        if(t->force_inside_window_x || t->force_inside_window_y)
        {
          B32 axis_mask[] = {t->force_inside_window_x, t->force_inside_window_y};
          Rng2F32 window_rect = wm_window_facts(ws->os)->client_rect;
          for EachEnumVal(Axis2, axis)
          {
            if(!axis_mask[axis]) { continue; }
            F32 max_delta = rect.p1.v[axis] - window_rect.p1.v[axis];
            F32 min_delta = window_rect.p0.v[axis] - rect.p0.v[axis];
            F32 total_delta = Max(min_delta, 0) - Max(max_delta, 0);
            rect.p0.v[axis] += total_delta;
            rect.p1.v[axis] += total_delta;
          }
        }
        
        // rjf: push view regs
        uishell_push_regs();
        {
          if(t->regs != 0)
          {
            uishell_regs()->cfg = t->regs->cfg;
          }
          uishell_regs()->view = rd_view_address_from_cfg(view);
          String8 view_expr = rd_expr_from_cfg(view);
          String8 view_file_path = rd_file_path_from_expr(rd_frame_arena(), view_expr);
          // NOTE(rjf): we want to only fill out this view's file path slot if it
          // has one - this way, a view can use the slot to know the selected
          // file path (if there is one). this is useful when pushing commandas which
          // apply to a cursor, for example.
          if(view_file_path.size != 0)
          {
            uishell_regs()->file_path = view_file_path;
          }
        }
        
        // rjf: build
        UI_Focus(is_focused ? UI_FocusKind_On : UI_FocusKind_Off)
          UI_PermissionFlags(only_secondary_navigation ?
                             UI_PermissionFlag_KeyboardSecondary|UI_PermissionFlag_Clicks|UI_PermissionFlag_ScrollX|UI_PermissionFlag_ScrollY :
                             UI_PermissionFlag_All)
        {
          // rjf: build top-level container box
          UI_Box *container = &ui_nil_box;
          UI_Rect(rect) UI_ChildLayoutAxis(Axis2_Y)
            UI_Squish(0.1f-0.1f*open_t)
            UI_Transparency(1.f-open_t)
            UI_CornerRadius(ui_top_font_size()*0.25f)
          {
            container = ui_build_box_from_stringf(UI_BoxFlag_Clickable|
                                                  UI_BoxFlag_DrawBorder|
                                                  UI_BoxFlag_DrawBackground|
                                                  UI_BoxFlag_DrawBackgroundBlur|
                                                  UI_BoxFlag_RoundChildrenByParent|
                                                  UI_BoxFlag_DisableFocusOverlay|
                                                  UI_BoxFlag_DrawDropShadow|
                                                  (UI_BoxFlag_SquishAnchored*!!is_anchored),
                                                  "floating_view_container_%I64x", rd_view_ui_key(rd_view_address_from_cfg(view)).u64[0]);
          }
          WheelhouseIngressPlacementProps *overlay = 0;
          if(t == query_floating_view_task && uishell_placement_annotating)
          {
            RD_ViewState *query_vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
            String8 name = t->regs && t->regs->cmd_name.size ? t->regs->cmd_name : str8_lit("query");
            overlay = uishell_placement_annotate_overlay(container, ws, name, str8(query_vs->query_buffer, query_vs->query_string_size));
          }
          
          // rjf: peek press inside/outside events
          {
            for(UI_Event *evt = 0; ui_next_event(&evt);)
            {
              if(evt->kind == UI_EventKind_Press &&
                 evt->key == WM_Key_LeftMouseButton)
              {
                if(contains_2f32(container->rect, evt->pos))
                {
                  t->pressed = 1;
                }
                else
                {
                  t->pressed_outside = 1;
                }
              }
            }
          }
          
          // rjf: build overlay container for loading animation
          UI_Box *loading_overlay_container = &ui_nil_box;
          UI_Parent(container) UI_WidthFill UI_HeightFill
          {
            loading_overlay_container = ui_build_box_from_key(UI_BoxFlag_Floating, ui_key_zero());
          }
          
          // rjf: build contents
          UI_Parent(container) UI_Focus(is_focused ? UI_FocusKind_Null : UI_FocusKind_Off)
          {
            ui_set_next_pref_width(ui_pct(1, 0));
            ui_set_next_pref_height(ui_pct(1, 0));
            ui_set_next_child_layout_axis(Axis2_Y);
            // The container already paints the floating background over its
            // blur; painting it again here would double its opacity (#275).
            UI_Box *view_contents_container = ui_build_box_from_stringf(UI_BoxFlag_DrawBorder|UI_BoxFlag_Clip, "###view_contents_container");
            uishell_placement_mark_content(view_contents_container, view);
            UI_Parent(view_contents_container) UI_WidthFill
            {
              WheelhouseIngressPlacementProps *outer_items = uishell_placement_items;
              uishell_placement_items = overlay;
              rd_view_ui(rect);
              uishell_placement_items = outer_items;
            }
          }
          
          // rjf: build loading overlay
          {
            RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(view));
            F32 loading_t = vs->loading_t;
            if(loading_t > 0.01f) UI_Parent(loading_overlay_container)
            {
              rd_loading_overlay(rect, loading_t, vs->loading_progress_v, vs->loading_progress_v_target);
            }
          }
          
          // rjf: interact with container
          UI_Signal sig = ui_signal_from_box(container);
          t->signal = sig;
        }
        
        // rjf: pop interaction registers; commit if this is focused
        UIShell_Regs *view_regs = uishell_pop_regs();
        if(is_focused)
        {
          MemoryCopyStruct(uishell_regs(), view_regs);
        }
        
        // rjf: is not anchored? -> darken rest of screen
        if(!is_anchored)
        {
          UI_TagF("inactive") UI_Transparency(1-open_t) UI_Rect(content_rect) ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_Floating, ui_key_zero());
        }
        
        //- rjf: autocompletion view early-closing rules
        if(t == completion_floating_view_task)
        {
          B32 has_autocomplete_hint = ui_autocomplete_string().size != 0;
          B32 has_accept_operation = 0;
          for(UI_Event *evt = 0; ui_next_event(&evt);)
          {
            if(evt->kind == UI_EventKind_Press && evt->slot == UI_EventActionSlot_Accept)
            {
              has_accept_operation = 1;
              break;
            }
          }
          if(has_autocomplete_hint && has_accept_operation)
          {
            completion_floating_view_task->signal.box->fixed_position = v2f32(10000, 10000);
          }
        }
        
        //- rjf: query interactions
        if(t == query_floating_view_task)
        {
          CFG_Node *view = query_floating_view_task->view;
          RD_ViewState *vs = rd_view_state_from_view(rd_view_address_from_cfg(query_floating_view_task->view));
          String8 cmd_name = ws->query_regs->cmd_name;
          UIShell_AppCmdInfo cmd_info = uishell_app_cmd_info_from_string(cmd_name);
          
          // rjf: close queries
          if(query_floating_view_task->pressed_outside ||
             (cfg_node_child_from_string(view, str8_lit("lister")) != &cfg_nil_node && !vs->query_is_open) ||
             (cmd_name.size != 0 && !vs->query_is_open) ||
             ui_slot_press(UI_EventActionSlot_Cancel))
          {
            uishell_cmd("cancel_query");
          }
          
          // rjf: any queries which take a file path mutate the shell's current path
          if(cmd_info.query_slot == UIShell_AppRegSlot_FilePath)
          {
            CFG_Node *query = cfg_node_child_from_string(view, str8_lit("query"));
            CFG_Node *input = cfg_node_child_from_string(query, str8_lit("input"));
            if(input != &cfg_nil_node)
            {
              String8 path_chopped = str8_chop_last_slash(input->first->string);
              CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
              CFG_Node *current_path = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, str8_lit("current_path"));
              if(!str8_match(current_path->first->string, path_chopped, 0))
              {
                uishell_cmd("set_current_path", .file_path = path_chopped);
              }
            }
          }
        }
      }
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part top bar
    //
    // tabs-in-title-bar (ADR-0006): when on, the top bar yields its middle band
    // so the workspace's top-row tab strips render there; see the top-bar
    // container flags below & the panel-area raise/insets further down.
    B32 tabs_in_title_bar = rd_setting_b32_from_name(str8_lit("tabs_in_title_bar"));
    ProfScope("build top bar")
    {
      F32 workspace_path_w = 0;
      B32 draw_custom_title_bar_controls = wm_window_facts(ws->os)->draw_title_bar_controls;
      // With no window controls of ours, the last button would touch the
      // window's rounded corner.
      F32 title_bar_corner_em = draw_custom_title_bar_controls ? 0.f : 0.75f;
      F32 native_title_bar_left_padding = wm_window_facts(ws->os)->title_bar_left_padding;
      B32 has_menu_button = !wm_application_menu_bar_is_native();

      //- rjf: chrome placement resolution (ADR-0006). resolves the title-bar &
      // sidebar-action chrome elements into niches, stored on ws so both the
      // title bar (below) and the control surface (later this frame) read the
      // same result. replaces the former 60em/80em gates. widths are measured
      // analytically & deliberately over-estimated, so resolution errs toward
      // shedding an element early rather than overlapping.
      {
        F32 font_size = ui_top_font_size();
        F32 bar_h = dim_2f32(top_bar_rect).y;
        F32 icon_button_w = font_size*2.25f; // flat icon buttons
        F32 leading = native_title_bar_left_padding > 0 ? native_title_bar_left_padding : font_size*0.5f;
        // What the title keeps while the buttons find their places. It gets
        // what they leave, below.
        workspace_path_w = font_size*8.f;

        // available title-bar width = bar width minus the platform-reserved ends
        // (leading traffic-lights / app icon, trailing window controls) & a margin
        F32 trailing = (draw_custom_title_bar_controls ? bar_h*3.f : font_size*title_bar_corner_em);
        F32 title_bar_budget = dim_2f32(top_bar_rect).x - leading - trailing - font_size*2.f;

        // elements & chains. the action buttons relocate to the sidebar action
        // row when they don't fit (never hidden).
        // priority = shed order when the title bar overflows (lowest first).
        RD_ChromeElement chrome_elements[RD_ChromeElementKind_COUNT];
        U64 chrome_element_count = 0;
        // The menus are always within reach, so their button never goes.
        ws->chrome_niche[RD_ChromeElementKind_Menu] = RD_ChromeNiche_Hidden;
        if(has_menu_button)
        {
          chrome_elements[chrome_element_count++] = (RD_ChromeElement){
            RD_ChromeElementKind_Menu, icon_button_w, 5, {RD_ChromeNiche_TitleBarLeading}, 1};
        }
        // sidebar-collapse lives only in the title bar — it can't sit in a
        // collapsed sidebar — & is the stickiest element (sheds last). its chain
        // terminates in its representation (TitleBarLeading), never Hidden, so it
        // can never be shed: the sidebar always stays re-openable, even when the
        // title bar is too narrow for everything (it clips rather than vanishes).
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_SidebarCollapse, icon_button_w, 5,
          {RD_ChromeNiche_TitleBarLeading}, 1};
        // new-workspace is the Workspaces group's entry row, where its result
        // appears. that niche exists only while the sidebar drew it last
        // frame; otherwise the sidebar action row takes the button.
        B32 section_header = ws->chrome_section_header_frame != 0 && ws->chrome_section_header_frame >= rd_state->frame_index;
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_NewWorkspace, icon_button_w, 2,
          {section_header ? RD_ChromeNiche_SectionHeader : RD_ChromeNiche_SidebarActions}, 1};
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_WorkspacePath, workspace_path_w, -1,
          {RD_ChromeNiche_TitleBarLeading, RD_ChromeNiche_Hidden}, 2};
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_OverviewToggle, icon_button_w, 1,
          {RD_ChromeNiche_TitleBarTrailing, RD_ChromeNiche_SidebarActions}, 2};
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_RevealWorkspace, icon_button_w, 1,
          {RD_ChromeNiche_TitleBarTrailing, RD_ChromeNiche_SidebarActions},
          cfg_node_child_from_string(window, str8_lit("control_split_collapsed")) != &cfg_nil_node ? 1 : 2};
        // Arranging is the way back for what is closed, on every page.
        chrome_elements[chrome_element_count++] = (RD_ChromeElement){
          RD_ChromeElementKind_Arrange, icon_button_w, 6, {RD_ChromeNiche_TitleBarTrailing}, 1};
        F32 count_w = 0;
        ws->chrome_niche[RD_ChromeElementKind_NoticeCount] = RD_ChromeNiche_Hidden;
        if(ws->notices_in_title_bar && ws->notices.count)
        {
          UIShell_Look look = uishell_look();
          count_w = uishell_count_width(&look, ws->notices.count, 0) + look.space_s;
          chrome_elements[chrome_element_count++] = (RD_ChromeElement){
            RD_ChromeElementKind_NoticeCount, count_w, 6, {RD_ChromeNiche_TitleBarTrailing}, 1};
        }
        rd_chrome_resolve(chrome_elements, chrome_element_count, title_bar_budget, ws->chrome_niche);

        // pixel extent actually occupied at each end of the title bar, for the
        // title and the tabs-in-title-bar inset (below). a small gap keeps
        // them off the buttons.
        F32 gap = font_size*0.5f;
        ws->chrome_leading_px = leading + icon_button_w + (has_menu_button ? icon_button_w : 0);
        ws->chrome_trailing_px = trailing +
          (ws->chrome_niche[RD_ChromeElementKind_OverviewToggle]  == RD_ChromeNiche_TitleBarTrailing ? icon_button_w : 0) +
          (ws->chrome_niche[RD_ChromeElementKind_RevealWorkspace] == RD_ChromeNiche_TitleBarTrailing ? icon_button_w : 0) +
          count_w + icon_button_w + gap;
        if(ws->chrome_niche[RD_ChromeElementKind_WorkspacePath] == RD_ChromeNiche_TitleBarLeading)
        {
          // Up to the tabs, which start where the workspace does, or to the
          // trailing buttons.
          F32 end = dim_2f32(top_bar_rect).x - ws->chrome_trailing_px;
          if(tabs_in_title_bar) { end = Min(end, uishell_controlled_split_workspace_rect(&root_controlled_split, content_rect).x0 - gap - top_bar_rect.x0); }
          workspace_path_w = Max(workspace_path_w, floor_f32(end - ws->chrome_leading_px));
          ws->chrome_leading_px += workspace_path_w;
        }
        ws->chrome_leading_px += gap;
      }

      if(rd_state->frame_replay.build_window) { rd_state->frame_replay.build_window(ws); }
      wm_window_clear_custom_border_data(ws->os);
      wm_window_push_custom_edges(ws->os, window_edge_px);
      wm_window_push_custom_title_bar(ws->os, dim_2f32(top_bar_rect).y);
      UI_Focus((ws->menu_bar_focused && window_is_focused && !ui_any_ctx_menu_is_open()) ? UI_FocusKind_On : UI_FocusKind_Null)
        UI_TagF(on_ground ? "ground" : "") UI_TagF("menu_bar") UI_FillScope(uishell_title_fill(ui_color_from_name(str8_lit("background"))))
      {
        // when tabs are in the title bar, the top bar must not cover or capture
        // the middle band — the workspace's top-row tab strips render there & the
        // reverse-order draw puts the (earlier-built) top bar on top, so drop its
        // background/border/click-capture and keep only the end-zone clusters.
        // window drag in the bare band rides the WM custom title bar.
        UI_BoxFlags top_bar_flags = UI_BoxFlag_Clip|UI_BoxFlag_DefaultFocusNavX|UI_BoxFlag_DisableFocusOverlay;
        if(!tabs_in_title_bar) { top_bar_flags |= UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|(on_ground ? 0 : UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow); }
        ui_set_next_child_layout_axis(Axis2_Y);
        // Its border is the line under the bar; where the OS rounds the window
        // and draws its edge, the bar's left and top border sit just off it.
        Rng2F32 top_bar_box_rect = top_bar_rect;
        if(wm_window_facts(ws->os)->corner_radius > 0.f) { top_bar_box_rect.x0 -= 1.f; top_bar_box_rect.y0 -= 1.f; }
        ui_set_next_rect(top_bar_box_rect);
        UI_Box *top_bar_pane = ui_build_box_from_string(top_bar_flags, str8_lit("###top_bar"));
        UI_Parent(top_bar_pane) UI_PrefWidth(ui_pct(1, 0)) UI_WidthFill UI_Row UI_Focus(UI_FocusKind_Null)
      {
        MemoryZeroArray(ui_top_parent()->parent->corner_radii);
        
        //- rjf: left column
        // As wide as what it holds, which the chrome resolution fits to the
        // bar: the right column fills the rest.
        {
          ui_set_next_flags(UI_BoxFlag_Clip|UI_BoxFlag_ViewScrollX|UI_BoxFlag_ViewClamp);
          ui_set_next_min_width(native_title_bar_left_padding);
          ui_set_next_pref_width(ui_children_sum(1));
          UI_NamedRow(str8_lit("###menu_bar"))
          {
            ui_spacer(native_title_bar_left_padding > 0 ? ui_px(native_title_bar_left_padding, 1) : ui_em(0.5f, 1));

            //- rjf: leading buttons ("a") niche — elements resolved here (ADR-0006)
            if(ws->chrome_niche[RD_ChromeElementKind_SidebarCollapse] == RD_ChromeNiche_TitleBarLeading)
              UI_PrefWidth(ui_em(2.25f, 1.f)) UI_HeightFill RD_TitleBarButtonStyle(ui_top_font_size()*2.25f, dim_2f32(top_bar_rect).y)
            {
              UI_Signal sig = rd_chrome_build_sidebar_collapse(root_controlled_split.owner_cfg);
              wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
            }
            if(ws->chrome_niche[RD_ChromeElementKind_Menu] == RD_ChromeNiche_TitleBarLeading)
            {
              UI_Signal sig = {0};
              UI_PrefWidth(ui_em(2.25f, 1.f)) UI_HeightFill RD_TitleBarButtonStyle(ui_top_font_size()*2.25f, dim_2f32(top_bar_rect).y)
              { sig = rd_chrome_build_menu_button(ws); }
              rd_app_menus_ui(ws, rd_app_menus_list_key(sig.box->key));
              wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
            }
            if(ws->chrome_niche[RD_ChromeElementKind_WorkspacePath] == RD_ChromeNiche_TitleBarLeading)
              UI_HeightFill
            {
              UI_Signal sig = rd_chrome_build_workspace_path(root_controlled_split.owner_cfg, workspace_path_w);
              wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
            }
          }
        }
        
        
        //- rjf: right column
        UI_WidthFill UI_Row
        {
          ui_spacer(ui_pct(1, 0));

          //- rjf: trailing buttons ("b") niche — elements resolved here (ADR-0006)

          // The first of them, so the others stay put as it comes and goes.
          if(ws->chrome_niche[RD_ChromeElementKind_NoticeCount] == RD_ChromeNiche_TitleBarTrailing)
          {
            UIShell_Look look = uishell_look();
            F32 count_w = uishell_count_width(&look, ws->notices.count, 0), bar_h = dim_2f32(top_bar_rect).y;
            UI_Box *slot = &ui_nil_box;
            UI_PrefWidth(ui_px(count_w + look.space_s, 1)) UI_HeightFill { slot = ui_build_box_from_key(0, ui_key_zero()); }
            UI_Parent(slot)
            {
              F32 y = floor_f32((bar_h - look.control_h)/2);
              UI_Signal sig = uishell_count(&look, r2f32p(0, y, count_w, y + look.control_h), ws->notices.count, 0, uishell_notices_list_is_open(), uishell_notices_count_key());
              if(ui_pressed(sig)) { uishell_notices_list_toggle(ws, sig.box->key); }
              wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
            }
          }

          if(ws->chrome_niche[RD_ChromeElementKind_RevealWorkspace] == RD_ChromeNiche_TitleBarTrailing)
            UI_PrefWidth(ui_em(2.25f, 1.f)) UI_HeightFill RD_TitleBarButtonStyle(ui_top_font_size()*2.25f, dim_2f32(top_bar_rect).y)
          {
            UI_Signal sig = rd_chrome_build_reveal_workspace(window);
            wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
          }

          if(ws->chrome_niche[RD_ChromeElementKind_OverviewToggle] == RD_ChromeNiche_TitleBarTrailing)
            UI_PrefWidth(ui_em(2.25f, 1.f)) UI_HeightFill RD_TitleBarButtonStyle(ui_top_font_size()*2.25f, dim_2f32(top_bar_rect).y)
          {
            UI_Signal sig = rd_chrome_build_overview_toggle(ws);
            wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
          }

          UI_PrefWidth(ui_em(2.25f, 1.f)) UI_HeightFill RD_TitleBarButtonStyle(ui_top_font_size()*2.25f, dim_2f32(top_bar_rect).y)
          {
            UI_Signal sig = rd_chrome_build_arrange(ws);
            wm_window_push_custom_title_bar_client_area(ws->os, sig.box->rect);
          }

          ui_spacer(ui_em(title_bar_corner_em, 1.f));

          // rjf: close dropdown
          UI_Key close_ctx_menu_key = ui_key_from_stringf(ui_key_zero(), "###close_ctx_menu");
          UI_CtxMenu(close_ctx_menu_key) UI_TagF("implicit")
          {
            if(ui_clicked(rd_icon_buttonf(RD_IconKind_Window, 0, "Close Window")))
            {
              uishell_cmd("close_window");
            }
            if(ui_clicked(rd_icon_buttonf(RD_IconKind_X, 0, "Exit")))
            {
              uishell_cmd("exit");
            }
          }

          // rjf: min/max/close buttons
          if(draw_custom_title_bar_controls)
            UI_TagF("weak")
            RD_TitleBarButtonStyle(floor_f32(dim_2f32(top_bar_rect).y), dim_2f32(top_bar_rect).y)
          {
            UI_Signal min_sig = {0};
            UI_Signal max_sig = {0};
            UI_Signal cls_sig = {0};
            Vec2F32 bar_dim = dim_2f32(top_bar_rect);
            F32 button_dim = floor_f32(bar_dim.y);
            UI_PrefWidth(ui_px(button_dim, 1.f))
              UI_FontSize(ui_top_font_size()*0.75f)
            {
              min_sig = rd_icon_buttonf(RD_IconKind_WindowMinimize,  0, "##minimize");
              max_sig = rd_icon_buttonf(wm_window_facts(ws->os)->maximized ? RD_IconKind_WindowRestore : RD_IconKind_Window, 0, "##maximize");
            }
            UI_PrefWidth(ui_px(button_dim, 1.f))
              UI_FontSize(ui_top_font_size()*0.75f)
            {
              cls_sig = rd_icon_buttonf(RD_IconKind_X, 0, "##close");
            }
            if(ui_clicked(min_sig))
            {
              wm_window_set_minimized(ws->os, 1);
            }
            if(ui_clicked(max_sig))
            {
              wm_window_set_maximized(ws->os, !wm_window_facts(ws->os)->maximized);
            }
            if(ui_clicked(cls_sig))
            {
              if(ws->order_next != &rd_nil_window_state ||
                 ws->order_prev != &rd_nil_window_state)
              {
                ui_ctx_menu_open(close_ctx_menu_key, cls_sig.box->key, v2f32(0, dim_2f32(cls_sig.box->rect).y));
              }
              else
              {
                uishell_cmd("exit");
              }
            }
            wm_window_push_custom_title_bar_client_area(ws->os, min_sig.box->rect);
            wm_window_push_custom_title_bar_client_area(ws->os, max_sig.box->rect);
            wm_window_push_custom_title_bar_client_area(ws->os, pad_2f32(cls_sig.box->rect, 2.f));
          }
        }
      }
      }
    }

    ////////////////////////////
    //- rjf: @window_ui_part panel area
    //
    UI_Theme *selected_workspace_theme = rd_workspace_theme_from_cfg(workspace_mount->workspace_cfg, theme_colors, ws->theme);

    // The boundary first: the first box under the pointer takes a press, and
    // the sidebar's rows and the tool strip's buttons run under its edges.
    control_split_is_changing |= uishell_controlled_split_boundary_ui(&root_controlled_split, content_rect);
    control_split_is_changing |= uishell_tool_strip_edge_ui(ws, uishell_tool_strip_rect(&root_controlled_split, content_rect));
    // A sidebar of cards is made of what the panels are, on the ground.
    UI_TagF(on_ground && uishell_sidebar_style() != WHEELHOUSE_SIDEBAR_CARDS ? "ground" : "")
    {
      uishell_control_surface_ui(control_surface_rect, &root_controlled_split);
    }
    UI_TagF(on_ground ? "ground" : "")
    {
      uishell_tool_strip_ui(ws, uishell_tool_strip_rect(&root_controlled_split, content_rect), &root_controlled_split);
    }
    if(control_split_is_changing)
    {
      ws->window_layout_reset = 1;
    }
    // Under tabs in the title bar, which then draws nothing of its own.
    if(tabs_in_title_bar && uishell_behind->on)
    {
      UI_Rect(top_bar_rect) UI_TagF(on_ground ? "ground" : "") UI_BackgroundColor(ui_color_from_name(str8_lit("background"))) UI_FillScope(uishell_title_fill(ui_color_from_name(str8_lit("background"))))
      { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
    }
    Rng2F32 workspace_rect = uishell_controlled_split_workspace_rect(&root_controlled_split, content_rect);

    //- rjf: tabs-in-title-bar (ADR-0006, gated on a free title-bar row = native
    // menu). the *main* workspace's top extends up into the title-bar band so its
    // top-row tab strips render there; the sidebar stays below the chrome. the
    // top-row tab strips are inset by the chrome end-zones — right always (the
    // workspace touches the window's right edge), left by however much the
    // leading chrome (decorations + leading buttons) overhangs the sidebar.
    // when the sidebar is wider than the leading chrome the strip already clears
    // it (inset 0); when collapsed the sidebar is 0-wide so the inset is the
    // full leading extent. previews & zoom builds are unaffected.
    // (tabs_in_title_bar computed up at the top bar.)
    Rng2F32 main_workspace_rect = workspace_rect;
    F32 main_tab_inset_left = 0.f;
    F32 main_tab_inset_right = 0.f;
    if(tabs_in_title_bar)
    {
      main_workspace_rect.p0.y = top_bar_rect.p0.y;
      main_tab_inset_right = ws->chrome_trailing_px;
      main_tab_inset_left = Max(0.f, ws->chrome_leading_px - main_workspace_rect.p0.x);
    }

    ws->workspace_surface_entry_count = 0;
    ws->active_workspace_surface_entry = 0; // 0 = direct (non-surface) render; set per-entry below
    //- the overview (uishell_overview.c): the core flies a camera over one
    // scene of the window's workspaces. whenever it isn't at rest on the
    // current workspace, children build as surfaces & the region draws
    // through the scene. the cover flow keeps its own open/close easing
    UIShell_Overview overview = uishell_overview_begin(ws, workspace_mount->owner_cfg, main_workspace_rect, uishell_overview_motion());
    if(DEV_coverflow_overview)
    {
      F32 zoom_target = (F32)!!ws->workspace_zoom_open;
      ws->workspace_zoom_t += rd_state->menu_animation_rate*(zoom_target - ws->workspace_zoom_t);
      if(abs_f32(ws->workspace_zoom_t - zoom_target) < 0.005f)
      {
        ws->workspace_zoom_t = zoom_target;
      }
      else
      {
        rd_request_frame();
      }
    }
    F32 workspace_zoom_t = ws->workspace_zoom_t;
    B32 workspace_zoom_open = (DEV_coverflow_overview ? (ws->workspace_zoom_open || workspace_zoom_t > 0.f) : overview.through_scene);

    //- the workspace-content subrect of the (window-sized, padded) wrapper
    // surfaces; every consumer that presents a workspace preview crops with it,
    // so the transparent sidebar strip never rides along. main_workspace_rect is
    // the content region: it equals workspace_rect, except its top is raised into
    // the title-bar band when tabs-in-title-bar — so the crop includes the raised
    // tab strip (the tab strip is workspace content; window chrome that impinges
    // on the band is a separate composited layer & legitimately not in here).
    {
      Rng2F32 wrapper_surf_rect = pad_2f32(window_rect, 2.f);
      Vec2F32 wrapper_surf_dim = dim_2f32(wrapper_surf_rect);
      if(wrapper_surf_dim.x > 0 && wrapper_surf_dim.y > 0)
      {
        ws->workspace_content_uv = r2f32p((main_workspace_rect.x0 - wrapper_surf_rect.x0)/wrapper_surf_dim.x,
                                          (main_workspace_rect.y0 - wrapper_surf_rect.y0)/wrapper_surf_dim.y,
                                          (main_workspace_rect.x1 - wrapper_surf_rect.x0)/wrapper_surf_dim.x,
                                          (main_workspace_rect.y1 - wrapper_surf_rect.y0)/wrapper_surf_dim.y);
      }
    }
    // workspace surfaces build whenever something demands the previews: the
    // zoom view, or any consumer that registered a preview demand recently
    // (the control surface rows do, every frame they're visible) - no toggle
    B32 workspace_previews_demanded = 0;
    for(RD_WorkspacePreviewDemand *d = ws->first_workspace_preview_demand; d != 0; d = d->next)
    {
      if(d->width_pt > 0 && d->frame_index + 2 >= rd_state->frame_index)
      {
        workspace_previews_demanded = 1;
        break;
      }
    }
    B32 want_workspace_surfaces = (workspace_zoom_open || workspace_previews_demanded);
    ws->workspace_surface_entries = push_array(rd_frame_arena(), RD_WorkspaceSurfaceEntry, root_controlled_split.inventory.count + 1);
    if(want_workspace_surfaces && workspace_mount->owner_cfg != &cfg_nil_node)
    {
      //- visible workspace: builds through its surface & composites to the
      // stage as the normal UI. in the zoom view it instead becomes one
      // preview-scale child among the others below. wrappers are keyed by the
      // mount's owner id (a workspace cfg, or the window itself for the
      // implicit workspace) & span the window origin so the absolutely-
      // positioned panel boxes inside keep their coordinates
      if(!workspace_zoom_open)
      {
        U64 workspace_id = workspace_mount->owner_cfg->id;
        UI_Key wrapper_key = rd_workspace_surface_key(workspace_id);
        ui_set_next_rect(window_rect);
        UI_Box *wrapper = ui_build_box_from_key(UI_BoxFlag_RenderToSurface, wrapper_key);
        uishell_placement_annotate_workspace(wrapper, workspace_mount->owner_cfg, UI_AnnotationFlag_Selected);
        ws->workspace_surface_entries[ws->workspace_surface_entry_count] = (RD_WorkspaceSurfaceEntry){wrapper_key.u64[0], workspace_id, 1};
        ws->active_workspace_surface_entry = &ws->workspace_surface_entries[ws->workspace_surface_entry_count];
        ws->workspace_surface_entry_count += 1;
        rd_workspace_surface_contribute_version(selected_workspace_theme != 0 ? selected_workspace_theme->hash : 0);
        UI_ThemeScope(selected_workspace_theme) UI_Parent(wrapper)
        {
          rd_panel_area_ui(scratch, main_workspace_rect, window_rect, ws, workspace_mount, window_is_focused, query_is_open, main_tab_inset_left, main_tab_inset_right, tabs_in_title_bar);
        }
        ws->active_workspace_surface_entry = 0;
      }

      //- build the other Materialized children as ordinary container children
      // (per ADR-0005): everything in them runs; they render into their own
      // reduced-res surfaces (never composited to the stage), input-inert &
      // focus-off - not hidden, visible at preview scale (sidebar rows, zoom).
      // through the overview's scene, only those the camera sees build
      for(UIShell_MaterializedWorkspace *child = root_controlled_split.inventory.first;
          child != 0 && ws->workspace_surface_entry_count < root_controlled_split.inventory.count + 1;
          child = child->next)
      {
        if(child->mount.owner_cfg == &cfg_nil_node ||
           (!workspace_zoom_open && (child->mount.owner_cfg == workspace_mount->owner_cfg ||
                                    !rd_workspace_preview_is_demanded(ws, child->id))) ||
           (workspace_zoom_open && !DEV_coverflow_overview &&
            !uishell_overview_shows(&overview, workspace_mount->owner_cfg, child->id) &&
            !rd_workspace_preview_is_demanded(ws, child->id)))
        {
          continue;
        }
        UI_Key child_key = rd_workspace_surface_key(child->id);
        ui_set_next_rect(window_rect);
        UI_Box *child_wrapper = ui_build_box_from_key(UI_BoxFlag_RenderToSurface|UI_BoxFlag_IgnoreInteraction, child_key);
        // Built for its preview: the overview places its tile instead.
        uishell_placement_annotate_workspace(child_wrapper, child->mount.owner_cfg, UI_AnnotationFlag_Hidden);
        // the zoom view's selected child renders at full resolution: its
        // composite interpolates to/from the full workspace presentation, &
        // sharing the normal wrapper's texture size makes the handoff seamless
        B32 child_full_res = (workspace_zoom_open && child->mount.owner_cfg == workspace_mount->owner_cfg);
        // a switch's flight is drawn through the scene, but the workspace it
        // lands on already has the keyboard
        B32 child_focused = (child_full_res && !ws->workspace_zoom_open && !DEV_coverflow_overview);
        ws->workspace_surface_entries[ws->workspace_surface_entry_count] = (RD_WorkspaceSurfaceEntry){child_key.u64[0], child->id, 0, child_full_res};
        ws->active_workspace_surface_entry = &ws->workspace_surface_entries[ws->workspace_surface_entry_count];
        ws->workspace_surface_entry_count += 1;
        UI_Theme *child_workspace_theme = rd_workspace_theme_from_cfg(child->mount.workspace_cfg, theme_colors, ws->theme);
        rd_workspace_surface_contribute_version(child_workspace_theme != 0 ? child_workspace_theme->hash : 0);
        UI_ThemeScope(child_workspace_theme) UI_Parent(child_wrapper) UI_Focus(child_focused ? UI_FocusKind_Null : UI_FocusKind_Off)
        {
          // render the same layout as the visible workspace (raised tab strip +
          // insets when tabs-in-title-bar) so every workspace's preview matches
          // how it presents when active. degrades to the plain workspace_rect
          // layout when the setting is off (main_workspace_rect == workspace_rect,
          // insets 0). the content_uv crop (below) follows the same rect.
          rd_panel_area_ui(scratch, main_workspace_rect, window_rect, ws, &child->mount, child_focused && window_is_focused, 0, main_tab_inset_left, main_tab_inset_right, tabs_in_title_bar);
        }
        ws->active_workspace_surface_entry = 0;
      }

      //- zoom view: present every child as a clickable tile in the workspace
      // region; clicking a tile selects that workspace & zooms back in
      if(workspace_zoom_open)
      {
        U64 tile_count = 0;
        for(UIShell_MaterializedWorkspace *child = root_controlled_split.inventory.first; child != 0; child = child->next)
        {
          tile_count += (child->mount.owner_cfg != &cfg_nil_node);
        }
        if(tile_count != 0 && DEV_coverflow_overview)
        {
          //- cover flow: the same overview, projected as a row of 3d cards;
          // workspace surfaces are the card faces, a faded mirrored quad per
          // card reads as a floor reflection. row position eases toward the
          // selected child's index, so selecting a side card slides the row.
          U64 selected_idx = 0;
          {
            U64 idx_iter = 0;
            for(UIShell_MaterializedWorkspace *child = root_controlled_split.inventory.first; child != 0; child = child->next)
            {
              if(child->mount.owner_cfg == &cfg_nil_node) { continue; }
              if(child->mount.owner_cfg == workspace_mount->owner_cfg)
              {
                selected_idx = idx_iter;
              }
              idx_iter += 1;
            }
          }
          F32 cf_target = (F32)selected_idx;
          ws->workspace_coverflow_t += rd_state->menu_animation_rate*(cf_target - ws->workspace_coverflow_t);
          if(abs_f32(ws->workspace_coverflow_t - cf_target) < 0.005f)
          {
            ws->workspace_coverflow_t = cf_target;
          }
          else
          {
            rd_request_frame();
          }

          //- camera: distance fits the centered card; cards are unit-height,
          // window-aspect-width quads at the origin row
          Vec2F32 region_dim = dim_2f32(workspace_rect);
          // cards show the workspace-content subrect of the wrapper surfaces; the
          // card aspect & texcoords both come from it, so no transparent sidebar/
          // padding band rides along (it depth-killed whatever stacked behind it)
          Rng2F32 content_uv = ws->workspace_content_uv;
          F32 card_aspect = (region_dim.y > 0 ? region_dim.x/region_dim.y : 1.6f);
          F32 cw = card_aspect;
          F32 fov = rd_tweak_f32_range("coverflow_fov", 0.098558f, 0.02f, 0.2f); // NOTE: trig here is in TURNS (base_math convention): 0.10 = 36 degrees
          F32 region_aspect = (region_dim.y > 0 ? region_dim.x/region_dim.y : 1.6f);
          F32 eye_z = (cw*rd_tweak_f32_range("coverflow_zoom_fit", 1.2239f, 0.3f, 2.f))/tan_f32(fov*0.5f);
          F32 row_y = rd_tweak_f32_range("coverflow_row_y", 0.494243f, 0.f, 1.5f);
          // NOTE: the view is a bare translation - camera on the -z side at
          // (0, cam_y, -eye_z), +x right, +y up, scene receding toward +z, which
          // is what make_perspective_4x4f32 expects (w' = +z). the inherited
          // make_look_at_4x4f32 builds its basis from eye-minus-center & rotates
          // the scene 180 degrees; an axis-aligned camera needs none of it
          F32 cam_y = row_y - rd_tweak_f32_range("coverflow_cam_y_offset", 0.027191f, -0.5f, 0.5f);
          Mat4x4F32 view = make_translate_4x4f32(v3f32(0, -cam_y, eye_z));
          Mat4x4F32 projection = make_perspective_4x4f32(fov, region_aspect, 0.1f, 100.f);
          Mat4x4F32 proj_view = mul_4x4f32(projection, view);

          //- collect cards & their transforms
          RD_CoverFlowDrawData *cf_data = push_array(ui_build_arena(), RD_CoverFlowDrawData, 1);
          cf_data->view = view;
          cf_data->projection = projection;
          rd_coverflow_meshes(&cf_data->card_vertices, &cf_data->refl_vertices, &cf_data->quad_indices);
          cf_data->tex_remap = v4f32(content_uv.x0, content_uv.y0,
                                     content_uv.x1 - content_uv.x0, content_uv.y1 - content_uv.y0);
          cf_data->cards = push_array(ui_build_arena(), RD_CoverFlowCard, tile_count);
          F32 cf_center_gap = rd_tweak_f32_range("coverflow_center_gap", 0.62f, 0.2f, 1.2f);
          F32 cf_deck_gap   = rd_tweak_f32_range("coverflow_deck_gap", 0.262894f, 0.05f, 0.8f);
          F32 cf_center_z   = rd_tweak_f32_range("coverflow_center_z", 1.0f, 0.f, 3.f);
          F32 cf_deck_z     = rd_tweak_f32_range("coverflow_deck_z", 0.322589f, 0.f, 0.5f);
          F32 cf_tilt       = rd_tweak_f32_range("coverflow_tilt", 0.11125f, 0.f, 0.25f);
          F32 cf_refl_gap   = rd_tweak_f32_range("coverflow_refl_gap", 0.2f, 0.f, 0.5f);
          {
            U64 card_idx = 0;
            for(UIShell_MaterializedWorkspace *child = root_controlled_split.inventory.first; child != 0; child = child->next)
            {
              if(child->mount.owner_cfg == &cfg_nil_node) { continue; }
              UI_Key wrapper_key = rd_workspace_surface_key(child->id);
              RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, wrapper_key.u64[0]);
              //- apple-style layout (ratios from surveyed implementations): rotation
              // completes by half a step then clamps, so every side card shares one
              // tilt; x has a wide center gap then a tight deck; z dips in the center
              // zone & recedes slightly per deck card so the depth buffer reproduces
              // the center-on-top stacking css implementations fake with z-index
              F32 p = (F32)card_idx - ws->workspace_coverflow_t;
              F32 pc = Clamp(-1.f, p, 1.f);
              F32 rot_t = Clamp(-1.f, p*2.f, 1.f);
              F32 x = pc*cw*cf_center_gap + (abs_f32(p) > 1.f ? (p - pc)*cw*cf_deck_gap : 0.f);
              F32 z = abs_f32(pc)*cf_center_z + (abs_f32(p) > 1.f ? (abs_f32(p) - 1.f)*cf_deck_z : 0.f);
              F32 ry = rot_t*cf_tilt; // turns, ~50 degrees: outer edge toward the camera, inner edge tucking behind the next card inward (the classic stack)
              Mat4x4F32 xform = mul_4x4f32(make_translate_4x4f32(v3f32(x, row_y, z)),
                                           mul_4x4f32(make_rotate_4x4f32(v3f32(0, 1, 0), ry),
                                                      make_scale_4x4f32(v3f32(cw, 1.f, 1.f))));
              Mat4x4F32 refl_xform = mul_4x4f32(xform, make_translate_4x4f32(v3f32(0, -1.f - cf_refl_gap, 0)));
              rd_workspace_preview_demand_push(ws, child->id, region_dim.x*(abs_f32(p) < 0.5f ? 0.55f : 0.25f));
              cf_data->cards[card_idx].workspace_id = child->id;
              cf_data->cards[card_idx].texture = (node != 0 ? node->texture : r_handle_zero());
              cf_data->cards[card_idx].xform = xform;
              cf_data->cards[card_idx].refl_xform = refl_xform;
              cf_data->cards[card_idx].row_p = p;
              card_idx += 1;
            }
            cf_data->card_count = card_idx;
          }

          //- far-to-near draw order: row_p is monotonic across the cards array, so
          // |p|-descending order is a two-pointer walk in from both ends
          cf_data->draw_order = push_array(ui_build_arena(), U64, cf_data->card_count);
          {
            U64 lo = 0;
            U64 hi = (cf_data->card_count > 0 ? cf_data->card_count - 1 : 0);
            for(U64 order_idx = 0; order_idx < cf_data->card_count; order_idx += 1)
            {
              if(abs_f32(cf_data->cards[lo].row_p) >= abs_f32(cf_data->cards[hi].row_p))
              {
                cf_data->draw_order[order_idx] = lo;
                lo += 1;
              }
              else
              {
                cf_data->draw_order[order_idx] = hi;
                hi -= 1;
              }
            }
          }

          //- the scene box: backdrop + custom draw + input
          ui_set_next_rect(workspace_rect);
          UI_Box *cf_box = ui_build_box_from_stringf(UI_BoxFlag_Clickable|UI_BoxFlag_Scroll|UI_BoxFlag_DrawBackground, "###workspace_coverflow");
          ui_box_equip_custom_draw(cf_box, rd_workspace_coverflow_box_draw, cf_data);
          UI_Signal cf_sig = ui_signal_from_box(cf_box);
          S64 step = 0;
          if(ui_clicked(cf_sig))
          {
            //- hit test: project each card's corners through the same matrices the
            // mesh shader uses; among hits, the center-most card wins (matches the
            // visual stacking, where side cards tuck behind)
            Vec2F32 mouse = ui_mouse();
            U64 best_idx = max_U64;
            F32 best_abs_p = 0;
            for(U64 idx = 0; idx < cf_data->card_count; idx += 1)
            {
              Vec2F32 corners_screen[4];
              B32 in_front = 1;
              Vec4F32 corners_local[4] =
              {
                v4f32(-0.5f,  0.5f, 0, 1),
                v4f32( 0.5f,  0.5f, 0, 1),
                v4f32( 0.5f, -0.5f, 0, 1),
                v4f32(-0.5f, -0.5f, 0, 1),
              };
              for(U64 corner_idx = 0; corner_idx < 4; corner_idx += 1)
              {
                Vec4F32 world = rd_coverflow_transform(&cf_data->cards[idx].xform, corners_local[corner_idx]);
                Vec4F32 clip = rd_coverflow_transform(&proj_view, world);
                if(clip.w <= 0.001f) { in_front = 0; break; }
                Vec2F32 ndc = v2f32(clip.x/clip.w, clip.y/clip.w);
                corners_screen[corner_idx] = v2f32(workspace_rect.x0 + (ndc.x*0.5f + 0.5f)*region_dim.x,
                                                   workspace_rect.y0 + (0.5f - ndc.y*0.5f)*region_dim.y);
              }
              if(!in_front) { continue; }
              B32 hit = 1;
              F32 sign_ref = 0;
              for(U64 edge_idx = 0; edge_idx < 4; edge_idx += 1)
              {
                Vec2F32 a = corners_screen[edge_idx];
                Vec2F32 b = corners_screen[(edge_idx + 1)%4];
                F32 cross = (b.x - a.x)*(mouse.y - a.y) - (b.y - a.y)*(mouse.x - a.x);
                if(edge_idx == 0) { sign_ref = cross; }
                else if(cross*sign_ref < 0) { hit = 0; break; }
              }
              if(hit)
              {
                F32 abs_p = abs_f32((F32)idx - ws->workspace_coverflow_t);
                if(best_idx == max_U64 || abs_p < best_abs_p)
                {
                  best_idx = idx;
                  best_abs_p = abs_p;
                }
              }
            }
            if(best_idx != max_U64)
            {
              if(best_idx == selected_idx)
              {
                ws->workspace_zoom_open = 0;
              }
              else
              {
                step = (S64)best_idx - (S64)selected_idx;
              }
            }
          }
          if(cf_sig.scroll.y != 0 || cf_sig.scroll.x != 0)
          {
            S16 scroll_amt = (cf_sig.scroll.x != 0 ? cf_sig.scroll.x : cf_sig.scroll.y);
            step += (scroll_amt > 0 ? +1 : -1);
          }
          if(ui_key_press(0, WM_Key_Left))  { step -= 1; }
          if(ui_key_press(0, WM_Key_Right)) { step += 1; }
          if(step != 0)
          {
            S64 next_idx = Clamp(0, (S64)selected_idx + step, (S64)tile_count - 1);
            U64 idx_iter = 0;
            for(UIShell_MaterializedWorkspace *child = root_controlled_split.inventory.first; child != 0; child = child->next)
            {
              if(child->mount.owner_cfg == &cfg_nil_node) { continue; }
              if(idx_iter == (U64)next_idx)
              {
                if(child->mount.owner_cfg != workspace_mount->owner_cfg)
                {
                  uishell_cmd("select_workspace", .window = root_controlled_split.owner_cfg->id, .cfg = child->id);
                }
                break;
              }
              idx_iter += 1;
            }
          }
        }
        else if(!DEV_coverflow_overview)
        {
          uishell_overview_ui(ws, &overview, &root_controlled_split, workspace_mount->owner_cfg);
        }
      }
    }
    else
    {
      // direct build (no preview surfaces demanded — e.g. sidebar collapsed):
      // gets the same tabs-in-title-bar raise/insets as the surface path above.
      // Only while annotating, a plain box spanning the window holds the
      // workspace's annotation, as the surface path's wrapper does. Its key
      // is zero and it sits at the window's origin, so the boxes inside keep
      // their keys and rects either way.
      if(uishell_placement_annotating)
      {
        ui_set_next_rect(window_rect);
        UI_Box *direct = ui_build_box_from_key(0, ui_key_zero());
        uishell_placement_annotate_workspace(direct, workspace_mount->owner_cfg, UI_AnnotationFlag_Selected);
        ui_push_parent(direct);
      }
      UI_ThemeScope(selected_workspace_theme)
      {
        rd_panel_area_ui(scratch, main_workspace_rect, window_rect, ws, workspace_mount, window_is_focused, query_is_open, main_tab_inset_left, main_tab_inset_right, tabs_in_title_bar);
      }
      if(uishell_placement_annotating) { ui_pop_parent(); }
    }
    
    uishell_overview_end(&overview);

    ////////////////////////////
    //- rjf: @window_ui_part drag/drop cancelling
    //
    if(rd_drag_is_active() && ui_slot_press(UI_EventActionSlot_Cancel))
    {
      rd_drag_kill();
      ui_kill_action();
    }

    ////////////////////////////
    //- @window_ui_part workspace zoom view cancelling
    //
    if(ws->workspace_zoom_open && ui_slot_press(UI_EventActionSlot_Cancel))
    {
      if(DEV_coverflow_overview) { ws->workspace_zoom_open = 0; }
      else                       { uishell_overview_back(ws); }
      rd_request_frame();
    }
    
    ////////////////////////////
    //- rjf: @window_ui_part top-level font size changing
    //
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      if(evt->kind == UI_EventKind_Scroll && evt->modifiers == WM_Modifier_Ctrl)
      {
        ui_eat_event(evt);
        if(evt->delta_2f32.y < 0)
        {
          uishell_cmd("inc_window_font_size");
        }
        else if(evt->delta_2f32.y > 0)
        {
          uishell_cmd("dec_window_font_size");
        }
      }
    }
    
    uishell_sidebar_cards_dispatch(ws);
    ui_end_build();
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part animate
  //
  if(ui_animating_from_state(ws->ui))
  {
    rd_request_frame();
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part draw UI
  //
  ws->draw_bucket = dr_bucket_make();
  RD_GlassLevel glass = rd_glass_level(ws->theme);
  // Parts of the UI shown in popups (an open menu, a
  // tooltip, the cards that registered themselves) draw into their popup's
  // bucket, in its coordinates. Each group of parts takes a popup of its
  // layer, the one it had last frame if it can; a popup is its parts' extent
  // with room for their shadows.
  // Up to six parts per card (card, outline, four shadow boxes) for every
  // card the pool takes, and the menu and tooltip.
  UI_Box *popup_part_boxes[6*ArrayCount(ws->popups)];
  U64 popup_part_slots[ArrayCount(popup_part_boxes)];
  Rng2F32 popup_part_rects[ArrayCount(popup_part_boxes)];
  U64 popup_part_count = 0;
  for(U64 i = 0; i < ArrayCount(ws->popups); i++) { ws->popups[i].bucket = 0; }
  if(ws->popups_supported)
  {
    UI_PopupPart builtin[UI_MENU_LEVELS+1] = {0};
    UI_PopupPart *parts = ws->ui->first_popup_part;
    for(U32 i = UI_MENU_LEVELS; i-- > 0 && ws->ui->menu_bounds.x1 > ws->ui->menu_bounds.x0;)
    {
      UI_Menu *menu = &ws->ui->menus[i];
      if(!menu->open && menu->open_t <= 0.01f) { continue; }
      if(ui_box_is_nil(menu->root) || dim_2f32(menu->root->rect).x <= 1 || dim_2f32(menu->root->rect).y <= 1) { continue; }
      builtin[i] = (UI_PopupPart){parts, menu->key, WM_PopupLayer_Menu, menu->root, menu->root->rect};
      parts = &builtin[i];
    }
    UI_Box *tooltip_root = ws->ui->tooltip_root;
    if(ws->ui->tooltip_bounds.x1 > ws->ui->tooltip_bounds.x0 &&
       !ui_box_is_nil(tooltip_root) && !ui_box_is_nil(tooltip_root->first) && tooltip_root->rect.x0 < 10000 &&
       dim_2f32(tooltip_root->rect).x > 1 && dim_2f32(tooltip_root->rect).y > 1)
    {
      builtin[UI_MENU_LEVELS] = (UI_PopupPart){parts, tooltip_root->key, WM_PopupLayer_Tooltip, tooltip_root, tooltip_root->rect};
      parts = &builtin[UI_MENU_LEVELS];
    }
    RD_PopupSlot pool[ArrayCount(ws->popups)];
    UI_Key previous_group[ArrayCount(ws->popups)];
    for(U64 i = 0; i < ArrayCount(ws->popups); i++)
    {
      pool[i].group = ws->popups[i].group.u64[0];
      pool[i].layer = ws->popups[i].layer;
      pool[i].open = !wm_window_match(ws->popups[i].os, wm_window_zero());
      previous_group[i] = ws->popups[i].group;
    }
    RD_PopupSlotPart slot_parts[ArrayCount(popup_part_boxes)];
    UI_PopupPart *part_list[ArrayCount(popup_part_boxes)];
    U64 part_slots[ArrayCount(popup_part_boxes)];
    U64 slot_part_count = 0;
    for(UI_PopupPart *part = parts; part != 0 && slot_part_count < ArrayCount(slot_parts); part = part->next)
    {
      slot_parts[slot_part_count] = (RD_PopupSlotPart){part->group.u64[0], part->layer};
      part_list[slot_part_count++] = part;
    }
    B32 used[ArrayCount(ws->popups)];
    B32 opened[ArrayCount(ws->popups)];
    Rng2F32 extent[ArrayCount(ws->popups)];
    rd_popup_slots_assign(pool, ArrayCount(pool), slot_parts, slot_part_count, part_slots, used, opened);
    for(U64 i = 0; i < ArrayCount(ws->popups); i++)
    {
      if(opened[i])
      {
        ws->popups[i].os = wm_window_popup_open(ws->os, ws->popups[i].layer = pool[i].layer);
        ws->popups[i].r = r_handle_zero();
      }
      if(used[i])
      {
        if(ws->popups[i].shown && !ui_key_match(previous_group[i], (UI_Key){{pool[i].group}}))
        {
          wm_window_popup_place(ws->popups[i].os, 0, (Rng2F32){0}, (Rng2F32){0}, 0);
        }
        ws->popups[i].group.u64[0] = pool[i].group;
      }
    }
    B32 slot_has_extent[ArrayCount(ws->popups)] = {0};
    for(U64 k = 0; k < slot_part_count; k++)
    {
      U64 slot = part_slots[k];
      if(slot == RD_POPUP_SLOT_NONE) { continue; }
      UI_PopupPart *part = part_list[k];
      B32 seen = 0;
      for(U64 j = 0; j < popup_part_count; j++) { seen |= (popup_part_boxes[j] == part->box); }
      if(slot_has_extent[slot] && seen) { continue; }
      extent[slot] = slot_has_extent[slot] ? union_2f32(extent[slot], part->rect) : part->rect;
      slot_has_extent[slot] = 1;
      if(popup_part_count < ArrayCount(popup_part_boxes))
      {
        popup_part_boxes[popup_part_count] = part->box; popup_part_slots[popup_part_count] = slot;
        popup_part_rects[popup_part_count] = part->rect; popup_part_count++;
      }
    }
    for(U64 i = ArrayCount(ws->popups); i-- > 0;)
    {
      if(!used[i] && ws->popups[i].shown)
      {
        ws->popups[i].shown = 0;
        wm_window_popup_place(ws->popups[i].os, 0, (Rng2F32){0}, (Rng2F32){0}, 0);
      }
    }
    for(U32 layer = WM_PopupLayer_Card; layer <= WM_PopupLayer_Tooltip; layer++)
    for(U64 i = 0; i < ArrayCount(ws->popups); i++)
    {
      if(used[i] && ws->popups[i].layer == layer)
      {
        F32 margin = 16.f;
        Vec2F32 offset = ui_popup_offset(ws->popups[i].group, layer);
        // Keep requesting the natural position so the compositor's adjustment
        // does not become the next request.
        Rng2F32 r = shift_2f32(extent[i], scale_2f32(offset, -1));
        Rng2F32 requested = r2f32p(floor_f32(r.x0-margin), floor_f32(r.y0-margin), ceil_f32(r.x1+margin), ceil_f32(r.y1+margin));
        ws->popups[i].requested_rect = requested;
        ws->popups[i].bucket = dr_bucket_make();
        ws->popups[i].shown = 1;
        Rng2F32 anchor = {0};
        U32 adjust = WM_PopupAdjust_SlideX|WM_PopupAdjust_SlideY;
        if(layer != WM_PopupLayer_Card) { adjust |= WM_PopupAdjust_FlipY; }
        if(layer == WM_PopupLayer_Menu)
        {
          UI_Menu *menu = ws->ui->menus;
          for EachElement(m, ws->ui->menus) { if(ui_key_match(ws->ui->menus[m].key, ws->popups[i].group)) { menu = &ws->ui->menus[m]; break; } }
          UI_Box *anchor_box = ui_box_from_key(menu->anchor_key);
          // Opened at a point, it flips around that point.
          if(!ui_box_is_nil(anchor_box)) { anchor = anchor_box->rect; }
          else if(ui_key_match(menu->anchor_key, ui_key_zero()))
          { anchor.p0 = menu->anchor_off; anchor.p1 = add_2f32(anchor.p0, v2f32(1, 1)); }
          // What it was opened on is gone, and it stays where that was.
          else { anchor.p0 = menu->anchor_last_pos; anchor.p1 = add_2f32(anchor.p0, v2f32(1, 1)); }
          // One beside another flips over to that one's other side.
          if(menu != ws->ui->menus)
          {
            anchor.x0 = menu[-1].root->rect.x0;
            anchor.x1 = menu[-1].root->rect.x1;
            adjust = WM_PopupAdjust_FlipX|WM_PopupAdjust_SlideX|WM_PopupAdjust_SlideY;
          }
        }
        wm_window_popup_place(ws->popups[i].os, 1, requested, anchor, adjust);
        {
          Rng2F32 input[ArrayCount(popup_part_rects)];
          U64 input_count = 0;
          for(U64 k = 0; k < popup_part_count; k++)
          {
            if(popup_part_slots[k] == i) { input[input_count++] = shift_2f32(popup_part_rects[k], scale_2f32(offset, -1)); }
          }
          wm_window_popup_input(ws->popups[i].os, input, input_count);
        }
        Rng2F32 actual = wm_window_popup_rect(ws->popups[i].os);
        ws->popups[i].actual_rect = actual;
        if(actual.x1 <= actual.x0 || actual.y1 <= actual.y0) { continue; }
        if(r_handle_match(ws->popups[i].r, r_handle_zero())) { ws->popups[i].r = r_window_equip(ws->popups[i].os); }
        Vec2F32 next_offset = sub_2f32(actual.p0, requested.p0);
        if(next_offset.x != offset.x || next_offset.y != offset.y) { rd_request_frame(); }
        // The window manager blurs what's behind the blurred part, as the
        // in-window blur pass can't see past the window.
        UI_Box *b = &ui_nil_box;
        Rng2F32 blur_rect = {0};
        for(U64 k = 0; k < popup_part_count && ui_box_is_nil(b); k++)
        {
          if(popup_part_slots[k] != i) { continue; }
          UI_Box *p = popup_part_boxes[k];
          // A part's rect has what it draws past its box: a card's header.
          if(p->flags & UI_BoxFlag_DrawBackgroundBlur) { b = p; blur_rect = popup_part_rects[k]; }
          else if(!ui_box_is_nil(p->first) && p->first->flags & UI_BoxFlag_DrawBackgroundBlur) { b = p->first; blur_rect = b->rect; }
        }
        B32 blur = (!ui_box_is_nil(b) && b->blur_size > 0 && glass.glass >= RD_Glass_Blur);
        wm_window_popup_blur(ws->popups[i].os, blur ? blur_rect : r2f32p(0, 0, 0, 0),
                             blur ? Max(b->corner_radii[Corner_00], b->corner_radii[Corner_01]) : 0,
                             blur ? Clamp(0.f, 1-b->transparency, 1.f) : 0, uishell_look_luminance(b->background_color) < 0.2f);
      }
    }
  }
  else
  {
    for(U64 i = ArrayCount(ws->popups); i-- > 0;)
    {
      if(ws->popups[i].shown)
      {
        ws->popups[i].shown = 0;
        wm_window_popup_place(ws->popups[i].os, 0, (Rng2F32){0}, (Rng2F32){0}, 0);
      }
    }
  }
  DR_BucketScope(ws->draw_bucket)
    ProfScope("draw UI")
  {
    Temp scratch = scratch_begin(0, 0);
    F32 box_squish_epsilon = 0.001f;
    Rng2F32 window_rect = wm_window_facts(ws->os)->client_rect;
    
    //- rjf: unpack settings
    F32 rounded_corner_amount = rd_setting_f32_from_name(str8_lit("rounded_corner_amount"));
    F32 border_softness = 1.f;
    // Thin outlines need a one-backing-pixel antialiasing transition. Keep
    // background softness independent: using its two-point transition for a
    // one-point stroke spreads both edges together and weakens the border.
    F32 stroke_softness = 0.5f/Max(1.f, wm_window_facts(ws->os)->backing_scale);
    // `liquid` draws as `blur` until the lens lands.
    B32 do_background_blur = (glass.glass >= RD_Glass_Blur);
    B32 do_drop_shadows = 
      rd_setting_b32_from_name(str8_lit("drop_shadows"));
    Vec4F32 base_background_color = uishell_look().ground;
    Vec4F32 base_border_color = ui_color_from_name(str8_lit("border"));
    Vec4F32 drop_shadow_color = ui_color_from_name(str8_lit("drop_shadow"));
    
    //- rjf: set up heatmap buckets
    F32 heatmap_bucket_size = 32.f;
    U64 *heatmap_buckets = 0;
    U64 heatmap_bucket_pitch = 0;
    U64 heatmap_bucket_count = 0;
    if(DEV_draw_ui_box_heatmap)
    {
      Rng2F32 rect = wm_window_facts(ws->os)->client_rect;
      Vec2F32 size = dim_2f32(rect);
      Vec2S32 buckets_dim = v2s32((S32)(size.x/heatmap_bucket_size), (S32)(size.y/heatmap_bucket_size));
      heatmap_bucket_pitch = buckets_dim.x;
      heatmap_bucket_count = buckets_dim.x*buckets_dim.y;
      heatmap_buckets = push_array(scratch.arena, U64, heatmap_bucket_count);
    }
    
    //- rjf: draw background color
    // The border follows the corners the OS rounds the window to: square, it
    // runs off where they curve and the window is clipped.
    F32 window_corner_radius = wm_window_facts(ws->os)->corner_radius;
    {
      uishell_behind_draw(ws);
      if(!ws->behind || !ws->behind->on) { dr_rect(wm_window_facts(ws->os)->client_rect, base_background_color, window_corner_radius, 0, 0); }
      uishell_behind_window_draw(ws, wm_window_facts(ws->os)->client_rect, window_corner_radius);
    }
    
    //- rjf: draw window border
    // Where the OS rounds the window it also draws its edge; a border of our
    // own just inside it doubles the edge.
    if(window_corner_radius == 0.f)
    {
      dr_rect(wm_window_facts(ws->os)->client_rect, base_border_color, 0, 1.f, border_softness*0.5f);
    }
    
    //- rjf: recurse & draw
    U64 total_heatmap_sum_count = 0;
    UI_Box *hover_debug_box = &ui_nil_box;
    UI_Box *surface_box_stack[8] = {0};
    RD_SurfaceCacheNode *surface_node_stack[8] = {0};
    B32 surface_child_changed_stack[8] = {0};
    U64 surface_box_count = 0;
    if(rd_state->preview_render_budget) { rd_workspace_surface_schedule(ws); }
    B32 in_popup = 0;
    UI_Box *popup_box = &ui_nil_box;
    // An image's walk draws a popup part where the window lays it out, as
    // its popup shows it: unclipped by the window, which it can lie past.
    UI_Box *capture_popup_box = &ui_nil_box;
    Vec2F32 popup_origin = {0};
    // A preview's `rec` is kept in `nest`, so its pops run once its
    // source's subtree ends, as if the source had been its children.
    UI_Box *walk_root = ui_root_from_state(ws->ui);
    B32 capture = 0;
    struct { UI_Box *box; UI_BoxRec rec; UI_Box *root; } nest[UISHELL_CAPTURE_NEST];
    U64 nest_count = 0;
    UI_BoxRec rec = {0};
    B32 defer_surface = 0;
    B32 skipped = 0;
    draw_walk:;
    for(UI_Box *box = walk_root;;)
    {
      if(ui_box_is_nil(box))
      {
        if(nest_count == 0) { break; }
        // A preview's source is drawn: on from the preview, as after its
        // custom draw.
        nest_count -= 1;
        uishell_capture_nest_end();
        box = nest[nest_count].box;
        rec = nest[nest_count].rec;
        walk_root = nest[nest_count].root;
        defer_surface = 0;
        skipped = 0;
        goto end_box_draw;
      }

      // A popup part's subtree draws into its popup's bucket.
      if(!in_popup && !capture)
      {
        for(U64 k = 0; k < popup_part_count; k++)
        {
          if(popup_part_boxes[k] != box || ws->popups[popup_part_slots[k]].bucket == 0) { continue; }
          popup_origin = ws->popups[popup_part_slots[k]].actual_rect.p0;
          dr_push_bucket(ws->popups[popup_part_slots[k]].bucket);
          dr_push_xform2d(make_translate_3x3f32(v2f32(-popup_origin.x, -popup_origin.y)));
          popup_box = box;
          in_popup = 1;
          break;
        }
      }

      // rjf: get corner radii
      F32 box_corner_radii[Corner_COUNT] =
      {
        ui_corner_radius_fit(box->rect, box->corner_radii[Corner_00]*rounded_corner_amount),
        ui_corner_radius_fit(box->rect, box->corner_radii[Corner_01]*rounded_corner_amount),
        ui_corner_radius_fit(box->rect, box->corner_radii[Corner_10]*rounded_corner_amount),
        ui_corner_radius_fit(box->rect, box->corner_radii[Corner_11]*rounded_corner_amount),
      };
      
      // rjf: get recursion
      rec = ui_box_rec_df_post(box, capture ? walk_root : &ui_nil_box);
      defer_surface = 0;
      RD_WorkspaceSurfaceEntry *preview_entry = rd_workspace_surface_entry_from_box_key(ws, box->key.u64[0]);
      if(!capture && rd_state->preview_render_budget && preview_entry != 0 && preview_entry->defer_render)
      {
        defer_surface = 1;
        RD_SurfaceCacheNode *node = rd_window_surface_node_lookup(ws, box->key.u64[0]);
        if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->surface_deferred++; }
        // Leave completed pixels intact and avoid submitting nested surfaces.
        if(node != 0) { node->last_use_frame_index = rd_state->frame_index; }
        rec = ui_box_rec_df_skip_children(box, &ui_nil_box, OffsetOf(UI_Box, prev));
        rd_request_frame();
      }

      B32 blanked = (capture && uishell_capture_blanks(box, nest_count));
      skipped = (blanked || (capture && uishell_capture_skips(ws, box, walk_root)));
      if(blanked) { uishell_capture_placeholder(box); }
      if(skipped) { rec = ui_box_rec_df_skip_children(box, walk_root, OffsetOf(UI_Box, prev)); }
      // Popup parts are the window's own boxes, never inside a preview's
      // source, so only the outer walk meets them.
      if(capture && !skipped && nest_count == 0 && ui_box_is_nil(capture_popup_box))
      {
        for(U64 k = 0; k < popup_part_count; k++)
        {
          if(popup_part_boxes[k] != box) { continue; }
          // An empty clip is the bucket's "none", as the popup's own is.
          dr_push_clip(r2f32p(0, 0, 0, 0));
          capture_popup_box = box;
          break;
        }
      }

      if(defer_surface || skipped) { goto end_box_draw; }
      
      // rjf: sum to box heatmap
      if(DEV_draw_ui_box_heatmap)
      {
        Vec2F32 center = center_2f32(box->rect);
        Vec2S32 p = v2s32(center.x / heatmap_bucket_size, center.y / heatmap_bucket_size);
        U64 bucket_idx = p.y * heatmap_bucket_pitch + p.x;
        if(bucket_idx < heatmap_bucket_count)
        {
          heatmap_buckets[bucket_idx] += 1;
          total_heatmap_sum_count += 1;
        }
      }
      
      // rjf: grab if debug
      if(box->flags & UI_BoxFlag_Debug && contains_2f32(box->rect, ui_mouse()))
      {
        hover_debug_box = box;
      }
      
      // rjf: push transparency
      if(box->transparency != 0)
      {
        dr_push_transparency(box->transparency);
      }
      
      // rjf: push squish
      if(box->squish > box_squish_epsilon)
      {
        Vec2F32 box_dim = dim_2f32(box->rect);
        Vec2F32 anchor_off = {0};
        if(box->flags & UI_BoxFlag_SquishAnchored)
        {
          anchor_off.x = box_dim.x/2.f;
        }
        else
        {
          anchor_off.y = -box_dim.y/8.f;
        }
        Mat3x3F32 box2origin_xform = make_translate_3x3f32(v2f32(-box->rect.x0 - box_dim.x/2 + anchor_off.x, -box->rect.y0 + anchor_off.y));
        Mat3x3F32 scale_xform = make_scale_3x3f32(v2f32(1-box->squish, 1-box->squish));
        Mat3x3F32 origin2box_xform = make_translate_3x3f32(v2f32(box->rect.x0 + box_dim.x/2 - anchor_off.x, box->rect.y0 - anchor_off.y));
        Mat3x3F32 xform = mul_3x3f32(origin2box_xform, mul_3x3f32(scale_xform, box2origin_xform));
        // Composed with the transform already in place: a popup's offset, or
        // the identity a bucket's transform stack starts with.
        dr_push_xform2d(mul_3x3f32(dr_top_xform2d(), xform));
        dr_push_tex2d_sample_kind(R_Tex2DSampleKind_Linear);
      }
      
      // An image's render has no surface to scale, so its draws are.
      if(capture && ui_box_is_scaled(box))
      {
        dr_push_xform2d(mul_3x3f32(dr_top_xform2d(), ui_xform_from_scaled_box(box)));
        dr_push_tex2d_sample_kind(R_Tex2DSampleKind_Linear);
      }

      // rjf: draw drop shadow
      if(do_drop_shadows && box->flags & UI_BoxFlag_DrawDropShadow)
      {
        Rng2F32 drop_shadow_rect = shift_2f32(pad_2f32(box->rect, 8), v2f32(4, 4));
        R_Rect2DInst *inst = dr_rect(drop_shadow_rect, drop_shadow_color, 0.8f, 0, 8.f);
        MemoryCopyArray(inst->corner_radii, box_corner_radii);
      }
      
      // rjf: blur background
      // Inside a surface bracket the blur is of that surface, in place, and
      // the draws after it carry on into the surface (dr_blur, #909).
      if(do_background_blur && box->flags & UI_BoxFlag_DrawBackgroundBlur && !in_popup && !capture)
      {
        R_PassParams_Blur *params = dr_blur(pad_2f32(box->rect, 1.f), box->blur_size*(1-box->transparency), 0);
        MemoryCopyArray(params->corner_radii, box_corner_radii);
      }

      // begin offscreen surface -> this box & its subtree draw into a cached
      // render-target texture keyed by the box's key, composited back at its rect on pop
      // An image's render draws straight into its own texture.
      if(box->flags & UI_BoxFlag_RenderToSurface && !capture &&
         !ui_key_match(box->key, ui_key_zero()) &&
         surface_box_count < ArrayCount(surface_box_stack))
      {
        Rng2F32 surface_rect = pad_2f32(box->rect, 2.f);
        RD_WorkspaceSurfaceEntry *ws_entry = rd_workspace_surface_entry_from_box_key(ws, box->key.u64[0]);
        Vec2S32 size_px = rd_workspace_surface_size(ws, ws_entry, surface_rect);
        RD_SurfaceCacheNode *node = rd_window_surface_node_from_key(ws, box->key.u64[0], size_px);
        if(node != 0 && !r_handle_match(node->texture, r_handle_zero()))
        {
          surface_box_stack[surface_box_count] = box;
          surface_node_stack[surface_box_count] = node;
          surface_child_changed_stack[surface_box_count] = 0;
          surface_box_count += 1;
          if(surface_box_count == 1) { uishell_fill_changed = 0; }
          dr_surface_begin(node->texture, surface_rect);
        }
      }
      
      // rjf: compute effective active t
      F32 effective_active_t = box->active_t;
      if(!(box->flags & UI_BoxFlag_DrawActiveEffects))
      {
        effective_active_t = 0;
      }
      F32 t = box->hot_t*(1-effective_active_t);
      
      // rjf: compute background color
      // A floating surface (a menu, a hover card, a View's bar) is drawn as
      // the glass level says: opaque at off, nearer opaque under reduce
      // transparency.
      Vec4F32 box_background_color = box->background_color;
      B32 glass_box = (box->flags & UI_BoxFlag_DrawDropShadow &&
                       box->flags & (UI_BoxFlag_DrawBackgroundBlur|UI_BoxFlag_Floating));
      if(glass_box && (glass.glass == RD_Glass_Off || (glass.opaque_menus && ui_box_is_menu(ws->ui, box))))
      {
        box_background_color.w = 1.f;
      }
      else if(glass_box && glass.more_opaque)
      {
        box_background_color.w += (1.f - box_background_color.w)*0.6f;
      }
      
      // rjf: draw background
      if(box->flags & UI_BoxFlag_DrawBackground)
      {
        Rng2F32 box_bg_rect = r2f32p(box->rect.x0 + box->visual_margin.x,
                                     box->rect.y0 + box->visual_margin.y,
                                     box->rect.x1 - box->visual_margin.x,
                                     box->rect.y1 - box->visual_margin.y);
        
        // rjf: hot effect extension (drop shadow)
        if(box->flags & UI_BoxFlag_DrawHotEffects)
        {
          Rng2F32 drop_shadow_rect = shift_2f32(pad_2f32(box_bg_rect, 8), v2f32(4, 4));
          Vec4F32 color = drop_shadow_color;
          color.w *= t*box_background_color.w;
          dr_rect(drop_shadow_rect, color, 0.8f, 0, 8.f);
        }
        
        // rjf: draw background
        // One with an outline, or a shadow round it, ends where they start: a
        // softer edge would show past them as a pale rim.
        B32 edged = !!(box->flags & (UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawDropShadow|UI_BoxFlag_DrawBackgroundBlur));
        F32 fill_softness = edged ? stroke_softness : border_softness;
        if(uishell_fill_is(box->fill, box_background_color))
        {
          uishell_fill_draw(box->fill, pad_2f32(box_bg_rect, fill_softness), box_background_color, 0, box_corner_radii, 0, fill_softness);
        }
        else
        {
          R_Rect2DInst *inst = dr_rect(pad_2f32(box_bg_rect, fill_softness), box_background_color, 0, 0, fill_softness);
          MemoryCopyArray(inst->corner_radii, box_corner_radii);
        }
        
        // increase contrast: an opaque floating surface is edged, so it stands
        // apart from what it covers without the blur and shadow doing so
        if(glass_box && glass.border)
        {
          Vec4F32 edge_color = base_border_color;
          edge_color.w = 1.f;
          R_Rect2DInst *edge = dr_rect(box_bg_rect, edge_color, 0, 1.f, stroke_softness);
          MemoryCopyArray(edge->corner_radii, box_corner_radii);
        }
        
        // rjf: hot effect extension
        if(box->flags & UI_BoxFlag_DrawHotEffects)
        {
          B32 is_hot = (!ui_key_match(box->key, ui_key_zero()) &&
                        (ui_key_match(box->key, ui_hot_key()) || ui_menu_opened_from(box->key)));
          Vec4F32 hover_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("hover"));
          
          // rjf: brighten
          if(is_hot)
          {
            // The same visible step on light and dark backgrounds; upstream's
            // fixed 1.5% is invisible on light ones. Under a see-through box
            // is the nearest background drawn behind it (the title bar's, a
            // menu's), not the window's.
            Vec4F32 behind = base_background_color;
            for(UI_Box *p = box->parent; !ui_box_is_nil(p); p = p->parent)
            {
              if(p->flags & UI_BoxFlag_DrawBackground && p->background_color.w > 0)
              {
                behind = mix_4f32(base_background_color, p->background_color, p->background_color.w);
                break;
              }
            }
            Vec4F32 under = mix_4f32(behind, box_background_color, box_background_color.w);
            Vec4F32 color = hover_color;
            color.w *= rd_hover_alpha(hover_color, under, RD_HoverBrightnessStep);
            R_Rect2DInst *inst = dr_rect(pad_2f32(box_bg_rect, 1.f), v4f32(0, 0, 0, 0), 0, 0, border_softness*1.f);
            inst->colors[Corner_00] = color;
            inst->colors[Corner_10] = color;
            inst->colors[Corner_01] = color;
            inst->colors[Corner_11] = color;
            MemoryCopyArray(inst->corner_radii, box_corner_radii);
          }
          
          // rjf: soft circle around mouse
#if 0
          if(box->hot_t > 0.01f && dim_2f32(box->rect).x > box->font_size*8.f) DR_ClipScope(intersect_2f32(box_bg_rect, dr_top_clip()))
          {
            Vec4F32 color = hover_color;
            color.w *= 0.025f;
            if(!is_hot)
            {
              color.w *= t;
            }
            Vec2F32 center = ui_mouse();
            Vec2F32 box_dim = dim_2f32(box->rect);
            F32 max_dim = Max(box_dim.x, box_dim.y);
            F32 radius = box->font_size*24.f;
            radius = Min(max_dim, radius);
            dr_rect(pad_2f32(r2f32(center, center), radius*2.f), color, radius, 0, radius/2.f);
          }
#endif
        }
        
        // rjf: active effect extension
        if(box->flags & UI_BoxFlag_DrawActiveEffects)
        {
          Vec4F32 shadow_color = drop_shadow_color;
          shadow_color.w *= 0.5f*box->active_t;
          Vec2F32 shadow_size =
          {
            .x = (box_bg_rect.x1 - box_bg_rect.x0)*0.60f*box->active_t,
            .y = (box_bg_rect.y1 - box_bg_rect.y0)*0.60f*box->active_t,
          };
          shadow_size.x = Clamp(0, shadow_size.x, box->font_size*2.f);
          shadow_size.y = Clamp(0, shadow_size.y, box->font_size*2.f);
          
          // rjf: top -> bottom dark effect
          {
            R_Rect2DInst *inst = dr_rect(r2f32p(box_bg_rect.x0, box_bg_rect.y0, box_bg_rect.x1, box_bg_rect.y0 + shadow_size.y), v4f32(0, 0, 0, 0), 0, 0, 1.f);
            inst->colors[Corner_00] = inst->colors[Corner_10] = shadow_color;
            inst->colors[Corner_01] = inst->colors[Corner_11] = v4f32(0.f, 0.f, 0.f, 0.0f);
            MemoryCopyArray(inst->corner_radii, box_corner_radii);
          }
          
          // rjf: bottom -> top light effect
          {
            R_Rect2DInst *inst = dr_rect(r2f32p(box_bg_rect.x0, box_bg_rect.y1 - shadow_size.y, box_bg_rect.x1, box_bg_rect.y1), v4f32(0, 0, 0, 0), 0, 0, 1.f);
            inst->colors[Corner_00] = inst->colors[Corner_10] = v4f32(0, 0, 0, 0);
            inst->colors[Corner_01] = inst->colors[Corner_11] = v4f32(1.0f, 1.0f, 1.0f, 0.08f*box->active_t);
            MemoryCopyArray(inst->corner_radii, box_corner_radii);
          }
          
          // rjf: left -> right dark effect
          {
            R_Rect2DInst *inst = dr_rect(r2f32p(box_bg_rect.x0, box_bg_rect.y0, box_bg_rect.x0 + shadow_size.x, box_bg_rect.y1), v4f32(0, 0, 0, 0), 0, 0, 1.f);
            inst->colors[Corner_10] = inst->colors[Corner_11] = v4f32(0.f, 0.f, 0.f, 0.f);
            inst->colors[Corner_00] = shadow_color;
            inst->colors[Corner_01] = shadow_color;
            MemoryCopyArray(inst->corner_radii, box_corner_radii);
          }
          
          // rjf: right -> left dark effect
          {
            R_Rect2DInst *inst = dr_rect(r2f32p(box_bg_rect.x1 - shadow_size.x, box_bg_rect.y0, box_bg_rect.x1, box_bg_rect.y1), v4f32(0, 0, 0, 0), 0, 0, 1.f);
            inst->colors[Corner_00] = inst->colors[Corner_01] = v4f32(0.f, 0.f, 0.f, 0.f);
            inst->colors[Corner_10] = shadow_color;
            inst->colors[Corner_11] = shadow_color;
            MemoryCopyArray(inst->corner_radii, box_corner_radii);
          }
        }
      }
      
      // rjf: draw string
      if(box->flags & UI_BoxFlag_DrawText)
      {
        Vec2F32 text_position = ui_box_text_position(box);
        if(DEV_draw_ui_text_pos)
        {
          dr_rect(r2f32p(text_position.x-4, text_position.y-4, text_position.x+4, text_position.y+4),
                  v4f32(1, 0, 1, 1), 1, 0, 1);
        }
        F32 max_x = 100000.f;
        FNT_Run ellipses_run = {0};
        if(!(box->flags & UI_BoxFlag_DisableTextTrunc))
        {
          FNT_Tag ellipses_font = box->font;
          F32 ellipses_size = box->font_size;
          FNT_RasterFlags ellipses_raster_flags = box->text_raster_flags;
          if(box->display_fstrs.last)
          {
            ellipses_font = box->display_fstrs.last->v.params.font;
            ellipses_size = box->display_fstrs.last->v.params.size;
            ellipses_raster_flags = box->display_fstrs.last->v.params.raster_flags;
          }
          max_x = (box->rect.x1-text_position.x);
          ellipses_run = dr_fnt_run_from_string(ellipses_font, ellipses_size, 0, box->tab_size, ellipses_raster_flags, str8_lit("..."));
        }
        if(box->flags & UI_BoxFlag_HasFuzzyMatchRanges) UI_TagF("match")
        {
          Vec4F32 match_color = ui_color_from_tags_key_name(ui_top_tags_key(), str8_lit("background"));
          dr_truncated_fancy_run_fuzzy_matches(text_position, &box->display_fruns, max_x, &box->fuzzy_match_ranges, match_color);
        }
        dr_truncated_fancy_run_list(text_position, &box->display_fruns, max_x, ellipses_run);
      }
      
      // rjf: draw focus viz
      if(DEV_draw_ui_focus_debug)
      {
        B32 focused = (box->flags & (UI_BoxFlag_FocusHot|UI_BoxFlag_FocusActive) &&
                       box->flags & UI_BoxFlag_Clickable);
        B32 disabled = 0;
        for(UI_Box *p = box; !ui_box_is_nil(p); p = p->parent)
        {
          if(p->flags & (UI_BoxFlag_FocusHotDisabled|UI_BoxFlag_FocusActiveDisabled))
          {
            disabled = 1;
            break;
          }
        }
        if(focused)
        {
          Vec4F32 color = v4f32(0.3f, 0.8f, 0.3f, 1.f);
          if(disabled)
          {
            color = v4f32(0.8f, 0.3f, 0.3f, 1.f);
          }
          dr_rect(r2f32p(box->rect.x0-6, box->rect.y0-6, box->rect.x0+6, box->rect.y0+6), color, 2, 0, 1);
          dr_rect(box->rect, color, 2, 2, 1);
        }
        if(box->flags & (UI_BoxFlag_FocusHot|UI_BoxFlag_FocusActive))
        {
          if(box->flags & (UI_BoxFlag_FocusHotDisabled|UI_BoxFlag_FocusActiveDisabled))
          {
            dr_rect(r2f32p(box->rect.x0-6, box->rect.y0-6, box->rect.x0+6, box->rect.y0+6), v4f32(1, 0, 0, 0.2f), 2, 0, 1);
          }
          else
          {
            dr_rect(r2f32p(box->rect.x0-6, box->rect.y0-6, box->rect.x0+6, box->rect.y0+6), v4f32(0, 1, 0, 0.2f), 2, 0, 1);
          }
        }
      }
      
      // rjf: push clip
      if(box->flags & UI_BoxFlag_Clip)
      {
        Rng2F32 top_clip = dr_top_clip();
        Rng2F32 new_clip = (box->flags & UI_BoxFlag_ClipToRect) ? box->rect : pad_2f32(box->rect, -1);
        // Clips are in the target's pixels, untransformed: a popup's are
        // offset, a walked preview's mapped to where it draws.
        if(in_popup) { new_clip = shift_2f32(new_clip, v2f32(-popup_origin.x, -popup_origin.y)); }
        if(capture) { new_clip = uishell_capture_map(new_clip); }
        if(top_clip.x1 != 0 || top_clip.y1 != 0)
        {
          new_clip = intersect_2f32(new_clip, top_clip);
        }
        dr_push_clip(new_clip);
      }
      
      // rjf: custom draw list
      if(box->flags & UI_BoxFlag_DrawBucket)
      {
        Mat3x3F32 xform = make_translate_3x3f32(box->position_delta);
        // Under a walked preview's transform, in an image's walk.
        DR_XForm2DScope(capture ? mul_3x3f32(dr_top_xform2d(), xform) : xform)
        {
          dr_sub_bucket(box->draw_bucket);
        }
      }
      
      // rjf: call custom draw callback
      if(box->custom_draw != 0)
      {
        // Never the preview's texture: no placeholder stood in for its content.
        UI_Box *source = capture ? uishell_capture_nest_begin(ws, box, nest_count) : &ui_nil_box;
        if(!ui_box_is_nil(source))
        {
          nest[nest_count].box = box;
          nest[nest_count].rec = rec;
          nest[nest_count].root = walk_root;
          nest_count += 1;
          walk_root = source;
          box = source;
          continue;
        }
        if(!capture || box->custom_draw != rd_workspace_preview_box_draw)
        {
          box->custom_draw(box, box->custom_draw_user_data);
        }
        else
        {
          uishell_capture_placeholder(box);
        }
      }
      
      end_box_draw:;

      // rjf: pop
      {
        S32 pop_idx = 0;
        for(UI_Box *b = box; !ui_box_is_nil(b) && pop_idx <= rec.pop_count; b = b->parent)
        {
          pop_idx += 1;
          if(b == box && (rec.push_count != 0 || defer_surface || skipped))
          {
            continue;
          }
          
          // rjf: pop clips
          if(b->flags & UI_BoxFlag_Clip)
          {
            dr_pop_clip();
          }

          // end offscreen surface -> composite it where the subtree would have
          // drawn; skip the render when content is unchanged, & propagate "changed"
          // to the enclosing surface (its composite bytes don't reflect our content)
          if(surface_box_count != 0 && b == surface_box_stack[surface_box_count-1])
          {
            surface_box_count -= 1;
            RD_SurfaceCacheNode *node = surface_node_stack[surface_box_count];
            B32 force_render = surface_child_changed_stack[surface_box_count] || uishell_fill_changed;
            RD_WorkspaceSurfaceEntry *ws_entry = rd_workspace_surface_entry_from_box_key(ws, b->key.u64[0]);
            B32 changed = 0;
            if(ws_entry != 0 && !ws_entry->composite)
            {
              // non-visible workspace: render offscreen only; nothing composites.
              // when every view inside declared a producer version, those + the
              // group shapes carry content identity - no instance bytes are read;
              // a single unversioned view keeps the workspace on byte hashing
              B32 shape_only = !ws_entry->has_unversioned_views;
              changed = dr_surface_end_cached(&node->rendered_hash, force_render, shape_only, ws_entry->content_version_accum);
            }
            else if(b->surface_effect.size != 0)
            {
              // effect chain: end the surface without compositing, run the
              // chain into a cached sibling target when the source re-rendered
              // (or the effect/params changed), & composite the chain's output
              R_Handle effect = rd_effect_from_name(b->surface_effect);
              changed = dr_surface_end_cached(&node->rendered_hash, force_render, 0, 0);
              Rng2F32 composite_rect = pad_2f32(b->rect, 2.f);
              R_Handle composite_tex = node->texture;
              if(!r_handle_match(effect, r_handle_zero()))
              {
                Vec2S32 out_px = r_size_from_tex2d(node->texture);
                RD_SurfaceCacheNode *out_node = rd_window_surface_node_from_key(ws, b->key.u64[0] ^ 0xeffec700ull, out_px);
                if(out_node != 0 && !r_handle_match(out_node->texture, r_handle_zero()))
                {
                  U64 chain_hash = u64_hash_from_seed_str8(5381, b->surface_effect);
                  chain_hash = u64_hash_from_seed_str8(chain_hash, str8_struct(&b->surface_effect_params));
                  if(changed || out_node->rendered_hash != chain_hash || out_node->last_was_preserved == 0)
                  {
                    dr_effect(effect, node->texture, out_node->texture,
                              b->surface_effect_params[0], b->surface_effect_params[1]);
                    out_node->rendered_hash = chain_hash;
                    out_node->last_was_preserved = 1;
                    changed = 1;
                  }
                  composite_tex = out_node->texture;
                }
              }
              dr_surface_img(composite_tex, composite_rect, v4f32(1, 1, 1, 1), 0, 0, 0);
            }
            else if(ui_box_is_scaled(b))
            {
              changed = dr_surface_end_cached(&node->rendered_hash, force_render, 0, 0);
              Vec2F32 scale = v2f32(dim_2f32(b->shown_rect).x/dim_2f32(b->rect).x, dim_2f32(b->shown_rect).y/dim_2f32(b->rect).y);
              DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
              {
                dr_surface_img(node->texture, r2f32p(b->shown_rect.x0 - 2.f*scale.x, b->shown_rect.y0 - 2.f*scale.y,
                                                     b->shown_rect.x1 + 2.f*scale.x, b->shown_rect.y1 + 2.f*scale.y), v4f32(1, 1, 1, 1), 0, 0, 0);
              }
            }
            else
            {
              changed = dr_surface_end_composite_cached(&node->rendered_hash, force_render);
            }
            if(rd_state->frame_metrics != 0 && changed && ws_entry != 0 &&
               !ws_entry->composite && !ws_entry->full_res)
            { rd_state->frame_metrics->background_surface_redraws++; }
            node->last_was_preserved = !changed;
            if(ws_entry != 0)
            {
#if WH_PRISM_PAGES
              // A wrapper drawing again is not itself a new producer frame.
              U64 tick = rd_state->frame_index + 1;
              if(ws->workspace_observe_tick == tick && ws->workspace_change_tick != tick &&
                 (node->workspace_content_version != ws_entry->content_version_accum ||
                  (changed && !ws_entry->composite && !ws_entry->full_res)))
              {
                ws->workspace_change_tick = tick;
                rd_request_frame();
              }
#endif
              node->workspace_content_version = ws_entry->content_version_accum;
              node->last_render_frame_index = rd_state->frame_index;
            }
            if(changed && surface_box_count != 0)
            {
              surface_child_changed_stack[surface_box_count-1] = 1;
            }

            // workspace surface re-rendered -> refresh its retained preview, a
            // small downsampled texture shown in the control surface rows (&,
            // for non-visible workspaces, the only consumer of the surface)
            if(changed && ws_entry != 0)
            {
              node->workspace_content_uv = ws->workspace_content_uv;
              // minis hold only the workspace-content subrect of the wrapper (no
              // transparent sidebar band), at the content's aspect
              Rng2F32 content_uv = ws->workspace_content_uv;
              Vec2F32 full_dim = dim_2f32(b->rect);
              Vec2F32 content_dim = v2f32(full_dim.x*(content_uv.x1 - content_uv.x0),
                                          full_dim.y*(content_uv.y1 - content_uv.y0));
              if(content_dim.x > 1 && content_dim.y > 1)
              {
                F32 backing_scale = wm_window_facts(ws->os)->backing_scale;
                F32 mini_w_pt = rd_workspace_preview_demand_width(ws, ws_entry->workspace_id);
                F32 mini_h_pt = floor_f32(mini_w_pt*content_dim.y/content_dim.x);
                Vec2S32 mini_px = v2s32((S32)ceil_f32(mini_w_pt*backing_scale),
                                        (S32)ceil_f32(mini_h_pt*backing_scale));
                U64 mini_key = rd_workspace_preview_surface_key(ws_entry->workspace_id);
                RD_SurfaceCacheNode *mini = rd_window_surface_node_from_key(ws, mini_key, mini_px);
                if(mini != 0 && !r_handle_match(mini->texture, r_handle_zero()))
                {
                  mini->retained = 1;
                  Rng2F32 mini_rect = r2f32p(0, 0, mini_w_pt, mini_h_pt);
                  dr_surface_begin(mini->texture, mini_rect);
                  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
                  {
                    dr_surface_img_sub(node->texture, mini_rect, content_uv, v4f32(1, 1, 1, 1), 0, 0, 0);
                  }
                  dr_surface_end();
                }
              }
            }
          }

          // rjf: get corner radii
          F32 b_corner_radii[Corner_COUNT] =
          {
            b->corner_radii[Corner_00]*rounded_corner_amount,
            b->corner_radii[Corner_01]*rounded_corner_amount,
            b->corner_radii[Corner_10]*rounded_corner_amount,
            b->corner_radii[Corner_11]*rounded_corner_amount,
          };
          
          // rjf: draw border
          if(b->flags & UI_BoxFlag_DrawBorder)
          {
            Vec4F32 border_color = b->border_color;
            Rng2F32 b_border_rect = pad_2f32(r2f32p(b->rect.x0 + b->visual_margin.x, b->rect.y0 + b->visual_margin.y,
                                                    b->rect.x1 - b->visual_margin.x, b->rect.y1 - b->visual_margin.y), stroke_softness);
            R_Rect2DInst *inst = dr_rect(b_border_rect, border_color, 0, 1.f, stroke_softness);
            MemoryCopyArray(inst->corner_radii, b_corner_radii);
            
            // rjf: hover effect
            if(b->flags & UI_BoxFlag_DrawHotEffects)
            {
              Vec4F32 color = ui_color_from_tags_key_name(box->tags_key, str8_lit("hover"));
              if(ui_key_match(b->key, ui_key_zero()) || !ui_key_match(b->key, ui_hot_key()))
              {
                color.w *= b->hot_t;
              }
              color.w *= 0.01f;
              R_Rect2DInst *inst = dr_rect(b_border_rect, color, 0, 1.f, stroke_softness);
              MemoryCopyArray(inst->corner_radii, b_corner_radii);
            }
          }
          
          // rjf: debug border rendering
          if(b->flags & UI_BoxFlag_Debug)
          {
            R_Rect2DInst *inst = dr_rect(b->rect, v4f32(1*box->pref_size[Axis2_X].strictness, 0, 1, 0.25f), 0, 1.f, 0);
            MemoryCopyArray(inst->corner_radii, b_corner_radii);
          }
          
          // rjf: draw sides
          if(b->flags & (UI_BoxFlag_DrawSideTop|UI_BoxFlag_DrawSideBottom|UI_BoxFlag_DrawSideLeft|UI_BoxFlag_DrawSideRight))
          {
            Vec4F32 border_color = b->border_color;
            Rng2F32 r = b->rect;
            F32 half_thickness = 1.f;
            F32 softness = 0.f;
            if(b->flags & UI_BoxFlag_DrawSideTop)
            {
              dr_rect(r2f32p(r.x0, r.y0, r.x1, r.y0+2*half_thickness), border_color, 0, 0, softness);
            }
            if(b->flags & UI_BoxFlag_DrawSideBottom)
            {
              dr_rect(r2f32p(r.x0, r.y1-2*half_thickness, r.x1, r.y1), border_color, 0, 0, softness);
            }
            if(b->flags & UI_BoxFlag_DrawSideLeft)
            {
              dr_rect(r2f32p(r.x0, r.y0, r.x0+2*half_thickness, r.y1), border_color, 0, 0, softness);
            }
            if(b->flags & UI_BoxFlag_DrawSideRight)
            {
              dr_rect(r2f32p(r.x1-2*half_thickness, r.y0, r.x1, r.y1), border_color, 0, 0, softness);
            }
          }
          
          // rjf: draw focus overlay
          if(b->flags & UI_BoxFlag_Clickable && !(b->flags & UI_BoxFlag_DisableFocusOverlay) && b->focus_hot_t > 0.01f)
          {
            String8 extras[] = {str8_lit("focus"), str8_lit("overlay")};
            String8Array extras_array = {extras, ArrayCount(extras)};
            Vec4F32 color = ui_color_from_tags_key_extras(b->tags_key, extras_array);
            color.w *= b->focus_hot_t;
            R_Rect2DInst *inst = dr_rect(b->rect, color, 0, 0, 0.f);
            MemoryCopyArray(inst->corner_radii, b_corner_radii);
          }
          
          // rjf: draw focus border
          if(b->flags & UI_BoxFlag_Clickable && !(b->flags & UI_BoxFlag_DisableFocusBorder) && b->focus_active_t > 0.01f)
          {
            Rng2F32 rect = b->rect;
            if(b->flags & UI_BoxFlag_Floating)
            {
              rect = pad_2f32(rect, 1.f);
              rect = intersect_2f32(window_rect, rect);
            }
            String8 extras[] = {str8_lit("focus"), str8_lit("border")};
            String8Array extras_array = {extras, ArrayCount(extras)};
            Vec4F32 color = ui_color_from_tags_key_extras(b->tags_key, extras_array);
            color.w *= b->focus_active_t;
            R_Rect2DInst *inst = dr_rect(rect, color, 0, 1.f, border_softness*1.f);
            MemoryCopyArray(inst->corner_radii, b_corner_radii);
          }
          
          // rjf: disabled overlay
          if(b->disabled_t >= 0.005f)
          {
            Vec4F32 disabled_overlay_color = v4f32(base_background_color.x, base_background_color.y, base_background_color.z, b->disabled_t*0.3f);
            R_Rect2DInst *inst = dr_rect(b->rect, disabled_overlay_color, 0, 0, 1);
            MemoryCopyArray(inst->corner_radii, b_corner_radii);
          }
          
          if(capture && ui_box_is_scaled(b))
          {
            dr_pop_xform2d();
            dr_pop_tex2d_sample_kind();
          }

          // rjf: pop squish
          if(b->squish > box_squish_epsilon)
          {
            dr_pop_xform2d();
            dr_pop_tex2d_sample_kind();
          }
          
          // rjf: pop transparency
          if(b->transparency != 0)
          {
            dr_pop_transparency();
          }

          if(b == capture_popup_box)
          {
            dr_pop_clip();
            capture_popup_box = &ui_nil_box;
          }

          // Leaving the popup's subtree
          if(b == popup_box && in_popup)
          {
            dr_pop_xform2d();
            dr_pop_bucket();
            in_popup = 0;
            popup_box = &ui_nil_box;
          }
        }
      }
      
      // rjf: next
      box = rec.next;
    }

    //- safety: never leave surface brackets dangling past the walk
    for(; surface_box_count != 0; surface_box_count -= 1)
    {
      dr_surface_end_composite();
    }

    //- an image's render of a workspace this window built (#882)
    if(!capture)
    {
      walk_root = uishell_capture_begin(ws, base_background_color);
      capture = !ui_box_is_nil(walk_root);
      if(capture) { goto draw_walk; }
    }
    else
    {
      uishell_capture_end();
    }

    //- (DEV) draw a thumbnail strip of all live surfaces - second consumers
    // of the same textures, sampled linearly at reduced scale
    if(DEV_draw_surface_previews)
    {
      F32 thumb_height = floor_f32(rd_font_size()*8.f);
      F32 pad = floor_f32(rd_font_size()*0.5f);
      F32 x = window_rect.x1 - pad;
      F32 y = window_rect.y1 - pad - thumb_height;
      DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
      {
        for(RD_SurfaceCacheNode *n = ws->first_surface_cache_node; n != 0; n = n->next)
        {
          B32 stale = (n->last_use_frame_index < rd_state->frame_index);
          if(stale && !n->retained)
          {
            continue;
          }
          if(rd_workspace_surface_entry_from_box_key(ws, n->key) != 0)
          {
            // workspace wrapper surfaces are the screen itself / offscreen
            // child builds; their previews are the retained minis, so showing
            // both just reads as duplicates
            continue;
          }
          F32 aspect = (n->size.y > 0 ? (F32)n->size.x/(F32)n->size.y : 1.f);
          F32 thumb_width = floor_f32(thumb_height*aspect);
          Rng2F32 dst = r2f32p(x - thumb_width, y, x, y + thumb_height);
          if(dst.x0 < window_rect.x0 + pad)
          {
            break;
          }
          dr_rect(pad_2f32(dst, 6.f), drop_shadow_color, 4.f, 0, 8.f);
          dr_rect(pad_2f32(dst, 1.f), base_background_color, 0, 0, 1.f);
          dr_surface_img(n->texture, dst, v4f32(1, 1, 1, 1), 0, 0, 0);
          Vec4F32 thumb_border_color = (stale ? v4f32(0.95f, 0.7f, 0.2f, 1.f) :
                                        n->last_was_preserved ? v4f32(0.3f, 0.9f, 0.4f, 1.f) :
                                        base_border_color);
          dr_rect(pad_2f32(dst, 1.f), thumb_border_color, 0, 1.f, 1.f);
          x -= thumb_width + pad;
        }
      }
    }

    //- release cached surfaces that nothing demanded this frame
    rd_window_surface_cache_evict(ws);

    //- rjf: draw heatmap
    if(DEV_draw_ui_box_heatmap)
    {
      U64 uniform_dist_count = total_heatmap_sum_count / heatmap_bucket_count;
      uniform_dist_count = ClampBot(uniform_dist_count, 10);
      for(U64 bucket_idx = 0; bucket_idx < heatmap_bucket_count; bucket_idx += 1)
      {
        U64 x = bucket_idx % heatmap_bucket_pitch;
        U64 y = bucket_idx / heatmap_bucket_pitch;
        U64 bucket = heatmap_buckets[bucket_idx];
        F32 pct = (F32)bucket / uniform_dist_count;
        pct = Clamp(0, pct, 1);
        Vec3F32 hsv = v3f32((1-pct) * 0.9411f, 1, 0.5f);
        Vec3F32 rgb = rgb_from_hsv(hsv);
        Rng2F32 rect = r2f32p(x*heatmap_bucket_size, y*heatmap_bucket_size, (x+1)*heatmap_bucket_size, (y+1)*heatmap_bucket_size);
        dr_rect(rect, v4f32(rgb.x, rgb.y, rgb.z, 0.3f), 0, 0, 0);
      }
    }
    
    //- rjf: draw hover debug box
    if(hover_debug_box != &ui_nil_box)
    {
      FNT_Tag font = rd_font_from_slot(RD_FontSlot_Code);
      Vec2F32 p = ui_mouse();
      dr_rect(hover_debug_box->rect, v4f32(1, 1, 1, 0.2f), 0, 0, 0);
      dr_text(font, 12.f, 0, 0, FNT_RasterFlag_Hinted, p, v4f32(1, 1, 1, 1), push_str8f(scratch.arena, "key: 0x%I64x", hover_debug_box->key.u64[0]));
      p.y += 20.f;
      dr_text(font, 12.f, 0, 0, FNT_RasterFlag_Hinted, p, v4f32(1, 1, 1, 1), push_str8f(scratch.arena, "string: '%S'", hover_debug_box->string));
      p.y += 20.f;
    }
    
    //- rjf: draw border/overlay color to signify rebinding
    if(rd_state->bind_change_active) UI_TagF("pop")
    {
      Vec4F32 color = ui_color_from_name(str8_lit("background"));
      Rng2F32 rect = wm_window_facts(ws->os)->client_rect;
      dr_rect(pad_2f32(rect, 24.f), color, 0, 16.f, 12.f);
      dr_rect(rect, v4f32(color.x, color.y, color.z, color.w*0.025f), 0, 0, 0);
    }
    
    scratch_end(scratch);
  }
  
  //////////////////////////////
  //- rjf: @window_frame_part update per-window frame counters/info
  //
  ws->frames_alive += 1;
  ws->last_window_rect = wm_window_facts(ws->os)->client_rect;
  uishell_sidebar_store_frame_end(ws);
  wm_window_set_text_input(ws->os, ws->text_input_claimed ? &ws->text_input : 0);
  if(!ws->text_input_claimed) { MemoryZeroStruct(&ws->text_input); }

  ProfEnd();
  scratch_end(scratch);
}

#if COMPILER_MSVC && !BUILD_DEBUG
NO_OPTIMIZE_END
#endif

////////////////////////////////
//~ Completion

internal void
rd_set_completion(UI_Key field, String8 sources, String8 query)
{
  RD_WindowState *ws = rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window));
  arena_clear(ws->completion_arena);
  ws->completion_frame = rd_state->frame_index;
  ws->completion_field = field;
  ws->completion_sources = push_str8_copy(ws->completion_arena, sources);
  ws->completion_query = push_str8_copy(ws->completion_arena, query);
}

////////////////////////////////
//~ rjf: Colors, Fonts, Config

//- rjf: colors

internal B32
rd_theme_color_from_cfg(CFG_Node *cfg, RD_ThemeColor *color_out)
{
  if(!str8_match(cfg->string, str8_lit("theme_color"), 0)) { return 0; }
  color_out->tags = cfg_node_child_from_string(cfg, str8_lit("tags"))->first->string;
  color_out->rgba = (U32)rd_setting_u64_from_string(cfg_node_child_from_string(cfg, str8_lit("value"))->first->string);
  return color_out->tags.size != 0;
}

// The project's before the person's: the first for its tags is the one used.
internal RD_ThemeColorArray
rd_theme_colors_from_user_project(Arena *arena)
{
  CFG_Node *project = cfg_node_child_from_string(cfg_node_root(), str8_lit("project"));
  WheelhouseText tags = {0};
  U32 rgba = 0;
  U64 cap = 0, yours = 0;
  for(CFG_Node *c = project->first; c != &cfg_nil_node; c = c->next) { cap += str8_match(c->string, str8_lit("theme_color"), 0); }
  while(wheelhouse_you_color(rd_state->settings, yours, &tags, &rgba)) { yours += 1; }
  RD_ThemeColorArray colors = {push_array(arena, RD_ThemeColor, cap + yours), 0};
  for(CFG_Node *c = project->first; c != &cfg_nil_node; c = c->next) { colors.count += rd_theme_color_from_cfg(c, &colors.v[colors.count]) != 0; }
  for EachIndex(i, yours)
  {
    wheelhouse_you_color(rd_state->settings, i, &tags, &rgba);
    colors.v[colors.count++] = (RD_ThemeColor){str8((U8 *)tags.data, tags.len), rgba};
  }
  return colors;
}

internal String8
rd_window_theme_name_from_settings(void)
{
  CFG_Node *project = cfg_node_child_from_string(cfg_node_child_from_string(cfg_node_root(), str8_lit("project")), str8_lit("theme"));
  if(project != &cfg_nil_node && rd_setting_b32_from_name(str8_lit("use_project_theme"))) { return project->first->string; }
  return rd_user_setting(str8_lit("theme"));
}

// The theme `name` with `colors` over it, for this frame. None is called that:
// 0, or with `instead` the default on the same side.
internal UI_Theme *
rd_theme_from_name_and_colors(String8 name, RD_ThemeColorArray colors, B32 instead)
{
  Temp scratch = scratch_begin(0, 0);
  WheelhouseThemeColor *over = push_array(scratch.arena, WheelhouseThemeColor, colors.count + 1);
  for EachIndex(i, colors.count) { over[i] = (WheelhouseThemeColor){rd_setting_text(colors.v[i].tags), colors.v[i].rgba}; }
  WheelhouseTheme found = {0};
  UI_Theme *theme = 0;
  if(wheelhouse_theme(rd_state->settings, rd_setting_text(name), over, colors.count, instead, &found))
  {
    theme = push_array(rd_frame_arena(), UI_Theme, 1);
    theme->hash = found.key;
    theme->behind = uishell_theme_behind(rd_frame_arena(), found.sidebar);
    theme->glass = push_str8_copy(rd_frame_arena(), str8((U8 *)found.glass.data, found.glass.len));
    theme->patterns = push_array(rd_frame_arena(), UI_ThemePattern, found.color_count);
    U8 split_char = ' ';
    WheelhouseDrawnColor color = {0};
    for(; theme->patterns_count < found.color_count && wheelhouse_theme_drawn(rd_state->settings, theme->patterns_count, &color); theme->patterns_count += 1)
    {
      UI_ThemePattern *pattern = &theme->patterns[theme->patterns_count];
      String8List tags = str8_split(scratch.arena, str8((U8 *)color.tags.data, color.tags.len), &split_char, 1, 0);
      pattern->tags = str8_array_from_list(rd_frame_arena(), &tags);
      for EachIndex(i, pattern->tags.count) { pattern->tags.v[i] = push_str8_copy(rd_frame_arena(), pattern->tags.v[i]); }
      pattern->linear = v4f32(color.linear[0], color.linear[1], color.linear[2], color.linear[3]);
    }
  }
  scratch_end(scratch);
  return theme;
}

internal UI_Theme *
rd_workspace_theme_from_cfg(CFG_Node *workspace_cfg, RD_ThemeColorArray colors, UI_Theme *fallback_theme)
{
  UI_Theme *theme = fallback_theme;
  if(workspace_cfg != &cfg_nil_node)
  {
    CFG_Node *theme_cfg = cfg_node_child_from_string(workspace_cfg, str8_lit("theme"));
    if(theme_cfg != &cfg_nil_node && theme_cfg->first != &cfg_nil_node && theme_cfg->first->string.size != 0)
    {
      UI_Theme *workspace_theme = rd_theme_from_name_and_colors(theme_cfg->first->string, colors, 0);
      if(workspace_theme != 0)
      {
        theme = workspace_theme;
      }
    }
  }
  return theme;
}

internal Vec4F32
rd_rgba_from_code_color_slot(RD_CodeColorSlot slot)
{
  Vec4F32 result = ui_color_from_name(rd_code_color_slot_name_table[slot]);
  return result;
}

internal RD_CodeColorSlot
rd_code_color_slot_from_txt_token_kind(TXT_TokenKind kind)
{
  RD_CodeColorSlot color = RD_CodeColorSlot_CodeDefault;
  switch(kind)
  {
    default:break;
    case TXT_TokenKind_Keyword:{color = RD_CodeColorSlot_CodeKeyword;}break;
    case TXT_TokenKind_Numeric:{color = RD_CodeColorSlot_CodeNumeric;}break;
    case TXT_TokenKind_String: {color = RD_CodeColorSlot_CodeString;}break;
    case TXT_TokenKind_Meta:   {color = RD_CodeColorSlot_CodeMeta;}break;
    case TXT_TokenKind_Comment:{color = RD_CodeColorSlot_CodeComment;}break;
    case TXT_TokenKind_Symbol: {color = RD_CodeColorSlot_CodeDelimiterOperator;}break;
  }
  return color;
}

//- rjf: fonts/sizes

internal F32
rd_font_size(void)
{
  F32 size = rd_setting_f32_from_name(str8_lit("font_size"));
  size = Clamp(6.f, size, 72.f);
  return size;
}

internal FNT_Tag
rd_font_from_slot(RD_FontSlot slot)
{
  FNT_Tag tag = rd_state->font_slot_table[slot];
  return tag;
}

internal FNT_RasterFlags
rd_raster_flags_from_slot(RD_FontSlot slot)
{
  CFG_Node *window = cfg_node_from_id(uishell_regs()->window);
  RD_WindowState *ws = rd_window_state_from_cfg(window);
  FNT_RasterFlags flags = ws->font_slot_raster_flags[slot];
  return flags;
}

////////////////////////////////
//~ rjf: Process Control Info Stringification

////////////////////////////////
//~ rjf: Vocab Info Lookups

internal RD_VocabInfo *
rd_vocab_info_from_code_name(String8 code_name)
{
  RD_VocabInfo *result = &rd_nil_vocab_info;
  if(code_name.size != 0)
  {
    U64 hash = u64_djb2_hash_from_str8(code_name);
    U64 slot_idx = hash%rd_state->vocab_info_map.single_slots_count;
    for(RD_VocabInfoMapNode *n = rd_state->vocab_info_map.single_slots[slot_idx].first;
        n != 0;
        n = n->single_next)
    {
      if(str8_match(n->v.code_name, code_name, 0))
      {
        result = &n->v;
        break;
      }
    }
  }
  return result;
}

internal RD_VocabInfo *
rd_vocab_info_from_code_name_plural(String8 code_name_plural)
{
  RD_VocabInfo *result = &rd_nil_vocab_info;
  if(code_name_plural.size != 0)
  {
    U64 hash = u64_djb2_hash_from_str8(code_name_plural);
    U64 slot_idx = hash%rd_state->vocab_info_map.plural_slots_count;
    for(RD_VocabInfoMapNode *n = rd_state->vocab_info_map.plural_slots[slot_idx].first;
        n != 0;
        n = n->plural_next)
    {
      if(str8_match(n->v.code_name_plural, code_name_plural, 0))
      {
        result = &n->v;
        break;
      }
    }
  }
  return result;
}

////////////////////////////////
//~ rjf: Auto Watch Computation

internal String8Array
rd_gather_auto_exprs(Arena *arena)
{
  String8Array result = {0};
  return result;
}

////////////////////////////////
//~ rjf: Continuous Frame Requests

// The key of a workspace's surface wrapper: previews name their source by
// it, so every place that makes or finds one shares it.
internal UI_Key
rd_workspace_surface_key(U64 workspace)
{
  return ui_key_from_stringf(ui_key_zero(), "###workspace_surface_%I64u", workspace);
}

internal void
rd_request_frame_from(char *file, U32 line)
{
  rd_state->num_frames_requested = 4;
  rd_state->frame_requester_file = file;
  rd_state->frame_requester_line = line;
}

// Asks for one frame at at_us on now_time_us's clock, without building the
// frames before it: for work that changes on a clock (a live table's next
// tick, a hold or open delay). The earliest request wins; a builder that
// still wants its frame asks again as it builds. Requests aren't cancelled:
// one that outlives its reason costs a single frame when it comes due.
internal void
rd_request_frame_at(U64 at_us)
{
  if(rd_state->frame_deadline_us == 0 || at_us < rd_state->frame_deadline_us)
  {
    rd_state->frame_deadline_us = Max(at_us, 1);
  }
}

// Runs rd_state->idle_poll at at_us without building a frame, unless one is
// built first: the app runs its poll before each frame anyway.
internal void
rd_request_idle_poll_at(U64 at_us)
{
  at_us = Max(at_us, 1);
  if(rd_state->idle_poll_due_us == 0 || at_us < rd_state->idle_poll_due_us) { rd_state->idle_poll_due_us = at_us; }
}

////////////////////////////////
//~ rjf: Main State Accessors

//- rjf: per-frame arena

internal Arena *
rd_frame_arena(void)
{
  return rd_state->frame_arenas[rd_state->frame_index%ArrayCount(rd_state->frame_arenas)];
}

////////////////////////////////
//~ rjf: Registers

internal UIShell_Regs *
uishell_push_regs_(UIShell_Regs *regs)
{
  UIShell_RegsNode *n = push_array(rd_frame_arena(), UIShell_RegsNode, 1);
  uishell_regs_copy_contents(rd_frame_arena(), &n->v, regs);
  SLLStackPush(rd_state->top_regs, n);
  return &n->v;
}

internal UIShell_Regs *
uishell_pop_regs(void)
{
  UIShell_Regs *regs = &rd_state->top_regs->v;
  SLLStackPop(rd_state->top_regs);
  if(rd_state->top_regs == 0)
  {
    rd_state->top_regs = &rd_state->base_regs;
  }
  return regs;
}

internal void
uishell_regs_fill_slot_from_string(UIShell_ContextRegSlot slot, String8 query_expr, String8 string)
{
  switch(slot)
  {
    //- rjf: basic string cases
    default:
    case UIShell_ContextRegSlot_String:
    case UIShell_ContextRegSlot_FilePath:
    {
      String8TxtPtPair pair = str8_txt_pt_pair_from_string(string);
      uishell_regs()->string = push_str8_copy(rd_frame_arena(), string);
      if(pair.pt.line != 0)
      {
        uishell_regs()->file_path = push_str8_copy(rd_frame_arena(), pair.string);
        uishell_regs()->cursor = pair.pt;
      }
    }break;
    case UIShell_ContextRegSlot_Expr:
    {
      uishell_regs()->expr = push_str8_copy(rd_frame_arena(), string);
    }break;
    case UIShell_ContextRegSlot_CmdName:
    {
      uishell_regs()->cmd_name = push_str8_copy(rd_frame_arena(), string);
    }break;
    
    //- rjf: ctrl entities
    
    //- rjf: cfgs
    case UIShell_ContextRegSlot_Cfg:
    case UIShell_ContextRegSlot_Window:
    case UIShell_ContextRegSlot_Panel:
    case UIShell_ContextRegSlot_Tab:
    case UIShell_ContextRegSlot_View:
    case UIShell_ContextRegSlot_PrevTab:
    case UIShell_ContextRegSlot_DstPanel:
    {
      B32 good = 0;
      if(!good && str8_match(str8_prefix(string, 1), str8_lit("$"), 0))
      {
        String8 numeric_part = str8_skip(string, 1);
        CFG_ID id = u64_from_str8(numeric_part, 16);
        uishell_regs()->cfg = id;
        good = 1;
      }
      if(!good && query_expr.size != 0)
      {
        uishell_regs()->cfg = uishell_list_first_cfg(query_expr, string)->id;
      }
    }break;
    
    //- rjf: line numbers
    case UIShell_ContextRegSlot_Cursor:
    {
      U64 line = 0;
      if(try_u64_from_str8_c_rules(str8_skip_chop_whitespace(string), &line))
      {
        uishell_regs()->cursor.column = 1;
        uishell_regs()->cursor.line   = (S64)line;
      }
      else
      {
        log_user_errorf("Couldn't interpret \"`%S`\" as a line number.", string);
      }
    }break;
    case UIShell_ContextRegSlot_Vaddr:
    {
      U64 address = 0;
      if(try_u64_from_str8_c_rules(str8_skip_chop_whitespace(string), &address))
      {
        uishell_regs()->vaddr = address;
      }
      else
      {
        log_user_errorf("Couldn't interpret `%S` as an address.", string);
      }
    }break;
  }
}

////////////////////////////////
//~ rjf: Commands

internal void
uishell_register_cmd_pack(UIShell_CmdPack *pack)
{
  DLLPushBack(rd_state->first_cmd_pack, rd_state->last_cmd_pack, pack);
}

internal UIShell_AppCmdInfo
uishell_app_cmd_info_from_string(String8 string)
{
  UIShell_AppCmdInfo result = {0};
  for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
  {
    if(pack->cmd_info_from_string != 0)
    {
      result = pack->cmd_info_from_string(string);
      if(result.string.size != 0)
      {
        break;
      }
    }
  }
  return result;
}

//- rjf: pushing

internal void
uishell_push_stored_cmd(String8 name, UIShell_Regs *regs)
{
  UIShell_Regs captured = *regs;
  String8 edit_name = str8_match(name, str8_lit("run_command"), 0) ? regs->cmd_name : name;
  if(uishell_is_edit_command(edit_name) && !captured.edit_owner_captured)
  {
    RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(regs->window));
    if(ws != &rd_nil_window_state && ws->ui)
    {
      captured.edit_owner_key = ws->ui->edit_owner_key;
      if(ws->ui->edit_owner_terminal) { captured.view = ws->edit_owner_view; }
    }
    captured.edit_owner_captured = 1;
  }
  uishell_cmd_list_push_new(rd_state->cmds_arenas[0], &rd_state->cmds[0], name, &captured);
}

//- rjf: iterating

internal B32
uishell_next_cmd(UIShell_Cmd **cmd)
{
  U64 slot = rd_state->cmds_gen%ArrayCount(rd_state->cmds);
  UIShell_CmdNode *start_node = rd_state->cmds[slot].first;
  if(cmd[0] != 0)
  {
    start_node = CastFromMember(UIShell_CmdNode, cmd, cmd[0]);
    start_node = start_node->next;
  }
  cmd[0] = 0;
  if(start_node != 0)
  {
    cmd[0] = &start_node->cmd;
  }
  return !!cmd[0];
}

internal B32
uishell_next_view_cmd(UIShell_Cmd **cmd)
{
  for(;uishell_next_cmd(cmd);)
  {
    if(rd_view_address_match(uishell_regs()->view, cmd[0]->regs->view))
    {
      break;
    }
  }
  B32 result = !!cmd[0];
  return result;
}

internal RD_AppMenuSpecList
rd_app_menu_specs(void)
{
#define RD_MenuCmd(name, cp) {0, str8_lit_comp(name), cp}
#define RD_MenuSep()        {1, {0}, 0}
  RD_AppMenuSpecList result = {0};
  for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
  {
    if(pack->menu_specs != 0)
    {
      RD_AppMenuSpecList pack_specs = pack->menu_specs();
      if(pack_specs.count != 0)
      {
        if(result.count == 0)
        {
          result = pack_specs;
        }
        else
        {
          RD_AppMenuSpec *v = push_array(rd_frame_arena(), RD_AppMenuSpec, result.count + pack_specs.count);
          MemoryCopy(v, result.v, sizeof(RD_AppMenuSpec)*result.count);
          MemoryCopy(v + result.count, pack_specs.v, sizeof(RD_AppMenuSpec)*pack_specs.count);
          result.v = v;
          result.count += pack_specs.count;
        }
      }
    }
  }
#undef RD_MenuSep
#undef RD_MenuCmd
  return result;
}

internal void
rd_app_menu_buttons(RD_AppMenuSpec *spec)
{
  Temp scratch = scratch_begin(0, 0);
  String8 *cmds = push_array(scratch.arena, String8, spec->item_count);
  U32 *codepoints = push_array(scratch.arena, U32, spec->item_count);
  for(U64 idx = 0; idx < spec->item_count; idx += 1)
  {
    RD_AppMenuItemSpec *item = &spec->items[idx];
    if(!item->separator)
    {
      cmds[idx] = item->command_name;
      codepoints[idx] = item->codepoint;
    }
  }
  rd_cmd_list_menu_buttons(spec->item_count, cmds, codepoints);
  scratch_end(scratch);
}

internal void
rd_app_menu_spec_content(RD_AppMenuSpec *spec)
{
  if(spec->item_count != 0)
  {
    rd_app_menu_buttons(spec);
  }
  // the Help menu spec carries no command items; its content is the build
  // string, logo, and app-provided help entries.
  if(str8_match(spec->label, str8_lit("Help"), 0))
  {
    UI_Row UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak")
      ui_label(str8_lit(BUILD_TITLE_STRING_LITERAL));
    UI_Row UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak")
      ui_labelf("%S \xC2\xB7 %S", wm_backend_name(), r_backend_name());
    ui_spacer(ui_em(1.f, 1.f));
    UI_PrefHeight(ui_children_sum(1)) UI_Row UI_Padding(ui_pct(1, 0))
    {
      R_Handle texture = rd_state->icon_texture;
      Vec2S32 texture_dim = r_size_from_tex2d(texture);
      UI_PrefWidth(ui_px(ui_top_font_size()*10.f, 1.f))
        UI_PrefHeight(ui_px(ui_top_font_size()*10.f, 1.f))
        ui_image(texture, R_Tex2DSampleKind_Linear, r2f32p(0, 0, texture_dim.x, texture_dim.y), v4f32(1, 1, 1, 1), 0, str8_lit(""));
    }
    ui_spacer(ui_em(1.f, 1.f));
    UISHELL_APP_BUILD_HELP_MENU();
    ui_spacer(ui_em(0.5f, 1.f));
  }
}

internal WM_MenuItem
uishell_menu_item_from_spec(RD_AppMenuItemSpec *spec, RD_WindowState *ws)
{
  WM_MenuItem item = {0};
  if(spec->separator) { item.kind = WM_MenuItemKind_Separator; return item; }
  UIShell_AppCmdInfo info = uishell_app_cmd_info_from_string(spec->command_name);
  item.kind = WM_MenuItemKind_Command;
  item.command_name = info.string.size ? info.string : spec->command_name;
  item.label = info.display_name.size ? info.display_name : spec->command_name;
  item.disabled = !uishell_edit_command_enabled(item.command_name, ws);
  B32 terminal = ws && ws != &rd_nil_window_state && ws->ui && ws->ui->edit_owner_terminal &&
    uishell_is_edit_command(item.command_name);
  CFG_Binding binding = cfg_native_menu_binding_for_owner(rd_state->key_map, item.command_name, terminal);
  item.shortcut_key = binding.key;
  item.shortcut_modifiers = binding.modifiers;
  return item;
}

internal void
rd_wm_set_main_menu(void)
{
  Temp scratch = scratch_begin(0, 0);
  local_persist U64 last_hash = 0;
  local_persist B32 initialized = 0;
  B32 native = wm_application_menu_bar_is_native();
  RD_WindowState *menu_ws = &rd_nil_window_state;
  for(RD_WindowState *ws = rd_state->first_window_state; ws && ws != &rd_nil_window_state; ws = ws->order_next)
  { if(wm_window_facts(ws->os)->focused) { menu_ws = ws; break; } }
  RD_AppMenuSpecList specs = rd_app_menu_specs();
  WM_MenuArray menu_array = {0};
  menu_array.count = specs.count;
  menu_array.menus = push_array(scratch.arena, WM_Menu, menu_array.count);
  for(U64 menu_idx = 0; menu_idx < menu_array.count; menu_idx += 1)
  {
    RD_AppMenuSpec *spec = &specs.v[menu_idx];
    WM_Menu *menu = &menu_array.menus[menu_idx];
    menu->label = spec->label;
    menu->item_count = spec->item_count;
    menu->items = push_array(scratch.arena, WM_MenuItem, menu->item_count);
    for(U64 item_idx = 0; item_idx < menu->item_count; item_idx += 1)
    {
      RD_AppMenuItemSpec *item_spec = &spec->items[item_idx];
      WM_MenuItem *item = &menu->items[item_idx];
      *item = uishell_menu_item_from_spec(item_spec, menu_ws);
    }
  }
  U64 hash = wm_menu_hash(menu_array, native);
  if(!initialized || hash != last_hash)
  {
    wm_set_main_menu(menu_array);
    last_hash = hash;
    initialized = 1;
  }
  scratch_end(scratch);
}

internal String8
rd_app_data_folder(Arena *arena)
{
  String8 result = push_str8f(arena, "%S/%S%s",
                              get_process_info()->user_program_data_path,
                              program_data_folder_prefix_from_os(OperatingSystem_CURRENT),
                              RD_APP_STORAGE_DIR);
  return result;
}

internal CFG_Node *
rd_cfg_new_view_tab(CFG_Node *parent, String8 view, String8 expr, B32 selected)
{
  CFG_Node *tab = cfg_node_new(rd_state->cfg, parent, view);
  CFG_Node *expr_cfg = cfg_node_new(rd_state->cfg, tab, str8_lit("expression"));
  cfg_node_new(rd_state->cfg, expr_cfg, expr);
  if(selected)
  {
    cfg_node_new(rd_state->cfg, tab, str8_lit("selected"));
  }
  return tab;
}

// A new View as `panel`'s last tab and its Selected View, in the namespace
// of `arrangement`'s owner.
internal RD_ViewAddress
rd_new_view_tab(RD_Arrangement *arrangement, RD_PanelID panel, String8 view, String8 expr)
{
  RD_ViewAddress tab = rd_view_address_from_cfg(rd_view_alloc(arrangement->owner, view, expr));
  RD_ArrangementTab *last = rd_arrangement_panel_from_id(arrangement, panel)->last_tab;
  rd_arrangement_move_tab(arrangement, tab, panel, last ? last->view : rd_nil_view_address);
  return tab;
}

internal void
rd_vocab_info_map_insert(Arena *arena, RD_VocabInfoMap *map, RD_VocabInfo *info)
{
  RD_VocabInfoMapNode *n = push_array(arena, RD_VocabInfoMapNode, 1);
  MemoryCopyStruct(&n->v, info);
  U64 single_hash = u64_djb2_hash_from_str8(n->v.code_name);
  U64 plural_hash = u64_djb2_hash_from_str8(n->v.code_name_plural);
  U64 single_slot_idx = single_hash%map->single_slots_count;
  U64 plural_slot_idx = plural_hash%map->plural_slots_count;
  if(n->v.code_name.size != 0)
  {
    SLLQueuePush_N(map->single_slots[single_slot_idx].first, map->single_slots[single_slot_idx].last, n, single_next);
  }
  if(n->v.code_name_plural.size != 0)
  {
    SLLQueuePush_N(map->plural_slots[plural_slot_idx].first, map->plural_slots[plural_slot_idx].last, n, plural_next);
  }
}

////////////////////////////////
//~ Main Layer Top-Level Calls

internal void
rd_init(CmdLine *cmdln)
{
  Temp scratch = scratch_begin(0, 0);
  ProfBeginFunction();
  Arena *arena = arena_alloc();
  rd_state = push_array(arena, RD_State, 1);
  rd_state->arena = arena;
  // Only a software GL renderer caps glass (#908); D3D11 also reports WARP.
#if R_BACKEND == R_BACKEND_OPENGL
  rd_state->glass_software_renderer = r_adapter_info().software;
#endif
  rd_state->quit_after_success = (cmd_line_has_flag(cmdln, str8_lit("quit_after_success")) ||
                                  cmd_line_has_flag(cmdln, str8_lit("q")));
  rd_state->terminal_glyph_trace_enabled = (cmd_line_has_flag(cmdln, str8_lit("terminal_glyph_trace")) ||
                                            cmd_line_has_flag(cmdln, str8_lit("terminal-glyph-trace")));
  rd_state->terminal_glyph_trace_all_rows = 1;
  rd_state->terminal_glyph_trace_row = 0;
  {
    String8 trace_row_string = cmd_line_string(cmdln, str8_lit("terminal_glyph_trace_row"));
    if(trace_row_string.size == 0)
    {
      trace_row_string = cmd_line_string(cmdln, str8_lit("terminal-glyph-trace-row"));
    }
    if(trace_row_string.size != 0 && !str8_match(trace_row_string, str8_lit("all"), 0))
    {
      U64 trace_row = 0;
      if(try_u64_from_str8_c_rules(trace_row_string, &trace_row))
      {
        rd_state->terminal_glyph_trace_all_rows = 0;
        rd_state->terminal_glyph_trace_row = trace_row;
      }
    }
  }
  // UI fonts rarely carry symbols like ↗ ⌘ ⇧ ▾; the bundled Noto symbol
  // faces fill them in for every font.
  {
    FNT_Tag fallbacks[] =
    {
      fnt_tag_from_static_data_string(&rd_terminal_noto_symbols_2_font_bytes),
      fnt_tag_from_static_data_string(&rd_terminal_noto_math_font_bytes),
      fnt_tag_from_static_data_string(&rd_terminal_noto_symbols_font_bytes),
    };
    fnt_set_fallbacks(fallbacks, ArrayCount(fallbacks));
  }
  rd_state->user_path_arena = arena_alloc();
  rd_state->project_path_arena = arena_alloc();
  rd_state->theme_path_arena = arena_alloc();
  rd_state->user_cfg_string_key      = c_key_make(c_root_alloc(), c_id_make(0, 0));
  rd_state->project_cfg_string_key   = c_key_make(c_root_alloc(), c_id_make(0, 0));
  rd_state->cmdln_cfg_string_key     = c_key_make(c_root_alloc(), c_id_make(0, 0));
  rd_state->transient_cfg_string_key = c_key_make(c_root_alloc(), c_id_make(0, 0));
  rd_state->shell_output_key         = c_key_make(c_root_alloc(), c_id_make(0, 0));
  {
    Arena *output_arena = arena_alloc();
    String8 output = push_str8f(output_arena, "Wheelhouse output\n");
    c_submit_data(rd_state->shell_output_key, &output_arena, output);
  }
  for(U64 idx = 0; idx < ArrayCount(rd_state->frame_arenas); idx += 1)
  {
    rd_state->frame_arenas[idx] = arena_alloc();
  }
  UISHELL_APP_REGISTER_CMD_PACKS();
  uishell_register_shell_cmd_packs();
  rd_state->log = log_alloc();
  rd_state->log->user_error = uishell_notice_log_error;
  log_select(rd_state->log);
  {
    Temp scratch = scratch_begin(0, 0);
    // an explicit --user keeps the run's state (and logs) beside that file, so
    // isolated runs such as the UI diagnostics never write the shared app data folder
    String8 log_parent_folder = rd_app_data_folder(scratch.arena);
    String8 explicit_user_path = cmd_line_string(cmdln, str8_lit("user"));
    if(explicit_user_path.size != 0)
    {
      String8 abs_user_path = path_absolute_dst_from_relative_dst_src(scratch.arena, explicit_user_path, get_process_info()->initial_path);
      log_parent_folder = str8_chop_last_slash(abs_user_path);
    }
    String8 log_folder = push_str8f(scratch.arena, "%S/logs", log_parent_folder);
    rd_state->log_path = push_str8f(rd_state->arena, "%S/%s", log_folder, RD_APP_LOG_FILE_NAME);
    make_directory(log_parent_folder);
    make_directory(log_folder);
    write_data_to_file_path(rd_state->log_path, str8_zero());
    scratch_end(scratch);
  }
  rd_state->num_frames_requested = 2;
  rd_state->settings = wheelhouse_settings_new();
  rd_key_map_refresh();
  for(U64 idx = 0; idx < ArrayCount(rd_state->cmds_arenas); idx += 1)
  {
    rd_state->cmds_arenas[idx] = arena_alloc();
    rd_state->held_arenas[idx] = arena_alloc();
  }
  rd_state->cmd_output_arena = arena_alloc();
  rd_state->popup_arena = arena_alloc();
  rd_state->ctx_menu_key = ui_key_from_string(ui_key_zero(), str8_lit("top_level_ctx_menu"));
  rd_state->drop_completion_key = ui_key_from_string(ui_key_zero(), str8_lit("drop_completion_ctx_menu"));
  rd_state->bind_change_arena = arena_alloc();
  rd_state->drag_drop_arena = arena_alloc();
  rd_state->drag_drop_regs = push_array(rd_state->drag_drop_arena, UIShell_Regs, 1);
  rd_state->top_regs = &rd_state->base_regs;
  
  // rjf: set up vocab info map
  {
    rd_state->vocab_info_map.single_slots_count = 1024;
    rd_state->vocab_info_map.single_slots = push_array(rd_state->arena, RD_VocabInfoMapSlot, rd_state->vocab_info_map.single_slots_count);
    rd_state->vocab_info_map.plural_slots_count = 1024;
    rd_state->vocab_info_map.plural_slots = push_array(rd_state->arena, RD_VocabInfoMapSlot, rd_state->vocab_info_map.plural_slots_count);
    for EachElement(idx, RD_APP_VOCAB_INFO_TABLE)
    {
      rd_vocab_info_map_insert(rd_state->arena, &rd_state->vocab_info_map, &RD_APP_VOCAB_INFO_TABLE[idx]);
    }
    for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
    {
      if(pack->cmd_count != 0 && pack->cmd_info_from_index != 0)
      {
        U64 cmd_count = pack->cmd_count();
        for(U64 idx = 0; idx < cmd_count; idx += 1)
        {
          UIShell_AppCmdInfo cmd_info = pack->cmd_info_from_index(idx);
          if(cmd_info.string.size != 0)
          {
            RD_VocabInfo vocab_info =
            {
              cmd_info.string,
              str8_zero(),
              cmd_info.display_name,
              str8_zero(),
              cmd_info.icon_kind,
            };
            rd_vocab_info_map_insert(rd_state->arena, &rd_state->vocab_info_map, &vocab_info);
          }
        }
      }
    }
  }

  rd_wm_set_main_menu();

  // set up top-level config entity trees & tables
  {
    rd_state->cfg = cfg_state_alloc();
    cfg_ctx_select(cfg_state_ctx(rd_state->cfg));
    cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("user"));
    cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("project"));
    cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("command_line"));
    cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("transient"));
  }
  
  // rjf: set up window cache
  {
    rd_state->window_state_slots_count = 64;
    rd_state->window_state_slots = push_array(arena, RD_WindowStateSlot, rd_state->window_state_slots_count);
    rd_state->first_window_state = rd_state->last_window_state = &rd_nil_window_state;
  }
  
  // rjf: set up view cache
  {
    rd_state->view_state_slots_count = 4096;
    rd_state->view_state_slots = push_array(arena, RD_ViewStateSlot, rd_state->view_state_slots_count);
    rd_state->view_state_last_accessed = &rd_nil_view_state;
    rd_panel_presentation_hook = rd_panel_presentation;
    rd_dock_instance_count = rd_dock_instances;
  }

  //- rjf: setup initial target from command line args
  String8 implicit_user_arg = {0};
  String8 implicit_project_arg = {0};
  String8 initial_open_file_path = {0};
  {
    Temp scratch2 = scratch_begin(&scratch.arena, 1);
    String8List target_args = {0};
    {
      B32 after_first_non_flag = 0;
      for(U64 idx = 1; idx < cmdln->argc; idx += 1)
      {
        String8 arg = str8_cstring(cmdln->argv[idx]);
        B32 is_flag = (str8_match(str8_prefix(arg, 1), str8_lit("-"), 0) ||
                       str8_match(str8_prefix(arg, 1), str8_lit("--"), 0)
#if OS_WINDOWS
                       || str8_match(str8_prefix(arg, 1), str8_lit("/"), 0)
#endif
                       );
        B32 is_cfg = 0;
        if(!is_flag && !after_first_non_flag)
        {
          File file = file_open(AccessFlag_Read|AccessFlag_ShareRead, arg);
          String8 app_cfg_magic = str8_lit(RD_APP_CONFIG_MAGIC);
          U8 file_magic_maybe[64] = {0};
          Assert(app_cfg_magic.size <= sizeof(file_magic_maybe));
          file_read(file, r1u64(0, app_cfg_magic.size), file_magic_maybe);
          if(MemoryMatch(file_magic_maybe, app_cfg_magic.str, app_cfg_magic.size))
          {
            is_cfg = 1;
            U8 header_suffix_buffer[256] = {0};
            String8 header_suffix = {0};
            header_suffix.str = header_suffix_buffer;
            header_suffix.size = file_read(file, r1u64(app_cfg_magic.size, app_cfg_magic.size+256), header_suffix_buffer);
            String8 header_type_suffix = str8_skip(header_suffix, str8_find_needle(header_suffix, 0, str8_lit(" "), 0)+1);
            if(str8_match(header_type_suffix, str8_lit("user"), StringMatchFlag_RightSideSloppy))
            {
              implicit_user_arg = path_absolute_dst_from_relative_dst_src(scratch.arena, arg, get_process_info()->initial_path);
            }
            else if(str8_match(header_type_suffix, str8_lit("project"), StringMatchFlag_RightSideSloppy))
            {
              implicit_project_arg = path_absolute_dst_from_relative_dst_src(scratch.arena, arg, get_process_info()->initial_path);
            }
          }
          file_close(file);
        }
        if(!is_flag)
        {
          after_first_non_flag = 1;
        }
        if(after_first_non_flag && !is_cfg)
        {
          str8_list_push(scratch2.arena, &target_args, arg);
        }
      }
    }
    if(target_args.node_count > 0 && target_args.first->string.size != 0)
    {
      initial_open_file_path = uishell_initial_open_file_path_from_args(scratch.arena, scratch2.arena, &target_args);
    }
    scratch_end(scratch2);
  }
  
  // rjf: set up user / project paths
  {
    Temp scratch2 = scratch_begin(&scratch.arena, 1);
    
    // rjf: unpack command line arguments
    String8 user_path = cmd_line_string(cmdln, str8_lit("user"));
    String8 project_path = cmd_line_string(cmdln, str8_lit("project"));
    {
      if(user_path.size != 0)
      {
        user_path = path_absolute_dst_from_relative_dst_src(scratch2.arena, user_path, get_process_info()->initial_path);
      }
      if(project_path.size != 0)
      {
        project_path = path_absolute_dst_from_relative_dst_src(scratch2.arena, project_path, get_process_info()->initial_path);
      }
    }
    {
      String8 app_data_folder = rd_app_data_folder(scratch2.arena);
      if(user_path.size == 0)
      {
        user_path = implicit_user_arg;
      }
      if(user_path.size == 0)
      {
        make_directory(app_data_folder);
      }
      if(user_path.size == 0)
      {
        String8 last_user_path = push_str8f(scratch2.arena, "%S/%s", app_data_folder, RD_APP_LAST_USER_FILE_NAME);
        user_path = data_from_file_path(scratch2.arena, last_user_path);
      }
      if(user_path.size == 0)
      {
        user_path = push_str8f(scratch2.arena, "%S/%s", app_data_folder, RD_APP_USER_FILE_NAME);
      }
    }
    if(project_path.size == 0)
    {
      project_path = implicit_project_arg;
    }
    if(project_path.size != 0)
    {
      arena_clear(rd_state->project_path_arena);
      rd_state->project_path = push_str8_copy(rd_state->project_path_arena, project_path);
    }
    
    // rjf: do initial app load
    UISHELL_APP_OPEN_DASHBOARD(cmdln);
    UISHELL_APP_INITIAL_LOAD(user_path, project_path);
    if(cmd_line_has_flag(cmdln, str8_lit("terminal_fixture")) ||
       cmd_line_has_flag(cmdln, str8_lit("terminal-fixture")))
    {
      uishell_cmd("terminal_fixture");
    }
    if(cmd_line_has_flag(cmdln, str8_lit("scroll_region_fixture")))
    {
      uishell_cmd("scroll_region_fixture");
    }
    if(cmd_line_has_flag(cmdln, str8_lit("table")))
    {
      uishell_cmd("open_table", .string = cmd_line_string(cmdln, str8_lit("table")));
    }
    rd_state->palette_at_launch = cmd_line_has_flag(cmdln, str8_lit("palette"));
    if(initial_open_file_path.size != 0)
    {
      uishell_cmd("open", .file_path = initial_open_file_path);
    }
    
    scratch_end(scratch2);
  }
  
  // rjf: unpack icon image data
  {
    Temp scratch = scratch_begin(0, 0);
    String8 data = rd_icon_file_bytes;
    U8 *ptr = data.str;
    U8 *opl = ptr+data.size;
    
    // rjf: read header
#pragma pack(push, 1)
    typedef struct ICO_Header ICO_Header;
    struct ICO_Header
    {
      U16 reserved_padding; // must be 0
      U16 image_type; // if 1 -> ICO, if 2 -> CUR
      U16 num_images;
    };
    typedef struct ICO_Entry ICO_Entry;
    struct ICO_Entry
    {
      U8 image_width_px;
      U8 image_height_px;
      U8 num_colors;
      U8 reserved_padding; // should be 0
      union
      {
        U16 ico_color_planes; // in ICO
        U16 cur_hotspot_x_px; // in CUR
      };
      union
      {
        U16 ico_bits_per_pixel; // in ICO
        U16 cur_hotspot_y_px;   // in CUR
      };
      U32 image_data_size;
      U32 image_data_off;
    };
#pragma pack(pop)
    ICO_Header hdr = {0};
    if(ptr+sizeof(hdr) < opl)
    {
      MemoryCopy(&hdr, ptr, sizeof(hdr));
      ptr += sizeof(hdr);
    }
    
    // rjf: read image entries
    U64 entries_count = hdr.num_images;
    ICO_Entry *entries = push_array(scratch.arena, ICO_Entry, hdr.num_images);
    {
      U64 bytes_to_read = sizeof(ICO_Entry)*entries_count;
      bytes_to_read = Min(bytes_to_read, opl-ptr);
      MemoryCopy(entries, ptr, bytes_to_read);
      ptr += bytes_to_read;
    }
    
    // rjf: find largest image
    ICO_Entry *best_entry = 0;
    U64 best_entry_area = 0;
    for(U64 idx = 0; idx < entries_count; idx += 1)
    {
      ICO_Entry *entry = &entries[idx];
      U64 width = entry->image_width_px;
      if(width == 0) { width = 256; }
      U64 height = entry->image_height_px;
      if(height == 0) { height = 256; }
      U64 entry_area = width*height;
      if(entry_area > best_entry_area)
      {
        best_entry = entry;
        best_entry_area = entry_area;
      }
    }
    
    // rjf: deserialize raw image data from best entry's offset
    WhImage image = {0};
    if(best_entry != 0)
    {
      wh_image_decode(data.str + best_entry->image_data_off, best_entry->image_data_size, (WhImageAllocator){fp_arena_alloc, scratch.arena}, &image);
    }
    Vec2S32 image_dim = v2s32((S32)image.width, (S32)image.height);
    
    // rjf: hand to the window manager & upload to gpu texture
    wm_set_application_icon(image_dim, image.rgba);
    rd_state->icon_texture = r_tex2d_alloc(R_ResourceKind_Static, image_dim, R_Tex2DFormat_RGBA8, image.rgba);
    
    scratch_end(scratch);
  }
  
  ProfEnd();
  scratch_end(scratch);
}

internal B32
uishell_route_edit_activation(Arena *arena, RD_WindowState *ws, WM_Event *event, B32 terminal)
{
  if(!ws || ws == &rd_nil_window_state) { return 0; }
  if(!wm_window_match(event->window, wm_window_zero()) && !wm_window_match(event->window, ws->os)) { return 0; }
  if(event->kind == WM_EventKind_WindowLoseFocus) { MemoryZeroArray(ws->edit_chord_held); }
  if(event->key > WM_Key_Null && event->key < WM_Key_COUNT && ws->edit_chord_held[event->key] &&
     (event->kind == WM_EventKind_Press || event->kind == WM_EventKind_Release))
  {
    if(event->kind == WM_EventKind_Release)
    {
      B32 consume_release = (ws->edit_chord_held[event->key] == UIShell_ConsumedChord_Edit ||
                          ws->edit_chord_held[event->key] == UIShell_ConsumedChord_GlobalCommand);
      ws->edit_chord_held[event->key] = UIShell_ConsumedChord_None;
      // Ordinary command key-up still belongs to downstream consumers (including
      // terminal paging ownership and menu-bar modifiers), as before extraction.
      if(consume_release) { return 1; }
    }
    // Ordinary shell shortcuts retain their previous autorepeat policy.
    if(ws->edit_chord_held[event->key] == UIShell_ConsumedChord_Edit ||
       ws->edit_chord_held[event->key] == UIShell_ConsumedChord_GlobalCommand) { return 1; }
  }
  if(event->kind == WM_EventKind_Text && event->source_key > WM_Key_Null &&
     event->source_key < WM_Key_COUNT && ws->edit_chord_held[event->source_key]) { return 1; }
  String8 command = cfg_command_from_menu_or_binding(arena, rd_state->key_map, event);
  B32 host_edit = uishell_is_edit_command(command) &&
    (event->kind == WM_EventKind_MenuCommand ||
     (event->kind == WM_EventKind_Press &&
      (!terminal || cfg_terminal_edit_binding_eligible((CFG_Binding){event->key, event->modifiers}))));
  if(!host_edit) { return 0; }
  if(event->kind == WM_EventKind_Press) { ws->edit_chord_held[event->key] = UIShell_ConsumedChord_Edit; }
  UIShell_RegsScope(.window = ws->cfg_id)
  { uishell_cmd("run_command", .cmd_name = command); }
  return 1;
}

// The shell's single non-edit shortcut dispatcher. Event ownership still goes
// through uishell_route_edit_activation first, including its consumed-chord latch.
internal B32
uishell_route_command_activation(Arena *arena, RD_WindowState *ws, WM_Event *event,
                                 B32 terminal, B32 allow_text)
{
  B32 take = 0;
  if(event->kind == WM_EventKind_MenuCommand && event->string.size != 0)
  {
    if(ws != &rd_nil_window_state && str8_match(event->string, str8_lit("window_close_menu"), 0))
    { uishell_cmd("close_window"); }
    else
    { uishell_cmd("run_command", .cmd_name = cfg_command_from_menu_or_binding(arena, rd_state->key_map, event)); }
    rd_request_frame();
    return 1;
  }
  if(!ws || ws == &rd_nil_window_state ||
     (!wm_window_match(event->window, wm_window_zero()) && !wm_window_match(event->window, ws->os))) { return 0; }
  if(event->kind == WM_EventKind_Press && event->key > WM_Key_Null && event->key < WM_Key_COUNT &&
     (!terminal || (event->modifiers & WM_Modifier_Super)))
  {
    String8 binding_command = cfg_command_from_menu_or_binding(arena, rd_state->key_map, event);
    if(binding_command.size != 0 && !uishell_is_edit_command(binding_command))
    {
      U32 hit_char = wm_codepoint_from_modifiers_and_key(event->modifiers, event->key);
      if(hit_char == 0 || allow_text)
      {
        String8 cmd_name = binding_command;
        for(U64 idx = 0; idx < ArrayCount(RD_APP_BINDING_VERSION_REMAP_OLD_NAME_TABLE); idx += 1)
        {
          if(str8_match(RD_APP_BINDING_VERSION_REMAP_OLD_NAME_TABLE[idx], cmd_name, StringMatchFlag_CaseInsensitive))
          {
            cmd_name = RD_APP_BINDING_VERSION_REMAP_NEW_NAME_TABLE[idx];
          }
        }
        // rd_frame_build derives focused_view from this same current view register.
        if(terminal)
        { uishell_terminal_page_binding_accept(ws, event->key, cmd_name, uishell_regs()->view); }
        uishell_cmd("run_command", .cmd_name = cmd_name);
        // Reuse #152's per-window latch. Only correlated physical text is
        // consumed; no codepoint search may eat later typing or composition.
        ws->edit_chord_held[event->key] = UIShell_ConsumedChord_Command;
        take = 1;
        if(event->modifiers & WM_Modifier_Alt)
        {
          ws->menu_bar_focus_press_started = 0;
        }
      }
    }
    else if(WM_Key_F1 <= event->key && event->key <= WM_Key_F19)
    {
      ws->menu_bar_focus_press_started = 0;
    }
    rd_request_frame();
  }
  return take;
}

// Content routing is shared by the event loop and input diagnostics.
internal B32
uishell_route_content_activation(RD_WindowState *ws, WM_Event *event, B32 allow_text)
{
  if(!ws || ws == &rd_nil_window_state ||
     (!wm_window_match(event->window, wm_window_zero()) && !wm_window_match(event->window, ws->os)) ||
     rd_state->popup_active || ws->query_is_active || rd_window_chrome_has_keys(ws)) { return 0; }
  if(uishell_jackstay_release_event(uishell_regs()->view,event)) { return 1; }
  if(event->kind == WM_EventKind_Press && event->key > WM_Key_Null && event->key < WM_Key_COUNT)
  {
    Temp scratch = scratch_begin(0,0);
    String8 command = cfg_command_from_menu_or_binding(scratch.arena,rd_state->key_map,event);
    UIShell_AppCmdInfo info = uishell_app_cmd_info_from_string(command);
    B32 take = (info.flags & UIShell_CmdFlag_GlobalShortcut) &&
      uishell_route_command_activation(scratch.arena,ws,event,0,allow_text);
    scratch_end(scratch);
    if(take)
    {
      // This whole gesture belongs to the shell, even if focus changes before
      // key-up or the platform emits associated text later in the batch.
      ws->edit_chord_held[event->key] = UIShell_ConsumedChord_GlobalCommand;
      return 1;
    }
  }
  if(ui_text_field_focus_in(ws->ui)) { return 0; }
  return uishell_jackstay_event(uishell_regs()->view,event);
}

// What can hold input back, in the order it came (flotilla#6169): a menu takes
// the keys only from the build after the one that opens it.
internal B32
rd_event_is_input(WM_Event *event)
{
  switch(event->kind)
  {
    case WM_EventKind_Press:
    case WM_EventKind_Release:
    case WM_EventKind_Text:
    case WM_EventKind_MouseMove:
    case WM_EventKind_Scroll:
    case WM_EventKind_Magnify:
    case WM_EventKind_FileDrop:
    case WM_EventKind_MenuCommand: { return 1; }
    default: { return 0; }
  }
}

// Whether a menu that an earlier frame's key opened or closed is still to
// take the keys, or give them back.
internal B32
rd_input_waits_for_menu(RD_WindowState *ws)
{
  return ui_menus_unsettled(ws->ui) || (ws->key_may_open_menu && rd_state->cmds[0].count != 0);
}

// Whether what the UI does with `event` may open or close a menu. A menu's
// own arrows don't, and a held one may repeat faster than frames come.
internal B32
rd_key_may_open_menu(Arena *arena, RD_WindowState *ws, WM_Event *event)
{
  B32 chrome = rd_window_chrome_has_keys(ws);
  if(event->kind == WM_EventKind_Text) { return chrome; }
  if(event->kind != WM_EventKind_Press || event->key == WM_Key_LeftMouseButton ||
     event->key == WM_Key_MiddleMouseButton || event->key == WM_Key_RightMouseButton) { return 0; }
  if(!chrome && rd_state->alt_menu_bar_enabled && event->modifiers == WM_Modifier_Alt) { return 1; }
  if(!chrome) { return str8_match(cfg_command_from_menu_or_binding(arena, rd_state->key_map, event), str8_lit("accept"), 0); }
  B32 in_menu = ws->ui->menus[0].open;
  return !(event->key == WM_Key_Tab || (in_menu ? event->key == WM_Key_Up || event->key == WM_Key_Down
                                                : event->key == WM_Key_Left || event->key == WM_Key_Right));
}

// Closes a window state whose config is gone or untouched, with its sidebar
// (the core) and native window.
internal void
rd_window_state_release(RD_WindowState *ws)
{
  U64 slot_idx = u64_djb2_hash_from_str8(str8_struct(&ws->cfg_id))%rd_state->window_state_slots_count;
  rd_drag_kill_from_window(ws->cfg_id);
  for(WM_Event *event = rd_state->held_events.first, *next = 0; event != 0; event = next)
  {
    next = event->next;
    if(wm_window_match(event->window, ws->os)) { wm_eat_event(&rd_state->held_events, event); }
  }
  uishell_sidebar_release(ws->sidebar);
  if(ws->arrange) { wheelhouse_arrange_free(ws->arrange); }
  if(ws->touch) { wheelhouse_touch_free(ws->touch); }
  uishell_capture_forget(ws->ui);
  ui_state_release(ws->ui);
  // Renderer teardown uses the native handle, so it must finish before
  // close returns the popup record to the window manager's pool.
  for(U64 i = 0; i < ArrayCount(ws->popups); i++)
  {
    if(!r_handle_match(ws->popups[i].r, r_handle_zero())) { r_window_unequip(ws->popups[i].os, ws->popups[i].r); }
    if(!wm_window_match(ws->popups[i].os, wm_window_zero())) { wm_window_close(ws->popups[i].os); }
    MemoryZeroStruct(&ws->popups[i]);
  }
  r_window_unequip(ws->os, ws->r);
  wm_window_close(ws->os);
  arena_release(ws->drop_completion_arena);
  arena_release(ws->query_arena);
  arena_release(ws->completion_arena);
  arena_release(ws->arena);
  DLLRemove_NPZ(&rd_nil_window_state, rd_state->first_window_state, rd_state->last_window_state, ws, order_next, order_prev);
  DLLRemove_NP(rd_state->window_state_slots[slot_idx].first, rd_state->window_state_slots[slot_idx].last, ws, hash_next, hash_prev);
  SLLStackPush_N(rd_state->free_window_state, ws, order_next);
}

// Runs the command that asked for a file, now that there is one.
internal void
rd_take_request_results(void)
{
  Temp scratch = scratch_begin(0, 0);
  for(WM_RequestResult result = {0}; wm_take_request_result(scratch.arena, &result);)
  {
    if(result.id != rd_state->file_request) { continue; }
    UIShell_Regs *regs = rd_state->file_request_regs;
    String8 path = path_normalized_from_string(scratch.arena, result.path);
    // Its window may have closed meanwhile.
    if(result.accepted && path.size != 0 && cfg_node_from_id(regs->window) != &cfg_nil_node)
    {
      UIShell_Regs *asked = uishell_push_regs_(regs);
      String8 cmd_name = asked->cmd_name;
      asked->cmd_name = str8_zero();
      asked->file_path = push_str8_copy(rd_frame_arena(), path);
      uishell_push_cmd_current(cmd_name);
      asked->file_path = str8_chop_last_slash(asked->file_path);
      uishell_push_cmd_current(str8_lit("set_current_path"));
      uishell_pop_regs();
    }
    rd_state->file_request = 0;
    rd_state->file_request_regs = 0;
    arena_clear(rd_state->file_request_arena);
  }
  scratch_end(scratch);
}

internal void
rd_frame_begin(RD_Turn *turn)
{
  ProfBeginFunction();
  // Ends with the build, so what a wait's callbacks log is the frame's.
  log_scope_begin();
  
  //////////////////////////////
  //- rjf: (DEBUG) take top-level cfg roots, stringize them, and store them to hash store
  //
#if 0
  {
    struct
    {
      C_Key key;
      String8 name;
    }
    table[] =
    {
      {rd_state->user_cfg_string_key, str8_lit("user")},
      {rd_state->project_cfg_string_key, str8_lit("project")},
      {rd_state->cmdln_cfg_string_key, str8_lit("command_line")},
      {rd_state->transient_cfg_string_key, str8_lit("transient")},
    };
    for EachElement(idx, table)
    {
      Arena *arena = arena_alloc();
      String8 data = cfg_string_from_tree(arena,
                                          str8_zero(),
                                          cfg_node_child_from_string(cfg_node_root(), table[idx].name));
      c_submit_data(table[idx].key, &arena, data);
    }
  }
#endif
  
  //////////////////////////////
  //- rjf: do per-frame resets
  //
  {
    Temp scratch = scratch_begin(0, 0);
    rd_state->top_regs = &rd_state->base_regs;
    uishell_regs_copy_contents(scratch.arena, &rd_state->top_regs->v, &rd_state->top_regs->v);
    arena_clear(rd_frame_arena());
    uishell_regs_copy_contents(rd_frame_arena(), &rd_state->top_regs->v, &rd_state->top_regs->v);
    scratch_end(scratch);
  }
  if(rd_state->next_hover_regs != 0)
  {
    rd_state->hover_regs = push_array(rd_frame_arena(), UIShell_Regs, 1);
    rd_state->hover_regs[0] = uishell_regs_copy(rd_frame_arena(), rd_state->next_hover_regs);
    rd_state->hover_regs_slot = rd_state->next_hover_regs_slot;
    rd_state->next_hover_regs = 0;
  }
  else
  {
    rd_state->hover_regs = push_array(rd_frame_arena(), UIShell_Regs, 1);
    rd_state->hover_regs_slot = UIShell_ContextRegSlot_Null;
  }
  turn->allow_text_hotkeys = !rd_state->text_edit_mode;
  turn->was_idle = 1;
  rd_state->text_edit_mode = 0;
  if(!turn->live)
  {
    arena_clear(rd_state->cmd_output_arena);
    MemoryZeroStruct(&rd_state->cmd_outputs);
  }
  
  if(!turn->live) { rd_dock_restore_layouts(); }

  //////////////////////////////
  //- rjf: select a shown tab in each of the Visible Workspace's panels that has none
  //
  if(!turn->live)
  {
    Temp scratch = scratch_begin(0, 0);
    CFG_NodePtrList windows = cfg_node_top_level_list_from_string(scratch.arena, str8_lit("window"));
    for(CFG_NodePtrNode *window_n = windows.first; window_n != 0; window_n = window_n->next)
    {
      UIShell_ControlledSplit root_controlled_split = uishell_root_controlled_split_from_window(scratch.arena, window_n->v);
      UIShell_MaterializedWorkspace *workspace = root_controlled_split.inventory.selected;
      RD_PanelTree panel_tree = workspace ? workspace->mount.panel_tree : (RD_PanelTree){&rd_nil_panel_node};
      for(RD_PanelNode *p = panel_tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(panel_tree.root, p).next)
      {
        if(!rd_view_address_is_nil(p->selected_tab)) { continue; }
        for(RD_ViewAddressNode *tab_n = p->tabs.first; tab_n != 0; tab_n = tab_n->next)
        {
          if(rd_view_is_project_filtered(tab_n->v)) { continue; }
          uishell_cmd("focus_tab", .panel = p->address, .tab = tab_n->v);
          break;
        }
      }
    }
    scratch_end(scratch);
  }

  //////////////////////////////
  //- rjf: garbage collect untouched immediate cfg trees
  //
  if(!turn->live)
  {
    CFG_Node *transient = cfg_node_child_from_string(cfg_node_root(), str8_lit("transient"));
    B32 keep_all = rd_state->hot_immediates_count > ArrayCount(rd_state->hot_immediates);
    for(CFG_Node *tln = transient->first, *next = &cfg_nil_node; tln != &cfg_nil_node && !keep_all; tln = next)
    {
      next = tln->next;
      if(str8_match(tln->string, str8_lit("immediate"), 0))
      {
        B32 hot = 0;
        for(U64 i = 0; i < rd_state->hot_immediates_count && !hot; i++)
        {
          hot = rd_state->hot_immediates[i] == tln->id;
        }
        if(!hot)
        {
          cfg_node_release(rd_state->cfg, tln);
        }
      }
    }
    rd_state->hot_immediates_count = 0;
  }
  
  //////////////////////////////
  //- release the states of Views that left a live place, and the
  // arrangements of owners that went
  //
  if(!turn->live)
  {
    rd_view_states_release_unowned();
    rd_arrangements_release_unowned();
  }
  
  //////////////////////////////
  //- rjf: animate all views
  //
  if(!turn->live)
  {
    B32 any_window_is_focused = 0;
    for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
    {
      if(wm_window_facts(w->os)->focused)
      {
        any_window_is_focused = 1;
        break;
      }
    }
    F32 slow_rate = 1 - pow_f32(2, (-10.f * rd_state->frame_dt));
    F32 fast_rate = 1 - pow_f32(2, (-40.f * rd_state->frame_dt));
    for EachIndex(slot_idx, rd_state->view_state_slots_count)
    {
      for(RD_ViewState *vs = rd_state->view_state_slots[slot_idx].first;
          vs != 0;
          vs = vs->hash_next)
      {
        F32 scroll_x_diff = (-vs->scroll_pos.x.off);
        F32 scroll_y_diff = (-vs->scroll_pos.y.off);
        F32 loading_t_diff = (vs->loading_t_target - vs->loading_t);
        vs->scroll_pos.x.off += scroll_x_diff*rd_state->scrolling_animation_rate;
        vs->scroll_pos.y.off += scroll_y_diff*rd_state->scrolling_animation_rate;
        vs->loading_t += loading_t_diff * slow_rate;
        if((any_window_is_focused && abs_f32(loading_t_diff) > 0.01f) ||
           abs_f32(scroll_x_diff) > 0.01f ||
           abs_f32(scroll_y_diff) > 0.01f)
        {
          rd_request_frame();
        }
        if(abs_f32(scroll_x_diff) <= 0.01f)
        {
          vs->scroll_pos.x.off = 0;
        }
        if(abs_f32(scroll_y_diff) <= 0.01f)
        {
          vs->scroll_pos.y.off = 0;
        }
        CFG_Node *vcfg = rd_cfg_from_view(vs->view);
        if(rd_view_is_selected(vs->view) || cfg_node_child_from_string(vcfg, str8_lit("selected")) != &cfg_nil_node)
        {
          if(vs->loading_t_target > 0.5f && any_window_is_focused)
          {
            rd_request_frame();
          }
          vs->loading_t_target = 0;
        }
      }
    }
  }
  ProfEnd();
}

internal B32
rd_frame_due(RD_Turn *turn, WM_EventList *batch, U64 now_us, WM_Wait *wait)
{
  if(batch != 0)
  {
    B32 timed_out = turn->polls_next;
    turn->events.frame_ready |= batch->frame_ready;
    wm_event_list_concat_in_place(&turn->events, batch);
    turn->pumped = 1;
    // Windows' timed waits can end up to a timer tick early.
    if(timed_out && turn->events.count == 0 && !turn->events.frame_ready && wm_wakeups_sent() == rd_state->wakeups_built &&
       now_us + RD_IDLE_POLL_EARLY_US >= rd_state->idle_poll_due_us)
    {
      rd_state->idle_poll_due_us = 0;
      if(rd_state->idle_poll != 0) { rd_state->idle_poll(); }
      rd_autosave_when_due(0, now_us);
      turn->pumped = 0;
    }
  }
  // One build per presented frame. Input that arrives between display
  // opportunities waits, with whatever follows it, for the next one: a
  // build that is never presented still advances caches as if it had drawn.
  // No window state exists before the first frame makes one.
  B32 any_ready = 0, any_pending = 0, any_requested = 0, any_unshown = rd_state->first_window_state == &rd_nil_window_state;
  if(rd_state->frame_deadline_us != 0 && now_us >= rd_state->frame_deadline_us)
  {
    rd_state->frame_deadline_us = 0;
    rd_state->num_frames_requested = Max(rd_state->num_frames_requested, 1);
  }
  for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
  {
    B32 requested = rd_state->num_frames_requested != 0 || DEV_always_refresh || w->render_pending || turn->events.count != 0;
    r_window_request_frame(w->os, w->r, requested);
    if(!turn->pumped) { turn->was_idle &= !requested; }
    any_requested |= requested;
    B32 presentable = !rd_state->frame_replay.no_presentation;
    any_ready |= requested && presentable && r_window_frame_ready(w->os, w->r);
    any_pending |= presentable && r_window_frame_pending(w->os, w->r);
    any_unshown |= w->frames_alive == 0;
  }
  if(turn->pumped && (any_ready || !any_pending))
  {
    rd_state->wakeups_built = wm_wakeups_sent();
    if(rd_state->frame_metrics != 0) { rd_state->frame_metrics->event_wait_us += turn->events.wait_time_us; }
    return 1;
  }
  // Presentation callbacks wake the same wait as input.
  B32 waits = turn->pumped || (rd_state->num_frames_requested == 0 && !DEV_always_refresh) || (any_pending && !any_ready);
  // A timed request bounds the wait; when it comes due the next call
  // requests its frame.
  U64 until_us = waits ? rd_state->frame_deadline_us : 0;
  // A request no window can present (each one covered or its display
  // asleep, with no drawable coming) builds unseen, and an unseen build
  // doesn't use up the request. Pace those builds rather than calling
  // without a wait: input still wakes the loop at once. A window is shown
  // after its first build, so that one comes at once.
  if(!waits && !any_ready && !any_pending && !any_unshown)
  {
    waits = 1;
    U64 unseen_due_us = now_us + RD_UNSEEN_FRAME_INTERVAL_US;
    until_us = rd_state->frame_deadline_us != 0 ? Min(rd_state->frame_deadline_us, unseen_due_us) : unseen_due_us;
  }
  // With no frame coming, the idle poll bounds the wait as well. When the
  // wait ends at its time with nothing to show for it (no event, no wake,
  // no display callback), it runs and the frame waits again: nothing asks
  // for a frame because time passed, only the poll if what it polled
  // changed. With a frame coming, the app polls before building it.
  turn->polls_next = waits && !any_requested && rd_state->idle_poll_due_us != 0 &&
                     (until_us == 0 || rd_state->idle_poll_due_us < until_us);
  if(turn->polls_next) { until_us = rd_state->idle_poll_due_us; }
  wait->kind = !waits ? WM_WaitKind_Now : until_us != 0 ? WM_WaitKind_Time : WM_WaitKind_Event;
  wait->until_us = until_us;
  return 0;
}

internal void
rd_frame_build(RD_Turn *turn)
{
  ProfBeginFunction();
  Temp scratch = scratch_begin(0, 0);
  WM_EventList events = turn->events;
  B32 allow_text_hotkeys = turn->allow_text_hotkeys;

  //////////////////////////////
  //- rjf: push frame scopes
  //
  Access *frame_access_restore = rd_state->frame_access;
  rd_state->frame_access = access_open();
  uishell_themes_frame();
  
  //////////////////////////////
  //- rjf: calculate avg length in us of last many frames
  //
  U64 frame_time_history_avg_us = 0;
  {
    U64 num_frames_in_history = Min(ArrayCount(rd_state->frame_time_us_history), rd_state->frame_index);
    U64 frame_time_history_sum_us = 0;
    if(num_frames_in_history > 0)
    {
      for(U64 idx = 0; idx < num_frames_in_history; idx += 1)
      {
        frame_time_history_sum_us += rd_state->frame_time_us_history[idx];
      }
      frame_time_history_avg_us = frame_time_history_sum_us/num_frames_in_history;
    }
  }
  
  //////////////////////////////
  //- rjf: pick target hz
  //
  // pick among a number of sensible targets to snap to, given how well
  // we've been performing
  //
  // TODO(rjf): maximize target, given all windows and their monitors
  //
  F32 target_hz = wm_get_system_info()->default_refresh_rate;
  if(rd_state->frame_index > 32)
  {
    F32 possible_alternate_hz_targets[] = {target_hz, 60.f, 75.f, 120.f, 144.f, 165.f, 240.f, 360.f};
    F32 best_target_hz = target_hz;
    S64 best_target_hz_frame_time_us_diff = max_S64;
    for(U64 idx = 0; idx < ArrayCount(possible_alternate_hz_targets); idx += 1)
    {
      F32 candidate = possible_alternate_hz_targets[idx];
      if(candidate <= target_hz)
      {
        U64 candidate_frame_time_us = 1000000/(U64)candidate;
        S64 frame_time_us_diff = (S64)frame_time_history_avg_us - (S64)candidate_frame_time_us;
        if(abs_s64(frame_time_us_diff) < best_target_hz_frame_time_us_diff &&
           frame_time_history_avg_us < candidate_frame_time_us + candidate_frame_time_us/4)
        {
          best_target_hz = candidate;
          best_target_hz_frame_time_us_diff = frame_time_us_diff;
        }
      }
    }
    target_hz = best_target_hz;
  }
  
  //////////////////////////////
  //- rjf: target Hz -> delta time
  //
  U64 frame_now_us = now_time_us();
  F32 elapsed_dt = !turn->was_idle && rd_state->frame_last_time_us ? (F32)(frame_now_us-rd_state->frame_last_time_us)/1000000.f : 1.f/target_hz;
  rd_state->frame_last_time_us = frame_now_us;
  rd_state->frame_dt = rd_state->frame_replay.fixed_dt > 0 ? rd_state->frame_replay.fixed_dt : Clamp(0.f, elapsed_dt, 0.1f);
  
  //////////////////////////////
  //- rjf: begin measuring actual per-frame work
  //
  U64 begin_time_us = now_time_us();
  
  //////////////////////////////
  //- rjf: bind change
  //
  B32 cancel_recording = wm_events_cancel_key_recording(&events);
  if(rd_state->bind_change_active && (!rd_state->popup_active || cancel_recording))
  {
    CFG_Binding now = {0};
    CFG_BindingRecording recording = cfg_record_binding(&events, &now);
    if(recording == CFG_BindingRecording_Removed || recording == CFG_BindingRecording_Recorded)
    { rd_shortcut_change(rd_state->bind_change_cmd_name, rd_state->bind_change_binding, now); }
    if(recording != CFG_BindingRecording_Waiting)
    {
      rd_state->bind_change_active = 0;
      rd_request_frame();
    }
  }
  rd_key_map_refresh();
  
  //////////////////////////////
  //- rjf: get fonts from config
  //
  ProfScope("get fonts from config")
  {
    String8 main_font_name = rd_setting_from_name(str8_lit("main_font"));
    String8 code_font_name = rd_setting_from_name(str8_lit("code_font"));
    rd_state->font_slot_table[RD_FontSlot_Main]  = fnt_tag_from_path(main_font_name);
    rd_state->font_slot_table[RD_FontSlot_Code]  = fnt_tag_from_path(code_font_name);
    // A UI font from settings is also its own semibold: only the embedded
    // default comes with a semibold face. Group headers then go by size.
    rd_state->font_slot_table[RD_FontSlot_MainSemibold] = rd_state->font_slot_table[RD_FontSlot_Main];
    if(fnt_tag_match(rd_state->font_slot_table[RD_FontSlot_Main], fnt_tag_zero()))
    {
      rd_state->font_slot_table[RD_FontSlot_Main] = fnt_tag_from_static_data_string(&rd_default_main_font_bytes);
      rd_state->font_slot_table[RD_FontSlot_MainSemibold] = fnt_tag_from_static_data_string(&rd_default_main_semibold_font_bytes);
    }
    if(fnt_tag_match(rd_state->font_slot_table[RD_FontSlot_Code], fnt_tag_zero()))
    {
      rd_state->font_slot_table[RD_FontSlot_Code] = fnt_tag_from_static_data_string(&rd_default_code_font_bytes);
    }
    rd_state->font_slot_table[RD_FontSlot_Icons] = fnt_tag_from_static_data_string(&rd_icon_font_bytes);
  }
  //////////////////////////////
  //- apply window manager preferences from config
  //
  {
    local_persist B32 initialized = 0;
    local_persist B32 last_mac_window_decorations = 0;
    local_persist B32 last_mac_native_menu_bar = 0;
    B32 mac_window_decorations = rd_setting_b32_from_name(str8_lit("mac_window_decorations"));
    // The user's: no window may have the focus, and the Mac's bar is the app's.
    B32 mac_native_menu_bar = rd_user_setting_b32(str8_lit("mac_native_menu_bar"));
    if(!initialized || last_mac_window_decorations != mac_window_decorations)
    {
      wm_set_preferred_window_decorations(mac_window_decorations);
      last_mac_window_decorations = mac_window_decorations;
    }
    if(!initialized || last_mac_native_menu_bar != mac_native_menu_bar)
    {
      wm_set_preferred_native_menu_bar(mac_native_menu_bar);
      last_mac_native_menu_bar = mac_native_menu_bar;
    }
    initialized = 1;
  }
  if(OS_MAC) { rd_wm_set_main_menu(); }

  //////////////////////////////
  //- rjf: consume events
  //
  ProfScope("consume events")
  {
    wm_event_list_concat_in_place(&events, &rd_state->frame_replay.wm_events);
    uishell_touch_events(rd_frame_arena(), &events);
    if(rd_state->held_events.count != 0)
    {
      WM_EventList arrived = events;
      events = rd_state->held_events;
      MemoryZeroStruct(&rd_state->held_events);
      wm_event_list_concat_in_place(&events, &arrived);
      Swap(Arena *, rd_state->held_arenas[0], rd_state->held_arenas[1]);
      arena_clear(rd_state->held_arenas[0]);
    }
    for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
    { ws->key_may_open_menu = rd_input_waits_for_menu(ws); }
    for(WM_Event *event = events.first, *next = 0;
        event != 0;
        event = next)
      UIShell_RegsScope()
    {
      next = event->next;
      RD_WindowState *ws = rd_window_state_from_os_handle(event->window);
      if(ws != 0 && ws != &rd_nil_window_state && ws->key_may_open_menu && rd_event_is_input(event))
      {
        WM_EventList one = {.first = event, .last = event, .count = 1};
        wm_eat_event(&events, event);
        event->next = event->prev = 0;
        WM_EventList copy = wm_event_list_copy(rd_state->held_arenas[0], &one);
        copy.first->string = push_str8_copy(rd_state->held_arenas[0], event->string);
        wm_event_list_concat_in_place(&rd_state->held_events, &copy);
        rd_request_frame();
        continue;
      }
      if(ws != 0 && ws != rd_window_state_from_cfg(cfg_node_from_id(uishell_regs()->window)))
      {
        Temp scratch = scratch_begin(0, 0);
        UIShell_ControlledSplit root_controlled_split = uishell_root_controlled_split_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id));
        UIShell_WorkspaceMount *workspace_mount = uishell_controlled_split_selected_mount(&root_controlled_split);
        RD_PanelTree panel_tree = workspace_mount->panel_tree;
        uishell_regs()->window = ws->cfg_id;
        uishell_regs()->panel  = panel_tree.focused->address;
        uishell_regs()->tab    = panel_tree.focused->selected_tab;
        uishell_regs()->view   = panel_tree.focused->selected_tab;
        scratch_end(scratch);
      }
      if(ws && ws != &rd_nil_window_state && event->kind == WM_EventKind_PopupDismissed)
      {
        UI_State *saved_ui = ui_state;
        ui_select_state(ws->ui);
        ui_ctx_menu_close();
        for EachElement(i, ws->ui->menus) { ws->ui->menus[i].open_t = 0; }
        ui_select_state(saved_ui);
        rd_request_frame();
        continue;
      }
#if OS_LINUX && !WM_STUB
      if(event->kind == WM_EventKind_WindowLoseFocus && ws != 0 && ws->ui != 0 &&
         ws->ui->menu_bounds.x1 > ws->ui->menu_bounds.x0 &&
         wm_native_surface(ws->os).kind == WM_NativeSurfaceKind_X11)
      {
        for EachElement(i, ws->ui->menus) { ws->ui->menus[i].next_open = 0; }
      }
#endif
      uishell_arrange_look_event(ws, event, now_time_us());
      B32 card_took_event = uishell_sidebar_card_wm_event(ws, event);
      CFG_Node *focused_view = rd_cfg_from_view(uishell_regs()->view);
      // Terminal views get physical keyboard input before command bindings; Super stays available for app shortcuts.
      B32 terminal_input_is_focused = (ws != 0 &&
                                       ws != &rd_nil_window_state &&
                                       !rd_state->popup_active &&
                                       !ws->query_is_active &&
                                       !rd_window_chrome_has_keys(ws) &&
                                       !ui_text_field_focus_in(ws->ui) &&
                                       str8_match(focused_view->string, str8_lit("terminal"), 0) &&
                                       !uishell_follow_page_has_keys(uishell_regs()->view));
      B32 terminal_claims_keyboard_input = (terminal_input_is_focused &&
                                            !(event->modifiers & WM_Modifier_Super) &&
                                            (event->kind == WM_EventKind_Press ||
                                             event->kind == WM_EventKind_Release ||
                                             event->kind == WM_EventKind_Text));
      if(ws != 0 && ws != &rd_nil_window_state && !terminal_claims_keyboard_input && !card_took_event)
      { ws->key_may_open_menu |= rd_key_may_open_menu(scratch.arena, ws, event); }
      B32 take = card_took_event;
      if(!take) { take = uishell_arrange_event(scratch.arena, ws, event, allow_text_hotkeys); }
      // Capture release is reserved ahead of configurable editing bindings.
      if(!take) { take = uishell_jackstay_release_event(uishell_regs()->view,event); }
      B32 terminal_edit_owner = terminal_input_is_focused ||
        (ws && ws != &rd_nil_window_state && ws->ui && ws->ui->edit_owner_terminal &&
         !rd_state->popup_active && !ws->query_is_active);
      if(!take) { take = uishell_route_edit_activation(scratch.arena, ws, event, terminal_edit_owner); }
      String8 repeat_page_command = {0};
      if(!take) { take = uishell_terminal_page_binding_event(ws, event,
        terminal_input_is_focused ? uishell_regs()->view : rd_nil_view_address, &repeat_page_command); }
      if(repeat_page_command.size) { uishell_cmd("run_command", .cmd_name = repeat_page_command); }
      if(!take) { take = uishell_route_content_activation(ws, event, allow_text_hotkeys); }
      
      //- rjf: try drag/drop drop-kickoff
      if(rd_drag_is_active() && event->kind == WM_EventKind_Release && event->key == WM_Key_LeftMouseButton)
      {
        rd_state->drag_drop_state = RD_DragDropState_Dropping;
      }
      
      //- rjf: try window close
      if(!take && event->kind == WM_EventKind_WindowClose && ws != 0)
      {
        take = 1;
        uishell_cmd("exit");
      }

      if(!take && event->kind == WM_EventKind_MenuCommand)
      {
        take = uishell_route_command_activation(scratch.arena, ws, event,
                                                terminal_input_is_focused, allow_text_hotkeys);
      }

      // The tool strip gives the keys back with Escape, or a press anywhere else.
      if(ws && ws != &rd_nil_window_state && ws->tool_strip_focused && event->kind == WM_EventKind_Press && !ws->ui->menus[0].open)
      {
        B32 escape = !take && event->key == WM_Key_Esc;
        B32 elsewhere = event->key == WM_Key_LeftMouseButton && ws->sidebar && !contains_2f32(ws->sidebar->strip_rect, event->pos);
        if(escape || elsewhere) { ws->tool_strip_focused = 0; rd_request_frame(); }
        take = take || escape;
      }

      //- try menu bar operations
      if(rd_state->alt_menu_bar_enabled && !wm_application_menu_bar_is_native())
      {
        if(!take && event->kind == WM_EventKind_Press && event->key == WM_Key_Alt && event->modifiers == 0 && event->is_repeat == 0)
        {
          take = 1;
          rd_request_frame();
          ws->menu_bar_focused_on_press = ws->menu_bar_focused;
          ws->menu_bar_focus_press_started = 1;
        }
        if(!take && event->kind == WM_EventKind_Release && event->key == WM_Key_Alt && event->modifiers == 0 && event->is_repeat == 0)
        {
          take = 1;
          rd_request_frame();
        }
        if(ws->menu_bar_focused && event->kind == WM_EventKind_Press && event->key == WM_Key_Alt && event->modifiers == 0 && event->is_repeat == 0)
        {
          take = 1;
          rd_request_frame();
          ws->menu_bar_focused = 0;
        }
        else if(ws->menu_bar_focus_press_started && !ws->menu_bar_focused && event->kind == WM_EventKind_Release && event->modifiers == 0 && event->key == WM_Key_Alt && event->is_repeat == 0)
        {
          take = 1;
          rd_request_frame();
          ws->menu_bar_focused = !ws->menu_bar_focused_on_press;
          ws->menu_bar_focus_press_started = 0;
          // The button has them from the next build.
          ws->key_may_open_menu = 1;
        }
        else if(event->kind == WM_EventKind_Press && event->key == WM_Key_Esc && ws->menu_bar_focused && !ws->ui->menus[0].open)
        {
          take = 1;
          rd_request_frame();
          ws->menu_bar_focused = 0;
        }
      }
      
      //- rjf: try hotkey presses
      if(!take)
      {
        take = uishell_route_command_activation(scratch.arena, ws, event,
                                                terminal_input_is_focused, allow_text_hotkeys);
      }

      //- rjf: try text events
      if(!take && event->kind == WM_EventKind_Text && (event->modifiers & WM_Modifier_Super))
      {
        take = 1;
      }
      if(!take && event->kind == WM_EventKind_Text && !terminal_claims_keyboard_input)
      {
        String32 insertion32 = str32(&event->character, 1);
        String8 insertion8 = str8_from_32(scratch.arena, insertion32);
        uishell_cmd("insert_text", .string = insertion8);
        rd_request_frame();
        take = 1;
        if(event->modifiers & WM_Modifier_Alt)
        {
          ws->menu_bar_focus_press_started = 0;
        }
      }
      
      //- rjf: do fall-through
      // A wake (wm_send_wakeup_event's on macOS, or a window-system notice on
      // X11) carries nothing for the UI: the frame it woke is built either
      // way, and running a command would ask for four more. What woke it asks
      // for any it needs.
      if(!take && (event->kind == WM_EventKind_Wakeup || event->kind == WM_EventKind_ModifiersChange))
      {
        take = 1;
      }
      if(!take)
      {
        take = 1;
        uishell_cmd("wm_event", .wm_event = event);
      }
      
      //- rjf: take
      if(take)
      {
        wm_eat_event(&events, event);
      }
    }
  }
  
  //////////////////////////////
  //- commands whose file has been picked
  if(!turn->live) { rd_take_request_results(); }

  //- rjf: loop - consume events in core, tick engine, and repeat
  //
  UIShell_Cmd *cmd = 0;
  ProfScope("loop - consume events in core, tick engine, and repeat") for(U64 cmd_process_loop_idx = 0; cmd_process_loop_idx < 3; cmd_process_loop_idx += 1)
  {
    ////////////////////////////
    //- rjf: unpack settings used earlier than this point in the frame, for the next one
    //
    rd_state->alt_menu_bar_enabled = rd_setting_b32_from_name(str8_lit("focus_menu_bar_with_alt"));
    
    ////////////////////////////
    //- rjf: process top-level graphical commands
    //
    if(!turn->live) ProfScope("process top-level graphical commands")
    {
      for(;uishell_next_cmd(&cmd);) UIShell_RegsScope()
      {
        // rjf: unpack command
        MemoryCopyStruct(uishell_regs(), cmd->regs);
        
        // rjf: request frame
        rd_request_frame();
        snprintf((char *)rd_state->frame_command, sizeof(rd_state->frame_command), "%.*s", str8_varg(cmd->name));
        
        // An Automation Endpoint invocation's commands may be refused, and
        // the user errors they log are its result (ADR 0014); they still
        // reach the user.
        U64 automation = cmd->regs->automation;
        if(automation != 0 && !UISHELL_APP_AUTOMATION_ADMIT(cmd->name, cmd->regs)) { continue; }
        if(automation != 0) { log_scope_begin(); }
        rd_state->running_cmd = cmd;
        
        // rjf: process command
        for(UIShell_CmdPack *pack = rd_state->first_cmd_pack; pack != 0; pack = pack->next)
        {
          if(pack->dispatch != 0 && pack->dispatch(cmd->name))
          {
            break;
          }
        }
        
        if(automation != 0)
        {
          Temp log_scratch = scratch_begin(0, 0);
          LogScopeResult log = log_scope_end_into_parent(log_scratch.arena);
          UISHELL_APP_AUTOMATION_RAN(automation, log.strings[LogMsgKind_UserError]);
          scratch_end(log_scratch);
        }
        rd_state->running_cmd = 0;
      }
    }
    
    U64 cmd_count_pre_tick = rd_state->cmds[0].count;
    
    ////////////////////////////
    //- rjf: early-out if no new commands
    //
    if(rd_state->cmds[0].count == cmd_count_pre_tick)
    {
      break;
    }
  }
  
  if(!turn->live) { rd_dock_restore_layouts(); }

  //////////////////////////////
  //- rjf: autosave if needed
  //
  // After the frame's commands, so it saves what they changed.
  if(!turn->live) { rd_autosave_when_due(1, now_time_us()); }

  //////////////////////////////
  //- rjf: update window titles
  //
  if(!turn->live)
  {
    Temp scratch = scratch_begin(0, 0);
    String8 window_title = rd_push_window_title(scratch.arena);
    if(!str8_match(window_title, rd_state->last_window_title, 0))
    {
      for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
      {
        wm_window_set_title(ws->os, window_title);
      }
    }
    rd_state->last_window_title = str8_copy(rd_frame_arena(), window_title);
    scratch_end(scratch);
  }
  
  ////////////////////////////
  //- rjf: rotate command slots, bump command gen counter
  //
  // in this step, we rotate the ring buffer of command batches (command
  // arenas & lists). when the cmds_gen (the position of the ring buffer)
  // is even, the command queue is in a "read/write" mode, and this is uniquely
  // usable by the core - this is done so that commands in the core can push
  // other commands, and have those other commands processed on the same frame.
  //
  // in view code, however, they can only use the current command queue in a
  // "read only" mode, because new commands pushed by those views must be
  // processed first by the core. so, before calling into view code, the
  // cmds_gen is incremented to be *odd*. this way, the views will *write*
  // commands into the 0 slot, but *read* from the 1 slot (which will contain
  // this frame's commands).
  //
  // after view code runs, the generation number is incremented back to even.
  // the commands pushed by the view will be in the queue, and the core can
  // treat that queue as r/w again.
  //
  if(!turn->live)
  {
    // rjf: rotate
    {
      Arena *first_arena = rd_state->cmds_arenas[0];
      UIShell_CmdList first_cmds = rd_state->cmds[0];
      MemoryCopy(rd_state->cmds_arenas,
                 rd_state->cmds_arenas+1,
                 sizeof(rd_state->cmds_arenas[0])*(ArrayCount(rd_state->cmds_arenas)-1));
      MemoryCopy(rd_state->cmds,
                 rd_state->cmds+1,
                 sizeof(rd_state->cmds[0])*(ArrayCount(rd_state->cmds)-1));
      rd_state->cmds_arenas[ArrayCount(rd_state->cmds_arenas)-1] = first_arena;
      rd_state->cmds[ArrayCount(rd_state->cmds_arenas)-1] = first_cmds;
    }
    
    // rjf: clear next batch
    {
      arena_clear(rd_state->cmds_arenas[0]);
      MemoryZeroStruct(&rd_state->cmds[0]);
    }
    
    // rjf: bump
    {
      rd_state->cmds_gen += 1;
    }
  }
  
  //////////////////////////////
  //- rjf: compute all ambiguous paths from view titles
  //
  ProfScope("compute all ambiguous paths from view titles")
  {
    Temp scratch = scratch_begin(0, 0);
    rd_state->ambiguous_path_slots_count = 512;
    rd_state->ambiguous_path_slots = push_array(rd_frame_arena(), RD_AmbiguousPathNode *, rd_state->ambiguous_path_slots_count);
    for(RD_WindowState *ws = rd_state->first_window_state; ws != &rd_nil_window_state; ws = ws->order_next)
    {
      CFG_Node *window = cfg_node_from_id(ws->cfg_id);
      UIShell_ControlledSplit root_controlled_split = uishell_root_controlled_split_from_window(scratch.arena, window);
      UIShell_WorkspaceMount *workspace_mount = uishell_controlled_split_selected_mount(&root_controlled_split);
      RD_PanelTree panel_tree = workspace_mount->panel_tree;
      for(RD_PanelNode *p = panel_tree.root; p != &rd_nil_panel_node; p = rd_panel_node_rec__depth_first_pre(panel_tree.root, p).next)
      {
        for(RD_ViewAddressNode *tab_n = p->tabs.first; tab_n != 0; tab_n = tab_n->next)
        {
          CFG_Node *tab = rd_cfg_from_view(tab_n->v);
          if(rd_cfg_is_project_filtered(tab))
          {
            continue;
          }
          UIShell_RegsScope(.tab = tab_n->v, .view = tab_n->v)
          {
            String8 expr = rd_expr_from_cfg(tab);
            String8 file_path = rd_file_path_from_expr(scratch.arena, expr);
            if(file_path.size != 0)
            {
              String8 name = str8_skip_last_slash(file_path);
              U64 hash = u64_djb2_hash_from_str8__case_insensitive(name);
              U64 slot_idx = hash%rd_state->ambiguous_path_slots_count;
              RD_AmbiguousPathNode *node = 0;
              for(RD_AmbiguousPathNode *n = rd_state->ambiguous_path_slots[slot_idx];
                  n != 0;
                  n = n->next)
              {
                if(str8_match(n->name, name, StringMatchFlag_CaseInsensitive))
                {
                  node = n;
                  break;
                }
              }
              if(node == 0)
              {
                node = push_array(rd_frame_arena(), RD_AmbiguousPathNode, 1);
                SLLStackPush(rd_state->ambiguous_path_slots[slot_idx], node);
                node->name = push_str8_copy(rd_frame_arena(), name);
              }
              str8_list_push(rd_frame_arena(), &node->paths, push_str8_copy(rd_frame_arena(), file_path));
            }
          }
        }
      }
    }
    scratch_end(scratch);
  }
  
  //////////////////////////////
  //- rjf: compute animation rates, given config
  //
  {
    F32 animations_f = (F32)!!rd_setting_b32_from_name(str8_lit("animations"));
    rd_state->catchall_animation_rate     = 1 - animations_f*pow_f32(2, (-60.f * rd_state->frame_dt));
    rd_state->menu_animation_rate         = 1 - animations_f*pow_f32(2, (-70.f * rd_state->frame_dt));
    rd_state->menu_animation_rate__slow   = 1 - animations_f*pow_f32(2, (-50.f * rd_state->frame_dt));
    rd_state->entity_alive_animation_rate = 1 - animations_f*pow_f32(2, (-30.f * rd_state->frame_dt));
    rd_state->rich_hover_animation_rate   = 1 - animations_f*pow_f32(2, (-50.f * rd_state->frame_dt));
    rd_state->scrolling_animation_rate    = 1 - animations_f*pow_f32(2, (-60.f * rd_state->frame_dt));
    rd_state->tooltip_animation_rate      = 1 - animations_f*pow_f32(2, (-60.f * rd_state->frame_dt));
  }
  
  //////////////////////////////
  //- rjf: animate confirmation
  //
  {
    F32 rate = rd_setting_b32_from_name(str8_lit("animations")) ? 1 - pow_f32(2, (-30.f * rd_state->frame_dt)) : 1.f;
    B32 popup_open = rd_state->popup_active;
    rd_state->popup_t += rate * ((F32)!!popup_open-rd_state->popup_t);
    if(abs_f32(rd_state->popup_t - (F32)!!popup_open) > 0.005f)
    {
      rd_request_frame();
    }
  }
  
  //////////////////////////////
  //- rjf: update/render all windows
  //
  // Live effects drain after event/command processing and before any rendering.
  // Hidden views are drained too; render admission/cache lifetime is irrelevant.
  uishell_terminal_clipboard_dispatch();
  {
    dr_begin_frame(rd_font_from_slot(RD_FontSlot_Icons));
    CFG_NodePtrList windows = cfg_node_top_level_list_from_string(scratch.arena, str8_lit("window"));
    for(CFG_NodePtrNode *n = windows.first; n != 0; n = n->next)
    {
      CFG_Node *window = n->v;
      RD_WindowState *w = rd_window_state_from_cfg(window);
      Rng2F32 client_rect = wm_window_facts(w->os)->client_rect;
      B32 geometry_changed = client_rect.x1 != w->last_window_rect.x1 || client_rect.y1 != w->last_window_rect.y1;
      if(rd_state->num_frames_requested != 0 || DEV_always_refresh || events.count != 0 || w->frames_alive == 0 || geometry_changed)
      { w->render_pending = 1; }
      r_window_request_frame(w->os, w->r, w->render_pending);
      w->render_ready = w->render_pending && !rd_state->frame_replay.no_presentation && r_window_frame_ready(w->os, w->r);
      B32 window_is_focused = wm_window_facts(w->os)->focused;
      if(window_is_focused)
      {
        rd_state->last_focused_window = w->cfg_id;
      }
      uishell_push_regs();
      uishell_regs()->window = w->cfg_id;
      if(rd_state->frame_replay.prepare_window) { rd_state->frame_replay.prepare_window(w); }
      U64 window_begin_us = rd_state->frame_metrics != 0 ? now_time_us() : 0;
      // Another window, or a new one not yet shown, can still build unpresented.
      B32 presented = w->render_ready;
      RD_SurfaceDrawnMarks drawn = presented ? (RD_SurfaceDrawnMarks){0} : rd_window_surface_drawn_marks(scratch.arena, w);
      rd_window_frame();
      if(rd_state->frame_replay.inspect_window) { rd_state->frame_replay.inspect_window(w); }
      if(!presented) { rd_window_surface_drawn_marks_restore(w, drawn); }
      // The palette's command needs a window's UI, so it waits for the first
      // window to build.
      if(rd_state->palette_at_launch)
      {
        rd_state->palette_at_launch = 0;
        uishell_cmd("open_palette", .window = w->cfg_id);
      }
      if(rd_state->frame_metrics != 0)
      { rd_state->frame_metrics->window_us += now_time_us()-window_begin_us; }
      // A diagnostic runs on the first frame and the process exits with its
      // result, unless it asks to run again `frame_diagnostic_defer` frames on
      // (to let the launch settle, or its own commands run).
      if(rd_state->frame_diagnostic != 0)
      {
        if(rd_state->frame_diagnostic_defer > 0) { rd_state->frame_diagnostic_defer -= 1; rd_request_frame(); }
        else
        {
          B32 ok = rd_state->frame_diagnostic(w);
          if(rd_state->frame_diagnostic_defer == 0) { abort_self(ok ? 0 : 1); }
          rd_request_frame();
        }
      }
      MemoryZeroStruct(&w->ui_events);
      UIShell_Regs *window_regs = uishell_pop_regs();
      if(rd_state->last_focused_window == w->cfg_id)
      {
        MemoryCopyStruct(uishell_regs(), window_regs);
      }
    }
  }
  
  //////////////////////////////
  //- rjf: garbage collect untouched window states
  //
  {
    for EachIndex(slot_idx, rd_state->window_state_slots_count)
    {
      for(RD_WindowState *ws = rd_state->window_state_slots[slot_idx].first, *next; ws != 0; ws = next)
      {
        next = ws->hash_next;
        CFG_Node *cfg = cfg_node_from_id(ws->cfg_id);
        if(cfg == &cfg_nil_node || ws->last_frame_index_touched < rd_state->frame_index || rd_state->quit)
        {
          rd_window_state_release(ws);
        }
      }
    }
  }
  
  //////////////////////////////
  //- rjf: simulate lag
  //
  if(DEV_simulate_lag)
  {
    sleep_ms(300);
  }
  
  //////////////////////////////
  //- rjf: end drag/drop if needed
  //
  if(rd_state->drag_drop_state == RD_DragDropState_Dropping)
  {
    rd_state->drag_drop_state = RD_DragDropState_Null;
  }
  
  //////////////////////////////
  //- rjf: clear frame request state
  //
  B32 any_render_ready = 0;
  for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
  { any_render_ready |= w->render_ready; }
  if(rd_state->num_frames_requested > 0 && any_render_ready)
  {
    rd_state->num_frames_requested -= 1;
  }
  
  //////////////////////////////
  //- rjf: close frame scopes
  //
  // NOTE(rjf): this always must happen before the refresh, since that
  // will sleep for vsync, and we do not want to hold handles for long,
  // since eviction threads may be waiting to get rid of stuff.
  //
  access_close(rd_state->frame_access);
  rd_state->frame_access = frame_access_restore;
  
  //////////////////////////////
  //- rjf: submit rendering to all windows
  //
  ProfScope("submit rendering to all windows")
  {
    if(rd_state->frame_metrics != 0)
    { rd_state->frame_metrics->build_us = now_time_us()-rd_state->frame_metrics->begin_us; }
    r_begin_frame();
    for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
    {
      if(w->render_ready)
      {
        r_window_begin_frame(w->os, w->r);
        dr_submit_bucket(w->os, w->r, w->draw_bucket);
        r_window_end_frame(w->os, w->r);
        wm_window_presented(w->os);
        for(U64 i = 0; i < ArrayCount(w->popups); i++)
        {
          if(w->popups[i].bucket == 0 || r_handle_match(w->popups[i].r, r_handle_zero())) { continue; }
          Rng2F32 actual = wm_window_popup_rect(w->popups[i].os);
          if(actual.x1 <= actual.x0 || actual.y1 <= actual.y0) { continue; }
          r_window_begin_frame(w->popups[i].os, w->popups[i].r);
          dr_submit_bucket(w->popups[i].os, w->popups[i].r, w->popups[i].bucket);
          r_window_end_frame(w->popups[i].os, w->popups[i].r);
          wm_window_presented(w->popups[i].os);
        }
        w->render_pending = 0;
      }
    }
    r_end_frame();
  }
  rd_view_states_free_released();

  //////////////////////////////
  //- rjf: show windows after first frame
  //
  if(!turn->live)
  {
    CFG_IDList windows_to_show = {0};
    for(RD_WindowState *w = rd_state->first_window_state; w != &rd_nil_window_state; w = w->order_next)
    {
      if(w->frames_alive == 1)
      {
        cfg_id_list_push(scratch.arena, &windows_to_show, w->cfg_id);
      }
    }
    for(CFG_IDNode *n = windows_to_show.first; n != 0; n = n->next)
    {
      CFG_Node *window = cfg_node_from_id(n->v);
      RD_WindowState *ws = rd_window_state_from_cfg(window);
      wm_window_first_paint(ws->os);
    }
  }
  
  //////////////////////////////
  //- rjf: determine frame time, record into history
  //
  U64 end_time_us = now_time_us();
  U64 frame_time_us = end_time_us-begin_time_us;
  rd_state->frame_time_us_history[rd_state->frame_index%ArrayCount(rd_state->frame_time_us_history)] = frame_time_us;
  
  //////////////////////////////
  //- rjf: [windows] clear pages from working set shortly after startup, many of which will not be needed
  //
#if OS_WINDOWS
  if(rd_state->frame_index == 15) ProfScope("SetProcessWorkingSetSize")
  {
    SetProcessWorkingSetSize(GetCurrentProcess(), max_U64, max_U64);
  }
#endif
  
  //////////////////////////////
  //- rjf: bump frame time counters
  //
  rd_state->frame_index += 1;
  rd_state->time_in_seconds += rd_state->frame_dt;
  rd_state->time_in_us += frame_time_us;
  
  //////////////////////////////
  //- rjf: bump command batch ring buffer generation
  //
  if(!turn->live)
  {
    rd_state->cmds_gen += 1;
  }
  
  //////////////////////////////
  //- rjf: collect logs
  //
  ProfScope("collect logs")
  {
    LogScopeResult log = log_scope_end(scratch.arena);
    append_data_to_file_path(rd_state->log_path, log.strings[LogMsgKind_Info]);
    if(log.strings[LogMsgKind_UserError].size != 0)
    {
      String8 error_log = log.strings[LogMsgKind_UserError];
      String8 error_log_file = push_str8f(scratch.arena, "user_errors:\n{\n%S}\n", error_log);
      append_data_to_file_path(rd_state->log_path, error_log_file);
    }
  }
  
  scratch_end(scratch);
  ProfEnd();
}
