// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

// The rect and blur shaders, generated from native/src/shaders/*.slang.
#include "shaders/generated/core_shaders_hlsl.h"

////////////////////////////////
//~ rjf: Input Layout Element Tables

global D3D11_INPUT_ELEMENT_DESC r_d3d11_g_rect_ilay_elements[] =
{
  { "POS",  0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0,                            0, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "TEX",  0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "COL",  0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "COL",  1, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "COL",  2, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "COL",  3, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "CRAD", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "STY",  0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
};

// slot 0: the mesh's vertices; slot 1: R_Mesh3DInst instances
global D3D11_INPUT_ELEMENT_DESC r_d3d11_g_mesh_ilay_elements[] =
{
  { "POS",   0, DXGI_FORMAT_R32G32B32_FLOAT,    0,                            0, D3D11_INPUT_PER_VERTEX_DATA,   0 },
  { "NOR",   0, DXGI_FORMAT_R32G32B32_FLOAT,    0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_VERTEX_DATA,   0 },
  { "TEX",   0, DXGI_FORMAT_R32G32_FLOAT,       0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_VERTEX_DATA,   0 },
  { "COL",   0, DXGI_FORMAT_R32G32B32_FLOAT,    0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_VERTEX_DATA,   0 },
  { "XFORM", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 1,                            0, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "XFORM", 1, DXGI_FORMAT_R32G32B32A32_FLOAT, 1, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "XFORM", 2, DXGI_FORMAT_R32G32B32A32_FLOAT, 1, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "XFORM", 3, DXGI_FORMAT_R32G32B32A32_FLOAT, 1, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
  { "REMAP", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 1, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_INSTANCE_DATA, 1 },
};

////////////////////////////////
//~ rjf: Generated Code

#include "generated/render_d3d11.meta.c"

////////////////////////////////
//~ rjf: Helpers

internal R_D3D11_Window *
r_d3d11_window_from_handle(R_Handle handle)
{
  R_D3D11_Window *window = (R_D3D11_Window *)handle.u64[0];
  if(window == 0)
  {
    window = &r_d3d11_window_nil;
  }
  return window;
}

internal R_Handle
r_d3d11_handle_from_window(R_D3D11_Window *window)
{
  R_Handle handle = {0};
  handle.u64[0] = (U64)window;
  return handle;
}

internal R_D3D11_Tex2D *
r_d3d11_tex2d_from_handle(R_Handle handle)
{
  R_D3D11_Tex2D *texture = (R_D3D11_Tex2D *)handle.u64[0];
  if(texture == 0)
  {
    texture = &r_d3d11_tex2d_nil;
  }
  return texture;
}

internal R_Handle
r_d3d11_handle_from_tex2d(R_D3D11_Tex2D *texture)
{
  R_Handle handle = {0};
  handle.u64[0] = (U64)texture;
  return handle;
}

internal R_D3D11_Buffer *
r_d3d11_buffer_from_handle(R_Handle handle)
{
  R_D3D11_Buffer *buffer = (R_D3D11_Buffer *)handle.u64[0];
  if(buffer == 0)
  {
    buffer = &r_d3d11_buffer_nil;
  }
  return buffer;
}

internal R_Handle
r_d3d11_handle_from_buffer(R_D3D11_Buffer *buffer)
{
  R_Handle handle = {0};
  handle.u64[0] = (U64)buffer;
  return handle;
}

internal ID3D11Buffer *
r_d3d11_instance_buffer_from_size(U64 size)
{
  ID3D11Buffer *buffer = r_d3d11_state->instance_scratch_buffer_64kb;
  if(size > KB(64))
  {
    U64 flushed_buffer_size = size;
    flushed_buffer_size += MB(1)-1;
    flushed_buffer_size -= flushed_buffer_size%MB(1);
    
    // rjf: build buffer
    {
      D3D11_BUFFER_DESC desc = {0};
      {
        desc.ByteWidth      = flushed_buffer_size;
        desc.Usage          = D3D11_USAGE_DYNAMIC;
        desc.BindFlags      = D3D11_BIND_VERTEX_BUFFER;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
      }
      HRESULT error = r_d3d11_state->device->lpVtbl->CreateBuffer(r_d3d11_state->device, &desc, 0, &buffer);
    }
    
    // rjf: push buffer to flush list
    R_D3D11_FlushBuffer *n = push_array(r_d3d11_state->buffer_flush_arena, R_D3D11_FlushBuffer, 1);
    n->buffer = buffer;
    SLLQueuePush(r_d3d11_state->first_buffer_to_flush, r_d3d11_state->last_buffer_to_flush, n);
  }
  return buffer;
}

internal void
r_usage_access_flags_from_resource_kind(R_ResourceKind kind, D3D11_USAGE *out_d3d11_usage, UINT *out_cpu_access_flags)
{
  switch(kind)
  {
    case R_ResourceKind_Static:
    {
      *out_d3d11_usage = D3D11_USAGE_IMMUTABLE;
      *out_cpu_access_flags = 0;
    }break;
    case R_ResourceKind_Dynamic:
    {
      *out_d3d11_usage = D3D11_USAGE_DEFAULT;
      *out_cpu_access_flags = 0;
    }break;
    case R_ResourceKind_Stream:
    {
      *out_d3d11_usage = D3D11_USAGE_DYNAMIC;
      *out_cpu_access_flags = D3D11_CPU_ACCESS_WRITE;
    }break;
    default:
    {
      InvalidPath;
    }
  }
}

////////////////////////////////
//~ Adapter Selection

// --render_adapter:<LUID hex> puts the whole renderer on that adapter (the
// LUID as Jackstay reports it, "00000000:00009fe5", or "9fe5"); "warp" asks
// for the software rasterizer; "default" or nothing keeps the system's
// choice. An unknown LUID keeps the default. Returns an owned adapter, or 0.
internal IDXGIAdapter1 *
r_d3d11_adapter_from_choice(String8 choice, D3D_DRIVER_TYPE *driver_type)
{
  IDXGIAdapter1 *result = 0;
  if(str8_match(choice, str8_lit("warp"), StringMatchFlag_CaseInsensitive))
  {
    *driver_type = D3D_DRIVER_TYPE_WARP;
    return 0;
  }
  if(choice.size == 0 || str8_match(choice, str8_lit("default"), StringMatchFlag_CaseInsensitive))
  {
    return 0;
  }
  U64 luid = 0;
  B32 valid = 1;
  U64 digits = 0;
  if(str8_match(str8_prefix(choice, 2), str8_lit("0x"), StringMatchFlag_CaseInsensitive))
  {
    choice = str8_skip(choice, 2);
  }
  for(U64 idx = 0; idx < choice.size && valid; idx += 1)
  {
    U8 c = choice.str[idx];
    U64 value = 0;
    if(c == ':') { continue; }
    else if('0' <= c && c <= '9') { value = c - '0'; }
    else if('a' <= c && c <= 'f') { value = 10 + c - 'a'; }
    else if('A' <= c && c <= 'F') { value = 10 + c - 'A'; }
    else { valid = 0; }
    luid = (luid << 4) | value;
    digits += 1;
  }
  if(!valid || digits == 0 || digits > 16)
  {
    return 0;
  }
  IDXGIFactory1 *factory = 0;
  if(SUCCEEDED(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory)))
  {
    for(UINT idx = 0; result == 0; idx += 1)
    {
      IDXGIAdapter1 *adapter = 0;
      if(FAILED(factory->lpVtbl->EnumAdapters1(factory, idx, &adapter)))
      {
        break;
      }
      DXGI_ADAPTER_DESC1 desc = {0};
      if(SUCCEEDED(adapter->lpVtbl->GetDesc1(adapter, &desc)) &&
         (((U64)(U32)desc.AdapterLuid.HighPart << 32) | desc.AdapterLuid.LowPart) == luid)
      {
        result = adapter;
      }
      else
      {
        adapter->lpVtbl->Release(adapter);
      }
    }
    factory->lpVtbl->Release(factory);
  }
  return result;
}

////////////////////////////////
//~ rjf: Backend Hook Implementations

//- rjf: top-level layer initialization

r_hook void
r_init(CmdLine *cmdln)
{
  ProfBeginFunction();
  HRESULT error = 0;
  Arena *arena = arena_alloc();
  r_d3d11_state = push_array(arena, R_D3D11_State, 1);
  r_d3d11_state->arena = arena;
  r_d3d11_state->device_rw_mutex = rw_mutex_alloc();
  
  //- rjf: create base device
  ProfBegin("create base device");
  UINT creation_flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
#if BUILD_DEBUG
  if(cmd_line_has_flag(cmdln, str8_lit("d3d11_debug")))
  {
    creation_flags |= D3D11_CREATE_DEVICE_DEBUG;
  }
#endif
  D3D_FEATURE_LEVEL feature_levels[] = { D3D_FEATURE_LEVEL_11_0 };
  D3D_DRIVER_TYPE driver_type = D3D_DRIVER_TYPE_HARDWARE;
  if(cmd_line_has_flag(cmdln, str8_lit("force_d3d11_software")))
  {
    driver_type = D3D_DRIVER_TYPE_WARP;
  }
  IDXGIAdapter1 *selected_adapter = r_d3d11_adapter_from_choice(cmd_line_string(cmdln, str8_lit("render_adapter")), &driver_type);
  error = D3D11CreateDevice((IDXGIAdapter *)selected_adapter,
                            selected_adapter ? D3D_DRIVER_TYPE_UNKNOWN : driver_type,
                            0,
                            creation_flags,
                            feature_levels, ArrayCount(feature_levels),
                            D3D11_SDK_VERSION,
                            &r_d3d11_state->base_device, 0, &r_d3d11_state->base_device_ctx);
  if(selected_adapter != 0)
  {
    selected_adapter->lpVtbl->Release(selected_adapter);
  }
  if(FAILED(error) && driver_type == D3D_DRIVER_TYPE_HARDWARE)
  {
    // try with WARP driver as backup solution in case HW device is not available
    error = D3D11CreateDevice(0,
                              D3D_DRIVER_TYPE_WARP,
                              0,
                              creation_flags,
                              feature_levels, ArrayCount(feature_levels),
                              D3D11_SDK_VERSION,
                              &r_d3d11_state->base_device, 0, &r_d3d11_state->base_device_ctx);
  }
  if(FAILED(error))
  {
    char buffer[256] = {0};
    raddbg_snprintf(buffer, sizeof(buffer), "D3D11 device creation failure (%lx). The process is terminating.", error);
    wm_graphical_message(1, str8_lit("Fatal Error"), str8_cstring(buffer));
    abort_self(1);
  }
  ProfEnd();
  
  //- rjf: enable break-on-error
#if BUILD_DEBUG
  if(cmd_line_has_flag(cmdln, str8_lit("d3d11_debug"))) ProfScope("enable break-on-error")
  {
    ID3D11InfoQueue *info = 0;
    error = r_d3d11_state->base_device->lpVtbl->QueryInterface(r_d3d11_state->base_device, &IID_ID3D11InfoQueue, (void **)(&info));
    if(SUCCEEDED(error))
    {
      error = info->lpVtbl->SetBreakOnSeverity(info, D3D11_MESSAGE_SEVERITY_CORRUPTION, TRUE);
      error = info->lpVtbl->SetBreakOnSeverity(info, D3D11_MESSAGE_SEVERITY_ERROR, TRUE);
      info->lpVtbl->Release(info);
    }
  }
#endif
  
  //- rjf: get main device
  ProfBegin("get main device");
  error = r_d3d11_state->base_device->lpVtbl->QueryInterface(r_d3d11_state->base_device, &IID_ID3D11Device1, (void **)(&r_d3d11_state->device));
  error = r_d3d11_state->base_device_ctx->lpVtbl->QueryInterface(r_d3d11_state->base_device_ctx, &IID_ID3D11DeviceContext1, (void **)(&r_d3d11_state->device_ctx));
  ProfEnd();
  
  //- rjf: get dxgi device/adapter/factory
  ProfBegin("get dxgi device/adapter/factory");
  error = r_d3d11_state->device->lpVtbl->QueryInterface(r_d3d11_state->device, &IID_IDXGIDevice1, (void **)(&r_d3d11_state->dxgi_device));
  error = r_d3d11_state->dxgi_device->lpVtbl->GetAdapter(r_d3d11_state->dxgi_device, &r_d3d11_state->dxgi_adapter);
  error = r_d3d11_state->dxgi_adapter->lpVtbl->GetParent(r_d3d11_state->dxgi_adapter, &IID_IDXGIFactory2, (void **)(&r_d3d11_state->dxgi_factory));
  error = r_d3d11_state->dxgi_device->lpVtbl->SetMaximumFrameLatency(r_d3d11_state->dxgi_device, 1);
  ProfEnd();

  //- record the adapter; shared fences need ID3D11Device5/ID3D11DeviceContext4
  {
    R_AdapterInfo *info = &r_d3d11_state->adapter;
    IDXGIAdapter1 *adapter1 = 0;
    if(SUCCEEDED(r_d3d11_state->dxgi_adapter->lpVtbl->QueryInterface(r_d3d11_state->dxgi_adapter, &IID_IDXGIAdapter1, (void **)&adapter1)))
    {
      DXGI_ADAPTER_DESC1 desc = {0};
      if(SUCCEEDED(adapter1->lpVtbl->GetDesc1(adapter1, &desc)))
      {
        info->id = ((U64)(U32)desc.AdapterLuid.HighPart << 32) | desc.AdapterLuid.LowPart;
        info->software = !!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE);
        WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, (char *)info->description, sizeof(info->description) - 1, 0, 0);
      }
      adapter1->lpVtbl->Release(adapter1);
    }
    if(FAILED(r_d3d11_state->base_device->lpVtbl->QueryInterface(r_d3d11_state->base_device, &IID_ID3D11Device5, (void **)&r_d3d11_state->device5)))
    {
      r_d3d11_state->device5 = 0;
    }
    if(FAILED(r_d3d11_state->base_device_ctx->lpVtbl->QueryInterface(r_d3d11_state->base_device_ctx, &IID_ID3D11DeviceContext4, (void **)&r_d3d11_state->device_ctx4)))
    {
      r_d3d11_state->device_ctx4 = 0;
    }
    info->shared_timelines = r_d3d11_state->device5 != 0 && r_d3d11_state->device_ctx4 != 0;
  }
  
  //- rjf: create main rasterizer
  ProfScope("create main rasterizer")
  {
    D3D11_RASTERIZER_DESC1 desc = {D3D11_FILL_SOLID};
    {
      desc.FillMode = D3D11_FILL_SOLID;
      desc.CullMode = D3D11_CULL_BACK;
      desc.ScissorEnable = 1;
    }
    error = r_d3d11_state->device->lpVtbl->CreateRasterizerState1(r_d3d11_state->device, &desc, &r_d3d11_state->main_rasterizer);
    desc.CullMode = D3D11_CULL_NONE;
    error = r_d3d11_state->device->lpVtbl->CreateRasterizerState1(r_d3d11_state->device, &desc, &r_d3d11_state->mesh_rasterizer);
  }

  //- create effect rasterizer: an effect's fullscreen triangle is drawn
  // whatever its winding, so no change to the generated shaders can cull it (#717)
  ProfScope("create effect rasterizer")
  {
    D3D11_RASTERIZER_DESC1 desc = {D3D11_FILL_SOLID};
    {
      desc.FillMode = D3D11_FILL_SOLID;
      desc.CullMode = D3D11_CULL_NONE;
      desc.ScissorEnable = 1;
    }
    error = r_d3d11_state->device->lpVtbl->CreateRasterizerState1(r_d3d11_state->device, &desc, &r_d3d11_state->effect_rasterizer);
    // without it the default state culls, and every effect draws nothing
    if(FAILED(error))
    {
      char buffer[256] = {0};
      raddbg_snprintf(buffer, sizeof(buffer), "D3D11 effect rasterizer creation failure (%lx). The process is terminating.", error);
      wm_graphical_message(1, str8_lit("Fatal Error"), str8_cstring(buffer));
      abort_self(1);
    }
  }
  
  //- rjf: create main blend state
  ProfScope("create main blend state")
  {
    D3D11_BLEND_DESC desc = {0};
    {
      desc.RenderTarget[0].BlendEnable            = 1;
      desc.RenderTarget[0].SrcBlend               = D3D11_BLEND_SRC_ALPHA;
      desc.RenderTarget[0].DestBlend              = D3D11_BLEND_INV_SRC_ALPHA; 
      desc.RenderTarget[0].BlendOp                = D3D11_BLEND_OP_ADD;
      desc.RenderTarget[0].SrcBlendAlpha          = D3D11_BLEND_ONE;
      desc.RenderTarget[0].DestBlendAlpha         = D3D11_BLEND_ZERO;
      desc.RenderTarget[0].BlendOpAlpha           = D3D11_BLEND_OP_ADD;
      desc.RenderTarget[0].RenderTargetWriteMask  = D3D11_COLOR_WRITE_ENABLE_ALL;
    }
    error = r_d3d11_state->device->lpVtbl->CreateBlendState(r_d3d11_state->device, &desc, &r_d3d11_state->main_blend_state);
  }

  //- rjf: create surface blend state
  ProfScope("create surface blend state")
  {
    // NOTE: accumulates source-over coverage in dst alpha, which renders into
    // transparent-cleared surfaces as premultiplied color + coverage; the main
    // blend state replaces dst alpha (the stage's alpha is never read again)
    D3D11_BLEND_DESC desc = {0};
    {
      desc.RenderTarget[0].BlendEnable            = 1;
      desc.RenderTarget[0].SrcBlend               = D3D11_BLEND_SRC_ALPHA;
      desc.RenderTarget[0].DestBlend              = D3D11_BLEND_INV_SRC_ALPHA;
      desc.RenderTarget[0].BlendOp                = D3D11_BLEND_OP_ADD;
      desc.RenderTarget[0].SrcBlendAlpha          = D3D11_BLEND_ONE;
      desc.RenderTarget[0].DestBlendAlpha         = D3D11_BLEND_INV_SRC_ALPHA;
      desc.RenderTarget[0].BlendOpAlpha           = D3D11_BLEND_OP_ADD;
      desc.RenderTarget[0].RenderTargetWriteMask  = D3D11_COLOR_WRITE_ENABLE_ALL;
    }
    error = r_d3d11_state->device->lpVtbl->CreateBlendState(r_d3d11_state->device, &desc, &r_d3d11_state->surface_blend_state);
  }

  //- rjf: create empty blend state
  ProfScope("create empty blend state")
  {
    D3D11_BLEND_DESC desc = {0};
    {
      desc.RenderTarget[0].BlendEnable           = FALSE;
      desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL;
    }
    error = r_d3d11_state->device->lpVtbl->CreateBlendState(r_d3d11_state->device, &desc, &r_d3d11_state->no_blend_state);
  }
  
  //- rjf: create nearest-neighbor sampler
  ProfScope("create nearest-neighbor sampler")
  {
    D3D11_SAMPLER_DESC desc = zero_struct;
    {
      desc.Filter         = D3D11_FILTER_MIN_MAG_MIP_POINT;
      desc.AddressU       = D3D11_TEXTURE_ADDRESS_WRAP;
      desc.AddressV       = D3D11_TEXTURE_ADDRESS_WRAP;
      desc.AddressW       = D3D11_TEXTURE_ADDRESS_WRAP;
      desc.ComparisonFunc = D3D11_COMPARISON_NEVER;
    }
    error = r_d3d11_state->device->lpVtbl->CreateSamplerState(r_d3d11_state->device, &desc, &r_d3d11_state->samplers[R_Tex2DSampleKind_Nearest]);
  }
  
  //- rjf: create bilinear sampler
  ProfScope("create bilinear sampler")
  {
    D3D11_SAMPLER_DESC desc = zero_struct;
    {
      desc.Filter         = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
      // Clamp to edge so scaled images don't wrap the opposite edge in at their
      // borders (the nearest sampler keeps the inherited wrap). Nothing tiles.
      desc.AddressU       = D3D11_TEXTURE_ADDRESS_CLAMP;
      desc.AddressV       = D3D11_TEXTURE_ADDRESS_CLAMP;
      desc.AddressW       = D3D11_TEXTURE_ADDRESS_CLAMP;
      desc.ComparisonFunc = D3D11_COMPARISON_NEVER;
    }
    error = r_d3d11_state->device->lpVtbl->CreateSamplerState(r_d3d11_state->device, &desc, &r_d3d11_state->samplers[R_Tex2DSampleKind_Linear]);
  }
  
  //- rjf: create noop depth/stencil state
  ProfScope("create noop depth/stencil state")
  {
    D3D11_DEPTH_STENCIL_DESC desc = {0};
    {
      desc.DepthEnable    = FALSE;
      desc.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ALL;
      desc.DepthFunc      = D3D11_COMPARISON_LESS;
    }
    error = r_d3d11_state->device->lpVtbl->CreateDepthStencilState(r_d3d11_state->device, &desc, &r_d3d11_state->noop_depth_stencil);
  }
  
  //- rjf: create plain depth/stencil state
  ProfScope("create plain depth/stencil state")
  {
    D3D11_DEPTH_STENCIL_DESC desc = {0};
    {
      desc.DepthEnable    = TRUE;
      desc.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ALL;
      desc.DepthFunc      = D3D11_COMPARISON_LESS;
    }
    error = r_d3d11_state->device->lpVtbl->CreateDepthStencilState(r_d3d11_state->device, &desc, &r_d3d11_state->plain_depth_stencil);
  }
  
  //- rjf: create buffers
  ProfScope("create buffers")
  {
    D3D11_BUFFER_DESC desc = {0};
    {
      desc.ByteWidth      = KB(64);
      desc.Usage          = D3D11_USAGE_DYNAMIC;
      desc.BindFlags      = D3D11_BIND_VERTEX_BUFFER;
      desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    }
    error = r_d3d11_state->device->lpVtbl->CreateBuffer(r_d3d11_state->device, &desc, 0, &r_d3d11_state->instance_scratch_buffer_64kb);
  }
  
  //- rjf: build vertex shaders & input layouts
  ProfScope("build vertex shaders & input layouts")
    for(R_D3D11_VShadKind kind = (R_D3D11_VShadKind)0;
        kind < R_D3D11_VShadKind_COUNT;
        kind = (R_D3D11_VShadKind)(kind+1))
  {
    String8 source = *r_d3d11_g_vshad_kind_source_table[kind];
    String8 source_name = r_d3d11_g_vshad_kind_source_name_table[kind];
    char *entry_point = "vs_main";
    D3D11_INPUT_ELEMENT_DESC *ilay_elements = r_d3d11_g_vshad_kind_elements_ptr_table[kind];
    U64 ilay_elements_count = r_d3d11_g_vshad_kind_elements_count_table[kind];
    
    // rjf: compile vertex shader
    ID3DBlob *vshad_source_blob = 0;
    ID3DBlob *vshad_source_errors = 0;
    ID3D11VertexShader *vshad = 0;
    ProfScope("compile vertex shader")
    {
      error = D3DCompile(source.str,
                         source.size,
                         (char *)source_name.str,
                         0,
                         0,
                         entry_point,
                         "vs_5_0",
                         0,
                         0,
                         &vshad_source_blob,
                         &vshad_source_errors);
      String8 errors = {0};
      if(FAILED(error))
      {
        errors = str8((U8 *)vshad_source_errors->lpVtbl->GetBufferPointer(vshad_source_errors),
                      (U64)vshad_source_errors->lpVtbl->GetBufferSize(vshad_source_errors));
        wm_graphical_message(1, str8_lit("Vertex Shader Compilation Failure"), errors);
      }
      else
      {
        error = r_d3d11_state->device->lpVtbl->CreateVertexShader(r_d3d11_state->device, vshad_source_blob->lpVtbl->GetBufferPointer(vshad_source_blob), vshad_source_blob->lpVtbl->GetBufferSize(vshad_source_blob), 0, &vshad);
      }
    }
    
    // rjf: make input layout
    ID3D11InputLayout *ilay = 0;
    if(ilay_elements != 0)
    {
      error = r_d3d11_state->device->lpVtbl->CreateInputLayout(r_d3d11_state->device, ilay_elements, ilay_elements_count,
                                                               vshad_source_blob->lpVtbl->GetBufferPointer(vshad_source_blob),
                                                               vshad_source_blob->lpVtbl->GetBufferSize(vshad_source_blob),
                                                               &ilay);
    }
    
    vshad_source_blob->lpVtbl->Release(vshad_source_blob);
    
    // rjf: store
    r_d3d11_state->vshads[kind] = vshad;
    r_d3d11_state->ilays[kind] = ilay;
  }
  
  //- rjf: build pixel shaders
  for(R_D3D11_PShadKind kind = (R_D3D11_PShadKind)0;
      kind < R_D3D11_PShadKind_COUNT;
      kind = (R_D3D11_PShadKind)(kind+1))
  {
    String8 source = *r_d3d11_g_pshad_kind_source_table[kind];
    String8 source_name = r_d3d11_g_pshad_kind_source_name_table[kind];
    char *entry_point = "fs_main";
    
    // rjf: compile pixel shader
    ID3DBlob *pshad_source_blob = 0;
    ID3DBlob *pshad_source_errors = 0;
    ID3D11PixelShader *pshad = 0;
    ProfScope("compile pixel shader")
    {
      error = D3DCompile(source.str,
                         source.size,
                         (char *)source_name.str,
                         0,
                         0,
                         entry_point,
                         "ps_5_0",
                         0,
                         0,
                         &pshad_source_blob,
                         &pshad_source_errors);
      String8 errors = {0};
      if(FAILED(error))
      {
        errors = str8((U8 *)pshad_source_errors->lpVtbl->GetBufferPointer(pshad_source_errors),
                      (U64)pshad_source_errors->lpVtbl->GetBufferSize(pshad_source_errors));
        wm_graphical_message(1, str8_lit("Pixel Shader Compilation Failure"), errors);
      }
      else
      {
        error = r_d3d11_state->device->lpVtbl->CreatePixelShader(r_d3d11_state->device, pshad_source_blob->lpVtbl->GetBufferPointer(pshad_source_blob), pshad_source_blob->lpVtbl->GetBufferSize(pshad_source_blob), 0, &pshad);
      }
    }
    
    pshad_source_blob->lpVtbl->Release(pshad_source_blob);

    // rjf: store
    r_d3d11_state->pshads[kind] = pshad;
  }

  //- constant buffers for the core shaders (each size is a multiple of 16)
  {
    U32 sizes[] = {sizeof(R_CoreRectUniforms), sizeof(R_CoreBlurUniforms), sizeof(R_CoreMeshUniforms),
                   sizeof(R_CoreMeshGroupUniforms), sizeof(R_CoreCompositeUniforms)};
    ID3D11Buffer **buffers[] = {&r_d3d11_state->core_rect_cbuffer, &r_d3d11_state->core_blur_cbuffer, &r_d3d11_state->core_mesh_cbuffer,
                                &r_d3d11_state->core_mesh_group_cbuffer, &r_d3d11_state->core_composite_cbuffer};
    for EachElement(idx, sizes)
    {
      D3D11_BUFFER_DESC desc = {0};
      desc.ByteWidth      = sizes[idx];
      desc.Usage          = D3D11_USAGE_DYNAMIC;
      desc.BindFlags      = D3D11_BIND_CONSTANT_BUFFER;
      desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
      error = r_d3d11_state->device->lpVtbl->CreateBuffer(r_d3d11_state->device, &desc, 0, buffers[idx]);
      if(FAILED(error))
      {
        // The core shaders' only uniforms; nothing could be drawn without them.
        wm_graphical_message(1, str8_lit("Constant Buffer Creation Failure"),
                             str8_lit("Could not create the constant buffers for the core shaders."));
        abort_self(1);
      }
    }
  }
  
  //- rjf: create backup texture
  ProfScope("create backup texture")
  {
    U32 backup_texture_data[] =
    {
      0xff00ffff, 0x330033ff,
      0x330033ff, 0xff00ffff,
    };
    r_d3d11_state->backup_texture = r_tex2d_alloc(R_ResourceKind_Static, v2s32(2, 2), R_Tex2DFormat_RGBA8, backup_texture_data);
  }
  
  //- rjf: initialize buffer flush state
  {
    r_d3d11_state->buffer_flush_arena = arena_alloc();
  }
  
  ProfEnd();
}

