//! VP9 in software through libvpx (BSD): the baseline codec profile.
//!
//! A small C shim (`vp9_shim.c`) is compiled against the installed libvpx
//! headers, so this module never mirrors libvpx's version-dependent structs.
//! The encoder takes 8-bit RGB pixels and converts them straight into its own
//! input image ([`crate::convert`], BT.709 studio range); the decoder hands
//! back tightly packed RGB pixels.
//!
//! Every tunable encoder setting is in [`EncoderConfig`]. The defaults are
//! realtime guesses until the codec spike (flotilla-org/jackstay#139)
//! measures them on demo content.

use std::{
    ffi::{CStr, c_char, c_void},
    ptr::NonNull,
};

use jackstay_graph::{Chroma, CodecCapabilities};

use crate::convert::{self, Planes, PlanesMut, Rgb};

#[repr(C)]
struct RawEncoderConfig {
    width: u32,
    height: u32,
    i444: i32,
    bitrate_kbps: u32,
    cpu_used: i32,
    keyframe_interval: u32,
    threads: u32,
    min_quantizer: u32,
    max_quantizer: u32,
    screen_content: i32,
    timebase_den: u32,
}

#[repr(C)]
struct RawPlanes {
    planes: [*mut u8; 3],
    strides: [i32; 3],
    chroma_shift_x: u32,
    chroma_shift_y: u32,
}

#[repr(C)]
struct RawFrame {
    planes: [*const u8; 3],
    strides: [i32; 3],
    width: u32,
    height: u32,
    i444: i32,
    full_range: i32,
}

#[repr(C)]
struct RawEncoder {
    _opaque: [u8; 0],
}

#[repr(C)]
struct RawDecoder {
    _opaque: [u8; 0],
}

type PacketCallback = unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize, keyframe: i32);

unsafe extern "C" {
    fn jsn_vp9_version() -> *const c_char;
    fn jsn_vp9_encoder_new(config: *const RawEncoderConfig, out: *mut *mut RawEncoder, err: *mut c_char, err_len: usize) -> i32;
    fn jsn_vp9_encoder_planes(enc: *mut RawEncoder, out: *mut RawPlanes);
    fn jsn_vp9_encoder_encode(
        enc: *mut RawEncoder,
        pts: i64,
        duration: u64,
        force_keyframe: i32,
        cb: PacketCallback,
        ctx: *mut c_void,
        err: *mut c_char,
        err_len: usize,
    ) -> i32;
    fn jsn_vp9_encoder_free(enc: *mut RawEncoder);
    fn jsn_vp9_decoder_new(threads: u32, out: *mut *mut RawDecoder, err: *mut c_char, err_len: usize) -> i32;
    fn jsn_vp9_decoder_decode(dec: *mut RawDecoder, data: *const u8, len: usize, err: *mut c_char, err_len: usize) -> i32;
    fn jsn_vp9_decoder_next(dec: *mut RawDecoder, out: *mut RawFrame) -> i32;
    fn jsn_vp9_decoder_free(dec: *mut RawDecoder);
}

