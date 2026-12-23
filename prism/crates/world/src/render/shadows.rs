//! One prepared world fixes the light, geometry, poses and course. The only
//! remaining difference between sunlight passes is which console casts.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Casters {
    All,
    Station(u32),
}

#[derive(Debug, PartialEq)]
pub(super) struct Plan {
    pub(super) alternate: bool,
    draw: bool,
}

#[derive(Default)]
pub(super) struct Shadows {
    first: Option<Casters>,
    second: Option<Casters>,
    pub(super) alternate: Option<(TextureView, Vec<BindGroup>)>,
}

impl Shadows {
    pub(super) fn invalidate(&mut self) {
        self.first = None;
        self.second = None;
    }

    pub(super) fn release(&mut self) {
        self.second = None;
        self.alternate = None;
    }

    // Pin the first observer's map. Further stations share one scratch slot.
    fn select(&mut self, casters: Casters) -> Plan {
        let alternate = self.first.is_some_and(|first| first != casters);
        let slot = if alternate {
            &mut self.second
        } else {
            &mut self.first
        };
        let draw = slot.replace(casters) != Some(casters);
        Plan { alternate, draw }
    }
}

pub(super) struct Lighting<'a> {
    pub(super) map: &'a TextureView,
    pub(super) groups: &'a [BindGroup],
    pub(super) draw: bool,
}

impl Lighting<'_> {
    pub(super) fn group<'a>(&'a self, pass: &'a Pass) -> &'a BindGroup {
        match pass.shadow_group {
            Some(i) if !self.groups.is_empty() => &self.groups[i],
            _ => &pass.group,
        }
    }
}

impl Renderer {
    pub(super) fn plan_shadow(
        &mut self,
        d: &Device,
        station: Option<u32>,
        study: bool,
        reuse: bool,
    ) -> Plan {
        if reuse {
            return Plan {
                alternate: false,
                draw: false,
            };
        }
        // A study can replace a proxy with a procedural surface per lens.
        if study {
            self.shadows.invalidate();
            return Plan {
                alternate: false,
                draw: true,
            };
        }
        let plan = self
            .shadows
            .select(station.map_or(Casters::All, Casters::Station));
        if plan.alternate && self.shadows.alternate.is_none() {
            for capture in &mut self.extra_pairs {
                capture.alternate.clear();
            }
            let side = self.map.texture().width();
            let map = texture(d, side, side, DEPTH);
            let entries = bindings(
                &self.frame,
                &map,
                &self.sampling,
                &self.facing_color,
                &self.strips,
                &self.road_vehicles,
                #[cfg(feature = "equipment")]
                &self.receivers,
            );
            let groups = self
                .shadow_layouts
                .iter()
                .map(|(layout, count)| {
                    d.create_bind_group(&BindGroupDescriptor {
                        label: Some("Prism alternate sun"),
                        layout,
                        entries: &entries[..*count],
                    })
                })
                .collect();
            self.shadows.alternate = Some((map, groups));
        }
        plan
    }
}

pub(super) fn bindings<'a>(
    frame: &'a Buffer,
    map: &'a TextureView,
    sampling: &'a Sampling,
    facing_color: &'a TextureView,
    strips: &'a Buffer,
    vehicles: &'a Buffer,
    #[cfg(feature = "equipment")] receivers: &'a Buffer,
) -> [BindGroupEntry<'a>;
       7 + cfg!(feature = "equipment") as usize + cfg!(feature = "surface-map") as usize] {
    [
        BindGroupEntry {
            binding: 0,
            resource: frame.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 1,
            resource: BindingResource::TextureView(map),
        },
        BindGroupEntry {
            binding: 2,
            resource: BindingResource::Sampler(&sampling.shadow),
        },
        BindGroupEntry {
            binding: 6,
            resource: strips.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 7,
            resource: vehicles.as_entire_binding(),
        },
        #[cfg(feature = "equipment")]
        BindGroupEntry {
            binding: 5,
            resource: receivers.as_entire_binding(),
        },
        BindGroupEntry {
            binding: 3,
            resource: BindingResource::TextureView(facing_color),
        },
        BindGroupEntry {
            binding: 4,
            resource: BindingResource::Sampler(&sampling.linear),
        },
        #[cfg(feature = "surface-map")]
        BindGroupEntry {
            binding: 8,
            resource: BindingResource::TextureView(&sampling.display),
        },
    ]
}

impl Shadows {
    pub(super) fn lighting<'a>(
        &'a self,
        primary: &'a TextureView,
        Plan { alternate, draw }: Plan,
    ) -> Lighting<'a> {
        if alternate {
            let (map, groups) = self.alternate.as_ref().unwrap();
            Lighting { map, groups, draw }
        } else {
            Lighting {
                map: primary,
                groups: &[],
                draw,
            }
        }
    }
}

