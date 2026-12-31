//! wgpu on a linked source's host: its device, its queue when it shares one,
//! and its images.

use std::{ffi::c_void, ptr::NonNull};

use jackstay_frame::linked::{
    Host, Image, Request,
    abi::{JS_NATIVE_HANDLE_MTL_TEXTURE, JS_NATIVE_SYNC_MTL_SHARED_EVENT},
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLCommandQueue, MTLDevice, MTLSharedEvent, MTLTexture, MTLTextureType};
use wgpu::{
    Adapter, Backends, CommandBuffer, Device, DeviceDescriptor, Extent3d, Instance, Queue, Texture, TextureDescriptor, TextureDimension,
    TextureFormat, TextureUsages, TextureUses,
    hal::{self, Adapter as _, Queue as _},
};

use crate::Result;

/// Which queue the source came to draw on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrangement {
    /// The viewer's own: one queue, and no signal between the two.
    Shared,
    /// One of the source's: each frame carries a signal.
    Own,
}

/// A device and queue for a source, on its host's GPU device.
#[derive(Debug, Clone)]
pub struct Gpu {
    pub device: Device,
    pub queue: Queue,
    pub arrangement: Arrangement,
}

/// # Safety
/// `raw` is null or a live object of `T`'s protocol.
unsafe fn retain<T: objc2::Message>(raw: *mut T) -> Result<Retained<T>> {
    // SAFETY: the caller's guarantee.
    unsafe { Retained::retain(raw) }.ok_or_else(|| "the host gave a null handle".into())
}

impl Gpu {
    /// Open wgpu on the host's device, and on its queue if it shares one.
    ///
    /// wgpu makes its queues with room for 4096 command buffers and relies on
    /// that to report running out. A viewer that shares a queue it made with
    /// Metal's default of 64 can instead find a thread waiting in Metal.
    ///
    /// # Safety
    /// The host's handles are Metal's, from [`Host`] of a running source.
    pub unsafe fn open(host: &Host, desc: &DeviceDescriptor<'_>) -> Result<Self> {
        // SAFETY: the caller's guarantee.
        let wanted = unsafe { retain(host.device() as *mut ProtocolObject<dyn MTLDevice>) }?;
        let adapter = pollster::block_on(Instance::default().enumerate_adapters(Backends::METAL))
            .into_iter()
            .find(|adapter| {
                // SAFETY: only the device's identity is read.
                unsafe { adapter.as_hal::<hal::api::Metal>() }
                    .is_some_and(|adapter| adapter.raw_device().registryID() == wanted.registryID())
            })
            .ok_or("wgpu does not offer the host's Metal device")?;
        let Some(queue) = host.queue() else {
            let (device, queue) = pollster::block_on(adapter.request_device(desc))?;
            return Ok(Self {
                device,
                queue,
                arrangement: Arrangement::Own,
            });
        };
        // SAFETY: the caller's guarantee, and the adapter is this device's.
        let (device, queue) = unsafe { open_on_queue(&adapter, queue, desc) }?;
        Ok(Self {
            device,
            queue,
            arrangement: Arrangement::Shared,
        })
    }

    /// The `id<MTLCommandQueue>` wgpu submits to.
    #[must_use]
    pub fn raw_queue(&self) -> *mut c_void {
        // SAFETY: only the handle's identity leaves the guard.
        unsafe { self.queue.as_hal::<hal::api::Metal>() }
            .map_or(std::ptr::null_mut(), |queue| std::ptr::from_ref(queue.as_raw()).cast_mut().cast())
    }
}

/// # Safety
/// `queue` is a live `id<MTLCommandQueue>` of the adapter's device.
unsafe fn open_on_queue(adapter: &Adapter, queue: NonNull<c_void>, desc: &DeviceDescriptor<'_>) -> Result<(Device, Queue)> {
    // SAFETY: the caller's guarantee.
    let raw = unsafe { retain(queue.as_ptr() as *mut ProtocolObject<dyn MTLCommandQueue>) }?;
    let mut open = {
        // SAFETY: the guard only opens a device.
        let hal = unsafe { adapter.as_hal::<hal::api::Metal>() }.ok_or("requires Metal")?;
        // SAFETY: create_device_from_hal below checks what was asked for.
        unsafe { hal.open(desc.required_features, &desc.required_limits, &desc.memory_hints) }?
    };
    // The queue wgpu opened goes unused.
    // SAFETY: the raw queue is retained and belongs to this device.
    open.queue = unsafe { hal::metal::Queue::queue_from_raw(raw, open.queue.get_timestamp_period()) };
    // SAFETY: opened from this adapter with the description's own features.
    Ok(unsafe { adapter.create_device_from_hal(open, desc) }?)
}

