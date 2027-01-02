//! The picker `+` opens: what a person chose in it, the `flotilla convoy preview` that tells what
//! the rest would be, and the start it runs. Its design is docs/design/new-picker/README.md.

mod preview;
mod view;

use std::collections::BTreeMap;
use std::mem::take;

use serde::{Deserialize, Serialize};

use preview::{Clash, Field, Preview, Refusal};
pub use view::{Choice, Kind, Row, RowKind, Trouble, View, Word};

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
}

const PROJECT: &str = "project";
const TITLE: &str = "title";
const REASON: &str = "escalation_reason";

/// A start's choices, each under its field: `harness=<capability>`, `model=<capability>`,
/// `account=<role>`, or the preview's own name for any other.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices(BTreeMap<String, Vec<String>>);

impl Choices {
    pub fn new(chosen: impl IntoIterator<Item = (String, Vec<String>)>) -> Self {
        Self(chosen.into_iter().collect())
    }

    /// The flags `convoy start` and `convoy preview` take them as.
    fn flags(&self) -> Vec<String> {
        let mut flags = Vec::new();
        let mut agents: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        for (key, values) in &self.0 {
            let first = values.first().map_or("", String::as_str).trim();
            let mut listed = |flag: &str| {
                let parts = values.iter().flat_map(|value| value.split([',', ' ', '\n']));
                flags.extend(parts.filter(|part| !part.is_empty()).map(|part| format!("--{flag}={part}")));
            };
            match (key.split_once('='), key.as_str()) {
                (Some(("harness", capability)), _) => agents.entry(capability).or_default().0 = first,
                (Some(("model", capability)), _) => agents.entry(capability).or_default().1 = first,
                (Some(("account", role)), _) => flags.push(format!("--account={role}={first}")),
                (_, "needs") => listed("need"),
                (_, "promises") => listed("promise"),
                (_, "features") => listed("feature"),
                (_, "placement") => flags.push(format!("--fulfilment={first}")),
                (_, "surface") => flags.push(format!("--surface={first}")),
                (_, TITLE) => flags.push(format!("--title={first}")),
                // Flotilla takes a reason only with the machine it is for.
                (_, REASON) if self.0.contains_key("placement") => flags.push(format!("--escalation-reason={first}")),
                (_, key) => {
                    if let Some(input) = key.strip_prefix("inputs.") {
                        flags.push(format!("--input={input}={first}"));
                    }
                }
            }
        }
        flags.extend(agents.into_iter().map(|(capability, (harness, model))| match (harness, model) {
            (harness, "") => format!("--agent={capability}={harness}"),
            (harness, model) => format!("--agent={capability}={harness}:{model}"),
        }));
        flags
    }

    fn with(&self, more: &Self) -> Self {
        Self(self.0.iter().chain(&more.0).map(|(key, values)| (key.clone(), values.clone())).collect())
    }

    fn without(&self, key: &str) -> Self {
        Self(self.0.iter().filter(|(held, _)| *held != key).map(|(key, values)| (key.clone(), values.clone())).collect())
    }
}

/// The choices last started with, by project and workflow. Kept in the dashboard record.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    chosen: BTreeMap<String, Choices>,
    /// The workflow last started from each origin, by its key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    last: BTreeMap<String, String>,
}

impl Memory {
    pub fn last(&self, origin: &Origin) -> Option<&str> {
        self.last.get(&origin.key()).map(String::as_str)
    }

    pub fn choices(&self, project: &str, workflow: &str) -> Choices {
        self.chosen.get(&format!("{project}\n{workflow}")).cloned().unwrap_or_default()
    }

    /// A title names one convoy, so the next start doesn't open with it.
    pub fn started(&mut self, origin: &Origin, start: &ConvoyStart) {
        self.last.insert(origin.key(), start.workflow.clone());
        self.chosen.insert(format!("{}\n{}", start.project, start.workflow), start.choices.without(TITLE));
    }
}

