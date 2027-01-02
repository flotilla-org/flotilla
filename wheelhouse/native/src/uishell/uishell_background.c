// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What is behind a window and its parts: soft lights, a picture, or one of the
// moving backgrounds, drawn by our own renderer on every platform
// (docs/design/theme-backgrounds.md; miniatures.md). On a Mac a launcher can
// send the picture instead: uishell_ambient.c.
enum { Background_Garden, Background_Eddy, Background_Spool, Background_Vesper, Background_Copper, Background_COUNT };
global read_only String8 uishell_background_names[Background_COUNT] =
{
  str8_lit_comp("garden"), str8_lit_comp("eddy"), str8_lit_comp("spool"),
  str8_lit_comp("vesper"), str8_lit_comp("copper"),
};

// A moving one's picture, which every window shares.
typedef struct UIShell_Baked UIShell_Baked;
struct UIShell_Baked
{
  R_Handle texture;
  U8 *pixels;
  int row;
  // The least and most of it: coverage, or the garden's luminance.
  F32 least, most;
  U64 used_frame;
};

// A theme's picture.
typedef struct UIShell_Picture UIShell_Picture;
struct UIShell_Picture
{
  UIShell_Picture *next;
  Arena *arena;
  String8 path;
  WheelhousePicture *coming;
  R_Handle texture;
  F32 darkest, brightest;
  U64 used_frame;
};

typedef struct UIShell_Background UIShell_Background;
struct UIShell_Background
{
  // A launcher's choice, for this run alone.
  B32 enabled, launch_override, launch_still;
  U32 kind;
  B32 visible;
  U64 built, start_us, version, poll_frame;
  UIShell_Baked baked[Background_COUNT];
  R_Handle light;
  UIShell_Picture *first_picture;
};

global UIShell_Background uishell_background;
// Whether a fill drawn since it was cleared shows something new: what holds
// it is drawn again, as what it draws is the same.
global B32 uishell_fill_changed;
// The window being built's.
global UIShell_Behind *uishell_behind;

internal B32 uishell_ambient_poll(U64 now);
internal R_Handle uishell_ambient_picture(void);
internal void uishell_ambient_hide(B32 quit);
internal B32 uishell_ambient_reap_pending(void);

internal U32
uishell_background_kind(String8 name)
{
  U32 kind = 0;
  for(; kind < Background_COUNT && !str8_match(name, uishell_background_names[kind], 0);) { kind += 1; }
  return kind;
}

