//! Semantic placement snapshots shared by all frontends.
use crate::{FastHashMap, FastHashSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    rc::Rc,
};

use serde::{Deserialize, Serialize};

#[cfg(test)]
use crate::census::Census;
use crate::lifecycle::{CloseKind, Outcome};
#[cfg(test)]
use crate::state::variables_census;
use crate::state::{crew_outcome, ControllerTab, EvaluatedPlacement, EvaluatedSection, LevelSummary, NodeVariables, KIND_CONVOY};
use crate::template_config::{
    AbbreviationTier, ChromeSpec, Presents, SectionTable, SurfaceRegionDefinition, TemplateConfigFieldClass, TemplateConfigMatchContext,
    TemplateConfigNodeKind, TemplateConfigRenderReady, TemplateConfigRenderedField, TemplateConfigSlot, TemplateControlSpec,
    TemplateVariableDefinition,
};
use crate::{
    ControllerViewModel, DisplayVariableValue, EffectiveKdl, EffectiveNodeVariables, EntityRef, FactMap, MetadataValue, NodeKey,
    PlacementKey, PlacementLoopKey, ResolvedTemplateSlot, WorkspaceId, DISPLAY_FORM_COMPACT,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceSnapshot {
    pub sections: Vec<Section>,
    pub display_variables: Vec<TemplateVariableDefinition>,
    pub display_values: BTreeMap<String, DisplayVariableValue>,
    /// Diagnostics attached to a semantic snapshot.
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    /// The host's docking hint (`WheelhouseSectionNode.default_host`).
    /// The core doesn't place by it: every section docks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    pub pinned: bool,
    /// How it is drawn: as a section, or, holding sections someone made, as
    /// those sections ([`Role::Container`]).
    #[serde(default, skip_serializing_if = "Role::is_section")]
    pub role: Role,
    /// The table whose rows it lists, in place of nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<SectionTable>,
    pub content: Content,
    pub nodes: Vec<Rc<PlacementNode>>,
}

/// The core's own system kinds and facts start with `.`; conventions that
/// producers share (`display.label`, `flotilla.project`) keep their names.
pub mod system {
    /// Whether a kind or fact name is one of the core's own.
    pub fn is_system(name: &str) -> bool {
        name.starts_with('.')
    }

    /// A host's workspace: a host entity, or the synthetic entity covering a
    /// tab nothing places.
    pub const WORKSPACE: &str = ".workspace";
    /// A section someone made; placed by a `layout="section"` loop.
    pub const SECTION: &str = ".section";
    /// A group inside a section (fact `.section`), holding workspaces and
    /// references (fact `.group`).
    pub const GROUP: &str = ".group";
    /// A reference (ghost): presents its `.target` entity.
    pub const REF: &str = ".ref";
    pub const TARGET: &str = ".target";
    /// Marks the group that covers tabs nothing else places.
    pub const DEFAULT: &str = ".default";
    /// The provider itself: what it lists whole ([`crate::listed`]). Never
    /// in the catalog.
    pub const PROVIDER: &str = ".provider";
    /// Tab metadata naming the host entity published for that workspace.
    pub const HOST_KIND: &str = ".host.kind";
    pub const HOST_ID: &str = ".host.id";
    /// The host entity's provider; stamped by the core, never set by a patch.
    pub const HOST_PROVIDER: &str = ".host.provider";
    /// The section covering tabs nothing places, when no default group does.
    pub const UNPLACED: &str = ".unplaced";
}

/// The synthetic section covering workspaces with no normal placement. It is
/// also the loop name under a default group that covers them instead.
pub const UNPLACED_WORKSPACES_SECTION: &str = system::UNPLACED;

impl Section {
    /// The workspace fallback is emitted even when empty so hosts can anchor
    /// workspace creation to its header. Frontends without that affordance
    /// should not render it while it has no rows.
    pub fn is_empty_workspace_fallback(&self) -> bool {
        self.name == UNPLACED_WORKSPACES_SECTION && self.nodes.is_empty()
    }
}

/// How a frontend draws a node or section: the core decides, so frontends
/// draw by role and don't test kinds or depth (docs/design/sidebar-rules.md,
/// decision 9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// A row of its own, under its parent.
    #[default]
    Row,
    /// A top-level project or group: a card holding the rows below it.
    Card,
    /// A leaf drawn inline in its parent's row.
    Chip,
    /// A section: a region, or one someone made (a `layout="section"` loop).
    Section,
    /// Holds sections someone made, and is drawn as them, not itself.
    Container,
    /// A section's only group: its children show as the section's own.
    PassThrough,
}

impl Role {
    /// Its index across the FFIs (`WHEELHOUSE_ROLE_*`).
    pub const fn code(self) -> u32 {
        match self {
            Self::Row => 0,
            Self::Card => 1,
            Self::Chip => 2,
            Self::Section => 3,
            Self::Container => 4,
            Self::PassThrough => 5,
        }
    }

    /// The role at index `code`; `None` for one this Core doesn't have.
    pub const fn from_code(code: u32) -> Option<Role> {
        Some(match code {
            0 => Self::Row,
            1 => Self::Card,
            2 => Self::Chip,
            3 => Self::Section,
            4 => Self::Container,
            5 => Self::PassThrough,
            _ => return None,
        })
    }

    /// Its name, as it serialises.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Card => "card",
            Self::Chip => "chip",
            Self::Section => "section",
            Self::Container => "container",
            Self::PassThrough => "pass-through",
        }
    }

    pub fn is_row(&self) -> bool {
        *self == Self::Row
    }

    pub fn is_section(&self) -> bool {
        *self == Self::Section
    }

    /// Whether its children sit at its own depth, not a step in.
    fn adds_no_step(self) -> bool {
        matches!(self, Self::Section | Self::Container | Self::PassThrough)
    }
}

/// Indentation, in half steps, for a node `level` steps in. Past three
/// steps each further level adds half a step, so deep trees stay readable
/// without a cap on depth.
pub fn indent_half_steps(level: u32) -> u32 {
    if level <= 3 {
        2 * level
    } else {
        6 + (level - 3)
    }
}

/// What a node's role and depth take from above it, given by its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seat {
    /// The parent's role; a region's for a top-level node.
    parent: Role,
    parent_collapsed: bool,
    /// The parent is a section holding exactly one group.
    sole_group: bool,
    /// Steps in from its section.
    depth: u32,
    /// A card above it holds it.
    in_card: bool,
}

