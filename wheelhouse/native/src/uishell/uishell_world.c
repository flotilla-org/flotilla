// Spatial overview bridge. See tools/prism-overview/SPATIAL-COMPOSITION.md.
typedef struct {U32 mode; F32 yaw,pitch,zoom,focus; U64 target,branch,previous; F32 blend;} WH_WorldPose;
typedef struct {U64 group,cluster,item; F32 x,y;} WH_WorldTarget;
extern int wh_world_step(void *,const void *,size_t,U32,U32,void **,WH_WorldPose *,const void *,size_t,U64);
extern _Bool wh_world_current(void *,U64,U32);
extern _Bool wh_world_hit(void *,F32,F32,WH_WorldTarget *);
extern _Bool wh_world_visible(void *,size_t);
extern int wh_world_label(void *,size_t,WH_WorldTarget *);

internal U64
wh_world_group(WheelhouseOverviewFrame *f,U64 id)
{
  for(U64 i=0;i<f->group_count;i++){if(f->groups[i].group_id==id){return i;}}
  return max_U64;
}

internal void
wh_world_activate(UIShell_Overview *o,UIShell_OverviewMove *move,WH_WorldTarget hit,U64 parent)
{
  WheelhouseDestination dest={0};
  U64 index=wh_world_group(o->frame,hit.group);
  if(index==max_U64 || !wheelhouse_spatial_destination(o->state->core,o->frame->content_version,
                                                       parent,hit.group,hit.cluster,hit.item,&dest)){return;}
  if(o->inspector){wh_pick_group(o->state,dest.branch?dest.branch:(dest.item?hit.cluster:hit.group));}
  else if(dest.branch){wh_world_enter(o->state,dest.branch);}
  else if(dest.item){move->activates=1;move->activate_item=dest.item;}
  else {move->zooms=1;move->zoom_group=index;}
}

