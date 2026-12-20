internal B32 wh_style_is(WheelhouseText value,char *name);
// Presentation edits wait for the next frame because the current one borrows its labels.
internal void
wh_queue_edit(UIShell_SidebarState *s,U32 op,U64 row,U64 group)
{
  s->book_pending=op;
  s->book_row=row;
  s->book_local=group;
  rd_request_frame();
}

internal void
wh_presentation(UIShell_Overview *o)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  F32 height=dim_2f32(o->region).y;
  wh_adjust_label(10,str8_lit("Presentation"),1);
  if(wh_adjust_cell(205,8,61,str8_lit("Done"),1,0)){s->adjust_open=0;rd_request_frame();}
  if(f->view_mode!=WHEELHOUSE_OVERVIEW_GRID)
  {
    wh_adjust_label(55,str8_lit("Select Grid to edit levels"),0);
    return;
  }
  U64 idx=0;
  for(U64 i=0;i<f->group_count;i++)
    if(s->adjust_pinned && s->adjust_group==f->groups[i].group_id){idx=i;}
  if(!s->adjust_pinned)
    for(U64 i=0;i<f->cluster_count;i++) if(f->clusters[i].current){idx=f->clusters[i].group;break;}
  if(f->group_count)
  {
    F32 y=height-171;
    wh_adjust_label(y,str8_lit("Inside this group"),1);
    if(wh_adjust_cell(14,y+28,34,str8_lit("<"),40,0)){idx=(idx+f->group_count-1)%f->group_count;s->adjust_pinned=1;}
    if(wh_adjust_cell(232,y+28,34,str8_lit(">"),41,0)){idx=(idx+1)%f->group_count;s->adjust_pinned=1;}
    const WheelhouseOverviewGroup *g=f->groups+idx;
    s->adjust_group=g->group_id;
    if(wh_adjust_cell(52,y+28,176,uishell_overview_text(a,g->heading),42,0)){wheelhouse_overview_zoom_group(s->core,idx,o->now_ms,0);rd_request_frame();}
    wh_adjust_label(y+63,push_str8f(a,"%I64u workspaces   /   %I64u alerts",(U64)g->count,(U64)g->attention),0);
  }
  WheelhousePresentationRow head={0};
  if(!wheelhouse_presentation_row(s->core,~(U64)0,s->adjust_group,&head)){return;}
  if(wh_adjust_cell(14,46,34,str8_lit("<"),2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PREV,0,0);s->book_first=0;}
  if(wh_adjust_cell(232,46,34,str8_lit(">"),3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_NEXT,0,0);s->book_first=0;}
  ui_set_next_rect(r2f32p(50,46,230,76));
  UI_TextAlignment(UI_TextAlign_Center)
    ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_DrawText,"###book_name"),push_str8f(a,"%S%s",uishell_overview_text(a,head.title),head.edited ? " *":""));
  if(wh_adjust_cell(14,85,80,str8_lit("Save copy"),4,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_COPY,0,0);}
  if(wh_adjust_cell(98,85,84,str8_lit("Update"),5,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_UPDATE,0,0);}
  if(wh_adjust_cell(186,85,80,str8_lit("Revert"),6,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REVERT,0,0);}
  U64 slots=(U64)Max(1.f,(height-477)/43.f);
  U64 last=head.count>slots ? head.count-slots : 0;
  s->book_first=Min(s->book_first,last);
  wh_adjust_label(130,push_str8f(a,"Levels   %I64u–%I64u of %I64u",s->book_first+1,Min(s->book_first+slots,(U64)head.count),(U64)head.count),1);
  if(last)
  {
    if(wh_adjust_cell(189,126,35,str8_lit("<"),7,0) && s->book_first){s->book_first--;}
    if(wh_adjust_cell(230,126,36,str8_lit(">"),8,0) && s->book_first<last){s->book_first++;}
  }
  wh_adjust_label(159,str8_lit("Group by             Layout"),0);
  F32 y=187;
  for(U64 i=s->book_first;i<head.count && i<s->book_first+slots;i++,y+=43)
  {
    WheelhousePresentationRow row={0};
    wheelhouse_presentation_row(s->core,i,0,&row);
    U32 id=100+(U32)i*4;
    if(wh_adjust_cell(14,y,94,uishell_overview_text(a,row.title),id,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_FIELD,i,0);}
    if(wh_adjust_cell(112,y,80,uishell_overview_text(a,row.profile),id+1,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,i,0);}
    if(i && wh_adjust_cell(196,y,33,str8_lit("↑"),id+2,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_EARLIER,i,0);}
    if(head.count>1 && wh_adjust_cell(233,y,33,str8_lit("−"),id+3,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_REMOVE,i,0);}
  }
  if(wh_adjust_cell(14,y,178,str8_lit("+ Then group by"),9,0))
  {wh_queue_edit(s,WHEELHOUSE_PRESENTATION_ADD,0,0);s->book_first=head.count>=slots ? head.count+1-slots : 0;}
  WheelhousePresentationRow members={0};
  wheelhouse_presentation_row(s->core,head.count,0,&members);
  wh_adjust_label(y+48,str8_lit("Items"),1);
  if(wh_adjust_cell(112,y+44,80,uishell_overview_text(a,members.profile),10,0)){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_PROFILE,head.count,0);}
  if(o->catalog && y+140<height-171)
  {
    wh_adjust_label(y+90,uishell_overview_text(a,o->style.description),0);
    if(wh_style_is(o->style.top,"scatter")){
      wh_adjust_label(y+116,push_str8f(a,"X   %S    Y   %S",uishell_overview_text(a,o->style.axis_x),uishell_overview_text(a,o->style.axis_y)),0);
    }
  }
  if(f->group_count)
  {
    WheelhousePresentationRow inherited={0};
    wheelhouse_presentation_row(s->core,1,0,&inherited);
    String8 name=uishell_overview_text(a,head.profile.len ? head.profile : inherited.profile);
    if(wh_adjust_cell(14,height-78,120,push_str8f(a,"%S%s",name,head.profile.len ? " *":""),11,head.profile.len!=0))
      wh_queue_edit(s,WHEELHOUSE_PRESENTATION_LOCAL,0,s->adjust_group);
    if(wh_adjust_cell(140,height-78,126,str8_lit("Inherit"),12,!head.profile.len))
      wh_queue_edit(s,WHEELHOUSE_PRESENTATION_INHERIT,0,s->adjust_group);
    wh_adjust_label(height-40,str8_lit("Click fields or layouts to cycle"),0);
  }
}

