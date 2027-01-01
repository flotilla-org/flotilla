//! The parts a card is made of: what each shows, what it takes from a card's
//! rows, and what it does with less room. docs/design/cards.md, "Parts".
use std::collections::BTreeSet;

use serde::Serialize;

use super::kinds::{Catalog, Kind};
use super::rows::{Fact, Level, Linked, Relation, Row, Rows, Value};
use crate::profiles::Resolution;
use crate::tool_strip::sentence;
use crate::EntityRef;

/// How a thing is doing, as far as its tables say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mark {
    #[default]
    Quiet,
    Working,
    NeedsYou,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Agent {
    pub entity: Option<EntityRef>,
    pub name: String,
    pub mark: Mark,
    pub tool: Option<Fact>,
    pub model: Option<Fact>,
    pub doing: Option<Fact>,
    pub since: Option<Fact>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Figure {
    pub title: String,
    pub value: Value,
    pub unit: Option<String>,
    pub level: Option<Level>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Meter {
    pub title: String,
    pub value: f64,
    pub total: f64,
    pub unit: Option<String>,
    pub level: Option<Level>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Link {
    /// None for a row that can't be opened.
    pub entity: Option<EntityRef>,
    pub relation: Relation,
    pub kind: String,
    pub icon: Option<String>,
    pub title: String,
    /// What it is referred to by, where that isn't its title.
    pub reference: Option<String>,
    pub mark: Mark,
    pub state: Option<Fact>,
}

/// What a part shows. A client leaves out one it doesn't know.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "shows", content = "items", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Content {
    Agents(Vec<Agent>),
    Figures(Vec<Figure>),
    Levels(Vec<Meter>),
    Checks(Vec<Fact>),
    /// What it asks of the person.
    Question(Vec<Fact>),
    Links(Vec<Link>),
    Badges(Vec<Fact>),
    /// Text, cut to the part's lines.
    Excerpt(Vec<Fact>),
    Facts(Vec<Fact>),
}

impl Content {
    fn len(&self) -> usize {
        match self {
            Content::Agents(items) => items.len(),
            Content::Figures(items) => items.len(),
            Content::Levels(items) => items.len(),
            Content::Links(items) => items.len(),
            Content::Checks(items)
            | Content::Question(items)
            | Content::Badges(items)
            | Content::Excerpt(items)
            | Content::Facts(items) => items.len(),
        }
    }

    fn truncate(&mut self, to: usize) {
        match self {
            Content::Agents(items) => items.truncate(to),
            Content::Figures(items) => items.truncate(to),
            Content::Levels(items) => items.truncate(to),
            Content::Links(items) => items.truncate(to),
            Content::Checks(items)
            | Content::Question(items)
            | Content::Badges(items)
            | Content::Excerpt(items)
            | Content::Facts(items) => items.truncate(to),
        }
    }
}

/// What a part does before it is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Less {
    /// Shows fewer items, and says how many more there are.
    Fewer,
    /// Keeps to its lines: what doesn't fit across is counted.
    Folds,
    /// Shows less of its text.
    Shorter,
}

/// The room a part needs: a width in ems, and lines of text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Needs {
    pub width: f32,
    pub least: usize,
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    /// What its Profile calls it, and its settings there start with.
    pub name: String,
    #[serde(flatten)]
    pub content: Content,
    /// How many items there are besides those in `content`.
    pub more: usize,
    pub needs: Needs,
    pub less: Less,
    /// Lines for each item of one that shows fewer.
    #[serde(skip)]
    each: usize,
}

impl Part {
    /// Cuts it to `lines`, no fewer than it needs, and says what it now takes.
    pub(super) fn cut(&mut self, lines: usize) -> usize {
        let lines = lines.clamp(self.needs.least, self.needs.lines);
        if self.less == Less::Fewer {
            let kept = (lines / self.each).max(1);
            self.more += self.content.len().saturating_sub(kept);
            self.content.truncate(kept);
            self.needs.lines = self.content.len() * self.each;
        } else {
            self.needs.lines = lines;
        }
        self.needs.lines
    }
}

