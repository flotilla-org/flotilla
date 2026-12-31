use chrono::{DateTime, TimeZone, Utc};
use flotilla_resources::{
    CredentialGrant, CredentialSpec, CrewSource, CrewSpec, ExitDeclaration, InputDefinition, InputMeta, ObjectMeta, Project,
    ProjectRepositorySpec, ProjectSpec, Repository, RepositoryKey, RepositorySpec, Selector, VesselRequirement, WorkflowTemplateSpec,
};
use flotilla_store::kind_ports::KindKeyed;

/// The project `project` with no repositories, for a convoy whose work needs none.
pub async fn project(projects: &dyn KindKeyed<Project>, namespace: &str, project: &str) {
    let spec = ProjectSpec::builder().display_name(project.to_string()).build();
    projects.create(namespace, &InputMeta::builder().name(project.to_string()).build(), spec).await.expect("project");
}

/// The Codex login `codex-a`, granted to `project`, for its Codex crews to run on. A host holds it
/// once its record says so.
pub async fn codex_login(
    (credentials, grants): (&dyn KindKeyed<CredentialSpec>, &dyn KindKeyed<CredentialGrant>),
    namespace: &str,
    project: &str,
) {
    let meta = InputMeta::builder().name("codex-a".to_string()).build();
    let login = serde_json::json!({
        "consumer": { "adapter": "codex-oauth", "account_email": "codex-a@example.invalid" },
        "source": { "kind": "file", "path": "/logins/codex-a.json" },
        "lifecycle": "refreshable",
    });
    credentials.create(namespace, &meta, serde_json::from_value(login).expect("credential")).await.expect("Codex login");
    let grant = serde_json::json!({ "credentials": ["codex-a"], "selector": { "projects": [project] } });
    grants.create(namespace, &meta, serde_json::from_value(grant).expect("grant")).await.expect("grant");
}

/// The project `project` on `repository` alone, whose default branch is
/// `default_branch`: the project a created convoy names, and takes its
/// repositories from.
pub async fn project_on_repository(
    (projects, repositories): (&dyn KindKeyed<Project>, &dyn KindKeyed<Repository>),
    namespace: &str,
    project: &str,
    repository: &RepositorySpec,
    default_branch: &str,
) -> RepositoryKey {
    let key = repository.key();
    flotilla_store::ensure_repository(repositories, namespace, &key, repository).await.expect("project repository");
    let spec = ProjectSpec::builder()
        .display_name(project.to_string())
        .repositories(vec![ProjectRepositorySpec::builder().repo(key.clone()).default_branch(default_branch.to_string()).build()])
        .build();
    projects.create(namespace, &InputMeta::builder().name(project.to_string()).build(), spec).await.expect("project");
    key
}

pub fn valid_workflow_template_spec() -> WorkflowTemplateSpec {
    WorkflowTemplateSpec::builder()
        .exit(ExitDeclaration::standard_table())
        .inputs(vec![
            InputDefinition {
                name: "feature".to_string(),
                description: Some("Brief description of the feature to implement".to_string()),
                ..Default::default()
            },
            InputDefinition { name: "branch".to_string(), description: Some("Target git branch".to_string()), ..Default::default() },
        ])
        .vessels(vec![
            VesselRequirement::builder()
                .name("implement".to_string())
                .crew(vec![
                    CrewSpec::builder()
                        .role("coder".to_string())
                        .source(CrewSource::Agent {
                            selector: Selector::for_capability("code"),
                            prompt: Some(
                                "Convoy {{workflow.name}} - implement {{inputs.feature}} on branch {{inputs.branch}}.".to_string(),
                            ),
                            brief_template: None,
                        })
                        .build(),
                    CrewSpec::builder()
                        .role("build".to_string())
                        .source(CrewSource::Tool { command: "cargo watch -x check".to_string() })
                        .build(),
                ])
                .build(),
            VesselRequirement::builder()
                .name("review".to_string())
                .depends_on(vec!["implement".to_string()])
                .crew(vec![
                    CrewSpec::builder()
                        .role("reviewer".to_string())
                        .source(CrewSource::Agent {
                            selector: Selector::for_capability("code-review"),
                            prompt: Some("Review branch {{inputs.branch}} for correctness and style.".to_string()),
                            brief_template: None,
                        })
                        .build(),
                    CrewSpec::builder()
                        .role("tests".to_string())
                        .source(CrewSource::Tool { command: "cargo test --watch".to_string() })
                        .build(),
                ])
                .build(),
        ])
        .build()
}

pub fn valid_workflow_template_yaml() -> &'static str {
    include_str!("../../../flotilla-resources/examples/review-and-fix.yaml")
}

pub fn timestamp(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).single().expect("valid timestamp")
}

pub fn object_meta(name: &str, namespace: &str, resource_version: &str) -> ObjectMeta {
    ObjectMeta {
        name: name.to_string(),
        namespace: namespace.to_string(),
        resource_version: resource_version.to_string(),
        labels: Default::default(),
        annotations: Default::default(),
        owner_references: Vec::new(),
        finalizers: Vec::new(),
        deletion_timestamp: None,
        creation_timestamp: timestamp(1),
        merge: None,
    }
}
