use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ResourceError;

pub const PREPARED_SNAPSHOT_LABEL: &str = "flotilla.work/prepared-snapshot";
pub const WORKFLOW_SNAPSHOT_KIND: &str = "workflow";
pub const PLACEMENT_SNAPSHOT_KIND: &str = "placement";

/// The short, stable JSON content digest used by prepared snapshots and
/// last-applied manifest annotations.
pub fn content_hash(value: &Value) -> Result<String, ResourceError> {
    let encoded = serde_json::to_vec(value).map_err(|error| ResourceError::decode(format!("encode content for digest: {error}")))?;
    let digest = Sha256::digest(encoded);
    Ok(hex::encode(&digest[..6]))
}

/// Whether `labels` mark a prepared snapshot of `kind`. Every writer labels its snapshots.
pub fn is_prepared_snapshot(labels: &std::collections::BTreeMap<String, String>, kind: &str) -> bool {
    labels.get(PREPARED_SNAPSHOT_LABEL).is_some_and(|value| value == kind)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn a_snapshot_is_known_by_its_label_not_its_name() {
        let labelled = BTreeMap::from([(PREPARED_SNAPSHOT_LABEL.to_owned(), WORKFLOW_SNAPSHOT_KIND.to_owned())]);
        assert!(is_prepared_snapshot(&labelled, WORKFLOW_SNAPSHOT_KIND));
        assert!(!is_prepared_snapshot(&labelled, PLACEMENT_SNAPSHOT_KIND));
        assert!(!is_prepared_snapshot(&BTreeMap::new(), WORKFLOW_SNAPSHOT_KIND));
    }

    // Prepared snapshots are named by this digest, so its spelling is fixed (#5270).
    #[test]
    fn a_content_hash_is_the_first_six_digest_bytes_in_hex() {
        assert_eq!(super::content_hash(&serde_json::json!({"a": 1})).unwrap(), "015abd7f5cc5");
    }
}
