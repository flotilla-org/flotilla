//! Camera-independent depth and radiance for the two facing flanks and the sea.
use super::*;

use crate::FacingPair;
use std::mem::offset_of;

pub(super) struct Capture {
    pair: FacingPair,
    color: TextureView,
    frame: Buffer,
    primary: Vec<BindGroup>,
    pub(super) alternate: Vec<BindGroup>,
}

impl Capture {
    pub(super) fn invalidate_tables(&mut self) {
        self.primary.clear();
        self.alternate.clear();
    }
}

pub(super) struct Bindings<'a> {
    pub(super) ranges: &'a [Vec<(u32, u32, usize)>; 2],
    pub(super) extras: &'a [Capture],
    pub(super) lighting: &'a shadows::Lighting<'a>,
}

impl Bindings<'_> {
    pub(super) fn bind(&self, r: &mut RenderPass<'_>, pass: &Pass, owner: usize) {
        let group = match (owner, pass.shadow_group) {
            (0, _) | (_, None) => self.lighting.group(pass),
            (_, Some(i)) => {
                let capture = &self.extras[owner - 1];
                if self.lighting.groups.is_empty() {
                    &capture.primary[i]
                } else {
                    &capture.alternate[i]
                }
            }
        };
        r.set_bind_group(0, group, &[]);
    }

    // Dynamic fittings and CPU-expanded kits can occupy disjoint ranges.
    // Preserve submission order, including overlapping transparent surfaces.
    pub(super) fn draw(
        &self,
        r: &mut RenderPass<'_>,
        pass: &Pass,
        glass: bool,
        range: std::ops::Range<u32>,
    ) {
        let mut start = range.start;
        for &(lo, hi, owner) in &self.ranges[glass as usize] {
            if lo >= range.end {
                break;
            }
            if hi <= start {
                continue;
            }
            if lo > start {
                r.draw_indexed(start..lo, 0, 0..1);
            }
            self.bind(r, pass, owner);
            r.draw_indexed(start.max(lo)..hi.min(range.end), 0, 0..1);
            self.bind(r, pass, 0);
            start = hi;
        }
        if start < range.end {
            r.draw_indexed(start..range.end, 0, 0..1);
        }
    }
}

impl Renderer {
    /// One 640-square flank view above a 640-square sea view per pair.
    /// Rebind only when crossing between an empty and a populated scene.
    pub(super) fn resize_facing(&mut self, d: &Device, active: bool) -> bool {
        if active == self.facing_depth.is_some() {
            return false;
        }
        self.facing_color = if active {
            texture(d, 640, 1280, HDR)
        } else {
            texture(d, 1, 1, HDR)
        };
        self.facing_depth = active.then(|| attachment(d, 640, 1280, DEPTH, 1));
        true
    }

    pub(super) fn prepare_pairs(&mut self, d: &Device, q: &Queue, mesh: &Mesh) {
        for ranges in &mut self.pair_ranges {
            ranges.clear();
        }
        self.extra_pairs
            .truncate(mesh.pairs.len().saturating_sub(1));
        for (i, pair) in mesh.pairs.iter().skip(1).enumerate() {
            if self.extra_pairs.len() == i {
                self.extra_pairs.push(Capture {
                    pair: *pair,
                    frame: buffer(d, size_of::<Frame>() as u64, BufferUsages::UNIFORM),
                    color: texture(d, 640, 1280, HDR),
                    primary: Vec::new(),
                    alternate: Vec::new(),
                });
            }
            for [lo, hi] in pair.spans {
                if hi > lo {
                    self.pair_ranges[0].push((lo, hi, i + 1));
                }
            }
            let [lo, hi] = pair.glass;
            if hi > lo {
                self.pair_ranges[1].push((lo, hi, i + 1));
            }
            let slot = &mut self.extra_pairs[i];
            slot.pair = *pair;
            let values = [pair.centers[0], pair.centers[1], pair.lateral];
            q.write_buffer(
                &slot.frame,
                offset_of!(Frame, centers) as u64,
                bytemuck::cast_slice(&values),
            );
        }
        for ranges in &mut self.pair_ranges {
            ranges.sort_unstable();
        }
    }

    // Copy the final lens (including GPU camera corrections) around the
    // pair-specific probe data. The ordinary one-pair path does no copies.
    pub(super) fn sync_pairs(&mut self, d: &Device, e: &mut CommandEncoder, alternate: bool) {
        let before = offset_of!(Frame, centers) as u64;
        let after = offset_of!(Frame, livery) as u64;
        for slot in &mut self.extra_pairs {
            e.copy_buffer_to_buffer(&self.frame, 0, &slot.frame, 0, before);
            e.copy_buffer_to_buffer(
                &self.frame,
                after,
                &slot.frame,
                after,
                size_of::<Frame>() as u64 - after,
            );
            let (map, groups) = if alternate {
                (
                    &self.shadows.alternate.as_ref().unwrap().0,
                    &mut slot.alternate,
                )
            } else {
                (&self.map, &mut slot.primary)
            };
            if groups.is_empty() {
                let entries = bindings(
                    &slot.frame,
                    map,
                    &self.sampling,
                    &slot.color,
                    &self.strips,
                    &self.road_vehicles,
                    #[cfg(feature = "equipment")]
                    &self.receivers,
                );
                for (layout, count) in &self.shadow_layouts {
                    groups.push(d.create_bind_group(&BindGroupDescriptor {
                        label: Some("Prism local facing camera"),
                        layout,
                        entries: &entries[..*count],
                    }));
                }
            }
        }
    }