//- rjf: window setup/teardown

internal void
r_d3d11_release_composition(R_D3D11_Window *window)
{
  IUnknown **objects[] = {&window->dcomp_visual, &window->dcomp_target, &window->dcomp_device};
  for EachElement(idx, objects)
  {
    if(*objects[idx] != 0) { (*objects[idx])->lpVtbl->Release(*objects[idx]); *objects[idx] = 0; }
  }
}

// A premultiplied swap chain shown as the window's DirectComposition content,
// for a popup that is transparent where nothing draws. Zero where the system
// can't: the popup then gets an ordinary, opaque swap chain.
internal B32
r_d3d11_composition_swapchain(R_D3D11_Window *window, HWND hwnd)
{
  local_persist R_D3D11_DCompCreateDevice create_device = 0;
  local_persist B32 loaded = 0;
  if(!loaded)
  {
    loaded = 1;
    HMODULE module = LoadLibraryA("dcomp.dll");
    if(module != 0) { create_device = (R_D3D11_DCompCreateDevice)GetProcAddress(module, "DCompositionCreateDevice"); }
  }
  if(create_device == 0) { return 0; }
  RECT client = {0};
  GetClientRect(hwnd, &client);
  DXGI_SWAP_CHAIN_DESC1 desc = {0};
  desc.Width            = (UINT)Max(1, client.right - client.left);
  desc.Height           = (UINT)Max(1, client.bottom - client.top);
  desc.Format           = DXGI_FORMAT_B8G8R8A8_UNORM;
  desc.SampleDesc.Count = 1;
  desc.BufferUsage      = DXGI_USAGE_RENDER_TARGET_OUTPUT;
  desc.BufferCount      = 2;
  desc.Scaling          = DXGI_SCALING_STRETCH;
  desc.SwapEffect       = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
  desc.AlphaMode        = DXGI_ALPHA_MODE_PREMULTIPLIED;
  static const GUID iid_dcomp_device = {0xC37EA93A, 0xE7AA, 0x450D, {0xB1, 0x6F, 0x97, 0x46, 0xCB, 0x04, 0x07, 0xF3}};
  B32 ok = SUCCEEDED(r_d3d11_state->dxgi_factory->lpVtbl->CreateSwapChainForComposition(r_d3d11_state->dxgi_factory, (IUnknown *)r_d3d11_state->device,
                                                                                        &desc, 0, &window->swapchain));
  ok = ok && SUCCEEDED(create_device((IDXGIDevice *)r_d3d11_state->dxgi_device, &iid_dcomp_device, (void **)&window->dcomp_device));
  ok = ok && SUCCEEDED(r_d3d11_dcomp_method(window->dcomp_device, R_D3D11_DCOMP_DEVICE_CREATE_TARGET_FOR_HWND, R_D3D11_DCompDevice_CreateTargetForHwnd)
                       (window->dcomp_device, hwnd, 1, &window->dcomp_target));
  ok = ok && SUCCEEDED(r_d3d11_dcomp_method(window->dcomp_device, R_D3D11_DCOMP_DEVICE_CREATE_VISUAL, R_D3D11_DCompDevice_CreateVisual)
                       (window->dcomp_device, &window->dcomp_visual));
  ok = ok && SUCCEEDED(r_d3d11_dcomp_method(window->dcomp_visual, R_D3D11_DCOMP_VISUAL_SET_CONTENT, R_D3D11_DCompVisual_SetContent)
                       (window->dcomp_visual, (IUnknown *)window->swapchain));
  ok = ok && SUCCEEDED(r_d3d11_dcomp_method(window->dcomp_target, R_D3D11_DCOMP_TARGET_SET_ROOT, R_D3D11_DCompTarget_SetRoot)
                       (window->dcomp_target, window->dcomp_visual));
  ok = ok && SUCCEEDED(r_d3d11_dcomp_method(window->dcomp_device, R_D3D11_DCOMP_DEVICE_COMMIT, R_D3D11_DCompDevice_Commit)
                       (window->dcomp_device));
  if(!ok)
  {
    fprintf(stderr, "popup: no DirectComposition swap chain; the popup is opaque\n");
    r_d3d11_release_composition(window);
    if(window->swapchain != 0) { window->swapchain->lpVtbl->Release(window->swapchain); window->swapchain = 0; }
  }
  return ok;
}

