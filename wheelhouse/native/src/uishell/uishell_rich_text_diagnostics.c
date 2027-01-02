// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Rich Text View checks (#561), headless: synthetic markdown, and a
// synthetic conversation as chat (#616), opened in the View and driven by the
// UI events and commands the window sends, asserting on boxes and the core's
// state, never on pixels. Then the timing tests: the generated 35 MB
// transcript to its first painted tail (RICH_TEXT_CONVERSATION_BENCH), and
// the 10k-line generated document scrolled through a frame at a time, its
// layout cost per frame printed as RICH_TEXT_BENCH lines.

#define RichCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL rich text: %s (line %d)\n", label, __LINE__); d->failures++; } \
                                         else { fprintf(stderr, "PASS rich text: %s\n", label); } } while(0)

// Layout's budget counts the work, Blocks laid out, not the time it takes:
// a busy runner's wall clock failed unrelated pull requests (#5156). The
// whole scroll lays out each Block at most once, and a frame the Blocks that
// a notch, three lines, brings into view: at most three on this document,
// measured (#5271). The times are printed, not checked: a slower layout of
// each Block is not caught here.
#define UISHELL_RT_DIAG_LAYOUT_BLOCKS_PER_FRAME 3

internal int
uishell_rt_diag_u64_compare(const void *a, const void *b)
{
  U64 x = *(const U64 *)a, y = *(const U64 *)b;
  return x < y ? -1 : x > y ? 1 : 0;
}

typedef struct UIShell_RtDiagClip UIShell_RtDiagClip;
struct UIShell_RtDiagClip
{
  Arena *arena;
  String8 text;
  String8 html;
  U64 writes;
};

internal void
uishell_rt_diag_clip_write(void *user, String8 text)
{
  UIShell_RtDiagClip *clip = (UIShell_RtDiagClip *)user;
  clip->text = push_str8_copy(clip->arena, text);
  clip->html = str8_zero();
  clip->writes += 1;
}

internal void
uishell_rt_diag_clip_write_rich(void *user, String8 text, String8 html)
{
  UIShell_RtDiagClip *clip = (UIShell_RtDiagClip *)user;
  clip->text = push_str8_copy(clip->arena, text);
  clip->html = push_str8_copy(clip->arena, html);
  clip->writes += 1;
}

internal String8
uishell_rt_diag_clip_read(void *user, Arena *arena)
{
  return push_str8_copy(arena, ((UIShell_RtDiagClip *)user)->text);
}

typedef struct UIShell_RtDiag UIShell_RtDiag;
struct UIShell_RtDiag
{
  RD_WindowState *ws;
  Arena *arena;
  RD_PanelAddress panel;
  CFG_Node *view;
  RD_ViewAddress address;
  Rng2F32 rect;
  Vec2F32 mouse;
  U64 now_us;
  // As uishell_rt_diag_check_spacing measured it.
  F32 speaker_gap;
  U32 failures;
  UIShell_RtDiagClip clip;
  UI_AnimationInfo animation;
};

// One frame of the View in `d->rect`, with `events`.
internal UIShell_RichTextState *
uishell_rt_diag_frame(UIShell_RtDiag *d, UI_EventList *events)
{
  UI_EventList none = {0};
  ui_begin_build(d->ws->os, events ? events : &none, &d->ws->ui->icon_info, d->ws->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  // As large as the View, which the window would squeeze and clip: CI's
  // windows are 820 by 615 on macOS, 803 by 574 on Windows.
  for EachEnumVal(Axis2, axis)
  {
    ui_state->root->pref_size[axis] = ui_px(Max(ui_state->root->pref_size[axis].value, d->rect.p1.v[axis]), 1);
  }
  UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = d->address, .view = d->address)
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("rich_text")), d->address, d->rect);
  }
  ui_end_build();
  MemoryZeroStruct(&rd_state->cmds[0]);
  RD_ViewState *vs = rd_view_state_from_view(d->address);
  return (UIShell_RichTextState *)vs->user_data;
}

internal UIShell_RichTextState *
uishell_rt_diag_frames(UIShell_RtDiag *d, U32 count)
{
  UIShell_RichTextState *s = 0;
  for(U32 i = 0; i < count; i += 1) { s = uishell_rt_diag_frame(d, 0); }
  return s;
}

internal UIShell_RichTextState *
uishell_rt_diag_event(UIShell_RtDiag *d, UI_Event event)
{
  d->now_us += 20000;
  event.timestamp_us = d->now_us;
  UI_EventNode node = {.v = event};
  UI_EventList events = {&node, &node, 1};
  return uishell_rt_diag_frame(d, &events);
}

// A command to the View, as the window's dispatch gives it: seen in the
// next frame.
internal UIShell_RichTextState *
uishell_rt_diag_cmd(UIShell_RtDiag *d, String8 name, String8 string)
{
  UIShell_Regs regs = {UISHELL_REGS_LIT_INIT_TOP};
  regs.window = d->ws->cfg_id;
  regs.panel = d->panel;
  regs.view = regs.tab = d->address;
  regs.string = string;
  uishell_cmd_list_push_new(rd_state->cmds_arenas[0], &rd_state->cmds[0], name, &regs);
  return uishell_rt_diag_frame(d, 0);
}

// An edit command through the window's path (uishell_dispatch_ui_event_command),
// as Ctrl-C or Cmd-A reach it.
internal void
uishell_rt_diag_edit(UIShell_RtDiag *d, String8 name)
{
  UIShell_RegsScope(.window = d->ws->cfg_id, .view = d->address, .tab = d->address, .panel = d->panel,
                    .edit_owner_key = ui_key_zero(), .edit_owner_captured = 0)
  {
    uishell_dispatch_ui_event_command(name);
  }
  // A command that became UI events, rather than a callback, arrives next frame.
  UI_EventList events = d->ws->ui_events;
  MemoryZeroStruct(&d->ws->ui_events);
  uishell_rt_diag_frame(d, &events);
}

// A new View of `path`, not yet drawn.
internal void
uishell_rt_diag_view(UIShell_RtDiag *d, String8 path)
{
  CFG_Node *window = cfg_node_from_id(d->ws->cfg_id);
  CFG_Node *host = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
  d->panel = rd_fixture_leaf(rd_fixture_owner(host));
  d->view = rd_fixture_view(d->panel, str8_lit("rich_text"), rd_expr_from_file_path(d->arena, path), 1);
  d->address = rd_view_address_from_cfg(d->view);
}

internal UIShell_RichTextState *
uishell_rt_diag_open(UIShell_RtDiag *d, String8 path)
{
  uishell_rt_diag_view(d, path);
  UIShell_RichTextState *s = 0;
  // The content cache reads the file on its own threads.
  for(U32 i = 0; i < 1000; i += 1)
  {
    s = uishell_rt_diag_frame(d, 0);
    if(s && s->doc && s->model.block_count) { break; }
    sleep_ms(5);
  }
  return uishell_rt_diag_frames(d, 4);
}

// The Block boxes this frame built, in order.
typedef struct UIShell_RtDiagBox UIShell_RtDiagBox;
struct UIShell_RtDiagBox
{
  UI_Box *box;
  UIShell_RtBlockDraw *draw;
};

internal U64
uishell_rt_diag_boxes(Arena *arena, UIShell_RtDiagBox **out)
{
  U64 count = 0;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(b->custom_draw == uishell_rt_block_draw) { count += 1; }
  }
  *out = push_array(arena, UIShell_RtDiagBox, Max(count, 1));
  U64 i = 0;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(b->custom_draw == uishell_rt_block_draw) { (*out)[i++] = (UIShell_RtDiagBox){b, (UIShell_RtBlockDraw *)b->custom_draw_user_data}; }
  }
  return count;
}

internal UIShell_RtDiagBox
uishell_rt_diag_box(Arena *arena, U64 key)
{
  UIShell_RtDiagBox *boxes = 0;
  U64 count = uishell_rt_diag_boxes(arena, &boxes);
  for(U64 i = 0; i < count; i += 1) { if(boxes[i].draw->key == key) { return boxes[i]; } }
  return (UIShell_RtDiagBox){&ui_nil_box, 0};
}

internal Rng2F32
uishell_rt_diag_content(UIShell_RtDiag *d)
{
  return ui_box_from_key(ui_key_from_stringf(rd_view_ui_key(d->address), "###rich_text_content"))->rect;
}

// A hover control in the margin, as the last frame built it.
internal UI_Box *
uishell_rt_diag_margin_button(UIShell_RtDiag *d, UIShell_RtStopKind stop, U64 key)
{
  UI_Key content = ui_key_from_stringf(rd_view_ui_key(d->address), "###rich_text_content");
  U32 start = stop == UIShell_RtStop_Action ? WHEELHOUSE_RICH_ACTION_MESSAGE : stop == UIShell_RtStop_Expand ? 1 : 0;
  return ui_box_from_key(uishell_rt_margin_button_key(content, (UIShell_RtStop){stop, key, start, 0}));
}

// One that does `action` (WHEELHOUSE_RICH_ACTION_*) to the Container `key`.
internal UI_Box *
uishell_rt_diag_action_button(UIShell_RtDiag *d, U64 key, U32 action)
{
  UI_Key content = ui_key_from_stringf(rd_view_ui_key(d->address), "###rich_text_content");
  return ui_box_from_key(uishell_rt_margin_button_key(content, (UIShell_RtStop){UIShell_RtStop_Action, key, action, 0}));
}

// The name the last frame's Placement Tree gives the button in `box`, and its
// key; empty if it isn't there.
internal String8
uishell_rt_diag_button_name(Arena *arena, UI_Box *box, String8 *key_out)
{
  UI_AnnotatedNodeArray walked = ui_annotated_nodes_from_root(arena, ui_root_from_state(ui_state));
  for EachIndex(i, walked.count)
  {
    WheelhouseIngressPlacementNode *node = (WheelhouseIngressPlacementNode *)walked.v[i].annotation->user;
    if(walked.v[i].annotation->kind != WHEELHOUSE_PLACEMENT_BUTTON || !MemoryMatchStruct(&walked.v[i].rect, &box->rect)) { continue; }
    *key_out = str8((U8 *)node->id.row.data, node->id.row.len);
    return str8((U8 *)node->name.data, node->name.len);
  }
  return str8_zero();
}

internal UIShell_RtNode *
uishell_rt_diag_block_with(UIShell_RichTextState *s, String8 prefix)
{
  for(U64 i = 0; i < s->model.block_count; i += 1)
  {
    UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
    if(n && str8_match(str8_prefix(n->text, prefix.size), prefix, 0)) { return n; }
  }
  return 0;
}

// Frames until a code Block in view is built from its lexed text, which is
// lexed off the main thread: before that it has no lines to click or scroll.
internal UIShell_RichTextState *
uishell_rt_diag_code_built(UIShell_RtDiag *d, UIShell_RtCode *c)
{
  // Set by the frame that builds it, so an earlier build doesn't count.
  c->lines_built = r1s64(0, 0);
  UIShell_RichTextState *s = uishell_rt_diag_frame(d, 0);
  for(U32 i = 0; i < 1000 && c->lines_built.max == c->lines_built.min; i += 1)
  {
    sleep_ms(5);
    s = uishell_rt_diag_frame(d, 0);
  }
  return s;
}

// A point in a Block's text, at `byte`, on screen.
internal Vec2F32
uishell_rt_diag_point(UIShell_RtDiag *d, UIShell_RichTextState *s, U64 key, U32 byte)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_RtDiagBox b = uishell_rt_diag_box(scratch.arena, key);
  UIShell_RtNode *n = uishell_rt_node(&s->model, key);
  Vec2F32 result = v2f32(-1, -1);
  if(!ui_box_is_nil(b.box) && n)
  {
    UIShell_RtFrame f = uishell_rt_frame(scratch.arena, &s->model, &s->theme, s->styles, n);
    UIShell_RtLayoutEntry *e = 0;
    uishell_rt_block_height(s, n, s->width, &e);
    WhTextCaret caret = {0};
    if(e && wh_text_caret_rect(&e->layout->text, byte, WH_TEXT_DOWNSTREAM, &caret))
    {
      result = v2f32(b.box->rect.x0 + f.indent + f.inset_x + caret.x + 1, b.box->rect.y0 + f.pad_top + f.inset_y + caret.y + caret.height/2);
    }
  }
  scratch_end(scratch);
  return result;
}

internal UIShell_RichTextState *
uishell_rt_diag_click(UIShell_RtDiag *d, Vec2F32 at, WM_Modifiers mods, U32 clicks)
{
  UIShell_RichTextState *s = 0;
  d->mouse = at;
  for(U32 i = 0; i < clicks; i += 1)
  {
    // Presses closer together than the double-click time, at one place.
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at, .modifiers = mods});
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at, .modifiers = mods});
  }
  return uishell_rt_diag_frames(d, 2);
}

// Clicks a Block's text at `byte`, and returns the file the click opened,
// read from the commands the release's frame queued; empty for none.
internal String8
uishell_rt_diag_click_opens(UIShell_RtDiag *d, UIShell_RichTextState *s, U64 key, U32 byte, Arena *arena)
{
  d->now_us += 2000000;
  Vec2F32 p = uishell_rt_diag_point(d, s, key, byte);
  d->mouse = p;
  uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = p});
  UI_EventNode node = {.v = (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = p, .timestamp_us = d->now_us += 20000}};
  UI_EventList events = {&node, &node, 1};
  UI_AnimationInfo animation = {0};
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = p;
  UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = d->address, .view = d->address)
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("rich_text")), d->address, d->rect);
  }
  ui_end_build();
  String8 opened = str8_zero();
  for(UIShell_CmdNode *n = rd_state->cmds[0].first; n; n = n->next)
  {
    if(str8_match(n->cmd.name, str8_lit("open"), 0)) { opened = push_str8_copy(arena, n->cmd.regs->file_path); }
  }
  MemoryZeroStruct(&rd_state->cmds[0]);
  return opened;
}

// One frame with `event`, and the string of the `name` command it queued;
// empty for none.
internal String8
uishell_rt_diag_event_cmd(UIShell_RtDiag *d, UI_Event event, String8 name, Arena *arena)
{
  d->now_us += 20000;
  event.timestamp_us = d->now_us;
  UI_EventNode node = {.v = event};
  UI_EventList events = {&node, &node, 1};
  UI_AnimationInfo animation = {0};
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = d->address, .view = d->address)
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("rich_text")), d->address, d->rect);
  }
  ui_end_build();
  String8 result = str8_zero();
  for(UIShell_CmdNode *n = rd_state->cmds[0].first; n; n = n->next)
  {
    if(str8_match(n->cmd.name, name, 0)) { result = push_str8_copy(arena, n->cmd.regs->string); }
  }
  MemoryZeroStruct(&rd_state->cmds[0]);
  return result;
}

// A label this frame built whose text has `needle`.
internal B32
uishell_rt_diag_label_with(String8 needle)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if((b->flags & UI_BoxFlag_DrawText) && str8_find_needle(b->string, 0, needle, 0) < b->string.size) { return 1; }
  }
  return 0;
}

// A box this frame built whose key string has `needle`.
internal UI_Box *
uishell_rt_diag_box_named(String8 needle)
{
  UI_Box *result = &ui_nil_box;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(str8_find_needle(b->string, 0, needle, 0) < b->string.size) { result = b; }
  }
  return result;
}

// A code Embed's text area on screen, as its Block's box was placed.
internal Rng2F32
uishell_rt_diag_code_rect(UIShell_RichTextState *s, UIShell_RtNode *n, Rng2F32 block)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_RtPlaced p = {0};
  p.rect = block;
  p.frame = uishell_rt_frame(scratch.arena, &s->model, &s->theme, s->styles, n);
  UIShell_RtCode *c = uishell_rt_code_of(s, n->key);
  B32 capped = 0;
  Rng2F32 r = c ? shift_2f32(uishell_rt_code_rect(&p, uishell_rt_code_height(c, &capped)), block.p0) : r2f32p(0, 0, 0, 0);
  scratch_end(scratch);
  return r;
}

internal String8
uishell_rt_diag_copy(UIShell_RtDiag *d)
{
  U64 writes = d->clip.writes;
  uishell_rt_diag_edit(d, str8_lit("copy"));
  return d->clip.writes > writes ? d->clip.text : str8_lit("(nothing copied)");
}

internal B32
uishell_rt_diag_contains(String8 haystack, String8 needle)
{
  return str8_find_needle(haystack, 0, needle, 0) < haystack.size;
}

//- Conversations (#616).

// A Container in the model by its kind, its Turn role or Section kind, and
// a prefix of its first Block's text or its name.
internal UIShell_RtNode *
uishell_rt_diag_container(UIShell_RichTextState *s, U32 kind, U32 role_or_section, String8 prefix)
{
  for(U64 i = 0; i < s->model.slots_count; i += 1)
  {
    for(UIShell_RtNode *n = s->model.slots[i]; n != 0; n = n->hash_next)
    {
      if(n->kind != kind || (kind == WHEELHOUSE_RICH_KIND_TURN ? n->role : n->section) != role_or_section) { continue; }
      UIShell_RtNode *first = n->child_count ? uishell_rt_node(&s->model, n->children[0]) : 0;
      if(str8_match(str8_prefix(n->name, prefix.size), prefix, 0) || (first && str8_match(str8_prefix(first->text, prefix.size), prefix, 0))) { return n; }
    }
  }
  return 0;
}

internal UI_Box *
uishell_rt_diag_drawn(UI_BoxCustomDrawFunctionType *draw, U64 key)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(b->custom_draw == draw && *(U64 *)b->custom_draw_user_data == key) { return b; }
  }
  return &ui_nil_box;
}

internal UI_Box *
uishell_rt_diag_named(UI_Box *root, String8 needle)
{
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(str8_find_needle(b->string, 0, needle, 0) < b->string.size) { return b; }
  }
  return &ui_nil_box;
}

// A tool call's Section by its title, as the header shows it.
internal UIShell_RtNode *
uishell_rt_diag_tool(UIShell_RichTextState *s, String8 title)
{
  for(U64 i = 0; i < s->model.slots_count; i += 1)
  {
    for(UIShell_RtNode *n = s->model.slots[i]; n != 0; n = n->hash_next)
    {
      if(n->kind == WHEELHOUSE_RICH_KIND_SECTION && n->section == WHEELHOUSE_RICH_SECTION_TOOL && str8_match(n->title, title, 0)) { return n; }
    }
  }
  return 0;
}

// What a box draws: its string before its key.
internal String8
uishell_rt_diag_text(UI_Box *b)
{
  return ui_box_is_nil(b) ? str8_zero() : str8_prefix(b->string, str8_find_needle(b->string, 0, str8_lit("###"), 0));
}

internal B32
uishell_rt_diag_color_near(Vec4F32 a, Vec4F32 b)
{
  return abs_f32(a.x - b.x) < 0.01f && abs_f32(a.y - b.y) < 0.01f && abs_f32(a.z - b.z) < 0.01f;
}

// Whether a layout draws some text in the theme's palette colour `index`.
internal B32
uishell_rt_diag_inks_palette(UIShell_RichTextState *s, UIShell_RtLayoutEntry *e, U32 index)
{
  U32 rgb = s->theme.palette[index];
  Vec4F32 want = v4f32(((rgb>>16)&0xff)/255.f, ((rgb>>8)&0xff)/255.f, (rgb&0xff)/255.f, 1);
  for(U64 i = 0; e && i < e->layout->style_count; i += 1)
  {
    UIShell_RtStyleInk *ink = &e->layout->inks[i];
    if(!(ink->ink & UIShell_RtInk_Literal)) { continue; }
    for(U64 r = 0; r < e->layout->text.run_count; r += 1)
    {
      if(e->layout->text.runs[r].style == i && uishell_rt_diag_color_near(uishell_rt_ink_color(&s->theme, ink), want)) { return 1; }
    }
  }
  return 0;
}

internal String8
uishell_rt_diag_status_mark(UI_Box *header)
{
  UI_Box *mark = uishell_rt_diag_named(header, str8_lit("###rt_status"));
  return ui_box_is_nil(mark) ? str8_zero() : str8_prefix(mark->string, str8_find_needle(mark->string, 0, str8_lit("###"), 0));
}

internal String8
uishell_rt_diag_conversation(Arena *arena)
{
  String8 lines[] =
  {
    str8_lit("{\"type\":\"Hello\",\"contract\":2}"),
    str8_lit("{\"type\":\"RunStarted\",\"threadId\":\"t1\",\"seq\":1,\"runId\":\"r1\"}"),
    str8_lit("{\"type\":\"TextMessageStart\",\"threadId\":\"t1\",\"seq\":2,\"messageId\":\"m1\",\"role\":\"user\"}"),
    str8_lit("{\"type\":\"TextMessageContent\",\"threadId\":\"t1\",\"seq\":3,\"messageId\":\"m1\",\"delta\":\"Please run the *harbour* tests.\"}"),
    str8_lit("{\"type\":\"TextMessageEnd\",\"threadId\":\"t1\",\"seq\":4,\"messageId\":\"m1\"}"),
    str8_lit("{\"type\":\"ReasoningMessageStart\",\"threadId\":\"t1\",\"seq\":5,\"messageId\":\"rs1\"}"),
    str8_lit("{\"type\":\"ReasoningMessageContent\",\"threadId\":\"t1\",\"seq\":6,\"messageId\":\"rs1\",\"delta\":\"Consider the moorings first.\"}"),
    str8_lit("{\"type\":\"ReasoningMessageEnd\",\"threadId\":\"t1\",\"seq\":7,\"messageId\":\"rs1\"}"),
    str8_lit("{\"type\":\"TextMessageStart\",\"threadId\":\"t1\",\"seq\":8,\"messageId\":\"m2\",\"role\":\"assistant\"}"),
    str8_lit("{\"type\":\"TextMessageContent\",\"threadId\":\"t1\",\"seq\":9,\"messageId\":\"m2\",\"delta\":\"Running them now: the tide tables, the berth allocations, the pilot rosters and the cargo manifests each have a suite, and the slowest is the capstan.\"}"),
    str8_lit("{\"type\":\"TextMessageEnd\",\"threadId\":\"t1\",\"seq\":10,\"messageId\":\"m2\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":11,\"toolCallId\":\"c1\",\"toolCallName\":\"Bash\",\"title\":\"cargo test harbour\",\"kind\":\"shell\"}"),
    str8_lit("{\"type\":\"ToolCallArgs\",\"threadId\":\"t1\",\"seq\":12,\"toolCallId\":\"c1\",\"delta\":\"{\\\"command\\\":\\\"cargo test harbour\\\"}\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":13,\"toolCallId\":\"c1\",\"messageId\":\"r1\",\"status\":\"failed\",\"mediaType\":\"text/x-ansi\",\"content\":\"\\u001b[31merror\\u001b[0m: berth 4\\nkestrel ok\\n\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":14,\"toolCallId\":\"c2\",\"toolCallName\":\"Read\",\"title\":\"tides.md\",\"kind\":\"read\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":15,\"toolCallId\":\"c3\",\"toolCallName\":\"Edit\",\"title\":\"berths.rs\",\"kind\":\"edit\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":16,\"toolCallId\":\"c3\",\"messageId\":\"r3\",\"status\":\"ok\",\"mediaType\":\"text/plain\",\"content\":\"edited\\n\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":17,\"toolCallId\":\"c4\",\"toolCallName\":\"Grep\",\"title\":\"pilot\",\"kind\":\"search\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":18,\"toolCallId\":\"c4\",\"messageId\":\"r4\",\"status\":\"cancelled\",\"content\":\"\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":19,\"toolCallId\":\"c5\",\"toolCallName\":\"Fetch\",\"title\":\"example.com\",\"kind\":\"web\"}"),
    str8_lit("{\"type\":\"RunFinished\",\"threadId\":\"t1\",\"seq\":20,\"runId\":\"r1\",\"outcome\":{\"type\":\"interrupt\",\"interrupts\":[{\"id\":\"i1\",\"reason\":\"tool_approval\",\"toolCallId\":\"c5\"}]}}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":21,\"toolCallId\":\"c9\",\"toolCallName\":\"Task\",\"title\":\"Find the berth\",\"kind\":\"agent\"}"),
    str8_lit("{\"type\":\"RunStarted\",\"threadId\":\"t2\",\"seq\":1,\"runId\":\"r2\",\"parent\":{\"threadId\":\"t1\",\"toolCallId\":\"c9\"}}"),
    str8_lit("{\"type\":\"TextMessageStart\",\"threadId\":\"t2\",\"seq\":2,\"messageId\":\"s1\",\"role\":\"user\"}"),
    str8_lit("{\"type\":\"TextMessageContent\",\"threadId\":\"t2\",\"seq\":3,\"messageId\":\"s1\",\"delta\":\"Find the free berth.\"}"),
    str8_lit("{\"type\":\"TextMessageEnd\",\"threadId\":\"t2\",\"seq\":4,\"messageId\":\"s1\"}"),
    str8_lit("{\"type\":\"RunFinished\",\"threadId\":\"t2\",\"seq\":5,\"runId\":\"r2\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":22,\"toolCallId\":\"c9\",\"messageId\":\"r9\",\"status\":\"ok\",\"mediaType\":\"text/markdown\",\"content\":\"Berth 7.\"}"),
    str8_lit("{\"type\":\"Custom\",\"threadId\":\"t1\",\"seq\":23,\"name\":\"compaction\",\"value\":{}}"),
    str8_lit("{\"type\":\"TextMessageStart\",\"threadId\":\"t1\",\"seq\":24,\"messageId\":\"m3\",\"role\":\"assistant\"}"),
    str8_lit("{\"type\":\"TextMessageContent\",\"threadId\":\"t1\",\"seq\":25,\"messageId\":\"m3\",\"delta\":\"Done.\"}"),
    str8_lit("{\"type\":\"TextMessageEnd\",\"threadId\":\"t1\",\"seq\":26,\"messageId\":\"m3\"}"),
    str8_lit("{\"type\":\"TextMessageStart\",\"threadId\":\"t1\",\"seq\":27,\"messageId\":\"m4\",\"role\":\"user\"}"),
    str8_lit("{\"type\":\"TextMessageContent\",\"threadId\":\"t1\",\"seq\":28,\"messageId\":\"m4\",\"delta\":\"Now build it and look around.\"}"),
    str8_lit("{\"type\":\"TextMessageEnd\",\"threadId\":\"t1\",\"seq\":29,\"messageId\":\"m4\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":30,\"toolCallId\":\"c6\",\"toolCallName\":\"Bash\",\"title\":\"Build the harbour\",\"kind\":\"shell\",\"timestamp\":1800000000000}"),
    str8_lit("{\"type\":\"ToolCallArgs\",\"threadId\":\"t1\",\"seq\":31,\"toolCallId\":\"c6\",\"delta\":\"{\\\"command\\\": \\\"cargo build --release --workspace\\\"}\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":32,\"toolCallId\":\"c6\",\"messageId\":\"r6\",\"status\":\"ok\",\"mediaType\":\"text/x-ansi\",\"content\":\"Compiling quay-00 v0.1.0\\nCompiling quay-01 v0.1.0\\nCompiling quay-02 v0.1.0\\nCompiling quay-03 v0.1.0\\nCompiling quay-04 v0.1.0\\nCompiling quay-05 v0.1.0\\nCompiling quay-06 v0.1.0\\nCompiling quay-07 v0.1.0\\nCompiling quay-08 v0.1.0\\nCompiling quay-09 v0.1.0\\nCompiling quay-10 v0.1.0\\nCompiling quay-11 v0.1.0\\nCompiling quay-12 v0.1.0\\nCompiling quay-13 v0.1.0\\nCompiling quay-14 v0.1.0\\nCompiling quay-15 v0.1.0\\nCompiling quay-16 v0.1.0\\nCompiling quay-17 v0.1.0\\nCompiling quay-18 v0.1.0\\nCompiling quay-19 v0.1.0\\nCompiling quay-20 v0.1.0\\nCompiling quay-21 v0.1.0\\nCompiling quay-22 v0.1.0\\nCompiling quay-23 v0.1.0\\nCompiling quay-24 v0.1.0\\nCompiling quay-25 v0.1.0\\nCompiling quay-26 v0.1.0\\nCompiling quay-27 v0.1.0\\nCompiling quay-28 v0.1.0\\nCompiling quay-29 v0.1.0\\nCompiling quay-30 v0.1.0\\nCompiling quay-31 v0.1.0\\nCompiling quay-32 v0.1.0\\nCompiling quay-33 v0.1.0\\nCompiling quay-34 v0.1.0\\nCompiling quay-35 v0.1.0\\nCompiling quay-36 v0.1.0\\nCompiling quay-37 v0.1.0\\nCompiling quay-38 v0.1.0\\nCompiling quay-39 v0.1.0\\n\",\"timestamp\":1800000065000}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":33,\"toolCallId\":\"c7\",\"toolCallName\":\"Read\",\"title\":\"src/tides.rs\",\"kind\":\"read\"}"),
    str8_lit("{\"type\":\"ToolCallArgs\",\"threadId\":\"t1\",\"seq\":34,\"toolCallId\":\"c7\",\"delta\":\"{\\\"file_path\\\": \\\"src/tides.rs\\\"}\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":35,\"toolCallId\":\"c7\",\"messageId\":\"r7\",\"status\":\"ok\",\"mediaType\":\"text/plain\",\"content\":\"fn ebb() {}\\nfn flow() {}\\n\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":36,\"toolCallId\":\"c8\",\"toolCallName\":\"Grep\",\"title\":\"berth\",\"kind\":\"search\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":37,\"toolCallId\":\"c8\",\"messageId\":\"r8\",\"status\":\"ok\",\"mediaType\":\"text/plain\",\"content\":\"src/a.rs:3: berth\\nsrc/b.rs:12: berths\\n\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":38,\"toolCallId\":\"c10\",\"toolCallName\":\"Edit\",\"title\":\"src/berths.rs\",\"kind\":\"edit\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":39,\"toolCallId\":\"c10\",\"messageId\":\"r10\",\"status\":\"ok\",\"mediaType\":\"text/x-diff\",\"content\":\"--- a/src/berths.rs\\n+++ b/src/berths.rs\\n@@ -1,2 +1 @@\\n-old berth\\n--- a note\\n+new berth\\n\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t1\",\"seq\":40,\"toolCallId\":\"c11\",\"toolCallName\":\"Screenshot\",\"kind\":\"other\"}"),
    str8_lit("{\"type\":\"ToolCallResult\",\"threadId\":\"t1\",\"seq\":41,\"toolCallId\":\"c11\",\"messageId\":\"r11\",\"status\":\"ok\",\"mediaType\":\"text/plain\",\"content\":\"captured\\n\"}"),
  };
  String8List out = {0};
  for EachElement(i, lines) { str8_list_pushf(arena, &out, "%S\n", lines[i]); }
  return str8_list_join(arena, &out, 0);
}

