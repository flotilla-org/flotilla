//! The picker `+` opens (flotilla#4962): what it can start, which of those
//! it opens on, the choices it remembers, and the `flotilla convoy start`
//! a workflow's Start runs. The picker itself is native; its design is
//! docs/design/new-picker-mockup.html.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What the picker can start: a local kind, or a workflow in the project.
/// `None` as a workflow is the project's own, as `convoy start` without
/// `--workflow` takes it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "workflow", rename_all = "kebab-case")]
pub enum Kind {
    Workspace,
    Terminal,
    Workflow(Option<String>),
}

/// One entry of the picker's dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub label: &'static str,
    pub detail: &'static str,
}

/// The dropdown, in order: the local kinds, then the workflows. The
/// workflows are flotilla's builtin templates until a table lists a
/// project's own.
pub fn entries() -> Vec<Entry> {
    let workflow = |name: Option<&str>, label, detail| Entry { kind: Kind::Workflow(name.map(str::to_owned)), label, detail };
    vec![
        Entry { kind: Kind::Workspace, label: "Workspace", detail: "from the default template" },
        Entry { kind: Kind::Terminal, label: "Terminal", detail: "a shell in a new workspace" },
        workflow(None, "Project workflow", "the project's own"),
        workflow(Some("interactive-single"), "Conversation", "talk to one agent"),
        workflow(Some("task"), "Coder", "work a brief to a pull request"),
        workflow(Some("implement-review"), "Implement and review", "coder plus reviewer"),
        workflow(Some("single-agent"), "Single agent", "one agent, no review"),
        workflow(Some("scratch"), "Scratch vessel", "a shell in a vessel"),
    ]
}

/// Where `+` was pressed: a local group, a project, or neither.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Group(String),
    Project(String),
    Outside,
}

impl Origin {
    fn key(&self) -> String {
        match self {
            Origin::Group(group) => format!("group:{group}"),
            Origin::Project(project) => format!("project:{project}"),
            Origin::Outside => String::new(),
        }
    }

    /// The project a start from here goes to: the one `+` came from, else
    /// `fleet`.
    pub fn project(&self) -> &str {
        match self {
            Origin::Project(project) => project,
            _ => FLEET_PROJECT,
        }
    }
}

/// The project a start goes to from outside any project.
pub const FLEET_PROJECT: &str = "fleet";

/// A workflow start's choices that the picker remembers per project and
/// workflow. `None` leaves each to the project's dispatch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

/// What the picker remembers, a local preference: the kind last started
/// from each group or project, and each project's and workflow's last
/// choices. The host keeps it as JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    last_kind: BTreeMap<String, Kind>,
    #[serde(default)]
    choices: BTreeMap<String, Choices>,
}

impl Memory {
    pub fn from_json(json: &str) -> Self {
        serde_json::from_str(json).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("memory serializes")
    }

    /// The kind the picker opens on from `origin`: the last one started
    /// there; the first time, Terminal in a local group and the project's
    /// workflow in a project (Robert, 2026-12-21).
    pub fn opening_kind(&self, origin: &Origin) -> Kind {
        if let Some(kind) = self.last_kind.get(&origin.key()) {
            return kind.clone();
        }
        match origin {
            Origin::Project(_) => Kind::Workflow(None),
            Origin::Group(_) | Origin::Outside => Kind::Terminal,
        }
    }

    /// The choices a workflow opens with in `project`: its last ones there.
    pub fn choices(&self, project: &str, workflow: Option<&str>) -> Choices {
        self.choices.get(&choices_key(project, workflow)).cloned().unwrap_or_default()
    }

    /// Remembers a start of `kind` from `origin`, with a workflow's
    /// `choices`.
    pub fn started(&mut self, origin: &Origin, kind: &Kind, choices: Option<&Choices>) {
        self.last_kind.insert(origin.key(), kind.clone());
        if let (Kind::Workflow(workflow), Some(choices)) = (kind, choices) {
            self.choices.insert(choices_key(origin.project(), workflow.as_deref()), choices.clone());
        }
    }
}

fn choices_key(project: &str, workflow: Option<&str>) -> String {
    format!("{project}\n{}", workflow.unwrap_or(""))
}

/// A workflow start from the picker: `flotilla convoy start`, with the
/// name Wheelhouse gives the convoy, so it knows the convoy's address
/// before flotilla publishes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvoyStart {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
    /// The first message: the crew's brief.
    pub brief: String,
    /// Empty: flotilla takes the brief cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, flatten)]
    pub choices: Choices,
}

impl ConvoyStart {
    /// Refuses a start Start can't make: no project, or no message.
    pub fn validate(&self) -> Result<(), String> {
        if self.project.trim().is_empty() {
            return Err("a start needs a project".into());
        }
        if self.brief.trim().is_empty() {
            return Err("a workflow starts from a message".into());
        }
        Ok(())
    }

