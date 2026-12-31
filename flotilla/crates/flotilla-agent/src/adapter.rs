use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use flotilla_agent_connector::{LaunchRequest, ShapeId, ThreadId, TUI_SHAPE};
use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
use flotilla_protocol::arg::shell_quote;
use flotilla_resources::{convoy_records::ConvoyRecord, FulfilmentGrant, TerminalAttentionState, TerminalBrief};
use serde::Serialize;
use tokio::sync::Mutex;
use toml_edit::{value, DocumentMut, Item, Table};

use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::execution_context::AccountState;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_terminal::TerminalEnvVars;

use crate::{
    mcp::{claude_mcp_servers, codex_mcp_override, CLAUDE_MANAGED_MCP_PATHS},
    prompts,
};

mod fleet_canary;
mod whole_prompt;

pub use whole_prompt::{BriefShape, ForgejoAccess, PushAccess, RepositoryStanding, SeatPlace, VesselNature};

/// Shared delimiter for the appended card and oversized-brief fallback.
pub const CAPABILITIES_HEADING: &str = "\n\n## Your capabilities";
/// Heads a launch brief's list of the promises the crew's role has kept: one line per promise,
/// "- `<id>` (<kind>): <reference of its last submission>".
pub const KEPT_PROMISES_HEADING: &str = "## Promises your role has kept";
/// Heads what a launch brief says of the lost vessels its crew's own replaces.
pub const LOST_VESSELS_HEADING: &str = "## Why you were launched again";
pub const TRUSTED_IMPLICIT_STANCE: &str = "trusted-implicit";
pub const DEFAULT_CREW_BRIEF_TEMPLATE: &str = "crew.md";
const BRIEF_TEMPLATE_DIR: &str = "brief-templates";

pub fn crew_brief_path(role: &str) -> String {
    let file_name: String = role
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') { character } else { '_' })
        .collect();
    format!(".flotilla/briefs/{}.md", if file_name.is_empty() { "crew" } else { &file_name })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrewBriefMember {
    pub role: String,
    pub state: String,
    pub is_agent: bool,
    /// The vessel holding this member, when it is not the brief's own.
    pub vessel: Option<String>,
}

/// The crew of the convoy's vessels other than `own`, each with the vessel holding it, in the
/// state its vessel launches it in.
pub fn other_vessel_members(vessels: &[flotilla_resources::VesselRequirement], own: &str) -> Vec<CrewBriefMember> {
    vessels
        .iter()
        .filter(|vessel| vessel.name != own)
        .flat_map(|vessel| {
            vessel.crew.iter().enumerate().map(move |(index, member)| CrewBriefMember {
                role: member.role.clone(),
                state: if vessel.starts_eagerly(index) { "active" } else { "latent" }.to_string(),
                is_agent: matches!(member.source, flotilla_resources::CrewSource::Agent { .. }),
                vessel: Some(vessel.name.clone()),
            })
        })
        .collect()
}

/// The members `role` can hand off to by role name: its own vessel's other agents, and another
/// vessel's agent whose role no other vessel holds (a handoff names its own vessel's holder
/// first, and refuses a role that several other vessels hold).
fn handoff_members<'a>(members: &'a [CrewBriefMember], role: &str) -> Vec<&'a CrewBriefMember> {
    let holders = |role: &str| members.iter().filter(|member| member.role == role).collect::<Vec<_>>();
    members
        .iter()
        .filter(|member| member.is_agent && member.role != role)
        .filter(|member| member.vessel.is_none() || holders(&member.role).len() == 1)
        .collect()
}

/// What the `## Assignment` section of a crew brief should say. Distinct from
/// `Option<&str>` because "no ad-hoc prompt" splits into two very different
/// situations: the convoy carries an issue (the issue *is* the assignment) or
/// nothing was provided at all. Conflating them taught a crew to read "no
/// additional assignment" as overriding the issue contract below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewAssignment<'a> {
    /// An explicit dispatch or handoff prompt.
    Prompt(&'a str),
    /// The convoy carries issue snapshots appended below the brief; those issues
    /// are the assignment.
    CarriedIssue,
    /// The convoy carries an explicitly bound change request in its work
    /// context; that request is the assignment.
    CarriedChangeRequest,
    /// Nothing was provided.
    Unassigned,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrewBriefTemplateResolver {
    config_dir: Option<PathBuf>,
}

impl CrewBriefTemplateResolver {
    pub fn with_config_dir(config_dir: impl Into<PathBuf>) -> Self {
        Self { config_dir: Some(config_dir.into()) }
    }

    pub fn render_options(
        &self,
        template: Option<&str>,
        project_ref: Option<&str>,
        repo_roots: impl IntoIterator<Item = PathBuf>,
    ) -> CrewBriefRenderOptions {
        self.render_options_with_fork_stance(template, project_ref, repo_roots, false)
    }

    pub fn render_options_with_fork_stance(
        &self,
        template: Option<&str>,
        project_ref: Option<&str>,
        repo_roots: impl IntoIterator<Item = PathBuf>,
        fork_stance: bool,
    ) -> CrewBriefRenderOptions {
        let template = template.filter(|template| !template.trim().is_empty()).unwrap_or(DEFAULT_CREW_BRIEF_TEMPLATE);
        let override_filename = match template {
            "interactive-session" => "interactive-session.md",
            "diff-review" => "diff-review.md",
            "shepherd" => "shepherd.md",
            "task" => "task.md",
            "conversation" => "conversation.md",
            other => other,
        };
        let mut overrides = Vec::new();
        if let Some(config_dir) = &self.config_dir {
            push_template_override(&mut overrides, config_dir.join(BRIEF_TEMPLATE_DIR).join(override_filename));
            if let Some(project_ref) = project_ref {
                push_template_override(
                    &mut overrides,
                    config_dir.join("projects").join(project_ref).join(BRIEF_TEMPLATE_DIR).join(override_filename),
                );
            }
        }
        for repo_root in repo_roots {
            push_template_override(&mut overrides, repo_root.join(".flotilla").join(BRIEF_TEMPLATE_DIR).join(override_filename));
        }
        CrewBriefRenderOptions { template: template.to_string(), overrides, fork_stance, ..CrewBriefRenderOptions::default() }
    }
}

fn push_template_override(overrides: &mut Vec<CrewBriefTemplateOverride>, path: PathBuf) {
    match std::fs::read_to_string(&path) {
        Ok(source) => overrides.push(CrewBriefTemplateOverride { path, source }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => tracing::warn!(path = %path.display(), err = %err, "failed to read crew brief template override"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewBriefRenderOptions {
    pub declared_template: Option<String>,
    pub charter_prose: String,
    pub charter_commit: Option<String>,
    pub template: String,
    pub overrides: Vec<CrewBriefTemplateOverride>,
    pub fork_stance: bool,
    pub has_credential_scope: bool,
    pub is_standing: bool,
}

impl CrewBriefRenderOptions {
    pub fn apply_cascade(&mut self, cascade: Option<&flotilla_resources::ResolvedCascade>, role: &str) {
        let Some(cascade) = cascade else { return };
        self.declared_template = cascade.roles.get(role).and_then(|definition| definition.brief_template.as_deref()).map(String::from);
        self.charter_prose = cascade
            .charter
            .get("*")
            .into_iter()
            .chain((role != "*").then(|| cascade.charter.get(role)).flatten())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n");
        self.charter_commit = cascade.charter_commit.clone();
        // Declared templates are authoritative over checkout/config overrides.
        if self.declared_template.is_some() {
            self.overrides.clear();
        }
    }

    /// The pinned exit declaration is the same signal used by convoy exit
    /// instantiation: an absent declaration keeps the convoy standing.
    fn for_convoy(mut self, convoy: &ConvoyRecord) -> Self {
        self.is_standing = convoy.standing() || convoy.workflow().exit.is_none();
        self
    }
}

impl Default for CrewBriefRenderOptions {
    fn default() -> Self {
        Self {
            declared_template: None,
            charter_prose: String::new(),
            charter_commit: None,
            template: DEFAULT_CREW_BRIEF_TEMPLATE.to_string(),
            overrides: Vec::new(),
            fork_stance: false,
            has_credential_scope: false,
            is_standing: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewBriefTemplateOverride {
    pub path: PathBuf,
    pub source: String,
}

#[derive(Debug, Serialize)]
struct CrewBriefTemplateContext<'a> {
    role: &'a str,
    convoy: &'a str,
    vessel: &'a str,
    vessel_ref: &'a str,
    assignment_text: &'a str,
    charter_prose: &'a str,
    charter_commit: Option<&'a str>,
    members: &'a [CrewBriefMember],
    handoff_members: Vec<&'a CrewBriefMember>,
    has_credential_scope: bool,
    has_in_crew_reviewer: bool,
    is_standing: bool,
}

impl<'a> CrewBriefTemplateContext<'a> {
    fn of(
        context: &'a flotilla_resources::TerminalCrewContext,
        vessel: &'a str,
        role: &'a str,
        assignment_text: &'a str,
        members: &'a [CrewBriefMember],
        options: &'a CrewBriefRenderOptions,
    ) -> Self {
        Self {
            role,
            convoy: &context.convoy,
            vessel,
            vessel_ref: &context.vessel_ref,
            assignment_text,
            charter_prose: &options.charter_prose,
            charter_commit: options.charter_commit.as_deref(),
            members,
            handoff_members: handoff_members(members, role),
            has_credential_scope: options.has_credential_scope,
            has_in_crew_reviewer: members.iter().any(|member| member.is_agent && member.role == "reviewer"),
            is_standing: options.is_standing,
        }
    }
}

#[cfg(test)]
fn build_crew_brief(
    context: &flotilla_resources::TerminalCrewContext,
    vessel: &str,
    role: &str,
    assignment: CrewAssignment<'_>,
    members: &[CrewBriefMember],
) -> flotilla_resources::TerminalBrief {
    build_crew_brief_with_options(context, vessel, role, assignment, members, &CrewBriefRenderOptions::default())
        .expect("built-in crew brief template should render")
}

fn build_crew_brief_with_options(
    context: &flotilla_resources::TerminalCrewContext,
    vessel: &str,
    role: &str,
    assignment: CrewAssignment<'_>,
    members: &[CrewBriefMember],
    options: &CrewBriefRenderOptions,
) -> Result<flotilla_resources::TerminalBrief, String> {
    let assignment_text = match assignment {
        CrewAssignment::Prompt(prompt) => prompt,
        CrewAssignment::CarriedIssue =>
            "Your assignment is the issue snapshot section below. Its body is the contract: work it to completion and deliver as described above.",
        CrewAssignment::CarriedChangeRequest =>
            "Your assignment is the bound pull request in the work context below. Work that pull request to the completion standard described above.",
        CrewAssignment::Unassigned if options.is_standing =>
            "No task was provided for this turn. Check `## Human instruction` below if present; otherwise yield at the turn boundary and wait for work.",
        CrewAssignment::Unassigned =>
            "No assignment was provided with this dispatch. Check `## Human instruction` below if present; otherwise run `flotilla crew stall --reason decision --message 'No assignment was provided'` rather than inventing work.",
    };
    let template_context = CrewBriefTemplateContext::of(context, vessel, role, assignment_text, members, options);
    let mut content = render_crew_brief_template(options, &template_context)?;
    if !options.charter_prose.is_empty() || options.charter_commit.is_some() {
        content.push_str("\n\n");
        content.push_str(&prompts::render(
            prompts::CHARTER,
            minijinja::context! { charter_commit => options.charter_commit, charter_prose => options.charter_prose },
        ));
    }
    if !content.ends_with('\n') {
        content.push('\n');
    }
    Ok(flotilla_resources::TerminalBrief { artifact_digest: None, path: crew_brief_path(role), content, copies: Vec::new() })
}

/// Deriving the standing variant from the convoy here keeps a render from
/// accidentally producing a dispatched brief for one.
pub(crate) fn build_convoy_crew_brief_with_options(
    convoy: &ConvoyRecord,
    context: &flotilla_resources::TerminalCrewContext,
    vessel: &str,
    role: &str,
    assignment: CrewAssignment<'_>,
    members: &[CrewBriefMember],
    options: &CrewBriefRenderOptions,
) -> Result<flotilla_resources::TerminalBrief, String> {
    build_crew_brief_with_options(context, vessel, role, assignment, members, &options.clone().for_convoy(convoy))
}

impl<'a> CrewAssignment<'a> {
    /// The assignment of a seat whose crew spec carries `prompt`, aboard `convoy`.
    pub fn of_seat(prompt: Option<&'a str>, convoy: &ConvoyRecord) -> Self {
        match prompt {
            Some(prompt) => CrewAssignment::Prompt(prompt),
            None if convoy.issues().next().is_some() => CrewAssignment::CarriedIssue,
            None if convoy.change_request().is_some() => CrewAssignment::CarriedChangeRequest,
            None => CrewAssignment::Unassigned,
        }
    }
}

/// The crew a seat's brief lists: `own`'s crew (`requirement`, each active where `starts_active`
/// says so), then the crew of the convoy's other `vessels`.
pub fn seat_members(
    requirement: Option<&flotilla_resources::VesselRequirement>,
    own: &str,
    vessels: &[flotilla_resources::VesselRequirement],
    starts_active: &dyn Fn(usize, &flotilla_resources::CrewSpec) -> bool,
) -> Vec<CrewBriefMember> {
    requirement
        .into_iter()
        .flat_map(|requirement| {
            requirement.crew.iter().enumerate().map(|(index, member)| CrewBriefMember {
                role: member.role.clone(),
                state: if starts_active(index, member) { "active" } else { "latent" }.to_string(),
                is_agent: matches!(member.source, flotilla_resources::CrewSource::Agent { .. }),
                vessel: None,
            })
        })
        .chain(other_vessel_members(vessels, own))
        .collect()
}

/// One seat's launch brief: what every brief pipeline (admission's brief artifact, a vessel's
/// seating, a handoff and a charter notice) assembles, in one order. The role template renders
/// first, then the charter, the convoy's work context and the seat's address book; a
/// [`BriefShape::Whole`] one renders alone.
#[derive(Debug, Clone, Copy)]
pub struct SeatBrief<'a> {
    pub convoy: &'a ConvoyRecord,
    pub context: &'a flotilla_resources::TerminalCrewContext,
    pub vessel: &'a str,
    pub role: &'a str,
    /// The seat's crew spec prompt; with none, the convoy's carried work is the assignment.
    pub prompt: Option<&'a str>,
    pub members: &'a [CrewBriefMember],
    pub options: &'a CrewBriefRenderOptions,
    pub repository_refs: &'a [flotilla_resources::RepositoryKey],
    pub credential_scopes: &'a BTreeMap<String, BTreeSet<flotilla_resources::RepositoryKey>>,
    /// The seat's work directory, once placement has chosen it.
    pub work_dir: Option<&'a str>,
    /// Where it works, once its vessel is placed: what a [`BriefShape::Whole`] prompt needs.
    pub place: Option<&'a SeatPlace>,
}

impl SeatBrief<'_> {
    /// The brief, ending in `address_book` (a `flotilla_messaging::CrewAddressBook`, passed as a
    /// value so this crate needs no messaging dependency).
    pub fn render(&self, address_book: &impl Serialize) -> Result<TerminalBrief, String> {
        if BriefShape::of_template(Some(&self.options.template)) == BriefShape::Whole {
            return self.whole();
        }
        let mut brief = build_convoy_crew_brief_with_options(
            self.convoy,
            self.context,
            self.vessel,
            self.role,
            CrewAssignment::of_seat(self.prompt, self.convoy),
            self.members,
            self.options,
        )?;
        append_convoy_work_context(&mut brief.content, self.convoy, self.repository_refs, self.credential_scopes, self.work_dir);
        brief.content.push('\n');
        brief.content.push_str(&prompts::address_book(address_book));
        Ok(brief)
    }
}

fn render_crew_brief_template(options: &CrewBriefRenderOptions, context: &impl Serialize) -> Result<String, String> {
    let mut env = prompts::environment();
    let mut skip_overrides = 0;
    let mut current_template = match options.template.as_str() {
        DEFAULT_CREW_BRIEF_TEMPLATE => prompts::CREW.to_string(),
        "interactive-session" | "interactive-session.md" => prompts::INTERACTIVE_SESSION.to_string(),
        "diff-review" | "diff-review.md" => prompts::DIFF_REVIEW.to_string(),
        "shepherd" | "shepherd.md" => prompts::SHEPHERD.to_string(),
        "task" | "task.md" => prompts::TASK.to_string(),
        "conversation" | "conversation.md" => prompts::CONVERSATION.to_string(),
        custom if !options.overrides.is_empty() => {
            let first = &options.overrides[0];
            if is_block_only_override(&first.source) {
                prompts::CREW.to_string()
            } else {
                skip_overrides = 1;
                let name = format!("override/base/{custom}");
                env.add_template_owned(name.clone(), first.source.clone())
                    .map_err(|err| format!("load crew brief template {}: {err}", first.path.display()))?;
                name
            }
        }
        custom => return Err(format!("unknown crew brief template `{custom}`")),
    };
    for (index, template_override) in options.overrides.iter().enumerate().skip(skip_overrides) {
        let name = format!("override/{index}/{}", options.template);
        let source = layered_override_source(&current_template, &template_override.source);
        env.add_template_owned(name.clone(), source)
            .map_err(|err| format!("load crew brief template {}: {err}", template_override.path.display()))?;
        current_template = name;
    }
    if let Some(source) = &options.declared_template {
        let name = "declared/role.md";
        env.add_template_owned(name.to_string(), layered_override_source(&current_template, source))
            .map_err(|err| format!("load declared role brief template: {err}"))?;
        current_template = name.to_string();
    }
    if options.fork_stance {
        let name = format!("builtin/fork-stance/{}", options.template);
        let source = format!("{{% extends \"{current_template}\" %}}\n{}", prompts::FORK_STANCE);
        env.add_template_owned(name.clone(), source).map_err(|err| format!("load built-in fork-stance brief layer: {err}"))?;
        current_template = name;
    }
    env.get_template(&current_template)
        .and_then(|template| template.render(context))
        .map_err(|err| format!("render crew brief template {}: {err}", options.template))
}

fn layered_override_source(parent: &str, source: &str) -> String {
    if !is_block_only_override(source) {
        source.to_string()
    } else {
        format!("{{% extends \"{parent}\" %}}\n{source}")
    }
}

fn is_block_only_override(source: &str) -> bool {
    // Override files without an explicit `{% extends %}` are treated as terse
    // block fragments. A standalone template that declares its own blocks must
    // include an explicit `{% extends %}` or avoid block declarations.
    source.contains("{% block") && !source.contains("{% extends")
}

/// Per-repository checkout paths in a multi-repository vessel, whose work
/// directory is the common parent holding one worktree per repository
/// (`<work_dir>/<workspace_slug>`). Empty for a single-repository vessel, where
/// the work directory is the checkout itself.
/// Multi-repository follows the convoy's repository count, not the vessel's scope
/// length, because that count decides the on-disk layout (`vessel.rs`).
pub fn multi_repository_checkouts<'a>(
    repositories: &'a [flotilla_resources::ConvoyRepositorySpec],
    repository_refs: &[flotilla_resources::RepositoryKey],
    work_dir: &str,
) -> Vec<(&'a flotilla_resources::ConvoyRepositorySpec, String)> {
    if repositories.len() < 2 {
        return Vec::new();
    }
    repositories
        .iter()
        .filter(|repository| repository_refs.contains(&repository.repo_ref))
        .map(|repository| (repository, format!("{}/{}", work_dir.trim_end_matches('/'), repository.workspace_slug)))
        .collect()
}

#[derive(Serialize)]
struct WorkContextRepository<'a> {
    repo_ref: String,
    url: &'a str,
    target_ref: &'a str,
    checkout: Option<&'a str>,
    subpaths: Vec<WorkContextSubpath<'a>>,
}

#[derive(Serialize)]
struct WorkContextSubpath<'a> {
    name: &'a str,
    path: String,
}

#[derive(Serialize)]
struct WorkContextScope<'a> {
    credential: &'a str,
    issues_only: bool,
    repositories: Vec<WorkContextScopeRepository<'a>>,
}

#[derive(Serialize)]
struct WorkContextScopeRepository<'a> {
    repo_ref: String,
    url: Option<&'a str>,
}

#[derive(Serialize)]
struct WorkContextIssue<'a> {
    service: String,
    scope: &'a str,
    id: &'a str,
    as_of: String,
    title: &'a str,
    state: String,
    labels: String,
    body: Option<&'a str>,
}

/// Appends the convoy's work context (branch, repositories, issue snapshots,
/// human instruction) to a crew brief. Every brief whose assignment is
/// [`CrewAssignment::CarriedIssue`] must pass through here — the assignment text
/// points at the issue snapshot section this writes.
pub(crate) fn append_convoy_work_context(
    content: &mut String,
    convoy: &ConvoyRecord,
    repository_refs: &[flotilla_resources::RepositoryKey],
    credential_scopes: &BTreeMap<String, BTreeSet<flotilla_resources::RepositoryKey>>,
    work_dir: Option<&str>,
) {
    let checkouts = work_dir.map(|dir| multi_repository_checkouts(convoy.repositories(), repository_refs, dir)).unwrap_or_default();
    // Governors orient against live project membership. Delivery crews
    // retain admitted repository URLs and target refs as their delivery contract.
    let repositories = (convoy.role() != "governor").then(|| {
        convoy
            .repositories()
            .iter()
            .filter(|repository| repository_refs.contains(&repository.repo_ref))
            .map(|repository| {
                let checkout =
                    checkouts.iter().find(|(checked_out, _)| checked_out.repo_ref == repository.repo_ref).map(|(_, path)| path.as_str());
                // #4847: the crew starts at the checkout root, which holds the whole repository;
                // the brief names where in it the Project lives. #4851 D7: a brief rendered without
                // the work directory (admission's brief artifact, before placement chooses it) names
                // each path from the work directory the crew starts in.
                let root = match (checkout, work_dir) {
                    (Some(checkout), _) => checkout.trim_end_matches('/').to_owned(),
                    (None, Some(work_dir)) => work_dir.trim_end_matches('/').to_owned(),
                    (None, None) if convoy.repositories().len() > 1 => format!("./{}", repository.workspace_slug),
                    (None, None) => ".".to_owned(),
                };
                WorkContextRepository {
                    repo_ref: repository.repo_ref.to_string(),
                    url: &repository.url,
                    target_ref: &repository.target_ref,
                    checkout,
                    subpaths: repository
                        .subpaths
                        .iter()
                        .map(|subpath| WorkContextSubpath { name: subpath, path: format!("{root}/{}", subpath.trim_matches('/')) })
                        .collect(),
                }
            })
            .collect::<Vec<_>>()
    });
    let credential_scopes = credential_scopes
        .iter()
        .map(|(credential, scope)| WorkContextScope {
            credential,
            // The issues-only token for the crew's own tracker when its issue lives outside the code
            // repositories (#4949). It is no code scope: the stall rule does not apply to it.
            issues_only: credential.ends_with(flotilla_resources::ISSUE_TRACKER_CREDENTIAL_SUFFIX),
            repositories: scope
                .iter()
                .map(|repo_ref| WorkContextScopeRepository {
                    repo_ref: repo_ref.to_string(),
                    url: convoy
                        .repositories()
                        .iter()
                        .find(|repository| &repository.repo_ref == repo_ref)
                        .map(|repository| repository.url.as_str()),
                })
                .collect(),
        })
        .collect::<Vec<_>>();
    let issues = convoy
        .issues()
        .map(|issue| WorkContextIssue {
            service: issue.reference.source.service.to_string(),
            scope: &issue.reference.source.scope,
            id: &issue.reference.id,
            as_of: issue.snapshot.as_of.to_rfc3339(),
            title: &issue.snapshot.title,
            state: format!("{:?}", issue.snapshot.state).to_lowercase(),
            labels: issue.snapshot.labels.join(", "),
            body: issue.snapshot.body.as_deref(),
        })
        .collect::<Vec<_>>();
    content.push_str("\n\n");
    content.push_str(&prompts::render(
        prompts::WORK_CONTEXT,
        minijinja::context! {
            branch => convoy.branch(),
            project => convoy.project,
            repositories,
            work_dir,
            common_parent => work_dir.filter(|_| !checkouts.is_empty()),
            credential_scopes,
            change_request => convoy.change_request().map(|change_request| minijinja::context! {
                id => change_request.id,
                title => change_request.title,
                repository_ref => change_request.repository_ref.to_string(),
            }),
            issues,
            instruction => convoy.admission.as_ref().and_then(|admission| admission.instruction.as_deref()),
        },
    ));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunchRequest {
    pub role: String,
    pub model: Option<String>,
    pub brief: TerminalBrief,
    pub shape: BriefShape,
    pub environment: TerminalEnvVars,
    /// Grants of the selected fulfilment kind; standalone launches may omit it.
    pub fulfilment_grants: Option<BTreeSet<FulfilmentGrant>>,
    /// The harness thread an earlier launch of this crew left, which this launch continues;
    /// given only where the harness's terminal shape resumes. None starts a new thread.
    pub resume: Option<ResumedThread>,
    /// The project directory of the harness's home that holds the crew's thread or memory, where
    /// the launch knows it. None leaves a harness that keeps them per project the crew's own.
    pub project: Option<String>,
}

/// A thread a launch continues, and the crew id of the launch that started it: where that launch
/// wrote is where the harness keeps the thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumedThread {
    pub thread: ThreadId,
    pub started_by: String,
    /// What the thread is told in place of the launch's brief ([`restart_notice`]), where it is seen
    /// to hold that brief already. None gives it the brief.
    pub notice: Option<String>,
}

