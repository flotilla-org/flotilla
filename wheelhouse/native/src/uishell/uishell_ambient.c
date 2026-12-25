// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Optional Mac dashboard image lease. See docs/design/ambient.md.
#if OS_MAC && defined(WHEELHOUSE_JACKSTAY)
#include <dispatch/dispatch.h>
#include <sys/socket.h>
#include <fcntl.h>
typedef struct UIShell_AmbientSource UIShell_AmbientSource;
struct UIShell_AmbientSource
{
  char endpoint[128];
  UIShell_JackstayMedia media;
  U64 last_image_us, retry_us;
  B32 native;
  B32 stopping;
};
typedef struct UIShell_Ambient UIShell_Ambient;
struct UIShell_Ambient
{
  B32 configured, enabled, visible;
  U64 built, start_us, version, poll_frame;
  B32 changed;
  R_Handle garden;
  U8 *pixels;
  int row;
  UIShell_AmbientSource live, spare;
  int owner;
  dispatch_source_t owner_read;
  B32 owner_paused;
  B32 events, wake;
  U8 serial, accepted;
  char prefix[64];
  char *metal_ids, *metal_token;
};

global UIShell_Ambient uishell_ambient;

// Consume the launcher grant before mac_state caches the child environment.
// A restored workspace can start connectors without ever drawing Welcome.
internal B32
uishell_ambient_capture(void)
{
  UIShell_Ambient *a = &uishell_ambient;
  char *mode = getenv("WHEELHOUSE_AMBIENT");
  char *value = getenv("WH_AMBIENT_OWNER_FD");
  char *wake = getenv("WH_AMBIENT_OWNER_WAKE");
  char *ids = getenv("WH_AMBIENT_METAL_IDS");
  char *token = getenv("WH_AMBIENT_METAL_TOKEN");
  if(!mode && !value && !wake && !ids && !token) { return 1; }
  a->events = mode && !strncmp(mode,"lease2:",7);
  if(value)
  {
    char *prefix = a->events ? mode+7 : mode && !strncmp(mode,"lease:",6) ? mode+6 : 0;
    char *end = 0;
    long fd = strtol(value, &end, 10);
    int one = 1, kind = 0;
    socklen_t len = sizeof(kind);
    if(!*end && fd >= 3 && fd <= INT_MAX &&
       !getsockopt((int)fd,SOL_SOCKET,SO_TYPE,&kind,&len) && kind == SOCK_STREAM)
    {
      if(!prefix || !*prefix || strlen(prefix) > 56 ||
         strspn(prefix,"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-") != strlen(prefix) ||
         fcntl((int)fd,F_SETFD,FD_CLOEXEC) < 0 ||
         setsockopt((int)fd,SOL_SOCKET,SO_NOSIGPIPE,&one,sizeof(one)))
      {
        close((int)fd);
      }
      else
      {
        MemoryCopy(a->prefix,prefix,strlen(prefix)+1);
        a->owner = (int)fd;
        a->wake = a->events || (wake && !strcmp(wake,"1"));
        if(ids && !(a->metal_ids = strndup(ids,strlen(ids)))) { return 0; }
        if(token && !(a->metal_token = strndup(token,strlen(token)))) { return 0; }
        a->enabled = 1;
      }
    }
  }
  return !unsetenv("WHEELHOUSE_AMBIENT") && !unsetenv("WH_AMBIENT_OWNER_FD") &&
         !unsetenv("WH_AMBIENT_OWNER_WAKE") && !unsetenv("WH_AMBIENT_METAL_IDS") &&
         !unsetenv("WH_AMBIENT_METAL_TOKEN");
}

internal void
uishell_ambient_configure(UIShell_Ambient *a)
{
  a->configured = 1;
  if(!a->owner || !a->wake) { return; }
  int fd = a->owner;
  // A silent or dead publisher cannot wake the UI for its own replacement.
  a->owner_read = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ,fd,0,dispatch_get_main_queue());
  if(a->owner_read)
  {
    dispatch_source_set_event_handler(a->owner_read, ^{
      if(a->owner_read && !a->owner_paused)
      {
        // Readiness is level-triggered. A hidden window or busy spare
        // can defer consumption for many frames.
        dispatch_suspend(a->owner_read);
        a->owner_paused = 1;
        wm_send_wakeup_event();
      }
    });
    dispatch_source_set_cancel_handler(a->owner_read, ^{ close(fd); });
    dispatch_resume(a->owner_read);
  }
}

internal void
uishell_ambient_release(R_Handle *texture)
{
  if(!r_handle_match(*texture, r_handle_zero())) { r_tex2d_release(*texture); }
  *texture = r_handle_zero();
}