impl Seat {
    /// A top-level node's, in a region drawn as `role`.
    pub(crate) fn top(role: Role) -> Self {
        Self { parent: role, parent_collapsed: false, sole_group: false, depth: 0, in_card: false }
    }

    /// Its children's, for a node already placed.
    fn under(parent: &PlacementNode) -> Self {
        let seat = Self { in_card: parent.in_card, depth: parent.depth, ..Self::top(Role::Section) };
        seat.child(parent.role, parent.collapsed, parent.children.iter().filter(|child| child.entity.kind == system::GROUP).count())
    }

    /// Its children's, for a node with this role, collapse and number of
    /// placed `.group` children.
    fn child(&self, role: Role, collapsed: bool, groups: usize) -> Self {
        Self {
            parent: role,
            parent_collapsed: collapsed,
            sole_group: role == Role::Section && groups == 1,
            depth: self.depth + u32::from(!role.adds_no_step()),
            in_card: self.in_card || role == Role::Card,
        }
    }

    /// The role of a node of `kind` and `layout`, before its children are
    /// known; `holds_sections` when one of them is a section. A tree rule's
    /// `declared` role stands, except that only a top-level node is a card
    /// and a chip is one only as `place` decides.
    fn role(&self, kind: &str, layout: Option<&str>, declared: Option<Role>, holds_sections: bool) -> Role {
        if holds_sections {
            Role::Container
        } else if layout == Some("section") {
            Role::Section
        } else if kind == system::GROUP && self.sole_group {
            Role::PassThrough
        } else if let Some(declared) = declared {
            match declared {
                Role::Card if self.depth == 0 => Role::Card,
                Role::Card | Role::Chip => Role::Row,
                other => other,
            }
        } else if self.depth == 0 && (kind == "project" || kind == system::GROUP) {
            Role::Card
        } else {
            Role::Row
        }
    }

    /// Whether a row becomes a chip in its parent's row: an inline leaf
    /// without controls, in a card's row, a subject reference (or one a
    /// rule makes a chip: `always`), or under a collapsed row.
    fn chip(&self, node: &PlacementNode, always: bool) -> bool {
        !matches!(self.parent, Role::Section | Role::Container)
            && node.children.is_empty()
            && node.content.controls.is_empty()
            && node.layout.as_deref() == Some("inline")
            && (self.parent == Role::Card || always || is_subject(&node.entity.kind) || self.parent_collapsed)
    }

    /// Give `node` its role, depth and indent here, as `role` (from
    /// `Seat::role`), a chip where it can be one: always when `chip`.
    fn place(&self, node: &mut PlacementNode, role: Role, chip: bool) {
        node.role = if role.is_row() && self.chip(node, chip) { Role::Chip } else { role };
        node.depth = self.depth;
        node.in_card = self.in_card;
        node.indent = indent_half_steps(self.depth - u32::from(self.in_card && self.depth > 0));
        // A card opens and closes on any children; a row only on those that
        // are rows while it's open: a subject chip stays a chip either way.
        node.discloses = if node.role == Role::Card {
            !node.children.is_empty()
        } else {
            node.children.iter().any(|child| child.role != Role::Chip || !is_subject(&child.entity.kind))
        };
    }
}

/// A subject reference: a change request or an issue, a chip wherever it is.
fn is_subject(kind: &str) -> bool {
    matches!(kind, "cr" | "issue")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementNode {
    pub key: PlacementKey,
    /// Loop invocation shared by sibling items, independent of their entity IDs.
    pub loop_key: PlacementLoopKey,
    pub entity: EntityRef,
    pub label: String,
    /// Logical intent declared on the loop, interpreted by each frontend.
    pub layout: Option<String>,
    pub form: String,
    pub state: PresentationState,
    pub content: Content,
    pub detail: Content,
    pub facts: Rc<FactMap>,
    pub variables: Option<EffectiveNodeVariables>,
    pub collapsed: bool,
    /// The provider of the entity this node presents (a ref's target) is
    /// stale: its facts are kept from when its connection dropped.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// The subject it presents has a URL to open or copy (a change request's
    /// or issue's, from its forge).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_url: bool,
    /// How the last verb run on the subject it presents stands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verb_run: Option<VerbRun>,
    /// How the crew it presents ended, once it has, or that it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// Why the crew it presents failed, on one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What keeps the workspaces of the finished crew it presents open, and in
    /// which of them, if Close all can't close it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// What Close all would close of the group of finished crews it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closes: Option<Closes>,
    /// What its close control offers (lifecycle::close_kind), if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<CloseKind>,
    /// How it is drawn ([`Role`]).
    #[serde(default, skip_serializing_if = "Role::is_row")]
    pub role: Role,
    /// Steps in from its section: a section, container or pass-through adds
    /// none for its children.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub depth: u32,
    /// How far in it is drawn, in half steps (`indent_half_steps`): its
    /// depth, less the card holding it, compressed past three steps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub indent: u32,
    /// It has children to show and hide: it draws a disclosure.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discloses: bool,
    /// A card above it holds it: what its indent is a step less for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_card: bool,
    /// It shows its subject away from the subject's home: a lighter row
    /// leading to the same subject and workspace (sidebar-rules.md,
    /// decision 3). Its children are at home.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reference: bool,
    /// It shows past a filter only because something inside it is open
    /// (sidebar-rules.md, decision 6): drawn dimmed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revealed: bool,
    /// It is open, or at home on the line down to an open subject: it shows
    /// even under a collapsed row, where its siblings don't (decision 6).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open_line: bool,
    /// Retained even when collapsed, for inspection and native input handling.
    pub children: Vec<Rc<PlacementNode>>,
}

/// The node for a summary ending `parent`'s level (sidebar-rules.md,
/// decision 12): a muted row, or a chip in its row, that activates to show
/// what its filter hides.
fn summary_node(
    parent: &EvaluatedPlacement,
    parent_key: &PlacementKey,
    region: &SurfaceRegionDefinition,
    summary: &LevelSummary,
    seat: Seat,
) -> Rc<PlacementNode> {
    // Named by its parent's kind and id, not its provider, which a recording
    // and its replay don't share.
    let entity = EntityRef::local(SUMMARY_KIND, format!("{}:{}/{}", parent.entity.kind, parent.entity.id, summary.name));
    let mut node = PlacementNode {
        key: PlacementKey::Summary { parent: parent.entity.clone(), name: summary.name.clone() },
        loop_key: PlacementLoopKey { region: region.name.clone(), parent: parent_key.clone(), binding: SUMMARY_KIND.into() },
        entity,
        label: summary.label.clone(),
        layout: Some(SUMMARY_LAYOUT.into()),
        form: DISPLAY_FORM_COMPACT.into(),
        state: PresentationState::Latent { openable: true },
        content: Content {
            fields: vec![TemplateConfigRenderedField {
                class: TemplateConfigFieldClass::Required,
                priority: None,
                value: summary.label.clone(),
                source: None,
            }],
            ..Content::default()
        },
        detail: Content::default(),
        facts: Default::default(),
        variables: None,
        collapsed: false,
        stale: false,
        has_url: false,
        verb_run: None,
        outcome: None,
        why: None,
        held: None,
        closes: None,
        close: None,
        role: Role::Row,
        depth: 0,
        indent: 0,
        discloses: false,
        in_card: false,
        reference: false,
        revealed: false,
        open_line: false,
        children: vec![],
    };
    seat.place(&mut node, Role::Row, false);
    if summary.inline {
        node.role = Role::Chip;
    }
    Rc::new(node)
}

/// The entity kind of the group of finished crews a level ends with
/// (sidebar-rules.md, decision 15).
pub const FINISHED_KIND: &str = ".finished";

/// How many of a group's finished crews Close all closes now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closes {
    pub crews: usize,
    pub of: usize,
}