/// What a crew whose program is started again on a conversation that holds its brief is told: that
/// this is no new work, where its brief is, and `now`, what its launch adds to the brief.
pub fn restart_notice(brief_path: &str, now: &str) -> String {
    prompts::render(prompts::RESTART_NOTICE, minijinja::context! { brief_path, now })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLaunchPlan {
    pub command: String,
    pub env: Vec<(String, String)>,
    pub stance: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRequirement {
    pub adapter: String,
    pub model: Option<String>,
}

const CLAUDE_CODE_ADAPTER_ID: &str = "claude-code";
const OPENCODE_ADAPTER_ID: &str = "opencode";

/// The requester's bound OpenCode home and its key file. OpenCode without both is refused: nothing
/// falls through to a login already on the host (#5758).
fn bound_opencode_home(environment: &TerminalEnvVars) -> Result<(&str, &str), String> {
    let lookup = |key: &str| environment.iter().rev().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
    match (lookup(crate::account_access::OPENCODE_CONFIG_DIR_ENV), lookup(crate::account_access::OPENCODE_KEY_FILE_ENV)) {
        (Some(home), Some(key_file)) if Path::new(home).is_absolute() && Path::new(key_file).is_absolute() => Ok((home, key_file)),
        _ => {
            Err("OpenCode requires the requester's bound account home: no account binding delivered `OPENCODE_CONFIG_DIR` and its key file"
                .into())
        }
    }
}

/// The requester's bound Claude home and its token file. A Claude harness without both is
/// refused: nothing falls through to `~/.claude` or an ambient token (#3907 contract 8).
fn bound_claude_home(environment: &TerminalEnvVars) -> Result<(&str, &str), String> {
    let lookup = |key: &str| environment.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
    match (lookup("CLAUDE_CONFIG_DIR"), lookup(crate::account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV)) {
        (Some(home), Some(token_file)) if Path::new(home).is_absolute() && Path::new(token_file).is_absolute() => Ok((home, token_file)),
        _ => Err(
            "Claude Code requires the requester's bound account home: no account binding delivered `CLAUDE_CONFIG_DIR` and its token file"
                .to_string(),
        ),
    }
}

impl AgentRequirement {
    /// The harness and model a crew's selector runs. Admission fills every agent role's harness
    /// (#4783), so a selector carries one and its model rides with it.
    ///
    /// Shim `selector-without-harness` (`docs/compatibility-shims.md`): a
    /// workflow frozen before #4783 may hold a selector with no harness. It takes the built-in
    /// dispatch weights' likeliest choice for its capability, which is what the seeded capability
    /// table chose, an adapter-less model reskinning that harness. Retires once no stored convoy
    /// holds a frozen workflow admitted before #4783.
    pub fn of_selector(selector: &flotilla_resources::Selector) -> Result<Self, String> {
        if let Some(adapter) = &selector.adapter {
            return Ok(Self::new(adapter, selector.model.clone()));
        }
        let weights = flotilla_resources::DispatchWeightsSpec::builtin();
        let (harness, spelling) =
            weights.likeliest(&selector.capability).ok_or_else(|| format!("unknown agent capability `{}`", selector.capability))?;
        Ok(Self::new(harness, selector.model.clone().or_else(|| (!spelling.is_empty()).then(|| spelling.to_owned()))))
    }
}

/// Resolve the distinct agent adapters required by crew process selectors.
///
/// Admission and vessel materialization share this primitive so selector
/// overrides and capability errors cannot drift between the two paths.
pub fn required_agent_adapters<'a>(crew: impl IntoIterator<Item = &'a flotilla_resources::CrewSpec>) -> Result<BTreeSet<String>, String> {
    let mut required = BTreeSet::new();
    for process in crew {
        if let flotilla_resources::CrewSource::Agent { selector, .. } = &process.source {
            required.insert(AgentRequirement::of_selector(selector)?.adapter);
        }
    }
    Ok(required)
}

impl AgentRequirement {
    fn new(adapter: impl Into<String>, model: Option<String>) -> Self {
        Self { adapter: adapter.into(), model }
    }
}

/// The executable a built-in harness runs, as discovery finds it on `PATH`.
pub fn harness_binary(adapter: &str) -> Option<&'static str> {
    PROBED_HARNESSES.into_iter().find(|harness| harness.adapter == adapter).map(|harness| harness.binary)
}

/// Minimum CLI version required by the launch flags, available without local discovery.
pub fn minimum_harness_version(adapter: &str) -> Option<&'static str> {
    match adapter {
        // --no-daemon is part of every managed Codex invocation.
        "codex" => Some("0.160.0"),
        _ => None,
    }
}

/// What follows a brief given to its crew as a prompt, the brief being at `path` too.
fn also_at(path: &str) -> String {
    format!("\n\nThis is also at `{path}`; re-read that file after a context compaction.")
}

/// What a crew is given in place of a brief too long to be a prompt.
fn read_at(path: &str) -> String {
    format!("Read your crew brief at {path} and follow it. Re-read that file after a context compaction.")
}

/// Whether the prompt `text` is `brief`, as [`AgentAdapter::deliver_brief`] gives it: one that does
/// not say where it is kept is told by its content, which its launch may add to.
pub fn is_delivered_brief(text: &str, brief: &TerminalBrief) -> bool {
    let text = text.trim();
    let stored = brief.content.trim();
    text.ends_with(also_at(&brief.path).trim_start())
        || text.starts_with(&read_at(&brief.path))
        || (!stored.is_empty() && text.starts_with(stored))
}

#[async_trait]
pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    /// Return a fatal launch diagnostic; ambiguous exits remain resumable.
    fn classify_exit_failure(&self, _exit_code: i32, _screen: &str) -> Option<String> {
        None
    }
    async fn prepare(&self, cwd: &ExecutionEnvironmentPath, brief: &TerminalBrief) -> Result<(), String>;
    /// Prepare an invocation with the environment selected for this particular
    /// crew process. Credential-backed paths are deliberately resolved here,
    /// rather than from the environment in which adapter discovery happened.
    async fn prepare_with_environment(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        _environment: &TerminalEnvVars,
    ) -> Result<(), String> {
        self.prepare(cwd, brief).await
    }
    /// Managed crew startup uses this non-null VCS path to guarantee runtime
    /// file exclusion. The terminal controller also uses it for brief copies.
    async fn prepare_with_vcs(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        environment: &TerminalEnvVars,
        _vcs: &dyn flotilla_vcs::vcs::Vcs,
    ) -> Result<(), String> {
        self.prepare_with_environment(cwd, brief, environment).await
    }
    async fn cleanup(&self, _cwd: &ExecutionEnvironmentPath, _brief: &TerminalBrief) -> Result<(), String> {
        Ok(())
    }
    /// Prepares `cwd` for a feeder of this harness on a Fearnought server, as
    /// [`Self::prepare_with_vcs`] does for its terminal, and returns the arguments its feeder takes
    /// for it. What a conversation carries itself, such as the facts a terminal's hooks report, a
    /// feeder is given no settings for.
    async fn prepare_feeder(
        &self,
        _cwd: &ExecutionEnvironmentPath,
        _brief: &TerminalBrief,
        _environment: &TerminalEnvVars,
        _vcs: &dyn flotilla_vcs::vcs::Vcs,
    ) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Removes what [`Self::prepare_feeder`] wrote.
    async fn cleanup_feeder(&self, _cwd: &ExecutionEnvironmentPath, _brief: &TerminalBrief) -> Result<(), String> {
        Ok(())
    }
    /// The first run a feeder of this harness is given: the brief, as its terminal is given it.
    fn feeder_prompt(&self, brief: &TerminalBrief, _shape: BriefShape) -> String {
        brief.content.clone()
    }
    /// The project directory of the harness's home a new thread of crew `crew_id` is kept in, where
    /// the harness keeps its threads by project.
    fn new_project(&self, _crew_id: &str) -> Option<String> {
        None
    }
    fn deliver_brief(&self, brief: &TerminalBrief, shape: BriefShape) -> String {
        // Linux limits an individual exec argument to 128 KiB, including its NUL.
        // Both Claude and Codex receive the prompt as one argument. Leave room
        // for UTF-8, quoting and harness additions within a conservative 64 KiB.
        let also_at = if shape == BriefShape::Whole { String::new() } else { also_at(&brief.path) };
        let prompt = format!("{}{also_at}", brief.content);
        if flotilla_protocol::arg::shell_quote(&prompt).len() <= 64 * 1024 {
            prompt
        } else {
            let card = brief
                .content
                .rsplit_once(CAPABILITIES_HEADING)
                .map(|(_, card)| format!("{CAPABILITIES_HEADING}{card}"))
                .unwrap_or_default();
            let read = read_at(&brief.path);
            let fallback = format!("{read}{card}");
            if flotilla_protocol::arg::shell_quote(&fallback).len() <= 64 * 1024 {
                fallback
            } else {
                format!("{read} Run `flotilla crew capabilities` for your live capabilities card.")
            }
        }
    }
    /// Whether this harness's screens tell anything: where not, the readings below are all none, and
    /// no screen is captured for them.
    fn reads_screens(&self) -> bool {
        false
    }
    fn classify_screen_attention(&self, _screen: &str) -> Option<TerminalAttentionState> {
        None
    }
    /// Whether this harness reports through Claude Code's hooks, and so takes a launch's hook
    /// URL and token (`FLOTILLA_HOOK_URL`, `FLOTILLA_HOOK_TOKEN`) to post them over HTTP.
    fn posts_claude_code_hooks(&self) -> bool {
        false
    }
    /// The home its harness keeps its session logs under, run with the variables `environment`
    /// gives: what the launch records for the session-log shipper.
    fn harness_home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        flotilla_protocol::agent_choice::harness_home(self.id(), environment)
    }
    /// Why a screen that reads `Unobservable` shows an agent that is idle but
    /// cannot take a turn, so attention can name it (#3460). Never changes the
    /// attention state: delivery still refuses.
    fn classify_screen_obstruction(&self, _screen: &str) -> Option<flotilla_resources::ScreenObstruction> {
        None
    }
    /// Optional meaningful-output fingerprint, excluding harness animation.
    fn screen_output_digest(&self, _screen: &str) -> Option<String> {
        None
    }
    fn classify_screen_failure(&self, _screen: &str) -> Option<&'static str> {
        None
    }
    fn launch(&self, request: &AgentLaunchRequest) -> Result<AgentLaunchPlan, String>;
}

const CLAUDE_PROJECT_DIR_NAME_ENV: &str = "CLAUDE_CODE_PROJECT_DIR_NAME";
/// Claude Code's documented switch for its session quality survey (#4795).
const CLAUDE_DISABLE_FEEDBACK_SURVEY_ENV: &str = "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY";
const CLAUDE_NATIVE_CURSOR_ENV: &str = "CLAUDE_CODE_NATIVE_CURSOR";

/// The longest project directory name Claude Code takes from `CLAUDE_CODE_PROJECT_DIR_NAME`; it
/// ignores a value longer than this, or with any character outside `[A-Za-z0-9_-]`.
const CLAUDE_PROJECT_DIR_NAME_MAX: usize = 64;

/// Crew `crew_id`'s Claude Code project directory name: the id itself where Claude Code takes it,
/// otherwise its permitted characters (others as `-`) cut short, then a hash of the whole id, so
/// two crews never share one and the same crew always gets the same.
fn claude_project_dir_name(crew_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let permitted = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !crew_id.is_empty() && crew_id.len() <= CLAUDE_PROJECT_DIR_NAME_MAX && crew_id.chars().all(permitted) {
        return crew_id.to_owned();
    }
    let hash = format!("{:x}", Sha256::digest(crew_id.as_bytes()));
    let hash = &hash[..16];
    let readable: String =
        crew_id.chars().map(|c| if permitted(c) { c } else { '-' }).take(CLAUDE_PROJECT_DIR_NAME_MAX - hash.len() - 1).collect();
    format!("{readable}-{hash}")
}

/// Shell that names the project directory a resumed thread's transcript is in: that of the
/// launch that started it, where that launch wrote it. Builds before #4742 named the directory
/// with a value Claude Code ignored, so their threads are in its default directory, which the
/// variable left unset keeps.
fn resumed_project_dir(home: &str, resumed: &ResumedThread) -> String {
    let directory = claude_project_dir_name(&resumed.started_by);
    let transcript = format!("{home}/projects/{directory}/{}.jsonl", resumed.thread.as_str());
    format!("if [ -e {} ]; then export {CLAUDE_PROJECT_DIR_NAME_ENV}={}; fi", shell_quote(&transcript), shell_quote(&directory))
}

/// Claude Code deletes transcripts older than this at startup; its 30-day default
/// would sweep a long-lived crew's transcript before anything can restore it.
const CLAUDE_TRANSCRIPT_RETENTION_DAYS: u32 = 3650;

/// Where a managed Claude Code session's Flotilla settings overlay is written,
/// relative to the session's working directory. It lives under `.flotilla/`
/// alongside the brief so it inherits the same git exclusion and teardown.
pub const CLAUDE_MANAGED_SETTINGS_PATH: &str = ".flotilla/claude-settings.json";

/// A feeder's overlay: a terminal crew in the same workspace has its hooks in its own.
const CLAUDE_FEEDER_SETTINGS_PATH: &str = ".flotilla/claude-feeder-settings.json";

/// How a prepared session runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prepared {
    Terminal,
    Feeder,
}

struct CliAgentAdapter {
    binary: String,
    runner: Arc<dyn CommandRunner>,
    flavor: AdapterFlavor,
}

/// Per-harness behaviour. Each CLI agent gates autonomy differently and needs a
/// different thing seeded before it will run unattended, so the differences are
/// named here rather than inferred from an id string.
enum AdapterFlavor {
    /// Claude requires onboarding, workspace trust, and bypass-mode consent
    /// even when credentials and `--dangerously-skip-permissions` are already
    /// present. Managed sessions seed the first two into Claude's mutable state
    /// and carry the documented bypass-consent setting alongside Flotilla's
    /// hooks in the invocation-only `--settings` overlay.
    ///
    /// `managed_mcp` is whether the last preparation found an administrator's fixed set of MCP
    /// servers, which Claude Code will not start with another beside.
    ClaudeCode { state_config: Option<ClaudeStateConfig>, state_lock: Arc<Mutex<()>>, managed_mcp: Arc<AtomicBool> },
    /// Codex gates on a persisted per-project trust level, so the workspace has
    /// to be marked trusted in its config before launch.
    Codex { trust_config: Option<CodexTrustConfig>, trust_lock: Arc<Mutex<()>> },
    /// OpenCode runs in the agent view alone, whose feeder answers its permissions and gives it
    /// its home and key, so nothing is seeded before it runs.
    OpenCode,
}

/// Names the bash or zsh Claude Code's Bash tool runs in, instead of one it picks
/// from `SHELL` or the first it finds (#4173). Claude Code [`CLAUDE_CODE_VERIFIED`] accepts a path
/// containing `bash` or `zsh` that is executable, and otherwise detects one.
pub const CLAUDE_CODE_SHELL_ENV: &str = "CLAUDE_CODE_SHELL";

/// The Claude Code release this crate was read against: its `CLAUDE_CODE_SHELL` handling and
/// the hook payloads [`crate::hooks`] parses. `ci/crew-image/test-harness-pins.py` fails when
/// the stdlib pin moves past it.
pub const CLAUDE_CODE_VERIFIED: &str = "2.1.354";

/// The Codex release whose source every Codex contract in this crate was read against: the
/// launch overrides below, the composer, footer, prompt and hook-review text the screen
/// classifiers match, and the hook schemas and trust records in [`crate::hooks`].
/// `ci/crew-image/test-harness-pins.py` fails when the stdlib pin moves past it.
pub const CODEX_VERIFIED: &str = "0.179.0";

/// The OpenCode release its feeder's recordings were made with (`fearnought/feeders/acp`), and its
/// environment variables were read at. `ci/crew-image/test-harness-pins.py` fails when the stdlib
/// pin moves past it.
pub const OPENCODE_VERIFIED: &str = "2.7.0";

/// Names the flotilla environment a session runs in. Docker vessels and
/// SSH hosts with daemon reach applied carry it; a host-direct session on
/// the daemon's own host does not.
pub const FLOTILLA_ENVIRONMENT_ID_ENV: &str = "FLOTILLA_ENVIRONMENT_ID";

/// Containment is a property of the session, not of the host it was
/// discovered on (#3655): an SSH host's discovery bag is its login
/// environment, which never names a flotilla environment, while its sessions
/// do. A contained session gets a flotilla-owned harness home; the host user's
/// own harness configuration is never selected or written.
fn session_is_contained(environment: &TerminalEnvVars) -> bool {
    environment.iter().any(|(name, _)| name == FLOTILLA_ENVIRONMENT_ID_ENV)
}

impl AdapterFlavor {
    fn id(&self) -> &'static str {
        match self {
            Self::ClaudeCode { .. } => CLAUDE_CODE_ADAPTER_ID,
            Self::Codex { .. } => "codex",
            Self::OpenCode => OPENCODE_ADAPTER_ID,
        }
    }

    /// Files the adapter writes into the working directory and must remove on
    /// teardown, beyond the brief itself.
    fn managed_files(&self, prepared: Prepared) -> &'static [&'static str] {
        match (self, prepared) {
            (Self::ClaudeCode { .. }, Prepared::Terminal) => &[CLAUDE_MANAGED_SETTINGS_PATH],
            (Self::ClaudeCode { .. }, Prepared::Feeder) => &[CLAUDE_FEEDER_SETTINGS_PATH],
            (Self::Codex { .. } | Self::OpenCode, _) => &[],
        }
    }
}

/// Whether a crew placed with `grants` runs its tools without asking: on its own account's host,
/// or contained behind a scoped network. A session with no placement does.
pub fn may_run_unattended(grants: Option<&BTreeSet<FulfilmentGrant>>) -> bool {
    grants.is_none_or(|grants| {
        grants.contains(&FulfilmentGrant::host_account_reach()) || grants.contains(&FulfilmentGrant::network("scoped".to_string()))
    })
}

#[derive(Clone)]
struct CodexTrustConfig {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

#[derive(Clone)]
struct ClaudeStateConfig {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl CliAgentAdapter {
    /// The arguments this host adds to its harness's own: `flotilla mcp`, and Claude Code's
    /// settings overlay or Codex's hooks.
    fn host_args(&self) -> Vec<String> {
        match &self.flavor {
            // `--mcp-config` takes every word up to the next option, so it never comes last.
            AdapterFlavor::ClaudeCode { managed_mcp, .. } => {
                let mut args = Vec::new();
                if !managed_mcp.load(Ordering::Relaxed) {
                    args.extend(["--mcp-config".to_owned(), serde_json::json!({ "mcpServers": claude_mcp_servers() }).to_string()]);
                }
                args.extend(["--settings".to_owned(), CLAUDE_MANAGED_SETTINGS_PATH.to_owned()]);
                args
            }
            AdapterFlavor::Codex { .. } => {
                crate::codex_hook_overrides().into_iter().chain([codex_mcp_override()]).flat_map(|value| ["-c".to_owned(), value]).collect()
            }
            AdapterFlavor::OpenCode => Vec::new(),
        }
    }

    /// The command its connector plans for the TUI, run with the binary discovery found, and the
    /// variables the plan adds.
    fn command(&self, request: &AgentLaunchRequest) -> Result<(String, BTreeMap<String, String>), String> {
        let launcher = flotilla_protocol::agent_choice::launcher(self.flavor.id())
            .ok_or_else(|| format!("no connector launches {}", self.flavor.id()))?;
        let notice = request.resume.as_ref().and_then(|resumed| resumed.notice.clone());
        let plan = launcher.launch(
            &ShapeId::new(TUI_SHAPE),
            &LaunchRequest {
                session: uuid::Uuid::new_v4().to_string(),
                autonomous: may_run_unattended(request.fulfilment_grants.as_ref()),
                model: request.model.clone(),
                args: self.host_args(),
                resume: request.resume.as_ref().map(|resumed| resumed.thread.clone()),
                project: request.project.clone(),
                prompt: Some(notice.unwrap_or_else(|| self.deliver_brief(&request.brief, request.shape))),
                ..LaunchRequest::default()
            },
        )?;
        let words: Vec<String> = std::iter::once(self.binary.clone()).chain(plan.args.iter().map(|arg| shell_quote(arg))).collect();
        Ok((words.join(" "), plan.env))
    }
}

#[async_trait]
impl AgentAdapter for CliAgentAdapter {
    fn id(&self) -> &'static str {
        self.flavor.id()
    }

    async fn prepare(&self, cwd: &ExecutionEnvironmentPath, brief: &TerminalBrief) -> Result<(), String> {
        self.prepare_with_environment(cwd, brief, &Vec::new()).await
    }

    async fn prepare_with_environment(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        environment: &TerminalEnvVars,
    ) -> Result<(), String> {
        self.prepare_impl(cwd, brief, environment, None, Prepared::Terminal).await
    }

    async fn prepare_with_vcs(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        environment: &TerminalEnvVars,
        vcs: &dyn flotilla_vcs::vcs::Vcs,
    ) -> Result<(), String> {
        self.prepare_impl(cwd, brief, environment, Some(vcs), Prepared::Terminal).await
    }
    async fn prepare_feeder(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        environment: &TerminalEnvVars,
        vcs: &dyn flotilla_vcs::vcs::Vcs,
    ) -> Result<Vec<String>, String> {
        self.prepare_impl(cwd, brief, environment, Some(vcs), Prepared::Feeder).await?;
        let (harness, mut args) = match &self.flavor {
            AdapterFlavor::ClaudeCode { managed_mcp, .. } => {
                let settings = cwd.as_path().join(CLAUDE_FEEDER_SETTINGS_PATH).display().to_string();
                let mut args = vec!["--settings-file".to_owned(), settings];
                if !managed_mcp.load(Ordering::Relaxed) {
                    args.extend(["--mcp-servers".to_owned(), claude_mcp_servers().to_string()]);
                }
                ("--claude", args)
            }
            AdapterFlavor::Codex { .. } => ("--codex", vec!["--config".to_owned(), codex_mcp_override()]),
            AdapterFlavor::OpenCode => {
                let (home, key_file) = bound_opencode_home(environment)?;
                ("--program", ["--home", home, "--key-file", key_file].map(str::to_owned).to_vec())
            }
        };
        // The harness a terminal here would run; a bare name is for the feeder to find on its PATH.
        if Path::new(&self.binary).is_absolute() {
            args.extend([harness.to_owned(), self.binary.clone()]);
        }
        Ok(args)
    }

    async fn cleanup_feeder(&self, cwd: &ExecutionEnvironmentPath, brief: &TerminalBrief) -> Result<(), String> {
        remove_agent_files(&*self.runner, cwd.as_path(), brief, self.flavor.managed_files(Prepared::Feeder)).await
    }

    fn feeder_prompt(&self, brief: &TerminalBrief, shape: BriefShape) -> String {
        self.deliver_brief(brief, shape)
    }

    fn new_project(&self, crew_id: &str) -> Option<String> {
        matches!(self.flavor, AdapterFlavor::ClaudeCode { .. }).then(|| claude_project_dir_name(crew_id))
    }

    async fn cleanup(&self, cwd: &ExecutionEnvironmentPath, brief: &TerminalBrief) -> Result<(), String> {
        remove_agent_files(&*self.runner, cwd.as_path(), brief, self.flavor.managed_files(Prepared::Terminal)).await
    }

    fn posts_claude_code_hooks(&self) -> bool {
        matches!(self.flavor, AdapterFlavor::ClaudeCode { .. })
    }

