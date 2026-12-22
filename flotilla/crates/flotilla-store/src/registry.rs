use std::collections::BTreeMap;

use serde::{de::IntoDeserializer, Deserialize};
use serde_json::Value;

use crate::{
    host::HostStatus,
    replica::{LAST_SYNCED_AT_ANNOTATION, ORIGIN_ROOT_ANNOTATION},
    AccessDelivery, AccountBinding, AccountProvision, Artifact, ChangeRequest, Convoy, ConvoyEnsure, CredentialGrant, CredentialSpec,
    CrewDefaults, DispatchWeights, FleetDesignation, Forge, FulfilmentKind, Host, ImageLayer, Issue, ManifestRoot, Message, OwnerReference,
    Project, ReplicationClass, Repository, Resource, ResourceError, ResourceObject, ResourceProvenance, TerminalSession, Vessel,
    WorkflowTemplate,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegisteredResourceKind {
    pub kind: &'static str,
    pub plural: &'static str,
    pub replication_class: ReplicationClass,
    aliases: &'static [&'static str],
    resource: RegisteredResource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegisteredResource {
    Artifact,
    ChangeRequest,
    Issue,
    Convoy,
    ConvoyEnsure,
    CredentialGrant,
    CredentialSpec,
    CrewDefaults,
    DispatchWeights,
    ImageLayer,
    AccountBinding,
    AccountProvision,
    AccessDelivery,
    FleetDesignation,
    Forge,
    FulfilmentKind,
    Host,
    ManifestRoot,
    Message,
    Project,
    Repository,
    TerminalSession,
    Vessel,
    WorkflowTemplate,
}

pub const REGISTERED_RESOURCE_KINDS: &[RegisteredResourceKind] = &[
    kind::<Artifact>(RegisteredResource::Artifact, &[]),
    kind::<ChangeRequest>(RegisteredResource::ChangeRequest, &["cr", "change_request", "change-request"]),
    kind::<Issue>(RegisteredResource::Issue, &[]),
    kind::<Convoy>(RegisteredResource::Convoy, &[]),
    kind::<ConvoyEnsure>(RegisteredResource::ConvoyEnsure, &["convoyensure", "convoy_ensure", "convoy-ensure"]),
    kind::<CredentialGrant>(
        RegisteredResource::CredentialGrant,
        &["credentialgrant", "credential_grant", "credential_grants", "credential-grant", "credential-grants"],
    ),
    kind::<CredentialSpec>(
        RegisteredResource::CredentialSpec,
        &["credentialspec", "credential_spec", "credential_specs", "credential-spec", "credential-specs"],
    ),
    kind::<CrewDefaults>(RegisteredResource::CrewDefaults, &["crew-defaults"]),
    kind::<DispatchWeights>(RegisteredResource::DispatchWeights, &["dispatch-weights", "dispatch_weights", "weights"]),
    kind::<ImageLayer>(RegisteredResource::ImageLayer, &["image-layer"]),
    kind::<AccountBinding>(RegisteredResource::AccountBinding, &["account-binding"]),
    kind::<AccountProvision>(RegisteredResource::AccountProvision, &["account-provision"]),
    kind::<AccessDelivery>(RegisteredResource::AccessDelivery, &["access-delivery"]),
    kind::<FleetDesignation>(RegisteredResource::FleetDesignation, &["fleet-designation"]),
    kind::<Forge>(RegisteredResource::Forge, &[]),
    kind::<FulfilmentKind>(
        RegisteredResource::FulfilmentKind,
        &["fulfilmentkind", "fulfilment_kind", "fulfilment_kinds", "fulfilment-kind", "fulfilment-kinds"],
    ),
    kind::<Host>(RegisteredResource::Host, &[]),
    kind::<ManifestRoot>(RegisteredResource::ManifestRoot, &["manifest-root", "manifest_root"]),
    kind::<Message>(RegisteredResource::Message, &[]),
    kind::<Project>(RegisteredResource::Project, &[]),
    kind::<Repository>(RegisteredResource::Repository, &[]),
    kind::<TerminalSession>(
        RegisteredResource::TerminalSession,
        &["terminalsession", "terminal_session", "terminal_sessions", "terminal-session", "terminal-sessions"],
    ),
    kind::<Vessel>(RegisteredResource::Vessel, &[]),
    kind::<WorkflowTemplate>(
        RegisteredResource::WorkflowTemplate,
        &["workflowtemplate", "workflow_template", "workflow_templates", "workflow-template", "workflow-templates"],
    ),
];

/// A kind the resource API served once and no longer does: the engine holds its records, and
/// operators read them as tables (#5086). Asking the resource API, `resource list` or
/// `resource get` for one is refused, naming its table, and a candidate's `resource validate`
/// skips it when an older daemon still lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetiredResourceKind {
    pub kind: &'static str,
    pub plural: &'static str,
    aliases: &'static [&'static str],
    /// The root table that serves its records: `flotilla table <table>`.
    pub table: &'static str,
}

