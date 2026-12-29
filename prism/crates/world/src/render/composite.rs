//! Retain a single lens's develop inputs until all overlays are ready.
//! Secondary lenses reuse the frame uniform, so save it in command order.
use super::*;

pub(super) struct Composite {
    uniform: Buffer,
    group: BindGroup,
    image: Option<(BindGroup, TextureView)>,
    armed: bool,
    region: Option<[u32; 4]>,
}

impl Composite {
    pub(super) fn region(&self, w: u32, h: u32) -> Option<[u32; 4]> {
        let [x, y, width, height] = self.region?;
        (self.armed
            && width > 0
            && height > 0
            && x.checked_add(width)? <= w
            && y.checked_add(height)? <= h)
            .then_some([x, y, width, height])
    }

    pub(super) fn capture(
        &mut self,
        encoder: &mut CommandEncoder,
        frame: &Buffer,
        image: &OpticalImage,
    ) -> bool {
        if !std::mem::take(&mut self.armed) {
            return false;
        }
        encoder.copy_buffer_to_buffer(frame, 0, &self.uniform, 0, size_of::<Frame>() as u64);
        self.image = Some((image.develop.clone(), image.lit.clone()));
        true
    }
}

impl Renderer {
    /// The caller must finish the output on this encoder before any other
    /// primary view. Overlays must use separate resolve attachments.
    pub fn defer_develop(&mut self, device: &Device) {
        let slot = self.composite.get_or_insert_with(|| {
            let uniform = buffer(device, size_of::<Frame>() as u64, BufferUsages::UNIFORM);
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("Retained main lens"),
                layout: &self.finish.pipeline.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                }],
            });
            Composite {
                uniform,
                group,
                image: None,
                armed: false,
                region: None,
            }
        });
        slot.region = None;
        slot.armed = true;
        slot.image = None;
    }

    /// Like defer_develop, but only the specified rectangle of the linear
    /// result may be sampled via take_deferred_hdr. Include any filter
    /// footprint in [x, y, width, height] in top-left texture pixels.
    /// Shadows and secondary rays retain full coverage. Complex resolves
    /// and invalid bounds fall back to full shading.
    pub fn defer_hdr_region(&mut self, device: &Device, region: [u32; 4]) {
        self.defer_develop(device);
        if let Some(slot) = &mut self.composite {
            slot.region = Some(region);
        }
    }

    /// Invoke before any observer can consume a request skipped by the primary.
    pub fn take_develop(&mut self) -> Option<(RenderPipeline, BindGroup, BindGroup)> {
        let slot = self.composite.as_mut()?;
        slot.armed = false;
        Some((
            self.finish.pipeline.clone(),
            slot.group.clone(),
            slot.image.take()?.0,
        ))
    }

    /// Consume a deferred single lens as scene-linear colour, before the
    /// output transform. This is the resolved attachment, including any
    /// custom layer chain. Encode its use before reusing this renderer.
    /// Mutually exclusive with take_develop for the same request.
    pub fn take_deferred_hdr(&mut self) -> Option<TextureView> {
        let slot = self.composite.as_mut()?;
        slot.armed = false;
        Some(slot.image.take()?.1)
    }

    pub fn composite_timestamp(&mut self) -> Option<RenderPassTimestampWrites<'_>> {
        self.adaptive.as_mut()?.mark("Prism composite")
    }
}
