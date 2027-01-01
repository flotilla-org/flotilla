// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The moving backgrounds, drawn by our own renderer on every platform
// (docs/design/miniatures.md). On a Mac a launcher can send the picture
// instead: uishell_ambient.c.
enum { Background_Garden, Background_Eddy, Background_Spool, Background_Vesper, Background_Copper };
typedef struct UIShell_Background UIShell_Background;
struct UIShell_Background
{
  B32 enabled, visible, launch_override;
  U64 settings_frame;
  U64 built, start_us, version, poll_frame;
  B32 changed;
  U32 kind;
  B32 still;
  R_Handle baked;
  U8 *pixels;
  int row;
};

global UIShell_Background uishell_background;

internal B32 uishell_ambient_poll(U64 now);
internal R_Handle uishell_ambient_picture(void);
internal void uishell_ambient_hide(B32 quit);
internal B32 uishell_ambient_reap_pending(void);

internal void
uishell_background_select(UIShell_Background *b, String8 mode)
{
  local_persist String8 names[] =
  {
    str8_lit_comp("garden"), str8_lit_comp("eddy"), str8_lit_comp("spool"),
    str8_lit_comp("vesper"), str8_lit_comp("copper"),
  };
  b->enabled = 0;
  b->still = str8_match(str8_prefix(mode, 6), str8_lit("still:"), 0);
  if(b->still) { mode = str8_skip(mode, 6); }
  for EachIndex(i, ArrayCount(names))
  {
    if(str8_match(mode, names[i], 0))
    {
      b->kind = i;
      b->enabled = 1;
      break;
    }
  }
}

// What the launcher asked for, for this run alone: terminals and what they
// start don't inherit it. A Mac takes it earlier, with the rest of the grant
// (uishell_ambient_capture).
internal B32
uishell_background_capture(void)
{
#if OS_MAC && defined(WHEELHOUSE_JACKSTAY)
  return 1;
#else
  char *name = "WHEELHOUSE_AMBIENT";
  char *mode = getenv(name);
  if(!mode) { return 1; }
  uishell_background.launch_override = 1;
  uishell_background_select(&uishell_background, str8_cstring(mode));
  return uishell_environment_clear(name);
#endif
}

internal void
uishell_background_release(R_Handle *texture)
{
  if(!r_handle_match(*texture, r_handle_zero())) { r_tex2d_release(*texture); }
  *texture = r_handle_zero();
}

internal void
uishell_background_clear_image(UIShell_Background *b)
{
  b->visible = 0;
  free(b->pixels);
  b->pixels = 0;
  b->row = 0;
  uishell_background_release(&b->baked);
}

// All windows share one image. Read the user setting once per frame so
// editing it in one window cannot retire a texture used by another draw.
internal void
uishell_background_settings(UIShell_Background *b)
{
  if(b->launch_override || b->settings_frame == rd_state->frame_index+1) { return; }
  b->settings_frame = rd_state->frame_index+1;
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  WheelhouseSettingQuery query = rd_setting_query_from_cfg(str8_lit("welcome_background"), user);
  WheelhouseSettingValue value = rd_setting_read(&query, WHEELHOUSE_SETTING_TEXT);
  U32 kind = b->kind;
  B32 enabled = b->enabled, still = b->still;
  uishell_background_select(b, str8((U8 *)value.text.data, value.text.len));
  if(enabled != b->enabled || (enabled && (kind != b->kind || still != b->still)))
  {
    uishell_background_clear_image(b);
    b->version += 1;
    rd_request_frame();
  }
}

