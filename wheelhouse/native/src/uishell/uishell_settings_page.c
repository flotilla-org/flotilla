// Settings' pages (docs/design/settings.md, "The pages"). What is on them, and
// what a change does, are the core's (wheelhouse-core settings/screen.rs and
// change.rs); this draws the questions the core lends and passes on the answers.

typedef struct UIShell_SettingsPage UIShell_SettingsPage;
struct UIShell_SettingsPage
{
  UIShell_Look look;
  Arena *scratch;
  UIShell_SettingsPageState *v;
  WheelhouseSettingsView shown;
  UI_Box *root;
  // The page beside the ways in to each: it scrolls by itself.
  UI_Box *content;
  F32 x0, x1, y;
  // Where what saving a theme said is.
  F32 said_y0, said_y1;
};

// What the open project is called.
internal String8
uishell_settings_project(void)
{
  CFG_Node *project = cfg_node_child_from_string(cfg_node_root(), str8_lit("project"));
  if(project == &cfg_nil_node) { return str8_zero(); }
  String8 name = cfg_node_child_from_string(project, str8_lit("name"))->first->string;
  if(name.size == 0) { name = str8_chop_last_dot(str8_skip_last_slash(rd_state->project_path)); }
  return name.size ? name : str8_lit("This project");
}

internal void
uishell_settings_say(UIShell_SettingsPageState *v, String8 text, B32 wrong)
{
  v->said_size = Min(text.size, sizeof(v->said));
  MemoryCopy(v->said, text.str, v->said_size);
  v->said_wrong = wrong;
  v->said_shows = 1;
  rd_request_frame();
}

internal B32
uishell_settings_change(WheelhouseSettingsRow *row, U32 change, String8 value)
{
  return rd_setting_change(uishell_sidebar_string(row->key), change, value);
}

internal void
uishell_settings_open_menu(UIShell_SettingsPage *p, UIShell_SettingsMenu menu, U64 row, UI_Key from)
{
  UIShell_SettingsPageState *v = p->v;
  B32 open = v->open == menu && v->open_row == row;
  v->open = open ? UIShell_SettingsMenu_None : menu;
  v->open_row = row;
  if(!open) { uishell_menu_from(&v->menu, p->root, from, from); }
  rd_request_frame();
}

internal U64
uishell_settings_row_hash(WheelhouseSettingsRow *row)
{
  return u64_hash_from_str8(uishell_sidebar_string(row->key));
}

