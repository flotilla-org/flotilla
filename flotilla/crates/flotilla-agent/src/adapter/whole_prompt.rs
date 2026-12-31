//! A brief that is its crew's whole prompt: one template and the data it shows, with nothing added
//! after it.

use std::collections::BTreeMap;

use flotilla_resources::{
    convoy::promises::{self, PromiseKind},
    convoy_records::ConvoyRecord,
    CrewSource, RepositoryKey, TerminalBrief, VesselRequirement,
};
use serde::Serialize;

use super::{
    crew_brief_path, multi_repository_checkouts, render_crew_brief_template, CrewBriefRenderOptions, CrewBriefTemplateContext, SeatBrief,
};

/// Whether a brief's template is all its crew is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BriefShape {
    /// The template opens the brief. The charter, work context and address book follow it, and its
    /// launch adds the crew's capabilities and where the brief is kept.
    Sectioned,
    /// The template is the prompt: it shows its data itself, and a first launch adds nothing.
    Whole,
}

impl BriefShape {
    /// The shape of the briefs of template `template`, as a crew's spec names it.
    pub fn of_template(template: Option<&str>) -> Self {
        match template {
            Some("conversation" | "conversation.md") => Self::Whole,
            _ => Self::Sectioned,
        }
    }

    /// The shape of the brief of crew `role` aboard a vessel of `requirement`.
    pub fn of_seat(requirement: &VesselRequirement, role: &str) -> Self {
        let source = requirement.crew.iter().find(|crew| crew.role == role).map(|crew| &crew.source);
        match source {
            Some(CrewSource::Agent { brief_template, .. }) => Self::of_template(brief_template.as_deref()),
            _ => Self::Sectioned,
        }
    }
}

/// What a crew's vessel is, as far as its provider says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VesselNature {
    Container,
    /// The crew's own, its provider not saying whether it is a container or a virtual machine.
    Sandbox,
    /// The host itself: its processes and its files.
    Host,
}

/// Whether a crew can push to a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PushAccess {
    /// Nothing it was given may write there.
    Refused,
    /// It was given what may write there, or nothing says whether it was.
    Unrefused,
}

/// How a crew is given its token for a Forgejo's API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForgejoAccess {
    /// `FORGEJO_TOKEN_FILE` names the file it is in.
    TokenFile,
    /// `FORGEJO_TOKEN` holds it.
    Token,
    NoToken,
}

/// What a crew is told of one of its repositories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryStanding {
    pub push: PushAccess,
    /// The URL of the project it is a fork of.
    pub fork_of: Option<String>,
    /// Where it is on a Forgejo.
    pub forgejo: Option<ForgejoAccess>,
}

/// Where a crew works, known once its vessel is placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatPlace {
    pub vessel: VesselNature,
    pub repositories: BTreeMap<RepositoryKey, RepositoryStanding>,
}

#[derive(Serialize)]
struct Repository<'a> {
    path: String,
    address: &'a str,
    push: PushAccess,
    fork_of: Option<&'a str>,
    forgejo: Option<ForgejoAccess>,
}

#[derive(Serialize)]
struct Owed<'a> {
    id: &'a str,
    kind: &'static str,
    /// What `crew submit` is given to tell this promise from the crew's others of its kind.
    selector: String,
}

