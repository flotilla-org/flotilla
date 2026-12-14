// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Text view checks (#622), headless: the per-line token lookup against the
// linear scan it replaced, the scope tree on unbalanced brackets, and the
// timing test: a 10k-line file scrolled to its end a wheel notch a frame,
// its frame costs printed as TEXT_VIEW_BENCH. Then the visual lines that
// file's View keeps (#890): how many each frame lays out as it scrolls, as
// the file grows, as the View narrows and as the file is rewritten,
// printed as TEXT_VIEW_LAYOUT.

#define TextCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL text view: %s (line %d)\n", label, __LINE__); failures++; } \
                                         else { fprintf(stderr, "PASS text view: %s\n", label); } } while(0)

// Lexed in the artifact cache's threads: waits for it, as a View's frames do.
internal TXT_TextInfo
uishell_text_diag_info(Access *access, C_Key key, TXT_LangKind lang, U64 lines)
{
  TXT_TextInfo info = {0};
  for(U32 i = 0; i < 2000; i += 1)
  {
    U128 hash = {0};
    info = txt_text_info_from_key_lang(access, key, lang, &hash);
    if(info.lines_count >= lines) { break; }
    sleep_ms(5);
  }
  return info;
}

internal String8
uishell_text_diag_rust(Arena *arena, U64 lines)
{
  String8List out = {0};
  for(U64 i = 0; out.node_count < lines; i += 1)
  {
    switch(i % 9)
    {
      case 0: str8_list_pushf(arena, &out, "/* berth %llu: a block comment\n", (unsigned long long)i); break;
      case 1: str8_list_pushf(arena, &out, "   that spans two lines */\n"); break;
      case 2: str8_list_pushf(arena, &out, "fn berth_%llu(tide: u32, name: &str) -> Option<u64> {\n", (unsigned long long)i); break;
      case 3: str8_list_pushf(arena, &out, "    let moored = \"hawser {}\".replace(\"{}\", name); // a line comment\n"); break;
      case 4: str8_list_pushf(arena, &out, "\n"); break;
      case 5: str8_list_pushf(arena, &out, "    if tide > %llu { return Some(tide as u64 * 0x%llx); }\n", (unsigned long long)i, (unsigned long long)i); break;
      case 6: str8_list_pushf(arena, &out, "\t\tlet capstan = [1, 2, 3].iter().map(|x| x * 2).collect::<Vec<_>>();\r\n"); break;
      case 7: str8_list_pushf(arena, &out, "    None\n"); break;
      case 8: str8_list_pushf(arena, &out, "}\n"); break;
    }
  }
  return str8_list_join(arena, &out, 0);
}

typedef struct UIShell_TextDiagFrame UIShell_TextDiagFrame;
struct UIShell_TextDiagFrame
{
  U64 took_us;
  U64 laid_out;
};

// One frame of the text View at `address`, in `rect`, given `events`.
internal UIShell_TextDiagFrame
uishell_text_diag_frame(RD_WindowState *ws, RD_PanelAddress panel, RD_ViewAddress address, Rng2F32 rect, UI_EventList *events)
{
  UIShell_TextDiagFrame result = {0};
  UI_AnimationInfo animation = {0};
  U64 laid_out_before = uishell_text_visual_lines_laid_out;
  U64 begin = now_time_us();
  ui_begin_build(ws->os, events, &ws->ui->icon_info, ws->theme, &animation, 1.f/60, 1.f/60);
  ui_state->mouse = center_2f32(rect);
  UIShell_RegsScope(.window = ws->cfg_id, .panel = panel, .tab = address, .view = address)
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12)
  {
    wh_view_ui_direct(wh_renderer_from_name(str8_lit("text")), address, rect);
  }
  ui_end_build();
  result.took_us = now_time_us() - begin;
  result.laid_out = uishell_text_visual_lines_laid_out - laid_out_before;
  MemoryZeroStruct(&rd_state->cmds[0]);
  return result;
}

// Whether the last frame's bar counts `lines` lines.
internal B32
uishell_text_diag_shows_lines(U64 lines)
{
  Temp scratch = scratch_begin(0, 0);
  String8 count = push_str8f(scratch.arena, "%llu lines", (unsigned long long)lines);
  B32 result = 0;
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b) && !result; b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    result = str8_match(ui_box_display_string(b), count, 0);
  }
  scratch_end(scratch);
  return result;
}

