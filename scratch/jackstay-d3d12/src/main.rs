//! Can D3D12 open Jackstay's D3D11 frames as Jackstay creates them today?
//!
//! The D3D11 side copies jackstay/crates/jackstay/src/native/windows.rs at
//! main a38a67c2b: textures SHARED | SHARED_NTHANDLE, no keyed mutex, one
//! mip, BGRA8 UNORM, SHADER_RESOURCE | RENDER_TARGET, shared through
//! IDXGIResource1::CreateSharedHandle(READ | WRITE); fences
//! D3D11_FENCE_FLAG_SHARED shared with GENERIC_ALL.
//!
//!     interop local      steps 1 and 2 in one process
//!     interop parent     step 3: D3D11 here, D3D12 in a child process
//!     interop wgpu       step 4: steps 1 and 2 through wgpu 31's DX12 hal
use std::io::{BufRead, Write};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::*;
use windows::core::{Interface, PCWSTR};

type R<T> = Result<T, String>;

fn debug() -> bool {
    std::env::var_os("INTEROP_DEBUG").is_some()
}

/// Turn the D3D12 debug layer on before any device exists (the in-box
/// runtime and Graphics Tools' d3d12SDKLayers.dll), with GPU-based
/// validation if INTEROP_GBV is set.
fn enable_debug_layer() -> R<()> {
    if !debug() {
        return Ok(());
    }
    let mut d: Option<ID3D12Debug> = None;
    ctx("D3D12GetDebugInterface", unsafe { D3D12GetDebugInterface(&mut d) })?;
    let d = d.unwrap();
    unsafe { d.EnableDebugLayer() };
    let gbv = std::env::var_os("INTEROP_GBV").is_some();
    if gbv {
        let d1: ID3D12Debug1 = ctx("ID3D12Debug1", d.cast())?;
        unsafe { d1.SetEnableGPUBasedValidation(true) };
    }
    unsafe {
        use windows::Win32::System::LibraryLoader::*;
        for name in [windows::core::w!("D3D12Core.dll"), windows::core::w!("d3d12SDKLayers.dll")] {
            if let Ok(m) = GetModuleHandleW(name) {
                let mut buf = [0u16; 260];
                let n = GetModuleFileNameW(Some(m), &mut buf);
                eprintln!("[loaded {}]", String::from_utf16_lossy(&buf[..n as usize]));
            }
        }
    }
    eprintln!("[D3D12 debug layer on{}]", if gbv { ", GPU-based validation on" } else { "" });
    Ok(())
}

/// One deliberately invalid call per device, so a count of zero later
/// means the layers were recording and found nothing.
fn provoke(d11: &D11, d12: &ID3D12Device, label: &str) {
    if !debug() {
        return;
    }
    unsafe {
        // D3D12: a buffer cannot be zero bytes wide.
        let mut buffer: Option<ID3D12Resource> = None;
        let _ = d12.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 0,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut buffer,
        );
        // D3D11: a copy onto itself.
        if let Ok((t, h)) = d11.shared_texture() {
            d11.context.CopyResource(&t, &t);
            let _ = CloseHandle(h);
        }
    }
    drain(d12, &format!("{label}, provoked"));
    drain11(&d11.device, &format!("{label}, provoked"));
}

/// Print and clear what the D3D11 debug layer stored.
fn drain11(device: &ID3D11Device5, label: &str) {
    if !debug() {
        return;
    }
    let Ok(queue) = device.cast::<ID3D11InfoQueue>() else {
        eprintln!("[{label}: no D3D11 info queue]");
        return;
    };
    unsafe {
        let n = queue.GetNumStoredMessages();
        eprintln!("[{label}: D3D11 debug layer stored {n} messages]");
        for i in 0..n {
            let mut len = 0usize;
            let _ = queue.GetMessage(i, None, &mut len);
            let mut bytes = vec![0u8; len];
            let message = bytes.as_mut_ptr() as *mut D3D11_MESSAGE;
            if queue.GetMessage(i, Some(message), &mut len).is_ok() {
                let m = &*message;
                let text = std::ffi::CStr::from_ptr(m.pDescription as *const i8).to_string_lossy();
                eprintln!("  {:?} {:?} id {:?}: {text}", m.Severity, m.Category, m.ID);
            }
        }
        queue.ClearStoredMessages();
    }
}