r_hook R_Handle
r_window_equip(WM_Window handle)
{
  ProfBeginFunction();
  R_Handle result = {0};
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    //- rjf: allocate per-window-state
    R_D3D11_Window *window = r_d3d11_state->first_free_window;
    {
      if(window == 0)
      {
        window = push_array(r_d3d11_state->arena, R_D3D11_Window, 1);
      }
      else
      {
        U64 gen = window->generation;
        SLLStackPop(r_d3d11_state->first_free_window);
        MemoryZeroStruct(window);
        window->generation = gen;
      }
      window->generation += 1;
    }
    
    //- rjf: map os window handle -> hwnd
    HWND hwnd = {0};
    B32 popup = 0;
    {
      W32_WM_Window *w32_layer_window = w32_wm_window_from_handle(handle);
      hwnd = w32_wm_hwnd_from_window(w32_layer_window);
      popup = (w32_layer_window->owner != 0);
    }

    if(popup && r_d3d11_state->pshads[R_D3D11_PShadKind_FinalizeAlpha] != 0)
    {
      window->transparent = r_d3d11_composition_swapchain(window, hwnd);
    }

    //- rjf: create swapchain
    if(!window->transparent)
    {
      DXGI_SWAP_CHAIN_DESC1 swapchain_desc = {0};
      swapchain_desc.Width              = 0; // NOTE(rjf): use window width
      swapchain_desc.Height             = 0; // NOTE(rjf): use window height
      swapchain_desc.Format             = DXGI_FORMAT_B8G8R8A8_UNORM;
      swapchain_desc.Stereo             = FALSE;
      swapchain_desc.SampleDesc.Count   = 1;
      swapchain_desc.SampleDesc.Quality = 0;
      swapchain_desc.BufferUsage        = DXGI_USAGE_RENDER_TARGET_OUTPUT;
      swapchain_desc.BufferCount        = 2;
      swapchain_desc.Scaling            = DXGI_SCALING_NONE;
      swapchain_desc.SwapEffect         = DXGI_SWAP_EFFECT_FLIP_DISCARD;
      swapchain_desc.AlphaMode          = DXGI_ALPHA_MODE_UNSPECIFIED;
      swapchain_desc.Flags              = 0;
      HRESULT error = r_d3d11_state->dxgi_factory->lpVtbl->CreateSwapChainForHwnd(r_d3d11_state->dxgi_factory, (IUnknown *)r_d3d11_state->device, hwnd, &swapchain_desc, 0, 0, &window->swapchain);
      if(FAILED(error))
      {
        char buffer[256] = {0};
        raddbg_snprintf(buffer, sizeof(buffer), "DXGI swap chain creation failure (%lx). The process is terminating.", error);
        wm_graphical_message(1, str8_lit("Fatal Error"), str8_cstring(buffer));
        abort_self(1);
      }
      r_d3d11_state->dxgi_factory->lpVtbl->MakeWindowAssociation(r_d3d11_state->dxgi_factory, hwnd, DXGI_MWA_NO_ALT_ENTER);
    }

    //- rjf: create framebuffer & view
    D3D11_RENDER_TARGET_VIEW_DESC framebuffer_rtv_desc = {0};
    framebuffer_rtv_desc.Format        = DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
    framebuffer_rtv_desc.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;
    window->swapchain->lpVtbl->GetBuffer(window->swapchain, 0, &IID_ID3D11Texture2D, (void **)(&window->framebuffer));
    r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)window->framebuffer, &framebuffer_rtv_desc, &window->framebuffer_rtv);
    
    result = r_d3d11_handle_from_window(window);
    r_d3d11_state->window_count += 1;
    r_d3d11_state->dxgi_device->lpVtbl->SetMaximumFrameLatency(r_d3d11_state->dxgi_device, Clamp(1, r_d3d11_state->window_count, 16));
  }
  ProfEnd();
  return result;
}

r_hook void
r_window_unequip(WM_Window handle, R_Handle equip_handle)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Window *window = r_d3d11_window_from_handle(equip_handle);
    window->stage_color_srv->lpVtbl->Release(window->stage_color_srv);
    window->stage_color_rtv->lpVtbl->Release(window->stage_color_rtv);
    window->stage_color->lpVtbl->Release(window->stage_color);
    window->stage_scratch_color_srv->lpVtbl->Release(window->stage_scratch_color_srv);
    window->stage_scratch_color_rtv->lpVtbl->Release(window->stage_scratch_color_rtv);
    window->stage_scratch_color->lpVtbl->Release(window->stage_scratch_color);
    window->framebuffer_rtv->lpVtbl->Release(window->framebuffer_rtv);
    window->framebuffer->lpVtbl->Release(window->framebuffer);
    window->swapchain->lpVtbl->Release(window->swapchain);
    r_d3d11_release_composition(window);
    window->generation += 1;
    SLLStackPush(r_d3d11_state->first_free_window, window);
    r_d3d11_state->window_count -= 1;
    r_d3d11_state->dxgi_device->lpVtbl->SetMaximumFrameLatency(r_d3d11_state->dxgi_device, Clamp(1, r_d3d11_state->window_count, 16));
  }
  ProfEnd();
}

//- rjf: textures

r_hook R_Handle
r_tex2d_alloc(R_ResourceKind kind, Vec2S32 size, R_Tex2DFormat format, void *data)
{
  ProfBeginFunction();
  
  //- rjf: allocate
  R_D3D11_Tex2D *texture = 0;
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    texture = r_d3d11_state->first_free_tex2d;
    if(texture == 0)
    {
      texture = push_array(r_d3d11_state->arena, R_D3D11_Tex2D, 1);
    }
    else
    {
      U64 gen = texture->generation;
      SLLStackPop(r_d3d11_state->first_free_tex2d);
      MemoryZeroStruct(texture);
      texture->generation = gen;
    }
    texture->generation += 1;
  }
  
  //- rjf: resource kind -> d3d11 usage / cpu access flags
  D3D11_USAGE d3d11_usage = D3D11_USAGE_DEFAULT;
  UINT cpu_access_flags = 0;
  r_usage_access_flags_from_resource_kind(kind, &d3d11_usage, &cpu_access_flags);
  
  //- rjf: format -> dxgi format
  DXGI_FORMAT dxgi_format = DXGI_FORMAT_R8G8B8A8_UNORM;
  {
    switch(format)
    {
      default:{}break;
      case R_Tex2DFormat_R8:    {dxgi_format = DXGI_FORMAT_R8_UNORM;}break;
      case R_Tex2DFormat_RG8:   {dxgi_format = DXGI_FORMAT_R8G8_UNORM;}break;
      case R_Tex2DFormat_RGBA8: {dxgi_format = DXGI_FORMAT_R8G8B8A8_UNORM;}break;
      case R_Tex2DFormat_BGRA8: {dxgi_format = DXGI_FORMAT_B8G8R8A8_UNORM;}break;
      case R_Tex2DFormat_R16:   {dxgi_format = DXGI_FORMAT_R16_UNORM;}break;
      case R_Tex2DFormat_RGBA16:{dxgi_format = DXGI_FORMAT_R16G16B16A16_UNORM;}break;
      case R_Tex2DFormat_R32:   {dxgi_format = DXGI_FORMAT_R32_FLOAT;}break;
      case R_Tex2DFormat_RG32:  {dxgi_format = DXGI_FORMAT_R32G32_FLOAT;}break;
      case R_Tex2DFormat_RGBA32:{dxgi_format = DXGI_FORMAT_R32G32B32A32_FLOAT;}break;
    }
  }
  
  //- rjf: prep initial data, if passed
  D3D11_SUBRESOURCE_DATA initial_data_ = {0};
  D3D11_SUBRESOURCE_DATA *initial_data = 0;
  if(data != 0)
  {
    initial_data = &initial_data_;
    initial_data->pSysMem = data;
    initial_data->SysMemPitch = r_tex2d_format_bytes_per_pixel_table[format] * size.x;
  }
  
  //- rjf: create texture
  D3D11_TEXTURE2D_DESC texture_desc = {0};
  {
    texture_desc.Width              = size.x;
    texture_desc.Height             = size.y;
    texture_desc.MipLevels          = 1;
    texture_desc.ArraySize          = 1;
    texture_desc.Format             = dxgi_format;
    texture_desc.SampleDesc.Count   = 1;
    texture_desc.Usage              = d3d11_usage;
    texture_desc.BindFlags          = D3D11_BIND_SHADER_RESOURCE;
    texture_desc.CPUAccessFlags     = cpu_access_flags;
  }
  r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &texture_desc, initial_data, &texture->texture);
  
  //- rjf: create texture srv
  r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)texture->texture, 0, &texture->view);
  
  //- rjf: fill basics
  {
    texture->kind = kind;
    texture->size = size;
    texture->format = format;
  }
  
  R_Handle result = r_d3d11_handle_from_tex2d(texture);
  ProfEnd();
  return result;
}