internal void
uishell_settings_label(UIShell_Look *l, UI_Box *parent, Rng2F32 rect, String8 text, FNT_Tag font, F32 size, Vec4F32 color, UI_TextAlign align, String8 id)
{
  UI_Parent(parent) UI_Rect(rect) UI_TextPadding(0) UI_Font(font) UI_FontSize(size) UI_TextColor(color) UI_TextAlignment(align)
  { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S", id), text); }
}

////////////////////////////////
//~ The ways in: a search over every page, and the pages by whose they are

internal void
uishell_settings_open(UIShell_SettingsPageState *v, WheelhouseText name)
{
  wheelhouse_settings_page_open(v->core, name);
  uishell_text_box_clear(&v->search);
  v->color_row = 0;
  v->naming = 0;
  v->said_size = 0;
  rd_request_frame();
}

internal F32
uishell_settings_search(UIShell_SettingsPage *p, Rng2F32 rect)
{
  UIShell_Look *l = &p->look;
  UIShell_SettingsPageState *v = p->v;
  UIShell_TextBoxParams params = {
    .id = str8_lit("settings_search"),
    .focus = p->root->key,
    .width = dim_2f32(rect).x - 2*l->space_s,
    .max_lines = 1,
    .placeholder = str8_lit("Search all settings"),
    .page = &v->focus,
  };
  U64 before = u64_hash_from_str8(uishell_text_box_text(&v->search));
  UIShell_TextBoxFrame field = uishell_text_box_keys(l, &v->search, &params, p->scratch);
  if(field.escape) { uishell_text_box_clear(&v->search); }
  F32 h = field.height + 2*l->space_xs;
  UI_Box *card = uishell_card(l, p->root, r2f32p(rect.x0, rect.y0, rect.x1, rect.y0 + h), l->background, str8_lit("settings_search"), 0);
  UI_Parent(card) { uishell_text_box_build(l, &v->search, &field, r2f32p(l->space_s, l->space_xs, l->space_s + params.width, l->space_xs + field.height)); }
  if(u64_hash_from_str8(uishell_text_box_text(&v->search)) != before)
  {
    wheelhouse_settings_page_search(v->core, uishell_sidebar_text(uishell_text_box_text(&v->search)));
    v->color_row = 0;
    v->naming = 0;
    rd_request_frame();
  }
  return h;
}

internal void
uishell_settings_tabs(UIShell_SettingsPage *p, Rng2F32 rect)
{
  UIShell_Look *l = &p->look;
  UI_Box *list = uishell_scroll_box(p->root, rect, UI_BoxFlag_Floating, str8_lit("###settings_tabs"));
  F32 y = 0, w = dim_2f32(rect).x;
  for(U64 i = 0; i < p->shown.tab_count; i += 1)
  {
    const WheelhouseSettingsTab *tab = &p->shown.tabs[i];
    String8 whose = uishell_sidebar_string(tab->whose), name = uishell_sidebar_string(tab->name);
    if(whose.size)
    {
      y += l->space_m;
      uishell_settings_label(l, list, r2f32p(l->space_s + l->space_xs, y, w, y + l->line), whose, l->font_strong, l->size, l->muted, UI_TextAlign_Left,
                             push_str8f(p->scratch, "settings_whose_%S", whose));
      y += l->line + l->space_xs;
    }
    UIShell_MenuRow row = {.label = uishell_sidebar_string(tab->label), .selected = tab->open};
    if(uishell_menu_row(l, list, &y, &row, push_str8f(p->scratch, "settings_tab_%S", name))) { uishell_settings_open(p->v, tab->name); }
  }
  uishell_scroll_box_end(list, y);
}

////////////////////////////////
//~ Theme's pictures

typedef struct UIShell_ThemePictureDraw UIShell_ThemePictureDraw;
struct UIShell_ThemePictureDraw
{
  WheelhouseThemePicture picture;
  F32 px;
};

internal Vec4F32
uishell_theme_picture_color(const F32 *c)
{
  return v4f32(c[0], c[1], c[2], c[3]);
}

internal UI_BOX_CUSTOM_DRAW(uishell_theme_picture_draw)
{
  UIShell_ThemePictureDraw *d = (UIShell_ThemePictureDraw *)user_data;
  WheelhouseThemePicture *t = &d->picture;
  Vec4F32 ground = uishell_theme_picture_color(t->ground), panel = uishell_theme_picture_color(t->panel), text = uishell_theme_picture_color(t->text);
  Rng2F32 r = pad_2f32(box->rect, -1.f);
  Vec2F32 dim = dim_2f32(r);
  F32 corner = floor_f32(d->px*0.35f*Clamp(0.f, t->corner, 1.f)), line = ClampBot(2.f, floor_f32(dim.y*0.05f));
  F32 pad = t->gap > 0 ? floor_f32(dim.x*0.055f) : 0, side = floor_f32(dim.x*0.3f);
  dr_rect(r, ground, box->corner_radii[0], 0, 1.f);
  if(pad > 0) { dr_rect(r2f32p(r.x0 + pad, r.y0 + pad, r.x0 + side - pad*0.5f, r.y1 - pad), uishell_look_mix_seen(ground, text, 0.16f), corner, 0, 1.f); }
  Rng2F32 page = r2f32p(r.x0 + side, r.y0 + pad, r.x1 - pad, r.y1 - pad);
  R_Rect2DInst *drawn = dr_rect(page, panel, corner, 0, 1.f);
  if(pad == 0)
  {
    // It meets the picture's own corners.
    drawn->corner_radii[Corner_00] = drawn->corner_radii[Corner_01] = 0;
    drawn->corner_radii[Corner_10] = drawn->corner_radii[Corner_11] = box->corner_radii[0];
  }
  F32 x = page.x0 + floor_f32(dim.x*0.05f), y = page.y0 + floor_f32(dim.y*0.12f), w = page.x1 - x - floor_f32(dim.x*0.05f);
  struct { F32 share; Vec4F32 color; } lines[] = {{0.65f, text}, {0.42f, uishell_theme_picture_color(t->weak)}, {0.28f, uishell_theme_picture_color(t->accent)}};
  for EachElement(i, lines)
  {
    dr_rect(r2f32p(x, y, x + floor_f32(w*lines[i].share), y + line), lines[i].color, line*0.5f, 0, 1.f);
    y += floor_f32(line*2.6f);
  }
}

internal void
uishell_settings_pictures(UIShell_SettingsPage *p, WheelhouseSettingsRow *row)
{
  UIShell_Look *l = &p->look;
  U64 count = Min(row->choice_count, p->shown.picture_count);
  F32 w = p->x1 - p->x0, gap = l->space_m;
  U64 across = Clamp(1, (U64)((w + gap)/(l->px*8.5f + gap)), Max(count, 1));
  F32 tile_w = floor_f32((w - (across - 1)*gap)/across), tile_h = floor_f32(tile_w*0.5f), step = tile_h + l->space_xs + l->line + gap;
  for(U64 i = 0; i < count; i += 1)
  {
    const WheelhouseSettingsChoice *choice = &row->choices[i];
    F32 x = p->x0 + (i % across)*(tile_w + gap), y = p->y + (i/across)*step;
    UI_Box *box = &ui_nil_box;
    UI_Parent(p->content)
    {
      if(choice->selected)
      {
        ui_set_next_border_color(l->accent);
        UI_Rect(r2f32p(x - 4, y - 4, x + tile_w + 4, y + tile_h + 4)) UI_CornerRadius(l->radius_card)
        { ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBorder, "###settings_theme_chosen"); }
      }
      ui_set_next_border_color(l->edge);
      UI_Rect(r2f32p(x, y, x + tile_w, y + tile_h)) UI_CornerRadius(l->radius_card)
      {
        box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DisableFocusOverlay|
                                        UI_BoxFlag_DisableFocusBorder, "###settings_theme_%llu", (unsigned long long)i);
      }
    }
    UIShell_ThemePictureDraw *draw = push_array(ui_build_arena(), UIShell_ThemePictureDraw, 1);
    *draw = (UIShell_ThemePictureDraw){p->shown.pictures[i], l->px};
    ui_box_equip_custom_draw(box, uishell_theme_picture_draw, draw);
    uishell_settings_label(l, p->content, r2f32p(x, y + tile_h + l->space_xs, x + tile_w, y + tile_h + l->space_xs + l->line), uishell_sidebar_string(choice->label),
                           choice->selected ? l->font_strong : l->font, l->size, l->text, UI_TextAlign_Left, push_str8f(p->scratch, "settings_theme_name_%llu", (unsigned long long)i));
    uishell_focus_ring(l, box);
    if(ui_clicked(ui_signal_from_box(box))) { uishell_settings_change(row, WHEELHOUSE_CHANGE_TO, uishell_sidebar_string(choice->value)); }
  }
  p->y += ((count + across - 1)/across)*step - gap;
}

////////////////////////////////
//~ A question

// Where a row's parts go: beside its words what answers it, or, where there is
// no room for both, under them.
typedef struct UIShell_SettingsRowShape UIShell_SettingsRowShape;
struct UIShell_SettingsRowShape
{
  B32 stacked;
  F32 words_w;
  F32 control_x, control_x1;
  F32 control_w;
  F32 control_h;
};

internal F32
uishell_settings_amount_width(UIShell_Look *l)
{
  return floor_f32(l->px*3.f);
}

