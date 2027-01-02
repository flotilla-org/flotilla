// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Checks each Glass level and cap in the running application (Glass in
// CONTEXT.md; #908, #923).

typedef struct UIShell_GlassDraw UIShell_GlassDraw;
struct UIShell_GlassDraw
{
  B32 menu;     // the menu was built and drawn
  U32 blurs;    // blur passes behind the menu
  F32 fill;     // the menu background's alpha
  B32 edged;    // a one-point outline around the menu background
};

internal void
uishell_glass_frames(U64 count)
{
  for(U64 i = 0; i < count; i += 1) { rd_request_frame(); update(); }
}

internal void
uishell_glass_set_user(String8 key, String8 value)
{
  rd_device_setting_write(rd_user_cfg(), key, value);
}

// A panel that is built, to open its menu.
internal RD_PanelAddress
uishell_glass_menu_panel(RD_WindowState *ws)
{
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  RD_PanelAddress panel = rd_nil_panel_address;
  Temp scratch = scratch_begin(0, 0);
  RD_PanelTree tree = uishell_workspace_mount_from_window(scratch.arena, cfg_node_from_id(ws->cfg_id)).panel_tree;
  for(RD_PanelNode *p = tree.root; p != &rd_nil_panel_node && !rd_panel_exists(panel); p = rd_panel_node_rec__depth_first_pre(tree.root, p).next)
  {
    if(!ui_box_is_nil(ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(p->address), "panel_box")))) { panel = p->address; }
  }
  scratch_end(scratch);
  ui_select_state(saved_ui);
  return panel;
}

// What the last frame drew for the open menu.
internal UIShell_GlassDraw
uishell_glass_draw(RD_WindowState *ws)
{
  UIShell_GlassDraw result = {0};
  UI_State *saved_ui = ui_state;
  ui_select_state(ws->ui);
  UI_Box *menu = ui_state->menus[0].root;
  if(!ui_box_is_nil(menu) && ui_state->menus[0].open && (menu->flags & UI_BoxFlag_DrawBackground))
  {
    Rng2F32 bg = r2f32p(menu->rect.x0 + menu->visual_margin.x, menu->rect.y0 + menu->visual_margin.y,
                        menu->rect.x1 - menu->visual_margin.x, menu->rect.y1 - menu->visual_margin.y);
    Rng2F32 fill_rect = pad_2f32(bg, 0.5f/Max(1.f, wm_window_facts(ws->os)->backing_scale));
    for(R_PassNode *p = ws->draw_bucket->passes.first; p != 0; p = p->next)
    {
      if(p->v.kind == R_PassKind_Blur)
      {
        Rng2F32 r = p->v.params_blur->rect;
        result.blurs += (r.x0 <= bg.x0 && r.y0 <= bg.y0 && r.x1 >= bg.x1 && r.y1 >= bg.y1);
      }
      if(p->v.kind != R_PassKind_UI) { continue; }
      for(R_BatchGroup2DNode *g = p->v.params_ui->rects.first; g != 0; g = g->next)
      for(R_BatchNode *b = g->batches.first; b != 0; b = b->next)
      for(U64 off = 0; off + sizeof(R_Rect2DInst) <= b->v.byte_count; off += sizeof(R_Rect2DInst))
      {
        R_Rect2DInst *inst = (R_Rect2DInst *)((U8 *)b->v.v + off);
        if(MemoryMatchStruct(&inst->dst, &fill_rect) && inst->border_thickness == 0)
        {
          result.menu = 1;
          result.fill = inst->colors[Corner_00].w;
        }
        if(MemoryMatchStruct(&inst->dst, &bg) && inst->border_thickness == 1.f && inst->colors[Corner_00].w == 1.f)
        {
          result.edged = 1;
        }
      }
    }
  }
  ui_select_state(saved_ui);
  return result;
}

