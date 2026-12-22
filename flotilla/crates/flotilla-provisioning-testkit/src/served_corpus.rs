//! The served part of the stored-record corpus (ADR 0047, #4395): whether a served document
//! (`apiVersion`, `kind`, `spec`, `status`) still reads as this build's corpus tests read it, so
//! `scripts/capture-stored-corpus` masks only what no test needs verbatim.
//!
//! [`check`] reads a document as those tests do: its spec and status decode as its kind's
//! (`object_index`), its typed query index matches its JSON document's (`object_index`), and a
//! Host's status maps to its observation, keeping the agent adapters, held credentials and
//! credential expiries the status reports (`host_kinds`).

use std::collections::{BTreeMap, BTreeSet};

use flotilla_provisioning::engine::host_observation::observation;
use flotilla_resources::{Host, HostSpec, HostStatus, ObjectMeta, Resource, ResourceObject};
use flotilla_store::{object_index_keys, value_index_keys, visit_registered_kinds, RegisteredKindVisitor};
use serde_json::Value as Json;

/// What [`check`] found a document to be.
#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    /// It reads as its kind's corpus tests read it.
    Read,
    /// Its kind is not one this build registers, so no test reads it.
    Unregistered,
}

/// Whether `document` reads as this build's corpus tests read its kind's records; the error names
/// what failed.
pub fn check(document: &Json) -> Result<Checked, String> {
    let kind = document.get("kind").and_then(Json::as_str).ok_or("the document has no kind")?;
    let mut reading = Reading { kind, document, result: None };
    visit_registered_kinds(&mut reading);
    match reading.result {
        None => Ok(Checked::Unregistered),
        Some(result) => result.map(|()| Checked::Read),
    }
}

struct Reading<'a> {
    kind: &'a str,
    document: &'a Json,
    result: Option<Result<(), String>>,
}

impl RegisteredKindVisitor for Reading<'_> {
    fn visit<R: Resource>(&mut self) {
        if self.result.is_none() && R::API_PATHS.kind == self.kind {
            self.result = Some(read::<R>(self.document).map_err(|error| format!("{}: {error}", self.kind)));
        }
    }
}

fn read<R: Resource>(document: &Json) -> Result<(), String> {
    let spec: R::Spec =
        serde_json::from_value(document.get("spec").cloned().unwrap_or(Json::Null)).map_err(|error| format!("spec: {error}"))?;
    let status = match document.get("status") {
        Some(status) => Some(serde_json::from_value::<R::Status>(status.clone()).map_err(|error| format!("status: {error}"))?),
        None => None,
    };
    let object = ResourceObject::<R> { metadata: metadata(), spec, status };
    let typed: BTreeSet<_> = object_index_keys(&object).map_err(|error| format!("typed index: {error}"))?.into_iter().collect();
    let written = serde_json::to_value(object.to_k8s_object()).map_err(|error| format!("document: {error}"))?;
    let indexed: BTreeSet<_> = value_index_keys(&written).into_iter().collect();
    if typed != indexed {
        return Err(format!("its typed index {typed:?} differs from its document's {indexed:?}"));
    }
    if R::API_PATHS.kind == Host::API_PATHS.kind {
        host(document)?;
    }
    Ok(())
}

/// A Host's status maps to its observation, which keeps what the status reports.
fn host(document: &Json) -> Result<(), String> {
    let spec: HostSpec = serde_json::from_value(document["spec"].clone()).map_err(|error| format!("spec: {error}"))?;
    let Some(status) = document.get("status") else { return Ok(()) };
    let status: HostStatus = serde_json::from_value(status.clone()).map_err(|error| format!("status: {error}"))?;
    let observed = observation(&spec, &status).map_err(|error| format!("observation: {error}"))?;
    let reported = |field: &str| -> BTreeSet<String> {
        status.capabilities.get(field).and_then(Json::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
    };
    let adapters: BTreeSet<String> = observed.agent_adapters.iter().map(|text| format!("{text}")).collect();
    if adapters != reported("agent_adapters") {
        return Err("its observation's agent adapters differ from its status's".into());
    }
    let held: BTreeSet<String> = observed.held_credentials.iter().map(|text| format!("{text}")).collect();
    if held != reported("held_credentials") {
        return Err("its observation's held credentials differ from its status's".into());
    }
    let expiries: BTreeSet<String> =
        status.capabilities.get("credential_expiry").and_then(Json::as_object).map(|map| map.keys().cloned().collect()).unwrap_or_default();
    if observed.credential_expiry.keys().map(|key| format!("{key}")).collect::<BTreeSet<_>>() != expiries {
        return Err("its observation's credential expiries differ from its status's".into());
    }
    Ok(())
}

fn metadata() -> ObjectMeta {
    ObjectMeta {
        name: "corpus".into(),
        namespace: "flotilla".into(),
        resource_version: "1".into(),
        labels: BTreeMap::new(),
        annotations: BTreeMap::new(),
        owner_references: Vec::new(),
        finalizers: Vec::new(),
        deletion_timestamp: None,
        creation_timestamp: chrono::DateTime::UNIX_EPOCH,
        merge: None,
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
    }
}
