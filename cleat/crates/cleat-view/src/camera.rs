//! Which part of the grid is seen, and how large. The grid is the session's;
//! someone else may have sized it, so it can be larger than the place it is
//! shown in.

const LEAST_ZOOM: f32 = 0.1;
const MOST_ZOOM: f32 = 8.0;

/// A font's measures, for a size of 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub advance: f32,
    pub ascent: f32,
    pub descent: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellSize {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    By(f32),
    /// Small enough to show the whole grid, and never larger than it is.
    Fit,
}

#[derive(Clone, Debug)]
pub(crate) struct Camera {
    width: f32,
    height: f32,
    /// The font's size at a zoom of 1.
    font_size: f32,
    line_height: f32,
    metrics: FontMetrics,
    zoom: Zoom,
    cols: usize,
    rows: usize,
    pan: (f32, f32),
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            font_size: 13.0,
            line_height: 1.2,
            metrics: FontMetrics { advance: 0.6, ascent: 0.9, descent: 0.2 },
            zoom: Zoom::By(1.0),
            cols: 0,
            rows: 0,
            pan: (0.0, 0.0),
        }
    }
}

impl Camera {
    pub fn set_font(&mut self, size: f32, line_height: f32, metrics: FontMetrics) {
        (self.font_size, self.line_height, self.metrics) = (size, line_height, metrics);
        self.clamp();
    }

    pub fn set_size(&mut self, width: f32, height: f32) {
        (self.width, self.height) = (width, height);
        self.clamp();
    }

    pub fn set_grid(&mut self, cols: usize, rows: usize) {
        (self.cols, self.rows) = (cols, rows);
        self.clamp();
    }

    fn cell_at(&self, font_size: f32) -> CellSize {
        let line = (self.metrics.ascent + self.metrics.descent) * self.line_height;
        CellSize { width: (font_size * self.metrics.advance).round().max(1.0), height: (font_size * line).ceil().max(1.0) }
    }

    /// The font size that shows the grid as zoomed.
    pub fn font_size(&self) -> f32 {
        match self.zoom {
            Zoom::By(factor) => self.font_size * factor,
            Zoom::Fit => {
                let line = (self.metrics.ascent + self.metrics.descent) * self.line_height;
                let (width, height) = ((self.width / self.cols.max(1) as f32).floor(), (self.height / self.rows.max(1) as f32).floor());
                self.font_size.min(width / self.metrics.advance).min(height / line).max(1.0)
            }
        }
    }

    pub fn cell(&self) -> CellSize {
        self.cell_at(self.font_size())
    }

    /// A cell at a zoom of 1: what the session is told, whatever the zoom.
    pub fn session_cell(&self) -> CellSize {
        self.cell_at(self.font_size)
    }

    /// The columns and rows there is room for at a zoom of 1, or `None` while
    /// it has no room at all, as when it is hidden.
    pub fn room(&self) -> Option<(u16, u16)> {
        let cell = self.session_cell();
        let count = |length: f32, cell: f32| ((length / cell) as u16).max(1);
        (self.width > 0.0 && self.height > 0.0).then(|| (count(self.width, cell.width), count(self.height, cell.height)))
    }

    /// From a cell's top to its text's baseline.
    pub fn baseline(&self) -> f32 {
        let size = self.font_size();
        ((self.cell().height + (self.metrics.ascent - self.metrics.descent) * size) / 2.0).floor()
    }

    /// What of the grid is at the left and top edge.
    pub fn pan(&self) -> (f32, f32) {
        (self.pan.0.round(), self.pan.1.round())
    }

    pub fn zoom(&self) -> f32 {
        self.font_size() / self.font_size
    }

    /// How far the grid goes on past each edge it can be panned to.
    fn reach(&self) -> (f32, f32) {
        let cell = self.cell();
        ((self.cols as f32 * cell.width - self.width).max(0.0), (self.rows as f32 * cell.height - self.height).max(0.0))
    }

    fn clamp(&mut self) {
        let reach = self.reach();
        self.pan = (self.pan.0.clamp(0.0, reach.0), self.pan.1.clamp(0.0, reach.1));
    }

    /// Move over the grid, and give back what was past its edge.
    pub fn pan_by(&mut self, (x, y): (f32, f32)) -> (f32, f32) {
        let before = self.pan;
        self.pan = (before.0 + x, before.1 + y);
        self.clamp();
        (x - (self.pan.0 - before.0), y - (self.pan.1 - before.1))
    }

    /// Zoom, and keep the part of the grid that is at `about` there.
    pub fn set_zoom(&mut self, zoom: Zoom, about: (f32, f32)) {
        let before = self.cell();
        self.zoom = match zoom {
            Zoom::By(factor) if factor.is_finite() => Zoom::By(factor.clamp(LEAST_ZOOM, MOST_ZOOM)),
            Zoom::By(_) => return,
            Zoom::Fit => Zoom::Fit,
        };
        let after = self.cell();
        let keep = |pan: f32, at: f32, before: f32, after: f32| (pan + at) / before * after - at;
        self.pan = (keep(self.pan.0, about.0, before.width, after.width), keep(self.pan.1, about.1, before.height, after.height));
        self.clamp();
    }

