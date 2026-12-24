//! What a platform supplies to show the overview. See the README's "The seam".
use std::error::Error;
use wgpu::{
    CommandEncoder, Device, Extent3d, PollType, Queue, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
    TextureView,
};

/// One window's platform. A [`Layer`](crate::Layer) moves it to the thread
/// that draws, where every method runs. Only [`show`](Host::show) is called on
/// the window's thread, so it has no `self`: what it needs is in `Window`.
///
/// The host also passes `Layer::open` a wake callback, and holds a
/// [`Lease`](crate::Lease) for as long as its GPU reads an image it showed.
pub trait Host: Send + 'static {
    /// An image the renderer draws into and the window samples: a texture of
    /// the host's own API, or one imported from it. The layer keeps a few and
    /// draws into one again only when no lease on it is left.
    type Target: Send + Sync + 'static;

    /// What [`show`](Host::show) needs of the window.
    type Window;

    /// The device and queue to draw with. Called once, before anything else.
    fn open(&mut self) -> Result<(Device, Queue), Box<dyn Error>>;

    fn format(&self) -> TextureFormat {
        TextureFormat::Rgba8UnormSrgb
    }

    fn target(&mut self, device: &Device, size: [u32; 2]) -> Result<Self::Target, Box<dyn Error>>;

    /// The view the renderer draws into.
    fn view(&self, target: &Self::Target) -> TextureView;

    /// Submit the drawing of `target`, and return once the window may sample
    /// it. The default waits for the GPU. A host that hands the window a fence
    /// or a semaphore with its target can return sooner.
    fn finish(&mut self, device: &Device, queue: &Queue, encoder: CommandEncoder, _target: &Self::Target) -> Result<(), Box<dyn Error>> {
        queue.submit([encoder.finish()]);
        device.poll(PollType::wait_indefinitely())?;
        Ok(())
    }

    /// Show a finished image in the frame the window is building, and say
    /// whether it was shown. Picks and labels follow the image on screen, so
    /// they move to this one only on `true`.
    fn show(target: &Self::Target, window: &mut Self::Window) -> bool;
}

/// A target for a host whose window can sample wgpu's own texture.
pub fn texture(device: &Device, [width, height]: [u32; 2], format: TextureFormat) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("Wheelhouse overview"),
        size: Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}