// The most a row's control needs, whichever value it has, so the words beside
// it wrap where they do whatever it says.
internal F32
uishell_settings_control_width(UIShell_Look *l, WheelhouseSettingsRow *row)
{
  switch(row->kind)
  {
    default: { return 0; }
    case WHEELHOUSE_ASK_SWITCH: { return floor_f32(ui_top_font_size()*3.5f); }
    case WHEELHOUSE_ASK_AMOUNT: { return uishell_settings_amount_width(l) + l->space_s + floor_f32(l->px*8); }
    case WHEELHOUSE_ASK_TEXT: { return floor_f32(l->px*13); }
    case WHEELHOUSE_ASK_COLOR: { return 2*l->control_h; }
    case WHEELHOUSE_ASK_SHOWN: { return Min(uishell_text_width(l, l->font, uishell_sidebar_string(row->shown)), floor_f32(l->px*13)); }
    case WHEELHOUSE_ASK_ACTION: { return uishell_button_width(l, uishell_sidebar_string(row->value)); }
    case WHEELHOUSE_ASK_ONE:
    {
      F32 w = 0;
      for(U64 i = 0; i < row->choice_count; i += 1)
      { w = Max(w, uishell_chip_value_width(l, &(UIShell_Chip){.label = uishell_sidebar_string(row->choices[i].label), .picked = 1})); }
      return w;
    }
  }
}

internal F32
uishell_settings_source_width(UIShell_Look *l)
{
  return uishell_text_width(l, l->font, str8_lit("Only on this device")) + uishell_link_width(l, str8_lit("Undo")) + l->space_xs;
}

internal UIShell_SettingsRowShape
uishell_settings_row_shape(UIShell_Look *l, WheelhouseSettingsRow *row, F32 w)
{
  UIShell_SettingsRowShape s = {0};
  F32 more_w = row->more_count ? l->control_h + l->space_xs : 0, source_w = row->more_count ? uishell_settings_source_width(l) + l->space_s : 0;
  s.control_x1 = w - l->space_m - more_w;
  s.control_w = uishell_settings_control_width(l, row);
  s.words_w = s.control_x1 - s.control_w - source_w - l->space_m - l->space_m;
  s.stacked = s.words_w < l->px*13;
  if(s.stacked)
  {
    s.words_w = w - 2*l->space_m - more_w;
    s.control_x1 = w - l->space_m;
    s.control_w = Min(s.control_w, w - 2*l->space_m - source_w);
  }
  s.control_x = s.control_x1 - s.control_w;
  return s;
}

// The box a text row is typed in. A row no longer shown gives its box up.
internal UIShell_SettingsField *
uishell_settings_field(UIShell_SettingsPage *p, U64 row)
{
  UIShell_SettingsPageState *v = p->v;
  UIShell_SettingsField *field = 0;
  for(UIShell_SettingsField *f = v->first_field; f; f = f->next)
  {
    if(f->row == row) { return f; }
    B32 used = 0;
    for(U64 i = 0; i < p->shown.row_count && !used; i += 1) { used = f->row == uishell_settings_row_hash((WheelhouseSettingsRow *)&p->shown.rows[i]); }
    if(!used) { field = f; }
  }
  if(!field)
  {
    field = push_array(v->arena, UIShell_SettingsField, 1);
    SLLStackPush(v->first_field, field);
  }
  field->row = row;
  field->active = 0;
  uishell_text_box_clear(&field->box);
  return field;
}