r_hook R_Handle
r_effect_alloc(String8 name, R_EffectSources *sources)
{
  R_Handle result = {0};
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    HRESULT error = 0;
    ID3D11VertexShader *vshad = 0;
    ID3D11PixelShader *pshad = 0;

    // rjf: compile vertex shader (spirv-cross entry point is "main"; no input
    // layout - the fullscreen triangle reads only SV_VertexID)
    {
      ID3DBlob *blob = 0;
      ID3DBlob *errors_blob = 0;
      error = D3DCompile(sources->hlsl_vs.str, sources->hlsl_vs.size, (char *)name.str, 0, 0, "vs_main", "vs_5_0", 0, 0, &blob, &errors_blob);
      if(FAILED(error))
      {
        String8 errors = str8((U8 *)errors_blob->lpVtbl->GetBufferPointer(errors_blob), (U64)errors_blob->lpVtbl->GetBufferSize(errors_blob));
        wm_graphical_message(1, str8_lit("Effect Vertex Shader Compilation Failure"), errors);
      }
      else
      {
        r_d3d11_state->device->lpVtbl->CreateVertexShader(r_d3d11_state->device, blob->lpVtbl->GetBufferPointer(blob), blob->lpVtbl->GetBufferSize(blob), 0, &vshad);
        blob->lpVtbl->Release(blob);
      }
    }

    // rjf: compile pixel shader
    {
      ID3DBlob *blob = 0;
      ID3DBlob *errors_blob = 0;
      error = D3DCompile(sources->hlsl_fs.str, sources->hlsl_fs.size, (char *)name.str, 0, 0, "fs_main", "ps_5_0", 0, 0, &blob, &errors_blob);
      if(FAILED(error))
      {
        String8 errors = str8((U8 *)errors_blob->lpVtbl->GetBufferPointer(errors_blob), (U64)errors_blob->lpVtbl->GetBufferSize(errors_blob));
        wm_graphical_message(1, str8_lit("Effect Pixel Shader Compilation Failure"), errors);
      }
      else
      {
        r_d3d11_state->device->lpVtbl->CreatePixelShader(r_d3d11_state->device, blob->lpVtbl->GetBufferPointer(blob), blob->lpVtbl->GetBufferSize(blob), 0, &pshad);
        blob->lpVtbl->Release(blob);
      }
    }

    if(vshad != 0 && pshad != 0)
    {
      R_D3D11_Effect *effect = push_array(r_d3d11_state->arena, R_D3D11_Effect, 1);
      effect->vshad = vshad;
      effect->pshad = pshad;
      result.u64[0] = (U64)effect;
    }
    else
    {
      if(vshad != 0) { vshad->lpVtbl->Release(vshad); }
      if(pshad != 0) { pshad->lpVtbl->Release(pshad); }
    }
  }
  return result;
}

r_hook R_Handle
r_tex2d_alloc_render_target(Vec2S32 size)
{
  ProfBeginFunction();

  //- rjf: allocate
  R_D3D11_Tex2D *texture = 0;
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    texture = r_d3d11_state->first_free_tex2d;
    if(texture == 0)
    {
      texture = push_array(r_d3d11_state->arena, R_D3D11_Tex2D, 1);
    }
    else
    {
      U64 gen = texture->generation;
      SLLStackPop(r_d3d11_state->first_free_tex2d);
      MemoryZeroStruct(texture);
      texture->generation = gen;
    }
    texture->generation += 1;
  }

  //- rjf: create texture
  D3D11_TEXTURE2D_DESC texture_desc = {0};
  {
    texture_desc.Width              = (UINT)Max(size.x, 1);
    texture_desc.Height             = (UINT)Max(size.y, 1);
    texture_desc.MipLevels          = 1;
    texture_desc.ArraySize          = 1;
    texture_desc.Format             = DXGI_FORMAT_R16G16B16A16_FLOAT;
    texture_desc.SampleDesc.Count   = 1;
    texture_desc.Usage              = D3D11_USAGE_DEFAULT;
    texture_desc.BindFlags          = D3D11_BIND_SHADER_RESOURCE|D3D11_BIND_RENDER_TARGET;
  }
  r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &texture_desc, 0, &texture->texture);

  //- rjf: create views
  r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)texture->texture, 0, &texture->view);
  r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)texture->texture, 0, &texture->rtv);

  //- rjf: fill basics
  {
    texture->kind = R_ResourceKind_Static;
    texture->size = size;
    // NOTE: render targets share the stage's pixel format (RGBA16F), which has no
    // R_Tex2DFormat; RGBA16 gives the identity sample channel map
    texture->format = R_Tex2DFormat_RGBA16;
  }

  R_Handle result = r_d3d11_handle_from_tex2d(texture);
  ProfEnd();
  return result;
}

r_hook void
r_tex2d_release(R_Handle handle)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(handle);
    if(texture != &r_d3d11_tex2d_nil)
    {
      SLLStackPush(r_d3d11_state->first_to_free_tex2d, texture);
    }
  }
  ProfEnd();
}

r_hook R_ResourceKind
r_kind_from_tex2d(R_Handle handle)
{
  R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(handle);
  return texture->kind;
}

r_hook Vec2S32
r_size_from_tex2d(R_Handle handle)
{
  R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(handle);
  return texture->size;
}

r_hook R_Tex2DFormat
r_format_from_tex2d(R_Handle handle)
{
  R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(handle);
  return texture->format;
}

r_hook void
r_fill_tex2d_region(R_Handle handle, Rng2S32 subrect, void *data)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(handle);
    if(texture != &r_d3d11_tex2d_nil && texture->kind == R_ResourceKind_Dynamic)
    {
      U64 bytes_per_pixel = r_tex2d_format_bytes_per_pixel_table[texture->format];
      Vec2S32 dim = v2s32(subrect.x1 - subrect.x0, subrect.y1 - subrect.y0);
      D3D11_BOX dst_box =
      {
        (UINT)subrect.x0, (UINT)subrect.y0, 0,
        (UINT)subrect.x1, (UINT)subrect.y1, 1,
      };
      r_d3d11_state->device_ctx->lpVtbl->UpdateSubresource(r_d3d11_state->device_ctx, (ID3D11Resource *)texture->texture, 0, &dst_box, data, dim.x*bytes_per_pixel, 0);
    }
  }
  ProfEnd();
}

//- rjf: buffers

r_hook R_Handle
r_buffer_alloc(R_ResourceKind kind, U64 size, void *data)
{
  ProfBeginFunction();
  
  //- rjf: allocate
  R_D3D11_Buffer *buffer = 0;
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    buffer = r_d3d11_state->first_free_buffer;
    if(buffer == 0)
    {
      buffer = push_array(r_d3d11_state->arena, R_D3D11_Buffer, 1);
    }
    else
    {
      U64 gen = buffer->generation;
      SLLStackPop(r_d3d11_state->first_free_buffer);
      MemoryZeroStruct(buffer);
      buffer->generation = gen;
    }
    buffer->generation += 1;
  }
  
  //- rjf: resource kind -> d3d11 usage / cpu access flags
  D3D11_USAGE d3d11_usage = D3D11_USAGE_DEFAULT;
  UINT cpu_access_flags = 0;
  r_usage_access_flags_from_resource_kind(kind, &d3d11_usage, &cpu_access_flags);
  
  //- rjf: prep initial data, if passed
  D3D11_SUBRESOURCE_DATA initial_data_ = {0};
  D3D11_SUBRESOURCE_DATA *initial_data = 0;
  if(data != 0)
  {
    initial_data = &initial_data_;
    initial_data->pSysMem = data;
  }
  
  //- rjf: create buffer
  D3D11_BUFFER_DESC desc = {0};
  {
    desc.ByteWidth      = size;
    desc.Usage          = d3d11_usage;
    desc.BindFlags      = D3D11_BIND_VERTEX_BUFFER|D3D11_BIND_INDEX_BUFFER;
    desc.CPUAccessFlags = cpu_access_flags;
  }
  r_d3d11_state->device->lpVtbl->CreateBuffer(r_d3d11_state->device, &desc, initial_data, &buffer->buffer);
  
  //- rjf: fill basics
  {
    buffer->kind = kind;
    buffer->size = size;
  }
  
  R_Handle result = r_d3d11_handle_from_buffer(buffer);
  ProfEnd();
  return result;
}

r_hook void
r_buffer_release(R_Handle handle)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Buffer *buffer = r_d3d11_buffer_from_handle(handle);
    if(buffer != &r_d3d11_buffer_nil)
    {
      SLLStackPush(r_d3d11_state->first_to_free_buffer, buffer);
    }
  }
  ProfEnd();
}

//- rjf: frame markers

r_hook void
r_window_request_frame(WM_Window window, R_Handle window_equip, B32 requested)
{
}

r_hook B32
r_window_frame_ready(WM_Window window, R_Handle window_equip)
{
  return 1;
}

r_hook B32
r_window_frame_pending(WM_Window window, R_Handle window_equip)
{
  return 0;
}

r_hook void
r_begin_frame(void)
{
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    // NOTE(rjf): no-op
  }
}

r_hook void
r_end_frame(void)
{
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    for(R_D3D11_FlushBuffer *buffer = r_d3d11_state->first_buffer_to_flush; buffer != 0; buffer = buffer->next)
    {
      buffer->buffer->lpVtbl->Release(buffer->buffer);
    }
    for(R_D3D11_Tex2D *tex = r_d3d11_state->first_to_free_tex2d, *next = 0;
        tex != 0;
        tex = next)
    {
      next = tex->next;
      if(tex->view != 0)
      {
        tex->view->lpVtbl->Release(tex->view);
      }
      if(tex->rtv != 0)
      {
        tex->rtv->lpVtbl->Release(tex->rtv);
      }
      if(tex->texture != 0)
      {
        tex->texture->lpVtbl->Release(tex->texture);
      }
      tex->view = 0;
      tex->texture = 0;
      tex->generation += 1;
      SLLStackPush(r_d3d11_state->first_free_tex2d, tex);
    }
    for(R_D3D11_Buffer *buf = r_d3d11_state->first_to_free_buffer, *next = 0;
        buf != 0;
        buf = next)
    {
      next = buf->next;
      if(buf->buffer != 0)
      {
        buf->buffer->lpVtbl->Release(buf->buffer);
      }
      buf->generation += 1;
      buf->buffer = 0;
      SLLStackPush(r_d3d11_state->first_free_buffer, buf);
    }
    arena_clear(r_d3d11_state->buffer_flush_arena);
    r_d3d11_state->first_buffer_to_flush = r_d3d11_state->last_buffer_to_flush = 0;
    r_d3d11_state->first_to_free_tex2d  = 0;
    r_d3d11_state->first_to_free_buffer = 0;
  }
}

