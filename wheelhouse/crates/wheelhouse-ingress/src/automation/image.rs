//! An image's size, its marks and its encoding, off the UI thread
//! (docs/protocol/automation-endpoint.md, "Images").
use std::fmt;

use image_webp::{ColorType as WebpColorType, WebPEncoder};
use png::{BitDepth, ColorType, Encoder};
use wheelhouse_core::automation::{Bounds, Node};

use crate::READBACK_BGRA8;

mod font;

/// The largest side an image may have.
pub const MAX_SIDE: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Webp,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "png" => Some(Format::Png),
            "webp" => Some(Format::Webp),
            _ => None,
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Webp => "image/webp",
        }
    }
}

/// RGBA8, rows packed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Pixels {
    fn index(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    fn put(&mut self, x: u32, y: u32, color: [u8; 4]) {
        if x < self.width && y < self.height {
            let i = self.index(x, y);
            self.data[i..i + 4].copy_from_slice(&color);
        }
    }

    /// `color` over the pixels `x0..x1`, `y0..y1`, clipped to the image.
    fn fill(&mut self, x0: i64, y0: i64, x1: i64, y1: i64, color: [u8; 4]) {
        let (w, h) = (i64::from(self.width), i64::from(self.height));
        for y in y0.clamp(0, h)..y1.clamp(0, h) {
            for x in x0.clamp(0, w)..x1.clamp(0, w) {
                self.put(x as u32, y as u32, color);
            }
        }
    }

    /// Readback bytes in `format` as RGBA, in place.
    pub fn make_rgba(&mut self, format: u32) {
        if format == READBACK_BGRA8 {
            self.data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        }
    }
}

/// An image's size, and its image pixels per logical pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub scale: f64,
    pub width: u32,
    pub height: u32,
}

/// The image of a node `width`×`height` logical pixels: its longer side at
/// most `max`, and no finer than `finest`, the pixels its source has per
/// logical pixel. Never empty.
pub fn plan(width: i64, height: i64, finest: f64, max: u32) -> Plan {
    let (width, height) = (width.max(1) as f64, height.max(1) as f64);
    let max = max.clamp(1, MAX_SIDE);
    let scale = finest.min(f64::from(max) / width.max(height));
    let side = |v: f64| ((v * scale).round() as u32).clamp(1, max);
    Plan { scale, width: side(width), height: side(height) }
}

/// `bounds`, in logical pixels, in an image whose top left is `origin` and
/// that has `scale` image pixels per logical pixel; edges rounded.
pub fn to_image(bounds: Bounds, origin: (i64, i64), scale: f64) -> Bounds {
    map(bounds, |v, o| (v - o) as f64 * scale, origin)
}

fn map(b: Bounds, f: impl Fn(i64, i64) -> f64, (ox, oy): (i64, i64)) -> Bounds {
    let (x0, y0) = (f(b.x, ox).round() as i64, f(b.y, oy).round() as i64);
    let (x1, y1) = (f(b.x + b.width, ox).round() as i64, f(b.y + b.height, oy).round() as i64);
    Bounds { x: x0, y: y0, width: (x1 - x0).max(0), height: (y1 - y0).max(0) }
}

/// `node` and what is under it, its bounds in the image.
pub fn in_image(node: &Node, origin: (i64, i64), scale: f64) -> Node {
    let mut node = node.clone();
    node.visit_mut(&mut |n| n.bounds = n.bounds.map(|b| to_image(b, origin, scale)));
    node
}

fn text(pixels: &mut Pixels, label: &str, (x, y): (i64, i64), ink: [u8; 4]) {
    for (i, c) in label.chars().enumerate() {
        let left = x + i as i64 * i64::from(font::ADVANCE);
        for (col, bits) in font::glyph(c).iter().enumerate() {
            for row in (0..font::HEIGHT as i64).filter(|row| bits & (1 << row) != 0) {
                let (px, py) = (left + col as i64, y + row);
                if px >= 0 && py >= 0 {
                    pixels.put(px as u32, py as u32, ink);
                }
            }
        }
    }
}

const OUTLINE: [u8; 4] = [0xff, 0x2d, 0x95, 0xff];
const TAG: [u8; 4] = [0x10, 0x10, 0x10, 0xff];
const TAG_INK: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

/// Set-of-marks: each node of `nodes` and under them that has bounds (in
/// image pixels), outlined 1px, with its short ID, its Automation ID's last
/// segment, at its top left.
pub fn mark(pixels: &mut Pixels, nodes: &[Node]) {
    let placed: Vec<(&Node, Bounds)> = nodes.iter().flat_map(Node::preorder).filter_map(|n| n.bounds.map(|b| (n, b))).collect();
    for (_, b) in &placed {
        let (x1, y1) = (b.x + b.width.max(1), b.y + b.height.max(1));
        pixels.fill(b.x, b.y, x1, b.y + 1, OUTLINE);
        pixels.fill(b.x, y1 - 1, x1, y1, OUTLINE);
        pixels.fill(b.x, b.y, b.x + 1, y1, OUTLINE);
        pixels.fill(x1 - 1, b.y, x1, y1, OUTLINE);
    }
    for (node, b) in &placed {
        let short = node.id.rsplit('/').next().unwrap_or(&node.id);
        let (w, h) = (i64::from(font::width(short)) + 2, i64::from(font::HEIGHT) + 2);
        pixels.fill(b.x, b.y, b.x + w, b.y + h, TAG);
        text(pixels, short, (b.x + 1, b.y + 1), TAG_INK);
    }
}

#[derive(Debug)]
pub struct EncodeError(String);

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn failed(e: impl fmt::Display) -> EncodeError {
    EncodeError(e.to_string())
}

/// `pixels` as `format`, appended to `out`.
pub fn encode(pixels: &Pixels, format: Format, out: &mut Vec<u8>) -> Result<(), EncodeError> {
    match format {
        Format::Png => {
            let mut encoder = Encoder::new(out, pixels.width, pixels.height);
            encoder.set_color(ColorType::Rgba);
            encoder.set_depth(BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(failed)?;
            writer.write_image_data(&pixels.data).map_err(failed)?;
            writer.finish().map_err(failed)
        }
        Format::Webp => WebPEncoder::new(out).encode(&pixels.data, pixels.width, pixels.height, WebpColorType::Rgba8).map_err(failed),
    }
}

#[cfg(test)]
mod tests;