pub const RETIRED_RESOURCE_KINDS: &[RetiredResourceKind] = &[
    RetiredResourceKind { kind: "Checkout", plural: "checkouts", aliases: &[], table: "checkout" },
    RetiredResourceKind { kind: "Clone", plural: "clones", aliases: &[], table: "clone" },
    RetiredResourceKind { kind: "Environment", plural: "environments", aliases: &[], table: "environment" },
    RetiredResourceKind { kind: "ImageBuild", plural: "imagebuilds", aliases: &["image-build"], table: "image_build" },
];

/// The retired kind `kind` names, by its kind, plural or an alias, ignoring case.
pub fn retired_resource_kind(kind: &str) -> Option<&'static RetiredResourceKind> {
    RETIRED_RESOURCE_KINDS.iter().find(|entry| names_kind(kind, entry.kind, entry.plural, entry.aliases))
}

/// Whether `requested` names the kind `kind`, by its kind, plural or an alias, ignoring case and
/// surrounding space.
fn names_kind(requested: &str, kind: &str, plural: &str, aliases: &[&str]) -> bool {
    let requested = requested.trim();
    requested.eq_ignore_ascii_case(kind)
        || requested.eq_ignore_ascii_case(plural)
        || aliases.iter().any(|alias| requested.eq_ignore_ascii_case(alias))
}

const fn kind<T: Resource>(resource: RegisteredResource, aliases: &'static [&'static str]) -> RegisteredResourceKind {
    RegisteredResourceKind {
        kind: T::API_PATHS.kind,
        plural: T::API_PATHS.plural,
        replication_class: T::REPLICATION_CLASS,
        aliases,
        resource,
    }
}