#[derive(Debug, thiserror::Error)]
pub enum Vp9Error {
    #[error("libvpx: {0}")]
    Codec(String),
    #[error("pixel format {0} is not 8-bit BGRA or RGBA")]
    PixelFormat(u32),
    #[error("frame buffer of {len} bytes is short for {width}x{height} at stride {stride}")]
    Short { len: usize, width: u32, height: u32, stride: u32 },
    #[error("decoder produced an image that is neither I420 nor I444")]
    ImageFormat,
    #[error("encoder configuration: {0}")]
    Config(&'static str),
}

/// Runs a shim call that reports failure as nonzero with a message in `err`.
fn checked(call: impl FnOnce(*mut c_char, usize) -> i32) -> Result<i32, Vp9Error> {
    let mut err = [0 as c_char; 256];
    let rc = call(err.as_mut_ptr(), err.len());
    if rc < 0 {
        // SAFETY: the shim writes a NUL-terminated string within the buffer (snprintf).
        let message = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
        return Err(Vp9Error::Codec(message));
    }
    Ok(rc)
}

/// The libvpx version string, for status.
#[must_use]
pub fn version() -> String {
    // SAFETY: libvpx returns a static NUL-terminated string.
    unsafe { CStr::from_ptr(jsn_vp9_version()) }.to_string_lossy().into_owned()
}

/// What this end offers for the codec decision. libvpx always encodes and
/// decodes both profiles; 4:4:4 is offered only when configured, because it
/// costs more CPU and bandwidth (the roadmap's default is 4:2:0).
#[must_use]
pub fn capabilities(config: &EncoderConfig) -> CodecCapabilities {
    CodecCapabilities {
        vp9_420_software: true,
        vp9_444_software: config.offer_444,
        ..CodecCapabilities::default()
    }
}

/// Encoder settings, in one place so the codec spike (#139) can tune them.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EncoderConfig {
    /// libvpx `cpu-used`: 5 to 9 are the realtime speeds; higher is faster
    /// and coarser.
    pub speed: i32,
    /// CBR target in kilobits per second.
    pub bitrate_kbps: u32,
    /// Most frames between keyframes. Keyframe requests force one sooner.
    pub keyframe_interval: u32,
    /// Encoder threads; libvpx also splits the frame into tile columns to use them.
    pub threads: u32,
    /// Quantizer bounds, 0 (best) to 63.
    pub min_quantizer: u32,
    pub max_quantizer: u32,
    /// Tune for screen content (text, flat UI) rather than camera video.
    pub screen_content: bool,
    /// Offer 4:4:4 (profile 1) in the codec decision.
    pub offer_444: bool,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            speed: 8,
            bitrate_kbps: 4_000,
            keyframe_interval: 300,
            threads: std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as u32,
            min_quantizer: 4,
            max_quantizer: 56,
            screen_content: true,
            offer_444: false,
        }
    }
}

impl EncoderConfig {
    /// Checks the settings libvpx would otherwise reject with a generic error.
    pub fn validate(&self) -> Result<(), Vp9Error> {
        if !(-9..=9).contains(&self.speed) {
            return Err(Vp9Error::Config("speed must be within -9..=9"));
        }
        if self.bitrate_kbps == 0 {
            return Err(Vp9Error::Config("bitrate must be positive"));
        }
        // libvpx reads 0 as a keyframe every frame.
        if self.keyframe_interval == 0 {
            return Err(Vp9Error::Config("keyframe interval must be positive"));
        }
        if self.max_quantizer > 63 || self.min_quantizer > self.max_quantizer {
            return Err(Vp9Error::Config("quantizers must satisfy min <= max <= 63"));
        }
        Ok(())
    }

    /// The libvpx profile string for a chroma, for `CodecConfig::profile`.
    #[must_use]
    pub fn profile(chroma: Chroma) -> &'static str {
        match chroma {
            Chroma::Subsampled => "vp9-profile0-420-8bit",
            Chroma::Full => "vp9-profile1-444-8bit",
        }
    }
}

/// One compressed frame: a VP9 frame, or a superframe holding several.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

/// Timestamps reach libvpx in microseconds.
const TIMEBASE: u32 = 1_000_000;

pub struct Encoder {
    raw: NonNull<RawEncoder>,
    width: u32,
    height: u32,
    first_ns: Option<u64>,
    last_pts: Option<i64>,
}

// SAFETY: the libvpx context is used by one thread at a time (`&mut self`).
unsafe impl Send for Encoder {}