// A text box of one line in a wash of its own at `rect`, as wide.
internal UIShell_TextBoxFrame
uishell_settings_text(UIShell_SettingsPage *p, UI_Box *parent, Rng2F32 rect, UIShell_TextBox *box, String8 placeholder, String8 id)
{
  UIShell_Look *l = &p->look;
  UIShell_TextBoxParams params = {
    .id = id, .focus = p->root->key, .width = dim_2f32(rect).x - 2*l->space_s, .max_lines = 1, .placeholder = placeholder, .page = &p->v->focus,
  };
  UIShell_TextBoxFrame field = uishell_text_box_keys(l, box, &params, p->scratch);
  UI_Box *wash = &ui_nil_box;
  UI_Parent(parent) UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_BackgroundColor(l->hover)
  { wash = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###%S_wash", id); }
  F32 y = floor_f32((dim_2f32(rect).y - field.height)/2);
  UI_Parent(wash) { uishell_text_box_build(l, box, &field, r2f32p(l->space_s, y, l->space_s + params.width, y + field.height)); }
  return field;
}

internal void
uishell_settings_text_row(UIShell_SettingsPage *p, UI_Box *parent, Rng2F32 rect, WheelhouseSettingsRow *row, String8 id)
{
  UIShell_SettingsField *field = uishell_settings_field(p, uishell_settings_row_hash(row));
  String8 value = uishell_sidebar_string(row->value);
  B32 differs = !str8_match(uishell_text_box_text(&field->box), value, 0);
  if(differs && !field->active) { uishell_text_box_set(&field->box, value); }
  UIShell_TextBoxFrame frame = uishell_settings_text(p, parent, rect, &field->box, str8_zero(), id);
  B32 left = field->active && !frame.active;
  if(frame.escape) { uishell_text_box_set(&field->box, value); left = 0; }
  if((frame.enter || left) && !str8_match(uishell_text_box_text(&field->box), value, 0))
  { uishell_settings_change(row, WHEELHOUSE_CHANGE_TO, uishell_text_box_text(&field->box)); }
  field->active = frame.active;
}

// A box at `rect` for the parts that lay themselves out in a row.
internal UI_Box *
uishell_settings_slot(UI_Box *parent, Rng2F32 rect, String8 id)
{
  UI_Box *slot = &ui_nil_box;
  UI_Parent(parent) UI_Rect(rect) UI_ChildLayoutAxis(Axis2_X) { slot = ui_build_box_from_stringf(UI_BoxFlag_Floating, "###%S_slot", id); }
  return slot;
}

// Shows the color's own sliders and its digits under its row.
internal F32
uishell_settings_color_height(UIShell_Look *l)
{
  return 4*(l->control_h + l->space_xs) + l->space_s;
}

internal void
uishell_settings_color(UIShell_SettingsPage *p, UI_Box *card, F32 y, F32 w, WheelhouseSettingsRow *row, String8 id)
{
  UIShell_Look *l = &p->look;
  UIShell_SettingsPageState *v = p->v;
  F32 x0 = l->space_m, x1 = w - l->space_m, label_w = floor_f32(l->px*5.5f);
  Vec4F32 now = rgba_from_u32(row->color);
  if(v->color != row->color)
  {
    v->hsv = hsv_from_rgb(v3f32(now.x, now.y, now.z));
    v->color = row->color;
  }
  String8 names[] = {str8_lit("Hue"), str8_lit("Saturation"), str8_lit("Brightness")};
  for EachElement(i, names)
  {
    String8 part = push_str8f(p->scratch, "%S_%S", id, names[i]);
    uishell_settings_label(l, card, r2f32p(x0, y, x0 + label_w, y + l->control_h), names[i], l->font, l->size, l->muted, UI_TextAlign_Left, part);
    UI_Box *slot = uishell_settings_slot(card, r2f32p(x0 + label_w, y, x1, y + l->control_h), part);
    F32 along = v->hsv.v[i], moved = along;
    UI_Parent(slot) UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_CornerRadius(floor_f32(l->control_h/2.f - 1.f)) { moved = uishell_list_row_slider(along, l->control_h); }
    if(moved != along)
    {
      v->hsv.v[i] = moved;
      Vec3F32 rgb = rgb_from_hsv(v->hsv);
      v->color = u32_from_rgba(v4f32(rgb.x, rgb.y, rgb.z, now.w));
      uishell_settings_change(row, uishell_change_along(), push_str8f(p->scratch, "#%08x", v->color));
    }
    y += l->control_h + l->space_xs;
  }
  String8 digits = push_str8f(p->scratch, "%S_digits", id);
  uishell_settings_label(l, card, r2f32p(x0, y, x0 + label_w, y + l->control_h), str8_lit("Digits"), l->font, l->size, l->muted, UI_TextAlign_Left, digits);
  uishell_settings_text_row(p, card, r2f32p(x0 + label_w, y, Min(x1, x0 + label_w + floor_f32(l->px*9)), y + l->control_h), row, digits);
}

// Asks what to call the theme, and writes it.
internal void
uishell_settings_naming(UIShell_SettingsPage *p, UI_Box *card, F32 y, F32 w)
{
  UIShell_Look *l = &p->look;
  UIShell_SettingsPageState *v = p->v;
  String8 save = str8_lit("Save");
  F32 save_w = uishell_button_width(l, save), x1 = Min(w - l->space_m, l->space_m + floor_f32(l->px*20));
  UIShell_TextBoxFrame field = uishell_settings_text(p, card, r2f32p(l->space_m, y, x1 - save_w - l->space_s, y + l->control_h), &v->name, str8_lit("What to call it"),
                                                     str8_lit("settings_theme_name"));
  B32 go = 0;
  UI_Parent(card) { go = uishell_button_primary(l, r2f32p(x1 - save_w, y, x1, y + l->control_h), save, str8_lit("settings_theme_save"), v->name.size == 0); }
  if(field.escape) { v->naming = 0; rd_request_frame(); }
  if(!(go || field.enter) || v->name.size == 0) { return; }
  WheelhouseText file = {0}, text = {0};
  if(!wheelhouse_settings_page_save_theme(v->core, rd_state->settings, rd_setting_held_text, 0, uishell_sidebar_text(uishell_text_box_text(&v->name)), &file, &text))
  {
    uishell_settings_say(v, uishell_sidebar_string(text), 1);
    return;
  }
  String8 folder = uishell_theme_files.folder, path = push_str8f(p->scratch, "%S/%S", folder, uishell_sidebar_string(file));
  if(!uishell_dashboard_make_directories(folder) || !uishell_replace_file(p->scratch, path, uishell_sidebar_string(text)))
  {
    uishell_settings_say(v, push_str8f(p->scratch, "%S couldn't be written.", path), 1);
    return;
  }
  uishell_themes_read();
  if(!rd_setting_choose_saved_theme(uishell_text_box_text(&v->name)))
  {
    uishell_settings_say(v, push_str8f(p->scratch, "%S is saved, but can't be used.", path), 1);
    return;
  }
  uishell_settings_say(v, push_str8f(p->scratch, "Saved as %S.", path), 0);
  uishell_text_box_clear(&v->name);
  v->naming = 0;
}

internal void
uishell_settings_act(UIShell_SettingsPage *p, WheelhouseSettingsRow *row)
{
  UIShell_SettingsPageState *v = p->v;
  String8 command = uishell_sidebar_string(row->command), key = uishell_sidebar_string(row->key);
  if(command.size) { uishell_cmd("run_command", .cmd_name = command); }
  else if(str8_match(key, str8_lit("every_color"), 0)) { wheelhouse_settings_page_toggle_colors(v->core); }
  else
  {
    v->naming = !v->naming;
    v->said_size = 0;
    if(v->naming)
    {
      uishell_text_box_clear(&v->name);
      uishell_page_focus(&v->focus, uishell_text_box_key(str8_lit("settings_theme_name")));
    }
  }
  rd_request_frame();
}

// Where the value comes from, ending at `x1`, and Undo after it while there is
// something to undo.
internal void
uishell_settings_source(UIShell_SettingsPage *p, UI_Box *parent, F32 x1, F32 y, WheelhouseSettingsRow *row, String8 id)
{
  UIShell_Look *l = &p->look;
  if(row->undoes)
  {
    String8 undo = str8_lit("Undo");
    Vec2F32 end = v2f32(x1 - uishell_link_width(l, undo) - l->space_xs, y);
    F32 foot = y;
    if(uishell_link(l, parent, &end, 0, x1 + 1, &foot, undo, push_str8f(p->scratch, "%S_undo", id))) { uishell_settings_change(row, WHEELHOUSE_CHANGE_UNDO, str8_zero()); }
    x1 -= uishell_link_width(l, undo) + l->space_xs;
  }
  String8 source = uishell_sidebar_string(row->source);
  if(source.size == 0) { return; }
  F32 w = uishell_text_width(l, l->font, source);
  uishell_settings_label(l, parent, r2f32p(x1 - w, y, x1, y + l->line), source, l->font, l->size, l->muted, UI_TextAlign_Left, push_str8f(p->scratch, "%S_source", id));
}

internal void
uishell_settings_more(UIShell_SettingsPage *p, UI_Box *parent, Rng2F32 rect, WheelhouseSettingsRow *row, String8 id)
{
  U64 hash = uishell_settings_row_hash(row);
  UI_Key key = ui_key_from_string(parent->key, push_str8f(p->scratch, "%S_more", id));
  UI_Signal sig = {0};
  UI_Parent(parent)
  {
    B32 open = p->v->open == UIShell_SettingsMenu_More && p->v->open_row == hash;
    sig = uishell_button_icon(&p->look, rect, RD_IconKind_Null, str8_lit("⋯"), str8_lit("More"), open, key);
  }
  if(ui_clicked(sig)) { uishell_settings_open_menu(p, UIShell_SettingsMenu_More, hash, key); }
}

internal void
uishell_settings_control(UIShell_SettingsPage *p, UI_Box *card, UIShell_SettingsRowShape *s, F32 y, U64 index, F32 *source_x1, String8 id)
{
  UIShell_Look *l = &p->look;
  UIShell_SettingsPageState *v = p->v;
  WheelhouseSettingsRow *row = (WheelhouseSettingsRow *)&p->shown.rows[index];
  U64 hash = uishell_settings_row_hash(row);
  F32 x0 = s->control_x, x1 = s->control_x1, h = l->control_h;
  switch(row->kind)
  {
    default: {}break;
    case WHEELHOUSE_ASK_SWITCH:
    {
      B32 on = str8_match(uishell_sidebar_string(row->value), str8_lit("true"), 0);
      UI_Box *slot = uishell_settings_slot(card, r2f32p(x0, y, x1, y + h), id);
      UI_Parent(slot) UI_PrefHeight(ui_pct(1, 0)) UI_CornerRadius(floor_f32(h/2.f - 1.f)) if(uishell_list_row_switch(slot->key, on, h))
      { uishell_settings_change(row, WHEELHOUSE_CHANGE_TO, on ? str8_lit("false") : str8_lit("true")); }
    }break;
    case WHEELHOUSE_ASK_AMOUNT:
    {
      F32 slider_x = x0 + uishell_settings_amount_width(l) + l->space_s;
      uishell_settings_label(l, card, r2f32p(x0, y, slider_x - l->space_s, y + h), uishell_sidebar_string(row->shown), l->font, l->size, row->own ? l->text : l->muted,
                             UI_TextAlign_Right, push_str8f(p->scratch, "%S_amount", id));
      UI_Box *slot = uishell_settings_slot(card, r2f32p(slider_x, y, x1, y + h), id);
      F32 along = row->along;
      UI_Parent(slot) UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0)) UI_CornerRadius(floor_f32(h/2.f - 1.f)) { along = uishell_list_row_slider(row->along, h); }
      if(along != row->along)
      { uishell_settings_change(row, uishell_change_along(), push_str8_copy(p->scratch, uishell_sidebar_string(wheelhouse_settings_page_at(v->core, index, along)))); }
    }break;
    case WHEELHOUSE_ASK_ONE:
    {
      UIShell_Chip chip = {.label = uishell_sidebar_string(row->shown), .open = v->open == UIShell_SettingsMenu_Choices && v->open_row == hash};
      x0 = Max(x0, x1 - uishell_chip_value_width(l, &chip));
      UI_Signal sig = {0};
      UI_Parent(card) { sig = uishell_chip_value(l, r2f32p(x0, y, x1, y + h), &chip, id); }
      sig.box->flags |= UI_BoxFlag_DrawBorder;
      sig.box->border_color = l->edge;
      if(ui_clicked(sig)) { uishell_settings_open_menu(p, UIShell_SettingsMenu_Choices, hash, sig.box->key); }
    }break;
    case WHEELHOUSE_ASK_TEXT: { uishell_settings_text_row(p, card, r2f32p(x0, y, x1, y + h), row, id); }break;
    case WHEELHOUSE_ASK_COLOR:
    {
      UI_Box *swatch = &ui_nil_box;
      UI_Parent(card) UI_Rect(r2f32p(x0, y, x1, y + h)) UI_CornerRadius(l->radius_small) UI_BackgroundColor(linear_from_srgba(rgba_from_u32(row->color)))
      {
        ui_set_next_border_color(l->raised_rule);
        swatch = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DisableFocusOverlay|
                                           UI_BoxFlag_DisableFocusBorder, "###%S_swatch", id);
      }
      uishell_focus_ring(l, swatch);
      if(ui_clicked(ui_signal_from_box(swatch)))
      {
        v->color_row = v->color_row == hash ? 0 : hash;
        v->color = ~row->color;
        rd_request_frame();
      }
    }break;
    case WHEELHOUSE_ASK_SHOWN:
    {
      uishell_settings_label(l, card, r2f32p(x0, y, x1, y + h), uishell_sidebar_string(row->shown), l->font, l->size, l->text, UI_TextAlign_Right,
                             push_str8f(p->scratch, "%S_shown", id));
    }break;
    case WHEELHOUSE_ASK_ACTION:
    {
      B32 go = 0;
      UI_Parent(card) { go = uishell_button_plain(l, r2f32p(x0, y, x1, y + h), uishell_sidebar_string(row->value), id, 0, 0); }
      // Outside the card, as a text box's key is of where it is asked for.
      if(go) { uishell_settings_act(p, row); }
    }break;
  }
  *source_x1 = s->stacked ? l->space_m + uishell_settings_source_width(l) : x0 - l->space_s;
}

