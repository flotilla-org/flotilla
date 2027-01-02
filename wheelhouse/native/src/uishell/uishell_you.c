// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- What a person changed (docs/design/settings.md, "You"): the core holds
// it in rd_state->settings, and here is only where its file is
// (uishell_dashboard.c), and what an older user file has to carry over.

// What is wrong in the file, or empty. It lives until the next call.
internal String8
uishell_you_report(void)
{
  WheelhouseText report = wheelhouse_you_report(rd_state->settings, rd_setting_text(str8_lit(UISHELL_YOU_FILE_NAME)));
  return str8((U8 *)report.data, report.len);
}

// The settings, colors and shortcuts an older build kept in the user file,
// which is left as it is: that build may still open it.
internal void
uishell_you_import(CFG_Node *user)
{
  Temp scratch = scratch_begin(0, 0);
  U64 cap = 1;
  for(CFG_Node *c = user->first; c != &cfg_nil_node; c = c->next) { cap += 1; }
  WheelhouseOldSetting *settings = push_array(scratch.arena, WheelhouseOldSetting, cap);
  WheelhouseThemeColor *colors = push_array(scratch.arena, WheelhouseThemeColor, cap);
  U64 setting_count = 0, color_count = 0;
  // Before `glass` there were these two switches (#908).
  CFG_Node *blur = cfg_node_child_from_string(user, str8_lit("background_blur"));
  CFG_Node *opaque = cfg_node_child_from_string(user, str8_lit("opaque_backgrounds"));
  for(CFG_Node *c = user->first; c != &cfg_nil_node; c = c->next)
  {
    RD_ThemeColor color = {0};
    if(rd_theme_color_from_cfg(c, &color)) { colors[color_count++] = (WheelhouseThemeColor){rd_setting_text(color.tags), color.rgba}; }
    // The first of a name was the one read.
    else if(c != blur && c != opaque && c->first->string.size != 0 && cfg_node_child_from_string(user, c->string) == c)
    { settings[setting_count++] = (WheelhouseOldSetting){rd_setting_text(c->string), rd_setting_text(c->first->string)}; }
  }
  if(cfg_node_child_from_string(user, str8_lit("glass")) == &cfg_nil_node)
  {
    String8 glass = rd_glass_from_legacy(str8_zero(), blur->first->string, opaque->first->string);
    if(glass.size != 0) { settings[setting_count++] = (WheelhouseOldSetting){rd_setting_text(str8_lit("glass")), rd_setting_text(glass)}; }
  }
  CFG_NamedBindingArray bindings = cfg_old_bindings_from_cfg(scratch.arena, user);
  WheelhouseShortcut *shortcuts = push_array(scratch.arena, WheelhouseShortcut, bindings.count);
  for EachIndex(i, bindings.count)
  {
    CFG_NamedBinding *b = &bindings.v[i];
    shortcuts[i] = (WheelhouseShortcut){rd_setting_text(b->name), rd_setting_text(wm_key_cfg_name_table[b->binding.key]), b->binding.modifiers};
  }
  wheelhouse_you_import(rd_state->settings, settings, setting_count, colors, color_count, shortcuts, bindings.count);
  scratch_end(scratch);
}

// Reads the person's file, or where there is none yet, what the user file
// just loaded has. Once for a Dashboard: opening another user file changes
// this device's settings, not the person's.
internal void
uishell_you_open(CFG_Node *user)
{
  // What this device had in place of `background` and `background_moves`.
  CFG_Node *welcome = cfg_node_child_from_string(cfg_node_child_from_string(user, str8_lit("this_device")), str8_lit("welcome_background"));
  if(welcome != &cfg_nil_node)
  {
    U32 still = 0;
    WheelhouseText background = wheelhouse_welcome_background(rd_setting_text(welcome->first->string), &still);
    if(background.len != 0)
    {
      rd_device_setting_write(user, str8_lit("background"), str8((U8 *)background.data, background.len));
      if(still) { rd_device_setting_write(user, str8_lit("background_moves"), str8_lit("0")); }
    }
    cfg_node_release(rd_state->cfg, welcome);
  }
  UIShell_Dashboard *d = &uishell_dashboard;
  if(d->you_is_open) { return; }
  d->you_is_open = 1;
  Temp scratch = scratch_begin(0, 0);
  FileProperties props = properties_from_file_path(d->you_path);
  String8 data = data_from_file_path(scratch.arena, d->you_path);
  if(d->you_path.size == 0 || props.created == 0)
  {
    wheelhouse_you_load(rd_state->settings, 0);
    uishell_you_import(user);
  }
  else if(data.size == 0 && props.size != 0)
  {
    UIShell_NoticesFrom(str8_lit("Settings"), d->you_path)
    { log_user_errorf("Couldn't read your settings in \"%S\", so none are saved there.", d->you_path); }
    d->you_path = str8_zero();
    wheelhouse_you_load(rd_state->settings, 0);
  }
  else
  {
    WheelhouseText text = rd_setting_text(data);
    wheelhouse_you_load(rd_state->settings, &text);
    String8 report = uishell_you_report();
    if(report.size != 0) { UIShell_NoticesFrom(str8_lit("Settings"), d->you_path) { log_user_error(report); } }
  }
  rd_key_map_refresh();
  scratch_end(scratch);
}

internal void
uishell_you_save(void)
{
  UIShell_Dashboard *d = &uishell_dashboard;
  if(!d->you_is_open || d->you_path.size == 0 || !wheelhouse_you_unsaved(rd_state->settings)) { return; }
  Temp scratch = scratch_begin(0, 0);
  FileProperties props = properties_from_file_path(d->you_path);
  B32 exists = props.created != 0;
  WheelhouseText now = rd_setting_text(data_from_file_path(scratch.arena, d->you_path));
  WheelhouseBytes out = {0};
  // One that can't be read now isn't empty: it is left, and tried again when
  // something else is saved.
  B32 unreadable = (now.len == 0 && props.size != 0);
  if(!unreadable && wheelhouse_you_save(rd_state->settings, exists ? &now : 0, &out))
  {
    String8 data = str8(out.data, out.len);
    if(uishell_dashboard_make_directories(str8_chop_last_slash(d->you_path)) && uishell_replace_file(scratch.arena, d->you_path, data))
    { wheelhouse_you_saved(rd_state->settings, rd_setting_text(data)); }
    else { UIShell_NoticesFrom(str8_lit("Settings"), d->you_path) { log_user_errorf("Couldn't save your settings to \"%S\".", d->you_path); } }
    wheelhouse_bytes_free(out);
  }
  scratch_end(scratch);
}
