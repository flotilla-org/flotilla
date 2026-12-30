//! Where a client's rows are read from, as it is handed the position and gives it back (#5913).
use super::Shape;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use flotilla_resources::engine_records::LogPosition;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A position in each home's log. A client holds it as text it makes nothing of.
#[derive(Serialize, Deserialize)]
struct Place {
    #[serde(rename = "l")]
    at: LogPosition,
    /// How the rows were read from the records.
    #[serde(rename = "r")]
    reading: String,
}

/// What names how this build reads the table `shape` describes from its records. Another build may
/// read more columns, or make one of others, with nothing written in between: a position it gave does
/// not say what that changed, and its client is sent the rows again.
pub(super) fn reading(shape: &Shape) -> String {
    let plan = shape.plan.as_ref().map(|plan| plan.reading());
    hex::encode(&Sha256::digest(format!("{:?}", (&shape.table, plan)))[..8])
}

/// `at` as a client is handed it.
pub(super) fn written(at: LogPosition, reading: &str) -> Option<String> {
    let place = Place { at, reading: reading.to_owned() };
    serde_json::to_vec(&place).ok().map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
}

/// The position a client gives back; none for text that is not one, or one of another reading.
pub(super) fn read(text: &str, reading: &str) -> Option<LogPosition> {
    let place: Place = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text).ok()?).ok()?;
    (place.reading == reading).then_some(place.at)
}
