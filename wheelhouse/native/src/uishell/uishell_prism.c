// Optional Metal underlay. The shell keeps the camera, previews and input.
extern void *wh_prism_new(void);
extern void *wh_prism_new_pooled(void);
extern const void *wh_prism_acquire(void *);
extern void wh_prism_hold(const void *);
extern void wh_prism_complete(const void *);
extern void wh_prism_free(void *);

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
    if(s->prism_retry_at && now_time_us()<s->prism_retry_at)
    {
      rd_request_frame_at(s->prism_retry_at);
      return;
    }
    s->prism_retry_at = 0;
    char *flag = getenv("WHEELHOUSE_PRISM");
    if(flag && flag[0] == '1')
    {
      s->prism_trace = getenv("WHEELHOUSE_PRISM_TRACE") != 0;
      s->prism_pending_since = 0;
      char *pool = getenv("WH_PRISM_POOL");
      s->prism_pool = pool && pool[0] == '1';
      s->prism = s->prism_pool ? wh_prism_new_pooled() : wh_prism_new();
    }
    s->prism_disabled = !s->prism;
  }
}

// Only a lost worker (-3) merits reconstruction. A bad frame or device
// mismatch needs the ordinary fallback. Preserve the core and its camera.
internal void
wh_prism_lost(UIShell_SidebarState *s)
{
  U64 now = now_time_us();
  if(s->prism_ready_since && now-s->prism_ready_since>=10000000) { s->prism_failures=0; }
  s->prism_ready_since=0;
  s->prism_stalled=0;
  s->world_image_mode=0;
  s->overview_cursor.active=0;
  wheelhouse_spatial_finish_pick(s->core,(WheelhouseSpatialPick){0});
  if(!r_handle_match(s->prism_image,r_handle_zero())) { r_tex2d_release(s->prism_image); }
  s->prism_image=r_handle_zero();
  wh_prism_free(s->prism);
  s->prism=0;
  s->prism_failures++;
  if(s->prism_failures<=2)
  {
    s->prism_retry_at=now+(s->prism_failures==1 ? 100000 : 400000);
    rd_request_frame_at(s->prism_retry_at);
  }
  else { s->prism_disabled=1; }
  if(s->prism_trace)
  {
    fprintf(stderr,"Prism lost frame=%llu failures=%u retry=%d\n",
            (unsigned long long)rd_state->frame_index,s->prism_failures,!s->prism_disabled);
  }
}

// A slow worker still owns its GPU resources. Keep one worker and use
// native controls until a response arrives. Only disconnects restart it.
internal B32
wh_prism_waiting(UIShell_SidebarState *s, int result)
{
  if(result!=1)
  {
    if(s->prism_stalled && s->prism_trace) { fprintf(stderr,"Prism responsive result=%d\n",result); }
    s->prism_stalled=0;
    s->prism_pending_since=0;
    if(result==3) {rd_request_frame();}
    return 0;
  }
  U64 now=now_time_us();
  if(!s->prism_pending_since) {s->prism_pending_since=now;}
  if(now-s->prism_pending_since<1000000)
  {
    rd_request_frame();
    return 0;
  }
  if(!s->prism_stalled)
  {
    s->prism_stalled=1;
    // Keyboard navigation revalidates its occurrence against the visible
    // native targets. Pointer capture belongs to the interrupted surface.
    wheelhouse_spatial_finish_pick(s->core,(WheelhouseSpatialPick){0});
    if(s->prism_trace) {fprintf(stderr,"Prism stalled, using native overview\n");}
  }
  rd_request_frame_at(now+250000);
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
  if(result == -2) { return; }
  U64 live = counts[0], cards = counts[1];
  if(s->prism_trace)
  {
    fprintf(stderr, "Prism frame=%llu version=%llu result=%d live=%llu card=%llu chip=%llu closed=%llu flying=%u\n",
            (unsigned long long)rd_state->frame_index, (unsigned long long)f->content_version, result,
            (unsigned long long)live, (unsigned long long)cards, (unsigned long long)(f->tile_count-live-cards),
            (unsigned long long)counts[2], f->flying);
  }
  U64 pending=s->prism_pending_since;
  wh_prism_waiting(s,result);
  if(result == 1) {return;}
  if(result == 2)
  {
    R_Handle handle = uishell_prism_retain(s,raw);
    if(!r_handle_match(s->prism_image, r_handle_zero())) { r_tex2d_release(s->prism_image); }
    s->prism_image = handle;
    if(!s->prism_ready_since) {s->prism_ready_since=now_time_us();}
    if(s->prism_trace && !r_handle_match(handle, r_handle_zero()))
    {
      if(uishell_overview_benchmark.enabled && uishell_overview_benchmark.count == 32 && getenv("WH_PROTOTYPE_FLEET"))
      {
        fprintf(stderr, "Fleet begin\n");
        for(U64 i = 0; i < f->cluster_count; i++)
        {
          const WheelhouseOverviewCluster *c = &f->clusters[i];
          WheelhouseText head = f->groups[c->group].heading;
          fprintf(stderr, "Fleet cluster %zu %zu %.*s %.*s %zu %zu %u %u %llu\n",
                  c->group, c->cluster, (int)head.len, head.data, (int)c->label.len, c->label.data,
                  c->count, c->attention, c->open, c->current, (unsigned long long)c->cluster_id);
        }
        for(U64 i = 0; i < f->tile_count; i++)
        {
          const WheelhouseOverviewTile *t = &f->tiles[i];
          fprintf(stderr, "Fleet tile %zu %zu %.*s %.*s %.*s %u %llu\n", t->group, t->cluster,
                  (int)t->title.len, t->title.data, (int)t->kind.len, t->kind.data, (int)t->status.len,
                  t->status.data, t->attention, (unsigned long long)t->item_id);
        }
      }
      fprintf(stderr, "Prism Metal tiles=%llu wait_us=%llu frame=%llu\n", (unsigned long long)f->tile_count,
              (unsigned long long)(pending ? now_time_us()-pending : 0), (unsigned long long)rd_state->frame_index);
    }
    s->prism_pending_since = 0;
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
