use std::collections::HashMap;

use crate::shapes::{Shape, UnderlineStyle};

/// What a number in a laid-out cell stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Glyph {
    Text {
        text: String,
        bold: bool,
        italic: bool,
        columns: u8,
    },
    /// Drawn to the cell's own edges, so that it meets its neighbours.
    Shape(Shape),
}

const BOLD: u32 = 1;
const ITALIC: u32 = 2;
const WIDE: u32 = 4;
const STYLES: usize = 8;
/// What a program has shown is let go of past this many.
const LIMIT: usize = 1 << 16;

/// Numbers for glyphs, from 1; 0 is nothing to draw. Every view on a page can
/// share one, and so can what draws them.
#[derive(Debug, Default)]
pub struct Glyphs {
    glyphs: Vec<Glyph>,
    /// Numbers by scalars, then style.
    texts: HashMap<Vec<u32>, u32>,
    /// The same for one ASCII character, by character then style: most of a screen.
    ascii: Vec<u32>,
    shapes: HashMap<Shape, u32>,
    key: Vec<u32>,
    generation: u32,
}

impl Glyphs {
    pub fn get(&self, number: u32) -> Option<&Glyph> {
        self.glyphs.get(usize::try_from(number.checked_sub(1)?).ok()?)
    }

    /// Goes up when the numbers given so far stop standing for anything.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Forget glyphs if there are very many. Call it before a round of
    /// layouts, whose numbers are drawn together, and not within one.
    pub fn trim(&mut self) {
        self.trim_to(LIMIT);
    }

    fn trim_to(&mut self, limit: usize) {
        if self.glyphs.len() > limit {
            *self = Self { generation: self.generation.wrapping_add(1), ..Self::default() };
        }
    }

    pub(crate) fn text(&mut self, scalars: &[u32], bold: bool, italic: bool, wide: bool) -> u32 {
        let style = u32::from(bold) * BOLD + u32::from(italic) * ITALIC + u32::from(wide) * WIDE;
        if let [scalar @ 0..=127] = scalars {
            self.ascii.resize(128 * STYLES, 0);
            let at = *scalar as usize * STYLES + style as usize;
            if self.ascii[at] == 0 {
                self.ascii[at] = self.add_text(scalars, bold, italic, wide);
            }
            return self.ascii[at];
        }
        self.key.clear();
        self.key.extend_from_slice(scalars);
        self.key.push(style);
        if let Some(number) = self.texts.get(&self.key) {
            return *number;
        }
        let number = match scalars {
            [scalar] => match char::from_u32(*scalar).and_then(Shape::of) {
                Some(shape) => self.shape(shape),
                None => self.add_text(scalars, bold, italic, wide),
            },
            _ => self.add_text(scalars, bold, italic, wide),
        };
        self.texts.insert(self.key.clone(), number);
        number
    }

    fn add_text(&mut self, scalars: &[u32], bold: bool, italic: bool, wide: bool) -> u32 {
        let text = scalars.iter().filter_map(|scalar| char::from_u32(*scalar)).collect();
        self.add(Glyph::Text { text, bold, italic, columns: if wide { 2 } else { 1 } })
    }

    pub(crate) fn underline(&mut self, style: UnderlineStyle) -> u32 {
        self.shape(Shape::Underline(style))
    }

    pub(crate) fn shape(&mut self, shape: Shape) -> u32 {
        if let Some(number) = self.shapes.get(&shape) {
            return *number;
        }
        let number = self.add(Glyph::Shape(shape));
        self.shapes.insert(shape, number);
        number
    }

    fn add(&mut self, glyph: Glyph) -> u32 {
        self.glyphs.push(glyph);
        self.glyphs.len() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glyph_keeps_its_number_and_each_style_has_its_own() {
        let mut glyphs = Glyphs::default();
        let plain = glyphs.text(&['a' as u32], false, false, false);
        let bold = glyphs.text(&['a' as u32], true, false, false);
        let accented = glyphs.text(&['a' as u32, 0x301], false, false, false);
        assert_eq!(glyphs.text(&['a' as u32], false, false, false), plain);
        assert_eq!(glyphs.text(&['a' as u32, 0x301], false, false, false), accented);
        assert!(plain != bold && plain != accented && plain != 0);
        assert_eq!(glyphs.get(accented), Some(&Glyph::Text { text: "a\u{301}".into(), bold: false, italic: false, columns: 1 }));
        assert_eq!(glyphs.get(0), None);
    }

    #[test]
    fn box_drawing_is_a_shape_whatever_its_style() {
        let mut glyphs = Glyphs::default();
        let line = glyphs.text(&['─' as u32], false, false, false);
        assert_eq!(glyphs.text(&['─' as u32], true, false, false), line);
        assert_eq!(glyphs.get(line), Some(&Glyph::Shape(Shape::Char('─'))));
    }

    #[test]
    fn a_program_that_shows_ever_new_text_does_not_fill_memory() {
        let mut glyphs = Glyphs::default();
        for scalar in 0x4e00..0x4e10 {
            glyphs.text(&[scalar], false, false, true);
        }
        glyphs.trim_to(16);
        assert_eq!((glyphs.generation(), glyphs.get(16).is_some()), (0, true));
        glyphs.trim_to(15);
        assert_eq!((glyphs.generation(), glyphs.get(1)), (1, None));
    }
}