// Reserve a single hit rectangle per visible label. Dense projections
// keep the underlying 3D picks even when no adjacent label fits.
internal B32
wh_world_label_place(Vec2F32 dim,Vec2F32 anchor,F32 width,B32 item,Rng2F32 *used,U64 count)
{
  F32 x=anchor.x,y=anchor.y;
  F32 offsets[]={0, width*.5f+34, -width*.5f-34, width*.5f+80, -width*.5f-80};
  for(U64 i=item?1:0;i<ArrayCount(offsets);i++)
  {
    F32 center=x+offsets[i];
    Rng2F32 box=r2f32p(center-width*.5f,y,center+width*.5f,y+24);
    if(box.x0<4 || box.x1>dim.x-4 || box.y0<84 || box.y1>dim.y-54){continue;}
    B32 free_slot=1;
    for(U64 j=0;j<count;j++)
    {
      Vec2F32 overlap=dim_2f32(intersect_2f32(pad_2f32(box,3),used[j]));
      if(overlap.x>0 && overlap.y>0){free_slot=0;break;}
    }
    if(!free_slot){continue;}
    if(i)
    {
      F32 edge=center>x ? box.x0 : box.x1;
      ui_set_next_rect(r2f32p(Min(edge,x),y+11,Max(edge,x),y+13));
      UI_BackgroundColor(ui_color_from_name(str8_lit("text")))
      {ui_build_box_from_key(UI_BoxFlag_DrawBackground,ui_key_zero());}
    }
    used[count]=box;
    ui_set_next_rect(box);
    return 1;
  }
  return 0;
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
  WheelhouseCaption active={0};
  if(!fitted || s->world_target!=f->groups[f->group].group_id ||
     (s->world_branch && (!wh_world_find(s,s->world_branch,&active) || active.group!=f->group)))
  {s->world_branch=s->world_previous=0;s->world_blend=1;}
  if(fitted){s->world_target=f->groups[f->group].group_id;}
  F32 target=fitted ? 1 : 0;
  F32 dt=Clamp(0.,o->now_ms-s->world_ms,50.);
  s->world_ms=o->now_ms;
  s->world_focus=o->motion ? s->world_focus+(target-s->world_focus)*(1-expf(-dt*.011f)) : target;
  if(fabsf(target-s->world_focus)<.002f){s->world_focus=target;}
  else {rd_request_frame();}
  s->world_blend=o->motion ? Min(1.f,s->world_blend+dt/320.f) : 1;
  if(s->world_blend<1){rd_request_frame();}
  F32 t=s->world_blend;
  WH_WorldPose pose={mode,s->world_yaw,s->world_pitch,s->world_zoom,s->world_focus,s->world_target,
                     s->world_branch,s->world_previous,t*t*(3-2*t)};
  WheelhouseSpatialInputs inputs={0};
  if(!wheelhouse_spatial_inputs(s->core,&inputs) || inputs.revision!=f->content_version){return 0;}
  U64 n=inputs.tile_count, total=inputs.branch_count;
  U64 parent=s->world_branch?s->world_branch:s->world_target;
  void *raw=0;
  F32 scale=Min(1.f,2048.f/Max(dim.x,dim.y));
  int result=wh_world_step(s->prism,inputs.tiles,n,dim.x*scale,dim.y*scale,&raw,&pose,inputs.branches,total,inputs.revision);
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
  // The worker may still be displaying the previous membership or lens.
  B32 current=wh_world_current(s->prism,inputs.revision,mode);
  B32 hit=current && wh_world_hit(s->prism,mouse.x/dim.x,mouse.y/dim.y,&hover);
  Rng2F32 *used=push_array(a,Rng2F32,total+n);
  U64 labels=0;
  for(U64 i=0;current;i++)
  {
    WH_WorldTarget t={0};
    int ok=wh_world_label(s->prism,i,&t);
    if(ok<0){break;}
    if(!ok || !!t.cluster!=fitted){continue;}
    U64 index=wh_world_group(f,t.group);
    if(index==max_U64 || (fitted && s->world_target!=t.group)){continue;}
    const WheelhouseOverviewGroup *g=f->groups+index;
    String8 text=push_str8f(a,"%S  ·  %I64u",uishell_overview_text(a,g->heading),(U64)g->count);
    if(t.item)
    {
      if(t.cluster!=parent){continue;}
      text=str8_zero();
      for(U64 j=0;j<f->tile_count;j++)if(f->tiles[j].item_id==t.item && f->tiles[j].group==index)
      {text=uishell_overview_text(a,f->tiles[j].title);break;}
      if(!text.size){continue;}
    }
    else if(t.cluster)
    {
      WheelhouseCaption cap={0};
      if(!wh_world_find(s,t.cluster,&cap) || cap.parent!=parent){continue;}
      text=uishell_overview_text(a,cap.text);
    }
    F32 x=t.x*dim.x,y=t.y*dim.y+(t.cluster ? 15 : 12);
    if(y<72 || y>dim.y-28 || !wh_world_visible(s->prism,i)){continue;}
    F32 w=Clamp(60.f,fnt_dim_from_tag_size_string(ui_top_font(),ui_top_font_size(),0,0,text).x+20.f,200.f);
    if(labels>=total+n || !wh_world_label_place(dim,v2f32(x,y),w,!!t.item,used,labels)){continue;}
    labels++;
    UI_Signal label={0};
    UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(5)
      label=ui_buttonf("%S###world_%I64u_%I64u_%I64u",text,t.group,t.cluster,t.item);
    if(ui_pressed(label)){s->world_press_revision=inputs.revision;}
    if(ui_clicked(label) && s->world_press_revision==inputs.revision)
    {
      if(s->prism_trace){fprintf(stderr,"World label group=%llu cluster=%llu item=%llu\n",t.group,t.cluster,t.item);}
      wh_world_activate(o,move,t,fitted?parent:0);
    }
  }
  if(hit && !fitted)
  {
    U64 i=wh_world_group(f,hover.group);
    if(i!=max_U64)
    {
      WheelhousePlotPoint point={0};
      wheelhouse_presentation_point(s->core,i,&point);
      ui_set_next_rect(r2f32p(16,dim.y-48,dim.x-12,dim.y-12));
      ui_labelf("%S   ·   %S  %S   ·   %S  %S   ·   %I64u items",
        uishell_overview_text(a,f->groups[i].heading),uishell_overview_text(a,o->style.axis_x),wh_measure(a,point.x),
        uishell_overview_text(a,o->style.axis_y),wh_measure(a,point.y),(U64)f->groups[i].count);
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
  if(ui_pressed(sig))
  {
    s->lens_drag=v2f32(s->world_yaw,s->world_pitch);
    s->overview_dragged=0;
    s->world_press_revision=inputs.revision;
    s->world_press_parent=parent;
    s->world_press_mode=current?mode:0;
  }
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
  // During a flight the marker can cross the pointer between press and release.
  // Pick the displayed release pose only while the same scene and scope are active.
  if(ui_clicked(sig) && !s->overview_dragged && hit && s->world_press_revision==inputs.revision &&
     s->world_press_parent==parent && s->world_press_mode==mode)
  {
    if(s->prism_trace){fprintf(stderr,"World hit group=%llu cluster=%llu item=%llu\n",hover.group,hover.cluster,hover.item);}
    wh_world_activate(o,move,hover,fitted?parent:0);
  }
  return 1;
}
