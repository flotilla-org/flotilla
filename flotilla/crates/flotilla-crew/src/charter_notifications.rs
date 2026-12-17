//! Render changed charters through the same role-template seam as first turns.
use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use flotilla_agent::adapter::{
    append_convoy_work_context, build_convoy_crew_brief_with_options, CrewAssignment, CrewBriefMember, CrewBriefTemplateResolver,
};
use flotilla_messaging::ReceiverCatalog;
use flotilla_messaging::{CharterBriefInput, CharterBriefRenderer, CharterProseRenderer};
use flotilla_resources::{CrewSource, ResourceError, TerminalSessionSource, VESSEL_LABEL};
use flotilla_store::CascadeCatalog;

use flotilla_config::ConfigStore;

/// Renders a changed charter with the crew's address book, read from `receivers` and `cascades`.
pub struct LiveCharterBriefRenderer {
    receivers: ReceiverCatalog,
    cascades: CascadeCatalog,
    config: Arc<ConfigStore>,
}

impl LiveCharterBriefRenderer {
    pub fn new(receivers: ReceiverCatalog, cascades: CascadeCatalog, config: Arc<ConfigStore>) -> Self {
        Self { receivers, cascades, config }
    }
}

#[async_trait]
impl CharterBriefRenderer for LiveCharterBriefRenderer {
    async fn render(&self, input: CharterBriefInput<'_>) -> Result<String, ResourceError> {
        let Some(convoy) = input.convoy else { return CharterProseRenderer.render(input).await };
        let TerminalSessionSource::Agent { context, .. } = &input.holder.spec.source else {
            return Err(ResourceError::invalid("charter brief requires an agent holder"));
        };
        let vessel = input.holder.metadata.labels.get(VESSEL_LABEL).ok_or_else(|| ResourceError::invalid("holder has no vessel"))?;
        let requirement = convoy
            .status
            .as_ref()
            .and_then(|status| status.workflow_snapshot.as_ref())
            .and_then(|workflow| workflow.vessels.iter().find(|requirement| requirement.name == *vessel));
        let process = requirement.and_then(|requirement| requirement.crew.iter().find(|process| process.role == input.role));
        let (prompt, template) = match process.map(|process| &process.source) {
            Some(CrewSource::Agent { prompt, brief_template, .. }) => (prompt.as_deref(), brief_template.as_deref()),
            _ => (None, None),
        };
        let mut cascade = input.cascade.clone();
        // The notification's local content and revision come from the same read.
        cascade.charter = input.project.spec.charter_prose.clone();
        cascade.charter_commit = Some(input.revision.to_string());
        let mut options = CrewBriefTemplateResolver::with_config_dir(self.config.base_path().as_path()).render_options(
            template,
            Some(&input.project.metadata.name),
            vec![PathBuf::from(&input.holder.spec.cwd)],
        );
        options.apply_cascade(Some(&cascade), input.role);
        options.has_credential_scope = requirement.is_some_and(|requirement| !requirement.credential_scopes.is_empty());
        let members = requirement
            .into_iter()
            .flat_map(|requirement| {
                // Match first-turn eager/latent launch labels; the address book
                // below separately reports current holders from live records.
                requirement.crew.iter().enumerate().map(move |(index, process)| CrewBriefMember {
                    role: process.role.clone(),
                    state: if requirement.starts_eagerly(index) { "active" } else { "latent" }.into(),
                    is_agent: matches!(process.source, CrewSource::Agent { .. }),
                    vessel: None,
                })
            })
            .chain(flotilla_agent::adapter::other_vessel_members(
                convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref()).map_or(&[][..], |workflow| &workflow.vessels),
                vessel,
            ))
            .collect::<Vec<_>>();
        let assignment = match prompt {
            Some(prompt) => CrewAssignment::Prompt(prompt),
            None if !convoy.spec.issues.is_empty() => CrewAssignment::CarriedIssue,
            None if convoy.spec.change_request.is_some() => CrewAssignment::CarriedChangeRequest,
            None => CrewAssignment::Unassigned,
        };
        let mut brief = build_convoy_crew_brief_with_options(convoy, context, vessel, input.role, assignment, &members, &options)
            .map_err(ResourceError::invalid)?;
        let repositories = requirement
            .and_then(|requirement| requirement.repository_refs.clone())
            .unwrap_or_else(|| convoy.spec.repositories.iter().map(|repository| repository.repo_ref.clone()).collect());
        let empty_scopes = Default::default();
        let scopes = requirement.map(|requirement| &requirement.credential_scopes).unwrap_or(&empty_scopes);
        append_convoy_work_context(&mut brief.content, convoy, &repositories, scopes, Some(&input.holder.spec.cwd));
        let address = flotilla_resources::crew_role_address(&input.project.metadata.name, &convoy.metadata.name, vessel, input.role);
        let book = flotilla_messaging::crew_address_book(&self.receivers, &self.cascades, &context.namespace, &address).await?;
        brief.content.push('\n');
        brief.content.push_str(&book.render());
        Ok(brief.content)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use flotilla_engine_messages::{view::body_text, EngineCharterNotices};
    use flotilla_engine_messages_testkit::designate_fleet;
    use flotilla_messaging::{reconcile_charter_notifications_with_receivers, MessageReceiverSnapshot};
    use flotilla_resources::definition_provenance::{BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION};
    use flotilla_resources::{
        ConvoySpec, ConvoyStatus, CrewSpec, InputMeta, Project, ProjectSpec, ReadResourceList, RoleDefinition, Selector, TerminalSession,
        VesselRequirement, WorkflowSnapshot,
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
            ReceiverCatalog { convoys: home.listed(), terminals: home.listed() },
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
        let status = ConvoyStatus {
            workflow_snapshot: Some(WorkflowSnapshot {
                cascade: None,
                exit: None,
                turn_delivery: Default::default(),
                stall_nudges: Default::default(),
                supervision: None,
                vessels: vec![VesselRequirement::builder()
                    .name("work".into())
                    .crew(vec![
                        CrewSpec::builder().role("watch".into()).source(CrewSource::Tool { command: "true".into() }).build(),
                        agent("guide"),
                        agent("checker"),
                    ])
                    .build()],
            }),
            ..Default::default()
        };
        let spec = ConvoySpec::builder().workflow_ref("standing".into()).project_ref("root".into()).role("guide".into()).build();
        let launch = home.admit("guide", spec, status).await;
        let vessel = home.vessel(&launch, "work", "env");
        let holder = home.session(&vessel, "guide", "guide-terminal", "env");
        let terminals = home.keyed::<TerminalSession>();
        let holder_spec = terminals.get("flotilla", &holder).await.expect("holder").spec;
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
            let receivers = MessageReceiverSnapshot::load(&renderer.receivers, "flotilla").await.expect("receivers");
            let listed = ReadResourceList { items: home.listed::<Project>().listed("flotilla").await.expect("projects") };
            reconcile_charter_notifications_with_receivers(&notices, &renderer, &renderer.cascades.sources(), &receivers, &listed)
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
        assert_eq!(terminals.get("flotilla", &holder).await.expect("holder").spec, holder_spec);
    }
}
