use std::fs;

use rigging_text::{Family, TextContext};
use rigging_text_field::{Shape, TextField};

/// Latin, Hebrew and Arabic glyphs; anything else is a box of some width.
pub fn context() -> TextContext {
    let ctx = TextContext::new(false);
    for (id, name) in ["EBGaramond-Subset.ttf", "NotoSansHebrew-Subset.ttf", "NotoSansArabic-Subset.ttf"].iter().enumerate() {
        let path = format!("{}/{}/{name}", env!("CARGO_MANIFEST_DIR"), "../rigging-text/tests/fonts");
        ctx.register_fonts(fs::read(path).unwrap(), id as u64);
    }
    ctx.set_family(Family::Main, "EB Garamond");
    ctx.set_fallbacks(&["Noto Sans Hebrew", "Noto Sans Arabic"]);
    ctx
}

pub fn shape(width: f32) -> Shape {
    Shape { size: 16.0, line_height: 20.0, width, break_width: 6.0, ..Shape::default() }
}

pub fn field(text: &str, width: f32) -> TextField {
    let mut field = TextField::new(1 << 20);
    field.set_shape(shape(width));
    field.set_text(text).unwrap();
    field
}