/// Print and clear what the debug layer stored for this device.
fn drain(device: &ID3D12Device, label: &str) {
    if !debug() {
        return;
    }
    let Ok(queue) = device.cast::<ID3D12InfoQueue>() else {
        eprintln!("[{label}: no info queue]");
        return;
    };
    unsafe {
        let n = queue.GetNumStoredMessages();
        eprintln!("[{label}: D3D12 debug layer stored {n} messages]");
        for i in 0..n {
            let mut len = 0usize;
            let _ = queue.GetMessage(i, None, &mut len);
            let mut bytes = vec![0u8; len];
            let message = bytes.as_mut_ptr() as *mut D3D12_MESSAGE;
            if queue.GetMessage(i, Some(message), &mut len).is_ok() {
                let m = &*message;
                let text = std::ffi::CStr::from_ptr(m.pDescription as *const i8).to_string_lossy();
                eprintln!("  {:?} {:?} id {:?}: {text}", m.Severity, m.Category, m.ID);
            }
        }
        queue.ClearStoredMessages();
    }
}

fn ctx<T>(what: &str, r: windows::core::Result<T>) -> R<T> {
    r.map_err(|e| format!("{what}: HRESULT {:#010x} {}", e.code().0 as u32, e.message()))
}

const W: u32 = 64;
const H: u32 = 64;

/// Frame `n`'s pixel at (x, y), as BGRA bytes.
fn pattern(n: u32, x: u32, y: u32) -> [u8; 4] {
    [(x * 4) as u8, (y * 4) as u8, (n * 40) as u8, 255]
}

fn pattern_rows(n: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            out.extend(pattern(n, x, y));
        }
    }
    out
}

/// The two-colour frame the D3D12 producer clears: left half `a`, right `b`.
fn halves(a: [f32; 4], b: [f32; 4]) -> Vec<u8> {
    let bgra = |c: [f32; 4]| [(c[2] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[0] * 255.0).round() as u8, (c[3] * 255.0).round() as u8];
    let mut out = Vec::new();
    for _ in 0..H {
        for x in 0..W {
            out.extend(if x < W / 2 { bgra(a) } else { bgra(b) });
        }
    }
    out
}

fn colours(n: u32) -> ([f32; 4], [f32; 4]) {
    let v = (n * 40 % 256) as f32 / 255.0;
    ([1.0, v, 0.0, 1.0], [0.0, v, 1.0, 1.0])
}

fn compare(what: &str, got: &[u8], want: &[u8]) -> R<()> {
    if let Some(i) = got.iter().zip(want).position(|(a, b)| a.abs_diff(*b) > 1) {
        let p = i / 4;
        return Err(format!(
            "{what}: pixel ({}, {}) is {:?}, wanted {:?}",
            p as u32 % W,
            p as u32 / W,
            &got[p * 4..p * 4 + 4],
            &want[p * 4..p * 4 + 4]
        ));
    }
    println!("  {what}: {} pixels match", got.len() / 4);
    Ok(())
}

// ---------------------------------------------------------------- D3D11 side

struct D11 {
    device: ID3D11Device5,
    context: ID3D11DeviceContext4,
}

impl D11 {
    fn new(adapter: &IDXGIAdapter1) -> R<Self> {
        let mut device = None;
        let mut context = None;
        ctx("D3D11CreateDevice", unsafe {
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                if debug() { D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_DEBUG } else { D3D11_CREATE_DEVICE_BGRA_SUPPORT },
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        })?;
        Ok(Self {
            device: ctx("ID3D11Device5", device.unwrap().cast())?,
            context: ctx("ID3D11DeviceContext4", context.unwrap().cast())?,
        })
    }

