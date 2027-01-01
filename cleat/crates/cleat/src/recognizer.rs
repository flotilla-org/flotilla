//! Opt-in application observations. Rules never participate in input admission.
use std::{
    collections::BTreeMap,
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use terminal_screen::{Node, NodeId, ScreenTree, Selector};

mod codex;

use cleat_protocol::{
    program_status::{ProgramKind, ProgramState, ProgramStatusRecord, ProgramStatusSource},
    recognizer::{Explanation, Inspect, Observation, Role, RoleKind},
};

pub const ENGINE_VERSION: &str = "0.1.0";
const IDLE_CONFIRMATION_MS: u64 = 100;
const IDLE_MAX_WAIT_MS: u64 = 700;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    id: String,
    revision: u64,
    min_engine: String,
    verified: Vec<String>,
    #[serde(default)]
    rule: Vec<toml::Spanned<toml::Value>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    select: String,
    role: Option<String>,
    state: Option<ProgramState>,
    kind: Option<RoleKind>,
    value: Option<Value>,
    /// What it matches moves by itself while the harness works: a change there is not output.
    #[serde(default)]
    animation: bool,
}
enum Value {
    Template(String),
    Capture(CaptureValue),
}
impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = toml::Value::deserialize(deserializer)?;
        match value {
            toml::Value::String(value) => Ok(Self::Template(value)),
            toml::Value::Table(_) => value.try_into().map(Self::Capture).map_err(serde::de::Error::custom),
            _ => Err(serde::de::Error::custom("value must be a template string or capture table")),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureValue {
    capture: String,
    /// Drop this many Unicode scalar values from each captured line.
    #[serde(default)]
    skip: usize,
    /// Remove screen padding, preserving blanks before a visible cursor.
    #[serde(default)]
    trim_padding: bool,
}
fn capture_value(spec: &CaptureValue, captures: &BTreeMap<String, String>, node: &Node, tree: &ScreenTree) -> Result<String, String> {
    let captured = captures.get(&spec.capture).ok_or_else(|| format!("capture {} is absent", spec.capture))?;
    if spec.trim_padding && captured != &node.text {
        return Err("trim_padding requires a capture of the whole matched node".into());
    }
    let first_row = node.bounds.row as usize;
    let cursors = tree.select("cursor").map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    for (index, line) in captured.split('\n').enumerate() {
        let mut text = line.chars().skip(spec.skip).collect::<String>();
        if spec.trim_padding {
            text.truncate(text.trim_end_matches(' ').len());
            if let Some(cursor) = cursors.iter().find(|c| {
                c.bounds.row as usize == first_row + index
                    && c.bounds.col >= node.bounds.col
                    && u32::from(c.bounds.col) < u32::from(node.bounds.col) + u32::from(node.bounds.width)
            }) {
                // Padding is indistinguishable from typed trailing blanks after the
                // cursor. Before the cursor it is observable input, even on an empty row.
                let skipped = line.chars().take(spec.skip).collect::<String>();
                let start_col = node.bounds.col as usize;
                let minimum =
                    (cursor.bounds.col as usize).saturating_sub(start_col + unicode_width::UnicodeWidthStr::width(skipped.as_str()));
                // Unicode width tables can differ from the VT for ambiguous-width
                // characters and emoji presentation selectors; exact cell widths
                // would require retaining the source grid with each capture.
                let count = unicode_width::UnicodeWidthStr::width(text.as_str());
                if minimum > count {
                    text.extend(std::iter::repeat_n(' ', minimum - count));
                }
            }
        }
        lines.push(text);
    }
    Ok(lines.join("\n"))
}
struct Rule {
    selector: Selector,
    declaration: Declaration,
}

/// A whole file is validated and compiled before it can be installed.
pub struct Rules {
    pub id: String,
    pub revision: u64,
    rules: Vec<Rule>,
}
impl Rules {
    pub fn parse(path: &Path, source: &str) -> Result<Self, String> {
        let error = |offset: usize, rule: Option<usize>, message: String| {
            let line = source[..offset.min(source.len())].bytes().filter(|b| *b == b'\n').count() + 1;
            format!("{}:{line}: rule {}: {message}", path.display(), rule.map(|r| (r + 1).to_string()).unwrap_or_else(|| "file".into()))
        };
        let file: File = toml::from_str(source).map_err(|e: toml::de::Error| {
            let offset = e.span().map_or(0, |s| s.start);
            error(offset, None, e.message().into())
        })?;
        if !valid_id(&file.id) {
            return Err(error(0, None, "id must contain only ASCII letters, digits, - or _".into()));
        }
        let minimum = semver::Version::parse(&file.min_engine).map_err(|e| error(0, None, e.to_string()))?;
        if minimum > semver::Version::parse(ENGINE_VERSION).unwrap() {
            return Err(error(0, None, "requires a newer recognizer engine".into()));
        }
        for verified in &file.verified {
            let Some((harness, range)) = verified.split_once(' ') else {
                return Err(error(0, None, "verified requires a harness and semver range".into()));
            };
            if harness.is_empty() {
                return Err(error(0, None, "empty harness".into()));
            }
            semver::VersionReq::parse(range).map_err(|e| error(0, None, e.to_string()))?;
        }
        let mut rules = Vec::new();
        for (index, declaration) in file.rule.into_iter().enumerate() {
            let offset = declaration.span().start;
            let fail = |message| error(offset, Some(index), message);
            let declaration: Declaration = declaration.into_inner().try_into().map_err(|e: toml::de::Error| fail(e.message().into()))?;
            if declaration.role.is_none() && declaration.state.is_none() && !declaration.animation {
                return Err(fail("a rule needs role, state or animation".into()));
            }
            if declaration.role.as_ref().is_some_and(|r| !valid_id(r)) {
                return Err(fail("invalid role".into()));
            }
            if declaration.kind.is_some() && declaration.state != Some(ProgramState::Blocked) {
                return Err(fail("kind requires blocked state".into()));
            }
            if let Some(Value::Template(value)) = &declaration.value {
                template(value, &BTreeMap::new(), false).map_err(fail)?;
            }
            let selector = Selector::parse(&declaration.select).map_err(|e| fail(e.to_string()))?;
            if let Some(value) = &declaration.value {
                let names = selector.capture_names().into_iter().map(|name| (name, String::new())).collect();
                match value {
                    Value::Template(value) => {
                        template(value, &names, true).map_err(fail)?;
                    }
                    Value::Capture(value) if !names.contains_key(&value.capture) => {
                        return Err(fail(format!("capture {} is absent", value.capture)))
                    }
                    Value::Capture(_) => {}
                }
            }
            rules.push(Rule { selector, declaration });
        }
        Ok(Self { id: file.id, revision: file.revision, rules })
    }
    pub fn into_recognizer(self) -> Box<dyn Recognizer> {
        if self.id == "codex" {
            Box::new(codex::Codex(self))
        } else {
            Box::new(self)
        }
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        let source = std::fs::read_to_string(path).map_err(|e| format!("{}:1: rule file: {e}", path.display()))?;
        Self::parse(path, &source)
    }
}
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn template(value: &str, captures: &BTreeMap<String, String>, strict: bool) -> Result<String, String> {
    let mut result = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        let Some(end) = rest[start + 1..].find('}') else {
            return Err("unclosed capture reference".into());
        };
        let name = &rest[start + 1..start + 1 + end];
        if !valid_id(name) {
            return Err("invalid capture reference".into());
        }
        match captures.get(name) {
            Some(text) => result.push_str(text),
            None if strict => return Err(format!("capture {name} is absent")),
            None => {}
        }
        rest = &rest[start + end + 2..];
    }
    if rest.contains('}') {
        return Err("unexpected closing brace".into());
    }
    result.push_str(rest);
    Ok(result)
}