impl Closes {
    /// The words of its button; none where there is nothing to close.
    pub fn label(self) -> Option<String> {
        match self {
            Closes { crews: 0, .. } => None,
            Closes { crews, of } if crews == of => Some("Close all".into()),
            Closes { crews, of } => Some(format!("Close {crews} of {of}")),
        }
    }
}

/// A summary node's entity kind, and its layout, which frontends draw muted.
pub const SUMMARY_KIND: &str = ".summary";
pub const SUMMARY_LAYOUT: &str = "summary";

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum PresentationState {
    #[default]
    Catalog,
    Latent {
        openable: bool,
    },
    Opening,
    Live {
        workspace_id: WorkspaceId,
        selected: bool,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub fields: Vec<TemplateConfigRenderedField>,
    /// What the template's `presents` fields gave, typed.
    #[serde(default, skip_serializing_if = "Presented::is_empty")]
    pub presented: Presented,
    pub controls: Vec<TemplateControlSpec>,
    pub chrome: ChromeSpec,
    pub template_name: Option<String>,
    pub effective_kdl: EffectiveKdl,
    pub error: Option<String>,
}

/// Values a template presents by meaning rather than as text: a node's
/// status and attention, its icon, and its shorter labels. Each frontend
/// decides how they look.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presented {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub attention: bool,
    /// A symbolic name a frontend may map to its own icon, or a glyph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub says: Option<String>,
}

impl Presented {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// What `ready`'s `presents` fields give in `context`.
    pub(crate) fn by(ready: &TemplateConfigRenderReady, context: TemplateConfigMatchContext<'_>) -> Self {
        let mut presented = Self::default();
        for (presents, value) in ready.fields.iter().filter_map(|spec| spec.render_presents(context)) {
            presented.fill(presents, value);
        }
        presented
    }

    /// The first field presenting a value fills it; later ones are fallbacks.
    /// Attention is any field's: it is set when one presenting it is `true`.
    fn fill(&mut self, presents: Presents, value: String) {
        let slot = match presents {
            Presents::Status => &mut self.status,
            Presents::Icon => &mut self.icon,
            Presents::ShortLabel => &mut self.short_label,
            Presents::MediumLabel => &mut self.medium_label,
            Presents::Says => &mut self.says,
            Presents::Attention => {
                self.attention = self.attention || value == "true";
                return;
            }
        };
        if slot.is_none() && !value.is_empty() {
            *slot = Some(value);
        }
    }
}

impl Content {
    /// Plain content for a frontend to measure. No terminal elision or styling.
    pub fn text(&self) -> String {
        self.fields.iter().map(|f| f.value.as_str()).collect::<Vec<_>>().join(" ")
    }
}

/// The first placement of `entity`, depth first. A default group placed more
/// than once covers leftover tabs under its first placement only.
/// The node presenting `entity`, made exclusively this snapshot's (copying
/// the nodes on the way to it that are shared) so it can be changed.
fn find_node_mut<'a>(nodes: &'a mut [Rc<PlacementNode>], entity: &EntityRef) -> Option<&'a mut PlacementNode> {
    fn path(nodes: &[Rc<PlacementNode>], entity: &EntityRef, out: &mut Vec<usize>) -> bool {
        for (index, node) in nodes.iter().enumerate() {
            out.push(index);
            if &node.entity == entity || path(&node.children, entity, out) {
                return true;
            }
            out.pop();
        }
        false
    }
    let mut indices = vec![];
    if !path(nodes, entity, &mut indices) {
        return None;
    }
    let (&first, rest) = indices.split_first()?;
    let mut node = Rc::make_mut(&mut nodes[first]);
    for &index in rest {
        node = Rc::make_mut(&mut node.children[index]);
    }
    Some(node)
}

// Inspection and coverage both traverse collapsed descendants. The callback can
// stop early for lookup, without allocating an intermediate list of nodes.
fn visit_nodes<'a, B>(nodes: &'a [Rc<PlacementNode>], visit: &mut impl FnMut(&'a PlacementNode) -> ControlFlow<B>) -> ControlFlow<B> {
    for node in nodes {
        visit(node)?;
        visit_nodes(&node.children, visit)?;
    }
    ControlFlow::Continue(())
}

impl SurfaceSnapshot {
    /// Sections a frontend without a workspace-creation affordance renders:
    /// everything except the empty workspace fallback.
    pub fn visible_sections(&self) -> impl Iterator<Item = &Section> {
        self.sections.iter().filter(|section| !section.is_empty_workspace_fallback())
    }

    /// The first node, sections in order and parents first, for which
    /// `matches` holds; collapsed descendants included.
    pub fn find_node(&self, mut matches: impl FnMut(&PlacementNode) -> bool) -> Option<&PlacementNode> {
        self.sections.iter().find_map(|section| {
            visit_nodes(&section.nodes, &mut |node| if matches(node) { ControlFlow::Break(node) } else { ControlFlow::Continue(()) })
                .break_value()
        })
    }

