//! The overview scene (docs/design/overview-scene.md). The overview is one
//! scene that every open workspace sits in, and a window's workspace region
//! is a camera on it: a workspace is open when the camera fits its tile.
//!
//! Three steps make the picture, each a function of the one before:
//! [`logical_layout`] groups the overview's items by its Structure
//! ([`default_structure`]), [`scene`] places
//! them for a view mode, and a [`CameraRig`] flies between the cameras the
//! scene gives ([`Scene::rest_camera`], [`Scene::overview_camera`],
//! [`Scene::group_camera`]). All three are pure; a host draws the scene
//! through the camera.
mod camera;
pub mod document;
mod grid;
mod items;
mod logical;
mod morph;
pub mod navigation;
pub mod profiles;
mod scene;
pub mod scroller;
pub mod spatial;
pub mod summary;
mod views;
mod window;

pub use camera::{ease_out, Camera, CameraRig, Flight, FlightTiming, ZoomPath};
pub use items::{default_structure, Facet, Facts, Grouping, OverviewItem, OverviewItems, Subject};
pub use logical::{
    closed_layout, entries, logical_layout, Cluster, Group, GroupKey, LogicalLayout, OverviewEntry, OverviewStep, Tile, LOCAL_SECTION_KIND,
    OTHER_GROUP_ID, OTHER_WORKSPACES,
};
pub use morph::{morph, MORPH_MS};
pub use scene::{scene, GridPacking, Scene, SceneCluster, SceneGroup, SceneOptions, SceneRect, SceneTile, ViewMode, Zoom};
pub use views::ItemView;
pub use window::{Budget, OverviewMode, OverviewWindow, Stretch};

#[cfg(test)]
mod tests;