    /// A texture as Jackstay's surface pool makes one, and its NT handle.
    fn shared_texture(&self) -> R<(ID3D11Texture2D, HANDLE)> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        };
        let mut texture = None;
        ctx("CreateTexture2D", unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) })?;
        let texture = texture.unwrap();
        let resource: IDXGIResource1 = ctx("IDXGIResource1", texture.cast())?;
        let handle = ctx("IDXGIResource1::CreateSharedHandle", unsafe {
            resource.CreateSharedHandle(None, (DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE).0, PCWSTR::null())
        })?;
        Ok((texture, handle))
    }

    /// A fence as Jackstay makes one, and its NT handle.
    fn shared_fence(&self) -> R<(ID3D11Fence, HANDLE)> {
        let mut fence: Option<ID3D11Fence> = None;
        ctx("ID3D11Device5::CreateFence", unsafe { self.device.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence) })?;
        let fence = fence.unwrap();
        let handle = ctx("ID3D11Fence::CreateSharedHandle", unsafe { fence.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) })?;
        Ok((fence, handle))
    }

    /// Producer: write frame `n`'s pattern, signal `value`.
    fn publish(&self, texture: &ID3D11Texture2D, fence: &ID3D11Fence, n: u32, value: u64) -> R<()> {
        let rows = pattern_rows(n);
        unsafe {
            self.context.UpdateSubresource(texture, 0, None, rows.as_ptr().cast(), W * 4, 0);
            ctx("ID3D11DeviceContext4::Signal", self.context.Signal(fence, value))?;
            self.context.Flush();
        }
        Ok(())
    }

    /// Consumer: wait for `value` on the GPU, then read the texture back.
    fn read(&self, texture: &ID3D11Texture2D, fence: &ID3D11Fence, value: u64) -> R<Vec<u8>> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.MiscFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut staging = None;
        ctx("CreateTexture2D staging", unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) })?;
        let staging = staging.unwrap();
        unsafe {
            ctx("ID3D11DeviceContext4::Wait", self.context.Wait(fence, value))?;
            self.context.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx("Map", self.context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)))?;
            let mut out = Vec::new();
            for y in 0..H as usize {
                let row = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), (W * 4) as usize);
                out.extend_from_slice(row);
            }
            self.context.Unmap(&staging, 0);
            Ok(out)
        }
    }
}

// ---------------------------------------------------------------- D3D12 side

