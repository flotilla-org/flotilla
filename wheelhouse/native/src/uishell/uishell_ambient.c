// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Optional Mac dashboard image lease. See docs/design/ambient.md.
#if OS_MAC && defined(WHEELHOUSE_JACKSTAY)
#include <dispatch/dispatch.h>
#include <sys/socket.h>
#include <fcntl.h>
enum { Ambient_Garden, Ambient_Eddy, Ambient_Spool, Ambient_Vesper, Ambient_Copper };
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
  B32 configured, enabled, visible, launch_override;
  U64 settings_frame;
  U64 built, start_us, version, poll_frame;
  B32 changed;
  U32 kind;
  B32 still;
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

internal void
uishell_ambient_select(UIShell_Ambient *a, String8 mode)
{
  local_persist String8 names[] =
  {
    str8_lit_comp("garden"), str8_lit_comp("eddy"), str8_lit_comp("spool"),
    str8_lit_comp("vesper"), str8_lit_comp("copper"),
  };
  a->enabled = 0;
  a->still = str8_match(str8_prefix(mode, 6), str8_lit("still:"), 0);
  if(a->still) { mode = str8_skip(mode, 6); }
  for EachIndex(i, ArrayCount(names))
  {
    if(str8_match(mode, names[i], 0))
    {
      a->kind = i;
      a->enabled = 1;
      break;
    }
  }
}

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
  a->launch_override = 1;
  if(mode && !value) { uishell_ambient_select(a, str8_cstring(mode)); }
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

internal void
uishell_ambient_clear_image(UIShell_Ambient *a)
{
  a->visible = 0;
  free(a->pixels);
  a->pixels = 0;
  a->row = 0;
  uishell_ambient_release(&a->garden);
}

// All windows share one image. Read the user setting once per frame so
// editing it in one window cannot retire a texture used by another draw.
internal void
uishell_ambient_settings(UIShell_Ambient *a)
{
  if(a->launch_override || a->settings_frame == rd_state->frame_index+1) { return; }
  a->settings_frame = rd_state->frame_index+1;
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  WheelhouseSettingQuery query = rd_setting_query_from_cfg(str8_lit("welcome_background"), user);
  WheelhouseSettingValue value = rd_setting_read(&query, WHEELHOUSE_SETTING_TEXT);
  U32 kind = a->kind;
  B32 enabled = a->enabled, still = a->still;
  uishell_ambient_select(a, str8((U8 *)value.text.data, value.text.len));
  if(enabled != a->enabled || (enabled && (kind != a->kind || still != a->still)))
  {
    uishell_ambient_clear_image(a);
    a->version += 1;
    rd_request_frame();
  }
}

