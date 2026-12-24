use crate::{Assembly, Mesh, PanelContacts};
use glam::Vec3;
use std::{mem::size_of, sync::Arc};
// Compare the same shader receiver order with different CPU stores. Keep
// the shipping Assembly and its public fields unchanged during this trial.
mod mixed {
    use super::*;
    use crate::JointPose;
    use prism_core::instances::{InstanceId, Instances};
    use std::{collections::HashMap, hint::black_box, time::Instant};

    // Same fields as Assembly without panel support. The payload is the
    // variable here, with the same model, position and palette in every run.
    struct Placement<C> {
        source: Arc<Mesh>,
        translation: Vec3,
        palette: Vec<JointPose>,
        extra: C,
    }

    #[derive(Default)]
    struct Store<C> {
        items: Instances<Placement<C>>,
        panels: HashMap<InstanceId, PanelContacts>,
    }

    trait Receiver: Sized {
        fn attach(
            id: InstanceId,
            panels: &mut HashMap<InstanceId, PanelContacts>,
            value: Option<PanelContacts>,
        ) -> Self;
        fn read(
            &self,
            id: InstanceId,
            panels: &HashMap<InstanceId, PanelContacts>,
        ) -> PanelContacts;
    }
    impl Receiver for PanelContacts {
        fn attach(
            _: InstanceId,
            _: &mut HashMap<InstanceId, PanelContacts>,
            v: Option<PanelContacts>,
        ) -> Self {
            v.unwrap_or_default()
        }
        fn read(&self, _: InstanceId, _: &HashMap<InstanceId, PanelContacts>) -> PanelContacts {
            *self
        }
    }
    impl Receiver for Option<Box<PanelContacts>> {
        fn attach(
            _: InstanceId,
            _: &mut HashMap<InstanceId, PanelContacts>,
            v: Option<PanelContacts>,
        ) -> Self {
            v.map(Box::new)
        }
        fn read(&self, _: InstanceId, _: &HashMap<InstanceId, PanelContacts>) -> PanelContacts {
            self.as_deref().copied().unwrap_or_default()
        }
    }
    impl Receiver for () {
        fn attach(
            id: InstanceId,
            panels: &mut HashMap<InstanceId, PanelContacts>,
            v: Option<PanelContacts>,
        ) {
            if let Some(panel) = v {
                panels.insert(id, panel);
            }
        }
        fn read(
            &self,
            id: InstanceId,
            panels: &HashMap<InstanceId, PanelContacts>,
        ) -> PanelContacts {
            panels.get(&id).copied().unwrap_or_default()
        }
    }
    impl<C: Receiver + Default> Store<C> {
        fn mount(&mut self, mesh: &Arc<Mesh>, n: usize, panel: bool) -> InstanceId {
            let id = self
                .items
                .mount(
                    &n.to_string(),
                    Placement {
                        source: mesh.clone(),
                        translation: Vec3::X * n as f32,
                        palette: Vec::new(),
                        extra: C::default(),
                    },
                )
                .unwrap();
            let value = panel.then(|| {
                let mut p = PanelContacts::default();
                p.dials[0] = [n as f32, 2., 3., 4.];
                p
            });
            self.items.get_mut(id).unwrap().extra = C::attach(id, &mut self.panels, value);
            id
        }
        fn pack(&self, dst: &mut Vec<PanelContacts>) {
            dst.clear();
            dst.push(PanelContacts::default());
            dst.extend(
                self.items
                    .entries()
                    .map(|(id, item)| item.extra.read(id, &self.panels)),
            );
        }
    }
    fn trial<C: Receiver + Default>(
        count: usize,
        stride: usize,
        samples: usize,
    ) -> Vec<PanelContacts> {
        let mesh = Arc::new(Mesh::default());
        let mut store = Store::<C>::default();
        let ids: Vec<_> = (0..count)
            .map(|i| store.mount(&mesh, i, i % stride == 0))
            .collect();
        let mut packed = Vec::with_capacity(count + 1);
        store.pack(&mut packed);
        for (i, entry) in packed[1..].iter().enumerate() {
            assert_eq!(entry.dials[0][2], if i % stride == 0 { 3. } else { 0. });
        }
        if samples > 0 {
            let mut ns = [0; 9];
            for t in &mut ns {
                let start = Instant::now();
                for _ in 0..samples {
                    black_box(&store).pack(&mut packed);
                    black_box(&packed);
                }
                *t = start.elapsed().as_nanos() / samples as u128;
            }
            ns.sort();
            eprintln!(
                "stride {stride} placement {} keyed {} median packing ns {}",
                size_of::<Placement<C>>(),
                store.panels.len(),
                ns[4]
            );
        }
        store.items.swap_order(ids[0], ids[count - 1]).unwrap();
        store.pack(&mut packed);
        assert_eq!(packed[count].dials[0][2], 3.);
        let old = store.items.remove(ids[0]).unwrap();
        store.panels.remove(&ids[0]);
        assert!(Arc::ptr_eq(&old.source, &mesh) && old.palette.is_empty());
        assert_eq!(old.translation, Vec3::ZERO);
        let fresh = store.mount(&mesh, 0, false);
        assert_ne!(ids[0], fresh);
        assert!(store.items.get(ids[0]).is_none());
        store.pack(&mut packed);
        assert_eq!(packed[count], PanelContacts::default());
        assert_eq!(packed.capacity(), count + 1);
        packed
    }
    fn compare(count: usize, samples: usize) {
        assert_eq!(size_of::<Placement<PanelContacts>>(), size_of::<Assembly>());
        for stride in [64, 8, 1] {
            let inline = trial::<PanelContacts>(count, stride, samples);
            assert_eq!(
                inline,
                trial::<Option<Box<PanelContacts>>>(count, stride, samples)
            );
            assert_eq!(inline, trial::<()>(count, stride, samples));
        }
    }
    #[test]
    fn contact_order_survives_reordering_and_name_reuse() {
        compare(128, 0);
    }
    #[test]
    #[ignore = "release packing measurement"]
    fn mixed_packing_cost() {
        compare(1024, 256);
    }
}

