//! Characters and lines drawn from rectangles, to the cell's own edges: a
//! font's would leave gaps between cells. The box, block and Braille geometry
//! is what Wheelhouse draws natively.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnderlineStyle {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    Char(char),
    Underline(UnderlineStyle),
    /// Lines in the text's own colour.
    Marks {
        strike: bool,
        overline: bool,
    },
}

/// A rectangle of a shape in its cell, and how much of the colour it takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub alpha: f32,
}

/// A box character's lines, one digit each for up, right, down and left: none,
/// light, heavy, double. From U+2500.
#[rustfmt::skip]
const BOX_LINES: [u16; 128] = [
    0x0101, 0x0202, 0x1010, 0x2020, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0110, 0x0210, 0x0120, 0x0220,
    0x0011, 0x0012, 0x0021, 0x0022, 0x1100, 0x1200, 0x2100, 0x2200,
    0x1001, 0x1002, 0x2001, 0x2002, 0x1110, 0x1210, 0x2110, 0x1120,
    0x2120, 0x2210, 0x1220, 0x2220, 0x1011, 0x1012, 0x2011, 0x1021,
    0x2021, 0x2012, 0x1022, 0x2022, 0x0111, 0x0112, 0x0211, 0x0212,
    0x0121, 0x0122, 0x0221, 0x0222, 0x1101, 0x1102, 0x1201, 0x1202,
    0x2101, 0x2102, 0x2201, 0x2202, 0x1111, 0x1112, 0x1211, 0x1212,
    0x2111, 0x1121, 0x2121, 0x2112, 0x2211, 0x1122, 0x1221, 0x2212,
    0x1222, 0x2122, 0x2221, 0x2222, 0x0000, 0x0000, 0x0000, 0x0000,
    0x0303, 0x3030, 0x0310, 0x0130, 0x0330, 0x0013, 0x0031, 0x0033,
    0x1300, 0x3100, 0x3300, 0x1003, 0x3001, 0x3003, 0x1310, 0x3130,
    0x3330, 0x1013, 0x3031, 0x3033, 0x0313, 0x0131, 0x0333, 0x1303,
    0x3101, 0x3303, 0x1313, 0x3131, 0x3333, 0x0000, 0x0000, 0x0000,
    0x0000, 0x0000, 0x0000, 0x0000, 0x0001, 0x1000, 0x0100, 0x0010,
    0x0002, 0x2000, 0x0200, 0x0020, 0x0201, 0x1020, 0x0102, 0x2010,
];
const LIGHT: u16 = 1;
const HEAVY: u16 = 2;
const DOUBLE: u16 = 3;

/// Samples a side of a pixel, for an edge that is not straight.
const SAMPLES: u32 = 4;

impl Shape {
    /// The shape of a character that is drawn as one.
    pub(crate) fn of(character: char) -> Option<Self> {
        let drawn = match character {
            '\u{2504}'..='\u{250b}' | '\u{254c}'..='\u{254f}' | '\u{256d}'..='\u{2570}' => true,
            '\u{2500}'..='\u{257f}' => BOX_LINES[character as usize - 0x2500] != 0,
            '\u{2580}'..='\u{259f}' | '\u{2800}'..='\u{28ff}' => true,
            '\u{e0b0}' | '\u{e0b2}' | '\u{e0b4}' | '\u{e0b6}' => true,
            _ => false,
        };
        drawn.then_some(Self::Char(character))
    }

    /// Its ink in a cell of this size, in whole pixels.
    pub fn ink(self, width: f32, height: f32) -> Vec<Ink> {
        let mut pen = Pen { width, height, ink: Vec::new() };
        match self {
            Self::Char(character) => pen.character(character),
            Self::Underline(style) => pen.underline(style),
            Self::Marks { strike, overline } => {
                let thickness = pen.line();
                if strike {
                    let y = (height * 0.5).floor();
                    pen.rect(0.0, y, width, y + thickness);
                }
                if overline {
                    pen.rect(0.0, 0.0, width, thickness);
                }
            }
        }
        pen.ink
    }
}

/// Where a line that is one of `(light, heavy)` wide starts and ends across a
/// cell, and the outside of a double one.
#[derive(Clone, Copy)]
struct Across {
    light: (f32, f32),
    heavy: (f32, f32),
    double: (f32, f32),
}

impl Across {
    fn new(length: f32, light: f32, heavy: f32) -> Self {
        let middle = |thickness: f32| {
            let start = ((length - thickness) * 0.5).floor();
            (start, start + thickness)
        };
        let (from, to) = middle(light);
        Self { light: (from, to), heavy: middle(heavy), double: (from - light, to + light) }
    }