struct D12 {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    idle: ID3D12Fence,
    idle_value: std::cell::Cell<u64>,
    rtv_heap: ID3D12DescriptorHeap,
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

impl D12 {
    fn new(adapter: &IDXGIAdapter1) -> R<Self> {
        let mut device: Option<ID3D12Device> = None;
        ctx("D3D12CreateDevice", unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) })?;
        let device = device.unwrap();
        Self::on(device)
    }

    fn on(device: ID3D12Device) -> R<Self> {
        unsafe {
            let queue: ID3D12CommandQueue = ctx(
                "CreateCommandQueue",
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }),
            )?;
            let allocator: ID3D12CommandAllocator = ctx("CreateCommandAllocator", device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT))?;
            let list: ID3D12GraphicsCommandList =
                ctx("CreateCommandList", device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None))?;
            ctx("Close", list.Close())?;
            let idle: ID3D12Fence = ctx("CreateFence", device.CreateFence(0, D3D12_FENCE_FLAG_NONE))?;
            let rtv_heap: ID3D12DescriptorHeap = ctx(
                "CreateDescriptorHeap",
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() }),
            )?;
            Ok(Self { device, queue, allocator, list, idle, idle_value: 0.into(), rtv_heap })
        }
    }

    fn open_texture(&self, handle: HANDLE) -> R<ID3D12Resource> {
        let mut resource: Option<ID3D12Resource> = None;
        ctx("ID3D12Device::OpenSharedHandle(texture)", unsafe { self.device.OpenSharedHandle(handle, &mut resource) })?;
        let resource = resource.unwrap();
        let desc = unsafe { resource.GetDesc() };
        println!(
            "  opened texture: {}x{} {:?}, {} mip, flags {:#x}, layout {:?}",
            desc.Width, desc.Height, desc.Format, desc.MipLevels, desc.Flags.0, desc.Layout
        );
        Ok(resource)
    }

    fn open_fence(&self, handle: HANDLE) -> R<ID3D12Fence> {
        let mut fence: Option<ID3D12Fence> = None;
        ctx("ID3D12Device::OpenSharedHandle(fence)", unsafe { self.device.OpenSharedHandle(handle, &mut fence) })?;
        Ok(fence.unwrap())
    }

    fn record(&self, f: impl FnOnce(&ID3D12GraphicsCommandList)) -> R<()> {
        unsafe {
            ctx("Allocator Reset", self.allocator.Reset())?;
            ctx("List Reset", self.list.Reset(&self.allocator, None))?;
            f(&self.list);
            ctx("List Close", self.list.Close())?;
            self.queue.ExecuteCommandLists(&[Some(ctx("cast list", self.list.cast::<ID3D12CommandList>())?)]);
        }
        Ok(())
    }

    fn finish(&self) -> R<()> {
        let v = self.idle_value.get() + 1;
        self.idle_value.set(v);
        unsafe {
            ctx("Signal idle", self.queue.Signal(&self.idle, v))?;
            let event = ctx("CreateEvent", CreateEventW(None, false, false, PCWSTR::null()))?;
            ctx("SetEventOnCompletion", self.idle.SetEventOnCompletion(v, event))?;
            if WaitForSingleObject(event, 10_000) != WAIT_OBJECT_0 {
                return Err(format!("D3D12 queue did not finish within 10 s (device removed reason {:?})", self.device.GetDeviceRemovedReason()));
            }
            let _ = CloseHandle(event);
            ctx("GetDeviceRemovedReason", self.device.GetDeviceRemovedReason())?;
        }
        Ok(())
    }

    fn readback_buffer(&self) -> R<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
        let pitch = (W * 4).next_multiple_of(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT);
        let size = (pitch * H) as u64;
        let mut buffer: Option<ID3D12Resource> = None;
        ctx("CreateCommittedResource readback", unsafe {
            self.device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
        })?;
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_B8G8R8A8_UNORM, Width: W, Height: H, Depth: 1, RowPitch: pitch },
        };
        Ok((buffer.unwrap(), footprint))
    }

    /// Consumer: GPU-wait on the shared fence, copy the texture out (it stays
    /// in COMMON; a copy source is an implicit promotion), read it.
    fn read(&self, texture: &ID3D12Resource, fence: &ID3D12Fence, value: u64) -> R<Vec<u8>> {
        let pending = self.submit_read(texture, fence, value)?;
        self.collect(pending)
    }

    fn submit_read(&self, texture: &ID3D12Resource, fence: &ID3D12Fence, value: u64) -> R<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
        let (buffer, footprint) = self.readback_buffer()?;
        unsafe { ctx("ID3D12CommandQueue::Wait(shared fence)", self.queue.Wait(fence, value))? };
        self.record(|list| unsafe {
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(texture.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        })?;
        Ok((buffer, footprint))
    }

    /// Whether the queue has run everything submitted so far.
    fn idle_now(&self) -> R<bool> {
        let v = self.idle_value.get() + 1;
        self.idle_value.set(v);
        unsafe { ctx("Signal idle", self.queue.Signal(&self.idle, v))? };
        std::thread::sleep(std::time::Duration::from_millis(50));
        Ok(unsafe { self.idle.GetCompletedValue() } >= v)
    }

    fn collect(&self, (buffer, footprint): (ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)) -> R<Vec<u8>> {
        self.finish()?;
        let mut out = Vec::new();
        unsafe {
            let mut p = std::ptr::null_mut();
            ctx("Map readback", buffer.Map(0, None, Some(&mut p)))?;
            for y in 0..H as usize {
                out.extend_from_slice(std::slice::from_raw_parts((p as *const u8).add(y * footprint.Footprint.RowPitch as usize), (W * 4) as usize));
            }
            buffer.Unmap(0, None);
        }
        Ok(out)
    }

    /// Producer: COMMON -> RENDER_TARGET, clear two halves, back to COMMON,
    /// signal the shared fence.
    fn clear(&self, texture: &ID3D12Resource, fence: &ID3D12Fence, n: u32, value: u64) -> R<()> {
        let rtv = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        unsafe { self.device.CreateRenderTargetView(texture, None, rtv) };
        let (a, b) = colours(n);
        self.record(|list| unsafe {
            list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            let left = RECT { left: 0, top: 0, right: (W / 2) as i32, bottom: H as i32 };
            let right = RECT { left: (W / 2) as i32, top: 0, right: W as i32, bottom: H as i32 };
            list.ClearRenderTargetView(rtv, &a, Some(&[left]));
            list.ClearRenderTargetView(rtv, &b, Some(&[right]));
            list.ResourceBarrier(&[transition(texture, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON)]);
        })?;
        unsafe { ctx("ID3D12CommandQueue::Signal(shared fence)", self.queue.Signal(fence, value))? };
        Ok(())
    }
}

