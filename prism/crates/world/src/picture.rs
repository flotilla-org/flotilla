//! Texture coordinates and linear-light mipmaps for custom layers.
//! The caller owns decoding, worker scheduling and sampler policy.
use wgpu::*;

/// Optional coordinates for an indexed mesh with both textured and plain faces.
/// Record the textured vertices in creation order. Duplicate shared corners at
/// UV seams and material boundaries.
#[derive(Default)]
pub struct UvStream {
    ids: Vec<u32>,
    uv: Vec<[f32; 2]>,
}

impl UvStream {
    /// Vertex IDs must be strictly increasing.
    pub fn push(&mut self, vertex: u32, uv: [f32; 2]) {
        assert!(self.ids.last().is_none_or(|&last| last < vertex));
        self.ids.push(vertex);
        self.uv.push(uv);
    }

    /// Move textured vertices to the front without changing triangle order.
    /// Upload the result as a float2 storage array. Only textured vertices
    /// fetch from it, using the mesh-local vertex ID (base vertex zero).
    /// Pack before constructing other vertex-indexed data.
    pub fn pack<T>(self, vertices: &mut [T], indices: &mut [u32]) -> Box<[[f32; 2]]> {
        if let Some(&last) = self.ids.last() {
            assert!((last as usize) < vertices.len());
            if last as usize + 1 != self.ids.len() {
                // Ascending sources leave all later textured vertices intact.
                for (to, &from) in self.ids.iter().enumerate() {
                    vertices.swap(to, from as usize);
                }
                // Undo those swaps on the new IDs to find each old ID's destination.
                let mut destination: Vec<_> = (0..u32::try_from(vertices.len()).unwrap()).collect();
                for (to, &from) in self.ids.iter().enumerate().rev() {
                    destination.swap(to, from as usize);
                }
                for i in indices {
                    *i = destination[*i as usize];
                }
            }
        }
        self.uv.into_boxed_slice()
    }
}

/// The fourth channel is always linear, independent of sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alpha {
    /// Average the channel, e.g. a height field or an emission mask.
    Data,
    /// Approximate the base share of texels passing a half-alpha test.
    /// Bleed edge colours into the transparent area before filtering.
    Cutout,
}

/// A complete CPU-side pyramid, including the original level.
pub struct MipChain {
    width: u32,
    height: u32,
    levels: Vec<Vec<u8>>,
}

impl MipChain {
    /// Tightly packed rows, straight alpha. Returns None for a byte count
    /// mismatch or if either dimension is not a power of two.
    pub fn from_srgba8(width: u32, height: u32, base: Vec<u8>, alpha: Alpha) -> Option<Self> {
        let len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if !width.is_power_of_two() || !height.is_power_of_two() || base.len() != len {
            return None;
        }
        let linear: Vec<f32> = (0..256)
            .map(|i| i as f32 / 255.)
            .map(|c| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            })
            .collect();
        let code = |c: f32| {
            let c = if c <= 0.003_130_8 {
                c * 12.92
            } else {
                1.055 * c.powf(1. / 2.4) - 0.055
            };
            (c * 255. + 0.5) as u8
        };
        let mut level: Vec<[f32; 4]> = base
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                [
                    linear[p[0] as usize],
                    linear[p[1] as usize],
                    linear[p[2] as usize],
                    p[3] as f32 / 255.,
                ]
            })
            .collect();
        let goal = (alpha == Alpha::Cutout).then(|| cover(&level, 1.));

        let mut out = vec![base];
        let (mut w, mut h) = (width as usize, height as usize);
        while w > 1 || h > 1 {
            let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
            level = (0..nw * nh)
                .map(|i| {
                    let (x, y) = (i % nw * 2, i / nw * 2);
                    let at = |x: usize, y: usize| level[y * w + x];
                    let right = (x + 1).min(w - 1);
                    let below = (y + 1).min(h - 1);
                    let four = [at(x, y), at(right, y), at(x, below), at(right, below)];
                    std::array::from_fn(|c| four.iter().map(|p| p[c]).sum::<f32>() * 0.25)
                })
                .collect();
            (w, h) = (nw, nh);
            // Apply coverage only when encoding. Feeding the scaled bytes back
            // into the next average would compound clipping and quantisation.
            let mut scale = 1.;
            if let Some(goal) = goal.filter(|_| w.min(h) >= 4) {
                let (mut lo, mut hi) = (0.5, 4.);
                for _ in 0..10 {
                    scale = (lo + hi) * 0.5;
                    if cover(&level, scale) < goal {
                        lo = scale;
                    } else {
                        hi = scale;
                    }
                }
            }
            out.push(
                level
                    .iter()
                    .flat_map(|p| {
                        [
                            code(p[0]),
                            code(p[1]),
                            code(p[2]),
                            ((p[3] * scale).min(1.) * 255. + 0.5) as u8,
                        ]
                    })
                    .collect(),
            );
        }
        Some(Self {
            width,
            height,
            levels: out,
        })
    }

    /// sRGB RGBA8 bytes in order from full resolution to 1×1.
    pub fn levels(&self) -> &[Vec<u8>] {
        &self.levels
    }
}

