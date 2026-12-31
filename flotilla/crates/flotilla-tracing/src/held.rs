//! What each part of the process holds in memory now, as `rigging_alloc::held` counts it.

use rigging_alloc::held;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub part: String,
    pub bytes: i64,
    /// How many of its own things it holds.
    pub items: i64,
}

/// What the allocator has from the system: more than what the parts hold, as its blocks are larger
/// than those asked for, and C code's are among them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heap {
    pub in_use_bytes: u64,
    /// Freed, and kept to be given out again.
    pub free_bytes: u64,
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
    /// Absent where the allocator does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heap: Option<Heap>,
}

/// Every part and what the process holds, with what its allocator says, `heap`.
pub fn report(heap: Option<Heap>) -> Report {
    let report = held::report();
    let (total, unclaimed) = (report.total, report.unclaimed());
    let parts = report.parts.into_iter().map(|part| Part { part: part.name, bytes: part.bytes, items: part.items }).collect();
    Report { parts, total, unclaimed, heap }
}
