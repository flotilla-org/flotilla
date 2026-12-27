//! Reusable wgpu Metal adapter for an RGBA8 storage or render target.
//! The caller supplies a full-frame encoder. No scene or cadence dependencies.
use jackstay::acquisition::arena::PublishOutcome;
use jackstay::native::{
    arena::NativeArenaProducer,
    macos::{IoSurface, MacosFrameBackend},
};
use wgpu::*;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};

// The returned texture is write-only. Publish only after its submission completes.
pub(super) fn output(device: &Device, surface: &IoSurface) -> Result<Texture> {
    wrap(device, surface, false)
}

fn wrap(device: &Device, surface: &IoSurface, attachment: bool) -> Result<Texture> {
    let (w, h) = (surface.width(), surface.height());
    let size = Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    // SAFETY: the HAL guard borrows this device. The owned, single-plane
    // RGBA8 IOSurface is alive throughout creation and retained by Metal.
    unsafe {
        // Imported HAL textures have no wgpu clear path. Define the contents
        // once per slot import, before publishing or submitting any GPU work.
        // The caller holds either a fresh allocation or a retired writer slot.
        let storage = &*surface.as_raw().cast::<objc2_io_surface::IOSurfaceRef>();
        let options = objc2_io_surface::IOSurfaceLockOptions::empty();
        if storage.lock(options, std::ptr::null_mut()) != 0 {
            return Err("cannot initialize IOSurface".into());
        }
        storage
            .base_address()
            .cast::<u8>()
            .as_ptr()
            .write_bytes(0, storage.alloc_size());
        if storage.unlock(options, std::ptr::null_mut()) != 0 {
            return Err("cannot finish initializing IOSurface".into());
        }
        let hal = device.as_hal::<hal::api::Metal>().ok_or("requires Metal")?;
        let desc = MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            MTLPixelFormat::RGBA8Unorm,
            w as usize,
            h as usize,
            false,
        );
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(if attachment {
            MTLTextureUsage::RenderTarget
        } else {
            MTLTextureUsage::ShaderWrite
        });
        let raw = hal
            .raw_device()
            .newTextureWithDescriptor_iosurface_plane(
                &desc,
                &*surface.as_raw().cast::<objc2_io_surface::IOSurfaceRef>(),
                0,
            )
            .ok_or("IOSurface texture unavailable")?;
        drop(hal);
        let format = TextureFormat::Rgba8Unorm;
        let texture = hal::metal::Device::texture_from_raw(
            raw,
            format,
            MTLTextureType::Type2D,
            1,
            1,
            size.into(),
            None,
        );
        Ok(device.create_texture_from_hal::<hal::api::Metal>(
            texture,
            &TextureDescriptor {
                label: Some("Jackstay output"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: if attachment {
                    TextureUsages::RENDER_ATTACHMENT
                } else {
                    TextureUsages::STORAGE_BINDING
                },
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            TextureUses::UNINITIALIZED,
            true, // The explicit initialization above covers all pixels.
        ))
    }
}

/// One per rendering device. Wait before touching the publication mutex.
/// Keep the oldest submission charged on timeout.
pub struct Budget {
    limit: std::num::NonZeroUsize,
    pending: std::collections::VecDeque<SubmissionIndex>,
}
impl Budget {
    pub fn new(limit: std::num::NonZeroUsize) -> Self {
        Self {
            limit,
            pending: Default::default(),
        }
    }
    pub fn admit(&mut self, device: &Device, timeout: std::time::Duration) -> Result<()> {
        if self.pending.len() >= self.limit.get() {
            device.poll(PollType::Wait {
                submission_index: self.pending.front().cloned(),
                timeout: Some(timeout),
            })?;
            self.pending.pop_front();
        }
        Ok(())
    }
    pub fn submitted(&mut self, index: SubmissionIndex) {
        self.pending.push_back(index)
    }
}

pub struct Targets {
    attachment: bool,
    device: Device,
    queue: Queue,
    slots: Vec<Option<(IoSurface, Texture)>>,
}
impl Targets {
    pub fn new(device: &Device, queue: &Queue) -> Self {
        Self {
            attachment: false,
            device: device.clone(),
            queue: queue.clone(),
            slots: Vec::new(),
        }
    }

    pub fn render_attachments(device: &Device, queue: &Queue) -> Self {
        Self {
            attachment: true,
            ..Self::new(device, queue)
        }
    }

    /// # Safety
    /// Submit the entire write on this queue. Do not keep views or use them
    /// after returning. The arena must supply single-plane RGBA8 textures.
    pub unsafe fn publish(
        &mut self,
        producer: &mut NativeArenaProducer<MacosFrameBackend>,
        timestamp: u64,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> Result<PublishOutcome> {
        let write = self.writer(submit);
        // SAFETY: self.queue owns the Metal queue throughout publication.
        Ok(unsafe { producer.render_into(timestamp, write) }?)
    }

    /// # Safety
    /// The same full-frame and queue requirements as [Self::publish] apply.
    pub unsafe fn publish_completed(
        &mut self,
        producer: &std::sync::Mutex<NativeArenaProducer<MacosFrameBackend>>,
        timestamp: u64,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> Result<PublishOutcome> {
        let write = self.writer(submit);
        // SAFETY: self.queue stays live until the producer timeline signals.
        Ok(unsafe { NativeArenaProducer::render_completed(producer, timestamp, write) }?)
    }

    /// # Safety
    /// As for publish. Use the same queue until the pipeline drains.
    pub unsafe fn enqueue(
        &mut self,
        pipeline: &mut jackstay::native::macos::RenderPipeline,
        timestamp: u64,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> Result<bool> {
        // SAFETY: this adapter owns the queue and the caller preserves order.
        Ok(unsafe { pipeline.submit(timestamp, self.writer(submit)) }?)
    }

    fn writer(
        &mut self,
        submit: impl FnOnce(&Texture) -> Result<()>,
    ) -> impl FnOnce(&IoSurface, u32) -> jackstay::Result<*mut std::ffi::c_void> {
        move |surface: &IoSurface, slot: u32| {
            let write_one = || -> Result<*mut std::ffi::c_void> {
                let i = slot as usize;
                if i >= self.slots.len() {
                    self.slots.resize_with(i + 1, || None);
                }
                let entry = &mut self.slots[i];
                // Keep a retain, so a pool replacement cannot alias a stale address.
                if entry
                    .as_ref()
                    .is_none_or(|(old, _)| old.as_raw() != surface.as_raw())
                {
                    *entry = Some((
                        surface.clone(),
                        if self.attachment { wrap(&self.device, surface, true)? } else { output(&self.device, surface)? },
                    ));
                }
                submit(&entry.as_ref().unwrap().1)?;
                // Take the HAL guard only after submission, never across wgpu calls.
                let queue =
                    unsafe { self.queue.as_hal::<hal::api::Metal>() }.ok_or("requires Metal")?;
                Ok(std::ptr::from_ref(queue.as_raw()).cast_mut().cast())
            };
            write_one().map_err(|err| jackstay::CaptureTransferError::NativeBackend {
                operation: "wgpu-render",
                message: err.to_string(),
            })
        }
    }
}