// A Julia orbit trap. Bake a few scan lines per frame, then animate only the crop.
internal void
uishell_ambient_garden(UIShell_Ambient *a)
{
  enum { W = 960, H = 540 };
  if(!r_handle_match(a->garden, r_handle_zero())) { return; }
  if(!a->pixels) { a->pixels = malloc(W*H*4); }
  if(!a->pixels) { return; }
  U64 until = now_time_us()+700;
  do
  {
    int y = a->row++;
    for(int x = 0; x < W; ++x)
    {
      F32 u = (x-W*0.5f)/H, v = (y-H*0.5f)/H;
      F32 r = u*1.86f + v*0.42f, i = v*1.86f - u*0.42f;
      F32 trap = 1;
      int n = 0;
      for(; n < 46 && r*r+i*i < 16; ++n)
      {
        F32 d = fabsf(r*r+i*i-0.54f);
        trap = Min(trap, d);
        F32 next = r*r-i*i-0.745f;
        i = 2*r*i+0.113f;
        r = next;
      }
      F32 vein = 1/(1+trap*65), depth = n/46.f;
      F32 glint = vein*vein, mist = depth*(1-depth);
      F32 intensity = 0.32f+0.68f*Min(1.f, 4*u*u+7*v*v);
      U8 *p = a->pixels+4*(y*W+x);
      p[0] = (U8)(8+intensity*(18*depth+105*glint+24*mist));
      p[1] = (U8)(14+intensity*(12*depth+65*vein+178*mist));
      p[2] = (U8)(25+intensity*(26*depth+28*vein+216*mist));
      p[3] = 255;
    }
  } while(a->row < H && now_time_us() < until);
  if(a->row != H) { rd_request_frame(); return; }
  a->garden = r_tex2d_alloc(R_ResourceKind_Static, v2s32(W,H), R_Tex2DFormat_RGBA8, a->pixels);
  free(a->pixels);
  a->pixels = 0;
  a->row = 0;
}

internal void
uishell_ambient_stop(UIShell_AmbientSource *a)
{
  if(!a->media.session) { uishell_jackstay_release_gpu(&a->media); }
  else if(!a->stopping)
  {
    wh_js_present(a->media.session, 640, 360, 1, false, false);
    uishell_jackstay_drop_frames(&a->media);
    wh_js_stop(a->media.session);
    a->stopping = 1;
  }

  a->media.version = a->last_image_us = 0;
}

internal U8
uishell_ambient_receive(UIShell_AmbientSource *a, U64 now)
{
  if(a->stopping) { return 0; }
  if(!a->media.session)
  {
    if(now < a->retry_us) { rd_request_frame_at(a->retry_us); return 0; }
    WH_JS_Endpoint ep = {a->endpoint, "", true, WH_JS_MEDIA_AMBIENT, 0, 0};
    if(uishell_ambient.events) { ep.kind = WH_JS_MEDIA_AMBIENT_LEASED; }
    WH_JS_Gpu gpu = {0};
    if(a->native)
    {
      ep.kind = uishell_ambient.events ? WH_JS_MEDIA_AMBIENT_METAL : WH_JS_MEDIA_MACOS;
      ep.input = a->endpoint;
      ep.token = uishell_ambient.metal_token;
      if(!ep.token || !ep.token[0]) { return 'D'; }
      gpu = uishell_jackstay_gpu(&a->media);
      if(!gpu.device || !gpu.release_fence)
      {
        uishell_ambient_stop(a);
        return 'D';
      }
    }
    a->media.session = wh_js_create(ep, gpu, uishell_jackstay_wake, 0);
    a->retry_us = now+2000000;
    if(!a->media.session) { rd_request_frame_at(a->retry_us); return 0; }
    wh_js_connect(a->media.session, false);
    wh_js_present(a->media.session, 640, 360, 1, true, false);
    a->last_image_us = now;
  }
  WH_JS_State state = {0};
  WH_JS_Frame frame = {0};
  U64 remaining = wh_js_snapshot_remaining_us(a->media.session, &state, &frame, a->media.version);
  if(frame.native || frame.pixels)
  {
    if(frame.version && frame.width && frame.height &&
       frame.width <= 640 && frame.height <= 360)
    {
      B32 usable = uishell_jackstay_take_frame(&a->media, &frame);
      if(!usable && uishell_ambient.events)
      {
        uishell_ambient_stop(a);
        return 'D';
      }
      if(a->media.version == frame.version)
      {
        a->last_image_us = now;
      }
    }
    else
    {
      if(frame.native) { wh_js_frame_release(a->media.session,&frame,0); }
      else { wh_js_pixels_free(frame.pixels); }
      // Repeated invalid imports must not keep a mailbox lease alive.
      if(uishell_ambient.events) { uishell_ambient_stop(a); return 'D'; }
    }
  }
  U64 deadline = remaining == UINT64_MAX ? a->last_image_us + (a->media.version ? 1500000 : 8000000) : now + remaining;
  if(state.stopped || now >= deadline)
  {
    uishell_ambient_stop(a);
    a->retry_us = now+2000000;
    rd_request_frame_at(a->retry_us);
    return state.stopped ? 'D' : 'T';
  }
  rd_request_frame_at(deadline);
  return 0;
}
internal B32
uishell_ambient_reap(UIShell_AmbientSource *source)
{
  if(!source->stopping) { return 0; }
  if(!wh_js_destroy(&source->media.session)) { rd_request_frame_at(now_time_us()+50000); return 1; }
  uishell_jackstay_release_gpu(&source->media);
  MemoryZeroStruct(&source->media);
  source->stopping = 0;
  rd_request_frame();
  return 0;
}