// The layout checks' state, from one frame's step to the next.
#define UISHELL_TEXT_DIAG_APPENDED 100
typedef enum UIShell_TextDiagPhase
{
  UIShell_TextDiagPhase_Loading,
  UIShell_TextDiagPhase_Scrolling,
  UIShell_TextDiagPhase_Append,
  UIShell_TextDiagPhase_AfterAppend,
  UIShell_TextDiagPhase_Partial,
  UIShell_TextDiagPhase_Finished,
  UIShell_TextDiagPhase_Narrowed,
  UIShell_TextDiagPhase_AfterNarrowed,
  UIShell_TextDiagPhase_Edited,
  UIShell_TextDiagPhase_Shrunk,
  UIShell_TextDiagPhase_COUNT
}
UIShell_TextDiagPhase;

typedef struct UIShell_TextDiagLayout UIShell_TextDiagLayout;
struct UIShell_TextDiagLayout
{
  Arena *arena;
  String8 path;
  String8 tail;
  U64 line_count;
  RD_PanelAddress panel;
  RD_ViewAddress address;
  UI_State *ui;
  UIShell_TextDiagPhase phase;
  U64 frames;
  U64 deadline_us;
  U64 laid_out[UIShell_TextDiagPhase_COUNT];
  B32 shown[UIShell_TextDiagPhase_COUNT];
  U32 failures;
};
global UIShell_TextDiagLayout uishell_text_diag_layout = {0};

internal void
uishell_text_diag_next(UIShell_TextDiagLayout *S, UIShell_TextDiagPhase phase)
{
  S->phase = phase;
  S->frames = 0;
  S->deadline_us = now_time_us() + 20000000;
}

internal B32 uishell_text_view_layout_step(RD_WindowState *ws);