    /// Pan no further than it takes to show a cell.
    pub fn reveal(&mut self, row: usize, col: usize, columns: usize) {
        let cell = self.cell();
        let show = |pan: f32, room: f32, from: f32, to: f32| pan.max(to - room).min(from);
        let (left, top) = (col as f32 * cell.width, row as f32 * cell.height);
        self.pan.0 = show(self.pan.0, self.width, left, left + columns as f32 * cell.width);
        self.pan.1 = show(self.pan.1, self.height, top, top + cell.height);
        self.clamp();
    }

    /// The cell at a point, by row then column: the nearest, off the grid.
    pub fn cell_under(&self, point: (f32, f32)) -> (usize, usize) {
        let (col, row) = self.on_grid(point);
        let nearest = |at: f32, count: usize| (at.max(0.0) as usize).min(count.saturating_sub(1));
        (nearest(row, self.rows), nearest(col, self.cols))
    }

    /// A point in columns and rows.
    pub fn on_grid(&self, point: (f32, f32)) -> (f32, f32) {
        let (cell, pan) = (self.cell(), self.pan());
        ((pan.0 + point.0) / cell.width, (pan.1 + point.1) / cell.height)
    }

    pub fn holds(&self, point: (f32, f32)) -> bool {
        let (col, row) = self.on_grid(point);
        point.0 >= 0.0
            && point.1 >= 0.0
            && point.0 < self.width
            && point.1 < self.height
            && col < self.cols as f32
            && row < self.rows as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cells of 10 by 20 in a place for 40 by 10 of them.
    fn camera(cols: usize, rows: usize) -> Camera {
        let mut camera = Camera::default();
        camera.set_font(20.0, 1.0, FontMetrics { advance: 0.5, ascent: 0.75, descent: 0.25 });
        camera.set_size(405.0, 210.0);
        camera.set_grid(cols, rows);
        camera
    }

    #[test]
    fn it_asks_for_what_it_has_room_for_at_any_zoom() {
        let mut camera = camera(40, 10);
        assert_eq!((camera.cell(), camera.room()), (CellSize { width: 10.0, height: 20.0 }, Some((40, 10))));
        camera.set_zoom(Zoom::By(2.0), (0.0, 0.0));
        assert_eq!((camera.cell(), camera.room()), (CellSize { width: 20.0, height: 40.0 }, Some((40, 10))));
        camera.set_size(0.0, 0.0);
        assert_eq!(camera.room(), None);
    }

    #[test]
    fn panning_stops_at_the_edges_and_gives_back_the_rest() {
        let mut fits = camera(40, 10);
        assert_eq!(fits.pan_by((3.0, -7.0)), (3.0, -7.0));
        let mut wide = camera(100, 10);
        assert_eq!(wide.pan_by((200.0, 5.0)), (0.0, 5.0));
        assert_eq!(wide.pan_by((500.0, 0.0)), (105.0, 0.0));
        assert_eq!(wide.pan(), (595.0, 0.0));
        // The grid shrinks under it.
        wide.set_grid(50, 10);
        assert_eq!(wide.pan(), (95.0, 0.0));
    }

    #[test]
    fn zooming_keeps_what_is_under_the_fingers() {
        let mut camera = camera(100, 100);
        camera.pan_by((300.0, 400.0));
        let at = (120.0, 80.0);
        let before = camera.on_grid(at);
        camera.set_zoom(Zoom::By(3.0), at);
        assert_eq!(camera.on_grid(at), before);
    }

    #[test]
    fn fitting_shows_all_of_a_large_grid_and_does_not_blow_up_a_small_one() {
        for (cols, rows) in [(200, 60), (81, 11), (41, 100), (1000, 3)] {
            let mut camera = camera(cols, rows);
            camera.set_zoom(Zoom::Fit, (0.0, 0.0));
            let cell = camera.cell();
            assert!(cols as f32 * cell.width <= 405.0 || cell.width == 1.0, "{cols}x{rows}: {cell:?}");
            assert!(rows as f32 * cell.height <= 210.0, "{cols}x{rows}: {cell:?}");
        }
        let mut small = camera(10, 2);
        small.set_zoom(Zoom::Fit, (0.0, 0.0));
        assert_eq!(small.zoom(), 1.0);
    }

    #[test]
    fn revealing_moves_no_further_than_it_must() {
        let mut camera = camera(100, 10);
        camera.reveal(0, 10, 1);
        assert_eq!(camera.pan(), (0.0, 0.0));
        camera.reveal(0, 60, 2);
        assert_eq!(camera.pan(), (215.0, 0.0));
        camera.reveal(0, 5, 1);
        assert_eq!(camera.pan(), (50.0, 0.0));
    }

    #[test]
    fn a_point_off_the_grid_is_its_nearest_cell() {
        let camera = camera(100, 4);
        assert_eq!(camera.cell_under((-5.0, 500.0)), (3, 0));
        assert_eq!(camera.cell_under((25.0, 45.0)), (2, 2));
        assert!(camera.holds((25.0, 45.0)) && !camera.holds((25.0, 85.0)) && !camera.holds((-1.0, 0.0)));
    }
}
