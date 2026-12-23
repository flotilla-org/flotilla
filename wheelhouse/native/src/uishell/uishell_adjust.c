// Overview presentation trial. The core owns grouping and detail resolution.
internal B32
wh_adjust_cell(F32 x,F32 y,F32 w,String8 title,U32 id,B32 selected)
{
  ui_set_next_rect(r2f32p(x,y,x+w,y+30));
  if(selected){ui_set_next_background_color(uishell_sidebar_selection_fill(1));}
  UI_Signal sig={0};
  UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(ui_top_font_size()*.25f)
    sig=ui_buttonf("###adjust_cell_%u",id);
  ui_box_equip_display_string(sig.box,title);
  return ui_clicked(sig);
}

internal void
wh_adjust_label(F32 y,String8 text,B32 strong)
{
  ui_set_next_rect(r2f32p(14,y,266,y+24));
  UI_Box *b=0;
  UI_TagF(strong ? "" : "weak") b=ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###adjust_label_%u",(U32)y);
  ui_box_equip_display_string(b,text);
}

#include "uishell/uishell_presentation.c"