impl Encoder {
    pub fn new(width: u32, height: u32, chroma: Chroma, config: &EncoderConfig) -> Result<Self, Vp9Error> {
        config.validate()?;
        let raw_config = RawEncoderConfig {
            width,
            height,
            i444: i32::from(chroma == Chroma::Full),
            bitrate_kbps: config.bitrate_kbps,
            cpu_used: config.speed,
            keyframe_interval: config.keyframe_interval,
            threads: config.threads.max(1),
            min_quantizer: config.min_quantizer,
            max_quantizer: config.max_quantizer,
            screen_content: i32::from(config.screen_content),
            timebase_den: TIMEBASE,
        };
        let mut raw = std::ptr::null_mut();
        // SAFETY: valid config and out-pointer; the shim fills `raw` on success.
        checked(|err, len| unsafe { jsn_vp9_encoder_new(&raw const raw_config, &raw mut raw, err, len) })?;
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| Vp9Error::Codec("encoder init returned null".into()))?,
            width,
            height,
            first_ns: None,
            last_pts: None,
        })
    }

    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Converts one frame of 4-byte pixels into the encoder's image and
    /// encodes it. `timestamp_ns` paces rate control; it only has to be
    /// monotonic. Returns the packets libvpx produced (one, in realtime mode
    /// with no lag, unless it dropped the frame).
    pub fn encode(
        &mut self,
        pixels: &[u8],
        stride: u32,
        pixel_format: u32,
        timestamp_ns: u64,
        force_keyframe: bool,
    ) -> Result<Vec<Packet>, Vp9Error> {
        let order = Rgb::from_pixel_format(pixel_format).ok_or(Vp9Error::PixelFormat(pixel_format))?;
        let (width, height) = (self.width as usize, self.height as usize);
        let needed = (height.saturating_sub(1)) * stride as usize + width * 4;
        if (stride as usize) < width * 4 || pixels.len() < needed {
            return Err(Vp9Error::Short {
                len: pixels.len(),
                width: self.width,
                height: self.height,
                stride,
            });
        }
        let mut raw_planes = RawPlanes {
            planes: [std::ptr::null_mut(); 3],
            strides: [0; 3],
            chroma_shift_x: 0,
            chroma_shift_y: 0,
        };
        // SAFETY: live encoder; fills plane pointers into its own image.
        unsafe { jsn_vp9_encoder_planes(self.raw.as_ptr(), &raw mut raw_planes) };
        let subsampled = raw_planes.chroma_shift_x == 1;
        let chroma_rows = if subsampled { height.div_ceil(2) } else { height };
        let strides = raw_planes.strides.map(|s| s as usize);
        // SAFETY: vpx_img_alloc made each plane at least stride * rows bytes:
        // every row, the last included, spans a full stride. Nothing else
        // touches the image until the encode call below.
        let mut planes = unsafe {
            PlanesMut {
                y: std::slice::from_raw_parts_mut(raw_planes.planes[0], strides[0] * height),
                u: std::slice::from_raw_parts_mut(raw_planes.planes[1], strides[1] * chroma_rows),
                v: std::slice::from_raw_parts_mut(raw_planes.planes[2], strides[2] * chroma_rows),
                strides,
                subsampled,
            }
        };
        convert::rgb_to_yuv(pixels, stride as usize, width, height, order, &mut planes);

        let first = *self.first_ns.get_or_insert(timestamp_ns);
        let mut pts = i64::try_from(timestamp_ns.saturating_sub(first) / 1_000).unwrap_or(i64::MAX);
        if let Some(last) = self.last_pts {
            pts = pts.max(last + 1);
        }
        // Duration only steers rate control; the first frame assumes 60 Hz.
        let duration = self.last_pts.map_or(16_667, |last| (pts - last) as u64);
        self.last_pts = Some(pts);

        unsafe extern "C" fn collect(ctx: *mut c_void, data: *const u8, len: usize, keyframe: i32) {
            // SAFETY: ctx is the Vec passed below, alive for the call; data is
            // libvpx's packet buffer of `len` bytes, valid during the callback.
            let packets = unsafe { &mut *ctx.cast::<Vec<Packet>>() };
            packets.push(Packet {
                data: unsafe { std::slice::from_raw_parts(data, len) }.to_vec(),
                keyframe: keyframe != 0,
            });
        }
        let mut packets: Vec<Packet> = Vec::with_capacity(1);
        // SAFETY: live encoder, a callback that only appends to `packets`.
        checked(|err, len| unsafe {
            jsn_vp9_encoder_encode(
                self.raw.as_ptr(),
                pts,
                duration,
                i32::from(force_keyframe),
                collect,
                (&raw mut packets).cast(),
                err,
                len,
            )
        })?;
        Ok(packets)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: owned and not used after this.
        unsafe { jsn_vp9_encoder_free(self.raw.as_ptr()) };
    }
}