// One coverage field for all windows. The rect shader applies the workspace
// palette after sampling, so changing themes never invalidates the bake.
internal F32
uishell_miniature(U32 kind, F32 x, F32 y)
{
  F32 ink;
  if(kind == Ambient_Eddy)
  {
    // Newton basins of z^3 = 1. Trap a vertical line on the way to a root.
    F32 r = 1.36f*y - .23f*x, i = 1.36f*x + .23f*y;
    F32 trap = 1;
    F32 depth = 0;
    for(int n = 0; n < 12; ++n)
    {
      F32 d = r*r+i*i;
      F32 inv = 1.f/Max(0.000001f,d*d);
      F32 a = (2*r+(r*r-i*i)*inv)/3;
      F32 b = (2*i-2*r*i*inv)/3;
      if(fabsf(a-r)+fabsf(b-i) < .003f) { break; }
      r = a;
      i = b;
      trap = Min(trap, fabsf(r+.31f));
      depth += 1.f/12;
    }
    ink = Min(1.f, .11f+.54f*depth+.62f/(1+22*trap));
  }
  else if(kind == Ambient_Spool)
  {
    F32 u = 5*x+13.32f, v = 5*y+9.21f;
    U32 tile = (U32)u+23*(U32)v;
    U32 hash = (tile ^ 137u)*2654435769u;
    u -= (int)u;
    v -= (int)v;
    if(hash & 0x80000000u) { u = 1-u; }
    if(u+v > 1) { u = 1-u; v = 1-v; }
    F32 d = fabsf(sqrtf(u*u+v*v)-.5f);
    ink = .06f+.83f*Clamp(0.f, (.13f-d)*60, 1.f)
              +.85f*Clamp(0.f, (.022f-fabsf(d-.19f))*60, 1.f);
  }
  else
  {
    F32 u = x-.49f, v = y+.21f;
    F32 d = sqrtf(u*u+v*v);
    ink = .38f+.34f/(1+22*d*d)+.28f*Clamp(0.f,(.103f-d)*160,1.f);
    for(int n = 0; n < 4; ++n)
    {
      F32 p = x*5+n*4;
      F32 h = y+.08f-.112f*n+.10f*sinf(p)+.035f*sinf(2.8f*p)+.012f*sinf(6.3f*p);
      F32 fog = Clamp(0.f,h*5,1.f);
      ink += (.60f-.14f*n+.26f*fog-ink)*Clamp(0.f,h*(65+20*n),1.f);
    }
  }
  F32 edge = Clamp(0.f, 3.2f*x*x+5.f*y*y-.29f, 1.f);
  return ink*(.045f+.955f*edge*(2-edge));
}

internal UI_BOX_CUSTOM_DRAW(uishell_miniature_draw)
{
  UI_ImageDrawData *data = user_data;
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    R_Rect2DInst *inst = dr_img(box->rect,data->region,data->texture,data->tint,0,0,0);
    MemoryCopyArray(inst->corner_radii, box->corner_radii);
    inst->colors[Corner_01] = v4f32(.25f,.86f,.85f,data->tint.w);
    inst->colors[Corner_10] = v4f32(1,.63f,.32f,data->tint.w);
    inst->colors[Corner_11] = v4f32(.67f,.38f,.94f,data->tint.w);
  }
}

// The bottom two scanlines share the ball's texture so the entire picture
// can stay in a single nearest-sampled rect batch.
internal void
uishell_copper_atlas(UIShell_Ambient *a)
{
  if(!r_handle_match(a->garden, r_handle_zero())) { return; }
  U8 pixels[130][128][4] = {0};
  for(int x = 0; x < 128; ++x)
  {
    for(int y = 0; y < 128; ++y)
    {
      F32 u = (x-63.5f)/64, v = (y-63.5f)/64, d = u*u+v*v;
      if(d >= 1) { continue; }
      F32 z = sqrtf(1-d), h = 2*z*v+.13f;
      F32 value = h < 0 ? 1+.81f*h : .12f+.78f*h;
      if(h > .08f && (((int)floorf(4*z*u/h)+(int)floorf(2*(2*d-1)/h)) & 1)) { value *= .58f; }
      F32 glint = (u+.34f)*(u+.34f)+(v+.44f)*(v+.44f);
      value = Clamp(0.f,value+.14f/(.06f+80*glint)+.4f*d*d*d*d,1.f);
      U8 *p = pixels[y][x];
      p[0] = p[1] = p[2] = (U8)(255*value);
      p[3] = 255;
    }
    for(int y = 128; y < 130; ++y)
    {
      U8 *p = pixels[y][x];
      p[0] = p[1] = p[2] = ((x/4+y)&1) ? 255 : 59;
      p[3] = 255;
    }
  }
  a->garden = r_tex2d_alloc(R_ResourceKind_Static,v2s32(128,130),R_Tex2DFormat_RGBA8,pixels);
}

typedef struct UIShell_Copper UIShell_Copper;
struct UIShell_Copper { R_Handle atlas; Vec4F32 stars; F32 phase, em; };