/// `flotilla convoy start`, with the name Wheelhouse gives the convoy, so it knows the convoy's
/// address before flotilla publishes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvoyStart {
    pub project: String,
    pub workflow: String,
    /// The first message: the crew's brief.
    pub brief: String,
    #[serde(default)]
    pub choices: Choices,
    /// The harness that goes with each model chosen without one: sent with it, and no choice to
    /// remember.
    #[serde(skip)]
    pub harnesses: Choices,
}

impl ConvoyStart {
    pub fn validate(&self) -> Result<(), String> {
        if self.brief.trim().is_empty() {
            return Err("a workflow starts from a message".into());
        }
        Ok(())
    }

    pub fn title(&self) -> Option<&str> {
        self.choices.0.get(TITLE).and_then(|title| title.first()).map(|title| title.trim()).filter(|title| !title.is_empty())
    }

    /// The convoy's name: its title's or brief's first words as a slug, and a tag from `salt` (the
    /// picker's workspace) that keeps two starts of the same words apart.
    pub fn name(&self, salt: &[u8]) -> String {
        let mut slug = String::new();
        for c in self.title().unwrap_or(&self.brief).chars() {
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

    /// The start of convoy `name`, not attaching: the workspace shows the convoy.
    /// `daemon` is the one it goes to, as `flotilla`'s arguments.
    pub fn argv(&self, daemon: &[String], name: &str) -> Vec<String> {
        let mut argv = self.flags(daemon);
        argv.extend([format!("--name={name}"), "--no-attach".into()]);
        argv
    }

    /// The same start for a person to run in a shell.
    pub fn command(&self, daemon: &[String]) -> String {
        self.flags(daemon).iter().map(|word| shell_word(word)).collect::<Vec<_>>().join(" ")
    }

    // `--flag=value` throughout: a message may begin with a dash.
    fn flags(&self, daemon: &[String]) -> Vec<String> {
        let mut argv = flotilla(daemon, ["convoy", "start"]);
        argv.extend([format!("--project={}", self.project), format!("--workflow={}", self.workflow)]);
        argv.push(format!("--instruction={}", self.brief));
        argv.extend(self.choices.with(&self.harnesses).flags());
        argv
    }
}

/// `flotilla` run with `args` against `daemon`, which its arguments name.
pub(crate) fn flotilla<const N: usize>(daemon: &[String], args: [&str; N]) -> Vec<String> {
    std::iter::once("flotilla".to_owned()).chain(daemon.iter().cloned()).chain(args.map(str::to_owned)).collect()
}

/// How long the words of a convoy's name may be, before its tag.
const NAME_WORDS: usize = 40;

fn shell_word(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_=./:@,+".contains(c);
    if word.chars().all(plain) {
        return word.to_owned();
    }
    let quote = |word: &str| format!("'{}'", word.replace('\'', "'\\''"));
    match word.split_once('=') {
        Some((flag, value)) if flag.chars().all(plain) => format!("{flag}={}", quote(value)),
        _ => quote(word),
    }
}

/// The command that asks flotilla for a preview.
pub type Request = Vec<String>;

/// What a request came to: the preview, or why there is none.
type Answer = Result<Preview, String>;

/// One choice in the form: the person's, now or from the last start.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Chosen {
    values: Vec<String>,
    last_time: bool,
}

type Chosens = BTreeMap<String, Chosen>;

/// The choices one choice replaced, to put back.
#[derive(Clone, Debug)]
struct Replaced {
    before: Chosens,
    dropped: Vec<String>,
    reason: String,
}

/// What a person has chosen in one picker, and flotilla's answers about it. Everything it shows of
/// workflows and values is from an answer; [`Form::wants`] says what to ask next.
#[derive(Clone, Debug)]
pub struct Form {
    /// The daemon asked, as `flotilla`'s arguments.
    daemon: Vec<String>,
    origin: Option<String>,
    /// The project flotilla uses when none is chosen and the picker was opened in none.
    usual_project: Option<String>,
    /// The workflow flotilla would use were none asked for.
    usual_workflow: Option<String>,
    project: Option<String>,
    workflow: Option<String>,
    chosen: Chosens,
    /// The choices last started with are yet to be looked up, as the project isn't known.
    unread: bool,
    /// The choices made for the other workflows and projects of this picker.
    set_aside: BTreeMap<(String, String), Chosens>,
    replaced: Option<Replaced>,
    more: bool,
    options: bool,
    /// Its workspace holds more than the picker, so what it starts opens in one of its own.
    stays: bool,
    /// The row whose menu is open, and whether from its word in the sentence.
    row: Option<String>,
    at_word: bool,
    /// The trouble whose reasons are shown, by its text.
    why: Option<String>,
    /// Counts the times a text changed other than by its typing.
    texts: u64,
    answer: Option<(Request, Answer)>,
    /// The last preview flotilla gave, for the fields and options a newer request will have too.
    known: Option<Preview>,
    /// Answers to the present choices less one: what undoing it goes back to.
    undone: BTreeMap<Request, Answer>,
}

impl Form {
    /// The form of a picker opened at `origin`, with the workflow last started from there.
    pub fn new(origin: &Origin, memory: &Memory) -> Self {
        let last = memory.last(origin).map(str::to_owned);
        let origin = match origin {
            Origin::Project(project) => Some(project.clone()),
            Origin::Group(_) | Origin::Outside => None,
        };
        let mut form = Self {
            daemon: Vec::new(),
            origin,
            usual_project: None,
            usual_workflow: None,
            project: None,
            workflow: None,
            chosen: Chosens::new(),
            unread: true,
            set_aside: BTreeMap::new(),
            replaced: None,
            why: None,
            more: false,
            options: false,
            stays: false,
            row: None,
            at_word: false,
            texts: 0,
            answer: None,
            known: None,
            undone: BTreeMap::new(),
        };
        form.go(None, last, memory);
        form
    }