impl SeatBrief<'_> {
    /// The seat's whole prompt.
    pub(super) fn whole(&self) -> Result<TerminalBrief, String> {
        let (Some(place), Some(work_dir)) = (self.place, self.work_dir) else {
            return Err(format!("the prompt of `{}` says where it works, and its vessel is not placed", self.role));
        };
        let instruction = self.convoy.admission.as_ref().and_then(|admission| admission.instruction.as_deref());
        let typed = [self.prompt, instruction].into_iter().flatten().map(str::trim).collect::<Vec<_>>().join("\n\n");
        let issues = self.convoy.issues().map(|issue| {
            let source = &issue.reference.source;
            minijinja::context! {
                address => format!("{}/{}#{}", address(&source.service), source.scope, issue.reference.id),
                title => issue.snapshot.title,
                body => issue.snapshot.body.as_deref().map(str::trim),
            }
        });
        let change_request = self.convoy.change_request().map(|change_request| {
            let repository = self.convoy.repositories().iter().find(|repository| repository.repo_ref == change_request.repository_ref);
            minijinja::context! {
                address => format!("{}#{}", repository.map_or("", |repository| address(&repository.url)), change_request.id),
                title => change_request.title,
            }
        });
        let options = self.options.clone().for_convoy(self.convoy);
        let context = minijinja::context! {
            vessel_nature => place.vessel,
            project => self.convoy.project,
            branch => self.convoy.branch(),
            repositories => self.repositories(place, work_dir)?,
            owed => owed(self.convoy, self.vessel, self.role),
            issues => issues.collect::<Vec<_>>(),
            change_request,
            // What every template is given.
            ..minijinja::Value::from_serialize(CrewBriefTemplateContext::of(self.context, self.vessel, self.role, &typed, self.members, &options))
        };
        // The fork stance is said of the fork itself.
        let options = CrewBriefRenderOptions { fork_stance: false, ..options };
        let content = format!("{}\n", render_crew_brief_template(&options, &context)?.trim_end());
        Ok(TerminalBrief { artifact_digest: None, path: crew_brief_path(self.role), content, copies: Vec::new() })
    }

    /// Each repository checked out in `work_dir`, which is the checkout itself where there is one.
    fn repositories<'a>(&'a self, place: &'a SeatPlace, work_dir: &str) -> Result<Vec<Repository<'a>>, String> {
        let checkouts = match self.convoy.repositories() {
            [only] if self.repository_refs.contains(&only.repo_ref) => vec![(only, work_dir.to_owned())],
            several => multi_repository_checkouts(several, self.repository_refs, work_dir),
        };
        let told = |(repository, path): (&'a flotilla_resources::ConvoyRepositorySpec, String)| {
            let standing = place.repositories.get(&repository.repo_ref);
            let standing = standing.ok_or_else(|| format!("nothing says how repository {} is reached", repository.url))?;
            Ok(Repository {
                path,
                address: address(&repository.url),
                push: standing.push,
                fork_of: standing.fork_of.as_deref().map(address),
                forgejo: standing.forgejo,
            })
        };
        checkouts.into_iter().map(told).collect()
    }
}

/// `url` as a person writes it.
fn address(url: &str) -> &str {
    url.split_once("://").map_or(url, |(_, rest)| rest).trim_end_matches('/').trim_end_matches(".git")
}

/// The promises `role` has still to keep.
fn owed<'a>(convoy: &'a ConvoyRecord, vessel: &str, role: &str) -> Vec<Owed<'a>> {
    let open = promises::owned(&convoy.promises, vessel, role).iter().filter(|promise| !promise.state.terminal());
    let open = open.collect::<Vec<_>>();
    let alone = |kind: PromiseKind| open.iter().filter(|promise| promise.kind == kind).count() == 1;
    open.iter()
        .map(|promise| Owed {
            id: &promise.id,
            kind: promise.kind.as_str(),
            selector: if alone(promise.kind) { String::new() } else { format!(" --promise {}", promise.id) },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
    use flotilla_replay_testkit::testing::MockRunner;
    use flotilla_resources::TerminalBrief;

    use super::BriefShape;
    use crate::adapter::{is_delivered_brief, AgentAdapterRegistry};

    // A harness is given a whole prompt as it is, and its transcript is still told apart by it: it
    // names no file. One too long for an argument is read from its file.
    #[test]
    fn a_whole_prompt_is_delivered_with_nothing_added() {
        let installed = ["claude", "codex"].map(|name| EnvironmentAssertion::binary(name, format!("/tools/{name}")));
        let env = installed.into_iter().fold(EnvironmentBag::new(), EnvironmentBag::with);
        let registry = AgentAdapterRegistry::discover(&env, Arc::new(MockRunner::new(Vec::new())));
        let brief = |content: String| TerminalBrief { path: "brief.md".into(), content, artifact_digest: None, copies: Vec::new() };
        for adapter in ["codex", "claude-code"].map(|id| registry.get(id).expect("an installed harness")) {
            let short = brief("You're an agent run by flotilla.\n".into());
            let given = adapter.deliver_brief(&short, BriefShape::Whole);
            assert_eq!(given, short.content);
            assert!(is_delivered_brief(&given, &short) && is_delivered_brief(given.trim(), &short));
            assert!(!is_delivered_brief("You're an agent.", &short));
            let long = brief("x".repeat(64 * 1024));
            assert!(adapter.deliver_brief(&long, BriefShape::Whole).starts_with("Read your crew brief at"));
        }
    }
}
