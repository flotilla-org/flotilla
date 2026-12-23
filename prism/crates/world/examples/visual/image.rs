//! Opaque RGB images: PNG files, reduction and the measured difference.
use crate::gpu::Check;
use std::{fs::File, io::BufReader, path::Path};

/// Views are compared as means of cells this many pixels on a side. A driver
/// may place an edge or a droplet a fraction of a pixel away from another
/// driver's. Averaging leaves that at a few levels and keeps whole-pixel errors.
pub const CELL: u32 = 4;
/// A cell further than this from its reference, in levels of 255, is off.
pub const OFF: u8 = 24;

pub struct Image {
    pub size: [u32; 2],
    pub rgb: Vec<[u8; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Difference {
    /// Mean absolute difference over every channel, in levels of 255.
    pub mean: f64,
    /// Percentage of cells with a channel more than [`OFF`] from the reference.
    pub off: f64,
}

impl Image {
    pub fn from_rgba(size: [u32; 2], rgba: &[u8]) -> Self {
        let rgb = rgba.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]);
        Self {
            size,
            rgb: rgb.collect(),
        }
    }

    /// The mean of each [`CELL`] square. The size must be a multiple of it.
    pub fn reduced(&self) -> Self {
        assert!(self.size.iter().all(|n| n.is_multiple_of(CELL)));
        let [width, height] = self.size.map(|n| n / CELL);
        let cell = |x: u32, y: u32| {
            std::array::from_fn(|channel| {
                let sum: u32 = (0..CELL * CELL)
                    .map(|i| {
                        let (x, y) = (x * CELL + i % CELL, y * CELL + i / CELL);
                        u32::from(self.rgb[(y * self.size[0] + x) as usize][channel])
                    })
                    .sum();
                ((sum + CELL * CELL / 2) / (CELL * CELL)) as u8
            })
        };
        Self {
            size: [width, height],
            rgb: (0..width * height)
                .map(|i| cell(i % width, i / width))
                .collect(),
        }
    }

    /// None when the sizes differ.
    pub fn difference(&self, reference: &Self) -> Option<Difference> {
        if self.size != reference.size {
            return None;
        }
        let (mut sum, mut off) = (0, 0);
        for (a, b) in self.rgb.iter().zip(&reference.rgb) {
            let apart: [u8; 3] = std::array::from_fn(|i| a[i].abs_diff(b[i]));
            sum += apart.iter().map(|&n| u64::from(n)).sum::<u64>();
            off += u32::from(apart.iter().any(|&n| n > OFF));
        }
        let cells = self.rgb.len() as f64;
        Some(Difference {
            mean: sum as f64 / (3. * cells),
            off: 100. * f64::from(off) / cells,
        })
    }

    /// The reference, this image and their difference eight times over, in a row.
    pub fn beside(&self, reference: &Self) -> Self {
        let [width, height] = self.size;
        let mut rgb = Vec::with_capacity(3 * self.rgb.len());
        for (a, b) in self
            .rgb
            .chunks_exact(width as usize)
            .zip(reference.rgb.chunks_exact(width as usize))
        {
            rgb.extend(b);
            rgb.extend(a);
            rgb.extend(a.iter().zip(b).map(|(a, b)| {
                std::array::from_fn::<_, 3, _>(|i| a[i].abs_diff(b[i]).saturating_mul(8))
            }));
        }
        Self {
            size: [3 * width, height],
            rgb,
        }
    }

    pub fn write(&self, path: &Path) -> Check<()> {
        let mut encoder = png::Encoder::new(File::create(path)?, self.size[0], self.size[1]);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::High);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(self.rgb.as_flattened())?;
        Ok(writer.finish()?)
    }

    pub fn read(path: &Path) -> Check<Self> {
        let mut reader = png::Decoder::new(BufReader::new(File::open(path)?)).read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().ok_or("PNG too large")?];
        let info = reader.next_frame(&mut bytes)?;
        if (info.color_type, info.bit_depth) != (png::ColorType::Rgb, png::BitDepth::Eight) {
            return Err(format!("{} is not 8-bit RGB", path.display()).into());
        }
        Ok(Self {
            size: [info.width, info.height],
            rgb: bytes.as_chunks::<3>().0.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(size: [u32; 2], level: u8) -> Image {
        Image {
            size,
            rgb: vec![[level; 3]; (size[0] * size[1]) as usize],
        }
    }

    // A reduced pixel is the mean of its own cell and of no other.
    #[test]
    fn a_cell_is_the_mean_of_its_own_pixels() {
        let mut image = flat([3 * CELL, 2 * CELL], 0);
        // Half of the last cell in the first row.
        for y in 0..CELL {
            for x in 0..CELL / 2 {
                image.rgb[(y * 3 * CELL + 2 * CELL + x) as usize] = [200, 100, 0];
            }
        }
        let reduced = image.reduced();
        assert_eq!(reduced.size, [3, 2]);
        let mut wanted = vec![[0; 3]; 6];
        wanted[2] = [100, 50, 0];
        assert_eq!(reduced.rgb, wanted);
    }

    // The mean covers all channels. A cell is off only beyond OFF, in either
    // direction, and one channel is enough.
    #[test]
    fn differences_count_every_channel_and_only_far_cells() {
        let reference = flat([10, 10], 100);
        let mut image = flat([10, 10], 100);
        let same = Difference { mean: 0., off: 0. };
        assert_eq!(image.difference(&reference), Some(same));
        image.rgb[0] = [100, 100 + OFF, 100];
        assert_eq!(image.difference(&reference).unwrap().off, 0.);
        image.rgb[1] = [100, 100, 100 + OFF + 1];
        image.rgb[2] = [100 - OFF - 1, 100, 100];
        let difference = image.difference(&reference).unwrap();
        assert_eq!(difference.off, 2.);
        assert_eq!(difference.mean, f64::from(3 * u32::from(OFF) + 2) / 300.);
        assert_eq!(image.difference(&flat([5, 20], 100)), None);
    }
}
