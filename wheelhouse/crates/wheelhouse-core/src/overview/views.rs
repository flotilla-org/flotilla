//! The overview's Item Views (wheelhouse#960, #976): what an item draws as
//! at the size its Layout gives it, the richest that fits.

/// An Item View, from the plainest to the richest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ItemView {
    /// Its icon and attention, at any size.
    Chip,
    /// Its title, status and icon.
    Card,
    /// Its live workspace, drawn small.
    #[default]
    LivePreview,
}

impl ItemView {
    /// Richest first.
    pub const ALL: [ItemView; 3] = [ItemView::LivePreview, ItemView::Card, ItemView::Chip];

    /// The smallest size it is drawn at, in points: the prototype's, but a
    /// live preview's, which is below the prototype's 330: a row of the
    /// native overview in a 1200 by 800 window rests at about 126.
    pub fn min(self) -> (f64, f64) {
        match self {
            ItemView::Chip => (0.0, 0.0),
            ItemView::Card => (92.0, 52.0),
            ItemView::LivePreview => (112.0, 64.0),
        }
    }

    /// The richest view an item drawn `width` by `height` points fits. A
    /// view it was drawn as before, or one plainer than that, is kept down
    /// to three quarters of its smallest size, so one at the edge doesn't
    /// flicker and a shrinking one steps down a view at a time; a live
    /// preview needs a live workspace.
    pub fn fitting(width: f64, height: f64, live: bool, was: Option<ItemView>) -> ItemView {
        Self::ALL
            .into_iter()
            .filter(|view| live || *view != ItemView::LivePreview)
            .find(|&view| {
                let (w, h) = view.min();
                let keep = if was.is_some_and(|was| was >= view) { super::window::KEEP_OPEN } else { 1.0 };
                width >= w * keep && height >= h * keep
            })
            .unwrap_or(ItemView::Chip)
    }
}
