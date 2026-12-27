//! Local Loom study. Fixed composition, no input or access to host state.
mod live;
#[path = "../../../../jackstay/tools/wgpu-metal/metal_target.rs"]
mod metal_target;
mod surface;
use prism_loom::{
    ambient::{Ambient, AmbientTime},
    block_on,
};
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
    scene: Ambient,
}

fn moment(index: u32) -> AmbientTime {
    AmbientTime::new(4.2, index.into(), std::num::NonZeroU32::new(FPS).unwrap())
}

impl Shot {
    fn new() -> Result<Self> {
        let adapter = block_on(Instance::default().request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::LowPower,
            ..Default::default()
        }))?;
        let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
        let scene = Ambient::new(&device);
        Ok(Self {
            device,
            queue,
            scene,
        })
    }

    fn encode(&mut self, time: AmbientTime, dst: &Texture) -> Result<CommandEncoder> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.scene
            .encode(&self.device, &self.queue, &mut encoder, dst, time)?;
        Ok(encoder)
    }

    fn submit(&mut self, index: u32, dst: &Texture) -> Result<SubmissionIndex> {
        let encoder = self.encode(moment(index), dst)?;
        self.queue
            .submit([encoder.finish()])
            .ok_or_else(|| "missing output submission".into())
    }
}

struct Readback {
    target: Texture,
    read: Buffer,
}

impl Readback {
    fn new(device: &Device, [width, height]: [u32; 2]) -> Self {
        let target = device.create_texture(&TextureDescriptor {
            label: Some("Ambient readback target"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let read = device.create_buffer(&BufferDescriptor {
            label: Some("Ambient readback"),
            size: u64::from(Self::stride(width)) * u64::from(height),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { target, read }
    }

    fn stride(width: u32) -> u32 {
        (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT)
    }

    fn capture(&self, shot: &mut Shot, time: AmbientTime) -> Result<Vec<u8>> {
        let mut e = shot.encode(time, &self.target)?;
        let stride = Self::stride(self.target.width());
        e.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        shot.queue
            .submit([e.finish()])
            .ok_or("missing readback submission")?;
        self.read.slice(..).map_async(MapMode::Read, |_| {});
        shot.device.poll(PollType::wait_indefinitely())?;
        let mut bytes = self.read.slice(..).get_mapped_range()?.to_vec();
        self.read.unmap();
        let row = self.target.width() as usize * 4;
        if row != stride as usize {
            for y in 1..self.target.height() as usize {
                let start = y * stride as usize;
                bytes.copy_within(start..start + row, y * row);
            }
            bytes.truncate(row * self.target.height() as usize);
        }
        Ok(bytes)
    }
}

struct CpuShot {
    shot: Shot,
    readback: Readback,
}

impl CpuShot {
    fn new() -> Result<Self> {
        let shot = Shot::new()?;
        let readback = Readback::new(&shot.device, [WIDTH, HEIGHT]);
        Ok(Self { shot, readback })
    }

    fn frame(&mut self, index: u32) -> Result<Vec<u8>> {
        self.readback.capture(&mut self.shot, moment(index))
    }
}

fn export(count: u32) -> Result<()> {
    let start = Instant::now();
    let mut shot = CpuShot::new()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Metal device"]
    fn resize_and_seek_match_fresh_instances() -> Result<()> {
        let mut running = Shot::new()?;
        let time = moment(0);
        let mut first = None;
        for size in [[640, 360], [317, 199], [640, 360]] {
            let output = Readback::new(&running.device, size);
            let pixels = output.capture(&mut running, time)?;
            assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
            assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p != &pixels[..4]));

            let mut fresh = Shot {
                device: running.device.clone(),
                queue: running.queue.clone(),
                scene: Ambient::new(&running.device),
            };
            let reference = Readback::new(&fresh.device, size);
            assert!(
                pixels == reference.capture(&mut fresh, time)?,
                "size {size:?}"
            );
            if size == [640, 360] {
                assert!(pixels == *first.get_or_insert_with(|| pixels.clone()));
            }
            assert!(pixels != output.capture(&mut running, moment(FRAMES / 4))?);
            let moving = AmbientTime::new(5.0, 0, std::num::NonZeroU32::MIN);
            assert!(pixels != output.capture(&mut running, moving)?);
            assert!(pixels == output.capture(&mut running, moment(FRAMES))?);
        }
        Ok(())
    }
}