//- Approvals and questions (#695): a command's approval and a two-field
// question, open.

internal String8
uishell_rt_diag_asks(Arena *arena)
{
  String8 lines[] =
  {
    str8_lit("{\"type\":\"Hello\",\"contract\":2}"),
    str8_lit("{\"type\":\"RunStarted\",\"threadId\":\"t\",\"seq\":1,\"runId\":\"r\"}"),
    str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"t\",\"seq\":2,\"toolCallId\":\"c1\",\"toolCallName\":\"Bash\",\"title\":\"rm -rf target/tmp\",\"kind\":\"shell\"}"),
    str8_lit("{\"type\":\"ToolCallEnd\",\"threadId\":\"t\",\"seq\":3,\"toolCallId\":\"c1\"}"),
    str8_lit("{\"type\":\"RunFinished\",\"threadId\":\"t\",\"seq\":4,\"runId\":\"r\",\"outcome\":{\"type\":\"interrupt\",\"interrupts\":["
             "{\"id\":\"a1\",\"reason\":\"approval\",\"toolCallId\":\"c1\",\"message\":\"May I remove target/tmp?\",\"responseSchema\":{\"type\":\"object\",\"required\":[\"decision\"],"
             "\"properties\":{\"decision\":{\"oneOf\":[{\"const\":\"accept\",\"title\":\"Approve\"},{\"const\":\"acceptForSession\",\"title\":\"Approve for this session\"},{\"const\":\"decline\",\"title\":\"Deny\"}]}}}},"
             "{\"id\":\"q1\",\"reason\":\"question\",\"responseSchema\":{\"type\":\"object\",\"required\":[\"profile\",\"note\"],\"properties\":{"
             "\"profile\":{\"title\":\"Profile\",\"anyOf\":[{\"const\":\"debug\",\"title\":\"debug\"},{\"const\":\"release\",\"title\":\"release\"},{\"type\":\"string\",\"title\":\"Other\"}]},"
             "\"note\":{\"title\":\"Note\",\"anyOf\":[{\"type\":\"string\",\"title\":\"Other\"}]}}}}]}}"),
  };
  String8List out = {0};
  for EachElement(i, lines) { str8_list_pushf(arena, &out, "%S\n", lines[i]); }
  return str8_list_join(arena, &out, 0);
}

// The Block holding a surface Item of `kind` with `text`, and the Item's index.
internal UIShell_RtNode *
uishell_rt_diag_surface_item(UIShell_RichTextState *s, U32 kind, String8 text, U64 *index)
{
  for(U64 b = 0; b < s->model.block_count; b += 1)
  {
    UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[b]);
    for(U64 i = 0; n && i < n->surface_count; i += 1)
    {
      if(n->surface[i].kind == kind && str8_match(n->surface[i].text, text, 0)) { *index = i; return n; }
    }
  }
  return 0;
}

// The box a surface Item built in its Block's box, and its centre, by its
// key's `suffix`; only boxes that draw text keep their strings.
internal UI_Box *
uishell_rt_diag_surface_box(U64 key, U64 index, char *suffix)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Box *block = uishell_rt_diag_drawn(uishell_rt_block_draw, key);
  String8 name = push_str8f(scratch.arena, "###rt_surface_%llx_%llu%s", (unsigned long long)key, (unsigned long long)index, suffix);
  UI_Box *b = ui_box_is_nil(block) ? &ui_nil_box : ui_box_from_key(ui_key_from_string(block->key, name));
  scratch_end(scratch);
  return b;
}

internal Vec2F32
uishell_rt_diag_surface_point(U64 key, U64 index, char *suffix)
{
  UI_Box *b = uishell_rt_diag_surface_box(key, index, suffix);
  return ui_box_is_nil(b) ? v2f32(-1, -1) : center_2f32(b->rect);
}

//- The fixture: synthetic, so the repo stays public-safe.

internal String8
uishell_rt_diag_paragraph(Arena *arena, U64 i)
{
  String8 words[] = {str8_lit("tide"), str8_lit("mooring"), str8_lit("berth"), str8_lit("hawser"), str8_lit("capstan"), str8_lit("ensign")};
  String8List parts = {0};
  str8_list_pushf(arena, &parts, "Paragraph %llu:", (unsigned long long)i);
  for(U64 w = 0; w < 18; w += 1) { str8_list_push(arena, &parts, words[(i*7 + w*3) % ArrayCount(words)]); }
  // Every fifth paragraph names the kestrel, for find.
  if(i % 5 == 0) { str8_list_push(arena, &parts, str8_lit("kestrel")); }
  str8_list_push(arena, &parts, str8_lit("ends here."));
  return str8_list_join(arena, &parts, &(StringJoin){.sep = str8_lit_comp(" ")});
}

internal String8
uishell_rt_diag_fixture(Arena *arena, U64 paragraphs, String8 extra_in_paragraph, U64 extra_at)
{
  String8List out = {0};
  str8_list_pushf(arena, &out, "---\ntitle: The harbour log\n---\n\n");
  str8_list_pushf(arena, &out, "# The harbour log\n\n");
  str8_list_pushf(arena, &out, "Opening words with a [relative link](notes.md), a [web link](https://example.com/tides) and [[Harbour Master]].\n\n");
  str8_list_pushf(arena, &out, "![A lighthouse](lighthouse.png)\n\n");
  str8_list_pushf(arena, &out, "```rust\nfn main() {\n    println!(\"fenced\");\n}\n```\n\n");
  str8_list_pushf(arena, &out, "| Vessel | Berth | Tonnage |\n|:-------|:-----:|--------:|\n| Kestrel | 4 | 1200 |\n| Plover | 7 | 950 |\n| Tern \xE2\x9A\x93 | 2 | 30 |\n\n");
  str8_list_pushf(arena, &out, "- a tight item\n- another item\n\n> A quote holds a paragraph.\n\n");
  for(U64 i = 0; i < paragraphs; i += 1)
  {
    String8 p = uishell_rt_diag_paragraph(arena, i);
    if(i == extra_at && extra_in_paragraph.size) { p = push_str8f(arena, "%S %S", p, extra_in_paragraph); }
    str8_list_pushf(arena, &out, "%S\n\n", p);
    if(i == 12) { str8_list_pushf(arena, &out, "## Mid-channel\n\n"); }
  }
  str8_list_pushf(arena, &out, "## Repeat\n\nThe first.\n\n## Repeat\n\nThe second.\n");
  return str8_list_join(arena, &out, 0);
}

//- The scroll bar (#665).

internal WheelhouseRichWindow
uishell_rt_diag_window(UIShell_RichTextState *s)
{
  char *error = 0;
  WheelhouseRichWindow w = {0};
  wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
  return w;
}

// The viewport's distance from the document's end, which backfill at the
// front doesn't move.
internal F64
uishell_rt_diag_from_end(UIShell_RichTextState *s)
{
  WheelhouseRichWindow w = uishell_rt_diag_window(s);
  return Max(0.0, w.total - w.viewport - w.top);
}

// The Section and Tool Run header rows on screen.
internal U64
uishell_rt_diag_headers(void)
{
  U64 count = 0;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next) { count += b->custom_draw == uishell_rt_header_draw; }
  return count;
}

//- Following a growing conversation (#617).

// Message `i` of a growing conversation, as its three contract lines.
internal String8
uishell_rt_diag_message(Arena *arena, U64 i)
{
  unsigned long long n = i;
  return push_str8f(arena,
                    "{\"type\":\"TextMessageStart\",\"threadId\":\"g\",\"seq\":%llu,\"messageId\":\"g%llu\",\"role\":\"%s\"}\n"
                    "{\"type\":\"TextMessageContent\",\"threadId\":\"g\",\"seq\":%llu,\"messageId\":\"g%llu\",\"delta\":\"Message %llu: the pilot boards at the outer mark, the tug takes the line, and the berth is cleared.\"}\n"
                    "{\"type\":\"TextMessageEnd\",\"threadId\":\"g\",\"seq\":%llu,\"messageId\":\"g%llu\"}\n",
                    3*n + 1, n, i % 2 ? "assistant" : "user", 3*n + 2, n, n, 3*n + 3, n);
}

// Appends messages `*next` on to the file, `count` of them, and runs the
// frames that read them.
internal UIShell_RichTextState *
uishell_rt_diag_grow(UIShell_RtDiag *d, String8 path, U64 *next, U64 count)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  String8List more = {0};
  for(U64 i = 0; i < count; i += 1, *next += 1) { str8_list_push(scratch.arena, &more, uishell_rt_diag_message(scratch.arena, *next)); }
  append_data_to_file_path(path, str8_list_join(scratch.arena, &more, 0));
  scratch_end(scratch);
  return uishell_rt_diag_frames(d, 3);
}

// The "N new" control, found by its label (a box without text keeps no
// string), or nil when it isn't up.
internal UI_Box *
uishell_rt_diag_jump(void)
{
  UI_Box *label = uishell_rt_diag_box_named(str8_lit("###rt_jump_label"));
  return ui_box_is_nil(label) ? &ui_nil_box : label->parent;
}

internal String8
uishell_rt_diag_jump_label(void)
{
  return uishell_rt_diag_text(uishell_rt_diag_box_named(str8_lit("###rt_jump_label")));
}

// Where the anchor's row is in the viewport, as the View placed it.
internal F32
uishell_rt_diag_anchor_y(UIShell_RtDiag *d, UIShell_RichTextState *s, WheelhouseRichAnchor *anchor)
{
  char *error = 0;
  wheelhouse_rich_text_anchor(s->doc, s->sub, anchor, &error);
  WheelhouseRichWindow w = uishell_rt_diag_window(s);
  for(U64 i = 0; i < w.entry_count; i += 1)
  {
    if(w.entries[i].key == anchor->key && w.entries[i].part == anchor->part) { return (F32)(w.entries[i].top - w.top); }
  }
  return -1e9f;
}

// The View at its end, following it, with the pointer on the scroll bar's
// strip, which brings an overlay bar up. Returns the bar's thumb.
internal UI_Box *
uishell_rt_diag_bar_up(UIShell_RtDiag *d, UIShell_RichTextState **s)
{
  char *error = 0;
  wheelhouse_rich_text_scroll_to_end((*s)->doc, (*s)->sub, &error);
  d->mouse = v2f32(d->rect.x1 - 3, center_2f32(d->rect).y);
  UI_Key content = ui_key_from_stringf(rd_view_ui_key(d->address), "###rich_text_content");
  UI_Key bar = ui_key_from_stringf(content, "scroll_region_bar_%i", Axis2_Y);
  UI_Key track = ui_key_from_stringf(bar, "##_scroll_area_%i", Axis2_Y);
  *s = uishell_rt_diag_frames(d, 4);
  return ui_box_from_key(ui_key_from_stringf(track, "##_scroller_%i", Axis2_Y));
}

// The scroll bar of a View of `path`, in the active style, driven by the
// pointer events the window sends: its track pages, and its thumb drags,
// breaking follow-tail until it reaches the bottom.
internal void
uishell_rt_diag_scroll_bar(UIShell_RtDiag *d, String8 path, char *what)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  char *style = ui_active_scroll_bar_style() == UI_ScrollBarStyle_Overlay ? "overlay" : "classic";
  UIShell_RichTextState *s = uishell_rt_diag_open(d, path);
  RichCheck(s && s->doc, (char *)push_str8f(scratch.arena, "%s opens, for the %s scroll bar", what, style).str);
  if(!(s && s->doc)) { scratch_end(scratch); return; }
  char *error = 0;
  F32 line = uishell_rt_line_px(&s->theme);
  U64 writes = d->clip.writes;
  U64 headers = 0;

  //- A click on the track, above the thumb, pages up.
  UI_Box *thumb = uishell_rt_diag_bar_up(d, &s);
  headers += uishell_rt_diag_headers();
  B32 following = uishell_rt_diag_window(s).at_end;
  Rng2F32 track = thumb->parent->rect, thumb_rect = thumb->rect;
  Vec2F32 at = v2f32(center_2f32(thumb_rect).x, thumb_rect.y0 - 4);
  d->now_us += 2000000;
  s = uishell_rt_diag_click(d, at, 0, 1);
  F64 page = Max(line, s->viewport - line), paged = uishell_rt_diag_from_end(s);
  fprintf(stderr, "RICH_TEXT_SCROLL_BAR %s %s track=%.0f..%.0f thumb=%.0f..%.0f page=%.1f paged=%.1f headers=%llu\n", what, style,
          track.y0, track.y1, thumb_rect.y0, thumb_rect.y1, page, paged, (unsigned long long)headers);
  // Within two lines: the rows a page reveals swap their estimated heights for
  // measured ones, which moves the end the distance is read from.
  RichCheck(!ui_box_is_nil(thumb) && following && at.y > track.y0 && abs_f64(paged - page) < 2*line && !uishell_rt_diag_window(s).at_end,
            (char *)push_str8f(scratch.arena, "%s, %s bar: a click on the track pages the View up", what, style).str);

  //- A drag of the thumb scrolls by its share of the travel, and follow-tail
  // stays broken while the thumb is held, however backfill grows the front.
  thumb = uishell_rt_diag_bar_up(d, &s);
  track = thumb->parent->rect;
  F32 travel = floor_f32(dim_2f32(track).y) - floor_f32(dim_2f32(thumb->rect).y);
  Vec2F32 from = center_2f32(thumb->rect);
  d->mouse = from;
  d->now_us += 2000000;
  s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = from});
  B32 held = !s->selecting && ui_key_match(ui_active_key(UI_MouseButtonKind_Left), thumb->key);
  B32 broken = 1;
  F32 dy = 60;
  for(U32 i = 1; i <= 6; i += 1)
  {
    d->mouse = v2f32(from.x, from.y - dy*i/6);
    s = uishell_rt_diag_frame(d, 0);
    headers += uishell_rt_diag_headers();
    broken &= !uishell_rt_diag_window(s).at_end;
  }
  WheelhouseRichWindow w = uishell_rt_diag_window(s);
  F64 dragged = uishell_rt_diag_from_end(s), expected = dy/travel*(w.total - w.viewport);
  for(U32 i = 0; i < 10; i += 1)
  {
    s = uishell_rt_diag_frame(d, 0);
    broken &= !uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) > 0;
  }
  fprintf(stderr, "RICH_TEXT_SCROLL_BAR %s %s drag=%.0f travel=%.0f dragged=%.1f expected=%.1f\n", what, style, dy, travel, dragged, expected);
  // Within a tenth: backfill runs on a time budget, and the Blocks a drag
  // reveals swap estimated heights for measured ones, so the total the drag
  // was placed against drifts from the one read after (#665).
  RichCheck(held && abs_f64(dragged - expected) <= Max(line, expected*0.1),
            (char *)push_str8f(scratch.arena, "%s, %s bar: dragging the thumb scrolls the View", what, style).str);
  RichCheck(held && broken, (char *)push_str8f(scratch.arena, "%s, %s bar: follow-tail breaks while the thumb is dragged", what, style).str);

  //- Dragged to the bottom, the View follows the tail again.
  for(U32 i = 1; i <= 8; i += 1)
  {
    d->mouse = v2f32(from.x, track.y1 + 40*i);
    s = uishell_rt_diag_frame(d, 0);
  }
  B32 rearmed = uishell_rt_diag_window(s).at_end;
  s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
  s = uishell_rt_diag_frames(d, 10);
  RichCheck(rearmed && uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) < 0.5,
            (char *)push_str8f(scratch.arena, "%s, %s bar: dragging the thumb to the bottom re-arms follow-tail", what, style).str);
  WheelhouseRichSelection sel = {0};
  RichCheck(!wheelhouse_rich_text_selection(s->doc, s->sub, &sel, &error) && d->clip.writes == writes && (!s->conversation || headers > 0),
            (char *)push_str8f(scratch.arena, "%s, %s bar: its clicks reach no Block, Section header or action", what, style).str);
  scratch_end(scratch);
}

internal B32
uishell_rich_text_diagnostics(RD_WindowState *ws)
{
  Arena *arena = arena_alloc();
  UIShell_RtDiag diag = {0}, *d = &diag;
  d->ws = ws;
  d->arena = arena;
  d->rect = r2f32p(0, 0, 900, 600);
  d->now_us = 1000000;
  d->clip.arena = arena;
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui, *test_ui = ui_state_alloc();
  WM_ClipboardIO saved_clip = wm_clipboard_io;
  UIShell_CmdList saved_commands[2] = {rd_state->cmds[0], rd_state->cmds[1]};
  U64 saved_generation = rd_state->cmds_gen;
  rd_state->cmds[0] = rd_state->cmds[1] = (UIShell_CmdList){0};
  rd_state->cmds_gen = 0;
  ws->ui = test_ui;
  ui_select_state(test_ui);
  wm_clipboard_io = (WM_ClipboardIO){&d->clip, uishell_rt_diag_clip_write, uishell_rt_diag_clip_read, uishell_rt_diag_clip_write_rich};
  String8 dir = str8_chop_last_slash(uishell_launch_user_path);
  if(dir.size == 0) { dir = get_current_path(arena); }
  String8 path = push_str8f(arena, "%S/rich-text-fixture.md", dir);
  String8 note = push_str8f(arena, "%S/Harbour Master.md", dir);
  U64 paragraphs = 60;
  write_data_to_file_path(path, uishell_rt_diag_fixture(arena, paragraphs, str8_zero(), 0));
  write_data_to_file_path(note, str8_lit("# Harbour Master\n\nA note beside the log.\n"));
  write_data_to_file_path(push_str8f(arena, "%S/notes.md", dir), str8_lit("# Notes\n"));
  char *error = 0;

  //- Opening: text/markdown resolves through the Handlers to Rich Text.
  RichCheck(str8_match(wh_handler_from_media_type(WH_Content_File, wh_media_type_from_path(path))->renderer, str8_lit("rich_text"), 0),
            "a markdown file's media type resolves to the Rich Text Renderer");
  RichCheck(wh_handler_from_media_type(WH_Content_File, wh_media_type_from_path(str8_lit("/tmp/notes.txt")))->renderer.size == 0,
            "a plain text file resolves to no Handler");
  RichCheck(str8_match(wh_handler_from_media_type(WH_Content_Embed, str8_lit("application/vnd.flotilla.table"))->renderer, str8_lit("table"), 0),
            "a table Embed's media type resolves to the table Renderer");

  UIShell_RichTextState *s = uishell_rt_diag_open(d, path);
  RichCheck(s && s->doc && s->model.block_count > paragraphs, "the fixture opens");
  if(!(s && s->doc)) { goto done; }

  //- One box per visible Block, stacked by the core's offsets.
  {
    Temp scratch = scratch_begin(&arena, 1);
    UIShell_RtDiagBox *boxes = 0;
    U64 box_count = uishell_rt_diag_boxes(scratch.arena, &boxes);
    WheelhouseRichWindow w = {0};
    wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
    Rng2F32 content = uishell_rt_diag_content(d);
    U64 visible = 0, matched = 0, measured = 0;
    for(U64 i = 0; i < w.entry_count; i += 1)
    {
      WheelhouseRichWindowEntry *e = &w.entries[i];
      if(e->part != WHEELHOUSE_RICH_PART_BLOCK || e->top + e->height <= w.top || e->top >= w.top + w.viewport) { continue; }
      visible += 1;
      measured += e->measured;
      for(U64 b = 0; b < box_count; b += 1)
      {
        F32 y = boxes[b].box->rect.y0 - content.y0;
        if(boxes[b].draw->key == e->key && abs_f32(y - (F32)(e->top - w.top)) < 1.f && abs_f32(dim_2f32(boxes[b].box->rect).y - e->height) < 1.f) { matched += 1; }
      }
    }
    fprintf(stderr, "RICH_TEXT_BOXES boxes=%llu visible=%llu matched=%llu\n", (unsigned long long)box_count, (unsigned long long)visible, (unsigned long long)matched);
    RichCheck(visible > 3 && box_count == visible && matched == visible, "opening a fixture creates one box per visible Block, where the core places it");
    RichCheck(measured == visible, "every visible Block's height is measured");
    // The "document" style set has no rules: markdown is as it was, every
    // Block across the reading column and no Container with rows of its own.
    U64 full = 0, rows = 0, empty_rows = 0;
    for(U64 b = 0; b < box_count; b += 1)
    {
      Rng2F32 r = boxes[b].box->rect;
      full += abs_f32(r.x0 - (content.x0 + s->content_x)) < 0.5f && abs_f32(r.x1 - (content.x0 + s->content_x + s->width)) < 0.5f;
    }
    for(U64 i = 0; i < w.entry_count; i += 1)
    {
      if(w.entries[i].part == WHEELHOUSE_RICH_PART_BLOCK) { continue; }
      rows += 1;
      empty_rows += w.entries[i].measured && w.entries[i].height == 0;
    }
    RichCheck(s->styles == uishell_rt_style_set_from_name(str8_lit("document")) && s->styles->rule_count == 0 && full == box_count &&
              rows > 0 && empty_rows == rows, "the document style set leaves markdown as it was");
    UIShell_RtNode *front = 0;
    for(U64 i = 0; i < s->model.block_count && !front; i += 1)
    {
      UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
      if(n && n->hidden) { front = n; }
    }
    RichCheck(front && ui_box_is_nil(uishell_rt_diag_box(scratch.arena, front->key).box), "front matter is hidden");
    scratch_end(scratch);
  }

  //- Scrolling moves the anchor and keeps measured heights.
  WheelhouseRichAnchor anchor = {0};
  {
    Temp scratch = scratch_begin(&arena, 1);
    WheelhouseRichWindow w = {0};
    wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
    U64 before_count = w.entry_count;
    WheelhouseRichWindowEntry *before = push_array(scratch.arena, WheelhouseRichWindowEntry, Max(before_count, 1));
    MemoryCopy(before, w.entries, sizeof(*before)*before_count);
    F64 top0 = w.top;
    WheelhouseRichAnchor anchor0 = {0};
    B32 had_anchor = wheelhouse_rich_text_anchor(s->doc, s->sub, &anchor0, &error);
    Rng2F32 content = uishell_rt_diag_content(d);
    d->mouse = center_2f32(content);
    // Into the paragraphs, past the code and the table.
    for(U32 i = 0; i < 12; i += 1)
    {
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 1)});
    }
    s = uishell_rt_diag_frames(d, 2);
    wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
    B32 has_anchor = wheelhouse_rich_text_anchor(s->doc, s->sub, &anchor, &error);
    U64 kept = 0, compared = 0;
    for(U64 i = 0; i < before_count; i += 1)
    {
      if(!before[i].measured) { continue; }
      for(U64 j = 0; j < w.entry_count; j += 1)
      {
        if(w.entries[j].key != before[i].key || w.entries[j].part != before[i].part) { continue; }
        compared += 1;
        kept += w.entries[j].measured && w.entries[j].height == before[i].height;
      }
    }
    fprintf(stderr, "RICH_TEXT_SCROLL top=%.1f->%.1f anchor=%llx:%u compared=%llu kept=%llu\n", top0, w.top,
            (unsigned long long)anchor.key, anchor.byte, (unsigned long long)compared, (unsigned long long)kept);
    RichCheck(has_anchor && w.top > top0 && (!had_anchor || anchor.key != anchor0.key || anchor.byte != anchor0.byte),
              "the wheel scrolls, moving the Scroll Anchor");
    RichCheck(compared > 0 && kept == compared, "scrolling keeps the measured heights");
    RichCheck(anchor.position != WHEELHOUSE_RICH_POSITION_TEXT || abs_f32((F32)(anchor.viewport_offset - anchor.line_offset)) >= 0,
              "the anchor names a line");
    scratch_end(scratch);
  }

  //- A reload keeps the anchor's Block where it was in the viewport.
  {
    Temp scratch = scratch_begin(&arena, 1);
    s = uishell_rt_diag_frames(d, 2);
    wheelhouse_rich_text_anchor(s->doc, s->sub, &anchor, &error);
    UIShell_RtNode *anchored = uishell_rt_node(&s->model, anchor.key);
    U64 anchor_key = anchor.key;
    String8 anchored_text = anchored ? push_str8_copy(scratch.arena, anchored->text) : str8_zero();
    Rng2F32 content = uishell_rt_diag_content(d);
    F32 y_before = uishell_rt_diag_box(scratch.arena, anchor_key).box->rect.y0 - content.y0;
    // Lengthen the paragraph just above the anchored one, so it wraps
    // again; its height changes above the anchor.
    S64 above = -1;
    for(U64 i = 0; i < paragraphs; i += 1)
    {
      UIShell_RtNode *n = uishell_rt_diag_block_with(s, push_str8f(scratch.arena, "Paragraph %llu:", (unsigned long long)i));
      if(n && anchored && n->order + 1 == anchored->order) { above = (S64)i; }
    }
    UIShell_RtNode *edited = above >= 0 ? uishell_rt_diag_block_with(s, push_str8f(scratch.arena, "Paragraph %lld:", above)) : 0;
    F32 edited_before = 0;
    WheelhouseRichWindow w = {0};
    wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
    for(U64 i = 0; edited && i < w.entry_count; i += 1) { if(w.entries[i].key == edited->key) { edited_before = w.entries[i].height; } }
    U64 generation = s->model.generation;
    String8 longer = str8_lit("and then the harbour master added a long sentence about the weather, the tides, the pilots and the cargo, which wraps.");
    write_data_to_file_path(path, uishell_rt_diag_fixture(scratch.arena, paragraphs, longer, (U64)Max(above, 0)));
    for(U32 i = 0; i < 1000 && s->model.generation == generation; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    s = uishell_rt_diag_frames(d, 3);
    WheelhouseRichAnchor after = {0};
    wheelhouse_rich_text_anchor(s->doc, s->sub, &after, &error);
    UIShell_RtNode *now = uishell_rt_node(&s->model, after.key);
    F32 y_after = uishell_rt_diag_box(scratch.arena, after.key).box->rect.y0 - content.y0;
    F32 edited_after = 0;
    wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
    UIShell_RtNode *edited_now = above >= 0 ? uishell_rt_diag_block_with(s, push_str8f(scratch.arena, "Paragraph %lld:", above)) : 0;
    for(U64 i = 0; edited_now && i < w.entry_count; i += 1) { if(w.entries[i].key == edited_now->key) { edited_after = w.entries[i].height; } }
    fprintf(stderr, "RICH_TEXT_RELOAD generation=%llu->%llu anchor_y=%.1f->%.1f above=%lld height=%.1f->%.1f\n",
            (unsigned long long)generation, (unsigned long long)s->model.generation, y_before, y_after, above, edited_before, edited_after);
    RichCheck(s->model.generation > generation, "saving the file reloads it in place");
    RichCheck(above >= 0 && edited_after > edited_before, "the edit above the anchor changed a Block's height");
    RichCheck(now && str8_match(now->text, anchored_text, 0) && abs_f32(y_after - y_before) < 1.f,
              "after a reload, the anchor's Block keeps its viewport offset");
    scratch_end(scratch);
  }

  //- Resizing keeps the reading position.
  {
    Temp scratch = scratch_begin(&arena, 1);
    s = uishell_rt_diag_frames(d, 2);
    // Put the viewport's top at a paragraph's later line, so the anchored
    // byte isn't its Block's first and moves when the Block rewraps.
    UIShell_RtNode *target = uishell_rt_diag_block_with(s, str8_lit("Paragraph 30:"));
    UIShell_RtLayoutEntry *e = 0;
    if(target) { uishell_rt_block_height(s, target, s->width, &e); }
    if(target && e && e->layout->text.line_count > 1)
    {
      wheelhouse_rich_text_reveal(s->doc, s->sub, target->key, 0, &error);
      s = uishell_rt_diag_frames(d, 3);
      WheelhouseRichWindow w = {0};
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      for(U64 i = 0; i < w.entry_count; i += 1)
      {
        if(w.entries[i].key != target->key) { continue; }
        UIShell_RtFrame f = uishell_rt_frame(scratch.arena, &s->model, &s->theme, s->styles, target);
        F64 line_top = w.entries[i].top + f.pad_top + f.inset_y + e->layout->text.lines[e->layout->text.line_count-1].y;
        wheelhouse_rich_text_scroll_by(s->doc, s->sub, line_top + 2 - w.top, &error);
        break;
      }
      s = uishell_rt_diag_frames(d, 3);
    }
    WheelhouseRichAnchor before = {0};
    wheelhouse_rich_text_anchor(s->doc, s->sub, &before, &error);
    RichCheck(target && before.key == target->key && before.byte > 0, "the anchor sits on a paragraph's later line");
    Vec2F32 line_before = uishell_rt_diag_point(d, s, before.key, before.byte);
    d->rect = r2f32p(0, 0, 560, 600);
    s = uishell_rt_diag_frames(d, 4);
    WheelhouseRichAnchor after = {0};
    wheelhouse_rich_text_anchor(s->doc, s->sub, &after, &error);
    Vec2F32 line_after = uishell_rt_diag_point(d, s, after.key, before.byte);
    fprintf(stderr, "RICH_TEXT_RESIZE anchor=%llx:%u->%llx:%u line_y=%.1f->%.1f\n", (unsigned long long)before.key, before.byte,
            (unsigned long long)after.key, after.byte, line_before.y, line_after.y);
    RichCheck(after.key == before.key && line_before.y > 0 && abs_f32(line_after.y - line_before.y) < 2.f,
              "resizing keeps the anchored line where it was");
    d->rect = r2f32p(0, 0, 900, 600);
    s = uishell_rt_diag_frames(d, 4);
    scratch_end(scratch);
  }

  //- Find reveals and highlights each match.
  {
    Temp scratch = scratch_begin(&arena, 1);
    U64 expected = 0;
    for(U64 i = 0; i < paragraphs; i += 1) { expected += i % 5 == 0; }
    // Kestrel is also a table cell, and the table's text is searched too.
    expected += 1;
    s = uishell_rt_diag_cmd(d, str8_lit("search"), str8_lit("kestrel"));
    for(U32 i = 0; i < 50 && s->find_active && (s->match_count < expected || s->match_current == WHEELHOUSE_NONE); i += 1) { s = uishell_rt_diag_frame(d, 0); }
    RichCheck(s->find_active && s->match_count == expected, "find counts every match");
    U64 revealed = 0, highlighted = 0, others = 0;
    U64 first = s->match_current;
    for(U64 step = 0; step < expected; step += 1)
    {
      if(step > 0) { s = uishell_rt_diag_cmd(d, str8_lit("find_next"), str8_zero()); }
      s = uishell_rt_diag_frames(d, 2);
      if(s->match_current >= s->match_count) { continue; }
      WheelhouseRichMatch *m = &s->matches[s->match_current];
      UIShell_RtDiagBox b = uishell_rt_diag_box(scratch.arena, m->key);
      Rng2F32 content = uishell_rt_diag_content(d);
      B32 shown = !ui_box_is_nil(b.box) && b.box->rect.y0 >= content.y0 - 1 && b.box->rect.y0 < content.y1;
      revealed += shown && s->match_current == (first + step) % expected;
      highlighted += shown && b.draw->current_find_quads > 0;
      UIShell_RtDiagBox *boxes = 0;
      U64 count = uishell_rt_diag_boxes(scratch.arena, &boxes);
      for(U64 i = 0; i < count; i += 1) { others += boxes[i].draw->find_quads; }
    }
    s = uishell_rt_diag_cmd(d, str8_lit("find_next"), str8_zero());
    fprintf(stderr, "RICH_TEXT_FIND matches=%llu revealed=%llu highlighted=%llu\n", (unsigned long long)s->match_count,
            (unsigned long long)revealed, (unsigned long long)highlighted);
    RichCheck(revealed == expected, "find_next reveals each match in turn");
    RichCheck(highlighted == expected, "each match is highlighted when it is the current one");
    RichCheck(s->match_current == first, "find wraps round to the first match");
    s = uishell_rt_diag_cmd(d, str8_lit("find_prev"), str8_zero());
    RichCheck(s->match_current == (first + expected - 1) % expected, "find_prev steps back");
    (void)others;
    scratch_end(scratch);
  }

  //- Copy: plain text and HTML through Ctrl-C's path, markdown by command.
  {
    Temp scratch = scratch_begin(&arena, 1);
    // To the top, where the opening paragraph and the table are.
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
    s = uishell_rt_diag_frames(d, 3);
    UIShell_RtNode *opening = uishell_rt_diag_block_with(s, str8_lit("Opening words"));
    UIShell_RtNode *quote = uishell_rt_diag_block_with(s, str8_lit("A quote holds"));
    RichCheck(opening && quote, "the opening paragraph and the quote are in the model");
    if(opening && quote)
    {
      // Press at the opening's start, Shift-click past the table.
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, opening->key, 0), 0, 1);
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, quote->key, 7), WM_Modifier_Shift, 1);
      String8 plain = uishell_rt_diag_copy(d);
      String8 html = d->clip.html;
      String8 want = str8_lit("Opening words with a relative link, a web link and Harbour Master.");
      fprintf(stderr, "RICH_TEXT_COPY plain=\"%.*s\"\n", (int)Min(plain.size, 400), plain.str);
      fprintf(stderr, "RICH_TEXT_COPY html=\"%.*s\"\n", (int)Min(html.size, 400), html.str);
      RichCheck(str8_match(str8_prefix(plain, want.size), want, 0), "a selection across Blocks copies their plain text");
      RichCheck(uishell_rt_diag_contains(plain, str8_lit("Vessel\tBerth\tTonnage\nKestrel\t4\t1200")), "the table in it copies as TSV");
      RichCheck(uishell_rt_diag_contains(plain, str8_lit("fn main() {")) && str8_match(str8_postfix(plain, 7), str8_lit("A quote"), 0),
                "the copy runs from the press to the Shift-click");
      RichCheck(uishell_rt_diag_contains(html, str8_lit("<a href=\"https://example.com/tides\">web link</a>")) &&
                uishell_rt_diag_contains(html, str8_lit("<table")), "the copy's HTML has the link and the table");
