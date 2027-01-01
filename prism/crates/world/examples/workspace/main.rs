//! Run with buck2 run -c flotilla.release=true //prism:prism-world-example-workspace -- <output dir>
mod gallery;
use gallery::{Gallery, Raster, H, W};
use glam::Vec3;
use prism_world::{AssemblyPool, Camera, RendererStartup, SceneUpdate, Sun};
use std::{fs, path::Path};
use wgpu::*;
#[path = "../visual/gpu.rs"]
mod gpu;
use gpu::{Check, Save};

fn main() -> Check<()> {
    let output = std::env::args_os().nth(1).expect("output directory");
    let out = Path::new(&output);
    fs::create_dir_all(out)?;
    let (device, queue) = gpu::open()?;
    let independent = std::env::args_os()
        .skip(2)
        .any(|arg| arg == "--independent");
    capture(&device, &queue, independent, &mut gpu::raw(out.into()))
}

/// Draw the four snapshots from both cameras and check what each one changed.
/// With `independent`, each camera has its own renderer over one assembly pool.
pub fn capture(device: &Device, queue: &Queue, independent: bool, save: Save<'_>) -> Check<()> {
    let format = TextureFormat::Rgba8UnormSrgb;

    let startup = RendererStartup {
        parallel: independent,
        trace: std::env::var_os("PRISM_TRACE").is_some(),
        ..Default::default()
    };
    let pool = independent.then(|| AssemblyPool::new(device));
    let mut observers: Vec<_> = (0..if independent { 2 } else { 1 })
        .map(|_| {
            let mut renderer = startup.build(device, format);
            renderer.set_assembly_pool(pool.clone());
            renderer
        })
        .collect();
    let size = Extent3d {
        width: 1600,
        height: 900,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("Replay capture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&Default::default());
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut groups = vec![vec![1, 2, 3], vec![4, 5, 6], vec![7, 8, 9]];
    let mut gallery = Gallery::new(&groups, 5, independent);
    let cameras = [
        Camera {
            eye: Vec3::new(-2.7, 5.8, -9.),
            target: Vec3::new(0., 2.61, 1.),
            fov_y: 0.72,
        },
        Camera {
            eye: Vec3::new(0.95, 1.9, -4.3),
            target: Vec3::new(0., 1.2, -1.),
            fov_y: 0.55,
        },
    ];
    let sun = Sun {
        direction: Vec3::new(-0.64, 0.84, -0.5).normalize(),
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut snapshot =
        |gallery: &Gallery, name: &str, change: SceneUpdate| -> Check<[Vec<u8>; 2]> {
            let mut images = [vec![], vec![]];
            for (index, camera) in cameras.into_iter().enumerate() {
                let mut e = device.create_command_encoder(&Default::default());
                let renderer = &mut observers[if independent { index } else { 0 }];
                if independent || index == 0 {
                    renderer.update(device, queue, &mut e, &gallery.mesh, sun, change);
                }
                assert!(renderer.redraw(
                    device,
                    queue,
                    &mut e,
                    &view,
                    [size.width, size.height],
                    camera,
                    false
                ));
                e.copy_texture_to_buffer(
                    tex.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(size.width * 4),
                            rows_per_image: None,
                        },
                    },
                    size,
                );
                queue.submit([e.finish()]);
                buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
                device.poll(PollType::wait_indefinitely())?;
                images[index] = buffer.slice(..).get_mapped_range()?.to_vec();
                buffer.unmap();
                save(
                    &format!("{name}-{index}"),
                    [size.width, size.height],
                    &images[index],
                )?;
            }
            assert!(images[0] != images[1]);
            Ok(images)
        };
    for id in 1..=9 {
        gallery.publish(id, &raster(id), 75);
    }
    let topology = gallery.mesh.geometry.indices.clone();
    let storage = gallery.mesh.geometry.vertices.as_ptr();
    let traffic = gallery.selected_ranges();
    let before = snapshot(&gallery, "initial", SceneUpdate::Rebuild)?;
    let position = gallery.position(5);
    for t in 0..120 {
        gallery.publish(5, &raster(t), t as u8 * 2);
    }
    let live = snapshot(&gallery, "live", SceneUpdate::Fixed(&traffic))?;
    assert_eq!(gallery.queries, 1);
    assert_eq!(gallery.mesh.geometry.vertices.as_ptr(), storage);
    assert_eq!(gallery.mesh.geometry.indices, topology);
    assert_eq!(position, gallery.position(5));
    groups[1][1] = 7;
    groups[2][0] = 5;
    let fixed = gallery.position(1);
    gallery.regroup(&groups);
    assert_ne!(position, gallery.position(5));
    assert_eq!(fixed, gallery.position(1));
    let regroup = snapshot(&gallery, "regroup", SceneUpdate::Rebuild)?;
    gallery.publish(5, &raster(96), 200);
    let final_pair = snapshot(&gallery, "final", SceneUpdate::Fixed(&traffic))?;
    assert_eq!(gallery.queries, 2);
    assert_eq!(gallery.mesh.geometry.vertices.as_ptr(), storage);
    assert_eq!(gallery.mesh.geometry.indices, topology);
    for i in 0..2 {
        let changed = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        let deltas = [
            changed(&before[i], &live[i]),
            changed(&live[i], &regroup[i]),
            changed(&regroup[i], &final_pair[i]),
        ];
        println!("camera {i} pixel changes traffic/regroup/rebound {deltas:?}");
        assert!(deltas[0] > 30 && deltas[2] > 30);
        // Regroup moves the selected instance in the wide view. Only the
        // background can move behind the pinned terminal in the close view.
        if i == 0 {
            assert!(deltas[1] > 30);
        } else {
            for row in 300..600 {
                let start = (row * 1600 + 400) * 4;
                assert!(live[i][start..start + 3200] == regroup[i][start..start + 3200]);
            }
        }
    }
    for renderer in &observers {
        assert_eq!(renderer.prepare_count(), if independent { 4 } else { 2 });
        println!(
            "static {} bytes, pool hits {}, dynamic {} bytes",
            renderer.assembly_upload_bytes(),
            renderer.assembly_pool_hits(),
            renderer.dynamic_mesh_bytes()
        );
    }
    if independent {
        assert!(observers[0].assembly_upload_bytes() > 0);
        assert_eq!(observers[1].assembly_upload_bytes(), 0);
        assert!(observers[1].assembly_pool_hits() > 0);
    }
    println!("4 snapshots, 8 renders, 120 traffic updates without regroup, 2 grouped reads, 1 geometry build.");
    Ok(())
}

// Palette terminal texture with a five-line hexadecimal traffic trace.
fn raster(seed: u32) -> Raster {
    const HEX: [[u8; 5]; 16] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
        [2, 5, 7, 5, 5],
        [4, 4, 7, 5, 7],
        [7, 4, 4, 4, 7],
        [1, 1, 7, 5, 7],
        [7, 4, 7, 4, 7],
        [7, 4, 7, 4, 4],
    ];
    let mut image = [0; W * H];
    for line in 0..5 {
        let base = line * 6 * W;
        for (y, x) in [0, 1, 2, 1, 0].into_iter().enumerate() {
            image[base + y * W + x] = 1;
        }
        let mut n = seed + line as u32 * 221;
        for digit in 0..(8 + n as usize % 8) {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = 5 + digit * 4 + digit / 4 * 2;
            for (y, row) in HEX[(n >> 28) as usize].iter().enumerate() {
                for bit in 0..3 {
                    if row & (4 >> bit) != 0 {
                        image[base + y * W + x + bit] = [3, 2, 1, 3][digit / 4];
                    }
                }
            }
        }
    }
    image
}
