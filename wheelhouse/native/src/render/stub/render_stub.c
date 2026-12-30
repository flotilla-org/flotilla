// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

//- rjf: top-level layer initialization

r_hook void
r_init(CmdLine *cmdln)
{
}

//- rjf: window setup/teardown

r_hook R_Handle
r_window_equip(WM_Window window)
{
  R_Handle handle = {0};
  handle.u64[0] = 1;
  return handle;
}

r_hook void
r_window_unequip(WM_Window window, R_Handle window_equip)
{
}

//- rjf: effects

r_hook R_Handle
r_effect_alloc(String8 name, R_EffectSources *sources)
{
  R_Handle handle = {0};
  return handle;
}

//- rjf: textures

r_hook R_Handle
r_tex2d_alloc(R_ResourceKind kind, Vec2S32 size, R_Tex2DFormat format, void *data)
{
  R_Handle handle = {0};
  handle.u64[0] = 1;
  return handle;
}

r_hook R_Handle
r_tex2d_alloc_render_target(Vec2S32 size)
{
  R_Handle handle = {0};
  handle.u64[0] = 1;
  return handle;
}

r_hook void
r_tex2d_release(R_Handle texture)
{
}

r_hook R_ResourceKind
r_kind_from_tex2d(R_Handle texture)
{
  return R_ResourceKind_Static;
}

r_hook Vec2S32
r_size_from_tex2d(R_Handle texture)
{
  return v2s32(1, 1);
}

r_hook R_Tex2DFormat
r_format_from_tex2d(R_Handle texture)
{
  return R_Tex2DFormat_RGBA8;
}

r_hook void
r_fill_tex2d_region(R_Handle texture, Rng2S32 subrect, void *data)
{
}

//- rjf: buffers

r_hook R_Handle
r_buffer_alloc(R_ResourceKind kind, U64 size, void *data)
{
  R_Handle handle = {0};
  handle.u64[0] = 1;
  return handle;
}

r_hook void
r_buffer_release(R_Handle buffer)
{
}

//- rjf: frame markers

r_hook void
r_window_request_frame(WM_Window window, R_Handle window_equip, B32 requested)
{
}

r_hook B32
r_window_frame_ready(WM_Window window, R_Handle window_equip)
{
  return r_stub_frame_ready;
}

r_hook B32
r_window_frame_pending(WM_Window window, R_Handle window_equip)
{
  return r_stub_frame_pending;
}

r_hook void
r_begin_frame(void)
{
}

r_hook void
r_end_frame(void)
{
}

r_hook void
r_window_begin_frame(WM_Window window, R_Handle window_equip)
{
}

r_hook void
r_window_end_frame(WM_Window window, R_Handle window_equip)
{
}

//- rjf: render pass submission

r_hook void
r_window_submit(WM_Window window, R_Handle window_equip, R_PassList *passes)
{
}

r_hook R_Readback
r_pass_list_readback(Arena *arena, Vec2S32 size, R_PassList *passes)
{
  R_Readback result = {0};
  return result;
}

//- adapter identity and frames shared by other processes
// No device: nothing is shared.

r_hook R_AdapterInfo
r_adapter_info(void)
{
  R_AdapterInfo info = {0};
  return info;
}

r_hook void *
r_native_device(void)
{
  return 0;
}

r_hook R_Handle
r_tex2d_open_shared(void *os_handle)
{
  R_Handle handle = {0};
  return handle;
}

r_hook R_Handle
r_timeline_alloc_shared(void)
{
  R_Handle handle = {0};
  return handle;
}

r_hook R_Handle
r_timeline_open_shared(void *os_handle)
{
  R_Handle handle = {0};
  return handle;
}

r_hook void
r_timeline_release(R_Handle timeline)
{
}

r_hook void *
r_native_timeline(R_Handle timeline)
{
  return 0;
}

r_hook B32
r_queue_wait(R_Handle timeline, U64 value)
{
  return 0;
}

r_hook B32
r_queue_signal(R_Handle timeline, U64 value)
{
  return 0;
}