r_hook void
r_window_begin_frame(WM_Window window, R_Handle window_equip)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Window *wnd = r_d3d11_window_from_handle(window_equip);
    ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
    
    //- rjf: get resolution
    Rng2F32 client_rect = wm_client_rect_from_window(window);
    Vec2S32 resolution = {(S32)(client_rect.x1 - client_rect.x0), (S32)(client_rect.y1 - client_rect.y0)};
    
    //- rjf: resolution change
    B32 resize_done = 0;
    if(wnd->last_resolution.x != resolution.x ||
       wnd->last_resolution.y != resolution.y)
    {
      resize_done = 1;
      wnd->last_resolution = resolution;
      
      // rjf: release screen-sized render target resources, if there
      if(wnd->stage_scratch_color_srv){wnd->stage_scratch_color_srv->lpVtbl->Release(wnd->stage_scratch_color_srv);}
      if(wnd->stage_scratch_color_rtv){wnd->stage_scratch_color_rtv->lpVtbl->Release(wnd->stage_scratch_color_rtv);}
      if(wnd->stage_scratch_color)    {wnd->stage_scratch_color->lpVtbl->Release(wnd->stage_scratch_color);}
      if(wnd->stage_color_srv)        {wnd->stage_color_srv->lpVtbl->Release(wnd->stage_color_srv);}
      if(wnd->stage_color_rtv)        {wnd->stage_color_rtv->lpVtbl->Release(wnd->stage_color_rtv);}
      if(wnd->stage_color)            {wnd->stage_color->lpVtbl->Release(wnd->stage_color);}
      if(wnd->geo3d_color_srv)        {wnd->geo3d_color_srv->lpVtbl->Release(wnd->geo3d_color_srv);}
      if(wnd->geo3d_color_rtv)        {wnd->geo3d_color_rtv->lpVtbl->Release(wnd->geo3d_color_rtv);}
      if(wnd->geo3d_color)            {wnd->geo3d_color->lpVtbl->Release(wnd->geo3d_color);}
      if(wnd->geo3d_depth_srv)        {wnd->geo3d_depth_srv->lpVtbl->Release(wnd->geo3d_depth_srv);}
      if(wnd->geo3d_depth_dsv)        {wnd->geo3d_depth_dsv->lpVtbl->Release(wnd->geo3d_depth_dsv);}
      if(wnd->geo3d_depth)            {wnd->geo3d_depth->lpVtbl->Release(wnd->geo3d_depth);}
      
      // rjf: resize swapchain & main framebuffer
      wnd->framebuffer_rtv->lpVtbl->Release(wnd->framebuffer_rtv);
      wnd->framebuffer->lpVtbl->Release(wnd->framebuffer);
      // A composition swap chain has no window to take its size from.
      UINT width = wnd->transparent ? (UINT)Max(1, resolution.x) : 0;
      UINT height = wnd->transparent ? (UINT)Max(1, resolution.y) : 0;
      // On failure the buffers keep their old size, and the stage follows them.
      HRESULT resized = wnd->swapchain->lpVtbl->ResizeBuffers(wnd->swapchain, 0, width, height, DXGI_FORMAT_UNKNOWN, 0);
      if(FAILED(resized) && wnd->transparent) { fprintf(stderr, "popup: resizing its swap chain failed (0x%08lx)\n", (unsigned long)resized); }
      wnd->swapchain->lpVtbl->GetBuffer(wnd->swapchain, 0, &IID_ID3D11Texture2D, (void **)(&wnd->framebuffer));
      D3D11_RENDER_TARGET_VIEW_DESC framebuffer_rtv_desc = {0};
      framebuffer_rtv_desc.Format        = DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
      framebuffer_rtv_desc.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;
      r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)wnd->framebuffer, &framebuffer_rtv_desc, &wnd->framebuffer_rtv);
      
      // rjf: create stage color targets
      {
        D3D11_TEXTURE2D_DESC color_desc = zero_struct;
        {
          wnd->framebuffer->lpVtbl->GetDesc(wnd->framebuffer, &color_desc);
          color_desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
          color_desc.BindFlags = D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;
        }
        D3D11_RENDER_TARGET_VIEW_DESC rtv_desc = zero_struct;
        {
          rtv_desc.Format         = color_desc.Format;
          rtv_desc.ViewDimension  = D3D11_RTV_DIMENSION_TEXTURE2D;
        }
        D3D11_SHADER_RESOURCE_VIEW_DESC srv_desc = zero_struct;
        {
          srv_desc.Format                    = DXGI_FORMAT_R16G16B16A16_FLOAT;
          srv_desc.ViewDimension             = D3D11_SRV_DIMENSION_TEXTURE2D;
          srv_desc.Texture2D.MipLevels       = -1;
        }
        r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &color_desc, 0, &wnd->stage_color);
        r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)wnd->stage_color, &rtv_desc, &wnd->stage_color_rtv);
        r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)wnd->stage_color, &srv_desc, &wnd->stage_color_srv);
        r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &color_desc, 0, &wnd->stage_scratch_color);
        r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)wnd->stage_scratch_color, &rtv_desc, &wnd->stage_scratch_color_rtv);
        r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)wnd->stage_scratch_color, &srv_desc, &wnd->stage_scratch_color_srv);
      }
      
      // rjf: create geo3d targets
      {
        D3D11_TEXTURE2D_DESC color_desc = zero_struct;
        {
          wnd->framebuffer->lpVtbl->GetDesc(wnd->framebuffer, &color_desc);
          color_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
          color_desc.BindFlags = D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;
        }
        D3D11_RENDER_TARGET_VIEW_DESC color_rtv_desc = zero_struct;
        {
          color_rtv_desc.Format         = color_desc.Format;
          color_rtv_desc.ViewDimension  = D3D11_RTV_DIMENSION_TEXTURE2D;
        }
        D3D11_SHADER_RESOURCE_VIEW_DESC color_srv_desc = zero_struct;
        {
          color_srv_desc.Format                    = DXGI_FORMAT_R8G8B8A8_UNORM;
          color_srv_desc.ViewDimension             = D3D11_SRV_DIMENSION_TEXTURE2D;
          color_srv_desc.Texture2D.MipLevels       = -1;
        }
        D3D11_TEXTURE2D_DESC depth_desc = zero_struct;
        {
          wnd->framebuffer->lpVtbl->GetDesc(wnd->framebuffer, &depth_desc);
          depth_desc.Format = DXGI_FORMAT_R24G8_TYPELESS;
          depth_desc.BindFlags = D3D11_BIND_DEPTH_STENCIL|D3D11_BIND_SHADER_RESOURCE;
        }
        D3D11_DEPTH_STENCIL_VIEW_DESC depth_dsv_desc = zero_struct;
        {
          depth_dsv_desc.Flags = 0;
          depth_dsv_desc.Format = DXGI_FORMAT_D24_UNORM_S8_UINT;
          depth_dsv_desc.ViewDimension = D3D11_DSV_DIMENSION_TEXTURE2D;
          depth_dsv_desc.Texture2D.MipSlice = 0;
        }
        D3D11_SHADER_RESOURCE_VIEW_DESC depth_srv_desc = zero_struct;
        {
          depth_srv_desc.Format                    = DXGI_FORMAT_R24_UNORM_X8_TYPELESS;
          depth_srv_desc.ViewDimension             = D3D11_SRV_DIMENSION_TEXTURE2D;
          depth_srv_desc.Texture2D.MostDetailedMip = 0;
          depth_srv_desc.Texture2D.MipLevels       = -1;
        }
        r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &color_desc, 0, &wnd->geo3d_color);
        r_d3d11_state->device->lpVtbl->CreateRenderTargetView(r_d3d11_state->device, (ID3D11Resource *)wnd->geo3d_color, &color_rtv_desc, &wnd->geo3d_color_rtv);
        r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)wnd->geo3d_color, &color_srv_desc, &wnd->geo3d_color_srv);
        r_d3d11_state->device->lpVtbl->CreateTexture2D(r_d3d11_state->device, &depth_desc, 0, &wnd->geo3d_depth);
        r_d3d11_state->device->lpVtbl->CreateDepthStencilView(r_d3d11_state->device, (ID3D11Resource *)wnd->geo3d_depth, &depth_dsv_desc, &wnd->geo3d_depth_dsv);
        r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)wnd->geo3d_depth, &depth_srv_desc, &wnd->geo3d_depth_srv);
      }
    }
    
    //- rjf: clear framebuffers
    Vec4F32 clear_color = {0, 0, 0, 0};
    d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, wnd->framebuffer_rtv, clear_color.v);
    d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, wnd->stage_color_rtv, clear_color.v);
    if(resize_done)
    {
      d_ctx->lpVtbl->Flush(d_ctx);
    }
  }
  ProfEnd();
}

r_hook void
r_window_end_frame(WM_Window window, R_Handle window_equip)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    R_D3D11_Window *wnd = r_d3d11_window_from_handle(window_equip);
    ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
    
    ////////////////////////////
    //- rjf: finalize, by writing staging buffer out to window framebuffer
    //
    {
      ID3D11SamplerState *sampler   = r_d3d11_state->samplers[R_Tex2DSampleKind_Nearest];
      R_D3D11_VShadKind vkind       = wnd->transparent ? R_D3D11_VShadKind_FinalizeAlpha : R_D3D11_VShadKind_Finalize;
      R_D3D11_PShadKind pkind       = wnd->transparent ? R_D3D11_PShadKind_FinalizeAlpha : R_D3D11_PShadKind_Finalize;
      ID3D11VertexShader *vshad     = r_d3d11_state->vshads[vkind];
      ID3D11PixelShader *pshad      = r_d3d11_state->pshads[pkind];

      // rjf: setup output merger
      // A popup's stage is already premultiplied: written as is, not blended again.
      d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &wnd->framebuffer_rtv, 0);
      d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
      d_ctx->lpVtbl->OMSetBlendState(d_ctx, wnd->transparent ? r_d3d11_state->no_blend_state : r_d3d11_state->main_blend_state,
                                     0, 0xffffffff);
      
      // rjf: set up rasterizer
      Vec2S32 resolution = wnd->last_resolution;
      D3D11_VIEWPORT viewport = { 0.0f, 0.0f, (F32)resolution.x, (F32)resolution.y, 0.0f, 1.0f };
      d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
      d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->main_rasterizer);
      
      // rjf: setup input assembly
      d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
      d_ctx->lpVtbl->IASetInputLayout(d_ctx, 0);
      
      // rjf: setup shaders
      d_ctx->lpVtbl->VSSetShader(d_ctx, vshad, 0, 0);
      d_ctx->lpVtbl->PSSetShader(d_ctx, pshad, 0, 0);
      d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &wnd->stage_color_srv);
      d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &sampler);
      
      // rjf: setup scissor rect
      {
        D3D11_RECT rect = {0};
        rect.left = 0;
        rect.right = (LONG)wnd->last_resolution.x;
        rect.top = 0;
        rect.bottom = (LONG)wnd->last_resolution.y;
        d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &rect);
      }
      
      // rjf: draw
      d_ctx->lpVtbl->Draw(d_ctx, 4, 0);
    }
    
    ////////////////////////////
    //- rjf: present
    //
    // A popup draws when its owner does, without pacing of its own.
    HRESULT error = wnd->swapchain->lpVtbl->Present(wnd->swapchain, wnd->transparent ? 0 : 1, 0);
    if(FAILED(error))
    {
      char buffer[256] = {0};
      raddbg_snprintf(buffer, sizeof(buffer), "D3D11 present failure (%lx). The process is terminating.", error);
      wm_graphical_message(1, str8_lit("Fatal Error"), str8_cstring(buffer));
      abort_self(1);
    }
    d_ctx->lpVtbl->ClearState(d_ctx);
  }
  ProfEnd();
}

//- rjf: render pass submission

// Draws a Geo3D pass's meshes into the Geo3D colour and depth targets (both
// geo_size pixels, cleared here), then composites the pass's viewport from
// there into the stage (stage_size pixels), or into the pass's surface when it
// has one. Points are pixels on D3D11, except inside a surface, whose scale
// comes from its own size. Groups draw in submission order: alpha blending
// over the depth buffer needs it, and callers submit far to near.
internal void
r_d3d11_geo3d(R_PassParams_Geo3D *params,
              ID3D11RenderTargetView *geo_rtv, ID3D11DepthStencilView *geo_dsv, ID3D11ShaderResourceView *geo_srv, Vec2S32 geo_size,
              ID3D11RenderTargetView *stage_rtv, Vec2S32 stage_size)
{
  ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
  R_D3D11_Tex2D *target = r_d3d11_tex2d_from_handle(params->target);
  B32 to_surface = (target != &r_d3d11_tex2d_nil && target->rtv != 0);
  if(to_surface && params->preserve)
  {
    // surface content is up-to-date; skip the render & keep the texture
    return;
  }

  //- meshes -> geo targets
  {
    Vec4F32 clear_color = {0};
    d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, geo_rtv, clear_color.v);
    d_ctx->lpVtbl->ClearDepthStencilView(d_ctx, geo_dsv, D3D11_CLEAR_DEPTH, 1.f, 0);
    Vec2F32 viewport_dim = dim_2f32(params->viewport);
    D3D11_VIEWPORT viewport = { params->viewport.x0, params->viewport.y0, viewport_dim.x, viewport_dim.y, 0.f, 1.f };
    D3D11_RECT scissor = {0, 0, (LONG)geo_size.x, (LONG)geo_size.y};
    d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
    d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->mesh_rasterizer);
    d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &scissor);
    d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &geo_rtv, geo_dsv);
    d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->plain_depth_stencil, 0);
    d_ctx->lpVtbl->OMSetBlendState(d_ctx, r_d3d11_state->main_blend_state, 0, 0xffffffff);
    d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    d_ctx->lpVtbl->IASetInputLayout(d_ctx, r_d3d11_state->ilays[R_D3D11_VShadKind_Mesh]);
    d_ctx->lpVtbl->VSSetShader(d_ctx, r_d3d11_state->vshads[R_D3D11_VShadKind_Mesh], 0, 0);
    d_ctx->lpVtbl->PSSetShader(d_ctx, r_d3d11_state->pshads[R_D3D11_PShadKind_Mesh], 0, 0);

    R_CoreMeshUniforms uniforms = {0};
    uniforms.view_projection = mul_4x4f32(params->projection, params->view);
    {
      D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
      d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)r_d3d11_state->core_mesh_cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
      MemoryCopy((U8 *)sub_rsrc.pData, &uniforms, sizeof(uniforms));
      d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)r_d3d11_state->core_mesh_cbuffer, 0);
    }
    d_ctx->lpVtbl->VSSetConstantBuffers(d_ctx, 0, 1, &r_d3d11_state->core_mesh_cbuffer);
    d_ctx->lpVtbl->PSSetConstantBuffers(d_ctx, 1, 1, &r_d3d11_state->core_mesh_group_cbuffer);

    for(R_BatchGroup3DMapNode *n = params->mesh_batches.insert_first; n != 0; n = n->insert_next)
    {
      R_BatchGroup3DParams *group_params = &n->params;
      R_D3D11_Buffer *mesh_vertices = r_d3d11_buffer_from_handle(group_params->mesh_vertices);
      R_D3D11_Buffer *mesh_indices = r_d3d11_buffer_from_handle(group_params->mesh_indices);
      if(group_params->mesh_geo_topology != R_GeoTopologyKind_Triangles ||
         mesh_vertices == &r_d3d11_buffer_nil || mesh_vertices->buffer == 0 ||
         mesh_indices == &r_d3d11_buffer_nil || mesh_indices->buffer == 0 ||
         n->batches.byte_count == 0 || n->batches.bytes_per_inst == 0)
      {
        continue;
      }

      // instances
      U64 inst_count = n->batches.byte_count / n->batches.bytes_per_inst;
      ID3D11Buffer *inst_buffer = r_d3d11_instance_buffer_from_size(n->batches.byte_count);
      {
        D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
        d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)inst_buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
        U8 *dst_ptr = (U8 *)sub_rsrc.pData;
        for(R_BatchNode *batch_n = n->batches.first; batch_n != 0; batch_n = batch_n->next)
        {
          MemoryCopy(dst_ptr, batch_n->v.v, batch_n->v.byte_count);
          dst_ptr += batch_n->v.byte_count;
        }
        d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)inst_buffer, 0);
      }

      // albedo (the backup texture when absent; the shader doesn't sample it then)
      R_D3D11_Tex2D *albedo = r_d3d11_tex2d_from_handle(group_params->albedo_tex);
      B32 has_albedo = (albedo != &r_d3d11_tex2d_nil && albedo->view != 0);
      if(!has_albedo)
      {
        albedo = r_d3d11_tex2d_from_handle(r_d3d11_state->backup_texture);
      }
      R_CoreMeshGroupUniforms group_uniforms = {0};
      group_uniforms.has_albedo = (F32)!!has_albedo;
      group_uniforms.albedo_sample_is_surface = (F32)!!group_params->albedo_tex_sample_is_surface;
      {
        D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
        d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)r_d3d11_state->core_mesh_group_cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
        MemoryCopy((U8 *)sub_rsrc.pData, &group_uniforms, sizeof(group_uniforms));
        d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)r_d3d11_state->core_mesh_group_cbuffer, 0);
      }
      d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &albedo->view);
      d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &r_d3d11_state->samplers[group_params->albedo_tex_sample_kind]);

      ID3D11Buffer *vertex_buffers[] = {mesh_vertices->buffer, inst_buffer};
      U32 strides[] = {(U32)R_CORE_MESH_VERTEX_STRIDE, (U32)n->batches.bytes_per_inst};
      U32 offsets[] = {0, 0};
      d_ctx->lpVtbl->IASetVertexBuffers(d_ctx, 0, 2, vertex_buffers, strides, offsets);
      d_ctx->lpVtbl->IASetIndexBuffer(d_ctx, mesh_indices->buffer, DXGI_FORMAT_R32_UINT, 0);
      d_ctx->lpVtbl->DrawIndexedInstanced(d_ctx, (UINT)(mesh_indices->size/sizeof(U32)), (UINT)inst_count, 0, 0, 0);
    }
    ID3D11Buffer *null_buffers[2] = {0};
    U32 zeros[2] = {0};
    d_ctx->lpVtbl->IASetVertexBuffers(d_ctx, 0, 2, null_buffers, zeros, zeros);
  }

  //- geo color -> stage or surface
  {
    ID3D11RenderTargetView *dst_rtv = stage_rtv;
    Vec2S32 attachment_size = stage_size;
    Vec2F32 target_origin = v2f32(0, 0);
    F32 target_scale = 1.f;
    if(to_surface)
    {
      dst_rtv = target->rtv;
      attachment_size = target->size;
      target_origin = params->target_rect.p0;
      Vec2F32 target_rect_dim = dim_2f32(params->target_rect);
      if(target_rect_dim.x > 0)
      {
        target_scale = (F32)target->size.x/target_rect_dim.x;
      }
    }

    // clip, in the target's pixels; none means the whole target
    D3D11_RECT scissor = {0, 0, (LONG)attachment_size.x, (LONG)attachment_size.y};
    Rng2F32 clip = params->clip;
    if(clip.x0 != 0 || clip.y0 != 0 || clip.x1 != 0 || clip.y1 != 0)
    {
      clip = shift_2f32(clip, v2f32(-target_origin.x, -target_origin.y));
      scissor.left   = (LONG)Clamp(0.f, clip.x0*target_scale, (F32)attachment_size.x);
      scissor.top    = (LONG)Clamp(0.f, clip.y0*target_scale, (F32)attachment_size.y);
      scissor.right  = (LONG)Clamp(0.f, clip.x1*target_scale, (F32)attachment_size.x);
      scissor.bottom = (LONG)Clamp(0.f, clip.y1*target_scale, (F32)attachment_size.y);
      if(scissor.right <= scissor.left || scissor.bottom <= scissor.top)
      {
        return;
      }
    }

    R_CoreCompositeUniforms uniforms = r_core_composite_uniforms(params->viewport, target_origin, target_scale, attachment_size, 1.f, geo_size, 0);
    {
      D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
      d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)r_d3d11_state->core_composite_cbuffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
      MemoryCopy((U8 *)sub_rsrc.pData, &uniforms, sizeof(uniforms));
      d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)r_d3d11_state->core_composite_cbuffer, 0);
    }

    D3D11_VIEWPORT viewport = { 0.0f, 0.0f, (F32)attachment_size.x, (F32)attachment_size.y, 0.0f, 1.0f };
    d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &dst_rtv, 0);
    d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
    d_ctx->lpVtbl->OMSetBlendState(d_ctx, to_surface ? r_d3d11_state->surface_blend_state : r_d3d11_state->main_blend_state, 0, 0xffffffff);
    d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
    d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->main_rasterizer);
    d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &scissor);
    d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    d_ctx->lpVtbl->IASetInputLayout(d_ctx, 0);
    d_ctx->lpVtbl->VSSetShader(d_ctx, r_d3d11_state->vshads[R_D3D11_VShadKind_Geo3DComposite], 0, 0);
    d_ctx->lpVtbl->VSSetConstantBuffers(d_ctx, 0, 1, &r_d3d11_state->core_composite_cbuffer);
    d_ctx->lpVtbl->PSSetShader(d_ctx, r_d3d11_state->pshads[R_D3D11_PShadKind_Geo3DComposite], 0, 0);
    d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &geo_srv);
    d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &r_d3d11_state->samplers[R_Tex2DSampleKind_Linear]);
    d_ctx->lpVtbl->Draw(d_ctx, 4, 0);
    ID3D11ShaderResourceView *null_srv = 0;
    d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &null_srv);
  }
}