    pub(super) fn capture_surfaces(
        &self,
        e: &mut CommandEncoder,
        water: [u32; 2],
        faces: &Bindings<'_>,
        layers: &[&mut dyn Layer],
    ) {
        for owner in 0..=self.extra_pairs.len() {
            let (pair, color) = if owner == 0 {
                (&self.pair, &self.facing_color)
            } else {
                let slot = &self.extra_pairs[owner - 1];
                (&slot.pair, &slot.color)
            };
            let mut r = e.begin_render_pass(&RenderPassDescriptor {
                label: Some("Prism facing surfaces"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: self.facing_depth.as_ref().expect("prepared capture depth"),
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            r.set_pipeline(&self.facing.pipeline);
            faces.bind(&mut r, &self.facing, owner);
            r.set_vertex_buffer(1, self.offsets.slice(..));
            if pair.lateral[3] < 0. {
                r.set_viewport(0., 640., 640., 640., 0., 1.);
                r.set_vertex_buffer(0, self.vertices.slice(..));
                r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
                r.draw_indexed(water[0]..water[1], 0, 0..1);
                if pair.centers[0][3] == 0. {
                    continue;
                }
            }
            r.set_viewport(0., 0., 640., 640., 0., 1.);
            self.parts.draw_flanks(&mut r, false, owner);
            self.parts.draw_flanks(&mut r, true, owner);
            r.set_vertex_buffer(0, self.vertices.slice(..));
            r.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
            for [start, end] in pair.spans {
                if end > start {
                    r.draw_indexed(start..end, 0, 0..1);
                }
            }
            let [lo, hi] = pair.glass;
            if hi > lo {
                r.set_index_buffer(self.glazing.slice(..), IndexFormat::Uint32);
                r.draw_indexed(lo..hi, 0, 0..1);
            }
            for layer in layers.iter().filter(|l| l.casts_facing()) {
                for lane in 0..2 {
                    let y = lane as u32 * 320;
                    r.set_viewport(0., y as f32, 640., 320., 0., 1.);
                    r.set_scissor_rect(0, y, 640, 320);
                    layer.facing(probe(pair, owner, lane), &mut r);
                }
            }
        }
    }
}

// Match projectFacing in facing.slang, with a separate viewport per lane.
fn probe(pair: &FacingPair, owner: usize, lane: usize) -> FacingCapture {
    let lateral = glam::Vec4::from_array(pair.lateral).truncate();
    let center = glam::Vec4::from_array(pair.centers[lane]).truncate();
    let row = |axis: Vec3, offset: f32| axis.extend(offset - axis.dot(center));
    FacingCapture {
        pair: owner,
        lane,
        view_projection: glam::Mat4::from_cols(
            row(lateral.cross(Vec3::Y) * 0.4, 0.),
            row(Vec3::Y * 0.8, 0.),
            row(lateral * if lane == 0 { -0.25 } else { 0.25 }, 0.5),
            glam::Vec4::W,
        )
        .transpose(),
    }
}

#[cfg(all(test, feature = "performance"))]
impl Renderer {
    pub(crate) fn check_facing_targets(&self, count: usize) {
        let size = self.facing_color.texture().size();
        assert_eq!(self.extra_pairs.len(), count.saturating_sub(1));
        if count == 0 {
            assert_eq!((size.width, size.height), (1, 1));
            assert!(self.facing_depth.is_none());
        } else {
            assert_eq!((size.width, size.height), (640, 1280));
            assert_eq!(self.facing_depth.as_ref().unwrap().texture().size(), size);
            for capture in &self.extra_pairs {
                assert_eq!(capture.color.texture().size(), size);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn flank_coordinates_match_atlas_depth() {
    let pair = FacingPair {
        centers: [[-2., 1., 0., 1.], [2., 1., 0., 1.]],
        lateral: [1., 0., 0., 1.],
        ..Default::default()
    };
    for (lane, x) in [(0, -1.), (1, 1.)] {
        let clip = probe(&pair, 0, lane).view_projection * glam::vec4(x, 2.25, -2.5, 1.);
        assert_eq!(clip, glam::vec4(-1., 1., 0.25, 1.));
    }
}

#[test]
#[ignore = "requires GPU"]
fn releasing_audience_unbinds_the_alternate_sun_from_facing_pairs() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut renderer = Renderer::new(&d, TextureFormat::Rgba8Unorm);
    let mesh = Mesh {
        pairs: vec![FacingPair::default(); 2],
        ..Default::default()
    };
    renderer.prepare_lighting(&d, &q, &mesh);
    renderer.prepare_pairs(&d, &q, &mesh);
    let mut e = d.create_command_encoder(&Default::default());
    let primary = renderer.plan_shadow(&d, Some(0), false, false);
    renderer.sync_pairs(&d, &mut e, primary.alternate);
    assert!(renderer.shadows.alternate.is_none());
    for _ in 0..2 {
        let other = renderer.plan_shadow(&d, Some(1), false, false);
        assert!(other.alternate);
        renderer.sync_pairs(&d, &mut e, other.alternate);
        assert!(renderer.shadows.alternate.is_some());
        assert!(!renderer.extra_pairs[0].alternate.is_empty());
        renderer.release_audience();
        let capture = &renderer.extra_pairs[0];
        assert!(capture.alternate.is_empty());
        assert!(!capture.primary.is_empty());
        assert!(renderer.shadows.alternate.is_none());
    }
    q.submit([e.finish()]);
    d.poll(PollType::wait_indefinitely()).unwrap();
}