    pub fn node(&self, key: &PlacementKey) -> Option<&PlacementNode> {
        self.sections.iter().find_map(|section| {
            visit_nodes(&section.nodes, &mut |node| {
                if &node.key == key {
                    ControlFlow::Break(node)
                } else {
                    ControlFlow::Continue(())
                }
            })
            .break_value()
        })
    }

    /// Cover host inventory even when catalog filtering or provider loss removes
    /// its normal placement. Collapsed descendants still have a reachable path.
    /// The section is emitted even when empty: hosts anchor workspace creation
    /// to its header, which must stay reachable with no unplaced workspaces.
    /// A workspace with a host entity is covered under that entity, so its
    /// details and placements resolve; others use a synthetic workspace entity,
    /// as does every tab after the first sharing one host entity, keeping each
    /// covered tab's key distinct.
    ///
    /// When a default group (`.default`) is placed, uncovered tabs become its
    /// children instead, in a `.unplaced` loop after its own items, and the
    /// fallback section is emitted empty. With several default groups, the
    /// first placed one (in catalog order) covers them. Without one, a
    /// template whose sidebar is a tree (`tree`: its first tree region)
    /// covers them at the top of that tree, and the fallback section is
    /// emitted empty too: no workspace lands in it.
    pub(crate) fn cover_workspaces(
        &mut self,
        workspaces: &[ControllerTab],
        host_entities: &BTreeMap<WorkspaceId, EntityRef>,
        default_groups: &[EntityRef],
        tree: Option<&str>,
        stale: &dyn Fn(&EntityRef) -> bool,
        close: &dyn Fn(&EntityRef, &PresentationState) -> Option<CloseKind>,
    ) {
        let mut covered = std::collections::BTreeSet::new();
        for section in &self.sections {
            let _: ControlFlow<()> = visit_nodes(&section.nodes, &mut |node| {
                if let PresentationState::Live { workspace_id, .. } = node.state {
                    covered.insert(workspace_id);
                }
                ControlFlow::Continue(())
            });
        }
        let mut nodes = Vec::new();
        let mut hosts_used = std::collections::BTreeSet::new();
        for workspace in workspaces {
            if !covered.insert(workspace.tab_id) {
                continue;
            }
            let entity = host_entities
                .get(&workspace.tab_id)
                .filter(|host| hosts_used.insert((*host).clone()))
                .cloned()
                .unwrap_or_else(|| EntityRef::local(system::WORKSPACE, workspace.tab_id.to_string()));
            let key = PlacementKey::Subject(entity.clone());
            let is_stale = stale(&entity);
            let state = PresentationState::Live { workspace_id: workspace.tab_id, selected: workspace.active };
            nodes.push(Rc::new(PlacementNode {
                close: close(&entity, &state),
                loop_key: cover_siblings(UNPLACED_WORKSPACES_SECTION, PlacementKey::TOP),
                key,
                entity,
                label: workspace.name.clone(),
                layout: None,
                form: "compact".into(),
                state,
                content: Content {
                    fields: vec![TemplateConfigRenderedField {
                        class: TemplateConfigFieldClass::Required,
                        priority: None,
                        value: workspace.name.clone(),
                        source: None,
                    }],
                    ..Content::default()
                },
                detail: Content::default(),
                facts: Default::default(),
                variables: None,
                collapsed: false,
                // A workspace has no forge URL.
                has_url: false,
                verb_run: None,
                outcome: None,
                why: None,
                held: None,
                closes: None,
                stale: is_stale,
                role: Role::Row,
                depth: 0,
                indent: 0,
                discloses: false,
                in_card: false,
                reference: false,
                revealed: false,
                open_line: false,
                children: Vec::new(),
            }));
        }
        // The first default group (in catalog order) that is placed covers
        // them; an unplaced default doesn't hide a placed one.
        'groups: for group in default_groups {
            for section in &mut self.sections {
                if let Some(parent) = find_node_mut(&mut section.nodes, group) {
                    let seat = Seat::under(parent);
                    for mut node in std::mem::take(&mut nodes) {
                        let node_mut = Rc::make_mut(&mut node);
                        seat.place(node_mut, Role::Row, false);
                        node_mut.loop_key = cover_siblings(&section.name, parent.key.clone());
                        parent.children.push(node);
                        // A workspace is a row of its own.
                        parent.discloses = true;
                    }
                    break 'groups;
                }
            }
        }
        if let Some(section) = tree.and_then(|name| self.sections.iter_mut().find(|section| section.name == name)) {
            let seat = Seat::top(section.role);
            for mut node in std::mem::take(&mut nodes) {
                let node_mut = Rc::make_mut(&mut node);
                seat.place(node_mut, Role::Row, false);
                node_mut.loop_key = cover_siblings(&section.name, PlacementKey::TOP);
                section.nodes.push(node);
            }
        }
        self.sections.push(Section {
            name: UNPLACED_WORKSPACES_SECTION.into(),
            default_host: None,
            order: None,
            pinned: false,
            role: Role::Section,
            table: None,
            content: Content {
                fields: vec![TemplateConfigRenderedField {
                    class: TemplateConfigFieldClass::Required,
                    priority: None,
                    value: "Other workspaces".into(),
                    source: None,
                }],
                ..Content::default()
            },
            nodes,
        });
    }

    /// Resolve each section's placed entities into nodes. A node whose
    /// placement, variables, state, collapse, staleness and children are
    /// what they were last time is the same node, shared with the snapshot
    /// before; `kept` holds those, with what they were resolved under.
    pub(crate) fn resolve(model: &ControllerViewModel, sections: &[EvaluatedSection], cx: SurfaceContext, kept: &mut SurfaceKept) -> Self {
        let mut snapshot = Self {
            display_variables: model.display_variables.clone(),
            display_values: model.display_variable_values.clone(),
            ..Self::default()
        };
        let inputs = (cx.generation, model.sibling_orders.clone());
        let mut prior = std::mem::take(&mut kept.nodes);
        if kept.inputs.as_ref() != Some(&inputs) {
            prior.clear();
            kept.inputs = Some(inputs);
        }
        let mut resolver = Resolver {
            model,
            cx,
            orders: model.sibling_orders.iter().cloned().collect(),
            next: FastHashMap::with_capacity_and_hasher(prior.len(), Default::default()),
            prior,
            prefixes: FastHashMap::default(),
            shared: crews_sharing_a_name(sections),
        };
        let root = model.template_config.effective_variables.iter().find(|variables| variables.node == NodeKey::Root);
        for region in sections {
            let definition = &region.definition;
            let mut metadata = BTreeMap::new();
            effective_metadata(root, &mut metadata);
            let content = resolve_content(region.root.as_deref(), &metadata, false, false, false);
            if let Some(error) = &content.error {
                snapshot.diagnostics.push(format!("region {}: {error}", definition.name));
            }
            resolver.prefixes = repository_prefixes(&region.entities);
            let placed = region.entities.iter().filter(|entity| entity.placement.is_some());
            let role = if holds_sections(placed) { Role::Container } else { Role::Section };
            let nodes = region.entities.iter().filter_map(|entity| resolver.node(entity, definition, Seat::top(role))).collect();
            snapshot.sections.push(Section {
                name: definition.name.clone(),
                default_host: definition.default_host.clone(),
                order: definition.order,
                pinned: definition.pinned,
                role,
                table: definition.table.clone(),
                content,
                nodes: apply_sibling_orders(nodes, &resolver.orders),
            });
        }
        kept.nodes = resolver.next;
        snapshot
    }
}

