//! Emit the actual shutter triangles for the independent Blender ray check.
use prism_world::{observatory as obs, Mesh};
use std::io::{self, Write};

fn main() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for degrees in [0_f32, 5., 10., 20., 40., 90.] {
        let mut mesh = Mesh::default();
        obs::shutters(&mut mesh, [0., degrees.to_radians(), 0., 0.], [0.; 3]);
        for v in [obs::SOURCE, obs::axis()] {
            for n in v.to_array() {
                out.write_all(&n.to_le_bytes())?;
            }
        }
        out.write_all(&degrees.to_le_bytes())?;
        out.write_all(&(mesh.indices.len() as u32).to_le_bytes())?;
        for i in mesh.indices {
            for n in &mesh.vertices[i as usize].position[..3] {
                out.write_all(&n.to_le_bytes())?;
            }
        }
    }
    Ok(())
}