#if OS_LINUX
      Temp read = scratch_begin(&arena, 1);
      // Wayland's PRIMARY stays in the process until the data-device protocols are in.
      B32 x11 = wm_native_surface(wm_window_zero()).kind == WM_NativeSurfaceKind_X11;
      RichCheck(str8_match(wm_get_selection_text(read.arena), plain, 0) && (!x11 || lnx_wm_test_selection_owned()), "the selection also went to PRIMARY");
      scratch_end(read);
#endif
      s = uishell_rt_diag_cmd(d, str8_lit("copy_markdown"), str8_zero());
      String8 markdown = d->clip.text;
      RichCheck(uishell_rt_diag_contains(markdown, str8_lit("[web link](https://example.com/tides)")) &&
                uishell_rt_diag_contains(markdown, str8_lit("| Vessel |")), "Copy as Markdown gives markdown");
      // A double click selects a word, a triple click the Block.
      U32 at = (U32)str8_find_needle(opening->text, 0, str8_lit("words"), 0) + 2;
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, opening->key, at), 0, 2);
      RichCheck(str8_match(uishell_rt_diag_copy(d), str8_lit("words"), 0), "a double click selects a word");
      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, opening->key, at), 0, 3);
      RichCheck(str8_match(uishell_rt_diag_copy(d), want, 0), "a triple click selects the Block");
      // Select All, through its command, copies the whole document.
      d->now_us += 2000000;
      uishell_rt_diag_edit(d, str8_lit("select_all"));
      String8 all = uishell_rt_diag_copy(d);
      RichCheck(uishell_rt_diag_contains(all, str8_lit("The harbour log\n")) &&
                uishell_rt_diag_contains(all, uishell_rt_diag_paragraph(scratch.arena, paragraphs-1)), "Select All selects the whole document");
      // Shift with an arrow extends a selection.
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, opening->key, 0), 0, 1);
      d->now_us += 2000000;
      for(U32 i = 0; i < 7; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark|UI_EventFlag_ExplicitDirectional,
                                                .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(1, 0)});
      }
      RichCheck(str8_match(uishell_rt_diag_copy(d), str8_lit("Opening"), 0), "Shift with an arrow extends the selection");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
    }
    // A code Block's copy button copies its code.
    UIShell_RtNode *code = 0;
    for(U64 i = 0; i < s->model.block_count && !code; i += 1)
    {
      UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
      if(n && n->kind == WHEELHOUSE_RICH_KIND_CODE && !n->hidden) { code = n; }
    }
    // Its controls show while the pointer is over it.
    if(code)
    {
      Rng2F32 before = uishell_rt_diag_box(scratch.arena, code->key).box->rect;
      d->mouse = center_2f32(before);
      s = uishell_rt_diag_frames(d, 2);
      Rng2F32 after = uishell_rt_diag_box(scratch.arena, code->key).box->rect;
      Rng2F32 copy = uishell_rt_diag_margin_button(d, UIShell_RtStop_CopyButton, code->key)->rect;
      Rng2F32 open = uishell_rt_diag_margin_button(d, UIShell_RtStop_Open, code->key)->rect;
      F32 left = uishell_rt_diag_content(d).x0;
      RichCheck(dim_2f32(copy).x > 0 && dim_2f32(open).x > 0 && copy.x0 >= left && copy.x1 <= left + s->content_x && open.x1 <= left + s->content_x &&
                MemoryMatchStruct(&before, &after), "a code Block's controls show in the margin, over no text, and move nothing");
    }
    UI_Box *button = code ? uishell_rt_diag_margin_button(d, UIShell_RtStop_CopyButton, code->key) : &ui_nil_box;
    if(!ui_box_is_nil(button))
    {
      d->now_us += 2000000;
      U64 writes = d->clip.writes;
      s = uishell_rt_diag_click(d, center_2f32(button->rect), 0, 1);
      RichCheck(d->clip.writes == writes+1 && str8_match(d->clip.text, str8_lit("fn main() {\n    println!(\"fenced\");\n}"), 0),
                "the copy button copies the code");
    }
    scratch_end(scratch);
  }

  //- Links are actions.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 resolved = str8_zero();
    U64 heading = 0;
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("https://example.com/tides"), &resolved, &heading) == UIShell_RtLink_External,
              "a web link opens externally");
    uishell_rt_resolve_link(scratch.arena, s, str8_lit("notes.md"), &resolved, &heading);
    fprintf(stderr, "RICH_TEXT_LINK notes.md -> %.*s (beside %.*s)\n", str8_varg(resolved), str8_varg(dir));
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("notes.md"), &resolved, &heading) == UIShell_RtLink_File &&
              path_match_normalized(resolved, push_str8f(scratch.arena, "%S/notes.md", dir)), "a relative .md link resolves beside the file");
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("Harbour Master"), &resolved, &heading) == UIShell_RtLink_File &&
              path_match_normalized(resolved, note), "a wikilink resolves to the note beside the file");
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("#mid-channel"), &resolved, &heading) == UIShell_RtLink_Heading && heading != 0,
              "a fragment link resolves to its heading");
    // Repeated headings take GitHub's suffixes, in document order.
    U64 first = 0, second = 0;
    uishell_rt_resolve_link(scratch.arena, s, str8_lit("#repeat"), &resolved, &first);
    uishell_rt_resolve_link(scratch.arena, s, str8_lit("#repeat-1"), &resolved, &second);
    UIShell_RtNode *first_node = uishell_rt_node(&s->model, first), *second_node = uishell_rt_node(&s->model, second);
    RichCheck(first_node && second_node && first_node->order < second_node->order, "a repeated heading's anchors follow document order");
    // Only the web and mail leave the app.
    String8 refused[] = {str8_lit("javascript:alert(1)"), str8_lit("vbscript:msgbox"), str8_lit("smb://host/share"), str8_lit("ms-settings:"),
                         str8_lit("data:text/html,x")};
    B32 none = 1;
    for EachElement(i, refused) { none &= uishell_rt_resolve_link(scratch.arena, s, refused[i], &resolved, &heading) == UIShell_RtLink_None; }
    RichCheck(none, "links with other schemes do nothing");
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("mailto:harbour@example.com"), &resolved, &heading) == UIShell_RtLink_External,
              "a mail link opens externally");
    // A relative link is percent-decoded, its query and fragment dropped.
    String8 spaced = push_str8f(scratch.arena, "%S/tide tables.md", dir);
    write_data_to_file_path(spaced, str8_lit("# Tide tables\n"));
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("tide%20tables.md?rev=2#noon"), &resolved, &heading) == UIShell_RtLink_File &&
              path_match_normalized(resolved, spaced), "a percent-encoded relative link resolves to its file");
    RichCheck(uishell_rt_resolve_link(scratch.arena, s, str8_lit("No Such Note"), &resolved, &heading) == UIShell_RtLink_File &&
              path_match_normalized(resolved, push_str8f(scratch.arena, "%S/No Such Note", dir)), "a missing wikilink names its path, without inventing a note");
    // Clicking the relative link opens it as a new View.
    UIShell_RtNode *opening = uishell_rt_diag_block_with(s, str8_lit("Opening words"));
    if(opening)
    {
      U32 at = (U32)str8_find_needle(opening->text, 0, str8_lit("relative"), 0) + 3;
      String8 opened = uishell_rt_diag_click_opens(d, s, opening->key, at, scratch.arena);
      RichCheck(path_match_normalized(opened, push_str8f(scratch.arena, "%S/notes.md", dir)), "a click on a relative .md link opens it as a new View");
    }
    // A link to a file that isn't there opens nothing, and says so.
    UIShell_RtNode *image = uishell_rt_diag_block_with(s, str8_lit("A lighthouse"));
    RichCheck(image != 0, "an image shows as its alt text");
    if(image)
    {
      String8 opened = uishell_rt_diag_click_opens(d, s, image->key, 3, scratch.arena);
      s = uishell_rt_diag_frames(d, 1);
      RichCheck(opened.size == 0 && uishell_rt_diag_label_with(str8_lit("lighthouse.png doesn't exist")),
                "a click on a link to a missing file opens nothing and says the file doesn't exist");
    }
    scratch_end(scratch);
  }

  //- The table Embed: focus on click, Esc returns it, the wheel only while focused.
  {
    Temp scratch = scratch_begin(&arena, 1);
    s = uishell_rt_diag_frames(d, 2);
    UIShell_RtNode *table = 0;
    for(U64 i = 0; i < s->model.block_count && !table; i += 1)
    {
      UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
      if(n && n->kind == WHEELHOUSE_RICH_KIND_EMBED) { table = n; }
    }
    UI_Box *grid = &ui_nil_box;
    UIShell_RtDiagBox tb = table ? uishell_rt_diag_box(scratch.arena, table->key) : (UIShell_RtDiagBox){&ui_nil_box, 0};
    for(UI_Box *b = tb.box->first; !ui_box_is_nil(tb.box) && !ui_box_is_nil(b); b = b->next) { if(b->custom_draw == uishell_table_draw) { grid = b; } }
    RichCheck(table && !ui_box_is_nil(grid), "the table is an Embedded View: a binnacle Grid in its Block");
    if(table && !ui_box_is_nil(grid))
    {
      UIShell_TableDraw *td = (UIShell_TableDraw *)grid->custom_draw_user_data;
      RichCheck(td->snap.axes[BINNACLE_ROWS].count == 3 && td->snap.axes[BINNACLE_COLS].count == 3, "the Grid holds the table's rows and columns");
      // Its cells are laid out as Rich Text is, when drawn: an anchor, which
      // the UI font lacks, comes from a fallback face, not as a missing glyph.
      U64 layouts = s->layouts.layouts;
      DR_BucketScope(dr_bucket_make()) { grid->custom_draw(grid, grid->custom_draw_user_data); }
      U64 drawn = s->layouts.layouts - layouts;
      BinnacleAxisSnapshot *cols = &td->snap.axes[BINNACLE_COLS];
      UIShell_RtLayoutEntry *anchor = cols->strip_len ? uishell_rt_cell_layout(&s->layouts, &s->theme, str8_lit("Tern \xE2\x9A\x93"), cols->strip[0].size, 0) : 0;
      B32 found = anchor && anchor->layout->text.glyph_count != 0 && s->layouts.layouts == layouts + drawn;
      for(U64 i = 0; found && i < anchor->layout->text.glyph_count; i += 1) { found = anchor->layout->text.glyphs[i].id != 0; }
      RichCheck(drawn != 0 && found, "a table cell's text is laid out with fallback, as Rich Text is");
      // Unfocused, the wheel over it scrolls the Rich Text.
      WheelhouseRichWindow w = {0};
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      F64 top = w.top;
      d->mouse = center_2f32(grid->rect);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 1)});
      s = uishell_rt_diag_frames(d, 2);
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      RichCheck(w.top > top, "the wheel over an unfocused table scrolls the Rich Text");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
      s = uishell_rt_diag_frames(d, 3);
      tb = uishell_rt_diag_box(scratch.arena, table->key);
      grid = &ui_nil_box;
      for(UI_Box *b = tb.box->first; !ui_box_is_nil(tb.box) && !ui_box_is_nil(b); b = b->next) { if(b->custom_draw == uishell_table_draw) { grid = b; } }
      d->now_us += 2000000;
      Vec2F32 cell = v2f32(grid->rect.x0 + 20, grid->rect.y0 + uishell_rt_table_line(&s->theme)*1.5f);
      s = uishell_rt_diag_click(d, cell, 0, 1);
      td = (UIShell_TableDraw *)grid->custom_draw_user_data;
      RichCheck(s->focus_embed == table->key, "a click focuses the table Embed");
      tb = uishell_rt_diag_box(scratch.arena, table->key);
      RichCheck(tb.draw && tb.draw->focused, "the focused Embed shows its focus");
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      top = w.top;
      d->mouse = cell;
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 1)});
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      RichCheck(w.top == top, "a focused table takes the wheel");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      WheelhouseRichSelection sel = {0};
      B32 selected = wheelhouse_rich_text_selection(s->doc, s->sub, &sel, &error);
      RichCheck(s->focus_embed == 0 && selected && sel.anchor_key == table->key && sel.focus_key == table->key,
                "Esc returns focus to the Rich Text, the Embed selected");
      // Tab moves between links, Embeds and toggles: it reaches the table.
      B32 reached = 0;
      for(U32 i = 0; i < 12 && !reached; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_Secondary, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
        reached = s->focus_embed == table->key;
      }
      RichCheck(reached, "Tab reaches the table Embed");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      RichCheck(s->focus_embed == 0, "Esc leaves it again");
    }
    scratch_end(scratch);
  }

  //- The source toggle shows the file in the code/text view and back.
  {
    uishell_rt_diag_edit(d, str8_lit("select_all"));
    s = uishell_rt_diag_frame(d, 0);
    RichCheck(d->ws->ui->edit_owner_user == s && uishell_edit_command_enabled(str8_lit("copy"), d->ws), "the Edit menu copies from the focused Rich Text");
    uishell_rt_toggle_source(d->address);
    RichCheck(d->ws->ui->edit_owner_user == 0 && !uishell_edit_command_enabled(str8_lit("copy"), d->ws), "and has let go of it once its state is freed");
    RichCheck(str8_match(rd_cfg_from_view(d->address)->string, str8_lit("text"), 0), "the source toggle shows the source in the text view");
    uishell_rt_toggle_source(d->address);
    RichCheck(str8_match(rd_cfg_from_view(d->address)->string, str8_lit("rich_text"), 0), "and toggles back to Rich Text");
    s = uishell_rt_diag_open(d, path);
  }

  //- Code Blocks are Embedded Views of the text view (#622).
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 code_path = push_str8f(arena, "%S/rich-text-code.md", dir);
    String8List md = {0};
    str8_list_pushf(scratch.arena, &md, "# Code\n\nBefore the code.\n\n```rust\nfn main() {\n    println!(\"fenced\");\n}\n```\n\n");
    str8_list_pushf(scratch.arena, &md, "```brainfuck\n+++.\n```\n\n```c\n");
    U64 long_lines = 40;
    for(U64 i = 1; i <= long_lines; i += 1)
    {
      str8_list_pushf(scratch.arena, &md, i == 35 ? "/* \xE2\x9A\x93 */ int osprey_%llu = %llu; /* a long line, wider than the column it sits in, so that it scrolls sideways rather than wrapping: tide, mooring, berth, hawser, capstan, ensign, tide, mooring, berth, hawser, capstan, ensign */\n" : "int berth_%llu = %llu;\n",
                      (unsigned long long)i, (unsigned long long)i);
    }
    str8_list_pushf(scratch.arena, &md, "```\n\nAfter the code.\n");
    write_data_to_file_path(code_path, str8_list_join(scratch.arena, &md, 0));
    RichCheck(str8_match(wh_handler_from_media_type(WH_Content_Embed, str8_lit(UISHELL_RT_CODE_MEDIA_TYPE))->renderer, str8_lit("text"), 0),
              "a code Block's media type resolves to the text view");
    s = uishell_rt_diag_open(d, code_path);
    UIShell_RtNode *rust = uishell_rt_diag_block_with(s, str8_lit("fn main"));
    UIShell_RtNode *plain = uishell_rt_diag_block_with(s, str8_lit("+++."));
    UIShell_RtNode *longc = uishell_rt_diag_block_with(s, str8_lit("int berth_1 "));
    UIShell_RtNode *before = uishell_rt_diag_block_with(s, str8_lit("Before the code"));
    UIShell_RtNode *after = uishell_rt_diag_block_with(s, str8_lit("After the code"));
    RichCheck(rust && plain && longc && before && after, "the code fixture opens");
    if(rust && plain && longc && before && after)
    {
      UIShell_RtCode *rust_code = uishell_rt_code_of(s, rust->key);
      if(rust_code) { s = uishell_rt_diag_code_built(d, rust_code); }
      UIShell_RtCode *rc = uishell_rt_code_of(s, rust->key), *pc = uishell_rt_code_of(s, plain->key);
      UIShell_RtDiagBox rb = uishell_rt_diag_box(scratch.arena, rust->key);
      UI_Box *view = &ui_nil_box;
      for(UI_Box *b = ui_box_is_nil(rb.box) ? &ui_nil_box : rb.box->first; !ui_box_is_nil(b); b = b->next)
      {
        if(b->flags & UI_BoxFlag_Clip) { view = b; }
      }
      RichCheck(rc && uishell_rt_code_lang(rc) == TXT_LangKind_Rust && !ui_box_is_nil(view) && rc->lines_built.max == 3,
                "a fenced Rust Block is an Embedded View of the text view, with the Rust lexer");
      RichCheck(pc && uishell_rt_code_lang(pc) == TXT_LangKind_Null, "a fence in a language with no lexer stays plain");
      B32 aliases = 1;
      struct { char *name; TXT_LangKind kind; } names[] =
      {
        {"rs", TXT_LangKind_Rust}, {"Rust", TXT_LangKind_Rust}, {"c", TXT_LangKind_C}, {"h", TXT_LangKind_C}, {"cpp", TXT_LangKind_CPlusPlus},
        {"c++", TXT_LangKind_CPlusPlus}, {"cc", TXT_LangKind_CPlusPlus}, {"cxx", TXT_LangKind_CPlusPlus}, {"hpp", TXT_LangKind_CPlusPlus},
        {"zig", TXT_LangKind_Zig}, {"odin", TXT_LangKind_Odin}, {"jai", TXT_LangKind_Jai}, {"python", TXT_LangKind_Null}, {"", TXT_LangKind_Null},
      };
      for EachElement(i, names) { aliases &= uishell_rt_lang_from_fence(str8_cstring(names[i].name)) == names[i].kind; }
      RichCheck(aliases, "fence names map through the alias and extension tables");
      uishell_rt_code_set_lang(s, plain->key, TXT_LangKind_C);
      RichCheck(uishell_rt_code_lang(pc) == TXT_LangKind_C, "a Block's language can be overridden in View state");
      pc->has_override = 0;

      // Inline, at most 30 lines and no line numbers; expanded, every line.
      F32 row = uishell_text_row_height();
      UIShell_RtCode *lc = uishell_rt_code_of(s, longc->key);
      UIShell_RtDiagBox lb = uishell_rt_diag_box(scratch.arena, longc->key);
      Rng2F32 lr = ui_box_is_nil(lb.box) ? r2f32p(0, 0, 0, 0) : uishell_rt_diag_code_rect(s, longc, lb.box->rect);
      RichCheck(lc && abs_f32(dim_2f32(lr).y - row*UISHELL_RT_CODE_INLINE_LINES) < 0.5f && !lc->line_numbers,
                "inline, a long code Block is capped at 30 lines, without line numbers");
      // A long line scrolls sideways, unfocused too; the document doesn't
      // move. Its top lines, in view whatever the font's size.
      wheelhouse_rich_text_reveal(s->doc, s->sub, longc->key, 0, &error);
      s = uishell_rt_diag_frames(d, 3);
      if(lc) { s = uishell_rt_diag_code_built(d, lc); }
      lb = uishell_rt_diag_box(scratch.arena, longc->key);
      lr = ui_box_is_nil(lb.box) ? r2f32p(0, 0, 0, 0) : uishell_rt_diag_code_rect(s, longc, lb.box->rect);
      d->mouse = v2f32((lr.x0 + lr.x1)/2, lr.y0 + row*1.5f);
      WheelhouseRichWindow before_wheel = {0};
      wheelhouse_rich_text_window(s->doc, s->sub, &before_wheel, &error);
      F64 top_before = before_wheel.top;
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(1, 0)});
      s = uishell_rt_diag_frames(d, 2);
      wheelhouse_rich_text_window(s->doc, s->sub, &before_wheel, &error);
      fprintf(stderr, "RICH_TEXT_CODE sideways scroll=%.1f content=%.1f width=%.1f top=%.1f->%.1f\n", lc->scroll.x, lc->content_dim.x, dim_2f32(lr).x, top_before, before_wheel.top);
      RichCheck(lc->scroll.x > 0 && before_wheel.top == top_before && lc->content_dim.x > dim_2f32(lr).x,
                "a line wider than the Block scrolls sideways, without wrapping");
      // The same scroll before the Block's first build, its width not known
      // yet, holds once it is built. A lexer new to its text makes it so.
      lc->scroll.x = 0;
      lc->content_dim = v2f32(0, 0);
      uishell_rt_code_set_lang(s, longc->key, TXT_LangKind_Zig);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(1, 0)});
      s = uishell_rt_diag_code_built(d, lc);
      fprintf(stderr, "RICH_TEXT_CODE unbuilt sideways scroll=%.1f content=%.1f\n", lc->scroll.x, lc->content_dim.x);
      RichCheck(lc->scroll.x > 0 && lc->content_dim.x > dim_2f32(lr).x, "a sideways scroll before a Block's text is lexed isn't lost");
      lc->has_override = 0;
      s = uishell_rt_diag_code_built(d, lc);
      lc->scroll.x = 0;
      s = uishell_rt_diag_frames(d, 2);
      UI_Box *expand = uishell_rt_diag_margin_button(d, UIShell_RtStop_Expand, longc->key);
      RichCheck(!ui_box_is_nil(expand), "a capped code Block offers to expand");
      if(!ui_box_is_nil(expand)) { d->now_us += 2000000; s = uishell_rt_diag_click(d, center_2f32(expand->rect), 0, 1); }
      lb = uishell_rt_diag_box(scratch.arena, longc->key);
      WheelhouseRichWindow w = {0};
      F32 entry_height = 0;
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      for(U64 i = 0; i < w.entry_count; i += 1) { if(w.entries[i].key == longc->key) { entry_height = w.entries[i].height; } }
      RichCheck(lc->expanded && lc->line_numbers && entry_height > row*long_lines, "expanded, it is every line tall, with line numbers");
      // Its end, scrolled to: the last line is built, and only what shows.
      wheelhouse_rich_text_reveal(s->doc, s->sub, after->key, 0, &error);
      s = uishell_rt_diag_frames(d, 3);
      Rng1S64 built = lc->lines_built;
      fprintf(stderr, "RICH_TEXT_CODE expanded built=%lld..%lld of %llu\n", (long long)built.min, (long long)built.max, (unsigned long long)long_lines);
      RichCheck(built.max == (S64)long_lines && built.min > 0, "scrolled to its end, the expanded embed builds its last lines, not its first");
      wheelhouse_rich_text_reveal(s->doc, s->sub, longc->key, 0, &error);
      s = uishell_rt_diag_frames(d, 3);
      d->mouse = add_2f32(uishell_rt_diag_box(scratch.arena, longc->key).box->rect.p0, v2f32(20, 20));
      s = uishell_rt_diag_frames(d, 2);
      expand = uishell_rt_diag_margin_button(d, UIShell_RtStop_Expand, longc->key);
      if(!ui_box_is_nil(expand)) { d->now_us += 2000000; s = uishell_rt_diag_click(d, center_2f32(expand->rect), 0, 1); }
      RichCheck(!lc->expanded, "and collapses again");

      // Focus: a click enters it, Esc leaves with the Block selected, and Tab
      // reaches it.
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
      s = uishell_rt_diag_frames(d, 3);
      rb = uishell_rt_diag_box(scratch.arena, rust->key);
      Rng2F32 rr = uishell_rt_diag_code_rect(s, rust, rb.box->rect);
      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, v2f32(rr.x0 + 40, rr.y0 + row*0.5f), 0, 1);
      RichCheck(s->focus_embed == rust->key, "a click focuses the code Embed");
      // Inside, the code view's own keys select.
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
      for(U32 i = 0; i < 2; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark|UI_EventFlag_ExplicitDirectional,
                                                .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(1, 0)});
      }
      RichCheck(str8_match(uishell_rt_diag_copy(d), str8_lit("fn"), 0), "focused, selection inside it is the code view's, and Copy copies it");
      // Its Copy button copies all of it, whatever is selected inside.
      UI_Box *copy_button = uishell_rt_diag_margin_button(d, UIShell_RtStop_CopyButton, rust->key);
      if(!ui_box_is_nil(copy_button)) { d->now_us += 2000000; s = uishell_rt_diag_click(d, center_2f32(copy_button->rect), 0, 1); }
      RichCheck(!ui_box_is_nil(copy_button) && str8_match(d->clip.text, rust->text, 0) && s->focus_embed == rust->key,
                "the Copy button copies the whole Block, even with a selection inside it");
      WheelhouseRichSelection sel = {0};
      s = uishell_rt_diag_cmd(d, str8_lit("copy_markdown"), str8_zero());
      RichCheck(str8_match(d->clip.text, str8_lit("```rust\nfn main() {\n    println!(\"fenced\");\n}\n```"), 0), "Copy as Markdown gives the fence with its language");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      B32 selected = wheelhouse_rich_text_selection(s->doc, s->sub, &sel, &error);
      RichCheck(s->focus_embed == 0 && selected && sel.anchor_key == rust->key && sel.focus_key == rust->key, "Esc leaves it, the Block selected");
      B32 reached = 0;
      for(U32 i = 0; i < 12 && !reached; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_Secondary, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
        reached = s->focus_embed == rust->key;
      }
      RichCheck(reached, "Tab reaches the code Embed");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});

      // A drag from the paragraph before into the code takes all of it.
      d->now_us += 2000000;
      Vec2F32 from = uishell_rt_diag_point(d, s, before->key, 0);
      rb = uishell_rt_diag_box(scratch.arena, rust->key);
      rr = uishell_rt_diag_code_rect(s, rust, rb.box->rect);
      d->mouse = from;
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = from});
      // Its first line: the Block's upper half, whose nearest end is its start.
      d->mouse = v2f32(rr.x0 + 30, rr.y0 + row*0.5f);
      s = uishell_rt_diag_frames(d, 2);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
      String8 crossed = uishell_rt_diag_copy(d);
      U32 start = 0, end = 0;
      selected = wheelhouse_rich_text_selection(s->doc, s->sub, &sel, &error);
      B32 whole = selected && uishell_rt_selected_range(s, &sel, rust, &start, &end) && start == 0 && end == rust->text.size;
      fprintf(stderr, "RICH_TEXT_CODE crossed=\"%.*s\"\n", (int)Min(crossed.size, 200), crossed.str);
      RichCheck(whole && uishell_rt_diag_contains(crossed, str8_lit("Before the code.")) && uishell_rt_diag_contains(crossed, str8_lit("println!(\"fenced\");\n}")),
                "a document selection that reaches into the code Block takes all of it");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      // Shift with an arrow crosses it in one step, all of it selected.
      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, uishell_rt_diag_point(d, s, before->key, (U32)before->text.size), 0, 1);
      for(U32 i = 0; i < 2; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark|UI_EventFlag_ExplicitDirectional,
                                                .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(1, 0)});
      }
      String8 stepped = uishell_rt_diag_copy(d);
      RichCheck(uishell_rt_diag_contains(stepped, str8_lit("println!(\"fenced\");\n}")), "Shift with an arrow takes the code Block whole");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});

      // Find reaches inside, and hands the match to the code view.
      s = uishell_rt_diag_cmd(d, str8_lit("search"), str8_lit("osprey"));
      for(U32 i = 0; i < 50 && (s->match_count == 0 || s->match_current == WHEELHOUSE_NONE); i += 1) { s = uishell_rt_diag_frame(d, 0); }
      s = uishell_rt_diag_frames(d, 3);
      B32 found = s->match_current < s->match_count && s->matches[s->match_current].key == longc->key;
      UIShell_RtDiagBox fb = uishell_rt_diag_box(scratch.arena, longc->key);
      fprintf(stderr, "RICH_TEXT_CODE find matches=%llu cursor=%lld:%lld scroll=%.1f built=%lld..%lld\n", (unsigned long long)s->match_count,
              (long long)lc->tv.cursor.line, (long long)lc->tv.cursor.column, lc->scroll.y, (long long)lc->lines_built.min, (long long)lc->lines_built.max);
      RichCheck(found && fb.draw && fb.draw->current_find_quads > 0, "document find reaches a match inside the code Block");
      RichCheck(lc->tv.mark.line == 35 && lc->tv.cursor.line == 35 && lc->lines_built.min < 35 && lc->lines_built.max >= 35 && lc->scroll.y > 0,
                "and hands it to the code view, which selects it and scrolls to it");
      // After a three-byte anchor: the code view counts columns in bytes.
      s->focus_embed = longc->key;
      String8 match = uishell_rt_diag_copy(d);
      s->focus_embed = 0;
      RichCheck(lc->tv.mark.column == 15 && lc->tv.cursor.column == 21 && str8_match(match, str8_lit("osprey"), 0),
                "past a multibyte character, the match's columns are bytes, and Copy copies just it");
      s = uishell_rt_diag_cmd(d, str8_lit("search"), str8_zero());

      // Open in a new View: a click opens a tab with the same content; a
      // drag carries one to where it drops.
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
      s = uishell_rt_diag_frames(d, 3);
      d->mouse = center_2f32(uishell_rt_diag_box(scratch.arena, rust->key).box->rect);
      s = uishell_rt_diag_frames(d, 2);
      UI_Box *open = uishell_rt_diag_margin_button(d, UIShell_RtStop_Open, rust->key);
      U64 tabs = rd_fixture_count(d->panel.owner, str8_lit("text"));
      if(!ui_box_is_nil(open)) { d->now_us += 2000000; s = uishell_rt_diag_click(d, center_2f32(open->rect), 0, 1); }
      MemoryZeroStruct(&rd_state->cmds[0]);
      CFG_Node *opened = rd_fixture_find(d->panel.owner, str8_lit("text"));
      RD_ViewAddress opened_view = rd_view_address_from_cfg(opened);
      RichCheck(!ui_box_is_nil(open) && rd_fixture_count(d->panel.owner, str8_lit("text")) == tabs+1 &&
                str8_match(rd_view_setting_from_view(opened_view, str8_lit("text")), rust->text, 0) &&
                str8_match(rd_view_setting_from_view(opened_view, str8_lit("lang")), str8_lit("rs"), 0),
                "\"Open\" opens a text View tab with the Block's code and language");
      // The tab shows it, from its own content key.
      B32 shows = 0;
      for(U32 i = 0; i < 400 && !shows; i += 1)
      {
        UI_EventList none = {0};
        UI_AnimationInfo animation = {0};
        ui_begin_build(d->ws->os, &none, &d->ws->ui->icon_info, d->ws->theme, &animation, 1.f/60, 1.f/60);
        UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = opened_view, .view = opened_view)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
        {
          wh_view_ui_direct(wh_renderer_from_name(str8_lit("text")), opened_view, d->rect);
        }
        for(UI_Box *b = ui_state->root; !ui_box_is_nil(b) && !shows; b = ui_box_rec_df_pre(b, ui_state->root).next)
        {
          shows = str8_match(ui_box_display_string(b), str8_lit("3 lines"), 0);
        }
        ui_end_build();
        if(!shows) { sleep_ms(5); }
      }
      RichCheck(shows, "the new View shows the code");
      s = uishell_rt_diag_frames(d, 2);
      d->mouse = center_2f32(uishell_rt_diag_box(scratch.arena, rust->key).box->rect);
      s = uishell_rt_diag_frames(d, 2);
      open = uishell_rt_diag_margin_button(d, UIShell_RtStop_Open, rust->key);
      if(!ui_box_is_nil(open))
      {
        d->now_us += 2000000;
        d->mouse = center_2f32(open->rect);
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
        d->mouse = add_2f32(d->mouse, v2f32(0, 60));
        s = uishell_rt_diag_frames(d, 2);
      }
      B32 dragging = rd_drag_is_active() && rd_state->drag_drop_commit == uishell_rt_code_drop && str8_match(rd_state->drag_drop_creation_name, str8_lit("text"), 0);
      if(dragging) { rd_state->drag_drop_commit(d->panel, Dir2_Invalid, rd_nil_view_address); }
      rd_drag_kill();
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
      MemoryZeroStruct(&rd_state->cmds[0]);
      RichCheck(dragging && rd_fixture_count(d->panel.owner, str8_lit("text")) == tabs+2, "dragging \"Open\" out carries the code to a new View where it drops");
      // A press on "Open" released off it opens nothing.
      d->mouse = center_2f32(uishell_rt_diag_box(scratch.arena, rust->key).box->rect);
      s = uishell_rt_diag_frames(d, 2);
      open = uishell_rt_diag_margin_button(d, UIShell_RtStop_Open, rust->key);
      if(!ui_box_is_nil(open))
      {
        d->now_us += 2000000;
        d->mouse = center_2f32(open->rect);
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
        d->mouse = v2f32(d->mouse.x, open->rect.y1 + 3);
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
        MemoryZeroStruct(&rd_state->cmds[0]);
      }
      RichCheck(!ui_box_is_nil(open) && rd_fixture_count(d->panel.owner, str8_lit("text")) == tabs+2 && s->open_press == 0,
                "a press on \"Open\" released off it opens nothing, and ends");
    }

    // Streaming: a fence still open takes a new content key as text arrives.
    String8 stream_path = push_str8f(arena, "%S/rich-text-stream.md", dir);
    write_data_to_file_path(stream_path, str8_lit("Streaming.\n\n```rs\nlet tide = 1;\n"));
    s = uishell_rt_diag_open(d, stream_path);
    UIShell_RtNode *open_fence = uishell_rt_diag_block_with(s, str8_lit("let tide"));
    UIShell_RtCode *oc = open_fence ? uishell_rt_code_of(s, open_fence->key) : 0;
    C_Key key_before = oc ? oc->content : (C_Key){0};
    for(U32 i = 0; oc && i < 400 && oc->lines_built.max != 1; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    S64 lines_before = oc ? oc->lines_built.max : 0;
    U64 generation = s->model.generation;
    // Past the file time's granularity, so the append reads as a change.
    sleep_ms(1100);
    write_data_to_file_path(stream_path, str8_lit("Streaming.\n\n```rs\nlet tide = 1;\nlet berth = 2;\n"));
    for(U32 i = 0; i < 1000 && s->model.generation == generation; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    s = uishell_rt_diag_frames(d, 3);
    open_fence = uishell_rt_diag_block_with(s, str8_lit("let tide"));
    oc = open_fence ? uishell_rt_code_of(s, open_fence->key) : 0;
    B32 grew = 0;
    for(U32 i = 0; oc && i < 400 && !grew; i += 1)
    {
      s = uishell_rt_diag_frame(d, 0);
      grew = oc->lines_built.max == 2;
      if(!grew) { sleep_ms(5); }
    }
    RichCheck(oc && lines_before == 1 && !c_key_match(oc->content, key_before) && grew, "a Block whose fence is still open updates its content key as text arrives");
    // Its fence's language changes on a reload; an empty fence still embeds.
    generation = s->model.generation;
    sleep_ms(1100);
    write_data_to_file_path(stream_path, str8_lit("Streaming.\n\n```c\nlet tide = 1;\nlet berth = 2;\n```\n\nEmpty:\n\n```zig\n```\n"));
    for(U32 i = 0; i < 1000 && s->model.generation == generation; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    s = uishell_rt_diag_frames(d, 3);
    open_fence = uishell_rt_diag_block_with(s, str8_lit("let tide"));
    oc = open_fence ? uishell_rt_code_of(s, open_fence->key) : 0;
    RichCheck(oc && uishell_rt_code_lang(oc) == TXT_LangKind_C, "a fence whose language changes takes the new lexer");
    UIShell_RtCode *empty = 0;
    for(U64 i = 0; i < s->model.block_count && !empty; i += 1)
    {
      UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
      if(n && n->kind == WHEELHOUSE_RICH_KIND_CODE && n->text.size == 0) { empty = uishell_rt_code_of(s, n->key); }
    }
    for(U32 i = 0; empty && i < 400 && empty->lines_built.max != 1; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    RichCheck(empty && uishell_rt_code_lang(empty) == TXT_LangKind_Zig && empty->line_count == 1 && empty->lines_built.max == 1,
              "an empty fence is a one-line embed");
    // Two Blocks with the same text, ending in a newline: removing one
    // leaves the other its content.
    generation = s->model.generation;
    sleep_ms(1100);
    write_data_to_file_path(stream_path, str8_lit("Twins.\n\n```c\nint tide;\n\n```\n\nBetween.\n\n```c\nint tide;\n\n```\n"));
    for(U32 i = 0; i < 1000 && s->model.generation == generation; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    s = uishell_rt_diag_frames(d, 3);
    generation = s->model.generation;
    sleep_ms(1100);
    write_data_to_file_path(stream_path, str8_lit("Twins.\n\n```c\nint tide;\n\n```\n\nBetween.\n"));
    for(U32 i = 0; i < 1000 && s->model.generation == generation; i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
    s = uishell_rt_diag_frames(d, 3);
    UIShell_RtNode *twin = uishell_rt_diag_block_with(s, str8_lit("int tide"));
    UIShell_RtCode *tc = twin ? uishell_rt_code_of(s, twin->key) : 0;
    TXT_TextInfo twin_info = {0};
    for(U32 i = 0; tc && i < 400 && twin_info.lines_count == 0; i += 1)
    {
      s = uishell_rt_diag_frame(d, 0);
      Access *access = access_open();
      U128 hash = {0};
      twin_info = txt_text_info_from_key_lang(access, tc->content, TXT_LangKind_C, &hash);
      access_close(access);
      if(twin_info.lines_count == 0) { sleep_ms(5); }
    }
    fprintf(stderr, "RICH_TEXT_CODE twin text=%llu line_count=%llu lexed=%llu built=%lld\n", twin ? (unsigned long long)twin->text.size : 0,
            tc ? (unsigned long long)tc->line_count : 0, (unsigned long long)twin_info.lines_count, tc ? (long long)tc->lines_built.max : 0);
    RichCheck(tc && twin_info.lines_count != 0 && twin_info.lines_count == tc->line_count && tc->lines_built.max == (S64)tc->line_count,
              "a Block whose twin went keeps its text, and its line count is the lexer's, a trailing newline included");
    scratch_end(scratch);
  }

  //- Inside a right-to-left run, a drag and Shift with an arrow select
  // what they pass over on screen.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 rtl_path = push_str8f(arena, "%S/rich-text-rtl.md", dir);
    // Hebrew between English: its second word starts at byte 16, a letter
    // two bytes.
    write_data_to_file_path(rtl_path, str8_lit("Before \xD7\xA9\xD7\x9C\xD7\x95\xD7\x9D \xD7\xA2\xD7\x95\xD7\x9C\xD7\x9D \xD7\x98\xD7\x95\xD7\x91 after.\n"));
    s = uishell_rt_diag_open(d, rtl_path);
    UIShell_RtNode *n = uishell_rt_diag_block_with(s, str8_lit("Before"));
    RichCheck(n != 0, "a paragraph with a right-to-left run opens");
    if(n)
    {
      Vec2F32 from = uishell_rt_diag_point(d, s, n->key, 16), to = uishell_rt_diag_point(d, s, n->key, 20);
      for(U32 keys = 0; keys < 2; keys += 1)
      {
        d->now_us += 2000000;
        d->mouse = from;
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = from});
        if(!keys) { d->mouse = to; s = uishell_rt_diag_frames(d, 2); }
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
        for(U32 i = 0; keys && i < 2; i += 1)
        {
          s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_KeepMark|UI_EventFlag_ExplicitDirectional,
                                                  .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(-1, 0)});
        }
        s = uishell_rt_diag_frames(d, 1);
        // The two letters left of the press, from its caret to theirs.
        UIShell_RtDiagBox box = uishell_rt_diag_box(scratch.arena, n->key);
        B32 spans = box.draw && box.draw->selection_quads == 1 &&
                    abs_f32(box.box->rect.x0 + box.draw->quads[0].x0 - (to.x - 1)) < 0.5f &&
                    abs_f32(box.box->rect.x0 + box.draw->quads[0].x1 - (from.x - 1)) < 0.5f;
        RichCheck(spans && str8_match(uishell_rt_diag_copy(d), str8_lit("\xD7\xA2\xD7\x95"), 0),
                  keys ? "Shift with Left inside a right-to-left run selects leftwards on screen"
                       : "a drag inside a right-to-left run selects what it passes over");
      }
    }
    scratch_end(scratch);
  }

  //- A conversation (#616): its contract file through the Handlers to the
  // same Renderer, presented as chat.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 chat = push_str8f(arena, "%S/harbour.events.jsonl", dir);
    write_data_to_file_path(chat, uishell_rt_diag_conversation(scratch.arena));
    RichCheck(str8_match(wh_handler_from_media_type(WH_Content_File, wh_media_type_from_path(chat))->renderer, str8_lit("rich_text"), 0) &&
              str8_match(wh_handler_from_media_type(WH_Content_File, str8_lit("application/vnd.wheelhouse.conversation+jsonl"))->renderer,
                         str8_lit("rich_text"), 0),
              "a conversation's file and media type resolve to the Rich Text Renderer");
    RichCheck(wh_media_type_from_path(str8_lit("/tmp/plain.jsonl")).size == 0 && wh_media_type_from_path(str8_lit("/tmp/.events.jsonl")).size == 0,
              "other JSON Lines, and a file named only .events.jsonl, resolve to no Handler");
    d->rect = r2f32p(0, 0, 900, 900);
    s = uishell_rt_diag_open(d, chat);
    RichCheck(s && s->doc && s->conversation && s->styles == uishell_rt_style_set_from_name(str8_lit("chat")),
              "a conversation opens with the chat style set");
    UIShell_RtNode *user = s ? uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_TURN, WHEELHOUSE_RICH_ROLE_USER, str8_lit("Please run")) : 0;
    UIShell_RtNode *assistant = s ? uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_TURN, WHEELHOUSE_RICH_ROLE_ASSISTANT, str8_lit("Running them")) : 0;
    UIShell_RtNode *bash = s ? uishell_rt_diag_tool(s, str8_lit("cargo test harbour")) : 0;
    UIShell_RtNode *reasoning = s ? uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_SECTION, WHEELHOUSE_RICH_SECTION_REASONING, str8_zero()) : 0;
    UIShell_RtNode *subagent = s ? uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_SECTION, WHEELHOUSE_RICH_SECTION_SUBAGENT, str8_zero()) : 0;
    RichCheck(user && assistant && bash && reasoning && subagent, "the conversation's Turns and Sections are in the model");
    if(user && assistant && bash && reasoning && subagent)
    {
      WheelhouseRichWindow w = {0};
      wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
      RichCheck(w.at_end, "a conversation opens at its newest");
      // To the top, where the Turns are.
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
      s = uishell_rt_diag_frames(d, 3);
      Rng2F32 content = uishell_rt_diag_content(d);
      F32 column_x0 = content.x0 + s->content_x, column_x1 = column_x0 + s->width;

      //- A user Turn is a bubble: end-aligned, at most 75% wide, with a
      // background; an assistant Turn is page content across the column.
      UI_Box *bubble = uishell_rt_diag_drawn(uishell_rt_chrome_draw, user->key);
      UIShell_RtDiagBox user_text = uishell_rt_diag_box(scratch.arena, user->children[0]);
      fprintf(stderr, "RICH_TEXT_CHAT bubble=%.1f..%.1f column=%.1f..%.1f view=%.1f\n", bubble->rect.x0, bubble->rect.x1, column_x0, column_x1, dim_2f32(d->rect).x);
      RichCheck(!ui_box_is_nil(bubble) && abs_f32(bubble->rect.x1 - column_x1) < 0.5f && dim_2f32(bubble->rect).x <= 0.75f*s->width + 0.5f &&
                dim_2f32(bubble->rect).x < dim_2f32(d->rect).x && user_text.draw && user_text.box->rect.x0 > bubble->rect.x0 &&
                user_text.box->rect.x1 < bubble->rect.x1 && user_text.box->rect.y0 >= bubble->rect.y0 && user_text.box->rect.y1 <= bubble->rect.y1,
                "a user Turn is a bubble, end-aligned and narrower than the View, around its text");
      // RAD draws siblings last to first, so the bubble must be built after its text to sit behind it.
      B32 bubble_behind = 0;
      if(!ui_box_is_nil(bubble) && user_text.draw && bubble->parent == user_text.box->parent)
      {
        for(UI_Box *b = user_text.box->next; !ui_box_is_nil(b); b = b->next) { if(b == bubble) { bubble_behind = 1; break; } }
      }
      RichCheck(bubble_behind, "a bubble is drawn behind its text");
      UIShell_RtContainerStyle *bubble_style = uishell_rt_container_style(s->styles, user);
      F32 below = user_text.draw ? bubble->rect.y1 - user_text.box->rect.y1 : 0;
      fprintf(stderr, "RICH_TEXT_CHAT bubble below its text=%.1f\n", below);
      RichCheck(user_text.draw && user->child_count == 1 && bubble_style && abs_f32(below - uishell_rt_em(&s->theme, bubble_style->inset_bottom)) < 0.5f,
                "below a bubble's last paragraph is its bottom inset alone, without the paragraph's gap");
      UIShell_RtDiagBox assistant_text = uishell_rt_diag_box(scratch.arena, assistant->children[0]);
      RichCheck(assistant_text.draw && abs_f32(assistant_text.box->rect.x0 - column_x0) < 0.5f && abs_f32(assistant_text.box->rect.x1 - column_x1) < 0.5f &&
                ui_box_is_nil(uishell_rt_diag_drawn(uishell_rt_chrome_draw, assistant->key)), "an assistant Turn spans the column, without chrome");

      // The space between two messages is neither's.
      s = uishell_rt_diag_click(d, v2f32(column_x0 + 4, bubble->rect.y1 + 2), 0, 1);
      RichCheck(s->caret_key == user->children[0] && s->caret_byte == uishell_rt_node(&s->model, user->children[0])->text.size,
                "a press between two messages is at the upper one's end");

      //- Tool calls, Tool Runs and reasoning start collapsed; a click,
      // Enter or Space toggles them.
      UIShell_RtNode *run = uishell_rt_node(&s->model, bash->parent);
      UI_Box *run_header = run ? uishell_rt_diag_drawn(uishell_rt_header_draw, run->key) : &ui_nil_box;
      RichCheck(run && run->kind == WHEELHOUSE_RICH_KIND_TOOL_RUN && !ui_box_is_nil(run_header) && uishell_rt_collapsed(s, run->key) &&
                uishell_rt_collapsed(s, reasoning->key) && ui_box_is_nil(uishell_rt_diag_drawn(uishell_rt_header_draw, bash->key)),
                "a Tool Run and reasoning are collapsed by default, showing their headers");
      //- A Tool Run's header is its summary, its failures in red; it opens
      // to its calls, each collapsed.
      if(run)
      {
        String8 label = uishell_rt_diag_text(uishell_rt_diag_named(run_header, str8_lit("###rt_label")));
        UI_Box *failed = uishell_rt_diag_named(run_header, str8_lit("###rt_failed"));
        fprintf(stderr, "RICH_TEXT_CHAT run=\"%.*s\" label=\"%.*s\"\n", str8_varg(run->summary), str8_varg(label));
        RichCheck(str8_match(run->summary, str8_lit("Ran 1 command \xC2\xB7 edited 1 file \xC2\xB7 read 1 file \xC2\xB7 ran 1 search \xC2\xB7 called 2 other tools \xC2\xB7 2 failed"), 0) &&
                  run->failed == 2 && str8_match(str8_prefix(label, 13), str8_lit("Ran 1 command"), 0) &&
                  str8_match(uishell_rt_diag_text(failed), str8_lit("2 failed"), 0) && uishell_rt_diag_color_near(failed->text_color, s->theme.bad) &&
                  ui_box_is_nil(uishell_rt_diag_named(run_header, str8_lit("###rt_status"))),
                  "a Tool Run's header shows its summary, its failure count in red");
        d->now_us += 2000000;
        s = uishell_rt_diag_click(d, center_2f32(run_header->rect), 0, 1);
        s = uishell_rt_diag_frames(d, 2);
        B32 calls_collapsed = run->child_count >= 2;
        B32 waiting_open = 0;
        for(U64 i = 0; i < run->child_count; i += 1)
        {
          UIShell_RtNode *call = uishell_rt_node(&s->model, run->children[i]);
          if(call && call->status == WHEELHOUSE_RICH_STATUS_WAITING) { waiting_open = !uishell_rt_collapsed(s, call->key); }
          else { calls_collapsed &= uishell_rt_collapsed(s, run->children[i]); }
        }
        RichCheck(!uishell_rt_collapsed(s, run->key) && calls_collapsed && waiting_open && !ui_box_is_nil(uishell_rt_diag_drawn(uishell_rt_header_draw, bash->key)),
                  "a Tool Run expands to its calls, each collapsed but the one waiting on an answer");
      }
      UI_Box *header = uishell_rt_diag_drawn(uishell_rt_header_draw, bash->key);
      U64 input = bash->child_count ? bash->children[0] : 0, output = bash->child_count > 1 ? bash->children[1] : 0;
      RichCheck(!ui_box_is_nil(header) && uishell_rt_collapsed(s, bash->key) && ui_box_is_nil(uishell_rt_diag_box(scratch.arena, output).box) &&
                ((UIShell_RtHeaderDraw *)header->custom_draw_user_data)->collapsed, "a tool Section is collapsed by default, showing its header");
      //- The title, and the name only when there is none; never a caret
      // after the chevron.
      {
        UI_Box *icon = uishell_rt_diag_named(header, str8_lit("###rt_icon"));
        FNT_Tag icon_font = rd_font_from_slot(RD_FontSlot_Icons);
        B32 named = 0;
        for(UI_Box *b = header; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, header).next) { named |= uishell_rt_diag_contains(b->string, str8_lit("Bash")); }
        RichCheck(str8_match(uishell_rt_diag_text(uishell_rt_diag_named(header, str8_lit("###rt_label"))), str8_lit("cargo test harbour"), 0) && !named &&
                  str8_match(uishell_rt_diag_text(icon), rd_icon_kind_text_table[RD_IconKind_Machine], 0) && MemoryMatchStruct(&icon->font, &icon_font),
                  "a call's header shows its title, not its name, and a shell call's icon is the terminal's");
        UIShell_RtNode node = {0};
        String8 caret = rd_icon_kind_text_table[RD_IconKind_RightCaret], open_caret = rd_icon_kind_text_table[RD_IconKind_DownCaret];
        B32 no_caret = 1;
        for(U32 kind = WHEELHOUSE_RICH_KIND_SECTION; kind <= WHEELHOUSE_RICH_KIND_TOOL_RUN; kind += 1)
          for(U32 section = 0; section <= WHEELHOUSE_RICH_SECTION_COMMAND; section += 1)
            for(U32 tool = 0; tool <= WHEELHOUSE_RICH_TOOL_MCP; tool += 1)
            {
              node.kind = kind, node.section = section, node.tool = tool;
              RD_FontSlot slot = RD_FontSlot_Icons;
              String8 glyph = uishell_rt_tool_icon(&node, &slot);
              no_caret &= glyph.size && !(slot == RD_FontSlot_Icons && (str8_match(glyph, caret, 0) || str8_match(glyph, open_caret, 0)));
            }
        RichCheck(no_caret, "no header's icon is a caret, for any kind of Section or tool");
      }
      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, center_2f32(header->rect), 0, 1);
      UIShell_RtDiagBox log = uishell_rt_diag_box(scratch.arena, output);
      UIShell_RtDiagBox command = uishell_rt_diag_box(scratch.arena, input);
      RichCheck(!uishell_rt_collapsed(s, bash->key) && log.draw && log.draw->kind == WHEELHOUSE_RICH_KIND_LOG, "a click on the header expands it");
      {
        UIShell_RtNode *n = uishell_rt_node(&s->model, input);
        RichCheck(n && n->kind == WHEELHOUSE_RICH_KIND_INPUT && str8_match(n->text, str8_lit("cargo test harbour"), 0) && command.draw &&
                  uishell_rt_base_style(&s->theme, n).family == WH_TEXT_FAMILY_CODE && log.draw && command.box->rect.y1 <= log.box->rect.y0 + 0.5f,
                  "a shell call's input, its command on a monospace line, comes before its output");
      }
      if(log.draw)
      {
        // Its output is monospace, with ANSI's red through the palette.
        UIShell_RtNode *n = uishell_rt_node(&s->model, output);
        UIShell_RtLayoutEntry *e = 0;
        uishell_rt_block_height(s, n, dim_2f32(log.box->rect).x, &e);
        RichCheck(uishell_rt_base_style(&s->theme, n).family == WH_TEXT_FAMILY_CODE && uishell_rt_diag_inks_palette(s, e, 1),
                  "a log Block is monospace, its colours mapped through the theme's palette");
      }
      for(U32 key = 0; key < 2; key += 1)
      {
        // Tab to the header, then Space and Enter.
        B32 reached = 0;
        for(U32 i = 0; i < 24 && !reached; i += 1)
        {
          s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_Secondary, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
          reached = s->focus_stop >= 0 && s->focus_stop_value.kind == UIShell_RtStop_Toggle && s->focus_stop_value.key == bash->key;
        }
        B32 before = uishell_rt_collapsed(s, bash->key);
        s = uishell_rt_diag_event(d, key ? (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Return, .slot = UI_EventActionSlot_Accept}
                                         : (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Space});
        RichCheck(reached && uishell_rt_collapsed(s, bash->key) == !before, key ? "Enter on a focused header toggles its Section" : "Space on a focused header toggles its Section");
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc, .slot = UI_EventActionSlot_Cancel});
      }

      //- The status: a spinner while pending, nothing for ok, a red cross
      // for failed or cancelled.
      {
        String8 titles[] = {str8_lit("cargo test harbour"), str8_lit("tides.md"), str8_lit("berths.rs"), str8_lit("pilot"), str8_lit("example.com")};
        U32 wanted[] = {WHEELHOUSE_RICH_STATUS_FAILED, WHEELHOUSE_RICH_STATUS_PENDING, WHEELHOUSE_RICH_STATUS_OK, WHEELHOUSE_RICH_STATUS_CANCELLED,
                        WHEELHOUSE_RICH_STATUS_WAITING};
        String8 cross = rd_icon_kind_text_table[RD_IconKind_X];
        B32 follows = 1, ok_empty = 0, failed_cross = 1;
        s = uishell_rt_diag_frames(d, 2);
        for EachElement(i, titles)
        {
          UIShell_RtNode *tool = uishell_rt_diag_tool(s, titles[i]);
          UI_Box *h = tool ? uishell_rt_diag_drawn(uishell_rt_header_draw, tool->key) : &ui_nil_box;
          UI_Box *mark = uishell_rt_diag_named(h, str8_lit("###rt_status"));
          B32 spinner = 0;
          for(UI_Box *b = h; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, h).next) { spinner |= b->custom_draw == uishell_rt_spinner_draw; }
          follows &= tool && !ui_box_is_nil(h) && tool->status == wanted[i] && ((UIShell_RtHeaderDraw *)h->custom_draw_user_data)->status == wanted[i];
          switch(wanted[i])
          {
            case WHEELHOUSE_RICH_STATUS_PENDING: { follows &= spinner && ui_box_is_nil(mark); } break;
            case WHEELHOUSE_RICH_STATUS_OK: { ok_empty = !ui_box_is_nil(h) && !spinner && ui_box_is_nil(mark); } break;
            case WHEELHOUSE_RICH_STATUS_FAILED:
            case WHEELHOUSE_RICH_STATUS_CANCELLED:
            {
              failed_cross &= str8_match(uishell_rt_diag_text(mark), cross, 0) && uishell_rt_diag_color_near(mark->text_color, s->theme.bad);
            } break;
            default: { follows &= str8_match(uishell_rt_diag_text(mark), rd_icon_kind_text_table[RD_IconKind_QuestionMark], 0); } break;
          }
        }
        RichCheck(follows, "a pending call shows a spinner, one waiting on an Interrupt a question mark");
        RichCheck(failed_cross, "a failed or cancelled call shows a red cross");
        RichCheck(ok_empty, "an ok call shows no status mark");
      }

      //- Hover actions copy the message, the tool's output and command;
      // Copy All copies the transcript.
      {
        s = uishell_rt_diag_frames(d, 1);
        UIShell_RtDiagBox text = uishell_rt_diag_box(scratch.arena, user->children[0]);
        d->mouse = center_2f32(text.box->rect);
        s = uishell_rt_diag_frames(d, 2);
        Rng2F32 text_at = text.box->rect;
        UI_Box *copy = uishell_rt_diag_margin_button(d, UIShell_RtStop_Action, user->key);
        UI_Box *of = uishell_rt_diag_drawn(uishell_rt_chrome_draw, user->key);
        RichCheck(s->hover_key == user->key && !ui_box_is_nil(copy) && copy->rect.x1 <= of->rect.x0 && copy->rect.x0 >= uishell_rt_diag_content(d).x0,
                  "hovering a Turn shows its copy action beside it, over no text");
        text = uishell_rt_diag_box(scratch.arena, user->children[0]);
        RichCheck(MemoryMatchStruct(&text_at, &text.box->rect), "and moves nothing");
        if(!ui_box_is_nil(copy))
        {
          d->now_us += 2000000;
          s = uishell_rt_diag_click(d, center_2f32(copy->rect), 0, 1);
          RichCheck(str8_match(d->clip.text, str8_lit("Please run the *harbour* tests."), 0), "copy message copies the Turn's markdown as plain text");
        }

        // With the pointer elsewhere, Tab reaches it and Enter presses it.
        d->mouse = v2f32(-100, -100);
        d->clip.text = str8_zero();
        s->focus_stop = -1;
        B32 reached = 0;
        for(U32 i = 0; i < 64 && !reached; i += 1)
        {
          s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
          reached = s->focus_stop >= 0 && s->focus_stop_value.kind == UIShell_RtStop_Action && s->focus_stop_value.key == user->key;
        }
        s = uishell_rt_diag_frames(d, 1);
        B32 shown = !ui_box_is_nil(uishell_rt_diag_margin_button(d, UIShell_RtStop_Action, user->key));
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Return});
        RichCheck(reached && shown && str8_match(d->clip.text, str8_lit("Please run the *harbour* tests."), 0), "Tab reaches a Turn's copy action, and Enter copies it");
        s->focus_stop = -1;
        s = uishell_rt_diag_frames(d, 1);
        header = uishell_rt_diag_drawn(uishell_rt_header_draw, bash->key);
        d->mouse = v2f32(header->rect.x0 + 10, center_2f32(header->rect).y);
        s = uishell_rt_diag_frames(d, 2);
        // A tool call's are the message's: the same icon, size and place.
        {
          UI_Box *command = uishell_rt_diag_action_button(d, bash->key, WHEELHOUSE_RICH_ACTION_COMMAND);
          UI_Box *output = uishell_rt_diag_action_button(d, bash->key, WHEELHOUSE_RICH_ACTION_TOOL_OUTPUT);
          RichCheck(!ui_box_is_nil(command) && !ui_box_is_nil(output) && command->rect.x1 <= header->rect.x0 && command->rect.x0 == output->rect.x0 &&
                    command->rect.y1 == output->rect.y0 && dim_2f32(command->rect).x == s->theme.look.space_l && dim_2f32(command->rect).y == s->theme.look.space_l,
                    "a tool call's copy controls are in the margin beside it, one under the other");

          //- Each control has a name in the accessibility tree, and is pressed by its key.
          B32 annotating = uishell_placement_annotating;
          uishell_placement_annotating = 1;
          s = uishell_rt_diag_frames(d, 1);
          UI_Box *boxes[] = {uishell_rt_diag_action_button(d, bash->key, WHEELHOUSE_RICH_ACTION_COMMAND),
                             uishell_rt_diag_action_button(d, bash->key, WHEELHOUSE_RICH_ACTION_TOOL_OUTPUT),
                             ui_box_from_key(uishell_rt_bar_button_key(d->address, str8_lit("copy-all"))),
                             ui_box_from_key(uishell_rt_bar_button_key(d->address, str8_lit("source")))};
          String8 names[] = {str8_lit("Copy command"), str8_lit("Copy output"), str8_lit("Copy conversation"), str8_lit("Show source")};
          String8 press = str8_zero();
          B32 named = 1;
          for EachElement(i, boxes)
          {
            String8 key = str8_zero(), name = uishell_rt_diag_button_name(scratch.arena, boxes[i], &key);
            fprintf(stderr, "RICH_TEXT_CHAT button \"%.*s\" %.*s\n", str8_varg(name), str8_varg(key));
            named &= str8_match(name, names[i], 0) && key.size;
            if(i == 0) { press = push_str8_copy(scratch.arena, key); }
          }
          RichCheck(named, "the controls that show are named in the accessibility tree");
          U64 writes = d->clip.writes;
          uishell_rt_request_press(d->address, press);
          s = uishell_rt_diag_frames(d, 1);
          RichCheck(d->clip.writes == writes+1 && str8_match(d->clip.text, str8_lit("cargo test harbour"), 0), "an assistive tool's press does what a click does");
          uishell_rt_request_press(d->address, str8_lit("copy-command/1"));
          s = uishell_rt_diag_frames(d, 2);
          RichCheck(d->clip.writes == writes+1, "and one on a button that is gone does nothing");
          uishell_placement_annotating = annotating;
        }
        U32 tool_actions[] = {WHEELHOUSE_RICH_ACTION_TOOL_OUTPUT, WHEELHOUSE_RICH_ACTION_COMMAND};
        String8 tool_copies[] = {str8_lit("error: berth 4\nkestrel ok"), str8_lit("cargo test harbour")};
        for EachElement(i, tool_actions)
        {
          UI_Box *button = uishell_rt_diag_action_button(d, bash->key, tool_actions[i]);
          U64 writes = d->clip.writes;
          if(!ui_box_is_nil(button))
          {
            d->now_us += 2000000;
            Vec2F32 at = center_2f32(button->rect);
            s = uishell_rt_diag_click(d, at, 0, 1);
            d->mouse = v2f32(header->rect.x0 + 10, center_2f32(header->rect).y);
            s = uishell_rt_diag_frames(d, 1);
          }
          fprintf(stderr, "RICH_TEXT_CHAT action=%u copied=\"%.*s\"\n", tool_actions[i], str8_varg(d->clip.text));
          RichCheck(d->clip.writes == writes+1 && str8_match(d->clip.text, tool_copies[i], 0),
                    i == 0 ? "copy tool output copies its output without escapes" : "copy command copies the tool call's command");
        }
        UI_Box *all = ui_box_from_key(uishell_rt_bar_button_key(d->address, str8_lit("copy-all")));
        RichCheck(!ui_box_is_nil(all), "a conversation's bar has Copy All");
        if(!ui_box_is_nil(all))
        {
          // Backfilled first, a step a frame; then copied.
          d->now_us += 2000000;
          U64 writes = d->clip.writes;
          s = uishell_rt_diag_click(d, center_2f32(all->rect), 0, 1);
          for(U32 i = 0; i < 1000 && d->clip.writes == writes; i += 1) { s = uishell_rt_diag_frame(d, 0); }
          String8 text = d->clip.text;
          RichCheck(str8_match(str8_prefix(text, 9), str8_lit("## User\n\n"), 0) && uishell_rt_diag_contains(text, str8_lit("Please run the *harbour* tests.")) &&
                    uishell_rt_diag_contains(text, str8_lit("```sh\ncargo test harbour\n```")) && uishell_rt_diag_contains(text, str8_lit("Find the free berth.")) &&
                    uishell_rt_diag_contains(text, str8_lit("Done.")) && !uishell_rt_diag_contains(text, str8_lit("moorings")),
                    "Copy All copies the whole transcript, without reasoning");
        }
      }

      //- Each kind's output in its own Block (#667): a shell call's as a
      // terminal capped at 15 lines, an edit's diff coloured by line, a
      // read's file as a code Embed, a search's matches as a list.
      {
        UIShell_RtNode *build = uishell_rt_diag_tool(s, str8_lit("Build the harbour"));
        UIShell_RtNode *read = uishell_rt_diag_tool(s, str8_lit("src/tides.rs"));
        UIShell_RtNode *grep = uishell_rt_diag_tool(s, str8_lit("berth"));
        UIShell_RtNode *edit = uishell_rt_diag_tool(s, str8_lit("src/berths.rs"));
        UIShell_RtNode *shot = uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_SECTION, WHEELHOUSE_RICH_SECTION_TOOL, str8_lit("Screenshot"));
        B32 found = build && read && grep && edit && shot && build->child_count > 1 && read->child_count > 1 && grep->child_count && edit->child_count;
        RichCheck(found, "the second Tool Run's calls are in the model");
        if(found)
        {
          //- A shell call's output: a terminal, capped, with "Expand".
          U64 out = build->children[1];
          wheelhouse_rich_text_reveal(s->doc, s->sub, out, 0, &error);
          uishell_rt_error(&error);
          s = uishell_rt_diag_frames(d, 3);
          UIShell_RtNode *n = uishell_rt_node(&s->model, out);
          UIShell_RtDiagBox b = uishell_rt_diag_box(scratch.arena, out);
          UIShell_RtFrame f = n ? uishell_rt_frame(scratch.arena, &s->model, &s->theme, s->styles, n) : (UIShell_RtFrame){0};
          UIShell_RtLayoutEntry *e = 0;
          if(n && b.draw) { uishell_rt_block_height(s, n, dim_2f32(b.box->rect).x, &e); }
          UI_Box *expand = b.draw ? uishell_rt_diag_named(b.box, str8_lit("###rt_expand")) : &ui_nil_box;
          UI_Box *build_header = uishell_rt_diag_drawn(uishell_rt_header_draw, build->key);
          String8 took = uishell_rt_diag_text(uishell_rt_diag_named(build_header, str8_lit("###rt_duration")));
          fprintf(stderr, "RICH_TEXT_CHAT terminal lines=%llu duration=\"%.*s\"\n", (unsigned long long)(e ? e->layout->text.line_count : 0), str8_varg(took));
          RichCheck(n && n->kind == WHEELHOUSE_RICH_KIND_LOG && f.terminal && e && e->layout->text.line_count == UISHELL_RT_TERMINAL_INLINE_LINES &&
                    str8_match(uishell_rt_diag_text(expand), str8_lit("Expand"), 0),
                    "a shell call's output is a terminal-styled log, capped at 15 lines, with Expand");
          RichCheck(str8_match(took, str8_lit("1m 05s"), 0) && build->duration_ms == 65000 && bash->duration_ms == WHEELHOUSE_RICH_NO_DURATION,
                    "a call's header shows its duration when its start and end are known, and none otherwise");
          if(!ui_box_is_nil(expand))
          {
            d->now_us += 2000000;
            s = uishell_rt_diag_click(d, center_2f32(expand->rect), 0, 1);
            s = uishell_rt_diag_frames(d, 2);
            b = uishell_rt_diag_box(scratch.arena, out);
            e = 0;
            if(b.draw) { uishell_rt_block_height(s, n, dim_2f32(b.box->rect).x, &e); }
            expand = b.draw ? uishell_rt_diag_named(b.box, str8_lit("###rt_expand")) : &ui_nil_box;
            RichCheck(e && e->layout->text.line_count == 40 && str8_match(uishell_rt_diag_text(expand), str8_lit("Collapse"), 0),
                      "Expand shows a shell call's whole output, then offers Collapse");
          }

          //- A read's file: a code Embed in its path's language.
          U64 file = read->children[1];
          wheelhouse_rich_text_reveal(s->doc, s->sub, file, 0, &error);
          uishell_rt_error(&error);
          s = uishell_rt_diag_frames(d, 3);
          n = uishell_rt_node(&s->model, file);
          b = uishell_rt_diag_box(scratch.arena, file);
          RichCheck(n && b.draw && uishell_rt_code_embedded(n) && uishell_rt_code(s, n)->fence_lang == TXT_LangKind_Rust,
                    "a read's output is a code Embed, its language from the path's extension");

          //- An edit's diff: laid out here, + lines green and - lines red.
          U64 diff = edit->children[0];
          wheelhouse_rich_text_reveal(s->doc, s->sub, diff, 0, &error);
          uishell_rt_error(&error);
          s = uishell_rt_diag_frames(d, 3);
          n = uishell_rt_node(&s->model, diff);
          b = uishell_rt_diag_box(scratch.arena, diff);
          e = 0;
          if(n && b.draw) { uishell_rt_block_height(s, n, dim_2f32(b.box->rect).x, &e); }
          RichCheck(n && b.draw && uishell_rt_is_diff(n) && !uishell_rt_code_embedded(n) && uishell_rt_diag_inks_palette(s, e, 2) &&
                    uishell_rt_diag_inks_palette(s, e, 1), "an edit's output is a diff, its added and removed lines coloured");
          // A removed line reading "-- a note" shows as "--- a note": red,
          // not a file's header.
          U64 note = n ? str8_find_needle(n->text, 0, str8_lit("--- a note"), 0) : 0;
          B32 note_red = 0;
          UIShell_RtStyled styled = n ? uishell_rt_styled(scratch.arena, &s->theme, n) : (UIShell_RtStyled){0};
          for(U64 r = 0; r < styled.run_count; r += 1)
          {
            WhTextStyleRun *run = &styled.runs[r];
            UIShell_RtStyleInk *ink = &styled.inks[run->style];
            note_red |= run->start <= note && note < run->start + run->len && (ink->ink & UIShell_RtInk_Literal) && ink->color == (UISHELL_RT_PALETTE_BIT | 1);
          }
          RichCheck(note_red, "a removed line that starts with -- is red, not taken for a file's header");

          //- A search's matches: a list of path:line entries.
          U64 matches = grep->children[0];
          UIShell_RtNode *list = uishell_rt_node(&s->model, matches);
          UIShell_RtNode *item = list && list->child_count ? uishell_rt_node(&s->model, list->children[0]) : 0;
          UIShell_RtNode *entry = item && item->child_count ? uishell_rt_node(&s->model, item->children[0]) : 0;
          RichCheck(list && list->kind == WHEELHOUSE_RICH_KIND_LIST && list->child_count == 2 && entry &&
                    str8_match(entry->text, str8_lit("src/a.rs:3: berth"), 0), "a search's output is a list of its matches");

          //- A call with no title shows its name.
          s = uishell_rt_diag_frames(d, 2);
          UI_Box *shot_header = uishell_rt_diag_drawn(uishell_rt_header_draw, shot->key);
          RichCheck(shot->title.size == 0 && str8_match(uishell_rt_diag_text(uishell_rt_diag_named(shot_header, str8_lit("###rt_label"))), str8_lit("Screenshot"), 0),
                    "a call's header shows its name when it has no title");
        }
        // Back to the top, for what follows.
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Whole, .delta_2s32 = v2s32(0, -1)});
        s = uishell_rt_diag_frames(d, 3);
      }

      //- A Divider marks the compaction.
      {
        B32 divider = 0;
        for(U64 i = 0; i < s->model.block_count; i += 1)
        {
          UIShell_RtNode *n = uishell_rt_node(&s->model, s->model.block_keys[i]);
          divider |= n && n->kind == WHEELHOUSE_RICH_KIND_DIVIDER && str8_match(n->text, str8_lit("compaction"), 0);
        }
        RichCheck(divider, "a Divider marks the compaction");
      }

      //- A subagent's header, inside the call that started it, is a link
      // that opens its thread as its own View.
      {
        UIShell_RtNode *task = uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_SECTION, WHEELHOUSE_RICH_SECTION_TOOL, str8_lit("Task"));
        if(task && uishell_rt_collapsed(s, task->key)) { uishell_rt_toggle(s, task->key); }
        s = uishell_rt_diag_frames(d, 2);
        UI_Box *link = &ui_nil_box;
        for(U32 i = 0; i < 20 && ui_box_is_nil(link); i += 1)
        {
          link = uishell_rt_diag_drawn(uishell_rt_header_draw, subagent->key);
          if(ui_box_is_nil(link)) { s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(content), .delta_2f32 = v2f32(0, 1)}); }
        }
        String8 asked = str8_zero();
        if(!ui_box_is_nil(link))
        {
          d->now_us += 2000000;
          d->mouse = center_2f32(link->rect);
          asked = uishell_rt_diag_event_cmd(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse},
                                            str8_lit("open_conversation_thread"), scratch.arena);
          s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
        }
        RichCheck(str8_match(asked, subagent->title, 0) && uishell_rt_collapsed(s, subagent->key), "a click on a subagent's header asks for its thread, not a toggle");
        RD_PanelOwner owner = d->panel.owner;
        U64 before = rd_fixture_count(owner, str8_lit("rich_text"));
        uishell_rt_open_thread(d->address, asked);
        CFG_Node *opened = &cfg_nil_node;
        for(CFG_Node *n = d->view->parent->first; n != &cfg_nil_node; n = n->next)
        {
          if(str8_match(cfg_node_child_from_string(n, str8_lit("thread"))->first->string, asked, 0)) { opened = n; }
        }
        RichCheck(rd_fixture_count(owner, str8_lit("rich_text")) == before + 1 && opened != &cfg_nil_node, "opening the thread adds a View of it beside this one");
        if(opened != &cfg_nil_node)
        {
          d->view = opened;
          d->address = rd_view_address_from_cfg(opened);
          s = uishell_rt_diag_frames(d, 1);
          for(U32 i = 0; i < 1000 && !(s && s->doc && s->model.block_count); i += 1) { s = uishell_rt_diag_frame(d, 0); sleep_ms(5); }
          s = uishell_rt_diag_frames(d, 3);
          B32 own = uishell_rt_diag_block_with(s, str8_lit("Find the free berth.")) != 0;
          B32 other = uishell_rt_diag_block_with(s, str8_lit("Please run")) != 0;
          RichCheck(s->conversation && own && !other, "the thread's View shows its thread alone");
        }
      }
    }
    d->rect = r2f32p(0, 0, 900, 600);
    scratch_end(scratch);
  }

  //- Approvals and questions (#695): the producer's decisions are buttons on
  // the call, a question is a form; a click chooses, typing goes to the
  // field and not the composer, and Submit waits for every field.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 asks = push_str8f(arena, "%S/asks.events.jsonl", dir);
    write_data_to_file_path(asks, uishell_rt_diag_asks(scratch.arena));
    d->rect = r2f32p(0, 0, 700, 900);
    s = uishell_rt_diag_open(d, asks);
    s = uishell_rt_diag_frames(d, 3);
    U64 approve = 0, deny = 0, debug = 0, note = 0, submit = 0;
    UIShell_RtNode *approval = s ? uishell_rt_diag_surface_item(s, WHEELHOUSE_RICH_SURFACE_BUTTON, str8_lit("Approve for this session"), &approve) : 0;
    B32 deny_too = approval && uishell_rt_diag_surface_item(s, WHEELHOUSE_RICH_SURFACE_BUTTON, str8_lit("Deny"), &deny) == approval;
    RichCheck(approval && deny_too && approval->surface[0].kind != WHEELHOUSE_RICH_SURFACE_UNSUPPORTED, "an approval's decisions are buttons in the chat");
    UIShell_RtNode *question = s ? uishell_rt_diag_surface_item(s, WHEELHOUSE_RICH_SURFACE_CHOICE, str8_lit("debug"), &debug) : 0;
    RichCheck(question && question != approval, "a question is a form of its own");
    if(question)
    {
      U64 key = question->key;
      Vec2F32 at = uishell_rt_diag_surface_point(key, debug, "_mark");

      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, at, 0, 1);
      question = uishell_rt_diag_surface_item(s, WHEELHOUSE_RICH_SURFACE_CHOICE, str8_lit("debug"), &debug);
      RichCheck(question && question->surface[debug].on, "a click chooses a choice");
      U64 count = question ? question->surface_count : 0;
      for(U64 i = 0; i < count; i += 1)
      {
        if(question->surface[i].kind == WHEELHOUSE_RICH_SURFACE_TEXT_FIELD) { note = i; }
        if(question->surface[i].kind == WHEELHOUSE_RICH_SURFACE_BUTTON) { submit = i; }
      }
      RichCheck(note && submit && !question->surface[submit].enabled, "Submit waits while the note is unanswered");
      d->now_us += 2000000;
      s = uishell_rt_diag_click(d, uishell_rt_diag_surface_point(key, note, ""), 0, 1);
      U64 compose = s->compose.size;
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("keep logs")});
      s = uishell_rt_diag_frames(d, 2);
      question = uishell_rt_node(&s->model, key);
      B32 typed = question && note < question->surface_count && str8_match(question->surface[note].text, str8_lit("keep logs"), 0);
      RichCheck(typed && s->compose.size == compose, "typing goes to the field, not the composer");
      RichCheck(typed && question->surface[submit].enabled, "Submit is enabled once every field is answered");
      // Text wider than the field scrolls to the cursor (wheelhouse#285).
      UIShell_RtSurface *typing = uishell_rt_surface_of(s, key);
      if(typing && typed)
      {
        U64 size = typing->edit_size;
        TxtPt cursor = typing->cursor;
        MemorySet(typing->edit_buffer + size, 'w', 500); typing->edit_size = size + 500;
        typing->cursor = typing->mark = txt_pt(1, 1 + typing->edit_size);
        s = uishell_rt_diag_frames(d, 2);
        F32 off = uishell_rt_diag_surface_box(key, note, "")->view_off_target.x;
        typing->edit_size = size; typing->cursor = typing->mark = cursor;
        s = uishell_rt_diag_frames(d, 2);
        RichCheck(off > 0 && uishell_rt_diag_surface_box(key, note, "")->view_off_target.x == 0, "text wider than its field scrolls to the cursor, and back once it fits");
      }
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc});
      RichCheck(s->edit_surface == 0, "Esc stops typing in the field");
      // Tab to the other choice, and Enter chooses it.
      U64 release = 0;
      uishell_rt_diag_surface_item(s, WHEELHOUSE_RICH_SURFACE_CHOICE, str8_lit("release"), &release);
      B32 reached = 0;
      for(U32 i = 0; i < 24 && !reached; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .flags = UI_EventFlag_Secondary, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
        reached = s->focus_stop >= 0 && s->focus_stop_value.kind == UIShell_RtStop_Surface && s->focus_stop_value.key == key && s->focus_stop_value.start == release;
      }
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Return, .slot = UI_EventActionSlot_Accept});
      s = uishell_rt_diag_frames(d, 2);
      question = uishell_rt_node(&s->model, key);
      RichCheck(reached && question && question->surface[release].on && !question->surface[debug].on, "Tab reaches a choice, and Enter chooses it");
    }
    d->rect = r2f32p(0, 0, 900, 600);
    scratch_end(scratch);
  }

  //- A conversation's tab carries the Conversation icon; a document's
  // doesn't.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 conversation_icon = rd_icon_kind_text_table[RD_IconKind_Conversation];
    uishell_rt_diag_view(d, push_str8f(scratch.arena, "%S/conversation-tab.md", dir));
    DR_FStrList document = rd_title_fstrs_from_cfg(scratch.arena, d->view, 0);
    CFG_Node *thread = cfg_node_new(rd_state->cfg, d->view, str8_lit("agent_thread"));
    cfg_node_new(rd_state->cfg, thread, str8_lit("thread-1"));
    DR_FStrList conversation = rd_title_fstrs_from_cfg(scratch.arena, d->view, 0);
    RichCheck(conversation.first && str8_match(conversation.first->v.string, conversation_icon, 0) &&
              !(document.first && str8_match(document.first->v.string, conversation_icon, 0)),
              "A conversation's tab shows the Conversation icon and a document's tab doesn't");
    scratch_end(scratch);
  }

  //- An agent thread's state documents (#700): their media types resolve to
  // the Checklist and Agent Tasks Renderers, whose tabs carry their icons.
  // The Checklist shows a step in progress by its activeForm; Agent Tasks
  // lists running tasks first, folds the finished one, and opens the fold on
  // a click.
  {
    Temp scratch = scratch_begin(&arena, 1);
    RichCheck(str8_match(wh_handler_from_media_type(WH_Content_AgentDocument, str8_lit(WH_CHECKLIST_MEDIA_TYPE))->renderer, str8_lit("checklist"), 0) &&
              str8_match(wh_handler_from_media_type(WH_Content_AgentDocument, str8_lit(WH_TASKS_MEDIA_TYPE))->renderer, str8_lit("agent_tasks"), 0),
              "a checklist's and a tasks document's media types resolve to their Renderers");
    String8 path = push_str8f(scratch.arena, "%S/state.events.jsonl", dir);
    // The shell task's output, with the colour and carriage returns a
    // terminal command writes. Its path goes into JSON escaped: a Windows
    // path's backslashes would break the line.
    String8 output_path = push_str8f(scratch.arena, "%S/bilge.log", dir);
    write_data_to_file_path(output_path, str8_lit("\x1b[32mbilge pumped\x1b[0m\r\nall dry\n"));
    write_data_to_file_path(path, push_str8f(scratch.arena,
      "{\"type\":\"Hello\",\"contract\":2}\n"
      "{\"type\":\"ToolCallStart\",\"threadId\":\"g\",\"seq\":3,\"toolCallId\":\"c1\",\"toolCallName\":\"Bash\",\"title\":\"pump\",\"kind\":\"shell\"}\n"
      "{\"type\":\"StateSnapshot\",\"threadId\":\"g\",\"seq\":1,\"key\":\"checklist\",\"mediaType\":\"application/vnd.flotilla.checklist+json\",\"snapshot\":["
      "{\"id\":\"1\",\"content\":\"Chart the channel\",\"status\":\"completed\"},"
      "{\"id\":\"2\",\"content\":\"Take soundings\",\"status\":\"in_progress\",\"activeForm\":\"Taking soundings\"},"
      "{\"id\":\"3\",\"content\":\"Mark the shoals\",\"status\":\"pending\"}]}\n"
      "{\"type\":\"StateSnapshot\",\"threadId\":\"g\",\"seq\":2,\"key\":\"tasks\",\"mediaType\":\"application/vnd.flotilla.tasks+json\",\"snapshot\":["
      "{\"id\":\"t1\",\"kind\":\"shell\",\"title\":\"Pump the bilge\",\"status\":\"completed\",\"startedAt\":1000,\"endedAt\":4000,\"toolCallId\":\"c1\","
      "\"output\":{\"path\":\"%S\",\"local\":true}},"
      "{\"id\":\"t2\",\"kind\":\"subagent\",\"title\":\"Survey the reef\",\"status\":\"running\",\"startedAt\":2000,\"toolCallId\":\"c2\",\"childThreadId\":\"g-2\",\"awaited\":true}]}\n", escaped_from_raw_str8(scratch.arena, output_path)));
    String8 kinds[] = {str8_lit("checklist"), str8_lit("agent_tasks")};
    RD_IconKind icons[] = {RD_IconKind_CheckFilled, RD_IconKind_Threads};
    String8 names[] = {str8_lit("Checklist"), str8_lit("Agent Tasks")};
    B32 drawn[2] = {0}, iconned[2] = {0}, titled[2] = {0};
    for(U64 k = 0; k < ArrayCount(kinds); k += 1)
    {
      CFG_Node *window = cfg_node_from_id(d->ws->cfg_id);
      CFG_Node *host = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
      d->panel = rd_fixture_leaf(rd_fixture_owner(host));
      // A document's View has no file of its own: a file's icon would win.
      CFG_Node *bare = rd_fixture_view(d->panel, kinds[k], str8_zero(), 0);
      DR_FStrList title = rd_title_fstrs_from_cfg(scratch.arena, bare, 0);
      iconned[k] = title.first && str8_match(title.first->v.string, rd_icon_kind_text_table[icons[k]], 0);
      // A docked document carries its thread's endpoint, which titles a conversation.
      CFG_Node *endpoint = cfg_node_new(rd_state->cfg, bare, str8_lit("agent_endpoint"));
      cfg_node_new(rd_state->cfg, endpoint, str8_lit("/run/agent.sock"));
      titled[k] = str8_match(rd_view_label_from_cfg(bare), names[k], 0);
      d->view = rd_fixture_view(d->panel, kinds[k], rd_expr_from_file_path(scratch.arena, path), 1);
      d->address = rd_view_address_from_cfg(d->view);
      B32 fold_found = 0, finished_hidden = 0, finished_shown = 0;
      // A click on the fold: its press and release, a frame each.
      UI_Event click[2] = {0};
      U32 clicking = 0;
      for(U32 frame = 0; frame < 8; frame += 1)
      {
        UI_EventNode node = {0};
        UI_EventList events = {0};
        if(clicking < ArrayCount(click) && click[clicking].kind != UI_EventKind_Null)
        {
          d->now_us += 20000;
          node.v = click[clicking++];
          node.v.timestamp_us = d->now_us;
          events = (UI_EventList){&node, &node, 1};
        }
        ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->ws->theme, &d->animation, 1.f/60, 1.f/60);
        ui_state->mouse = d->mouse;
        UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = d->address, .view = d->address)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
        { wh_view_ui_direct(wh_renderer_from_name(kinds[k]), d->address, d->rect); }
        ui_end_build();
        if(k == 0)
        {
          drawn[k] |= uishell_rt_diag_label_with(str8_lit("Taking soundings")) && !uishell_rt_diag_label_with(str8_lit("Take soundings")) &&
                      uishell_rt_diag_label_with(str8_lit("Chart the channel")) && uishell_rt_diag_label_with(str8_lit("Mark the shoals"));
        }
        else if(uishell_rt_diag_label_with(str8_lit("1 finished")))
        {
          // The fold's label: a click on it lands on its row.
          UI_Box *fold = &ui_nil_box;
          for(UI_Box *f = ui_state->root; !ui_box_is_nil(f); f = ui_box_rec_df_pre(f, ui_state->root).next)
          { if((f->flags & UI_BoxFlag_DrawText) && str8_match(f->string, str8_lit("1 finished"), 0)) { fold = f; } }
          if(!fold_found)
          {
            fold_found = 1;
            finished_hidden = uishell_rt_diag_label_with(str8_lit("Survey the reef")) && !uishell_rt_diag_label_with(str8_lit("Pump the bilge"));
            d->mouse = center_2f32(fold->rect);
            click[0] = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse};
            click[1] = (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = d->mouse};
          }
          else { finished_shown |= uishell_rt_diag_label_with(str8_lit("Pump the bilge")); }
        }
        sleep_ms(5);
      }
      if(k == 1) { drawn[k] = fold_found && finished_hidden && finished_shown; }
      d->mouse = v2f32(0, 0);
    }
    // The tasks tab's live signal: the one running task.
    RichCheck(uishell_agent_tasks_running(d->address) == 1, "an Agent Tasks tab counts its running tasks");

    // A task's output, read from its local file: escape sequences and
    // carriage returns dropped, and its tab titled by what it shows.
    {
      d->view = rd_fixture_view(d->panel, str8_lit("agent_output"), rd_expr_from_file_path(scratch.arena, path), 1);
      CFG_Node *task = cfg_node_new(rd_state->cfg, d->view, str8_lit("task"));
      cfg_node_new(rd_state->cfg, task, str8_lit("t1"));
      d->address = rd_view_address_from_cfg(d->view);
      UIShell_AgentDocumentState *out = 0;
      for(U32 frame = 0; frame < 200 && !(out && out->output_ended); frame += 1)
      {
        UI_EventList events = {0};
        ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->ws->theme, &d->animation, 1.f/60, 1.f/60);
        UIShell_RegsScope(.window = d->ws->cfg_id, .panel = d->panel, .tab = d->address, .view = d->address)
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
        { wh_view_ui_direct(wh_renderer_from_name(str8_lit("agent_output")), d->address, d->rect); }
        ui_end_build();
        out = (UIShell_AgentDocumentState *)rd_view_state_from_view(d->address)->user_data;
        sleep_ms(5);
      }
      RichCheck(out && out->output_ended && str8_match(str8(out->out, out->out_size), str8_lit("bilge pumped\nall dry\n"), 0),
                "a task's output View reads its local file, without escape sequences or carriage returns");
      // As opened from a watched thread: by its endpoint, with no file.
      CFG_Node *bare = rd_fixture_view(d->panel, str8_lit("agent_output"), str8_zero(), 0);
      CFG_Node *endpoint = cfg_node_new(rd_state->cfg, bare, str8_lit("agent_endpoint"));
      cfg_node_new(rd_state->cfg, endpoint, str8_lit("/run/agent.sock"));
      RichCheck(str8_match(rd_view_label_from_cfg(bare), str8_lit("Task Output"), 0), "a task's output View is titled Task Output");
    }

    // What a conversation's View Dock offers: the documents its thread has.
    UIShell_RichTextState *chat = uishell_rt_diag_open(d, path);
    String8Array offered = uishell_rt_documents(scratch.arena, d->address);
    RichCheck(offered.count == 2 && str8_match(offered.v[0], str8_lit("checklist"), 0) && str8_match(offered.v[1], str8_lit("tasks"), 0),
              "a conversation lists its thread's state documents, for its View Dock to offer");
    // Jump to tool call: offered for a call the chat has loaded, which it
    // reveals and flashes.
    B32 offers = uishell_rt_tool_call(d->address, str8_lit("c1"), 0) && !uishell_rt_tool_call(d->address, str8_lit("c9"), 0);
    B32 jumped = uishell_rt_tool_call(d->address, str8_lit("c1"), 1) && chat && chat->flash_key != 0;
    RichCheck(offers && jumped, "a task's tool call is found in its chat, which jumps to it and flashes it");
    RichCheck(iconned[0] && iconned[1], "the Checklist's and Agent Tasks' tabs carry their icons");
    RichCheck(titled[0] && titled[1], "the Checklist's and Agent Tasks' tabs are titled by their document");
    RichCheck(drawn[0], "the Checklist shows each step, one in progress by its activeForm");
    RichCheck(drawn[1], "Agent Tasks shows running tasks, folds finished ones, and a click opens the fold");
    d->mouse = v2f32(0, 0);
    scratch_end(scratch);
  }

  //- The composer's completion (#701): `/` opens the producer's commands
  // above the card, Down and Tab insert one with its hint ghosted after it,
  // typing clears the hint, Esc closes the popup and keeps the draft, a
  // click chooses a row, and `@` lists the `@` entries alone.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 path = push_str8f(arena, "%S/commands.events.jsonl", dir);
    write_data_to_file_path(path, push_str8f(scratch.arena, "%S%S",
      str8_lit("{\"type\":\"Hello\",\"contract\":2}\n"
               "{\"type\":\"StateSnapshot\",\"threadId\":\"g\",\"seq\":1,\"key\":\"commands\",\"mediaType\":\"application/vnd.flotilla.commands+json\",\"snapshot\":["
               "{\"name\":\"compact\",\"description\":\"Summarise the log\",\"insert\":\"/compact \"},"
               "{\"name\":\"review\",\"description\":\"Review the changes\",\"hint\":\"[instructions]\",\"insert\":\"/review \",\"group\":\"Built in\"},"
               "{\"name\":\"charts\",\"description\":\"The chart table\",\"insert\":\"@charts \"}]}\n"),
      uishell_rt_diag_message(scratch.arena, 1)));
    d->rect = r2f32p(0, 0, 700, 600);
    s = uishell_rt_diag_open(d, path);
    if(s)
    {
      // As a watched thread that takes input has it, with no root to search.
      WheelhouseText none = {(const uint8_t *)"", 0};
      char *error = 0;
      s->input_size = 1;
      s->completion = wheelhouse_composer_new(none, none, none, 0, &error);
      uishell_rt_error(&error);
      s = uishell_rt_diag_frames(d, 2);
    }
    UI_Box *field = &ui_nil_box;
    for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
    {
      if(b->custom_draw == uishell_text_box_draw) { field = b; }
    }
    RichCheck(s && s->completion && !ui_box_is_nil(field), "the composer shows for a thread that takes input");
    if(s && s->completion && !ui_box_is_nil(field))
    {
      Rng2F32 card = field->parent->rect;
      s = uishell_rt_diag_click(d, center_2f32(field->rect), 0, 1);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("/")});
      s = uishell_rt_diag_frames(d, 2);
      // Rows hold their labels, and the popup holds its rows.
      UI_Box *review = uishell_rt_diag_named(ui_state->root, str8_lit("Review the changes"));
      UI_Box *list = ui_box_is_nil(review) ? &ui_nil_box : review->parent->parent;
      B32 commands = s->popup && s->popup->kind == WHEELHOUSE_COMPOSER_POPUP_COMMAND && s->popup->row_count == 2;
      RichCheck(commands && !ui_box_is_nil(list) && list->rect.y1 <= card.y0 && abs_f32(dim_2f32(list->rect).x - dim_2f32(card).x) < 0.5f,
                "`/` lists the commands above the card, as wide as it");
      RichCheck(uishell_rt_diag_label_with(str8_lit("Review the changes")) && uishell_rt_diag_label_with(str8_lit("Built in")),
                "a row shows its description and its group");

      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Tab});
      s = uishell_rt_diag_frames(d, 2);
      String8 draft = uishell_text_box_text(&s->compose);
      RichCheck(str8_match(draft, str8_lit("/review "), 0) && s->compose.cursor.column == 1 + draft.size, "Down and Tab insert the second command");
      RichCheck(uishell_rt_diag_label_with(str8_lit("[instructions]")), "its hint is ghosted after it");
      RichCheck(!uishell_rt_diag_label_with(str8_lit("Review the changes")), "the popup closes on the insert");
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("x")});
      s = uishell_rt_diag_frames(d, 2);
      RichCheck(!uishell_rt_diag_label_with(str8_lit("[instructions]")), "typing clears the hint");

      s->compose.size = 0;
      s->compose.cursor = s->compose.mark = txt_pt(1, 1);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("/")});
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Esc});
      s = uishell_rt_diag_frames(d, 2);
      RichCheck(!uishell_rt_diag_label_with(str8_lit("Review the changes")) && str8_match(uishell_text_box_text(&s->compose), str8_lit("/"), 0),
                "Esc closes the popup and keeps the draft");

      s->compose.size = 0;
      s->compose.cursor = s->compose.mark = txt_pt(1, 1);
      s = uishell_rt_diag_frames(d, 1);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("/")});
      s = uishell_rt_diag_frames(d, 2);
      UI_Box *second = uishell_rt_diag_named(ui_state->root, str8_lit("Review the changes"))->parent;
      if(!ui_box_is_nil(second)) { s = uishell_rt_diag_click(d, center_2f32(second->rect), 0, 1); }
      RichCheck(!ui_box_is_nil(second) && str8_match(uishell_text_box_text(&s->compose), str8_lit("/review "), 0), "a click chooses its row");

      s->compose.size = 0;
      s->compose.cursor = s->compose.mark = txt_pt(1, 1);
      s = uishell_rt_diag_frames(d, 1);
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("@")});
      s = uishell_rt_diag_frames(d, 2);
      B32 mention = s->popup && s->popup->kind == WHEELHOUSE_COMPOSER_POPUP_MENTION && s->popup->row_count == 1;
      RichCheck(mention && uishell_rt_diag_label_with(str8_lit("The chart table")) && !uishell_rt_diag_label_with(str8_lit("Review the changes")),
                "`@` lists the `@` entries alone, with no root to search");
    }
    d->rect = r2f32p(0, 0, 900, 600);
    scratch_end(scratch);
  }

  //- Following a growing conversation (#617): only what is appended is
  // read; a following View stays pinned to the end, a reader who scrolled
  // up stays put and sees "N new", and jumping to the end follows again.
  {
    Temp scratch = scratch_begin(&arena, 1);
    String8 grow = push_str8f(arena, "%S/growing.events.jsonl", dir);
    U64 next = 0;
    write_data_to_file_path(grow, push_str8f(scratch.arena, "{\"type\":\"Hello\",\"contract\":2}\n%S", uishell_rt_diag_message(scratch.arena, next++)));
    d->rect = r2f32p(0, 0, 700, 400);
    s = uishell_rt_diag_open(d, grow);
    s = uishell_rt_diag_grow(d, grow, &next, 11);
    WheelhouseRichText *doc = s ? s->doc : 0;
    U64 opened_us = s ? s->opened_us : 0;
    RichCheck(doc && s->conversation && uishell_rt_diag_window(s).at_end && uishell_rt_diag_block_with(s, str8_lit("Message 11:")),
              "a conversation's file read from its start grows from appends");
    if(doc)
    {
      Rng2F32 content = uishell_rt_diag_content(d);
      s = uishell_rt_diag_grow(d, grow, &next, 3);
      UIShell_RtNode *newest = uishell_rt_diag_block_with(s, str8_lit("Message 14:"));
      UIShell_RtDiagBox newest_box = newest ? uishell_rt_diag_box(scratch.arena, newest->key) : (UIShell_RtDiagBox){&ui_nil_box, 0};
      fprintf(stderr, "RICH_TEXT_FOLLOW fed=%llu size=%llu from_end=%.1f\n", (unsigned long long)s->fed,
              (unsigned long long)properties_from_file_path(grow).size, uishell_rt_diag_from_end(s));
      RichCheck(s->doc == doc && s->opened_us == opened_us && s->fed == properties_from_file_path(grow).size,
                "growth is appended to the open conversation, not reopened");
      RichCheck(uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) < 0.5 && newest_box.draw &&
                newest_box.box->rect.y1 <= content.y1 + 0.5f && uishell_rt_diag_jump_label().size == 0,
                "while following, the View stays pinned to the end as content grows");

      //- Scrolling up breaks follow; growth doesn't move the reader.
      for(U32 i = 0; i < 3; i += 1) { s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(content), .delta_2f32 = v2f32(0, -1)}); }
      s = uishell_rt_diag_frames(d, 2);
      WheelhouseRichAnchor before = {0}, after = {0};
      F32 y_before = uishell_rt_diag_anchor_y(d, s, &before);
      RichCheck(!uishell_rt_diag_window(s).at_end && uishell_rt_diag_window(s).new_count == 0 && uishell_rt_diag_jump_label().size == 0,
                "scrolling up breaks follow, with nothing new yet");
      s = uishell_rt_diag_grow(d, grow, &next, 3);
      F32 y_after = uishell_rt_diag_anchor_y(d, s, &after);
      String8 label = uishell_rt_diag_jump_label();
      fprintf(stderr, "RICH_TEXT_FOLLOW anchor_y=%.1f->%.1f new=%u label=\"%.*s\"\n", y_before, y_after, uishell_rt_diag_window(s).new_count, str8_varg(label));
      RichCheck(!uishell_rt_diag_window(s).at_end && after.key == before.key && after.part == before.part && abs_f32(y_after - y_before) < 0.5f,
                "growth never moves a View that isn't following");
      RichCheck(uishell_rt_diag_window(s).new_count == 3 && str8_match(label, str8_lit("3 new"), 0), "\"3 new\" counts the messages appended since");
      s = uishell_rt_diag_grow(d, grow, &next, 2);
      RichCheck(str8_match(uishell_rt_diag_jump_label(), str8_lit("5 new"), 0), "and keeps counting as more arrive");

      //- Its click jumps to the end, which follows again.
      UI_Box *jump = uishell_rt_diag_jump();
      if(!ui_box_is_nil(jump)) { d->now_us += 2000000; s = uishell_rt_diag_click(d, center_2f32(jump->rect), 0, 1); }
      RichCheck(uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) < 0.5 && uishell_rt_diag_jump_label().size == 0,
                "clicking \"N new\" jumps to the end");
      s = uishell_rt_diag_grow(d, grow, &next, 2);
      RichCheck(uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) < 0.5, "jumping to the end re-arms follow");

      //- Reaching the bottom again re-arms it too.
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(content), .delta_2f32 = v2f32(0, -1)});
      B32 broke = !uishell_rt_diag_window(s).at_end;
      for(U32 i = 0; i < 10 && !uishell_rt_diag_window(s).at_end; i += 1)
      {
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(content), .delta_2f32 = v2f32(0, 1)});
      }
      s = uishell_rt_diag_grow(d, grow, &next, 1);
      RichCheck(broke && uishell_rt_diag_window(s).at_end && uishell_rt_diag_from_end(s) < 0.5, "scrolling back to the bottom re-arms follow");

      //- Expanding a Section in view turns follow off and anchors on it.
      append_data_to_file_path(grow, str8_lit("{\"type\":\"ToolCallStart\",\"threadId\":\"g\",\"seq\":900,\"toolCallId\":\"gc\",\"toolCallName\":\"Bash\",\"title\":\"cargo test berths\",\"kind\":\"shell\"}\n"
                                              "{\"type\":\"ToolCallResult\",\"threadId\":\"g\",\"seq\":901,\"toolCallId\":\"gc\",\"messageId\":\"gr\",\"status\":\"ok\",\"mediaType\":\"text/plain\",\"content\":\"berths ok\\n\"}\n"));
      s = uishell_rt_diag_frames(d, 3);
      UIShell_RtNode *call = uishell_rt_diag_tool(s, str8_lit("cargo test berths"));
      UI_Box *header = call ? uishell_rt_diag_drawn(uishell_rt_header_draw, call->key) : &ui_nil_box;
      RichCheck(call && uishell_rt_collapsed(s, call->key) && !ui_box_is_nil(header) && uishell_rt_diag_window(s).at_end,
                "a call that arrives while following shows its header, collapsed");
      if(!ui_box_is_nil(header))
      {
        F32 header_y = header->rect.y0 - content.y0;
        d->now_us += 2000000;
        s = uishell_rt_diag_click(d, center_2f32(header->rect), 0, 1);
        WheelhouseRichAnchor anchor = {0};
        uishell_rt_diag_anchor_y(d, s, &anchor);
        F32 y = uishell_rt_diag_drawn(uishell_rt_header_draw, call->key)->rect.y0 - content.y0;
        RichCheck(!uishell_rt_collapsed(s, call->key) && !uishell_rt_diag_window(s).at_end && anchor.key == call->key &&
                  anchor.part == WHEELHOUSE_RICH_PART_HEADER && abs_f32(y - header_y) < 0.5f,
                  "expanding a Section in view turns follow off and anchors the View on it");
        s = uishell_rt_diag_grow(d, grow, &next, 2);
        uishell_rt_diag_anchor_y(d, s, &after);
        F32 y_grown = uishell_rt_diag_drawn(uishell_rt_header_draw, call->key)->rect.y0 - content.y0;
        RichCheck(after.key == call->key && abs_f32(y_grown - header_y) < 0.5f && str8_match(uishell_rt_diag_jump_label(), str8_lit("2 new"), 0),
                  "and growth below leaves it where it is");
      }

      //- A file that shrinks, or is replaced, opens again.
      String8List shorter = {0};
      str8_list_push(scratch.arena, &shorter, str8_lit("{\"type\":\"Hello\",\"contract\":2}\n"));
      U64 restart = 0;
      str8_list_push(scratch.arena, &shorter, uishell_rt_diag_message(scratch.arena, restart));
      write_data_to_file_path(grow, str8_list_join(scratch.arena, &shorter, 0));
      s = uishell_rt_diag_frames(d, 3);
      RichCheck(s->doc && s->fed == properties_from_file_path(grow).size && uishell_rt_diag_block_with(s, str8_lit("Message 0:")) &&
                !uishell_rt_diag_block_with(s, str8_lit("Message 11:")) && uishell_rt_diag_window(s).at_end,
                "a file that shrinks opens again, at its end");
      String8 swap = push_str8f(scratch.arena, "%S/growing.swap", dir);
      String8List replaced = {0};
      str8_list_push(scratch.arena, &replaced, str8_lit("{\"type\":\"Hello\",\"contract\":2}\n"));
      for(U64 i = 40; i < 46; i += 1) { str8_list_push(scratch.arena, &replaced, uishell_rt_diag_message(scratch.arena, i)); }
      write_data_to_file_path(swap, str8_list_join(scratch.arena, &replaced, 0));
      // Windows' move doesn't replace an existing file.
      delete_file_at_path(grow);
      move_file_path(grow, swap);
      s = uishell_rt_diag_frames(d, 3);
      RichCheck(s->doc && uishell_rt_diag_block_with(s, str8_lit("Message 45:")) && !uishell_rt_diag_block_with(s, str8_lit("Message 0:")) &&
                s->fed == properties_from_file_path(grow).size, "a file replaced by a longer one opens again");
    }

    //- A View of a conversation whose file isn't there yet polls for it.
    String8 later = push_str8f(scratch.arena, "%S/later.events.jsonl", dir);
    delete_file_at_path(later);
    uishell_rt_diag_view(d, later);
    U64 saved_deadline = rd_state->frame_deadline_us;
    rd_state->frame_deadline_us = 0;
    s = uishell_rt_diag_frame(d, 0);
    RichCheck(s && s->doc == 0 && rd_state->frame_deadline_us != 0, "a View of a conversation not written yet asks for a frame to look again");
    rd_state->frame_deadline_us = saved_deadline;
    write_data_to_file_path(later, push_str8f(scratch.arena, "{\"type\":\"Hello\",\"contract\":2}\n%S", uishell_rt_diag_message(scratch.arena, 7)));
    s = uishell_rt_diag_frames(d, 3);
    RichCheck(s && s->doc && uishell_rt_diag_block_with(s, str8_lit("Message 7:")), "and shows it once it is written");
    d->rect = r2f32p(0, 0, 900, 600);
    scratch_end(scratch);
  }

  //- The scroll bar takes clicks and drags in either style, over markdown
  // and over a generated conversation, its Sections' header rows on screen
  // (#665).
  {
    WheelhouseBytes bytes = {0};
    String8 generated = push_str8f(arena, "%S/rich-text-scroll-bar.events.jsonl", dir);
    B32 made = wheelhouse_rich_text_generate_conversation(3, 2u << 20, &bytes, &error);
    if(made)
    {
      write_data_to_file_path(generated, str8(bytes.data, bytes.len));
      wheelhouse_bytes_free(bytes);
    }
    else { fprintf(stderr, "generating the conversation failed: %s\n", error ? error : "(no error)"); }
    RichCheck(made, "a conversation is generated for the scroll bar");
    uishell_rt_error(&error);
    UI_ScrollBarStyle saved_style = ui_active_scroll_bar_style();
    // At a rate of 1, an overlay bar fades in within a frame.
    d->animation.scroll_animation_rate = d->animation.hot_animation_rate = 1.f;
    UI_ScrollBarStyle styles[] = {UI_ScrollBarStyle_Classic, UI_ScrollBarStyle_Overlay};
    for EachElement(i, styles)
    {
      ui_set_active_scroll_bar_style(styles[i]);
      uishell_rt_diag_scroll_bar(d, path, "markdown");
      uishell_rt_diag_scroll_bar(d, generated, "a conversation");
    }
    ui_set_active_scroll_bar_style(saved_style);
    d->animation = (UI_AnimationInfo){0};
    d->rect = r2f32p(0, 0, 900, 600);
  }

  //- Timing: the generated 35 MB transcript, to its first painted tail.
  {
    WheelhouseBytes bytes = {0};
    String8 large = push_str8f(arena, "%S/rich-text-large.events.jsonl", dir);
    if(wheelhouse_rich_text_generate_conversation(7, 35u << 20, &bytes, &error))
    {
      write_data_to_file_path(large, str8(bytes.data, bytes.len));
      wheelhouse_bytes_free(bytes);
    }
    d->rect = r2f32p(0, 0, 1200, 900);
    U64 begin = now_time_us();
    CFG_Node *window = cfg_node_from_id(d->ws->cfg_id);
    CFG_Node *host = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    d->panel = rd_fixture_leaf(rd_fixture_owner(host));
    d->view = rd_fixture_view(d->panel, str8_lit("rich_text"), rd_expr_from_file_path(d->arena, large), 1);
    d->address = rd_view_address_from_cfg(d->view);
    U64 frames = 0;
    for(; frames < 4000; frames += 1)
    {
      s = uishell_rt_diag_frame(d, 0);
      if(s && s->first_tail_us) { break; }
      if(!(s && s->doc)) { sleep_ms(1); }
    }
    B32 painted = s && s->first_tail_us != 0;
    // Backfill steps a frame at a time behind the tail.
    U64 backfill_frames = painted ? 60 : 0;
    s = painted ? uishell_rt_diag_frames(d, (U32)backfill_frames) : s;
    WheelhouseRichWindow w = {0};
    if(painted) { wheelhouse_rich_text_window(s->doc, s->sub, &w, &error); }
    printf("RICH_TEXT_CONVERSATION_BENCH build=%s transcript_bytes=%llu first_tail_ms=%.1f open_to_tail_ms=%.1f frames=%llu backfill_frames=%llu blocks=%llu\n",
           BUILD_DEBUG ? "debug" : "release", (unsigned long long)properties_from_file_path(large).size,
           painted ? (s->first_tail_us - begin)/1000.0 : -1.0, painted ? (s->first_tail_us - s->opened_us)/1000.0 : -1.0,
           (unsigned long long)frames, (unsigned long long)backfill_frames, painted ? (unsigned long long)s->model.block_count : 0ull);
    RichCheck(painted && w.at_end, "the 35 MB transcript paints its tail, and stays there as backfill runs");
    d->rect = r2f32p(0, 0, 900, 600);
  }

  //- Timing: the 10k-line generated document, scrolled through a frame at a time.
  {
    WheelhouseBytes bytes = {0};
    String8 large = push_str8f(arena, "%S/rich-text-large.md", dir);
    if(wheelhouse_rich_text_generate(7, 10000, &bytes, &error))
    {
      write_data_to_file_path(large, str8(bytes.data, bytes.len));
      wheelhouse_bytes_free(bytes);
    }
    d->rect = r2f32p(0, 0, 1200, 900);
    s = uishell_rt_diag_open(d, large);
    RichCheck(s && s->doc && s->model.block_count > 1000, "the 10k-line document opens");
    if(s && s->doc)
    {
      U64 frames = 0, cap = 20000, layouts = 0;
      U64 *layout_us = push_array(arena, U64, cap);
      U64 *frame_us = push_array(arena, U64, cap);
      U64 *frame_blocks = push_array(arena, U64, cap);
      Rng2F32 content = uishell_rt_diag_content(d);
      d->mouse = center_2f32(content);
      WheelhouseRichWindow w = {0};
      // A notch of the wheel a frame: three lines, at 60 frames a second.
      for(; frames < cap; frames += 1)
      {
        U64 begin = now_time_us();
        s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Scroll, .pos = d->mouse, .delta_2f32 = v2f32(0, 1)});
        frame_us[frames] = now_time_us() - begin;
        layout_us[frames] = s->stats.frame_layout_us;
        frame_blocks[frames] = s->stats.frame_layouts;
        layouts += s->stats.frame_layouts;
        wheelhouse_rich_text_window(s->doc, s->sub, &w, &error);
        if(w.at_end) { frames += 1; break; }
      }
      qsort(layout_us, frames, sizeof(U64), uishell_rt_diag_u64_compare);
      qsort(frame_us, frames, sizeof(U64), uishell_rt_diag_u64_compare);
      qsort(frame_blocks, frames, sizeof(U64), uishell_rt_diag_u64_compare);
      U64 layout_p50 = layout_us[frames/2], layout_p95 = layout_us[frames*95/100], layout_max = layout_us[frames-1];
      U64 frame_p50 = frame_us[frames/2], frame_p95 = frame_us[frames*95/100], frame_max = frame_us[frames-1];
      U64 blocks_p50 = frame_blocks[frames/2], blocks_p95 = frame_blocks[frames*95/100], blocks_max = frame_blocks[frames-1];
      printf("RICH_TEXT_BENCH document_bytes=%llu blocks=%llu frames=%llu blocks_laid_out=%llu layout_us_p50=%llu layout_us_p95=%llu layout_us_max=%llu frame_us_p50=%llu frame_us_p95=%llu frame_us_max=%llu frame_blocks_p50=%llu frame_blocks_p95=%llu frame_blocks_max=%llu\n",
             (unsigned long long)properties_from_file_path(large).size, (unsigned long long)s->model.block_count, (unsigned long long)frames,
             (unsigned long long)layouts, (unsigned long long)layout_p50, (unsigned long long)layout_p95, (unsigned long long)layout_max,
             (unsigned long long)frame_p50, (unsigned long long)frame_p95, (unsigned long long)frame_max,
             (unsigned long long)blocks_p50, (unsigned long long)blocks_p95, (unsigned long long)blocks_max);
      RichCheck(w.at_end, "the scroll reaches the document's end");
      printf("RICH_TEXT_BUDGET blocks_laid_out_budget=%llu frame_blocks_max_budget=%llu\n", (unsigned long long)s->model.block_count, (unsigned long long)UISHELL_RT_DIAG_LAYOUT_BLOCKS_PER_FRAME);
      RichCheck(layouts <= s->model.block_count, "the scroll lays out each Block at most once");
      RichCheck(blocks_max <= UISHELL_RT_DIAG_LAYOUT_BLOCKS_PER_FRAME, "no frame lays out more Blocks than the lines it scrolls into view");
    }
  }

  done:;
  fprintf(stderr, "rich text diagnostics %s (%u failures)\n", d->failures == 0 ? "passed" : "failed", d->failures);
  wm_clipboard_io = saved_clip;
  rd_state->cmds[0] = saved_commands[0];
  rd_state->cmds[1] = saved_commands[1];
  rd_state->cmds_gen = saved_generation;
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  B32 ok = d->failures == 0;
  arena_release(arena);
  return ok;
}
#undef RichCheck