/// Whether any of these placements is a section someone made.
fn holds_sections<'a>(mut placed: impl Iterator<Item = &'a Rc<EvaluatedPlacement>>) -> bool {
    placed.any(|entity| entity.annotation.layout.as_deref() == Some("section"))
}

/// How a verb run on a subject stands, until its owner has done it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "run", rename_all = "kebab-case")]
pub enum VerbRun {
    Pending,
    Refused { why: String },
}

/// What resolving nodes reads besides their placements.
pub(crate) struct SurfaceContext<'a> {
    pub(crate) generation: u64,
    pub(crate) variables: &'a NodeVariables,
    /// How a node presenting an entity with these facts shows it.
    pub(crate) state: &'a dyn Fn(&EntityRef, &FactMap) -> PresentationState,
    /// Whether the entity a node presents has a stale provider.
    pub(crate) stale: &'a dyn Fn(&EntityRef) -> bool,
    /// Whether the subject a node presents has a URL.
    pub(crate) has_url: &'a dyn Fn(&EntityRef) -> bool,
    /// How the last verb run on the subject a node presents stands.
    pub(crate) verb_run: &'a dyn Fn(&EntityRef) -> Option<VerbRun>,
    /// What keeps each finished crew that Close all can't close open.
    pub(crate) held: &'a BTreeMap<EntityRef, String>,
    /// What a node presenting an entity in this state offers to close.
    pub(crate) close: &'a dyn Fn(&EntityRef, &PresentationState) -> Option<CloseKind>,
    /// The entities open in the active workspaces: their lines show through
    /// collapsed parents.
    pub(crate) active: &'a BTreeSet<EntityRef>,
}

/// A node's resolution, kept while what it was resolved from is the same.
#[derive(Debug)]
pub(crate) struct SurfaceMemo {
    placement: Rc<EvaluatedPlacement>,
    seat: Seat,
    variables: Option<Rc<EffectiveNodeVariables>>,
    state: PresentationState,
    collapsed: bool,
    stale: bool,
    has_url: bool,
    verb_run: Option<VerbRun>,
    held: Option<String>,
    close: Option<CloseKind>,
    subject_label: Option<String>,
    open_line: bool,
    node: Rc<PlacementNode>,
}

type SiblingOrders = Vec<(PlacementLoopKey, Vec<EntityRef>)>;

/// Resolved nodes, by the address of their placements, with what they were
/// resolved under: the template catalog's generation and the sibling orders.
#[derive(Debug, Default)]
pub(crate) struct SurfaceKept {
    inputs: Option<(u64, SiblingOrders)>,
    nodes: FastHashMap<*const EvaluatedPlacement, SurfaceMemo>,
}

struct Resolver<'a> {
    model: &'a ControllerViewModel,
    cx: SurfaceContext<'a>,
    orders: BTreeMap<PlacementLoopKey, Vec<EntityRef>>,
    prior: FastHashMap<*const EvaluatedPlacement, SurfaceMemo>,
    next: FastHashMap<*const EvaluatedPlacement, SurfaceMemo>,
    /// How the region shows each repository (`repository_prefixes`).
    prefixes: FastHashMap<String, String>,
    /// The crews another of their project has the name of
    /// (`crews_sharing_a_name`).
    shared: FastHashSet<EntityRef>,
}

impl Resolver<'_> {
    fn node(&mut self, entity: &Rc<EvaluatedPlacement>, region: &SurfaceRegionDefinition, seat: Seat) -> Option<Rc<PlacementNode>> {
        let key = entity.placement.as_ref()?;
        // The collapse set holds placements toggled away from their default.
        let collapsed = entity.annotation.default_collapsed != self.model.collapsed_placements.contains(key);
        let placed = || entity.children.iter().filter(|child| child.placement.is_some());
        let declared = entity.annotation.role;
        let role = seat.role(&entity.entity.kind, entity.annotation.layout.as_deref(), declared, holds_sections(placed()));
        let below = seat.child(role, collapsed, placed().filter(|child| child.entity.kind == system::GROUP).count());
        let children: Vec<_> = entity.children.iter().filter_map(|child| self.node(child, region, below)).collect();
        let children = apply_sibling_orders(children, &self.orders);
        let address = Rc::as_ptr(entity);
        let variables = self.cx.variables.get(&address).map(|memo| memo.resolved.clone());
        let state = (self.cx.state)(&entity.entity, &entity.metadata);
        let stale = (self.cx.stale)(&entity.entity);
        let has_url = (self.cx.has_url)(&entity.entity);
        let verb_run = (self.cx.verb_run)(&entity.entity);
        let held = match entity.parent {
            PlacementKey::Finished { .. } => self.cx.held.get(&entity.entity),
            _ => None,
        };
        let close = (self.cx.close)(&entity.entity, &state);
        let subject_label = match crew_presented(entity).filter(|crew| self.shared.contains(*crew)) {
            Some(crew) => Some(numbered_label(&entity.label, crew)),
            None => subject_label(entity, &self.prefixes),
        };
        // A reference leads to its subject's home, which is on the line.
        let open_line =
            !entity.annotation.reference && (self.cx.active.contains(&entity.entity) || children.iter().any(|child| child.open_line));
        if let Some(memo) = self.prior.remove(&address) {
            let same = Rc::ptr_eq(&memo.placement, entity)
                && match (&memo.variables, &variables) {
                    (Some(before), Some(now)) => Rc::ptr_eq(before, now),
                    (None, None) => true,
                    _ => false,
                }
                && memo.seat == seat
                && memo.state == state
                && memo.collapsed == collapsed
                && memo.stale == stale
                && memo.has_url == has_url
                && memo.verb_run == verb_run
                && memo.held.as_ref() == held
                && memo.close == close
                && memo.subject_label == subject_label
                && memo.open_line == open_line
                // Its summaries are its placement's, so the same with it.
                && memo.node.children.len() == children.len() + entity.annotation.summaries.len()
                && memo.node.children.iter().zip(&children).all(|(before, now)| Rc::ptr_eq(before, now));
            if same {
                let node = memo.node.clone();
                self.next.insert(address, memo);
                return Some(node);
            }
        }
        let mut node = resolve_node(
            entity,
            variables.as_deref(),
            region,
            state.clone(),
            collapsed,
            stale,
            has_url,
            verb_run.clone(),
            held.cloned(),
            close,
            subject_label.as_deref(),
            open_line,
            children,
        )?;
        node.children.extend(entity.annotation.summaries.iter().map(|summary| summary_node(entity, key, region, summary, below)));
        seat.place(&mut node, role, declared == Some(Role::Chip));
        let node = Rc::new(node);
        self.next.insert(
            address,
            SurfaceMemo {
                placement: entity.clone(),
                seat,
                variables,
                state,
                collapsed,
                stale,
                has_url,
                verb_run,
                held: held.cloned(),
                close,
                subject_label,
                open_line,
                node: node.clone(),
            },
        );
        Some(node)
    }
}

