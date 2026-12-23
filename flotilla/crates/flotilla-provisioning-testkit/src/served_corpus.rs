//! The served part of the stored-record corpus (ADR 0047, #4395): how this build reads a served
//! document (`apiVersion`, `kind`, `spec`, `status`). The corpus tests read every corpus document
//! through [`check`], and `scripts/capture-stored-corpus` checks each document it keeps through
//! the same function, so it masks only what no test reads.
//!
//! [`check`] decodes a document's spec and status as its kind's and compares its typed query
//! index with its JSON document's ([`index_keys`], over [`object`]'s metadata); a Host's status
//! also maps to its observation, which keeps the agent adapters, held credentials and credential
//! expiries the status reports.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_provisioning::engine::host_observation::observation;
use flotilla_resources::{Host, HostSpec, HostStatus, ObjectMeta, OwnerReference, Resource, ResourceObject};
use flotilla_store::{object_index_keys, value_index_keys, visit_registered_kinds, RegisteredKindVisitor};
use serde_json::Value as Json;

/// Index keys, sorted.
pub type Keys = BTreeSet<(String, String)>;

/// What [`check`] read.
#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    /// A document of a registered kind, read as described above.
    Read(Report),
    /// A document of a kind this build does not register, which nothing reads.
    Unregistered,
}

/// A read document's kind, the declared query paths holding a value in it, and whether it was a
/// Host whose status mapped to its observation.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub kind: &'static str,
    pub indexed: BTreeSet<&'static str>,
    pub observed: bool,
}

/// Reads `document` as this build reads its kind's records; the error names what failed.
pub fn check(document: &Json) -> Result<Checked, String> {
    let kind = document.get("kind").and_then(Json::as_str).ok_or("the document has no kind")?;
    if kind == Host::API_PATHS.kind {
        return host(document).map(Checked::Read).map_err(|error| format!("{kind}: {error}"));
    }
    let mut reading = Reading { kind, document, result: None };
    visit_registered_kinds(&mut reading);
    match reading.result {
        None => Ok(Checked::Unregistered),
        Some(result) => result.map(Checked::Read).map_err(|error| format!("{kind}: {error}")),
    }
}

struct Reading<'a> {
    kind: &'a str,
    document: &'a Json,
    result: Option<Result<Report, String>>,
}

impl RegisteredKindVisitor for Reading<'_> {
    fn visit<R: Resource>(&mut self) {
        if self.result.is_none() && R::API_PATHS.kind == self.kind {
            self.result = Some(decode::<R>(self.document).and_then(|(spec, status)| indexed::<R>(spec, status)));
        }
    }
}

/// A document's spec and status, decoded as `R`'s.
fn decode<R: Resource>(document: &Json) -> Result<(R::Spec, Option<R::Status>), String> {
    let spec = serde_json::from_value(document.get("spec").cloned().unwrap_or(Json::Null)).map_err(|error| format!("spec: {error}"))?;
    let status = match document.get("status") {
        Some(status) => Some(serde_json::from_value(status.clone()).map_err(|error| format!("status: {error}"))?),
        None => None,
    };
    Ok((spec, status))
}

/// The record's typed index matches its document's.
fn indexed<R: Resource>(spec: R::Spec, status: Option<R::Status>) -> Result<Report, String> {
    let (typed, written) = index_keys(&object::<R>("corpus", spec, status))?;
    if typed != written {
        return Err(format!("its typed index {typed:?} differs from its document's {written:?}"));
    }
    let indexed = R::QUERYABLE_FIELDS.iter().copied().filter(|path| typed.contains(&(format!("present:{path}"), String::new()))).collect();
    Ok(Report { kind: R::API_PATHS.kind, indexed, observed: false })
}

/// A Host is read as any kind is, and its status maps to its observation, which keeps what the
/// status reports.
fn host(document: &Json) -> Result<Report, String> {
    let (spec, status): (HostSpec, Option<HostStatus>) = decode::<Host>(document)?;
    let Some(status) = status else { return indexed::<Host>(spec, None) };
    let observed = observation(&spec, &status).map_err(|error| format!("observation: {error}"))?;
    let reported = |field: &str| -> BTreeSet<String> {
        status.capabilities.get(field).and_then(Json::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
    };
    let adapters: BTreeSet<String> = observed.agent_adapters.iter().map(|text| format!("{text}")).collect();
    if adapters != reported("agent_adapters") {
        return Err(format!("its observation's agent adapters {adapters:?} differ from its status's"));
    }
    let held: BTreeSet<String> = observed.held_credentials.iter().map(|text| format!("{text}")).collect();
    if held != reported("held_credentials") {
        return Err(format!("its observation's held credentials {held:?} differ from its status's"));
    }
    let expiries: BTreeSet<String> =
        status.capabilities.get("credential_expiry").and_then(Json::as_object).map(|map| map.keys().cloned().collect()).unwrap_or_default();
    let kept: BTreeSet<String> = observed.credential_expiry.keys().map(|key| format!("{key}")).collect();
    if kept != expiries {
        return Err(format!("its observation's credential expiries {kept:?} differ from its status's"));
    }
    Ok(Report { observed: true, ..indexed::<Host>(spec, Some(status))? })
}

/// `object`'s typed index keys and its JSON document's.
pub fn index_keys<R: Resource>(object: &ResourceObject<R>) -> Result<(Keys, Keys), String> {
    let typed = object_index_keys(object).map_err(|error| format!("typed index: {error}"))?.into_iter().collect();
    let document = serde_json::to_value(object.to_k8s_object()).map_err(|error| format!("document: {error}"))?;
    Ok((typed, value_index_keys(&document).into_iter().collect()))
}

/// `spec` and `status` as a record named `name`, with a label, an owner and a value for each
/// annotation its kind declares a query path for, so its index holds a key of each.
pub fn object<R: Resource>(name: &str, spec: R::Spec, status: Option<R::Status>) -> ResourceObject<R> {
    let annotations = R::QUERYABLE_FIELDS
        .iter()
        .filter_map(|path| path.strip_prefix("metadata.annotations.\"").and_then(|key| key.strip_suffix('"')))
        .map(|key| (key.to_owned(), format!("{key} value")))
        .chain([("flotilla.work/unqueried".to_owned(), "x".to_owned())])
        .collect();
    ResourceObject {
        metadata: ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "7".into(),
            labels: BTreeMap::from([("app".to_owned(), "flotilla".to_owned())]),
            annotations,
            owner_references: vec![OwnerReference {
                api_version: "flotilla.work/v1".into(),
                kind: "Convoy".into(),
                name: "owner\"quoted".into(),
                controller: true,
            }],
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: chrono::DateTime::from_timestamp(1, 0).expect("timestamp"),
            merge: None,
        },
        spec,
        status,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_unregistered_kind_is_reported_and_a_malformed_document_names_what_failed() {
        assert_eq!(check(&json!({"kind": "NoSuchKind", "spec": {}})), Ok(Checked::Unregistered));
        let error = check(&json!({"kind": "Host", "spec": {"connection": 7}})).expect_err("malformed");
        assert!(error.starts_with("Host: spec:"), "{error}");
        let error = check(&json!({"kind": "Issue", "spec": {"service": "github.com", "scope": "a/b", "observing_authority": "x"}}))
            .expect_err("no number");
        assert!(error.contains("number"), "{error}");
    }
}