// One coverage field for all windows. The rect shader applies the workspace
// palette after sampling, so changing themes never invalidates the bake.
internal F32
uishell_miniature(U32 kind, F32 x, F32 y)
{
  F32 ink;
  if(kind == Background_Eddy)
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
  else if(kind == Background_Spool)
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
uishell_copper_atlas(UIShell_Background *b)
{
  if(!r_handle_match(b->baked, r_handle_zero())) { return; }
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
  b->baked = r_tex2d_alloc(R_ResourceKind_Static,v2s32(128,130),R_Tex2DFormat_RGBA8,pixels);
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
uishell_background_bake(UIShell_Background *b)
{
  if(b->kind == Background_Copper) { uishell_copper_atlas(b); return; }
  int W = b->kind == Background_Garden ? 960 : b->kind == Background_Vesper ? 320 : 640;
  int H = W*9/16;
  int channels = b->kind ? 1 : 4;
  if(!r_handle_match(b->baked, r_handle_zero())) { return; }
  if(!b->pixels) { b->pixels = malloc(W*H*channels); }
  if(!b->pixels) { return; }
  U64 until = now_time_us()+700;
  do
  {
    int y = b->row++;
    for(int x = 0; x < W; ++x)
    {
      F32 u = (x-W*0.5f)/H, v = (y-H*0.5f)/H;
      if(b->kind)
      {
        b->pixels[y*W+x] = (U8)(255*uishell_miniature(b->kind,u,v));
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
      U8 *p = b->pixels+4*(y*W+x);
      p[0] = (U8)(8+intensity*(18*depth+105*glint+24*mist));
      p[1] = (U8)(14+intensity*(12*depth+65*vein+178*mist));
      p[2] = (U8)(25+intensity*(26*depth+28*vein+216*mist));
      p[3] = 255;
    }
  } while(b->row < H && now_time_us() < until);
  if(b->row != H) { rd_request_frame(); return; }
  b->baked = r_tex2d_alloc(R_ResourceKind_Static, v2s32(W,H), b->kind ? R_Tex2DFormat_R8 : R_Tex2DFormat_RGBA8, b->pixels);
  free(b->pixels);
  b->pixels = 0;
  b->row = 0;
}

internal void
uishell_background_draw(RD_WindowState *window, Vec2F32 size)
{
  UIShell_Background *b = &uishell_background;
  uishell_background_settings(b);
  if(!b->enabled || window == &rd_nil_window_state || size.x <= 0 || size.y <= 0) { return; }
  WM_WindowFacts *facts = wm_window_facts(window->os);
  if(facts->minimized || !facts->visible) { return; }
  RD_WorkspaceSurfaceEntry *entry = window->active_workspace_surface_entry;
  if(entry && !entry->composite) { return; }

  U64 now = now_time_us();
  if(!b->visible) { b->start_us = now; b->visible = 1; }
  b->built = rd_state->frame_index;
  if(b->poll_frame != b->built+1)
  {
    b->poll_frame = b->built+1;
    U64 previous = b->version;
    R_Handle baked = b->baked;
    if(uishell_ambient_poll(now)) { b->version += 1; }
    uishell_background_bake(b);
    b->changed = previous != b->version || !r_handle_match(baked, b->baked);
  }
  // A Jackstay wake can build without a drawable. Keep the update pending
  // independently for every window that actually uses this image.
  if(b->changed && !window->render_ready) { window->render_pending = 1; }
  R_Handle texture = uishell_ambient_picture();
  if(r_handle_match(texture, r_handle_zero())) { texture = b->baked; }
  if(r_handle_match(texture, r_handle_zero())) { return; }
  Vec2S32 pixels = r_size_from_tex2d(texture);
  F32 scale = Min(pixels.x/size.x, pixels.y/size.y);
  F32 x = 0.5f, y = 0.5f;
  B32 moving = !b->still && !wm_reduce_motion();
  if(b->kind == Background_Copper)
  {
    U64 tick = moving ? (now-b->start_us)/50000 : 0;
    UIShell_Copper *s = push_array(ui_build_arena(), UIShell_Copper, 1);
    s->atlas = texture;
    s->em = Max(1.f,ui_top_font_size());
    s->stars = ui_color_from_name(str8_lit("text"));
    s->phase = (tick%400)*(6.2831853f/400);
    rd_workspace_surface_contribute_version(tick+1);
    if(moving) { rd_request_frame_at(b->start_us+(tick+1)*50000); }
    ui_box_equip_custom_draw(ui_top_parent(), uishell_copper_draw, s);
    return;
  }
  if(b->kind && moving)
  {
    U64 tick = (now-b->start_us)/125000;
    F32 t = (tick%960)*(6.2831853f/960);
    scale *= .94f;
    // Limit travel even when a portrait window crops most of the image.
    x += .025f*pixels.x/(pixels.x-size.x*scale)*sinf(t);
    y += .025f*pixels.y/(pixels.y-size.y*scale)*sinf(2*t);
    rd_workspace_surface_contribute_version(tick+1);
    rd_request_frame_at(b->start_us+(tick+1)*125000);
  }
  else if(moving && r_handle_match(texture, b->baked))
  {
    F32 t = ((now-b->start_us)/83333)*0.083333f;
    Vec2F32 mouse = ui_mouse();
    x += 0.28f*sinf(t*0.14f) + 0.12f*Clamp(-1.f, mouse.x/size.x-0.5f, 1.f);
    y += 0.25f*sinf(t*0.19f) + 0.12f*Clamp(-1.f, mouse.y/size.y-0.5f, 1.f);
    scale *= 0.90f;
    rd_request_frame_at(now+83333);
  }
  F32 w = size.x*scale, h = size.y*scale;
  x *= pixels.x-w;
  y *= pixels.y-h;
  rd_workspace_surface_contribute_version(b->version);
  UI_ImageDrawData *draw = push_array(ui_build_arena(), UI_ImageDrawData, 1);
  draw->texture = texture;
  draw->sample_kind = R_Tex2DSampleKind_Linear;
  draw->region = r2f32p(x,y,x+w,y+h);
  draw->tint = v4f32(1,1,1,1);
  if(b->kind)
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
uishell_background_end(U64 frame_index, B32 quit)
{
  UIShell_Background *b = &uishell_background;
  if(!b->enabled) { return 0; }
  if(quit || (b->visible && rd_state->frame_index != frame_index && b->built+1 != rd_state->frame_index))
  {
    uishell_background_clear_image(b);
    uishell_ambient_hide(quit);
  }
  return uishell_ambient_reap_pending();
}