/// Add-on files override bundled files by id. No command-name inference occurs.
pub fn addon_directory() -> Result<Option<PathBuf>, String> {
    resolve_addon_directory(cfg!(windows), |key| std::env::var_os(key))
}
fn resolve_addon_directory(windows: bool, lookup: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<Option<PathBuf>, String> {
    let path = if let Some(path) = lookup("CLEAT_RECOGNIZERS_DIR") {
        Some(PathBuf::from(path))
    } else if windows {
        lookup("APPDATA").map(|base| PathBuf::from(base).join("cleat/recognizers"))
    } else if let Some(base) = lookup("XDG_CONFIG_HOME") {
        Some(PathBuf::from(base).join("cleat/recognizers"))
    } else {
        lookup("HOME").map(|base| PathBuf::from(base).join(".config/cleat/recognizers"))
    };
    if path.as_ref().is_some_and(|path| !path.is_absolute()) {
        return Err("recognizer configuration directory must be absolute".into());
    }
    Ok(path)
}
pub(crate) fn selected_id(tags: &[String]) -> Result<Option<&str>, String> {
    let mut ids = tags.iter().filter_map(|tag| tag.strip_prefix("recognizer:"));
    let Some(id) = ids.next() else {
        return Ok(None);
    };
    if ids.next().is_some() {
        return Err("select exactly one recognizer".into());
    }
    if !valid_id(id) {
        return Err("invalid recognizer id".into());
    }
    Ok(Some(id))
}
pub fn load_selected(tags: &[String]) -> Result<Option<Rules>, String> {
    // Resolve configuration only for selected sessions.
    if selected_id(tags)?.is_none() {
        return Ok(None);
    }
    load_selected_in(tags, addon_directory()?.as_deref())
}
fn load_selected_in(tags: &[String], directory: Option<&Path>) -> Result<Option<Rules>, String> {
    let Some(id) = selected_id(tags)? else {
        return Ok(None);
    };
    let addon = directory.map(|directory| directory.join(format!("{id}.toml")));
    let addon = addon
        .map(|path| match std::fs::symlink_metadata(&path) {
            Ok(_) => Ok(Some(path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("{}: {error}", path.display())),
        })
        .transpose()?
        .flatten();
    let rules = if let Some(addon) = addon {
        Rules::load(&addon)?
    } else {
        match id {
            "claude-code" => {
                Rules::parse(Path::new("recognizers/claude-code.toml"), include_str!("../../../recognizers/claude-code.toml"))?
            }
            "codex" => Rules::parse(Path::new("recognizers/codex.toml"), include_str!("../../../recognizers/codex.toml"))?,
            "synthetic" => Rules::parse(Path::new("recognizers/synthetic.toml"), include_str!("../../../recognizers/synthetic.toml"))?,
            _ => {
                return Err(format!(
                    "recognizer {id} not found in {}",
                    directory.map(|path| path.display().to_string()).unwrap_or_else(|| "bundled recognizers (add-ons disabled)".into())
                ))
            }
        }
    };
    if rules.id != id {
        return Err("recognizer filename and id differ".into());
    }
    Ok(Some(rules))
}

/// Escape hatch for applications whose observations cannot be expressed by selectors.
/// Implementations return data; the engine attaches nodes only after successful evaluation.
pub trait Recognizer: Send {
    fn id(&self) -> &str;
    fn revision(&self) -> u64;
    /// Statically declared output roles, independent of the current observation.
    fn supported_roles(&self) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    fn evaluate(&mut self, tree: &ScreenTree, title: Option<&str>) -> Result<Observation, String>;
}
fn provenance(tree: &ScreenTree, mut id: NodeId) -> String {
    // Callers pass selector matches from this tree; their parent chain stays in the tree.
    loop {
        let node = tree.node(id).unwrap();
        if let Some(source) = node.attribute("provenance") {
            return source.into();
        }
        match node.parent() {
            Some(parent) => id = parent,
            None => return "screen".into(),
        }
    }
}
impl Recognizer for Rules {
    fn supported_roles(&self) -> std::collections::BTreeSet<String> {
        self.rules.iter().filter_map(|rule| rule.declaration.role.clone()).collect()
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn revision(&self) -> u64 {
        self.revision
    }
    fn evaluate(&mut self, tree: &ScreenTree, title: Option<&str>) -> Result<Observation, String> {
        let mut input = std::borrow::Cow::Borrowed(tree);
        if let Some(title) = title {
            let input = input.to_mut();
            // ScreenTree always contains its root, including when the screen is empty.
            let bounds = input.node(input.root()).unwrap().bounds;
            let mut node = Node::new("title", bounds, title);
            node.attributes.insert("provenance".into(), "title".into());
            input.add_node(input.root(), node).map_err(|e| e.to_string())?;
        }
        let mut observation = Observation::default();
        for (index, rule) in self.rules.iter().enumerate() {
            let mut matches = rule.selector.evaluate_with_captures(&input);
            if matches.iter().any(|m| provenance(&input, m.node) == "declared") {
                matches.retain(|m| provenance(&input, m.node) == "declared");
            }
            let mut explanation =
                Explanation { rule: index + 1, matched: !matches.is_empty(), captures: Vec::new(), provenance: Vec::new() };
            for matched in matches {
                // The selector returns ids from this input, which is unchanged during evaluation.
                let node = input.node(matched.node).unwrap();
                let source = provenance(&input, matched.node);
                let value = match &rule.declaration.value {
                    Some(Value::Template(value)) => template(value, &matched.captures, true)?,
                    Some(Value::Capture(value)) => capture_value(value, &matched.captures, node, &input)?,
                    None => node.text.clone(),
                };
                if let Some(role) = &rule.declaration.role {
                    let b = node.bounds;
                    observation.roles.push(Role {
                        role: role.clone(),
                        value,
                        col: b.col,
                        row: b.row,
                        width: b.width,
                        height: b.height,
                        provenance: source.clone(),
                        state: rule.declaration.state,
                        kind: rule.declaration.kind,
                    });
                }
                if rule.declaration.animation {
                    observation.animated.push((node.bounds.row, node.bounds.height));
                }
                if let Some(state) = rule.declaration.state {
                    observation.state = Some(state);
                    observation.kind = rule.declaration.kind.map(RoleKind::program_kind);
                    observation.source =
                        Some(if node.element == "title" { ProgramStatusSource::Title } else { ProgramStatusSource::Recognizer });
                    observation.visible = node.element != "title";
                }
                explanation.captures.push(matched.captures);
                explanation.provenance.push(source);
            }
            observation.explanations.push(explanation);
        }
        Ok(observation)
    }
}

/// Attach already evaluated roles to a fresh structural query snapshot.
pub(crate) fn attach_roles(tree: &mut ScreenTree, roles: &[Role]) -> Result<(), String> {
    let bounds = tree.node(tree.root()).unwrap().bounds;
    // Validate every rectangle before attaching anything, without cloning the tree.
    if roles
        .iter()
        .any(|role| !bounds.contains(terminal_screen::Rect { col: role.col, row: role.row, width: role.width, height: role.height }))
    {
        return Err("recognizer role lies outside query screen".into());
    }
    for role in roles {
        let mut node = Node::new(
            &role.role,
            terminal_screen::Rect { col: role.col, row: role.row, width: role.width, height: role.height },
            &role.value,
        );
        node.roles.insert(role.role.clone());
        node.attributes.insert("value".into(), role.value.clone());
        node.attributes.insert("provenance".into(), role.provenance.clone());
        if let Some(state) = role.state {
            node.attributes.insert("state".into(), state.as_str().into());
        }
        if let Some(kind) = role.kind {
            node.attributes.insert("kind".into(), kind.as_str().into());
        }
        tree.add_node(tree.root(), node).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(any(unix, test))]
struct Unavailable {
    id: String,
    error: String,
}
#[cfg(any(unix, test))]
impl Recognizer for Unavailable {
    fn id(&self) -> &str {
        &self.id
    }
    fn revision(&self) -> u64 {
        0
    }
    fn evaluate(&mut self, _: &ScreenTree, _: Option<&str>) -> Result<Observation, String> {
        Err(self.error.clone())
    }
}
/// The screen a recognizer reads, and when it must read it again: after output that
/// damaged rows or shows the cursor elsewhere, and after a resize. Live
/// sessions and [`check_fixture`] share the decision; a session may join reads that a
/// recording keeps apart. While the cursor is only hidden, the last reading stands.
///
/// A synchronized-output batch is one frame, however many reads it arrives in. Until the
/// program ends it, or the host ends one that was abandoned, a screen it changed is not read.
#[derive(Default)]
pub(crate) struct RecognizedScreen {
    generation: u64,
    /// The cursor of this generation; `None` where it was not seen.
    cursor: Option<cleat_protocol::vt::CursorState>,
    tree: Option<ScreenTree>,
}
impl RecognizedScreen {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
    /// Call after feeding output to `vt`. Returns whether it damaged rows, which a
    /// cursor move within a row does not.
    pub(crate) fn output_fed(&mut self, vt: &mut dyn crate::vt::VtEngine) -> Result<bool, String> {
        let Some(change) = vt.screen_change()? else {
            return Ok(false);
        };
        // Programs hide the cursor in a write of its own before they draw. That alone moves
        // nothing, and to read it would take the composer away until the next write.
        if change.damaged || (change.cursor.visible && self.cursor != Some(change.cursor)) {
            self.changed();
            self.cursor = Some(change.cursor);
        } else if !change.cursor.visible && self.tree.is_none() {
            // The tree will be read without the cursor, so showing it again is a change.
            self.cursor = None;
        }
        Ok(change.damaged)
    }
    /// The screen changed: read it again. A resize calls this itself.
    pub(crate) fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cursor = None;
        self.tree = None;
    }
    /// The current screen, read from `vt` once per generation; `None` while it is a frame
    /// that is not complete, when what was recognized last stands but is of an older screen.
    pub(crate) fn tree(&mut self, vt: &mut dyn crate::vt::VtEngine) -> Result<Option<&ScreenTree>, String> {
        if self.tree.is_none() && !vt.synchronized_output_active()? {
            self.tree = Some(vt.recognition_tree(self.generation)?);
        }
        Ok(self.tree.as_ref())
    }
    /// Whether the current screen has been read.
    pub(crate) fn is_read(&self) -> bool {
        self.tree.is_some()
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct OutputDigest {
    /// Every row's text.
    text: u64,
    /// The text without what animates or is being typed.
    output: u64,
}
fn output_digest(tree: &ScreenTree, observation: &Observation) -> OutputDigest {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let own =
        observation.roles.iter().filter(|role| matches!(role.role.as_str(), "composer" | "status")).map(|role| (role.row, role.height));
    let own: Vec<_> = own.chain(observation.animated.iter().copied()).collect();
    let (mut all, mut output) = (DefaultHasher::new(), DefaultHasher::new());
    for row in tree.select("row").unwrap_or_default() {
        let text = row.text.trim_end();
        if text.is_empty() {
            continue;
        }
        text.hash(&mut all);
        if !own.iter().any(|(first, height)| (*first..first + height).contains(&row.bounds.row)) {
            text.hash(&mut output);
        }
    }
    OutputDigest { text: all.finish(), output: output.finish() }
}
/// One instance per session. Time is injected as monotonic milliseconds.
pub struct Engine {
    recognizer: Box<dyn Recognizer>,
    key: Option<(u64, Option<String>)>,
    pub inspect: Inspect,
    pending: Option<(u64, u64, u8)>,
    state: Option<ProgramState>,
    last_status: Option<(ProgramState, Option<ProgramKind>, ProgramStatusSource)>,
    candidate: Observation,
    output: Option<OutputDigest>,
    output_changed: bool,
}
impl Engine {
    #[cfg(unix)]
    pub(crate) fn load_for_adoption(tags: &[String]) -> Option<Self> {
        Self::from_adoption_result(tags, load_selected(tags))
    }
    #[cfg(any(unix, test))]
    fn from_adoption_result(tags: &[String], loaded: Result<Option<Rules>, String>) -> Option<Self> {
        match loaded {
            Ok(rules) => rules.map(|rules| Self::new(rules.into_recognizer())),
            Err(error) => {
                let id = tags.iter().find_map(|tag| tag.strip_prefix("recognizer:")).unwrap_or("unknown").into();
                let mut engine = Self::new(Box::new(Unavailable { id, error: error.clone() }));
                engine.observation_error(error);
                Some(engine)
            }
        }
    }
    pub(crate) fn observation_error(&mut self, error: String) {
        self.inspect.error = Some(error);
        self.candidate = Observation::default();
        self.inspect.observation = Observation::default();
        self.pending = None;
        self.last_status = None;
    }
    pub fn new(recognizer: Box<dyn Recognizer>) -> Self {
        let inspect =
            Inspect { id: recognizer.id().into(), revision: recognizer.revision(), error: None, observation: Observation::default() };
        Self {
            recognizer,
            key: None,
            inspect,
            pending: None,
            state: None,
            last_status: None,
            candidate: Observation::default(),
            output: None,
            output_changed: false,
        }
    }
    pub(crate) fn supported_roles(&self) -> std::collections::BTreeSet<String> {
        self.recognizer.supported_roles()
    }
    /// Whether the screen changed since the last call other than by animation or by typing
    /// into the composer. The first screen is where it starts from.
    pub fn take_output_changed(&mut self) -> bool {
        std::mem::take(&mut self.output_changed)
    }
    pub fn stop_confirmations(&mut self) {
        self.pending = None;
    }
    pub fn needs_update(&self, generation: u64, title: Option<&str>, now: u64) -> bool {
        self.key.as_ref().is_none_or(|(old, old_title)| *old != generation || old_title.as_deref() != title)
            || self.deadline().is_some_and(|deadline| now >= deadline)
    }
    pub fn deadline(&self) -> Option<u64> {
        self.pending.map(|(start, last, _)| (last + IDLE_CONFIRMATION_MS).min(start + IDLE_MAX_WAIT_MS))
    }
    /// Returns a status only on a confirmed change. Repeated frames reuse the cached observation.
    pub fn evaluate(&mut self, tree: &mut ScreenTree, title: Option<&str>, now: u64) -> Option<ProgramStatusRecord> {
        let key = (tree.generation, title.map(str::to_owned));
        let evaluated = self.key.as_ref() != Some(&key);
        if evaluated {
            self.key = Some(key);
            match catch_unwind(AssertUnwindSafe(|| self.recognizer.evaluate(tree, title))) {
                Ok(Ok(observation)) => {
                    self.candidate = observation;
                    self.inspect.error = None;
                }
                result => {
                    self.inspect.error = Some(match result {
                        Ok(Err(error)) => error,
                        _ => "recognizer panicked".into(),
                    });
                    self.candidate = Observation::default();
                    self.pending = None;
                }
            }
        }
        // A failed evaluation has marked nothing, so it says nothing about output.
        if evaluated && self.inspect.error.is_none() {
            let output = output_digest(tree, &self.candidate);
            // A cursor that is shown again brings the composer back: the same text, counted
            // differently, is not output.
            self.output_changed |=
                self.output.replace(output).is_some_and(|before| before.text != output.text && before.output != output.output);
        }
        let observation = &self.candidate;
        if !observation.roles.is_empty() {
            // Retry attachment errors on cached observations without clearing evaluation errors.
            self.inspect.error = None;
        }
        if let Err(error) = attach_roles(tree, &observation.roles) {
            self.inspect.error = Some(error);
        }
        self.inspect.observation = observation.clone();
        let next = observation.state;
        if next.is_none() {
            // The session clears inferred records; retain the last confirmed state
            // so a temporary observation gap cannot bypass working-to-idle debounce.
            self.pending = None;
            self.last_status = None;
            return None;
        }
        if next != Some(ProgramState::Idle) || self.state != Some(ProgramState::Working) || observation.visible {
            self.pending = None;
        } else {
            let pending = self.pending.get_or_insert((now, now, 1));
            if now >= pending.1 + IDLE_CONFIRMATION_MS {
                pending.1 = now;
                pending.2 += 1;
            }
            if pending.2 < 3 && now < pending.0 + IDLE_MAX_WAIT_MS {
                return None;
            }
            self.pending = None;
        }
        self.state = next;
        let status = next.map(|state| (state, observation.kind, observation.source.unwrap_or(ProgramStatusSource::Recognizer)));
        if status == self.last_status {
            return None;
        }
        self.last_status = status;
        next.map(|state| ProgramStatusRecord {
            id: String::new(),
            source: observation.source.unwrap_or(ProgramStatusSource::Recognizer),
            state,
            kind: observation.kind,
            progress: None,
            app: self.inspect.id.clone(),
            msg: String::new(),
            title: String::new(),
            since: now,
        })
    }
}

/// Convert the shared render contract without importing a VT backend.
pub fn screen_grid(
    update: &cleat_protocol::provider::TerminalRenderUpdate,
    generation: u64,
) -> Result<terminal_screen::ScreenGrid, String> {
    use cleat_protocol::provider::{TerminalCellFlags as Flags, TerminalCellWidth, TerminalCursorStyle};
    use terminal_screen::*;

    if update.cols == 0 || update.rows == 0 {
        return Err("recognizer screen dimensions must be nonzero".into());
    }
    let mut cells = vec![Cell::default(); usize::from(update.cols) * usize::from(update.rows)];
    let mut metadata = vec![RowMetadata::default(); usize::from(update.rows)];
    for row in update.ops.iter().flat_map(|op| &op.rows) {
        let metadata = metadata.get_mut(usize::from(row.row)).ok_or("recognizer render row lies outside screen")?;
        let start = usize::from(row.row) * usize::from(update.cols);
        if row.cells.len() > usize::from(update.cols) {
            return Err("recognizer render row exceeds screen columns".into());
        }
        let targets = cells.get_mut(start..start + row.cells.len()).ok_or("recognizer render cells lie outside screen")?;
        *metadata = RowMetadata {
            soft_wrap: row.wrap,
            wrap_continuation: row.wrap_continuation,
            semantic_prompt: match row.semantic_prompt {
                1 => SemanticPrompt::Prompt,
                2 => SemanticPrompt::Continuation,
                _ => SemanticPrompt::None,
            },
        };
        for (target, cell) in targets.iter_mut().zip(&row.cells) {
            let style = &cell.style;
            let flags = style.flags;
            *target = Cell {
                grapheme: cell.graphemes.iter().filter_map(|cp| char::from_u32(*cp)).collect(),
                width: match style.width {
                    TerminalCellWidth::Narrow => CellWidth::Narrow,
                    TerminalCellWidth::Wide => CellWidth::Wide,
                    TerminalCellWidth::SpacerTail => CellWidth::SpacerTail,
                    TerminalCellWidth::SpacerHead => CellWidth::SpacerHead,
                },
                semantic: match style.semantic {
                    1 => SemanticContent::Input,
                    2 => SemanticContent::Prompt,
                    _ => SemanticContent::Output,
                },
                style: Style {
                    fg: Rgb(style.resolved_fg.r, style.resolved_fg.g, style.resolved_fg.b),
                    bg: Rgb(style.resolved_bg.r, style.resolved_bg.g, style.resolved_bg.b),
                    bold: flags.contains(Flags::BOLD),
                    faint: flags.contains(Flags::FAINT),
                    inverse: flags.contains(Flags::INVERSE),
                    invisible: flags.contains(Flags::INVISIBLE),
                    italic: flags.contains(Flags::ITALIC),
                    blink: flags.contains(Flags::BLINK),
                    strikethrough: flags.contains(Flags::STRIKETHROUGH),
                    overline: flags.contains(Flags::OVERLINE),
                    underline_style: style.underline_style,
                    protected: style.protected,
                    hyperlink: (!style.hyperlink_uri.is_empty()).then(|| String::from_utf8_lossy(&style.hyperlink_uri).into_owned()),
                    ..Style::default()
                },
            };
        }
    }
    ScreenGrid::new(
        update.cols,
        update.rows,
        cells,
        metadata,
        Cursor {
            col: update.cursor.col,
            row: update.cursor.row,
            visible: update.cursor.visible,
            blinking: update.cursor.blink,
            wide_tail: update.cursor.wide_tail,
            style: match update.cursor.style {
                TerminalCursorStyle::Bar => CursorStyle::Bar,
                TerminalCursorStyle::Block => CursorStyle::Block,
                TerminalCursorStyle::Underline => CursorStyle::Underline,
                TerminalCursorStyle::BlockHollow => CursorStyle::Hollow,
            },
            // Current cleat render snapshots do not expose password-input state.
            password_input: false,
        },
        generation,
    )
    .map_err(|error| error.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub marker: Vec<MarkerExpectation>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkerExpectation {
    pub name: String,
    /// Exact role/value list, in rule and document order. Empty means absent.
    #[serde(default)]
    pub role: Vec<ExpectedRole>,
    pub state: Option<ProgramState>,
    pub source: Option<ProgramStatusSource>,
    #[serde(default)]
    pub agree_osc: bool,
    #[serde(default)]
    pub contains: Vec<String>,
    /// `send --if` selectors that must admit a send at this marker.
    #[serde(default)]
    pub guards: Vec<String>,
}
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExpectedRole {
    pub role: String,
    pub value: String,
    pub state: Option<ProgramState>,
    pub kind: Option<RoleKind>,
}

/// Library equivalent of replay: use the real VT parser with no pacing or side effects.
/// Expectations next to the cast are checked at named asciicast marker events.
pub fn check_fixture(
    cast: &Path,
    expectations: &Path,
    engine: &mut dyn crate::vt::VtEngine,
    recognizer: Box<dyn Recognizer>,
) -> Result<(), String> {
    use crate::asciicast::{decode_event, decode_header, EventCode};
    let data = std::fs::read_to_string(cast).map_err(|e| e.to_string())?;
    let mut lines = data.lines();
    let header = decode_header(lines.next().ok_or("empty cast")?)?;
    engine.resize(header.cols, header.rows)?;
    let source = std::fs::read_to_string(expectations).map_err(|e| e.to_string())?;
    let fixture: Fixture = toml::from_str(&source).map_err(|e| format!("{}: {e}", expectations.display()))?;
    let mut pending = BTreeMap::new();
    for marker in fixture.marker {
        let name = marker.name.clone();
        if pending.insert(name.clone(), marker).is_some() {
            return Err(format!("duplicate expectation {name}"));
        }
    }
    let mut recognizer = Engine::new(recognizer);
    let mut time = std::time::Duration::ZERO;
    let mut screen = RecognizedScreen::default();
    // The last complete frame, with its roles.
    let mut annotated = None;
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let event = decode_event(line, &mut time)?;
        match event.code {
            EventCode::Output => {
                engine.feed(event.data.as_bytes())?;
                screen.output_fed(engine)?;
            }
            EventCode::Resize => {
                let (cols, rows) = event.data.split_once('x').ok_or("invalid cast resize")?;
                engine.resize(cols.parse().map_err(|_| "invalid cast columns")?, rows.parse().map_err(|_| "invalid cast rows")?)?;
                screen.changed();
            }
            _ => {}
        }
        if let Some(tree) = screen.tree(engine)? {
            let annotated = annotated.insert(tree.clone());
            recognizer.evaluate(annotated, engine.title().as_deref(), event.time.as_millis() as u64);
        }
        if let Some(error) = &recognizer.inspect.error {
            return Err(format!("{}: {error}", cast.display()));
        }
        if event.code == EventCode::Marker {
            let expected = pending.remove(&event.data).ok_or_else(|| format!("{}: unexpected marker {}", cast.display(), event.data))?;
            let annotated = annotated
                .as_ref()
                .filter(|_| screen.is_read())
                .ok_or_else(|| format!("{} marker {}: its frame is not complete", cast.display(), event.data))?;
            let actual = recognizer
                .inspect
                .observation
                .roles
                .iter()
                .map(|r| ExpectedRole { role: r.role.clone(), value: r.value.clone(), state: r.state, kind: r.kind })
                .collect::<Vec<_>>();
            // Marker states compare the last confirmed, debounced engine state.
            // The observation may carry a newer candidate while idle is pending.
            if expected.agree_osc {
                let reports = engine.program_status().ok_or("VT does not expose program reports")?;
                let report = reports.iter().find(|r| r.app == recognizer.inspect.id).ok_or("missing matching OSC report")?;
                if Some(report.state) != recognizer.state || report.kind != recognizer.inspect.observation.kind {
                    return Err(format!(
                        "{} marker {}: OSC disagreement: {report:?}, inferred {:?}",
                        cast.display(),
                        event.data,
                        recognizer.inspect.observation
                    ));
                }
            }
            if actual.len() != expected.role.len()
                || actual.iter().zip(&expected.role).any(|(a, e)| {
                    a.role != e.role || a.value != e.value || a.kind != e.kind || e.state.is_some_and(|state| a.state != Some(state))
                })
                || expected.contains.iter().any(|text| !annotated.node(annotated.root()).unwrap().text.contains(text))
                || expected.state.is_some_and(|state| Some(state) != recognizer.state)
                || expected.source.is_some_and(|source| Some(source) != recognizer.inspect.observation.source)
            {
                return Err(format!(
                    "{} marker {}: expected {expected:?}, got {actual:?}, state {:?}, source {:?}",
                    cast.display(),
                    event.data,
                    recognizer.state,
                    recognizer.inspect.observation.source
                ));
            }
            // Guards see the tree a guarded send sees: `evaluate` attached the
            // roles to `annotated`. Every referenced role must be present, as when
            // the guard is the evidence that clears an open controller fence.
            for guard in &expected.guards {
                let selector =
                    terminal_screen::Selector::parse(guard).map_err(|e| format!("{}: guard {guard}: {e}", expectations.display()))?;
                crate::host::submission::evaluate_selector(&selector, annotated, true)
                    .map_err(|e| format!("{} marker {}: guard {guard} refused: {} ({})", cast.display(), event.data, e.reason, e.error))?;
            }
        }
    }
    if !pending.is_empty() {
        return Err(format!("unseen fixture markers: {:?}", pending.keys().collect::<Vec<_>>()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use terminal_screen::Rect;

    use super::*;
    fn rules(body: &str) -> Rules {
        Rules::parse(Path::new("test.toml"), &format!("id='test'\nrevision=1\nmin_engine='0.1.0'\nverified=['test ^1']\n{body}")).unwrap()
    }
    fn tree(generation: u64) -> ScreenTree {
        ScreenTree::from_root(generation, Node::new("screen", Rect { col: 0, row: 0, width: 80, height: 24 }, ""))
    }
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn the_screen_is_read_again_only_when_cells_or_the_cursor_changed() {
        use crate::vt::VtEngine;
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(20, 5);
        let mut screen = RecognizedScreen::default();
        vt.feed(b"\x1b[Hdraft").unwrap();
        assert!(screen.output_fed(&mut vt).unwrap());
        screen.tree(&mut vt).unwrap();
        for (output, damaged, read_again) in [
            ("\x1b[3C", false, true),
            ("\x1b[6n", false, false),
            // It goes elsewhere and comes back within one read.
            ("\x1b[?25l\x1b[H\x1b[1;9H\x1b[?25h", false, false),
            ("\x1b[?25l", false, false),
            ("\x1b[?25h", false, false),
            ("\x1b[?25l\x1b[3G", false, false),
            ("\x1b[?25h", false, true),
            // The engine damages the rows a cursor leaves and enters.
            ("\x1b[2;1H", true, true),
            ("x", true, true),
        ] {
            let before = screen.generation();
            vt.feed(output.as_bytes()).unwrap();
            assert_eq!(screen.output_fed(&mut vt).unwrap(), damaged, "{output:?}");
            assert_eq!(screen.generation() != before, read_again, "{output:?}");
            let shown = vt.screen_grid().unwrap().cursor;
            if shown.visible {
                let cursor = screen.tree(&mut vt).unwrap().unwrap().select("cursor").unwrap()[0].bounds;
                assert_eq!((cursor.col, cursor.row), (shown.col, shown.row), "{output:?}");
            }
        }
    }
    // The session may first read the screen after the cursor was hidden, as when a recognizer
    // is set then. Showing the cursor where it was must still bring it into the tree.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_cursor_hidden_before_the_first_reading_is_read_when_shown() {
        use crate::vt::VtEngine;
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(20, 5);
        let mut screen = RecognizedScreen::default();
        for output in ["draft", "\x1b[?25l"] {
            vt.feed(output.as_bytes()).unwrap();
            screen.output_fed(&mut vt).unwrap();
        }
        assert!(screen.tree(&mut vt).unwrap().unwrap().select("cursor").unwrap().is_empty());
        vt.feed(b"\x1b[?25h").unwrap();
        screen.output_fed(&mut vt).unwrap();
        assert_eq!(screen.tree(&mut vt).unwrap().unwrap().select("cursor").unwrap().len(), 1);
    }
    // The composer's rows are not output while the cursor is in them. Neither hiding the
    // cursor in a read of its own nor showing it in one makes its draft output.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_cursor_that_comes_or_goes_is_not_output() {
        use crate::vt::VtEngine;
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(20, 5);
        let mut screen = RecognizedScreen::default();
        let mut engine = Engine::new(Box::new(rules("[[rule]]\nselect='row:has(cursor)'\nrole='composer'")));
        for (output, composers, changed) in [
            ("answer\r\ndraft", 1, false),
            ("\x1b[?25l", 1, false),
            ("s\x1b[?25h", 1, false),
            ("\x1b[?25l\x1b[Hanother\x1b[2;7H", 0, true),
            ("\x1b[?25h", 1, false),
        ] {
            vt.feed(output.as_bytes()).unwrap();
            screen.output_fed(&mut vt).unwrap();
            engine.evaluate(&mut screen.tree(&mut vt).unwrap().unwrap().clone(), None, 0);
            assert_eq!(engine.inspect.observation.roles.len(), composers, "{output:?}");
            assert_eq!(engine.take_output_changed(), changed, "{output:?}");
        }
    }
    // A synchronized-output batch is one frame. Read in parts it is not recognized until it ends,
    // by the program or, where that abandoned it, by the host.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_frame_is_read_once_it_is_complete() {
        use crate::vt::VtEngine;
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(20, 5);
        let mut screen = RecognizedScreen::default();
        let mut feed = |output: &str, vt: &mut crate::vt::ghostty::GhosttyVtEngine| {
            vt.feed(output.as_bytes()).unwrap();
            screen.output_fed(vt).unwrap();
            let text = screen.tree(vt).unwrap().map(|tree| tree.node(tree.root()).unwrap().text.trim_end().to_owned());
            assert_eq!(screen.is_read(), text.is_some());
            text
        };
        assert_eq!(feed("one", &mut vt).as_deref(), Some("one"));
        assert_eq!(feed("\x1b[?2026h\x1b[?25l", &mut vt).as_deref(), Some("one"), "nothing is drawn yet");
        assert_eq!(feed("\rtwo", &mut vt), None);
        assert_eq!(feed("\x1b[?25h", &mut vt), None);
        assert_eq!(feed("\x1b[?2026l", &mut vt).as_deref(), Some("two"));
        assert_eq!(feed("\x1b[?2026h\rsix", &mut vt), None);
        vt.end_synchronized_output().unwrap();
        assert_eq!(feed("", &mut vt).as_deref(), Some("six"));
    }
    // A cached observation can attach again after a caller supplies valid geometry.
    #[test]
    fn cached_role_attachment_recovers_without_clearing_evaluation_errors() {
        let mut engine = Engine::new(Box::new(rules("[[rule]]\nselect='screen'\nrole='composer'")));
        engine.evaluate(&mut tree(1), None, 0);
        let mut small = ScreenTree::from_root(1, Node::new("screen", Rect { col: 0, row: 0, width: 1, height: 1 }, ""));
        engine.evaluate(&mut small, None, 0);
        assert!(engine.inspect.error.is_some());
        let mut recovered = tree(1);
        engine.evaluate(&mut recovered, None, 0);
        assert!(engine.inspect.error.is_none());
        assert_eq!(recovered.select("composer").unwrap().len(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn broken_addon_symlink_does_not_fall_back_to_bundled_rules() {
        let temp = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(temp.path().join("missing.toml"), temp.path().join("synthetic.toml")).unwrap();
        assert!(load_selected_in(&["recognizer:synthetic".into()], Some(temp.path())).is_err());
    }
    fn line(tree: &mut ScreenTree, text: &str, source: &str) {
        let mut node = Node::new("row", Rect { col: 0, row: 0, width: 80, height: 1 }, text);
        node.attributes.insert("provenance".into(), source.into());
        tree.add_node(tree.root(), node).unwrap();
    }
    // Whole-file validation rejects malformed declarations before any rule is available.
    // The generated cases cross syntax, version, selector, schema, template and state boundaries.
    #[test]
    fn invalid_files_are_atomic_and_located() {
        let valid = "id='test'\nrevision=1\nmin_engine='0.1.0'\nverified=[]\n";
        for body in [
            "[[rule]]\nselect='['\nrole='composer'",
            "[[rule]]\nselect='row'\nkind='auth'",
            "[[rule]]\nselect='row'\nrole='bad role'",
            "[[rule]]\nselect='row'\nrole='composer'\nvalue='{unclosed'",
            "[[rule]]\nselect='row'\nrole='composer'\nunknown=true",
            "[[rule]]\nselect='row'\nrole='composer'\nvalue={capture='missing'}",
            "[[rule]]\nselect='row:matches(/(?P<input>.*)/)'\nrole='composer'\nvalue={capture='input', typo=true}",
        ] {
            let error = Rules::parse(Path::new("broken.toml"), &format!("{valid}{body}")).err().unwrap();
            assert!(error.contains("broken.toml:") && error.contains("rule"), "{error}");
        }
        for source in [
            valid.replace("0.1.0", "99.0.0"),
            valid.replace("verified=[]", "verified=['missing-range']"),
            valid.replace("id='test'", "id='../escape'"),
        ] {
            assert!(Rules::parse(Path::new("broken.toml"), &source).is_err());
        }
    }
    // Named captures become values; declared regions win and unmatched roles remain absent.
    #[test]
    fn captures_roles_provenance_and_explain_share_the_tree() {
        let rules = rules("[[rule]]\nselect='row:matches(/Draft: (?P<draft>.*)/)'\nrole='composer'\nvalue='{draft}'\n[[rule]]\nselect='row:has-text(\"Absent\")'\nrole='dialog'");
        let mut engine = Engine::new(Box::new(rules));
        let mut screen = tree(1);
        line(&mut screen, "Draft: inferred", "graph");
        line(&mut screen, "Draft: chosen", "declared");
        engine.evaluate(&mut screen, None, 0);
        assert_eq!(screen.select("composer").unwrap().iter().map(|n| n.attribute("value").unwrap()).collect::<Vec<_>>(), ["chosen"]);
        assert!(screen.select("dialog").unwrap().is_empty());
        let explain = &engine.inspect.observation.explanations;
        assert_eq!(explain[0].captures[0]["draft"], "chosen");
        assert_eq!(explain[0].provenance, ["declared"]);
        assert!(!explain[1].matched);
    }
    // Only a changed screen generation or title invokes recognizers; timer confirmations reuse observations.
    #[test]
    fn generation_cache_and_title_debounce() {
        let rules = rules(
            "[[rule]]\nselect='title:has-text(\"Working\")'\nstate='working'\n[[rule]]\nselect='title:has-text(\"Ready\")'\nstate='idle'",
        );
        let mut engine = Engine::new(Box::new(rules));
        assert_eq!(engine.evaluate(&mut tree(1), Some("Working"), 0).unwrap().source, ProgramStatusSource::Title);
        assert!(engine.evaluate(&mut tree(1), Some("Ready"), 10).is_none());
        assert!(!engine.needs_update(1, Some("Ready"), 109));
        assert!(engine.evaluate(&mut tree(1), Some("Ready"), 109).is_none());
        assert!(engine.evaluate(&mut tree(1), Some("Ready"), 110).is_none());
        assert!(engine.evaluate(&mut tree(1), Some("Ready"), 209).is_none());
        assert_eq!(engine.evaluate(&mut tree(1), Some("Ready"), 210).unwrap().state, ProgramState::Idle);
        assert!(!engine.needs_update(1, Some("Ready"), 1000));
        assert!(engine.needs_update(2, Some("Ready"), 1000));
    }
    // A blocked or visibly idle screen bypasses title debounce; interrupted idle cancels pending work.
    #[test]
    fn visible_states_and_interrupted_idle() {
        for state in ["idle", "blocked"] {
            let mut engine = Engine::new(Box::new(rules(&format!(
                "[[rule]]\nselect='title'\nstate='working'\n[[rule]]\nselect='row'\nstate='{state}'"
            ))));
            engine.evaluate(&mut tree(1), Some("busy"), 0);
            let mut screen = tree(2);
            line(&mut screen, "Visible", "graph");
            assert!(engine.evaluate(&mut screen, Some("busy"), 1).is_some());
            assert!(engine.deadline().is_none());
        }
        let mut engine = Engine::new(Box::new(rules(
            "[[rule]]\nselect='title:has-text(\"busy\")'\nstate='working'\n[[rule]]\nselect='title:has-text(\"idle\")'\nstate='idle'",
        )));
        engine.evaluate(&mut tree(0), Some("busy"), 0);
        engine.evaluate(&mut tree(0), Some("idle"), 1);
        engine.evaluate(&mut tree(0), Some("busy"), 50);
        assert!(engine.deadline().is_none());
        engine.evaluate(&mut tree(0), Some("idle"), 100);
        assert_eq!(engine.evaluate(&mut tree(0), Some("idle"), 800).unwrap().state, ProgramState::Idle);
    }
    struct Fault {
        panic: bool,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Recognizer for Fault {
        fn id(&self) -> &str {
            "fault"
        }
        fn revision(&self) -> u64 {
            1
        }
        fn evaluate(&mut self, _: &ScreenTree, _: Option<&str>) -> Result<Observation, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.panic {
                panic!("fixture fault");
            }
            Err("fixture error".into())
        }
    }
    // Both Rust escape-hatch errors and unwinding panics become inspect errors, once per generation.
    #[test]
    fn faults_are_isolated_and_cached() {
        for panic in [false, true] {
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut engine = Engine::new(Box::new(Fault { panic, calls: calls.clone() }));
            for _ in 0..3 {
                assert!(engine.evaluate(&mut tree(0), None, 0).is_none());
            }
            assert!(engine.inspect.error.is_some());
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            engine.evaluate(&mut tree(1), None, 0);
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        }
    }
    // #352: all recorded markers specify the same composer/value contract at
    // both sizes, with working and approval roles and resize history exclusion.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn codex_recorded_casts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recognizers");
        let prefixes = ["codex", "auth", "v0179-startup", "v0179-trust", "v0179-signin", "v0179-login", "v0179-prompts", "v0179-turn"];
        for prefix in prefixes {
            assert_eq!(
                std::fs::read(root.join(format!("fixtures/codex/{prefix}-80x24.toml"))).unwrap(),
                std::fs::read(root.join(format!("fixtures/codex/{prefix}-120x40.toml"))).unwrap()
            );
        }
        for name in prefixes.iter().flat_map(|prefix| ["80x24", "120x40"].map(|size| format!("{prefix}-{size}"))) {
            let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(80, 24);
            check_fixture(
                &root.join(format!("fixtures/codex/{name}.cast")),
                &root.join(format!("fixtures/codex/{name}.toml")),
                &mut vt,
                Rules::load(&root.join("codex.toml")).unwrap().into_recognizer(),
            )
            .unwrap();
        }
    }
    // #312 recordings have no markers: append a checkpoint to temporary copies
    // so their final plain draft is checked with the same VT replay contract.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn codex_osc133_seed_casts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let temp = tempfile::tempdir().unwrap();
        let expectations = temp.path().join("expected.toml");
        std::fs::write(
            &expectations,
            r#"[[marker]]
name = "final"
state = "idle"
role = [{ role = "composer", value = "draft probe" }, { role = "status", value = "", state = "idle" }]
"#,
        )
        .unwrap();
        for name in ["normal", "inline"] {
            let source =
                std::fs::read_to_string(root.join(format!("docs/design/semantic-prompt-evidence/osc133-codex-{name}.cast"))).unwrap();
            let cast = temp.path().join("seed.cast");
            std::fs::write(&cast, format!("{source}\n[0, \"m\", \"final\"]\n")).unwrap();
            let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(120, 40);
            check_fixture(&cast, &expectations, &mut vt, Rules::load(&root.join("recognizers/codex.toml")).unwrap().into_recognizer())
                .unwrap();
        }
    }
    // Replay uses the real VT parser, checking presence and absence at recording markers.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn synthetic_cast_fixture() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recognizers");
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(40, 5);
        check_fixture(
            &root.join("fixtures/synthetic/basic.cast"),
            &root.join("fixtures/synthetic/basic.toml"),
            &mut vt,
            Box::new(Rules::load(&root.join("synthetic.toml")).unwrap()),
        )
        .unwrap();
        // Each generated invalid expectation must fail through the public harness.
        let source = std::fs::read_to_string(root.join("fixtures/synthetic/basic.toml")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        for invalid in [
            source.replace("hello", "wrong"),
            source.replace("name = \"draft\"", "name = \"unseen\""),
            format!("{source}\n[[marker]]\nname='draft'\n"),
        ] {
            let path = temp.path().join("expectations.toml");
            std::fs::write(&path, invalid).unwrap();
            let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(40, 5);
            assert!(check_fixture(
                &root.join("fixtures/synthetic/basic.cast"),
                &path,
                &mut vt,
                Box::new(Rules::load(&root.join("synthetic.toml")).unwrap())
            )
            .is_err());
        }
    }
    // Capture extraction removes terminal padding without losing blanks before
    // the cursor or text after it. Cases span empty, Unicode, multiline and left movement.
    #[test]
    fn capture_values_preserve_observable_input() {
        for (input, cursor_row, cursor_col, expected) in [
            ("❯  ", 0, 2, ""),
            ("❯     ", 0, 5, "   "),
            ("❯ abc def   ", 0, 6, "abc def"),
            ("❯ 界e\u{301}   ", 0, 5, "界e\u{301}"),
            ("❯ one   \n  two    ", 1, 7, "one\ntwo  "),
        ] {
            let mut tree = ScreenTree::from_root(0, Node::new("screen", Rect { col: 0, row: 0, width: 80, height: 2 }, input));
            tree.add_node(tree.root(), Node::new("cursor", Rect { col: cursor_col, row: cursor_row, width: 1, height: 1 }, "")).unwrap();
            let spec = CaptureValue { capture: "input".into(), skip: 2, trim_padding: true };
            let captures = BTreeMap::from([("input".into(), input.into())]);
            assert_eq!(capture_value(&spec, &captures, tree.node(tree.root()).unwrap(), &tree).unwrap(), expected);
        }
    }
    // Pending title-idle confirmation delays state, while query roles already
    // reflect the latest evaluated generation, including its new composer value.
    #[test]
    fn query_roles_update_while_title_idle_is_pending() {
        let rules = rules(
            r#"[[rule]]
select='row:matches(/Draft: (?P<draft>.*)/)'
role='composer'
value='{draft}'
[[rule]]
select='title:has-text("busy")'
state='working'
[[rule]]
select='title:has-text("ready")'
state='idle'"#,
        );
        let mut engine = Engine::new(Box::new(rules));
        let mut old = tree(0);
        line(&mut old, "Draft: old", "graph");
        engine.evaluate(&mut old, Some("busy"), 0);
        let mut fresh = tree(1);
        line(&mut fresh, "Draft: new", "graph");
        engine.evaluate(&mut fresh.clone(), Some("ready"), 10);
        assert_eq!(engine.state, Some(ProgramState::Working));
        attach_roles(&mut fresh, &engine.inspect.observation.roles).unwrap();
        assert_eq!(fresh.select("composer[value='new']").unwrap().len(), 1);
    }
    // A bad role must not hide the structural tree or leave partially attached roles.
    #[test]
    fn failed_role_attachment_keeps_the_plain_tree() {
        let mut original = tree(0);
        line(&mut original, "draft", "graph");
        let mut recognizer = rules("[[rule]]\nselect='row'\nrole='composer'");
        let mut roles = recognizer.evaluate(&original, None).unwrap().roles;
        let mut invalid = roles[0].clone();
        invalid.row = 99;
        roles.push(invalid);
        assert!(attach_roles(&mut original, &roles).is_err());
        assert!(original.select("composer").unwrap().is_empty());
        assert_eq!(original.select("row").unwrap()[0].text, "draft");
    }
    // Malformed capture tables identify the misspelled field for rule authors.
    #[test]
    fn capture_table_errors_name_the_invalid_field() {
        let error = Rules::parse(Path::new("bad.toml"), "id='bad'\nrevision=1\nmin_engine='0.1.0'\nverified=[]\n[[rule]]\nselect='row'\nrole='composer'\nvalue={capture='input', typo=true}").err().unwrap();
        assert!(error.contains("unknown field `typo`"), "{error}");
    }
    // Recorded scenarios cover empty, placeholder-word, multiline, space-only,
    // cursor-left, resize, working, done, approval and question at both sizes.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn claude_code_cast_fixtures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recognizers");
        for stem in [
            "claude-code-80x24",
            "claude-code-120x40",
            "auth-80x24",
            "auth-120x40",
            "crew-80x24",
            "crew-120x40",
            "crew-200x50",
            "crew-2.1.354-200x50",
            "crew-queue-2.1.337-200x50",
            "crew-queue-2.1.354-200x50",
            "crew-cursor-hidden-2.1.354-200x50",
            "crew-cursor-shown-2.1.354-200x50",
        ] {
            let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(80, 24);
            check_fixture(
                &root.join(format!("fixtures/claude-code/{stem}.cast")),
                &root.join(format!("fixtures/claude-code/{stem}.toml")),
                &mut vt,
                Box::new(load_selected_in(&["recognizer:claude-code".into()], None).unwrap().unwrap()),
            )
            .unwrap();
        }
    }
    // In a recorded crew session, a screen where only the working line moved is not output,
    // and an answer is.
    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn a_recorded_spinner_is_not_output() {
        use crate::{
            asciicast::{decode_event, decode_header, EventCode},
            vt::VtEngine,
        };
        let cast = include_str!("../../../recognizers/fixtures/claude-code/crew-200x50.cast");
        let mut lines = cast.lines();
        let header = decode_header(lines.next().unwrap()).unwrap();
        let mut vt = crate::vt::ghostty::GhosttyVtEngine::new(header.cols, header.rows);
        let mut engine = Engine::new(Box::new(load_selected_in(&["recognizer:claude-code".into()], None).unwrap().unwrap()));
        let spinner = |row: &String| row.starts_with(['·', '✢', '✳', '✶', '✻', '✽', '*']) && row.contains('…');
        let mut time = std::time::Duration::ZERO;
        let (mut before, mut spins, mut outputs) = (Vec::<String>::new(), 0, 0);
        for (generation, line) in lines.enumerate() {
            let event = decode_event(line, &mut time).unwrap();
            if event.code != EventCode::Output {
                continue;
            }
            vt.feed(event.data.as_bytes()).unwrap();
            let mut tree = vt.recognition_tree(generation as u64).unwrap();
            let rows: Vec<String> = tree.select("row").unwrap().iter().map(|row| row.text.trim_end().to_string()).collect();
            engine.evaluate(&mut tree, vt.title().as_deref(), event.time.as_millis() as u64);
            let changed: Vec<_> = rows.iter().zip(&before).filter(|(now, before)| now != before).collect();
            let output = engine.take_output_changed();
            if !changed.is_empty() && changed.iter().all(|(now, before)| spinner(now) && spinner(before)) {
                spins += 1;
                assert!(!output, "{changed:?}");
            }
            outputs += usize::from(output);
            before = rows;
        }
        assert!(spins > 10 && outputs > 0, "{spins} {outputs}");
    }
    // Header-shaped text in comments and strings cannot renumber semantic errors.
    #[test]
    fn rule_diagnostics_use_spans_instead_of_header_substrings() {
        let source = "id='test'\nrevision=1\nmin_engine='0.1.0'\nverified=[]\n# [[rule]]\n[[rule]]\nselect='row'\nrole='status'\nvalue='[[rule]]'\n[[rule]]\nselect='row'\nrole='composer'\nunknown=true\n";
        let error = Rules::parse(Path::new("located.toml"), source).err().unwrap();
        assert!(error.contains("located.toml:10: rule 2:"), "{error}");
    }

    // Generate missing, relative and absolute directory inputs for both platform
    // policies. Missing ambient configuration disables add-ons instead of using CWD.
    #[test]
    fn addon_directories_never_implicitly_use_the_working_directory() {
        let base = std::env::temp_dir().join("recognizer-config");
        for windows in [false, true] {
            assert_eq!(resolve_addon_directory(windows, |_| None).unwrap(), None);
            let configured = |key: &str| (key == "CLEAT_RECOGNIZERS_DIR").then(|| base.clone().into_os_string());
            assert_eq!(resolve_addon_directory(windows, configured).unwrap(), Some(base.clone()));
            assert!(resolve_addon_directory(windows, |key| (key == "CLEAT_RECOGNIZERS_DIR").then(|| "relative".into())).is_err());
            let key = if windows { "APPDATA" } else { "HOME" };
            assert!(resolve_addon_directory(windows, |candidate| (candidate == key).then(|| "relative".into())).is_err());
            let expected = base.join(if windows { "cleat/recognizers" } else { ".config/cleat/recognizers" });
            assert_eq!(
                resolve_addon_directory(windows, |candidate| (candidate == key).then(|| base.clone().into_os_string())).unwrap(),
                Some(expected)
            );
        }
        assert_eq!(load_selected_in(&["recognizer:synthetic".into()], None).unwrap().unwrap().revision, 1);
    }

    // An id-matched add-on overrides the embedded file. A vanished add-on is
    // rejected for new launches but becomes an inspectable error on adoption.
    #[test]
    fn addon_override_and_failed_adoption_are_isolated() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.toml");
        std::fs::write(&path, "id='synthetic'\nrevision=42\nmin_engine='0.1.0'\nverified=[]\n").unwrap();
        assert_eq!(load_selected_in(&["recognizer:synthetic".into()], Some(temp.path())).unwrap().unwrap().revision, 42);
        std::fs::write(&path, "invalid TOML").unwrap();
        assert!(
            load_selected_in(&["recognizer:synthetic".into()], Some(temp.path())).is_err(),
            "invalid overrides must not fall back to bundled rules"
        );
        let tags = vec!["recognizer:addon".into()];
        let path = temp.path().join("addon.toml");
        std::fs::write(&path, "id='addon'\nrevision=2\nmin_engine='0.1.0'\nverified=[]\n").unwrap();
        assert_eq!(load_selected_in(&tags, Some(temp.path())).unwrap().unwrap().revision, 2);
        std::fs::remove_file(path).unwrap();
        let failed = load_selected_in(&tags, Some(temp.path()));
        assert!(failed.is_err());
        let mut adopted = Engine::from_adoption_result(&tags, failed).unwrap();
        assert_eq!(adopted.inspect.id, "addon");
        assert!(adopted.inspect.error.is_some());
        assert!(adopted.evaluate(&mut tree(1), None, 0).is_none());
        assert!(adopted.inspect.error.is_some());
    }

    // Losing evidence clears the observation but cannot erase the last confirmed
    // working state and permit a subsequent title-idle to bypass debounce.
    #[test]
    fn observation_gaps_preserve_working_to_idle_debounce() {
        for error in [false, true] {
            let mut engine = Engine::new(Box::new(rules("[[rule]]\nselect='title:has-text(\"busy\")'\nstate='working'\n[[rule]]\nselect='title:has-text(\"idle\")'\nstate='idle'\n[[rule]]\nselect='row:matches(/(?P<missing>x)?/)'\nrole='composer'\nvalue='{missing}'")));
            assert_eq!(engine.evaluate(&mut tree(1), Some("busy"), 0).unwrap().state, ProgramState::Working);
            let mut gap = tree(2);
            if error {
                line(&mut gap, "", "graph");
            }
            assert!(engine.evaluate(&mut gap, None, 10).is_none());
            assert!(engine.inspect.observation.state.is_none());
            assert_eq!(engine.inspect.error.is_some(), error);
            assert!(engine.evaluate(&mut tree(3), Some("idle"), 20).is_none());
            assert!(engine.evaluate(&mut tree(3), Some("idle"), 120).is_none());
            assert_eq!(engine.evaluate(&mut tree(3), Some("idle"), 220).unwrap().state, ProgramState::Idle);
        }
    }

    // Invalid render dimensions and row/column boundaries return errors rather
    // than indexing panics. The valid one-cell boundary remains observable.
    #[test]
    fn malformed_render_updates_are_fallible() {
        use cleat_protocol::provider::{TerminalRenderCell, TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOp};
        for (cols, rows, row, count) in [(0, 1, 0, 0), (1, 0, 0, 0), (1, 1, 1, 1), (1, 1, u16::MAX, 0), (1, 1, 0, 2)] {
            let update = TerminalRenderUpdate {
                cols,
                rows,
                ops: vec![TerminalRenderUpdateOp {
                    rows: vec![TerminalRenderRow { row, cells: vec![TerminalRenderCell::default(); count].into(), ..Default::default() }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            assert!(screen_grid(&update, 0).is_err());
        }
        let update = TerminalRenderUpdate { cols: 1, rows: 1, ..Default::default() };
        assert_eq!(screen_grid(&update, 9).unwrap().generation, 9);
    }
}

// Release acceptance uses #316's adversarial 200x50 plus screen. Timing remains
// opt-in so shared debug CI does not become a wall-clock gate.
#[cfg(test)]
#[test]
#[ignore = "run with --release --ignored --nocapture"]
fn recognizer_adversarial_plus_budget() {
    use terminal_screen::{Cell, Cursor, RowMetadata, ScreenGrid};
    if cfg!(debug_assertions) {
        panic!("release measurement required");
    }
    let grid = ScreenGrid::new(
        200,
        50,
        vec![Cell { grapheme: "+".into(), ..Cell::default() }; 10_000],
        vec![RowMetadata::default(); 50],
        Cursor::default(),
        0,
    )
    .unwrap();
    let base = terminal_screen::analyze(&grid);
    let mut engine = Engine::new(Box::new(Rules::parse(Path::new("budget.toml"), "id='budget'\nrevision=1\nmin_engine='0.1.0'\nverified=[]\n[[rule]]\nselect='row:matches(/(?P<draft>[+]+)/)'\nrole='composer'\nvalue='{draft}'").unwrap()));
    let start = std::time::Instant::now();
    for generation in 0..100 {
        let mut tree = base.clone();
        tree.generation = generation;
        engine.evaluate(std::hint::black_box(&mut tree), None, generation);
    }
    let per_frame = start.elapsed().as_secs_f64() / 100.;
    eprintln!("200x50 '+' recognition (including frame clone): {:.3}ms/frame", per_frame * 1000.);
    assert!(per_frame < 0.005, "{per_frame}s exceeds 5ms");
}