internal UI_BOX_CUSTOM_DRAW(uishell_copper_draw)
{
  UIShell_Copper *s = user_data;
  F32 t = s->phase, x = box->rect.x0, y = box->rect.y0;
  Vec2F32 size = dim_2f32(box->rect);
  F32 w = size.x, h = size.y, unit = Min(w,h);
  if(unit <= 0) { return; }
  F32 border = Clamp(.08f,(h/s->em-18)/9,1.f);
  Vec4F32 cyan = rgba_from_u32(0x37ebffff), pink = rgba_from_u32(0xff339aff);
  Vec4F32 violet = rgba_from_u32(0x8453ffff), gold = rgba_from_u32(0xffbc36ff);
  Vec4F32 palette[] = {cyan, violet, pink, gold};
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Nearest)
  {
    U32 seed = 0x68000;
    for(int i = 0; i < 176; ++i)
    {
      seed = seed*1664525u+1013904223u;
      F32 speed = 1+(i%3);
      F32 u = (seed>>16)/65536.f+speed*t/6.2831853f;
      u -= floorf(u);
      F32 v = .8f*(seed&65535)/65536.f;
      F32 a = u-.5f, b = v-.51f;
      Vec4F32 c = s->stars;
      c.w = .3f*speed*Clamp(0.f,9*a*a+7*b*b-.64f,1.f);
      if(c.w < .02f) { continue; }
      F32 r = speed*unit*.0015f, px = x+u*(w-2*r), py = y+v*h;
      dr_rect(r2f32p(px,py,px+2*r,py+r),c,0,0,0);
    }
    // Copper-style scanline palettes cross in front of the star planes.
    for(int i = 0; i < 4; ++i)
    {
      F32 top = y+h*(.095f+.068f*sinf(3*t+1.37f*i));
      for(int j = 0; j < 12; ++j)
      {
        F32 k = 1-fabsf(j-4.f)/8;
        Vec4F32 c = mix_4f32(v4f32(.04f,.01f,.15f,1),palette[i],k*k);
        if(j == 3 || j == 4) { c = mix_4f32(c,v4f32(1,1,1,1),j == 3 ? .42f : .85f); }
        c.w = border;
        dr_rect(r2f32p(x,top+j*h/240,x+w,top+(j+1)*h/240),c,0,0,0);
      }
    }
    // Each horizontal strip samples a shorter span as the floor approaches.
    for(int j = 0; j < 64; ++j)
    {
      F32 v = (j+.5f)/64, depth = 1/(.16f+v);
      F32 span = 9*depth, mid = 64+5*sinf(2*t);
      int row = 128+((int)(2*depth+12*t/6.2831853f)&1);
      Vec4F32 c = mix_4f32(violet,cyan,v);
      c.w = border*(.25f+.75f*v);
      F32 top = y+h*(.8f+j/320.f);
      R_Rect2DInst *tile = dr_img(r2f32p(x,top,x+w,top+h/320),r2f32p(mid-span,row,mid+span,row+1),
                                  s->atlas,c,0,0,0);
      pink.w = c.w;
      tile->colors[Corner_10] = tile->colors[Corner_11] = pink;
    }
    // Mirrored sine chains leave the middle free for the real Welcome UI.
    for(int side = 0; side < 2; ++side)
    {
      for(int i = 18; i >= 0; --i)
      {
        F32 p = 4*t-.151f*i+3.1415927f*side;
        F32 r = unit*(.014f+.052f*(18-i)/18);
        F32 u = .10f+.031f*cosf(2*p+.75f);
        // Translucent balls accumulate. Fit the chain in the gutter rather
        // than relying on alpha alone where the shortcut legend reaches.
        F32 py = y+h*(.5f+.31f*sinf(p));
        F32 gutter = Max(.5f*w-Max(236.f,22*s->em), fabsf(py-y-.53f*h)-9*s->em);
        F32 fit = Clamp(0.f,gutter/(u*w+r),1.f);
        if(fit < .05f) { continue; }
        r *= fit;
        u *= fit;
        F32 px = x+w*(side ? 1-u : u);
        Vec4F32 c = mix_4f32(palette[side*2],palette[side*2+1],i/18.f);
        if(!i) { c = v4f32(1,1,1,1); }
        dr_img(r2f32p(px-r,py-r,px+r,py+r),r2f32p(0,0,128,128),s->atlas,c,0,0,0);
      }
    }
  }
}