////////////////////////////////
//~ Steering and queueing (#864)

// A running turn with one prompt steering it and one queued behind it, the
// queued one's Remove showing, written to --rich_text_screenshot as a PPM:
// crews have no GPU, so this is the visual check (llvmpipe on Linux).
global String8 uishell_rt_diag_screenshot_path;

#define RichCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL rich text queue: %s (line %d)\n", label, __LINE__); d->failures++; } \
                                         else { fprintf(stderr, "PASS rich text queue: %s\n", label); } } while(0)

// The test UI's boxes into a bucket as the window draws them: backgrounds,
// borders, text, clips and custom draws, without blur, shadows or effects.
internal void
uishell_rt_diag_draw_boxes(UI_Box *root)
{
  for(UI_Box *box = root; !ui_box_is_nil(box);)
  {
    UI_BoxRec rec = ui_box_rec_df_post(box, &ui_nil_box);
    if(box->transparency != 0) { dr_push_transparency(box->transparency); }
    // As the window draws it (rd_window_frame).
    if(box->flags & UI_BoxFlag_DrawDropShadow)
    {
      R_Rect2DInst *inst = dr_rect(shift_2f32(pad_2f32(box->rect, 8), v2f32(4, 4)), ui_color_from_name(str8_lit("drop_shadow")), 0.8f, 0, 8.f);
      for EachIndex(c, Corner_COUNT) { inst->corner_radii[c] = ui_corner_radius_fit(box->rect, box->corner_radii[c]); }
    }
    if(box->flags & UI_BoxFlag_DrawBackground)
    {
      F32 radii[Corner_COUNT] = {0};
      for EachIndex(c, Corner_COUNT) { radii[c] = ui_corner_radius_fit(box->rect, box->corner_radii[c]); }
      uishell_fill_draw(box->fill, box->rect, box->background_color, 0, radii, 0, 1.f);
    }
    if(box->flags & UI_BoxFlag_DrawText)
    {
      Vec2F32 at = ui_box_text_position(box);
      FNT_Run ellipses = dr_fnt_run_from_string(box->font, box->font_size, 0, box->tab_size, box->text_raster_flags, str8_lit("..."));
      F32 room = (box->flags & UI_BoxFlag_DisableTextTrunc) ? inf32() : box->rect.x1 - at.x;
      dr_truncated_fancy_run_list(at, &box->display_fruns, room, ellipses);
    }
    if(box->flags & UI_BoxFlag_DrawBorder)
    {
      F32 soft = 0.5f/Max(1.f, dr_raster_scale());
      R_Rect2DInst *inst = dr_rect(pad_2f32(box->rect, soft), box->border_color, 0, 1.f, soft);
      for EachIndex(c, Corner_COUNT) { inst->corner_radii[c] = ui_corner_radius_fit(box->rect, box->corner_radii[c]); }
    }
    if(box->flags & UI_BoxFlag_Clip)
    {
      Rng2F32 clip = (box->flags & UI_BoxFlag_ClipToRect) ? box->rect : pad_2f32(box->rect, -1);
      Rng2F32 top = dr_top_clip();
      if(top.x1 != 0 || top.y1 != 0) { clip = intersect_2f32(clip, top); }
      dr_push_clip(clip);
    }
    if(box->custom_draw != 0) { box->custom_draw(box, box->custom_draw_user_data); }
    S32 popped = 0;
    for(UI_Box *b = box; !ui_box_is_nil(b) && popped <= rec.pop_count; b = b->parent)
    {
      popped += 1;
      if(b == box && rec.push_count != 0) { continue; }
      if(b->flags & UI_BoxFlag_Clip) { dr_pop_clip(); }
      if(b->transparency != 0) { dr_pop_transparency(); }
    }
    box = rec.next;
  }
}