// The row `index` from `top_y` of `list`; returns its foot.
internal F32
uishell_settings_row(UIShell_SettingsPage *p, UI_Box *list, F32 top_y, F32 w, U64 index)
{
  UIShell_Look *l = &p->look;
  UIShell_SettingsPageState *v = p->v;
  WheelhouseSettingsRow *row = (WheelhouseSettingsRow *)&p->shown.rows[index];
  String8 key = uishell_sidebar_string(row->key), help = uishell_sidebar_string(row->help), id = push_str8f(p->scratch, "setting_%S", key);
  B32 names = v->naming && str8_match(key, str8_lit("save_theme"), 0), says = v->said_size && str8_match(key, str8_lit("save_theme"), 0);
  UIShell_SettingsRowShape s = uishell_settings_row_shape(l, row, w);
  F32 help_h = help.size ? l->space_xs + uishell_text_lines(p->scratch, help, l->font, l->size, s.words_w).count*l->line : 0;
  UI_Box *card = uishell_settings_slot(list, r2f32p(0, top_y, w, top_y), push_str8f(p->scratch, "%S_row", id));
  F32 y = 0, words_h = l->line + help_h, h = s.stacked ? words_h + l->space_s + l->control_h : Max(words_h, l->control_h);
  F32 top = y + l->space_m, words_y = top + (s.stacked ? 0 : floor_f32((h - words_h)/2)), control_y = s.stacked ? top + words_h + l->space_s : top + floor_f32((h - l->control_h)/2);
  uishell_settings_label(l, card, r2f32p(l->space_m, words_y, l->space_m + s.words_w, words_y + l->line), uishell_sidebar_string(row->label), l->font, l->size, l->text,
                         UI_TextAlign_Left, push_str8f(p->scratch, "%S_label", id));
  if(help.size) { uishell_text(l, card, v2f32(l->space_m, words_y + l->line + l->space_xs), s.words_w, help, l->muted, push_str8f(p->scratch, "%S_help", id), 0); }
  F32 source_x1 = 0;
  uishell_settings_control(p, card, &s, control_y, index, &source_x1, id);
  if(row->more_count)
  {
    F32 source_y = control_y + floor_f32((l->control_h - l->line)/2);
    if(s.stacked)
    {
      // From the left, where the words above it start.
      String8 source = uishell_sidebar_string(row->source);
      source_x1 = l->space_m + uishell_text_width(l, l->font, source) + (row->undoes ? uishell_link_width(l, str8_lit("Undo")) + l->space_xs : 0);
    }
    uishell_settings_source(p, card, source_x1, source_y, row, id);
    F32 more_x = w - l->space_m - l->control_h + l->space_xs, more_y = s.stacked ? top - floor_f32((l->control_h - l->line)/2) : control_y;
    uishell_settings_more(p, card, r2f32p(more_x, more_y, more_x + l->control_h, more_y + l->control_h), row, id);
  }
  y = top + h;
  if(row->kind == WHEELHOUSE_ASK_COLOR && v->color_row == uishell_settings_row_hash(row))
  {
    uishell_settings_color(p, card, y + l->space_s, w, row, id);
    y += uishell_settings_color_height(l);
  }
  if(names)
  {
    uishell_settings_naming(p, card, y + l->space_s, w);
    y += l->space_s + l->control_h;
  }
  if(says)
  {
    p->said_y0 = top_y + y;
    y += l->space_s + uishell_text(l, card, v2f32(l->space_m, y + l->space_s), w - 2*l->space_m, str8(v->said, v->said_size), v->said_wrong ? l->refusal : l->muted, str8_lit("settings_said"), 0);
    p->said_y1 = top_y + y + l->space_m;
  }
  card->fixed_size.y = y + l->space_m;
  return top_y + card->fixed_size.y;
}