/// A kind of part: a new one is an entry in [`SHAPES`] and a [`Content`].
struct Shape {
    name: &'static str,
    width: f32,
    /// Lines for each item, or for the whole of one that folds or shortens.
    each: usize,
    least: usize,
    less: Less,
    /// Made once the others have taken their facts.
    last: bool,
    make: fn(&mut Maker) -> Option<Content>,
}

const fn shape(name: &'static str, less: Less, width: f32, each: usize, make: fn(&mut Maker) -> Option<Content>) -> Shape {
    Shape { name, width, each, least: each, less, last: false, make }
}

static SHAPES: &[Shape] = &[
    shape("question", Less::Shorter, 12.0, 2, |m| m.facts().map(Content::Question)),
    shape("agents", Less::Fewer, 12.0, 2, |m| m.agents()),
    shape("figures", Less::Folds, 6.0, 2, |m| m.figures()),
    shape("levels", Less::Fewer, 10.0, 2, |m| m.levels()),
    shape("checks", Less::Folds, 8.0, 1, |m| m.facts().map(Content::Checks)),
    shape("links", Less::Folds, 6.0, 1, |m| m.links()),
    shape("badges", Less::Folds, 6.0, 1, |m| m.facts().map(Content::Badges)),
    Shape { least: 1, ..shape("excerpt", Less::Shorter, 12.0, 3, |m| m.facts().map(Content::Excerpt)) },
    Shape { last: true, ..shape("facts", Less::Fewer, 10.0, 1, |m| m.facts().map(Content::Facts)) },
];

/// What the parts of one card are made from, and what they have said so far.
pub(super) struct Maker<'a> {
    pub catalog: &'a Catalog,
    pub rows: &'a Rows,
    pub resolved: &'a Resolution,
    pub icon: &'a dyn Fn(&str, Option<&EntityRef>) -> Option<String>,
    /// The project the header names.
    pub project: Option<&'a EntityRef>,
    /// The part being made.
    pub part: String,
    /// The subject's facts that are shown, by name.
    pub used: BTreeSet<String>,
    /// The names shown, which a fact in words may only repeat.
    pub said: BTreeSet<String>,
    pub more: usize,
}