    /// Whether its workspace `stays` as it is when it starts something; true when that is news.
    pub fn set_stays(&mut self, stays: bool) -> bool {
        std::mem::replace(&mut self.stays, stays) != stays
    }

    /// Asks `daemon` from now on; true when it is another than before, whose
    /// answers no longer count.
    pub fn ask_at(&mut self, daemon: Vec<String>) -> bool {
        let moved = self.daemon != daemon;
        self.daemon = daemon;
        moved
    }

    /// What to ask flotilla next, or nothing: the present choices first, then what undoing one the
    /// screen offers to undo would give.
    pub fn wants(&self) -> Option<Request> {
        let present = self.request(None);
        let Some((asked, answer)) = &self.answer else { return Some(present) };
        if *asked != present {
            return Some(present);
        }
        let preview = answer.as_ref().ok()?;
        self.undoable(preview).into_iter().map(|key| self.request(Some(&key))).find(|request| !self.undone.contains_key(request))
    }

    /// Takes flotilla's answer to `request`: the preview document, or why there is none. One to
    /// choices changed since is dropped.
    pub fn answered(&mut self, request: Request, document: Result<&str, String>, memory: &Memory) {
        let answer = document.and_then(preview::read);
        if request == self.request(None) {
            if let Ok(preview) = &answer {
                self.known = Some(preview.clone());
                if self.project.is_none() {
                    self.usual_project = preview.field(PROJECT).and_then(Field::text);
                }
            }
            self.undone.clear();
            let known = answer.is_ok();
            self.answer = Some((request, answer));
            if known {
                self.settle(memory);
            }
        } else if self.settled().is_some_and(|preview| self.undoable(preview).iter().any(|key| request == self.request(Some(key)))) {
            self.undone.insert(request, answer);
        }
    }

