//! Meshes and pictures packed into the program. `art/` says how they were made.
use glam::Vec3;
use prism_world::picture::{Alpha, MipChain};

pub const VERTEX: u64 = 32;

pub struct Model {
    pub vertices: Vec<u8>,
    pub indices: Vec<u32>,
    /// Parent and rest position of each joint.
    pub bones: Vec<(Option<usize>, Vec3)>,
}
/// The files are ours, so a bad one is a build mistake.
fn model(file: &[u8]) -> Model {
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let float = |at: usize| f32::from_bits(word(at));
    assert_eq!(&file[..4], b"MSH1");
    let [v, i, b] = [4, 8, 12].map(|at| word(at) as usize);
    let index = 16 + v * VERTEX as usize;
    let bone = index + i * 4;
    assert_eq!(file.len(), bone + b * 16);
    Model {
        vertices: file[16..index].to_vec(),
        indices: (0..i).map(|n| word(index + n * 4)).collect(),
        bones: (0..b)
            .map(|n| {
                let at = bone + n * 16;
                (
                    usize::try_from(word(at) as i32).ok(),
                    Vec3::new(float(at + 4), float(at + 8), float(at + 12)),
                )
            })
            .collect(),
    }
}
macro_rules! file {
    ($name:literal) => {
        include_bytes!(concat!("../assets/", $name))
    };
}
pub fn duellists() -> [Model; 2] {
    [model(file!("saffron.mesh")), model(file!("woad.mesh"))]
}
pub fn spear() -> Model {
    model(file!("spear.mesh"))
}
/// Near, middle and far.
pub fn pigs() -> [Model; 3] {
    [
        model(file!("pig0.mesh")),
        model(file!("pig1.mesh")),
        model(file!("pig2.mesh")),
    ]
}
/// Two standing stones and a kerb.
pub fn stones() -> [Model; 3] {
    [
        model(file!("stone_a.mesh")),
        model(file!("stone_b.mesh")),
        model(file!("kerb.mesh")),
    ]
}

fn picture(file: &[u8]) -> MipChain {
    let mut d = image_webp::WebPDecoder::new(std::io::Cursor::new(file)).expect("picture");
    let (w, h) = d.dimensions();
    let mut pixels = vec![0; d.output_buffer_size().expect("picture size")];
    d.read_image(&mut pixels).expect("picture");
    if !d.has_alpha() {
        pixels = pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect();
    }
    MipChain::from_srgba8(w, h, pixels, Alpha::Data).expect("square picture")
}
fn all(files: &[&'static [u8]]) -> Vec<MipChain> {
    std::thread::scope(|s| {
        let jobs: Vec<_> = files.iter().map(|f| s.spawn(|| picture(f))).collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    })
}
/// 2048 square: the duellists, then sheets of 64 fire frames.
pub fn large() -> Vec<MipChain> {
    all(&[
        file!("saffron.webp"),
        file!("woad.webp"),
        file!("burst.webp"),
        file!("plume.webp"),
    ])
}
/// 1024 square, in the order the shader's constants name.
pub fn small() -> Vec<MipChain> {
    all(&[
        file!("pig.webp"),
        file!("pig_n.webp"),
        file!("stone_a.webp"),
        file!("stone_b.webp"),
        file!("kerb.webp"),
        file!("spear.webp"),
        file!("wall.webp"),
        file!("turf.webp"),
    ])
}
