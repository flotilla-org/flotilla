//! Convoy admission, placement planning, and project operations.
pub mod account_access;
pub mod account_pace;
pub mod admission;
pub mod admission_actions;
pub mod agent_draw;
pub mod convoy_admission;
pub mod convoy_ensure;
pub mod convoy_title;
pub mod dispatch_missions;
pub mod homes;
pub mod image_build;
pub mod kinds;
pub mod ports;
pub mod preview;
pub mod project_image_layers;
pub mod project_ops;
pub mod provider_placement;
pub mod random;
pub mod reconcilers;
pub mod repository_addressing;
pub mod repository_inspection;
pub mod standing;
pub mod support;
pub mod surfaces;
pub mod weights_verbs;

#[cfg(test)]
mod account_pin_tests;
#[cfg(test)]
mod at_limit_tests;
#[cfg(test)]
mod decision_tests;
#[cfg(test)]
mod draw_tests;
#[cfg(test)]
mod pace_tests;
#[cfg(test)]
mod test_support;
