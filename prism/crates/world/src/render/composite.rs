//! Retain a single lens's develop inputs until all overlays are ready.
//! Secondary lenses reuse the frame uniform, so save it in command order.
use super::*;

pub(super) struct Composite {
    uniform: Buffer,
    group: BindGroup,
    image: Option<BindGroup>,
    armed: bool,
}

impl Composite {
    pub(super) fn capture(
        &mut self,
        encoder: &mut CommandEncoder,
        frame: &Buffer,
        image: &BindGroup,
    ) -> bool {
        if !std::mem::take(&mut self.armed) {
            return false;
        }
        encoder.copy_buffer_to_buffer(frame, 0, &self.uniform, 0, size_of::<Frame>() as u64);
        self.image = Some(image.clone());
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
            }
        });
        slot.armed = true;
        slot.image = None;
    }

    /// Invoke before any observer can consume a request skipped by the primary.
    pub fn take_develop(&mut self) -> Option<(RenderPipeline, BindGroup, BindGroup)> {
        let slot = self.composite.as_mut()?;
        slot.armed = false;
        Some((
            self.finish.pipeline.clone(),
            slot.group.clone(),
            slot.image.take()?,
        ))
    }

    pub fn composite_timestamp(&mut self) -> Option<RenderPassTimestampWrites<'_>> {
        self.adaptive.as_mut()?.mark("Prism composite", true)
    }
}