impl Maker<'_> {
    pub(super) fn parts(mut self) -> Vec<Part> {
        let named: Vec<String> = texts(self.resolved, "parts");
        let shapes: Vec<&Shape> = named.iter().filter_map(|name| SHAPES.iter().find(|shape| shape.name == name)).collect();
        let mut parts: Vec<Option<Part>> = vec![None; shapes.len()];
        for last in [false, true] {
            for (at, shape) in shapes.iter().enumerate().filter(|(_, shape)| shape.last == last) {
                parts[at] = self.part(shape);
            }
        }
        parts.into_iter().flatten().collect()
    }

    fn part(&mut self, shape: &Shape) -> Option<Part> {
        self.part = shape.name.to_owned();
        self.more = 0;
        let mut content = (shape.make)(self)?;
        let rows = self.setting("rows").and_then(|rows| rows.as_u64()).map(|rows| rows.max(1) as usize);
        let lines = match shape.less {
            Less::Shorter => rows.unwrap_or(shape.each),
            Less::Folds => shape.each * rows.unwrap_or(1),
            Less::Fewer => {
                let kept = rows.unwrap_or(usize::MAX).min(content.len());
                self.more += content.len() - kept;
                content.truncate(kept);
                shape.each * kept
            }
        };
        let needs = Needs { width: shape.width, least: shape.least.min(lines), lines };
        Some(Part { name: self.part.clone(), content, more: self.more, needs, less: shape.less, each: shape.each })
    }

    fn setting(&self, name: &str) -> Option<&serde_json::Value> {
        self.resolved.values.get(&format!("{}.{name}", self.part))
    }

    fn of(&self) -> Vec<String> {
        texts(self.resolved, &format!("{}.of", self.part))
    }

    /// The subject's facts the part's tests ask for, in the tests' order,
    /// without those shown already.
    fn facts(&mut self) -> Option<Vec<Fact>> {
        let mut facts: Vec<Fact> = vec![];
        for test in self.of() {
            let broad = test == "*" || test.contains(':') || test == "ranked";
            for fact in self.rows.own.iter().filter(|fact| fact.meets(&test)) {
                let shown = fact.shown();
                let worth = !shown.is_empty() && !self.used.contains(&fact.name);
                if !worth || (broad && (!for_people(fact) || self.said.contains(&shown))) {
                    continue;
                }
                self.used.insert(fact.name.clone());
                let same = |other: &Fact| other.title.eq_ignore_ascii_case(&fact.title) && other.shown() == shown;
                if !facts.iter().any(same) {
                    facts.push(fact.clone());
                }
            }
        }
        (!facts.is_empty()).then_some(facts)
    }

    fn agents(&mut self) -> Option<Content> {
        let mut agents = vec![];
        let kinds = self.of();
        for linked in self.rows.linked.iter().filter(|linked| linked.relation == Relation::Child && kinds.contains(&linked.kind)) {
            let kind = self.catalog.kind(&linked.kind);
            self.more += linked.count - linked.rows.len();
            for row in &linked.rows {
                let pick = |tests: &[String]| first(&row.facts, tests).cloned();
                let name = title(row, kind);
                self.said.insert(name.clone());
                agents.push(Agent {
                    entity: row.subject.clone(),
                    name,
                    mark: mark(&row.facts, kind),
                    tool: pick(&kind.tool),
                    model: pick(&kind.model),
                    doing: pick(&kind.doing),
                    since: pick(&kind.since).or_else(|| pick(&["role:since".to_owned()])),
                });
            }
        }
        (!agents.is_empty()).then_some(Content::Agents(agents))
    }

    fn links(&mut self) -> Option<Content> {
        let mut links: Vec<Link> = vec![];
        let (only, agents) = (self.of(), texts(self.resolved, "agents.of"));
        let listed = |linked: &&Linked| match only.is_empty() {
            true => !agents.contains(&linked.kind),
            false => only.contains(&linked.kind),
        };
        for linked in self.rows.linked.iter().filter(listed) {
            let kind = self.catalog.kind(&linked.kind);
            self.more += linked.count - linked.rows.len();
            for row in &linked.rows {
                let title = title(row, kind);
                self.said.insert(title.clone());
                let again = |link: &Link| link.entity == row.subject && link.kind == linked.kind && link.title == title;
                if title.is_empty() || (row.subject.is_some() && row.subject.as_ref() == self.project) || links.iter().any(again) {
                    continue;
                }
                links.push(Link {
                    entity: row.subject.clone(),
                    relation: linked.relation,
                    kind: linked.kind.clone(),
                    icon: (self.icon)(&linked.kind, row.subject.as_ref()),
                    reference: reference(row, &title),
                    title,
                    mark: mark(&row.facts, kind),
                    state: first(&row.facts, &["role:state".to_owned()]).cloned(),
                });
            }
        }
        (!links.is_empty()).then_some(Content::Links(links))
    }

    /// Numbers, and with `count:<kind>` how many of a kind are linked.
    fn figures(&mut self) -> Option<Content> {
        let mut figures = vec![];
        for test in self.of() {
            if let Some(kind) = test.strip_prefix("count:") {
                let linked: Vec<&Linked> = self.rows.linked.iter().filter(|linked| linked.kind == kind).collect();
                let count: usize = linked.iter().map(|linked| linked.count).sum();
                if let Some(linked) = linked.first() {
                    figures.push(Figure { title: linked.title.clone(), value: Value::Integer(count as i64), unit: None, level: None });
                }
                continue;
            }
            for fact in self.rows.own.iter().filter(|fact| fact.meets(&test) && fact.number().is_some()) {
                if self.used.insert(fact.name.clone()) {
                    figures.push(Figure {
                        title: fact.title.clone(),
                        value: fact.value.clone(),
                        unit: fact.unit.clone(),
                        level: fact.level,
                    });
                }
            }
        }
        (!figures.is_empty()).then_some(Content::Figures(figures))
    }

    fn levels(&mut self) -> Option<Content> {
        let mut levels = vec![];
        for test in self.of() {
            for fact in self.rows.own.iter().filter(|fact| fact.meets(&test)) {
                let Some((value, total)) = share(fact) else { continue };
                if self.used.insert(fact.name.clone()) {
                    levels.push(Meter { title: fact.title.clone(), value, total, unit: fact.unit.clone(), level: fact.level });
                }
            }
        }
        (!levels.is_empty()).then_some(Content::Levels(levels))
    }
}

