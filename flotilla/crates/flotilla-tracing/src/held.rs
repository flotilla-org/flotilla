//! What each part of the process holds in memory now, as `rigging_alloc::held` counts it.

use rigging_alloc::held;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub part: String,
    pub bytes: i64,
    /// How many of its own things it holds; absent where it counts none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Largest first.
    pub parts: Vec<Part>,
    /// The bytes the process has allocated and not freed; absent where nothing counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    /// `total` less what every part holds: below zero where the parts claim more than there is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unclaimed: Option<i64>,
}

pub fn report() -> Report {
    let report = held::report();
    let mut parts: Vec<Part> =
        report.parts.iter().map(|part| Part { part: part.name.to_string(), bytes: part.bytes, items: part.items }).collect();
    parts.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.part.cmp(&b.part)));
    Report { parts, total: report.total, unclaimed: report.unclaimed() }
}
