// Optional Metal underlay. The shell keeps the camera, previews and input.
extern const void *wh_prism_acquire(void *);
extern void wh_prism_hold(const void *);
extern void wh_prism_complete(const void *);
extern void wh_prism_free(void *);
extern void wh_prism_reject_image(void *);
extern _Bool wh_prism_pending(void *, U64 *);

internal R_Handle
uishell_prism_retain(UIShell_SidebarState *s,void *raw)
{
  id<MTLTexture> image = (id<MTLTexture>)raw;
  R_Handle handle = {0};
  if(!image || image.device != r_mtl_state->device) { return handle; }
  MutexScopeW(r_mtl_state->device_rw_mutex)
  {
    R_MTL_Tex2D *tex = r_mtl_state->free_tex2d;
    if(tex) { SLLStackPop(r_mtl_state->free_tex2d); }
    else { tex = push_array_no_zero(r_mtl_state->arena, R_MTL_Tex2D, 1); }
    MemoryZeroStruct(tex);
    if(s->prism_pool)
    {
      tex->read_lease = wh_prism_acquire(s->prism);
      tex->hold_read = wh_prism_hold;
      tex->end_read = wh_prism_complete;
    }
    tex->texture = [image retain];
    tex->kind = R_ResourceKind_Dynamic;
    tex->format = R_Tex2DFormat_RGBA8;
    tex->size = v2s32(image.width, image.height);
    handle = r_mtl_handle_from_tex2d(tex);
  }
  return handle;
}

typedef struct { R_Handle image; Rng2F32 local, uv; } UIShell_PrismDraw;

internal UI_BOX_CUSTOM_DRAW(uishell_prism_draw)
{
  UIShell_PrismDraw *draw = user_data;
  R_Handle *handle = &draw->image;
  Rng2F32 dst = r2f32(add_2f32(draw->local.p0,box->rect.p0),add_2f32(draw->local.p1,box->rect.p0));
  Vec2S32 size = r_size_from_tex2d(*handle);
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    dr_img(dst, r2f32p(draw->uv.x0*size.x,draw->uv.y0*size.y,draw->uv.x1*size.x,draw->uv.y1*size.y), *handle, v4f32(1,1,1,1), 0,0,0);
  }
}

internal void
wh_ensure_prism(UIShell_SidebarState *s)
{
  if(!s->prism && !s->prism_disabled)
  {
    if(s->prism_requested)
    {
      s->prism_trace = getenv("WHEELHOUSE_PRISM_TRACE") != 0;
      char *limit=getenv("WH_PRISM_SILENCE_MS");
      if(limit && *limit)
      {
        char *end=0;
        unsigned long ms=strtoul(limit,&end,10);
        if(!*end && ms && ms<=UINT32_MAX) {s->prism_timeout_us=(U64)ms*1000;}
      }
      char *pool = getenv("WH_PRISM_POOL");
      s->prism_pool = pool && pool[0] == '1';
      char *models = getenv("WH_WORLD_MODELS");
      char *lift = getenv("WH_WORLD_LIFT");
      B32 modeled = models && str8_match(str8_cstring(models),str8_lit("1"),0);
      U32 motion = WHEELHOUSE_MOTION_STATIC;
      if(lift && str8_match(str8_cstring(lift),str8_lit("1"),0)){motion=WHEELHOUSE_MOTION_CPU;}
      if(lift && str8_match(str8_cstring(lift),str8_lit("gpu"),0)){motion=WHEELHOUSE_MOTION_RESIDENT;}
      s->prism = wheelhouse_spatial_open(s->prism_pool,modeled,motion,wm_send_wakeup_event);
    }
    s->prism_disabled = !s->prism;
  }
}

// The worker signals delivery and disconnection through the application
// wakeup queue. A disconnected view keeps the native camera and controls.
internal void
wh_prism_clear_image(UIShell_SidebarState *s)
{
  s->world_image_mode=0;
  s->overview_cursor.active=0;
  wheelhouse_spatial_finish_pick(s->core,(WheelhouseSpatialPick){0});
  if(!r_handle_match(s->prism_image,r_handle_zero())) { r_tex2d_release(s->prism_image); }
  s->prism_image=r_handle_zero();
}

internal void
wh_prism_lost(UIShell_SidebarState *s)
{
  wh_prism_clear_image(s);
  wh_prism_free(s->prism);
  s->prism=0;
  s->prism_disabled=1;
  if(s->prism_trace) {fprintf(stderr,"Prism lost frame=%llu, using native overview\n",(unsigned long long)rd_state->frame_index);}
}