////////////////////////////////
//~ The page

internal void
uishell_settings_group(UIShell_SettingsPage *p, U64 first, U64 end)
{
  UIShell_Look *l = &p->look;
  WheelhouseSettingsRow *rows = (WheelhouseSettingsRow *)p->shown.rows;
  F32 w = p->x1 - p->x0;
  String8 title = rows[first].group ? uishell_sidebar_string(*rows[first].group) : str8_zero();
  B32 pictures = str8_match(uishell_sidebar_string(rows[first].key), str8_lit("theme"), 0) && p->shown.picture_count;
  p->y += l->space_l;
  if(title.size)
  {
    uishell_settings_label(l, p->content, r2f32p(p->x0, p->y, p->x0 + Min(w, uishell_text_width(l, l->font_strong, title)), p->y + l->line), title, l->font_strong, l->size, l->text,
                           UI_TextAlign_Left, push_str8f(p->scratch, "settings_group_%llu", (unsigned long long)first));
  }
  if(pictures)
  {
    F32 lift = floor_f32((l->control_h - l->line)/2);
    UI_Box *head = uishell_settings_slot(p->content, r2f32p(p->x0 + w/3, p->y - lift, p->x1, p->y - lift + l->control_h), str8_lit("setting_theme_row"));
    F32 head_w = head->fixed_size.x;
    uishell_settings_source(p, head, head_w - l->control_h - l->space_xs, lift, &rows[first], str8_lit("setting_theme"));
    uishell_settings_more(p, head, r2f32p(head_w - l->control_h, 0, head_w, l->control_h), &rows[first], str8_lit("setting_theme"));
  }
  if(title.size || pictures) { p->y += l->line + l->space_s; }
  if(pictures)
  {
    uishell_settings_pictures(p, &rows[first]);
    first += 1;
    if(first == end) { return; }
    p->y += l->space_m;
  }
  UI_Box *card = uishell_card(l, p->content, r2f32p(p->x0, p->y, p->x1, p->y), l->surface_faint, push_str8f(p->scratch, "settings_%llu", (unsigned long long)first), 0);
  card->fixed_size.x = w;
  F32 y = 0, said_before = p->said_y1;
  for(U64 i = first; i < end; i += 1)
  {
    if(i != first) { UI_Parent(card) UI_Rect(r2f32p(0, y, w, y + 1)) UI_BackgroundColor(l->edge) { ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, ui_key_zero()); } }
    y = uishell_settings_row(p, card, y, w, i);
  }
  B32 said = p->said_y1 != said_before;
  card->fixed_size.y = y;
  if(said) { p->said_y0 += p->y; p->said_y1 += p->y; }
  p->y += y;
}

