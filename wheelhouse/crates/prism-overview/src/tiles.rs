//! One batch type per submission, with one shared pool of immutable slots.
//! A queued frame keeps its original type across a projection change.
use std::sync::Arc;
use wheelhouse_core::overview::spatial::Tile;

pub const MAX: usize = 512;

/// Preserve the wh_prism_step ABI. Only the flat adapter needs the atlas
/// rectangle and label extent. The trailing fields remain for C clients.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FlatTile {
    pub rect: [f32; 4],
    pub group: u64,
    pub current: u32,
    pub attention: u32,
    pub summary_count: u32,
    pub label_bottom: f32,
    pub cluster: u64,
    pub item: u64,
    pub status: u32,
    pub axes: [f32; 3],
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Batch<S, F> {
    Spatial(S),
    Flat(F),
}
pub(super) type Storage = Batch<[Tile; MAX], [FlatTile; MAX]>;
pub(super) type Input<'a> = Batch<&'a [Tile], &'a [FlatTile]>;
pub(super) type Tiles = Arc<Storage>;

impl Storage {
    pub(super) fn view(&self, n: usize) -> Input<'_> {
        match self {
            Self::Spatial(a) => Batch::Spatial(&a[..n]),
            Self::Flat(a) => Batch::Flat(&a[..n]),
        }
    }

    pub(super) fn write(&mut self, input: Input<'_>) {
        match input {
            Batch::Spatial(src) => {
                if !matches!(self, Self::Spatial(_)) {
                    *self = Self::Spatial([Tile::default(); MAX]);
                }
                let Self::Spatial(dst) = self else { unreachable!() };
                dst[..src.len()].copy_from_slice(src);
            }
            Batch::Flat(src) => {
                if !matches!(self, Self::Flat(_)) {
                    *self = Self::Flat([FlatTile::default(); MAX]);
                }
                let Self::Flat(dst) = self else { unreachable!() };
                dst[..src.len()].copy_from_slice(src);
            }
        }
    }
}

impl Input<'_> {
    pub(super) fn len(self) -> usize {
        match self {
            Self::Spatial(a) => a.len(),
            Self::Flat(a) => a.len(),
        }
    }
}

pub(super) fn empty_tiles() -> Tiles {
    Arc::new(Batch::Spatial([Tile::default(); MAX]))
}
