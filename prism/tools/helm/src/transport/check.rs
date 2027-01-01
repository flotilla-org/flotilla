//! CPU-only, clocked equivalence. Waiting is confined to this diagnostic.
use super::*;
use crate::{relationship::Relationship, Mat3, Mesh, Mount, Vec3};

// A separately clocked observer consumes native control positions and rebuilds
// the composition in its own coordinate space. No GPU or imagery on the wire.
fn run_at(hz: u64) -> io::Result<()> {
    let start = Instant::now();
    let mut child = Poses::process()?;
    child.prefetch(1, 114);
    assert!(wait_for_export(&mut child, 1, 114)? == signal(114));
    let cold = start.elapsed();
    let mut local = Poses(None);
    let mut maps =
        [0, 1].map(|_| Relationship::compile(include_str!("../../recipes/a.json")).unwrap());
    let mut meshes = [Mesh::default(), Mesh::default()];
    let marks = meshes.each_ref().map(Mesh::geometry_mark);
    let mount = Mount {
        at: Vec3::new(-1., 0.75, 1.),
        axes: Mat3::from_rotation_y(0.3),
    };
    let mut times = Vec::with_capacity(hz as usize * 6);
    let mut gaps = vec![];
    let clock = Instant::now();
    for i in 0..hz * 6 {
        let frame = i * 60 / hz;
        let (epoch, tick) = if frame < 200 {
            (1, 114 + frame)
        } else {
            (2, frame - 56)
        };
        thread::sleep(
            Duration::from_secs_f64(i as f64 / hz as f64).saturating_sub(clock.elapsed()),
        );
        let start = Instant::now();
        let observed = child.sample(epoch, tick);
        times.push(start.elapsed());
        let pose = if let Some(pose) = observed {
            pose
        } else {
            gaps.push(frame);
            wait_for_export(&mut child, epoch, tick)?
        };
        let wanted = local.sample(epoch, tick).unwrap();
        assert!(pose == wanted);
        for ((map, mesh), (mark, input)) in maps
            .iter_mut()
            .zip(&mut meshes)
            .zip(marks.into_iter().zip([wanted, pose]))
        {
            mesh.rewind_geometry(mark);
            map.append("orbiting", input, mount, mesh);
        }
        assert!(!meshes[0].geometry.vertices.is_empty());
        assert_eq!(meshes[0].geometry.indices, meshes[1].geometry.indices);
        assert!(
            bytemuck::cast_slice::<_, u8>(&meshes[0].geometry.vertices)
                == bytemuck::cast_slice::<_, u8>(&meshes[1].geometry.vertices)
        );
    }
    times.sort();
    println!(
        "hz={hz} frames={} startup_us={} sample_p99_ns={} elapsed_ms={} cold_or_late={gaps:?}",
        times.len(),
        cold.as_micros(),
        times[(times.len() * 99).div_ceil(100) - 1].as_nanos(),
        clock.elapsed().as_millis()
    );
    Ok(())
}

pub(super) fn run() -> io::Result<()> {
    for hz in [60, 24] {
        run_at(hz)?;
    }
    let mut child = Poses::process()?;
    child.prefetch(1, 114);
    // Even if the first block is already enqueued it cannot answer a new epoch.
    assert!(child.sample(2, 114).is_none());
    assert!(wait_for_export(&mut child, 2, 114)? == signal(114));
    child.0.as_mut().unwrap().retire.try_send(()).unwrap();
    assert!(wait_for_export(&mut child, 2, 360).is_err());
    assert!(child.failed());
    let mut replacement = Poses::process()?;
    assert!(wait_for_export(&mut replacement, 3, 360)? == signal(360));
    println!("stale pending reply rejected, retired producer unavailable, replacement valid");
    Ok(())
}