internal B32
uishell_text_view_diagnostics(RD_WindowState *ws)
{
  if(uishell_text_diag_layout.phase != UIShell_TextDiagPhase_Loading) { return uishell_text_view_layout_step(ws); }
  Arena *arena = arena_alloc();
  U32 failures = 0;
  Access *access = access_open();
  C_Root root = c_root_alloc();

  //- The lookup gives every line the tokens the linear scan gives it.
  {
    struct { String8 text; TXT_LangKind lang; } cases[] =
    {
      {uishell_text_diag_rust(arena, 400), TXT_LangKind_Rust},
      {str8_lit("int a; /* one\ntwo\n\nthree */ int b;\n\n\"s\\\"\"\n// end"), TXT_LangKind_C},
      {str8_lit("\n\n\nx\n"), TXT_LangKind_C},
      {str8_lit("const tide = 3;\r\nconst berth = \"a\r\nb\";\r\n"), TXT_LangKind_Zig},
    };
    U64 lines = 0, agree = 0;
    for EachElement(c, cases)
    {
      C_Key key = c_key_make(root, c_id_make(c, 1));
      c_submit_data(key, 0, cases[c].text);
      TXT_TextInfo info = uishell_text_diag_info(access, key, cases[c].lang, 1);
      for(S64 line = 0; line <= (S64)info.lines_count + 1; line += 1)
      {
        TXT_TokenArray fast = txt_token_array_from_info_line_num(&info, line);
        TXT_TokenArray slow = txt_token_array_from_info_line_num__linear_scan(&info, line);
        lines += 1;
        agree += fast.v == slow.v && fast.count == slow.count;
      }
    }
    fprintf(stderr, "TEXT_VIEW_LOOKUP lines=%llu agree=%llu\n", (unsigned long long)lines, (unsigned long long)agree);
    TextCheck(lines > 400 && agree == lines, "the binary search finds each line's tokens, as the linear scan does");
  }

  //- Brackets that don't balance: only what has a scope gets a point.
  {
    C_Key key = c_key_make(root, c_id_make(100, 1));
    c_submit_data(key, 0, str8_lit("} ) ] fn tide() { [ ( ) }\n"));
    TXT_TextInfo info = uishell_text_diag_info(access, key, TXT_LangKind_Rust, 1);
    B32 in_range = 1;
    for(U64 i = 0; i < info.scope_pts.count; i += 1) { in_range &= info.scope_pts.v[i].scope_idx < info.scope_nodes.count; }
    fprintf(stderr, "TEXT_VIEW_SCOPES points=%llu nodes=%llu\n", (unsigned long long)info.scope_pts.count, (unsigned long long)info.scope_nodes.count);
    TextCheck(info.scope_nodes.count == 4 && info.scope_pts.count == 7 && in_range, "stray closers leave no scope points");
    TXT_ScopeNode *unclosed = txt_scope_node_from_info_num(&info, 2);
    TextCheck(unclosed->token_idx_range.max == info.tokens.count-1, "a scope never closed runs to the last token");
  }

  //- Timing: a 10k-line file, scrolled to its end.
  {
    String8 dir = str8_chop_last_slash(uishell_launch_user_path);
    if(dir.size == 0) { dir = get_current_path(arena); }
    String8 path = push_str8f(arena, "%S/text-view-large.rs", dir);
    U64 line_count = 10000;
    write_data_to_file_path(path, uishell_text_diag_rust(arena, line_count));
    CFG_Node *window = cfg_node_from_id(ws->cfg_id);
    CFG_Node *host = cfg_node_new(rd_state->cfg, window, str8_lit("workspace"));
    RD_PanelAddress panel = rd_fixture_leaf(rd_fixture_owner(host));
    CFG_Node *view = rd_fixture_view(panel, str8_lit("text"), rd_eval_string_from_file_path(arena, path), 1);
    RD_ViewAddress address = rd_view_address_from_cfg(view);
    UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui, *test_ui = ui_state_alloc();
    ws->ui = test_ui;
    ui_select_state(test_ui);
    Rng2F32 rect = r2f32p(0, 0, 1200, 900);
    U64 cap = 20000, frames = 0, now_us = 1000000;
    U64 *frame_us = push_array(arena, U64, cap);
    S64 top = 0, last_top = -1;
    U32 still = 0;
    B32 loaded = 0;
    U64 laid_out_loading = 0, laid_out_scrolling = 0;
    for(U64 i = 0; i < cap + 2000 && frames < cap; i += 1)
    {
      // A wheel notch a frame, once it has loaded.
      UI_EventNode node = {.v = (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(rect), .delta_2f32 = v2f32(0, 1), .timestamp_us = now_us += 16667}};
      UI_EventList events = {&node, &node, 1}, none = {0};
      UIShell_TextDiagFrame frame = uishell_text_diag_frame(ws, panel, address, rect, loaded ? &events : &none);
      top = rd_view_state_from_view(address, 0)->scroll_pos.y.idx;
      if(!loaded)
      {
        laid_out_loading += frame.laid_out;
        // Loaded once the bar counts the file's lines: one more than it
        // ends, after its last newline.
        loaded = uishell_text_diag_shows_lines(line_count+1);
        if(!loaded) { sleep_ms(5); }
        continue;
      }
      laid_out_scrolling += frame.laid_out;
      frame_us[frames++] = frame.took_us;
      still = top == last_top ? still + 1 : 0;
      last_top = top;
      if(still >= 30) { break; }
    }
    // The first and last 60 frames, before sorting: the file's top and end.
    U64 total_us = 0, start_us = 0, end_us = 0, edge_frames = Min(frames, 60);
    for(U64 i = 0; i < frames; i += 1) { total_us += frame_us[i]; }
    for(U64 i = 0; i < edge_frames; i += 1) { start_us += frame_us[i]; end_us += frame_us[frames-1-i]; }
    U64 start_mean = edge_frames ? start_us/edge_frames : 0, end_mean = edge_frames ? end_us/edge_frames : 0;
    qsort(frame_us, frames, sizeof(U64), uishell_rt_diag_u64_compare);
    U64 p50 = frames ? frame_us[frames/2] : 0, p95 = frames ? frame_us[frames*95/100] : 0, max = frames ? frame_us[frames-1] : 0;
    printf("TEXT_VIEW_BENCH build=%s lines=%llu frames=%llu top=%lld frame_us_p50=%llu frame_us_p95=%llu frame_us_max=%llu frame_us_at_start=%llu frame_us_at_end=%llu frame_us_total=%llu\n",
           BUILD_DEBUG ? "debug" : "release", (unsigned long long)line_count, (unsigned long long)frames, (long long)top,
           (unsigned long long)p50, (unsigned long long)p95, (unsigned long long)max, (unsigned long long)start_mean, (unsigned long long)end_mean, (unsigned long long)total_us);
    TextCheck(loaded, "the 10k-line file opens in the text view");
    TextCheck(top > (S64)line_count - 100, "the wheel scrolls it to its end");
    
    //- The visual lines it keeps (#890): the rest runs a step a frame
    // (uishell_text_view_layout_step), as the file's size, in its View's
    // range, is read once a frame.
    UIShell_TextDiagLayout *S = &uishell_text_diag_layout;
    S->arena = arena_alloc();
    S->path = push_str8_copy(S->arena, path);
    S->line_count = line_count;
    S->panel = panel;
    S->address = address;
    S->ui = test_ui;
    S->laid_out[UIShell_TextDiagPhase_Loading] = laid_out_loading;
    S->laid_out[UIShell_TextDiagPhase_Scrolling] = laid_out_scrolling;
    S->tail = uishell_text_diag_rust(S->arena, UISHELL_TEXT_DIAG_APPENDED);
    append_data_to_file_path(path, S->tail);
    uishell_text_diag_next(S, UIShell_TextDiagPhase_Append);
    ws->ui = saved_window_ui;
    ui_select_state(saved_ui);
  }

  c_root_release(root);
  access_close(access);
  arena_release(arena);
  uishell_text_diag_layout.failures = failures;
  rd_state->frame_diagnostic_defer = 1;
  return 1;
}