internal void
uishell_ambient_revoke(UIShell_Ambient *a)
{
  if(a->owner_read)
  {
    dispatch_source_cancel(a->owner_read);
    if(a->owner_paused) { dispatch_resume(a->owner_read); }
    dispatch_release(a->owner_read);
    a->owner_read = 0;
    a->owner_paused = 0;
  }
  else if(a->owner) { close(a->owner); }
  a->owner = 0;
  if(a->metal_token)
  {
    for(volatile char *p = a->metal_token; *p; ++p) { *p = 0; }
    free(a->metal_token);
    a->metal_token = 0;
  }
  free(a->metal_ids);
  a->metal_ids = 0;
  a->live.endpoint[0] = a->spare.endpoint[0] = 0;
  uishell_ambient_stop(&a->live);
  uishell_ambient_stop(&a->spare);
}

// A legacy owner reads a single receipt. An event owner must also be
// able to distinguish loss of the live source from a pending offer.
internal void
uishell_ambient_report(UIShell_Ambient *a, U8 kind, U8 generation)
{
  U8 event[2] = {kind, generation};
  U8 receipt = kind == 'A' ? generation : 0;
  size_t len = a->events ? sizeof(event) : sizeof(receipt);
  if(send(a->owner, a->events ? event : &receipt, len, MSG_DONTWAIT) != (ssize_t)len)
  {
    uishell_ambient_revoke(a);
  }
}

internal void
uishell_ambient_offer(UIShell_Ambient *a, U64 now)
{
  UIShell_AmbientSource *next = &a->spare;
  U8 id = 0;
  B32 busy = next->endpoint[0] || next->stopping;
  ssize_t n = recv(a->owner, &id, 1, MSG_DONTWAIT | (busy ? MSG_PEEK : 0));
  if(n == 0 || (n < 0 && errno != EAGAIN && errno != EINTR) ||
     (n > 0 && (!id || id <= a->serial)))
  {
    uishell_ambient_revoke(a);
    return;
  }
  // Re-arm after a consumed offer or an empty read (a previous tick
  // may already have consumed the byte). Never re-arm on a peek.
  if(a->owner_paused && (!busy || n < 0))
  {
    a->owner_paused = 0;
    dispatch_resume(a->owner_read);
  }
  if(n > 0 && !busy)
  {
    a->serial = id;
    snprintf(next->endpoint, sizeof(next->endpoint), "%s-%u", a->prefix, (unsigned)id);
    // Explicit local experiment. Generation routing remains with the owner.
    const char *ids = a->metal_ids;
    char match[8];
    snprintf(match,sizeof(match),",%u,",(unsigned)id);
    next->native = ids && strstr(ids,match) != 0;
    next->retry_us = 0;
  }
  if(!next->endpoint[0]) { return; }
  uishell_ambient_receive(next, now);
  if(!next->media.version && next->media.session && !next->stopping) { return; }

  // One outstanding offer. The owner keeps both processes until we can draw
  // the new texture. A failed candidate never modifies the current receiver.
  U8 reply = next->media.version ? a->serial : 0;
  if(reply)
  {
    UIShell_AmbientSource old = a->live;
    a->accepted = reply;
    a->live = *next;
    *next = old;
  }
  uishell_ambient_stop(next);
  next->endpoint[0] = 0;
  uishell_ambient_report(a, reply ? 'A' : 'R', a->serial);
}

