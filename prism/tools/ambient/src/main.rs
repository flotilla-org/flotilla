//! Local Loom study. Fixed composition, no input or access to host state.
mod device;
mod live;
#[path = "../../../../jackstay/tools/wgpu-metal/metal_target.rs"]
mod metal_target;
mod surface;
use prism_loom::{Desk, Loom, block_on};
use prism_world::Renderer;
use std::{
    io::{self, Write},
    time::Instant,
};
use wgpu::*;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HD: bool = option_env!("LOOM_HD_HZ").is_some();
const WIDTH: u32 = if HD { 1920 } else { 640 };
const HEIGHT: u32 = if HD { 1080 } else { 360 };
const BYTES: usize = (WIDTH * HEIGHT * 4) as usize;
const FPS: u32 = match option_env!("LOOM_HD_HZ") {
    None => 12,
    Some(rate) => match rate.as_bytes() {
        b"60" => 60,
        b"100" => 100,
        _ => panic!("expected 60 or 100"),
    },
};
const FRAMES: u32 = 12 * FPS;

struct Shot {
    device: Device,
    queue: Queue,
    target: Texture,
    read: Buffer,
    renderer: Renderer,
    loom: Loom,
}

impl Shot {
    fn new() -> Result<Self> {
        let adapter = block_on(Instance::default().request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::LowPower,
            ..Default::default()
        }))?;
        let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
        let format = TextureFormat::Rgba8UnormSrgb;
        let mut options = Loom::options();
        options.shadow_size = Some(2048);
        let renderer = Renderer::with_options(&device, format, options);
        let loom = Loom::new(&device);
        let target = device.create_texture(&TextureDescriptor {
            label: Some("Ambient"),
            size: Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::TEXTURE_BINDING,
            view_formats: &[TextureFormat::Rgba8Unorm],
            texture_binding_view_dimension: None,
        });
        let read = device.create_buffer(&BufferDescriptor {
            label: Some("Ambient readback"),
            size: BYTES as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            device,
            queue,
            target,
            read,
            renderer,
            loom,
        })
    }

    fn encode(&mut self, index: u32) -> Result<CommandEncoder> {
        // Hold the shuttle. Sun through a passing cloud and drifting dust are
        // periodic, with different phases. Keep the fine shadows registered.
        let phase = (index % FRAMES) as f32 * std::f32::consts::TAU / FRAMES as f32;
        let (dust, sun) = phase.sin_cos();
        self.loom.seek(4.2);
        self.loom.moment.haze *= 1.0 + 0.28 * dust;
        self.renderer.light_colors.direct = [6.0 + 2.5 * sun, 3.8 + 1.7 * sun, 2.3 + 0.5 * sun];
        let mut desk = Desk {
            renderer: &mut self.renderer,
            device: &self.device,
            queue: &self.queue,
            target: &self.target.create_view(&Default::default()),
            size: [WIDTH, HEIGHT],
        };
        let mut e = self.device.create_command_encoder(&Default::default());
        self.loom.prepare(&mut desk, &mut e);
        if !self.loom.draw(&mut desk, &mut e, self.loom.camera) {
            return Err("Loom draw failed".into());
        }
        Ok(e)
    }

    fn frame(&mut self, index: u32) -> Result<Vec<u8>> {
        let mut e = self.encode(index)?;
        e.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH * 4),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.queue
            .submit([e.finish()])
            .ok_or("missing readback submission")?;
        self.read.slice(..).map_async(MapMode::Read, |_| {});
        self.device.poll(PollType::wait_indefinitely())?;
        let mut bytes = self.read.slice(..).get_mapped_range()?.to_vec();
        self.read.unmap();
        // A dark blue scrim in display space keeps the brightest silk subdued.
        for pixel in bytes.as_chunks_mut::<4>().0 {
            for (value, floor) in pixel.iter_mut().zip([6, 12, 20]) {
                *value = floor + *value / 3;
            }
            pixel[3] = 255;
        }
        Ok(bytes)
    }
}

fn export(count: u32) -> Result<()> {
    let start = Instant::now();
    let mut shot = Shot::new()?;
    let mut out = io::stdout().lock();
    let mut times = Vec::new();
    for index in 0..count {
        let tick = Instant::now();
        let frame = shot.frame(index)?;
        if index == 0 {
            eprintln!("first frame {:?}", start.elapsed());
        } else {
            times.push(tick.elapsed());
        }
        out.write_all(&frame)?;
    }
    if !times.is_empty() {
        times.sort();
        eprintln!(
            "warm median {:?}, p95 {:?}",
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "compare" => surface::compare(),
        [mode, name, owner] if mode == "metal" => live::metal(name, owner, live::Writer::Staged),
        [mode, name, owner] if mode == "direct" => live::metal(name, owner, live::Writer::Direct),
        [mode, name, owner] if mode == "bounded" => live::metal(name, owner, live::Writer::One),
        [mode, name, owner] if mode == "pipeline" => {
            live::metal(name, owner, live::Writer::Pipeline)
        }
        [mode, name, owner] if mode == "signaled" => {
            live::metal(name, owner, live::Writer::Signaled)
        }
        [mode, name, owner] if mode == "two" => live::metal(name, owner, live::Writer::Two),
        [mode, name, owner] if mode == "completed" => {
            live::metal(name, owner, live::Writer::Completed)
        }
        [mode] if mode == "still" => export(1),
        [mode] if mode == "loop" => export(FRAMES),
        [mode, name] if mode == "live" => live::serve(name),
        [mode, name] if mode == "leased" => live::leased(name),
        _ => Err("usage: prism-ambient still | loop | live NAME | leased NAME".into()),
    }
}