// Blurs params->rect of the stage in place, through scratch: the horizontal
// pass writes scratch, the vertical pass writes back to the stage, each with
// its own constant buffer contents. The horizontal pass widens its rect to
// cover the vertical pass's input and isn't clipped; only the vertical pass
// is clipped and masked to the rounded rect. Both targets are resolution
// pixels; params are in the same pixels.
internal void
r_d3d11_blur(R_PassParams_Blur *params, Vec2S32 resolution,
             ID3D11RenderTargetView *stage_rtv, ID3D11ShaderResourceView *stage_srv,
             ID3D11RenderTargetView *scratch_rtv, ID3D11ShaderResourceView *scratch_srv)
{
  ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
  ID3D11SamplerState *sampler   = r_d3d11_state->samplers[R_Tex2DSampleKind_Linear];
  ID3D11VertexShader *vshad     = r_d3d11_state->vshads[R_D3D11_VShadKind_Blur];
  ID3D11PixelShader *pshad      = r_d3d11_state->pshads[R_D3D11_PShadKind_Blur];
  ID3D11Buffer *uniforms_buffer = r_d3d11_state->core_blur_cbuffer;
  
  //- clip; a clip with nothing on the target blurs nothing
  D3D11_RECT full = {0, 0, (LONG)resolution.x, (LONG)resolution.y};
  D3D11_RECT clip_rect = full;
  Rng2F32 clip = params->clip;
  if(clip.x0 != 0 || clip.y0 != 0 || clip.x1 != 0 || clip.y1 != 0)
  {
    clip_rect.left   = (LONG)Clamp(0.f, clip.x0, (F32)resolution.x);
    clip_rect.top    = (LONG)Clamp(0.f, clip.y0, (F32)resolution.y);
    clip_rect.right  = (LONG)Clamp(0.f, clip.x1, (F32)resolution.x);
    clip_rect.bottom = (LONG)Clamp(0.f, clip.y1, (F32)resolution.y);
    if(clip_rect.right <= clip_rect.left || clip_rect.bottom <= clip_rect.top)
    {
      return;
    }
  }
  
  //- pipeline state shared by both passes
  d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
  d_ctx->lpVtbl->OMSetBlendState(d_ctx, r_d3d11_state->no_blend_state, 0, 0xffffffff);
  D3D11_VIEWPORT viewport = { 0.0f, 0.0f, (F32)resolution.x, (F32)resolution.y, 0.0f, 1.0f };
  d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
  d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->main_rasterizer);
  d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
  d_ctx->lpVtbl->IASetInputLayout(d_ctx, 0);
  d_ctx->lpVtbl->VSSetShader(d_ctx, vshad, 0, 0);
  d_ctx->lpVtbl->VSSetConstantBuffers(d_ctx, 0, 1, &uniforms_buffer);
  d_ctx->lpVtbl->PSSetShader(d_ctx, pshad, 0, 0);
  d_ctx->lpVtbl->PSSetConstantBuffers(d_ctx, 0, 1, &uniforms_buffer);
  d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &sampler);
  
  // Coordinates here are the targets' pixels, so the kernel is too.
  Vec2F32 viewport_dim = v2f32((F32)resolution.x, (F32)resolution.y);
  R_CoreBlurUniforms uniforms = r_core_blur_uniforms(params, viewport_dim, params->blur_size, 0);
  ID3D11ShaderResourceView *null_srv = 0;
  for(Axis2 axis = Axis2_X; axis <= Axis2_Y; axis = (Axis2)(axis + 1))
  {
    r_core_blur_pass(&uniforms, params, axis, viewport_dim, resolution);
    D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
    d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)uniforms_buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
    MemoryCopy((U8 *)sub_rsrc.pData, &uniforms, sizeof(uniforms));
    d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)uniforms_buffer, 0);
    D3D11_RECT *scissor = (axis == Axis2_X ? &full : &clip_rect);
    d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, scissor);
    d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, axis == Axis2_X ? &scratch_rtv : &stage_rtv, 0);
    d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, axis == Axis2_X ? &stage_srv : &scratch_srv);
    d_ctx->lpVtbl->Draw(d_ctx, 4, 0);
    d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &null_srv);
  }
}

// A scratch target the size of a surface, for a blur of it: kept by size, so a
// surface blurred every frame allocates once. Matching by size alone is enough
// as every render target is RGBA16F (r_tex2d_alloc_render_target).
// Returns the slot, or -1 when the device can't make one.
internal S64
r_d3d11_blur_scratch_from_target(R_D3D11_Tex2D *target)
{
  R_D3D11_State *s = r_d3d11_state;
  B32 hit = 0;
  U64 idx = r_core_blur_scratch_slot(s->blur_scratch_size, s->blur_scratch_used, &s->blur_scratch_clock, target->size, &hit);
  if(hit && s->blur_scratch_rtv[idx] != 0 && s->blur_scratch_srv[idx] != 0)
  {
    return (S64)idx;
  }
  if(s->blur_scratch_srv[idx] != 0) { s->blur_scratch_srv[idx]->lpVtbl->Release(s->blur_scratch_srv[idx]); }
  if(s->blur_scratch_rtv[idx] != 0) { s->blur_scratch_rtv[idx]->lpVtbl->Release(s->blur_scratch_rtv[idx]); }
  if(s->blur_scratch[idx] != 0) { s->blur_scratch[idx]->lpVtbl->Release(s->blur_scratch[idx]); }
  s->blur_scratch[idx] = 0;
  s->blur_scratch_rtv[idx] = 0;
  s->blur_scratch_srv[idx] = 0;
  D3D11_TEXTURE2D_DESC desc = {0};
  target->texture->lpVtbl->GetDesc(target->texture, &desc);
  desc.BindFlags = D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;
  desc.MiscFlags = 0;
  s->device->lpVtbl->CreateTexture2D(s->device, &desc, 0, &s->blur_scratch[idx]);
  if(s->blur_scratch[idx] != 0)
  {
    s->device->lpVtbl->CreateRenderTargetView(s->device, (ID3D11Resource *)s->blur_scratch[idx], 0, &s->blur_scratch_rtv[idx]);
    s->device->lpVtbl->CreateShaderResourceView(s->device, (ID3D11Resource *)s->blur_scratch[idx], 0, &s->blur_scratch_srv[idx]);
  }
  return (s->blur_scratch_rtv[idx] != 0 && s->blur_scratch_srv[idx] != 0) ? (S64)idx : -1;
}

// A blur pass: of its surface target in place, through a scratch target the
// size of the surface, so it sees only the surface's contents, clamped at its
// edge; else of the stage.
internal void
r_d3d11_blur_pass(R_PassParams_Blur *params, Vec2S32 resolution,
                  ID3D11RenderTargetView *stage_rtv, ID3D11ShaderResourceView *stage_srv,
                  ID3D11RenderTargetView *scratch_rtv, ID3D11ShaderResourceView *scratch_srv)
{
  if(r_handle_match(params->target, r_handle_zero()))
  {
    if(scratch_rtv != 0 && scratch_srv != 0)
    {
      r_d3d11_blur(params, resolution, stage_rtv, stage_srv, scratch_rtv, scratch_srv);
    }
    return;
  }
  R_D3D11_Tex2D *target = r_d3d11_tex2d_from_handle(params->target);
  if(params->preserve || target == &r_d3d11_tex2d_nil || target->rtv == 0 || target->view == 0 || target->texture == 0)
  {
    return;
  }
  S64 scratch = r_d3d11_blur_scratch_from_target(target);
  if(scratch < 0)
  {
    return;
  }
  // r_d3d11_blur works in its targets' pixels.
  F32 scale = 1.f;
  R_PassParams_Blur px = r_core_blur_params_in_surface(params, target->size, &scale);
  px.rect = r2f32p(px.rect.x0*scale, px.rect.y0*scale, px.rect.x1*scale, px.rect.y1*scale);
  px.clip = r2f32p(px.clip.x0*scale, px.clip.y0*scale, px.clip.x1*scale, px.clip.y1*scale);
  px.blur_size *= scale;
  for EachElement(idx, px.corner_radii) { px.corner_radii[idx] *= scale; }
  r_d3d11_blur(&px, target->size, target->rtv, target->view,
               r_d3d11_state->blur_scratch_rtv[scratch], r_d3d11_state->blur_scratch_srv[scratch]);
}

//- render passes shared by window submission and readback, so the
// diagnostics read back what windows draw