// ---------------------------------------------------------------- setup

fn hardware_adapter() -> R<IDXGIAdapter1> {
    let factory: IDXGIFactory1 = ctx("CreateDXGIFactory1", unsafe { CreateDXGIFactory1() })?;
    for i in 0.. {
        let adapter = ctx("EnumAdapters1", unsafe { factory.EnumAdapters1(i) })?;
        let desc = ctx("GetDesc1", unsafe { adapter.GetDesc1() })?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_owned();
            println!("adapter: {name}, LUID {:08x}-{:08x}", desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart);
            return Ok(adapter);
        }
    }
    unreachable!()
}

fn step1(d11: &D11, d12: &D12) -> R<()> {
    println!("step 1: D3D11 produces, D3D12 consumes");
    let (texture, texture_handle) = d11.shared_texture()?;
    let (fence, fence_handle) = d11.shared_fence()?;
    let opened = d12.open_texture(texture_handle)?;
    let opened_fence = d12.open_fence(fence_handle)?;
    for n in 1..=3 {
        d11.publish(&texture, &fence, n, n as u64)?;
        let got = d12.read(&opened, &opened_fence, n as u64)?;
        compare(&format!("frame {n}"), &got, &pattern_rows(n))?;
    }
    // The consumer's GPU wait is queued before the producer signals.
    let pending = d12.submit_read(&opened, &opened_fence, 4)?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    if d12.idle_now()? {
        return Err("the D3D12 queue ran past a wait on a value the D3D11 fence has not reached".into());
    }
    println!("  frame 4: D3D12 queue still waiting 300 ms before D3D11 signals");
    d11.publish(&texture, &fence, 4, 4)?;
    compare("frame 4, waited for", &d12.collect(pending)?, &pattern_rows(4))?;
    Ok(())
}

fn step2(d11: &D11, d12: &D12) -> R<()> {
    println!("step 2: D3D12 produces into a D3D11 pool texture, D3D11 consumes");
    let (texture, texture_handle) = d11.shared_texture()?;
    let (fence, fence_handle) = d11.shared_fence()?;
    let opened = d12.open_texture(texture_handle)?;
    let opened_fence = d12.open_fence(fence_handle)?;
    for n in 1..=3 {
        d12.clear(&opened, &opened_fence, n, n as u64)?;
        let got = d11.read(&texture, &fence, n as u64)?;
        let (a, b) = colours(n);
        compare(&format!("frame {n}"), &got, &halves(a, b))?;
    }
    d12.finish()?;
    // D3D11 queues its wait for frame 4 first; D3D12 clears it 300 ms later.
    let (texture4, fence4) = (texture.clone(), fence.clone());
    let started = std::time::Instant::now();
    let producer = {
        let (opened, opened_fence) = (opened.clone(), opened_fence.clone());
        let device = d12.device.clone();
        std::thread::spawn(move || -> R<()> {
            let d12 = D12::on(device)?;
            std::thread::sleep(std::time::Duration::from_millis(300));
            d12.clear(&opened, &opened_fence, 4, 4)?;
            d12.finish()
        })
    };
    let got = d11.read(&texture4, &fence4, 4)?;
    let waited = started.elapsed();
    producer.join().unwrap()?;
    let (a, b) = colours(4);
    compare(&format!("frame 4, D3D11 waited {} ms for it", waited.as_millis()), &got, &halves(a, b))?;
    Ok(())
}