    /// Has a workflow picked: the one held while flotilla has it, else flotilla's own for a start
    /// that names none.
    fn settle(&mut self, memory: &Memory) {
        let Some(workflows) = self.known.as_ref().and_then(Preview::workflows) else { return };
        let mut named = false;
        let has = |name: &String| workflows.options.iter().any(|offer| offer.value == *name) || self.usual_workflow.as_ref() == Some(name);
        match &self.workflow {
            Some(held) if has(held) && (!self.unread || self.project_name().is_none()) => return,
            Some(held) if has(held) => {}
            // It is gone: asked again without it, flotilla says its own.
            Some(_) => return self.go(self.project.clone(), None, memory),
            None => {
                let offered = workflows.options.iter().find(|offer| offer.offered == Some(true));
                named = workflows.text().is_some();
                self.usual_workflow = workflows.text().or_else(|| offered.map(|offer| offer.value.clone()));
            }
        }
        let asked = self.workflow.clone().or_else(|| self.usual_workflow.clone());
        self.go(self.project.clone(), asked, memory);
        // Naming what flotilla took by itself changes nothing else it said. Had it taken none, its
        // answer is about no workflow, and this one is yet to be asked about.
        if named && self.chosen.is_empty() {
            let request = self.request(None);
            if let Some((answered, _)) = &mut self.answer {
                *answered = request;
            }
        }
    }

    /// Asks again after flotilla could not answer.
    pub fn retry(&mut self) {
        self.answer = None;
    }

    pub fn choose_workflow(&mut self, workflow: &str, memory: &Memory) {
        self.go(self.project.clone(), Some(workflow.to_owned()), memory);
        self.more = false;
    }

    /// Chooses `value` for row `key`, or for one of several values turns it on or off. A choice it
    /// clashes with is dropped; [`Form::restore`] puts it back.
    pub fn choose(&mut self, key: &str, value: &str, memory: &Memory) -> Result<(), String> {
        if key == PROJECT {
            self.go(Some(value.to_owned()).filter(|project| Some(project) != self.origin.as_ref()), self.workflow.clone(), memory);
            return Ok(());
        }
        let field = self.known.as_ref().and_then(|known| known.field(key)).ok_or_else(|| format!("no field {key}"))?;
        let mut clashes = Vec::new();
        if let Some(option) = field.options.iter().find(|option| option.value == value) {
            if let Some(refused) = &option.refused {
                return Err(refused.clone());
            }
            clashes = option.clashes.clone();
        }
        let many = view::kind(field) == RowKind::Many;
        let dropped: Vec<String> = clashes.iter().flat_map(|clash| self.clashing(clash)).filter(|held| held != key).collect();
        let before = self.chosen.clone();
        for held in &dropped {
            self.chosen.remove(held);
        }
        let mut values = vec![value.to_owned()];
        if many {
            let mut held = self.chosen.remove(key).map(|chosen| chosen.values).unwrap_or_default();
            match held.iter().position(|held| held == value) {
                Some(at) => drop(held.remove(at)),
                None => held.append(&mut values),
            }
            values = held;
        }
        if !values.is_empty() {
            self.chosen.insert(key.to_owned(), Chosen { values, last_time: false });
        }
        self.replaced =
            clashes.into_iter().next().filter(|_| !dropped.is_empty()).map(|clash| Replaced { before, dropped, reason: clash.reason });
        self.row = None;
        self.texts += 1;
        Ok(())
    }

    /// The model chosen for the harness row `key`'s capability, and the harness flotilla says goes
    /// with it.
    fn goes_with(&self, key: &str) -> Option<(&str, &str)> {
        let model = format!("model={}", key.strip_prefix("harness=")?);
        let chosen = self.chosen.get(&model)?.values.first()?;
        let offer = self.known.as_ref()?.field(&model)?.options.iter().find(|offer| offer.value == *chosen)?;
        Some((chosen, offer.harness.as_deref()?))
    }