fn scene(count: usize) -> Mesh {
    let mut scene = Mesh::default();
    let source = Arc::new(Mesh::default());
    for n in 0..count {
        let mut contacts = PanelContacts::default();
        if n % 8 == 0 {
            contacts.dials[0] = [n as f32, 2., 3., 4.];
        }
        scene
            .assemblies
            .mount(
                &n.to_string(),
                Assembly {
                    source: source.clone(),
                    translation: Vec3::X * n as f32,
                    palette: vec![],
                    contacts,
                },
            )
            .unwrap();
    }
    scene
}

#[test]
#[ignore = "requires Metal"]
fn dense_reference_matches_resident_table_after_edits() -> Result<(), Box<dyn std::error::Error>> {
    use wgpu::*;
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = crate::block_on(adapter.request_device(&Default::default()))?;
    let stride = size_of::<PanelContacts>();
    let mut dst = super::buffer(
        &d,
        stride as u64,
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let mut cache = Vec::new();
    let mut check =
        |mesh: &Mesh, grew: bool, rows: usize| -> Result<(), Box<dyn std::error::Error>> {
            let expected: Vec<_> = std::iter::once(mesh.panel_contacts)
                .chain(mesh.assemblies.iter().map(|m| m.contacts))
                .chain(mesh.surface_contacts.iter().copied())
                .collect();
            let bytes = bytemuck::cast_slice::<_, u8>(&expected);
            assert_eq!(
                super::receivers::update(&d, &q, &mut dst, &mut cache, mesh),
                (grew, rows * stride)
            );
            let read = d.create_buffer(&BufferDescriptor {
                label: None,
                size: bytes.len() as u64,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut e = d.create_command_encoder(&Default::default());
            e.copy_buffer_to_buffer(&dst, 0, &read, 0, read.size());
            q.submit([e.finish()]);
            read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely())?;
            let data = read.slice(..).get_mapped_range()?;
            assert!(bytes == &data[..]);
            Ok(())
        };
    let mut m = scene(0);
    m.panel_contacts.sliders[0][0] = -0.;
    check(&m, false, 1)?;
    check(&m, false, 0)?;
    m = scene(1024);
    m.panel_contacts.sliders[0][0] = -0.;
    check(&m, true, 1025)?;
    check(&m, false, 0)?;
    let a = m.assemblies.resolve("0").unwrap();
    let b = m.assemblies.resolve("1023").unwrap();
    m.assemblies.get_mut(a).unwrap().contacts.dials[1][0] = f32::from_bits(0x7fc00001);
    check(&m, false, 1)?;
    check(&m, false, 0)?;
    m.assemblies.swap_order(a, b).unwrap();
    check(&m, false, 1024)?;
    let mut removed = m.assemblies.remove(a).unwrap();
    check(&m, false, 0)?;
    removed.contacts = PanelContacts::default();
    let new = m.assemblies.mount("0", removed).unwrap();
    assert_ne!(new, a);
    check(&m, false, 1)?;
    m.panel_contacts.sliders[0][0] = 0.;
    check(&m, false, 1)?;
    m.assemblies.remove(b).unwrap();
    // Panels at 8 through 1016 shift one slot to the left.
    check(&m, false, 1016 - 8 + 2)?;
    // Two authored plates sharing the binding with the original assemblies.
    let strip = crate::contact::Footprint::rect([1., 2.], [3., 4.], 5.);
    m.contact_surface(&[strip; 21]);
    m.contact_surface(&[strip]);
    check(&m, false, 5)?;
    check(&m, false, 0)?;
    m.clear_contact_surfaces();
    check(&m, false, 0)?;
    m.contact_surface(&[strip]);
    check(&m, false, 1)?;
    Ok(())
}

#[test]
#[ignore = "release CPU comparison, excludes GPU submission"]
fn steady_and_changing_snapshots() {
    use std::{hint::black_box, time::Instant};
    let a = scene(1024);
    let mut b = scene(1024);
    let mut table = Vec::with_capacity(1025);
    for edits in [0, 1, 1024] {
        for (_, item) in b.assemblies.entries_mut().take(edits) {
            item.contacts.sliders[0][1] = 1.;
        }
        let mut ns = [Vec::with_capacity(9), Vec::with_capacity(9)];
        for i in 0..9 {
            for pass in 0..2 {
                let cached = (pass + i) % 2;
                super::receivers::refresh(&mut table, &b);
                let start = Instant::now();
                for frame in 0..256 {
                    let mesh = black_box([&a, &b][frame % 2]);
                    if cached == 0 {
                        table.clear();
                        table.push(mesh.panel_contacts);
                        table.extend(mesh.assemblies.iter().map(|p| p.contacts));
                    } else {
                        black_box(super::receivers::refresh(&mut table, mesh));
                    }
                    black_box(&table);
                }
                ns[cached].push(start.elapsed().as_nanos() / 256);
            }
        }
        for samples in &mut ns {
            samples.sort_unstable();
        }
        eprintln!(
            "edits {edits} pack ns full {} retained {}",
            ns[0][4], ns[1][4]
        );
    }
}

#[test]
fn per_occurrence_materials_follow_order_and_expire_on_replacement() {
    let mut model = Mesh::default();
    let slot = model.panel_palette(&[[0.; 4]]);
    let mut lit = model.material_table();
    let held = lit.clone();
    lit.set_panel_palette(slot, &[[1.; 4]]);
    let source = Arc::new(model);
    let mount = || Assembly {
        source: source.clone(),
        translation: Vec3::ZERO,
        palette: Vec::new(),
        contacts: Default::default(),
    };
    let mut world = Mesh::default();
    let a = world.assemblies.mount("a", mount()).unwrap();
    let b = world.assemblies.mount("b", mount()).unwrap();
    let mut cache = Vec::new();
    let mut update = |world: &Mesh| super::receivers::refresh(&mut cache, world);
    assert_eq!(update(&world), 0..5);
    assert!(world.set_mounted_materials(a, Some(&lit)));
    assert_eq!(update(&world), 3..4);
    assert!(world.set_mounted_materials(b, Some(&held)));
    assert!(update(&world).is_empty());
    world.assemblies.swap_order(a, b).unwrap();
    assert_eq!(update(&world), 3..5);
    let new_a = world.assemblies.replace(a, mount()).unwrap();
    assert!(!world.set_mounted_materials(a, Some(&lit)));
    assert_eq!(update(&world), 4..5);
    let mut foreign = Mesh::default();
    foreign.panel_palette(&[[0.; 4]]);
    assert!(!world.set_mounted_materials(new_a, Some(&foreign.material_table())));
    assert!(world.set_mounted_materials(new_a, Some(&lit)));
    assert_eq!(update(&world), 4..5);
    assert!(world.set_mounted_materials(new_a, None));
    assert_eq!(update(&world), 4..5);
}
