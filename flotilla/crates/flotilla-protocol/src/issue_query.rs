//! Issue query service types shared between core and protocol.

use rigging_alloc::held::HeapBytes;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::provider_data::Issue;

/// The label that makes an issue eligible for the awareness band.
pub const READY_ISSUE_LABEL: &str = "ready";

/// Parameters for an issue query.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, flotilla_schema::Shaped, HeapBytes)]
pub struct IssueQuery {
    pub search: Option<String>,
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub match_fields: BTreeMap<String, Vec<String>>,
}

/// A single page of query results.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped, HeapBytes)]
#[shape(serde)]
pub struct IssueResultPage {
    pub items: Vec<Issue>,
    pub total: Option<u32>,
    pub has_more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_data::{IssueRef, IssueSource, IssueState};

    #[test]
    fn issue_query_default_has_no_search() {
        let q = IssueQuery::default();
        assert!(q.search.is_none());
        assert!(q.label.is_none());
        assert!(q.match_fields.is_empty());
    }

    #[test]
    fn issue_result_page_serde_roundtrip() {
        let page = IssueResultPage {
            items: vec![Issue {
                reference: IssueRef {
                    source: IssueSource { service: "https://github.com".into(), scope: "owner/repo".into() },
                    id: "1".into(),
                },
                title: "Bug".into(),
                body: None,
                state: IssueState::Open,
                labels: vec![],
                assignees: vec![],
                as_of: "2026-07-15T09:30:00Z".parse().expect("valid timestamp"),
                observed_at: None,
                provider_name: "github".into(),
                provider_display_name: "GitHub".into(),
            }],
            total: Some(42),
            has_more: true,
        };
        let json = serde_json::to_string(&page).expect("serialize");
        let decoded: IssueResultPage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.total, Some(42));
        assert!(decoded.has_more);
    }
}