// Bake a few scan lines per frame, then animate only the crop.
internal void
uishell_ambient_garden(UIShell_Ambient *a)
{
  if(a->kind == Ambient_Copper) { uishell_copper_atlas(a); return; }
  int W = a->kind == Ambient_Garden ? 960 : a->kind == Ambient_Vesper ? 320 : 640;
  int H = W*9/16;
  int channels = a->kind ? 1 : 4;
  if(!r_handle_match(a->garden, r_handle_zero())) { return; }
  if(!a->pixels) { a->pixels = malloc(W*H*channels); }
  if(!a->pixels) { return; }
  U64 until = now_time_us()+700;
  do
  {
    int y = a->row++;
    for(int x = 0; x < W; ++x)
    {
      F32 u = (x-W*0.5f)/H, v = (y-H*0.5f)/H;
      if(a->kind)
      {
        a->pixels[y*W+x] = (U8)(255*uishell_miniature(a->kind,u,v));
        continue;
      }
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
  a->garden = r_tex2d_alloc(R_ResourceKind_Static, v2s32(W,H), a->kind ? R_Tex2DFormat_R8 : R_Tex2DFormat_RGBA8, a->pixels);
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
  uishell_ambient_settings(a);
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
  B32 moving = !a->still && !wm_reduce_motion();
  if(a->kind == Ambient_Copper)
  {
    U64 tick = moving ? (now-a->start_us)/50000 : 0;
    UIShell_Copper *s = push_array(ui_build_arena(), UIShell_Copper, 1);
    s->atlas = texture;
    s->em = Max(1.f,ui_top_font_size());
    s->stars = ui_color_from_name(str8_lit("text"));
    s->phase = (tick%400)*(6.2831853f/400);
    rd_workspace_surface_contribute_version(tick+1);
    if(moving) { rd_request_frame_at(a->start_us+(tick+1)*50000); }
    ui_box_equip_custom_draw(ui_top_parent(), uishell_copper_draw, s);
    return;
  }
  if(a->kind && moving)
  {
    U64 tick = (now-a->start_us)/125000;
    F32 t = (tick%960)*(6.2831853f/960);
    scale *= .94f;
    // Limit travel even when a portrait window crops most of the image.
    x += .025f*pixels.x/(pixels.x-size.x*scale)*sinf(t);
    y += .025f*pixels.y/(pixels.y-size.y*scale)*sinf(2*t);
    rd_workspace_surface_contribute_version(tick+1);
    rd_request_frame_at(a->start_us+(tick+1)*125000);
  }
  else if(moving && r_handle_match(texture, a->garden))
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
  if(a->kind)
  {
    Vec4F32 bg = ui_color_from_name(str8_lit("background"));
    draw->tint = mix_4f32(v4f32(.23f,.47f,1,1),ui_color_from_name(str8_lit("text")),.22f);
    draw->tint.w = bg.y > .5f ? .92f : .76f;
    ui_box_equip_custom_draw(ui_top_parent(), uishell_miniature_draw, draw);
  }
  else
  {
    // Garden and external frames contain opaque colour, including behind the shortcuts.
    Vec4F32 bg = ui_color_from_name(str8_lit("background"));
    Vec4F32 text = ui_color_from_name(str8_lit("text"));
    if(text.y < bg.y) { draw->tint.w = .32f; }
    ui_box_equip_custom_draw(ui_top_parent(), ui_image_draw, draw);
  }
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
    uishell_ambient_clear_image(a);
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