macro_rules! dispatch_resource_kind {
    ($resource:expr, $body:ident()) => {
        match $resource {
            RegisteredResource::Artifact => $body::<Artifact>(),
            RegisteredResource::ChangeRequest => $body::<ChangeRequest>(),
            RegisteredResource::Convoy => $body::<Convoy>(),
            RegisteredResource::ConvoyEnsure => $body::<ConvoyEnsure>(),
            RegisteredResource::CredentialGrant => $body::<CredentialGrant>(),
            RegisteredResource::CredentialSpec => $body::<CredentialSpec>(),
            RegisteredResource::CrewDefaults => $body::<CrewDefaults>(),
            RegisteredResource::DispatchWeights => $body::<DispatchWeights>(),
            RegisteredResource::AccountBinding => $body::<AccountBinding>(),
            RegisteredResource::AccountProvision => $body::<AccountProvision>(),
            RegisteredResource::AccessDelivery => $body::<AccessDelivery>(),
            RegisteredResource::FleetDesignation => $body::<FleetDesignation>(),
            RegisteredResource::Forge => $body::<Forge>(),
            RegisteredResource::FulfilmentKind => $body::<FulfilmentKind>(),
            RegisteredResource::Host => $body::<Host>(),
            RegisteredResource::ImageLayer => $body::<ImageLayer>(),
            RegisteredResource::Issue => $body::<Issue>(),
            RegisteredResource::ManifestRoot => $body::<ManifestRoot>(),
            RegisteredResource::Message => $body::<Message>(),
            RegisteredResource::Project => $body::<Project>(),
            RegisteredResource::Repository => $body::<Repository>(),
            RegisteredResource::TerminalSession => $body::<TerminalSession>(),
            RegisteredResource::Vessel => $body::<Vessel>(),
            RegisteredResource::WorkflowTemplate => $body::<WorkflowTemplate>(),
        }
    };
    ($resource:expr, $body:ident($($arg:expr),*)) => {
        match $resource {
            RegisteredResource::Artifact => $body::<Artifact>($($arg),*),
            RegisteredResource::ChangeRequest => $body::<ChangeRequest>($($arg),*),
            RegisteredResource::Convoy => $body::<Convoy>($($arg),*),
            RegisteredResource::ConvoyEnsure => $body::<ConvoyEnsure>($($arg),*),
            RegisteredResource::CredentialGrant => $body::<CredentialGrant>($($arg),*),
            RegisteredResource::CredentialSpec => $body::<CredentialSpec>($($arg),*),
            RegisteredResource::CrewDefaults => $body::<CrewDefaults>($($arg),*),
            RegisteredResource::DispatchWeights => $body::<DispatchWeights>($($arg),*),
            RegisteredResource::AccountBinding => $body::<AccountBinding>($($arg),*),
            RegisteredResource::AccountProvision => $body::<AccountProvision>($($arg),*),
            RegisteredResource::AccessDelivery => $body::<AccessDelivery>($($arg),*),
            RegisteredResource::FleetDesignation => $body::<FleetDesignation>($($arg),*),
            RegisteredResource::Forge => $body::<Forge>($($arg),*),
            RegisteredResource::FulfilmentKind => $body::<FulfilmentKind>($($arg),*),
            RegisteredResource::Host => $body::<Host>($($arg),*),
            RegisteredResource::ImageLayer => $body::<ImageLayer>($($arg),*),
            RegisteredResource::Issue => $body::<Issue>($($arg),*),
            RegisteredResource::ManifestRoot => $body::<ManifestRoot>($($arg),*),
            RegisteredResource::Message => $body::<Message>($($arg),*),
            RegisteredResource::Project => $body::<Project>($($arg),*),
            RegisteredResource::Repository => $body::<Repository>($($arg),*),
            RegisteredResource::TerminalSession => $body::<TerminalSession>($($arg),*),
            RegisteredResource::Vessel => $body::<Vessel>($($arg),*),
            RegisteredResource::WorkflowTemplate => $body::<WorkflowTemplate>($($arg),*),
        }
    };
}

/// An action on one registered kind, by its resource type.
pub trait RegisteredKindVisitor {
    fn visit<R: Resource>(&mut self);
}

/// Runs `visitor` on each kind in [`REGISTERED_RESOURCE_KINDS`].
pub fn visit_registered_kinds(visitor: &mut impl RegisteredKindVisitor) {
    fn visit<R: Resource>(visitor: &mut impl RegisteredKindVisitor) {
        visitor.visit::<R>();
    }
    for registered in REGISTERED_RESOURCE_KINDS {
        dispatch_resource_kind!(registered.resource, visit(visitor));
    }
}