internal void
uishell_ambient_draw(RD_WindowState *window, Vec2F32 size)
{
  UIShell_Ambient *a = &uishell_ambient;
  if(!a->configured) { uishell_ambient_configure(a); }
  if(!a->enabled || window == &rd_nil_window_state || size.x <= 0 || size.y <= 0 ||
     wm_window_is_minimized(window->os)) { return; }
  MAC_WM_Window *host = mac_wm_window_from_handle(window->os);
  if(!host || !([host->ns_window occlusionState] & NSWindowOcclusionStateVisible)) { return; }
  RD_WorkspaceSurfaceEntry *entry = window->active_workspace_surface_entry;
  if(entry && !entry->composite) { return; }

  U64 now = now_time_us();
  if(!a->visible) { a->start_us = now; a->visible = 1; }
  a->built = rd_state->frame_index;
  if(a->poll_frame != a->built+1)
  {
    a->poll_frame = a->built+1;
    U64 previous = a->version;
    R_Handle garden = a->garden;
    U64 prior = a->live.media.version;
    WH_Jackstay *peer = a->live.media.session;
    if(a->live.endpoint[0])
    {
      U8 loss = uishell_ambient_receive(&a->live, now);
      if(loss && a->events && a->owner)
      {
        // One terminal event per accepted generation. A late publisher
        // must not resurrect its slot while the owner decides what to do.
        a->live.endpoint[0] = 0;
        uishell_ambient_report(a, loss, a->accepted);
      }
    }
    else if(a->live.media.session) { uishell_ambient_stop(&a->live); }
    if(a->owner) { uishell_ambient_offer(a, now); }
    // Producer versions are local and can repeat on handover.
    if(peer != a->live.media.session || prior != a->live.media.version) { a->version += 1; }
    uishell_ambient_garden(a);
    a->changed = previous != a->version || !r_handle_match(garden, a->garden);
  }
  // A Jackstay wake can build without a drawable. Keep the update pending
  // independently for every window that actually uses this image.
  if(a->changed && !window->render_ready) { window->render_pending = 1; }
  R_Handle texture = a->garden;
  if(a->live.media.version) { texture = a->live.media.texture; }
  if(r_handle_match(texture, r_handle_zero())) { return; }
  Vec2S32 pixels = r_size_from_tex2d(texture);
  F32 scale = Min(pixels.x/size.x, pixels.y/size.y);
  F32 x = 0.5f, y = 0.5f;
  if(r_handle_match(texture, a->garden))
  {
    F32 t = ((now-a->start_us)/83333)*0.083333f;
    Vec2F32 mouse = ui_mouse();
    x += 0.28f*sinf(t*0.14f) + 0.12f*Clamp(-1.f, mouse.x/size.x-0.5f, 1.f);
    y += 0.25f*sinf(t*0.19f) + 0.12f*Clamp(-1.f, mouse.y/size.y-0.5f, 1.f);
    scale *= 0.90f;
    rd_request_frame_at(now+83333);
  }
  F32 w = size.x*scale, h = size.y*scale;
  x *= pixels.x-w;
  y *= pixels.y-h;
  rd_workspace_surface_contribute_version(a->version);
  UI_ImageDrawData *draw = push_array(ui_build_arena(), UI_ImageDrawData, 1);
  draw->texture = texture;
  draw->sample_kind = R_Tex2DSampleKind_Linear;
  draw->region = r2f32p(x,y,x+w,y+h);
  draw->tint = v4f32(1,1,1,1);
  ui_box_equip_custom_draw(ui_top_parent(), ui_image_draw, draw);
}

// A wake can skip the build. A live resize can nest another update while
// pumping events. Only the last completed build tells us what is visible.
internal B32
uishell_ambient_end(U64 frame_index, B32 quit)
{
  UIShell_Ambient *a = &uishell_ambient;
  if(!a->enabled) { return 0; }
  if(quit || (a->visible && rd_state->frame_index != frame_index && a->built+1 != rd_state->frame_index))
  {
    a->visible = 0;
    free(a->pixels);
    a->pixels = 0;
    a->row = 0;
    uishell_ambient_release(&a->garden);
    uishell_ambient_stop(&a->live);
    uishell_ambient_stop(&a->spare);
    if(quit && a->owner) { uishell_ambient_revoke(a); }
    if(a->owner && a->spare.endpoint[0])
    {
      a->spare.endpoint[0] = 0;
      uishell_ambient_report(a, 'R', a->serial);
    }
  }
  B32 pending = uishell_ambient_reap(&a->live);
  pending |= uishell_ambient_reap(&a->spare);
  return pending;
}
#else
#define uishell_ambient_draw(window, size) ((void)0)
#define uishell_ambient_end(frame_index, quit) ((void)(frame_index), 0)
#endif