fn local() -> R<()> {
    enable_debug_layer()?;
    let adapter = hardware_adapter()?;
    let d11 = D11::new(&adapter)?;
    let d12 = D12::new(&adapter)?;
    provoke(&d11, &d12.device, "probe");
    let r = step1(&d11, &d12);
    drain(&d12.device, "after step 1");
    drain11(&d11.device, "after step 1");
    r?;
    let r = step2(&d11, &d12);
    drain(&d12.device, "after step 2");
    drain11(&d11.device, "after step 2");
    r
}

// ---------------------------------------------------------------- step 3

/// D3D11 in this process, D3D12 in a child. Handles go over by
/// DuplicateHandle into the child; frame numbers over its stdin and stdout.
fn parent() -> R<()> {
    println!("step 3: across two processes (parent D3D11, child D3D12)");
    let adapter = hardware_adapter()?;
    let d11 = D11::new(&adapter)?;
    let (t1, t1h) = d11.shared_texture()?;
    let (f1, f1h) = d11.shared_fence()?;
    let (t2, t2h) = d11.shared_texture()?;
    let (f2, f2h) = d11.shared_fence()?;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("child")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let process = ctx("OpenProcess", unsafe { OpenProcess(PROCESS_DUP_HANDLE, false, child.id()) })?;
    let dup = |h: HANDLE| -> R<usize> {
        let mut out = HANDLE::default();
        ctx("DuplicateHandle", unsafe {
            DuplicateHandle(GetCurrentProcess(), h, process, &mut out, 0, false, DUPLICATE_SAME_ACCESS)
        })?;
        Ok(out.0 as usize)
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "{} {} {} {}", dup(t1h)?, dup(f1h)?, dup(t2h)?, dup(f2h)?).map_err(|e| e.to_string())?;
    let mut line = String::new();
    for n in 1..=3u32 {
        d11.publish(&t1, &f1, n, n as u64)?;
        writeln!(stdin, "{n}").map_err(|e| e.to_string())?;
        stdin.flush().map_err(|e| e.to_string())?;
        line.clear();
        stdout.read_line(&mut line).map_err(|e| e.to_string())?;
        print!("  child: {line}");
        if !line.starts_with("ok") {
            return Err(format!("child failed on frame {n}"));
        }
        let got = d11.read(&t2, &f2, n as u64)?;
        let (a, b) = colours(n);
        compare(&format!("child's frame {n}, read here"), &got, &halves(a, b))?;
    }
    drop(stdin);
    let status = child.wait().map_err(|e| e.to_string())?;
    drain11(&d11.device, "parent");
    if !status.success() {
        return Err(format!("child exited {status}"));
    }
    Ok(())
}