/// The crew a placement presents: itself, or the target of a pin.
fn crew_presented(entity: &EvaluatedPlacement) -> Option<&EntityRef> {
    let presented = match entity.entity.kind.as_str() {
        system::REF => match entity.metadata.get(system::TARGET)? {
            MetadataValue::EntityRefs(targets) => targets.first()?,
            _ => return None,
        },
        _ => &entity.entity,
    };
    (presented.kind == KIND_CONVOY).then_some(presented)
}

/// The crews shown that another crew of the same project shares its name
/// with, such as the attempts at one standing role.
fn crews_sharing_a_name(sections: &[EvaluatedSection]) -> FastHashSet<EntityRef> {
    /// The first crew met by each provider, project and name.
    type Named<'a> = FastHashMap<(&'a str, &'a str, &'a str), &'a EntityRef>;
    fn collect<'a>(entities: &'a [Rc<EvaluatedPlacement>], named: &mut Named<'a>, shared: &mut FastHashSet<EntityRef>) {
        for entity in entities {
            if let Some(crew) = crew_presented(entity) {
                let project = crew.id.rsplit_once('/').map_or("", |(project, _)| project);
                let first = *named.entry((&crew.provider, project, &entity.label)).or_insert(crew);
                // A reference or a pin shows the crew itself again.
                if first != crew {
                    shared.extend([first.clone(), crew.clone()]);
                }
            }
            collect(&entity.children, named, shared);
        }
    }
    let (mut named, mut shared) = (Named::default(), FastHashSet::default());
    for section in sections {
        collect(&section.entities, &mut named, &mut shared);
    }
    shared
}

/// A crew's label with what tells it from others of its name: the number of
/// its launch, which its address ends in (`…/convoy:<name>%23<n>`), or else
/// the name its address gives it.
fn numbered_label(label: &str, crew: &EntityRef) -> String {
    let name = crew.id.rsplit('/').next().unwrap_or_default();
    let name = name.split_once(':').map_or(name, |(_, name)| name);
    let number = name.rsplit_once("%23").map(|(_, number)| number);
    match number.filter(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())) {
        Some(number) => format!("{label} #{number}"),
        None => format!("{label} {name}"),
    }
}

/// Why the crew `facts` are of failed, on one line, if its fleet said.
fn failure(facts: &FactMap) -> Option<String> {
    let why = metadata_text(facts, KEY_CONVOY_MESSAGE).filter(|_| crew_outcome(facts) == Some(Outcome::Failed))?;
    Some(why.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|why| !why.is_empty())
}

/// How each repository of the subjects in a region is shown there. Surfaces
/// may compact a short reference to the prefix that is unique in the view
/// (flotilla ADR 0049): a repository goes by its name, or all of itself
/// where another of the region's has the same name, cut to the fewest
/// characters no other's shares. `flotilla-org/cleat!281` shows as `c!281`,
/// or `!281` when one repository shows.
fn repository_prefixes(entities: &[Rc<EvaluatedPlacement>]) -> FastHashMap<String, String> {
    fn collect<'a>(entities: &'a [Rc<EvaluatedPlacement>], repositories: &mut BTreeSet<&'a str>) {
        for entity in entities {
            if subject_mark(&entity.entity.kind).is_some() {
                if let Some(repository) = metadata_text(&entity.metadata, KEY_SUBJECT_REPOSITORY) {
                    repositories.insert(repository);
                }
            }
            collect(&entity.children, repositories);
        }
    }
    let mut repositories = BTreeSet::new();
    collect(entities, &mut repositories);
    let name = |repository: &'_ str| -> String { repository.rsplit('/').next().unwrap_or(repository).to_owned() };
    let mut names: FastHashMap<String, usize> = FastHashMap::default();
    for repository in &repositories {
        *names.entry(name(repository)).or_default() += 1;
    }
    let mut aliases: Vec<(String, &str)> = (repositories.iter())
        .map(|repository| {
            let alias = name(repository);
            (if names[&alias] > 1 { (*repository).to_owned() } else { alias }, *repository)
        })
        .collect();
    aliases.sort();
    // In sorted order an alias shares its longest common prefix with a
    // neighbour; one character more tells it apart, unless it is all shared.
    let common = |a: &str, b: &str| a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    (aliases.iter().enumerate())
        .map(|(i, (alias, repository))| {
            let before = i.checked_sub(1).map_or(0, |j| common(&aliases[j].0, alias));
            let after = aliases.get(i + 1).map_or(0, |next| common(alias, &next.0));
            let length = if aliases.len() == 1 { 0 } else { (before.max(after) + 1).min(alias.chars().count()) };
            ((*repository).to_owned(), alias.chars().take(length).collect())
        })
        .collect()
}