pub fn declared_resource_kinds() -> Vec<crate::ResourceKind> {
    REGISTERED_RESOURCE_KINDS
        .iter()
        .map(|registered| match registered.resource {
            RegisteredResource::Artifact => crate::ResourceKind::of::<Artifact>(),
            RegisteredResource::ChangeRequest => crate::ResourceKind::of::<ChangeRequest>(),
            RegisteredResource::Convoy => crate::ResourceKind::of::<Convoy>(),
            RegisteredResource::ConvoyEnsure => crate::ResourceKind::of::<ConvoyEnsure>(),
            RegisteredResource::CredentialGrant => crate::ResourceKind::of::<CredentialGrant>(),
            RegisteredResource::CredentialSpec => crate::ResourceKind::of::<CredentialSpec>(),
            RegisteredResource::CrewDefaults => crate::ResourceKind::of::<CrewDefaults>(),
            RegisteredResource::DispatchWeights => crate::ResourceKind::of::<DispatchWeights>(),
            RegisteredResource::AccountBinding => crate::ResourceKind::of::<AccountBinding>(),
            RegisteredResource::AccountProvision => crate::ResourceKind::of::<AccountProvision>(),
            RegisteredResource::AccessDelivery => crate::ResourceKind::of::<AccessDelivery>(),
            RegisteredResource::FleetDesignation => crate::ResourceKind::of::<FleetDesignation>(),
            RegisteredResource::Forge => crate::ResourceKind::of::<Forge>(),
            RegisteredResource::FulfilmentKind => crate::ResourceKind::of::<FulfilmentKind>(),
            RegisteredResource::Host => crate::ResourceKind::of::<Host>(),
            RegisteredResource::ImageLayer => crate::ResourceKind::of::<ImageLayer>(),
            RegisteredResource::Issue => crate::ResourceKind::of::<Issue>(),
            RegisteredResource::ManifestRoot => crate::ResourceKind::of::<ManifestRoot>(),
            RegisteredResource::Message => crate::ResourceKind::of::<Message>(),
            RegisteredResource::Project => crate::ResourceKind::of::<Project>(),
            RegisteredResource::Repository => crate::ResourceKind::of::<Repository>(),
            RegisteredResource::TerminalSession => crate::ResourceKind::of::<TerminalSession>(),
            RegisteredResource::Vessel => crate::ResourceKind::of::<Vessel>(),
            RegisteredResource::WorkflowTemplate => crate::ResourceKind::of::<WorkflowTemplate>(),
        })
        .collect()
}

/// Hash a resource document's spec after its registered typed representation
/// has applied Serde defaults and metadata-dependent canonicalization.
pub fn resource_document_spec_hash(document: &Value) -> Result<String, ResourceError> {
    let kind = document
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ResourceError::decode("decode resource document: missing or non-string kind"))?;
    let spec = document.get("spec").ok_or_else(|| ResourceError::decode("decode resource document: missing spec"))?;
    let labels = document
        .pointer("/metadata/labels")
        .filter(|labels| !labels.is_null())
        .cloned()
        .map(serde_json::from_value::<BTreeMap<String, String>>)
        .transpose()
        .map_err(|error| ResourceError::decode(format!("decode resource labels: {error}")))?
        .unwrap_or_default();
    dispatch_resource_kind!(lookup_resource_kind(kind)?.resource, typed_spec_hash(spec, &labels))
}

/// Decode a complete resource document against this binary's registered types,
/// refusing every field in its spec and status that they do not declare.
/// Manifests without a status remain valid inputs.
pub fn validate_resource_document(document: &Value) -> Result<(), ResourceError> {
    refuse_unknown(read_resource_document(document)?)
}

/// [`validate_resource_document`] for a document this build reads but did not write: the
/// fields its spec and status hold that this build does not declare are returned, not refused.
pub fn read_resource_document(document: &Value) -> Result<Vec<String>, ResourceError> {
    let decoded: DynamicApplyDocument = serde_path_to_error::deserialize(document.clone().into_deserializer())
        .map_err(|error| ResourceError::decode(format!("decode resource document at {}: {error}", error.path())))?;
    let version = document
        .get("apiVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| ResourceError::decode("decode resource document: missing or non-string apiVersion"))?;
    let registered = lookup_resource_kind(&decoded.kind)?;
    agree_api_version(version, dispatch_resource_kind!(registered.resource, api_group_typed()))?;
    let status = document.get("status").filter(|status| !status.is_null());
    if let Some(status) = status {
        dispatch_resource_kind!(registered.resource, validate_observation_decisions(status))?;
    }
    undeclared_fields(registered, Some(&decoded.spec), status)
}

/// Refuses a document whose spec or status holds a field this build's type for its kind
/// does not declare, naming each; checks nothing else.
pub fn refuse_unknown_resource_fields(document: &Value) -> Result<(), ResourceError> {
    let kind = document.get("kind").and_then(Value::as_str).ok_or_else(|| ResourceError::decode("kind: missing or non-string"))?;
    let registered = lookup_resource_kind(kind)?;
    refuse_unknown(undeclared_fields(registered, document.get("spec"), document.get("status").filter(|status| !status.is_null()))?)
}

/// The paths of the fields `spec` and `status` hold that `registered`'s types do not declare.
fn undeclared_fields(
    registered: &RegisteredResourceKind,
    spec: Option<&Value>,
    status: Option<&Value>,
) -> Result<Vec<String>, ResourceError> {
    let mut unknown = match spec {
        Some(spec) => dispatch_resource_kind!(registered.resource, authored_spec(spec))?,
        None => Vec::new(),
    };
    if let Some(status) = status {
        unknown.extend(dispatch_resource_kind!(registered.resource, authored_status(status))?);
    }
    Ok(unknown)
}

fn refuse_unknown(unknown: Vec<String>) -> Result<(), ResourceError> {
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(ResourceError::decode(format!("unknown fields: {}", unknown.join(", "))))
    }
}