    /// The person's own choices `clash` is about.
    fn clashing(&self, clash: &Clash) -> Vec<String> {
        let Some(known) = &self.known else { return Vec::new() };
        let fields = known.fields.iter().filter(|field| field.name == clash.field && (clash.role.is_none() || field.role == clash.role));
        let mut keys: Vec<String> = fields.filter_map(Field::key).filter(|key| self.chosen.contains_key(key)).collect();
        keys.dedup();
        keys
    }

    /// `text` typed for row `key`; empty leaves it to flotilla.
    pub fn type_text(&mut self, key: &str, text: &str) {
        self.replaced = None;
        if text.trim().is_empty() {
            self.chosen.remove(key);
        } else {
            self.chosen.insert(key.to_owned(), Chosen { values: vec![text.to_owned()], last_time: false });
        }
    }

    /// Leaves row `key` to flotilla.
    pub fn undo(&mut self, key: &str, memory: &Memory) {
        if key == PROJECT {
            self.go(None, self.workflow.clone(), memory);
        }
        self.chosen.remove(key);
        self.replaced = None;
        self.row = None;
        self.texts += 1;
    }

    /// Puts back the choices the last one replaced.
    pub fn restore(&mut self) {
        if let Some(replaced) = self.replaced.take() {
            self.chosen = replaced.before;
            self.texts += 1;
        }
    }

    pub fn toggle_more(&mut self) {
        self.more = !self.more;
        self.row = None;
    }

    pub fn toggle_options(&mut self) {
        self.options = !self.options;
        self.row = None;
        self.more = false;
    }

    pub fn toggle_row(&mut self, key: &str) {
        self.open(key, false);
    }

    fn open(&mut self, key: &str, at_word: bool) {
        let held = self.row.as_deref() == Some(key) && self.at_word == at_word;
        self.row = (!held).then(|| key.to_owned());
        self.at_word = at_word;
        self.more = false;
    }

    /// Closes the menu that is open.
    pub fn close_menu(&mut self) {
        self.row = None;
        self.more = false;
    }

    /// Shows what stands behind the trouble that says `text`, or hides it again.
    pub fn toggle_why(&mut self, text: &str) {
        self.why = (self.why.as_deref() != Some(text)).then(|| text.to_owned());
    }

    /// Opens or closes row `key`'s menu at its word in the sentence, or the other options where the
    /// row is typed in.
    pub fn toggle_word(&mut self, key: &str) {
        let field = self.known.as_ref().and_then(|known| known.field(key));
        if field.is_some_and(|field| view::kind(field) == RowKind::Text) {
            self.close_menu();
            self.options = true;
            return;
        }
        self.open(key, true);
    }

    /// The start `message` makes: refused while flotilla has not said that the present choices
    /// would be admitted.
    pub fn start(&self, message: &str) -> Result<ConvoyStart, String> {
        let preview = self.settled().ok_or("flotilla has not said yet what this would use")?;
        if !preview.ready {
            return Err(preview.refusals.first().map_or("flotilla would refuse this", |refusal| refusal.said()).to_owned());
        }
        let start = self.written(message).ok_or("nothing is chosen to start")?;
        start.validate()?;
        Ok(start)
    }

    /// The start as chosen so far, whether or not flotilla would take it.
    fn written(&self, message: &str) -> Option<ConvoyStart> {
        let choices = self.choices(None);
        Some(ConvoyStart {
            harnesses: self.harnesses(&choices),
            project: self.project_name()?,
            workflow: self.workflow.clone()?,
            brief: message.to_owned(),
            choices,
        })
    }

    /// The start with `message` as a command to run.
    pub fn command(&self, message: &str) -> Option<String> {
        self.written(message).map(|start| start.command(&self.daemon))
    }

    /// Chooses what `start` did, as it was before it was started.
    pub fn fill(&mut self, start: &ConvoyStart, memory: &Memory) {
        self.go(Some(start.project.clone()), Some(start.workflow.clone()), memory);
        let choices = start.choices.0.iter();
        self.chosen = choices.map(|(key, values)| (key.clone(), Chosen { values: values.clone(), last_time: false })).collect();
        self.unread = false;
    }