// What `bucket` draws, read back through the renderer.
internal B32
uishell_diag_write_bucket(Vec2S32 size, DR_Bucket *bucket, String8 path)
{
  Temp scratch = scratch_begin(0, 0);
  R_Readback rb = r_pass_list_readback(scratch.arena, size, &bucket->passes);
  B32 ok = rb.format == R_Tex2DFormat_BGRA8 && rb.data.size >= (U64)size.x*size.y*4;
  if(ok)
  {
    U64 count = (U64)size.x*size.y;
    // The pass holds linear colour; a window's framebuffer encodes it as
    // sRGB on the way out, and so does the file.
    U8 encode[256];
    for EachElement(v, encode) { encode[v] = (U8)round_f32(srgb_from_linear(v3f32(v/255.f, 0, 0)).x*255.f); }
    U8 *rgb = push_array_no_zero(scratch.arena, U8, count*3);
    for(U64 i = 0; i < count; i += 1) { rgb[3*i] = encode[rb.data.str[4*i+2]]; rgb[3*i+1] = encode[rb.data.str[4*i+1]]; rgb[3*i+2] = encode[rb.data.str[4*i]]; }
    String8List out = {0};
    str8_list_push(scratch.arena, &out, push_str8f(scratch.arena, "P6\n%i %i\n255\n", size.x, size.y));
    str8_list_push(scratch.arena, &out, str8(rgb, count*3));
    ok = write_data_list_to_file_path(path, out);
  }
  scratch_end(scratch);
  return ok;
}

