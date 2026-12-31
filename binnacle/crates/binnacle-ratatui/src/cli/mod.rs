//! A CLI host for any Table Source ([`CliTable`]), described tables first:
//! print a table as aligned text, TSV, JSON or JSON lines ([`print()`]), take
//! the usual flags ([`Flags`]), or open the full widget inline below the
//! prompt, or full screen ([`Presentation`]), and hand back what the user
//! picked ([`run_inline`]). Each applies a [`binnacle_layout::Layout`]
//! (`binnacle_ratatui::Layout` is the scrollbar layout) through a Grid, so
//! a table prints as it shows.
//!
//! Everything but the viewport lives in `binnacle-cli`, which has no
//! ratatui in its tree, and is re-exported here.

mod fitted;
mod inline;
mod picker;

pub use binnacle_cli::*;
pub use inline::{InlineOptions, Live, Presentation, inline_height, run_inline, run_inline_with};
pub use picker::SubjectPicker;

use crate::Theme;

/// The Theme a CLI draws in: the preset `flag` (`--theme`) names, else the
/// plain one where `NO_COLOR` is set to anything, else Catppuccin Mocha.
/// The host reads the environment and passes `no_color`.
pub fn theme(flag: Option<&str>, no_color: Option<&str>) -> Result<Theme, FlagError> {
    match flag {
        Some(name) => Theme::named(name).ok_or_else(|| {
            let names = Theme::presets().map(|t| t.name.replace('_', "-"));
            FlagError(format!("--theme: no theme `{name}`: {}", names.join(", ")))
        }),
        None if no_color.is_some_and(|set| !set.is_empty()) => Ok(Theme::mono()),
        None => Ok(Theme::catppuccin_mocha()),
    }
}
