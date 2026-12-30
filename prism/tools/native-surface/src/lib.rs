//! Single-window lifecycle for standalone tools. The caller owns the event
//! loop, device requirements, render commands, scene clock and redraw policy.
use std::sync::Arc;
use wgpu::*;
use winit::{dpi::PhysicalSize, window::Window};

#[cfg(all(feature = "display", target_os = "macos"))]
pub mod receipts;

pub struct WindowSurface {
    #[cfg(all(feature = "display", target_os = "macos"))]
    probe: Option<receipts::Display>,
    instance: Instance,
    window: Arc<Window>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    pub device: Device,
    pub queue: Queue,
}

impl WindowSurface {
    pub async fn open(
        window: Window,
        requirements: impl FnOnce(&Adapter) -> DeviceDescriptor<'static>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let window = Arc::new(window);
        let instance = Instance::default();
        #[cfg(all(feature = "display", target_os = "macos"))]
        let (probe, surface) = if std::env::var_os("PRISM_PRESENT_TRACE").is_some() {
            let (display, surface) = receipts::Display::open(&instance, &window, true, false);
            (Some(display), surface)
        } else {
            (None, instance.create_surface(window.clone())?)
        };
        #[cfg(not(all(feature = "display", target_os = "macos")))]
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?;
        let (device, queue) = adapter.request_device(&requirements(&adapter)).await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("unsupported window surface")?;
        let formats = surface.get_capabilities(&adapter).formats;
        config.format = [TextureFormat::Bgra8UnormSrgb, TextureFormat::Rgba8UnormSrgb]
            .into_iter()
            .find(|f| formats.contains(f))
            .unwrap_or(config.format);
        config.present_mode = PresentMode::Fifo;
        let info = adapter.get_info();
        eprintln!("{} · {:?} · {:?}", info.name, info.backend, config.format);
        let mut host = Self {
            #[cfg(all(feature = "display", target_os = "macos"))]
            probe,
            instance,
            window,
            surface,
            device,
            queue,
            config,
        };
        host.resize(size);
        Ok(host)
    }

    #[cfg(all(feature = "display", target_os = "macos"))]
    pub fn probe(&self) -> Option<&receipts::Display> {
        self.probe.as_ref()
    }

    pub fn window(&self) -> &Window {
        &self.window
    }
    pub fn format(&self) -> TextureFormat {
        self.config.format
    }
    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.config.width = size.width;
        self.config.height = size.height;
        if !self.size().contains(&0) {
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Submit all commands inside draw. Returns false for a skipped redraw.
    pub fn present(&mut self, draw: impl FnOnce(&Device, &Queue, &TextureView, [u32; 2])) -> bool {
        if self.size().contains(&0) {
            return false;
        }
        let (frame, refresh) = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(frame) => (frame, false),
            CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => return false,
            CurrentSurfaceTexture::Outdated => {
                self.resize(self.window.inner_size());
                return false;
            }
            CurrentSurfaceTexture::Lost => {
                #[cfg(all(feature = "display", target_os = "macos"))]
                if let Some(probe) = &self.probe {
                    self.surface = probe.surface(&self.instance);
                    self.resize(self.window.inner_size());
                    return false;
                }
                self.surface = self
                    .instance
                    .create_surface(self.window.clone())
                    .expect("recreate surface");
                self.resize(self.window.inner_size());
                return false;
            }
            CurrentSurfaceTexture::Validation => panic!("invalid surface acquisition"),
        };
        let view = frame.texture.create_view(&Default::default());
        draw(&self.device, &self.queue, &view, self.size());
        drop(view);
        self.window.pre_present_notify();
        self.queue.present(frame);
        if refresh {
            self.resize(self.window.inner_size());
        }
        true
    }
}