    fn reads_screens(&self) -> bool {
        matches!(self.flavor, AdapterFlavor::Codex { .. })
    }

    fn classify_screen_attention(&self, screen: &str) -> Option<TerminalAttentionState> {
        match &self.flavor {
            // Claude Code reports its own permission prompts through the hook
            // path, which is more precise than matching rendered text.
            AdapterFlavor::ClaudeCode { .. } | AdapterFlavor::OpenCode => None,
            AdapterFlavor::Codex { .. } => Some(if codex_screen_needs_input(screen) {
                TerminalAttentionState::NeedsInput
            } else if screen.lines().any(codex_working_line) || codex_streaming_hint(screen) {
                TerminalAttentionState::Working
            } else if codex_composer_visible(screen) {
                TerminalAttentionState::Idle
            } else {
                TerminalAttentionState::Unobservable
            }),
        }
    }

    fn classify_screen_obstruction(&self, screen: &str) -> Option<flotilla_resources::ScreenObstruction> {
        match &self.flavor {
            AdapterFlavor::ClaudeCode { .. } | AdapterFlavor::OpenCode => None,
            AdapterFlavor::Codex { .. } => {
                if codex_hook_review(screen) {
                    return Some(flotilla_resources::ScreenObstruction::HookReview);
                }
                (self.classify_screen_attention(screen) == Some(TerminalAttentionState::Unobservable)).then(|| codex_obstruction(screen))?
            }
        }
    }

    fn screen_output_digest(&self, screen: &str) -> Option<String> {
        use sha2::{Digest, Sha256};
        match self.flavor {
            AdapterFlavor::ClaudeCode { .. } | AdapterFlavor::OpenCode => None,
            AdapterFlavor::Codex { .. } => {
                let output = screen.lines().filter(|line| !codex_working_line(line)).collect::<Vec<_>>().join("\n");
                Some(format!("{:x}", Sha256::digest(output.as_bytes())))
            }
        }
    }

    fn classify_exit_failure(&self, exit_code: i32, screen: &str) -> Option<String> {
        if exit_code == 0 {
            return None;
        }
        match self.flavor {
            AdapterFlavor::ClaudeCode { .. } if exit_code == 1 => match screen.trim() {
                "Not logged in · Please run /login" => {
                    Some("Claude authentication refused at launch: not logged in; check the selected credential".into())
                }
                crate::account_access::CLAUDE_LOGIN_MISSING => {
                    Some("Claude was not started: its login file is missing or empty; relaunching delivers it again".into())
                }
                "Login expired · Please run /login" => {
                    Some("Claude authentication refused at launch: login expired; check the selected credential".into())
                }
                _ => None,
            },
            AdapterFlavor::Codex { .. } if exit_code == 2 => {
                // Only a standalone observed CLI usage diagnostic is conclusive.
                // Scrollback, user prompts, and quoted diagnostics are ambiguous.
                let diagnostic = screen.trim();
                (diagnostic == "error: unexpected argument '--no-daemon' found")
                    .then(|| format!("Codex launch usage error (exit 2): {diagnostic}"))
            }
            AdapterFlavor::Codex { .. } if exit_code == 1 => codex_auth_failure(screen)
                .map(|reason| format!("Codex authentication refused at launch: {reason}; check the selected credential")),
            _ => None,
        }
    }

    fn classify_screen_failure(&self, screen: &str) -> Option<&'static str> {
        match &self.flavor {
            AdapterFlavor::ClaudeCode { .. } | AdapterFlavor::OpenCode => None,
            AdapterFlavor::Codex { .. } => codex_auth_failure(screen),
        }
    }

    fn launch(&self, request: &AgentLaunchRequest) -> Result<AgentLaunchPlan, String> {
        let mut env = request.environment.clone();
        let (mut command, planned) = self.command(request)?;
        // The connector takes only a name its harness would.
        let project_named = planned.contains_key(CLAUDE_PROJECT_DIR_NAME_ENV);
        let claude = matches!(&self.flavor, AdapterFlavor::ClaudeCode { .. });
        if claude {
            env.retain(|(name, _)| name != "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION");
            env.push(("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION".to_string(), "false".to_string()));
            // #4795: the "How is Claude doing this session?" survey redraws the frame under the
            // composer, so the guarded send's composer selector stops matching until a person
            // answers it. Documented off switch: https://code.claude.com/docs/en/env-vars
            env.retain(|(name, _)| name != CLAUDE_DISABLE_FEEDBACK_SURVEY_ENV);
            env.push((CLAUDE_DISABLE_FEEDBACK_SURVEY_ENV.to_string(), "1".to_string()));
            // #5914: Cleat finds the composer by the terminal's cursor. Claude Code hides it and
            // draws a block instead unless this is set or its remote settings, which a launch may
            // not reach, say otherwise. Documented: https://code.claude.com/docs/en/env-vars
            env.retain(|(name, _)| name != CLAUDE_NATIVE_CURSOR_ENV);
            env.push((CLAUDE_NATIVE_CURSOR_ENV.to_string(), "1".to_string()));
            // The default transcript directory encodes the cwd, which differs between
            // vessels; the crew id is the same wherever the crew's transcript is restored. A
            // new thread is written under its launch's crew id, or where the crew's memory is; a
            // resumed one is read where the launch that started it wrote it: the directory the
            // launch found it in, else the one that launch's id names (see `resumed_project_dir`).
            env.retain(|(name, _)| name != CLAUDE_PROJECT_DIR_NAME_ENV);
            let crew_id = env.iter().find(|(name, _)| name == "FLOTILLA_CREW_ID").map(|(_, id)| id.clone());
            if let (false, None, Some(crew_id)) = (project_named, &request.resume, crew_id) {
                env.push((CLAUDE_PROJECT_DIR_NAME_ENV.to_string(), claude_project_dir_name(&crew_id)));
            }
        }
        env.retain(|(name, _)| !planned.contains_key(name));
        env.extend(planned);
        if claude {
            // #3907: the harness home is always the requester's bound home, and
            // the plan's token file is its only token source.
            let (home, token_file) = bound_claude_home(&env).map(|(home, token)| (home.to_owned(), token.to_owned()))?;
            // Other token sources would compete with the plan's own (#3882 "Unknown precedence
            // stays unknown"), so a bound launch clears the family's declared secrets.
            env.retain(|(name, _)| !CLAUDE_CODE_ACCOUNT_STATE.secrets.contains(&name.as_str()));
            command = crate::account_access::claude_with_token(&token_file, &command);
            if let (Some(resumed), false) = (&request.resume, project_named) {
                command = format!("{}\n{command}", resumed_project_dir(&home, resumed));
            }
        }
        Ok(AgentLaunchPlan { command, env, stance: TRUSTED_IMPLICIT_STANCE.into() })
    }
}

impl CliAgentAdapter {
    async fn prepare_impl(
        &self,
        cwd: &ExecutionEnvironmentPath,
        brief: &TerminalBrief,
        environment: &TerminalEnvVars,
        vcs: Option<&dyn flotilla_vcs::vcs::Vcs>,
        prepared: Prepared,
    ) -> Result<(), String> {
        // Install the exclusion before writing any runtime files or launching an agent.
        if let Some(vcs) = vcs {
            let runtime_paths =
                std::iter::once(brief.path.as_str()).chain(self.flavor.managed_files(prepared).iter().copied()).collect::<Vec<_>>();
            ensure_flotilla_git_exclude(&*self.runner, vcs, cwd.as_path(), &runtime_paths).await?;
        }
        match &self.flavor {
            AdapterFlavor::ClaudeCode { state_config, state_lock, managed_mcp } => {
                let contained = session_is_contained(environment);
                let config_dir = PathBuf::from(bound_claude_home(environment)?.0);
                let mut managed = false;
                for path in CLAUDE_MANAGED_MCP_PATHS {
                    managed |= self.runner.path_exists(Path::new(path)).await?;
                }
                managed_mcp.store(managed, Ordering::Relaxed);
                let config_dir_string = config_dir.display().to_string();
                self.runner.run("mkdir", &["-p", &config_dir_string], Path::new("/"), &ChannelLabel::Default).await?;
                let invocation_state = Some(ClaudeStateConfig { path: config_dir.join(".claude.json"), lock: Arc::clone(state_lock) });
                // A contained session never falls back to the discovered
                // (host user's) state file: it is seeded only in its own home.
                let host_state = state_config.as_ref().filter(|_| !contained);
                if let Some(state_config) = invocation_state.as_ref().or(host_state) {
                    seed_claude_headless_state(&*self.runner, cwd.as_path(), state_config).await?;
                }
                let (path, mut settings) = match prepared {
                    Prepared::Terminal => {
                        // The runtime supplies a hook URL and token only to host-direct sessions
                        // while flotillad has a loopback listener; vessel sessions keep commands.
                        let transport = crate::ClaudeCodeHookTransport::from_environment(environment);
                        let mut settings = crate::claude_code_hook_settings_over(transport);
                        settings["skipDangerousModePermissionPrompt"] = serde_json::Value::Bool(true);
                        settings["promptSuggestionEnabled"] = serde_json::Value::Bool(false);
                        (CLAUDE_MANAGED_SETTINGS_PATH, settings)
                    }
                    Prepared::Feeder => (CLAUDE_FEEDER_SETTINGS_PATH, serde_json::json!({})),
                };
                settings["cleanupPeriodDays"] = CLAUDE_TRANSCRIPT_RETENTION_DAYS.into();
                if contained {
                    settings["attribution"] = serde_json::json!({ "commit": "", "pr": "", "sessionUrl": false });
                    settings["includeCoAuthoredBy"] = serde_json::Value::Bool(false);
                }
                let settings =
                    serde_json::to_string_pretty(&settings).map_err(|error| format!("render Claude Code settings overlay: {error}"))?;
                self.runner.write_file(&cwd.as_path().join(path), &settings).await?;
            }
            AdapterFlavor::Codex { trust_config, trust_lock } => {
                let invocation_config = environment
                    .iter()
                    .find(|(name, _)| name == "CODEX_HOME")
                    .map(|(_, home)| CodexTrustConfig { path: PathBuf::from(home).join("config.toml"), lock: Arc::clone(trust_lock) });
                let config = invocation_config
                    .as_ref()
                    .or(trust_config.as_ref())
                    .ok_or_else(|| "cannot determine Codex config path because neither CODEX_HOME nor HOME was detected".to_string())?;
                seed_codex_workspace_trust(&*self.runner, cwd.as_path(), config, session_is_contained(environment)).await?;
            }
            AdapterFlavor::OpenCode => {}
        }
        self.runner.write_file(&cwd.as_path().join(&brief.path), &brief.content).await?;
        Ok(())
    }
}

fn codex_working_line(line: &str) -> bool {
    line.trim_start().trim_start_matches('•').trim_start().starts_with("Working (") && line.contains("esc to interrupt")
}

// Codex [`CODEX_VERIFIED`] tui/src/bottom_pane/chat_composer/passive_hints.rs: while a
// reply streams with the status indicator hidden, the footer's bottom row names the
// interrupt key where the shortcuts hint was.
fn codex_streaming_hint(screen: &str) -> bool {
    screen
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(|line| line.strip_prefix("tab to queue message · ").unwrap_or(line))
        .is_some_and(|line| line.starts_with("esc to interrupt") || line.starts_with("esc twice to interrupt"))
}

// Codex [`CODEX_VERIFIED`]: codex-rs/tui/src/chatwidget.rs, PLACEHOLDER and
// SIDE_PLACEHOLDER (selected by chatwidget/side.rs). The cleat capture path
// supplies plain text, not cells or the dim attribute used for placeholders.
const CODEX_COMPOSER_PLACEHOLDERS: &[&str] = &["Ask Codex to do anything", "Ask a follow-up question"];

fn codex_composer_visible(screen: &str) -> bool {
    let lines = screen.lines().map(str::trim).collect::<Vec<_>>();
    if lines.iter().any(|line| line.starts_with("Select ") || line.starts_with("Choose ")) {
        return false;
    }
    // Submitted prompts remain visible above the composer. An attach can
    // resize the VT and expose more of that history; inspect the last row.
    let mut rows = lines.iter().enumerate().rev().filter_map(|(index, line)| line.strip_prefix('›').map(|text| (index, text.trim())));
    let Some((index, text)) = rows.next() else { return false };
    if text.starts_with(|character: char| character.is_ascii_digit()) {
        return false;
    }
    let trailing = &lines[index + 1..];
    // The model footer (`model · /path …` or `model · ~/path …`) delimits the
    // composer. Rows below it are chrome: wrapped status items, the
    // `? for shortcuts` hint, and right-aligned warnings. Only rows between the
    // composer row and the footer can hold wrapped or multiline draft text.
    let footer = trailing
        .iter()
        .rposition(|line| !line.is_empty() && !codex_footer_chrome(line))
        .filter(|&index| trailing[index].contains(" · /") || trailing[index].contains(" · ~"));
    if trailing[..footer.unwrap_or(trailing.len())].iter().any(|line| !line.is_empty() && !codex_background_terminal_footer(line)) {
        return false;
    }
    // A footer identifies a live blank composer, but never makes draft text
    // idle. Exact known placeholders also work on captures cropped above it.
    let idle = (text.is_empty() && footer.is_some()) || CODEX_COMPOSER_PLACEHOLDERS.contains(&text);
    if !idle && !text.is_empty() {
        tracing::debug!(codex_verified = CODEX_VERIFIED, "unrecognised Codex composer text; delivery remains blocked");
    }
    idle
}

/// Names why an `Unobservable` Codex screen cannot take a turn (#3460). A
/// scrolled-back transcript ("↓ Back to bottom") comes first: its composer
/// may not be the last prompt row. Otherwise the live composer's draft text,
/// except a selection row, is named with whether it looks like a stray
/// terminal reply.
///
/// Precondition: the caller has already classified `screen` as
/// `Unobservable`. The "Back to bottom" and last-`›`-row checks would match
/// transcript text on screens the attention classifier reads otherwise.
fn codex_obstruction(screen: &str) -> Option<flotilla_resources::ScreenObstruction> {
    let lines = screen.lines().map(str::trim).collect::<Vec<_>>();
    if lines.iter().any(|line| line.contains("Back to bottom")) {
        return Some(flotilla_resources::ScreenObstruction::ScrolledBack);
    }
    if lines.iter().any(|line| line.starts_with("Select ") || line.starts_with("Choose ")) {
        return None;
    }
    let text = lines.iter().rev().find_map(|line| line.strip_prefix('›')).map(str::trim)?;
    // A selection row is a digit run then ". " (`› 1. Yes`), not a draft that starts with a number.
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if text.is_empty() || (digits > 0 && text[digits..].starts_with(". ")) || CODEX_COMPOSER_PLACEHOLDERS.contains(&text) {
        return None;
    }
    Some(flotilla_resources::ScreenObstruction::ComposerText {
        reply: flotilla_resources::looks_like_terminal_reply(text).then(|| text.to_string()),
        chars: text.chars().count(),
    })
}

fn codex_footer_chrome(line: &str) -> bool {
    // Codex [`CODEX_VERIFIED`] rows beneath the model footer: the shortcuts hint
    // (bottom_pane/chat_composer/passive_hints.rs), which may
    // share its row with a right-aligned warning, and wrapped warning rows.
    // #2927 captured scrollback footer: keep the complete hint so a draft
    // beginning with "New activity" cannot be mistaken for footer chrome.
    line.starts_with("? for shortcuts") || line.starts_with('⚠') || line == "New activity · enter/esc latest · ? shortcuts"
}

fn codex_background_terminal_footer(line: &str) -> bool {
    // Codex [`CODEX_VERIFIED`]: bottom_pane/unified_exec_footer.rs. Background sessions
    // render above the model footer and do not make the foreground turn busy.
    let Some((count, status)) = line.split_once(' ') else { return false };
    !count.is_empty()
        && count.chars().all(|character| character.is_ascii_digit())
        && (status.starts_with("background terminal running · /ps") || status.starts_with("background terminals running · /ps"))
}

// Codex [`CODEX_VERIFIED`] tui/src/startup_hooks_review.rs and
// tui/src/bottom_pane/hooks_browser_view.rs. Match visible headings with
// interactive footer chrome so quoted hook output does not become a prompt.
fn codex_hook_review(screen: &str) -> bool {
    let lines = screen.lines().map(str::trim).collect::<Vec<_>>();
    (lines.contains(&"Hooks need review") && screen.contains("Review hooks") && screen.contains("Trust all and continue"))
        || (lines.iter().any(|line| *line == "Hooks" || line.ends_with(" hooks"))
            && lines.iter().any(|line| line.contains("enter review · esc close") || line.ends_with("esc back")))
}

// Codex [`CODEX_VERIFIED`]: tui/src/onboarding/trust_directory.rs and the
// approval titles in tui/src/bottom_pane/approval_overlay.rs.
fn codex_screen_needs_input(screen: &str) -> bool {
    let approval_prompt = [
        "Trust this folder? Codex can read",
        "Would you like to send input to ",
        "Would you like to run the following command?",
        "Do you want to approve network access to ",
        "Would you like to grant these permissions?",
        "Would you like to make the following edits?",
        "Codex cannot display this form from ",
    ]
    .iter()
    .any(|prompt| screen.contains(prompt));
    let user_question = screen.contains("Question ") && (screen.contains(" to submit answer") || screen.contains(" to submit all"));
    codex_hook_review(screen) || approval_prompt || user_question
}

fn codex_auth_failure(screen: &str) -> Option<&'static str> {
    match screen.trim() {
        "codex_apps: HTTP 401 TOKEN_EXPIRED"
        | "codex_apps failed: HTTP 401 token_expired\nYour access token could not be refreshed. Please log out and sign in again." => {
            Some("token_expired")
        }
        "Your access token could not be refreshed. Please log out and sign in again." => Some("access token could not be refreshed"),
        _ => None,
    }
}

async fn seed_codex_workspace_trust(
    runner: &dyn CommandRunner,
    cwd: &Path,
    config: &CodexTrustConfig,
    contained: bool,
) -> Result<(), String> {
    let _guard = config.lock.lock().await;
    let output = runner
        .run_output("pwd", &["-P"], cwd, &ChannelLabel::Default)
        .await
        .map_err(|error| format!("resolve canonical Codex workspace {}: {error}", cwd.display()))?;
    if !output.success() {
        return Err(format!("resolve canonical Codex workspace {}: {}", cwd.display(), output.stderr.trim()));
    }
    let canonical_cwd = output.stdout.trim();
    if canonical_cwd.is_empty() {
        return Err(format!("resolve canonical Codex workspace {}: `pwd -P` returned an empty path", cwd.display()));
    }
    let source = runner.ensure_file(&config.path, "").await?;
    let mut document = source.parse::<DocumentMut>().map_err(|error| format!("parse Codex config {}: {error}", config.path.display()))?;
    if contained {
        // Invocation overrides are the single owner of crew hooks. Remove the
        // older home definitions so Codex does not discover
        // and execute both layers (#3823). Preserve unrelated user hooks.
        // Empty groups intentionally retain matcher indices for user trust;
        // features.hooks stays enabled for hooks owned by other integrations.
        crate::update_codex_hooks(&mut document, false, &config.path)?;
    }
    let projects = document
        .as_table_mut()
        .entry("projects")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("Codex config {} has a non-table `projects` value", config.path.display()))?;
    let project = projects
        .entry(canonical_cwd)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("Codex config {} has a non-table project entry for {canonical_cwd}", config.path.display()))?;
    project["trust_level"] = value("trusted");
    let updated = document.to_string();
    if updated == source {
        return Ok(());
    }
    runner.write_file(&config.path, &updated).await
}

async fn seed_claude_headless_state(runner: &dyn CommandRunner, cwd: &Path, config: &ClaudeStateConfig) -> Result<(), String> {
    let _guard = config.lock.lock().await;
    let output = runner
        .run_output("pwd", &["-P"], cwd, &ChannelLabel::Default)
        .await
        .map_err(|error| format!("resolve canonical Claude workspace {}: {error}", cwd.display()))?;
    if !output.success() {
        return Err(format!("resolve canonical Claude workspace {}: {}", cwd.display(), output.stderr.trim()));
    }
    let canonical_cwd = output.stdout.trim();
    if canonical_cwd.is_empty() {
        return Err(format!("resolve canonical Claude workspace {}: `pwd -P` returned an empty path", cwd.display()));
    }

    let source = runner.ensure_file(&config.path, "{}").await?;
    let mut state = serde_json::from_str::<serde_json::Value>(&source)
        .map_err(|error| format!("parse Claude state {}: {error}", config.path.display()))?;
    let root = state.as_object_mut().ok_or_else(|| format!("Claude state {} is not a JSON object", config.path.display()))?;
    root.insert("hasCompletedOnboarding".to_string(), serde_json::Value::Bool(true));
    let projects = root
        .entry("projects")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("Claude state {} has a non-object `projects` value", config.path.display()))?;
    let project = projects
        .entry(canonical_cwd)
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("Claude state {} has a non-object project entry for {canonical_cwd}", config.path.display()))?;
    project.insert("hasTrustDialogAccepted".to_string(), serde_json::Value::Bool(true));
    let rendered = serde_json::to_string_pretty(&state).map_err(|error| format!("render Claude state: {error}"))?;
    runner.write_file(&config.path, &rendered).await
}

/// Exclude `.flotilla/` and prove that every runtime file the adapter writes is
/// ignored. The proof checks those files, not the directory: a repository may
/// track its own `.flotilla/` declarations (Git never reports a directory that
/// holds tracked files as ignored), while the runtime files must stay untracked.
async fn ensure_flotilla_git_exclude(
    runner: &dyn CommandRunner,
    vcs: &dyn flotilla_vcs::vcs::Vcs,
    cwd: &Path,
    runtime_paths: &[&str],
) -> Result<(), String> {
    // A plain directory (a multi-repository workspace root) has nothing that
    // can be committed; each repository the brief is copied into is prepared
    // separately and proves its own exclusion.
    if !vcs.inside_work_tree().await? {
        return Ok(());
    }
    let exclude_path = vcs
        .exclude_file_path()
        .await?
        .ok_or_else(|| "cannot guarantee .flotilla/ runtime-file exclusion: checkout has no exclude path".to_string())?;

    let script = format!(
        "set -eu; exclude={}; mkdir -p \"$(dirname \"$exclude\")\"; touch \"$exclude\"; [ \"$(tail -n 1 \"$exclude\")\" = '.flotilla/' ] || {{ [ -z \"$(tail -c 1 \"$exclude\")\" ] || printf '\\n' >> \"$exclude\"; printf '%s\\n' '.flotilla/' >> \"$exclude\"; }}",
        flotilla_protocol::arg::shell_quote(&exclude_path.to_string_lossy()),
    );
    runner
        .run("sh", &["-c", &script], cwd, &ChannelLabel::Default)
        .await
        .map_err(|error| format!("cannot install .flotilla/ runtime-file exclusion: {error}"))?;
    for runtime_path in runtime_paths {
        if !vcs.path_is_ignored(Path::new(runtime_path)).await? {
            return Err(format!(
                "cannot guarantee .flotilla/ runtime-file exclusion: checkout ignore rules override it for {runtime_path}"
            ));
        }
    }
    Ok(())
}

/// Removes everything the adapter wrote into the working directory, then prunes
/// the `.flotilla` scaffolding it left behind. Directories are pruned deepest
/// first so an outer directory becomes empty in time to be removed.
async fn remove_agent_files(runner: &dyn CommandRunner, cwd: &Path, brief: &TerminalBrief, managed_files: &[&str]) -> Result<(), String> {
    let paths =
        std::iter::once(brief.path.as_str()).chain(managed_files.iter().copied()).map(|relative| cwd.join(relative)).collect::<Vec<_>>();

    for path in &paths {
        let path_str = path.to_str().ok_or_else(|| format!("agent file path is not valid UTF-8: {}", path.display()))?;
        runner.run("rm", &["-f", path_str], Path::new("/"), &ChannelLabel::Default).await?;
    }

    let mut directories = paths
        .iter()
        // Strictly below cwd: an absolute or escaping relative path must never
        // walk the prune up into directories the adapter did not create.
        .flat_map(|path| path.ancestors().skip(1).take_while(|ancestor| *ancestor != cwd && ancestor.starts_with(cwd)))
        .collect::<Vec<_>>();
    directories.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
    directories.dedup();
    for directory in directories {
        let Some(directory) = directory.to_str() else {
            continue;
        };
        let _ = runner.run("rmdir", &[directory], Path::new("/"), &ChannelLabel::Default).await;
    }
    Ok(())
}