// Use the shell's existing frame deadline. Always drain the worker first.
// A newer camera request alone cannot keep an unresponsive worker alive.
internal B32
wh_prism_silent(UIShell_SidebarState *s)
{
  if(!s->prism_timeout_us) {return 0;}
  U64 after=0;
  if(!wh_prism_pending(s->prism,&after))
  {
    s->prism_deadline_us=0;
    return 0;
  }
  U64 now=now_time_us();
  if(!s->prism_deadline_us || s->prism_after!=after)
  {
    s->prism_after=after;
    s->prism_deadline_us=now+s->prism_timeout_us;
  }
  if(now<s->prism_deadline_us)
  {
    rd_request_frame_at(s->prism_deadline_us);
    return 0;
  }
  if(s->prism_trace) {fprintf(stderr,"Prism silent after=%llu\n",(unsigned long long)after);}
  wh_prism_lost(s);
  rd_request_frame();
  return 1;
}

// Rust has selected a candidate but native adoption can still reject
// its device. Never pair the prior texture with the candidate's picks.
internal B32
wh_prism_adopt(UIShell_SidebarState *s,void *raw)
{
  R_Handle image=uishell_prism_retain(s,raw);
  if(r_handle_match(image,r_handle_zero()))
  {
    if(s->prism_retry) {wh_prism_lost(s);}
    else
    {
      wh_prism_clear_image(s);
      wh_prism_reject_image(s->prism);
      s->prism_retry=1;
      if(s->prism_trace) {fprintf(stderr,"Prism adoption rejected, retrying\n");}
    }
    rd_request_frame();
    return 0;
  }
  s->prism_retry=0;
  if(!r_handle_match(s->prism_image,r_handle_zero())) {r_tex2d_release(s->prism_image);}
  s->prism_image=image;
  return 1;
}

internal void
uishell_prism_layer(UIShell_Overview *o, UI_Box *scene)
{
  UIShell_SidebarState *s = o->state;
  WheelhouseOverviewFrame *f = o->frame;
  wh_ensure_prism(s);
  if(s->world_image_mode)
  {
    if(!r_handle_match(s->prism_image,r_handle_zero())) {r_tex2d_release(s->prism_image);}
    s->prism_image=r_handle_zero();
    s->world_image_mode=0;
  }
  if(!s->prism || s->prism_disabled) { return; }
  WheelhouseOverviewRect bounds = f->bounds;
  F64 w = bounds.x1 - bounds.x0, h = bounds.y1 - bounds.y0;
  size_t counts[3] = {0};
  void *raw = 0;
  int result = wheelhouse_flat_render(s->core, s->prism, f, (const void **)&raw, counts);
  if(result == -3) { wh_prism_lost(s); return; }
  if(result == -2 || wh_prism_silent(s)) { return; }
  U64 live = counts[0], cards = counts[1];
  if(s->prism_trace)
  {
    fprintf(stderr, "Prism frame=%llu version=%llu result=%d live=%llu card=%llu chip=%llu closed=%llu flying=%u\n",
            (unsigned long long)rd_state->frame_index, (unsigned long long)f->content_version, result,
            (unsigned long long)live, (unsigned long long)cards, (unsigned long long)(f->tile_count-live-cards),
            (unsigned long long)counts[2], f->flying);
  }
  if(result == 1) {return;}
  if(result == 2)
  {
    if(!wh_prism_adopt(s,raw)) {return;}
    if(s->prism_trace)
    {
      fprintf(stderr, "Prism Metal tiles=%llu frame=%llu\n", (unsigned long long)f->tile_count,
              (unsigned long long)rd_state->frame_index);
    }
  }
  if(result < 0 || r_handle_match(s->prism_image, r_handle_zero()))
  {
    s->prism_disabled = 1;
    return;
  }
  UIShell_PrismDraw *draw = push_array(ui_build_arena(), UIShell_PrismDraw, 1);
  draw->image = s->prism_image;
  // Reuse the complete cached atlas when entering and leaving a group.
  draw->uv = r2f32p(0,0,1,1);
  WheelhouseOverviewRect visible = bounds;
  if(!wh_group_visible(o,max_U64))
  {
    visible=f->groups[f->group].bounds;
    draw->uv=r2f32p((visible.x0-bounds.x0)/w,(visible.y0-bounds.y0)/h,
                    (visible.x1-bounds.x0)/w,(visible.y1-bounds.y0)/h);
  }
  draw->local = uishell_overview_rect(o,visible);
  ui_box_equip_custom_draw(scene, uishell_prism_draw, draw);
}