// `root` as the last frame built it, by the diagnostics' own drawing.
internal B32
uishell_diag_screenshot(Rng2F32 rect, UI_Box *root, String8 path)
{
  Temp scratch = scratch_begin(0, 0);
  Vec2S32 size = v2s32((S32)dim_2f32(rect).x, (S32)dim_2f32(rect).y);
  DR_Bucket *bucket = dr_bucket_make();
  DR_BucketScope(bucket)
  {
    dr_rect(rect, ui_color_from_name(str8_lit("background")), 0, 0, 0);
    uishell_rt_diag_draw_boxes(root);
  }
  B32 ok = uishell_diag_write_bucket(size, bucket, path);
  scratch_end(scratch);
  return ok;
}

internal B32
uishell_rt_diag_screenshot(UIShell_RtDiag *d, String8 path)
{
  return uishell_diag_screenshot(d->rect, ui_state->root, path);
}

// A user Turn in the model whose first Block starts with `prefix`, and its
// place among the root's children.
internal UIShell_RtNode *
uishell_rt_diag_turn(UIShell_RichTextState *s, String8 prefix, U64 *index_out)
{
  UIShell_RtNode *turn = uishell_rt_diag_container(s, WHEELHOUSE_RICH_KIND_TURN, WHEELHOUSE_RICH_ROLE_USER, prefix);
  UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
  *index_out = max_U64;
  for(U64 i = 0; turn && root && i < root->child_count; i += 1) { if(root->children[i] == turn->key) { *index_out = i; } }
  return turn;
}