/// Contributes an adapter beyond the built-in harnesses when an environment's
/// discovery bag selects it. The composition root installs these; discovery
/// probes them in every environment beside the built-in detection.
pub trait AgentAdapterFactory: Send + Sync {
    fn probe(&self, env: &EnvironmentBag, runner: Arc<dyn CommandRunner>) -> Option<Arc<dyn AgentAdapter>>;

    /// The variables the contributed harness keeps its account state in.
    fn account_state(&self) -> Option<AccountState> {
        None
    }

    /// The contributed harness, which fulfilment probes look for in each realisation.
    fn harness(&self) -> Option<Harness> {
        None
    }
}

/// A harness's registration: its adapter id, the executable it runs and what it declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Harness {
    pub adapter: &'static str,
    pub binary: &'static str,
    /// The account access its crews need, in its provider family's vocabulary (#3907), resolved
    /// through grants into a per-requester binding; none for a harness that declares none.
    pub account_access: Option<&'static str>,
}

/// The harnesses whose binary discovery looks for by default.
pub const PROBED_HARNESSES: [Harness; 3] = [
    Harness { adapter: "claude-code", binary: "claude", account_access: Some(crate::account_access::CLAUDE_SUBSCRIPTION) },
    Harness { adapter: "codex", binary: "codex", account_access: Some(crate::account_access::CODEX_LOGIN) },
    Harness { adapter: OPENCODE_ADAPTER_ID, binary: "opencode", account_access: Some(crate::account_access::OPENCODE_GO) },
];

/// Whether `binary` is a built-in harness's executable, so a probe of the harnesses looks for it.
pub fn is_harness_binary(binary: &str) -> bool {
    PROBED_HARNESSES.into_iter().any(|harness| harness.binary == binary)
}

/// The built-in harnesses, each running its [`harness_binary`], and the canary's where
/// `env` enables it, as discovery does.
pub fn built_in_harnesses(env: &dyn flotilla_provider_runtime::EnvVars) -> impl Iterator<Item = Harness> {
    let canary = (env.get(FLEET_CANARY_ENV).as_deref() == Some("1")).then_some(fleet_canary::HARNESS);
    PROBED_HARNESSES.into_iter().chain(canary)
}

/// Enables the credential-free canary adapter.
const FLEET_CANARY_ENV: &str = "FLOTILLA_FLEET_CANARY";

/// The variable a vessel's environment must set for its discovery to offer `adapter`,
/// where discovery offers it only on request.
pub fn adapter_enabling_env(adapter: &str) -> Option<(&'static str, &'static str)> {
    (adapter == fleet_canary::HARNESS.adapter).then_some((FLEET_CANARY_ENV, "1"))
}

/// Claude Code's login and configuration home, and the variables that
/// authenticate it directly.
pub const CLAUDE_CODE_ACCOUNT_STATE: AccountState = AccountState::new("claude-code")
    .homes(&["CLAUDE_CONFIG_DIR"])
    .secrets(&["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN"])
    .observation_defaults(&[("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")]);

/// Codex's login and configuration home, and the variables that authenticate
/// it directly.
pub const CODEX_ACCOUNT_STATE: AccountState =
    AccountState::new("codex").homes(&["CODEX_HOME"]).secrets(&["OPENAI_API_KEY", "CODEX_API_KEY"]);

/// OpenCode's settings home, and the variable that authenticates it directly.
pub const OPENCODE_ACCOUNT_STATE: AccountState =
    AccountState::new(OPENCODE_ADAPTER_ID).homes(&[crate::account_access::OPENCODE_CONFIG_DIR_ENV]).secrets(&["OPENCODE_API_KEY"]);

#[derive(Clone, Default)]
pub struct AgentAdapterRegistry {
    adapters: BTreeMap<String, Arc<dyn AgentAdapter>>,
}

