//! Offline cross-repository probe. See README.md.
use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh, Renderer, Sun};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, io, path::Path};
use wgpu::*;
use wheelhouse_core::{
    overview::{self, OverviewEntry, OverviewStep, SceneOptions, ViewMode, Zoom},
    presentation::Presented,
    EntityRef, PlacementKey, WorkspaceId,
};

fn step(kind: &str, id: &str) -> OverviewStep {
    let entity = EntityRef::new("cargo", kind, id.to_owned());
    OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: id.to_owned() }
}

fn quad(m: &mut Mesh, p: [Vec3; 4], c: Vec3, e: f32) {
    let i = m.vertices.len() as u32;
    let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize();
    for a in p {
        m.vertex(a, n, c, 0.73, e, 0.);
    }
    m.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
}
fn slab(m: &mut Mesh, p: Vec3, w: f32, d: f32, h: f32, c: Vec3, e: f32) {
    let x = Vec3::X * w * 0.5;
    let z = Vec3::Z * d * 0.5;
    let y = Vec3::Y * h;
    let corners = [p - x - z, p - x + z, p + x + z, p + x - z];
    quad(m, corners.map(|a| a + y), c, e);
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        quad(m, [a, b, b + y, a + y], c * 0.5, e * 0.4);
    }
}
pub struct Project<'a> {
    pub name: &'a str,
    pub packages: usize,
    pub local: usize,
    pub dependencies: usize,
}

pub struct Link {
    pub project: String,
    pub detail: String,
    pub face: [Vec3; 4],
}

