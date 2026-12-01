//! Warning capture runs in its own executable because tracing's callsite
//! registry is process-wide and parallel projection tests register the same
//! callsite without a subscriber while this test installs a scoped capture.

use std::collections::BTreeMap;

use flotilla_manifest::{
    projection::{project_catalog_without_warnings, CatalogInput, SubjectCatalogInput},
    recipe::FlotillaRecipes,
    wire::MetadataTarget,
};
use flotilla_protocol::{ConvoyPhase, ConvoyRow, IssueSource, ResourceRef};
use flotilla_resources::{ChangeRequest, Issue};

/// A stored record as the store hands it to projection.
fn object<T: flotilla_resources::Resource>(
    namespace: &str,
    meta: &flotilla_resources::InputMeta,
    spec: &T::Spec,
) -> flotilla_resources::ResourceObject<T> {
    flotilla_resources::ResourceObject {
        metadata: flotilla_resources::ObjectMeta {
            name: meta.name.clone(),
            namespace: namespace.to_owned(),
            resource_version: "1".to_owned(),
            labels: meta.labels.clone(),
            annotations: meta.annotations.clone(),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: Default::default(),
            merge: None,
        },
        spec: spec.clone(),
        status: T::initial_status(meta).expect("initial status"),
    }
}

// Behaviour (ADR 0051): non-built-in uncovered services produce a structured
// warning on each connector gap transition, keep subjects visible, and
// omit unresolved edges.
#[test]
fn uncovered_subject_service_warns_with_service() {
    use std::sync::{Arc, Mutex};

    use flotilla_protocol::{result_set::ConvoySubjectRow, Relationship, Subject, SubjectKind};
    use flotilla_resources::{ChangeRequestSpec, InputMeta, IssueSpec};
    use tracing::{
        field::{Field, Visit},
        span::{Attributes, Id, Record},
        Event, Metadata, Subscriber,
    };

    #[derive(Clone, Default)]
    struct Warnings(Arc<Mutex<Vec<BTreeMap<String, String>>>>);
    struct Fields(BTreeMap<String, String>);
    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().into(), format!("{value:?}"));
        }
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.insert(field.name().into(), value.into());
        }
    }
    // Captures the diagnostic output boundary; projection and storage are real.
    impl Subscriber for Warnings {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            *metadata.level() == tracing::Level::WARN
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            if *event.metadata().level() == tracing::Level::WARN {
                let mut fields = Fields(BTreeMap::new());
                event.record(&mut fields);
                self.0.lock().expect("warnings").push(fields.0);
            }
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
    let observations = {
        SubjectCatalogInput {
            change_requests: vec![object::<ChangeRequest>(
                "dev",
                &InputMeta::builder().name("cr".into()).build(),
                &ChangeRequestSpec::builder()
                    .service("forge.example".into())
                    .scope("org/repo".into())
                    .number(42)
                    .observing_authority("kiwi".into())
                    .build(),
            )],
            issues: vec![object::<Issue>(
                "dev",
                &InputMeta::builder().name("issue".into()).build(),
                &IssueSpec::builder()
                    .service("other.example".into())
                    .scope("org/repo".into())
                    .number(42)
                    .observing_authority("kiwi".into())
                    .build(),
            )],
            ..Default::default()
        }
    };
    let source = IssueSource { service: "forge.example".into(), scope: "org/repo".into() };
    let mut convoy = ConvoyRow::builder()
        .resource(ResourceRef::new("flotilla/v1", "Convoy", "dev", "work").on_host(flotilla_protocol::HostName::new("kiwi")))
        .home(flotilla_protocol::HostName::new("kiwi"))
        .name("work")
        .project_ref("flotilla")
        .workflow_ref("dev")
        .phase(ConvoyPhase::Active)
        .build();
    convoy.subjects = [SubjectKind::ChangeRequest, SubjectKind::Issue]
        .into_iter()
        .map(|kind| ConvoySubjectRow {
            subject: Subject {
                kind,
                source: IssueSource {
                    service: if kind == SubjectKind::Issue { "other.example".into() } else { source.service.clone() },
                    scope: source.scope.clone(),
                },
                id: "42".into(),
            },
            relationship: Relationship::Produces,
            declared: false,
            short: "42".into(),
            url: None,
            repository_key: None,
        })
        .collect();
    let convoys = [convoy];
    let input = CatalogInput {
        subjects: Some(&observations),
        awareness: None,
        convoys: &convoys,
        independents: &[],
        standing_roles: &[],
        project_repositories: &[],
    };
    let warnings = Warnings::default();
    let patches = tracing::subscriber::with_default(warnings.clone(), || {
        let catalog = project_catalog_without_warnings(&input, &FlotillaRecipes::new("flotilla"));
        let first = catalog.warn_new_uncovered_services(&Default::default());
        // A persistent gap stays silent; an independent connector warns separately.
        let repeated = catalog.warn_new_uncovered_services(&first);
        assert_eq!(first, repeated);
        let independent_connector = catalog.warn_new_uncovered_services(&Default::default());
        assert_eq!(independent_connector, first);
        // Recovery clears suppression, allowing the next occurrence to warn.
        let recovered = flotilla_manifest::projection::Catalog::default().warn_new_uncovered_services(&repeated);
        assert!(recovered.is_empty());
        let recurring_gap = catalog.warn_new_uncovered_services(&recovered);
        assert_eq!(recurring_gap, first);
        catalog.reassert_patches()
    });
    let warnings = warnings.0.lock().expect("warnings");
    assert_eq!(warnings.len(), 6);
    assert_eq!(warnings.iter().filter(|event| event["service"] == "other.example").count(), 3);
    assert_eq!(warnings[0]["service"], "forge.example");
    // A service no forge claims has no address, so its subjects publish no entity.
    assert!(patches.iter().all(|patch| !matches!(&patch.target, MetadataTarget::Entity(entity)
        if matches!(entity.kind.as_str(), "change_request" | "issue"))));
}