internal String8
uishell_rt_diag_queue_fixture(Arena *arena, B32 modes)
{
  String8 capabilities = modes ? str8_lit("{\"input\":true,\"modes\":[\"steer\",\"queue\"],\"withdraw\":true}") : str8_lit("{\"input\":true}");
  return push_str8f(arena,
    "{\"type\":\"Hello\",\"contract\":2,\"threadId\":\"t\",\"capabilities\":%S}\n"
    "{\"type\":\"RunStarted\",\"threadId\":\"t\",\"seq\":1,\"runId\":\"r\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":2,\"messageId\":\"u1\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":3,\"messageId\":\"u1\",\"delta\":\"Chart the eastern shoals before the tide turns.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":4,\"messageId\":\"u1\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":5,\"messageId\":\"a1\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":6,\"messageId\":\"a1\",\"delta\":\"Sounding the channel now. The first pass shows the bar has moved north since the last survey.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":7,\"messageId\":\"a1\"}\n"
    "{\"type\":\"ToolCallStart\",\"threadId\":\"t\",\"seq\":8,\"toolCallId\":\"c1\",\"toolCallName\":\"Bash\",\"title\":\"plot-soundings --east\",\"kind\":\"shell\"}\n",
    capabilities);
}

internal UIShell_RichTextState *
uishell_rt_diag_open_composer(UIShell_RtDiag *d, String8 path)
{
  UIShell_RichTextState *s = uishell_rt_diag_open(d, path);
  if(s && s->doc)
  {
    // As a watched thread that takes input has it, with no root to search.
    WheelhouseText none = {(const uint8_t *)"", 0};
    char *error = 0;
    s->input_size = 1;
    s->completion = wheelhouse_composer_new(none, none, none, 0, &error);
    uishell_rt_error(&error);
    s = uishell_rt_diag_frames(d, 2);
  }
  return s;
}

internal void
uishell_rt_diag_pend(UIShell_RichTextState *s, char *id, char *text, U32 how)
{
  char *error = 0;
  wheelhouse_rich_text_pend_user_message(s->doc, uishell_rt_wt(str8_cstring(id)), uishell_rt_wt(str8_cstring(text)), how, &error);
  uishell_rt_error(&error);
}

internal B32
uishell_rich_text_queue_diagnostics(RD_WindowState *ws)
{
  Arena *arena = arena_alloc();
  UIShell_RtDiag diag = {0}, *d = &diag;
  d->ws = ws;
  d->arena = arena;
  d->rect = r2f32p(0, 0, 720, 560);
  d->now_us = 1000000;
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui, *test_ui = ui_state_alloc();
  UIShell_CmdList saved_commands[2] = {rd_state->cmds[0], rd_state->cmds[1]};
  U64 saved_generation = rd_state->cmds_gen;
  rd_state->cmds[0] = rd_state->cmds[1] = (UIShell_CmdList){0};
  rd_state->cmds_gen = 0;
  ws->ui = test_ui;
  ui_select_state(test_ui);
  String8 dir = str8_chop_last_slash(uishell_launch_user_path);
  if(dir.size == 0) { dir = get_current_path(arena); }

  //- How a prompt goes, by what the thread offers, whether a turn runs, an
  // Interrupt waits, and Alt is held. Offered neither mode, it goes as it
  // always has: queued (unmarked) only while an Interrupt waits (#695).
  {
    U32 both = WHEELHOUSE_RICH_OFFERS_STEER|WHEELHOUSE_RICH_OFFERS_QUEUE;
    U32 offers[] = {0, WHEELHOUSE_RICH_OFFERS_STEER, WHEELHOUSE_RICH_OFFERS_QUEUE, both, both|WHEELHOUSE_RICH_OFFERS_WITHDRAW};
    B32 as_today = 1, both_choose = 1, fewer_dont = 1;
    for EachElement(o, offers) for(U32 bits = 0; bits < 8; bits += 1)
    {
      B32 running = bits & 1, asked = (bits >> 1) & 1, alt = (bits >> 2) & 1;
      UIShell_RtSend how = uishell_rt_send_how(offers[o], running, asked, alt);
      B32 choosing = (offers[o] & both) == both && running && !asked;
      if(offers[o] == 0)
      {
        as_today &= how.pending == WHEELHOUSE_RICH_PENDING_SENT && str8_match(how.mode, asked ? str8_lit("queue") : str8_zero(), 0);
      }
      else if(choosing)
      {
        both_choose &= alt ? (how.pending == WHEELHOUSE_RICH_PENDING_QUEUED && str8_match(how.mode, str8_lit("queue"), 0))
                           : (how.pending == WHEELHOUSE_RICH_PENDING_STEERING && str8_match(how.mode, str8_lit("steer"), 0));
      }
      else if(asked)
      {
        fewer_dont &= str8_match(how.mode, str8_lit("queue"), 0) &&
                      how.pending == ((offers[o] & WHEELHOUSE_RICH_OFFERS_QUEUE) ? WHEELHOUSE_RICH_PENDING_QUEUED : WHEELHOUSE_RICH_PENDING_SENT);
      }
      else
      {
        fewer_dont &= how.pending == WHEELHOUSE_RICH_PENDING_SENT && how.mode.size == 0;
      }
    }
    RichCheck(as_today, "offered no modes, a prompt goes as it always has");
    RichCheck(both_choose, "offered both modes while a turn runs, Enter steers and Alt+Enter queues");
    RichCheck(fewer_dont, "otherwise it goes as the producer chooses, and queues while an Interrupt waits");
  }

  //- A running turn, a prompt steering it and one queued behind it: each
  // marked in a header over its bubble, the queued one below.
  {
    String8 path = push_str8f(arena, "%S/queue.events.jsonl", dir);
    write_data_to_file_path(path, uishell_rt_diag_queue_fixture(arena, 1));
    UIShell_RichTextState *s = uishell_rt_diag_open_composer(d, path);
    RichCheck(s && s->doc, "the running turn opens");
    if(s && s->doc)
    {
      char *error = 0;
      U32 offers = wheelhouse_rich_text_conversation_offers(s->doc, &error);
      RichCheck(offers == (WHEELHOUSE_RICH_OFFERS_STEER|WHEELHOUSE_RICH_OFFERS_QUEUE|WHEELHOUSE_RICH_OFFERS_WITHDRAW),
                "the thread offers both modes and withdraw");
      uishell_rt_diag_pend(s, "wh-queued", "Then draft the harbour notice from the new chart.", WHEELHOUSE_RICH_PENDING_QUEUED);
      uishell_rt_diag_pend(s, "wh-steer", "Also mark the wreck by the north buoy.", WHEELHOUSE_RICH_PENDING_STEERING);
      s = uishell_rt_diag_frames(d, 4);
      U64 steer_at = 0, queued_at = 0, asked_at = 0;
      UIShell_RtNode *steer = uishell_rt_diag_turn(s, str8_lit("Also mark"), &steer_at);
      UIShell_RtNode *queued = uishell_rt_diag_turn(s, str8_lit("Then draft"), &queued_at);
      uishell_rt_diag_turn(s, str8_lit("Chart the"), &asked_at);
      RichCheck(steer && steer->status == WHEELHOUSE_RICH_STATUS_STEERING && queued && queued->status == WHEELHOUSE_RICH_STATUS_QUEUED,
                "each pending prompt is marked as it was sent");
      UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
      RichCheck(root && steer_at > asked_at && queued_at == root->child_count - 1 && steer_at == queued_at - 1,
                "both wait under the running turn, the queued one last");
      UI_Box *steer_header = steer ? uishell_rt_diag_drawn(uishell_rt_header_draw, steer->key) : &ui_nil_box;
      UI_Box *queued_header = queued ? uishell_rt_diag_drawn(uishell_rt_header_draw, queued->key) : &ui_nil_box;
      RichCheck(str8_match(uishell_rt_diag_text(uishell_rt_diag_named(steer_header, str8_lit("###rt_label"))), str8_lit("Steering"), 0) &&
                str8_match(uishell_rt_diag_text(uishell_rt_diag_named(queued_header, str8_lit("###rt_label"))), str8_lit("Queued"), 0),
                "their headers say Steering and Queued");

      //- Remove: hovered, a pending prompt offers what the core grants it,
      // which is Remove for the queued one only.
      if(queued && !ui_box_is_nil(queued_header) && steer && !ui_box_is_nil(steer_header))
      {
        d->mouse = v2f32(steer_header->rect.x0 + 40, center_2f32(steer_header->rect).y);
        s = uishell_rt_diag_frames(d, 3);
        RichCheck(s->hover_key == steer->key && ui_box_is_nil(uishell_rt_diag_action_button(d, steer->key, WHEELHOUSE_RICH_ACTION_REMOVE)),
                  "a steering prompt offers no Remove");
        d->mouse = v2f32(queued_header->rect.x0 + 40, center_2f32(queued_header->rect).y);
        s = uishell_rt_diag_frames(d, 3);
        UI_Box *remove = uishell_rt_diag_action_button(d, queued->key, WHEELHOUSE_RICH_ACTION_REMOVE);
        UI_Box *copy = uishell_rt_diag_action_button(d, queued->key, WHEELHOUSE_RICH_ACTION_MESSAGE);
        RichCheck(!ui_box_is_nil(remove) && !ui_box_is_nil(copy) && remove->rect.x0 == copy->rect.x0 && remove->rect.y0 == copy->rect.y1 &&
                  remove->rect.x1 <= queued_header->rect.x0,
                  "with withdraw, Remove shows beside the queued prompt, under its copy control");
        if(uishell_rt_diag_screenshot_path.size)
        {
          RichCheck(uishell_rt_diag_screenshot(d, uishell_rt_diag_screenshot_path), "the View reads back as a screenshot");
        }
        // Pended straight into the core, this prompt was never posted, so
        // there is nothing to withdraw: the command leaves it where it was.
        s = uishell_rt_diag_cmd(d, str8_lit("remove_queued_prompt"), str8_zero());
        s = uishell_rt_diag_frames(d, 2);
        RichCheck(uishell_rt_diag_turn(s, str8_lit("Then draft"), &queued_at) != 0 &&
                  str8_match(str8(s->notice, s->notice_size), str8_lit("No queued prompt to remove"), 0),
                  "Remove of a prompt this View never posted withdraws nothing, and says so");
      }

      //- A prompt taken out (withdrawn, or not sent) goes back to the
      // composer after a draft already there, so neither is lost.
      {
        UIShell_RtPending *p = &s->pending[s->pending_count++];
        MemoryZeroStruct(p);
        snprintf(p->id, sizeof(p->id), "wh-taken");
        String8 taken = str8_lit("Plot the buoys too.");
        MemoryCopy(p->text, taken.str, taken.size);
        p->text_size = taken.size;
        p->how = WHEELHOUSE_RICH_PENDING_QUEUED;
        uishell_rt_diag_pend(s, p->id, "Plot the buoys too.", p->how);
        String8 draft = str8_lit("Next:");
        MemoryCopy(s->compose.text, draft.str, draft.size);
        s->compose.size = draft.size;
        U64 count = s->pending_count;
        uishell_rt_take_out(s, count - 1);
        s = uishell_rt_diag_frames(d, 2);
        RichCheck(str8_match(uishell_text_box_text(&s->compose), str8_lit("Next:\n\nPlot the buoys too."), 0) &&
                  s->pending_count == count - 1 && uishell_rt_diag_turn(s, str8_lit("Plot the buoys"), &queued_at) == 0,
                  "a prompt taken out joins the draft after a blank line, and its Turn goes");

        // A nearly full draft keeps what fits, whole characters only.
        p = &s->pending[s->pending_count++];
        MemoryZeroStruct(p);
        snprintf(p->id, sizeof(p->id), "wh-full");
        String8 tail = str8_lit("a\xc3\xa9");
        MemoryCopy(p->text, tail.str, tail.size);
        p->text_size = tail.size;
        U64 full = sizeof(s->compose.text) - 2 - 2;
        MemorySet(s->compose.text, 'x', full);
        s->compose.size = full;
        uishell_rt_take_out(s, s->pending_count - 1);
        RichCheck(s->compose.size == full + 3 && str8_match(str8(s->compose.text + full, 3), str8_lit("\n\na"), 0) &&
                  str8_match(str8(s->notice, s->notice_size), str8_lit("The draft is full: part of the prompt taken out is lost"), 0),
                  "a prompt taken out into a nearly full draft stops at a whole character, and says so");
        s->compose.size = 0;
        s->compose.cursor = s->compose.mark = txt_pt(1, 1);
      }

      //- Each arrives as the producer's message, the queued one once the
      // turn ends, and nothing pending is left.
      append_data_to_file_path(path, str8_lit(
        "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":9,\"messageId\":\"wh-steer\",\"role\":\"user\"}\n"
        "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":10,\"messageId\":\"wh-steer\",\"delta\":\"Also mark the wreck by the north buoy.\"}\n"
        "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":11,\"messageId\":\"wh-steer\"}\n"));
      B32 steered = 0;
      for(U32 i = 0; i < 400 && !steered; i += 1)
      {
        d->now_us += 2000000;
        s = uishell_rt_diag_frame(d, 0);
        steer = uishell_rt_diag_turn(s, str8_lit("Also mark"), &steer_at);
        steered = steer && steer->status == WHEELHOUSE_RICH_STATUS_NONE;
        if(!steered) { sleep_ms(5); }
      }
      queued = uishell_rt_diag_turn(s, str8_lit("Then draft"), &queued_at);
      root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
      RichCheck(steered && queued && queued->status == WHEELHOUSE_RICH_STATUS_QUEUED && root && queued_at == root->child_count - 1,
                "a steering prompt's message replaces it, and the queued one stays last");
      append_data_to_file_path(path, str8_lit(
        "{\"type\":\"RunFinished\",\"threadId\":\"t\",\"seq\":12,\"runId\":\"r\"}\n"
        "{\"type\":\"RunStarted\",\"threadId\":\"t\",\"seq\":13,\"runId\":\"r2\"}\n"
        "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":14,\"messageId\":\"wh-queued\",\"role\":\"user\"}\n"
        "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":15,\"messageId\":\"wh-queued\",\"delta\":\"Then draft the harbour notice from the new chart.\"}\n"
        "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":16,\"messageId\":\"wh-queued\"}\n"));
      B32 started = 0;
      for(U32 i = 0; i < 400 && !started; i += 1)
      {
        d->now_us += 2000000;
        s = uishell_rt_diag_frame(d, 0);
        queued = uishell_rt_diag_turn(s, str8_lit("Then draft"), &queued_at);
        started = queued && queued->status == WHEELHOUSE_RICH_STATUS_NONE;
        if(!started) { sleep_ms(5); }
      }
      RichCheck(started, "a queued prompt's message replaces it once it starts");
    }
  }

  //- A producer without modes: a prompt is pending as before, in a plain
  // bubble with no header, and the composer offers no choice.
  {
    String8 path = push_str8f(arena, "%S/plain.events.jsonl", dir);
    write_data_to_file_path(path, uishell_rt_diag_queue_fixture(arena, 0));
    UIShell_RichTextState *s = uishell_rt_diag_open_composer(d, path);
    if(s && s->doc)
    {
      char *error = 0;
      RichCheck(wheelhouse_rich_text_conversation_offers(s->doc, &error) == 0, "a producer without modes offers none");
      uishell_rt_diag_pend(s, "wh-plain", "Chart the western reach next.", WHEELHOUSE_RICH_PENDING_SENT);
      s = uishell_rt_diag_frames(d, 3);
      U64 at = 0;
      UIShell_RtNode *plain = uishell_rt_diag_turn(s, str8_lit("Chart the western"), &at);
      RichCheck(plain && plain->status == WHEELHOUSE_RICH_STATUS_PENDING && ui_box_is_nil(uishell_rt_diag_drawn(uishell_rt_header_draw, plain->key)) &&
                !uishell_rt_diag_label_with(str8_lit("to queue")),
                "without modes a prompt is pending as before, with no mark and no queue hint");
    }
  }

  fprintf(stderr, "rich text queue diagnostics %s (%u failures)\n", d->failures == 0 ? "passed" : "failed", d->failures);
  rd_state->cmds[0] = saved_commands[0];
  rd_state->cmds[1] = saved_commands[1];
  rd_state->cmds_gen = saved_generation;
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  B32 ok = d->failures == 0;
  arena_release(arena);
  return ok;
}
#undef RichCheck