/// A fact that is a part of a total: a number its column bounds, or `1/2`.
fn share(fact: &Fact) -> Option<(f64, f64)> {
    let (value, total) = match &fact.value {
        Value::Text(text) => {
            let (value, total) = text.split_once('/')?;
            (value.trim().parse().ok()?, total.trim().parse().ok()?)
        }
        _ => (fact.number()?, fact.total?),
    };
    (total > 0.0).then_some((value, total))
}

/// Whether a part that asks for any fact shows this one: not an id, an
/// address, a tree, or a no.
fn for_people(fact: &Fact) -> bool {
    let program = ["identity", "key", "ref", "caption", "inbox"].iter().any(|role| fact.has_role(role));
    let tree = matches!(&fact.value, Value::Nested(json) if !json.as_array().is_some_and(|items| items.iter().all(|i| i.is_string())));
    !program && !tree && fact.declared != "address" && fact.value != Value::Bool(false)
}

pub(super) fn first<'f>(facts: &'f [Fact], tests: &[String]) -> Option<&'f Fact> {
    tests.iter().find_map(|test| facts.iter().find(|fact| fact.meets(test) && !fact.shown().is_empty()))
}

/// What `row` is called: by its kind's facts, its caption, or its address.
pub(super) fn title(row: &Row, kind: &Kind) -> String {
    let named = first(&row.facts, &kind.title).or_else(|| first(&row.facts, &["role:caption".to_owned()]));
    let named = named.or_else(|| row.facts.iter().find(|fact| fact.has_role("key") && !fact.has_role("identity")));
    named.map(Fact::shown).or_else(|| row.subject.as_ref().map(called)).unwrap_or_default()
}

/// An address's last name.
pub(super) fn called(entity: &EntityRef) -> String {
    let last = entity.id.rsplit('/').next().unwrap_or(&entity.id);
    last.split_once(':').map_or(last, |(_, name)| name).to_owned()
}

pub(super) fn reference(row: &Row, title: &str) -> Option<String> {
    first(&row.facts, &["role:caption".to_owned()]).map(Fact::shown).filter(|caption| caption != title)
}

pub(super) fn mark(facts: &[Fact], kind: &Kind) -> Mark {
    let state = vec!["role:state".to_owned()];
    if first(facts, &[state[0].clone()]).is_some_and(|state| matches!(state.level, Some(Level::Ok | Level::Neutral))) {
        return Mark::Quiet;
    }
    let any = |tests: &[String], holds: &dyn Fn(&Fact) -> bool| facts.iter().any(|f| holds(f) && tests.iter().any(|t| f.meets(t)));
    if any(&kind.needs_you, &Fact::says_yes) {
        return Mark::NeedsYou;
    }
    if any(kind.failed.as_ref().unwrap_or(&state), &|fact| fact.level == Some(Level::Critical)) {
        return Mark::Failed;
    }
    // A word its table doesn't rank may mean anything.
    match first(facts, kind.working.as_ref().unwrap_or(&state)) {
        Some(fact) if fact.ranked && fact.level.is_none() => Mark::Working,
        _ => Mark::Quiet,
    }
}

/// What a kind nothing names is called: its own word.
pub(super) fn what(kind: &str, known: &Kind) -> String {
    known.what.clone().unwrap_or_else(|| sentence(kind))
}

fn texts(resolved: &Resolution, key: &str) -> Vec<String> {
    let values = resolved.values.get(key).and_then(|value| value.as_array());
    values.into_iter().flatten().filter_map(|value| value.as_str()).map(str::to_owned).collect()
}