/// Decode both persisted halves of a resource without applying current write validation.
pub fn decode_stored_resource_document(document: &Value) -> Result<(), ResourceError> {
    let kind = document.get("kind").and_then(Value::as_str).ok_or_else(|| ResourceError::decode("kind: missing or non-string"))?;
    let version =
        document.get("apiVersion").and_then(Value::as_str).ok_or_else(|| ResourceError::decode("apiVersion: missing or non-string"))?;
    let registered = lookup_resource_kind(kind)?;
    agree_api_version(version, dispatch_resource_kind!(registered.resource, api_group_typed()))?;
    let spec = document.get("spec").ok_or_else(|| ResourceError::decode("spec: missing"))?;
    dispatch_resource_kind!(registered.resource, validate_typed_spec(spec))?;
    if let Some(status) = document.get("status").filter(|status| !status.is_null()) {
        dispatch_resource_kind!(registered.resource, decode_typed_status(status))?;
    }
    Ok(())
}

// New authoring must not use the deserialize-only compatibility default.
// Persisted documents deliberately continue through decode_typed_status.
pub fn validate_observation_decisions<T: Resource>(status: &Value) -> Result<(), ResourceError> {
    if T::API_PATHS.kind == Host::API_PATHS.kind {
        if let Some(conditions) = status.get("conditions").and_then(Value::as_array) {
            for (index, condition) in conditions.iter().enumerate() {
                if !condition.get("blocks_forge_observation").is_some_and(Value::is_boolean) {
                    return Err(ResourceError::invalid(format!(
                        "Host status.conditions[{index}].blocks_forge_observation requires an explicit boolean decision"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn decode_typed_status<T: Resource>(status: &Value) -> Result<(), ResourceError> {
    serde_path_to_error::deserialize::<_, T::Status>(status.clone().into_deserializer())
        .map(|_| ())
        .map_err(|error| ResourceError::decode(format!("status.{}: {error}", error.path())))
}

fn validate_typed_spec<T: Resource>(spec: &Value) -> Result<(), ResourceError> {
    serde_path_to_error::deserialize::<_, T::Spec>(spec.clone().into_deserializer())
        .map(|_| ())
        .map_err(|error| ResourceError::decode(format!("spec.{}: {error}", error.path())))
}

fn authored_spec<T: Resource>(spec: &Value) -> Result<Vec<String>, ResourceError> {
    authored::<T::Spec>(spec, "spec")
}

fn authored_status<T: Resource>(status: &Value) -> Result<Vec<String>, ResourceError> {
    authored::<T::Status>(status, "status")
}

/// Decodes `value`, returning the paths of the fields the type does not declare.
fn authored<T: serde::de::DeserializeOwned>(value: &Value, part: &str) -> Result<Vec<String>, ResourceError> {
    let mut unknown = Vec::new();
    let mut note = |path: serde_ignored::Path<'_>| unknown.push(field_path(part, &path));
    let ignored = serde_ignored::Deserializer::new(value.clone().into_deserializer(), &mut note);
    serde_path_to_error::deserialize::<_, T>(ignored)
        .map_err(|error| ResourceError::decode(format!("{part}.{}: {error}", error.path())))?;
    Ok(unknown)
}

fn field_path(part: &str, path: &serde_ignored::Path<'_>) -> String {
    use serde_ignored::Path;
    match path {
        Path::Root => part.to_owned(),
        Path::Seq { parent, index } => format!("{}[{index}]", field_path(part, parent)),
        Path::Map { parent, key } => format!("{}.{key}", field_path(part, parent)),
        Path::Some { parent } | Path::NewtypeStruct { parent } | Path::NewtypeVariant { parent } => field_path(part, parent),
    }
}

fn typed_spec_hash<T: Resource>(spec: &Value, labels: &BTreeMap<String, String>) -> Result<String, ResourceError> {
    let typed = serde_json::from_value::<T::Spec>(spec.clone())
        .map_err(|error| ResourceError::decode(format!("decode {} spec: {error}", T::API_PATHS.kind)))?;
    let normalized = serde_json::to_value(T::canonicalize_spec(labels, std::borrow::Cow::Owned(typed))?)
        .map_err(|error| ResourceError::decode(format!("encode normalized {} spec: {error}", T::API_PATHS.kind)))?;
    crate::content_hash(&normalized)
}

/// Resolve aliases through the same inventory used by dynamic resource writes.
pub fn canonical_resource_kind(kind: &str) -> Result<&'static str, ResourceError> {
    Ok(lookup_resource_kind(kind)?.kind)
}

fn lookup_resource_kind(kind: &str) -> Result<&'static RegisteredResourceKind, ResourceError> {
    REGISTERED_RESOURCE_KINDS
        .iter()
        .find(|entry| names_kind(kind, entry.kind, entry.plural, entry.aliases))
        .ok_or_else(|| unknown_kind(kind))
}

#[derive(Debug, Deserialize)]
struct DynamicApplyDocument {
    kind: String,
    #[allow(dead_code)]
    metadata: DynamicApplyMetadata,
    spec: Value,
}

/// Decoded only so that a document with malformed metadata is refused.
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct DynamicApplyMetadata {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
    #[serde(default)]
    annotations: Option<BTreeMap<String, String>>,
    #[serde(default, rename = "ownerReferences")]
    owner_references: Option<Vec<OwnerReference>>,
    #[serde(default)]
    finalizers: Option<Vec<String>>,
}

fn unknown_kind(kind: &str) -> ResourceError {
    // Worded as any unknown kind is, so a client that matches "unknown resource kind" treats it alike.
    if let Some(retired) = retired_resource_kind(kind) {
        return ResourceError::invalid(format!(
            "unknown resource kind '{kind}': the resource API no longer serves {}; read them with `flotilla table {}`",
            retired.plural, retired.table
        ));
    }
    let supported = REGISTERED_RESOURCE_KINDS.iter().map(|entry| entry.plural).collect::<Vec<_>>().join(", ");
    ResourceError::invalid(format!("unknown resource kind '{kind}' (supported: {supported})"))
}

pub fn object_value<T: Resource>(object: &ResourceObject<T>) -> Result<Value, ResourceError> {
    let mut value =
        serde_json::to_value(object.to_k8s_object()).map_err(|error| ResourceError::decode(format!("encode resource object: {error}")))?;
    apply_host_heartbeat_readiness::<T>(&mut value)?;
    Ok(value)
}

pub fn read_object_value<T: Resource>(object: &crate::ReadResourceObject<T>) -> Result<Value, ResourceError> {
    let mut value = object_value(&object.object)?;
    let annotations = value["metadata"]["annotations"]
        .as_object_mut()
        .ok_or_else(|| ResourceError::decode("resource metadata annotations are not an object"))?;
    // These are read-view metadata, not authored annotations. A copied
    // manifest may retain either or both; never let those bytes misidentify
    // a local source or poison the entire kind's relay stream.
    annotations.remove(ORIGIN_ROOT_ANNOTATION);
    annotations.remove(LAST_SYNCED_AT_ANNOTATION);
    if let ResourceProvenance::Replica { origin_root, last_synced_at } = &object.provenance {
        annotations.insert(ORIGIN_ROOT_ANNOTATION.to_string(), Value::String(origin_root.to_string()));
        annotations.insert(LAST_SYNCED_AT_ANNOTATION.to_string(), Value::String(last_synced_at.to_rfc3339()));
    }
    Ok(value)
}

fn apply_host_heartbeat_readiness<T: Resource>(value: &mut Value) -> Result<(), ResourceError> {
    if T::API_PATHS.kind != Host::API_PATHS.kind {
        return Ok(());
    }
    let Some(status_value) = value.get_mut("status") else {
        return Ok(());
    };
    if status_value.is_null() {
        return Ok(());
    }
    let mut status: HostStatus = serde_json::from_value(status_value.clone())
        .map_err(|error| ResourceError::decode(format!("decode Host status for heartbeat readiness: {error}")))?;
    status.apply_heartbeat_readiness(flotilla_resources::clock::now());
    *status_value = serde_json::to_value(status)
        .map_err(|error| ResourceError::decode(format!("encode Host status for heartbeat readiness: {error}")))?;
    Ok(())
}

fn api_group_typed<T: Resource>() -> &'static str {
    T::API_PATHS.group
}

fn agree_api_version(version: &str, group: &str) -> Result<u32, ResourceError> {
    flotilla_protocol::versions::agree_api_version(version, group).map_err(ResourceError::decode)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api_version;

    // Finite authoring contract: missing, null and string decisions are invalid;
    // both boolean choices work. Stored legacy records remain readable.
    #[test]
    fn authored_host_conditions_require_observation_decisions() {
        let condition = flotilla_resources::HostCondition::builder()
            .condition_type("Example")
            .value(flotilla_resources::ConditionValue::False)
            .reason("Example")
            .message("test")
            .observed_at(flotilla_resources::clock::now())
            .blocks_forge_observation(false)
            .build();
        let status = HostStatus { conditions: vec![condition], ..Default::default() };
        for decision in [None, Some(Value::Null), Some(json!("false")), Some(json!(false)), Some(json!(true))] {
            let valid = decision.as_ref().is_some_and(Value::is_boolean);
            let mut value = serde_json::to_value(&status).unwrap();
            let condition = value["conditions"][0].as_object_mut().unwrap();
            match decision {
                Some(decision) => {
                    condition.insert("blocks_forge_observation".into(), decision);
                }
                None => {
                    condition.remove("blocks_forge_observation");
                }
            }
            let document = json!({"apiVersion": api_version(Host::API_PATHS), "kind": "Host", "metadata": {"name": "test"}, "spec": {}, "status": value});
            assert_eq!(validate_resource_document(&document).is_ok(), valid);
            if !document["status"]["conditions"][0].as_object().unwrap().contains_key("blocks_forge_observation") {
                assert!(decode_stored_resource_document(&document).is_ok(), "legacy stored conditions must decode");
            }
        }
    }

    // Each retired kind, by any of its names, is refused naming the table that serves it, and no
    // registered kind shares a name with one.
    #[test]
    fn retired_kinds_are_refused_naming_their_table() {
        for retired in RETIRED_RESOURCE_KINDS {
            for name in [retired.kind, retired.plural].into_iter().chain(retired.aliases.iter().copied()) {
                for spelling in [name.to_owned(), name.to_ascii_uppercase()] {
                    let message = canonical_resource_kind(&spelling).expect_err("a retired kind is refused").to_string();
                    assert!(message.contains("unknown resource kind"), "{message}");
                    assert!(message.contains(&format!("`flotilla table {}`", retired.table)), "{message}");
                }
            }
        }
        for registered in REGISTERED_RESOURCE_KINDS {
            for name in [registered.kind, registered.plural].into_iter().chain(registered.aliases.iter().copied()) {
                assert!(retired_resource_kind(name).is_none(), "{name} is both registered and retired");
            }
        }
    }

    #[test]
    fn unknown_kind_reports_registered_plural_names() {
        let message = canonical_resource_kind("nope").expect_err("unknown kind should fail").to_string();
        assert!(message.contains("unknown resource kind 'nope'"));
        assert!(message.contains("convoys"));
    }
}