/// A subject's repository, as `owner/name` or however its forge names it.
pub const KEY_SUBJECT_REPOSITORY: &str = "subject.repository";
/// A change request's or issue's page, under the address flotilla's record of
/// its Forge gives.
pub const KEY_SUBJECT_WEB_URL: &str = "subject.web_url";
/// A change request's or issue's number in its repository.
/// Where a convoy's record lives, and what names it there: the verbs that
/// change it (resume, abandon) work only at that home.
pub const KEY_CONVOY_HOME: &str = "flotilla.convoy.home";
pub const KEY_CONVOY_NAME: &str = "flotilla.convoy.name";
pub const KEY_CONVOY_PROJECT_REF: &str = "flotilla.convoy.project_ref";
/// What flotilla says of a convoy's phase: of a failed one, why.
pub const KEY_CONVOY_MESSAGE: &str = "flotilla.convoy.message";
/// How ready a convoy's sandbox is, and the machine it is on.
pub const KEY_CONVOY_READINESS: &str = "flotilla.convoy.readiness";
pub const KEY_CONVOY_HOST: &str = "flotilla.convoy.host";
/// How `flotilla` names the daemon a subject was read from, as the arguments
/// that go before its subcommand: a command about a row goes to the row's own
/// fleet, whatever others this machine can use.
pub const KEY_FLOTILLA_DAEMON: &str = "flotilla.daemon";
pub const KEY_SUBJECT_NUMBER: &str = "subject.number";

/// A change request's short reference marks it `!`, an issue's `#`.
fn subject_mark(kind: &str) -> Option<char> {
    match kind {
        "cr" => Some('!'),
        "issue" => Some('#'),
        _ => None,
    }
}

/// A subject's compact reference: its repository prefix, mark and number.
fn subject_label(entity: &EvaluatedPlacement, prefixes: &FastHashMap<String, String>) -> Option<String> {
    let mark = subject_mark(&entity.entity.kind)?;
    let repository = metadata_text(&entity.metadata, KEY_SUBJECT_REPOSITORY)?;
    let number = metadata_text(&entity.metadata, KEY_SUBJECT_NUMBER)?;
    Some(format!("{}{mark}{number}", prefixes.get(repository)?))
}

/// Resolve the declared tier without measuring or shortening producer text.
/// Returns true when a shorter tier had to fall back to the full label; a
/// frontend may apply its own measured elision to that fallback.
pub fn apply_declared_abbreviation(metadata: &mut FactMap, binding: &str, explicit: Option<AbbreviationTier>) -> bool {
    let Some((selected, producer_supplied)) = declared_abbreviation(metadata, binding, explicit) else {
        return false;
    };
    let selected = selected.to_owned();
    metadata.insert("display.label".to_owned().into(), MetadataValue::Text(selected.into()));
    !producer_supplied
}

/// The label `binding`'s tier selects, and whether its producer supplied it.
fn declared_abbreviation<'a>(metadata: &'a FactMap, binding: &str, explicit: Option<AbbreviationTier>) -> Option<(&'a str, bool)> {
    let tier = explicit.map(|tier| tier.as_str()).or_else(|| metadata_text(metadata, &format!("var.{binding}.tier"))).unwrap_or("full");
    let full = metadata_text(metadata, "display.label");
    let medium = metadata_text(metadata, "display.label.medium");
    let short = metadata_text(metadata, "display.label.short");
    match tier {
        "short" => short.or(medium).map(|label| (label, true)).or_else(|| full.map(|label| (label, false))),
        "medium" => medium.map(|label| (label, true)).or_else(|| full.map(|label| (label, false))),
        _ => full.map(|label| (label, true)),
    }
}

fn metadata_text<'a>(metadata: &'a FactMap, key: &str) -> Option<&'a str> {
    match metadata.get(key) {
        Some(MetadataValue::Text(value)) => Some(value),
        _ => None,
    }
}

fn effective_metadata(variables: Option<&EffectiveNodeVariables>, metadata: &mut FactMap) -> Option<EffectiveNodeVariables> {
    let variables = variables?;
    for (name, value) in &variables.values {
        metadata.insert(format!("var.{name}").into(), MetadataValue::Text(value.value.as_str().into()));
    }
    Some(variables.clone())
}

/// The run cover rows under `parent` in `region` share.
fn cover_siblings(region: &str, parent: PlacementKey) -> PlacementLoopKey {
    PlacementLoopKey { region: region.to_owned(), parent, binding: UNPLACED_WORKSPACES_SECTION.to_owned() }
}

/// Apply host-owned sibling orders to each run of siblings sharing a loop
/// invocation. Named entities come first in the saved order; an entity the
/// order doesn't name goes after its nearest data-order predecessor already
/// placed, or first; names that no longer match are skipped.
fn apply_sibling_orders(nodes: Vec<Rc<PlacementNode>>, orders: &BTreeMap<PlacementLoopKey, Vec<EntityRef>>) -> Vec<Rc<PlacementNode>> {
    if orders.is_empty() {
        return nodes;
    }
    let mut out = Vec::with_capacity(nodes.len());
    let mut nodes = nodes.into_iter().peekable();
    while let Some(first) = nodes.next() {
        let mut run = vec![first];
        while nodes.peek().is_some_and(|n| n.loop_key == run[0].loop_key) {
            run.push(nodes.next().unwrap());
        }
        match orders.get(&run[0].loop_key) {
            Some(order) => out.extend(order_run(run, order)),
            None => out.extend(run),
        }
    }
    out
}

fn order_run(data: Vec<Rc<PlacementNode>>, order: &[EntityRef]) -> Vec<Rc<PlacementNode>> {
    // Data indices in display order: saved names first, once each, then each
    // unnamed index after its nearest data-order predecessor already placed.
    let index_of = |entity: &EntityRef| data.iter().position(|n| &n.entity == entity);
    let mut placed: Vec<usize> = Vec::with_capacity(data.len());
    for index in order.iter().filter_map(index_of) {
        if !placed.contains(&index) {
            placed.push(index);
        }
    }
    for index in 0..data.len() {
        if placed.contains(&index) {
            continue;
        }
        let at = (0..index).rev().find_map(|before| placed.iter().position(|&p| p == before)).map_or(0, |position| position + 1);
        placed.insert(at, index);
    }
    let mut data: Vec<Option<Rc<PlacementNode>>> = data.into_iter().map(Some).collect();
    placed.into_iter().filter_map(|index| data[index].take()).collect()
}