// Draws a UI pass into its surface target, or else into the stage. A surface
// target's first pass in a submission clears it; touched remembers which.
// `coverage`: the stage keeps premultiplied coverage in alpha, as a surface
// does (a popup's stage, which starts transparent).
internal void
r_d3d11_ui_pass(R_PassParams_UI *params, ID3D11RenderTargetView *stage_rtv, Vec2S32 stage_resolution,
                R_D3D11_TouchedTargets *touched, B32 coverage)
{
  ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
  //- rjf: unpack params
  R_BatchGroup2DList *rect_batch_groups = &params->rects;

  //- rjf: unpack optional render target; surface passes draw into their own
  // texture (cleared to transparent), in coordinates relative to target_rect
  R_D3D11_Tex2D *target = r_d3d11_tex2d_from_handle(params->target);
  B32 to_surface = (target != &r_d3d11_tex2d_nil && target->rtv != 0);
  if(to_surface && params->preserve)
  {
    // surface content is up-to-date; skip the render & keep the texture
    return;
  }
  Vec2S32 resolution = stage_resolution;
  Vec2F32 pass_viewport_dim = v2f32((F32)resolution.x, (F32)resolution.y);
  Vec2S32 pass_attachment_size = resolution;
  Vec2F32 target_origin = v2f32(0, 0);
  F32 pass_scale = 1.f;
  if(to_surface)
  {
    pass_viewport_dim = dim_2f32(params->target_rect);
    pass_attachment_size = target->size;
    target_origin = params->target_rect.p0;
    // surfaces may be allocated at any resolution (e.g. reduced-res
    // previews); derive the point->pixel scale from the target itself
    if(pass_viewport_dim.x > 0)
    {
      pass_scale = (F32)target->size.x/pass_viewport_dim.x;
    }
  }
  B32 target_first_touch = 0;
  if(to_surface)
  {
    target_first_touch = 1;
    for(U64 idx = 0; idx < touched->count; idx += 1)
    {
      if(touched->v[idx] == target->rtv)
      {
        target_first_touch = 0;
        break;
      }
    }
    if(target_first_touch && touched->count < ArrayCount(touched->v))
    {
      touched->v[touched->count] = target->rtv;
      touched->count += 1;
    }
    if(target_first_touch)
    {
      Vec4F32 clear_color = {0};
      d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, target->rtv, clear_color.v);
    }
  }

  //- rjf: set up rasterizer
  D3D11_VIEWPORT viewport = { 0.0f, 0.0f, (F32)pass_attachment_size.x, (F32)pass_attachment_size.y, 0.0f, 1.0f };
  d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
  d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->main_rasterizer);
  
  //- rjf: draw each batch group
  for(R_BatchGroup2DNode *group_n = rect_batch_groups->first; group_n != 0; group_n = group_n->next)
  {
    R_BatchList *batches = &group_n->batches;
    R_BatchGroup2DParams *group_params = &group_n->params;
    if(batches->byte_count == 0 || batches->bytes_per_inst == 0)
    {
      continue;
    }
    
    // rjf: unpack pipeline info
    ID3D11SamplerState *sampler   = r_d3d11_state->samplers[group_params->tex_sample_kind];
    ID3D11VertexShader *vshad     = r_d3d11_state->vshads[R_D3D11_VShadKind_Rect];
    ID3D11InputLayout *ilay       = r_d3d11_state->ilays[R_D3D11_VShadKind_Rect];
    ID3D11PixelShader *pshad      = r_d3d11_state->pshads[R_D3D11_PShadKind_Rect];
    ID3D11Buffer *uniforms_buffer = r_d3d11_state->core_rect_cbuffer;
    
    // rjf: get & fill buffer
    ID3D11Buffer *buffer = r_d3d11_instance_buffer_from_size(batches->byte_count);
    {
      D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
      d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
      U8 *dst_ptr = (U8 *)sub_rsrc.pData;
      U64 off = 0;
      for(R_BatchNode *batch_n = batches->first; batch_n != 0; batch_n = batch_n->next)
      {
        MemoryCopy(dst_ptr+off, batch_n->v.v, batch_n->v.byte_count);
        off += batch_n->v.byte_count;
      }
      d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)buffer, 0);
    }
    
    // rjf: get texture
    R_Handle texture_handle = group_params->tex;
    if(r_handle_match(texture_handle, r_handle_zero()))
    {
      texture_handle = r_d3d11_state->backup_texture;
    }
    R_D3D11_Tex2D *texture = r_d3d11_tex2d_from_handle(texture_handle);
    
    // rjf: upload uniforms
    {
      Mat3x3F32 group_xform = group_params->xform;
      if(to_surface)
      {
        group_xform = mul_3x3f32(make_translate_3x3f32(v2f32(-target_origin.x, -target_origin.y)), group_xform);
      }
      R_CoreRectUniforms uniforms = r_core_rect_uniforms(pass_viewport_dim, group_params, group_xform, texture->format, texture->size, 0);
      D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
      d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)uniforms_buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
      MemoryCopy((U8 *)sub_rsrc.pData, &uniforms, sizeof(uniforms));
      d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)uniforms_buffer, 0);
    }

    // rjf: setup output merger
    d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, to_surface ? &target->rtv : &stage_rtv, 0);
    d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
    d_ctx->lpVtbl->OMSetBlendState(d_ctx, (to_surface || coverage) ? r_d3d11_state->surface_blend_state : r_d3d11_state->main_blend_state,
                                   0, 0xffffffff);

    // rjf: setup input assembly
    U32 stride = batches->bytes_per_inst;
    U32 offset = 0;
    d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    d_ctx->lpVtbl->IASetInputLayout(d_ctx, ilay);
    d_ctx->lpVtbl->IASetVertexBuffers(d_ctx, 0, 1, &buffer, &stride, &offset);
    
    // rjf: setup shaders
    d_ctx->lpVtbl->VSSetShader(d_ctx, vshad, 0, 0);
    d_ctx->lpVtbl->VSSetConstantBuffers(d_ctx, 0, 1, &uniforms_buffer);
    d_ctx->lpVtbl->PSSetShader(d_ctx, pshad, 0, 0);
    d_ctx->lpVtbl->PSSetConstantBuffers(d_ctx, 0, 1, &uniforms_buffer);
    d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &texture->view);
    d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &sampler);
    
    // rjf: setup scissor rect
    {
      Rng2F32 clip = group_params->clip;
      D3D11_RECT rect = {0};
      {
        if(clip.x0 == 0 && clip.y0 == 0 && clip.x1 == 0 && clip.y1 == 0)
        {
          rect.left = 0;
          rect.right = (LONG)pass_attachment_size.x;
          rect.top = 0;
          rect.bottom = (LONG)pass_attachment_size.y;
        }
        else if(clip.x0 > clip.x1 || clip.y0 > clip.y1)
        {
          rect.left = 0;
          rect.right = 0;
          rect.top = 0;
          rect.bottom = 0;
        }
        else
        {
          if(to_surface)
          {
            clip = shift_2f32(clip, v2f32(-target_origin.x, -target_origin.y));
          }
          rect.left = (LONG)(clip.x0*pass_scale);
          rect.right = (LONG)(clip.x1*pass_scale);
          rect.top = (LONG)(clip.y0*pass_scale);
          rect.bottom = (LONG)(clip.y1*pass_scale);
          if(rect.left < 0)                              { rect.left = 0; }
          if(rect.top < 0)                               { rect.top = 0; }
          if(rect.right > (LONG)pass_attachment_size.x)  { rect.right = (LONG)pass_attachment_size.x; }
          if(rect.bottom > (LONG)pass_attachment_size.y) { rect.bottom = (LONG)pass_attachment_size.y; }
          if(rect.right < rect.left)                     { rect.right = rect.left; }
          if(rect.bottom < rect.top)                     { rect.bottom = rect.top; }
        }
      }
      d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &rect);
    }
    
    // rjf: draw
    d_ctx->lpVtbl->DrawInstanced(d_ctx, 4, batches->byte_count / batches->bytes_per_inst, 0, 0);
  }
}

// Runs one effect: a fullscreen triangle from params->source into params->target.
internal void
r_d3d11_effect_pass(R_PassParams_Effect *params)
{
  ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
  R_D3D11_Effect *effect = (R_D3D11_Effect *)params->effect.u64[0];
  R_D3D11_Tex2D *source = r_d3d11_tex2d_from_handle(params->source);
  R_D3D11_Tex2D *target = r_d3d11_tex2d_from_handle(params->target);
  if(effect != 0 && effect->vshad != 0 && effect->pshad != 0 &&
     source != &r_d3d11_tex2d_nil && source->view != 0 &&
     target != &r_d3d11_tex2d_nil && target->rtv != 0)
  {
    // rjf: lazily create the effect uniforms buffer
    if(r_d3d11_state->effect_uniforms_buffer == 0)
    {
      D3D11_BUFFER_DESC desc = {0};
      desc.ByteWidth = sizeof(R_D3D11_EffectUniforms);
      desc.Usage = D3D11_USAGE_DYNAMIC;
      desc.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
      desc.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
      r_d3d11_state->device->lpVtbl->CreateBuffer(r_d3d11_state->device, &desc, 0, &r_d3d11_state->effect_uniforms_buffer);
    }
    if(r_d3d11_state->effect_uniforms_buffer != 0)
    {
      // rjf: upload uniforms
      {
        R_D3D11_EffectUniforms uniforms = {0};
        uniforms.source_size_px = v2f32((F32)Max(source->size.x, 1), (F32)Max(source->size.y, 1));
        uniforms.output_size_px = v2f32((F32)Max(target->size.x, 1), (F32)Max(target->size.y, 1));
        uniforms.params0 = params->params[0];
        uniforms.params1 = params->params[1];
        D3D11_MAPPED_SUBRESOURCE sub_rsrc = {0};
        d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)r_d3d11_state->effect_uniforms_buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &sub_rsrc);
        MemoryCopy((U8 *)sub_rsrc.pData, &uniforms, sizeof(uniforms));
        d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)r_d3d11_state->effect_uniforms_buffer, 0);
      }

      // rjf: draw the fullscreen triangle into the target
      Vec4F32 clear_color = {0};
      d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, target->rtv, clear_color.v);
      d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &target->rtv, 0);
      d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
      d_ctx->lpVtbl->OMSetBlendState(d_ctx, r_d3d11_state->no_blend_state, 0, 0xffffffff);
      D3D11_VIEWPORT viewport = { 0.0f, 0.0f, (F32)Max(target->size.x, 1), (F32)Max(target->size.y, 1), 0.0f, 1.0f };
      d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
      d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->effect_rasterizer);
      D3D11_RECT scissor = {0, 0, (LONG)Max(target->size.x, 1), (LONG)Max(target->size.y, 1)};
      d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &scissor);
      d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
      d_ctx->lpVtbl->IASetInputLayout(d_ctx, 0);
      d_ctx->lpVtbl->VSSetShader(d_ctx, effect->vshad, 0, 0);
      d_ctx->lpVtbl->PSSetShader(d_ctx, effect->pshad, 0, 0);
      d_ctx->lpVtbl->PSSetConstantBuffers(d_ctx, 0, 1, &r_d3d11_state->effect_uniforms_buffer);
      d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &source->view);
      d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &r_d3d11_state->samplers[R_Tex2DSampleKind_Linear]);
      d_ctx->lpVtbl->Draw(d_ctx, 3, 0);
      ID3D11ShaderResourceView *null_srv = 0;
      d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &null_srv);
    }
  }
}

r_hook void
r_window_submit(WM_Window window, R_Handle window_equip, R_PassList *passes)
{
  ProfBeginFunction();
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    ////////////////////////////
    //- rjf: unpack arguments
    //
    R_D3D11_Window *wnd = r_d3d11_window_from_handle(window_equip);
    ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;

    // NOTE: a surface target's first pass this submit clears it; later passes
    // (e.g. a parent surface resuming after a nested child's bracket) load
    R_D3D11_TouchedTargets touched = {0};

    ////////////////////////////
    //- rjf: do passes
    //
    for(R_PassNode *pass_n = passes->first; pass_n != 0; pass_n = pass_n->next)
    {
      R_Pass *pass = &pass_n->v;
      switch(pass->kind)
      {
        default:{}break;
        
        ////////////////////////
        //- rjf: ui rendering pass
        //
        case R_PassKind_UI:
        {
          r_d3d11_ui_pass(pass->params_ui, wnd->stage_color_rtv, wnd->last_resolution, &touched, wnd->transparent);
        }break;
        
        ////////////////////////
        //- rjf: effect pass (fullscreen texture->texture link of an effect chain)
        //
        case R_PassKind_Effect:
        {
          r_d3d11_effect_pass(pass->params_effect);
        }break;

        ////////////////////////
        //- rjf: blur rendering pass
        //
        case R_PassKind_Blur:
        {
          r_d3d11_blur_pass(pass->params_blur, wnd->last_resolution,
                            wnd->stage_color_rtv, wnd->stage_color_srv,
                            wnd->stage_scratch_color_rtv, wnd->stage_scratch_color_srv);
        }break;
        
        
        ////////////////////////
        //- rjf: 3d geometry rendering pass
        //
        case R_PassKind_Geo3D:
        {
          r_d3d11_geo3d(pass->params_geo3d, wnd->geo3d_color_rtv, wnd->geo3d_depth_dsv, wnd->geo3d_color_srv,
                        wnd->last_resolution, wnd->stage_color_rtv, wnd->last_resolution);
        }break;
      }
    }
  }
  ProfEnd();
}

