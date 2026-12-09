// The fixture's (data/sidebar/fixture.jsonl) change requests and issue
// under convoy build, and its session reviewer, whose workspace these
// diagnostics open and end.
#define ChipCr281 "forge:fixture/repo:flotilla-org%2Fwheelhouse/cr:281"
#define ChipCr1000 "forge:fixture/repo:flotilla-org%2Fcleat/cr:1000"
#define ChipCr2508 "forge:fixture/repo:flotilla-org%2Fwheelhouse/cr:2508"
#define ChipIssue137 "forge:fixture/repo:flotilla-org%2Fwheelhouse/issue:137"
#define ChipSession "host:h/convoy:build/role:reviewer/session:s2"
#define ChipPatch(kind, id, rest) "{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"" kind "\",\"id\":\"" id "\"}},\"source_id\":\"flotilla-tables\"," rest "}"

// The convoy rule's entry for its change requests, in daily-driver.kdl.
#define ChipCrEntry "kind \"cr\" role=\"chip\" inline=true tier=\"medium\" order=\"display.label\""

// The daily driver with a convoy's sessions, ended ones too, inline under
// it, first, so a convoy has an inline workspace child, which its collapse
// turns into a row.
internal String8
uishell_chip_config(Arena *arena)
{
  String8 config = str8_cstring((char *)uishell_sidebar_daily_config);
  U64 at = str8_find_needle(config, 0, str8_lit(ChipCrEntry), 0);
  if(at >= config.size)
  {
    fprintf(stderr, "FAIL chip fixture: daily-driver.kdl's convoy rule has no change request entry to put sessions before\n");
    return config;
  }
  return push_str8f(arena, "%Skind \"session\" name=\"inline-session\" inline=true order=\"display.label\"\n    %S",
    str8_prefix(config, at), str8_skip(config, at));
}

// What a box draws: its text, its font and its text's colour.
internal B32
uishell_tool_strip_drawn_same(UI_Box *a, UI_Box *b)
{
  return !ui_box_is_nil(a) && !ui_box_is_nil(b) && str8_match(ui_box_display_string(a), ui_box_display_string(b), 0) &&
    MemoryMatchStruct(&a->font, &b->font) && MemoryMatchStruct(&a->text_color, &b->text_color);
}

// Build `node`'s chip, as the sidebar builds it, and return what draws its
// text. A `weak` one is built as a weak strip item's colour resolves.
internal UI_Box *
uishell_tool_strip_drawn_chip(RD_WindowState *ws, UIShell_SidebarState *fixture, UIShell_SidebarNode node, U64 index, B32 weak)
{
  UI_TagF(weak ? "weak" : "") { uishell_sidebar_inline_action(fixture, ws, node, index, str8_zero(), 20.f, 0); }
  UI_Box *chip = ui_top_parent()->last;
  return ui_box_is_nil(chip) ? chip : chip->first;
}

