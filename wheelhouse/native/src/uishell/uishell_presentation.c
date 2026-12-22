internal B32 wh_style_is(WheelhouseText value,char *name);
// Presentation edits wait for the next frame because the current one borrows its labels.
internal void
wh_queue_edit(UIShell_SidebarState *s,U32 op,U64 row,U64 group)
{
  s->book_menu=0;
  s->book_pending=op;
  s->book_row=row;
  s->book_local=group;
  rd_request_frame();
}

internal void
wh_profile_menu(UIShell_SidebarState *s,U64 level)
{
  s->book_menu=(s->book_menu==2 && s->book_level==level) ? 0 : 2;
  s->book_level=level;
  s->book_page=0;
  rd_request_frame();
}

internal void
wh_adjust_divider(F32 y)
{
  UI_Rect(r2f32p(14,y,266,y+1)) UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground,ui_key_zero()); }
}

internal void
wh_adjust_caption(F32 x,F32 y,F32 w,String8 text)
{
  ui_set_next_rect(r2f32p(x,y,x+w,y+22));
  UI_TagF("weak") ui_label(text);
}

internal String8
wh_parent_field(UIShell_SidebarState *s,U64 level)
{
  WheelhousePresentationRow row={0};
  wheelhouse_presentation_row(s->core,level,0,&row);
  Arena *a=ui_build_arena();
  return lower_from_str8(a,uishell_overview_text(a,row.title));
}

internal void
wh_pick_group(UIShell_SidebarState *s,U64 id)
{
  s->adjust_pinned=!(s->adjust_pinned && s->adjust_group==id);
  s->adjust_group=id;
  s->group_page=0;
  s->adjust_open=1;
  s->book_menu=0;
  if(s->prism_trace){fprintf(stderr,"Picked group=%llu active=%d\n",id,s->adjust_pinned);}
  rd_request_frame();
}

internal U64
wh_group_target(UIShell_Overview *o,String8 *label,String8 *path)
{
  UIShell_SidebarState *s=o->state;
  if(!s->adjust_pinned){return 0;}
  Arena *a=ui_build_arena();
  for(U64 i=0;i<o->frame->group_count;i++)
  {
    if(s->adjust_group==o->frame->groups[i].group_id)
    {
      *label=uishell_overview_text(a,o->frame->groups[i].heading);
      *path=*label;
      return 1;
    }
  }
  WheelhouseCaption cap={0};
  // The ordinary layout also exposes depth-one fallback labels. Only
  // document captions below the top level can override this selection.
  if(wheelhouse_presentation_find_caption(s->core,s->adjust_group,&cap) && cap.depth>1)
  {
    *label=uishell_overview_text(a,cap.text);
    *path=uishell_overview_text(a,cap.path);
    return cap.depth;
  }
  s->adjust_pinned=0;
  return 0;
}