fn child() -> R<()> {
    enable_debug_layer()?;
    let adapter = hardware_adapter_quiet()?;
    let d12 = D12::new(&adapter)?;
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let handles: Vec<usize> = lines.next().unwrap().unwrap().split(' ').map(|s| s.parse().unwrap()).collect();
    let h = |i: usize| HANDLE(handles[i] as *mut _);
    let quiet = |r: R<ID3D12Resource>| r;
    let t1 = quiet(open_quiet(&d12, h(0)))?;
    let f1 = d12.open_fence(h(1))?;
    let t2 = quiet(open_quiet(&d12, h(2)))?;
    let f2 = d12.open_fence(h(3))?;
    let mut out = std::io::stdout();
    for line in lines {
        let n: u32 = line.unwrap().trim().parse().unwrap();
        let got = d12.read(&t1, &f1, n as u64)?;
        let want = pattern_rows(n);
        let ok = got == want;
        d12.clear(&t2, &f2, n, n as u64)?;
        writeln!(out, "{} frame {n} read by D3D12, {} cleared into the second texture", if ok { "ok" } else { "MISMATCH" }, if ok { "and" } else { "" }).unwrap();
        out.flush().unwrap();
    }
    d12.finish()?;
    drain(&d12.device, "child");
    Ok(())
}

fn hardware_adapter_quiet() -> R<IDXGIAdapter1> {
    let factory: IDXGIFactory1 = ctx("CreateDXGIFactory1", unsafe { CreateDXGIFactory1() })?;
    for i in 0.. {
        let adapter = ctx("EnumAdapters1", unsafe { factory.EnumAdapters1(i) })?;
        let desc = ctx("GetDesc1", unsafe { adapter.GetDesc1() })?;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
            return Ok(adapter);
        }
    }
    unreachable!()
}

fn open_quiet(d12: &D12, handle: HANDLE) -> R<ID3D12Resource> {
    let mut resource: Option<ID3D12Resource> = None;
    ctx("ID3D12Device::OpenSharedHandle(texture)", unsafe { d12.device.OpenSharedHandle(handle, &mut resource) })?;
    Ok(resource.unwrap())
}

// ---------------------------------------------------------------- step 4

