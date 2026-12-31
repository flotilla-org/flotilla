//! The fleet's link prefix: where its addresses open in a browser. The root document gives it and
//! a push's link is under it.
use flotilla_core::in_process::DEFAULT_PROVISIONING_NAMESPACE;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{FleetDesignation, ResourceError, FLEET_DESIGNATION_NAME};
use url::Url;

const DEFAULT_HOST: &str = "https://flotilla.work";

/// The fleet's name, from the replicated designation; unnamed until that record exists.
pub(crate) async fn fleet(reads: &ResourceReads) -> Option<String> {
    match reads.keyed::<FleetDesignation>().get(DEFAULT_PROVISIONING_NAMESPACE, FLEET_DESIGNATION_NAME).await {
        Ok(designation) => designation.spec.fleet.filter(|fleet| !fleet.trim().is_empty()),
        Err(ResourceError::NotFound { .. }) => None,
        Err(error) => {
            tracing::warn!(%error, "reading the FleetDesignation failed; the fleet is taken as unnamed");
            None
        }
    }
}

/// `[web] link_prefix`, else the default under the fleet's name (percent-encoded as one path
/// segment); none while the fleet is unnamed and no prefix, or an empty one, is configured.
pub(crate) fn link_prefix(configured: Option<&str>, fleet: Option<&str>) -> Option<String> {
    let prefix = match configured.map(|prefix| prefix.trim_end_matches('/')).filter(|prefix| !prefix.is_empty()) {
        Some(prefix) => prefix.to_owned(),
        None => {
            let mut url = Url::parse(DEFAULT_HOST).expect("the default host is a URL");
            url.path_segments_mut().expect("an https URL has path segments").push(fleet?);
            url.into()
        }
    };
    Some(prefix.trim_end_matches('/').to_owned())
}

/// `<prefix>/<address>`, each of the address's segments escaped as a path segment.
pub(crate) fn link(prefix: &str, address: &str) -> Result<String, String> {
    let mut link = Url::parse(prefix).map_err(|error| format!("[web] link_prefix `{prefix}`: {error}"))?;
    let mut segments = link.path_segments_mut().map_err(|()| format!("[web] link_prefix `{prefix}` can hold no path"))?;
    segments.pop_if_empty().extend(address.split('/'));
    drop(segments);
    Ok(link.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_prefix_defaults_under_the_encoded_fleet_and_ignores_an_empty_configuration() {
        assert_eq!(link_prefix(None, Some("flotilla")).as_deref(), Some("https://flotilla.work/flotilla"));
        assert_eq!(link_prefix(None, Some("a b/c?d#e")).as_deref(), Some("https://flotilla.work/a%20b%2Fc%3Fd%23e"));
        assert_eq!(link_prefix(None, None), None);
        for empty in ["", "/", "//"] {
            assert_eq!(link_prefix(Some(empty), Some("f")).as_deref(), Some("https://flotilla.work/f"));
        }
        assert_eq!(link_prefix(Some("https://x.example/p/"), None).as_deref(), Some("https://x.example/p"));
    }

    #[test]
    fn a_link_is_the_address_under_the_prefix() {
        let link = |prefix, address| link(prefix, address).expect("a link");
        assert_eq!(
            link("https://flotilla.work/lab", "fleet:lab/role:operator/message:message-ab12"),
            "https://flotilla.work/lab/fleet:lab/role:operator/message:message-ab12"
        );
        assert_eq!(link("https://x.example", "message:a"), "https://x.example/message:a");
        // A segment's own reserved characters are escaped, so the address reads back whole.
        assert_eq!(link("https://x.example/p", "project:a b/role:x?y#z"), "https://x.example/p/project:a%20b/role:x%3Fy%23z");
        super::link("not a url", "message:a").expect_err("no URL");
    }
}
