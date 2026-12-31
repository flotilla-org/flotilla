use cleat_protocol::{image_backing::RetainedImage, provider::TerminalImageResource};

use crate::{camera::CellSize, screen::Screen};

/// An image's piece to draw, from the grid's top left.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageQuad {
    pub image_id: u32,
    pub generation: u64,
    /// Under the text, over the cells' ground; otherwise over the text.
    pub below_text: bool,
    /// Left, top, width and height, on the grid and in the image.
    pub to: [f32; 4],
    pub from: [f32; 4],
}

/// Red, green, blue and alpha, not multiplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// In the order they are drawn. `program` is the cell size the program knows,
/// which its sizes in pixels are of; `drawn` is the size here.
pub(crate) fn quads(screen: &Screen, program: CellSize, drawn: CellSize) -> Vec<ImageQuad> {
    let Some(update) = screen.update() else { return Vec::new() };
    let (x_scale, y_scale) = (drawn.width / program.width, drawn.height / program.height);
    let mut placements: Vec<_> = update.image_placements.iter().filter(|p| p.source_width != 0 && p.source_height != 0).collect();
    placements.sort_by_key(|placement| (placement.z, placement.image_id));
    placements
        .into_iter()
        .map(|p| {
            let size =
                |pixels: u32, scale: f32, cells: u32, cell: f32| if pixels != 0 { pixels as f32 * scale } else { cells as f32 * cell };
            ImageQuad {
                image_id: p.image_id,
                generation: p.generation,
                below_text: p.z < 0,
                to: [
                    p.viewport_col as f32 * drawn.width + p.x_offset_px as f32 * x_scale,
                    p.viewport_row as f32 * drawn.height + p.y_offset_px as f32 * y_scale,
                    size(p.pixel_width, x_scale, p.grid_cols, drawn.width),
                    size(p.pixel_height, y_scale, p.grid_rows, drawn.height),
                ],
                from: [p.source_x as f32, p.source_y as f32, p.source_width as f32, p.source_height as f32],
            }
        })
        .collect()
}

/// An image's pixels. `None` when it is not one the screen has, or is not
/// whole. Cleat has already unpacked and decoded what a program sent.
pub(crate) fn pixels(resource: &TerminalImageResource, image: &RetainedImage) -> Option<Pixels> {
    // As the terminal's image protocol numbers them.
    let channels = match resource.format {
        0 => 3,
        1 => 4,
        3 => 2,
        4 => 1,
        _ => return None,
    };
    let count = usize::try_from(resource.width_px).ok()?.checked_mul(usize::try_from(resource.height_px).ok()?)?;
    let bytes = image.bytes().get(..count.checked_mul(channels)?).filter(|bytes| !bytes.is_empty() && resource.compression == 0)?;
    let rgba = match channels {
        4 => bytes.to_vec(),
        3 => bytes.as_chunks().0.iter().flat_map(|&[r, g, b]| [r, g, b, u8::MAX]).collect(),
        2 => bytes.as_chunks().0.iter().flat_map(|&[grey, alpha]| [grey, grey, grey, alpha]).collect(),
        _ => bytes.iter().flat_map(|grey| [*grey, *grey, *grey, u8::MAX]).collect(),
    };
    Some(Pixels { width: resource.width_px, height: resource.height_px, rgba })
}