    /// The convoy's name: its title's or brief's first words as a slug, and
    /// a tag from `salt` (the picker's workspace) that keeps two starts of
    /// the same words apart.
    pub fn name(&self, salt: &[u8]) -> String {
        let words = self.title.as_deref().filter(|title| !title.trim().is_empty()).unwrap_or(&self.brief);
        let mut slug = String::new();
        for c in words.chars() {
            if slug.len() >= NAME_WORDS {
                break;
            }
            match c.is_ascii_alphanumeric() {
                true => slug.push(c.to_ascii_lowercase()),
                false if !slug.is_empty() && !slug.ends_with('-') => slug.push('-'),
                false => {}
            }
        }
        let slug = slug.trim_end_matches('-');
        let tag = salt.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)) & 0xff_ffff;
        match slug.is_empty() {
            true => format!("start-{tag:06x}"),
            false => format!("{slug}-{tag:06x}"),
        }
    }

    /// The convoy's address once flotilla publishes it.
    pub fn address(&self, name: &str) -> String {
        format!("project:{}/convoy:{name}", self.project)
    }

    /// `flotilla convoy start` for convoy `name`, not attaching: the
    /// workspace shows the convoy.
    pub fn argv(&self, name: &str) -> Vec<String> {
        let mut argv: Vec<String> =
            ["flotilla", "convoy", "start", "--project", &self.project, "--name", name, "--instruction", &self.brief]
                .map(str::to_owned)
                .to_vec();
        let mut flag = |flag: &str, value: Option<&str>| {
            if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
                argv.extend([flag.to_owned(), value.to_owned()]);
            }
        };
        flag("--workflow", self.workflow.as_deref());
        flag("--title", self.title.as_deref());
        flag("--agent", self.choices.agent.as_deref());
        flag("--fulfilment", self.choices.placement.as_deref());
        flag("--surface", self.choices.surface.as_deref());
        argv.push("--no-attach".into());
        argv
    }
}

/// How long the words of a convoy's name may be, before its tag.
const NAME_WORDS: usize = 40;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_opens_on_the_kind_last_started_where_plus_was_pressed() {
        let mut memory = Memory::default();
        let group = Origin::Group("work".into());
        let project = Origin::Project("flotilla".into());
        assert_eq!(memory.opening_kind(&group), Kind::Terminal, "a local group opens on Terminal the first time");
        assert_eq!(memory.opening_kind(&project), Kind::Workflow(None), "a project opens on its own workflow");
        memory.started(&project, &Kind::Workflow(Some("interactive-single".into())), Some(&Choices::default()));
        memory.started(&group, &Kind::Workspace, None);
        let memory = Memory::from_json(&memory.to_json());
        assert_eq!(memory.opening_kind(&project), Kind::Workflow(Some("interactive-single".into())));
        assert_eq!(memory.opening_kind(&group), Kind::Workspace);
        assert_eq!(memory.opening_kind(&Origin::Group("other".into())), Kind::Terminal, "each group remembers its own");
    }

    #[test]
    fn a_workflows_choices_are_remembered_per_project_and_workflow() {
        let mut memory = Memory::default();
        let flotilla = Origin::Project("flotilla".into());
        let chosen = Choices { agent: Some("claude-code:opus".into()), placement: Some("b3".into()), surface: Some("agent-view".into()) };
        memory.started(&flotilla, &Kind::Workflow(Some("interactive-single".into())), Some(&chosen));
        assert_eq!(memory.choices("flotilla", Some("interactive-single")), chosen);
        assert_eq!(memory.choices("flotilla", Some("task")), Choices::default(), "another workflow keeps the dispatch defaults");
        assert_eq!(memory.choices("wheelhouse", Some("interactive-single")), Choices::default(), "another project too");
        assert_eq!(Memory::from_json("not json"), Memory::default(), "a damaged preference is forgotten");
    }

    #[test]
    fn a_start_names_its_convoy_and_runs_convoy_start_without_attaching() {
        let start = ConvoyStart {
            project: "flotilla".into(),
            workflow: Some("interactive-single".into()),
            brief: "Let's go over the + picker's first screen".into(),
            title: None,
            choices: Choices { agent: Some("claude-code:opus".into()), placement: None, surface: Some("agent-view".into()) },
        };
        let name = start.name(b"picker-1");
        assert!(name.starts_with("let-s-go-over-the-picker-s-first-screen-"), "{name}");
        assert_ne!(name, start.name(b"picker-2"), "two pickers name two convoys");
        assert_eq!(start.address(&name), format!("project:flotilla/convoy:{name}"));
        let argv = start.argv(&name);
        assert_eq!(
            argv,
            [
                "flotilla",
                "convoy",
                "start",
                "--project",
                "flotilla",
                "--name",
                &name,
                "--instruction",
                "Let's go over the + picker's first screen",
                "--workflow",
                "interactive-single",
                "--agent",
                "claude-code:opus",
                "--surface",
                "agent-view",
                "--no-attach"
            ]
        );
    }

    #[test]
    fn a_name_is_a_slug_of_at_most_its_words_and_tag() {
        for words in ["", "!!!", "ÅÄÖ only", &"word ".repeat(30), "Title"] {
            let start = ConvoyStart { project: "p".into(), brief: words.into(), ..ConvoyStart::default() };
            let name = start.name(b"x");
            assert!(name.len() <= NAME_WORDS + 7, "{name}");
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{name}");
            assert!(!name.starts_with('-') && !name.contains("--"), "{name}");
        }
        let titled = ConvoyStart { project: "p".into(), brief: "brief words".into(), title: Some("My Title".into()), ..Default::default() };
        assert!(titled.name(b"x").starts_with("my-title-"));
    }

    #[test]
    fn a_workflow_start_needs_a_message() {
        let start = ConvoyStart { project: "flotilla".into(), brief: "  ".into(), ..ConvoyStart::default() };
        assert!(start.validate().is_err());
        assert!(ConvoyStart { brief: "go".into(), ..start }.validate().is_ok());
    }
}