// The local inspector edits only the picked branch. Returning to the
// presentation leaves its override intact.
internal void
wh_group_inspector(UIShell_Overview *o,U64 depth,String8 label,String8 path,WheelhousePresentationRow head)
{
  UIShell_SidebarState *s=o->state;
  Arena *a=ui_build_arena();
  if(wh_adjust_cell(14,8,158,str8_lit("‹  Presentation"),40,0))
  {s->adjust_pinned=0;rd_request_frame();}
  wh_adjust_divider(50);
  wh_adjust_label(62,push_str8f(a,"Level %I64u  ·  %S",depth,wh_parent_field(s,depth-1)),0);
  ui_set_next_rect(r2f32p(14,88,266,118));
  UI_Signal target={0};
  UI_FontSize(ui_top_font_size()*1.2f){target=ui_label(label);}
  uishell_tool_strip_tooltip(target,path);
  wh_adjust_label(120,depth==1 ? uishell_overview_text(a,head.title) : path,0);
  wh_adjust_divider(158);

  WheelhousePresentationRow inherited={0};
  wheelhouse_presentation_row(s->core,depth,0,&inherited);
  String8 default_name=uishell_overview_text(a,inherited.profile);
  String8 scope=depth<head.count ? push_str8f(a,"Level %I64u  ·  %S layout",depth+1,wh_parent_field(s,depth)) : str8_lit("Item layout");
  wh_adjust_label(170,scope,1);
  String8 current=head.profile.len ? uishell_overview_text(a,head.profile) : default_name;
  String8 source=head.profile.len ? str8_lit("This group only") : str8_lit("Inherited");
  wh_adjust_label(196,push_str8f(a,"%S  ·  %S",source,current),0);
  if(wh_adjust_cell(14,232,252,push_str8f(a,"Use default  ·  %S",default_name),12,!head.profile.len))
  {wh_queue_edit(s,WHEELHOUSE_PRESENTATION_INHERIT,0,s->adjust_group);}
  if(!o->catalog)
  {
    if(wh_adjust_cell(14,276,252,current,11,head.profile.len!=0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_LOCAL,0,s->adjust_group);}
    return;
  }

  U64 count=0;
  while(wheelhouse_presentation_choice(s->core,depth,count).len){count++;}
  U64 slots=2*(U64)Max(1.f,floor_f32((dim_2f32(o->region).y-64-318)/36));
  U64 pages=Max(1,(count+slots-1)/slots);
  if(s->group_page>=pages){s->group_page=0;}
  for(U64 j=0;j<slots;j++)
  {
    U64 i=slots*s->group_page+j;
    if(i>=count){break;}
    String8 choice=uishell_overview_text(a,wheelhouse_presentation_choice(s->core,depth,i));
    B32 selected=head.profile.len && str8_match(choice,uishell_overview_text(a,head.profile),0);
    if(wh_adjust_cell(14+128*(j%2),274+36*(j/2),124,choice,900+(U32)i,selected))
    {wh_queue_edit(s,WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL,i,s->adjust_group);}
  }
  if(pages>1)
  {
    F32 y=274+36*(slots/2);
    if(wh_adjust_cell(14,y,124,str8_lit("Previous"),42,0)){s->group_page=(s->group_page+pages-1)%pages;}
    if(wh_adjust_cell(142,y,124,str8_lit("Next"),43,0)){s->group_page=(s->group_page+1)%pages;}
  }
}

internal void wh_document_actions(UIShell_SidebarState *s,F32 x,F32 y);