#[test]
fn station_order_and_invalidation() {
    use Casters::*;
    let mut plan = Shadows::default();
    let primary = Plan {
        alternate: false,
        draw: true,
    };
    let secondary = Plan {
        alternate: true,
        draw: true,
    };
    for first in [0, 1] {
        assert_eq!(plan.select(Station(first)), primary);
        assert_eq!(plan.select(Station(1 - first)), secondary);
        assert_eq!(
            plan.select(Station(first)),
            Plan {
                draw: false,
                ..primary
            }
        );
        assert_eq!(
            plan.select(Station(1 - first)),
            Plan {
                draw: false,
                ..secondary
            }
        );
        assert_eq!(plan.select(Station(2)), secondary);
        assert_eq!(plan.select(Station(1 - first)), secondary);
        plan.release();
        assert_eq!(plan.select(Station(1 - first)), secondary);
        plan.invalidate();
    }
    assert_eq!(plan.select(All), primary);
    assert_eq!(
        plan.select(All),
        Plan {
            draw: false,
            ..primary
        }
    );
}

fn upload(d: &Device, q: &Queue, dst: &mut Buffer, bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let grow = bytes.len() as u64 > dst.size();
    if grow {
        *dst = buffer(
            d,
            bytes.len().next_power_of_two() as u64,
            BufferUsages::STORAGE,
        );
    }
    q.write_buffer(dst, 0, bytes);
    grow
}

impl Renderer {
    #[cfg(feature = "equipment")]
    fn write_contacts(&mut self, d: &Device, q: &Queue, mesh: &Mesh) -> bool {
        let (grew, bytes) =
            super::receivers::update(d, q, &mut self.receivers, &mut self.contacts, mesh);
        self.surface_start = 1 + mesh.assemblies.len();
        self.contact_traffic.updates += 1;
        self.contact_traffic.writes += u64::from(bytes != 0);
        self.contact_traffic.queued_bytes += bytes as u64;
        self.contact_traffic.dense_bytes += std::mem::size_of_val(self.contacts.as_slice()) as u64;
        grew
    }

    #[cfg(feature = "equipment")]
    pub(super) fn refresh_materials(&mut self, d: &Device, q: &Queue, mesh: &Mesh) {
        let before = self.contact_traffic.writes;
        if self.write_contacts(d, q, mesh) {
            self.refresh_sampling(d);
        }
        if before != self.contact_traffic.writes {
            self.invalidate_resolves();
            self.lens_offset = 0;
            self.first_lens_pending = true;
        }
    }

    /// One immutable lighting snapshot for all cameras, including alternate
    /// shadow maps. Refresh bindings once across table growth and atlas changes.
    pub(super) fn prepare_lighting(&mut self, d: &Device, q: &Queue, mesh: &Mesh) {
        let changed = upload(d, q, &mut self.strips, bytemuck::cast_slice(&mesh.lights));
        let changed = upload(
            d,
            q,
            &mut self.road_vehicles,
            bytemuck::cast_slice(&mesh.road_vehicles),
        ) || changed;
        #[cfg(feature = "equipment")]
        let changed = self.write_contacts(d, q, mesh) || changed;
        if !self.resize_facing(d, !mesh.pairs.is_empty()) && !changed {
            return;
        }
        self.refresh_sampling(d);
    }

    pub(super) fn refresh_sampling(&mut self, d: &Device) {
        self.shadows.release();
        for slot in &mut self.extra_pairs {
            slot.invalidate_tables();
        }
        let entries = bindings(
            &self.frame,
            &self.map,
            &self.sampling,
            &self.facing_color,
            &self.strips,
            &self.road_vehicles,
            #[cfg(feature = "equipment")]
            &self.receivers,
        );
        if let Some(resolver) = &mut self.surfels {
            resolver.refresh_lighting(d, &entries);
        }
        let passes = [
            &mut self.facing,
            &mut self.surface,
            &mut self.mirror,
            &mut self.bed,
        ]
        .into_iter()
        .chain(&mut self.panes)
        .chain(&mut self.reflected_panes);
        #[cfg(feature = "water")]
        let passes = passes
            .chain(&mut self.fluid_passes.mist)
            .chain(&mut self.fluid_passes.sheet_passes);
        for pass in passes {
            let (layout, count) = &self.shadow_layouts[pass.shadow_group.unwrap()];
            pass.group = d.create_bind_group(&BindGroupDescriptor {
                label: Some("Prism lighting tables"),
                layout,
                entries: &entries[..*count],
            });
        }
    }
}