/// Called once per layout. The same projections drive both the renderer and hit regions.
pub fn run(
    mut compose: impl FnMut(&mut Mesh, &[Project<'_>], f32, &mut Camera) -> Result<Vec<Link>, Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args_os().nth(1).expect("output directory");
    let out = Path::new(&out);
    fs::create_dir_all(out)?;
    let metadata: Value = serde_json::from_reader(io::stdin())?;
    let root = Path::new(metadata["workspace_root"].as_str().unwrap());
    let mut entries = Vec::new();
    let mut info = BTreeMap::new();
    for p in metadata["packages"].as_array().unwrap() {
        let name = p["name"].as_str().unwrap();
        let project = Path::new(p["manifest_path"].as_str().unwrap()).strip_prefix(root)?.iter().next().unwrap().to_str().unwrap();
        let mut key = 0u128;
        for b in name.bytes() {
            key = key.wrapping_mul(257).wrapping_add(u128::from(b));
        }
        let workspace_id = WorkspaceId::from_bytes(key.to_le_bytes());
        let deps = p["dependencies"].as_array().unwrap();
        let local = deps.iter().filter(|d| d["path"].is_string()).count();
        assert!(info.insert(workspace_id, (name, project, deps.len(), local)).is_none());
        entries.push(OverviewEntry {
            section: "Cargo".into(),
            path: vec![step("project", project), step("crate", name)],
            unplaced: false,
            workspace_id,
            presented: Presented::default(),
        });
    }
    let layout = overview::logical_layout(&entries, &[], None, &Default::default());
    let mut projects: Vec<_> = layout.groups.iter().map(|g| Project { name: &g.heading, packages: 0, local: 0, dependencies: 0 }).collect();
    for &(_, project, count, local) in info.values() {
        let group = projects.iter_mut().find(|g| g.name == project).unwrap();
        group.packages += 1;
        group.local += local;
        group.dependencies += count;
    }
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&device, format);
    let mut report = vec![];
    for (width, height) in [(1280, 768), (768, 1280)] {
        let aspect = width as f32 / height as f32;
        let scene = overview::scene(
            &layout,
            &SceneOptions { mode: ViewMode::Grid, aspect: aspect as f64, ..Default::default() },
            &Default::default(),
        );
        let map = scene.overview_camera(None, None, Some(Zoom::Fit));
        let origin = v(map.cx as f32, 0., -map.cy as f32);
        let scale = 7. / map.w as f32;
        let point = |x: f64, y: f64| (v(x as f32, 0., -y as f32) - origin) * scale;
        let mut mesh = Mesh::default();
        let ink = v(0.016, 0.028, 0.06);
        slab(&mut mesh, -Vec3::Y * 0.18, 25., 25., 0.12, ink, 0.);
        let palette = [
            v(0.04, 0.68, 0.9),
            v(0.3, 0.94, 0.56),
            v(1., 0.38, 0.05),
            v(0.72, 0.33, 1.),
            v(0.99, 0.12, 0.32),
            v(0.98, 0.77, 0.15),
            v(0.19, 0.46, 1.),
        ];
        for (i, g) in scene.groups.iter().enumerate() {
            let r = g.bounds;
            let p = (point(r.x0, r.y0) + point(r.x1, r.y1)) * 0.5;
            slab(
                &mut mesh,
                p - Vec3::Y * 0.05,
                r.width() as f32 * scale,
                r.height() as f32 * scale,
                0.045,
                ink + palette[i % 7] * 0.075,
                0.12,
            );
        }
        let mut tips = Vec::new();
        for t in &scene.tiles {
            let r = t.rect;
            let p = (point(r.x0, r.y0) + point(r.x1, r.y1)) * 0.5;
            let (name, project, count, local) = info[&t.workspace_id];
            let w = r.width() as f32 * scale;
            let d = r.height() as f32 * scale;
            let color = palette[t.group % 7];
            let h = d * (0.06 + 0.03 * (count as f32 + 1.).log2());
            slab(&mut mesh, p, w, d, h, ink + color * 0.16, 0.1);
            slab(&mut mesh, p + Vec3::Y * h, w * 0.91, d * 0.88, d * 0.015, ink, 0.12);
            let top = p + Vec3::Y * (h + 0.017 * d);
            for k in 0..count {
                let x = (k % 10) as f32;
                let z = (k / 10) as f32;
                let rows = count.div_ceil(10).max(3) as f32;
                let c = if k < local { color } else { v(0.21, 0.28, 0.39) };
                slab(
                    &mut mesh,
                    top + v((x - 4.5) * w * 0.08, 0., d * (0.34 - (z + 0.5) * 0.63 / rows)),
                    w * 0.057,
                    d * 0.44 / rows,
                    0.005 * d,
                    c,
                    if k < local { 0.85 } else { 0.17 },
                );
            }
            slab(&mut mesh, top + v(0., 0., -d * 0.38), w * 0.81, d * 0.035, d * 0.01, color, 0.95);
            tips.push((top, name, project, count, local, t.group, w, d));
        }
        assert_eq!(tips.len(), info.len());
        let size = Extent3d { width, height, depth_or_array_layers: 1 };
        let tex = device.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let buffer = device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(width * height * 4),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let sun = Sun { direction: v(-0.64, 0.84, -0.5).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
        let mut shots = vec![("All projects", map)];
        for (i, group) in layout.groups.iter().enumerate() {
            shots.push((&group.heading, scene.group_camera(i).unwrap()));
        }
        let mut views = vec![];
        for (i, (label, cam)) in shots.iter().enumerate() {
            let target = point(cam.cx, cam.cy);
            let fov_y = 0.48;
            let distance = cam.w as f32 * scale * 1.11 / (2. * aspect * (fov_y * 0.5f32).tan());
            let mut camera = Camera { eye: target + v(0., 0.97, -0.24).normalize() * distance, target, fov_y };
            let targets = if i == 0 { compose(&mut mesh, &projects, aspect, &mut camera)? } else { Vec::new() };
            let matrix = camera.matrix(aspect);
            let mut marks = vec![];
            for (p, name, project, total, local, group, w, d) in &tips {
                if i > 0 && i != group + 1 {
                    continue;
                }
                let pos = matrix.project_point3(*p);
                assert!(pos.x.abs() < 1. && pos.y.abs() < 1., "{label} {name} {pos:?}");
                let corners = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(x, z)| {
                    let q = matrix.project_point3(*p + v(x * w * 0.5, 0., z * d * 0.5));
                    [(1. + q.x) * 0.5, (1. - q.y) * 0.5]
                });
                marks.push(json!([name, project, total, local, (1. + pos.x) * 0.5, (1. - pos.y) * 0.5, corners]));
            }
            let mut e = device.create_command_encoder(&Default::default());
            if i == 0 {
                renderer.prepare(&device, &queue, &mut e, &mesh, sun);
            }
            assert!(renderer.redraw(&device, &queue, &mut e, &view, [width, height], camera, false));
            e.copy_texture_to_buffer(
                tex.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: None },
                },
                size,
            );
            queue.submit([e.finish()]);
            buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            device.poll(PollType::wait_indefinitely())?;
            let file = format!("{width}-{i}.rgba");
            fs::write(out.join(&file), &*buffer.slice(..).get_mapped_range()?)?;
            buffer.unmap();
            let mut view = json!({"name":label,"file":file,"marks":marks});
            if !targets.is_empty() {
                let mut links = Vec::new();
                for target in targets {
                    assert!(projects.iter().any(|p| p.name == target.project));
                    let corners = target.face.map(|p| {
                        let q = matrix.project_point3(p);
                        assert!(q.x.abs() < 1. && q.y.abs() < 1. && (0. ..=1.).contains(&q.z));
                        [(1. + q.x) * 0.5, (1. - q.y) * 0.5]
                    });
                    links.push(json!([target.project, target.detail, corners]));
                }
                view["links"] = json!(links);
            }
            views.push(view);
        }
        report.push(json!({"width":width,"height":height,"views":views}));
    }
    assert_eq!(renderer.prepare_count(), 2);
    println!("{} tiles, {} projects, two scene prepares", info.len(), layout.groups.len());
    fs::write(out.join("views.json"), serde_json::to_vec(&report)?)?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
pub use native::{submit, submit_flat, FlatTile, Layer, MotionProvider, MAX};
pub mod surface;
