use super::*;

/// Logical target bytes at one internal resolution, shared by all lenses
/// using it. Stored includes sampled attachments, even after invalidation.
/// Transient attachments can be tile-local on supporting hardware.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LensTargets {
    pub extent: [u32; 2],
    pub stored_bytes: u64,
    pub transient_bytes: u64,
}

/// The first lens of a prepared snapshot can swap the two size slots.
/// Neither slot is permanently associated with a view role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserverTargets {
    pub first: LensTargets,
    pub second: Option<LensTargets>,
    pub shadow_bytes: u64,
}

impl Renderer {
    /// Inspect the current optical and sunlight targets without a device poll.
    /// Counts each owned texture once at tightly packed size, including all
    /// samples. Excludes external outputs, effect-private resources, buffers,
    /// in-flight references, alignment and driver overhead. This is a snapshot
    /// of logical capacity, not GPU residency or cumulative allocation traffic.
    pub fn observer_targets(&self) -> ObserverTargets {
        ObserverTargets {
            first: self.views.targets(),
            second: self.audience.as_ref().map(Views::targets),
            shadow_bytes: bytes(&self.map)
                + self
                    .shadows
                    .alternate
                    .as_ref()
                    .map_or(0, |(map, _)| bytes(map)),
        }
    }
}

// All optics and shadow targets are single-layer, single-mip, uncompressed.
fn packed(extent: [u32; 2], format: TextureFormat, samples: u32) -> u64 {
    let texel = format.block_copy_size(None).expect("sized optical format");
    u64::from(extent[0]) * u64::from(extent[1]) * u64::from(samples) * u64::from(texel)
}

fn bytes(view: &TextureView) -> u64 {
    let t = view.texture();
    debug_assert_eq!((t.depth_or_array_layers(), t.mip_level_count()), (1, 1));
    debug_assert_eq!(t.format().block_dimensions(), (1, 1));
    packed([t.width(), t.height()], t.format(), t.sample_count())
}

impl Views {
    fn targets(&self) -> LensTargets {
        let image = self.image.lit.texture();
        let mut result = LensTargets {
            extent: [image.width(), image.height()],
            ..Default::default()
        };
        let mut count = |view: &TextureView| {
            if view
                .texture()
                .usage()
                .contains(TextureUsages::TRANSIENT_ATTACHMENT)
            {
                result.transient_bytes += bytes(view);
            } else {
                result.stored_bytes += bytes(view);
            }
        };
        count(&self.image.lit);
        for image in [&self.spare, &self.layered].into_iter().flatten() {
            count(&image.lit);
        }
        count(&self.ms_depth);
        if let Some(color) = &self.ms_color {
            count(color);
        }
        if let Some(water) = &self.water {
            count(&water.mirror);
            count(&water.bed);
            count(&water.depth);
        }
        if let Some(field) = &self.axial {
            count(&field.image);
        }
        result
    }
}

#[test]
fn counts_all_samples_and_large_targets() {
    assert_eq!(packed([512, 288], HDR, 1), 1_179_648);
    assert_eq!(packed([512, 288], DEPTH, 4), 2_359_296);
    assert_eq!(packed([16384, 16384], HDR, 4), 1 << 33);
}
