// Spatial overview bridge. See tools/prism-overview/SPATIAL-COMPOSITION.md.
typedef struct {U32 mode; F32 yaw,pitch,zoom,focus; U64 target;} WH_WorldPose;
typedef struct {U64 group,cluster,item; F32 x,y;} WH_WorldTarget;
extern int wh_world_step(void *,UIShell_PrismTile *,size_t,U32,U32,void **,WH_WorldPose *);
extern _Bool wh_world_hit(void *,F32,F32,WH_WorldTarget *);
extern int wh_world_label(void *,size_t,WH_WorldTarget *);

internal U64
wh_world_group(WheelhouseOverviewFrame *f,U64 id)
{
  for(U64 i=0;i<f->group_count;i++){if(f->groups[i].group_id==id){return i;}}
  return max_U64;
}

internal B32
wh_world_ui(UIShell_Overview *o,UI_Box *scene,UIShell_OverviewMove *move,U32 mode)
{
  UIShell_SidebarState *s=o->state;
  WheelhouseOverviewFrame *f=o->frame;
  Arena *a=ui_build_arena();
  Vec2F32 dim=dim_2f32(o->region);
  wh_ensure_prism(s);
  if(!s->prism || dim.x<32 || dim.y<32 || f->group_count>512 || f->tile_count>512 || f->cluster_count>512){return 0;}
  if(!s->world_zoom){s->world_zoom=1;s->world_pitch=.61f;s->world_yaw=.18f;}
  s->lens_mode=0;
  B32 fitted=f->mode==WHEELHOUSE_OVERVIEW_GROUP && f->group<f->group_count;
  if(fitted){s->world_target=f->groups[f->group].group_id;}
  F32 target=fitted ? 1 : 0;
  F32 dt=Clamp(0.,o->now_ms-s->world_ms,50.);
  s->world_ms=o->now_ms;
  s->world_focus=o->motion ? s->world_focus+(target-s->world_focus)*(1-expf(-dt*.011f)) : target;
  if(fabsf(target-s->world_focus)<.002f){s->world_focus=target;}
  else {rd_request_frame();}
  WH_WorldPose pose={mode,s->world_yaw,s->world_pitch,s->world_zoom,s->world_focus,s->world_target};
  UIShell_PrismTile *parts=push_array(a,UIShell_PrismTile,f->tile_count+f->cluster_count);
  WheelhousePlotPoint *points=push_array(a,WheelhousePlotPoint,f->group_count);
  U64 *first=push_array(a,U64,f->group_count);
  for(U64 i=0;i<f->group_count;i++){wheelhouse_presentation_point(s->core,i,points+i);}
  U64 n=0;
  for(U64 i=0;i<f->cluster_count;i++)
  {
    const WheelhouseOverviewCluster *c=f->clusters+i;
    if(c->group>=f->group_count){return 0;}
    if(!c->cluster){first[c->group]=i;}
    if(!c->open){parts[n++]=(UIShell_PrismTile){.group=c->group,.cluster=c->cluster_id,.summary_count=c->count,.attention=c->attention,.current=c->current};}
  }
  for(U64 i=0;i<f->tile_count;i++)
  {
    const WheelhouseOverviewTile *t=f->tiles+i;
    if(t->group>=f->group_count || first[t->group]+t->cluster>=f->cluster_count){return 0;}
    U32 status=wh_style_is(t->status,"working") ? 1 : wh_style_is(t->status,"failed") ? 2 : wh_style_is(t->status,"waiting") ? 3 : 0;
    parts[n++]=(UIShell_PrismTile){.group=t->group,.cluster=f->clusters[first[t->group]+t->cluster].cluster_id,
      .item=t->item_id,.status=status,.current=t->current,.attention=t->attention};
  }
  if(!n || n>512){return 0;}
  for(U64 i=0;i<n;i++)
  {
    UIShell_PrismTile *t=parts+i;
    const WheelhouseOverviewGroup *g=f->groups+t->group;
    WheelhousePlotPoint p=points[t->group];
    t->axes[0]=isfinite(p.x)?p.x:-1;
    t->axes[1]=isfinite(p.y)?p.y:-1;
    t->axes[2]=o->style.axis_z.len ? (isfinite(p.z)?p.z:-1) : 0;
    t->group=g->group_id;
  }
  void *raw=0;
  F32 scale=Min(1.f,2048.f/Max(dim.x,dim.y));
  int result=wh_world_step(s->prism,parts,n,dim.x*scale,dim.y*scale,&raw,&pose);
  if(result<0){return 0;}
  if(result>=2)
  {
    R_Handle image=uishell_prism_retain(raw);
    if(r_handle_match(image,r_handle_zero())){return 0;}
    if(!r_handle_match(s->prism_image,r_handle_zero())){r_tex2d_release(s->prism_image);}
    s->prism_image=image;
    s->world_image_mode=mode;
    if(s->prism_trace){fprintf(stderr,"World mode=%u placements=%llu focus=%.3f yaw=%.3f zoom=%.3f result=%d\n",mode,n,pose.focus,pose.yaw,pose.zoom,result);}
  }
  if(result==1 || result==3){rd_request_frame();}
  if(!s->world_image_mode){return 1;}
  UIShell_PrismDraw *draw=push_array(a,UIShell_PrismDraw,1);
  draw->image=s->prism_image;
  draw->local=r2f32p(0,0,dim.x,dim.y);
  draw->uv=r2f32p(0,0,1,1);
  ui_box_equip_custom_draw(scene,uishell_prism_draw,draw);

  ui_set_next_rect(r2f32p(16,58,dim.x-16,84));
  String8 depth=o->style.axis_z.len?push_str8f(a,"Z  %S",uishell_overview_text(a,o->style.axis_z)):str8_lit("Island groups");
  ui_labelf("X  %S     Y  %S     %S        Drag to orbit   /   Scroll to zoom",
    uishell_overview_text(a,o->style.axis_x),uishell_overview_text(a,o->style.axis_y),depth);
  Vec2F32 mouse=sub_2f32(ui_mouse(),o->region.p0);
  WH_WorldTarget hover={0};
  B32 hit=wh_world_hit(s->prism,mouse.x/dim.x,mouse.y/dim.y,&hover);
  for(U64 i=0;;i++)
  {
    WH_WorldTarget t={0};
    int ok=wh_world_label(s->prism,i,&t);
    if(ok<0){break;}
    if(!ok || t.item || !!t.cluster!=fitted){continue;}
    U64 index=wh_world_group(f,t.group);
    if(index==max_U64 || (fitted && s->world_target!=t.group)){continue;}
    const WheelhouseOverviewGroup *g=f->groups+index;
    String8 text=push_str8f(a,"%S  ·  %I64u",uishell_overview_text(a,g->heading),(U64)g->count);
    if(t.cluster)
    {
      for(U64 j=0;j<f->cluster_count;j++)if(f->clusters[j].cluster_id==t.cluster)
      {text=uishell_overview_text(a,f->clusters[j].label);break;}
    }
    F32 x=t.x*dim.x,y=t.y*dim.y+(t.cluster ? 15 : 12);
    if(y<72 || y>dim.y-28){continue;}
    F32 w=Clamp(60.f,fnt_dim_from_tag_size_string(ui_top_font(),ui_top_font_size(),0,0,text).x+20.f,200.f);
    ui_set_next_rect(r2f32p(x-w/2,y,x+w/2,y+24));
    UI_Signal label={0};
    UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(5)
      label=ui_buttonf("%S###world_%I64u_%I64u",text,t.group,t.cluster);
    if(ui_clicked(label))
    {
      if(o->inspector || t.cluster){wh_pick_group(s,t.cluster?t.cluster:t.group);}
      else {move->zooms=1;move->zoom_group=index;}
    }
  }
  if(hit && !fitted)
  {
    U64 i=wh_world_group(f,hover.group);
    if(i!=max_U64)
    {
      ui_set_next_rect(r2f32p(16,dim.y-48,dim.x-12,dim.y-12));
      ui_labelf("%S   ·   %S  %S   ·   %S  %S   ·   %I64u items",
        uishell_overview_text(a,f->groups[i].heading),uishell_overview_text(a,o->style.axis_x),wh_measure(a,points[i].x),
        uishell_overview_text(a,o->style.axis_y),wh_measure(a,points[i].y),(U64)f->groups[i].count);
    }
  }
  else if(hit && hover.item)
  {
    for(U64 i=0;i<f->tile_count;i++)if(f->tiles[i].item_id==hover.item)
    {
      ui_set_next_rect(r2f32p(16,dim.y-48,dim.x-12,dim.y-12));
      ui_labelf("%S   ·   %S",uishell_overview_text(a,f->tiles[i].title),uishell_overview_text(a,f->tiles[i].status));
      break;
    }
  }
  for(UI_Event *evt=0;ui_next_event(&evt);)
    if(evt->kind==UI_EventKind_Magnify && contains_2f32(o->region,evt->pos))
    {s->world_zoom=Clamp(.45f,s->world_zoom*uishell_overview_scale_from_event(evt),4.f);ui_eat_event(evt);rd_request_frame();}
  UI_Signal sig=ui_signal_from_box(scene);
  if(ui_pressed(sig)){s->lens_drag=v2f32(s->world_yaw,s->world_pitch);s->overview_dragged=0;}
  if(ui_dragging(sig))
  {
    Vec2F32 delta=ui_drag_delta();
    if(Max(abs_f32(delta.x),abs_f32(delta.y))>4){s->overview_dragged=1;}
    if(s->overview_dragged)
    {
      s->world_yaw=s->lens_drag.x-delta.x*4.f/dim.x;
      s->world_pitch=Clamp(.12f,s->lens_drag.y+delta.y*3.f/dim.y,1.45f);
      rd_request_frame();
    }
  }
  F32 scroll=sig.scroll_px.y+sig.scroll.y*30.f;
  if(scroll!=0){s->world_zoom=Clamp(.45f,s->world_zoom*exp(-scroll*.004),4.f);rd_request_frame();}
  if(ui_clicked(sig) && !s->overview_dragged && hit)
  {
    U64 index=wh_world_group(f,hover.group);
    if(s->prism_trace){fprintf(stderr,"World hit group=%llu cluster=%llu item=%llu\n",hover.group,hover.cluster,hover.item);}
    if(index!=max_U64)
    {
      if(o->inspector){wh_pick_group(s,fitted && hover.cluster?hover.cluster:hover.group);}
      else if(!fitted || index!=f->group){move->zooms=1;move->zoom_group=index;}
      else if(hover.item)
      {
        for(U64 i=0;i<f->tile_count;i++)if(f->tiles[i].group==index && f->tiles[i].item_id==hover.item)
        {move->activates=1;move->activate_item=hover.item;break;}
      }
    }
  }
  return 1;
}