// The menu that is open: first in the page, so it lies over the rest.
internal void
uishell_settings_menu(UIShell_SettingsPage *p)
{
  UIShell_SettingsPageState *v = p->v;
  if(v->open == UIShell_SettingsMenu_None) { return; }
  WheelhouseSettingsRow *row = 0;
  for(U64 i = 0; i < p->shown.row_count && !row; i += 1)
  { if(uishell_settings_row_hash((WheelhouseSettingsRow *)&p->shown.rows[i]) == v->open_row) { row = (WheelhouseSettingsRow *)&p->shown.rows[i]; } }
  U64 count = v->open == UIShell_SettingsMenu_Pages ? p->shown.tab_count : !row ? 0 : v->open == UIShell_SettingsMenu_More ? row->more_count : row->choice_count;
  if(count == 0) { v->open = UIShell_SettingsMenu_None; return; }
  UIShell_Choice *choices = push_array(p->scratch, UIShell_Choice, count);
  for(U64 i = 0; i < count; i += 1)
  {
    switch(v->open)
    {
      default:{}break;
      case UIShell_SettingsMenu_Pages: { choices[i] = (UIShell_Choice){.label = uishell_sidebar_string(p->shown.tabs[i].label), .note = uishell_sidebar_string(p->shown.tabs[i].whose), .selected = p->shown.tabs[i].open}; }break;
      case UIShell_SettingsMenu_More:  { choices[i] = (UIShell_Choice){.label = uishell_sidebar_string(row->more[i].label)}; }break;
      case UIShell_SettingsMenu_Choices: { choices[i] = (UIShell_Choice){.label = uishell_sidebar_string(row->choices[i].label), .selected = row->choices[i].selected}; }break;
    }
  }
  F32 margin = p->look.space_s;
  U64 chosen = uishell_menu_choices(&p->look, p->root, &v->menu, &v->focus, margin, p->root->fixed_size.x - margin, choices, count, str8_lit("settings"));
  if(chosen == count) { return; }
  switch(v->open)
  {
    default:{}break;
    case UIShell_SettingsMenu_Pages: { uishell_settings_open(p->v, p->shown.tabs[chosen].name); }break;
    case UIShell_SettingsMenu_Choices: { uishell_settings_change(row, WHEELHOUSE_CHANGE_TO, uishell_sidebar_string(row->choices[chosen].value)); }break;
    case UIShell_SettingsMenu_More:
    {
      switch(row->more[chosen].act)
      {
        case WHEELHOUSE_MORE_ONLY_HERE:  { uishell_settings_change(row, WHEELHOUSE_CHANGE_ONLY_HERE, str8_zero()); }break;
        case WHEELHOUSE_MORE_EVERYWHERE: { uishell_settings_change(row, WHEELHOUSE_CHANGE_EVERYWHERE, str8_zero()); }break;
        case WHEELHOUSE_MORE_DEFAULT:    { uishell_settings_change(row, WHEELHOUSE_CHANGE_TO, str8_zero()); }break;
        case WHEELHOUSE_MORE_COPY_NAME:  { wm_set_clipboard_text(uishell_sidebar_string(row->key)); }break;
      }
    }break;
  }
  v->open = UIShell_SettingsMenu_None;
  rd_request_frame();
}

// Its pages as places of the View, by whose they are.
internal U64
uishell_settings_places(Arena *arena, WheelhouseSettingsView *shown, WH_ViewPlace **out)
{
  WH_ViewPlace *places = push_array(arena, WH_ViewPlace, shown->tab_count);
  for(U64 i = 0; i < shown->tab_count; i += 1)
  {
    const WheelhouseSettingsTab *tab = &shown->tabs[i];
    places[i] = (WH_ViewPlace){uishell_sidebar_string(tab->name), uishell_sidebar_string(tab->label), uishell_sidebar_string(tab->icon),
                               uishell_sidebar_string(tab->whose), tab->open};
  }
  *out = places;
  return shown->tab_count;
}

internal void
uishell_settings_show(UIShell_SettingsPageState *v, WheelhouseSettingsView *out)
{
  wheelhouse_settings_page_show(v->core, rd_state->settings, rd_setting_held_text, 0, cfg_change_gen(), uishell_sidebar_text(uishell_settings_project()), out);
}