/// Share of a cut-out that stays solid.
fn cover(pixels: &[[f32; 4]], scale: f32) -> f32 {
    pixels.iter().filter(|p| p[3] * scale > 0.5).count() as f32 / pixels.len() as f32
}

/// Queue each pyramid as one layer, in input order. Returns None for
/// empty, mismatched or oversized arrays before creating a GPU resource.
/// Bind the result as a filterable 2D array, even for a single picture.
pub fn upload_array(d: &Device, q: &Queue, chains: &[MipChain]) -> Option<TextureView> {
    let first = chains.first()?;
    let (width, height) = (first.width, first.height);
    let layers = u32::try_from(chains.len()).ok()?;
    let limits = d.limits();
    if width.max(height) > limits.max_texture_dimension_2d
        || layers > limits.max_texture_array_layers
        || chains
            .iter()
            .any(|chain| (chain.width, chain.height) != (width, height))
    {
        return None;
    }
    let texture = d.create_texture(&TextureDescriptor {
        label: Some("Surfaces"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        },
        mip_level_count: first.levels.len() as u32,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (layer, mips) in chains.iter().enumerate() {
        for (mip, data) in mips.levels.iter().enumerate() {
            let w = (width >> mip).max(1);
            q.write_texture(
                TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: mip as u32,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer as u32,
                    },
                    aspect: TextureAspect::All,
                },
                data,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: None,
                },
                Extent3d {
                    width: w,
                    height: (height >> mip).max(1),
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    Some(texture.create_view(&TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_prepacked_meshes_retain_vertex_ids() {
        for count in 0..=3 {
            let mut vertices = *b"abc";
            let mut indices = [2, 0, 1];
            let mut stream = UvStream::default();
            for i in 0..count {
                stream.push(i, [0., 1.]);
            }
            let uv = stream.pack(&mut vertices, &mut indices);
            assert_eq!(uv.len(), count as usize);
            assert_eq!(vertices, *b"abc");
            assert_eq!(indices, [2, 0, 1]);
        }
    }

    #[test]
    fn mixed_faces_keep_draw_order_and_independent_uvs() {
        let mut vertices = *b"abcdefghi";
        let mut indices = [0, 5, 6, 1, 2, 4, 5, 6, 8, 4, 7, 1];
        let before = indices.map(|i| vertices[i as usize]);
        let mut stream = UvStream::default();
        for i in [1, 2, 4, 7] {
            stream.push(i, [i as f32, -2.5]);
        }
        let uv = stream.pack(&mut vertices, &mut indices);
        assert_eq!(indices.map(|i| vertices[i as usize]), before);
        assert_eq!(&vertices[..uv.len()], b"bceh");
        for (i, &coord) in uv.iter().enumerate() {
            assert_eq!(coord, [(vertices[i] - b'a') as f32, -2.5]);
        }
    }

    #[test]
    fn rejects_incomplete_or_unsupported_rows() {
        for (w, h, len) in [
            (0, 1, 0),
            (3, 1, 12),
            (1, 3, 12),
            (2, 1, 7),
            (2, 1, 9),
            (1 << 31, 1 << 31, 0),
        ] {
            assert!(MipChain::from_srgba8(w, h, vec![0; len], Alpha::Data).is_none());
        }
    }

    #[test]
    fn straight_colour_averages_in_linear_light_even_on_the_last_axis() {
        for (width, height) in [(8, 2), (2, 8)] {
            let mut base = vec![0; 64];
            base[32..].fill(255);
            let chain = MipChain::from_srgba8(width, height, base.clone(), Alpha::Data).unwrap();
            assert_eq!(chain.levels()[0], base);
            assert_eq!(
                chain.levels().iter().map(Vec::len).collect::<Vec<_>>(),
                [64, 16, 8, 4]
            );
            assert_eq!(chain.levels()[3], [188, 188, 188, 128]);
        }
    }

    #[test]
    fn cutout_adjusts_coverage_without_changing_colour_or_biasing_the_tail() {
        // Each 2×2 block contains a single solid texel. The top row of
        // blocks has enough opacity to restore the original quarter coverage.
        let mut pixels = [10, 100, 230, 0].repeat(64);
        for y in (0..8).step_by(2) {
            for x in (0..8).step_by(2) {
                pixels[(8 * y + x) * 4 + 3] = if y == 0 { 255 } else { 128 };
            }
        }
        let data = MipChain::from_srgba8(8, 8, pixels.clone(), Alpha::Data).unwrap();
        let cut = MipChain::from_srgba8(8, 8, pixels, Alpha::Cutout).unwrap();
        let solid = |bytes: &[u8]| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] >= 128)
                .count()
        };
        assert_eq!(solid(&cut.levels()[0]), 16);
        assert_eq!(solid(&data.levels()[1]), 0);
        assert_eq!(solid(&cut.levels()[1]), 4);
        assert!(cut.levels()[1]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[..3] == [10, 100, 230]));
        assert_eq!(cut.levels()[2..], data.levels()[2..]);
    }
}