impl AgentAdapterRegistry {
    /// The account state of the harnesses built-in detection can register.
    pub fn built_in_account_state() -> &'static [AccountState] {
        &[CLAUDE_CODE_ACCOUNT_STATE, CODEX_ACCOUNT_STATE, OPENCODE_ACCOUNT_STATE]
    }

    /// Take each adapter of `found` this registry does not hold.
    pub fn add_missing(&mut self, found: Self) {
        for (id, adapter) in found.adapters {
            self.adapters.entry(id).or_insert(adapter);
        }
    }

    /// Built-in detection plus every installed factory that accepts the bag.
    /// An installed adapter never replaces a built-in with the same id.
    pub fn discover_with(env: &EnvironmentBag, runner: Arc<dyn CommandRunner>, factories: &[Arc<dyn AgentAdapterFactory>]) -> Self {
        let mut registry = Self::discover(env, Arc::clone(&runner));
        for factory in factories {
            if let Some(adapter) = factory.probe(env, Arc::clone(&runner)) {
                registry.adapters.entry(adapter.id().to_string()).or_insert(adapter);
            }
        }
        registry
    }

    /// The built-in adapter for a harness delivered at `binary` (#3909), with the
    /// variables that point it at its home: the adapter discovery builds when it finds
    /// `binary` on `PATH`, whatever the place itself has installed.
    pub fn delivered(
        adapter: &str,
        binary: &Path,
        home: &[(String, String)],
        runner: Arc<dyn CommandRunner>,
    ) -> Option<Arc<dyn AgentAdapter>> {
        let name = harness_binary(adapter)?;
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary(name, binary))
            .extend(home.iter().map(|(key, value)| EnvironmentAssertion::env_var(key, value)));
        Self::discover(&env, runner).get(adapter).cloned()
    }

    pub fn discover(env: &EnvironmentBag, runner: Arc<dyn CommandRunner>) -> Self {
        let mut registry = Self::default();
        if env.find_env_var(FLEET_CANARY_ENV) == Some("1") {
            registry.insert(Arc::new(fleet_canary::FleetCanaryAdapter));
        }
        if let Some(binary) = harness_binary("claude-code").and_then(|name| env.find_binary(name)) {
            let state_path = env.find_env_var("CLAUDE_CONFIG_DIR").map(|config_dir| PathBuf::from(config_dir).join(".claude.json"));
            let state_lock = Arc::new(Mutex::new(()));
            registry.insert(Arc::new(CliAgentAdapter {
                binary: binary.as_path().display().to_string(),
                runner: Arc::clone(&runner),
                flavor: AdapterFlavor::ClaudeCode {
                    state_config: state_path.map(|path| ClaudeStateConfig { path, lock: Arc::clone(&state_lock) }),
                    state_lock,
                    managed_mcp: Arc::default(),
                },
            }));
        }
        if let Some(binary) = harness_binary("codex").and_then(|name| env.find_binary(name)) {
            let config_path = env
                .find_env_var("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| env.find_env_var("HOME").map(|home| PathBuf::from(home).join(".codex")))
                .map(|home| home.join("config.toml"));
            let trust_lock = Arc::new(Mutex::new(()));
            registry.insert(Arc::new(CliAgentAdapter {
                binary: binary.as_path().display().to_string(),
                runner: Arc::clone(&runner),
                flavor: AdapterFlavor::Codex {
                    trust_config: config_path.map(|path| CodexTrustConfig { path, lock: Arc::clone(&trust_lock) }),
                    trust_lock,
                },
            }));
        }
        if let Some(binary) = harness_binary(OPENCODE_ADAPTER_ID).and_then(|name| env.find_binary(name)) {
            let binary = binary.as_path().display().to_string();
            registry.insert(Arc::new(CliAgentAdapter { binary, runner, flavor: AdapterFlavor::OpenCode }));
        }
        registry
    }

    pub fn insert(&mut self, adapter: Arc<dyn AgentAdapter>) {
        self.adapters.insert(adapter.id().to_string(), adapter);
    }

    pub fn get(&self, id: &str) -> Option<&Arc<dyn AgentAdapter>> {
        self.adapters.get(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.adapters.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        process::Command as ProcessCommand,
        sync::Arc,
    };

    use flotilla_protocol::{IssueRef, IssueSource, IssueState};
    use flotilla_resources::{
        convoy_records::ConvoyRecord, single_agent_workflow_spec, AdmissionDocument, ClaimExit, ConvoyIssue, ConvoyRepositorySpec,
        ConvoySpec, CrewSource, ExitDeclaration, IssueSnapshot, RepositoryKey, TerminalAttentionState, TerminalCrewContext,
        WorkflowSnapshot,
    };
    use toml_edit::DocumentMut;

    use crate::adapter::append_convoy_work_context;
    use crate::adapter::build_convoy_crew_brief_with_options;
    use crate::adapter::build_crew_brief;
    use crate::adapter::build_crew_brief_with_options;
    use crate::adapter::is_delivered_brief;
    use crate::adapter::AgentAdapterRegistry;
    use crate::adapter::AgentLaunchRequest;
    use crate::adapter::AgentRequirement;
    use crate::adapter::BriefShape;
    use crate::adapter::CrewAssignment;
    use crate::adapter::CrewBriefMember;
    use crate::adapter::CrewBriefRenderOptions;
    use crate::adapter::CrewBriefTemplateOverride;
    use crate::adapter::CrewBriefTemplateResolver;
    use crate::adapter::CAPABILITIES_HEADING;
    use crate::adapter::CLAUDE_MANAGED_SETTINGS_PATH;
    use crate::testing::TestConfig;
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_discovery_api::Factory;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::ProcessCommandRunner;
    use flotilla_replay_testkit::testing::MockRunner;
    use flotilla_vcs::factory::GitVcsFactory;

    const SETTLEMENT_YIELD: &str = "If checks are still pending when you reach settlement, report the PR state and yield at the turn boundary; flotilla wakes you when checks settle, and you then take the clean final snapshot.";

    fn discovered_registry() -> AgentAdapterRegistry {
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("HOME", "/home/test"))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        AgentAdapterRegistry::discover(
            &env,
            Arc::new(MockRunner::new(vec![Ok("/workspace\n".into()), Ok(".git/info/exclude\n".into()), Ok(String::new())])),
        )
    }

    /// The session variables a Claude binding's delivery sets for a requester home.
    fn bound_claude(home: &str) -> Vec<(String, String)> {
        vec![
            ("CLAUDE_CONFIG_DIR".to_string(), home.to_string()),
            (crate::account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV.to_string(), format!("{home}/.flotilla-oauth-token")),
        ]
    }

    #[test]
    fn harness_bound_credential_adapter_ids_name_registered_adapters() {
        let registry = discovered_registry();
        for consumer in [
            flotilla_resources::CredentialConsumer::Claude,
            flotilla_resources::CredentialConsumer::ClaudeOauth { account_email: "ops@example.com".into() },
            flotilla_resources::CredentialConsumer::Codex,
        ] {
            let id = consumer.harness_adapter().expect("harness-bound consumer");
            assert!(registry.get(id).is_some(), "`{id}` is not a registered agent adapter");
        }
    }

    #[hegel::test]
    fn codex_launch_contract_classifies_only_usage_exits(tc: hegel::TestCase) {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex");
        assert_eq!(super::minimum_harness_version(codex.id()), Some("0.160.0"));
        let code = tc.draw(hegel::generators::integers::<i32>().min_value(0).max_value(255));
        let screen = if tc.draw(hegel::generators::booleans()) { "error: unexpected argument '--no-daemon' found" } else { "" };
        let failure = codex.classify_exit_failure(code, screen);
        assert_eq!(failure.is_some(), code == 2 && !screen.is_empty());
        if let Some(message) = failure {
            assert!(message.contains("exit 2"));
            assert!(screen.is_empty() || message.contains(screen));
        }
        assert!(registry.get("claude-code").expect("claude").classify_exit_failure(code, screen).is_none());
    }

    // Existing observed standalone authentication diagnostics are conclusive
    // only on nonzero exit. User/quoted/stale/ambiguous output stays resumable.
    #[hegel::test]
    fn launch_refusals_require_standalone_observed_diagnostics(tc: hegel::TestCase) {
        let registry = discovered_registry();
        let adapter_index = tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(2));
        let (id, diagnostic) = [
            ("claude-code", "Not logged in · Please run /login"),
            ("claude-code", crate::account_access::CLAUDE_LOGIN_MISSING),
            ("codex", "Your access token could not be refreshed. Please log out and sign in again."),
        ][adapter_index];
        let adapter = registry.get(id).expect("adapter");
        // Generate all relevant provenance shapes, including empty, quoted,
        // fenced, composer, earlier screen content, and a later live prompt.
        let shape = tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(6));
        let screen = match shape {
            0 => diagnostic.into(),
            1 => format!("> {diagnostic}"),
            2 => format!("```\n{diagnostic}\n```"),
            3 => format!("› {diagnostic}"),
            4 => format!("User asked about this error\n{diagnostic}"),
            5 => format!("{diagnostic}\n❯ Ready"),
            _ => String::new(),
        };
        let code = tc.draw(hegel::generators::integers::<i32>().min_value(0).max_value(1));
        let result = adapter.classify_exit_failure(code, &screen);
        assert_eq!(result.is_some(), shape == 0 && code != 0);
        if let Some(message) = result {
            assert!(message.len() < 160);
            assert!(!message.contains("fake-secret"));
        }
        assert!(adapter.classify_exit_failure(1, "Login expired for fake-secret · Please run /login").is_none());
        assert!(adapter.classify_exit_failure(1, "error: unknown model fake-secret").is_none());
        assert!(adapter.classify_exit_failure(130, diagnostic).is_none(), "an interrupted process plus stale auth text is ambiguous");
    }

    #[test]
    fn default_single_agent_brief_requires_pr_delivery_before_completion() {
        let workflow = single_agent_workflow_spec();
        let [vessel] = workflow.vessels.as_slice() else {
            panic!("default workflow should have one vessel");
        };
        let [coder] = vessel.crew.as_slice() else {
            panic!("default vessel should have one crew member");
        };
        let CrewSource::Agent { prompt, .. } = &coder.source else {
            panic!("default coder should be an agent");
        };
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "fix-delivery".to_string(),
                vessel_ref: "vessel-fix-delivery-work".to_string(),
            },
            "work",
            "coder",
            prompt.as_deref().map_or(CrewAssignment::Unassigned, CrewAssignment::Prompt),
            &[CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &CrewBriefRenderOptions { has_credential_scope: true, ..CrewBriefRenderOptions::default() },
        )
        .expect("render scoped coder brief");

        assert!(brief.content.contains("The pull-request destination is the repository URL and target ref named in `## Work context`"));
        assert!(brief.content.contains("the issue source may be a different forge"));
        assert!(brief.content.contains("Inspect the existing remotes and push to the one whose URL matches that destination"));
        assert!(brief.content.contains("never add or repoint a remote"));
        assert!(brief.content.contains("already tracks the same branch on `origin`; push it with plain `git push`"));
        assert!(brief.content.contains("For a Forgejo destination, use the injected `FORGEJO_SERVER_URL`"));
        assert!(brief.content.contains("Do not use `gh`, a GitHub-only shepherding helper, or ambient human credentials"));
        assert!(brief.content.contains("only when it explicitly supports the destination forge"));
        assert!(brief.content.contains("Do not merge it"));
        assert!(brief.content.contains("Clone scratch repositories outside the vessel checkout"));
        assert!(brief.content.contains("park the verified commit"));
        assert!(brief.content.contains("redispatched under the owning project"));
    }

    fn brief_for(assignment: CrewAssignment<'_>) -> String {
        build_crew_brief(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "fix-delivery".to_string(),
                vessel_ref: "vessel-fix-delivery-work".to_string(),
            },
            "work",
            "coder",
            assignment,
            &[CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
        )
        .content
    }

    // Behaviour (gap 1): a brief lists the convoy's other vessels' crew with their vessel, and
    // offers a handoff by role to each one a bare role reaches: its own vessel's agents, and
    // another vessel's agent whose role no other member holds.
    #[test]
    fn a_brief_shows_other_vessels_crew_and_the_handoffs_their_roles_reach() {
        let member = |role: &str, vessel: Option<&str>| CrewBriefMember {
            role: role.into(),
            state: "latent".into(),
            is_agent: true,
            vessel: vessel.map(str::to_owned),
        };
        let content = build_crew_brief(
            &TerminalCrewContext { namespace: "flotilla".into(), convoy: "fix-delivery".into(), vessel_ref: "fix-delivery-work#1".into() },
            "work",
            "coder",
            CrewAssignment::Prompt("Fix it."),
            &[
                member("coder", None),
                member("aide", None),
                member("reviewer", Some("review")),
                member("aide", Some("review")),
                member("auditor", Some("audit")),
                member("auditor", Some("review")),
            ],
        )
        .content;
        assert!(content.contains("- `reviewer` (vessel `review`): latent\n"), "{content}");
        assert!(content.contains("- `aide`: latent\n"));
        let handoffs = content.lines().filter(|line| line.starts_with("Hand off to ")).collect::<Vec<_>>();
        assert_eq!(
            handoffs,
            [
                "Hand off to aide with `flotilla crew aide handoff --message '...'`.",
                "Hand off to reviewer with `flotilla crew reviewer handoff --message '...'`.",
            ],
            "the own vessel's aide answers to `aide`; two vessels hold `auditor`"
        );
    }

    #[test]
    fn default_brief_template_includes_decision_ledger_contract() {
        let content = build_crew_brief(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "fix-delivery".to_string(),
                vessel_ref: "vessel-fix-delivery-work".to_string(),
            },
            "work",
            "coder",
            CrewAssignment::Prompt("Fix the flux capacitor."),
            &[
                CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None },
                CrewBriefMember { role: "reviewer".to_string(), state: "latent".to_string(), is_agent: true, vessel: None },
                CrewBriefMember { role: "watcher".to_string(), state: "active".to_string(), is_agent: false, vessel: None },
            ],
        )
        .content;

        // The snapshot pins the brief's wording byte for byte: the canonical decision-ledger guidance
        // (carried without a project checkout), the settlement order and the PR rules.
        // Glue: the renderer demotes the document title, so the docs file must still open with it.
        assert!(include_str!("../../../docs/agents/decision-ledger.md").starts_with("# Decision ledger\n"));
        assert_eq!(content.matches("**Brief silence:**").count(), 1);
        // Settlement admits the ledger only after a clean final shepherd snapshot.
        // Select the brief section before the canonical fenced example, which repeats its heading.
        let settlement = content.split_once("\n## Decision ledger\n").expect("ledger section").1;
        let clean = settlement.find("Only after the final shepherd snapshot is clean").expect("clean snapshot gate");
        let put = settlement.find("flotilla artifact put --kind decision-ledger <path>").expect("artifact put");
        let complete = settlement.find("Your part ends when every promise is kept or retracted").expect("promise settlement");
        assert!(clean < put && put < complete);
        assert_eq!(content.matches("follows the settlement order in `## Decision ledger`").count(), 1);
        insta::assert_snapshot!("dispatched_crew_brief", content);
    }

    // #1986: the governor brief identifies its island through a live resource reference.
    #[test]
    fn governor_work_context_references_live_island() {
        let (mut convoy, repository_key) = convoy_brief_fixture();
        convoy.admission_mut().expect("started").role = "governor".into();
        convoy.project = "porthole".into();
        let mut content = String::new();
        append_convoy_work_context(&mut content, &convoy, &[repository_key], &BTreeMap::new(), None);
        assert!(content.contains("Island Project: `porthole`"));
        assert!(content.contains("resolve current repositories and roles with `flotilla crew list` on each orientation sweep"));
        assert!(!content.contains("- Repositories:"));
    }

    #[test]
    fn standing_brief_keeps_the_convoy_active_across_tasks() {
        let (mut convoy, _) = convoy_brief_fixture();
        convoy.admission_mut().expect("started").standing =
            Some(flotilla_resources::StandingAdmission::builder().project_ref("flotilla".into()).role("ops".into()).build());
        let content = build_convoy_crew_brief_with_options(
            &convoy,
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "standing-ops".to_string(),
                vessel_ref: "standing-ops-work".to_string(),
            },
            "work",
            "steward",
            CrewAssignment::Unassigned,
            &[CrewBriefMember { role: "steward".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &CrewBriefRenderOptions { has_credential_scope: true, ..CrewBriefRenderOptions::default() },
        )
        .expect("render standing brief")
        .content;

        // The snapshot pins the wording: no completion, failure or stall verbs, the PR rules and the
        // governor's orientation sweep over the island charter.
        insta::assert_snapshot!("standing_crew_brief", content);
    }

    #[test]
    fn duplicate_github_review_is_suppressed_only_for_in_crew_review() {
        let single = brief_for(CrewAssignment::Prompt("Fix the flux capacitor."));
        assert!(!single.contains("`in-vessel-review` label"));

        let reviewed = build_crew_brief(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "fix-delivery".to_string(),
                vessel_ref: "vessel-fix-delivery-work".to_string(),
            },
            "work",
            "coder",
            CrewAssignment::Prompt("Fix the flux capacitor."),
            &[
                CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None },
                CrewBriefMember { role: "reviewer".to_string(), state: "latent".to_string(), is_agent: true, vessel: None },
            ],
        );
        assert!(reviewed.content.contains("apply the `in-vessel-review` label in the PR-create command itself"));
    }

    #[test]
    fn default_brief_requires_authenticated_github_access() {
        let brief = brief_for(CrewAssignment::Prompt("Fix the flux capacitor."));

        assert!(brief.contains("use only the injected `gh` token-file wrapper with `$GITHUB_TOKEN_FILE` or an injected `GH_TOKEN`"));
        assert!(brief.contains("Never use unauthenticated or anonymous GitHub API requests"));
        assert!(brief.contains("`$GITHUB_TOKEN_FILE` names a nonempty file or `GH_TOKEN` is set, and that `gh auth status` succeeds"));
        assert!(brief.contains("wait for the injected credential to refresh and retry once"));
        assert!(brief.contains("flotilla crew stall --reason infra"));
    }

    #[test]
    fn every_task_brief_variant_directs_blocked_crew_to_stall() {
        for template in ["interactive-session.md", "diff-review.md", "shepherd.md"] {
            let content = build_crew_brief_with_options(
                &TerminalCrewContext {
                    namespace: "flotilla".into(),
                    convoy: "fix-delivery".into(),
                    vessel_ref: "fix-delivery-work".into(),
                },
                "work",
                "coder",
                CrewAssignment::Prompt("Complete the assignment."),
                &[CrewBriefMember { role: "coder".into(), state: "active".into(), is_agent: true, vessel: None }],
                &CrewBriefRenderOptions { template: template.into(), ..CrewBriefRenderOptions::default() },
            )
            .expect("render variant")
            .content;
            assert!(content.contains("--propose <resume|reduce-scope|fail>"), "{template}");
            assert!(!content.contains("crew fail"), "{template}");
            // #3703: each task variant teaches settlement. Admission gives every agent seat a
            // promise (#3108 owner ruling), so no variant asks a crew to declare its own ledger.
            assert!(!content.contains("flotilla crew complete"), "{template}");
            assert!(!content.contains("If you hold no promises"), "{template}");
            assert!(content.contains("every promise is kept or retracted"), "{template}");
        }
    }

    #[test]
    fn repo_level_override_can_replace_one_block() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let override_dir = repo.join(".flotilla/brief-templates");
        std::fs::create_dir_all(&override_dir).expect("override dir");
        std::fs::write(override_dir.join("crew.md"), "{% block delivery %}Complete when the local demo is ready.{% endblock %}")
            .expect("override file");
        let options = CrewBriefTemplateResolver::default().render_options(None, None, [repo]);
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext { namespace: "flotilla".to_string(), convoy: "demo".to_string(), vessel_ref: "demo-work".to_string() },
            "work",
            "coder",
            CrewAssignment::Prompt("Demo the override."),
            &[CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &options,
        )
        .expect("render brief");

        assert!(brief.content.contains("Complete when the local demo is ready."));
        assert!(brief.content.contains("## Decision ledger"));
        assert!(brief.content.contains("## Assignment\n\nDemo the override."));
        assert!(!brief.content.contains("For assignments that change a repository"));
    }

    #[test]
    fn workflow_variant_selects_a_different_brief_template() {
        let default = brief_for(CrewAssignment::Prompt("Pair with the user."));
        let selected = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "interactive".to_string(),
                vessel_ref: "interactive-work".to_string(),
            },
            "work",
            "driver",
            CrewAssignment::Prompt("Pair with the user."),
            &[CrewBriefMember { role: "driver".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &CrewBriefRenderOptions {
                template: "interactive-session.md".to_string(),
                overrides: Vec::new(),
                fork_stance: false,
                has_credential_scope: false,
                is_standing: false,
                declared_template: None,
                charter_prose: String::new(),
                charter_commit: None,
            },
        )
        .expect("render selected template")
        .content;

        assert!(selected.contains("For interactive sessions, keep the user-facing loop tight"));
        assert!(selected.contains("Never use unauthenticated or anonymous GitHub API requests"));
        assert!(selected.contains("## Assignment\n\nPair with the user."));
        assert!(!default.contains("For interactive sessions"));
    }

    #[test]
    fn diff_review_template_and_fork_layer_define_review_settlement() {
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "zellij-9".to_string(),
                vessel_ref: "zellij-9-work".to_string(),
            },
            "work",
            "reviewer",
            CrewAssignment::CarriedIssue,
            &[
                CrewBriefMember { role: "coder".to_string(), state: "handed-off".to_string(), is_agent: true, vessel: None },
                CrewBriefMember { role: "reviewer".to_string(), state: "active".to_string(), is_agent: true, vessel: None },
            ],
            &CrewBriefRenderOptions {
                template: "diff-review".to_string(),
                overrides: Vec::new(),
                fork_stance: true,
                has_credential_scope: false,
                is_standing: false,
                declared_template: None,
                charter_prose: String::new(),
                charter_commit: None,
            },
        )
        .expect("render fork review brief")
        .content;

        assert!(brief.contains("flotilla crew coder handoff --message"));
        assert!(brief.contains("sign off on the fork PR"));
        assert!(brief.contains("Never use unauthenticated or anonymous GitHub API requests"));
        assert!(brief.contains("Never add or repoint a git remote"));
        assert!(brief.contains("Never open issues, pull requests, or comments against the upstream repository"));
        assert!(brief.contains("exact repository URL and target ref named in `## Work context`"));
        assert!(!brief.contains("only the fork remote (`origin`)"));
    }

    #[test]
    fn shepherd_template_handles_every_review_item_through_merge_readiness() {
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "adopt-1071".to_string(),
                vessel_ref: "adopt-1071-work".to_string(),
            },
            "work",
            "shepherd",
            CrewAssignment::Unassigned,
            &[CrewBriefMember { role: "shepherd".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &CrewBriefRenderOptions {
                template: "shepherd".to_string(),
                overrides: Vec::new(),
                fork_stance: false,
                has_credential_scope: true,
                is_standing: false,
                declared_template: None,
                charter_prose: String::new(),
                charter_commit: None,
            },
        )
        .expect("render shepherd brief")
        .content;

        assert!(brief.contains("every item in every review"));
        assert!(brief.contains("Reply to each finding with a fix and commit, concrete reasoning, or a filed follow-up issue number"));
        assert!(brief.contains("Rebase only when the forge reports a conflict with the target branch"));
        assert!(brief.contains("While checks are pending, report the PR URL and current state, then yield at the turn boundary."));
        assert!(!brief.contains("three rebase attempts"));
        assert!(brief.contains("If CI remains red for reasons outside this pull request"));
        assert!(brief.contains("`pr-shepherd` skill"));
        assert!(brief.contains("For a Forgejo destination, do not use that GitHub-only helper"));
        assert!(brief.contains("with the `pr-shepherd` skill for a GitHub destination, or through the injected Forgejo API credentials for a Forgejo destination"));
        assert!(!brief.contains("pull request using the `pr-shepherd` skill"));
        assert!(!brief.contains("Future events belong to a later engagement"));
        assert!(brief.contains("the crew's decision-ledger artifact"));
        // #2690: count both occurrences: inherited settlement and the shepherd delivery block's readiness gate.
        assert_eq!(brief.matches(SETTLEMENT_YIELD).count(), 2);
        // Select the inherited brief section before the fenced ledger example, which repeats its heading.
        let settlement = brief.split_once("\n## Decision ledger\n").expect("ledger section").1;
        assert!(settlement.contains(SETTLEMENT_YIELD));
        assert!(brief.contains("Submit your own decision ledger after the clean final snapshot"));
        assert!(brief.contains("park the verified commit"));
        assert!(brief.contains("redispatched under the owning project"));
        assert!(brief.contains("flotilla crew submit --kind pr --reference '<PR URL>'"));
        assert!(brief.contains("Never use unauthenticated or anonymous GitHub API requests"));
        assert!(!brief.contains("wait-for-checks"));
        assert!(!brief.contains("No assignment was provided"));
    }

    // Behaviour (#4968): a task's brief tells its crew to put a Markdown report and submit it to
    // its `report` promise, and asks for no pull request.
    #[test]
    fn a_task_brief_delivers_a_report_not_a_pull_request() {
        let options = CrewBriefRenderOptions { template: "task".into(), ..CrewBriefRenderOptions::default() };
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext { namespace: "flotilla".into(), convoy: "find-x".into(), vessel_ref: "find-x-work".into() },
            "work",
            "worker",
            CrewAssignment::Prompt("Find where X is decided."),
            &[CrewBriefMember { role: "worker".into(), state: "active".into(), is_agent: true, vessel: None }],
            &options,
        )
        .expect("render the task brief")
        .content;
        assert!(brief.contains("flotilla artifact put --kind report"), "{brief}");
        assert!(brief.contains("flotilla crew submit --kind report"), "{brief}");
        assert!(!brief.contains("flotilla crew submit --kind pr"), "{brief}");
        assert!(brief.contains("Find where X is decided."), "{brief}");
    }

    #[test]
    fn delivery_briefs_report_pending_checks_and_yield_for_platform_wake_up() {
        for template in ["crew.md", "shepherd", "diff-review"] {
            let options = CrewBriefRenderOptions { template: template.into(), ..CrewBriefRenderOptions::default() };
            let brief = build_crew_brief_with_options(
                &TerminalCrewContext { namespace: "flotilla".into(), convoy: "review".into(), vessel_ref: "review-work".into() },
                "work",
                "coder",
                CrewAssignment::Prompt("Review the PR."),
                &[CrewBriefMember { role: "coder".into(), state: "active".into(), is_agent: true, vessel: None }],
                &options,
            )
            .expect("render review brief")
            .content;

            // #2596: every delivery brief uses the platform's pending-CI yield and wake contract.
            assert!(
                brief.contains("While checks are pending, report the PR URL and current state, then yield at the turn boundary."),
                "{template}"
            );
            assert!(
                brief.contains(
                    "Flotilla delivers a new turn when checks at head settle (pass or fail), or actionable review feedback arrives."
                ),
                "{template}"
            );
            assert!(!brief.contains("#2300"), "{template}");
            assert!(!brief.contains("wait about one minute"), "{template}");
            assert!(brief.contains("every review"), "{template}");
            assert!(brief.contains("Rebase only when the forge reports a conflict with the target branch"), "{template}");
        }
    }

    #[test]
    fn extensionless_interactive_template_uses_markdown_override_filename() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        let override_dir = repo.join(".flotilla/brief-templates");
        std::fs::create_dir_all(&override_dir).expect("override dir");
        std::fs::write(
            override_dir.join("interactive-session.md"),
            "{% block delivery %}Interactive override from the conventional Markdown filename.{% endblock %}",
        )
        .expect("override file");

        let options = CrewBriefTemplateResolver::default().render_options(Some("interactive-session"), None, [repo]);
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "interactive".to_string(),
                vessel_ref: "interactive-work".to_string(),
            },
            "work",
            "driver",
            CrewAssignment::Prompt("Pair with the user."),
            &[CrewBriefMember { role: "driver".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &options,
        )
        .expect("render selected template");

        assert!(brief.content.contains("Interactive override from the conventional Markdown filename."));
        assert_eq!(options.overrides[0].path, override_dir.join("interactive-session.md"));
    }

    #[test]
    fn custom_block_only_template_inherits_the_default_brief_shape() {
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext {
                namespace: "flotilla".to_string(),
                convoy: "pairing".to_string(),
                vessel_ref: "pairing-work".to_string(),
            },
            "work",
            "driver",
            CrewAssignment::Prompt("Pair with the user."),
            &[CrewBriefMember { role: "driver".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &CrewBriefRenderOptions {
                template: "pairing.md".to_string(),
                overrides: vec![CrewBriefTemplateOverride {
                    path: "pairing.md".into(),
                    source: "{% block delivery %}Pairing-specific delivery gate.{% endblock %}".to_string(),
                }],
                fork_stance: false,
                has_credential_scope: false,
                is_standing: false,
                declared_template: None,
                charter_prose: String::new(),
                charter_commit: None,
            },
        )
        .expect("render custom block-only template");

        assert!(brief.content.starts_with("# Flotilla crew brief\n\nYou are `driver` in convoy `pairing`"));
        assert!(brief.content.contains("Pairing-specific delivery gate."));
        assert!(brief.content.contains("## Assignment\n\nPair with the user.\n"));
    }

    #[test]
    fn repo_override_wins_over_project_and_fleet_blocks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let config = temp.path().join("config");
        let repo = temp.path().join("repo");
        for (dir, text) in [
            (config.join("brief-templates"), "Fleet delivery."),
            (config.join("projects/demo-project/brief-templates"), "Project delivery."),
            (repo.join(".flotilla/brief-templates"), "Repo delivery."),
        ] {
            std::fs::create_dir_all(&dir).expect("override dir");
            std::fs::write(dir.join("crew.md"), format!("{{% block delivery %}}{text}{{% endblock %}}")).expect("override file");
        }
        let options = CrewBriefTemplateResolver::with_config_dir(&config).render_options(None, Some("demo-project"), [repo]);
        let brief = build_crew_brief_with_options(
            &TerminalCrewContext { namespace: "flotilla".to_string(), convoy: "demo".to_string(), vessel_ref: "demo-work".to_string() },
            "work",
            "coder",
            CrewAssignment::Prompt("Check precedence."),
            &[CrewBriefMember { role: "coder".to_string(), state: "active".to_string(), is_agent: true, vessel: None }],
            &options,
        )
        .expect("render brief");

        assert!(brief.content.contains("Repo delivery."));
        assert!(!brief.content.contains("Project delivery."));
        assert!(!brief.content.contains("Fleet delivery."));
    }

    #[test]
    fn carried_issue_assignment_points_at_the_issue_section_instead_of_disclaiming() {
        let content = brief_for(CrewAssignment::CarriedIssue);
        assert!(content.contains("## Assignment\n\nYour assignment is the issue snapshot section below."));
        assert!(!content.contains("No assignment was provided"));
    }

    #[test]
    fn carried_change_request_assignment_points_at_the_bound_pr() {
        let content = brief_for(CrewAssignment::CarriedChangeRequest);
        assert!(content.contains("Your assignment is the bound pull request in the work context below."));
        assert!(!content.contains("No assignment was provided"));
    }

    fn convoy_brief_fixture() -> (ConvoyRecord, RepositoryKey) {
        let repo_ref = RepositoryKey("repo_widgets".to_string());
        let source = IssueSource { service: "https://github.com".to_string(), scope: "flotilla-org/flotilla".to_string() };
        let issue = |id: &str, title: &str, body: &str| ConvoyIssue {
            reference: IssueRef { source: source.clone(), id: id.to_string() },
            repository_ref: Some(repo_ref.clone()),
            snapshot: IssueSnapshot {
                title: title.to_string(),
                body: Some(body.to_string()),
                state: IssueState::Open,
                labels: Vec::new(),
                as_of: "2026-07-22T00:00:00Z".parse().expect("timestamp"),
            },
        };
        let mut spec = ConvoySpec {
            started_by: None,
            title: None,
            continuation: None,
            workflow_ref: "workflow".to_string(),
            role: "work".to_string(),
            generation: 1,
            dispatching_principal_ref: Default::default(),
            inputs: BTreeMap::new(),
            placement_policy: None,
            repositories: vec![ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/flotilla".to_string(),
                repo_ref: repo_ref.clone(),
                source_ref: "main".to_string(),
                target_ref: "main".to_string(),
                workspace_slug: "flotilla".to_string(),
                subpaths: Vec::new(),
            }],
            r#ref: Some("fix/batch".to_string()),
            project_ref: "flotilla".to_string(),
            adopted_checkout_refs: BTreeMap::new(),
            subjects: Vec::new(),
            instruction: None,
            promises: Vec::new(),
            features: Default::default(),
        };
        spec.declare_subjects(
            vec![issue("809", "First issue", "First issue body."), issue("810", "Second issue", "Second issue body.")],
            Some(flotilla_resources::BoundChangeRequest {
                id: "1071".to_string(),
                repository_ref: repo_ref.clone(),
                title: "Existing pull request".to_string(),
            }),
        )
        .expect("subjects");
        let workflow = WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: Some(ExitDeclaration::Claim(ClaimExit)),
            turn_delivery: Default::default(),
            vessels: Vec::new(),
        };
        let admission = AdmissionDocument::of("batch", &spec, workflow);
        let at = "2026-07-22T00:00:00Z".parse().expect("timestamp");
        (ConvoyRecord::admitting("batch#1", "home", spec, admission, at).expect("a launch name"), repo_ref)
    }

    #[test]
    fn convoy_work_context_separates_multiple_issue_snapshots() {
        let (convoy, repo_ref) = convoy_brief_fixture();
        let mut content = String::new();
        append_convoy_work_context(
            &mut content,
            &convoy,
            std::slice::from_ref(&repo_ref),
            &BTreeMap::from([("github-app".to_string(), BTreeSet::from([repo_ref.clone()]))]),
            None,
        );

        assert!(content.contains("- `repo_widgets` — https://github.com/flotilla-org/flotilla (target `main`)"));
        assert!(content.contains("- Minted credential repository scope:"));
        assert!(content.contains("  - `github-app`:\n    - `repo_widgets` — https://github.com/flotilla-org/flotilla"));
        assert!(content.contains("- Bound pull request: `#1071` — Existing pull request (`repo_widgets`)"));
        assert!(content.contains("First issue body.\n\nSource-qualified reference: `https://github.com` / `flotilla-org/flotilla` / `810`"));
    }

    // #4949: a cross-repository issue's crew holds an issues-only token; the brief says its issue writes are expected.
    #[test]
    fn work_context_lists_issues_only_credential_beside_code_credential() {
        let (convoy, repo_ref) = convoy_brief_fixture();
        let tracker = RepositoryKey("repo_wheelhouse".to_string());
        let mut content = String::new();
        append_convoy_work_context(
            &mut content,
            &convoy,
            std::slice::from_ref(&repo_ref),
            &BTreeMap::from([
                ("github-crew-pr".to_string(), BTreeSet::from([repo_ref.clone()])),
                ("github-crew-pr#issues".to_string(), BTreeSet::from([tracker])),
            ]),
            None,
        );

        assert!(content.contains("  - `github-crew-pr`:\n    - `repo_widgets` — https://github.com/flotilla-org/flotilla"));
        assert!(content.contains("  - `github-crew-pr#issues` (issues-only; permissions: issues: write, metadata: read)"));
        assert!(content.contains("Commenting on and labelling the crew's issue with it is expected"));
        assert!(content.contains("does not count as a code scope"));
        assert!(content.contains("    - `repo_wheelhouse`\n"));
    }

    // #3966: a multi-repository vessel's work directory is a plain parent, so the brief names each checkout.
    #[test]
    fn multi_repository_work_context_names_each_checkout_path() {
        let (mut convoy, first) = convoy_brief_fixture();
        let mut second_repository = convoy.repositories()[0].clone();
        let second = RepositoryKey("repo_gadgets".to_string());
        second_repository.repo_ref = second.clone();
        second_repository.url = "https://github.com/flotilla-org/gadgets".into();
        second_repository.workspace_slug = "gadgets".into();
        convoy.admission_mut().expect("started").repositories[0].workspace_slug = "widgets".into();
        convoy.admission_mut().expect("started").repositories.push(second_repository);
        convoy.admission_mut().expect("started").r#ref = Some("feature".into());
        let mut content = String::new();
        append_convoy_work_context(&mut content, &convoy, &[first, second], &BTreeMap::new(), Some("/work/convoy/feature"));
        assert!(
            content.contains("checkout `/work/convoy/feature/widgets`, branch `feature`, remote https://github.com/flotilla-org/flotilla")
        );
        assert!(
            content.contains("checkout `/work/convoy/feature/gadgets`, branch `feature`, remote https://github.com/flotilla-org/gadgets")
        );
        assert!(content.contains("`/work/convoy/feature` is the common parent of these checkouts"));
    }

    // #4847: a Project bound at subpaths has its checkout hold the whole repository; the brief
    // names each subpath and where it is, beneath the session's work directory (the checkout
    // root) for a single repository and beneath each checkout for several.
    #[test]
    fn work_context_names_the_projects_subpaths() {
        let (mut convoy, first) = convoy_brief_fixture();
        convoy.admission_mut().expect("started").repositories[0].subpaths = vec!["flotilla".into(), "drydock".into()];
        let mut single = String::new();
        append_convoy_work_context(&mut single, &convoy, std::slice::from_ref(&first), &BTreeMap::new(), Some("/work/batch"));
        assert!(
            single.contains(
                "    Project subpaths `flotilla` (`/work/batch/flotilla`), `drydock` (`/work/batch/drydock`): the checkout holds the whole repository"
            ),
            "{single}"
        );
        convoy.admission_mut().expect("started").repositories[0].subpaths = vec!["flotilla".into()];

        let mut second_repository = convoy.repositories()[0].clone();
        let second = RepositoryKey("repo_gadgets".to_string());
        second_repository.repo_ref = second.clone();
        second_repository.workspace_slug = "gadgets".into();
        second_repository.subpaths = vec!["cleat".into(), "rigging".into()];
        convoy.admission_mut().expect("started").repositories[0].workspace_slug = "widgets".into();
        convoy.admission_mut().expect("started").repositories.push(second_repository);
        let mut multi = String::new();
        append_convoy_work_context(&mut multi, &convoy, &[first, second], &BTreeMap::new(), Some("/work/batch"));
        assert!(multi.contains("    Project subpath `flotilla` (`/work/batch/widgets/flotilla`)"), "{multi}");
        assert!(
            multi.contains("    Project subpaths `cleat` (`/work/batch/gadgets/cleat`), `rigging` (`/work/batch/gadgets/rigging`)"),
            "{multi}"
        );

        // #4851 D7: admission renders the brief artifact before placement chooses the work
        // directory; each path is named from the work directory the crew starts in.
        let mut admitted = String::new();
        append_convoy_work_context(
            &mut admitted,
            &convoy,
            &[convoy.repositories()[0].repo_ref.clone(), convoy.repositories()[1].repo_ref.clone()],
            &BTreeMap::new(),
            None,
        );
        assert!(admitted.contains("    Project subpath `flotilla` (`./widgets/flotilla`)"), "{admitted}");
        assert!(
            admitted.contains(
                "    Project subpaths `cleat` (`./gadgets/cleat`), `rigging` (`./gadgets/rigging`): the checkout holds the whole repository, and the Project lives in this part of it, each path from the work directory you start in."
            ),
            "{admitted}"
        );

        convoy.admission_mut().expect("started").repositories.truncate(1);
        convoy.admission_mut().expect("started").repositories[0].subpaths = vec!["flotilla".into(), "drydock".into()];
        let mut admitted_single = String::new();
        append_convoy_work_context(&mut admitted_single, &convoy, &[convoy.repositories()[0].repo_ref.clone()], &BTreeMap::new(), None);
        assert!(admitted_single.contains("    Project subpaths `flotilla` (`./flotilla`), `drydock` (`./drydock`)"), "{admitted_single}");

        convoy.admission_mut().expect("started").repositories[0].subpaths = Vec::new();
        let mut whole = String::new();
        append_convoy_work_context(&mut whole, &convoy, &[convoy.repositories()[0].repo_ref.clone()], &BTreeMap::new(), Some("/work"));
        assert!(!whole.contains("Project subpath"), "a whole-repository Project names none: {whole}");
    }

    #[test]
    fn standing_brief_selection_follows_the_pinned_exit_or_the_role() {
        let (mut convoy, _) = convoy_brief_fixture();
        let standing = |convoy: &ConvoyRecord| CrewBriefRenderOptions::default().for_convoy(convoy).is_standing;
        assert!(!standing(&convoy), "its workflow declares an exit");
        let exit = convoy.admission_mut().expect("started").workflow_snapshot.exit.take();
        assert!(standing(&convoy));
        convoy.admission_mut().expect("started").workflow_snapshot.exit = exit;
        convoy.admission_mut().expect("started").standing =
            Some(flotilla_resources::StandingAdmission::builder().project_ref("flotilla".into()).role("ops".into()).build());
        assert!(standing(&convoy));
    }

    #[test]
    fn unassigned_brief_says_so_and_forbids_inventing_work() {
        let content = brief_for(CrewAssignment::Unassigned);
        assert!(content.contains("No assignment was provided with this dispatch."));
        assert!(content.contains("rather than inventing work"));
        assert!(content.contains("flotilla crew stall --reason decision"));
        assert!(!content.contains("crew fail"));
    }

    #[test]
    fn prompt_assignment_is_verbatim() {
        let content = brief_for(CrewAssignment::Prompt("Fix the flux capacitor."));
        assert!(content.contains("## Assignment\n\nFix the flux capacitor.\n"));
    }

    // An admitted selector names its harness and its model rides with it; a selector frozen
    // before #4783 without one resolves as the seeded table did, through the shim.
    #[test]
    fn a_selector_runs_its_harness_and_an_old_one_without_takes_the_builtin_likeliest() {
        let resolve = |capability: &str, adapter: Option<&str>, model: Option<&str>| {
            let mut selector = flotilla_resources::Selector::for_capability(capability);
            selector.adapter = adapter.map(String::from);
            selector.model = model.map(String::from);
            AgentRequirement::of_selector(&selector).map(|requirement| (requirement.adapter, requirement.model))
        };
        let pair = |adapter: &str, model: Option<&str>| Ok((adapter.to_owned(), model.map(String::from)));
        assert_eq!(resolve("code", Some("claude-code"), Some("opus")), pair("claude-code", Some("opus")));
        // A harness's model never comes from elsewhere: it only means something against that harness.
        assert_eq!(resolve("review", Some("codex"), None), pair("codex", None));
        assert_eq!(resolve("architect", Some("claude-code"), None), pair("claude-code", None));
        // The shim: the seeded table's choices, its aliases, a model-only reskin, and a loud unknown.
        assert_eq!(resolve("coding", None, None), pair("codex", None));
        assert_eq!(resolve("code", None, None), pair("codex", None));
        assert_eq!(resolve("review", None, None), pair("claude-code", Some("opus")));
        assert_eq!(resolve("code-review", None, None), pair("claude-code", Some("opus")));
        assert_eq!(resolve("governor", None, None), pair("claude-code", Some("fable")));
        assert_eq!(resolve("review", None, Some("sonnet")), pair("claude-code", Some("sonnet")));
        assert_eq!(resolve("architect", None, None), Err("unknown agent capability `architect`".to_owned()));
    }

    // Both harnesses preserve every byte of a bounded brief and keep oversized
    // prompts below the single exec-argument limit, including shell quoting.
    #[hegel::test]
    fn brief_delivery_obeys_quoted_argument_bound(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Cross empty, exact threshold and oversized input with multibyte and
        // shell metacharacters; the full file remains the canonical fallback.
        let length = tc.draw(gs::integers::<usize>().min_value(0).max_value(70_000));
        let unit = ["a", "'", "🛥"][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
        let brief = flotilla_resources::TerminalBrief {
            path: ".flotilla/briefs/coder.md".into(),
            content: unit.repeat(length),
            artifact_digest: None,
            copies: vec![],
        };
        for adapter_id in ["codex", "claude-code"] {
            let registry = discovered_registry();
            let adapter = registry.get(adapter_id).expect("adapter");
            let prompt = adapter.deliver_brief(&brief, BriefShape::Sectioned);
            assert!(flotilla_protocol::arg::shell_quote(&prompt).len() <= 64 * 1024);
            assert!(prompt.contains(&brief.path));
            assert!(prompt.contains("context compaction"));
            assert!(is_delivered_brief(&prompt, &brief) && is_delivered_brief(prompt.trim(), &brief));
            let another = flotilla_resources::TerminalBrief {
                path: ".flotilla/briefs/reviewer.md".into(),
                content: "Review.".into(),
                ..brief.clone()
            };
            assert!(!is_delivered_brief(&prompt, &another));
            let inline = format!("{}\n\nThis is also at `{}`; re-read that file after a context compaction.", brief.content, brief.path);
            if flotilla_protocol::arg::shell_quote(&inline).len() <= 64 * 1024 {
                assert_eq!(prompt, inline);
            } else {
                assert!(prompt.starts_with("Read your crew brief at"));
            }
        }
    }

    // Pin the inclusive byte boundary, plus card preservation on file fallback.
    #[test]
    fn brief_delivery_includes_exact_bound_and_preserves_fallback_card() {
        let registry = discovered_registry();
        let adapter = registry.get("codex").expect("codex");
        let mut brief =
            flotilla_resources::TerminalBrief { path: "brief.md".into(), content: String::new(), artifact_digest: None, copies: vec![] };
        let overhead = flotilla_protocol::arg::shell_quote(&adapter.deliver_brief(&brief, BriefShape::Sectioned)).len();
        brief.content = "x".repeat(64 * 1024 - overhead);
        assert!(adapter.deliver_brief(&brief, BriefShape::Sectioned).starts_with(&brief.content));
        brief.content.push('x');
        assert!(adapter.deliver_brief(&brief, BriefShape::Sectioned).starts_with("Read your crew brief at"));
        // Quoted headings in the assignment must not replace the final appended card.
        brief.content.push_str(&format!("{CAPABILITIES_HEADING}\nQuoted assignment card."));
        brief.content.push_str(&format!("{CAPABILITIES_HEADING}\nYou can write issues."));
        let prompt = adapter.deliver_brief(&brief, BriefShape::Sectioned);
        assert!(prompt.contains("You can write issues."));
        assert!(!prompt.contains("Quoted assignment card."));
        assert!(flotilla_protocol::arg::shell_quote(&prompt).len() < 64 * 1024);
    }

    const MCP_SERVERS: &str = r#"{"flotilla_crew":{"args":["mcp"],"command":"flotilla","type":"stdio"}}"#;
    const MCP_CONFIG: &str = r#"{"mcpServers":{"flotilla_crew":{"args":["mcp"],"command":"flotilla","type":"stdio"}}}"#;

    #[tokio::test]
    async fn adapters_prepare_the_canonical_brief_and_launch_with_inline_content() {
        let registry = discovered_registry();
        let cwd = ExecutionEnvironmentPath::new("/workspace");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "protocol preamble\n\nImplement the issue.".into(),
            copies: Vec::new(),
        };

        let codex = registry.get("codex").expect("codex adapter");
        codex.prepare(&cwd, &brief).await.expect("prepare brief");
        let plan = codex
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief: brief.clone(),
                environment: Vec::new(),
            })
            .expect("codex launch plan");
        assert!(plan.command.starts_with("/tools/codex '--dangerously-bypass-approvals-and-sandbox' '--no-daemon'"), "{}", plan.command);
        for override_value in crate::codex_hook_overrides() {
            assert!(plan.command.contains(&format!("'-c' {}", super::shell_quote(&override_value))), "{}", plan.command);
        }
        assert!(plan.command.contains("Implement the issue"));
        assert_eq!(plan.stance, "trusted-implicit");
        let restricted = codex
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: Some(BTreeSet::from([flotilla_resources::FulfilmentGrant::platform("linux".to_string())])),
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief: brief.clone(),
                environment: Vec::new(),
            })
            .expect("restricted launch plan");
        assert!(!restricted.command.contains("--dangerously-bypass-approvals-and-sandbox"));

        let claude = registry.get("claude-code").expect("claude adapter");
        let plan = claude
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "reviewer".into(),
                model: Some("opus".into()),
                brief: brief.clone(),
                environment: bound_claude("/homes/reviewer/claude"),
            })
            .expect("claude launch plan");
        // A new session starts under an id chosen for it, which its hooks report once it runs.
        let thread = plan.command.split("'--session-id' '").nth(1).and_then(|rest| rest.split('\'').next()).expect("a chosen session id");
        assert_eq!(
            plan.command,
            crate::account_access::claude_with_token(
                "/homes/reviewer/claude/.flotilla-oauth-token",
                &format!("/tools/claude '--dangerously-skip-permissions' '--model' 'opus' '--session-id' '{thread}' '--mcp-config' '{MCP_CONFIG}' '--settings' '.flotilla/claude-settings.json' 'protocol preamble\n\nImplement the issue.\n\nThis is also at `.flotilla/briefs/coder.md`; re-read that file after a context compaction.'")
            )
        );
        assert!(plan.command.contains("Implement the issue"));

        // Admission rejects metacharacter models before they reach launch;
        // the sink still shell-quotes so a hostile model can never splice
        // into the command line even if that boundary regressed.
        let plan = claude
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "reviewer".into(),
                model: Some("opus; touch /tmp/pwned".into()),
                brief,
                environment: bound_claude("/homes/reviewer/claude"),
            })
            .expect("claude launch plan");
        assert!(plan.command.contains("'--model' 'opus; touch /tmp/pwned'"));
    }

    /// A crew relaunched with its earlier thread, through its adapter as the terminal runtime
    /// launches it.
    fn relaunched(adapter: &str, environment: Vec<(String, String)>) -> super::AgentLaunchPlan {
        relaunched_told(adapter, environment, None)
    }

    /// [`relaunched`], its thread told `notice` in place of the brief.
    fn relaunched_told(adapter: &str, environment: Vec<(String, String)>, notice: Option<String>) -> super::AgentLaunchPlan {
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(MockRunner::new(Vec::new())));
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "Implement the issue.".into(),
            copies: Vec::new(),
        };
        registry
            .get(adapter)
            .expect("adapter")
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: environment.into_iter().chain([("FLOTILLA_CREW_ID".into(), "terminal-work-coder#3".into())]).collect(),
                resume: Some(super::ResumedThread {
                    thread: super::ThreadId::new("0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10").expect("a thread id"),
                    started_by: "terminal-work-coder#1".into(),
                    notice,
                }),
                project: None,
            })
            .expect("relaunch plan")
    }

    // #5022: a relaunch names the server as the first launch does. Codex's server is told every
    // variable that says which crew calls and which daemon it calls.
    #[test]
    fn a_relaunched_crew_is_given_flotillas_mcp_server_again() {
        let claude = relaunched("claude-code", bound_claude("/homes/coder/claude")).command;
        assert!(claude.contains(&format!("'--mcp-config' '{MCP_CONFIG}' '--settings'")), "{claude}");
        let codex = relaunched("codex", Vec::new()).command;
        let (_, server) =
            codex.split_once("'-c' 'mcp_servers.flotilla_crew={command=\"flotilla\",args=[\"mcp\"],env_vars=").expect("the server");
        let variables: Vec<String> =
            serde_json::from_str(server.split_once(",default_tools_approval_mode=\"prompt\"}'").expect("its end").0)
                .expect("its variables");
        for needed in flotilla_protocol::CREW_CLAIM_VARIABLES.iter().chain(&["FLOTILLA_DAEMON_SOCKET", "FLOTILLA_ROOT"]) {
            assert!(variables.iter().any(|variable| variable == needed), "{needed}: {variables:?}");
        }
    }

    #[test]
    fn a_relaunched_claude_code_tui_resumes_its_earlier_session() {
        let plan = relaunched("claude-code", bound_claude("/homes/coder/claude"));
        assert!(
            plan.command.contains(" /tools/claude '--dangerously-skip-permissions' '--resume' '0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10' "),
            "{}",
            plan.command
        );
        assert!(!plan.command.contains("--session-id"), "{}", plan.command);
    }

    // Behaviour (#5923): a crew whose earlier thread holds its brief is told that it was restarted, not
    // given the brief again; it is told where the brief is, and what its launch adds to the brief.
    #[test]
    fn a_relaunched_crew_whose_thread_holds_its_brief_is_told_it_was_restarted() {
        for (adapter, environment) in [("claude-code", bound_claude("/homes/coder/claude")), ("codex", Vec::new())] {
            let news = format!("{}\n\n- `pr` (pr): #7", super::KEPT_PROMISES_HEADING);
            let notice = super::restart_notice(".flotilla/briefs/coder.md", &news);
            let command = relaunched_told(adapter, environment, Some(notice)).command;
            assert!(!command.contains("Implement the issue."), "{adapter}: {command}");
            for told in ["restarted your agent program", "This is not new work", "`.flotilla/briefs/coder.md`", &news] {
                assert!(command.contains(told), "{adapter}, {told}: {command}");
            }
        }
    }

    // Behaviour (#4742): Claude Code takes a project directory name of at most 64 of
    // `[A-Za-z0-9_-]`. A crew's first launch writes its thread under a name it takes, and a
    // relaunch reads the thread there; a thread an earlier build wrote, in Claude Code's default
    // directory, is still read there.
    #[cfg(unix)]
    #[test]
    fn a_relaunched_claude_thread_is_read_where_its_first_launch_wrote_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let home = dir.path().join("claude");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::write(home.join(".flotilla-oauth-token"), "token").expect("token");
        // The stand-in says which project directory Claude Code was given, if any.
        let claude = dir.path().join("claude-bin");
        std::fs::write(&claude, "#!/bin/sh\nprintf '%s' \"${CLAUDE_CODE_PROJECT_DIR_NAME-default}\"\n").expect("stand-in");
        std::fs::set_permissions(&claude, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("executable");
        let registry = AgentAdapterRegistry::discover(
            &EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", claude.display().to_string())),
            Arc::new(MockRunner::new(Vec::new())),
        );
        let crew = "terminal-convoy-c911970144c846ce83773874fc1ad3ee-work#66038-coder";
        let thread = "0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10";
        let launch_in = |n: u32, resume: Option<super::ResumedThread>, project: Option<&str>| {
            let environment =
                bound_claude(&home.display().to_string()).into_iter().chain([("FLOTILLA_CREW_ID".into(), format!("{crew}#{n}"))]);
            let brief = flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".into(),
                content: "Implement the issue.".into(),
                copies: Vec::new(),
            };
            let request = AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: environment.collect(),
                resume,
                project: project.map(str::to_owned),
            };
            registry.get("claude-code").expect("adapter").launch(&request).expect("launch plan")
        };
        let launch = |n: u32, resume: Option<super::ResumedThread>| launch_in(n, resume, None);
        let run = |plan: &super::AgentLaunchPlan| {
            let out = std::process::Command::new("sh")
                .args(["-c", &plan.command])
                .env_clear()
                .envs(plan.env.iter().cloned())
                .output()
                .expect("the command runs");
            String::from_utf8(out.stdout).expect("utf-8")
        };
        let resumed = || {
            Some(super::ResumedThread {
                thread: super::ThreadId::new(thread).expect("a thread id"),
                started_by: format!("{crew}#1"),
                notice: None,
            })
        };

        let written = run(&launch(1, None));
        assert!(written.len() <= 64 && written.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{written}");
        let transcript = home.join("projects").join(&written);
        std::fs::create_dir_all(&transcript).expect("project directory");
        std::fs::write(transcript.join(format!("{thread}.jsonl")), "{}").expect("transcript");
        assert_eq!(run(&launch(2, resumed())), written, "the relaunch reads the thread where its first launch wrote it");

        std::fs::remove_dir_all(&transcript).expect("an earlier build's thread");
        assert_eq!(run(&launch(2, resumed())), "default", "an earlier build's thread is read in Claude Code's default directory");

        // Behaviour (#4960): a launch told the project directory its restored thread or memory is
        // in uses that one, unless Claude Code would not take its name.
        for resume in [resumed(), None] {
            assert_eq!(run(&launch_in(2, resume, Some("-workspace-one"))), "-workspace-one");
        }
        assert_eq!(run(&launch_in(2, resumed(), Some(&"p".repeat(65)))), "default");
    }

    #[test]
    fn a_relaunched_codex_tui_resumes_its_earlier_thread() {
        let plan = relaunched("codex", Vec::new());
        assert!(plan.command.starts_with("/tools/codex '--dangerously-bypass-approvals-and-sandbox' '--no-daemon' "), "{}", plan.command);
        assert!(plan.command.contains(" 'resume' '0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10' 'Implement the issue."), "{}", plan.command);
    }

    #[test]
    fn launch_plan_uses_the_discovered_absolute_binary_path() {
        let env = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/x/y/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(MockRunner::new(Vec::new())));
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: String::new(),
            copies: Vec::new(),
        };

        let plan = registry
            .get("claude-code")
            .expect("claude adapter")
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: bound_claude("/homes/coder/claude"),
            })
            .expect("launch plan");

        assert!(plan.command.contains("\" /x/y/claude "), "{}", plan.command);
        assert!(!plan.command.contains(" claude "));
    }

    #[tokio::test]
    async fn claude_prepare_writes_a_settings_overlay_the_launch_command_loads() {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspace = temp.path().join("workspace");
        let claude_config = temp.path().join("claude-config");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::create_dir_all(&claude_config).expect("Claude config");
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CLAUDE_CONFIG_DIR", claude_config.display().to_string()))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let claude = registry.get("claude-code").expect("claude adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };

        let invocation_environment = vec![
            ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION".to_string(), "true".to_string()),
            ("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY".to_string(), "0".to_string()),
            ("CLAUDE_CODE_NATIVE_CURSOR".to_string(), "0".to_string()),
            ("FLOTILLA_ENVIRONMENT_ID".to_string(), "contained-claude".to_string()),
            ("FLOTILLA_CREW_ID".to_string(), "crew-7".to_string()),
        ]
        .into_iter()
        .chain(bound_claude(&claude_config.display().to_string()))
        .collect::<Vec<_>>();
        claude
            .prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &invocation_environment)
            .await
            .expect("prepare claude workspace");

        // The launch command names this path relatively, so it must resolve
        // against the session's working directory.
        let plan = claude
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief: brief.clone(),
                environment: invocation_environment,
            })
            .expect("launch plan");
        assert!(plan.command.contains("'--settings' '.flotilla/claude-settings.json'"), "{}", plan.command);
        assert!(plan.env.contains(&("CLAUDE_CODE_PROJECT_DIR_NAME".to_string(), "crew-7".to_string())));
        assert!(
            plan.env.iter().any(|(name, value)| name == "CLAUDE_CONFIG_DIR" && value == &claude_config.display().to_string()),
            "the adapter launch plan must preserve explicit trusted config"
        );
        let settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(workspace.join(".flotilla/claude-settings.json")).expect("read settings"))
                .expect("parse settings");
        assert_eq!(settings["hooks"]["SessionStart"][0]["hooks"][0]["command"], "flotilla hook claude-code session-start");
        assert_eq!(settings["hooks"]["Notification"][0]["matcher"], "permission_prompt");
        // Glue: crew settings and launch environment both disable prompt suggestions,
        // including an explicitly supplied conflicting environment value.
        assert_eq!(settings["promptSuggestionEnabled"], false);
        assert_eq!(
            plan.env.iter().filter(|(name, _)| name == "CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION").collect::<Vec<_>>(),
            vec![&("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION".to_string(), "false".to_string())]
        );
        // #4795: the launch environment turns the session quality survey off, over a conflicting
        // supplied value, so it never covers the composer a turn is typed into.
        assert_eq!(
            plan.env.iter().filter(|(name, _)| name == "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY").collect::<Vec<_>>(),
            vec![&("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY".to_string(), "1".to_string())]
        );
        // #5914: the crew's terminal shows its cursor, over a conflicting supplied value, whatever
        // Claude Code's remote settings say.
        assert_eq!(
            plan.env.iter().filter(|(name, _)| name == "CLAUDE_CODE_NATIVE_CURSOR").collect::<Vec<_>>(),
            vec![&("CLAUDE_CODE_NATIVE_CURSOR".to_string(), "1".to_string())]
        );
        assert_eq!(settings["skipDangerousModePermissionPrompt"], true);
        assert_eq!(settings["cleanupPeriodDays"], 3650);
        assert_eq!(settings["attribution"], serde_json::json!({ "commit": "", "pr": "", "sessionUrl": false }));
        assert_eq!(settings["includeCoAuthoredBy"], false);

        let state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(claude_config.join(".claude.json")).expect("read Claude state"))
                .expect("parse Claude state");
        let canonical_workspace = workspace.canonicalize().expect("canonical workspace").display().to_string();
        assert_eq!(state["hasCompletedOnboarding"], true);
        assert_eq!(state["projects"][canonical_workspace]["hasTrustDialogAccepted"], true);

        claude.cleanup(&ExecutionEnvironmentPath::new(&workspace), &brief).await.expect("cleanup");
        assert!(!workspace.join(".flotilla/claude-settings.json").exists(), "settings overlay should be removed");
        assert!(!workspace.join(".flotilla").exists(), "settings overlay should not keep .flotilla alive");
    }

    // Behaviour (#5410): a feeder's workspace is prepared as a terminal's is, with the same brief and
    // the same prompt over it, and its feeder is pointed at the harness a terminal there runs. A
    // Claude feeder's settings are the terminal's without what only a terminal has: its hooks and
    // status line, whose facts the conversation carries, and its prompts. They are a file of their
    // own, so a terminal crew in the same workspace keeps its hooks, through the feeder's teardown.
    #[tokio::test]
    async fn a_feeders_workspace_is_prepared_as_its_terminals_is() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (workspace, home) = (temp.path().join("workspace"), temp.path().join("home"));
        std::fs::create_dir_all(&workspace).expect("workspace");
        assert!(ProcessCommand::new("git").args(["init", "-q"]).arg(&workspace).status().expect("git init").success());
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CODEX_HOME", home.join("codex").display().to_string()))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"))
            .with(EnvironmentAssertion::binary("opencode", "/tools/opencode"))
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let cwd = ExecutionEnvironmentPath::new(&workspace);
        let vcs =
            GitVcsFactory.probe(&env, &TestConfig::new(temp.path()), &cwd, Arc::new(ProcessCommandRunner)).await.expect("discovered VCS");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "Implement the issue.".into(),
            copies: Vec::new(),
        };
        let environment: Vec<_> = [("FLOTILLA_ENVIRONMENT_ID".to_string(), "contained".to_string())]
            .into_iter()
            .chain(bound_claude(&home.join("claude").display().to_string()))
            .collect();
        let read = |name: &str| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(workspace.join(".flotilla").join(name)).expect("settings")).expect("JSON")
        };

        let claude = registry.get("claude-code").expect("claude adapter");
        claude.prepare_with_vcs(&cwd, &brief, &environment, vcs.as_ref()).await.expect("prepare the terminal");
        let args = claude.prepare_feeder(&cwd, &brief, &environment, vcs.as_ref()).await.expect("prepare the feeder");
        let settings = workspace.join(".flotilla/claude-feeder-settings.json").display().to_string();
        assert_eq!(args, ["--settings-file", settings.as_str(), "--mcp-servers", MCP_SERVERS, "--claude", "/tools/claude"]);
        let (terminal, feeder) = (read("claude-settings.json"), read("claude-feeder-settings.json"));
        let mut shared = terminal.clone();
        for terminals_own in ["hooks", "statusLine", "skipDangerousModePermissionPrompt", "promptSuggestionEnabled"] {
            assert!(shared.as_object_mut().expect("an object").remove(terminals_own).is_some(), "{terminals_own}: {terminal}");
        }
        assert_eq!(feeder, shared, "all else is the same");
        assert_eq!(claude.feeder_prompt(&brief, BriefShape::Sectioned), claude.deliver_brief(&brief, BriefShape::Sectioned));
        assert_eq!(claude.new_project("feeder-work-coder#1"), Some(super::claude_project_dir_name("feeder-work-coder#1")));

        let codex = registry.get("codex").expect("codex adapter");
        let args = codex.prepare_feeder(&cwd, &brief, &environment, vcs.as_ref()).await.expect("prepare the codex feeder");
        assert_eq!(args, ["--config", &crate::mcp::codex_mcp_override(), "--codex", "/tools/codex"]);
        let trusted = std::fs::read_to_string(home.join("codex/config.toml")).expect("codex config");
        assert!(trusted.contains("trust_level = \"trusted\""), "{trusted}");

        // OpenCode's feeder is given its crew's bound home and key file, and never starts without
        // them, whatever login the host has (#5758).
        let opencode = registry.get("opencode").expect("opencode adapter");
        let unbound = opencode.prepare_feeder(&cwd, &brief, &environment, vcs.as_ref()).await.expect_err("no account");
        assert!(unbound.contains("requires the requester's bound account home"), "{unbound}");
        let account = crate::account_access::AccountProvisioners::seeded()
            .for_access(&flotilla_resources::account_access::AccessName(crate::account_access::OPENCODE_GO.into()))
            .expect("its provisioner")
            .environment("/homes/opencode", "/run/opencode");
        let bound = environment.iter().cloned().chain(account).collect();
        let args = opencode.prepare_feeder(&cwd, &brief, &bound, vcs.as_ref()).await.expect("prepare the opencode feeder");
        let key_file = "/run/opencode/.flotilla-opencode-key";
        assert_eq!(args, ["--home", "/homes/opencode", "--key-file", key_file, "--program", "/tools/opencode"]);

        let status = ProcessCommand::new("git").arg("-C").arg(&workspace).args(["status", "--short"]).output().expect("git status");
        assert!(status.stdout.is_empty(), "nothing written can enter a commit: {status:?}");
        claude.cleanup_feeder(&cwd, &brief).await.expect("cleanup");
        assert!(!workspace.join(&brief.path).exists() && !workspace.join(".flotilla/claude-feeder-settings.json").exists());
        assert_eq!(read("claude-settings.json"), terminal, "the terminal crew's hooks stay");
    }

    // A launch environment carrying flotillad's hook URL and token (host-direct sessions
    // while a loopback listener is up) gets HTTP hooks; the token reaches Claude Code's
    // environment for header interpolation. Without them, as in a vessel, hooks stay
    // commands.
    #[tokio::test]
    async fn claude_prepare_installs_http_hooks_only_when_the_launch_carries_the_hook_endpoint() {
        let temp = tempfile::tempdir().expect("tempdir");
        let env = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let claude = registry.get("claude-code").expect("claude adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };
        let hook_environment = vec![
            (crate::CLAUDE_CODE_HOOK_URL_ENV.to_string(), "http://127.0.0.1:7878/v1/hooks/claude-code".to_string()),
            (crate::CLAUDE_CODE_HOOK_TOKEN_ENV.to_string(), "hook-token".to_string()),
        ];
        for (name, environment, http) in [("host-direct", hook_environment.clone(), true), ("vessel", Vec::new(), false)] {
            let home = temp.path().join(format!("{name}-home"));
            let environment = environment.into_iter().chain(bound_claude(&home.display().to_string())).collect::<Vec<_>>();
            let workspace = temp.path().join(name);
            std::fs::create_dir_all(&workspace).expect("workspace");
            claude.prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &environment).await.expect("prepare");
            let settings: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(workspace.join(CLAUDE_MANAGED_SETTINGS_PATH)).expect("settings overlay"))
                    .expect("parse settings");
            let stop = &settings["hooks"]["Stop"][0]["hooks"][0];
            if http {
                assert_eq!(stop["type"], "http", "{name}");
                assert_eq!(stop["url"], "http://127.0.0.1:7878/v1/hooks/claude-code/stop");
                assert_eq!(stop["headers"]["Authorization"], "Bearer $FLOTILLA_HOOK_TOKEN");
            } else {
                assert_eq!(stop["command"], "flotilla hook claude-code stop", "{name}");
            }
            assert_eq!(settings["hooks"]["SessionStart"][0]["hooks"][0]["command"], "flotilla hook claude-code session-start", "{name}");
            let plan = claude
                .launch(&AgentLaunchRequest {
                    shape: BriefShape::Sectioned,
                    fulfilment_grants: None,
                    resume: None,
                    project: None,
                    role: "coder".into(),
                    model: None,
                    brief: brief.clone(),
                    environment: environment.clone(),
                })
                .expect("launch plan");
            assert_eq!(
                plan.env.iter().any(|(key, value)| key == crate::CLAUDE_CODE_HOOK_TOKEN_ENV && value == "hook-token"),
                http,
                "{name}"
            );
        }
    }

    // #3907 contract 8: a Claude session starts only in the requester's bound
    // home, contained or not; the plan's token file is its only token source.
    #[tokio::test]
    async fn claude_uses_only_the_bound_requester_home() {
        let workspace = ExecutionEnvironmentPath::new("/workspace");
        let absent = || Err(String::new());
        let runner =
            Arc::new(MockRunner::new(vec![absent(), absent(), Ok(String::new()), Ok("/workspace\n".into()), Err("not a checkout".into())]));
        let env = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, runner.clone());
        let claude = registry.get("claude-code").expect("Claude adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };
        let home = "/home/crew/flotilla/agent-homes/requesters/c1/coder/claude";
        let contained = ("FLOTILLA_ENVIRONMENT_ID".to_string(), "contained-claude".to_string());
        let ambient = [
            ("CLAUDE_CODE_OAUTH_TOKEN".to_string(), "ambient-profile-token".to_string()),
            ("ANTHROPIC_API_KEY".to_string(), "ambient-key".to_string()),
        ];
        let unbound = std::iter::once(contained.clone()).chain(ambient.clone()).collect::<Vec<_>>();
        let refusal =
            "Claude Code requires the requester's bound account home: no account binding delivered `CLAUDE_CONFIG_DIR` and its token file";
        let missing = claude.prepare_with_environment(&workspace, &brief, &unbound).await.expect_err("an unbound session is refused");
        assert_eq!(missing, refusal);
        let launch = |environment: Vec<(String, String)>| {
            claude.launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief: brief.clone(),
                environment,
            })
        };
        // Mutation check: without the explicit home the session would fall through to `~/.claude`
        // and the ambient token; the launch refuses instead.
        assert_eq!(launch(unbound.clone()).expect_err("unbound launch"), refusal);

        let bound = unbound.into_iter().chain(bound_claude(home)).collect::<Vec<_>>();
        claude.prepare_with_environment(&workspace, &brief, &bound).await.expect("prepare bound Claude");
        let plan = launch(bound).expect("bound launch plan");
        let value = |key: &str| plan.env.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
        assert_eq!(value("CLAUDE_CONFIG_DIR"), Some(home));
        assert_eq!((value("CLAUDE_CODE_OAUTH_TOKEN"), value("ANTHROPIC_API_KEY")), (None, None));
        assert!(plan.command.contains(&format!("\nCLAUDE_CODE_OAUTH_TOKEN=\"$(cat -- '{home}/.flotilla-oauth-token')\" /tools/claude ")));
        assert!(runner.calls().iter().any(|(command, args)| command == "mkdir" && args == &["-p", home]));
    }

    // #5022: an administrator's `managed-mcp.json` makes Claude Code exit when it is given another
    // server, so the crew starts without flotilla's, in a terminal and through a feeder.
    #[tokio::test]
    async fn a_host_with_managed_mcp_servers_starts_claude_without_flotillas() {
        let temp = tempfile::tempdir().expect("tempdir");
        assert!(ProcessCommand::new("git").args(["init", "-q"]).arg(temp.path()).status().expect("git init").success());
        let cwd = ExecutionEnvironmentPath::new(temp.path());
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"))
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let vcs =
            GitVcsFactory.probe(&bag, &TestConfig::new(temp.path()), &cwd, Arc::new(ProcessCommandRunner)).await.expect("discovered VCS");
        let done = || Ok(String::new());
        // One of the two managed files is there, then the home is made and the workspace named. The
        // feeder's git exclusion comes before them.
        let prepared = || [done(), Err(String::new()), done(), Ok(format!("{}\n", temp.path().display()))];
        std::fs::write(temp.path().join(".git/info/exclude"), ".flotilla/\n").expect("exclusion");
        let runner = MockRunner::new(prepared().into_iter().chain([done()]).chain(prepared()).collect());
        let registry = AgentAdapterRegistry::discover(&bag, Arc::new(runner));
        let claude = registry.get("claude-code").expect("adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/brief.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };
        let environment = bound_claude("/homes/coder/claude");
        claude.prepare_with_environment(&cwd, &brief, &environment).await.expect("prepare the terminal");
        let plan = claude
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief: brief.clone(),
                environment: environment.clone(),
            })
            .expect("launch");
        assert!(!plan.command.contains("--mcp-config") && plan.command.contains("'--settings'"), "{}", plan.command);
        let feeder = claude.prepare_feeder(&cwd, &brief, &environment, vcs.as_ref()).await.expect("prepare the feeder");
        assert!(!feeder.iter().any(|arg| arg == "--mcp-servers"), "{feeder:?}");
    }

    #[tokio::test]
    async fn claude_seeds_headless_state_for_a_multi_repo_workspace() {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspace_root = temp.path().join("multi-repo-workspace");
        let claude_config = temp.path().join("claude-config");
        std::fs::create_dir_all(workspace_root.join("repo-a")).expect("repo a");
        std::fs::create_dir_all(workspace_root.join("repo-b")).expect("repo b");
        std::fs::create_dir_all(&claude_config).expect("Claude config");
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CLAUDE_CONFIG_DIR", claude_config.display().to_string()))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };

        registry
            .get("claude-code")
            .expect("claude adapter")
            .prepare_with_environment(
                &ExecutionEnvironmentPath::new(&workspace_root),
                &brief,
                &bound_claude(&claude_config.display().to_string()),
            )
            .await
            .expect("prepare multi-repo workspace root");

        assert_eq!(std::fs::read_to_string(workspace_root.join(".flotilla/briefs/coder.md")).expect("brief"), "brief");
        assert!(workspace_root.join(".flotilla/claude-settings.json").exists());
        let state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(claude_config.join(".claude.json")).expect("Claude state"))
                .expect("parse Claude state");
        let canonical_workspace = workspace_root.canonicalize().expect("canonical workspace").display().to_string();
        assert_eq!(state["hasCompletedOnboarding"], true);
        assert_eq!(state["projects"][canonical_workspace]["hasTrustDialogAccepted"], true);
    }

    #[tokio::test]
    async fn host_direct_claude_does_not_mutate_global_state() {
        let temp = tempfile::tempdir().expect("tempdir");
        let workspace = temp.path().join("workspace");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::create_dir_all(&home).expect("home");
        let global_state = home.join(".claude.json");
        std::fs::write(&global_state, r#"{"existing":true}"#).expect("global Claude state");
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("HOME", home.display().to_string()))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };

        let bound_home = temp.path().join("requester-home");
        registry
            .get("claude-code")
            .expect("Claude adapter")
            .prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &bound_claude(&bound_home.display().to_string()))
            .await
            .expect("prepare host-direct Claude");

        assert_eq!(std::fs::read_to_string(global_state).expect("global Claude state"), r#"{"existing":true}"#);
        let settings: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(workspace.join(CLAUDE_MANAGED_SETTINGS_PATH)).expect("settings overlay"))
                .expect("parse settings overlay");
        assert!(settings.get("attribution").is_none());
        assert!(settings.get("includeCoAuthoredBy").is_none());
    }

    // #3655: containment is a property of the session. A session that names a
    // flotilla environment seeds onboarding (Claude) and workspace trust in the
    // harness home its environment selects, and never writes the host user's
    // `~/.claude.json` or `~/.codex/config.toml`, whatever the discovery bag
    // says. Generator: both harnesses; a host bag with and without explicit
    // config homes; a bag that does or does not itself claim containment (an
    // SSH host login environment never does); repeated preparation.
    #[hegel::test]
    fn a_contained_session_prepares_only_its_own_harness_home(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let codex = tc.draw(gs::booleans());
        let explicit_host_homes = tc.draw(gs::booleans());
        let bag_claims_containment = tc.draw(gs::booleans());
        let preparations = tc.draw(gs::integers::<usize>().min_value(1).max_value(2));
        let temp = tempfile::tempdir().expect("tempdir");
        let host_home = temp.path().join("host-home");
        let workspace = temp.path().join("checkout");
        let flotilla_home = temp.path().join("flotilla-config/agent-homes/host-direct-b3");
        std::fs::create_dir_all(host_home.join(".claude")).expect("host Claude dir");
        std::fs::create_dir_all(host_home.join(".codex")).expect("host Codex dir");
        std::fs::create_dir_all(&workspace).expect("checkout");
        let host_files = [host_home.join(".claude.json"), host_home.join(".claude/.claude.json"), host_home.join(".codex/config.toml")];
        for file in &host_files {
            std::fs::write(file, "host-owned").expect("host harness file");
        }
        let mut bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("HOME", host_home.display().to_string()))
            .with(EnvironmentAssertion::binary("claude", "/tools/claude"))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        if explicit_host_homes {
            bag = bag
                .with(EnvironmentAssertion::env_var("CLAUDE_CONFIG_DIR", host_home.join(".claude").display().to_string()))
                .with(EnvironmentAssertion::env_var("CODEX_HOME", host_home.join(".codex").display().to_string()));
        }
        if bag_claims_containment {
            bag = bag.with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", "host-direct-b3"));
        }
        let (adapter_id, home) = if codex { ("codex", flotilla_home.join("codex")) } else { ("claude-code", flotilla_home.join("claude")) };
        std::fs::create_dir_all(&home).expect("flotilla home");
        let mut session = vec![(super::FLOTILLA_ENVIRONMENT_ID_ENV.to_string(), "host-direct-b3".to_string())];
        if codex {
            session.push(("CODEX_HOME".to_string(), home.display().to_string()));
        } else {
            session.extend(bound_claude(&home.display().to_string()));
        }
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let registry = AgentAdapterRegistry::discover(&bag, Arc::new(ProcessCommandRunner));
        let adapter = registry.get(adapter_id).expect("adapter");
        for _ in 0..preparations {
            runtime
                .block_on(adapter.prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &session))
                .expect("prepare contained session");
        }
        let plan = adapter
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: session,
                resume: None,
                project: None,
            })
            .expect("launch contained session");

        for file in &host_files {
            assert_eq!(std::fs::read_to_string(file).expect("host harness file"), "host-owned", "{} was written", file.display());
        }
        let canonical = workspace.canonicalize().expect("canonical checkout").display().to_string();
        let selected = |name: &str| plan.env.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        if codex {
            let config = std::fs::read_to_string(home.join("config.toml")).expect("flotilla Codex config");
            let config = config.parse::<DocumentMut>().expect("parse Codex config");
            assert_eq!(config["projects"][&canonical]["trust_level"].as_str(), Some("trusted"));
            assert_eq!(selected("CODEX_HOME"), Some(home.display().to_string()));
        } else {
            let state: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(home.join(".claude.json")).expect("flotilla Claude state")).expect("state");
            assert_eq!(state["hasCompletedOnboarding"], true);
            assert_eq!(state["projects"][&canonical]["hasTrustDialogAccepted"], true);
            assert_eq!(selected("CLAUDE_CONFIG_DIR"), Some(home.display().to_string()));
            let settings: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(workspace.join(CLAUDE_MANAGED_SETTINGS_PATH)).expect("settings overlay"))
                    .expect("parse settings overlay");
            assert_eq!(settings["attribution"], serde_json::json!({ "commit": "", "pr": "", "sessionUrl": false }));
        }
    }

    // #3907 contract 8: a host-direct session no longer keeps the host user's
    // ambient Claude config; it starts in its bound home like any other.
    #[test]
    fn host_direct_claude_launches_in_its_bound_home() {
        let env = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/tools/claude"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(MockRunner::new(Vec::new())));
        let claude = registry.get("claude-code").expect("Claude adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "brief".into(),
            copies: Vec::new(),
        };
        let home = "/state/flotilla/agent-homes/requesters/c1/coder/claude";
        let plan = claude
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                resume: None,
                project: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: bound_claude(home),
            })
            .expect("host-direct launch");

        assert!(plan.env.iter().any(|(name, value)| name == "CLAUDE_CONFIG_DIR" && value == home));
        assert!(plan.env.iter().all(|(name, _)| name != "CLAUDE_CODE_OAUTH_TOKEN"));
    }

    #[test]
    fn claude_leaves_screen_classification_to_its_hook_path() {
        let registry = discovered_registry();
        let claude = registry.get("claude-code").expect("claude adapter");

        // Codex's prompt vocabulary must not be matched against Claude screens.
        assert_eq!(claude.classify_screen_attention("Do you trust the contents of this directory?"), None);
    }

    #[tokio::test]
    async fn codex_prepare_preserves_config_while_trusting_the_canonical_workspace() {
        let temp = tempfile::tempdir().expect("tempdir");
        let codex_home = temp.path().join("codex-home");
        std::fs::create_dir_all(&codex_home).expect("codex home");
        std::fs::write(
            codex_home.join("config.toml"),
            "# keep this comment\nmodel = \"gpt-5.6-sol\"\n\n[projects.\"/existing\"]\ntrust_level = \"trusted\"\n",
        )
        .expect("initial Codex config");
        let workspace = temp.path().join(r#"quote"and\slash"#);
        std::fs::create_dir_all(&workspace).expect("workspace");
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CODEX_HOME", codex_home.display().to_string()))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let codex = registry.get("codex").expect("codex adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: String::new(),
            copies: Vec::new(),
        };
        codex.prepare(&ExecutionEnvironmentPath::new(&workspace), &brief).await.expect("prepare Codex workspace");

        let config = std::fs::read_to_string(codex_home.join("config.toml")).expect("Codex config");
        assert!(config.contains("# keep this comment"));
        let parsed = config.parse::<DocumentMut>().expect("parse updated Codex config");
        let canonical_workspace = workspace.canonicalize().expect("canonical workspace").display().to_string();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5.6-sol"));
        assert!(parsed.get("commit_attribution").is_none(), "host-direct Codex config should retain operator attribution");
        assert!(parsed.get("notify").is_none(), "host-direct Codex config holds no notify hook");
        assert_eq!(parsed["projects"]["/existing"]["trust_level"].as_str(), Some("trusted"));
        assert_eq!(parsed["projects"][&canonical_workspace]["trust_level"].as_str(), Some("trusted"));
    }

    #[tokio::test]
    async fn codex_prepares_trust_in_each_invocation_home() {
        // Issue #2672: preparation must trust the workspace in the same private
        // home launch uses, without writing trust into another crew's config.
        let temp = tempfile::tempdir().expect("tempdir");
        let base = temp.path().join("codex");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CODEX_HOME", base.display().to_string()))
            .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", "shared"))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        let registry = AgentAdapterRegistry::discover(&bag, Arc::new(ProcessCommandRunner));
        let adapter = registry.get("codex").expect("adapter");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: String::new(),
            copies: Vec::new(),
        };
        let canonical = workspace.canonicalize().expect("canonical workspace").display().to_string();
        for role in ["coder", "reviewer"] {
            let home = base.join("crews").join(role);
            adapter
                .prepare_with_environment(
                    &ExecutionEnvironmentPath::new(&workspace),
                    &brief,
                    &vec![("CODEX_HOME".into(), home.display().to_string())],
                )
                .await
                .expect("prepare crew");
            let config = std::fs::read_to_string(home.join("config.toml")).expect("private config").parse::<DocumentMut>().expect("config");
            assert_eq!(config["projects"][&canonical]["trust_level"].as_str(), Some("trusted"));
        }
        assert!(!base.join("config.toml").exists(), "trust is prepared in each invocation home");
    }

    // #2634: every Codex launch carries the hook, regardless of confinement,
    // model selection, credential home, or permission grants. No prepare is needed.
    #[hegel::test]
    fn codex_launch_always_installs_native_hooks(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Both confinement/grant states, absent/present model, and missing/different homes.
        let contained = tc.draw(gs::booleans());
        let restricted = tc.draw(gs::booleans());
        let model = tc.draw(gs::booleans()).then(|| "test-model".to_string());
        let home = tc.draw(gs::booleans());
        let mut env = EnvironmentBag::new().with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        if contained {
            env = env.with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", "contained"));
        }
        if home {
            env = env.with(EnvironmentAssertion::env_var("CODEX_HOME", "/different-home"));
        }
        // Subprocess boundary: command rendering must not execute a process.
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(MockRunner::new(Vec::new())));
        let plan = registry
            .get("codex")
            .expect("adapter")
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: restricted.then(BTreeSet::new),
                resume: None,
                project: None,
                role: "coder".into(),
                model,
                brief: flotilla_resources::TerminalBrief {
                    path: "brief.md".into(),
                    content: String::new(),
                    artifact_digest: None,
                    copies: Vec::new(),
                },
                environment: vec![("CODEX_HOME".into(), "/launch-home".into())],
            })
            .expect("launch");
        assert!(!plan.command.contains("notify="), "{}", plan.command);
        assert!(plan.command.contains("flotilla hook codex stop"));
        assert!(plan.command.contains("--no-daemon"));
        // #4173: tool commands keep the launch environment.
        assert!(plan.command.contains("'-c' 'allow_login_shell=false' '-c' 'features.shell_snapshot=false'"), "{}", plan.command);
        assert_eq!(super::minimum_harness_version("codex"), Some("0.160.0"));
    }

    #[tokio::test]
    async fn contained_codex_uses_only_invocation_hooks_for_an_already_trusted_workspace() {
        let temp = tempfile::tempdir().expect("tempdir");
        let codex_home = temp.path().join("codex-home");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&codex_home).expect("codex home");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let canonical_workspace = workspace.canonicalize().expect("canonical workspace").display().to_string();
        std::fs::write(codex_home.join("config.toml"), format!("[projects.{canonical_workspace:?}]\ntrust_level = \"trusted\"\n"))
            .expect("initial Codex config");
        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CODEX_HOME", codex_home.display().to_string()))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: String::new(),
            copies: Vec::new(),
        };

        let codex = registry.get("codex").expect("codex adapter");
        // A Docker vessel's session names its environment; its home is the image's CODEX_HOME.
        let session = vec![("FLOTILLA_ENVIRONMENT_ID".to_string(), "contained-codex".to_string())];
        codex.prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &session).await.expect("prepare");

        let plan = codex
            .launch(&AgentLaunchRequest {
                shape: BriefShape::Sectioned,
                fulfilment_grants: None,
                role: "coder".into(),
                model: None,
                brief,
                environment: session,
                resume: None,
                project: None,
            })
            .expect("contained Codex launch");
        assert!(plan.command.contains("--no-daemon"));
        // #3051: invocation hooks remain wired if the home config is later rewritten.
        assert!(plan.command.contains("flotilla hook codex stop"));

        let config = std::fs::read_to_string(codex_home.join("config.toml")).expect("Codex config");
        let parsed = config.parse::<DocumentMut>().expect("parse updated Codex config");
        assert!(parsed.get("commit_attribution").is_none());
        assert!(parsed.get("notify").is_none());
        assert!(parsed.get("hooks").is_none());
        assert_eq!(parsed["projects"][&canonical_workspace]["trust_level"].as_str(), Some("trusted"));
    }

    // #3823: the combined staged home and invocation must discover each crew
    // hook once, with the trust record reported by real Codex 0.160.0, whose keys and
    // hashes CODEX_VERIFIED reports unchanged (codex-hooks-list.json).
    // Configuration glue: exhaust fresh and previous-generation homes, including
    // an unrelated hook, rather than generating subprocess or concurrency inputs.
    #[tokio::test]
    async fn contained_codex_combined_layers_define_each_trusted_hook_once() {
        let recorded: serde_json::Value = serde_json::from_str(include_str!("fixtures/codex-3823/hooks-list.json")).unwrap();
        let recorded_hooks = recorded["result"]["data"][0]["hooks"].as_array().unwrap();
        assert_eq!(recorded_hooks.len(), 7);
        for previous_generation in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let workspace = temp.path().join("workspace");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(workspace.join(".flotilla/briefs")).unwrap();
            let config_path = home.join("config.toml");
            let mut initial = "[hooks]\nStop = [{hooks=[{type=\"command\",command=\"custom\"}]}]\n".parse::<DocumentMut>().unwrap();
            if previous_generation {
                crate::update_codex_hooks(&mut initial, true, &config_path).unwrap();
            }
            std::fs::write(&config_path, initial.to_string()).unwrap();
            let env = EnvironmentBag::new()
                .with(EnvironmentAssertion::env_var("CODEX_HOME", home.display().to_string()))
                .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
            let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
            let adapter = registry.get("codex").unwrap();
            let session = vec![("FLOTILLA_ENVIRONMENT_ID".into(), "contained-codex".into())];
            let brief = flotilla_resources::TerminalBrief {
                path: ".flotilla/briefs/coder.md".into(),
                content: String::new(),
                artifact_digest: None,
                copies: vec![],
            };
            adapter.prepare_with_environment(&ExecutionEnvironmentPath::new(&workspace), &brief, &session).await.unwrap();
            let plan = adapter
                .launch(&AgentLaunchRequest {
                    shape: BriefShape::Sectioned,
                    fulfilment_grants: None,
                    role: "coder".into(),
                    model: None,
                    brief,
                    environment: session,
                    resume: None,
                    project: None,
                })
                .unwrap();
            let config = std::fs::read_to_string(&config_path).unwrap();
            assert!(config.contains("custom"), "preserve the user's hook");
            // State keys and hashes come from discovery of the actual staged
            // launch, not an overrides-only fixture. Windows changes only paths.
            for hook in recorded_hooks {
                assert_eq!(hook["trustStatus"], "trusted");
                assert_eq!(hook["enabled"], true);
                let command = hook["command"].as_str().unwrap();
                assert!(!config.contains(command), "home duplicates {command}");
                assert_eq!(plan.command.matches(command).count(), 1, "invocation defines {command} once");
                let key = hook["key"].as_str().unwrap();
                let key = if cfg!(windows) {
                    key.replace("/<session-flags>/config.toml", r"C:\<session-flags>\config.toml")
                } else {
                    key.to_string()
                };
                let state_override = crate::codex_hook_overrides()
                    .into_iter()
                    .find(|entry| entry.starts_with("hooks.state="))
                    .expect("invocation hook trust override");
                assert!(plan.command.contains(&state_override), "launch includes trust records");
                let state = state_override.parse::<DocumentMut>().unwrap();
                assert_eq!(state["hooks"]["state"][&key]["trusted_hash"].as_str(), hook["currentHash"].as_str());
                assert_eq!(state["hooks"]["state"][&key]["enabled"].as_bool(), Some(true));
            }
        }
    }

    // Issue #3724: hook trust dialogs and each review screen require operator input.
    // Recorded dialog plus CODEX_VERIFIED's rendered browser snapshots cover both levels.
    #[test]
    fn codex_hook_review_needs_input() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        for screen in [
            include_str!("fixtures/codex-3724/trust-dialog.txt"),
            include_str!("fixtures/codex-3724/review-events.txt"),
            include_str!("fixtures/codex-3724/review-handler.txt"),
            include_str!("fixtures/codex-3724/review-untrusted.txt"),
            include_str!("fixtures/codex-3724/review-modified.txt"),
            include_str!("fixtures/codex-3724/review-managed.txt"),
        ] {
            assert_eq!(codex.classify_screen_attention(screen), Some(TerminalAttentionState::NeedsInput), "{screen}");
            assert_eq!(codex.classify_screen_obstruction(screen), Some(flotilla_resources::ScreenObstruction::HookReview), "{screen}");
        }
        // Empty/ordinary transcript text must not look like an interactive dialog.
        for screen in ["", "Hooks need review", "Hooks\nExample hook output", "Modified since last trusted"] {
            assert_ne!(codex.classify_screen_attention(screen), Some(TerminalAttentionState::NeedsInput), "{screen}");
            assert_eq!(codex.classify_screen_obstruction(screen), None, "{screen}");
        }
    }

    #[test]
    fn codex_classifies_interactive_trust_and_approval_prompts_as_needing_input() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");

        for screen in [
            "  Trust this folder? Codex can read, edit, and run files here,\n  subject to your permission settings.\n\n› 1. Trust and continue\n  2. Quit\n\n  enter continue · esc quit",
            "Would you like to run the following command?\n\n$ cargo test\n\n› 1. Yes, proceed\n  2. No, tell Codex what to do differently",
            "Do you want to approve network access to \"github.com\"?\n\n› 1. Approve once\n  2. Deny",
            "Would you like to grant these permissions?\n\n› 1. Yes\n  2. No",
            "Would you like to make the following edits?\n\n› 1. Yes\n  2. No",
            "Codex cannot display this form from github.\n\n› 1. Approve\n  2. Deny",
            "Would you like to send input to terminal 3?\n\n› 1. Yes, proceed\n  2. No",
            "Question 1/2 (2 unanswered)\n\nWhich environment?\n\n› 1. Staging\n  2. Production\n\nenter to submit answer",
        ] {
            assert_eq!(codex.classify_screen_attention(screen), Some(TerminalAttentionState::NeedsInput), "{screen}");
        }
    }

    #[test]
    fn codex_does_not_treat_its_normal_composer_as_an_interactive_prompt() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let screen = "• Working (57s • esc to interrupt)\n\n› Run /review on my current changes\n\ngpt-5.6-sol high · /workspace";

        assert_eq!(codex.classify_screen_attention(screen), Some(TerminalAttentionState::Working));
    }

    // CODEX_VERIFIED streams a reply with the status indicator hidden and names the
    // interrupt key in the footer's bottom row (chatwidget/snapshots/
    // codex_tui__chatwidget__tests__streaming_interrupt_hint.snap).
    #[test]
    fn codex_streaming_interrupt_hint_is_working() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let footer = "\n\n  gpt-6.1-sol default · /workspace\n";
        for (composer, hint) in [
            ("› Ask Codex to do anything", "  esc to interrupt"),
            ("› also check the docs", "  tab to queue message · esc to interrupt"),
            ("› Ask Codex to do anything", "  esc twice to interrupt                        Vim: Insert"),
        ] {
            let screen = format!("• The reply so far\n\n{composer}{footer}{hint}\n");
            assert_eq!(codex.classify_screen_attention(&screen), Some(TerminalAttentionState::Working), "{screen}");
        }
        let quoted = format!("esc to interrupt\n\n› Ask Codex to do anything{footer}  ? for shortcuts\n");
        assert_eq!(codex.classify_screen_attention(&quoted), Some(TerminalAttentionState::Idle), "{quoted}");
    }

    // #2599: previous submitted prompts remain on screen, especially after a
    // principal attach resizes the terminal. Only the bottom composer is live.
    #[hegel::test]
    fn codex_idle_composer_survives_visible_prompt_history(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Generate empty through eight submitted prompts, including a numeric
        // submitted prompt. Only the final live composer determines readiness.
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let mut screen = (0..count).map(|n| format!("› {n} submitted prompt\nresponse\n")).collect::<String>();
        // Background terminals are independent of the foreground Codex turn.
        let background_count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let plural = if background_count == 1 { "" } else { "s" };
        screen.push_str(&format!(
            "Worked for 10m 43s • 3:56 PM\n\n› Ask Codex to do anything\n\n  \
             {background_count} background terminal{plural} running · /ps\n\ngpt-6.1-sol · /workspace"
        ));
        assert_eq!(codex.classify_screen_attention(&screen), Some(TerminalAttentionState::Idle));
    }

    // #2648: every empty-composer placeholder shipped by CODEX_VERIFIED must
    // remain idle, including a cropped capture without the status footer.
    // Live r531 screen (2026-10-05): the shortcuts hint follows the model footer.
    #[test]
    fn codex_idle_composer_with_shortcuts_hint_is_idle() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let footer = "\n\n  GPT-6.1-Sol default · /workspace · Read the crew brief\n  ? for shortcuts\n";
        let live = format!("• Implemented in PR #2670.\n\n  Worked for 39m 18s • 1:29 PM\n\n\n› Ask Codex to do anything{footer}");
        assert_eq!(codex.classify_screen_attention(&live), Some(TerminalAttentionState::Idle), "{live}");
        let blank = format!("› {footer}");
        assert_eq!(codex.classify_screen_attention(&blank), Some(TerminalAttentionState::Idle), "{blank}");
        let draft = format!("› fix the flaky test{footer}");
        assert_ne!(codex.classify_screen_attention(&draft), Some(TerminalAttentionState::Idle), "{draft}");
        // Live host-direct screens (kiwi): a wide status footer, and the hint
        // sharing its row with a right-aligned warning.
        let host_footer = "\n\n  GPT-6.1-Sol high · ~/dev/flotilla-repos/convoy-9f0a/issue-13-snapshot-arena · Read and follow crew brief · kiwi · Ready · Context 80% left · weekly 88% left · 421K used\n  ? for shortcuts                                                       ⚠ 1 warning · f2 to view";
        let host_idle = format!("› Ask Codex to do anything{host_footer}");
        assert_eq!(codex.classify_screen_attention(&host_idle), Some(TerminalAttentionState::Idle), "{host_idle}");
        let wrapped = "› Ask Codex to do anything\n\n  GPT-6.1-Sol high · ~/dev/flotilla-repos/convoy-5015/166-hover-card-detach · Read the coder brief · kiwi · Ready · Context 69% left · weekly…\n                                                                 ⚠ 1 warning · f2 to view";
        assert_eq!(codex.classify_screen_attention(wrapped), Some(TerminalAttentionState::Idle), "{wrapped}");
        let host_draft = format!("› i think{host_footer}");
        assert_ne!(codex.classify_screen_attention(&host_draft), Some(TerminalAttentionState::Idle), "{host_draft}");
    }

    // #3460: an idle Codex that cannot take a turn stays Unobservable, so
    // delivery still refuses, but the screen names why: a stray terminal
    // reply or a person's draft in the composer, or a scrolled-back view.
    // Idle, working and selection screens name nothing.
    #[test]
    fn codex_names_why_an_idle_screen_cannot_take_a_turn() {
        use flotilla_resources::ScreenObstruction;
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let stray = include_str!("fixtures/codex-3460/stray-cell-size-reply.txt");
        assert_eq!(codex.classify_screen_attention(stray), Some(TerminalAttentionState::Unobservable));
        assert_eq!(
            codex.classify_screen_obstruction(stray),
            Some(ScreenObstruction::ComposerText { reply: Some("6;24;9t".into()), chars: 7 })
        );
        // A person's draft is counted, never copied, including one that starts
        // with a number like a selection row does.
        for (draft, chars) in [("please also check the docs", 26), ("3 tests fail. please fix", 24), ("12.5% slower", 12)] {
            let screen = stray.replace("› 6;24;9t", &format!("› {draft}"));
            assert_eq!(codex.classify_screen_obstruction(&screen), Some(ScreenObstruction::ComposerText { reply: None, chars }), "{draft}");
        }
        let hidden = include_str!("fixtures/codex-3460/scrolled-back-composer-hidden.txt");
        assert_eq!(codex.classify_screen_attention(hidden), Some(TerminalAttentionState::Unobservable));
        assert_eq!(codex.classify_screen_obstruction(hidden), Some(ScreenObstruction::ScrolledBack));
        for screen in [
            stray.replace("› 6;24;9t", "› Ask Codex to do anything"),
            include_str!("fixtures/codex-2927/scrolled-back.txt").to_string(),
            include_str!("fixtures/codex-2927/working-after-release.txt").to_string(),
            "Select reasoning effort\n› 1. High\n  2. Low".to_string(),
            "  Trust this folder? Codex can read, edit, and run files here,\n  subject to your permission settings.\n\n› 1. Trust and continue\n  2. Quit\n\n  enter continue · esc quit".to_string(),
        ] {
            assert_eq!(codex.classify_screen_obstruction(&screen), None, "{screen}");
        }
        let claude = registry.get("claude-code").expect("claude adapter");
        assert_eq!(claude.classify_screen_obstruction(stray), None);
    }

    // #2927: scrolling an attached transcript must not hide the idle composer
    // or block delivery. These screens were captured from the real cleat cast.
    #[test]
    fn codex_captured_scrollback_remains_deliverable() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        assert_eq!(
            codex.classify_screen_attention(include_str!("fixtures/codex-2927/scrolled-back.txt")),
            Some(TerminalAttentionState::Idle)
        );
        let draft = include_str!("fixtures/codex-2927/scrolled-back.txt").replace("› Ask Codex to do anything", "› operator draft");
        assert_eq!(codex.classify_screen_attention(&draft), Some(TerminalAttentionState::Unobservable));
        assert_eq!(
            codex.classify_screen_attention(include_str!("fixtures/codex-2927/working-after-release.txt")),
            Some(TerminalAttentionState::Working)
        );
    }

    #[test]
    fn codex_pinned_placeholders_are_idle() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        // Independent source oracle: chatwidget.rs PLACEHOLDER and SIDE_PLACEHOLDER.
        for placeholder in ["Ask Codex to do anything", "Ask a follow-up question"] {
            for footer in ["", "\n\ngpt-6.1-sol · /workspace", "\n\ngpt-6.1-sol · ~/workspace"] {
                let screen = format!("› {placeholder}{footer}");
                assert_eq!(codex.classify_screen_attention(&screen), Some(TerminalAttentionState::Idle), "{screen}");
            }
        }
    }

    // A genuinely blank composer is idle only when the footer identifies it;
    // a cropped blank prompt row alone cannot prove a live composer exists.
    #[test]
    fn codex_blank_composer_requires_footer() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        assert_eq!(codex.classify_screen_attention("›   \n\ngpt-6.1-sol · /workspace"), Some(TerminalAttentionState::Idle));
        assert_eq!(codex.classify_screen_attention("›   "), Some(TerminalAttentionState::Unobservable));
    }

    // #2648: unknown composer text must block delivery, even with a footer or
    // when it begins with words from a placeholder. History must not mask it.
    #[hegel::test]
    fn codex_drafts_are_not_idle(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Generate zero through eight duplicate history rows and extensions of
        // 1..128 characters. Each run covers every named draft and footer shape.
        let drafts = [
            "please fix this",
            "1 typed draft",
            "Ask Codex",
            "Ask Codex to do something",
            "Ask Codex to do anything after checking with me",
            "Ask a follow-up question about my draft",
            "Run /review on my current changes",
            "Run /review after I finish typing",
            "unrecognised future placeholder",
            "Ask Codex to do anything\n  but wait for me",
            "\n  a draft with a blank first line",
            "Ask Codex to do anything\n  foo · /bar\n  still typing",
            "\n  foo · ~/bar\n  still typing",
        ];
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let suffix = "x".repeat(tc.draw(gs::integers::<usize>().min_value(1).max_value(128)));
        let extended = format!("Ask Codex to do anything{suffix}");
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        for draft in drafts.into_iter().chain(std::iter::once(extended.as_str())) {
            for footer in ["", "\n\ngpt-6.1-sol · /workspace", "\n\ngpt-6.1-sol · ~/workspace"] {
                let history = "› Ask Codex to do anything\nprevious response\n".repeat(count);
                let screen = format!("{history}› {draft}{footer}");
                assert_eq!(codex.classify_screen_attention(&screen), Some(TerminalAttentionState::Unobservable), "{screen}");
            }
        }
    }

    // #2560: elapsed-time spinner redraws are not output progress, but actual
    // screen content changes are. Cover varied turn ages with explicit generation.
    #[hegel::test]
    fn codex_output_digest_ignores_spinner_age(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let age = tc.draw(gs::integers::<u64>());
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        let first = "tool output\n• Working (1s • esc to interrupt)\n› Ask Codex";
        let redraw = format!("tool output\n• Working ({age}s • esc to interrupt)\n› Ask Codex");
        assert_eq!(codex.screen_output_digest(first), codex.screen_output_digest(&redraw));
        assert_ne!(codex.screen_output_digest(first), codex.screen_output_digest(&format!("new tool output\n{redraw}")));
    }

    // A Codex selection row is not the composer; tool output mentioning the
    // interrupt shortcut must not override a real idle composer.
    #[test]
    fn codex_selection_rows_are_not_turn_boundaries() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        for screen in ["Select a model\n› gpt-6.1-sol (current)\n  gpt-6-astra", "Select reasoning effort\n› 1. High\n  2. Low"] {
            assert_eq!(codex.classify_screen_attention(screen), Some(TerminalAttentionState::Unobservable));
        }
        assert_eq!(
            codex.classify_screen_attention("tool output: esc to interrupt\n\n› Ask Codex to do anything\n\ngpt-6.1-sol · /workspace"),
            Some(TerminalAttentionState::Idle)
        );
    }

    // #2560: interrupt returns to the composer without emitting a notify hook.
    #[test]
    fn codex_interrupted_composer_is_a_turn_boundary() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");
        assert_eq!(
            codex.classify_screen_attention(
                "■ Conversation interrupted

› Ask Codex to do anything

gpt-6.1-sol · /workspace"
            ),
            Some(TerminalAttentionState::Idle)
        );
        assert_eq!(
            codex.classify_screen_attention(
                "• Working (2h • esc to interrupt)

› Ask Codex to do anything"
            ),
            Some(TerminalAttentionState::Working)
        );
    }

    #[test]
    fn codex_classifies_expired_and_unrefreshable_tokens_as_fatal() {
        let registry = discovered_registry();
        let codex = registry.get("codex").expect("codex adapter");

        assert_eq!(codex.classify_screen_failure("codex_apps: HTTP 401 TOKEN_EXPIRED"), Some("token_expired"));
        assert_eq!(
            codex.classify_screen_failure("Your access token could not be refreshed. Please log out and sign in again."),
            Some("access token could not be refreshed")
        );
        assert_eq!(codex.classify_screen_failure("› Ask Codex to do anything"), None);
    }

    // Real Git must ignore runtime files even with an unterminated existing
    // exclude file or a later negation. Higher-priority .gitignore overrides
    // must refuse launch rather than silently expose runtime files.
    #[tokio::test]
    async fn runtime_exclusion_handles_existing_patterns_and_refuses_overrides() {
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        const RUNTIME_PATHS: &[&str] = &[".flotilla/briefs/coder.md", CLAUDE_MANAGED_SETTINGS_PATH];
        for (existing, ignore, overridden, tracks_declarations) in [
            ("previous-pattern", None, false, false),
            (".flotilla/\n!.flotilla/", None, false, false),
            ("", Some("!.flotilla/\n"), true, false),
            ("", Some("!.flotilla/agent-exits/*\n!.flotilla/briefs/\n"), false, false),
            // A repository may track its own `.flotilla/` declarations (flotilla
            // itself does); Git then never reports the directory as ignored.
            ("", None, false, true),
        ] {
            let repo = tempfile::tempdir().expect("checkout");
            assert!(ProcessCommand::new("git").args(["init", "-q"]).current_dir(repo.path()).status().expect("git init").success());
            if tracks_declarations {
                std::fs::create_dir_all(repo.path().join(".flotilla")).expect("declaration directory");
                std::fs::write(repo.path().join(".flotilla/environment.yaml"), "kind: Environment\n").expect("declaration");
                assert!(ProcessCommand::new("git")
                    .args(["-c", "user.email=t@example.com", "-c", "user.name=t", "add", ".flotilla/environment.yaml"])
                    .current_dir(repo.path())
                    .status()
                    .expect("track declaration")
                    .success());
                assert!(ProcessCommand::new("git")
                    .args(["-c", "user.email=t@example.com", "-c", "user.name=t", "commit", "-qm", "declarations"])
                    .current_dir(repo.path())
                    .status()
                    .expect("commit declaration")
                    .success());
            }
            std::fs::write(repo.path().join(".git/info/exclude"), existing).expect("existing exclusions");
            if let Some(ignore) = ignore {
                std::fs::write(repo.path().join(".gitignore"), ignore).expect("higher-priority rules");
            }
            let runner = Arc::new(ProcessCommandRunner);
            let cwd = ExecutionEnvironmentPath::new(repo.path());
            let vcs = FlotillaVcs::new(
                cwd,
                runner.clone(),
                GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(flotilla_config::default_checkout_path(), runner.clone()))),
            );
            let (result, concurrent) = tokio::join!(
                super::ensure_flotilla_git_exclude(&*runner, &vcs, repo.path(), RUNTIME_PATHS),
                super::ensure_flotilla_git_exclude(&*runner, &vcs, repo.path(), RUNTIME_PATHS),
            );
            if overridden {
                assert!(result.is_err(), "refuse launch when Git does not ignore runtime files");
                assert!(concurrent.is_err(), "concurrent preparation also refuses the override");
                continue;
            }
            result.expect("install effective exclusion");
            concurrent.expect("concurrent role installs effective exclusion");
            std::fs::create_dir_all(repo.path().join(".flotilla/agent-exits")).expect("receipt directory");
            std::fs::write(repo.path().join(crate::process::exit_receipt("crew")), "0\n").expect("receipt");
            std::fs::create_dir_all(repo.path().join(".flotilla/briefs")).expect("brief directory");
            std::fs::write(repo.path().join(".flotilla/briefs/coder.md"), "brief").expect("runtime brief");
            assert!(ProcessCommand::new("git").args(["add", "-A"]).current_dir(repo.path()).status().expect("add all").success());
            let added = ProcessCommand::new("git")
                .args(["diff", "--cached", "--name-only", "--", ".flotilla"])
                .current_dir(repo.path())
                .output()
                .expect("index");
            assert!(added.status.success());
            assert!(added.stdout.is_empty(), "runtime files must stay out of the index");
            if tracks_declarations {
                let tracked =
                    ProcessCommand::new("git").args(["ls-files", ".flotilla"]).current_dir(repo.path()).output().expect("tracked");
                assert_eq!(String::from_utf8_lossy(&tracked.stdout).trim(), ".flotilla/environment.yaml", "declarations stay tracked");
            }
        }
    }

    // A standing convoy's multi-repository workspace root is a plain directory:
    // nothing there can be committed, so preparation proceeds without an
    // exclusion while each repository it holds still proves its own.
    #[tokio::test]
    async fn runtime_exclusion_skips_a_plain_workspace_directory() {
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        let workspace = tempfile::tempdir().expect("workspace root");
        let runner = Arc::new(ProcessCommandRunner);
        let vcs = FlotillaVcs::new(
            ExecutionEnvironmentPath::new(workspace.path()),
            runner.clone(),
            GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(flotilla_config::default_checkout_path(), runner.clone()))),
        );
        super::ensure_flotilla_git_exclude(&*runner, &vcs, workspace.path(), &[".flotilla/briefs/governor.md"])
            .await
            .expect("plain workspace root needs no exclusion");
        assert!(!workspace.path().join(".git").exists(), "no repository is created");
    }

    // Exclusion discovery and write failures are errors, never permission to
    // expose runtime files to git add -A. This is the lowest falsifying seam.
    #[tokio::test]
    async fn runtime_exclusion_refuses_discovery_and_write_failures() {
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        for responses in [
            vec![Ok("true\n".to_string()), Err("exclude discovery unavailable".to_string())],
            vec![Ok("true\n".to_string()), Ok(String::new())],
            vec![Ok("true\n".to_string()), Ok(".git/info/exclude\n".to_string()), Err("exclude is read-only".to_string())],
            // Work-tree inspection failure refuses too; it never means "no checkout".
            vec![Err("work tree inspection unavailable".to_string())],
            // Inside a bare repository or a `.git` directory, Git answers `false`.
            vec![Ok("false\n".to_string())],
        ] {
            let runner = Arc::new(MockRunner::new(responses));
            let cwd = ExecutionEnvironmentPath::new("/checkout");
            let vcs = FlotillaVcs::new(
                cwd.clone(),
                runner.clone(),
                GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(flotilla_config::default_checkout_path(), runner.clone()))),
            );
            assert!(super::ensure_flotilla_git_exclude(&*runner, &vcs, cwd.as_path(), &[".flotilla/briefs/coder.md"]).await.is_err());
            assert_eq!(runner.remaining(), 0);
        }
    }

    // Failure to discover or install the exclusion refuses preparation before
    // any runtime file is written. This example covers the two subprocess edges.
    #[tokio::test]
    async fn preparation_refuses_unavailable_runtime_file_exclusion() {
        use flotilla_vcs::providers::git_worktree::GitWorktreeStrategy;
        use flotilla_vcs::vcs::FlotillaVcs;
        use flotilla_vcs::vcs::GitCheckoutStrategy;
        for responses in [
            vec![Ok("true\n".to_string()), Err("exclude discovery unavailable".to_string())],
            vec![Ok("true\n".to_string()), Ok(String::new())],
            vec![Ok("true\n".to_string()), Ok(".git/info/exclude\n".to_string()), Err("exclude is read-only".to_string())],
            // Work-tree inspection failure refuses too; it never means "no checkout".
            vec![Err("work tree inspection unavailable".to_string())],
            // Inside a bare repository or a `.git` directory, Git answers `false`.
            vec![Ok("false\n".to_string())],
        ] {
            let runner = Arc::new(MockRunner::new(responses));
            let env = EnvironmentBag::new()
                .with(EnvironmentAssertion::env_var("CODEX_HOME", "/codex"))
                .with(EnvironmentAssertion::binary("codex", "/tools/codex"));
            let registry = AgentAdapterRegistry::discover(&env, runner.clone());
            let cwd = ExecutionEnvironmentPath::new("/checkout");
            let vcs = FlotillaVcs::new(
                cwd.clone(),
                runner.clone(),
                GitCheckoutStrategy::Worktree(Box::new(GitWorktreeStrategy::new(flotilla_config::default_checkout_path(), runner.clone()))),
            );
            let brief = flotilla_resources::TerminalBrief {
                path: ".flotilla/briefs/coder.md".into(),
                content: "assignment".into(),
                artifact_digest: None,
                copies: Vec::new(),
            };
            assert!(registry.get("codex").expect("adapter").prepare_with_vcs(&cwd, &brief, &Vec::new(), &vcs).await.is_err());
            assert_eq!(runner.remaining(), 0);
            assert!(
                runner.calls().iter().all(|(cmd, args)| cmd == "git" || (cmd == "sh" && args.iter().any(|arg| arg.contains("exclude=")))),
                "no runtime files written after exclusion failure"
            );
        }
    }

    #[tokio::test]
    async fn prepare_excludes_flotilla_brief_from_git_status() {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        assert!(ProcessCommand::new("git")
            .args(["init", "-q", repo.to_str().expect("utf-8 repo path")])
            .status()
            .expect("git init")
            .success());
        assert!(ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("utf-8 repo path"), "config", "user.email", "test@example.com"])
            .status()
            .expect("git config email")
            .success());
        assert!(ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("utf-8 repo path"), "config", "user.name", "Test"])
            .status()
            .expect("git config name")
            .success());
        std::fs::write(repo.join("README.md"), "hello\n").expect("write readme");
        assert!(ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("utf-8 repo path"), "add", "README.md"])
            .status()
            .expect("git add")
            .success());
        assert!(ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("utf-8 repo path"), "commit", "-q", "-m", "init"])
            .status()
            .expect("git commit")
            .success());

        let env = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("CODEX_HOME", temp.path().join("codex-home").display().to_string()))
            .with(EnvironmentAssertion::binary("codex", "/tools/codex"))
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(ProcessCommandRunner));
        let vcs = GitVcsFactory
            .probe(&env, &TestConfig::new(temp.path()), &ExecutionEnvironmentPath::new(&repo), Arc::new(ProcessCommandRunner))
            .await
            .expect("discovered VCS");
        let brief = flotilla_resources::TerminalBrief {
            artifact_digest: None,
            path: ".flotilla/briefs/coder.md".into(),
            content: "secret assignment".into(),
            copies: Vec::new(),
        };
        registry
            .get("codex")
            .expect("codex adapter")
            .prepare_with_vcs(&ExecutionEnvironmentPath::new(repo.to_str().expect("utf-8 repo path")), &brief, &Vec::new(), vcs.as_ref())
            .await
            .expect("prepare brief");

        // Adopted linked worktrees have a .git file, not a directory. Multiple
        // crew roles must share exclusion safely and git add -A must omit receipts.
        let adopted = temp.path().join("adopted checkout");
        assert!(ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("repo"), "worktree", "add", "-q", "-b", "adopted", adopted.to_str().expect("adopted")])
            .status()
            .expect("adopted worktree")
            .success());
        let adopted_path = ExecutionEnvironmentPath::new(&adopted);
        let adopted_vcs = GitVcsFactory
            .probe(&env, &TestConfig::new(temp.path()), &adopted_path, Arc::new(ProcessCommandRunner))
            .await
            .expect("adopted vcs");
        for role in ["coder", "reviewer"] {
            let role_brief = flotilla_resources::TerminalBrief { path: format!(".flotilla/briefs/{role}.md"), ..brief.clone() };
            registry
                .get("codex")
                .expect("adapter")
                .prepare_with_vcs(&adopted_path, &role_brief, &Vec::new(), adopted_vcs.as_ref())
                .await
                .expect("adopted crew preparation");
            let receipt = crate::process::exit_receipt(role);
            std::fs::create_dir_all(adopted.join(".flotilla/agent-exits")).expect("receipt dir");
            std::fs::write(adopted.join(receipt), "0\n").expect("receipt");
        }
        assert!(ProcessCommand::new("git").args(["-C", adopted.to_str().expect("path"), "add", "-A"]).status().expect("add all").success());
        let adopted_status =
            ProcessCommand::new("git").args(["-C", adopted.to_str().expect("path"), "status", "--short"]).output().expect("adopted status");
        assert!(adopted_status.status.success());
        assert!(adopted_status.stdout.is_empty(), "runtime receipts and briefs cannot enter a commit");

        let status = ProcessCommand::new("git")
            .args(["-C", repo.to_str().expect("utf-8 repo path"), "status", "--short"])
            .output()
            .expect("git status");
        assert!(status.status.success());
        assert_eq!(String::from_utf8(status.stdout).expect("utf-8 status"), "");
        assert_eq!(std::fs::read_to_string(repo.join(".git/info/exclude")).expect("read exclude").matches(".flotilla/").count(), 1);

        registry
            .get("codex")
            .expect("codex adapter")
            .cleanup(&ExecutionEnvironmentPath::new(repo.to_str().expect("utf-8 repo path")), &brief)
            .await
            .expect("cleanup brief");
        assert!(!repo.join(".flotilla/briefs/coder.md").exists(), "brief file should be removed");
        assert!(!repo.join(".flotilla/briefs").exists(), "empty briefs directory should be removed");
    }
}