internal void
wh_presentation(UIShell_Overview *o)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  F32 height=dim_2f32(o->region).y-(o->catalog ? 64 : 0);
  B32 compact=height<620;
  if(wh_adjust_cell(205,8,61,str8_lit("Done"),1,0)){s->adjust_open=0;s->adjust_pinned=0;rd_request_frame();}
  if(f->view_mode!=WHEELHOUSE_OVERVIEW_GRID)
  {
    wh_adjust_label(55,str8_lit("Select Grid to edit levels"),0);
    return;
  }

  String8 label={0},path={0};
  U64 depth=wh_group_target(o,&label,&path);
  WheelhousePresentationRow head={0};
  if(!wheelhouse_presentation_row(s->core,~(U64)0,s->adjust_group,&head)){return;}
  if(depth)
  {
    wh_group_inspector(o,depth,label,path,head);
    return;
  }
  F32 y=50;
  if(o->catalog)
  {
    wh_adjust_label(11,str8_lit("Adjust grouping"),1);
  }
  else
  {
    wh_adjust_label(10,str8_lit("Presentation"),1);
    if(wh_adjust_cell(14,46,34,str8_lit("<"),2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PREV,0,0);}
    if(wh_adjust_cell(232,46,34,str8_lit(">"),3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_NEXT,0,0);}
    String8 title=push_str8f(a,"%S%s",uishell_overview_text(a,head.title),head.edited ? " *":"");
    ui_set_next_rect(r2f32p(50,46,230,76));
    UI_TextAlignment(UI_TextAlign_Center)
      ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###book_name"),title);
    wh_document_actions(s,14,85);
    y=131;
  }

  // Reserve the leaf layout before paging the grouping levels.

  F32 stride=compact ? 63 : 96;
  F32 heading=compact ? 57 : 52;
  F32 leaf=compact ? 62 : 83;
  U64 slots=(U64)Max(1.f,(height-y-heading-leaf)/stride);
  U64 last=head.count>slots ? head.count-slots : 0;
  s->book_first=Min(s->book_first,last);
  wh_adjust_divider(y);
  wh_adjust_label(y+7,push_str8f(a,"%I64u grouping %s",(U64)head.count,head.count==1 ? "level":"levels"),1);
  if(wh_adjust_cell(168,y+5,98,str8_lit("+ Add level"),9,0))
  {wh_queue_edit(s,WHEELHOUSE_PRESENTATION_ADD,0,0);s->book_first=head.count>=slots ? head.count+1-slots : 0;}
  if(last)
  {
    if(wh_adjust_cell(188,y+37,36,str8_lit("‹"),7,0) && s->book_first){s->book_first--;}
    if(wh_adjust_cell(230,y+37,36,str8_lit("›"),8,0) && s->book_first<last){s->book_first++;}
  }
  if(compact)
  {
    wh_adjust_caption(14,y+34,94,str8_lit("Group by"));
    wh_adjust_caption(112,y+34,80,str8_lit("Layout"));
  }
  y+=heading;
  for(U64 i=s->book_first;i<head.count && i<s->book_first+slots;i++,y+=stride)
  {
    WheelhousePresentationRow row={0};
    wheelhouse_presentation_row(s->core,i,0,&row);
    U32 id=100+(U32)i*4;
    if(i>s->book_first){wh_adjust_divider(y-2);}
    String8 scope=i ? push_str8f(a,"In each %S",wh_parent_field(s,i-1)) : str8_lit("All items");
    wh_adjust_label(y,push_str8f(a,"Level %I64u   ·   %S",i+1,scope),1);
    if(!compact)
    {
      wh_adjust_caption(14,y+24,94,str8_lit("Group by"));
      wh_adjust_caption(112,y+24,80,str8_lit("Layout"));
    }
    F32 top=y+(compact ? 24 : 48);
    if(wh_adjust_cell(14,top,94,uishell_overview_text(a,row.title),id,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_FIELD,i,0);}
    if(wh_adjust_cell(112,top,80,uishell_overview_text(a,row.profile),id+1,0)){if(o->catalog){wh_profile_menu(s,i);}else{wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,i,0);}}
    if(i && wh_adjust_cell(196,top,33,str8_lit("↑"),id+2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_EARLIER,i,0);}
    if(head.count>1 && wh_adjust_cell(233,top,33,str8_lit("−"),id+3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REMOVE,i,0);}
  }

  WheelhousePresentationRow members={0};
  wheelhouse_presentation_row(s->core,head.count,0,&members);
  wh_adjust_divider(y);
  wh_adjust_label(y+5,head.count ? push_str8f(a,"Items in each %S",wh_parent_field(s,head.count-1)) : str8_lit("Items"),1);
  wh_adjust_caption(14,y+33,112,str8_lit("Item layout"));
  if(wh_adjust_cell(136,y+29,130,uishell_overview_text(a,members.profile),10,0))
  {if(o->catalog){wh_profile_menu(s,head.count);}else{wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,head.count,0);}}
  y+=leaf;
  if(o->catalog && y+64<height)
  {
    wh_adjust_divider(y);
    wh_adjust_label(y+6,str8_lit("Pick a group heading to edit it"),0);
    if(wh_style_is(o->style.top,"scatter")){
      wh_adjust_label(y+30,push_str8f(a,"X   %S    Y   %S",uishell_overview_text(a,o->style.axis_x),uishell_overview_text(a,o->style.axis_y)),0);
    }
  }
}

internal B32
wh_style_is(WheelhouseText value,char *name)
{
  return str8_match(str8((U8 *)value.data,value.len),str8_cstring(name),0);
}

#include "uishell/uishell_presentation_overlay.c"

internal String8
wh_measure(Arena *a,F64 v)
{
  return v==v ? push_str8f(a,"%.0f",v) : str8_lit("N/A");
}

