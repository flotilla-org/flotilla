//! Render changed charters through the same role-template seam as first turns.
use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use flotilla_agent::adapter::{seat_members, BriefShape, CrewBriefTemplateResolver, SeatBrief};
use flotilla_messaging::{CharterBriefInput, CharterBriefRenderer, CharterProseRenderer};
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_resources::{CrewSource, ResourceError, TerminalCrewContext};
use flotilla_store::CascadeCatalog;

use flotilla_config::ConfigStore;

/// Renders a changed charter with the crew's address book, read from `reads` and `cascades`.
pub struct LiveCharterBriefRenderer {
    reads: Arc<dyn LifecycleReads>,
    cascades: CascadeCatalog,
    config: Arc<ConfigStore>,
}

impl LiveCharterBriefRenderer {
    pub fn new(reads: Arc<dyn LifecycleReads>, cascades: CascadeCatalog, config: Arc<ConfigStore>) -> Self {
        Self { reads, cascades, config }
    }
}

#[async_trait]
impl CharterBriefRenderer for LiveCharterBriefRenderer {
    async fn render(&self, input: CharterBriefInput<'_>) -> Result<String, ResourceError> {
        let Some(convoy) = input.convoy else { return CharterProseRenderer.render(input).await };
        let holder = input.holder.holder().filter(|_| input.holder.is_agent());
        let holder = holder.ok_or_else(|| ResourceError::invalid("charter brief requires an agent holder"))?;
        let vessel = holder.work();
        let context = TerminalCrewContext {
            namespace: input.project.metadata.namespace.clone(),
            convoy: convoy.name().to_owned(),
            vessel_ref: holder.name.clone(),
        };
        let vessels = &convoy.workflow().vessels;
        let requirement = vessels.iter().find(|requirement| requirement.name == vessel);
        let process = requirement.and_then(|requirement| requirement.crew.iter().find(|process| process.role == input.role));
        let (prompt, template) = match process.map(|process| &process.source) {
            Some(CrewSource::Agent { prompt, brief_template, .. }) => (prompt.as_deref(), brief_template.as_deref()),
            _ => (None, None),
        };
        // A whole prompt starts a crew; one that has started is told only what changed.
        if BriefShape::of_template(template) == BriefShape::Whole {
            return CharterProseRenderer.render(input).await;
        }
        let mut cascade = input.cascade.clone();
        // The notification's local content and revision come from the same read.
        cascade.charter = input.project.spec.charter_prose.clone();
        cascade.charter_commit = Some(input.revision.to_string());
        let mut options = CrewBriefTemplateResolver::with_config_dir(self.config.base_path().as_path()).render_options(
            template,
            Some(&input.project.metadata.name),
            vec![PathBuf::from(input.holder.cwd())],
        );
        options.apply_cascade(Some(&cascade), input.role);
        options.has_credential_scope = requirement.is_some_and(|requirement| !requirement.credential_scopes.is_empty());
        // Match first-turn eager/latent launch labels; the address book
        // separately reports current holders from live records.
        let members = seat_members(requirement, vessel, vessels, &|index, _| {
            requirement.is_some_and(|requirement| requirement.starts_eagerly(index))
        });
        let repositories = requirement
            .and_then(|requirement| requirement.repository_refs.clone())
            .unwrap_or_else(|| convoy.launch.repositories().iter().map(|repository| repository.repo_ref.clone()).collect());
        let empty_scopes = Default::default();
        let scopes = requirement.map(|requirement| &requirement.credential_scopes).unwrap_or(&empty_scopes);
        let address = flotilla_resources::crew_role_address(&input.project.metadata.name, convoy.name(), vessel, input.role);
        let book = flotilla_messaging::crew_address_book(self.reads.as_ref(), &self.cascades, &context.namespace, &address).await?;
        let brief = SeatBrief {
            convoy: &convoy.launch,
            context: &context,
            vessel,
            role: input.role,
            prompt,
            members: &members,
            options: &options,
            repository_refs: &repositories,
            credential_scopes: scopes,
            work_dir: Some(input.holder.cwd()),
            place: None,
        }
        .render(&book)
        .map_err(ResourceError::invalid)?;
        Ok(brief.content)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use flotilla_engine_messages::{view::body_text, EngineCharterNotices};
    use flotilla_engine_messages_testkit::designate_fleet;
    use flotilla_messaging::reconcile_charter_notifications;
    use flotilla_resources::definition_provenance::{BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION};
    use flotilla_resources::{
        convoy_reads, crew_sessions, ConvoySpec, CrewSpec, InputMeta, Project, ProjectSpec, ReadResourceList, RoleDefinition, Selector,
        VesselRequirement,
    };
    use flotilla_store::kind_ports::ApplyMeta;

    use super::*;
    use crate::engine_home::EngineHome;

    // Changing a charter re-renders its live role template, coalesces pending
    // revisions, and keeps the initial holder's brief and session untouched.
    #[tokio::test]
    async fn latest_charter_message_renders_the_live_role_template() {
        let home = EngineHome::open("flotilla", "home");
        designate_fleet(&home, "flotilla").await;
        let primitives = home.messages().primitives();
        let config_dir = tempfile::tempdir().expect("config");
        let renderer = LiveCharterBriefRenderer::new(
            home.reads(),
            CascadeCatalog { projects: home.listed(), designations: home.keyed(), crew_defaults: home.listed() },
            Arc::new(ConfigStore::with_base(config_dir.path())),
        );
        let projects = home.keyed::<Project>();
        projects
            .apply("flotilla", ApplyMeta::named("root"), ProjectSpec::builder().display_name("root".into()).build())
            .await
            .expect("project");
        let agent = |role: &str| {
            CrewSpec::builder()
                .role(role.into())
                .source(CrewSource::Agent { selector: Selector::for_capability("coding"), prompt: None, brief_template: None })
                .build()
        };
        let workflow = flotilla_engine_convoys_testkit::workflow(vec![VesselRequirement::builder()
            .name("work".into())
            .crew(vec![
                CrewSpec::builder().role("watch".into()).source(CrewSource::Tool { command: "true".into() }).build(),
                agent("guide"),
                agent("checker"),
            ])
            .build()]);
        let spec = ConvoySpec::builder().workflow_ref("standing".into()).project_ref("root".into()).role("guide".into()).build();
        let launch = home.admit("guide", spec, workflow).await;
        let vessel = home.vessel(&launch, "work", "env");
        let holder = home.session(&vessel, "guide", "guide-terminal", "env");
        let holder_launch = home.fixture().terminals.record(&holder);
        let notices = EngineCharterNotices { primitives: Arc::clone(primitives), namespace: "flotilla".into() };
        for (revision, template) in [
            ("first", "Old {{ role }}"),
            ("second", "Newest {{ role }} {% for member in members %}{{ member.role }}={{ member.state }} {% endfor %}"),
        ] {
            let mut spec = projects.get("flotilla", "root").await.expect("project").spec;
            spec.role_definitions.insert("guide".into(), RoleDefinition { brief_template: Some(template.into()), ..Default::default() });
            // The charter's revision is the commit of the declaration project operations read it from.
            let meta = InputMeta::builder()
                .name("root".into())
                .annotations(BTreeMap::from([
                    (BOOTSTRAP_REPOSITORY_ANNOTATION.into(), "github.com/org/root".into()),
                    (BOOTSTRAP_COMMIT_ANNOTATION.into(), revision.into()),
                ]))
                .build();
            projects.apply("flotilla", ApplyMeta::of(&meta), spec).await.expect("applied revision");
            let reads = renderer.reads.as_ref();
            let convoys: Vec<_> = convoy_reads::listed(reads).expect("convoys").convoys.into_iter().map(Arc::new).collect();
            let sessions = crew_sessions::listed(reads).expect("sessions");
            let listed = ReadResourceList { items: home.listed::<Project>().listed("flotilla").await.expect("projects") };
            reconcile_charter_notifications(&notices, &renderer, &renderer.cascades.sources(), &convoys, &sessions, &listed)
                .await
                .expect("render notification");
        }
        let address = flotilla_resources::crew_role_address("root", &launch, "work", "guide");
        let inbox = primitives.inbox_for("flotilla", &address).await.expect("the guide's inbox");
        let pending: Vec<_> = primitives
            .open_in(&inbox)
            .expect("open messages")
            .into_iter()
            .map(|(_, message)| body_text(message.spec().body.value()))
            .collect();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].contains("Newest guide"));
        assert!(pending[0].contains("watch=active"));
        assert!(pending[0].contains("guide=active"));
        assert!(pending[0].contains("checker=latent"));
        assert!(pending[0].contains("charter@second"));
        assert!(!pending[0].contains("Old guide"));
        assert_eq!(home.fixture().terminals.record(&holder), holder_launch);
    }
}