    /// How far a line runs into the crossing. `sides` are the lines that cross
    /// it, `other` the one that goes on from it.
    fn meet(&self, line: u16, other: u16, sides: (u16, u16)) -> (f32, f32) {
        if sides.0 == HEAVY || sides.1 == HEAVY {
            self.heavy
        } else if sides.0 != sides.1 || line == other {
            if sides.0 == DOUBLE || sides.1 == DOUBLE {
                self.double
            } else {
                self.light
            }
        } else if sides == (0, 0) {
            self.light
        } else {
            (self.light.1, self.light.0)
        }
    }
}

struct Pen {
    width: f32,
    height: f32,
    ink: Vec<Ink>,
}

impl Pen {
    fn shade(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, alpha: f32) {
        let (x0, y0, x1, y1) = (x0.max(0.0), y0.max(0.0), x1.min(self.width), y1.min(self.height));
        if x0 < x1 && y0 < y1 {
            self.ink.push(Ink { x0, y0, x1, y1, alpha });
        }
    }

    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.shade(x0, y0, x1, y1, 1.0);
    }

    /// The thickness of an underline, a strike or an overline.
    fn line(&self) -> f32 {
        (self.height * 0.08).floor().max(1.0)
    }

    /// Every pixel, by how much of it `inside` holds.
    fn cover(&mut self, inside: impl Fn(f32, f32) -> bool) {
        let step = 1.0 / SAMPLES as f32;
        for y in 0..self.height as u32 {
            let mut run: Option<Ink> = None;
            for x in 0..self.width as u32 {
                let (left, top) = (x as f32, y as f32);
                let held = (0..SAMPLES * SAMPLES)
                    .filter(|i| inside(left + ((i % SAMPLES) as f32 + 0.5) * step, top + ((i / SAMPLES) as f32 + 0.5) * step))
                    .count();
                let alpha = held as f32 / (SAMPLES * SAMPLES) as f32;
                match &mut run {
                    Some(run) if run.alpha == alpha => run.x1 += 1.0,
                    _ => {
                        self.ink.extend(run.take().filter(|run| run.alpha > 0.0));
                        run = Some(Ink { x0: left, y0: top, x1: left + 1.0, y1: top + 1.0, alpha });
                    }
                }
            }
            self.ink.extend(run.filter(|run| run.alpha > 0.0));
        }
    }

    fn underline(&mut self, style: UnderlineStyle) {
        let (width, height, line) = (self.width, self.height, self.line());
        match style {
            UnderlineStyle::Single => self.rect(0.0, height - line, width, height),
            UnderlineStyle::Double => {
                self.rect(0.0, height - line, width, height);
                self.rect(0.0, height - 3.0 * line, width, height - 2.0 * line);
            }
            UnderlineStyle::Curly => {
                // One wave a cell, so that it goes on into the next.
                let (swing, turn) = (line, std::f32::consts::TAU / width);
                let middle = height - swing - line * 0.5;
                self.cover(|x, y| {
                    (y - middle - swing * (x * turn).sin()).abs() * (1.0 + (swing * turn).powi(2)).sqrt().recip() < line * 0.5
                });
            }
            UnderlineStyle::Dotted => {
                let dots = (width / (2.0 * line)).round().max(1.0);
                for dot in 0..dots as u32 {
                    let x = (dot as f32 * width / dots).floor();
                    self.rect(x, height - line, x + line, height);
                }
            }
            UnderlineStyle::Dashed => {
                let gap = (width * 0.2).round().max(1.0);
                self.rect(gap, height - line, width - gap, height);
            }
        }
    }

    fn character(&mut self, character: char) {
        let (width, height) = (self.width, self.height);
        match character {
            '\u{2504}'..='\u{250b}' | '\u{254c}'..='\u{254f}' => self.dashes(character as u32),
            '\u{256d}'..='\u{2570}' => self.corner(character),
            '\u{2500}'..='\u{257f}' => self.lines(BOX_LINES[character as usize - 0x2500]),
            '\u{2580}'..='\u{259f}' => self.block(character as u32),
            '\u{2800}'..='\u{28ff}' => self.braille(character as u32 - 0x2800),
            '\u{e0b0}' => self.cover(|x, y| x < width * (1.0 - (2.0 * y / height - 1.0).abs())),
            '\u{e0b2}' => self.cover(|x, y| width - x < width * (1.0 - (2.0 * y / height - 1.0).abs())),
            '\u{e0b4}' => self.cap(|x| x),
            '\u{e0b6}' => self.cap(|x| width - x),
            _ => {}
        }
    }

    /// Half a capsule. `from_join` is the distance from its flat edge.
    fn cap(&mut self, from_join: impl Fn(f32) -> f32) {
        let height = self.height;
        let radius = self.width.min(height / 2.0);
        self.cover(|x, y| {
            let past = (radius - y).max(y - (height - radius)).max(0.0);
            from_join(x).hypot(past) < radius
        });
    }

    fn thicknesses(&self) -> (f32, f32) {
        let least = self.width.min(self.height);
        let light = (least * 0.10).floor().max(1.0);
        (light, (least * 0.18).floor().max(light + 1.0))
    }

    /// A rounded corner, whose ends meet light lines.
    fn corner(&mut self, character: char) {
        let (light, heavy) = self.thicknesses();
        let (width, height) = (self.width, self.height);
        let centre = |length: f32| {
            let (from, to) = Across::new(length, light, heavy).light;
            (from + to) / 2.0
        };
        let (x, y) = (centre(width), centre(height));
        let right = matches!(character, '╭' | '╰');
        let down = matches!(character, '╭' | '╮');
        // A pixel short, so that the last of each end is straight.
        let radius = (if right { width - x } else { x }.min(if down { height - y } else { y }) - 1.0).max(0.0);
        let turn = (if right { x + radius } else { x - radius }, if down { y + radius } else { y - radius });
        self.cover(|px, py| {
            let (across, along) = (if right { turn.0 - px } else { px - turn.0 }, if down { turn.1 - py } else { py - turn.1 });
            if across > 0.0 && along > 0.0 {
                (across.hypot(along) - radius).abs() < light / 2.0
            } else if across > 0.0 {
                (px - x).abs() < light / 2.0
            } else {
                along > 0.0 && (py - y).abs() < light / 2.0
            }
        });
    }

    fn lines(&mut self, lines: u16) {
        let (light, heavy) = self.thicknesses();
        let (width, height) = (self.width, self.height);
        let (up, right, down, left) = (lines >> 12, lines >> 8 & 0xf, lines >> 4 & 0xf, lines & 0xf);
        let (rows, columns) = (Across::new(height, light, heavy), Across::new(width, light, heavy));

        let up_end = rows.meet(up, down, (left, right)).1;
        let down_start = rows.meet(down, up, (left, right)).0;
        let left_end = columns.meet(left, right, (up, down)).1;
        let right_start = columns.meet(right, left, (up, down)).0;

        // Between two double lines that cross, each stops at the other's inside.
        let inside = |line: u16, at: f32, meets: f32| if line == DOUBLE { at } else { meets };
        match up {
            LIGHT => self.rect(columns.light.0, 0.0, columns.light.1, up_end),
            HEAVY => self.rect(columns.heavy.0, 0.0, columns.heavy.1, up_end),
            DOUBLE => {
                self.rect(columns.double.0, 0.0, columns.light.0, inside(left, rows.light.0, up_end));
                self.rect(columns.light.1, 0.0, columns.double.1, inside(right, rows.light.0, up_end));
            }
            _ => {}
        }
        match right {
            LIGHT => self.rect(right_start, rows.light.0, width, rows.light.1),
            HEAVY => self.rect(right_start, rows.heavy.0, width, rows.heavy.1),
            DOUBLE => {
                self.rect(inside(up, columns.light.1, right_start), rows.double.0, width, rows.light.0);
                self.rect(inside(down, columns.light.1, right_start), rows.light.1, width, rows.double.1);
            }
            _ => {}
        }
        match down {
            LIGHT => self.rect(columns.light.0, down_start, columns.light.1, height),
            HEAVY => self.rect(columns.heavy.0, down_start, columns.heavy.1, height),
            DOUBLE => {
                self.rect(columns.double.0, inside(left, rows.light.1, down_start), columns.light.0, height);
                self.rect(columns.light.1, inside(right, rows.light.1, down_start), columns.double.1, height);
            }
            _ => {}
        }
        match left {
            LIGHT => self.rect(0.0, rows.light.0, left_end, rows.light.1),
            HEAVY => self.rect(0.0, rows.heavy.0, left_end, rows.heavy.1),
            DOUBLE => {
                self.rect(0.0, rows.double.0, inside(up, columns.light.0, left_end), rows.light.0);
                self.rect(0.0, rows.light.1, inside(down, columns.light.0, left_end), rows.double.1);
            }
            _ => {}
        }
    }

    fn dashes(&mut self, code: u32) {
        let (light, heavy) = self.thicknesses();
        let (thickness, upright) = (if code & 1 == 1 { heavy } else { light }, code & 2 == 2);
        let dashes = match code {
            0x2508..=0x250b => 4.0,
            0x254c..=0x254f => 2.0,
            _ => 3.0,
        };
        let (length, breadth) = if upright { (self.height, self.width) } else { (self.width, self.height) };
        let from = ((breadth - thickness) * 0.5).floor();
        for dash in 0..dashes as u32 {
            let start = (length * (dash as f32 + 0.08) / dashes).floor();
            let end = (length * (dash as f32 + 0.92) / dashes).ceil().min(length);
            if upright {
                self.rect(from, start, from + thickness, end);
            } else {
                self.rect(start, from, end, from + thickness);
            }
        }
    }

    fn block(&mut self, code: u32) {
        let (width, height) = (self.width, self.height);
        let eighths = |length: f32, count: u32| length * count as f32 / 8.0;
        match code {
            0x2580 => self.rect(0.0, 0.0, width, (height * 0.5).floor()),
            0x2581..=0x2588 => self.rect(0.0, (height - eighths(height, code - 0x2580)).floor(), width, height),
            0x2589..=0x258f => self.rect(0.0, 0.0, eighths(width, 0x2590 - code).floor(), height),
            0x2590 => self.rect((width * 0.5).floor(), 0.0, width, height),
            0x2591..=0x2593 => self.shade(0.0, 0.0, width, height, (code - 0x2590) as f32 * 0.25),
            0x2594 => self.rect(0.0, 0.0, width, eighths(height, 1).floor().max(1.0)),
            0x2595 => self.rect((width - eighths(width, 1)).floor(), 0.0, width, height),
            _ => {
                // Upper left, upper right, lower left, lower right.
                let quadrants = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111][code as usize - 0x2596];
                let (x, y) = ((width * 0.5).floor(), (height * 0.5).floor());
                for (bit, x0, y0, x1, y1) in [(8, 0.0, 0.0, x, y), (4, x, 0.0, width, y), (2, 0.0, y, x, height), (1, x, y, width, height)]
                {
                    if quadrants & bit != 0 {
                        self.rect(x0, y0, x1, y1);
                    }
                }
            }
        }
    }

    /// Dots spread as evenly as whole pixels allow, as Ghostty spreads them.
    fn braille(&mut self, pattern: u32) {
        let (width, height) = (self.width as i32, self.height as i32);
        let mut dot = (width / 4).min(height / 8);
        let (mut x_gap, mut y_gap) = (width / 4, height / 8);
        let (mut x_margin, mut y_margin) = (x_gap / 2, y_gap / 2);
        let mut x_left = width - 2 * x_margin - x_gap - 2 * dot;
        let mut y_left = height - 2 * y_margin - 3 * y_gap - 4 * dot;
        if x_left >= 2 && y_left >= 4 && dot == 0 {
            (dot, x_left, y_left) = (dot + 1, x_left - 2, y_left - 4);
        }
        if x_left >= 2 && x_margin == 0 {
            (x_margin, x_left) = (1, x_left - 2);
        }
        if y_left >= 2 && y_margin == 0 {
            (y_margin, y_left) = (1, y_left - 2);
        }
        if x_left >= 1 {
            (x_gap, x_left) = (x_gap + 1, x_left - 1);
        }
        if y_left >= 3 {
            (y_gap, y_left) = (y_gap + 1, y_left - 3);
        }
        if x_left >= 2 {
            (x_margin, x_left) = (x_margin + 1, x_left - 2);
        }
        if y_left >= 2 {
            (y_margin, y_left) = (y_margin + 1, y_left - 2);
        }
        if x_left >= 2 && y_left >= 4 {
            dot += 1;
        }
        for (index, bit) in [0x01, 0x08, 0x02, 0x10, 0x04, 0x20, 0x40, 0x80].into_iter().enumerate() {
            if pattern & bit != 0 {
                let x = x_margin + (index as i32 % 2) * (dot + x_gap);
                let y = y_margin + (index as i32 / 2) * (dot + y_gap);
                self.rect(x as f32, y as f32, (x + dot) as f32, (y + dot) as f32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cell as rows of ink, `#` where it is whole.
    fn draw(shape: Shape, width: usize, height: usize) -> Vec<String> {
        let mut cell = vec![vec![0.0f32; width]; height];
        for ink in shape.ink(width as f32, height as f32) {
            assert!(
                ink.x0 >= 0.0 && ink.y0 >= 0.0 && ink.x1 <= width as f32 && ink.y1 <= height as f32,
                "{shape:?} leaves its cell: {ink:?}"
            );
            for row in &mut cell[ink.y0 as usize..ink.y1 as usize] {
                for pixel in &mut row[ink.x0 as usize..ink.x1 as usize] {
                    *pixel = pixel.max(ink.alpha);
                }
            }
        }
        let shade = |alpha: &f32| {
            if *alpha == 0.0 {
                '.'
            } else if *alpha == 1.0 {
                '#'
            } else {
                '+'
            }
        };
        cell.iter().map(|row| row.iter().map(shade).collect()).collect()
    }

    fn character(character: char, width: usize, height: usize) -> Vec<String> {
        draw(Shape::of(character).unwrap(), width, height)
    }

    fn transposed(rows: &[String]) -> Vec<String> {
        (0..rows[0].len()).map(|x| rows.iter().map(|row| row.as_bytes()[x] as char).collect()).collect()
    }

    #[test]
    fn lines_cross_and_turn_as_their_characters_say() {
        assert_eq!(character('┌', 7, 7), [".......", ".......", ".......", "...####", "...#...", "...#...", "...#..."]);
        assert_eq!(character('┼', 5, 5), ["..#..", "..#..", "#####", "..#..", "..#.."]);
        assert_eq!(character('╔', 7, 7), [".......", ".......", "..#####", "..#....", "..#.###", "..#.#..", "..#.#.."]);
        assert_eq!(character('╬', 7, 7), ["..#.#..", "..#.#..", "###.###", ".......", "###.###", "..#.#..", "..#.#.."]);
        assert_eq!(character('┃', 6, 2), ["..##..", "..##.."]);
    }

    #[test]
    fn every_drawn_character_stays_in_its_cell_at_any_size() {
        for (width, height) in [(1, 1), (3, 6), (8, 17), (17, 34), (24, 11)] {
            for scalar in (0x2500..0x2600).chain(0x2800..0x2900).chain(0xe0b0..0xe0b8) {
                if let Some(shape) = char::from_u32(scalar).and_then(Shape::of) {
                    draw(shape, width, height);
                }
            }
            for style in
                [UnderlineStyle::Single, UnderlineStyle::Double, UnderlineStyle::Curly, UnderlineStyle::Dotted, UnderlineStyle::Dashed]
            {
                draw(Shape::Underline(style), width.max(4), height.max(6));
            }
        }
    }

    #[test]
    fn a_line_leaves_a_cell_where_the_next_cell_takes_it_up() {
        for (width, height) in [(7, 15), (8, 17), (17, 34)] {
            let right = |c| transposed(&character(c, width, height)).last().unwrap().clone();
            let left = |c| transposed(&character(c, width, height))[0].clone();
            let bottom = |c| character(c, width, height).last().unwrap().clone();
            let top = |c| character(c, width, height)[0].clone();
            for (from, to) in [('╭', '─'), ('─', '╮'), ('├', '┤'), ('═', '╗'), ('━', '┓')] {
                assert_eq!(right(from), left(to), "{from}{to} at {width}x{height}");
            }
            for (from, to) in [('╭', '│'), ('│', '╯'), ('║', '╝'), ('┃', '┗')] {
                assert_eq!(bottom(from), top(to), "{from} over {to} at {width}x{height}");
            }
        }
    }

    #[test]
    fn blocks_fill_and_quadrants_sit_where_they_should() {
        assert_eq!(character('█', 2, 2), ["##", "##"]);
        assert_eq!(character('▀', 2, 4), ["##", "##", "..", ".."]);
        assert_eq!(character('▞', 4, 4), ["..##", "..##", "##..", "##.."]);
        assert_eq!(character('▙', 4, 4), ["##..", "##..", "####", "####"]);
        assert_eq!(character('▒', 1, 1), ["+"]);
        assert_eq!(character('⣿', 8, 16).concat().matches('#').count(), 8 * 4);
    }

    #[test]
    fn each_underline_style_is_its_own() {
        let styles =
            [UnderlineStyle::Single, UnderlineStyle::Double, UnderlineStyle::Curly, UnderlineStyle::Dotted, UnderlineStyle::Dashed];
        let drawn: Vec<_> = styles.map(|style| draw(Shape::Underline(style), 10, 20)).into();
        for (i, one) in drawn.iter().enumerate() {
            assert!(one[..14].iter().all(|row| row == ".........."), "{:?} rises into the text", styles[i]);
            assert!(drawn[i + 1..].iter().all(|other| other != one));
        }
        assert_eq!(drawn[1][17..], ["##########", "..........", "##########"]);
    }
}
