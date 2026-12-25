//! Offline RGBA capture. Callers own the device, clock, camera and scene.
//! Readback waits for completion and must stay off the live presentation path.
use std::{
    error::Error,
    io::Write,
    process::{Command, Stdio},
    time::Instant,
};
use wgpu::*;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

pub struct Capture {
    target: Texture,
    read: Buffer,
    row: u32,
}

impl Capture {
    pub fn new(d: &Device, w: u32, h: u32) -> Self {
        let format = FORMAT;
        let target = d.create_texture(&TextureDescriptor {
            label: Some("Film"),
            size: Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let row = (w * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let read = d.create_buffer(&BufferDescriptor {
            label: Some("Film"),
            size: u64::from(row) * u64::from(h),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { target, read, row }
    }

    pub fn view(&self) -> TextureView {
        self.target.create_view(&Default::default())
    }

    /// Append the copy after any scene commands already in this encoder.
    pub fn write(
        &self,
        d: &Device,
        q: &Queue,
        mut encoder: CommandEncoder,
        sink: &mut dyn Write,
    ) -> Result<()> {
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.row),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        q.submit([encoder.finish()]);
        let slice = self.read.slice(..);
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        slice.map_async(MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        d.poll(PollType::wait_indefinitely())?;
        recv.recv()??;
        let result = (|| -> Result<()> {
            let data = slice.get_mapped_range()?;
            for line in data.chunks_exact(self.row as usize) {
                sink.write_all(&line[..self.target.width() as usize * 4])?;
            }
            Ok(())
        })();
        self.read.unmap();
        result
    }

    /// The scene has already submitted its render work.
    pub fn collect(&self, d: &Device, q: &Queue, pixels: &mut Vec<u8>) -> Result<()> {
        pixels.clear();
        self.write(d, q, d.create_command_encoder(&Default::default()), pixels)
    }

    pub fn still(&self, path: &str, rgba: &[u8]) -> Result<()> {
        let (w, h) = (self.target.width(), self.target.height());
        if rgba.len() != w as usize * h as usize * 4 {
            return Err("unexpected RGBA frame size".into());
        }
        std::fs::write(path, png(w, h, rgba))?;
        Ok(())
    }

    fn raw_input(&self, rate: impl std::fmt::Display) -> Command {
        let program = std::env::var_os("FFMPEG").unwrap_or_else(|| "ffmpeg".into());
        let mut cmd = Command::new(program);
        cmd.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{}x{}", self.target.width(), self.target.height()),
            "-r",
            &rate.to_string(),
            "-i",
            "-",
        ]);
        cmd
    }

    /// Stream a single frame through FFmpeg or a raw comparison tool
    /// selected by FFMPEG. The output path remains the final argument.
    pub fn pipe_still(
        &self,
        path: &str,
        render: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        encode(self.raw_input(1).arg(path), render)
    }

    /// Accept raw RGBA frames. Close stdin and reap the encoder even on a failed draw.
    pub fn movie(
        &self,
        path: &str,
        rate: impl std::fmt::Display,
        crf: &str,
        audio: Option<(&str, f64)>,
        render: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let mut cmd = self.raw_input(rate);
        if let Some((file, start)) = audio {
            cmd.args([
                "-ss",
                &start.to_string(),
                "-i",
                file,
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-shortest",
            ]);
        }
        cmd.args([
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "slow",
            "-crf",
            crf,
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-movflags",
            "+faststart",
            path,
        ]);
        encode(&mut cmd, render)
    }
}

fn encode(cmd: &mut Command, render: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let mut child = cmd.stdin(Stdio::piped()).spawn()?;
    let rendered = render(child.stdin.as_mut().expect("piped stdin"));
    let status = child.wait()?;
    rendered?;
    if !status.success() {
        return Err(format!("ffmpeg exited with {status}").into());
    }
    Ok(())
}

/// Wall time through GPU completion, excluding readback. Returns median and p95 in ms.
pub fn benchmark(d: &Device, frames: usize, mut shoot: impl FnMut()) -> Result<[f64; 2]> {
    if frames == 0 {
        return Err("benchmark requires at least one sample".into());
    }
    let mut times = Vec::with_capacity(frames);
    for i in 0..frames + 30 {
        let start = Instant::now();
        shoot();
        d.poll(PollType::wait_indefinitely())?;
        if i >= 30 {
            times.push(start.elapsed().as_secs_f64() * 1e3);
        }
    }
    times.sort_by(f64::total_cmp);
    Ok([frames / 2, frames * 95 / 100].map(|i| times[i]))
}
/// Uncompressed deflate blocks keep this free of dependencies.
fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let crc = |bytes: &[u8]| {
        !bytes.iter().fold(!0u32, |c, &b| {
            (0..8).fold(c ^ u32::from(b), |c, _| {
                (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
            })
        })
    };
    let mut raw = Vec::with_capacity(rgba.len() + h as usize);
    for line in rgba.chunks(w as usize * 4) {
        raw.push(0);
        raw.extend(line);
    }
    let mut data = vec![0x78, 1];
    let blocks = raw.chunks(65535).count();
    for (i, block) in raw.chunks(65535).enumerate() {
        let n = block.len() as u16;
        data.push(u8::from(i + 1 == blocks));
        data.extend(n.to_le_bytes());
        data.extend((!n).to_le_bytes());
        data.extend(block);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &x| {
        let a = (a + u32::from(x)) % 65521;
        (a, (b + a) % 65521)
    });
    data.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    for (tag, body) in [(b"IHDR", &head), (b"IDAT", &data), (b"IEND", &Vec::new())] {
        let chunk = [&tag[..], body].concat();
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(&chunk);
        out.extend(crc(&chunk).to_be_bytes());
    }
    out
}