    /// Goes to `workflow` in `project`, with the choices last made there: in this picker, else by
    /// the last start.
    fn go(&mut self, project: Option<String>, workflow: Option<String>, memory: &Memory) {
        if let (false, Some(project), Some(workflow)) = (self.unread, self.project_name(), self.workflow.clone()) {
            self.set_aside.insert((project, workflow), take(&mut self.chosen));
        }
        self.project = project;
        self.workflow = workflow;
        self.replaced = None;
        self.row = None;
        self.texts += 1;
        self.unread = self.project_name().is_none() || self.workflow.is_none();
        self.chosen = match (self.project_name(), &self.workflow) {
            (Some(project), Some(workflow)) => {
                let remembered = || {
                    let last = memory.choices(&project, workflow).0.into_iter();
                    last.map(|(key, values)| (key, Chosen { values, last_time: true })).collect()
                };
                self.set_aside.remove(&(project.clone(), workflow.clone())).unwrap_or_else(remembered)
            }
            _ => Chosens::new(),
        };
    }

    /// The project the start goes to: the one chosen, or `+` was pressed in, or flotilla's own.
    fn project_name(&self) -> Option<String> {
        self.project.clone().or_else(|| self.origin.clone()).or_else(|| self.usual_project.clone())
    }

    /// The person's choices, less `without`'s.
    fn choices(&self, without: Option<&str>) -> Choices {
        let own = self.chosen.iter().filter(|(key, _)| without != Some(key.as_str()));
        Choices(own.map(|(key, chosen)| (key.clone(), chosen.values.clone())).collect())
    }

    /// The harness that goes with each model in `choices` that has none there.
    fn harnesses(&self, choices: &Choices) -> Choices {
        let keys = choices.0.keys().filter_map(|key| Some(format!("harness={}", key.strip_prefix("model=")?)));
        let bare = keys.filter(|key| !choices.0.contains_key(key));
        Choices(
            bare.filter_map(|key| self.goes_with(&key).map(|(_, harness)| vec![harness.to_owned()]).map(|values| (key, values))).collect(),
        )
    }

    fn request(&self, without: Option<&str>) -> Request {
        let mut request = flotilla(&self.daemon, ["convoy", "preview", "--json"]);
        let project = self.project.as_ref().filter(|_| without != Some(PROJECT)).or(self.origin.as_ref());
        request.extend(project.map(|project| format!("--project={project}")));
        request.extend(self.workflow.as_ref().map(|workflow| format!("--workflow={workflow}")));
        // The title changes nothing else, so typing one asks nothing.
        let choices = self.choices(without).without(TITLE);
        request.extend(choices.with(&self.harnesses(&choices)).flags());
        request
    }

    /// The preview of the present choices, once flotilla has given it.
    fn settled(&self) -> Option<&Preview> {
        let (asked, answer) = self.answer.as_ref()?;
        answer.as_ref().ok().filter(|_| *asked == self.request(None))
    }

    fn own(&self, key: &str) -> bool {
        self.chosen.contains_key(key) || (key == PROJECT && self.project.is_some())
    }

    /// The person's choice `refusal` is of: a harness that goes with a model is there by the model.
    fn refused(&self, preview: &Preview, refusal: &Refusal) -> Option<String> {
        let key = preview.refused_field(refusal)?.key()?;
        match self.goes_with(&key).filter(|_| !self.own(&key)) {
            Some(_) => Some(key.replacen("harness=", "model=", 1)),
            None => Some(key).filter(|key| self.own(key)),
        }
    }

    /// The person's choices the screen offers to undo: the open row's, and those refused.
    fn undoable(&self, preview: &Preview) -> Vec<String> {
        let refused = preview.refusals.iter().filter_map(|refusal| self.refused(preview, refusal));
        self.row.iter().cloned().chain(refused).filter(|key| self.own(key)).collect()
    }
}

#[cfg(test)]
mod tests;