internal B32
wh_summary(RD_WindowState *ws,UIShell_Overview *o,UIShell_OverviewMove *move)
{
  B32 table=wh_style_is(o->style.top,"table"),scatter=wh_style_is(o->style.top,"scatter");
  B32 bubbles=wh_style_is(o->style.top,"bubbles");
  if(!table && !scatter && !bubbles){return 0;}
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  Vec2F32 dim=dim_2f32(o->region);
  WheelhouseSummaryMark *marks=push_array_no_zero(a,WheelhouseSummaryMark,f->group_count);
  F64 maximum[2];
  if(!wheelhouse_presentation_summary(o->state->core,f->content_version,dim.x,dim.y,marks,f->group_count,maximum)) {return 0;}
  ui_set_next_rect(r2f32p(24,56,dim.x-20,87));
  if(scatter)
    ui_labelf("X   %S    0 – %.0f       Y   %S    0 – %.0f       Select a group to explore",
              uishell_overview_text(a,o->style.axis_x),maximum[0],uishell_overview_text(a,o->style.axis_y),maximum[1]);
  else if(bubbles){ui_label(str8_lit("Groups by size"));}
  else{ui_label(str8_lit("Index"));}
  F32 stops[]={.04f,.33f,.46f,.59f,.71f,.84f};
  if(table)
  {
    char *titles[]={"Group","Items","Alerts","PRs","Spend / day","Revenue"};
    for(U64 j=0;j<6;j++)
    {
      ui_set_next_rect(r2f32p(dim.x*stops[j],89,dim.x*(j<5 ? stops[j+1] : .98f),119));
      UI_TagF("weak") ui_label(str8_cstring(titles[j]));
    }
  }
  UIShell_OverviewMarks nav=wh_marks(a,f->group_count);
  U64 selected=max_U64;
  for(U64 i=0;i<f->group_count;i++)
  {
    const WheelhouseOverviewGroup *g=f->groups+i;
    WheelhousePlotPoint p=marks[i].point;
    String8 title=uishell_overview_text(a,g->heading);
    if(table)
    {
      F32 height=marks[i].extent,y=marks[i].y;
      Rng2F32 box=r2f32p(16,y,dim.x-16,y+height-2);
      ui_set_next_rect(box);
      UI_Signal sig=ui_buttonf("###index_%I64u",i);
      wh_mark(&nav,dim,box,g->group_id,0,0,ws,sig.box,nav.annotations ? push_str8f(a,"%S · %I64u",title,(U64)g->count) : title);
      UI_Parent(sig.box)
      {
        String8 values[]={title,wh_measure(a,g->count),wh_measure(a,g->attention),wh_measure(a,p.prs),wh_measure(a,p.spend),wh_measure(a,p.revenue)};
        for(U64 j=0;j<6;j++)
        {
          ui_set_next_rect(r2f32p(dim.x*stops[j]-16,0,dim.x*(j<5 ? stops[j+1] : .98f)-16,height-2));
          ui_label(values[j]);
        }
      }
      if(ui_clicked(sig)){selected=i;}
    }
    else
    {
      F32 size=marks[i].extent,x=marks[i].x,y=marks[i].y;
      Rng2F32 box=r2f32p(x-size/2,y-size/2,x+size/2,y+size/2);
      ui_set_next_rect(box);
      UI_Signal sig={0};
      UI_CornerRadius(size/2) UI_TextAlignment(UI_TextAlign_Center) UI_BackgroundColor(uishell_sidebar_selection_fill(1))
        sig=ui_buttonf("%I64u###plot_%I64u",(U64)g->count,i);
      wh_mark(&nav,dim,box,g->group_id,0,0,ws,sig.box,nav.annotations ? push_str8f(a,"%S · %I64u",title,(U64)g->count) : title);
      ui_set_next_rect(r2f32p(x-84,y+size/2,x+84,y+size/2+25));
      UI_TextAlignment(UI_TextAlign_Center) ui_label(title);
      if(scatter)
      {
        ui_set_next_rect(r2f32p(x-84,y+size/2+24,x+84,y+size/2+47));
        UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak") ui_labelf("%S  /  %S",wh_measure(a,p.x),wh_measure(a,p.y));
      }
      if(ui_clicked(sig)){selected=i;}
    }
  }
  U64 focused=uishell_overview_keyboard(ws,o,move,0,&nav);
  if(nav.accepted){selected=focused;}
  if(selected<f->group_count)
  {
    if(o->inspector){wh_pick_group(o->state,f->groups[selected].group_id);}
    else{move->zooms=1;move->zoom_group=selected;}
  }
  return 1;
}