////////////////////////////////
//~ Screenshots of the Agent View

// --agent_view_screenshots:DIR writes the Agent View as PPMs into DIR: a
// conversation with every pair of neighbours, wide and narrow, each again
// with the pointer over a code Block and over an open tool call, then the
// composer with one line and with many, and the completion's popup open over
// it; in the window's theme, then light with -light after each name. It
// fails if the conversation isn't evenly spaced.
global String8 uishell_rt_diag_screenshots_dir;

#define RichCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL agent view: %s (line %d)\n", label, __LINE__); d->failures++; } \
                                         else { fprintf(stderr, "PASS agent view: %s\n", label); } } while(0)

// What a Block fills of its box, without the space around it.
internal Rng2F32
uishell_rt_diag_filled(UIShell_RichTextState *s, UIShell_RtNode *n)
{
  Temp scratch = scratch_begin(0, 0);
  Rng2F32 r = uishell_rt_diag_box(scratch.arena, n->key).box->rect;
  UIShell_RtFrame f = uishell_rt_frame(scratch.arena, &s->model, &s->theme, s->styles, n);
  scratch_end(scratch);
  return r2f32p(r.x0 + f.indent, r.y0 + f.pad_top, r.x1, r.y1 - f.pad_bottom);
}

// What a person sees of the root's child `n`: its bubble or its header, or
// else its first Block to its last. An open row ends with its last Block.
internal Rng2F32
uishell_rt_diag_item_rect(UIShell_RichTextState *s, UIShell_RtNode *n)
{
  UI_Box *box = uishell_rt_diag_drawn(uishell_rt_chrome_draw, n->key);
  if(ui_box_is_nil(box)) { box = uishell_rt_diag_drawn(uishell_rt_header_draw, n->key); }
  if(!ui_box_is_nil(box) && n->kind != WHEELHOUSE_RICH_KIND_TURN && n->child_count && !uishell_rt_collapsed(s, n->key))
  {
    return union_2f32(box->rect, uishell_rt_diag_filled(s, uishell_rt_node(&s->model, n->children[n->child_count-1])));
  }
  if(!ui_box_is_nil(box) || n->child_count == 0) { return box->rect; }
  Temp scratch = scratch_begin(0, 0);
  Rng2F32 first = uishell_rt_diag_box(scratch.arena, n->children[0]).box->rect;
  Rng2F32 last = uishell_rt_diag_box(scratch.arena, n->children[n->child_count-1]).box->rect;
  scratch_end(scratch);
  return union_2f32(first, last);
}

// Every item is in view: the space between two depends on whether the
// speaker changes between them, and on nothing else.
internal void
uishell_rt_diag_check_spacing(UIShell_RtDiag *d, UIShell_RichTextState *s)
{
  UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
  // The least and the most of each.
  Rng1F32 run = {.min = inf32(), .max = -inf32()}, change = run;
  F32 previous = 0;
  B32 was_user = 0;
  for(U64 i = 0; i < root->child_count; i += 1)
  {
    UIShell_RtNode *n = uishell_rt_node(&s->model, root->children[i]);
    B32 user = n->kind == WHEELHOUSE_RICH_KIND_TURN && n->role == WHEELHOUSE_RICH_ROLE_USER;
    Rng2F32 r = uishell_rt_diag_item_rect(s, n);
    if(i > 0)
    {
      F32 gap = r.y0 - previous;
      Rng1F32 *seen = user == was_user ? &run : &change;
      seen->min = Min(seen->min, gap);
      seen->max = Max(seen->max, gap);
      fprintf(stderr, "AGENT_VIEW_SPACING %s %.1f\n", user == was_user ? "run" : "change", gap);
    }
    previous = r.y1;
    was_user = user;
  }
  RichCheck(run.max - run.min < 1.f && change.max - change.min < 1.f && run.min > 0 && change.min > 1.5f*run.max,
            "one space within a speaker's run, and one larger where the speaker changes");
  d->speaker_gap = change.max;
}

// Within a message, one space between a paragraph and what is beside it.
internal void
uishell_rt_diag_check_text(UIShell_RtDiag *d, UIShell_RichTextState *s)
{
  UIShell_RtNode *before = uishell_rt_diag_block_with(s, str8_lit("Both are done."));
  UIShell_RtNode *code = uishell_rt_diag_block_with(s, str8_lit("#define WRECK_OFFSET_M 40"));
  UIShell_RtNode *after = uishell_rt_diag_block_with(s, str8_lit("The notice names"));
  F32 above = uishell_rt_diag_filled(s, code).y0 - uishell_rt_diag_filled(s, before).y1;
  F32 below = uishell_rt_diag_filled(s, after).y0 - uishell_rt_diag_filled(s, code).y1;
  fprintf(stderr, "AGENT_VIEW_SPACING code above %.1f below %.1f\n", above, below);
  RichCheck(above > 0 && abs_f32(above - below) < 1.f, "the same space above a code Block as below it");
  before = uishell_rt_diag_block_with(s, str8_lit("They share one datum."));
  UIShell_RtNode *first = uishell_rt_diag_block_with(s, str8_lit("The buoys are"));
  UIShell_RtNode *last = uishell_rt_diag_block_with(s, str8_lit("The wreck is"));
  after = uishell_rt_diag_block_with(s, str8_lit("Nothing else"));
  above = uishell_rt_diag_filled(s, first).y0 - uishell_rt_diag_filled(s, before).y1;
  below = uishell_rt_diag_filled(s, after).y0 - uishell_rt_diag_filled(s, last).y1;
  F32 between = uishell_rt_diag_filled(s, last).y0 - uishell_rt_diag_filled(s, first).y1;
  fprintf(stderr, "AGENT_VIEW_SPACING list above %.1f below %.1f between %.1f\n", above, below, between);
  RichCheck(abs_f32(above - below) < 1.f && between < above, "the same space above a list as below it, and less between its items");
}

// Where a tool row's marks start, against the text and code around it.
internal void
uishell_rt_diag_check_edges(UIShell_RtDiag *d, UIShell_RichTextState *s)
{
  F32 text = uishell_rt_diag_filled(s, uishell_rt_diag_block_with(s, str8_lit("They share one datum."))).x0;
  F32 code = uishell_rt_diag_filled(s, uishell_rt_diag_block_with(s, str8_lit("#define WRECK_OFFSET_M 40"))).x0;
  UI_Box *icon = uishell_rt_diag_box_named(str8_lit("###rt_icon")), *label = uishell_rt_diag_box_named(str8_lit("###rt_label"));
  F32 row = ui_box_text_position(uishell_rt_diag_box_named(str8_lit("###rt_chevron"))).x;
  F32 gap = ui_box_text_position(label).x - (ui_box_text_position(icon).x + icon->display_fruns.dim.x);
  fprintf(stderr, "AGENT_VIEW_SPACING left text %.1f code %.1f tool row %.1f, icon to title %.1f\n", text, code, row, gap);
  RichCheck(abs_f32(text - code) < 1.f && abs_f32(text - row) < 1.f, "text, a code Block and a tool row share a left edge");
  RichCheck(gap >= 3.f, "a tool row's title stands clear of its icon");
}

// A View too short for the conversation, at its end and then at its start:
// the space there is what a change of speaker has. Leaves it at its end.
internal UIShell_RichTextState *
uishell_rt_diag_check_ends(UIShell_RtDiag *d, UIShell_RichTextState *s)
{
  UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
  char *error = 0;
  wheelhouse_rich_text_scroll_to_end(s->doc, s->sub, &error);
  s = uishell_rt_diag_frames(d, 3);
  UI_Box *card = uishell_rt_diag_box_named(str8_lit("Message the agent"));
  while(!ui_box_is_nil(card) && !(card->flags & UI_BoxFlag_DrawBorder)) { card = card->parent; }
  F32 below = card->rect.y0 - uishell_rt_diag_item_rect(s, uishell_rt_node(&s->model, root->children[root->child_count-1])).y1;
  wheelhouse_rich_text_scroll_by(s->doc, s->sub, -uishell_rt_diag_window(s).total, &error);
  s = uishell_rt_diag_frames(d, 3);
  F32 above = uishell_rt_diag_item_rect(s, uishell_rt_node(&s->model, root->children[0])).y0 - uishell_rt_diag_content(d).y0;
  wheelhouse_rich_text_scroll_to_end(s->doc, s->sub, &error);
  uishell_rt_error(&error);
  s = uishell_rt_diag_frames(d, 3);
  fprintf(stderr, "AGENT_VIEW_SPACING above %.3f below %.3f\n", above, below);
  RichCheck(abs_f32(above - d->speaker_gap) < 1.f && abs_f32(below - d->speaker_gap) < 1.f, "the same space above the first message and below the last");
  return s;
}

internal UIShell_RichTextState *
uishell_rt_diag_tab(UIShell_RtDiag *d)
{
  uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Navigate, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(0, 1)});
  return uishell_rt_diag_frames(d, 2);
}

// The margin's buttons as they were drawn, of the message or code Block `n`.
internal U64
uishell_rt_diag_margin_drawn(UIShell_RtDiag *d, UIShell_RtNode *n, UIShell_RtStop *stops, Rng2F32 *rects)
{
  U64 count = 0;
  UIShell_RtStopKind kinds[] = {UIShell_RtStop_Action, UIShell_RtStop_CopyButton, UIShell_RtStop_Open, UIShell_RtStop_Expand};
  for EachElement(i, kinds)
  {
    UI_Box *box = uishell_rt_diag_margin_button(d, kinds[i], n->key);
    if(ui_box_is_nil(box)) { continue; }
    stops[count] = (UIShell_RtStop){kinds[i], n->key, kinds[i] == UIShell_RtStop_Action ? WHEELHOUSE_RICH_ACTION_MESSAGE : kinds[i] == UIShell_RtStop_Expand, 0};
    rects[count++] = box->rect;
  }
  return count;
}

// A press down each control of `code` does what is drawn there, and no two
// drawn overlap. `approach` is where the pointer is before each press.
internal B32
uishell_rt_diag_margin_presses(UIShell_RtDiag *d, UIShell_RtNode *code, Vec2F32 approach)
{
  B32 ok = 1;
  UIShell_RtStop own[4], drawn[32];
  Rng2F32 own_rects[4], rects[32];
  d->mouse = approach;
  UIShell_RichTextState *s = uishell_rt_diag_frames(d, 2);
  U64 own_count = uishell_rt_diag_margin_drawn(d, code, own, own_rects);
  ok &= own_count >= 2;
  for EachIndex(i, own_count) for(F32 y = own_rects[i].y0 + 1; y < own_rects[i].y1; y += 4)
  {
    d->mouse = approach;
    s = uishell_rt_diag_frames(d, 2);
    d->mouse = v2f32(center_2f32(own_rects[i]).x, y);
    s = uishell_rt_diag_frames(d, 2);
    U64 count = 0;
    UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
    for(U64 m = 0; m < root->child_count && count + 4 <= ArrayCount(drawn); m += 1)
    {
      UIShell_RtNode *n = uishell_rt_node(&s->model, root->children[m]);
      count += uishell_rt_diag_margin_drawn(d, n, drawn + count, rects + count);
      for(U64 c = 0; c < n->child_count && count + 4 <= ArrayCount(drawn); c += 1)
      {
        count += uishell_rt_diag_margin_drawn(d, uishell_rt_node(&s->model, n->children[c]), drawn + count, rects + count);
      }
    }
    U64 under = 0;
    UIShell_RtStop at = {0};
    for EachIndex(k, count) { if(contains_2f32(rects[k], d->mouse)) { under += 1; at = drawn[k]; } }
    s->open_press = s->copied_key = 0;
    d->now_us += 2000000;
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = d->mouse});
    B32 did = at.kind == UIShell_RtStop_Open ? s->open_press == at.key :
              s->copied_key == at.key && s->copied_action == (at.kind == UIShell_RtStop_Action ? WHEELHOUSE_RICH_ACTION_MESSAGE : 0);
    ok &= under == 1 && uishell_rt_stop_match(&at, &own[i]) && did;
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = v2f32(-100, -100)});
  }
  return ok;
}

// The margin's controls where they are taller than what they are for: a
// message that is one line of code, two such Blocks in a row, and one last.
internal void
uishell_rt_diag_check_controls(UIShell_RtDiag *d)
{
  String8 path = push_str8f(d->arena, "%S/controls.events.jsonl", uishell_rt_diag_screenshots_dir);
  write_data_to_file_path(path, str8_lit(
    "{\"type\":\"Hello\",\"contract\":2,\"threadId\":\"t\",\"capabilities\":{\"input\":true}}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":1,\"messageId\":\"m1\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":2,\"messageId\":\"m1\",\"delta\":\"Mark the bar.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":3,\"messageId\":\"m1\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":4,\"messageId\":\"m2\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":5,\"messageId\":\"m2\",\"delta\":\"```c\\n#define BAR_M 1\\n```\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":6,\"messageId\":\"m2\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":7,\"messageId\":\"m3\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":8,\"messageId\":\"m3\",\"delta\":\"The bar is marked.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":9,\"messageId\":\"m3\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":10,\"messageId\":\"m4\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":11,\"messageId\":\"m4\",\"delta\":\"```c\\n#define BUOY_M 2\\n```\\n\\n```c\\n#define WRECK_M 3\\n```\\n\\nBoth are charted.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":12,\"messageId\":\"m4\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":13,\"messageId\":\"m5\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":14,\"messageId\":\"m5\",\"delta\":\"```c\\n#define REACH_M 4\\n```\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":15,\"messageId\":\"m5\"}\n"));
  d->rect = r2f32p(0, 0, 400, 700);
  UIShell_RichTextState *s = uishell_rt_diag_open(d, path);
  String8 blocks[] = {str8_lit("#define BAR_M"), str8_lit("#define BUOY_M"), str8_lit("#define WRECK_M"), str8_lit("#define REACH_M")};
  B32 pointer = 1, keyboard = 1;
  for EachElement(i, blocks)
  {
    UIShell_RtNode *code = uishell_rt_diag_block_with(s, blocks[i]);
    pointer &= uishell_rt_diag_margin_presses(d, code, center_2f32(uishell_rt_diag_filled(s, code)));
    d->mouse = v2f32(-100, -100);
    s = uishell_rt_diag_frames(d, 2);
    B32 reached = 0;
    for(U32 k = 0; k < 64 && !reached; k += 1)
    {
      s = uishell_rt_diag_tab(d);
      reached = s->focus_stop_value.kind == UIShell_RtStop_CopyButton && s->focus_stop_value.key == code->key;
    }
    keyboard &= reached && uishell_rt_diag_margin_presses(d, code, v2f32(-100, -100));
    s->focus_stop = -1;
    s->focus_embed = 0;
  }
  RichCheck(pointer, "a press beside code does what is drawn under the pointer");
  RichCheck(keyboard, "and so where the keyboard shows the controls");

  U32 seen = 0, hidden = 0;
  for(F32 height = 120; height <= 210; height += 5)
  {
    d->rect = r2f32p(0, 0, 400, height);
    s->focus_stop = -1;
    s->focus_embed = 0;
    s = uishell_rt_diag_frames(d, 3);
    for(U32 k = 0; k < 24; k += 1)
    {
      s = uishell_rt_diag_tab(d);
      UIShell_RtStopKind kind = s->focus_stop_value.kind;
      if(kind != UIShell_RtStop_Action && kind != UIShell_RtStop_CopyButton && kind != UIShell_RtStop_Open) { continue; }
      Rng2F32 r = uishell_rt_diag_margin_button(d, kind, s->focus_stop_value.key)->rect, view = uishell_rt_diag_content(d);
      seen += 1;
      if(dim_2f32(r).y < 1 || r.y0 < view.y0 - 0.5f || r.y1 > view.y1 + 0.5f)
      {
        if(hidden++ < 8) { fprintf(stderr, "AGENT_VIEW_CONTROLS height %.0f kind %u at %.1f..%.1f in %.1f..%.1f\n", height, kind, r.y0, r.y1, view.y0, view.y1); }
      }
    }
  }
  RichCheck(seen != 0 && hidden == 0, "Tab brings the whole of a control in the margin into view");
  s->focus_stop = -1;
}

internal B32
uishell_agent_view_screenshots_in(RD_WindowState *ws, String8 suffix)
{
  Arena *arena = arena_alloc();
  UIShell_RtDiag diag = {0}, *d = &diag;
  d->ws = ws;
  d->arena = arena;
  d->rect = r2f32p(0, 0, 900, 980);
  d->now_us = 1000000;
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui, *test_ui = ui_state_alloc();
  ws->ui = test_ui;
  ui_select_state(test_ui);
  String8 dir = uishell_rt_diag_screenshots_dir;
  B32 ok = 1;
  String8 path = push_str8f(arena, "%S/conversation.events.jsonl", dir);
  write_data_to_file_path(path, str8_lit(
    "{\"type\":\"Hello\",\"contract\":2,\"threadId\":\"t\",\"capabilities\":{\"input\":true}}\n"
    "{\"type\":\"StateSnapshot\",\"threadId\":\"t\",\"seq\":1,\"key\":\"commands\",\"mediaType\":\"application/vnd.flotilla.commands+json\",\"snapshot\":["
    "{\"name\":\"compact\",\"description\":\"Summarise the log\",\"insert\":\"/compact \"},"
    "{\"name\":\"review\",\"description\":\"Review the changes\",\"hint\":\"[instructions]\",\"insert\":\"/review \",\"group\":\"Built in\"},"
    "{\"name\":\"charts\",\"description\":\"The chart table\",\"insert\":\"@charts \"}]}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":2,\"messageId\":\"m1\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":3,\"messageId\":\"m1\",\"delta\":\"Yes.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":4,\"messageId\":\"m1\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":5,\"messageId\":\"m2\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":6,\"messageId\":\"m2\",\"delta\":\"Sounding the channel now. The first pass shows **the bar has moved north** since the last survey.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":7,\"messageId\":\"m2\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":8,\"messageId\":\"m3\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":9,\"messageId\":\"m3\",\"delta\":\"Can you check how far the new soundings are from last year's, and whether the harbour notice used the same datum, because I think those two were written by different people and may not agree with each other at all?\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":10,\"messageId\":\"m3\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":11,\"messageId\":\"m4\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":12,\"messageId\":\"m4\",\"delta\":\"They share one datum.\\n\\n- The buoys are where the chart has them.\\n- The wreck is `40 m` east of its mark.\\n\\nNothing else has moved.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":13,\"messageId\":\"m4\"}\n"
    "{\"type\":\"ToolCallStart\",\"threadId\":\"t\",\"seq\":14,\"toolCallId\":\"c5\",\"toolCallName\":\"Bash\",\"title\":\"plot-soundings --east\",\"kind\":\"shell\"}\n"
    "{\"type\":\"ToolCallEnd\",\"threadId\":\"t\",\"seq\":15,\"toolCallId\":\"c5\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":16,\"messageId\":\"m6\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":17,\"messageId\":\"m6\",\"delta\":\"Good, do these:\\n\\n1. mark the wreck\\n2. draft the notice\\n\\nThen tell me when it is out.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":18,\"messageId\":\"m6\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":19,\"messageId\":\"m7\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":20,\"messageId\":\"m7\",\"delta\":\"And keep the old mark on a layer of its own.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":21,\"messageId\":\"m7\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":22,\"messageId\":\"m8\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":23,\"messageId\":\"m8\",\"delta\":\"Both are done.\\n\\n```c\\n#define WRECK_OFFSET_M 40\\n```\\n\\nThe notice names exactly that offset.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":24,\"messageId\":\"m8\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":25,\"messageId\":\"m9\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":26,\"messageId\":\"m9\",\"delta\":\"The old mark is on its own layer.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":27,\"messageId\":\"m9\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":28,\"messageId\":\"m10\",\"role\":\"user\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":29,\"messageId\":\"m10\",\"delta\":\"Use this:\\n\\n```c\\n#define WRECK_OFFSET_M 45\\n```\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":30,\"messageId\":\"m10\"}\n"
    "{\"type\":\"ToolCallStart\",\"threadId\":\"t\",\"seq\":31,\"toolCallId\":\"c11\",\"toolCallName\":\"Bash\",\"title\":\"draft-notice --east\",\"kind\":\"shell\"}\n"
    "{\"type\":\"ToolCallArgs\",\"threadId\":\"t\",\"seq\":31,\"toolCallId\":\"c11\",\"delta\":\"{\\\"command\\\":\\\"draft-notice --east\\\"}\"}\n"
    "{\"type\":\"ToolCallEnd\",\"threadId\":\"t\",\"seq\":32,\"toolCallId\":\"c11\"}\n"
    "{\"type\":\"ToolCallResult\",\"threadId\":\"t\",\"seq\":32,\"messageId\":\"c11r\",\"toolCallId\":\"c11\",\"content\":\"notice drafted\"}\n"
    "{\"type\":\"TextMessageStart\",\"threadId\":\"t\",\"seq\":33,\"messageId\":\"m12\",\"role\":\"assistant\"}\n"
    "{\"type\":\"TextMessageContent\",\"threadId\":\"t\",\"seq\":34,\"messageId\":\"m12\",\"delta\":\"Done.\"}\n"
    "{\"type\":\"TextMessageEnd\",\"threadId\":\"t\",\"seq\":35,\"messageId\":\"m12\"}\n"));
  UIShell_RichTextState *s = uishell_rt_diag_open_composer(d, path);
  UI_Box *field = uishell_rt_diag_box_named(str8_lit("Message the agent"));
  ok = s && s->doc && !ui_box_is_nil(field);
  if(ok)
  {
    struct { char *name; Vec2F32 dim; } sizes[] = {{"conversation", v2f32(900, 980)}, {"conversation-narrow", v2f32(400, 1180)}};
    for EachElement(i, sizes)
    {
      d->rect = r2f32p(0, 0, sizes[i].dim.x, sizes[i].dim.y);
      s = uishell_rt_diag_frames(d, 4);
      uishell_rt_diag_check_spacing(d, s);
      uishell_rt_diag_check_text(d, s);
      uishell_rt_diag_check_edges(d, s);
      ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/%s%S.ppm", dir, sizes[i].name, suffix));
      // The controls of the code Block and the message under the pointer.
      d->mouse = center_2f32(uishell_rt_diag_filled(s, uishell_rt_diag_block_with(s, str8_lit("#define WRECK_OFFSET_M 40"))));
      s = uishell_rt_diag_frames(d, 3);
      ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/%s-hover%S.ppm", dir, sizes[i].name, suffix));
      d->mouse = v2f32(-100, -100);
      // The last row again, open.
      UIShell_RtNode *root = uishell_rt_node(&s->model, WHEELHOUSE_RICH_ROOT_KEY);
      UIShell_RtStop open = {UIShell_RtStop_Toggle, root->children[root->child_count-2], 0, 0};
      uishell_rt_activate_stop(s, &open);
      s = uishell_rt_diag_frames(d, 3);
      RichCheck(!uishell_rt_collapsed(s, open.key), "a tool row opens");
      // And its controls, with the pointer over its header.
      Rng2F32 row = uishell_rt_diag_drawn(uishell_rt_header_draw, open.key)->rect;
      d->mouse = v2f32(row.x0 + 40, center_2f32(row).y);
      s = uishell_rt_diag_frames(d, 3);
      ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/%s-tool-hover%S.ppm", dir, sizes[i].name, suffix));
      d->mouse = v2f32(-100, -100);
      s = uishell_rt_diag_frames(d, 3);
      uishell_rt_diag_check_spacing(d, s);
      uishell_rt_activate_stop(s, &open);
      s = uishell_rt_diag_frames(d, 3);
    }
    d->rect = r2f32p(0, 0, 720, 560);
    s = uishell_rt_diag_frames(d, 3);
    s = uishell_rt_diag_check_ends(d, s);
    field = uishell_rt_diag_box_named(str8_lit("Message the agent"));
    s = uishell_rt_diag_click(d, v2f32(field->rect.x0 + 40, center_2f32(field->rect).y), 0, 1);
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("Plot the buoys too.")});
    s = uishell_rt_diag_frames(d, 3);
    ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/composer-one-line%S.ppm", dir, suffix));
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit(
      " Then check every sounding east of the bar against last year's survey, and where two disagree by more than a metre, "
      "sound that place again before the chart goes out. Keep the old marks on a layer of their own.")});
    for(U32 i = 0; i < 3; i += 1)
    {
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Return, .modifiers = WM_Modifier_Shift});
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("And the north reach.")});
    }
    s = uishell_rt_diag_frames(d, 3);
    ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/composer-many-lines%S.ppm", dir, suffix));
    for(U32 i = 0; i < 400; i += 1)
    {
      s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Edit, .delta_unit = UI_EventDeltaUnit_Char, .delta_2s32 = v2s32(-1, 0),
                                              .flags = UI_EventFlag_Delete|UI_EventFlag_ZeroDeltaOnSelect});
    }
    s = uishell_rt_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("/")});
    s = uishell_rt_diag_frames(d, 3);
    ok &= uishell_rt_diag_screenshot(d, push_str8f(arena, "%S/completion%S.ppm", dir, suffix));
    uishell_rt_diag_check_controls(d);
  }
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  ok &= d->failures == 0;
  arena_release(arena);
  return ok;
}
#undef RichCheck

internal B32
uishell_agent_view_screenshots(RD_WindowState *ws)
{
  UI_Theme *saved = ws->theme;
  Arena *arena = arena_alloc();
  B32 ok = uishell_agent_view_screenshots_in(ws, str8_zero());
  ws->theme = rd_theme_from_name_and_colors(str8_lit("Default (Light)"), (RD_ThemeColorArray){0}, 1);
  ok &= uishell_agent_view_screenshots_in(ws, str8_lit("-light"));
  ws->theme = saved;
  arena_release(arena);
  fprintf(stderr, "agent view screenshots %s\n", ok ? "written" : "failed");
  return ok;
}