internal B32
wh_style_is(WheelhouseText value,char *name)
{
  return str8_match(str8((U8 *)value.data,value.len),str8_cstring(name),0);
}

internal void
wh_favourites(UIShell_Overview *o)
{
  UIShell_SidebarState *s=o->state;
  Rng2F32 r=o->region;
  F32 w=dim_2f32(r).x;
  U64 count=o->style.count,slots=Min(count,(U64)Max(1.f,floor_f32((w-94)/121.f)));
  if(!slots){return;}
  U64 pages=(count+slots-1)/slots;
  if(s->book_page>=pages){s->book_page=0;}
  F32 step=(w-(pages>1 ? 86 : 10))/slots;
  ui_set_next_rect(r2f32p(r.x0,r.y0-42,r.x1,r.y0));
  UI_Box *bar=0;
  UI_TagF("floating") bar=ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_Clip,"###named_presentations");
  UI_Parent(bar)
  {
    for(U64 i=0;i<slots;i++)
    {
      U64 index=s->book_page*slots+i;
      if(index>=count){break;}
      U32 selected=0;
      WheelhouseText name=wheelhouse_presentation_name(s->core,index,&selected);
      if(wh_adjust_cell(5+step*i,6,step-4,uishell_overview_text(ui_build_arena(),name),50000+(U32)index,selected))
      {
        if(!selected){wh_queue_edit(s,WHEELHOUSE_PRESENTATION_SELECT,index,0);}
        s->book_first=0;
        s->adjust_pinned=0;
        wh_lens_reset(s,0);
        if(o->frame->mode==WHEELHOUSE_OVERVIEW_GROUP){wheelhouse_overview_back(s->core,o->now_ms,0);}
      }
    }
    if(pages>1)
    {
      if(wh_adjust_cell(w-80,6,35,str8_lit("<"),60000,0)){s->book_page=(s->book_page+pages-1)%pages;}
      if(wh_adjust_cell(w-40,6,35,str8_lit(">"),60001,0)){s->book_page=(s->book_page+1)%pages;}
    }
  }
}