#[allow(clippy::too_many_arguments)]
fn resolve_node(
    entity: &EvaluatedPlacement,
    variables: Option<&EffectiveNodeVariables>,
    region: &SurfaceRegionDefinition,
    state: PresentationState,
    collapsed: bool,
    stale: bool,
    has_url: bool,
    verb_run: Option<VerbRun>,
    held: Option<String>,
    close: Option<CloseKind>,
    subject_label: Option<&str>,
    open_line: bool,
    children: Vec<Rc<PlacementNode>>,
) -> Option<PlacementNode> {
    let key = entity.placement.clone()?;
    let mut facts = entity.metadata.clone();
    let variables = variables.and_then(|variables| effective_metadata(Some(variables), Rc::make_mut(&mut facts)));
    let form = region
        .promotions
        .iter()
        .find(|p| facts.get(p.when.as_str()) == Some(&MetadataValue::Bool(true)))
        .map(|p| &p.form)
        .unwrap_or(&region.form)
        .clone();
    let slot = if form == DISPLAY_FORM_COMPACT { entity.templates.compact.as_deref() } else { entity.templates.detail.as_deref() };
    let mut display_facts = facts.clone();
    let declared = declared_abbreviation(&display_facts, &entity.binding, entity.tier)
        .map(|(label, _)| label)
        .filter(|label| metadata_text(&display_facts, "display.label") != Some(label))
        .map(str::to_owned);
    if let Some(label) = subject_label.map(str::to_owned).or(declared) {
        Rc::make_mut(&mut display_facts).insert("display.label".to_owned().into(), MetadataValue::Text(label.into()));
    }
    Some(PlacementNode {
        content: resolve_content(slot, &display_facts, collapsed, !entity.children.is_empty(), true),
        detail: {
            let mut detail = resolve_content(entity.templates.detail.as_deref(), &facts, collapsed, !entity.children.is_empty(), false);
            detail.fields.extend(entity.annotation.related_detail.iter().cloned());
            detail
        },
        layout: entity.annotation.layout.clone(),
        state,
        loop_key: PlacementLoopKey { region: region.name.clone(), parent: entity.parent.clone(), binding: entity.binding.clone() },
        key,
        entity: entity.entity.clone(),
        label: match crew_presented(entity) {
            Some(_) => subject_label.unwrap_or(&entity.label).to_owned(),
            None => entity.label.clone(),
        },
        form,
        facts,
        variables,
        collapsed,
        stale,
        has_url,
        verb_run,
        outcome: crew_outcome(&entity.metadata),
        why: failure(&entity.metadata),
        held,
        closes: (entity.entity.kind == FINISHED_KIND)
            .then(|| Closes { crews: children.iter().filter(|crew| crew.held.is_none()).count(), of: children.len() }),
        close,
        role: Role::Row,
        depth: 0,
        indent: 0,
        discloses: false,
        in_card: false,
        reference: entity.annotation.reference,
        revealed: entity.annotation.revealed,
        open_line,
        children,
    })
}

fn resolve_content(
    slot: Option<&ResolvedTemplateSlot>,
    metadata: &FactMap,
    collapsed: bool,
    collapsible: bool,
    reserve_columns: bool,
) -> Content {
    let Some(slot) = slot else {
        return Content::default();
    };
    let mut presented = Presented::default();
    let fields = if let Some(ready) = &slot.render_ready {
        let context = TemplateConfigMatchContext {
            slot: TemplateConfigSlot::Compact,
            node_kind: TemplateConfigNodeKind::Entity,
            metadata,
            collapsed,
            collapsible,
            active_tab_name: None,
        };
        presented = Presented::by(ready, context);
        ready
            .fields
            .iter()
            .filter(|spec| !spec.structured_only && spec.presents.is_none())
            .filter_map(|spec| {
                spec.render(context).or_else(|| {
                    reserve_columns.then(|| TemplateConfigRenderedField {
                        class: spec.class,
                        priority: spec.priority,
                        value: String::new(),
                        source: None,
                    })
                })
            })
            .collect()
    } else {
        slot.fields
            .iter()
            .map(|field| TemplateConfigRenderedField {
                class: TemplateConfigFieldClass::Priority,
                priority: Some(field.priority),
                value: field.text.clone(),
                source: field.source.clone(),
            })
            .collect()
    };
    Content {
        fields,
        presented,
        controls: slot.render_ready.as_ref().map(|r| r.controls.clone()).unwrap_or_default(),
        chrome: slot.render_ready.as_ref().map(|r| r.chrome.clone()).unwrap_or_default(),
        template_name: Some(slot.template_name.clone()),
        effective_kdl: slot.effective_kdl.clone(),
        error: slot.resolve_error.clone(),
    }
}

#[cfg(test)]
impl SurfaceKept {
    pub(crate) fn nodes_census(&self) -> Vec<&Rc<PlacementNode>> {
        self.nodes.values().map(|memo| &memo.node).collect()
    }
}

#[cfg(test)]
impl PlacementNode {
    /// Count what a node holds, and its children not counted yet.
    pub(crate) fn census(&self, census: &mut Census, prefix: &str) {
        census.key(&format!("{prefix}: keys"), &self.key);
        census.string(&format!("{prefix}: loop keys"), &self.loop_key.region);
        census.key(&format!("{prefix}: loop keys"), &self.loop_key.parent);
        census.string(&format!("{prefix}: loop keys"), &self.loop_key.binding);
        census.entity(&format!("{prefix}: entity refs"), &self.entity);
        census.string(&format!("{prefix}: labels"), &self.label);
        census.string(&format!("{prefix}: forms"), &self.form);
        if let Some(layout) = &self.layout {
            census.string(&format!("{prefix}: layouts"), layout);
        }
        for (what, content) in [("content", &self.content), ("detail", &self.detail)] {
            for field in &content.fields {
                census.string(&format!("{prefix}: {what} field values"), &field.value);
                if let Some(source) = &field.source {
                    census.string(&format!("{prefix}: {what} field sources"), &source.key);
                    census.value(&format!("{prefix}: {what} field sources"), &source.value);
                }
            }
            if let Some(kdl) = content.effective_kdl.written().filter(|kdl| census.first(kdl)) {
                census.string(&format!("{prefix}: {what} effective KDL"), kdl);
            }
            if let Some(name) = &content.template_name {
                census.string(&format!("{prefix}: {what} template names"), name);
            }
        }
        if census.first(&self.facts) {
            census.facts(&format!("{prefix}: facts"), &format!("{prefix}: fact keys (not shared)"), &self.facts);
        }
        if let Some(variables) = &self.variables {
            variables_census(census, &format!("{prefix}: variables"), variables);
        }
        for child in &self.children {
            if census.first(child) {
                child.census(census, prefix);
            }
        }
    }
}