internal B32
uishell_glass_diagnostics(CmdLine *cmd_line)
{
  RD_WindowState *ws = rd_state->first_window_state;
  if(ws == &rd_nil_window_state) { fprintf(stderr, "glass: FAIL no window\n"); return 0; }
  B32 ok = 1;
  Temp scratch = scratch_begin(0, 0);

  //- the renderer's cap, read once at launch
  R_AdapterInfo adapter = r_adapter_info();
  RD_GlassLevel detected = rd_glass_level(ws->theme);
  fprintf(stderr, "glass: %.*s renderer \"%s\"%s; no setting draws at %.*s\n",
          str8_varg(r_backend_name()), (char *)adapter.description,
          rd_state->glass_software_renderer ? " (software)" : "", str8_varg(rd_glass_names[detected.glass]));
  String8 expect_software = cmd_line_string(cmd_line, str8_lit("glass_expect_software"));
  if(expect_software.size != 0)
  {
    B32 expect = str8_match(expect_software, str8_lit("1"), 0);
    B32 pass = (!!rd_state->glass_software_renderer == expect &&
                detected.glass == (expect ? RD_Glass_Tint : RD_Glass_Blur));
    fprintf(stderr, "%s glass: the renderer is %ssoftware, so the default draws at %s\n",
            pass ? "PASS" : "FAIL", expect ? "" : "not ", expect ? "tint" : "blur");
    ok = ok && pass;
  }

  //- each level, and each cap, on a panel menu in the window
  uishell_glass_set_user(str8_lit("popup_windows"), str8_lit("0"));
  uishell_glass_frames(10);
  RD_PanelAddress panel = uishell_glass_menu_panel(ws);
  if(!rd_panel_exists(panel)) { fprintf(stderr, "glass: FAIL no panel is built\n"); scratch_end(scratch); return 0; }
  UIShell_RegsScope(.window = ws->cfg_id, .panel = panel) { uishell_dispatch_panel_command(str8_lit("panel_menu")); }
  struct
  {
    char *label;
    String8 setting;
    S32 caps;
    B32 blur;
    B32 opaque;
    B32 edged;
  }
  cases[] =
  {
    {"no setting, as the renderer and system are", str8_lit_comp(""), -1},
    {"blur, forced past the renderer's cap", str8_lit_comp("blur"), 0, 1},
    {"liquid, which draws as blur", str8_lit_comp("liquid"), 0, 1},
    {"tint", str8_lit_comp("tint"), 0, 0},
    {"off", str8_lit_comp("off"), 0, 0, 1},
    {"blur on a software renderer", str8_lit_comp("blur"), RD_GlassCap_SoftwareRenderer, 0, 1},
    {"tint on a software renderer", str8_lit_comp("tint"), RD_GlassCap_SoftwareRenderer, 0},
    {"blur under reduce transparency", str8_lit_comp("blur"), RD_GlassCap_ReduceTransparency, 0},
    {"liquid under increase contrast", str8_lit_comp("liquid"), RD_GlassCap_IncreaseContrast, 0, 1, 1},
    {"off under every cap", str8_lit_comp("off"), RD_GlassCap_SoftwareRenderer|RD_GlassCap_ReduceTransparency|RD_GlassCap_IncreaseContrast, 0, 1, 1},
  };
  cases[0].blur = (detected.glass >= RD_Glass_Blur);
  cases[0].opaque = (detected.glass == RD_Glass_Off || detected.opaque_menus);
  cases[0].edged = detected.border;
  F32 tint_fill = 0;
  for EachElement(case_idx, cases)
  {
    rd_glass_caps_force = cases[case_idx].caps;
    uishell_glass_set_user(str8_lit("glass"), cases[case_idx].setting);
    uishell_glass_frames(4);
    UIShell_GlassDraw draw = uishell_glass_draw(ws);
    if(str8_match(cases[case_idx].setting, str8_lit("tint"), 0) && cases[case_idx].caps == 0) { tint_fill = draw.fill; }
    B32 pass = (draw.menu &&
                (draw.blurs != 0) == cases[case_idx].blur &&
                (draw.fill == 1.f) == cases[case_idx].opaque &&
                draw.edged == cases[case_idx].edged);
    // Reduce transparency draws the tint nearer opaque.
    if(cases[case_idx].caps == RD_GlassCap_ReduceTransparency)
    {
      pass = pass && draw.fill > tint_fill;
    }
    fprintf(stderr, "%s glass %s: %s, %u blur%s, fill alpha %.2f%s\n",
            pass ? "PASS" : "FAIL", cases[case_idx].label, draw.menu ? "menu drawn" : "NO MENU",
            draw.blurs, draw.blurs == 1 ? "" : "s", draw.fill, draw.edged ? ", edged" : "");
    ok = ok && pass;
  }
  rd_glass_caps_force = -1;
  uishell_glass_set_user(str8_lit("glass"), str8_zero());
  ui_select_state(ws->ui);
  ui_ctx_menu_close();

  //- the old keys come over as the matching level, and are left where they are
  {
    struct { char *label; char *text; char *glass; } files[] =
    {
      {"background_blur = 0", "background_blur: 0\n", "tint"},
      {"opaque_backgrounds = 1", "opaque_backgrounds: 1\n", "off"},
      {"both", "background_blur: 0\nopaque_backgrounds: 1\n", "off"},
      {"their defaults", "background_blur: 1\nopaque_backgrounds: 0\n", ""},
      {"glass = liquid and background_blur = 0", "glass: liquid\nbackground_blur: 0\n", "liquid"},
    };
    for EachElement(file_idx, files)
    {
      CFG_Node *root = cfg_node_new(rd_state->cfg, cfg_node_root(), str8_lit("glass_diagnostic_user"));
      CFG_NodePtrList loaded = cfg_node_ptr_list_from_string(scratch.arena, rd_state->cfg, str8_zero(), str8_cstring(files[file_idx].text));
      for(CFG_NodePtrNode *n = loaded.first; n != 0; n = n->next) { cfg_node_insert_child(rd_state->cfg, root, root->last, n->v); }
      WheelhouseSettings *mine = rd_state->settings;
      rd_state->settings = wheelhouse_settings_new();
      uishell_you_import(root);
      String8 glass = push_str8_copy(scratch.arena, uishell_list_string(wheelhouse_setting_yours(rd_state->settings, rd_setting_text(str8_lit("glass")))));
      wheelhouse_settings_free(rd_state->settings);
      rd_state->settings = mine;
      B32 pass = (str8_match(glass, str8_cstring(files[file_idx].glass), 0) &&
                  (cfg_node_child_from_string(root, str8_lit("background_blur")) != &cfg_nil_node ||
                   cfg_node_child_from_string(root, str8_lit("opaque_backgrounds")) != &cfg_nil_node));
      fprintf(stderr, "%s glass: a config with %s comes over as glass \"%.*s\", and keeps the old keys\n",
              pass ? "PASS" : "FAIL", files[file_idx].label, str8_varg(glass));
      ok = ok && pass;
      cfg_node_release(rd_state->cfg, root);
    }
  }
  scratch_end(scratch);
  fprintf(stderr, "glass diagnostics: %s\n", ok ? "PASS" : "FAIL");
  return ok;
}
