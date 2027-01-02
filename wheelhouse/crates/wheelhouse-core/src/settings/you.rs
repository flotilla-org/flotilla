//! "You": a person's settings and shortcuts, the same on every device, as the
//! text of a KDL file that holds only what they changed. The host stores the
//! text and never reads it. docs/design/settings.md, "You".
use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};
use rigging_theme::{same_tags, Shape};

use super::number::read_amount;
use super::shortcuts::{Chord, DefaultShortcut, Platform, DEFAULTS};
use super::table::REMOVED;
use super::{find, own_default, parse, value_text, Kind, Part, Setting, Value, Want};
use crate::FastHashMap;

const HEADER: &str = "// What you've changed in Wheelhouse. Anything not here has its default.\n";
const SHORTCUTS: &str = "shortcuts";
const THEME_COLOR: &str = "theme_color";
/// What `background` and `background_moves` were, as one setting.
const WELCOME_BACKGROUND: &str = "welcome_background";
/// Past this many a file isn't a hand-edited one with slips in it.
const MOST_MISTAKES: usize = 64;

/// What a line of the file has wrong with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub line: usize,
    pub message: String,
    /// Writing the file would lose what the line says, so nothing is written.
    pub stops_saving: bool,
}

/// A command and keys that run it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub command: String,
    pub chord: Chord,
}

/// A change made since the file was last read or written, kept to be made
/// again should the file have changed meanwhile.
#[derive(Clone, Debug)]
enum Change {
    Set { name: String, value: Option<String> },
    Color { tags: String, value: Option<u32> },
    Shortcut { command: String, was: Option<Chord>, now: Option<Chord> },
    ResetShortcuts,
}

/// One command's line under `shortcuts`.
struct Edit {
    command: String,
    remove: Option<Chord>,
    add: Option<Chord>,
}

pub struct You {
    platform: Platform,
    defaults: &'static [DefaultShortcut],
    doc: KdlDocument,
    /// What the file held when it was last read or written.
    stored: Option<String>,
    values: FastHashMap<String, String>,
    colors: Vec<(String, u32)>,
    shortcuts: Vec<Shortcut>,
    problems: Vec<Problem>,
    changes: Vec<Change>,
    /// The old settings were read, so there has to be a file to say so.
    imported: bool,
    generation: u64,
}

/// What is saved in a host's older format, to read into this one once.
#[derive(Clone, Copy, Debug, Default)]
pub struct Old<'a> {
    pub settings: &'a [(&'a str, &'a str)],
    /// A theme color's tags, and its value as 0xrrggbbaa.
    pub colors: &'a [(&'a str, u32)],
    /// In the order they were looked up.
    pub shortcuts: &'a [(&'a str, Chord)],
}

/// What the older `welcome_background` says in the settings there are now.
pub fn from_welcome_background(value: &str) -> impl Iterator<Item = (&'static str, &str)> {
    let (still, kind) = value.strip_prefix("still:").map_or((false, value), |kind| (true, kind));
    let known = find("user", "background").is_some_and(|setting| !kind.is_empty() && setting.choices.iter().any(|(name, _)| *name == kind));
    let still = (known && still).then_some(("background_moves", "0"));
    known.then_some(("background", kind)).into_iter().chain(still)
}

/// Takes the older line's place with what it says, unless the person has
/// changed the newer one. The file has it at the next save.
fn carry_over(doc: &mut KdlDocument) {
    let old = doc.nodes().iter().position(|node| node.name().value() == WELCOME_BACKGROUND);
    let Some(at) = old else { return };
    let value = doc.nodes()[at].entries().first().and_then(|entry| entry.value().as_string()).unwrap_or_default().to_owned();
    remove(doc, at);
    if doc.get("background").is_none() {
        from_welcome_background(&value).for_each(|(name, value)| set(doc, name, Some(value)));
    }
}

