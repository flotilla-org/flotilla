//! Draws into a separate source's D3D11 slots with wgpu on Direct3D 12 (an
//! adopted slot, docs/design/native-video-tracks.md). Each slot's shared
//! texture is opened on the wgpu device as a render attachment; after the
//! caller's submission the slot is returned to the common state and the queue
//! signals the arena's shared readiness fence. The caller supplies a
//! full-frame encoder. The wgpu device must use the arena's adapter.
use std::os::windows::io::{AsHandle, AsRawHandle};

use jackstay::{
    acquisition::arena::PublishOutcome,
    native::{
        arena::NativeArenaProducer,
        windows::{
            AdapterLuid, D3d11FrameBackend, D3d11Slot, Rendered,
            publisher::{D3d11Publisher, Published},
        },
    },
};
use wgpu::*;
use windows::Win32::{
    Foundation::HANDLE,
    Graphics::{
        Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource},
        Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM},
    },
};

use crate::Result;

/// The slots of one arena (any number of pool generations) opened on one
/// wgpu Direct3D 12 device.
pub struct Targets {
    device: Device,
    queue: Queue,
    /// Per slot: its pool generation and the texture opened on this device.
    slots: Vec<Option<(u64, Texture)>>,
    /// The arena's readiness fence opened on this device.
    fence: Option<(u64, ID3D12Fence)>,
}

impl Targets {
    pub fn new(device: &Device, queue: &Queue) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            slots: Vec::new(),
            fence: None,
        }
    }

    /// Render one frame into a free slot of `producer` and publish it.
    ///
    /// # Safety
    /// `submit` draws every texel of the texture and submits that work on
    /// this queue before returning. Keep no views of it afterwards.
    pub unsafe fn publish(
        &mut self,
        producer: &mut NativeArenaProducer<D3d11FrameBackend>,
        timestamp: u64,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> Result<PublishOutcome> {
        self.check_adapter(producer.backend().device().luid())?;
        let render = self.writer(submit);
        // SAFETY: the writer submits the whole frame and signals its value.
        Ok(unsafe { producer.render_into(timestamp, render) }?)
    }

    /// Render one frame of `size` into a free slot of `publisher`, which also
    /// copies it into the CPU mirror while CPU consumers are served.
    ///
    /// # Safety
    /// As for [`Self::publish`].
    pub unsafe fn publish_into(
        &mut self,
        publisher: &mut D3d11Publisher,
        size: (u32, u32),
        timestamp: u64,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> Result<Published> {
        self.check_adapter(publisher.device().luid())?;
        let render = self.writer(submit);
        // SAFETY: the writer submits the whole frame and signals its value.
        Ok(unsafe { publisher.render(size, timestamp, render) }?)
    }

    fn raw_device(&self) -> Result<ID3D12Device> {
        // SAFETY: the guard is dropped before any other wgpu call.
        let hal = unsafe { self.device.as_hal::<hal::api::Dx12>() }.ok_or("requires the Direct3D 12 backend")?;
        Ok(hal.raw_device().clone())
    }

    fn check_adapter(&self, luid: AdapterLuid) -> Result<()> {
        // SAFETY: a plain query on a live device.
        let device = AdapterLuid::from_luid(unsafe { self.raw_device()?.GetAdapterLuid() });
        if device != luid {
            return Err(format!("the wgpu device is on adapter {device}, the arena on {luid}").into());
        }
        Ok(())
    }

    fn writer(&mut self, submit: impl FnOnce(&Texture) -> Result<()>) -> impl FnOnce(D3d11Slot<'_>) -> jackstay::Result<Rendered> {
        move |slot: D3d11Slot<'_>| {
            let write_one = || -> Result<Rendered> {
                let device = self.raw_device()?;
                let index = slot.slot_id as usize;
                if index >= self.slots.len() {
                    self.slots.resize_with(index + 1, || None);
                }
                if self.slots[index].as_ref().is_none_or(|(pool, _)| *pool != slot.pool_id) {
                    self.slots[index] = Some((slot.pool_id, open_texture(&self.device, &device, &slot)?));
                }
                if self.fence.as_ref().is_none_or(|(id, _)| *id != slot.fence_id) {
                    let handle = slot.fence.export_handle()?;
                    let mut fence: Option<ID3D12Fence> = None;
                    // SAFETY: a live shared fence handle, kept until this returns.
                    unsafe { device.OpenSharedHandle(HANDLE(handle.as_handle().as_raw_handle()), &mut fence) }?;
                    self.fence = Some((slot.fence_id, fence.ok_or("no fence opened")?));
                }
                let texture = &self.slots[index].as_ref().expect("opened above").1;
                submit(texture)?;
                // Leave the slot common for other APIs and processes.
                let mut encoder = self.device.create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("Jackstay slot release"),
                });
                encoder.transition_resources(
                    std::iter::empty(),
                    std::iter::once(TextureTransition {
                        texture,
                        selector: None,
                        state: TextureUses::PRESENT,
                    }),
                );
                self.queue.submit([encoder.finish()]);
                let fence = &self.fence.as_ref().expect("opened above").1;
                // SAFETY: the guard is held only for the wait and signal,
                // after every submission of this frame on the same queue.
                unsafe {
                    let queue = self.queue.as_hal::<hal::api::Dx12>().ok_or("requires the Direct3D 12 backend")?;
                    // The frame before may still be running on the D3D11
                    // context: readiness must not complete ahead of it.
                    queue.as_raw().Wait(fence, slot.after)?;
                    queue.as_raw().Signal(fence, slot.value)?;
                }
                Ok(Rendered::Signaled)
            };
            write_one().map_err(|error| jackstay::CaptureTransferError::NativeBackend {
                operation: "wgpu-render",
                message: error.to_string(),
            })
        }
    }
}

fn texture_format(format: DXGI_FORMAT) -> Result<TextureFormat> {
    match format {
        DXGI_FORMAT_B8G8R8A8_UNORM => Ok(TextureFormat::Bgra8Unorm),
        DXGI_FORMAT_R8G8B8A8_UNORM => Ok(TextureFormat::Rgba8Unorm),
        other => Err(format!("slot format {other:?} has no wgpu mapping").into()),
    }
}

/// Open a slot's shared texture on the wgpu device. Its first use clears it
/// (wgpu's lazy clear), as its contents are undefined until first written.
fn open_texture(device: &Device, raw: &ID3D12Device, slot: &D3d11Slot<'_>) -> Result<Texture> {
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: the pool's live shared handle; D3D12 takes its own reference.
    unsafe { raw.OpenSharedHandle(HANDLE(slot.handle.as_handle().as_raw_handle()), &mut resource) }?;
    let resource = resource.ok_or("no resource opened")?;
    let format = texture_format(slot.format)?;
    let size = Extent3d {
        width: slot.width,
        height: slot.height,
        depth_or_array_layers: 1,
    };
    // SAFETY: the resource is a 2D, single-mip, single-sample texture of
    // this size and format (the pool's description), opened on this device.
    let texture = unsafe { hal::dx12::Device::texture_from_raw(resource, format, TextureDimension::D2, size, 1, 1, None) };
    // SAFETY: as above; the pool texture allows render targets, and it is
    // in the common state between frames. Its contents are left undefined
    // (`cleared: false`), so wgpu clears it before any read.
    Ok(unsafe {
        device.create_texture_from_hal::<hal::api::Dx12>(
            texture,
            &TextureDescriptor {
                label: Some("Jackstay slot"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            TextureUses::PRESENT,
            false,
        )
    })
}