/// A decoded frame's description; its pixels are in the caller's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
}

pub struct Decoder {
    raw: NonNull<RawDecoder>,
}

// SAFETY: the libvpx context is used by one thread at a time (`&mut self`).
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(threads: u32) -> Result<Self, Vp9Error> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: valid out-pointer; the shim fills `raw` on success.
        checked(|err, len| unsafe { jsn_vp9_decoder_new(threads.max(1), &raw mut raw, err, len) })?;
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| Vp9Error::Codec("decoder init returned null".into()))?,
        })
    }

    /// Decodes one packet and writes the frame it shows, if any, into `out`
    /// as tightly packed 4-byte pixels in `order`, resizing `out` to fit.
    pub fn decode(&mut self, data: &[u8], order: Rgb, out: &mut Vec<u8>) -> Result<Option<Decoded>, Vp9Error> {
        // SAFETY: live decoder; libvpx copies what it needs from `data`.
        checked(|err, len| unsafe { jsn_vp9_decoder_decode(self.raw.as_ptr(), data.as_ptr(), data.len(), err, len) })?;
        let mut shown = None;
        loop {
            let mut frame = RawFrame {
                planes: [std::ptr::null(); 3],
                strides: [0; 3],
                width: 0,
                height: 0,
                i444: 0,
                full_range: 0,
            };
            // SAFETY: live decoder; fills `frame` with pointers into its own image.
            match unsafe { jsn_vp9_decoder_next(self.raw.as_ptr(), &raw mut frame) } {
                0 => break,
                1 => {}
                _ => return Err(Vp9Error::ImageFormat),
            }
            let (width, height) = (frame.width as usize, frame.height as usize);
            let subsampled = frame.i444 == 0;
            let chroma_rows = if subsampled { height.div_ceil(2) } else { height };
            let strides = frame.strides.map(|s| s as usize);
            // SAFETY: the decoder's image planes hold stride * rows bytes each
            // (libvpx allocates every row, the last included, at a full
            // stride) and stay valid until the next decode.
            let planes = unsafe {
                Planes {
                    y: std::slice::from_raw_parts(frame.planes[0], strides[0] * height),
                    u: std::slice::from_raw_parts(frame.planes[1], strides[1] * chroma_rows),
                    v: std::slice::from_raw_parts(frame.planes[2], strides[2] * chroma_rows),
                    strides,
                    subsampled,
                    full_range: frame.full_range != 0,
                }
            };
            out.resize(width * height * 4, 0);
            convert::yuv_to_rgb(&planes, width, height, order, out);
            shown = Some(Decoded {
                width: frame.width,
                height: frame.height,
                chroma: if subsampled { Chroma::Subsampled } else { Chroma::Full },
            });
        }
        Ok(shown)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: owned and not used after this.
        unsafe { jsn_vp9_decoder_free(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use jackstay::model::PixelFormat;

    use super::*;

    /// Large flat colour bars with a moving block: easy content, so a lossy
    /// round trip stays close to the source.
    fn frame(width: u32, height: u32, step: u32) -> Vec<u8> {
        let mut px = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let bar = (x * 4 / width) as u8;
                let block = (x / 16 + step).is_multiple_of(width / 16) && y / 16 == 1;
                let (r, g, b) = if block {
                    (250, 250, 250)
                } else {
                    (bar * 60, 200 - bar * 40, 40 + bar * 50)
                };
                px.extend_from_slice(&[b, g, r, 255]);
            }
        }
        px
    }

    fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
        let sum: u64 = a.iter().zip(b).map(|(x, y)| u64::from(x.abs_diff(*y))).sum();
        sum as f64 / a.len() as f64
    }

    fn round_trip(chroma: Chroma, (w, h): (u32, u32)) {
        let config = EncoderConfig::default();
        let mut encoder = Encoder::new(w, h, chroma, &config).unwrap();
        let mut decoder = Decoder::new(1).unwrap();
        let mut out = Vec::new();
        let mut keyframes = 0;
        for i in 0..10u32 {
            let src = frame(w, h, i);
            let packets = encoder
                .encode(&src, w * 4, PixelFormat::Bgra8Unorm as u32, u64::from(i) * 16_666_667, i == 5)
                .unwrap();
            assert_eq!(packets.len(), 1, "realtime, no lag: one packet per frame");
            if packets[0].keyframe {
                keyframes += 1;
            }
            assert_eq!(packets[0].keyframe, i == 0 || i == 5, "frame {i}");
            let decoded = decoder.decode(&packets[0].data, Rgb::Bgra, &mut out).unwrap().unwrap();
            assert_eq!((decoded.width, decoded.height, decoded.chroma), (w, h, chroma));
            let diff = mean_abs_diff(&src, &out);
            assert!(diff < 6.0, "frame {i}: mean abs diff {diff}");
        }
        assert_eq!(keyframes, 2);
    }

    #[test]
    fn profile_0_round_trips() {
        round_trip(Chroma::Subsampled, (160, 96));
    }

    #[test]
    fn profile_1_round_trips() {
        round_trip(Chroma::Full, (160, 96));
    }

    #[test]
    fn odd_sizes_round_trip() {
        // The 4:2:0 chroma planes round up; 4:4:4 has none to round.
        round_trip(Chroma::Subsampled, (161, 97));
        round_trip(Chroma::Full, (161, 97));
    }

    #[test]
    fn bad_settings_are_named() {
        let bad = |c: EncoderConfig| matches!(Encoder::new(64, 64, Chroma::Subsampled, &c), Err(Vp9Error::Config(_)));
        assert!(bad(EncoderConfig {
            bitrate_kbps: 0,
            ..EncoderConfig::default()
        }));
        assert!(bad(EncoderConfig {
            min_quantizer: 40,
            max_quantizer: 30,
            ..EncoderConfig::default()
        }));
        assert!(bad(EncoderConfig {
            max_quantizer: 64,
            ..EncoderConfig::default()
        }));
        assert!(bad(EncoderConfig {
            keyframe_interval: 0,
            ..EncoderConfig::default()
        }));
        assert!(bad(EncoderConfig {
            speed: -10,
            ..EncoderConfig::default()
        }));
        assert!(!bad(EncoderConfig {
            speed: -3,
            ..EncoderConfig::default()
        }));
    }

    #[test]
    fn wrong_format_and_short_buffers_are_refused() {
        let mut encoder = Encoder::new(64, 64, Chroma::Subsampled, &EncoderConfig::default()).unwrap();
        let px = vec![0; 64 * 64 * 4];
        assert!(matches!(encoder.encode(&px, 256, 99, 0, false), Err(Vp9Error::PixelFormat(99))));
        assert!(matches!(
            encoder.encode(&px[..100], 256, PixelFormat::Bgra8Unorm as u32, 0, false),
            Err(Vp9Error::Short { .. })
        ));
    }

    #[test]
    fn garbage_fails_to_decode() {
        let mut decoder = Decoder::new(1).unwrap();
        assert!(decoder.decode(&[1, 2, 3, 4, 5], Rgb::Bgra, &mut Vec::new()).is_err());
    }
}