// `listed`: its pages are listed beside it, so it has no list of its own.
internal void
uishell_settings_page(UIShell_SettingsPageState *v, Vec2F32 dim, B32 listed)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_SettingsPage page = {.look = uishell_look(), .scratch = scratch.arena, .v = v}, *p = &page;
  UIShell_Look *l = &p->look;
  // What is said in this frame is laid out in the next.
  B32 shows = v->said_shows;
  // A zeroed box's cursor is nowhere: a text's starts at line and column 1.
  if(v->search.cursor.line == 0) { uishell_text_box_clear(&v->search); }
  if(v->name.cursor.line == 0) { uishell_text_box_clear(&v->name); }
  // It is for reading what each thing is, so it stays solid.
  ui_push_fill(0);
  p->root = uishell_page_begin(l, dim, str8_lit("settings"));
  // Beside its list the page fills the panel; with a list of its own it is a
  // card next to that.
  p->root->background_color = listed ? l->background : l->on_ground ? l->ground : l->surface;
  if(v->open && uishell_menu_dismissed(&v->menu, p->root, &v->focus, str8_lit("settings"))) { v->open = UIShell_SettingsMenu_None; }

  uishell_settings_show(v, &p->shown);
  if(listed && v->open == UIShell_SettingsMenu_Pages) { v->open = UIShell_SettingsMenu_None; }
  uishell_settings_menu(p);

  F32 pad = l->space_s, tabs_w = floor_f32(l->px*13);
  B32 narrow = dim.x < l->px*46;
  Rng2F32 content = r2f32p(tabs_w + 2*pad, pad, dim.x - pad, dim.y - pad);
  if(listed)
  {
    F32 search_w = Min(floor_f32(l->px*18), dim.x - 2*pad);
    F32 search_h = uishell_settings_search(p, r2f32p(dim.x - pad - search_w, pad, dim.x - pad, 0));
    content = r2f32p(0, 2*pad + search_h, dim.x, dim.y);
  }
  else if(narrow)
  {
    String8 open = str8_lit("Pages");
    for(U64 i = 0; i < p->shown.tab_count; i += 1) { if(p->shown.tabs[i].open) { open = uishell_sidebar_string(p->shown.tabs[i].label); } }
    UIShell_Chip chip = {.label = open, .picked = 1, .open = v->open == UIShell_SettingsMenu_Pages};
    F32 chip_w = Min(uishell_chip_value_width(l, &chip), floor_f32((dim.x - 3*pad)*0.5f));
    UI_Signal sig = {0};
    F32 search_h = uishell_settings_search(p, r2f32p(pad + floor_f32((dim.x - 3*pad)*0.5f) + pad, pad, dim.x - pad, 0));
    UI_Parent(p->root) { sig = uishell_chip_value(l, r2f32p(pad, pad, pad + chip_w, pad + search_h), &chip, str8_lit("settings_pages")); }
    if(ui_clicked(sig)) { uishell_settings_open_menu(p, UIShell_SettingsMenu_Pages, 0, sig.box->key); }
    content = r2f32p(pad, 2*pad + search_h, dim.x - pad, dim.y - pad);
  }
  else
  {
    F32 search_h = uishell_settings_search(p, r2f32p(pad, pad, pad + tabs_w, 0));
    uishell_settings_tabs(p, r2f32p(pad, pad + search_h, pad + tabs_w, dim.y - pad));
  }

  // A page of its own for each, so each keeps its place and starts at its top.
  UI_BackgroundColor(l->background)
  {
    p->content = uishell_scroll_box(p->root, content, UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground,
                                    push_str8f(scratch.arena, "###settings_content_%S", uishell_sidebar_string(p->shown.title)));
  }
  if(!listed) { for EachIndex(c, Corner_COUNT) { p->content->corner_radii[c] = l->radius_card; } }
  Vec2F32 content_dim = dim_2f32(content);
  Rng2F32 column = uishell_page(l, r2f32p(0, 0, content_dim.x, content_dim.y), 0).column;
  p->x0 = column.x0, p->x1 = column.x1, p->y = column.y0;
  String8 title = uishell_sidebar_string(p->shown.title), about = uishell_sidebar_string(p->shown.about);
  uishell_settings_label(l, p->content, r2f32p(p->x0, p->y, p->x1, p->y + l->line*1.6f), title, l->font_strong, l->size*1.5f, l->text, UI_TextAlign_Left, str8_lit("settings_title"));
  p->y += floor_f32(l->line*1.6f);
  if(about.size) { p->y += l->space_xs + uishell_text(l, p->content, v2f32(p->x0, p->y + l->space_xs), p->x1 - p->x0, about, l->muted, str8_lit("settings_about"), 0); }
  for(U64 first = 0; first < p->shown.row_count;)
  {
    U64 end = first + 1;
    while(end < p->shown.row_count && p->shown.rows[end].group == 0) { end += 1; }
    uishell_settings_group(p, first, end);
    first = end;
  }
  p->y += l->space_l;
  uishell_scroll_box_end(p->content, p->y);
  if(shows && p->said_y1 > 0)
  {
    // Asked again until it stays: a page that has just grown scrolls only as
    // far as it did before.
    F32 *off = &p->content->view_off_target.y, was = *off;
    *off = floor_f32(Min(Max(was, p->said_y1 - content_dim.y), p->said_y0));
    v->said_shows = abs_f32(*off - was) >= 1;
    rd_request_frame();
  }
  uishell_page_end(l, p->root, &v->focus, dim.y);
  ui_pop_fill();
  scratch_end(scratch);
}

internal void
uishell_settings_page_release(void *user_data)
{
  wheelhouse_settings_page_free(((UIShell_SettingsPageState *)user_data)->core);
}

WH_VIEW_UI_FUNCTION_DEF(user_settings)
{
  UIShell_SettingsPageState *v = wh_view_state(ctx, UIShell_SettingsPageState);
  if(!v->core)
  {
    v->core = wheelhouse_settings_page_new();
    v->arena = rd_push_view_arena();
    rd_view_state_from_view(ctx->settings.view)->release_user_data = uishell_settings_page_release;
  }
  String8 asked = wh_view_place_asked(ctx);
  if(asked.size) { uishell_settings_open(v, uishell_sidebar_text(asked)); }
  Temp scratch = scratch_begin(0, 0);
  WheelhouseSettingsView shown = {0};
  uishell_settings_show(v, &shown);
  WH_ViewPlace *places = 0;
  U64 count = uishell_settings_places(scratch.arena, &shown, &places);
  B32 listed = wh_view_places(ctx, places, count);
  scratch_end(scratch);
  uishell_settings_page(v, dim_2f32(ctx->rect), listed);
}