/// Kept until the GPU has raised it, and dropped on whichever thread finds out.
struct Event(#[expect(dead_code, reason = "held for its reference")] Retained<ProtocolObject<dyn MTLSharedEvent>>);
// SAFETY: Metal documents shared events as usable from any thread, and this
// one is only released.
unsafe impl Send for Event {}

/// The host's images as wgpu textures. One for each [`Gpu`].
pub struct Images {
    gpu: Gpu,
    generation: u64,
    textures: Vec<(u64, Texture)>,
}

impl Images {
    #[must_use]
    pub fn new(gpu: &Gpu) -> Self {
        Self {
            gpu: gpu.clone(),
            generation: 0,
            textures: Vec::new(),
        }
    }

    /// Draw one image: `encode` writes every pixel of the texture, in the last
    /// of the command buffers it returns, and these are submitted with the
    /// image's ready signal. The image may then be published.
    ///
    /// The texture is an attachment, a storage texture and a texture to
    /// sample. An sRGB view of it may be drawn into as well.
    ///
    /// # Safety
    /// `image` is for `request`, from the host this source's [`Gpu`] was
    /// opened on. The texture and its views are not used after `encode`
    /// returns, and nothing else submits to the queue during this call.
    pub unsafe fn draw(
        &mut self,
        request: &Request,
        image: &Image,
        encode: impl FnOnce(&Texture) -> Result<Vec<CommandBuffer>>,
    ) -> Result<()> {
        if image.handle_kind() != JS_NATIVE_HANDLE_MTL_TEXTURE {
            return Err("the host's images are not Metal textures".into());
        }
        if self.generation != image.generation() {
            self.generation = image.generation();
            self.textures.clear();
        }
        let index = match self.textures.iter().position(|(id, _)| *id == image.id()) {
            Some(index) => index,
            None => {
                // SAFETY: the caller's guarantee; the texture keeps its image.
                let texture = unsafe { wrap(&self.gpu.device, request, image) }?;
                self.textures.push((image.id(), texture));
                self.textures.len() - 1
            }
        };
        let commands = encode(&self.textures[index].1)?;
        if commands.is_empty() {
            return Err("nothing was encoded".into());
        }
        let signalled = if let Some((kind, event, value)) = image.ready() {
            if kind != JS_NATIVE_SYNC_MTL_SHARED_EVENT {
                return Err("the image's signal is not a Metal shared event".into());
            }
            // SAFETY: the image borrows its live event.
            let event = unsafe { retain(event as *mut ProtocolObject<dyn MTLSharedEvent>) }?;
            // The guard goes before the submission, which takes the signal.
            // SAFETY: the signal is staged, and nothing is submitted here.
            unsafe { self.gpu.queue.as_hal::<hal::api::Metal>() }
                .ok_or("requires Metal")?
                .add_signal_event(event.clone(), value);
            Some(Event(event))
        } else {
            None
        };
        self.gpu.queue.submit(commands).ok_or("no submission")?;
        if let Some(event) = signalled {
            // wgpu's command buffers do not keep what they use, and the host
            // may drop the image, with its event, once it is published.
            self.gpu.queue.on_submitted_work_done(move || drop(event));
        }
        Ok(())
    }
}

/// # Safety
/// `image` is a live Metal texture of the request's size and format, on the
/// device's own GPU.
unsafe fn wrap(device: &Device, request: &Request, image: &Image) -> Result<Texture> {
    let (format, srgb) = match request.pixel_format {
        jackstay_frame::PixelFormat::Rgba8Unorm => (TextureFormat::Rgba8Unorm, TextureFormat::Rgba8UnormSrgb),
        jackstay_frame::PixelFormat::Bgra8Unorm => (TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb),
        jackstay_frame::PixelFormat::Unknown => return Err("no such pixel format".into()),
    };
    let size = Extent3d {
        width: request.width,
        height: request.height,
        depth_or_array_layers: 1,
    };
    // SAFETY: the caller's guarantee.
    let raw = unsafe { retain(image.texture() as *mut ProtocolObject<dyn MTLTexture>) }?;
    // SAFETY: the raw texture is retained and is as described here.
    let texture = unsafe { hal::metal::Device::texture_from_raw(raw, format, MTLTextureType::Type2D, 1, 1, size.into(), None) };
    let mut usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
    if format == TextureFormat::Rgba8Unorm {
        // Storage of BGRA8 is an optional feature of wgpu's.
        usage |= TextureUsages::STORAGE_BINDING;
    }
    // SAFETY: created on this device. `true` keeps wgpu from clearing what it
    // cannot clear: the host's contract is that every pixel is written.
    Ok(unsafe {
        device.create_texture_from_hal::<hal::api::Metal>(
            texture,
            &TextureDescriptor {
                label: Some("Jackstay linked image"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage,
                view_formats: &[srgb],
                texture_binding_view_dimension: None,
            },
            TextureUses::UNINITIALIZED,
            true,
        )
    })
}
