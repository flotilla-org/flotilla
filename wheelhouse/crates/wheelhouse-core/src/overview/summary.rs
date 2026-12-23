//! Group summaries for a presentation. The host supplies its viewport in
//! points and keeps fonts, column labels, input and painting.
use super::document::Metrics;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summary {
    Index,
    Scatter,
    Bubbles,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Row { top: f32, height: f32 },
    Disc { x: f32, y: f32, diameter: f32 },
}

pub struct Layout<'a> {
    metrics: &'a [Metrics],
    pub maximum: [f64; 2],
    largest: f64,
}

impl<'a> Layout<'a> {
    pub fn new(metrics: &'a [Metrics]) -> Self {
        let mut maximum = [1_f64; 2];
        let mut largest = 1_f64;
        for m in metrics {
            maximum[0] = maximum[0].max(m.x.unwrap_or_default());
            maximum[1] = maximum[1].max(m.y.unwrap_or_default());
            largest = largest.max(m.size);
        }
        Self { metrics, maximum, largest }
    }

    /// Marks retain the same order as the group metrics, including groups
    /// without coordinates. A missing axis gets a separate lane in Scatter.
    pub fn marks(&self, summary: Summary, [w, h]: [f32; 2]) -> impl Iterator<Item = Mark> + '_ {
        let n = self.metrics.len().max(1) as f32;
        let mut missing = 0;
        self.metrics.iter().enumerate().map(move |(i, m)| {
            let diameter = 30.0 + 65.0 * ((m.size / self.largest) as f32).sqrt();
            match summary {
                Summary::Index => {
                    let height = ((h - 128.0) / n).clamp(24.0, 50.0);
                    Mark::Row { top: 120.0 + i as f32 * height, height }
                }
                Summary::Bubbles => {
                    let angle = std::f32::consts::TAU * i as f32 / n;
                    Mark::Disc { x: w * (0.5 + 0.35 * angle.cos()), y: h * (0.54 + 0.34 * angle.sin()), diameter }
                }
                Summary::Scatter => match (m.x, m.y) {
                    (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Mark::Disc {
                        x: (85.0 + f64::from(w - 170.0) * x / self.maximum[0]) as f32,
                        y: (f64::from(h - 205.0) - f64::from(h - 355.0) * y / self.maximum[1]) as f32,
                        diameter,
                    },
                    _ => {
                        let x = (90 + 170 * missing) as f32;
                        missing += 1;
                        Mark::Disc { x, y: h - 90.0, diameter: 45.0 }
                    }
                },
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_and_zero_keep_their_own_positions_across_layouts() {
        let metrics = [
            Metrics { y: Some(4.), ..Default::default() },
            Metrics { x: Some(0.), y: Some(0.), ..Default::default() },
            Metrics { x: Some(6.), ..Default::default() },
        ];
        let layout = Layout::new(&metrics);
        assert_eq!(layout.maximum, [6., 4.]);
        let viewport = [1200., 800.];
        assert!(layout.marks(Summary::Scatter, viewport).eq([
            Mark::Disc { x: 90., y: 710., diameter: 45. },
            Mark::Disc { x: 85., y: 595., diameter: 30. },
            Mark::Disc { x: 260., y: 710., diameter: 45. },
        ]));
        assert_eq!(layout.marks(Summary::Index, viewport).count(), 3);
        assert_eq!(layout.marks(Summary::Bubbles, viewport).count(), 3);
    }
}