internal void
uishell_background_select(UIShell_Background *b, String8 mode)
{
  b->launch_still = str8_match(str8_prefix(mode, 6), str8_lit("still:"), 0);
  if(b->launch_still) { mode = str8_skip(mode, 6); }
  b->kind = uishell_background_kind(mode);
  b->enabled = b->kind < Background_COUNT;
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
uishell_background_clear_baked(UIShell_Baked *baked)
{
  free(baked->pixels);
  uishell_background_release(&baked->texture);
  MemoryZeroStruct(baked);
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

// The bottom two scanlines share the ball's texture so the entire picture
// can stay in a single nearest-sampled rect batch.
internal void
uishell_copper_atlas(UIShell_Baked *b)
{
  if(!r_handle_match(b->texture, r_handle_zero())) { return; }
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
  b->texture = r_tex2d_alloc(R_ResourceKind_Static,v2s32(128,130),R_Tex2DFormat_RGBA8,pixels);
  b->least = 0;
  b->most = 1;
}

typedef struct UIShell_Copper UIShell_Copper;
struct UIShell_Copper { R_Handle atlas; Vec4F32 stars; F32 phase, em; };

internal void
uishell_copper_draw(Rng2F32 rect, UIShell_Copper *s)
{
  F32 t = s->phase, x = rect.x0, y = rect.y0;
  Vec2F32 size = dim_2f32(rect);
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
uishell_background_bake(UIShell_Baked *b, U32 kind)
{
  if(kind == Background_Copper) { uishell_copper_atlas(b); return; }
  int W = kind == Background_Garden ? 960 : kind == Background_Vesper ? 320 : 640;
  int H = W*9/16;
  int channels = kind ? 1 : 4;
  if(!r_handle_match(b->texture, r_handle_zero())) { return; }
  if(!b->pixels)
  {
    b->pixels = malloc(W*H*channels);
    b->least = 1;
    b->most = 0;
  }
  if(!b->pixels) { return; }
  U64 until = now_time_us()+2000;
  do
  {
    int y = b->row++;
    for(int x = 0; x < W; ++x)
    {
      F32 u = (x-W*0.5f)/H, v = (y-H*0.5f)/H;
      if(kind)
      {
        U8 ink = b->pixels[y*W+x] = (U8)(255*uishell_miniature(kind,u,v));
        b->least = Min(b->least, ink/255.f);
        b->most = Max(b->most, ink/255.f);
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
      F32 light = uishell_look_luminance(v4f32(p[0]/255.f, p[1]/255.f, p[2]/255.f, 1));
      b->least = Min(b->least, light);
      b->most = Max(b->most, light);
    }
  } while(b->row < H && now_time_us() < until);
  if(b->row != H) { rd_request_frame(); return; }
  b->texture = r_tex2d_alloc(R_ResourceKind_Static, v2s32(W,H), kind ? R_Tex2DFormat_R8 : R_Tex2DFormat_RGBA8, b->pixels);
  free(b->pixels);
  b->pixels = 0;
  b->row = 0;
}

// A soft light: full at its middle and nothing at its edge (rigging-theme's Glow).
internal R_Handle
uishell_background_light(void)
{
  UIShell_Background *b = &uishell_background;
  if(r_handle_match(b->light, r_handle_zero()))
  {
    enum { N = 64 };
    local_persist U16 pixels[N][N][4];
    for(int y = 0; y < N; y += 1)
    {
      for(int x = 0; x < N; x += 1)
      {
        F32 u = (x - .5f*(N-1))/(.5f*(N-1)), v = (y - .5f*(N-1))/(.5f*(N-1));
        F32 a = Clamp(0.f, 1 - u*u - v*v, 1.f);
        U16 *p = pixels[y][x];
        p[0] = p[1] = p[2] = 65535;
        p[3] = (U16)(65535*a*a);
      }
    }
    b->light = r_tex2d_alloc(R_ResourceKind_Static, v2s32(N, N), R_Tex2DFormat_RGBA16, pixels);
  }
  return b->light;
}

internal UIShell_Picture *
uishell_background_picture(String8 name)
{
  UIShell_Background *b = &uishell_background;
  Temp scratch = scratch_begin(0, 0);
  String8 path = push_str8f(scratch.arena, "%S/%S", uishell_theme_files.folder, name);
  UIShell_Picture *picture = b->first_picture;
  for(; picture && !str8_match(picture->path, path, 0);) { picture = picture->next; }
  if(!picture)
  {
    Arena *arena = arena_alloc();
    picture = push_array(arena, UIShell_Picture, 1);
    picture->arena = arena;
    picture->path = push_str8_copy(arena, path);
    picture->coming = wheelhouse_picture_open(rd_setting_text(picture->path), wm_send_wakeup_event);
    SLLStackPush(b->first_picture, picture);
  }
  picture->used_frame = rd_state->frame_index;
  if(picture->coming)
  {
    WheelhousePictureView view = {0};
    U32 state = wheelhouse_picture_poll(picture->coming, &view);
    if(state != WHEELHOUSE_PICTURE_WAITING)
    {
      if(state == WHEELHOUSE_PICTURE_READY)
      {
        picture->texture = r_tex2d_alloc(R_ResourceKind_Static, v2s32((S32)view.width, (S32)view.height), R_Tex2DFormat_RGBA8, (void *)view.rgba);
        picture->darkest = view.darkest;
        picture->brightest = view.brightest;
      }
      else { UIShell_NoticesFrom(str8_lit("Themes"), path) { log_user_errorf("A theme's background can't be read: %S", name); } }
      wheelhouse_picture_free(picture->coming);
      picture->coming = 0;
    }
  }
  scratch_end(scratch);
  return picture;
}

internal Vec4F32
uishell_miniature_tint(Vec4F32 ground, Vec4F32 text)
{
  Vec4F32 tint = mix_4f32(v4f32(.23f,.47f,1,1), text, .22f);
  tint.w = ground.y > .5f ? .92f : .76f;
  return tint;
}

global read_only Vec4F32 uishell_miniature_corners[] = {{{.25f,.86f,.85f,1}}, {{1,.63f,.32f,1}}, {{.67f,.38f,.94f,1}}};

// Whether it can be drawn yet, and the darkest and brightest it gets.
internal B32
uishell_background_ready(UIShell_BackgroundSource *s, Vec4F32 ground, Vec4F32 text, F32 *darkest, F32 *brightest)
{
  F32 own = uishell_look_luminance(ground), least = own, most = own;
  B32 ready = 0;
  if(s->kind == WHEELHOUSE_BACKGROUND_WASH) { least = s->darkest; most = s->brightest; ready = 1; }
  else if(s->kind == WHEELHOUSE_BACKGROUND_PICTURE)
  {
    UIShell_Picture *picture = uishell_background_picture(s->name);
    ready = !r_handle_match(picture->texture, r_handle_zero());
    least = picture->darkest;
    most = picture->brightest;
  }
  else if(s->kind == WHEELHOUSE_BACKGROUND_MOVING)
  {
    UIShell_Baked *baked = &uishell_background.baked[s->moving];
    baked->used_frame = rd_state->frame_index;
    uishell_background_bake(baked, s->moving);
    ready = !r_handle_match(baked->texture, r_handle_zero());
    if(s->launched && !r_handle_match(uishell_ambient_picture(), r_handle_zero())) { least = 0; most = 1; ready = 1; }
    else if(s->moving == Background_Copper) { least = 0; most = 1; }
    else if(s->moving == Background_Garden)
    {
      F32 share = uishell_look_luminance(text) < own ? .32f : 1.f;
      least = own + (baked->least - own)*share;
      most = own + (baked->most - own)*share;
    }
    else
    {
      Vec4F32 tint = uishell_miniature_tint(ground, text);
      for(U32 i = 0; i <= ArrayCount(uishell_miniature_corners); i += 1)
      {
        F32 light = uishell_look_luminance(i ? uishell_miniature_corners[i-1] : tint);
        F32 at[] = {own + (light - own)*tint.w*baked->least, own + (light - own)*tint.w*baked->most};
        for EachElement(j, at) { least = Min(least, at[j]); most = Max(most, at[j]); }
      }
    }
  }
  *darkest = least;
  *brightest = most;
  return ready;
}

// All of it, filling `rect`.
internal void
uishell_background_paint(UIShell_Slot *slot, Rng2F32 rect, B32 still, B32 covered)
{
  UIShell_Background *b = &uishell_background;
  UIShell_BackgroundSource *s = slot->source;
  Vec2F32 size = dim_2f32(rect);
  dr_rect(rect, slot->ground, 0, 0, 0);
  if(s->kind == WHEELHOUSE_BACKGROUND_WASH)
  {
    R_Handle light = uishell_background_light();
    Vec2S32 n = r_size_from_tex2d(light);
    DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear) for EachIndex(i, s->light_count)
    {
      WheelhouseThemeGlow *glow = &s->lights[i];
      F32 r = glow->size*Max(size.x, size.y), x = rect.x0 + glow->x*size.x, y = rect.y0 + glow->y*size.y;
      dr_img(r2f32p(x-r, y-r, x+r, y+r), r2f32p(0, 0, (F32)n.x, (F32)n.y), light, v4f32(glow->color[0], glow->color[1], glow->color[2], glow->color[3]), 0, 0, 0);
    }
    return;
  }
  B32 moves = s->kind == WHEELHOUSE_BACKGROUND_MOVING && !still;
  R_Handle sent = s->launched ? uishell_ambient_picture() : r_handle_zero();
  B32 is_sent = !r_handle_match(sent, r_handle_zero());
  R_Handle texture = is_sent ? sent : s->kind == WHEELHOUSE_BACKGROUND_PICTURE ? uishell_background_picture(s->name)->texture : b->baked[s->moving].texture;
  if(r_handle_match(texture, r_handle_zero())) { return; }
  U64 now = now_time_us();
  if(s->kind == WHEELHOUSE_BACKGROUND_MOVING && s->moving == Background_Copper && !is_sent)
  {
    U64 tick = moves ? (now-b->start_us)/50000 : 0;
    UIShell_Copper copper = {texture, slot->text, (tick%400)*(6.2831853f/400), Max(1.f, slot->em)};
    uishell_copper_draw(rect, &copper);
    if(moves && !covered) { rd_request_frame_at(b->start_us+(tick+1)*50000); }
    return;
  }
  Vec2S32 pixels = r_size_from_tex2d(texture);
  F32 scale = Min(pixels.x/size.x, pixels.y/size.y), x = 0.5f, y = 0.5f;
  Vec4F32 tint = v4f32(1, 1, 1, 1);
  B32 miniature = s->kind == WHEELHOUSE_BACKGROUND_MOVING && s->moving != Background_Garden && !is_sent;
  if(miniature)
  {
    tint = uishell_miniature_tint(slot->ground, slot->text);
    scale *= .94f;
    U64 tick = moves ? (now-b->start_us)/125000 : 0;
    F32 t = (tick%960)*(6.2831853f/960);
    // Limit travel even when a portrait window crops most of the image.
    x += .025f*pixels.x/(pixels.x-size.x*scale)*sinf(t);
    y += .025f*pixels.y/(pixels.y-size.y*scale)*sinf(2*t);
    if(moves && !covered) { rd_request_frame_at(b->start_us+(tick+1)*125000); }
  }
  else if(s->kind == WHEELHOUSE_BACKGROUND_MOVING)
  {
    // The garden and what a launcher sends are opaque colour: a light theme's
    // text needs most of its own ground there.
    if(uishell_look_luminance(slot->text) < uishell_look_luminance(slot->ground)) { tint.w = .32f; }
    if(!is_sent)
    {
      scale *= 0.90f;
      if(moves)
      {
        F32 t = ((now-b->start_us)/83333)*0.083333f;
        x += 0.28f*sinf(t*0.14f) + 0.12f*Clamp(-1.f, slot->pointer.x-0.5f, 1.f);
        y += 0.25f*sinf(t*0.19f) + 0.12f*Clamp(-1.f, slot->pointer.y-0.5f, 1.f);
        if(!covered) { rd_request_frame_at(now+83333); }
      }
    }
  }
  F32 w = size.x*scale, h = size.y*scale;
  x *= pixels.x-w;
  y *= pixels.y-h;
  DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
  {
    R_Rect2DInst *inst = dr_img(rect, r2f32p(x, y, x+w, y+h), texture, tint, 0, 0, 0);
    if(miniature)
    {
      Corner corners[] = {Corner_01, Corner_10, Corner_11};
      for EachElement(i, corners) { inst->colors[corners[i]] = uishell_miniature_corners[i]; inst->colors[corners[i]].w = tint.w; }
    }
  }
}

////////////////////////////////
//~ A theme's, and a window's

internal UIShell_BackgroundSource
uishell_background_source(Arena *arena, U32 of, WheelhouseThemeBackground *background)
{
  UIShell_BackgroundSource s = {.kind = background->kind, .darkest = background->darkest, .brightest = background->brightest};
  s.name = push_str8_copy(arena, str8((U8 *)background->name.data, background->name.len));
  s.lights = push_array(arena, WheelhouseThemeGlow, background->glow_count);
  for(; s.light_count < background->glow_count && wheelhouse_theme_glow(rd_state->settings, of, s.light_count, &s.lights[s.light_count]); s.light_count += 1) {}
  if(s.kind == WHEELHOUSE_BACKGROUND_MOVING) { s.moving = uishell_background_kind(s.name); }
  return s;
}

// What the theme last asked for says of them.
internal UI_ThemeBehind *
uishell_theme_behind(Arena *arena, U32 sidebar)
{
  UI_ThemeBehind *behind = push_array(arena, UI_ThemeBehind, 1);
  WheelhouseThemeBackground window = {0};
  behind->sidebar = sidebar;
  if(wheelhouse_theme_background(rd_state->settings, &window)) { behind->window = uishell_background_source(arena, WHEELHOUSE_PART_WINDOW, &window); }
  for(U32 i = 0; i < WHEELHOUSE_PARTS; i += 1)
  {
    WheelhouseThemePart part = {0};
    if(!wheelhouse_theme_part(rd_state->settings, i, &part)) { continue; }
    behind->parts[i].fill = part.fill;
    behind->parts[i].tint = part.tint;
    behind->parts[i].blur = part.blur;
    behind->parts[i].own = uishell_background_source(arena, i, &part.own);
  }
  return behind;
}

internal B32
uishell_background_holds_still(void)
{
  UIShell_Background *b = &uishell_background;
  B32 moves = b->launch_override ? !b->launch_still : rd_setting_b32_from_name(str8_lit("background_moves"));
  return !moves || wm_on_battery() || wm_reduce_motion();
}

// Before anything of a window is built: what is behind it, this frame.
internal void
uishell_behind_begin(RD_WindowState *ws, UI_Theme *theme, F32 em)
{
  UIShell_Background *b = &uishell_background;
  if(!ws->behind) { ws->behind = push_array(ws->arena, UIShell_Behind, 1); }
  UIShell_Behind *behind = uishell_behind = ws->behind;
  MemoryZeroStruct(behind);
  behind->window = ws;
  behind->theme = theme;
  WM_WindowFacts *facts = wm_window_facts(ws->os);
  Vec2F32 dim = dim_2f32(facts->client_rect);
  if(facts->minimized || dim.x < 1 || dim.y < 1) { return; }
  // Covered, it is there for a picture of the window, and asks for no frames.
  behind->covered = !facts->visible;

  String8 chosen = b->launch_override ? str8_zero() : rd_user_setting(str8_lit("background"));
  behind->off = b->launch_override ? !b->enabled : str8_match(chosen, str8_lit("off"), 0);
  if(behind->off) { return; }
  RD_GlassLevel glass = rd_glass_level(theme);
  behind->see_through = rd_setting_b32_from_name(str8_lit("see_through")) && !glass.more_opaque && !glass.border;
  behind->blurs = glass.glass >= RD_Glass_Blur && !glass.opaque_menus;
  behind->still = uishell_background_holds_still();

  UIShell_BackgroundSource *source = push_array(rd_frame_arena(), UIShell_BackgroundSource, 1);
  U32 kind = uishell_background_kind(chosen);
  if(b->launch_override || kind < Background_COUNT)
  {
    *source = (UIShell_BackgroundSource){.kind = WHEELHOUSE_BACKGROUND_MOVING, .moving = b->launch_override ? b->kind : kind, .launched = b->launch_override};
    if(source->moving >= Background_COUNT) { source->moving = Background_Garden; }
    behind->chosen = 1;
  }
  else if(theme && theme->behind) { *source = theme->behind->window; }
  if(source->kind == WHEELHOUSE_BACKGROUND_NONE) { return; }

  UI_ThemeScope(theme)
  {
    UIShell_Look look = uishell_look();
    UIShell_Slot *slot = &behind->slots[0];
    U64 now = now_time_us();
    if(!b->visible) { b->start_us = now; b->visible = 1; }
    b->built = rd_state->frame_index;
    if(source->launched && b->poll_frame != b->built+1)
    {
      b->poll_frame = b->built+1;
      if(uishell_ambient_poll(now)) { b->version += 1; }
    }
    *slot = (UIShell_Slot){.source = source, .ground = look.ground, .text = look.text, .em = em, .size = dim, .wanted = 1};
    behind->on = uishell_background_ready(source, look.ground, look.text, &slot->darkest, &slot->brightest);
  }
  if(behind->on) { behind->slot_count = 1; }
}

////////////////////////////////
//~ A part's fill

// The slot with what is behind them blurred by `blur` ems.
internal UIShell_Slot *
uishell_behind_blurred(UIShell_Behind *behind, F32 blur)
{
  if(!behind->blurs || blur <= 0) { return &behind->slots[0]; }
  F32 px = Min(blur, 8.f)*behind->slots[0].em;
  U32 i = 1;
  for(; i < behind->slot_count && (behind->slots[i].blur != px || behind->slots[i].source != behind->slots[0].source);) { i += 1; }
  if(i == ArrayCount(behind->slots)) { return &behind->slots[0]; }
  if(i == behind->slot_count)
  {
    behind->slots[behind->slot_count++] = behind->slots[0];
    behind->slots[i].blur = px;
  }
  return &behind->slots[i];
}

internal UIShell_Slot *
uishell_behind_own(UIShell_Behind *behind, UIShell_BackgroundSource *source, UIShell_Look *l, Vec4F32 ground)
{
  // The window's comes first, so its place is kept where there is none.
  if(!behind->slot_count) { behind->slot_count = 1; }
  U32 i = 1;
  for(; i < behind->slot_count && behind->slots[i].source != source;) { i += 1; }
  if(i == ArrayCount(behind->slots)) { return 0; }
  UIShell_Slot *slot = &behind->slots[i];
  if(i == behind->slot_count)
  {
    *slot = (UIShell_Slot){.source = source, .ground = ground, .text = l->text, .em = l->size, .own = 1};
    slot->wanted = uishell_background_ready(source, ground, l->text, &slot->darkest, &slot->brightest);
    behind->slot_count += 1;
  }
  return slot->wanted ? slot : 0;
}

internal B32
uishell_behind_shows(void)
{
  UIShell_Behind *behind = uishell_behind;
  if(!behind) { return 0; }
  // A preview is drawn when its workspace changes, not when this does.
  RD_WorkspaceSurfaceEntry *entry = behind->window->active_workspace_surface_entry;
  return !entry || entry->composite || entry->full_res;
}

internal UI_Fill *
uishell_fill_of(UIShell_Slot *slot, Vec4F32 color, F32 tint, Rng2F32 frame)
{
  UI_Fill *fill = push_array(ui_build_arena(), UI_Fill, 1);
  *fill = (UI_Fill){slot, color, tint, frame};
  return fill;
}

// The window's background as it is, where nothing lies on it, over `color`;
// 0 where there is none to show.
internal UI_Fill *
uishell_ground_fill(Vec4F32 color)
{
  if(!uishell_behind_shows() || !uishell_behind->on) { return 0; }
  // A workspace with a theme of its own that has no background keeps its ground.
  UI_ThemeBehind *theme = ui_state->theme ? ui_state->theme->behind : 0;
  if(!uishell_behind->chosen && (!theme || theme->window.kind == WHEELHOUSE_BACKGROUND_NONE)) { return 0; }
  return uishell_fill_of(&uishell_behind->slots[0], color, 0, (Rng2F32){0});
}

// The window's background under as much of `color` as `tint` asks for, or as
// keeps text on it readable.
internal UI_Fill *
uishell_tinted_fill(UIShell_Look *l, Vec4F32 color, F32 tint, F32 blur)
{
  UI_Fill *ground = uishell_behind && uishell_behind->see_through ? uishell_ground_fill(color) : 0;
  if(!ground) { return 0; }
  ground->slot = uishell_behind_blurred(uishell_behind, blur);
  ground->tint = uishell_fill_tint(l, ground->slot, color, tint);
  return ground;
}

internal F32
uishell_fill_tint(UIShell_Look *l, UIShell_Slot *slot, Vec4F32 color, F32 tint)
{
  Vec4F32 text = l ? l->text : ui_color_from_name(str8_lit("text"));
  Vec4F32 texts[] = {text, l ? l->muted : text, uishell_look_theme_color(str8_lit("weak"), str8_lit("text"))};
  return wheelhouse_part_tint(tint, &color.v, &texts[0].v, ArrayCount(texts), slot->darkest, slot->brightest);
}

// What `part` (WHEELHOUSE_PART_*), whose own color is `color`, is made of in
// the theme things are built in; 0 where it is that color. `frame` is where
// the part is, or empty where each box drawn with it is one.
internal UI_Fill *
uishell_part_fill(UIShell_Look *l, U32 part, Vec4F32 color, Rng2F32 frame)
{
  UI_ThemeBehind *theme = ui_state->theme ? ui_state->theme->behind : 0;
  if(!theme || !uishell_behind_shows() || uishell_behind->off) { return 0; }
  UIShell_ThemePart *of = &theme->parts[part];
  if(of->fill == WHEELHOUSE_FILL_THROUGH) { return uishell_tinted_fill(l, color, of->tint, of->blur); }
  if(of->fill == WHEELHOUSE_FILL_OWN)
  {
    UIShell_Slot *slot = uishell_behind_own(uishell_behind, &of->own, l, color);
    if(!slot) { return 0; }
    Vec2F32 size = dim_2f32(frame);
    if(size.x*size.y > slot->size.x*slot->size.y) { slot->size = size; }
    return uishell_fill_of(slot, color, uishell_fill_tint(l, slot, color, 0), frame);
  }
  // With nothing in it, an empty panel has nothing to hide a person's own choice for.
  if(part == WHEELHOUSE_PART_EMPTY_PANEL && uishell_behind->chosen && theme->window.kind == WHEELHOUSE_BACKGROUND_NONE) { return uishell_tinted_fill(l, color, 0, 0); }
  return 0;
}

// As `fill`, for what lies on it in a color of its own.
internal UI_Fill *
uishell_fill_over(UIShell_Look *l, UI_Fill *fill, Vec4F32 color)
{
  if(!fill) { return 0; }
  UI_Fill *over = push_array(ui_build_arena(), UI_Fill, 1);
  *over = *fill;
  over->color = color;
  over->tint = uishell_fill_tint(l, fill->slot, color, fill->tint);
  return over;
}

// What `color` on `fill` comes to where it is nearest to a stronger shade of
// itself: over the darkest of what is behind a light one, the brightest behind
// a dark one. What stands out from that stands out everywhere on it.
internal Vec4F32
uishell_fill_seen(UI_Fill *fill, Vec4F32 color)
{
  UI_Fill *over = uishell_fill_over(0, fill, color);
  if(!over) { return color; }
  F32 own = uishell_look_luminance(color);
  F32 end = own > 0.2f ? Min(own, over->slot->darkest) : Max(own, over->slot->brightest);
  return mix_4f32(v4f32(end, end, end, 1.f), color, over->tint);
}

internal U32
uishell_sidebar_style(void)
{
  UI_Theme *theme = uishell_behind ? uishell_behind->theme : 0;
  return theme && theme->behind ? theme->behind->sidebar : WHEELHOUSE_SIDEBAR_FLAT;
}

// Whether the sidebar is drawn on one box of its own: else, as where lines
// part its sections and nothing is behind it, each draws what it is on.
internal B32
uishell_sidebar_has_base(void)
{
  return uishell_sidebar_style() != WHEELHOUSE_SIDEBAR_FLAT || (uishell_behind && uishell_behind->on);
}

// The title bar's: the sidebar's, where that is not a box of its own.
internal UI_Fill *
uishell_title_fill(Vec4F32 color)
{
  if(!uishell_behind) { return 0; }
  UIShell_Look look = uishell_look();
  U32 style = uishell_sidebar_style();
  if(style == WHEELHOUSE_SIDEBAR_CARDS || style == WHEELHOUSE_SIDEBAR_FLOATING) { return uishell_tinted_fill(&look, color, 0.3f, 0); }
  Rng2F32 bar = wm_window_facts(uishell_behind->window->os)->client_rect;
  bar.y1 = bar.y0 + floor_f32(rd_font_size()*3.f);
  return uishell_part_fill(&look, WHEELHOUSE_PART_SIDEBAR, color, bar);
}

typedef struct UIShell_GroundEdge UIShell_GroundEdge;
struct UIShell_GroundEdge { Vec4F32 color; F32 tint; };

internal UI_BOX_CUSTOM_DRAW(uishell_ground_edge_draw)
{
  UIShell_GroundEdge *edge = user_data;
  R_Rect2DInst *inst = dr_rect(box->rect, edge->color, 0, 0, 0);
  inst->colors[Corner_00].w = inst->colors[Corner_01].w = edge->tint;
  inst->colors[Corner_10].w = inst->colors[Corner_11].w = 0;
}

// On the ground under a workspace's panels, before it: the sidebar's tint,
// which fades out over the gap beside it, and the title bar's under its tabs.
internal void
uishell_ground_edge_ui(UIShell_Look *l, Rng2F32 rect, F32 inset, B32 in_sidebar, B32 titled)
{
  if(in_sidebar) { return; }
  UI_Fill *fill = uishell_title_fill(l->ground);
  if(!fill || fill->slot->own) { return; }
  F32 top = rect.y0;
  if(titled)
  {
    top = Min(rect.y1, rect.y0 + floor_f32(rd_font_size()*3.f));
    UI_Rect(r2f32p(rect.x0, rect.y0, rect.x1, top)) UI_BackgroundColor(l->ground) UI_FillScope(fill) { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
  }
  if(uishell_sidebar_style() == WHEELHOUSE_SIDEBAR_BACKGROUND && inset > 0)
  {
    UIShell_GroundEdge *edge = push_array(ui_build_arena(), UIShell_GroundEdge, 1);
    *edge = (UIShell_GroundEdge){l->ground, fill->tint};
    UI_Box *box = &ui_nil_box;
    UI_Rect(r2f32p(rect.x0, top, rect.x0 + 2*inset, rect.y1)) { box = ui_build_box_from_key(0, ui_key_zero()); }
    ui_box_equip_custom_draw(box, uishell_ground_edge_draw, edge);
  }
}

////////////////////////////////
//~ Drawing

// Before the window's boxes: what of it changed. Each blur is of the picture
// that was just drawn, once however many parts show it.
internal void
uishell_behind_draw(RD_WindowState *ws)
{
  UIShell_Behind *behind = ws->behind;
  if(!behind) { return; }
  WM_WindowFacts *facts = wm_window_facts(ws->os);
  F32 backing = facts->backing_scale > 0 ? facts->backing_scale : 1.f;
  for(U32 i = behind->on ? 0 : 1; i < behind->slot_count; i += 1)
  {
    UIShell_Slot *slot = &behind->slots[i];
    if(!slot->wanted) { continue; }
    if(slot->size.x < 1 || slot->size.y < 1) { slot->size = v2f32(16*slot->em, 9*slot->em); }
    B32 sharp = slot->source->kind != WHEELHOUSE_BACKGROUND_WASH && slot->blur == 0;
    F32 longest = Max(slot->size.x, slot->size.y)*backing, most = sharp ? 2048.f : 512.f;
    F32 scale = backing*Min(1.f, most/longest);
    Vec2S32 px = v2s32(Max(1, (S32)ceil_f32(slot->size.x*scale)), Max(1, (S32)ceil_f32(slot->size.y*scale)));
    RD_SurfaceCacheNode *node = rd_window_surface_node_from_key(ws, 0xbac4690000000000ull + i, px);
    if(!node || r_handle_match(node->texture, r_handle_zero())) { continue; }
    Rng2F32 rect = r2f32p(0, 0, slot->size.x, slot->size.y);
    slot->texture = node->texture;
    dr_surface_begin(node->texture, rect);
    B32 force = 0;
    if(slot->blur > 0)
    {
      force = behind->slots[0].changed;
      DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear) { dr_surface_img(behind->slots[0].texture, rect, v4f32(1, 1, 1, 1), 0, 0, 0); }
      dr_blur(rect, slot->blur, 0);
    }
    else
    {
      Vec2F32 mouse = ws->ui->mouse;
      slot->pointer = v2f32(mouse.x/slot->size.x, mouse.y/slot->size.y);
      uishell_background_paint(slot, rect, behind->still, behind->covered);
    }
    slot->changed = dr_surface_end_cached(&node->rendered_hash, force, 0, uishell_background.version);
    behind->drawn += slot->changed;
  }
  // A wake can build without a drawable: this is still owed to the window.
  if(behind->drawn && !ws->render_ready) { ws->render_pending = 1; }
}

internal B32
uishell_fill_is(UI_Fill *fill, Vec4F32 color)
{
  return fill && fill->color.x == color.x && fill->color.y == color.y && fill->color.z == color.z && !r_handle_match(fill->slot->texture, r_handle_zero());
}

// What a box in `color` draws in `rect`, `alphas` of it at each corner: its
// fill, where that is the fill's own color.
internal void
uishell_fill_draw(UI_Fill *fill, Rng2F32 rect, Vec4F32 color, F32 *alphas, F32 *radii, F32 thickness, F32 softness)
{
  F32 whole[Corner_COUNT] = {1, 1, 1, 1}, square[Corner_COUNT] = {0};
  if(!alphas) { alphas = whole; }
  if(!radii) { radii = square; }
  if(rect.x1 <= rect.x0 || rect.y1 <= rect.y0) { return; }
  R_Rect2DInst *inst = 0;
  if(uishell_fill_is(fill, color) && fill->tint < 1)
  {
    UIShell_Slot *slot = fill->slot;
    uishell_fill_changed |= slot->changed;
    Rng2F32 frame = slot->own ? fill->frame : r2f32p(0, 0, slot->size.x, slot->size.y);
    if(frame.x1 <= frame.x0) { frame = rect; }
    Vec2F32 dim = dim_2f32(frame);
    // One of a part's own covers it, as its middle does where the shapes differ.
    F32 cover = Max(dim.x/slot->size.x, dim.y/slot->size.y);
    Vec2F32 shown = v2f32(slot->size.x*cover, slot->size.y*cover);
    Vec2F32 at = v2f32(frame.x0 - (shown.x-dim.x)/2, frame.y0 - (shown.y-dim.y)/2);
    Rng2F32 uv = r2f32p((rect.x0-at.x)/shown.x, (rect.y0-at.y)/shown.y, (rect.x1-at.x)/shown.x, (rect.y1-at.y)/shown.y);
    DR_Tex2DSampleKindScope(R_Tex2DSampleKind_Linear)
    { inst = dr_surface_img_sub(slot->texture, rect, uv, fill->tint > 0 ? color : v4f32(1, 1, 1, color.w), 0, thickness, softness); }
    inst->white_texture_override = fill->tint;
  }
  else { inst = dr_rect(rect, color, 0, thickness, softness); }
  MemoryCopy(inst->corner_radii, radii, sizeof(inst->corner_radii));
  for EachIndex(c, Corner_COUNT) { inst->colors[c].w *= alphas[c]; }
}

// The window's background under all it holds.
internal void
uishell_behind_window_draw(RD_WindowState *ws, Rng2F32 rect, F32 radius)
{
  UIShell_Behind *behind = ws->behind;
  if(!behind || !behind->on) { return; }
  UI_Fill fill = {&behind->slots[0], behind->slots[0].ground, 0, {0}};
  F32 radii[Corner_COUNT] = {radius, radius, radius, radius};
  uishell_fill_draw(&fill, rect, fill.color, 0, radii, 0, 0);
}

// A wake can skip the build. A live resize can nest another update while
// pumping events. Only the last completed build tells us what is visible.
internal B32
uishell_background_end(U64 frame_index, B32 quit)
{
  UIShell_Background *b = &uishell_background;
  if(quit || (b->visible && rd_state->frame_index != frame_index && b->built+1 != rd_state->frame_index))
  {
    b->visible = 0;
    uishell_ambient_hide(quit);
  }
  if(rd_state->frame_index != frame_index)
  {
    for EachIndex(i, Background_COUNT)
    { if(b->baked[i].used_frame + 1 < rd_state->frame_index) { uishell_background_clear_baked(&b->baked[i]); } }
    for(UIShell_Picture **at = &b->first_picture; *at;)
    {
      UIShell_Picture *picture = *at;
      if(picture->used_frame + 1 >= rd_state->frame_index) { at = &picture->next; continue; }
      *at = picture->next;
      wheelhouse_picture_free(picture->coming);
      uishell_background_release(&picture->texture);
      arena_release(picture->arena);
    }
  }
  return uishell_ambient_reap_pending();
}