internal B32
uishell_text_view_layout_step(RD_WindowState *ws)
{
  UIShell_TextDiagLayout *S = &uishell_text_diag_layout;
  // TextCheck counts into a local `failures`: carried in from the first
  // pass and the steps before, and stored back for the steps after.
  U32 failures = S->failures;
  U64 lines = S->line_count, appended = UISHELL_TEXT_DIAG_APPENDED;
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui;
  ws->ui = S->ui;
  ui_select_state(S->ui);
  Rng2F32 rect = r2f32p(0, 0, S->phase >= UIShell_TextDiagPhase_Narrowed ? 700 : 1200, 900);
  UI_EventList none = {0};
  U64 laid_out = uishell_text_diag_frame(ws, S->panel, S->address, rect, &none).laid_out;
  S->laid_out[S->phase] += laid_out;
  S->frames += 1;
  B32 timed_out = now_time_us() > S->deadline_us;
  B32 done = 0;
  switch(S->phase)
  {
    default:{}break;
    case UIShell_TextDiagPhase_Append:
    {
      S->shown[S->phase] = uishell_text_diag_shows_lines(lines+appended+1);
      if(S->shown[S->phase] || timed_out) { uishell_text_diag_next(S, UIShell_TextDiagPhase_AfterAppend); }
    }break;
    case UIShell_TextDiagPhase_AfterAppend:
    {
      if(S->frames == 10)
      {
        // A line written in two parts: its first part keeps the line count,
        // so the step ends with the frame that lays it out.
        append_data_to_file_path(S->path, str8_lit("// partial"));
        uishell_text_diag_next(S, UIShell_TextDiagPhase_Partial);
      }
    }break;
    case UIShell_TextDiagPhase_Partial:
    {
      S->shown[S->phase] = laid_out != 0;
      if(S->shown[S->phase] || timed_out)
      {
        append_data_to_file_path(S->path, str8_lit(" line\n"));
        uishell_text_diag_next(S, UIShell_TextDiagPhase_Finished);
      }
    }break;
    case UIShell_TextDiagPhase_Finished:
    {
      S->shown[S->phase] = uishell_text_diag_shows_lines(lines+appended+2);
      if(S->shown[S->phase] || timed_out) { uishell_text_diag_next(S, UIShell_TextDiagPhase_Narrowed); }
    }break;
    case UIShell_TextDiagPhase_Narrowed:
    {
      uishell_text_diag_next(S, UIShell_TextDiagPhase_AfterNarrowed);
    }break;
    case UIShell_TextDiagPhase_AfterNarrowed:
    {
      // One byte changed in place, with a line appended: it grew, but its
      // old bytes changed.
      Temp scratch = scratch_begin(0, 0);
      String8 edited = push_str8_cat(scratch.arena, uishell_text_diag_rust(scratch.arena, lines), S->tail);
      edited = push_str8_cat(scratch.arena, edited, str8_lit("// partial line\n// one more\n"));
      edited.str[3] = 'B';
      write_data_to_file_path(S->path, edited);
      scratch_end(scratch);
      uishell_text_diag_next(S, UIShell_TextDiagPhase_Edited);
    }break;
    case UIShell_TextDiagPhase_Edited:
    {
      S->shown[S->phase] = uishell_text_diag_shows_lines(lines+appended+3);
      if(S->shown[S->phase] || timed_out)
      {
        Temp scratch = scratch_begin(0, 0);
        write_data_to_file_path(S->path, uishell_text_diag_rust(scratch.arena, lines));
        scratch_end(scratch);
        uishell_text_diag_next(S, UIShell_TextDiagPhase_Shrunk);
      }
    }break;
    case UIShell_TextDiagPhase_Shrunk:
    {
      S->shown[S->phase] = uishell_text_diag_shows_lines(lines+1);
      done = S->shown[S->phase] || timed_out;
    }break;
  }
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  if(done)
  {
    U64 *n = S->laid_out;
    printf("TEXT_VIEW_LAYOUT lines=%llu loading=%llu scrolling=%llu append=%llu after_append=%llu partial=%llu finished=%llu narrowed=%llu after_narrowed=%llu edited=%llu shrunk=%llu\n",
           (unsigned long long)lines, (unsigned long long)n[UIShell_TextDiagPhase_Loading], (unsigned long long)n[UIShell_TextDiagPhase_Scrolling],
           (unsigned long long)n[UIShell_TextDiagPhase_Append], (unsigned long long)n[UIShell_TextDiagPhase_AfterAppend],
           (unsigned long long)n[UIShell_TextDiagPhase_Partial], (unsigned long long)n[UIShell_TextDiagPhase_Finished],
           (unsigned long long)n[UIShell_TextDiagPhase_Narrowed], (unsigned long long)n[UIShell_TextDiagPhase_AfterNarrowed],
           (unsigned long long)n[UIShell_TextDiagPhase_Edited], (unsigned long long)n[UIShell_TextDiagPhase_Shrunk]);
    TextCheck(n[UIShell_TextDiagPhase_Loading] == lines+1, "opening the file lays out each of its lines once");
    TextCheck(n[UIShell_TextDiagPhase_Scrolling] == 0, "frames over an unchanged file lay out no lines");
    // A read of the file mid-append can show part of it first, and then lay
    // out its partial last line again.
    TextCheck(S->shown[UIShell_TextDiagPhase_Append] &&
              n[UIShell_TextDiagPhase_Append] >= appended+1 && n[UIShell_TextDiagPhase_Append] <= appended+4,
              "an append lays out the old last line and the new ones");
    TextCheck(n[UIShell_TextDiagPhase_AfterAppend] == 0, "frames after the append lay out no lines");
    TextCheck(S->shown[UIShell_TextDiagPhase_Partial] && n[UIShell_TextDiagPhase_Partial] == 1,
              "a line appended without its newline lays out only the last line");
    TextCheck(S->shown[UIShell_TextDiagPhase_Finished] && n[UIShell_TextDiagPhase_Finished] == 2,
              "finishing that line lays it out again, and the new last line");
    TextCheck(n[UIShell_TextDiagPhase_Narrowed] >= lines+appended+2 && n[UIShell_TextDiagPhase_AfterNarrowed] == 0,
              "a narrower View lays out every line again, once");
    TextCheck(S->shown[UIShell_TextDiagPhase_Edited] && n[UIShell_TextDiagPhase_Edited] >= lines+appended+3,
              "an edit before the end lays out every line again");
    TextCheck(S->shown[UIShell_TextDiagPhase_Shrunk] && n[UIShell_TextDiagPhase_Shrunk] >= lines+1,
              "a file that shrinks lays out every line again");
    delete_file_at_path(S->path);
    arena_release(S->arena);
    fprintf(stderr, "text view diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  }
  S->failures = failures;
  rd_state->frame_diagnostic_defer = done ? 0 : 1;
  return failures == 0;
}
#undef TextCheck