fn wgpu_steps() -> R<()> {
    use wgpu::hal::api::Dx12;
    println!("step 4: through wgpu 31.0.1's DX12 hal");
    enable_debug_layer()?;
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = wgpu::Backends::DX12;
    desc.flags |= wgpu::InstanceFlags::from_env_or_default();
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    let info = adapter.get_info();
    println!("adapter: {} ({:?}, driver {})", info.name, info.device_type, info.driver_info);
    // The D3D11 device on the same DXGI adapter wgpu chose.
    let dxgi: IDXGIAdapter1 = {
        let hal = unsafe { adapter.as_hal::<Dx12>() }.ok_or("not a DX12 adapter")?;
        ctx("IDXGIAdapter1", hal.as_raw().cast())?
    };
    let d11 = D11::new(&dxgi)?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).map_err(|e| e.to_string())?;
    device.on_uncaptured_error(std::sync::Arc::new(|e| panic!("wgpu: {e}")));
    let raw_device: ID3D12Device = unsafe { device.as_hal::<Dx12>() }.unwrap().raw_device().clone();
    let raw_queue: ID3D12CommandQueue = unsafe { queue.as_hal::<Dx12>() }.unwrap().as_raw().clone();

    let wrap = |handle: HANDLE| -> R<wgpu::Texture> {
        let mut resource: Option<ID3D12Resource> = None;
        ctx("ID3D12Device::OpenSharedHandle(texture)", unsafe { raw_device.OpenSharedHandle(handle, &mut resource) })?;
        let size = wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 };
        let hal = unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(resource.unwrap(), wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureDimension::D2, size, 1, 1, None)
        };
        Ok(unsafe {
            device.create_texture_from_hal::<Dx12>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("jackstay frame"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                },
                // D3D12_RESOURCE_STATE_COMMON, where a shared resource starts.
                wgpu::TextureUses::UNINITIALIZED,
                true,
            )
        })
    };
    let open_fence = |handle: HANDLE| -> R<ID3D12Fence> {
        let mut fence: Option<ID3D12Fence> = None;
        ctx("ID3D12Device::OpenSharedHandle(fence)", unsafe { raw_device.OpenSharedHandle(handle, &mut fence) })?;
        Ok(fence.unwrap())
    };
    // Back to COMMON (wgpu's PRESENT) so the other API finds it there.
    let to_common = |encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture| {
        encoder.transition_resources(
            std::iter::empty(),
            [wgpu::TextureTransition { texture, selector: None, state: wgpu::TextureUses::PRESENT }].into_iter(),
        );
    };

    provoke(&d11, &raw_device, "probe");
    println!("step 4.1: D3D11 produces, wgpu consumes");
    let (texture, texture_handle) = d11.shared_texture()?;
    let (fence, fence_handle) = d11.shared_fence()?;
    let wrapped = wrap(texture_handle)?;
    let shared_fence = open_fence(fence_handle)?;
    let pitch = (W * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (pitch * H) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for n in 1..=3 {
        d11.publish(&texture, &fence, n, n as u64)?;
        unsafe { ctx("raw queue Wait(shared fence)", raw_queue.Wait(&shared_fence, n as u64))? };
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wrapped.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None },
            },
            wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        );
        to_common(&mut encoder, &wrapped);
        queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        let got: Vec<u8> = {
            let view = buffer.slice(..).get_mapped_range().map_err(|e| format!("{e:?}"))?;
            (0..H as usize).flat_map(|y| view[y * pitch as usize..][..(W * 4) as usize].to_vec()).collect()
        };
        buffer.unmap();
        compare(&format!("frame {n}"), &got, &pattern_rows(n))?;
    }
    {
        // wgpu's queue waits for frame 4 before D3D11 has published it.
        unsafe { ctx("raw queue Wait(shared fence)", raw_queue.Wait(&shared_fence, 4))? };
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wrapped.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None },
            },
            wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        );
        to_common(&mut encoder, &wrapped);
        queue.submit([encoder.finish()]);
        let mapped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let m = mapped.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            r.unwrap();
            m.store(true, std::sync::atomic::Ordering::SeqCst)
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        device.poll(wgpu::PollType::Poll).map_err(|e| e.to_string())?;
        if mapped.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("wgpu's copy finished before D3D11 signalled frame 4".into());
        }
        println!("  frame 4: wgpu's copy still waiting 300 ms before D3D11 signals");
        d11.publish(&texture, &fence, 4, 4)?;
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        let got: Vec<u8> = {
            let view = buffer.slice(..).get_mapped_range().map_err(|e| format!("{e:?}"))?;
            (0..H as usize).flat_map(|y| view[y * pitch as usize..][..(W * 4) as usize].to_vec()).collect()
        };
        buffer.unmap();
        compare("frame 4, waited for", &got, &pattern_rows(4))?;
    }

    println!("step 4.2: wgpu produces into a D3D11 pool texture, D3D11 consumes");
    let (texture, texture_handle) = d11.shared_texture()?;
    let (fence, fence_handle) = d11.shared_fence()?;
    let wrapped = wrap(texture_handle)?;
    let shared_fence = open_fence(fence_handle)?;
    let view = wrapped.create_view(&Default::default());
    for n in 1..=3 {
        let (a, _) = colours(n);
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: a[0] as f64, g: a[1] as f64, b: a[2] as f64, a: a[3] as f64 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        to_common(&mut encoder, &wrapped);
        queue.submit([encoder.finish()]);
        unsafe { ctx("raw queue Signal(shared fence)", raw_queue.Signal(&shared_fence, n as u64))? };
        let got = d11.read(&texture, &fence, n as u64)?;
        compare(&format!("frame {n}"), &got, &halves(a, a))?;
    }
    device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
    drain(&raw_device, "after step 4");
    drain11(&d11.device, "after step 4");
    Ok(())
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let result = match mode.as_str() {
        "local" => local(),
        "parent" => parent(),
        "child" => child(),
        "wgpu" => wgpu_steps(),
        _ => Err("usage: interop local|parent|wgpu".into()),
    };
    if let Err(e) = result {
        eprintln!("FAILED: {e}");
        std::process::exit(1);
    }
    if mode != "child" {
        println!("passed");
    }
}