r_hook R_Readback
r_pass_list_readback(Arena *arena, Vec2S32 size, R_PassList *passes)
{
  R_Readback result = {0};
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    size.x = Max(size.x, 1);
    size.y = Max(size.y, 1);
    ID3D11Device1 *device = r_d3d11_state->device;
    ID3D11DeviceContext1 *d_ctx = r_d3d11_state->device_ctx;
    if(device != 0 && d_ctx != 0)
    {
      ID3D11Texture2D *stage_color = 0;
      ID3D11RenderTargetView *stage_color_rtv = 0;
      ID3D11ShaderResourceView *stage_color_srv = 0;
      ID3D11Texture2D *final_color = 0;
      ID3D11RenderTargetView *final_color_rtv = 0;
      ID3D11Texture2D *readback_texture = 0;
      ID3D11Texture2D *scratch_color = 0;
      ID3D11RenderTargetView *scratch_color_rtv = 0;
      ID3D11ShaderResourceView *scratch_color_srv = 0;
      ID3D11Texture2D *geo_color = 0;
      ID3D11RenderTargetView *geo_color_rtv = 0;
      ID3D11ShaderResourceView *geo_color_srv = 0;
      ID3D11Texture2D *geo_depth = 0;
      ID3D11DepthStencilView *geo_depth_dsv = 0;

      D3D11_TEXTURE2D_DESC stage_desc = {0};
      stage_desc.Width = (UINT)size.x;
      stage_desc.Height = (UINT)size.y;
      stage_desc.MipLevels = 1;
      stage_desc.ArraySize = 1;
      stage_desc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
      stage_desc.SampleDesc.Count = 1;
      stage_desc.Usage = D3D11_USAGE_DEFAULT;
      stage_desc.BindFlags = D3D11_BIND_RENDER_TARGET|D3D11_BIND_SHADER_RESOURCE;

      D3D11_RENDER_TARGET_VIEW_DESC stage_rtv_desc = {0};
      stage_rtv_desc.Format = stage_desc.Format;
      stage_rtv_desc.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;

      D3D11_SHADER_RESOURCE_VIEW_DESC stage_srv_desc = {0};
      stage_srv_desc.Format = stage_desc.Format;
      stage_srv_desc.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D;
      stage_srv_desc.Texture2D.MipLevels = 1;

      D3D11_TEXTURE2D_DESC final_desc = {0};
      final_desc.Width = (UINT)size.x;
      final_desc.Height = (UINT)size.y;
      final_desc.MipLevels = 1;
      final_desc.ArraySize = 1;
      final_desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
      final_desc.SampleDesc.Count = 1;
      final_desc.Usage = D3D11_USAGE_DEFAULT;
      final_desc.BindFlags = D3D11_BIND_RENDER_TARGET;

      D3D11_RENDER_TARGET_VIEW_DESC final_rtv_desc = {0};
      final_rtv_desc.Format = final_desc.Format;
      final_rtv_desc.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2D;

      D3D11_TEXTURE2D_DESC readback_desc = final_desc;
      readback_desc.Usage = D3D11_USAGE_STAGING;
      readback_desc.BindFlags = 0;
      readback_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;

      device->lpVtbl->CreateTexture2D(device, &stage_desc, 0, &stage_color);
      if(stage_color != 0)
      {
        device->lpVtbl->CreateRenderTargetView(device, (ID3D11Resource *)stage_color, &stage_rtv_desc, &stage_color_rtv);
        device->lpVtbl->CreateShaderResourceView(device, (ID3D11Resource *)stage_color, &stage_srv_desc, &stage_color_srv);
      }
      device->lpVtbl->CreateTexture2D(device, &final_desc, 0, &final_color);
      if(final_color != 0)
      {
        device->lpVtbl->CreateRenderTargetView(device, (ID3D11Resource *)final_color, &final_rtv_desc, &final_color_rtv);
      }
      device->lpVtbl->CreateTexture2D(device, &readback_desc, 0, &readback_texture);

      if(stage_color != 0 && stage_color_rtv != 0 && stage_color_srv != 0 &&
         final_color != 0 && final_color_rtv != 0 && readback_texture != 0)
      {
        Vec4F32 clear_color = v4f32(0.06f, 0.06f, 0.065f, 1.f);
        d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, stage_color_rtv, clear_color.v);
        R_D3D11_TouchedTargets touched = {0};

        for(R_PassNode *pass_n = passes->first; pass_n != 0; pass_n = pass_n->next)
        {
          R_Pass *pass = &pass_n->v;
          if(pass->kind == R_PassKind_Blur && pass->params_blur != 0)
          {
            // Blur the stage (or a surface) in place, as window submission
            // does, through a scratch target made the first time a blur needs one.
            if(scratch_color == 0)
            {
              device->lpVtbl->CreateTexture2D(device, &stage_desc, 0, &scratch_color);
              if(scratch_color != 0)
              {
                device->lpVtbl->CreateRenderTargetView(device, (ID3D11Resource *)scratch_color, &stage_rtv_desc, &scratch_color_rtv);
                device->lpVtbl->CreateShaderResourceView(device, (ID3D11Resource *)scratch_color, &stage_srv_desc, &scratch_color_srv);
              }
            }
            r_d3d11_blur_pass(pass->params_blur, size, stage_color_rtv, stage_color_srv, scratch_color_rtv, scratch_color_srv);
            continue;
          }
          if(pass->kind == R_PassKind_Geo3D && pass->params_geo3d != 0)
          {
            // Draw and composite as window submission does, through Geo3D
            // targets made the first time a pass needs them.
            if(geo_color == 0)
            {
              D3D11_TEXTURE2D_DESC geo_color_desc = stage_desc;
              geo_color_desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
              D3D11_TEXTURE2D_DESC geo_depth_desc = stage_desc;
              geo_depth_desc.Format = DXGI_FORMAT_D24_UNORM_S8_UINT;
              geo_depth_desc.BindFlags = D3D11_BIND_DEPTH_STENCIL;
              device->lpVtbl->CreateTexture2D(device, &geo_color_desc, 0, &geo_color);
              device->lpVtbl->CreateTexture2D(device, &geo_depth_desc, 0, &geo_depth);
              if(geo_color != 0)
              {
                device->lpVtbl->CreateRenderTargetView(device, (ID3D11Resource *)geo_color, 0, &geo_color_rtv);
                device->lpVtbl->CreateShaderResourceView(device, (ID3D11Resource *)geo_color, 0, &geo_color_srv);
              }
              if(geo_depth != 0)
              {
                device->lpVtbl->CreateDepthStencilView(device, (ID3D11Resource *)geo_depth, 0, &geo_depth_dsv);
              }
            }
            if(geo_color_rtv != 0 && geo_color_srv != 0 && geo_depth_dsv != 0)
            {
              r_d3d11_geo3d(pass->params_geo3d, geo_color_rtv, geo_depth_dsv, geo_color_srv, size, stage_color_rtv, size);
            }
            continue;
          }
          if(pass->kind == R_PassKind_UI && pass->params_ui != 0)
          {
            r_d3d11_ui_pass(pass->params_ui, stage_color_rtv, size, &touched, 0);
            continue;
          }
          if(pass->kind == R_PassKind_Effect && pass->params_effect != 0)
          {
            r_d3d11_effect_pass(pass->params_effect);
            continue;
          }
        }

        {
          ID3D11SamplerState *sampler   = r_d3d11_state->samplers[R_Tex2DSampleKind_Nearest];
          ID3D11VertexShader *vshad     = r_d3d11_state->vshads[R_D3D11_VShadKind_Finalize];
          ID3D11PixelShader *pshad      = r_d3d11_state->pshads[R_D3D11_PShadKind_Finalize];

          d_ctx->lpVtbl->ClearRenderTargetView(d_ctx, final_color_rtv, clear_color.v);
          d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &final_color_rtv, 0);
          d_ctx->lpVtbl->OMSetDepthStencilState(d_ctx, r_d3d11_state->noop_depth_stencil, 0);
          d_ctx->lpVtbl->OMSetBlendState(d_ctx, r_d3d11_state->main_blend_state, 0, 0xffffffff);

          D3D11_VIEWPORT viewport = {0.0f, 0.0f, (F32)size.x, (F32)size.y, 0.0f, 1.0f};
          d_ctx->lpVtbl->RSSetViewports(d_ctx, 1, &viewport);
          d_ctx->lpVtbl->RSSetState(d_ctx, (ID3D11RasterizerState *)r_d3d11_state->main_rasterizer);

          d_ctx->lpVtbl->IASetPrimitiveTopology(d_ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
          d_ctx->lpVtbl->IASetInputLayout(d_ctx, 0);
          d_ctx->lpVtbl->VSSetShader(d_ctx, vshad, 0, 0);
          d_ctx->lpVtbl->PSSetShader(d_ctx, pshad, 0, 0);
          d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &stage_color_srv);
          d_ctx->lpVtbl->PSSetSamplers(d_ctx, 0, 1, &sampler);
          D3D11_RECT rect = {0, 0, (LONG)size.x, (LONG)size.y};
          d_ctx->lpVtbl->RSSetScissorRects(d_ctx, 1, &rect);
          d_ctx->lpVtbl->Draw(d_ctx, 4, 0);

          ID3D11ShaderResourceView *null_srv = 0;
          d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &null_srv);
        }

        d_ctx->lpVtbl->CopyResource(d_ctx, (ID3D11Resource *)readback_texture, (ID3D11Resource *)final_color);
        D3D11_MAPPED_SUBRESOURCE mapped = {0};
        if(SUCCEEDED(d_ctx->lpVtbl->Map(d_ctx, (ID3D11Resource *)readback_texture, 0, D3D11_MAP_READ, 0, &mapped)))
        {
          U64 row_bytes = (U64)size.x*4;
          U64 data_size = row_bytes*(U64)size.y;
          U8 *data = push_array_no_zero(arena, U8, data_size);
          for(S32 y = 0; y < size.y; y += 1)
          {
            MemoryCopy(data + (U64)y*row_bytes, (U8 *)mapped.pData + (U64)y*mapped.RowPitch, row_bytes);
          }
          d_ctx->lpVtbl->Unmap(d_ctx, (ID3D11Resource *)readback_texture, 0);
          result.size = size;
          result.format = R_Tex2DFormat_BGRA8;
          result.data = str8(data, data_size);
        }
      }

      {
        ID3D11RenderTargetView *null_rtv = 0;
        ID3D11ShaderResourceView *null_srv = 0;
        d_ctx->lpVtbl->OMSetRenderTargets(d_ctx, 1, &null_rtv, 0);
        d_ctx->lpVtbl->PSSetShaderResources(d_ctx, 0, 1, &null_srv);
      }

      if(geo_depth_dsv != 0)     { geo_depth_dsv->lpVtbl->Release(geo_depth_dsv); }
      if(geo_depth != 0)         { geo_depth->lpVtbl->Release(geo_depth); }
      if(geo_color_srv != 0)     { geo_color_srv->lpVtbl->Release(geo_color_srv); }
      if(geo_color_rtv != 0)     { geo_color_rtv->lpVtbl->Release(geo_color_rtv); }
      if(geo_color != 0)         { geo_color->lpVtbl->Release(geo_color); }
      if(scratch_color_srv != 0) { scratch_color_srv->lpVtbl->Release(scratch_color_srv); }
      if(scratch_color_rtv != 0) { scratch_color_rtv->lpVtbl->Release(scratch_color_rtv); }
      if(scratch_color != 0)     { scratch_color->lpVtbl->Release(scratch_color); }
      if(readback_texture != 0) { readback_texture->lpVtbl->Release(readback_texture); }
      if(final_color_rtv != 0)  { final_color_rtv->lpVtbl->Release(final_color_rtv); }
      if(final_color != 0)      { final_color->lpVtbl->Release(final_color); }
      if(stage_color_srv != 0)  { stage_color_srv->lpVtbl->Release(stage_color_srv); }
      if(stage_color_rtv != 0)  { stage_color_rtv->lpVtbl->Release(stage_color_rtv); }
      if(stage_color != 0)      { stage_color->lpVtbl->Release(stage_color); }
    }
  }
  return result;
}

//- adapter identity and frames shared by other processes

r_hook R_AdapterInfo
r_adapter_info(void)
{
  return r_d3d11_state->adapter;
}

r_hook void *
r_native_device(void)
{
  return r_d3d11_state->base_device;
}

r_hook R_Handle
r_tex2d_open_shared(void *os_handle)
{
  R_Handle result = {0};
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    ID3D11Texture2D *shared = 0;
    ID3D11ShaderResourceView *view = 0;
    D3D11_TEXTURE2D_DESC desc = {0};
    R_Tex2DFormat format = R_Tex2DFormat_BGRA8;
    B32 good = SUCCEEDED(r_d3d11_state->device->lpVtbl->OpenSharedResource1(r_d3d11_state->device, (HANDLE)os_handle, &IID_ID3D11Texture2D, (void **)&shared));
    if(good)
    {
      shared->lpVtbl->GetDesc(shared, &desc);
      switch(desc.Format)
      {
        case DXGI_FORMAT_B8G8R8A8_UNORM:{format = R_Tex2DFormat_BGRA8;}break;
        case DXGI_FORMAT_R8G8B8A8_UNORM:{format = R_Tex2DFormat_RGBA8;}break;
        default:{good = 0;}break;
      }
    }
    good = good && SUCCEEDED(r_d3d11_state->device->lpVtbl->CreateShaderResourceView(r_d3d11_state->device, (ID3D11Resource *)shared, 0, &view));
    if(good)
    {
      R_D3D11_Tex2D *texture = r_d3d11_state->first_free_tex2d;
      if(texture == 0)
      {
        texture = push_array(r_d3d11_state->arena, R_D3D11_Tex2D, 1);
      }
      else
      {
        U64 gen = texture->generation;
        SLLStackPop(r_d3d11_state->first_free_tex2d);
        MemoryZeroStruct(texture);
        texture->generation = gen;
      }
      texture->generation += 1;
      texture->texture = shared;
      texture->view = view;
      texture->kind = R_ResourceKind_Static;
      texture->size = v2s32((S32)desc.Width, (S32)desc.Height);
      texture->format = format;
      result = r_d3d11_handle_from_tex2d(texture);
    }
    else
    {
      if(view != 0) { view->lpVtbl->Release(view); }
      if(shared != 0) { shared->lpVtbl->Release(shared); }
    }
  }
  return result;
}

r_hook R_Handle
r_timeline_alloc_shared(void)
{
  R_Handle result = {0};
  ID3D11Fence *fence = 0;
  if(r_d3d11_state->device5 != 0 &&
     SUCCEEDED(r_d3d11_state->device5->lpVtbl->CreateFence(r_d3d11_state->device5, 0, D3D11_FENCE_FLAG_SHARED, &IID_ID3D11Fence, (void **)&fence)))
  {
    result.u64[0] = (U64)fence;
  }
  return result;
}

r_hook R_Handle
r_timeline_open_shared(void *os_handle)
{
  R_Handle result = {0};
  ID3D11Fence *fence = 0;
  if(r_d3d11_state->device5 != 0 &&
     SUCCEEDED(r_d3d11_state->device5->lpVtbl->OpenSharedFence(r_d3d11_state->device5, (HANDLE)os_handle, &IID_ID3D11Fence, (void **)&fence)))
  {
    result.u64[0] = (U64)fence;
  }
  return result;
}

r_hook void
r_timeline_release(R_Handle timeline)
{
  // D3D11 keeps the fence alive for waits and signals already queued on it.
  ID3D11Fence *fence = (ID3D11Fence *)timeline.u64[0];
  if(fence != 0)
  {
    fence->lpVtbl->Release(fence);
  }
}

r_hook void *
r_native_timeline(R_Handle timeline)
{
  return (void *)timeline.u64[0];
}

r_hook B32
r_queue_wait(R_Handle timeline, U64 value)
{
  B32 result = 0;
  ID3D11Fence *fence = (ID3D11Fence *)timeline.u64[0];
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    result = (fence != 0 && r_d3d11_state->device_ctx4 != 0 &&
              SUCCEEDED(r_d3d11_state->device_ctx4->lpVtbl->Wait(r_d3d11_state->device_ctx4, fence, value)));
  }
  return result;
}

r_hook B32
r_queue_signal(R_Handle timeline, U64 value)
{
  B32 result = 0;
  ID3D11Fence *fence = (ID3D11Fence *)timeline.u64[0];
  MutexScopeW(r_d3d11_state->device_rw_mutex)
  {
    result = (fence != 0 && r_d3d11_state->device_ctx4 != 0 &&
              SUCCEEDED(r_d3d11_state->device_ctx4->lpVtbl->Signal(r_d3d11_state->device_ctx4, fence, value)));
    if(result)
    {
      r_d3d11_state->device_ctx->lpVtbl->Flush(r_d3d11_state->device_ctx);
    }
  }
  return result;
}