impl You {
    pub fn new(platform: Platform) -> Self {
        Self::with_defaults(platform, DEFAULTS)
    }

    pub fn with_defaults(platform: Platform, defaults: &'static [DefaultShortcut]) -> Self {
        let mut you = Self {
            platform,
            defaults,
            doc: KdlDocument::new(),
            stored: None,
            values: FastHashMap::default(),
            colors: vec![],
            shortcuts: vec![],
            problems: vec![],
            changes: vec![],
            imported: false,
            generation: 1,
        };
        you.load(None);
        you
    }

    /// Starts from what the file holds, or from nothing where there is none.
    pub fn load(&mut self, text: Option<&str>) {
        self.changes.clear();
        self.imported = false;
        self.reload(text);
    }

    fn reload(&mut self, text: Option<&str>) {
        self.stored = text.map(str::to_owned);
        let (doc, mut problems, text) = read(text.unwrap_or(HEADER));
        self.doc = doc;
        carry_over(&mut self.doc);
        self.derive(&mut problems, &text);
        problems.sort_by_key(|problem| problem.line);
        self.problems = problems;
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// What a person changed `name` to.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// The theme colors a person changed: their tags, and 0xrrggbbaa.
    pub fn colors(&self) -> &[(String, u32)] {
        &self.colors
    }

    /// Every shortcut there is, a person's own first: where two commands have
    /// the same keys, the first has them. `main` is given as the modifier it is.
    pub fn shortcuts(&self) -> &[Shortcut] {
        &self.shortcuts
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The problems as one thing to tell the person, naming the file.
    pub fn report(&self, file: &str) -> Option<String> {
        let first = self.problems.first()?;
        let mut text = format!("{file}, line {}: {}", first.line, first.message);
        let more = match self.problems.len() - 1 {
            0 => None,
            1 => Some("There is 1 more like it.".to_owned()),
            more => Some(format!("There are {more} more like it.")),
        };
        let stops = self.stops_saving().then(|| "The rest is in use, and nothing is saved there until it's fixed.".to_owned());
        let rest: Vec<_> = stops.into_iter().chain(more).collect();
        if !rest.is_empty() {
            text.push('\n');
            text.push_str(&rest.join(" "));
        }
        Some(text)
    }

    /// Moves whenever what this holds does.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Changes `name` to a value of its type, or with None back to its default.
    pub(super) fn set(&mut self, name: &str, value: Option<&str>) {
        if self.get(name) == value {
            return;
        }
        self.changes.retain(|change| !matches!(change, Change::Set { name: of, .. } if of == name));
        self.change(Change::Set { name: name.to_owned(), value: value.map(str::to_owned) });
    }

    /// Changes a theme color to 0xrrggbbaa, or with None back to the theme's.
    pub(super) fn set_color(&mut self, tags: &str, value: Option<u32>) {
        if self.color(tags) == value {
            return;
        }
        self.changes.retain(|change| !matches!(change, Change::Color { tags: of, .. } if same_tags(of, tags)));
        self.change(Change::Color { tags: tags.to_owned(), value });
    }

    pub(super) fn color(&self, tags: &str) -> Option<u32> {
        self.colors.iter().find(|(own, _)| same_tags(own, tags)).map(|(_, value)| *value)
    }

    /// Changes one of a command's shortcuts: `was` None adds one, `now` None
    /// removes one, and a removed default given again is put back.
    pub fn change_shortcut(&mut self, command: &str, was: Option<Chord>, now: Option<Chord>) {
        self.change(Change::Shortcut { command: command.to_owned(), was, now });
    }

    pub fn reset_shortcuts(&mut self) {
        self.change(Change::ResetShortcuts);
    }

    fn change(&mut self, change: Change) {
        self.make(&change);
        self.changes.push(change);
        self.derive(&mut vec![], "");
    }

    fn make(&mut self, change: &Change) {
        match change {
            Change::Set { name, value } => set(&mut self.doc, name, value.as_deref()),
            Change::Color { tags, value } => {
                let is =
                    |node: &KdlNode| node.name().value() == THEME_COLOR && color_from(node).is_some_and(|(own, _)| same_tags(&own, tags));
                let Some(value) = value else {
                    while let Some(at) = self.doc.nodes().iter().position(is) {
                        remove(&mut self.doc, at);
                    }
                    return;
                };
                let color = format!("#{value:08x}");
                // The first of two is the one drawn.
                match self.doc.nodes_mut().iter_mut().find(|node| is(node)) {
                    Some(node) => node.entries_mut()[1].set_value(color),
                    None => {
                        let mut node = KdlNode::new(THEME_COLOR);
                        node.push(KdlEntry::new(tags.as_str()));
                        node.push(KdlEntry::new(color));
                        insert(&mut self.doc, node);
                    }
                }
            }
            Change::Shortcut { command, was, now } => self.edit_shortcut(command, *was, *now),
            Change::ResetShortcuts => self.edit_shortcuts(|children| {
                for node in children.nodes_mut() {
                    take_out(node, "add");
                    take_out(node, "remove");
                }
            }),
        }
    }

    /// What differs from the defaults in the old settings. A default shortcut
    /// they lack comes back: they can't say whether it was removed or is newer.
    pub(super) fn import(&mut self, old: &Old, is_default: impl Fn(&str, &str) -> bool) {
        let welcome = old.settings.iter().filter(|(name, _)| *name == WELCOME_BACKGROUND);
        for (name, value) in welcome.flat_map(|(_, value)| from_welcome_background(value)) {
            self.set(name, Some(value));
        }
        for (name, value) in old.settings {
            let value = match find("user", name) {
                Some(setting) if setting.part == Part::You => canonical(setting, value),
                Some(_) => None,
                None if REMOVED.contains(name) => None,
                // An amount declared in code, which the table doesn't list.
                None => read_amount(value).map(|amount| amount.to_string()),
            };
            let Some(value) = value else { continue };
            if !is_default(name, &value) {
                self.set(name, Some(&value));
            }
        }
        for (tags, value) in old.colors {
            self.change(Change::Color { tags: (*tags).to_owned(), value: Some(*value) });
        }
        let on = |chord: &Chord| chord.on(self.platform);
        let kept: Vec<_> = old
            .shortcuts
            .iter()
            .enumerate()
            // One whose keys an earlier one took never worked.
            .filter(|(n, (_, chord))| !old.shortcuts[..*n].iter().any(|(_, earlier)| on(earlier) == on(chord)))
            .filter(|(_, (command, chord))| !self.is_default_shortcut(command, *chord))
            .map(|(_, shortcut)| *shortcut)
            .collect();
        for (command, chord) in kept {
            self.change_shortcut(command, None, Some(chord));
        }
        self.imported = true;
    }

    /// Whether there is anything the file should be given.
    pub fn unsaved(&self) -> bool {
        self.imported || !self.changes.is_empty()
    }

    /// What to write over a file that holds `now`, if anything. Should it have
    /// changed since it was read, it is read again and the changes made here
    /// go over it. Nothing is written over a mistake.
    pub fn save(&mut self, now: Option<&str>) -> Option<String> {
        if !self.unsaved() {
            return None;
        }
        if now.is_some() && now != self.stored.as_deref() {
            self.reload(now);
            for change in std::mem::take(&mut self.changes) {
                self.make(&change);
                self.changes.push(change);
            }
            self.derive(&mut vec![], "");
        }
        (!self.stops_saving()).then(|| self.doc.to_string())
    }

    /// The host wrote what `save` gave it.
    pub fn saved(&mut self, text: &str) {
        self.stored = Some(text.to_owned());
        self.changes.clear();
        self.imported = false;
    }

    fn stops_saving(&self) -> bool {
        self.problems.iter().any(|problem| problem.stops_saving)
    }

    /// Reads the settings, colors and shortcuts from the document. `text` is
    /// what it was just read from, for the lines of what is wrong in it.
    fn derive(&mut self, problems: &mut Vec<Problem>, text: &str) {
        self.generation += 1;
        self.values.clear();
        self.colors.clear();
        let mut wrong = |node: &KdlNode, message: String, stops_saving: bool| {
            let line = line_of(text, node.span().offset());
            problems.push(Problem { line, message, stops_saving });
        };
        let mut edits = vec![];
        for node in self.doc.nodes() {
            let name = node.name().value();
            match name {
                SHORTCUTS => {
                    for node in node.children().into_iter().flat_map(KdlDocument::nodes) {
                        match edit_from(node) {
                            Ok(edit) => edits.push(edit),
                            Err(message) => wrong(node, message, true),
                        }
                    }
                }
                THEME_COLOR => match color_from(node) {
                    Some(color) => self.colors.push(color),
                    None => wrong(node, "a theme color needs its name and a color, such as \"text\" \"#e5e5e5ff\".".into(), true),
                },
                _ => {
                    let setting = find("user", name);
                    if let Some(setting) = setting.filter(|setting| setting.part == Part::Device) {
                        wrong(node, format!("{} belongs to each device, so it isn't read from here.", setting.label), false);
                        continue;
                    }
                    match (setting, value_from(node, setting)) {
                        (_, Some(value)) => drop(self.values.insert(name.to_owned(), value)),
                        (Some(setting), None) => wrong(node, format!("{} {}.", setting.label, needs(want_of(setting))), true),
                        // A newer build's, kept as it is.
                        (None, None) => {}
                    }
                }
            }
        }
        self.shortcuts = resolve(&edits, self.defaults, self.platform);
    }

    fn is_default_shortcut(&self, command: &str, chord: Chord) -> bool {
        let chord = chord.on(self.platform);
        self.defaults.iter().any(|of| of.command == command && of.chord(self.platform).is_some_and(|own| own.on(self.platform) == chord))
    }

    fn edit_shortcut(&mut self, command: &str, was: Option<Chord>, now: Option<Chord>) {
        let (platform, defaults) = (self.platform, self.defaults);
        let is = |chord: Option<Chord>, of: Option<Chord>| {
            chord.is_some() && chord.map(|chord| chord.on(platform)) == of.map(|of| of.on(platform))
        };
        let default_of = |chord: Option<Chord>| {
            chord.and_then(|chord| defaults.iter().find(|of| of.command == command && is(of.chord(platform), Some(chord))))
        };
        let had = |chord| self.shortcuts.iter().any(|shortcut| shortcut.command == command && is(Some(shortcut.chord), chord));
        let (was, had_now) = (was.filter(|chord| had(Some(*chord))), had(now));
        let restored = default_of(now);
        self.edit_shortcuts(|children| {
            let nodes = children.nodes_mut();
            let added = nodes.iter().position(|node| node.name().value() == command && is(chord_from(node, "add"), was));
            if let Some(added) = added {
                take_out(&mut nodes[added], "add");
            }
            let mut at = added;
            if let Some(default) = default_of(was).filter(|_| added.is_none()) {
                let mut node = KdlNode::new(command);
                let keys = default.chord(platform).expect("it is this platform's");
                node.insert("remove", KdlEntry::new_prop("remove", keys.to_string()));
                nodes.push(node);
                at = Some(nodes.len() - 1);
            }
            if let Some(default) = restored {
                for node in nodes.iter_mut().filter(|node| node.name().value() == command) {
                    if chord_from(node, "remove").is_some_and(|chord| default.is_named_by(chord, platform)) {
                        take_out(node, "remove");
                    }
                }
                return;
            }
            let Some(now) = now.filter(|_| !had_now) else { return };
            let at = at
                .or_else(|| nodes.iter().position(|node| node.name().value() == command && node.get("add").is_none()))
                .unwrap_or_else(|| {
                    nodes.push(KdlNode::new(command));
                    nodes.len() - 1
                });
            nodes[at].insert("add", KdlEntry::new_prop("add", now.to_string()));
        });
    }

    /// Edits the lines under `shortcuts`, then drops those that say nothing.
    fn edit_shortcuts(&mut self, edit: impl FnOnce(&mut KdlDocument)) {
        let at = self.doc.nodes().iter().position(|node| node.name().value() == SHORTCUTS).unwrap_or_else(|| {
            insert(&mut self.doc, KdlNode::new(SHORTCUTS));
            let at = self.doc.nodes().len() - 1;
            if at > 0 {
                self.doc.nodes_mut()[at].set_leading("\n");
            }
            at
        });
        let children = self.doc.nodes_mut()[at].ensure_children();
        end_line(children.nodes_mut());
        edit(children);
        while let Some(empty) = children.nodes().iter().position(|node| node.entries().is_empty() && node.children().is_none()) {
            remove(children, empty);
        }
        lay_out(children);
        if children.nodes().is_empty() && !children.to_string().contains("//") {
            remove(&mut self.doc, at);
        }
    }
}

/// The document, less the statements that can't be read; what was wrong with
/// each; and the text the document's places are in.
fn read(text: &str) -> (KdlDocument, Vec<Problem>, String) {
    let mut problems = vec![];
    // Lines are counted by '\n' alone, whatever ends them.
    let mut text = text.replace("\r\n", "\n");
    // A host gives this for bytes that aren't text, which writing would lose.
    while let Some(at) = text.split('\n').position(|line| line.contains('\u{fffd}')) {
        problems.push(cant_read(&mut text, at));
    }
    while problems.len() < MOST_MISTAKES {
        let error = match text.parse::<KdlDocument>() {
            Ok(doc) => return (doc, problems, text),
            Err(error) => error,
        };
        let line = line_of(&text, error.span.offset());
        let lines: Vec<&str> = text.split('\n').collect();
        if error.to_string().contains("closing '}'") {
            let message = format!("\"{}\" is never closed with a }}.", lines[line - 1].trim());
            problems.push(Problem { line, message, stops_saving: true });
            text.push_str("\n}\n");
            continue;
        }
        // A quote that is never closed is found out at the end of the file.
        let unclosed = |line: &&str| line.matches('"').count() - line.matches("\\\"").count();
        let at = match lines.get(line - 1) {
            Some(line_text) if !line_text.trim().is_empty() => line - 1,
            _ => match lines
                .iter()
                .position(|line| unclosed(line) % 2 == 1)
                .or_else(|| lines.iter().rposition(|line| !line.trim().is_empty()))
            {
                Some(at) => at,
                None => break,
            },
        };
        problems.push(cant_read(&mut text, at));
    }
    if problems.is_empty() {
        problems.push(Problem { line: 1, message: "it can't be read.".into(), stops_saving: true });
    }
    (KdlDocument::new(), problems, text)
}

/// Blanks line `at`, which leaves the others where they are.
fn cant_read(text: &mut String, at: usize) -> Problem {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let message = format!("\"{}\" can't be read.", std::mem::take(&mut lines[at]).trim());
    *text = lines.join("\n");
    Problem { line: at + 1, message, stops_saving: true }
}

fn line_of(text: &str, offset: usize) -> usize {
    text.bytes().take(offset).filter(|byte| *byte == b'\n').count() + 1
}

pub(super) fn want_of(setting: &Setting) -> Want {
    match setting.kind {
        Kind::Switch { .. } => Want::Switch,
        Kind::Count { .. } => Want::Count,
        Kind::Amount { .. } => Want::Amount,
        _ => Want::Text,
    }
}

fn needs(want: Want) -> &'static str {
    match want {
        Want::Switch => "needs true or false",
        Want::Count => "needs a whole number",
        Want::Amount => "needs a number",
        Want::Text => "needs text in quotes",
    }
}

/// `text` as the file's own writing of the setting's value reads back.
pub(super) fn canonical(setting: &Setting, text: &str) -> Option<String> {
    parse(want_of(setting), text).filter(|_| !text.is_empty()).map(|value| value_text(&value))
}

/// Whether `text` is what the setting has anyway, in a theme of `shape`.
pub(super) fn is_default(setting: &Setting, text: &str, shape: &Shape) -> bool {
    let want = want_of(setting);
    let default = super::themes::default_from(shape, setting.name, want).or_else(|| own_default(want, setting).ok().flatten());
    match (parse(want, text), default) {
        (Some(value), Some(default)) => value == default,
        (Some(Value::Text(text)), None) => text.is_empty(),
        _ => false,
    }
}

/// A line's one value, as the settings are read: its type is the setting's,
/// or for one that isn't known, whatever it is.
fn value_from(node: &KdlNode, setting: Option<&Setting>) -> Option<String> {
    let [entry] = node.entries() else { return None };
    if entry.name().is_some() || node.children().is_some() {
        return None;
    }
    let want = setting.map(want_of);
    let text = match (entry.value(), want) {
        (KdlValue::Bool(on), None | Some(Want::Switch)) => (*on as u8).to_string(),
        (KdlValue::String(text) | KdlValue::RawString(text), None | Some(Want::Text)) => text.clone(),
        (value, None | Some(Want::Count | Want::Amount)) => match (value.as_i64(), value) {
            (Some(whole), _) => whole.to_string(),
            (None, KdlValue::Base10Float(number)) if want != Some(Want::Count) => number.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    parse(want.unwrap_or(Want::Text), &text).is_some().then_some(text)
}

fn color_from(node: &KdlNode) -> Option<(String, u32)> {
    let [tags, color] = node.entries() else { return None };
    let digits = color.value().as_string()?.strip_prefix('#')?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    let value = match digits.len() {
        6 => value << 8 | 0xff,
        8 => value,
        _ => return None,
    };
    Some((tags.value().as_string()?.to_owned(), value))
}

fn chord_from(node: &KdlNode, name: &str) -> Option<Chord> {
    Chord::parse(node.get(name)?.value().as_string()?)
}

fn edit_from(node: &KdlNode) -> Result<Edit, String> {
    let command = node.name().value();
    let mut edit = Edit { command: command.to_owned(), remove: None, add: None };
    for entry in node.entries() {
        let to = match entry.name().map(|name| name.value()) {
            Some("remove") => &mut edit.remove,
            Some("add") => &mut edit.add,
            // A newer build's, kept as it is.
            Some(_) => continue,
            None => return Err(format!("{command} needs add=\"keys\" or remove=\"keys\".")),
        };
        let chord = entry.value().as_string().and_then(Chord::parse);
        let keys = entry.value().as_string().map_or_else(|| entry.value().to_string(), str::to_owned);
        *to = Some(chord.ok_or_else(|| format!("\"{keys}\" names no keys for {command}, which are such as \"main+shift+p\"."))?);
    }
    Ok(edit)
}

fn resolve(edits: &[Edit], defaults: &[DefaultShortcut], platform: Platform) -> Vec<Shortcut> {
    let mut shortcuts: Vec<Shortcut> = vec![];
    let mut put = |command: &str, chord: Chord| {
        let shortcut = Shortcut { command: command.to_owned(), chord: chord.on(platform) };
        if !shortcuts.contains(&shortcut) {
            shortcuts.push(shortcut);
        }
    };
    for edit in edits {
        if let Some(chord) = edit.add {
            put(&edit.command, chord);
        }
    }
    for default in defaults {
        let removed = edits
            .iter()
            .any(|edit| edit.command == default.command && edit.remove.is_some_and(|chord| default.is_named_by(chord, platform)));
        if let Some(chord) = default.chord(platform).filter(|_| !removed) {
            put(default.command, chord);
        }
    }
    shortcuts
}

/// Writes `name`'s line, or with None takes it out.
fn set(doc: &mut KdlDocument, name: &str, value: Option<&str>) {
    let last = doc.nodes().iter().rposition(|node| node.name().value() == name);
    let Some(value) = value else {
        while let Some(at) = doc.nodes().iter().position(|node| node.name().value() == name) {
            remove(doc, at);
        }
        return;
    };
    let mut entry = match find("user", name).map(want_of) {
        Some(Want::Switch) => KdlEntry::new(value == "1"),
        // What isn't listed is an amount declared in code.
        None | Some(Want::Count | Want::Amount) => {
            value.parse::<i64>().map_or_else(|_| KdlEntry::new(value.parse::<f64>().unwrap_or_default()), KdlEntry::new)
        }
        Some(Want::Text) => KdlEntry::new(value),
    };
    entry.set_leading(" ");
    match last {
        Some(at) => *doc.nodes_mut()[at].entries_mut() = vec![entry],
        None => {
            let mut node = KdlNode::new(name);
            node.push(entry);
            insert(doc, node);
        }
    }
}

/// KdlNode::remove misses what was parsed: it compares where that was, too.
fn take_out(node: &mut KdlNode, name: &str) {
    node.entries_mut().retain(|entry| entry.name().is_none_or(|of| of.value() != name));
}

/// Puts a new line after the settings, before the shortcuts.
fn insert(doc: &mut KdlDocument, mut node: KdlNode) {
    node.set_trailing("\n");
    let nodes = doc.nodes_mut();
    let at = nodes.iter().position(|node| node.name().value() == SHORTCUTS).unwrap_or(nodes.len());
    match nodes.get_mut(at) {
        // What heads the file stays at its head.
        Some(shortcuts) if at == 0 => {
            node.set_leading(shortcuts.leading().unwrap_or_default());
            shortcuts.set_leading("\n");
        }
        Some(_) => node.set_leading(""),
        None => {
            // With no lines yet, all there is of the file follows them.
            node.set_leading(if nodes.is_empty() { doc.trailing().unwrap_or_default().to_owned() } else { String::new() });
            if doc.nodes().is_empty() {
                doc.set_trailing("");
            }
        }
    }
    let nodes = doc.nodes_mut();
    end_line(&mut nodes[..at]);
    nodes.insert(at, node);
}

fn end_line(nodes: &mut [KdlNode]) {
    if let Some(last) = nodes.last_mut() {
        // Without one kdl ends the line itself.
        let Some(trailing) = last.trailing() else { return };
        if !trailing.contains('\n') {
            last.set_trailing(format!("{trailing}\n"));
        }
    }
}

/// Takes a line out, leaving the comments above it.
fn remove(doc: &mut KdlDocument, at: usize) {
    let node = doc.nodes_mut().remove(at);
    let above = node.leading().unwrap_or_default();
    if !above.contains("//") && !above.contains("/*") {
        return;
    }
    match doc.nodes_mut().get_mut(at) {
        Some(next) => {
            let text = format!("{above}{}", next.leading().unwrap_or_default());
            next.set_leading(text);
        }
        None => {
            let text = format!("{above}{}", doc.trailing().unwrap_or_default());
            // The gap above the last line goes with it.
            doc.set_trailing(if doc.nodes().is_empty() { format!("{}\n", text.trim_end()) } else { text });
        }
    }
}

/// Puts the block's first line on a line of its own, after what was before it
/// is gone. The rest are laid out by kdl where nobody has.
fn lay_out(children: &mut KdlDocument) {
    let laid_out = children.leading().is_some();
    if let Some(first) = children.nodes_mut().first_mut().filter(|_| laid_out) {
        let leading = first.leading().unwrap_or("    ");
        if !leading.contains('\n') {
            first.set_leading(format!("\n{leading}"));
        }
    }
    end_line(children.nodes_mut());
}
