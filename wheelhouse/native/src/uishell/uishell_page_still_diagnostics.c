// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What any page's diagnostics can check of it as drawn
// (docs/design/page-parts.md, "Holding still"). It needs no other diagnostics,
// so a harness without them can include it.

// The room to the right of `box` on its line in its parent, which ends at
// `right` at the furthest.
internal F32
uishell_diag_room_beside(UI_Box *box, F32 right)
{
  F32 room = Min(box->parent->rect.x1, right) - box->rect.x1;
  for(UI_Box *s = box->parent->first; !ui_box_is_nil(s); s = s->next)
  {
    if(s == box || s->rect.x0 < box->rect.x1 - 1 || s->rect.y0 >= box->rect.y1 || s->rect.y1 <= box->rect.y0) { continue; }
    if(s->flags & (UI_BoxFlag_DrawText|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable)) { room -= dim_2f32(s->rect).x; }
  }
  return Max(room, 0);
}

// How many texts under `root`, a page's own box, end in an ellipsis while
// the row they are in has room for them.
internal U64
uishell_diag_labels_cut(UIShell_Look *l, UI_Box *root, char *where)
{
  U64 cut = 0;
  F32 right = uishell_page(l, root->rect, 0).column.x1;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b == root || !(b->flags & UI_BoxFlag_DrawText) || (b->flags & UI_BoxFlag_DisableTextTrunc)) { continue; }
    F32 needs = b->display_fruns.dim.x, has = b->rect.x1 - ui_box_text_position(b).x, room = 0;
    if(needs <= has) { continue; }
    // Out to the card the row is on, or the page. Its padding is no room.
    for(UI_Box *at = b; at != root; at = at->parent)
    {
      if(at != b && (at->flags & UI_BoxFlag_DrawBackground) && !(at->flags & UI_BoxFlag_Clickable)) { break; }
      room += uishell_diag_room_beside(at, right);
    }
    if(room < needs - has + l->space_m) { continue; }
    cut += 1;
    String8 text = ui_box_display_string(b);
    fprintf(stderr, "  %s: \"%.*s\" is cut off: it needs %.2f and has %.2f, with %.0f free beside it\n", where, str8_varg(text), needs, has, room);
  }
  return cut;
}

typedef struct UIShell_DiagPlace UIShell_DiagPlace;
struct UIShell_DiagPlace
{
  UI_Key key;
  Rng2F32 rect;
  UI_BoxFlags flags;
  B32 icon;
  String8 text;
};

typedef struct UIShell_DiagPlaces UIShell_DiagPlaces;
struct UIShell_DiagPlaces
{
  UIShell_DiagPlace *v;
  U64 count;
  // How far the page was scrolled: its boxes are where they are on the page.
  Vec2F32 off;
};

// Where each box under `root` is.
internal UIShell_DiagPlaces
uishell_diag_places(Arena *arena, UI_Box *root)
{
  UIShell_DiagPlaces places = {.off = root->view_off};
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next) { places.count += 1; }
  places.v = push_array_no_zero(arena, UIShell_DiagPlace, places.count);
  U64 at = 0;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next, at += 1)
  {
    String8 text = b->flags & UI_BoxFlag_DrawText ? ui_box_display_string(b) : ui_box_is_nil(b->first) ? str8_zero() : ui_box_display_string(b->first);
    places.v[at] = (UIShell_DiagPlace){b->key, b->rect, b->flags, fnt_tag_match(b->font, rd_font_from_slot(RD_FontSlot_Icons)), push_str8_copy(arena, text)};
  }
  return places;
}

// How many of the boxes that were at `before` are somewhere else, or are
// controls that are gone. A box may grow wider where it is, and a link or an
// arrow goes with the text it follows. What is in `asked`, or the nil box, may
// move: the person changed what is before it.
internal U64
uishell_diag_places_moved(UIShell_DiagPlaces before, UI_Box *root, UI_Box *asked, char *after)
{
  U64 moved = 0;
  for(U64 i = 0; i < before.count; i += 1)
  {
    B32 control = !!(before.v[i].flags & UI_BoxFlag_Clickable), follows = control ? !!(before.v[i].flags & UI_BoxFlag_DrawSideBottom) : before.v[i].icon;
    if(follows || ui_key_match(before.v[i].key, ui_key_zero()) || ui_key_match(before.v[i].key, root->key)) { continue; }
    UI_Box *b = ui_box_from_key(before.v[i].key);
    Rng2F32 was = before.v[i].rect, is = shift_2f32(b->rect, sub_2f32(root->view_off, before.off));
    B32 gone = ui_box_is_nil(b);
    if(gone && !control) { continue; }
    B32 may_move = 0;
    for(UI_Box *up = b; !ui_box_is_nil(up) && !may_move; up = up->parent) { may_move = up == asked; }
    if(may_move) { continue; }
    if(!gone && was.x0 == is.x0 && was.y0 == is.y0 && was.y1 == is.y1) { continue; }
    moved += 1;
    if(moved <= 4)
    {
      fprintf(stderr, "  %s: \"%.*s\" %s: (%.0f,%.0f) to (%.0f,%.0f), %.0f high to %.0f\n", after, str8_varg(before.v[i].text), gone ? "is gone" : "moved",
              was.x0, was.y0, is.x0, is.y0, dim_2f32(was).y, dim_2f32(is).y);
    }
  }
  return moved;
}