internal String8
wh_measure(Arena *a,F64 v)
{
  return v==v ? push_str8f(a,"%.0f",v) : str8_lit("N/A");
}

internal B32
wh_summary(UIShell_Overview *o,UIShell_OverviewMove *move)
{
  B32 table=wh_style_is(o->style.top,"table"),scatter=wh_style_is(o->style.top,"scatter");
  B32 bubbles=wh_style_is(o->style.top,"bubbles");
  if(!table && !scatter && !bubbles){return 0;}
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  Vec2F32 dim=dim_2f32(o->region);
  WheelhousePlotPoint *points=push_array(a,WheelhousePlotPoint,f->group_count);
  F64 xmax=1,ymax=1,largest=1;
  for(U64 i=0;i<f->group_count;i++)
  {
    WheelhousePlotPoint *p=points+i;
    wheelhouse_presentation_point(o->state->core,i,p);
    if(p->x>xmax){xmax=p->x;} if(p->y>ymax){ymax=p->y;} largest=Max(largest,p->size);
  }
  ui_set_next_rect(r2f32p(24,56,dim.x-20,87));
  if(scatter)
    ui_labelf("X   %S    0 – %.0f       Y   %S    0 – %.0f       Select a group to explore",
              uishell_overview_text(a,o->style.axis_x),xmax,uishell_overview_text(a,o->style.axis_y),ymax);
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
  U64 missing=0;
  for(U64 i=0;i<f->group_count;i++)
  {
    const WheelhouseOverviewGroup *g=f->groups+i;
    WheelhousePlotPoint p=points[i];
    String8 title=uishell_overview_text(a,g->heading);
    if(table)
    {
      F32 height=Clamp(24.f,(dim.y-128)/Max(1,f->group_count),50.f);
      F32 y=120+i*height;
      ui_set_next_rect(r2f32p(16,y,dim.x-16,y+height-2));
      UI_Signal sig=ui_buttonf("###index_%I64u",i);
      UI_Parent(sig.box)
      {
        String8 values[]={title,wh_measure(a,g->count),wh_measure(a,g->attention),wh_measure(a,p.prs),wh_measure(a,p.spend),wh_measure(a,p.revenue)};
        for(U64 j=0;j<6;j++)
        {
          ui_set_next_rect(r2f32p(dim.x*stops[j]-16,0,dim.x*(j<5 ? stops[j+1] : .98f)-16,height-2));
          ui_label(values[j]);
        }
      }
      if(ui_clicked(sig)){move->zooms=1;move->zoom_group=i;}
    }
    else
    {
      F32 size=30+65*sqrtf(p.size/largest);
      F32 x=85+(dim.x-170)*p.x/xmax,y=dim.y-205-(dim.y-355)*p.y/ymax;
      if(bubbles)
      {
        F32 angle=6.2831853f*i/f->group_count;
        x=dim.x*(.5f+.35f*cosf(angle));y=dim.y*(.54f+.34f*sinf(angle));
      }
      else if(p.x!=p.x || p.y!=p.y)
      {x=90+170*missing++;y=dim.y-90;size=45;}
      ui_set_next_rect(r2f32p(x-size/2,y-size/2,x+size/2,y+size/2));
      UI_Signal sig={0};
      UI_CornerRadius(size/2) UI_TextAlignment(UI_TextAlign_Center) UI_BackgroundColor(uishell_sidebar_selection_fill(1))
        sig=ui_buttonf("%I64u###plot_%I64u",(U64)g->count,i);
      ui_set_next_rect(r2f32p(x-84,y+size/2,x+84,y+size/2+25));
      UI_TextAlignment(UI_TextAlign_Center) ui_label(title);
      if(scatter)
      {
        ui_set_next_rect(r2f32p(x-84,y+size/2+24,x+84,y+size/2+47));
        UI_TextAlignment(UI_TextAlign_Center) UI_TagF("weak") ui_labelf("%S  /  %S",wh_measure(a,p.x),wh_measure(a,p.y));
      }
      if(ui_clicked(sig)){move->zooms=1;move->zoom_group=i;}
    }
  }
  return 1;
}
