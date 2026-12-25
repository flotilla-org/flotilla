//! Pictures for rock, turf, plants and house fronts, as one texture array.
//! `assets/README.md` says where they come from.
use prism_world::picture::{upload_array, Alpha, MipChain};
use wgpu::*;

pub const SIZE: u32 = 1024;
/// Order matches the layer constants in `scene.slang`.
const PICTURES: [(&[u8], Alpha); 6] = [
    (include_bytes!("../assets/crag.webp"), Alpha::Data),
    (include_bytes!("../assets/turf.webp"), Alpha::Data),
    (include_bytes!("../assets/larch.webp"), Alpha::Cutout),
    (include_bytes!("../assets/fern.webp"), Alpha::Cutout),
    (include_bytes!("../assets/clump.webp"), Alpha::Cutout),
    (include_bytes!("../assets/house.webp"), Alpha::Data),
];

fn decode(bytes: &[u8]) -> Vec<u8> {
    let mut image =
        image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).expect("a WebP picture");
    assert_eq!(image.dimensions(), (SIZE, SIZE));
    assert!(image.has_alpha());
    let mut out = vec![0; image.output_buffer_size().unwrap()];
    image.read_image(&mut out).expect("a whole picture");
    out
}

fn prepare(bytes: &[u8], alpha: Alpha) -> MipChain {
    MipChain::from_srgba8(SIZE, SIZE, decode(bytes), alpha).expect("a square RGBA picture")
}

pub fn load(d: &Device, q: &Queue) -> TextureView {
    let chains: Vec<_> = std::thread::scope(|s| {
        let work: Vec<_> = PICTURES
            .iter()
            .map(|&(bytes, alpha)| s.spawn(move || prepare(bytes, alpha)))
            .collect();
        work.into_iter().map(|w| w.join().unwrap()).collect()
    });
    upload_array(d, q, &chains).expect("six equal surface layers")
}

pub fn sampler(d: &Device) -> Sampler {
    d.create_sampler(&SamplerDescriptor {
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp: 4,
        ..Default::default()
    })
}

#[test]
fn cut_outs_keep_their_cover_down_the_chain() {
    for (i, (bytes, alpha)) in PICTURES.iter().enumerate() {
        let chain = prepare(bytes, *alpha);
        let mips = chain.levels();
        assert_eq!(mips.len(), 11);
        let share = |m: &[u8]| {
            m.as_chunks::<4>().0.iter().filter(|p| p[3] > 127).count() as f32 * 4. / m.len() as f32
        };
        if *alpha == Alpha::Cutout {
            let (near, far) = (share(&mips[0]), share(&mips[5]));
            eprintln!("picture {i}: {near:.3} solid, {far:.3} at 32 texels");
            assert!((near - far).abs() < 0.04, "{i}: {near} {far}");
        }
    }
}