// The tool strip draws each entry as a chip of its entity (#447): what its
// chip draws (its icon, or a workspace's mark while it is ended or opening)
// in the chip's colour, from what the core says that chip presents and its
// card's state, so the same for an entity the sidebar has no node for; and
// the subject's own item as the subject's chip. Convoy `build`'s strip lists
// its session `reviewer` (presenting an icon its kind wouldn't give it),
// change requests and issue; change request 2508 presents a producer's
// literal glyph. Each entry with
// a chip is built beside that chip and what they draw compared, as is the
// item of session reviewer's own strip: while it is latent, opening and
// ended. A not-open workspace's item is weak, as its row is, so it's compared
// with its chip built weak; a change request's chip draws its label, and a
// project's its overview, so their items' glyphs are compared with their
// rows' icons. Then, with a sidebar that
// places no change request under a convoy, 2508 has no node and is
// drawn the same. Call within a UI build, as the sidebar's window.
internal B32
uishell_tool_strip_chip_diagnostics(RD_WindowState *ws, UIShell_SidebarState *fixture, String8 config)
{
  Temp scratch = scratch_begin(0, 0);
  B32 ok = 1;
  // Nothing is hovered, so no hover card opens.
  ui_state->mouse = v2f32(-100, -100);
  WheelhouseText provider = uishell_sidebar_text(uishell_sidebar_host_provider);
  String8 glyph_patch = str8_lit(ChipPatch("cr", ChipCr2508,
    "\"set\":{\"presentation.icon\":{\"value\":{\"type\":\"text\",\"value\":\"\xe2\x98\x85\"}}},\"unset\":[]"));
  ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(glyph_patch), 0) && ok;
  // The session presents an icon its kind wouldn't give it.
  String8 code_patch = str8_lit(ChipPatch("session", ChipSession,
    "\"set\":{\"presentation.icon\":{\"value\":{\"type\":\"text\",\"value\":\"code\"}}},\"unset\":[]"));
  ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(code_patch), 0) && ok;
  uishell_sidebar_refresh(fixture);
  String8 loop = str8_lit(ChipCrEntry);
  U64 loop_at = str8_find_needle(config, 0, loop, 0);
  ok = loop_at < config.size && ok;
  WheelhouseEntity convoy = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit("convoy"), str8_lit(UIShell_FixtureBuild));
  WheelhouseEntity session = uishell_sidebar_entity(uishell_sidebar_host_provider, str8_lit("session"), str8_lit(ChipSession));
  Vec4F32 subject_tone = uishell_sidebar_subject_color(str8_lit("awaiting_review_response"));
  // The session's glyph in each phase: its icon, then its marks.
  String8 session_marks[] = {str8_zero(), str8_lit("…"), str8_lit("×"), str8_zero()};
  U64 request = 0;
  FNT_Tag main_font = rd_font_from_slot(RD_FontSlot_Main), icon_font = rd_font_from_slot(RD_FontSlot_Icons);
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
  for(U64 phase = 0; phase < 4; phase++)
  {
    // Phase 1: the session is opening. Phase 2: that's cancelled, and it's ended.
    // Phase 3: it's live again, and no change request is placed.
    if(phase == 1 || phase == 2)
    {
      for(U64 n = 0; phase == 1 && n < uishell_sidebar_node_count(fixture); n++)
      {
        UIShell_SidebarNode node = {0}; uishell_sidebar_node(fixture, n, &node);
        if(!node.is_section && uishell_sidebar_card_entity_match(uishell_sidebar_card_entity(node), session))
        { ok = uishell_sidebar_intend(fixture, uishell_sidebar_activate_intent(node), 0) && ok; break; }
      }
      WheelhouseEffects *effects = wheelhouse_effects_take(fixture->core, 0);
      WheelhouseEffect effect = {0};
      if(phase == 1 && effects && wheelhouse_effects_get(effects, 0, &effect) && effect.kind == WHEELHOUSE_EFFECT_MATERIALIZE)
      { request = effect.request_id; }
      if(effects) { wheelhouse_effects_release(effects); }
      if(phase == 2)
      {
        ok = wheelhouse_complete(fixture->core, request, WHEELHOUSE_COMPLETE_ERROR, (WheelhouseWorkspaceId){0}, uishell_sidebar_text(str8_zero()), 0) && ok;
        String8 ended = str8_lit(ChipPatch("session", ChipSession,
          "\"set\":{\"subject.state\":{\"value\":{\"type\":\"text\",\"value\":\"Ended\"}}},\"unset\":[]"));
        ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(ended), 0) && ok;
      }
      uishell_sidebar_refresh(fixture);
    }
    if(phase == 3 && loop_at < config.size)
    {
      // Nothing places a change request (the convoy's entry for them matches
      // none, so they aren't left to the default rule), so its kind's own
      // compact template says what its chip presents.
      String8 unplaced_config = push_str8f(scratch.arena, "%Skind \"cr\" {\n      match \"entity.kind\" value=\"unplaced\"\n    }%S"
        "template \"cr/compact\" slot=\"compact\" node-kind=\"entity\" {\n  use \"wheelhouse/chip-presentation\"\n"
        "  field \"readiness\" key=\"change_request.readiness\" presents=\"status\"\n}\n",
        str8_prefix(config, loop_at), str8_skip(config, loop_at+loop.size));
      String8 live = str8_lit(ChipPatch("session", ChipSession,
        "\"set\":{\"subject.state\":{\"value\":{\"type\":\"text\",\"value\":\"Live\"}}},\"unset\":[]"));
      ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(live), 0) && ok;
      ok = wheelhouse_configure(fixture->core, uishell_sidebar_text(unplaced_config), 0) && ok;
      uishell_sidebar_refresh(fixture);
    }
    UI_Box *pair = ui_build_box_from_stringf(0, "###tool_strip_chips_%I64u", phase);
    WheelhouseStrip *strip = wheelhouse_strip_get(fixture->core, convoy, 0);
    U64 count = strip ? strip->count : 0, compared = 0;
    B32 subject_compared = 0, session_marked = 0, glyph_drawn = 0, unplaced = 0, own_compared = phase == 1;
    UI_Parent(pair) for(U64 i = 0; i < count; i++)
    {
      WheelhouseStripEntry *e = &strip->entries[i];
      UIShell_StripEntry entry = {.entity = e->entity, .section = e->section,
        .icon = uishell_sidebar_string(e->icon), .status = uishell_sidebar_string(e->status)};
      String8 kind = uishell_sidebar_string(e->entity.kind), id = uishell_sidebar_string(e->entity.id);
      // Its node in the sidebar, if it places it (not its catalog card).
      UIShell_SidebarNode node = {0};
      U64 index = 0;
      B32 found = 0;
      for(; !found && index < uishell_sidebar_node_count(fixture); index++)
      {
        uishell_sidebar_node(fixture, index, &node);
        found = !node.is_section && uishell_sidebar_card_entity_match(uishell_sidebar_card_entity(node), e->entity);
      }
      index -= found;
      // The item as the strip builds it.
      UI_Key key = ui_key_from_stringf(pair->key, "item_%I64u", i);
      uishell_tool_strip_entity(fixture, r2f32p(0, 0, 20, 20), entry, key);
      UI_Box *item = ui_box_from_key(key);
      if(str8_match(id, str8_lit(ChipCr2508), 0))
      {
        glyph_drawn = str8_match(ui_box_display_string(item), str8_lit("\xe2\x98\x85"), 0) &&
          MemoryMatchStruct(&item->font, &main_font) && MemoryMatchStruct(&item->text_color, &subject_tone);
        unplaced = !found;
      }
      if(!found) { continue; }
      B32 subject = uishell_sidebar_kind_is_subject(kind);
      B32 weak = !subject && node.state == WHEELHOUSE_LATENT;
      UI_Box *chip = uishell_tool_strip_drawn_chip(ws, fixture, node, index, weak);
      B32 same = 0;
      // A subject's chip draws its label, and a project's own chip opens its
      // overview (uishell_sidebar_chip_icon): their items draw the icon their
      // rows do, in their chips' colour.
      if(subject || str8_match(kind, str8_lit("project"), 0))
      {
        B32 in_icons = 0;
        String8 icon = uishell_sidebar_node_icon(fixture, node, &in_icons);
        same = str8_match(ui_box_display_string(item), icon, 0) &&
          MemoryMatchStruct(&item->font, in_icons ? &icon_font : &main_font) &&
          MemoryMatchStruct(&item->text_color, &chip->text_color);
      }
      else { same = uishell_tool_strip_drawn_same(item, chip); }
      if(!same)
      {
        String8 drawn = ui_box_display_string(item), chip_drawn = ui_box_is_nil(chip) ? str8_zero() : ui_box_display_string(chip);
        fprintf(stderr, "FAIL tool strip phase %llu entry %.*s/%.*s: drawn %.*s, its chip %.*s\n", (unsigned long long)phase,
          str8_varg(kind), str8_varg(id), str8_varg(drawn), str8_varg(chip_drawn));
      }
      ok = same && ok;
      compared += 1;
      subject_compared |= subject;
      if(str8_match(id, str8_lit(ChipSession), 0))
      {
        String8 mark = session_marks[phase];
        session_marked = str8_match(ui_box_display_string(item), mark.size ? mark : rd_icon_kind_text_table[RD_IconKind_Module], 0);
        // The session's own strip's subject item, as its chip. Its workspace is
        // the one shown, so never opening.
        if(phase != 1)
        {
          UIShell_StripLook look = uishell_tool_strip_subject_look(fixture, session);
          UI_Key own_key = ui_key_from_stringf(pair->key, "subject");
          uishell_tool_strip_item(r2f32p(0, 0, 20, 20), look.glyph, look.icon_font, 0, look.weak, &look.tone, own_key);
          // Its chip again, not weak: built under a box of its own, so its
          // key isn't the first one's.
          UI_Box *own = ui_box_from_key(own_key), *live_chip = &ui_nil_box;
          UI_Parent(ui_build_box_from_stringf(0, "###own_chip")) { live_chip = uishell_tool_strip_drawn_chip(ws, fixture, node, index, 0); }
          own_compared = uishell_tool_strip_drawn_same(own, live_chip);
          if(!own_compared) { fprintf(stderr, "FAIL tool strip phase %llu: the session's subject item not drawn as its chip\n", (unsigned long long)phase); }
        }
      }
    }
    wheelhouse_strip_free(strip);
    B32 shown = glyph_drawn && own_compared && (phase == 3 ? unplaced : session_marked && subject_compared && compared > 1);
    if(!shown)
    { fprintf(stderr, "FAIL tool strip chips phase %llu: %llu entries, %llu compared, session %d, own %d, 2508 glyph %d unplaced %d\n",
        (unsigned long long)phase, (unsigned long long)count, (unsigned long long)compared, session_marked, own_compared, glyph_drawn, unplaced); }
    ok = shown && ok;
  }
  String8 restore = str8_lit(ChipPatch("cr", ChipCr2508, "\"set\":{},\"unset\":[\"presentation.icon\"]"));
  ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(restore), 0) && ok;
  String8 active = str8_lit(ChipPatch("session", ChipSession,
    "\"set\":{\"subject.state\":{\"value\":{\"type\":\"text\",\"value\":\"Live\"}}},\"unset\":[\"presentation.icon\"]"));
  ok = wheelhouse_apply_patch_json(fixture->core, 0, provider, uishell_sidebar_text(active), 0) && ok;
  ok = wheelhouse_configure(fixture->core, uishell_sidebar_text(config), 0) && ok;
  uishell_sidebar_refresh(fixture);
  // Building items and chips starts nothing the later diagnostics would see.
  if(rd_drag_is_active()) { fprintf(stderr, "FAIL tool strip chips: a drag was left active\n"); ok = 0; }
  scratch_end(scratch);
  return ok;
}

// Exercise real row geometry, rather than relying only on measured fold plans.
internal B32
uishell_sidebar_chip_diagnostics(RD_WindowState *ws, UIShell_ControlledSplit *split)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_SidebarState *saved_sidebar = ws->sidebar, fixture = {0};
  UI_State *saved_ui = ui_state, *test = ui_state_alloc();
  fixture.initialized = 1;
  String8 config = uishell_chip_config(scratch.arena);
  fixture.core = wheelhouse_create(config.str, config.size, 0);
  if(!fixture.core)
  {
    ui_state_release(test); scratch_end(scratch);
    fprintf(stderr, "Chip sidebar diagnostics: FAILED (fixture initialization)\n");
    return 0;
  }
  B32 ok = 1;
  String8 patches = str8_cstring((char *)uishell_sidebar_fixture_patches);
  for(U64 start = 0; start < patches.size;)
  {
    U64 end = start;
    while(end < patches.size && patches.str[end] != '\n') { end++; }
    ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8(patches.str+start, end-start)), 0) && ok;
    start = end+1;
  }
  uishell_sidebar_refresh(&fixture);
  if(!ok || !uishell_sidebar_viewing(&fixture))
  {
    uishell_sidebar_release(&fixture); ui_state_release(test); scratch_end(scratch);
    fprintf(stderr, "Chip sidebar diagnostics: FAILED (fixture patches)\n");
    return 0;
  }
  // Producer suggestion, local template override, then kind fallback. Labels
  // must never participate in icon resolution.
  B32 icon_font = 0;
  UIShell_SidebarNode default_convoy = {.entity.kind = uishell_sidebar_text(str8_lit("convoy")),
    .label = uishell_sidebar_text(str8_lit("terminal overview governor"))};
  ok = str8_match(uishell_sidebar_chip_icon(&fixture, default_convoy, &icon_font),
    rd_icon_kind_text_table[RD_IconKind_Threads], 0) && icon_font && ok;
  String8 override_field = str8_lit("value=\"\" presents=\"icon\"");
  U64 at = str8_find_needle(config, 0, override_field, 0);
  String8 override_config = push_str8f(scratch.arena, "%Svalue=\"review\" presents=\"icon\"%S",
    str8_prefix(config, at), str8_skip(config, at+override_field.size));
  ok = wheelhouse_configure(fixture.core, uishell_sidebar_text(override_config), 0) && ok;
  // The issue's chip: its producer's icon, then the template's, never its
  // kind's (which would be a file).
  String8 gear = str8_lit(ChipPatch("issue", ChipIssue137, "\"set\":{\"presentation.icon\":{\"value\":{\"type\":\"text\",\"value\":\"gear\"}}},\"unset\":[]"));
  ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(gear), 0) && ok;
  uishell_sidebar_refresh(&fixture);
  for(U64 phase = 0; phase < 2; phase++)
  {
    B32 issue_seen = 0;
    for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(ChipIssue137), 0) &&
         str8_match(uishell_sidebar_string(node.layout), str8_lit("inline"), 0))
      {
        issue_seen = 1;
        ok = str8_match(uishell_sidebar_chip_icon(&fixture, node, &icon_font),
          rd_icon_kind_text_table[phase ? RD_IconKind_Glasses : RD_IconKind_Gear], 0) && icon_font && ok;
      }
    }
    if(!issue_seen) { fprintf(stderr, "FAIL chip icons: no inline issue chip\n"); ok = 0; }
    String8 patch = str8_lit(ChipPatch("issue", ChipIssue137, "\"set\":{},\"unset\":[\"presentation.icon\"]"));
    ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), 0) && ok;
    uishell_sidebar_refresh(&fixture);
  }
  ok = wheelhouse_configure(fixture.core, uishell_sidebar_text(config), 0) && ok;
  uishell_sidebar_refresh(&fixture);
  // Producer labels that resemble directives remain ordinary labels. The
  // first width also exercises a wide-glyph compact subject reference.
  String8 unicode_patch = str8_lit(ChipPatch("convoy", UIShell_FixtureBuild, "\"set\":{\"display.label\":{\"value\":{\"type\":\"text\",\"value\":\"chip-icon:列車の作業\"}}},\"unset\":[]"));
  ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(unicode_patch), 0) && ok;
  unicode_patch = str8_lit(ChipPatch("cr", ChipCr281, "\"set\":{\"subject.repository\":{\"value\":{\"type\":\"text\",\"value\":\"flotilla-org/漢\"}}},\"unset\":[]"));
  ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(unicode_patch), 0) && ok;
  uishell_sidebar_refresh(&fixture);
  for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
  {
    UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
    if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(UIShell_FixtureBuild), 0))
    {
      ok = !uishell_sidebar_string(node.icon).size &&
        str8_match(uishell_sidebar_string(node.label), str8_lit("chip-icon:列車の作業"), 0) &&
        str8_match(uishell_sidebar_chip_status(&fixture, node), str8_lit("Active"), 0) && ok;
    }
  }
  // A chip takes its status from what the template presents, here a fact
  // other than its subject's state.
  {
    String8 activity_field = str8_lit("field \"activity\" key=\"subject.state\" presents=\"status\"");
    U64 activity_at = str8_find_needle(config, 0, activity_field, 0);
    String8 presented_config = push_str8f(scratch.arena, "%Sfield \"activity\" key=\"presented.status\" presents=\"status\"%S",
      str8_prefix(config, activity_at), str8_skip(config, activity_at+activity_field.size));
    ok = activity_at < config.size && wheelhouse_configure(fixture.core, uishell_sidebar_text(presented_config), 0) && ok;
    String8 patch = str8_lit(ChipPatch("session", ChipSession,
      "\"set\":{\"presented.status\":{\"value\":{\"type\":\"text\",\"value\":\"waiting\"}}},\"unset\":[]"));
    ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), 0) && ok;
    uishell_sidebar_refresh(&fixture);
    B32 found = 0;
    for(U64 i = 0; !found && i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      if(!str8_match(uishell_sidebar_string(node.entity.id), str8_lit(ChipSession), 0)) { continue; }
      found = 1;
      String8 status = uishell_sidebar_chip_status(&fixture, node);
      if(!str8_match(status, str8_lit("waiting"), 0))
      { fprintf(stderr, "FAIL chip presented values: status %.*s\n", (int)status.size, status.str); ok = 0; }
    }
    ok = found && ok;
    String8 restore = str8_lit(ChipPatch("session", ChipSession, "\"set\":{},\"unset\":[\"presented.status\"]"));
    ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(restore), 0) && ok;
    ok = wheelhouse_configure(fixture.core, uishell_sidebar_text(config), 0) && ok;
    uishell_sidebar_refresh(&fixture);
  }
  ws->sidebar = &fixture;
  ui_select_state(test);
  {
    UI_IconInfo icons = ws->ui->icon_info;
    UI_AnimationInfo animation = {0}; UI_EventList events = {0};
    ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
    ok = uishell_tool_strip_chip_diagnostics(ws, &fixture, config) && ok;
    ui_end_build();
  }
  // A convoy switches between a compact row of workspace actions and child
  // rows: convoy multi, whose only inline children are its sessions. It
  // starts collapsed; exercise the actual collapse action and renderer in
  // both directions.
  for(U32 phase = 0; phase < 3; phase++)
  {
    UIShell_SidebarNode convoy = {0};
    String8 session_key = str8_zero(), owner_key = str8_zero();
    for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(UIShell_FixtureMulti), 0)) { convoy = node; }
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(UIShell_FixtureSession), 0) &&
         str8_match(uishell_sidebar_string(node.layout), str8_lit("inline"), 0))
      {
        session_key = push_str8_copy(scratch.arena, uishell_sidebar_string(node.key));
        UIShell_SidebarNode owner = {0}; uishell_sidebar_node(&fixture, node.parent, &owner);
        owner_key = push_str8_copy(scratch.arena, uishell_sidebar_string(owner.key));
      }
    }
    if(!uishell_sidebar_string(convoy.key).size)
    {
      fprintf(stderr, "FAIL chip fixture: multi convoy is missing\n");
      ok = 0;
      break;
    }
    if(phase)
    {
      ok = uishell_sidebar_intend(&fixture, uishell_sidebar_toggle_intent(convoy), 0) && ok;
      uishell_sidebar_refresh(&fixture);
    }
    for(U32 frame = 0; frame < 2; frame++)
    {
      UI_IconInfo icons = ws->ui->icon_info;
      UI_AnimationInfo animation = {0}; UI_EventList events = {0};
      ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
      ui_state->mouse = v2f32(-100, -100);
      UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
      { uishell_sidebar_ui(r2f32p(0, 0, 600, 900), split); }
      ui_end_build();
    }
    B32 row_seen = 0, chip_seen = 0;
    F32 convoy_x = 0, session_x = 0;
    for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
    {
      UI_Box *keyed = box->parent;
      while(!ui_box_is_nil(keyed) && ui_key_match(keyed->key, ui_key_zero())) { keyed = keyed->parent; }
      if(ui_box_is_nil(keyed)) { continue; }
      row_seen |= ui_key_match(box->key, ui_key_from_stringf(keyed->key, "###sidebar_row_%S", session_key));
      chip_seen |= ui_key_match(box->key, ui_key_from_stringf(keyed->key, "###action_%S", session_key));
      if(ui_key_match(box->key, ui_key_from_stringf(box->parent->key, "###entry_%S", owner_key))) { convoy_x = box->rect.x0; }
      if(ui_key_match(box->key, ui_key_from_stringf(box->parent->key, "###entry_%S", session_key))) { session_x = box->rect.x0; }
    }
    if(!session_key.size || row_seen != (phase == 1) || chip_seen != (phase != 1))
    {
      fprintf(stderr, "FAIL convoy expansion: phase %u session row=%u chip=%u\n", phase, row_seen, chip_seen);
      ok = 0;
    }
    // A session's row sits under its convoy's, a visible level further in: an
    // icon's width (1.2 em, over 10 px at any sidebar font size), not a few
    // pixels that a narrow icon glyph hides.
    if(row_seen && !(convoy_x > 0 && session_x >= convoy_x+10.f))
    {
      fprintf(stderr, "FAIL convoy expansion: phase %u session label x=%g not indented past convoy x=%g\n", phase, session_x, convoy_x);
      ok = 0;
    }
  }
  F32 widths[] = {90, 140, 240, 320, 600};
  B32 faded = 0, whole = 0;
  for(U64 w = 0; w < ArrayCount(widths); w++)
  {
    F32 status_x = 0;
    for(U64 phase = 0; phase < 3; phase++)
    {
      // First latent, then pending, then no subjects. All three must leave
      // the trailing slot at precisely the same location for this width.
      if(phase == 1)
      {
        for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
        {
          UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
          if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(ChipSession), 0))
          { ok = uishell_sidebar_intend(&fixture, uishell_sidebar_activate_intent(node), 0) && ok; break; }
        }
        uishell_sidebar_refresh(&fixture);
      }
      if(phase == 2)
      {
        char *ids[] = {ChipCr281, ChipCr1000, ChipCr2508, ChipIssue137};
        for(U64 i = 0; i < ArrayCount(ids); i++)
        {
          String8 patch = push_str8f(scratch.arena,
            "{\"target\":{\"kind\":\"entity\",\"value\":{\"kind\":\"%s\",\"id\":\"%s\"}},\"source_id\":\"flotilla-tables\",\"set\":{},\"unset\":[\"subject.parent\"]}",
            i == 3 ? "issue" : "cr", ids[i]);
          ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(patch), 0) && ok;
        }
        uishell_sidebar_refresh(&fixture);
      }
      UIShell_SidebarNode convoy = {0};
      for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
      {
        UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
        if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(UIShell_FixtureBuild), 0)) { convoy = node; break; }
      }
      String8 convoy_key = push_str8_copy(scratch.arena, uishell_sidebar_string(convoy.key));
      UI_Box *row = &ui_nil_box;
      for(U64 frame = 0; frame < 6; frame++)
      {
        UI_IconInfo icons = ws->ui->icon_info;
        UI_AnimationInfo animation = {0}; UI_EventList events = {0};
        ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
        { uishell_sidebar_ui(r2f32p(0, 0, widths[w], 900), split); }
        ui_end_build();
        for(UI_Box *box = test->root; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, test->root).next)
        {
          if(!ui_box_is_nil(box->parent) && ui_key_match(box->key,
             ui_key_from_stringf(box->parent->key, "###entry_%S", convoy_key)))
          { row = box->parent; break; }
        }
      }
      if(ui_box_is_nil(row)) { ok = 0; fprintf(stderr, "FAIL chip diagnostics: missing convoy row\n"); continue; }
      UI_Box *status = row->last;
      if(phase == 0) { status_x = status->rect.x0; }
      if(abs_f32(status->rect.x0-status_x) > 0.01f || abs_f32(dim_2f32(status->rect).x-11.f*1.2f) > 1.f ||
         abs_f32(status->rect.x1-row->rect.x1) > 1.f)
      {
        fprintf(stderr, "FAIL chip status geometry: width %g phase %llu status [%g,%g], original %g row end %g\n",
          widths[w], (unsigned long long)phase, status->rect.x0, status->rect.x1, status_x, row->rect.x1);
        ok = 0;
      }
      // A name fades out only when it is wider than its room
      // (sidebar-headers.md, One row, one workspace).
      if(phase == 0)
      {
        UI_Box *entry = &ui_nil_box;
        for(UI_Box *box = row->first; !ui_box_is_nil(box) && ui_box_is_nil(entry); box = ui_box_rec_df_pre(box, row).next)
        { if(ui_key_match(box->key, ui_key_from_stringf(row->key, "###entry_%S", convoy_key))) { entry = box; } }
        if(ui_box_is_nil(entry)) { ok = 0; fprintf(stderr, "FAIL chip fade: missing convoy label at width %g\n", widths[w]); }
        else
        {
          F32 text = fnt_dim_from_tag_size_string(entry->font, entry->font_size, 0, 0, ui_box_display_string(entry)).x+2*entry->text_padding;
          B32 overflows = dim_2f32(entry->rect).x > 0 && text > dim_2f32(entry->rect).x+0.5f;
          B32 fades = entry->custom_draw == uishell_sidebar_fade_draw && !(entry->flags & UI_BoxFlag_DrawText);
          if(fades != overflows)
          {
            ok = 0;
            fprintf(stderr, "FAIL chip fade: width %g text %g room %g fades %d\n", widths[w], text, dim_2f32(entry->rect).x, fades);
          }
          faded |= fades; whole |= !overflows;
        }
      }
      if(phase == 0)
      {
        UI_Box *viewport = &ui_nil_box, *first = &ui_nil_box, *last = &ui_nil_box, *overflow = &ui_nil_box;
        for(UI_Box *box = row; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, row).next)
        {
          if(box->flags & UI_BoxFlag_ViewScrollX) { viewport = box; }
        }
        for(UI_Box *box = viewport->first; !ui_box_is_nil(box); box = box->next)
        {
          String8 display = ui_box_display_string(box);
          if(display.size && display.str[0] == '+') { overflow = box; }
          String8 label = ui_box_display_string(box->first);
          if(box->flags & UI_BoxFlag_Clickable &&
             (str8_match(label, str8_lit("漢!281"), 0) || str8_match(label, str8_lit("c!1000"), 0)))
          { if(ui_box_is_nil(first)) { first = box; } last = box; }
        }
        UI_Box *nav = viewport;
        while(!ui_box_is_nil(nav) && !(nav->flags & UI_BoxFlag_DefaultFocusNav)) { nav = nav->parent; }
        if(ui_box_is_nil(first) || ui_box_is_nil(nav) || dim_2f32(viewport->rect).x <= 0)
        { ok = 0; fprintf(stderr, "FAIL chip navigation viewport at width %g\n", widths[w]); }
        else
        {
          UI_Key last_key = last->key, viewport_key = viewport->key, nav_key = nav->key;
          UI_Key row_key = row->key, overflow_key = overflow->key;
          nav->default_nav_focus_next_hot_key = first->key;
          UI_Box *body = viewport->parent;
          while(!ui_box_is_nil(body) && !(body->flags & UI_BoxFlag_ViewScrollY)) { body = body->parent; }
          UI_Key body_key = body->key;
          F32 body_offset = body->view_off_target.y;
          // Scroll animation is disabled (rate=1): frames sequence native
          // events and retained layout, not a timed animation assumption.
          for(U32 frame = 0; frame < 30; frame++)
          {
            UI_IconInfo icons = ws->ui->icon_info;
            UI_AnimationInfo animation = {.scroll_animation_rate = 1};
            UI_EventList events = {0};
            UI_EventNode event = {0};
            // Native Tab navigation passes through ui_begin_build, rather than
            // directly assigning the final focus or offset under test.
            if(frame > 0 && frame < 5 && !ui_key_match(nav->default_nav_focus_hot_key, last_key))
            { event.v = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Tab}; }
            if(frame >= 19 && frame < 25 && !ui_box_is_nil(overflow) &&
               !ui_key_match(nav->default_nav_focus_hot_key, overflow->key))
            { event.v = (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_Tab}; }
            if(frame == 10)
            { event.v = (UI_Event){.kind = UI_EventKind_Scroll, .pos = center_2f32(viewport->rect), .delta_2f32 = v2f32(-1000, 0), .scroll_is_precise = 1}; }
            if(event.v.kind != UI_EventKind_Null) { events.first = events.last = &event; events.count = 1; }
            ui_begin_build(ws->os, &events, &icons, ws->theme, &animation, 1.f/60, 1.f/60);
            ui_state->mouse = frame == 15 ? v2f32(-100, -100) : center_2f32(viewport->rect);
            UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(11) UI_TextPadding(3)
            {
              // Remove the sidebar for one build, then refocus the same chip
              // at the same width. Its cached key must not suppress reveal.
              if(frame != 14) { uishell_sidebar_ui(r2f32p(0, 0, frame >= 6 ? Max(80.f, widths[w]-30.f) : widths[w], 900), split); }
              else { viewport->view_off.x = viewport->view_off_target.x = 0; }
            }
            ui_end_build();
            if(frame != 14)
            {
              // Removed boxes are reclaimed by ui_end_build. Resolve retained
              // keys again instead of reading pointers from before the rebuild.
              body = ui_box_from_key(body_key);
              row = ui_box_from_key(row_key);
              viewport = ui_box_from_key(viewport_key);
              nav = ui_box_from_key(nav_key);
              last = ui_box_from_key(last_key);
              overflow = ui_box_from_key(overflow_key);
            }
            if(frame == 15)
            {
              test->default_nav_root_key = nav_key;
              nav->default_nav_focus_next_hot_key = last_key;
            }
            if(frame == 9 || frame == 18)
            {
              F32 visible = Min(dim_2f32(last->rect).x, dim_2f32(viewport->rect).x);
              if(!ui_key_match(nav->default_nav_focus_hot_key, last_key) ||
                 Min(last->rect.x1, viewport->rect.x1)-Max(last->rect.x0, viewport->rect.x0) < visible-1)
              { ok = 0; fprintf(stderr, "FAIL Tab chip reveal at width %g: focus=%d chip=[%g,%g] viewport=[%g,%g] offset=%g target=%g\n", widths[w], ui_key_match(nav->default_nav_focus_hot_key, last_key), last->rect.x0, last->rect.x1, viewport->rect.x0, viewport->rect.x1, viewport->view_off.x, viewport->view_off_target.x); }
            }
            if(frame == 25 && !ui_box_is_nil(overflow))
            {
              if(overflow->parent != viewport || !ui_key_match(nav->default_nav_focus_hot_key, overflow->key) ||
                 Min(overflow->rect.x1, viewport->rect.x1)-Max(overflow->rect.x0, viewport->rect.x0) <
                   Min(dim_2f32(overflow->rect).x, dim_2f32(viewport->rect).x)-1)
              { ok = 0; fprintf(stderr, "FAIL overflow chip focus/reveal at width %g\n", widths[w]); }
            }
            if(frame == 12 && (viewport->view_off_target.x != 0 || viewport->view_off.x != 0))
            { ok = 0; fprintf(stderr, "FAIL precise horizontal chip scroll at width %g\n", widths[w]); }
          }
          if(body->view_off_target.y != body_offset)
          { ok = 0; fprintf(stderr, "FAIL horizontal chip scroll changed outer offset\n"); }
          nav->default_nav_focus_next_hot_key = ui_key_zero();
        }
      }
      if(phase < 2)
      {
        U64 subjects = 0;
        for(UI_Box *box = row; !ui_box_is_nil(box); box = ui_box_rec_df_pre(box, row).next)
        {
          String8 text = ui_box_display_string(box);
          subjects += str8_match(text, str8_lit("漢!281"), 0) || str8_match(text, str8_lit("w!281"), 0) || str8_match(text, str8_lit("c!1000"), 0);
          if(text.size && text.str[0] == '+' && box->pref_size[Axis2_X].kind == UI_SizeKind_Pixels)
          {
            if(dim_2f32(box->rect).x+1.f < box->pref_size[Axis2_X].value)
            { fprintf(stderr, "FAIL chip overflow: width %g expected %g\n", dim_2f32(box->rect).x, box->pref_size[Axis2_X].value); ok = 0; }
          }
        }
        if(subjects != 2) { fprintf(stderr, "FAIL chip subjects: width %g phase %llu subjects %llu\n", widths[w], (unsigned long long)phase, (unsigned long long)subjects); ok = 0; }
      }
    }
    // Restore subjects and cancel the synthetic pending request for next width.
    uishell_sidebar_release(&fixture);
    fixture.core = 0;
    fixture.core = wheelhouse_create(config.str, config.size, 0);
    if(!fixture.core) { ok = 0; break; }
    for(U64 start = 0; start < patches.size;)
    {
      U64 end = start; while(end < patches.size && patches.str[end] != '\n') { end++; }
      ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(str8(patches.str+start, end-start)), 0) && ok;
      start = end+1;
    }
    uishell_sidebar_refresh(&fixture);
  }
  if(fixture.core && uishell_sidebar_viewing(&fixture))
  {
    // Simulate a template with stale activity presentation. The core's retained
    // terminal status still wins, including pending glyphs and menu labels.
    String8 activity_field = str8_lit("field \"activity\" key=\"subject.state\" presents=\"status\"");
    U64 activity_at = str8_find_needle(config, 0, activity_field, 0);
    String8 stale_config = push_str8f(scratch.arena, "%Sfield \"activity\" source=\"literal\" value=\"active\" presents=\"status\"%S",
      str8_prefix(config, activity_at), str8_skip(config, activity_at+activity_field.size));
    ok = activity_at < config.size && wheelhouse_configure(fixture.core, uishell_sidebar_text(stale_config), 0) && ok;
    uishell_sidebar_refresh(&fixture);
    for(U64 i = 0; uishell_sidebar_viewing(&fixture) && i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      if(str8_match(uishell_sidebar_string(node.entity.id), str8_lit(ChipSession), 0))
      { ok = uishell_sidebar_intend(&fixture, uishell_sidebar_activate_intent(node), 0) && ok; break; }
    }
    WheelhouseEffects *effects = wheelhouse_effects_take(fixture.core, 0);
    WheelhouseEffect effect = {0};
    B32 materialized = effects && wheelhouse_effects_get(effects, 0, &effect) && effect.kind == WHEELHOUSE_EFFECT_MATERIALIZE;
    ok = materialized && ok;
    // A workspace this test makes up, read back through the index as 4242.
    UIShell_WorkspaceId retained_id = uishell_workspace_id_make();
    uishell_workspace_index_insert(retained_id, 4242);
    if(materialized) { ok = wheelhouse_complete(fixture.core, effect.request_id, 1, uishell_sidebar_workspace(retained_id), uishell_sidebar_text(str8_zero()), 0) && ok; }
    if(effects) { wheelhouse_effects_release(effects); }
    WheelhouseWorkspace retained = {uishell_sidebar_workspace(retained_id), 0, uishell_sidebar_text(str8_lit("reviewer")), 1};
    ok = wheelhouse_observe(fixture.core, &retained, 1, 0, 0, 0) && ok;
    String8 terminal_patch = str8_lit(ChipPatch("session", ChipSession, "\"set\":{\"subject.state\":{\"value\":{\"type\":\"text\",\"value\":\"Ended\"}}},\"unset\":[]"));
    ok = wheelhouse_apply_patch_json(fixture.core, 0, uishell_sidebar_text(uishell_sidebar_host_provider), uishell_sidebar_text(terminal_patch), 0) && ok;
    uishell_sidebar_refresh(&fixture);
    B32 toggled = 0;
    for(U64 i = 0; !toggled && i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      for(U64 c = 0; c < node.control_count; c++)
      {
        WheelhouseControl control = {0}; control = uishell_sidebar_node_control(&fixture, node, c);
        if(str8_match(uishell_sidebar_string(control.label), str8_lit("Show finished"), 0))
        { toggled = uishell_sidebar_intend(&fixture, uishell_sidebar_control_intent(control), 0); break; }
      }
    }
    uishell_sidebar_refresh(&fixture);
    B32 ended_chip = 0;
    for(U64 i = 0; i < uishell_sidebar_node_count(&fixture); i++)
    {
      UIShell_SidebarNode node = {0}; uishell_sidebar_node(&fixture, i, &node);
      if(uishell_sidebar_node_cfg(&node) == 4242 && str8_match(uishell_sidebar_string(node.entity.id), str8_lit(ChipSession), 0))
      {
        node.state = WHEELHOUSE_OPENING;
        ended_chip = str8_match(uishell_sidebar_string(node.status), str8_lit("active"), 0) &&
          str8_match(uishell_sidebar_chip_status(&fixture, node), str8_lit("ended"), 0) &&
          str8_match(uishell_sidebar_status_mark(node, uishell_sidebar_chip_status(&fixture, node)), str8_lit("×"), 0) &&
          str8_match(uishell_sidebar_chip_label(&fixture, node), str8_lit("reviewer ×"), 0);
        if(!ended_chip)
        {
          String8 activity = uishell_sidebar_string(node.status);
          String8 status = uishell_sidebar_chip_status(&fixture, node), label = uishell_sidebar_chip_label(&fixture, node);
          fprintf(stderr, "FAIL retained chip: activity %.*s status %.*s label %.*s\n",
            (int)activity.size, activity.str, (int)status.size, status.str, (int)label.size, label.str);
        }
      }
    }
    ok = toggled && ended_chip && ok;
    if(!toggled || !ended_chip) { fprintf(stderr, "FAIL retained chip setup: materialized %d toggled %d ended %d\n", materialized, toggled, ended_chip); }
  }
  else { ok = 0; }
  if(!faded || !whole) { ok = 0; fprintf(stderr, "FAIL chip fade: across widths, faded %d whole %d\n", faded, whole); }
  ws->sidebar = saved_sidebar;
  ui_select_state(saved_ui); ui_state_release(test);
  uishell_sidebar_release(&fixture);
  scratch_end(scratch);
  fprintf(stderr, "Chip sidebar diagnostics: %s (tool strip as chips, convoy expansion, 90/140/240/320/600px, name fade, Tab reveal, precise horizontal scroll, latent/pending/removed, fixed status, ended precedence)\n", ok ? "passed" : "FAILED");
  return ok;
}
