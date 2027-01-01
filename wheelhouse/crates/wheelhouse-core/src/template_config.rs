use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use kdl::{KdlDocument, KdlNode, KdlValue};
use serde::{Deserialize, Serialize};

use crate::workspace_layout::{LayoutDefinition, TemplateSlot};
use crate::{DisplayVariableValue, FactMap, MetadataValue, ResolvedTemplateFieldSource};

pub fn parse_template_config_json(input: &str) -> Result<ExternalTemplateConfig, TemplateConfigError> {
    let config = serde_json::from_str::<ExternalTemplateConfig>(input).map_err(|source| TemplateConfigError::Parse(source.to_string()))?;
    config.validate()?;
    Ok(config)
}

pub fn parse_template_config_kdl(input: &str) -> Result<ExternalTemplateConfig, TemplateConfigError> {
    let document = input.parse::<KdlDocument>().map_err(|source| TemplateConfigError::Parse(source.to_string()))?;
    if document.nodes().iter().any(|node| node.name().value() == "grouping") {
        return Err(TemplateConfigError::Validation("grouping rules were replaced by placement queries".into()));
    }
    let version = document.get_arg("version").map(kdl_u32).transpose()?.unwrap_or_else(default_template_config_version);
    let templates =
        document.nodes().iter().filter(|node| node.name().value() == "template").map(parse_kdl_template).collect::<Result<Vec<_>, _>>()?;
    let fragments =
        document.nodes().iter().filter(|node| node.name().value() == "fragment").map(parse_kdl_fragment).collect::<Result<Vec<_>, _>>()?;
    let variables = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "variable")
        .map(parse_kdl_node_variable)
        .collect::<Result<Vec<_>, _>>()?;
    let display_variables = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "display-variable")
        .map(parse_kdl_display_variable)
        .collect::<Result<Vec<_>, _>>()?;
    let sets = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "set")
        .map(parse_kdl_variable_setter)
        .collect::<Result<Vec<_>, _>>()?;
    let regions =
        document.nodes().iter().filter(|node| node.name().value() == "region").map(parse_kdl_region).collect::<Result<Vec<_>, _>>()?;
    let placements = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "placement")
        .map(parse_kdl_placement)
        .collect::<Result<Vec<_>, _>>()?;
    let visibility = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "visibility")
        .map(parse_kdl_visibility)
        .collect::<Result<Vec<_>, _>>()?;
    let tree = parse_kdl_tree(&document)?;
    let mut strips = document.nodes().iter().filter(|node| node.name().value() == "strip");
    let strip = strips.next().map(|node| crate::tool_strip::parse_kdl_strip(node, None)).transpose()?.unwrap_or_default();
    if strips.next().is_some() {
        return Err(TemplateConfigError::Validation("the default strip is declared twice".into()));
    }
    let workspaces = document
        .nodes()
        .iter()
        .filter(|node| node.name().value() == "workspace")
        .map(|node| {
            let kind = kdl_required_prop_string(node, "kind")?;
            let (slots, layouts, strip) = crate::workspace_layout::parse_kdl_workspace(node, &kind)?;
            Ok(WorkspaceDefinition { kind, name: kdl_prop_string(node, "name"), slots, layouts, strip })
        })
        .collect::<Result<Vec<_>, TemplateConfigError>>()?;
    let config = ExternalTemplateConfig {
        version,
        templates,
        fragments,
        variables,
        display_variables,
        sets,
        regions,
        placements,
        visibility,
        workspaces,
        strip,
        tree,
    };
    config.validate()?;
    Ok(config)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ExternalTemplateConfig {
    #[serde(default = "default_template_config_version")]
    pub version: u32,
    #[serde(default)]
    pub templates: Vec<TemplateConfigDefinition>,
    #[serde(default)]
    pub fragments: Vec<TemplateConfigFragmentDefinition>,
    #[serde(default)]
    pub variables: Vec<NodeVariableDefinition>,
    #[serde(default)]
    pub display_variables: Vec<TemplateVariableDefinition>,
    #[serde(default)]
    pub sets: Vec<TemplateVariableSetter>,
    #[serde(default)]
    pub regions: Vec<SurfaceRegionDefinition>,
    #[serde(default)]
    pub placements: Vec<PlacementDefinition>,
    #[serde(default)]
    pub visibility: Vec<PlacementVisibility>,
    #[serde(default)]
    pub workspaces: Vec<WorkspaceDefinition>,
    /// The tool strip of a workspace whose kind declares none, and what every
    /// strip calls its layouts and its entries' states.
    #[serde(default)]
    pub strip: crate::tool_strip::StripDefinition,
    /// The sidebar's tree, drawn by rules.
    #[serde(default)]
    pub tree: TreeRules,
}

/// An entity kind whose entities are workspace subjects: each opens a
/// workspace, whether or not its provider says how to fill it yet. The
/// workspace's Slots show what can't connect as unavailable, and fill in as
/// their content resolves, so opening one never waits for an opening recipe.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct WorkspaceDefinition {
    pub kind: String,
    /// What a workspace opened from this template by its name is called,
    /// unless it is opened with a name of its own.
    #[serde(default)]
    pub name: Option<String>,
    /// The kind's template slots and layouts
    /// (docs/core/sidebar-design/workspace-layouts.md).
    #[serde(default)]
    pub slots: Vec<TemplateSlot>,
    #[serde(default)]
    pub layouts: Vec<LayoutDefinition>,
    /// What its tool strip lists (docs/core/sidebar-design/tool-strip.md).
    #[serde(default)]
    pub strip: crate::tool_strip::StripDefinition,
}

impl WorkspaceDefinition {
    /// Whether the declaration has a template, rather than only making its
    /// kind openable.
    pub fn has_template(&self) -> bool {
        !self.slots.is_empty() || !self.layouts.is_empty() || !self.strip.is_empty()
    }
}

impl ExternalTemplateConfig {
    fn validate(&self) -> Result<(), TemplateConfigError> {
        if self.version != 1 {
            return Err(TemplateConfigError::Validation(format!("unsupported template config version: {}", self.version)));
        }
        if let Some(workspace) =
            self.workspaces.iter().find(|workspace| workspace.kind.is_empty() || workspace.kind.trim() != workspace.kind)
        {
            return Err(TemplateConfigError::Validation(format!(
                "workspace kind {:?} must be a kind, without surrounding spaces",
                workspace.kind
            )));
        }
        let mut kinds = BTreeSet::new();
        for workspace in &self.workspaces {
            if !kinds.insert(&workspace.kind) {
                return Err(TemplateConfigError::Validation(format!("workspace kind {} is declared twice", workspace.kind)));
            }
            crate::workspace_layout::validate(&workspace.kind, &workspace.slots, &workspace.layouts)?;
            crate::tool_strip::validate(Some(&workspace.kind), &workspace.strip)?;
        }
        crate::tool_strip::validate(None, &self.strip)?;
        let mut names = BTreeSet::new();
        for template in &self.templates {
            if template.name.trim().is_empty() {
                return Err(TemplateConfigError::Validation("template name cannot be empty".to_owned()));
            }
            if !names.insert(template.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate template name: {}", template.name)));
            }
            if template.operations.is_empty()
                && template.sets.is_empty()
                && template.loops.is_empty()
                && template.apply_template.is_none()
                && template.extends.is_none()
            {
                return Err(TemplateConfigError::Validation(format!(
                    "template {} must define at least one field, set, or extends",
                    template.name
                )));
            }
            let mut field_names = BTreeSet::new();
            for operation in &template.operations {
                if let TemplateConfigFieldOperation::Set { field } = operation {
                    if !field_names.insert(field.name.clone()) {
                        return Err(TemplateConfigError::Validation(format!(
                            "template {} has duplicate field name: {}",
                            template.name, field.name
                        )));
                    }
                    if field.sources.is_empty() {
                        return Err(TemplateConfigError::Validation(format!("template {} has a field with no sources", template.name)));
                    }
                }
            }
            let mut setter_names = BTreeSet::new();
            for setter in &template.sets {
                setter.validate()?;
                if !setter_names.insert(setter.name.clone()) {
                    return Err(TemplateConfigError::Validation(format!(
                        "template {} has duplicate variable setter: {}",
                        template.name, setter.name
                    )));
                }
            }
            let template_binding = template.name.split('/').next().unwrap_or(&template.name).to_owned();
            validate_placement_loops(&template.loops, &BTreeSet::from([template_binding]))?;
        }
        let mut fragment_names = BTreeSet::new();
        for fragment in &self.fragments {
            if fragment.name.trim().is_empty() {
                return Err(TemplateConfigError::Validation("fragment name cannot be empty".to_owned()));
            }
            if !fragment_names.insert(fragment.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate fragment name: {}", fragment.name)));
            }
            let mut field_names = BTreeSet::new();
            for operation in &fragment.operations {
                if let TemplateConfigFieldOperation::Set { field } = operation {
                    if !field_names.insert(field.name.clone()) {
                        return Err(TemplateConfigError::Validation(format!(
                            "fragment {} has duplicate field name: {}",
                            fragment.name, field.name
                        )));
                    }
                    if field.sources.is_empty() {
                        return Err(TemplateConfigError::Validation(format!("fragment {} has a field with no sources", fragment.name)));
                    }
                }
            }
        }
        for placement in &self.placements {
            validate_placement_loops(&placement.loops, &BTreeSet::new())?;
        }
        let mut variable_names = BTreeSet::new();
        for variable in &self.variables {
            if variable.name.trim().is_empty() {
                return Err(TemplateConfigError::Validation("variable name cannot be empty".to_owned()));
            }
            if !variable_names.insert(variable.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate variable name: {}", variable.name)));
            }
            variable.validate()?;
        }
        let local_variables = self.variables.iter().map(|variable| (variable.name.as_str(), variable)).collect::<BTreeMap<_, _>>();
        for (scope, setter) in self
            .sets
            .iter()
            .map(|setter| ("config", setter))
            .chain(self.templates.iter().flat_map(|template| template.sets.iter().map(move |setter| (template.name.as_str(), setter))))
        {
            if local_variables.get(setter.name.as_str()).is_some_and(|variable| !variable.accepts(&setter.value)) {
                return Err(TemplateConfigError::Validation(format!(
                    "{scope} sets variable {} to disallowed value {}",
                    setter.name, setter.value
                )));
            }
        }
        let mut display_variable_names = BTreeSet::new();
        for variable in &self.display_variables {
            if variable.name.trim().is_empty() {
                return Err(TemplateConfigError::Validation("display variable name cannot be empty".to_owned()));
            }
            if !display_variable_names.insert(variable.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate display variable name: {}", variable.name)));
            }
            variable.validate()?;
        }
        let mut visibility_names = BTreeSet::new();
        for policy in &self.visibility {
            if policy.name.trim().is_empty() || !visibility_names.insert(policy.name.clone()) {
                return Err(TemplateConfigError::Validation("visibility policy names must be nonempty and unique".into()));
            }
            for rule in &policy.rules {
                for name in std::iter::once(&rule.visible_when).chain(rule.and_visible_when.iter()) {
                    if !self
                        .display_variables
                        .iter()
                        .any(|variable| &variable.name == name && matches!(variable.variable_type, TemplateVariableType::Bool))
                    {
                        return Err(TemplateConfigError::Validation(format!(
                            "visibility {} requires boolean display variable {} in the same config",
                            policy.name, name
                        )));
                    }
                }
                if rule.predicates.is_empty()
                    || rule
                        .predicates
                        .iter()
                        .any(|predicate| predicate.key.is_empty() || predicate.value.is_some() == predicate.exists.is_some())
                {
                    return Err(TemplateConfigError::Validation(format!(
                        "visibility {} requires predicates with exactly one of value or exists",
                        policy.name
                    )));
                }
            }
        }
        for template in &self.templates {
            check_visibility(&template.loops, &visibility_names)?;
        }
        for placement in &self.placements {
            check_visibility(&placement.loops, &visibility_names)?;
        }
        for workspace in &self.workspaces {
            for item in workspace.strip.loops() {
                check_visibility(std::slice::from_ref(item), &visibility_names)?;
            }
        }
        for item in self.strip.loops() {
            check_visibility(std::slice::from_ref(item), &visibility_names)?;
        }
        let mut setter_names = BTreeSet::new();
        for setter in &self.sets {
            setter.validate()?;
            if !setter_names.insert(setter.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate config variable setter: {}", setter.name)));
            }
        }
        let mut region_names = BTreeSet::new();
        for region in &self.regions {
            if region.name.trim().is_empty() {
                return Err(TemplateConfigError::Validation("region name cannot be empty".to_owned()));
            }
            if region.default_host.as_ref().is_some_and(|host| host.trim().is_empty()) {
                return Err(TemplateConfigError::Validation(format!("region {} default-host cannot be empty", region.name)));
            }
            if !region_names.insert(region.name.clone()) {
                return Err(TemplateConfigError::Validation(format!("duplicate region name: {}", region.name)));
            }
            if region.form.trim().is_empty() {
                return Err(TemplateConfigError::Validation(format!("region {} form cannot be empty", region.name)));
            }
            // A named placement must resolve. Falling through silently to the
            // legacy path (or to nothing) on a typo is exactly the failure mode
            // this slice refuses everywhere else.
            //
            // Checked within the document: regions all come from one layer, and
            // a config that declares a region names its placements beside it. A
            // region referencing a placement from another layer would need this
            // moved to catalog construction, where the whole stack is visible.
            if let Some(placement) = region.placement.as_deref() {
                if !self.placements.iter().any(|declared| declared.name == placement) {
                    return Err(TemplateConfigError::Validation(format!(
                        "region {} names placement {placement}, which is not declared",
                        region.name
                    )));
                }
            }
            if let Some(table) = &region.table {
                if table.link.trim().is_empty() {
                    return Err(TemplateConfigError::Validation(format!("region {} table cannot be empty", region.name)));
                }
                if region.placement.is_some() || region.roots.is_some() {
                    return Err(TemplateConfigError::Validation(format!("region {} names both a table and entities to list", region.name)));
                }
            }
            for promotion in &region.promotions {
                if promotion.when.trim().is_empty() || promotion.form.trim().is_empty() {
                    return Err(TemplateConfigError::Validation(format!(
                        "region {} promotion must declare non-empty when and form",
                        region.name
                    )));
                }
            }
            if let Some(roots) = region.roots.as_deref() {
                if region.placement.is_some() {
                    return Err(TemplateConfigError::Validation(format!("region {} names both a placement and roots", region.name)));
                }
                if !self.tree.roots.iter().any(|declared| declared.name == roots) {
                    return Err(TemplateConfigError::Validation(format!(
                        "region {} names roots {roots}, which are not declared",
                        region.name
                    )));
                }
                // Each subject has one home: two regions drawing the same
                // roots would place each twice.
                if let Some(other) = self
                    .regions
                    .iter()
                    .take_while(|other| !std::ptr::eq(*other, region))
                    .find(|other| other.roots.as_deref() == Some(roots))
                {
                    return Err(TemplateConfigError::Validation(format!(
                        "regions {} and {} both name roots {roots}; each roots block is drawn once",
                        other.name, region.name
                    )));
                }
            }
        }
        self.tree.validate()?;
        Ok(())
    }
}

fn collect_visibility_names(loops: &[PlacementLoop], names: &mut BTreeSet<String>) {
    for item in loops {
        if let Some(name) = &item.visibility {
            names.insert(name.clone());
        }
        collect_visibility_names(&item.loops, names);
    }
}

fn check_visibility(loops: &[PlacementLoop], names: &BTreeSet<String>) -> Result<(), TemplateConfigError> {
    for item in loops {
        if item.visibility.as_ref().is_some_and(|name| !names.contains(name)) {
            return Err(TemplateConfigError::Validation(format!("loop {} references an undeclared visibility policy", item.binding)));
        }
        check_visibility(&item.loops, names)?;
    }
    Ok(())
}

fn validate_forward_source(
    binding: &str,
    in_key: Option<&str>,
    of: Option<&str>,
    enclosing: &BTreeSet<String>,
) -> Result<(), TemplateConfigError> {
    if in_key.is_some() != of.is_some()
        || in_key.is_some_and(|key| key.trim().is_empty())
        || of.is_some_and(|name| !enclosing.contains(name))
    {
        return Err(TemplateConfigError::Validation(format!(
            "loop {binding} requires a nonempty in= with of= naming an enclosing binding"
        )));
    }
    Ok(())
}

pub(crate) fn validate_placement_loops(loops: &[PlacementLoop], enclosing: &BTreeSet<String>) -> Result<(), TemplateConfigError> {
    let mut bindings = BTreeSet::new();
    for loop_definition in loops {
        if !bindings.insert(loop_definition.binding.clone()) {
            return Err(TemplateConfigError::Validation(format!("duplicate sibling loop binding {}", loop_definition.binding)));
        }
        if loop_definition.binding.ends_with('s') {
            return Err(TemplateConfigError::Validation(format!("loop binding {} must be singular", loop_definition.binding)));
        }
        if enclosing.contains(&loop_definition.binding) {
            return Err(TemplateConfigError::Validation(format!("loop binding {} shadows an enclosing binding", loop_definition.binding)));
        }
        validate_forward_source(&loop_definition.binding, loop_definition.in_key.as_deref(), loop_definition.of.as_deref(), enclosing)?;
        for predicate in &loop_definition.predicates {
            if predicate.value.is_some() == predicate.of.is_some() {
                return Err(TemplateConfigError::Validation(format!(
                    "loop {} predicate {} must declare exactly one of value or of",
                    loop_definition.binding, predicate.key
                )));
            }
            if let Some(of) = predicate.of.as_ref() {
                if !enclosing.contains(of) {
                    return Err(TemplateConfigError::Validation(format!(
                        "loop {} refers to unbound enclosing loop {of}",
                        loop_definition.binding
                    )));
                }
            }
        }
        let mut scope = enclosing.clone();
        scope.insert(loop_definition.binding.clone());
        validate_placement_loops(&loop_definition.loops, &scope)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateConfigLayerKind {
    User,
    Repo,
    Project,
    Fleet,
    Bundled,
}

impl TemplateConfigLayerKind {
    fn rank(self) -> u8 {
        match self {
            Self::User => 0,
            Self::Repo => 1,
            Self::Project => 2,
            Self::Fleet => 3,
            Self::Bundled => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Repo => "repo",
            Self::Project => "project",
            Self::Fleet => "fleet",
            Self::Bundled => "bundled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateConfigOrigin {
    pub layer: TemplateConfigLayerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership: Option<String>,
    pub source: String,
}

impl TemplateConfigOrigin {
    pub fn label(&self) -> String {
        match self.membership.as_deref() {
            Some(membership) => format!("{}:{} ({})", self.layer.as_str(), membership, self.source),
            None => format!("{} ({})", self.layer.as_str(), self.source),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateConfigLayer {
    origin: TemplateConfigOrigin,
    config: ExternalTemplateConfig,
}

impl TemplateConfigLayer {
    pub fn user(source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self::new(TemplateConfigLayerKind::User, None, source, config)
    }

    pub fn repo(membership: impl Into<String>, source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self::new(TemplateConfigLayerKind::Repo, Some(membership.into()), source, config)
    }

    pub fn project(membership: impl Into<String>, source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self::new(TemplateConfigLayerKind::Project, Some(membership.into()), source, config)
    }

    pub fn fleet(source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self::new(TemplateConfigLayerKind::Fleet, None, source, config)
    }

    pub fn bundled(source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self::new(TemplateConfigLayerKind::Bundled, None, source, config)
    }

    fn new(layer: TemplateConfigLayerKind, membership: Option<String>, source: impl Into<String>, config: ExternalTemplateConfig) -> Self {
        Self { origin: TemplateConfigOrigin { layer, membership, source: source.into() }, config }
    }

    fn applies_to(&self, metadata: &FactMap) -> bool {
        let membership_key = match self.origin.layer {
            TemplateConfigLayerKind::Repo => Some("vcs.repo"),
            TemplateConfigLayerKind::Project => Some("flotilla.project"),
            TemplateConfigLayerKind::User | TemplateConfigLayerKind::Fleet | TemplateConfigLayerKind::Bundled => None,
        };
        membership_key.is_none_or(|key| self.origin.membership.as_deref() == metadata_text(metadata, key))
    }
}

/// A template's place in a catalog's layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TemplateAddress {
    layer: usize,
    template: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateConfigCatalog {
    layers: Vec<TemplateConfigLayer>,
    display_variables: Vec<TemplateVariableDefinition>,
    regions: Vec<SurfaceRegionDefinition>,
    placements: Vec<PlacementDefinition>,
    visibility: Vec<PlacementVisibility>,
    workspace_kinds: BTreeSet<String>,
    /// The tree's rules, from the layer whose regions are used.
    tree: TreeRules,
    /// Each roots block's entries as loops, for matching them in the index.
    root_loops: Vec<Vec<PlacementLoop>>,
}

impl Default for TemplateConfigCatalog {
    fn default() -> Self {
        Self::from_layers(vec![TemplateConfigLayer::bundled("templates/flotilla-default.kdl", bundled_default_config())])
    }
}

impl TemplateConfigCatalog {
    pub fn from_config(config: ExternalTemplateConfig) -> Self {
        Self::from_layers(vec![TemplateConfigLayer::user("<memory>", config)])
    }

    pub fn with_bundled_defaults(config: ExternalTemplateConfig) -> Self {
        Self::from_layers(vec![
            TemplateConfigLayer::user("<configured>", config),
            TemplateConfigLayer::bundled("templates/flotilla-default.kdl", bundled_default_config()),
        ])
    }

    pub fn from_layers(mut layers: Vec<TemplateConfigLayer>) -> Self {
        layers.sort_by_key(|layer| layer.origin.layer.rank());
        let mut seen_display_variables = BTreeSet::new();
        let display_variables = layers
            .iter()
            .flat_map(|layer| layer.config.display_variables.iter())
            .filter(|variable| seen_display_variables.insert(variable.name.clone()))
            .cloned()
            .collect();
        // A layer's regions come with the tree rules beside them.
        let (regions, tree) = layers
            .iter()
            .find_map(|layer| (!layer.config.regions.is_empty()).then(|| (layer.config.regions.clone(), layer.config.tree.clone())))
            .unwrap_or_default();
        let mut seen_placements = BTreeSet::new();
        let placements: Vec<PlacementDefinition> = layers
            .iter()
            .flat_map(|layer| layer.config.placements.iter())
            .filter(|placement| seen_placements.insert(placement.name.clone()))
            .cloned()
            .collect();
        let mut referenced_visibility = BTreeSet::new();
        for placement in &placements {
            collect_visibility_names(&placement.loops, &mut referenced_visibility);
        }
        for layer in &layers {
            for template in &layer.config.templates {
                collect_visibility_names(&template.loops, &mut referenced_visibility);
            }
            for workspace in &layer.config.workspaces {
                for item in workspace.strip.loops() {
                    collect_visibility_names(std::slice::from_ref(item), &mut referenced_visibility);
                }
            }
            for item in layer.config.strip.loops() {
                collect_visibility_names(std::slice::from_ref(item), &mut referenced_visibility);
            }
        }
        let mut seen_visibility = BTreeSet::new();
        let visibility = layers
            .iter()
            .flat_map(|layer| &layer.config.visibility)
            .filter(|policy| referenced_visibility.contains(&policy.name) && seen_visibility.insert(policy.name.clone()))
            .cloned()
            .collect();
        let workspace_kinds = layers.iter().flat_map(|layer| &layer.config.workspaces).map(|workspace| workspace.kind.clone()).collect();
        let root_loops = tree.roots.iter().map(|roots| roots.entries.iter().map(ChildEntry::as_loop).collect()).collect();
        Self { layers, display_variables, regions, placements, visibility, workspace_kinds, tree, root_loops }
    }

    /// Whether entities of `kind` are workspace subjects (`workspace kind=…`),
    /// declared in any layer.
    pub fn opens_workspace(&self, kind: &str) -> bool {
        self.workspace_kinds.contains(kind)
    }

    /// The template for subjects of `kind` with `facts`: the declaration
    /// with slots or layouts from the highest-ranked layer that applies to
    /// the subject.
    pub fn workspace_template(&self, kind: &str, facts: &FactMap) -> Option<&WorkspaceDefinition> {
        self.layers
            .iter()
            .filter(|layer| layer.applies_to(facts))
            .flat_map(|layer| &layer.config.workspaces)
            .find(|workspace| workspace.kind == kind && workspace.has_template())
    }

    /// The strip of a workspace whose kind declares none: the highest-ranked
    /// layer's.
    pub fn default_strip(&self) -> Option<&crate::tool_strip::StripDefinition> {
        self.layers.iter().map(|layer| &layer.config.strip).find(|strip| !strip.is_empty())
    }

    /// That each section opens a workspace some layer has a template of.
    pub fn check_opens(&self) -> Result<(), TemplateConfigError> {
        for region in &self.regions {
            let Some(table) = &region.table else { continue };
            let mut templates = self.layers.iter().flat_map(|layer| &layer.config.workspaces).filter(|workspace| workspace.has_template());
            if !templates.any(|workspace| workspace.kind == table.opens) {
                let message = format!("region {} opens {}, which no workspace template is for", region.name, table.opens);
                return Err(TemplateConfigError::Validation(message));
            }
        }
        Ok(())
    }

    pub fn resolve(&self, context: TemplateConfigMatchContext<'_>) -> Result<Option<TemplateConfigResolved>, TemplateConfigResolveError> {
        let Some((requested_name, declared)) = template_name_for(context) else {
            return Ok(None);
        };
        let stack = self.layer_stack(context.metadata);
        let found = find_template(&stack, &requested_name).or_else(|| {
            (!declared).then(|| {
                let bundled_name = format!("flotilla/{requested_name}");
                find_bundled_template(&stack, &bundled_name).or_else(|| {
                    (context.node_kind == TemplateConfigNodeKind::Entity)
                        .then(|| {
                            let fallback_name = format!("flotilla/entity/{}", context.slot.convention_form()?);
                            find_bundled_template(&stack, &fallback_name)
                        })
                        .flatten()
                })
            })?
        });
        let Some((layer, template)) = found else {
            if declared {
                return Err(TemplateConfigResolveError::UnknownDeclaredTemplate(requested_name));
            }
            return Ok(None);
        };
        let mut template_stack = vec![];
        let mut fragment_stack = vec![];
        let mut resolved = flatten_template(&stack, layer, template, &mut template_stack, &mut fragment_stack)?;
        resolved.name = requested_name;
        if resolved.slot != context.slot || resolved.node_kind != context.node_kind {
            return Err(TemplateConfigResolveError::BindingMismatch {
                name: resolved.name,
                expected_slot: context.slot,
                actual_slot: resolved.slot,
                expected_node_kind: context.node_kind,
                actual_node_kind: resolved.node_kind,
            });
        }
        Ok(Some(resolved))
    }

    pub fn len(&self) -> usize {
        self.layers.iter().map(|layer| layer.config.templates.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn template_names(&self) -> Vec<String> {
        self.layers.iter().flat_map(|layer| layer.config.templates.iter()).map(|template| template.name.clone()).collect()
    }

    pub fn visibility(&self) -> &[PlacementVisibility] {
        &self.visibility
    }

    pub fn display_variables(&self) -> &[TemplateVariableDefinition] {
        &self.display_variables
    }

    /// Every loop binding declared in placements and templates: the names a
    /// placement key's segments use.
    pub fn loop_bindings(&self) -> BTreeSet<String> {
        fn walk(loops: &[PlacementLoop], names: &mut BTreeSet<String>) {
            for item in loops {
                names.insert(item.binding.clone());
                walk(&item.loops, names);
            }
        }
        let mut names = BTreeSet::new();
        for placement in &self.placements {
            walk(&placement.loops, &mut names);
        }
        for layer in &self.layers {
            for template in &layer.config.templates {
                walk(&template.loops, &mut names);
            }
        }
        if !self.tree.is_empty() {
            names.extend(self.tree.entries().map(|entry| entry.name.clone()));
            names.extend([TREE_DEFAULT_SEGMENT.to_owned(), TREE_ORPHAN_SEGMENT.to_owned()]);
        }
        names
    }

    /// Every fact key placement reads: loop matches, `in` lists, order keys
    /// and visibility rules, in placements and templates. Entity kind and ID
    /// come from the entity itself and are not included.
    pub fn placement_fact_keys(&self) -> BTreeSet<String> {
        fn walk(loops: &[PlacementLoop], keys: &mut BTreeSet<String>) {
            for item in loops {
                keys.extend(item.predicates.iter().map(|p| p.key.clone()));
                keys.extend(item.in_key.iter().cloned());
                keys.extend(item.order.iter().map(|o| o.key.clone()));
                walk(&item.loops, keys);
            }
        }
        let mut keys = BTreeSet::new();
        for placement in &self.placements {
            walk(&placement.loops, &mut keys);
        }
        for layer in &self.layers {
            for template in &layer.config.templates {
                walk(&template.loops, &mut keys);
            }
            for workspace in &layer.config.workspaces {
                for item in workspace.strip.loops() {
                    walk(std::slice::from_ref(item), &mut keys);
                }
            }
            for item in layer.config.strip.loops() {
                walk(std::slice::from_ref(item), &mut keys);
            }
        }
        for policy in &self.visibility {
            for rule in &policy.rules {
                keys.extend(rule.predicates.iter().map(|p| p.key.clone()));
            }
        }
        if !self.tree.is_empty() {
            keys.extend(TREE_PARENT_KEYS.iter().map(|key| (*key).to_owned()));
            for entry in self.tree.entries() {
                keys.extend(entry.predicates.iter().map(|p| p.key.clone()));
                keys.extend(entry.order.iter().map(|o| o.key.clone()));
            }
            for rule in self.tree.rules.iter().chain(&self.tree.default) {
                keys.extend(rule.predicates.iter().map(|p| p.key.clone()));
            }
        }
        keys.remove("entity.kind");
        keys.remove("entity.id");
        keys
    }

    pub fn variables(&self, metadata: &FactMap) -> Vec<ResolvedNodeVariableDefinition> {
        self.variable_scope(metadata).declarations
    }

    pub fn variable_scope(&self, metadata: &FactMap) -> ResolvedVariableScope {
        let stack = self.layer_stack(metadata);
        let mut seen = BTreeSet::new();
        let declarations = stack
            .iter()
            .copied()
            .flat_map(|layer| {
                layer
                    .config
                    .variables
                    .iter()
                    .map(move |definition| ResolvedNodeVariableDefinition { definition: definition.clone(), origin: layer.origin.clone() })
            })
            .filter(|variable| seen.insert(variable.definition.name.clone()))
            .collect::<Vec<_>>();
        let declaration_by_name =
            declarations.iter().map(|resolved| (resolved.definition.name.as_str(), &resolved.definition)).collect::<BTreeMap<_, _>>();
        let mut setters = vec![];
        let mut warnings = vec![];
        let mut seen = BTreeSet::new();
        for resolved in stack.iter().copied().flat_map(|layer| {
            layer.config.sets.iter().map(move |setter| ResolvedVariableSetter { setter: setter.clone(), origin: layer.origin.clone() })
        }) {
            if !seen.insert(resolved.setter.name.clone()) {
                continue;
            }
            let Some(declaration) = declaration_by_name.get(resolved.setter.name.as_str()) else {
                warnings.push(format!("{} sets undeclared node variable {}", resolved.origin.label(), resolved.setter.name,));
                continue;
            };
            if !declaration.accepts(&resolved.setter.value) {
                warnings.push(format!(
                    "{} sets node variable {} to disallowed value {}",
                    resolved.origin.label(),
                    resolved.setter.name,
                    resolved.setter.value,
                ));
                continue;
            }
            setters.push(resolved);
        }
        ResolvedVariableScope { declarations, setters, warnings }
    }

    pub fn config_variable_setters(&self, metadata: &FactMap) -> Vec<ResolvedVariableSetter> {
        self.variable_scope(metadata).setters
    }

    pub fn regions(&self) -> &[SurfaceRegionDefinition] {
        &self.regions
    }

    /// The tree's rules (`roots`, `rule`, `default`).
    pub fn tree(&self) -> &TreeRules {
        &self.tree
    }

    /// The roots block `name`: its entries, each with the loop that matches
    /// it in the placement index.
    pub(crate) fn roots(&self, name: &str) -> Option<(&[ChildEntry], &[PlacementLoop])> {
        let at = self.tree.roots.iter().position(|roots| roots.name == name)?;
        Some((&self.tree.roots[at].entries, &self.root_loops[at]))
    }

    pub fn placement(&self, name: &str) -> Option<&PlacementDefinition> {
        self.placements.iter().find(|placement| placement.name == name)
    }

    pub fn placement_template<'a>(&'a self, name: &str, metadata: &FactMap) -> Option<&'a TemplateConfigDefinition> {
        self.placement_template_address(name, metadata).map(|address| self.template_at(address))
    }

    /// The template the sidebar gives an entity of `kind` with `facts`
    /// wherever it places one: the one the first loop over that kind
    /// (`kind=` and `apply-template`) whose constant matches the facts also
    /// meet applies, in the placements, then in the templates of the layers
    /// that apply to `facts`, each depth first. Matches on an enclosing
    /// loop's binding (`of=`) are left out, as they depend on where the
    /// entity is placed. None when no loop applies one.
    pub(crate) fn applied_template_for_kind(&self, kind: &str, facts: &FactMap) -> Option<String> {
        let meets = |p: &PlacementPredicate| match (&p.value, &p.of) {
            (Some(value), None) => facts.get(p.key.as_str()).and_then(placement_index_text).as_deref() == Some(value.as_str()),
            // Only an `of=` match: the parser refuses existence tests and
            // matches without `value=` or `of=`.
            _ => true,
        };
        let first = |loops: &[PlacementLoop]| -> Option<String> {
            fn walk(loops: &[PlacementLoop], kind: &str, meets: &dyn Fn(&PlacementPredicate) -> bool) -> Option<String> {
                loops.iter().find_map(|item| {
                    let of_kind =
                        item.predicates.iter().any(|p| p.key == "entity.kind" && p.of.is_none() && p.value.as_deref() == Some(kind));
                    match &item.apply_template {
                        Some(name) if of_kind && item.predicates.iter().all(meets) => {
                            Some(if name.is_empty() { format!("{kind}/line") } else { name.clone() })
                        }
                        _ => walk(&item.loops, kind, meets),
                    }
                })
            }
            walk(loops, kind, &meets)
        };
        // The tree's own rule for the kind, when it has one; the default
        // rule's template is not a kind's own.
        let ruled = self.tree.rules.iter().find_map(|rule| {
            let of_kind = rule.predicates.iter().any(|p| p.key == "entity.kind" && p.value.as_deref() == Some(kind));
            (of_kind && rule.predicates.iter().all(meets)).then(|| rule.apply_template.clone()).flatten()
        });
        ruled.or_else(|| self.placements.iter().find_map(|placement| first(&placement.loops))).or_else(|| {
            self.layer_stack(facts).iter().flat_map(|layer| &layer.config.templates).find_map(|template| first(&template.loops))
        })
    }

    /// Where `placement_template` finds `name`, to find it again without
    /// searching while this catalog lasts.
    pub(crate) fn placement_template_address(&self, name: &str, metadata: &FactMap) -> Option<TemplateAddress> {
        self.layers.iter().enumerate().filter(|(_, layer)| layer.applies_to(metadata)).find_map(|(layer, config)| {
            config.config.templates.iter().position(|template| template.name == name).map(|template| TemplateAddress { layer, template })
        })
    }

    pub(crate) fn template_at(&self, address: TemplateAddress) -> &TemplateConfigDefinition {
        &self.layers[address.layer].config.templates[address.template]
    }

    /// Resolve the render surface of a template reached through
    /// `apply-template`. Placement-only templates may omit the normal slot and
    /// node-kind declarations, for which compact/entity is the rendering
    /// convention, but otherwise use the same inheritance and operation
    /// pipeline as every other template consumer.
    pub fn resolve_placement_template(
        &self,
        name: &str,
        metadata: &FactMap,
    ) -> Result<Option<TemplateConfigResolved>, TemplateConfigResolveError> {
        let stack = self.layer_stack(metadata);
        let Some((layer, template)) = find_template(&stack, name) else {
            return Ok(None);
        };
        let mut inherited_slot = None;
        let mut inherited_node_kind = None;
        let mut cursor = Some(template);
        let mut seen = BTreeSet::new();
        while let Some(candidate) = cursor {
            if !seen.insert(candidate.name.as_str()) {
                break;
            }
            inherited_slot = inherited_slot.or(candidate.slot);
            inherited_node_kind = inherited_node_kind.or(candidate.node_kind);
            if inherited_slot.is_some() && inherited_node_kind.is_some() {
                break;
            }
            cursor = candidate.extends.as_deref().and_then(|parent| find_template(&stack, parent).map(|(_, template)| template));
        }
        let mut template = template.clone();
        template.slot = inherited_slot.or(Some(TemplateConfigSlot::Compact));
        template.node_kind = inherited_node_kind.or(Some(TemplateConfigNodeKind::Entity));
        let mut resolved = flatten_template(&stack, layer, &template, &mut vec![], &mut vec![])?;
        resolved.name = name.to_owned();
        Ok(Some(resolved))
    }

    fn layer_stack(&self, metadata: &FactMap) -> Vec<&TemplateConfigLayer> {
        self.layers.iter().filter(|layer| layer.applies_to(metadata)).collect()
    }

    /// What `resolve(context)` reads of `context`: the template its facts ask
    /// for and the layers that apply to them. Contexts with the same key
    /// resolve the same, while this catalog lasts.
    pub(crate) fn resolution_key(&self, context: TemplateConfigMatchContext<'_>) -> ResolutionKey {
        ResolutionKey {
            template: ResolutionTemplate::Slot { slot: context.slot, node_kind: context.node_kind, name: template_name_for(context) },
            layers: self.applying(context.metadata),
        }
    }

    /// What `resolve_placement_template(name, metadata)` reads, likewise.
    pub(crate) fn placement_resolution_key(&self, name: &str, metadata: &FactMap) -> ResolutionKey {
        ResolutionKey { template: ResolutionTemplate::Placement(name.to_owned()), layers: self.applying(metadata) }
    }

    fn applying(&self, metadata: &FactMap) -> Box<[bool]> {
        self.layers.iter().map(|layer| layer.applies_to(metadata)).collect()
    }
}

/// See `TemplateConfigCatalog::resolution_key`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ResolutionKey {
    template: ResolutionTemplate,
    layers: Box<[bool]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ResolutionTemplate {
    Slot { slot: TemplateConfigSlot, node_kind: TemplateConfigNodeKind, name: Option<(String, bool)> },
    Placement(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SurfaceRegionDefinition {
    pub name: String,
    pub root_template: String,
    /// Opaque host preference; user layout remains host-owned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_host: Option<String>,
    /// Lower first; absent values preserve declaration order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i64>,
    pub form: String,
    /// Optional entity query for this section; sections may contain only fields or controls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// Or the roots of the tree it shows, drawn by the tree's rules
    /// (`roots "<name>"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<String>,
    /// Or the rows of a table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<SectionTable>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promotions: Vec<SurfaceFormPromotion>,
}

/// The rows a section lists in place of entities, a line each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SectionTable {
    /// The table and which of its rows, as a table View's link says them.
    pub link: String,
    /// The kind of the workspace template its heading opens, as do its rows,
    /// each at itself.
    pub opens: String,
}

/// Host-side default ordering: omitted hints use declaration index; ties retain
/// declaration order. Saved user positions must not be sorted with this key.
pub fn region_placement_sort_key(order: Option<i64>, declaration_index: usize) -> (i64, usize) {
    // Inventories cannot realistically exceed i64::MAX regions, but keep this
    // public helper total for any usize index a host supplies.
    (order.unwrap_or_else(|| i64::try_from(declaration_index).unwrap_or(i64::MAX)), declaration_index)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SurfaceFormPromotion {
    pub when: String,
    pub form: String,
}

/// A named placement selects a section's entities using catalog queries.
///
/// Loops nest lexically or hand off to a named entity template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementDefinition {
    pub name: String,
    pub loops: Vec<PlacementLoop>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementLoop {
    /// The lexical binding and placement-identity component of this loop.
    pub binding: String,
    /// Forward edge list on a bound entity; preserves producer order without `order`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "in")]
    pub in_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Enclosing lexical binding that owns the forward list named by `in`.
    pub of: Option<String>,
    /// Optional shared visibility policy, applied after indexed selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    pub predicates: Vec<PlacementPredicate>,
    /// Fact keys are compared in declaration order. Entity identity is always
    /// appended as the final tie-break, so both declared and undeclared order
    /// are total and stable across model rebuilds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<PlacementOrder>,
    #[serde(default)]
    pub fields: Vec<TemplateConfigFieldSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// Its placements start collapsed (`default-collapsed=true`). The rail's
    /// collapse set records placements toggled away from their default, so
    /// for these it holds the expanded ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub default_collapsed: bool,
    /// A loop-local abbreviation tier. When omitted, rendering reads the
    /// node-scoped `<binding>.tier` variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<AbbreviationTier>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loops: Vec<PlacementLoop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_template: Option<String>,
}

/// Ordered, first-match visibility rules. Unmatched entities remain visible.
/// Policies never select entities or change activation; loops opt into them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementVisibility {
    pub name: String,
    pub rules: Vec<PlacementVisibilityRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementVisibilityRule {
    pub predicates: Vec<VisibilityPredicate>,
    pub visible_when: String,
    #[serde(default)]
    /// Optional second boolean gate; deserializes as `and-visible-when`.
    pub and_visible_when: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct VisibilityPredicate {
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub exists: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AbbreviationTier {
    Full,
    Medium,
    Short,
}

impl AbbreviationTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Medium => "medium",
            Self::Short => "short",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementOrder {
    pub key: String,
    #[serde(default)]
    pub natural: bool,
    #[serde(default)]
    pub direction: PlacementOrderDirection,
    #[serde(default)]
    pub absent: PlacementOrderAbsent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementOrderDirection {
    #[default]
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementOrderAbsent {
    First,
    #[default]
    Last,
}

/// Fact equality against a constant.
///
/// Every predicate must be answerable by the `(key, value)` index the
/// controller builds once per model. That is a hard constraint, not a
/// stylistic one: an unindexable predicate turns a nested loop into a scan,
/// and nested scans are quadratic in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct PlacementPredicate {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}

/// The fact keys that link a node to its parent in the sidebar's tree:
/// a subject's parents (`subject.parent`), a local group's section
/// (`.section`), a workspace's or reference's group (`.group`), and the
/// project a local workspace lives with (`flotilla.project`, its ID).
pub const TREE_PARENT_KEYS: [&str; 4] = ["subject.parent", ".section", ".group", "flotilla.project"];
/// The key segment of a child no entry of its parent's rule lists.
pub const TREE_DEFAULT_SEGMENT: &str = "default";
/// The key segment of a node shown at the top, or in the default group,
/// because its parent isn't shown.
pub const TREE_ORPHAN_SEGMENT: &str = "orphan";

/// The sidebar's tree, drawn by rules (docs/design/sidebar-rules.md,
/// decision 8). A region with `roots=` shows the tree from those roots. A
/// node's children are the entities whose parent links name it; each takes
/// its placement (role, collapse, order) from the first entry of its
/// parent's rule that lists it, else the default rule's, and its template
/// and children from its own rule: the first that matches it, else the
/// default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TreeRules {
    #[serde(default)]
    pub roots: Vec<RootsDefinition>,
    #[serde(default)]
    pub rules: Vec<RuleDefinition>,
    #[serde(default)]
    pub default: Option<RuleDefinition>,
}

/// A named list of what a tree starts from.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RootsDefinition {
    pub name: String,
    pub entries: Vec<ChildEntry>,
    /// The sorts its level's view menu offers.
    #[serde(default)]
    pub sorts: Vec<SortChoice>,
}

/// How nodes a rule matches are drawn, and how their children show.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RuleDefinition {
    pub name: String,
    /// What it matches: `kind=` and constant matches. Empty for the default.
    #[serde(default)]
    pub predicates: Vec<PlacementPredicate>,
    /// How its nodes draw, unless the entry placing one says otherwise.
    #[serde(default)]
    pub role: Option<RuleRole>,
    /// The template giving its nodes' fields.
    #[serde(default)]
    pub apply_template: Option<String>,
    /// How its nodes' children show, first matching entry first.
    #[serde(default)]
    pub children: Vec<ChildEntry>,
    /// The sorts its nodes' view menu offers for their children.
    #[serde(default)]
    pub sorts: Vec<SortChoice>,
    /// The default rule's only: the order of the children no entry lists.
    #[serde(default)]
    pub order: Vec<PlacementOrder>,
}

/// One kind of child (or `any`), or one kind of root: which ones, and how
/// they show.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ChildEntry {
    /// Its key segment and sibling-order run: the kind without a leading
    /// `.`, or `item` for `any`, unless named.
    pub name: String,
    /// None: any kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Constant matches besides the kind: a child of the kind that fails
    /// them is not shown.
    #[serde(default)]
    pub predicates: Vec<PlacementPredicate>,
    #[serde(default)]
    pub role: Option<RuleRole>,
    /// Drawn in its parent's row (`layout="inline"`).
    #[serde(default)]
    pub inline: bool,
    #[serde(default)]
    pub collapsed: bool,
    /// Listed, so not given the default, but not shown.
    #[serde(default)]
    pub hidden: bool,
    /// What its parent's view can hide (sidebar-rules.md, decision 12).
    #[serde(default)]
    pub hides: Vec<HideFilter>,
    /// Its finished crews leave the level: each shows only while a workspace
    /// of its own is open, in the group with this label ending the outermost
    /// level that has one (decision 15).
    #[serde(default)]
    pub finished: Option<String>,
    #[serde(default)]
    pub order: Vec<PlacementOrder>,
    #[serde(default)]
    pub tier: Option<AbbreviationTier>,
}

/// A named Show filter on a children entry: the children it matches are
/// hidden while their parent's view has the name turned off. Its matches all
/// hold; several with one name hide what any of them matches. With no
/// matches it hides them all.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct HideFilter {
    pub name: String,
    #[serde(default)]
    pub predicates: Vec<PlacementPredicate>,
    /// How its summary names one of what it hides ("1 issue"), when the name
    /// reads only as a plural; the name otherwise.
    #[serde(default)]
    pub one: Option<String>,
}

/// A sort a level's view menu offers: a fact key, and its label there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SortChoice {
    pub key: String,
    pub label: String,
}

/// How a rule's node is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleRole {
    Card,
    Row,
    Chip,
    Section,
}

impl TreeRules {
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.rules.is_empty() && self.default.is_none()
    }

    /// Every entry: roots' and rules' children.
    pub fn entries(&self) -> impl Iterator<Item = &ChildEntry> {
        self.roots.iter().flat_map(|roots| &roots.entries).chain(self.rules.iter().chain(&self.default).flat_map(|rule| &rule.children))
    }

    fn validate(&self) -> Result<(), TemplateConfigError> {
        let invalid = |message: String| Err(TemplateConfigError::Validation(message));
        let mut roots = BTreeSet::new();
        for block in &self.roots {
            if !roots.insert(&block.name) {
                return invalid(format!("roots {} are declared twice", block.name));
            }
            if let Some(entry) = block.entries.iter().find(|entry| entry.kind.is_none()) {
                return invalid(format!("roots {} entry {} must name a kind", block.name, entry.name));
            }
            if let Some(entry) = block.entries.iter().find(|entry| !entry.hides.is_empty()) {
                return invalid(format!("roots {} entry {} hides; only a rule's children do", block.name, entry.name));
            }
            if let Some(entry) = block.entries.iter().find(|entry| entry.finished.is_some()) {
                return invalid(format!("roots {} entry {} groups what finished; only a rule's children do", block.name, entry.name));
            }
            validate_entries(&format!("roots {}", block.name), &block.entries)?;
        }
        let mut names = BTreeSet::new();
        for rule in &self.rules {
            if rule.name.trim().is_empty() || !names.insert(&rule.name) {
                return invalid(format!("rule names must be nonempty and unique: {:?}", rule.name));
            }
            if rule.predicates.is_empty() {
                return invalid(format!("rule {} matches every node; declare kind= or a match, or make it the default", rule.name));
            }
            if !rule.order.is_empty() {
                return invalid(format!("rule {} declares an order; an entry orders what it lists", rule.name));
            }
            validate_entries(&format!("rule {}", rule.name), &rule.children)?;
        }
        if let Some(default) = &self.default {
            if !default.predicates.is_empty() {
                return invalid("the default rule matches every node; it takes no kind= or match".into());
            }
            validate_entries("the default rule", &default.children)?;
        }
        Ok(())
    }
}

fn validate_entries(owner: &str, entries: &[ChildEntry]) -> Result<(), TemplateConfigError> {
    let mut names = BTreeSet::new();
    for entry in entries {
        if entry.name.is_empty() || [TREE_DEFAULT_SEGMENT, TREE_ORPHAN_SEGMENT].contains(&entry.name.as_str()) {
            return Err(TemplateConfigError::Validation(format!("{owner} has an entry named {:?}, which is reserved", entry.name)));
        }
        if !names.insert(&entry.name) {
            return Err(TemplateConfigError::Validation(format!("{owner} has two entries named {}; name= one of them", entry.name)));
        }
        if entry.hides.iter().any(|hide| hide.name.is_empty()) {
            return Err(TemplateConfigError::Validation(format!("{owner} entry {} hides under an empty name", entry.name)));
        }
    }
    Ok(())
}

impl ChildEntry {
    /// The loop matching what this entry lists in the placement index: its
    /// kind and constant matches, and order.
    pub(crate) fn as_loop(&self) -> PlacementLoop {
        let mut predicates = self.predicates.clone();
        if let Some(kind) = &self.kind {
            predicates.insert(0, PlacementPredicate { key: "entity.kind".into(), value: Some(kind.clone()), of: None });
        }
        PlacementLoop {
            binding: self.name.clone(),
            in_key: None,
            of: None,
            visibility: None,
            predicates,
            order: self.order.clone(),
            fields: vec![],
            layout: None,
            default_collapsed: self.collapsed,
            tier: self.tier,
            loops: vec![],
            apply_template: None,
        }
    }
}

fn parse_kdl_tree(document: &KdlDocument) -> Result<TreeRules, TemplateConfigError> {
    let mut tree = TreeRules::default();
    for node in document.nodes() {
        match node.name().value() {
            "roots" => {
                let name = kdl_node_arg_string(node, 0).unwrap_or("tree").to_owned();
                let (entries, sorts) =
                    node.children().map(|children| parse_kdl_entries(children, &format!("roots {name}"))).transpose()?.unwrap_or_default();
                tree.roots.push(RootsDefinition { name, entries, sorts });
            }
            "rule" => {
                let name = kdl_required_arg_string(node, 0, "rule name")?;
                tree.rules.push(parse_kdl_rule(node, name)?);
            }
            "default" => {
                if tree.default.is_some() {
                    return Err(TemplateConfigError::Validation("the default rule is declared twice".into()));
                }
                tree.default = Some(parse_kdl_rule(node, TREE_DEFAULT_SEGMENT.to_owned())?);
            }
            _ => {}
        }
    }
    Ok(tree)
}

fn parse_kdl_rule(node: &KdlNode, name: String) -> Result<RuleDefinition, TemplateConfigError> {
    let invalid = |message: String| TemplateConfigError::Validation(message);
    let mut rule =
        RuleDefinition { name, predicates: vec![], role: None, apply_template: None, children: vec![], sorts: vec![], order: vec![] };
    if let Some(kind) = kdl_optional_string(node, "kind")? {
        rule.predicates.push(PlacementPredicate { key: "entity.kind".into(), value: Some(kind), of: None });
    }
    for child in node.children().map(|children| children.nodes()).unwrap_or_default() {
        match child.name().value() {
            "role" => rule.role = Some(parse_kdl_rule_role(&kdl_required_arg_string(child, 0, "role")?)?),
            "apply-template" => {
                if rule.apply_template.is_some() {
                    return Err(invalid(format!("rule {} applies more than one template", rule.name)));
                }
                rule.apply_template = Some(kdl_required_arg_string(child, 0, "template name")?);
            }
            "match" => rule.predicates.push(parse_kdl_placement_predicate(child, &rule.name, &BTreeSet::new())?),
            "order" => rule.order.push(parse_kdl_placement_order(child)?),
            "children" => {
                let (entries, sorts) = child
                    .children()
                    .map(|children| parse_kdl_entries(children, &format!("rule {}", rule.name)))
                    .transpose()?
                    .unwrap_or_default();
                rule.children.extend(entries);
                rule.sorts.extend(sorts);
            }
            other => return Err(invalid(format!("rule {} has unsupported child {other}", rule.name))),
        }
    }
    Ok(rule)
}

fn parse_kdl_rule_role(value: &str) -> Result<RuleRole, TemplateConfigError> {
    match value {
        "card" => Ok(RuleRole::Card),
        "row" => Ok(RuleRole::Row),
        "chip" => Ok(RuleRole::Chip),
        "section" => Ok(RuleRole::Section),
        other => Err(TemplateConfigError::Validation(format!("unsupported role {other}: card, row, chip or section"))),
    }
}

/// `kind "<kind>" …` or `any …`, each with `name=`, `role=`, `inline=`,
/// `collapsed=`, `hidden=`, `finished=`, `order=` (with `natural=`) and `tier=`, and a
/// block of constant `match`es, `order`s and `hide "<name>"` filters (each
/// with its own `match`es); and `sort "<key>" label=…`, the sorts the
/// level's view menu offers.
fn parse_kdl_entries(children: &KdlDocument, owner: &str) -> Result<(Vec<ChildEntry>, Vec<SortChoice>), TemplateConfigError> {
    let invalid = |message: String| TemplateConfigError::Validation(message);
    let flag = |node: &KdlNode, key: &str| -> Result<bool, TemplateConfigError> {
        node.get(key)
            .map(|entry| entry.value().as_bool().ok_or_else(|| invalid(format!("{owner}: {key} must be a boolean"))))
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let (mut entries, mut sorts) = (vec![], vec![]);
    for node in children.nodes() {
        let kind = match node.name().value() {
            "kind" => Some(kdl_required_arg_string(node, 0, "kind")?),
            "any" => None,
            "sort" => {
                let key = kdl_required_arg_string(node, 0, "sort key")?;
                let label = kdl_optional_string(node, "label")?.unwrap_or_else(|| key.clone());
                if sorts.iter().any(|sort: &SortChoice| sort.key == key) {
                    return Err(invalid(format!("{owner} offers sort {key} twice")));
                }
                sorts.push(SortChoice { key, label });
                continue;
            }
            other => return Err(invalid(format!("{owner} lists {other}; an entry is kind \"<kind>\" or any"))),
        };
        let name = match kdl_optional_string(node, "name")? {
            Some(name) => name,
            None => kind.as_deref().map(|kind| kind.trim_start_matches('.').to_owned()).unwrap_or_else(|| "item".to_owned()),
        };
        let mut order = vec![];
        if let Some(key) = kdl_optional_string(node, "order")? {
            order.push(PlacementOrder { key, natural: flag(node, "natural")?, direction: Default::default(), absent: Default::default() });
        }
        let (mut predicates, mut hides) = (vec![], vec![]);
        for child in node.children().map(|children| children.nodes()).unwrap_or_default() {
            match child.name().value() {
                "match" => predicates.push(parse_kdl_placement_predicate(child, &name, &BTreeSet::new())?),
                "order" => order.push(parse_kdl_placement_order(child)?),
                "hide" => {
                    let hide = kdl_required_arg_string(child, 0, "hide name")?;
                    let mut matches = vec![];
                    for test in child.children().map(|children| children.nodes()).unwrap_or_default() {
                        if test.name().value() != "match" {
                            return Err(invalid(format!("{owner} entry {name} hide {hide} has unsupported child {}", test.name().value())));
                        }
                        matches.push(parse_kdl_placement_predicate(test, &name, &BTreeSet::new())?);
                    }
                    hides.push(HideFilter { name: hide, predicates: matches, one: kdl_optional_string(child, "one")? });
                }
                other => return Err(invalid(format!("{owner} entry {name} has unsupported child {other}"))),
            }
        }
        let tier = kdl_optional_string(node, "tier")?
            .map(|tier| match tier.as_str() {
                "full" => Ok(AbbreviationTier::Full),
                "medium" => Ok(AbbreviationTier::Medium),
                "short" => Ok(AbbreviationTier::Short),
                other => Err(invalid(format!("{owner} entry {name} has unsupported abbreviation tier {other}"))),
            })
            .transpose()?;
        entries.push(ChildEntry {
            role: kdl_optional_string(node, "role")?.map(|role| parse_kdl_rule_role(&role)).transpose()?,
            inline: flag(node, "inline")?,
            collapsed: flag(node, "collapsed")?,
            hidden: flag(node, "hidden")?,
            hides,
            finished: kdl_optional_string(node, "finished")?,
            name,
            kind,
            predicates,
            order,
            tier,
        });
    }
    Ok((entries, sorts))
}

/// The text a value is indexed under. Predicates compare against this, so a
/// config writes `value="true"` for a bool and `value="3"` for an integer.
///
/// Lists and group paths have no scalar posting. EntityRefs are indexed
/// separately, one typed entity identity per posting, by PlacementIndex.
pub fn placement_index_text(value: &MetadataValue) -> Option<String> {
    match value {
        MetadataValue::Text(text) => Some(text.to_string()),
        MetadataValue::Bool(flag) => Some(flag.to_string()),
        MetadataValue::Integer(number) => Some(number.to_string()),
        MetadataValue::StringList(_) | MetadataValue::GroupPath(_) | MetadataValue::EntityRefs(_) => None,
    }
}

fn bundled_default_config() -> ExternalTemplateConfig {
    parse_template_config_kdl(include_str!("../../../templates/flotilla-default.kdl")).expect("bundled template config must remain valid")
}

#[derive(Debug, Clone, Copy)]
pub struct TemplateConfigMatchContext<'a> {
    pub slot: TemplateConfigSlot,
    pub node_kind: TemplateConfigNodeKind,
    pub metadata: &'a FactMap,
    pub collapsed: bool,
    pub collapsible: bool,
    pub active_tab_name: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateConfigResolved {
    pub name: String,
    pub slot: TemplateConfigSlot,
    pub node_kind: TemplateConfigNodeKind,
    pub fields: Vec<TemplateConfigResolvedField>,
    pub controls: Vec<TemplateControlSpec>,
    pub chrome: ChromeSpec,
    pub setters: Vec<ResolvedVariableSetter>,
    pub chain: Vec<TemplateConfigChainEntry>,
    pub is_bundled: bool,
}

impl TemplateConfigResolved {
    pub fn render_fields(&self, context: TemplateConfigMatchContext<'_>) -> Vec<TemplateConfigRenderedField> {
        self.fields.iter().filter_map(|field| field.spec.render(context)).collect()
    }

    pub fn render_ready(&self) -> TemplateConfigRenderReady {
        TemplateConfigRenderReady {
            fields: self.fields.iter().map(|field| field.spec.clone()).collect(),
            controls: self.controls.clone(),
            chrome: self.chrome.clone(),
        }
    }

    pub fn dump_kdl(&self) -> String {
        let chain = self.chain.iter().map(|entry| format!("{} [{}]", entry.name, entry.origin.label())).collect::<Vec<_>>().join(" -> ");
        let mut output = format!("// chain: {chain}\n");
        output.push_str(&format!(
            "template {} slot={} node-kind={} {{\n",
            quote_kdl(&self.name),
            quote_kdl(self.slot.as_str()),
            quote_kdl(self.node_kind.as_str()),
        ));
        for setter in &self.setters {
            output.push_str(&format!(
                "  // origin: {}\n  set {} {}\n",
                setter.origin.label(),
                quote_kdl(&setter.setter.name),
                quote_kdl(&setter.setter.value),
            ));
        }
        for primitive in &self.chrome.primitives {
            output.push_str(&primitive.to_kdl(2));
        }
        for field in &self.fields {
            output.push_str(&format!("  // origin: {}\n", field.origin.label()));
            output.push_str(&field.spec.to_kdl(2));
        }
        for control in &self.controls {
            output.push_str(&control.to_kdl(2));
        }
        output.push_str("}\n");
        output
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateConfigResolvedField {
    pub spec: TemplateConfigFieldSpec,
    pub origin: TemplateConfigOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateConfigChainEntry {
    pub name: String,
    pub origin: TemplateConfigOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateConfigResolveError {
    UnknownDeclaredTemplate(String),
    UnknownParent {
        template: String,
        parent: String,
    },
    UnknownFragment {
        template: String,
        fragment: String,
    },
    TemplateCycle(Vec<String>),
    FragmentCycle(Vec<String>),
    MissingProperty {
        template: String,
        property: &'static str,
    },
    RemoveUnknownField {
        template: String,
        field: String,
    },
    BindingMismatch {
        name: String,
        expected_slot: TemplateConfigSlot,
        actual_slot: TemplateConfigSlot,
        expected_node_kind: TemplateConfigNodeKind,
        actual_node_kind: TemplateConfigNodeKind,
    },
}

impl fmt::Display for TemplateConfigResolveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDeclaredTemplate(name) => {
                write!(formatter, "declared template not found: {name}")
            }
            Self::UnknownParent { template, parent } => {
                write!(formatter, "template {template} extends unknown template {parent}")
            }
            Self::UnknownFragment { template, fragment } => {
                write!(formatter, "template {template} uses unknown fragment {fragment}")
            }
            Self::TemplateCycle(chain) => {
                write!(formatter, "template inheritance cycle: {}", chain.join(" -> "))
            }
            Self::FragmentCycle(chain) => {
                write!(formatter, "fragment use cycle: {}", chain.join(" -> "))
            }
            Self::MissingProperty { template, property } => {
                write!(formatter, "template {template} has no inherited or declared {property}")
            }
            Self::RemoveUnknownField { template, field } => {
                write!(formatter, "template {template} removes unknown field {field}")
            }
            Self::BindingMismatch { name, expected_slot, actual_slot, expected_node_kind, actual_node_kind } => write!(
                formatter,
                "template {name} resolves as {actual_node_kind:?}/{actual_slot:?}, expected {expected_node_kind:?}/{expected_slot:?}"
            ),
        }
    }
}

impl Error for TemplateConfigResolveError {}

fn template_name_for(context: TemplateConfigMatchContext<'_>) -> Option<(String, bool)> {
    if let Some(name) = metadata_text(context.metadata, "presentation.template") {
        return Some((name.to_owned(), true));
    }
    let name = match context.node_kind {
        TemplateConfigNodeKind::Entity => {
            let kind = metadata_text(context.metadata, "entity.kind")?;
            format!("{kind}/{}", context.slot.convention_form()?)
        }
        TemplateConfigNodeKind::Tab => format!("tab/{}", context.slot.convention_form()?),
    };
    Some((name, false))
}

fn find_template<'a>(stack: &'a [&'a TemplateConfigLayer], name: &str) -> Option<(&'a TemplateConfigLayer, &'a TemplateConfigDefinition)> {
    stack.iter().find_map(|layer| layer.config.templates.iter().find(|template| template.name == name).map(|template| (*layer, template)))
}

fn find_bundled_template<'a>(
    stack: &'a [&'a TemplateConfigLayer],
    name: &str,
) -> Option<(&'a TemplateConfigLayer, &'a TemplateConfigDefinition)> {
    stack
        .iter()
        .filter(|layer| layer.origin.layer == TemplateConfigLayerKind::Bundled)
        .find_map(|layer| layer.config.templates.iter().find(|template| template.name == name).map(|template| (*layer, template)))
}

fn find_fragment<'a>(
    stack: &'a [&'a TemplateConfigLayer],
    name: &str,
) -> Option<(&'a TemplateConfigLayer, &'a TemplateConfigFragmentDefinition)> {
    stack.iter().find_map(|layer| layer.config.fragments.iter().find(|fragment| fragment.name == name).map(|fragment| (*layer, fragment)))
}

fn flatten_template(
    stack: &[&TemplateConfigLayer],
    layer: &TemplateConfigLayer,
    template: &TemplateConfigDefinition,
    template_stack: &mut Vec<String>,
    fragment_stack: &mut Vec<String>,
) -> Result<TemplateConfigResolved, TemplateConfigResolveError> {
    if let Some(position) = template_stack.iter().position(|name| name == &template.name) {
        let mut cycle = template_stack[position..].to_vec();
        cycle.push(template.name.clone());
        return Err(TemplateConfigResolveError::TemplateCycle(cycle));
    }
    template_stack.push(template.name.clone());

    let parent = if let Some(parent_name) = template.extends.as_deref() {
        let Some((parent_layer, parent)) = find_template(stack, parent_name) else {
            return Err(TemplateConfigResolveError::UnknownParent { template: template.name.clone(), parent: parent_name.to_owned() });
        };
        Some(flatten_template(stack, parent_layer, parent, template_stack, fragment_stack)?)
    } else {
        None
    };

    let slot = template
        .slot
        .or_else(|| parent.as_ref().map(|parent| parent.slot))
        .ok_or_else(|| TemplateConfigResolveError::MissingProperty { template: template.name.clone(), property: "slot" })?;
    let node_kind = template
        .node_kind
        .or_else(|| parent.as_ref().map(|parent| parent.node_kind))
        .ok_or_else(|| TemplateConfigResolveError::MissingProperty { template: template.name.clone(), property: "node-kind" })?;
    let interleave_new_fields = parent.is_some();
    let mut fields = parent.as_ref().map(|parent| parent.fields.clone()).unwrap_or_default();
    let mut controls = parent.as_ref().map(|parent| parent.controls.clone()).unwrap_or_default();
    let mut chrome = parent.as_ref().map(|parent| parent.chrome.clone()).unwrap_or_default();
    let mut setters = parent.as_ref().map(|parent| parent.setters.clone()).unwrap_or_default();
    for setter in &template.sets {
        let resolved = ResolvedVariableSetter { setter: setter.clone(), origin: layer.origin.clone() };
        if let Some(index) = setters.iter().position(|existing| existing.setter.name == setter.name) {
            setters[index] = resolved;
        } else {
            setters.push(resolved);
        }
    }
    apply_operations(
        stack,
        &template.name,
        &template.operations,
        &layer.origin,
        &mut fields,
        &mut controls,
        &mut chrome,
        fragment_stack,
        interleave_new_fields,
    )?;
    let mut chain = vec![TemplateConfigChainEntry { name: template.name.clone(), origin: layer.origin.clone() }];
    if let Some(parent) = parent {
        chain.extend(parent.chain);
    }
    template_stack.pop();
    Ok(TemplateConfigResolved {
        name: template.name.clone(),
        slot,
        node_kind,
        fields,
        controls,
        chrome,
        setters,
        chain,
        is_bundled: layer.origin.layer == TemplateConfigLayerKind::Bundled,
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_operations(
    stack: &[&TemplateConfigLayer],
    template_name: &str,
    operations: &[TemplateConfigFieldOperation],
    origin: &TemplateConfigOrigin,
    fields: &mut Vec<TemplateConfigResolvedField>,
    controls: &mut Vec<TemplateControlSpec>,
    chrome: &mut ChromeSpec,
    fragment_stack: &mut Vec<String>,
    interleave_new_fields: bool,
) -> Result<(), TemplateConfigResolveError> {
    for operation in operations {
        match operation {
            TemplateConfigFieldOperation::Set { field } => {
                let resolved = TemplateConfigResolvedField { spec: field.clone(), origin: origin.clone() };
                if let Some(index) = fields.iter().position(|existing| existing.spec.name == field.name) {
                    fields[index] = resolved;
                    continue;
                }
                let insert_at = if interleave_new_fields {
                    fields.iter().position(|existing| existing.spec.order_priority() < field.order_priority()).unwrap_or(fields.len())
                } else {
                    fields.len()
                };
                fields.insert(insert_at, resolved);
            }
            TemplateConfigFieldOperation::Remove { name } => {
                let Some(index) = fields.iter().position(|existing| existing.spec.name == *name) else {
                    return Err(TemplateConfigResolveError::RemoveUnknownField { template: template_name.to_owned(), field: name.clone() });
                };
                fields.remove(index);
            }
            TemplateConfigFieldOperation::Use { name } => {
                if let Some(position) = fragment_stack.iter().position(|entry| entry == name) {
                    let mut cycle = fragment_stack[position..].to_vec();
                    cycle.push(name.clone());
                    return Err(TemplateConfigResolveError::FragmentCycle(cycle));
                }
                let Some((fragment_layer, fragment)) = find_fragment(stack, name) else {
                    return Err(TemplateConfigResolveError::UnknownFragment { template: template_name.to_owned(), fragment: name.clone() });
                };
                fragment_stack.push(name.clone());
                apply_operations(
                    stack,
                    template_name,
                    &fragment.operations,
                    &fragment_layer.origin,
                    fields,
                    controls,
                    chrome,
                    fragment_stack,
                    interleave_new_fields,
                )?;
                fragment_stack.pop();
            }
            TemplateConfigFieldOperation::Chrome { primitive } => {
                chrome.set(primitive.clone());
            }
            TemplateConfigFieldOperation::Control { control } => {
                controls.push(control.clone());
            }
        }
    }
    Ok(())
}

fn quote_kdl(value: &str) -> String {
    serde_json::to_string(value).expect("KDL strings share JSON string escaping")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateConfigRenderedField {
    pub class: TemplateConfigFieldClass,
    pub priority: Option<i64>,
    pub value: String,
    pub source: Option<ResolvedTemplateFieldSource>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeSpec {
    #[serde(default)]
    pub primitives: Vec<ChromePrimitive>,
}

impl ChromeSpec {
    fn set(&mut self, primitive: ChromePrimitive) {
        let kind = primitive.kind();
        if let Some(existing) = self.primitives.iter_mut().find(|existing| existing.kind() == kind) {
            *existing = primitive;
        } else {
            self.primitives.push(primitive);
        }
    }

    pub fn boxed(&self) -> bool {
        self.primitives.iter().any(|primitive| matches!(primitive, ChromePrimitive::Box { .. }))
    }

    pub fn toggle(&self) -> Option<(&str, &str)> {
        self.primitives.iter().find_map(|primitive| match primitive {
            ChromePrimitive::Toggle { collapsed, expanded } => Some((collapsed.as_str(), expanded.as_str())),
            _ => None,
        })
    }

    pub fn fill(&self) -> Option<char> {
        self.primitives.iter().find_map(|primitive| match primitive {
            ChromePrimitive::Fill { glyph } => Some(*glyph),
            _ => None,
        })
    }

    pub fn dimmed(&self, metadata: &FactMap) -> bool {
        self.primitives.iter().any(|primitive| match primitive {
            ChromePrimitive::Dim { when } => when.as_deref().is_none_or(|key| matches!(metadata.get(key), Some(MetadataValue::Bool(true)))),
            _ => false,
        })
    }

    pub fn indent_width(&self) -> Option<usize> {
        self.primitives.iter().find_map(|primitive| match primitive {
            ChromePrimitive::Indent { level } => Some(*level),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ChromePrimitive {
    Box {
        #[serde(default)]
        border: BoxBorderStyle,
    },
    Toggle {
        collapsed: String,
        expanded: String,
    },
    Fill {
        glyph: char,
    },
    Dim {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        when: Option<String>,
    },
    Indent {
        level: usize,
    },
}

impl ChromePrimitive {
    fn kind(&self) -> &'static str {
        match self {
            Self::Box { .. } => "box",
            Self::Toggle { .. } => "toggle",
            Self::Fill { .. } => "fill",
            Self::Dim { .. } => "dim",
            Self::Indent { .. } => "indent",
        }
    }

    fn to_kdl(&self, indent: usize) -> String {
        let pad = " ".repeat(indent);
        match self {
            Self::Box { border } => {
                format!("{pad}box border={}\n", quote_kdl(border.as_str()))
            }
            Self::Toggle { collapsed, expanded } => {
                format!("{pad}toggle collapsed={} expanded={}\n", quote_kdl(collapsed), quote_kdl(expanded))
            }
            Self::Fill { glyph } => {
                format!("{pad}fill glyph={}\n", quote_kdl(&glyph.to_string()))
            }
            Self::Dim { when } => match when {
                Some(when) => format!("{pad}dim when={}\n", quote_kdl(when)),
                None => format!("{pad}dim\n"),
            },
            Self::Indent { level } => format!("{pad}indent level={level}\n"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoxBorderStyle {
    #[default]
    Single,
}

impl BoxBorderStyle {
    fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateConfigRenderReady {
    #[serde(default)]
    pub fields: Vec<TemplateConfigFieldSpec>,
    #[serde(default)]
    pub controls: Vec<TemplateControlSpec>,
    #[serde(default)]
    pub chrome: ChromeSpec,
}

impl TemplateConfigRenderReady {
    pub fn render_fields(&self, context: TemplateConfigMatchContext<'_>) -> Vec<TemplateConfigRenderedField> {
        self.fields.iter().filter_map(|field| field.render(context)).collect()
    }
}

fn default_template_config_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateConfigDefinition {
    pub name: String,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub slot: Option<TemplateConfigSlot>,
    #[serde(default)]
    pub node_kind: Option<TemplateConfigNodeKind>,
    #[serde(default)]
    pub operations: Vec<TemplateConfigFieldOperation>,
    #[serde(default)]
    pub sets: Vec<TemplateVariableSetter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loops: Vec<PlacementLoop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apply_template: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateConfigFragmentDefinition {
    pub name: String,
    #[serde(default)]
    pub operations: Vec<TemplateConfigFieldOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum TemplateConfigFieldOperation {
    Set { field: TemplateConfigFieldSpec },
    Remove { name: String },
    Use { name: String },
    Chrome { primitive: ChromePrimitive },
    Control { control: TemplateControlSpec },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateControlSpec {
    pub kind: TemplateControlKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateControlKind {
    OpenConfig,
    DisplayVariable,
    ScrollDown,
    ScrollUp,
    InspectRoot,
}

impl TemplateControlSpec {
    fn to_kdl(&self, indent: usize) -> String {
        let kind = match self.kind {
            TemplateControlKind::OpenConfig => "open-config",
            TemplateControlKind::DisplayVariable => "display-variable",
            TemplateControlKind::ScrollDown => "scroll-down",
            TemplateControlKind::ScrollUp => "scroll-up",
            TemplateControlKind::InspectRoot => "inspect-root",
        };
        let mut output = format!("{}control {}", " ".repeat(indent), quote_kdl(kind));
        if let Some(variable) = &self.variable {
            output.push_str(&format!(" variable={}", quote_kdl(variable)));
        }
        if let Some(glyph) = &self.glyph {
            output.push_str(&format!(" glyph={}", quote_kdl(glyph)));
        }
        output.push('\n');
        output
    }
}

impl TemplateConfigFieldOperation {
    fn set(field: TemplateConfigFieldSpec) -> Self {
        Self::Set { field }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateConfigSlot {
    Compact,
    Detail,
}

impl TemplateConfigSlot {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Detail => "detail",
        }
    }

    fn convention_form(self) -> Option<&'static str> {
        match self {
            Self::Compact => Some("compact"),
            Self::Detail => Some("detail"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateConfigNodeKind {
    Tab,
    Entity,
}

impl TemplateConfigNodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tab => "tab",
            Self::Entity => "entity",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct NodeVariableDefinition {
    pub name: String,
    pub default: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

impl NodeVariableDefinition {
    fn validate(&self) -> Result<(), TemplateConfigError> {
        if self.name.trim().is_empty() {
            return Err(TemplateConfigError::Validation("variable name cannot be empty".to_owned()));
        }
        if self.default.is_empty() {
            return Err(TemplateConfigError::Validation(format!("variable {} default cannot be empty", self.name)));
        }
        if !self.values.is_empty() {
            let unique = self.values.iter().collect::<BTreeSet<_>>();
            if unique.len() != self.values.len() {
                return Err(TemplateConfigError::Validation(format!("variable {} has duplicate allowed values", self.name)));
            }
            if !self.values.contains(&self.default) {
                return Err(TemplateConfigError::Validation(format!("variable {} default is not in its allowed values", self.name)));
            }
        }
        Ok(())
    }

    pub fn accepts(&self, value: &str) -> bool {
        self.values.is_empty() || self.values.iter().any(|allowed| allowed == value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateVariableSetter {
    pub name: String,
    pub value: String,
}

impl TemplateVariableSetter {
    fn validate(&self) -> Result<(), TemplateConfigError> {
        if self.name.trim().is_empty() || self.value.is_empty() {
            return Err(TemplateConfigError::Validation("set must declare a non-empty variable name and value".to_owned()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedNodeVariableDefinition {
    pub definition: NodeVariableDefinition,
    pub origin: TemplateConfigOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedVariableSetter {
    pub setter: TemplateVariableSetter,
    pub origin: TemplateConfigOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVariableScope {
    pub declarations: Vec<ResolvedNodeVariableDefinition>,
    pub setters: Vec<ResolvedVariableSetter>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateVariableDefinition {
    pub name: String,
    #[serde(rename = "type")]
    pub variable_type: TemplateVariableType,
    pub default: DisplayVariableValue,
    pub label: String,
    pub icon: String,
    #[serde(default = "default_true")]
    pub persist: bool,
}

impl TemplateVariableDefinition {
    fn validate(&self) -> Result<(), TemplateConfigError> {
        let valid_default = match (&self.variable_type, &self.default) {
            (TemplateVariableType::Bool, DisplayVariableValue::Bool(_)) => true,
            (TemplateVariableType::Enum { values }, DisplayVariableValue::Enum(value)) => !values.is_empty() && values.contains(value),
            _ => false,
        };
        if !valid_default {
            return Err(TemplateConfigError::Validation(format!("variable {} has a default incompatible with its type", self.name)));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TemplateVariableType {
    Bool,
    Enum { values: Vec<String> },
}

fn default_true() -> bool {
    true
}

fn metadata_text<'a>(metadata: &'a FactMap, key: &str) -> Option<&'a str> {
    match metadata.get(key) {
        Some(MetadataValue::Text(value)) => Some(value),
        _ => None,
    }
}

fn format_metadata_value(value: &MetadataValue) -> String {
    match value {
        MetadataValue::Text(value) => value.to_string(),
        MetadataValue::Bool(value) => value.to_string(),
        MetadataValue::Integer(value) => value.to_string(),
        MetadataValue::StringList(values) => values.join(", "),
        MetadataValue::EntityRefs(values) => {
            values.iter().map(|value| format!("{}:{}", value.kind, value.id)).collect::<Vec<_>>().join(", ")
        }
        MetadataValue::GroupPath(segments) => {
            segments.iter().map(|segment| segment.label.clone().unwrap_or_else(|| segment.value.display())).collect::<Vec<_>>().join(" / ")
        }
    }
}

/// Semantic intent only; frontends own layout, colors and age formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u32)]
pub enum DetailRole {
    Identity = 0,
    Title = 1,
    State = 2,
    Fact = 3,
    Relation = 4,
}

impl DetailRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Title => "title",
            Self::State => "state",
            Self::Fact => "fact",
            Self::Relation => "relation",
        }
    }
}

/// What a field presents, typed instead of carried in a field's text: a
/// field that presents one of these fills that value of its content and is
/// left out of the flat fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Presents {
    Status,
    /// Set when any field presenting it has exactly the value `true`.
    Attention,
    Icon,
    ShortLabel,
    MediumLabel,
    /// What the tool strip says of it, where that isn't its status.
    Says,
}

impl Presents {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Attention => "attention",
            Self::Icon => "icon",
            Self::ShortLabel => "short-label",
            Self::MediumLabel => "medium-label",
            Self::Says => "says",
        }
    }
}

impl std::str::FromStr for Presents {
    type Err = TemplateConfigError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "status" => Ok(Self::Status),
            "attention" => Ok(Self::Attention),
            "icon" => Ok(Self::Icon),
            "short-label" => Ok(Self::ShortLabel),
            "medium-label" => Ok(Self::MediumLabel),
            "says" => Ok(Self::Says),
            _ => Err(TemplateConfigError::Validation(format!("unsupported presents: {value:?}"))),
        }
    }
}

impl std::str::FromStr for DetailRole {
    type Err = TemplateConfigError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "identity" => Ok(Self::Identity),
            "title" => Ok(Self::Title),
            "state" => Ok(Self::State),
            "fact" => Ok(Self::Fact),
            "relation" => Ok(Self::Relation),
            _ => Err(TemplateConfigError::Validation(format!("unsupported detail role: {value:?}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TemplateConfigFieldSpec {
    pub name: String,
    #[serde(default)]
    pub section: Option<String>,
    /// Include this declaration only in structured detail, preserving flat clients.
    #[serde(default)]
    pub structured_only: bool,
    #[serde(default)]
    /// Fields without a role remain flat-only and are omitted from structured cards.
    pub role: Option<DetailRole>,
    /// The typed value this field fills instead of a flat field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presents: Option<Presents>,
    #[serde(default)]
    pub label: Option<String>,
    pub class: TemplateConfigFieldClass,
    #[serde(default)]
    pub priority: Option<i64>,
    pub sources: Vec<TemplateConfigValueSource>,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub condition: TemplateConfigFieldCondition,
}

impl TemplateConfigFieldSpec {
    pub fn render(&self, context: TemplateConfigMatchContext<'_>) -> Option<TemplateConfigRenderedField> {
        if self.structured_only || self.presents.is_some() || !self.condition.matches(context) {
            return None;
        }
        let resolved = self.sources.iter().find_map(|source| source.resolve(context))?;
        let value = format!("{}{}{}", self.prefix, resolved.value, self.suffix);
        Some(TemplateConfigRenderedField { class: self.class, priority: self.priority, value, source: resolved.source })
    }

    /// The value this field presents, without its prefix and suffix, which
    /// only dress flat text.
    pub fn render_presents(&self, context: TemplateConfigMatchContext<'_>) -> Option<(Presents, String)> {
        let presents = self.presents?;
        if self.structured_only || !self.condition.matches(context) {
            return None;
        }
        Some((presents, self.sources.iter().find_map(|source| source.resolve(context))?.value))
    }

    fn order_priority(&self) -> i64 {
        self.priority.unwrap_or(match self.class {
            TemplateConfigFieldClass::Optional => 0,
            TemplateConfigFieldClass::Required | TemplateConfigFieldClass::Priority => 100,
        })
    }

    fn to_kdl(&self, indent: usize) -> String {
        let pad = " ".repeat(indent);
        let mut properties = format!("class={}", quote_kdl(self.class.as_str()));
        for (key, value) in [
            ("section", self.section.as_deref()),
            ("role", self.role.map(DetailRole::as_str)),
            ("presents", self.presents.map(Presents::as_str)),
            ("label", self.label.as_deref()),
        ] {
            if let Some(value) = value {
                properties.push_str(&format!(" {key}={}", quote_kdl(value)));
            }
        }
        if self.structured_only {
            properties.push_str(" structured-only=true");
        }
        if let Some(priority) = self.priority {
            properties.push_str(&format!(" priority={priority}"));
        }
        if !self.prefix.is_empty() {
            properties.push_str(&format!(" prefix={}", quote_kdl(&self.prefix)));
        }
        if !self.suffix.is_empty() {
            properties.push_str(&format!(" suffix={}", quote_kdl(&self.suffix)));
        }
        if self.condition != TemplateConfigFieldCondition::Always {
            properties.push_str(&format!(" condition={}", quote_kdl(self.condition.as_str())));
        }
        if self.sources.len() == 1 {
            properties.push(' ');
            properties.push_str(&self.sources[0].to_kdl_properties());
            return format!("{pad}field {} {properties}\n", quote_kdl(&self.name));
        }
        let mut output = format!("{pad}field {} {properties} {{\n", quote_kdl(&self.name));
        for source in &self.sources {
            output.push_str(&format!("{pad}  value {}\n", source.to_kdl_properties()));
        }
        output.push_str(&format!("{pad}}}\n"));
        output
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateConfigFieldClass {
    Required,
    Optional,
    Priority,
}

impl TemplateConfigFieldClass {
    fn as_str(self) -> &'static str {
        match self {
            Self::Required => "required",
            Self::Optional => "optional",
            Self::Priority => "priority",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TemplateConfigFieldCondition {
    #[default]
    Always,
    Collapsed,
}

impl TemplateConfigFieldCondition {
    pub(crate) fn matches(&self, context: TemplateConfigMatchContext<'_>) -> bool {
        match self {
            TemplateConfigFieldCondition::Always => true,
            TemplateConfigFieldCondition::Collapsed => context.collapsed,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Collapsed => "collapsed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum TemplateConfigValueSource {
    Literal { value: String },
    MetadataText { key: String },
    MetadataTextBasename { key: String },
    MetadataDisplay { key: String },
    MetadataFirstToken { key: String },
    TabNumberFromPosition,
    ActiveTabName,
    CollapsedToggle { collapsed: String, expanded: String },
}

impl TemplateConfigValueSource {
    pub(crate) fn resolve(&self, context: TemplateConfigMatchContext<'_>) -> Option<TemplateConfigResolvedValue> {
        let value = match self {
            TemplateConfigValueSource::Literal { value } => value.clone(),
            TemplateConfigValueSource::MetadataText { key } => {
                let value = MetadataValue::Text(metadata_text(context.metadata, key)?.into());
                return Some(TemplateConfigResolvedValue {
                    value: format_metadata_value(&value),
                    source: Some(ResolvedTemplateFieldSource { key: key.clone(), value }),
                });
            }
            TemplateConfigValueSource::MetadataTextBasename { key } => {
                let raw = metadata_text(context.metadata, key)?;
                let value = raw.trim_end_matches('/').rsplit('/').next()?.to_owned();
                return (!value.is_empty()).then(|| TemplateConfigResolvedValue {
                    value,
                    source: context
                        .metadata
                        .get(key.as_str())
                        .cloned()
                        .map(|value| ResolvedTemplateFieldSource { key: key.clone(), value }),
                });
            }
            TemplateConfigValueSource::MetadataDisplay { key } => {
                let value = context.metadata.get(key.as_str())?.clone();
                return Some(TemplateConfigResolvedValue {
                    value: format_metadata_value(&value),
                    source: Some(ResolvedTemplateFieldSource { key: key.clone(), value }),
                });
            }
            TemplateConfigValueSource::MetadataFirstToken { key } => {
                let value = metadata_text(context.metadata, key)?.split_whitespace().next()?.to_owned();
                return Some(TemplateConfigResolvedValue {
                    value,
                    source: context
                        .metadata
                        .get(key.as_str())
                        .cloned()
                        .map(|value| ResolvedTemplateFieldSource { key: key.clone(), value }),
                });
            }
            TemplateConfigValueSource::TabNumberFromPosition => {
                let MetadataValue::Integer(position) = context.metadata.get("zellij.tab.position")? else {
                    return None;
                };
                format!("Tab {}", position + 1)
            }
            TemplateConfigValueSource::ActiveTabName => context.active_tab_name?.to_owned(),
            TemplateConfigValueSource::CollapsedToggle { collapsed, expanded } => {
                if !context.collapsible {
                    return None;
                }
                if context.collapsed {
                    collapsed.clone()
                } else {
                    expanded.clone()
                }
            }
        };
        (!value.is_empty()).then_some(TemplateConfigResolvedValue { value, source: None })
    }

    fn to_kdl_properties(&self) -> String {
        match self {
            Self::Literal { value } => {
                format!("source=\"literal\" value={}", quote_kdl(value))
            }
            Self::MetadataText { key } => {
                format!("source=\"metadata-text\" key={}", quote_kdl(key))
            }
            Self::MetadataTextBasename { key } => {
                format!("source=\"metadata-text-basename\" key={}", quote_kdl(key))
            }
            Self::MetadataDisplay { key } => {
                format!("source=\"metadata-display\" key={}", quote_kdl(key))
            }
            Self::MetadataFirstToken { key } => {
                format!("source=\"metadata-first-token\" key={}", quote_kdl(key))
            }
            Self::TabNumberFromPosition => "source=\"tab-number\"".to_owned(),
            Self::ActiveTabName => "source=\"active-tab-name\"".to_owned(),
            Self::CollapsedToggle { collapsed, expanded } => {
                format!("source=\"collapsed-toggle\" collapsed={} expanded={}", quote_kdl(collapsed), quote_kdl(expanded))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TemplateConfigResolvedValue {
    pub value: String,
    pub source: Option<ResolvedTemplateFieldSource>,
}

fn parse_kdl_template(node: &KdlNode) -> Result<TemplateConfigDefinition, TemplateConfigError> {
    let children = node.children().ok_or_else(|| {
        TemplateConfigError::Validation(format!(
            "template {} must define a child block",
            kdl_node_arg_string(node, 0).unwrap_or("<missing>")
        ))
    })?;
    let mut operations = vec![];
    let mut sets = vec![];
    let mut loops = vec![];
    let mut apply_template = None;
    let template_name = kdl_required_arg_string(node, 0, "template name")?;
    let template_binding = template_name.split('/').next().unwrap_or(&template_name).to_owned();
    let template_scope = BTreeSet::from([template_binding]);
    for child in children.nodes() {
        match child.name().value() {
            "when" | "predicate" => {
                return Err(TemplateConfigError::Validation(
                    "template-level when/predicate selection has been removed; use convention binding or a declaration override".to_owned(),
                ));
            }
            "field" | "remove" | "use" | "box" | "toggle" | "fill" | "dim" | "indent" | "control" => {
                operations.push(parse_kdl_field_operation(child)?)
            }
            "set" => sets.push(parse_kdl_variable_setter(child)?),
            "for" => loops.push(parse_kdl_placement_loop(child, &template_scope)?),
            "apply-template" => {
                if apply_template.is_some() {
                    return Err(TemplateConfigError::Validation("template applies more than one template".to_owned()));
                }
                apply_template = Some(kdl_node_arg_string(child, 0).unwrap_or("").to_owned());
            }
            other => {
                return Err(TemplateConfigError::Validation(format!(
                    "template {} has unsupported child node: {other}",
                    kdl_required_arg_string(node, 0, "template name")?
                )));
            }
        }
    }
    Ok(TemplateConfigDefinition {
        name: template_name,
        extends: kdl_prop_string(node, "extends"),
        slot: kdl_prop_string(node, "slot").map(|value| parse_kdl_slot(&value)).transpose()?,
        node_kind: kdl_prop_string(node, "node-kind").map(|value| parse_kdl_node_kind(&value)).transpose()?,
        operations,
        sets,
        loops,
        apply_template,
    })
}

fn parse_kdl_placement(node: &KdlNode) -> Result<PlacementDefinition, TemplateConfigError> {
    let name = kdl_required_arg_string(node, 0, "placement name")?;
    let loops = node
        .children()
        .map(|children| {
            children
                .nodes()
                .iter()
                .filter(|child| child.name().value() == "for")
                .map(|node| parse_kdl_placement_loop(node, &BTreeSet::new()))
                .collect::<Result<Vec<_>, TemplateConfigError>>()
        })
        .transpose()?
        .unwrap_or_default();
    if loops.is_empty() {
        return Err(TemplateConfigError::Validation(format!("placement {name} declares no loops")));
    }
    Ok(PlacementDefinition { name, loops })
}

pub(crate) fn parse_kdl_placement_loop(node: &KdlNode, enclosing: &BTreeSet<String>) -> Result<PlacementLoop, TemplateConfigError> {
    let binding = kdl_required_arg_string(node, 0, "loop binding")?;
    if binding.ends_with('s') {
        return Err(TemplateConfigError::Validation(format!("loop binding {binding} must be singular")));
    }
    if enclosing.contains(&binding) {
        return Err(TemplateConfigError::Validation(format!("loop binding {binding} shadows an enclosing binding")));
    }
    let mut scope = enclosing.clone();
    scope.insert(binding.clone());
    let mut predicates = vec![];
    // `kind=` is sugar for the overwhelmingly common entity.kind equality.
    if let Some(kind) = kdl_prop_string(node, "kind") {
        predicates.push(PlacementPredicate { key: "entity.kind".to_owned(), value: Some(kind), of: None });
    }
    let mut fields = vec![];
    let mut order = vec![];
    let mut loops = vec![];
    let mut apply_template = kdl_prop_string(node, "apply-template");
    if let Some(children) = node.children() {
        for child in children.nodes() {
            match child.name().value() {
                "match" => predicates.push(parse_kdl_placement_predicate(child, &binding, enclosing)?),
                "field" => fields.push(parse_kdl_field(child)?),
                "order" => order.push(parse_kdl_placement_order(child)?),
                "for" => loops.push(parse_kdl_placement_loop(child, &scope)?),
                "apply-template" => {
                    if apply_template.is_some() {
                        return Err(TemplateConfigError::Validation(format!("loop {binding} applies more than one template")));
                    }
                    apply_template = Some(kdl_node_arg_string(child, 0).unwrap_or("").to_owned());
                }
                other => return Err(TemplateConfigError::Validation(format!("loop {binding} has unsupported child {other}"))),
            }
        }
    }
    if predicates.is_empty() {
        return Err(TemplateConfigError::Validation(format!("loop {binding} selects every entity; declare kind= or a match")));
    }
    let tier = kdl_prop_string(node, "tier")
        .map(|tier| match tier.as_str() {
            "full" => Ok(AbbreviationTier::Full),
            "medium" => Ok(AbbreviationTier::Medium),
            "short" => Ok(AbbreviationTier::Short),
            other => Err(TemplateConfigError::Validation(format!("loop {binding} has unsupported abbreviation tier {other}"))),
        })
        .transpose()?;
    let default_collapsed = node
        .get("default-collapsed")
        .map(|entry| {
            entry
                .value()
                .as_bool()
                .ok_or_else(|| TemplateConfigError::Validation(format!("loop {binding} default-collapsed must be a boolean")))
        })
        .transpose()?
        .unwrap_or(false);
    let in_key = kdl_prop_string(node, "in");
    let of = kdl_prop_string(node, "of");
    validate_forward_source(&binding, in_key.as_deref(), of.as_deref(), enclosing)?;
    Ok(PlacementLoop {
        binding,
        in_key,
        of,
        visibility: node.get("visibility").map(|_| kdl_required_prop_string(node, "visibility")).transpose()?,
        predicates,
        order,
        fields,
        layout: kdl_prop_string(node, "layout"),
        default_collapsed,
        tier,
        loops,
        apply_template,
    })
}

fn parse_kdl_visibility(node: &KdlNode) -> Result<PlacementVisibility, TemplateConfigError> {
    let name = kdl_required_arg_string(node, 0, "visibility policy name")?;
    let mut rules = vec![];
    if let Some(children) = node.children() {
        for rule in children.nodes() {
            if rule.name().value() != "when" {
                return Err(TemplateConfigError::Validation(format!("visibility {name} only accepts when rules")));
            }
            let visible_when = kdl_required_prop_string(rule, "visible-when")?;
            let mut predicates = vec![];
            if rule.get("kind").is_some() {
                let kind = kdl_required_prop_string(rule, "kind")?;
                predicates.push(VisibilityPredicate { key: "entity.kind".into(), value: Some(kind), exists: None });
            }
            if let Some(matches) = rule.children() {
                for predicate in matches.nodes() {
                    if predicate.name().value() != "match" || predicate.get("of").is_some() {
                        return Err(TemplateConfigError::Validation(format!("visibility {name} only accepts constant fact matches")));
                    }
                    predicates.push(VisibilityPredicate {
                        key: kdl_required_arg_string(predicate, 0, "visibility fact key")?,
                        value: predicate.get("value").map(|_| kdl_required_prop_string(predicate, "value")).transpose()?,
                        exists: predicate
                            .get("exists")
                            .map(|entry| {
                                entry
                                    .value()
                                    .as_bool()
                                    .ok_or_else(|| TemplateConfigError::Validation("visibility exists must be boolean".into()))
                            })
                            .transpose()?,
                    });
                }
            }
            rules.push(PlacementVisibilityRule { predicates, visible_when, and_visible_when: kdl_prop_string(rule, "and-visible-when") });
        }
    }
    Ok(PlacementVisibility { name, rules })
}

fn parse_kdl_placement_order(node: &KdlNode) -> Result<PlacementOrder, TemplateConfigError> {
    let key = kdl_required_arg_string(node, 0, "order fact key")?;
    let direction = match kdl_prop_string(node, "direction").as_deref() {
        None | Some("ascending") => PlacementOrderDirection::Ascending,
        Some("descending") => PlacementOrderDirection::Descending,
        Some(other) => return Err(TemplateConfigError::Validation(format!("unsupported order direction: {other}"))),
    };
    let absent = match kdl_prop_string(node, "absent").as_deref() {
        None | Some("last") => PlacementOrderAbsent::Last,
        Some("first") => PlacementOrderAbsent::First,
        Some(other) => return Err(TemplateConfigError::Validation(format!("unsupported absent placement: {other}"))),
    };
    Ok(PlacementOrder {
        natural: node
            .get("natural")
            .map(|entry| entry.value().as_bool().ok_or_else(|| TemplateConfigError::Validation("order natural must be boolean".into())))
            .transpose()?
            .unwrap_or(false),
        key,
        direction,
        absent,
    })
}

fn parse_kdl_placement_predicate(
    node: &KdlNode,
    binding: &str,
    enclosing: &BTreeSet<String>,
) -> Result<PlacementPredicate, TemplateConfigError> {
    let key = kdl_required_arg_string(node, 0, "match key")?;
    // The index is keyed by (key, value). Anything else — existence tests,
    // comparisons, matches against another loop's binding — cannot be served
    // by a lookup, so it is refused here rather than silently scanned.
    if node.get("exists").is_some() {
        return Err(TemplateConfigError::Validation(format!(
            "loop {binding} matches {key} with exists=; the placement index is keyed by (key, value) and cannot serve an existence test"
        )));
    }
    if let Some(of) = kdl_prop_string(node, "of") {
        if !enclosing.contains(&of) {
            return Err(TemplateConfigError::Validation(format!("loop {binding} refers to unbound enclosing loop {of}")));
        }
        return Ok(PlacementPredicate { key, value: None, of: Some(of) });
    }
    let Some(value) = kdl_prop_string(node, "value") else {
        return Err(TemplateConfigError::Validation(format!(
            "loop {binding} matches {key} without value=; the placement index can only answer equality against a constant"
        )));
    };
    Ok(PlacementPredicate { key, value: Some(value), of: None })
}

fn parse_kdl_region(node: &KdlNode) -> Result<SurfaceRegionDefinition, TemplateConfigError> {
    if node.get("source").is_some() || node.get("attention-key").is_some() {
        return Err(TemplateConfigError::Validation("region source and attention-key were replaced by placement queries".into()));
    }
    Ok(SurfaceRegionDefinition {
        name: kdl_required_arg_string(node, 0, "region name")?,
        root_template: kdl_required_prop_string(node, "root-template")?,
        default_host: node
            .get("default-host")
            .map(|entry| {
                entry
                    .value()
                    .as_string()
                    .map(str::to_owned)
                    .ok_or_else(|| TemplateConfigError::Validation("region default-host must be a string".into()))
            })
            .transpose()?,
        order: node
            .get("order")
            .map(|entry| entry.value().as_i64().ok_or_else(|| TemplateConfigError::Validation("region order must be an integer".into())))
            .transpose()?,
        form: kdl_prop_string(node, "form").unwrap_or_else(|| "full".to_owned()),
        placement: kdl_prop_string(node, "placement"),
        roots: kdl_prop_string(node, "roots"),
        table: parse_kdl_section_table(node)?,
        pinned: node.get("pinned").and_then(|entry| entry.value().as_bool()).unwrap_or(false),
        promotions: node
            .children()
            .map(|children| {
                children
                    .nodes()
                    .iter()
                    .filter(|child| child.name().value() == "promote")
                    .map(|child| {
                        Ok(SurfaceFormPromotion {
                            when: kdl_required_prop_string(child, "when")?,
                            form: kdl_required_prop_string(child, "form")?,
                        })
                    })
                    .collect::<Result<Vec<_>, TemplateConfigError>>()
            })
            .transpose()?
            .unwrap_or_default(),
    })
}

fn parse_kdl_section_table(region: &KdlNode) -> Result<Option<SectionTable>, TemplateConfigError> {
    if region.get("table").is_none() && region.get("opens").is_none() {
        return Ok(None);
    }
    Ok(Some(SectionTable { link: kdl_required_prop_string(region, "table")?, opens: kdl_required_prop_string(region, "opens")? }))
}

fn parse_kdl_fragment(node: &KdlNode) -> Result<TemplateConfigFragmentDefinition, TemplateConfigError> {
    let name = kdl_required_arg_string(node, 0, "fragment name")?;
    let children = node.children().ok_or_else(|| TemplateConfigError::Validation(format!("fragment {name} must define a child block")))?;
    let operations = children.nodes().iter().map(parse_kdl_field_operation).collect::<Result<Vec<_>, _>>()?;
    Ok(TemplateConfigFragmentDefinition { name, operations })
}

fn parse_kdl_field_operation(node: &KdlNode) -> Result<TemplateConfigFieldOperation, TemplateConfigError> {
    match node.name().value() {
        "field" => Ok(TemplateConfigFieldOperation::set(parse_kdl_field(node)?)),
        "remove" => Ok(TemplateConfigFieldOperation::Remove { name: kdl_required_arg_string(node, 0, "field name")? }),
        "use" => Ok(TemplateConfigFieldOperation::Use { name: kdl_required_arg_string(node, 0, "fragment name")? }),
        "control" => Ok(TemplateConfigFieldOperation::Control { control: parse_kdl_control(node)? }),
        "box" | "toggle" | "fill" | "dim" | "indent" => Ok(TemplateConfigFieldOperation::Chrome { primitive: parse_kdl_chrome(node)? }),
        other => Err(TemplateConfigError::Validation(format!("unsupported fragment/template operation: {other}"))),
    }
}

fn parse_kdl_control(node: &KdlNode) -> Result<TemplateControlSpec, TemplateConfigError> {
    let kind = match kdl_required_arg_string(node, 0, "control kind")?.as_str() {
        "open-config" => TemplateControlKind::OpenConfig,
        "display-variable" => TemplateControlKind::DisplayVariable,
        "scroll-down" => TemplateControlKind::ScrollDown,
        "scroll-up" => TemplateControlKind::ScrollUp,
        "inspect-root" => TemplateControlKind::InspectRoot,
        other => return Err(TemplateConfigError::Validation(format!("unsupported control kind: {other}"))),
    };
    let variable = kdl_prop_string(node, "variable");
    if kind == TemplateControlKind::DisplayVariable && variable.is_none() {
        return Err(TemplateConfigError::Validation("display-variable control requires variable=\"...\"".to_owned()));
    }
    if kind != TemplateControlKind::DisplayVariable && variable.is_some() {
        return Err(TemplateConfigError::Validation(format!(
            "{} control does not accept variable",
            kdl_required_arg_string(node, 0, "control kind")?
        )));
    }
    Ok(TemplateControlSpec { kind, variable, glyph: kdl_prop_string(node, "glyph") })
}

fn parse_kdl_chrome(node: &KdlNode) -> Result<ChromePrimitive, TemplateConfigError> {
    match node.name().value() {
        "box" => {
            let border = match kdl_prop_string(node, "border").as_deref().unwrap_or("single") {
                "single" => BoxBorderStyle::Single,
                other => return Err(TemplateConfigError::Validation(format!("unsupported box border: {other}"))),
            };
            Ok(ChromePrimitive::Box { border })
        }
        "toggle" => Ok(ChromePrimitive::Toggle {
            collapsed: kdl_required_prop_string(node, "collapsed")?,
            expanded: kdl_required_prop_string(node, "expanded")?,
        }),
        "fill" => {
            let glyph = kdl_required_prop_string(node, "glyph")?;
            let mut chars = glyph.chars();
            let glyph = chars.next().ok_or_else(|| TemplateConfigError::Validation("fill glyph cannot be empty".to_owned()))?;
            if chars.next().is_some() {
                return Err(TemplateConfigError::Validation("fill glyph must be exactly one character".to_owned()));
            }
            Ok(ChromePrimitive::Fill { glyph })
        }
        "dim" => Ok(ChromePrimitive::Dim { when: kdl_prop_string(node, "when") }),
        "indent" => {
            let level = node
                .get("level")
                .and_then(|entry| entry.value().as_i64())
                .ok_or_else(|| TemplateConfigError::Validation("indent node must include integer property level".to_owned()))?;
            Ok(ChromePrimitive::Indent {
                level: usize::try_from(level)
                    .map_err(|_| TemplateConfigError::Validation("indent level must be a non-negative integer".to_owned()))?,
            })
        }
        other => Err(TemplateConfigError::Validation(format!("unsupported chrome primitive: {other}"))),
    }
}

fn parse_kdl_node_variable(node: &KdlNode) -> Result<NodeVariableDefinition, TemplateConfigError> {
    let variable = NodeVariableDefinition {
        name: kdl_required_arg_string(node, 0, "variable name")?,
        default: kdl_required_prop_string(node, "default")?,
        values: node
            .children()
            .map(|children| {
                children
                    .nodes()
                    .iter()
                    .filter(|child| child.name().value() == "value")
                    .map(|child| kdl_required_arg_string(child, 0, "allowed value"))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default(),
    };
    variable.validate()?;
    Ok(variable)
}

fn parse_kdl_variable_setter(node: &KdlNode) -> Result<TemplateVariableSetter, TemplateConfigError> {
    let setter = TemplateVariableSetter {
        name: kdl_required_arg_string(node, 0, "variable name")?,
        value: kdl_required_arg_string(node, 1, "variable value")?,
    };
    setter.validate()?;
    Ok(setter)
}

fn parse_kdl_display_variable(node: &KdlNode) -> Result<TemplateVariableDefinition, TemplateConfigError> {
    let name = kdl_required_arg_string(node, 0, "variable name")?;
    let variable_type_name = kdl_required_prop_string(node, "type")?;
    let (variable_type, default) = match variable_type_name.as_str() {
        "bool" => (
            TemplateVariableType::Bool,
            DisplayVariableValue::Bool(
                node.get("default")
                    .and_then(|entry| entry.value().as_bool())
                    .ok_or_else(|| TemplateConfigError::Validation(format!("variable {name} must have a boolean default")))?,
            ),
        ),
        "enum" => {
            let values = node
                .children()
                .map(|children| {
                    children
                        .nodes()
                        .iter()
                        .filter(|child| child.name().value() == "value")
                        .filter_map(|child| kdl_node_arg_string(child, 0).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let default = kdl_required_prop_string(node, "default")?;
            (TemplateVariableType::Enum { values }, DisplayVariableValue::Enum(default))
        }
        other => return Err(TemplateConfigError::Validation(format!("unsupported variable type: {other}"))),
    };
    let variable = TemplateVariableDefinition {
        name,
        variable_type,
        default,
        label: kdl_required_prop_string(node, "label")?,
        icon: kdl_required_prop_string(node, "icon")?,
        persist: node.get("persist").and_then(|entry| entry.value().as_bool()).unwrap_or(true),
    };
    variable.validate()?;
    Ok(variable)
}

fn parse_kdl_field(node: &KdlNode) -> Result<TemplateConfigFieldSpec, TemplateConfigError> {
    let sources = if let Some(children) = node.children() {
        children
            .nodes()
            .iter()
            .filter(|child| child.name().value() == "value")
            .map(parse_kdl_value_source)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![parse_kdl_value_source(node)?]
    };
    let explicit_class = kdl_prop_string(node, "class");
    let class = explicit_class.as_deref().map(parse_kdl_field_class).transpose()?.unwrap_or(TemplateConfigFieldClass::Required);
    // Class-less KDL predates explicit field classes and treated every field as priority 100.
    let priority = if explicit_class.is_some() { kdl_prop_i64(node, "priority") } else { kdl_prop_i64(node, "priority").or(Some(100)) };
    Ok(TemplateConfigFieldSpec {
        name: kdl_required_arg_string(node, 0, "field name")?,
        section: kdl_optional_string(node, "section")?,
        structured_only: node
            .get("structured-only")
            .map(|entry| {
                entry
                    .value()
                    .as_bool()
                    .ok_or_else(|| TemplateConfigError::Validation(format!("structured-only must be boolean, got {}", entry.value())))
            })
            .transpose()?
            .unwrap_or(false),
        role: kdl_optional_string(node, "role")?.map(|role| role.parse()).transpose()?,
        presents: kdl_optional_string(node, "presents")?.map(|presents| presents.parse()).transpose()?,
        label: kdl_optional_string(node, "label")?,
        class,
        priority,
        sources,
        prefix: kdl_prop_string(node, "prefix").unwrap_or_default(),
        suffix: kdl_prop_string(node, "suffix").unwrap_or_default(),
        condition: parse_kdl_condition(kdl_prop_string(node, "condition").as_deref().unwrap_or("always"))?,
    })
}

fn parse_kdl_value_source(node: &KdlNode) -> Result<TemplateConfigValueSource, TemplateConfigError> {
    if let Some(source) = kdl_prop_string(node, "source") {
        return match source.as_str() {
            "active-tab-name" => Ok(TemplateConfigValueSource::ActiveTabName),
            "tab-number" | "tab-number-from-position" => Ok(TemplateConfigValueSource::TabNumberFromPosition),
            "collapsed-toggle" => Ok(TemplateConfigValueSource::CollapsedToggle {
                collapsed: kdl_required_prop_string(node, "collapsed")?,
                expanded: kdl_required_prop_string(node, "expanded")?,
            }),
            "metadata-text" => Ok(TemplateConfigValueSource::MetadataText { key: kdl_required_prop_string(node, "key")? }),
            "metadata-text-basename" => Ok(TemplateConfigValueSource::MetadataTextBasename { key: kdl_required_prop_string(node, "key")? }),
            "metadata-display" => Ok(TemplateConfigValueSource::MetadataDisplay { key: kdl_required_prop_string(node, "key")? }),
            "metadata-first-token" => Ok(TemplateConfigValueSource::MetadataFirstToken { key: kdl_required_prop_string(node, "key")? }),
            "literal" => Ok(TemplateConfigValueSource::Literal { value: kdl_required_prop_string(node, "value")? }),
            other => Err(TemplateConfigError::Validation(format!("unsupported value source: {other}"))),
        };
    }
    if let Some(key) = kdl_prop_string(node, "key") {
        return Ok(TemplateConfigValueSource::MetadataDisplay { key });
    }
    if let Some(value) = kdl_prop_string(node, "literal").or_else(|| kdl_prop_string(node, "text")) {
        return Ok(TemplateConfigValueSource::Literal { value });
    }
    Err(TemplateConfigError::Validation(format!("{} node must include key, text, literal, or source", node.name().value())))
}

fn parse_kdl_slot(value: &str) -> Result<TemplateConfigSlot, TemplateConfigError> {
    match value {
        "compact" => Ok(TemplateConfigSlot::Compact),
        "detail" => Ok(TemplateConfigSlot::Detail),
        other => Err(TemplateConfigError::Validation(format!("unsupported template slot: {other}"))),
    }
}

fn parse_kdl_node_kind(value: &str) -> Result<TemplateConfigNodeKind, TemplateConfigError> {
    match value {
        "tab" => Ok(TemplateConfigNodeKind::Tab),
        "entity" => Ok(TemplateConfigNodeKind::Entity),
        other => Err(TemplateConfigError::Validation(format!("unsupported template node-kind: {other}"))),
    }
}

fn parse_kdl_condition(value: &str) -> Result<TemplateConfigFieldCondition, TemplateConfigError> {
    match value {
        "always" => Ok(TemplateConfigFieldCondition::Always),
        "collapsed" => Ok(TemplateConfigFieldCondition::Collapsed),
        other => Err(TemplateConfigError::Validation(format!("unsupported field condition: {other}"))),
    }
}

fn parse_kdl_field_class(value: &str) -> Result<TemplateConfigFieldClass, TemplateConfigError> {
    match value {
        "required" => Ok(TemplateConfigFieldClass::Required),
        "optional" => Ok(TemplateConfigFieldClass::Optional),
        "priority" => Ok(TemplateConfigFieldClass::Priority),
        other => Err(TemplateConfigError::Validation(format!("unsupported field class: {other}"))),
    }
}

fn kdl_required_arg_string(node: &KdlNode, index: usize, label: &str) -> Result<String, TemplateConfigError> {
    kdl_node_arg_string(node, index)
        .map(str::to_owned)
        .ok_or_else(|| TemplateConfigError::Validation(format!("{} node must include string argument for {label}", node.name().value())))
}

fn kdl_node_arg_string(node: &KdlNode, index: usize) -> Option<&str> {
    node.get(index).and_then(|entry| entry.value().as_string())
}

fn kdl_required_prop_string(node: &KdlNode, key: &str) -> Result<String, TemplateConfigError> {
    kdl_prop_string(node, key)
        .ok_or_else(|| TemplateConfigError::Validation(format!("{} node must include string property {key}", node.name().value())))
}

fn kdl_optional_string(node: &KdlNode, key: &str) -> Result<Option<String>, TemplateConfigError> {
    node.get(key)
        .map(|entry| {
            entry.value().as_string().map(str::to_owned).ok_or_else(|| TemplateConfigError::Validation(format!("{key} must be a string")))
        })
        .transpose()
}

fn kdl_prop_string(node: &KdlNode, key: &str) -> Option<String> {
    node.get(key).and_then(|entry| entry.value().as_string()).map(str::to_owned)
}

fn kdl_prop_i64(node: &KdlNode, key: &str) -> Option<i64> {
    node.get(key).and_then(|entry| entry.value().as_i64())
}

fn kdl_u32(value: &KdlValue) -> Result<u32, TemplateConfigError> {
    let Some(value) = value.as_i64() else {
        return Err(TemplateConfigError::Validation("version must be an integer".to_owned()));
    };
    u32::try_from(value).map_err(|_| TemplateConfigError::Validation(format!("version must be a positive u32: {value}")))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateConfigError {
    Io(String),
    Parse(String),
    Validation(String),
}

impl fmt::Display for TemplateConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TemplateConfigError::Io(message) => write!(formatter, "{message}"),
            TemplateConfigError::Parse(message) => {
                write!(formatter, "invalid template config: {message}")
            }
            TemplateConfigError::Validation(message) => write!(formatter, "{message}"),
        }
    }
}

impl Error for TemplateConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity_context<'a>(metadata: &'a FactMap) -> TemplateConfigMatchContext<'a> {
        TemplateConfigMatchContext {
            slot: TemplateConfigSlot::Compact,
            node_kind: TemplateConfigNodeKind::Entity,
            metadata,
            collapsed: false,
            collapsible: false,
            active_tab_name: None,
        }
    }

    #[test]
    fn convention_binding_and_declaration_override_do_not_use_predicates() {
        let config = parse_template_config_kdl(
            r#"
            template "issue/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="convention"
            }
            template "special/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="declared"
            }
            "#,
        )
        .expect("templates parse");
        let catalog = TemplateConfigCatalog::from_config(config);
        let convention_metadata = BTreeMap::from([("entity.kind".into(), MetadataValue::Text("issue".into()))]);
        let declared_metadata = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("issue".into())),
            ("presentation.template".into(), MetadataValue::Text("special/compact".into())),
        ]);

        assert_eq!(
            catalog.resolve(entity_context(&convention_metadata)).expect("resolution succeeds").expect("convention template").name,
            "issue/compact"
        );
        assert_eq!(
            catalog.resolve(entity_context(&declared_metadata)).expect("resolution succeeds").expect("declared template").name,
            "special/compact"
        );
        assert!(parse_template_config_kdl(
            r#"
            template "issue/compact" slot="compact" node-kind="entity" {
              when exists="summary.text"
              field "label" key="display.label"
            }
            "#,
        )
        .expect_err("template predicates are removed")
        .to_string()
        .contains("template-level when"));
    }

    #[test]
    fn workspace_kinds_are_declared_per_layer_and_must_be_named() {
        let config = parse_template_config_kdl(r#"workspace kind="vessel""#).expect("workspace parses");
        let extra = parse_template_config_kdl(r#"workspace kind="convoy""#).expect("workspace parses");
        let catalog = TemplateConfigCatalog::from_layers(vec![
            TemplateConfigLayer::bundled("bundled.kdl", config),
            TemplateConfigLayer::bundled("user.kdl", extra),
        ]);
        assert!(catalog.opens_workspace("vessel") && catalog.opens_workspace("convoy"));
        assert!(!catalog.opens_workspace("issue"));
        assert!(!TemplateConfigCatalog::default().opens_workspace("vessel"));
        for bad in [r#"workspace kind="""#, r#"workspace kind=" ""#, r#"workspace kind=" vessel""#, "workspace"] {
            assert!(parse_template_config_kdl(bad).is_err(), "{bad} parses");
        }
    }

    #[test]
    fn novel_entity_kind_uses_bundled_generic_form_fallback() {
        let catalog = TemplateConfigCatalog::default();
        let metadata = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("deployment".into())),
            ("entity.id".into(), MetadataValue::Text("prod/api".into())),
            ("display.label".into(), MetadataValue::Text("api".into())),
        ]);

        let resolved = catalog.resolve(entity_context(&metadata)).expect("resolution succeeds").expect("generic entity template resolves");

        assert_eq!(resolved.name, "deployment/compact");
        assert!(resolved.is_bundled);
        assert_eq!(resolved.render_fields(entity_context(&metadata))[0].value, "api");
        assert!(resolved.chain.iter().any(|entry| entry.name == "flotilla/entity/compact"));
    }

    #[test]
    fn user_template_for_novel_entity_kind_wins_without_code_registration() {
        let user = parse_template_config_kdl(
            r#"
            template "deployment/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="custom deployment"
            }
            "#,
        )
        .expect("user template parses");
        let catalog = TemplateConfigCatalog::with_bundled_defaults(user);
        let metadata = BTreeMap::from([("entity.kind".into(), MetadataValue::Text("deployment".into()))]);

        let resolved = catalog.resolve(entity_context(&metadata)).expect("resolution succeeds").expect("user template resolves");

        assert_eq!(resolved.render_fields(entity_context(&metadata))[0].value, "custom deployment");
        assert!(!resolved.is_bundled);
    }

    #[test]
    fn extends_replaces_removes_interleaves_and_inlines_fragments_with_origins() {
        let bundled = parse_template_config_kdl(
            r#"
            fragment "flotilla/status" {
              field "status" class="priority" priority=60 key="status.state" prefix=" "
            }
            template "flotilla/issue/compact" slot="compact" node-kind="entity" {
              field "label" class="required" priority=100 key="display.label"
              field "summary" class="priority" priority=40 key="summary.text" prefix=": "
            }
            "#,
        )
        .expect("bundled templates parse");
        let user = parse_template_config_kdl(
            r#"
            template "issue/compact" extends="flotilla/issue/compact" {
              field "label" class="required" priority=100 key="short.label"
              use "flotilla/status"
              remove "summary"
            }
            "#,
        )
        .expect("user templates parse");
        let catalog = TemplateConfigCatalog::from_layers(vec![
            TemplateConfigLayer::user("user.kdl", user),
            TemplateConfigLayer::bundled("templates/flotilla-default.kdl", bundled),
        ]);
        let metadata = BTreeMap::from([("entity.kind".into(), MetadataValue::Text("issue".into()))]);

        let resolved = catalog.resolve(entity_context(&metadata)).expect("resolution succeeds").expect("template resolves");

        assert_eq!(resolved.name, "issue/compact");
        assert_eq!(resolved.fields.iter().map(|field| field.spec.name.as_str()).collect::<Vec<_>>(), vec!["label", "status"]);
        assert_eq!(resolved.fields[0].origin.source, "user.kdl");
        assert_eq!(resolved.fields[1].origin.source, "templates/flotilla-default.kdl");
        assert_eq!(
            resolved.chain.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(),
            vec!["issue/compact", "flotilla/issue/compact"]
        );
        let dump = resolved.dump_kdl();
        assert!(dump.contains("// chain: issue/compact"));
        assert!(dump.contains("// origin: user (user.kdl)"));
        assert!(dump.contains("// origin: bundled (templates/flotilla-default.kdl)"));
        assert!(dump.parse::<KdlDocument>().is_ok(), "{dump}");
    }

    #[test]
    fn applied_template_resolution_flattens_inheritance_operations_and_setters() {
        let config = parse_template_config_kdl(
            r#"
            variable "child-layout" default="cards" {
              value "cards"
              value "strip"
            }
            template "base/line" slot="detail" node-kind="entity" {
              field "inherited" source="literal" value="base"
              field "removed" source="literal" value="gone"
              control "open-config" glyph="gear"
              set "child-layout" "strip"
            }
            template "project/line" extends="base/line" {
              remove "removed"
              field "own" source="literal" value="project"
            }
            "#,
        )
        .expect("placement templates parse");
        let catalog = TemplateConfigCatalog::from_config(config);
        let resolved = catalog
            .resolve_placement_template("project/line", &BTreeMap::new())
            .expect("placement template resolves")
            .expect("placement template exists");

        assert_eq!(resolved.fields.iter().map(|field| field.spec.name.as_str()).collect::<Vec<_>>(), vec!["inherited", "own"]);
        assert_eq!(resolved.controls.len(), 1);
        assert_eq!(resolved.setters[0].setter.name, "child-layout");
        assert_eq!(resolved.setters[0].setter.value, "strip");
        assert_eq!(resolved.slot, TemplateConfigSlot::Detail);
    }

    #[test]
    fn json_placement_predicate_requires_a_value_or_enclosing_binding() {
        let error = parse_template_config_json(
            r#"{
              "version": 1,
              "placements": [{
                "name": "tree",
                "loops": [{
                  "binding": "project",
                  "predicates": [{"key": "entity.kind"}]
                }]
              }]
            }"#,
        )
        .expect_err("a JSON predicate without value or of must fail validation");

        assert!(format!("{error:?}").contains("exactly one of value or of"));
    }

    #[test]
    fn project_layer_is_selected_per_node_and_does_not_leak() {
        let project = parse_template_config_kdl(
            r#"
            template "issue/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="project-a"
            }
            "#,
        )
        .expect("project templates parse");
        let fleet = parse_template_config_kdl(
            r#"
            template "issue/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="fleet"
            }
            "#,
        )
        .expect("fleet templates parse");
        let catalog = TemplateConfigCatalog::from_layers(vec![
            TemplateConfigLayer::project("project-a", "project-a/.flotilla/templates.kdl", project),
            TemplateConfigLayer::fleet("fleet.kdl", fleet),
        ]);
        let project_a = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("issue".into())),
            ("flotilla.project".into(), MetadataValue::Text("project-a".into())),
        ]);
        let project_b = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("issue".into())),
            ("flotilla.project".into(), MetadataValue::Text("project-b".into())),
        ]);

        let a = catalog.resolve(entity_context(&project_a)).expect("project A resolves").expect("project A template");
        let b = catalog.resolve(entity_context(&project_b)).expect("project B resolves").expect("project B template");

        assert_eq!(a.fields[0].origin.layer, TemplateConfigLayerKind::Project);
        assert_eq!(a.fields[0].origin.membership.as_deref(), Some("project-a"));
        assert_eq!(b.fields[0].origin.layer, TemplateConfigLayerKind::Fleet);
    }

    #[test]
    fn placement_loop_parses_kind_sugar_and_constant_matches() {
        let config = parse_template_config_kdl(
            r#"
version 1
placement "attention" {
  for "item" kind="vessel" tier="short" {
    match "status.attention" value="true"
    field "label" {
      value source="metadata-text" key="display.label"
    }
  }
}
"#,
        )
        .expect("placement parses");

        let placement = &config.placements[0];
        let loop_definition = &placement.loops[0];
        assert_eq!(loop_definition.binding, "item");
        assert_eq!(
            loop_definition.predicates,
            vec![
                PlacementPredicate { key: "entity.kind".to_owned(), value: Some("vessel".to_owned()), of: None },
                PlacementPredicate { key: "status.attention".to_owned(), value: Some("true".to_owned()), of: None },
            ],
            "kind= is sugar for an entity.kind equality"
        );
        assert_eq!(loop_definition.fields.len(), 1);
        assert_eq!(loop_definition.tier, Some(AbbreviationTier::Short));
    }

    // Forward selection needs both properties and a bound source, and never
    // accepts an unbound/self source that could cross lexical placement scopes.
    // JSON consumers use the same `in` and `of` names as KDL; round trips retain
    // the forward selection rather than silently replacing it with a broad loop.
    #[test]
    fn forward_loop_json_names_round_trip() {
        let config = parse_template_config_kdl(
            r#"
            placement "tree" { for "role" kind="role" { for "attempt" kind="convoy" in="attempts" of="role"; }; }
        "#,
        )
        .unwrap();
        let query = &config.placements[0].loops[0].loops[0];
        let json = serde_json::to_value(query).unwrap();
        assert_eq!(json["in"], "attempts");
        assert_eq!(json["of"], "role");
        assert!(json.get("in-key").is_none());
        assert_eq!(&serde_json::from_value::<PlacementLoop>(json).unwrap(), query);
    }

    #[test]
    fn forward_loop_rejects_unpaired_or_unbound_sources() {
        for properties in [r#"in="attempts""#, r#"of="role""#, r#"in="attempts" of="missing""#, r#"in="attempts" of="attempt""#] {
            let input = format!(
                r#"
                placement "tree" {{
                    for "role" kind="role" {{
                        for "attempt" kind="convoy" {properties}
                    }}
                }}
            "#
            );
            assert!(parse_template_config_kdl(&input).is_err(), "{properties}");
        }
    }

    #[test]
    fn placement_loop_refuses_unknown_abbreviation_tier() {
        let error = parse_template_config_kdl(
            r#"
version 1
placement "p" {
  for "item" kind="vessel" tier="tiny"
}
"#,
        )
        .expect_err("unknown tier must fail");

        assert!(format!("{error:?}").contains("unsupported abbreviation tier tiny"));
    }

    #[test]
    fn placement_loop_parses_ordered_fact_keys_and_missing_policy() {
        let config = parse_template_config_kdl(
            r#"
version 1
placement "attention" {
  for "item" kind="vessel" {
    order "status.rank" direction="descending" absent="first"
    order "display.label"
  }
}
"#,
        )
        .expect("placement order parses");

        assert_eq!(
            config.placements[0].loops[0].order,
            vec![
                PlacementOrder {
                    natural: false,
                    key: "status.rank".to_owned(),
                    direction: PlacementOrderDirection::Descending,
                    absent: PlacementOrderAbsent::First,
                },
                PlacementOrder {
                    natural: false,
                    key: "display.label".to_owned(),
                    direction: PlacementOrderDirection::Ascending,
                    absent: PlacementOrderAbsent::Last,
                },
            ]
        );
    }

    #[test]
    fn placement_loop_refuses_unknown_order_options() {
        for (property, expected) in [
            (r#"direction="sideways""#, "order direction"),
            (r#"absent="somewhere""#, "absent placement"),
            (r#"natural="yes""#, "order natural"),
        ] {
            let error = parse_template_config_kdl(&format!(
                "version 1\nplacement \"p\" {{\n  for \"item\" kind=\"vessel\" {{\n    order \"display.label\" {property}\n  }}\n}}\n"
            ))
            .expect_err("unknown order option must be refused");
            assert!(format!("{error:?}").contains(expected));
        }
    }

    #[test]
    fn placement_refuses_predicates_the_index_cannot_serve() {
        // The index is keyed by (key, value). Each of these would force a scan,
        // which is what makes nested loops quadratic, so each is a config error.
        for (predicate, expected) in [
            (r#"match "status.attention" exists=true"#, "existence test"),
            (r#"match "flotilla.project" of="project""#, "unbound enclosing loop"),
            (r#"match "status.attention""#, "equality against a constant"),
        ] {
            let error = parse_template_config_kdl(&format!(
                "version 1\nplacement \"p\" {{\n  for \"item\" kind=\"vessel\" {{\n    {predicate}\n  }}\n}}\n"
            ))
            .expect_err("unindexable predicate must be refused");
            let message = format!("{error:?}");
            assert!(message.contains(expected), "diagnostic for {predicate} should explain {expected}: {message}");
        }
    }

    #[test]
    fn nested_loops_bind_lexically_and_reject_shadowing() {
        let config = parse_template_config_kdl(
            r#"
version 1
placement "tree" {
  for "project" kind="project" {
    for "convoy" kind="convoy" apply-template="convoy/line" {
      match "flotilla.project" of="project"
    }
  }
}
"#,
        )
        .expect("nested bindings parse");
        let nested = &config.placements[0].loops[0].loops[0];
        assert_eq!(nested.predicates[1].of.as_deref(), Some("project"));
        assert_eq!(nested.apply_template.as_deref(), Some("convoy/line"));

        let error = parse_template_config_kdl(
            r#"
version 1
placement "tree" {
  for "project" kind="project" {
    for "project" kind="convoy" {}
  }
}
"#,
        )
        .expect_err("shadowing is a config error");
        assert!(format!("{error:?}").contains("shadows an enclosing binding"));
    }

    #[test]
    fn applied_template_cannot_reference_the_callers_bindings() {
        let error = parse_template_config_kdl(
            r#"
version 1
template "convoy/line" {
  for "vessel" kind="vessel" {
    match "flotilla.project" of="project"
  }
}
"#,
        )
        .expect_err("the caller environment is not in template scope");
        assert!(format!("{error:?}").contains("unbound enclosing loop project"));
    }

    #[test]
    fn a_region_naming_an_undeclared_placement_is_refused() {
        let error = parse_template_config_kdl(
            r#"
version 1
region "attention" root-template="r" form="full" placement="attetnion"
placement "attention" {
  for "item" kind="vessel" {
    match "status.attention" value="true"
  }
}
"#,
        )
        .expect_err("a typo must not fall through to the legacy path");
        let message = format!("{error:?}");
        assert!(
            message.contains("attetnion") && message.contains("not declared"),
            "the diagnostic should name the unresolved placement: {message}"
        );
    }

    #[test]
    fn sections_may_contain_fields_or_controls_without_a_query() {
        parse_template_config_kdl(
            r#"
version 1
region "attention" root-template="r" form="full" placement="attention"
placement "attention" {
  for "item" kind="vessel" {
    match "status.attention" value="true"
  }
}
"#,
        )
        .expect("placement replaces the legacy attention filter");

        parse_template_config_kdl(
            r#"
version 1
region "attention" root-template="r" form="full"
"#,
        )
        .expect("a section without a query is legal");
    }

    #[test]
    fn node_layer_stack_has_documented_precedence_and_membership_scope() {
        let empty = || ExternalTemplateConfig {
            version: 1,
            templates: vec![],
            fragments: vec![],
            variables: vec![],
            display_variables: vec![],
            sets: vec![],
            regions: vec![],
            placements: vec![],
            visibility: vec![],
            workspaces: vec![],
            strip: Default::default(),
            tree: TreeRules::default(),
        };
        let catalog = TemplateConfigCatalog::from_layers(vec![
            TemplateConfigLayer::bundled("bundled.kdl", empty()),
            TemplateConfigLayer::fleet("fleet.kdl", empty()),
            TemplateConfigLayer::project("other", "other-project.kdl", empty()),
            TemplateConfigLayer::project("project-a", "project.kdl", empty()),
            TemplateConfigLayer::repo("other/repo", "other-repo.kdl", empty()),
            TemplateConfigLayer::repo("org/repo", "repo.kdl", empty()),
            TemplateConfigLayer::user("user.kdl", empty()),
        ]);
        let metadata = BTreeMap::from([
            ("vcs.repo".into(), MetadataValue::Text("org/repo".into())),
            ("flotilla.project".into(), MetadataValue::Text("project-a".into())),
        ]);

        assert_eq!(
            catalog.layer_stack(&metadata).iter().map(|layer| layer.origin.source.as_str()).collect::<Vec<_>>(),
            vec!["user.kdl", "repo.kdl", "project.kdl", "fleet.kdl", "bundled.kdl",]
        );
    }

    #[test]
    fn inheritance_failures_are_visible_resolution_errors() {
        let metadata = BTreeMap::from([("entity.kind".into(), MetadataValue::Text("issue".into()))]);

        let unknown_parent = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" extends="missing/compact" {
                  field "label" source="literal" value="issue"
                }
                "#,
            )
            .expect("unknown parent is a resolution concern"),
        );
        assert!(matches!(unknown_parent.resolve(entity_context(&metadata)), Err(TemplateConfigResolveError::UnknownParent { .. })));

        let unknown_fragment = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" slot="compact" node-kind="entity" {
                  use "missing/fragment"
                }
                "#,
            )
            .expect("unknown fragment is a resolution concern"),
        );
        assert!(matches!(unknown_fragment.resolve(entity_context(&metadata)), Err(TemplateConfigResolveError::UnknownFragment { .. })));

        let cycle = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" extends="base/compact" {}
                template "base/compact" extends="issue/compact" {}
                "#,
            )
            .expect("inheritance cycle is a resolution concern"),
        );
        assert!(matches!(cycle.resolve(entity_context(&metadata)), Err(TemplateConfigResolveError::TemplateCycle(_))));

        let self_cycle = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" extends="issue/compact" {}
                "#,
            )
            .expect("self-cycle is a resolution concern"),
        );
        assert!(matches!(
            self_cycle.resolve(entity_context(&metadata)),
            Err(TemplateConfigResolveError::TemplateCycle(chain))
                if chain == vec!["issue/compact", "issue/compact"]
        ));

        let fragment_cycle = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                fragment "a" {
                  use "b"
                }
                fragment "b" {
                  use "a"
                }
                template "issue/compact" slot="compact" node-kind="entity" {
                  use "a"
                }
                "#,
            )
            .expect("fragment cycle is a resolution concern"),
        );
        assert!(matches!(
            fragment_cycle.resolve(entity_context(&metadata)),
            Err(TemplateConfigResolveError::FragmentCycle(chain))
                if chain == vec!["a", "b", "a"]
        ));

        let remove_unknown = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" slot="compact" node-kind="entity" {
                  remove "missing"
                }
                "#,
            )
            .expect("unknown remove target is a resolution concern"),
        );
        assert!(matches!(
            remove_unknown.resolve(entity_context(&metadata)),
            Err(TemplateConfigResolveError::RemoveUnknownField { field, .. })
                if field == "missing"
        ));

        let binding_mismatch = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
                template "issue/compact" slot="detail" node-kind="entity" {
                  field "label" source="literal" value="issue"
                }
                "#,
            )
            .expect("binding mismatch is a resolution concern"),
        );
        assert!(matches!(binding_mismatch.resolve(entity_context(&metadata)), Err(TemplateConfigResolveError::BindingMismatch { .. })));
    }

    #[test]
    fn duplicate_direct_field_names_are_rejected() {
        let error = parse_template_config_kdl(
            r#"
            template "issue/compact" slot="compact" node-kind="entity" {
              field "label" source="literal" value="first"
              field "label" source="literal" value="second"
            }
            "#,
        )
        .expect_err("duplicate field names make override intent ambiguous");

        assert!(error.to_string().contains("template issue/compact has duplicate field name: label"));
    }

    // Hints round-trip independently of content and preserve legacy absence.
    // Explicit generator covers absent hints, opaque hosts, signed boundaries and ties.
    #[test]
    fn region_hints_round_trip_and_validation() {
        for host in [None, Some("sidebar"), Some("future-host"), Some(" sidebar "), Some("host\"\\name")] {
            for order in [
                None,
                // kdl 4 parses the magnitude before the sign, so i64::MIN
                // overflows its parser. JSON and the sort helper cover MIN below.
                Some(i64::MIN + 1),
                Some(-1),
                Some(0),
                Some(10),
                Some(i64::MAX),
            ] {
                let attributes = format!(
                    "{}{}",
                    host.map(|h| format!(" default-host={}", KdlValue::String(h.to_owned()))).unwrap_or_default(),
                    order.map(|o| format!(" order={o}")).unwrap_or_default()
                );
                let config = parse_template_config_kdl(&format!(
                    "region \"a\" root-template=\"a\"{attributes}\nregion \"b\" root-template=\"b\"{attributes}"
                ))
                .unwrap();
                assert_eq!(config.regions[0].default_host.as_deref(), host);
                assert_eq!(config.regions[0].order, order);
                assert_eq!(config.regions[1].name, "b");
                let encoded = serde_json::to_string(&config.regions).unwrap();
                let decoded: Vec<SurfaceRegionDefinition> = serde_json::from_str(&encoded).unwrap();
                assert_eq!(decoded, config.regions);
            }
        }
        // JSON has no KDL signed-magnitude limitation and supports i64::MIN.
        let min = parse_template_config_json(&format!(
            r#"{{"regions":[{{"name":"min","root-template":"a","form":"full","order":{}}}]}}"#,
            i64::MIN
        ))
        .unwrap();
        assert_eq!(min.regions[0].order, Some(i64::MIN));
        assert!(parse_template_config_json(r#"{"regions":[{"name":"named","root-template":"a","form":"full","default-host":" "}]}"#)
            .unwrap_err()
            .to_string()
            .contains("region named default-host"));
        for (orders, expected) in [
            (vec![None, None, None], vec![0, 1, 2]),
            (vec![Some(20), None, Some(10)], vec![1, 2, 0]),
            (vec![Some(0), Some(0), None], vec![0, 1, 2]),
            (vec![Some(1), None, Some(0)], vec![2, 0, 1]),
            (vec![Some(i64::MAX), Some(i64::MIN), None], vec![1, 2, 0]),
        ] {
            // Lower hinted/default order comes first, with declaration-order ties.
            let mut indices: Vec<_> = (0..orders.len()).collect();
            indices.sort_by_key(|&i| region_placement_sort_key(orders[i], i));
            assert_eq!(indices, expected);
        }
        // Identity errors precede hint errors when both declarations are invalid.
        assert!(parse_template_config_kdl(r#"region "" root-template="a" default-host="""#)
            .unwrap_err()
            .to_string()
            .contains("region name cannot be empty"));
        for attributes in ["order=1.5", "order=\"10\"", "order=true", "default-host=\"\"", "default-host=\"  \"", "default-host=10"] {
            assert!(parse_template_config_kdl(&format!("region \"a\" root-template=\"a\" {attributes}")).is_err());
        }
        assert!(
            serde_json::from_str::<SurfaceRegionDefinition>(r#"{"name":"a","root-template":"a","form":"full","unexpected":true}"#).is_err()
        );
    }

    #[test]
    fn surface_regions_preserve_declaration_order_and_form_targets() {
        let config = parse_template_config_kdl(
            r#"
            region "attention" root-template="my/attention" form="expanded"
            region "tree" root-template="my/tree" form="compact" pinned=true
            "#,
        )
        .expect("regions parse");

        assert_eq!(config.regions.iter().map(|region| region.name.as_str()).collect::<Vec<_>>(), vec!["attention", "tree"]);
        assert_eq!(config.regions[0].form, "expanded");
        assert!(config.regions[1].pinned);
    }

    #[test]
    fn node_variables_parse_with_template_and_config_setters_and_namespaced_reads() {
        let config = parse_template_config_kdl(
            r#"
            variable "child-layout" default="cards" {
              value "cards"
              value "strip"
            }
            set "child-layout" "strip"
            template "issue/compact" slot="compact" node-kind="entity" {
              set "child-layout" "cards"
              field "layout" key="var.child-layout"
            }
            "#,
        )
        .expect("node variables parse");
        let catalog = TemplateConfigCatalog::from_config(config);
        let metadata = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("issue".into())),
            ("var.child-layout".into(), MetadataValue::Text("strip".into())),
        ]);

        assert_eq!(catalog.variables(&metadata)[0].definition.default, "cards");
        assert_eq!(catalog.config_variable_setters(&metadata)[0].setter.value, "strip");
        let resolved = catalog.resolve(entity_context(&metadata)).expect("template resolves").expect("template is present");
        assert_eq!(resolved.setters[0].setter.value, "cards");
        assert_eq!(resolved.render_fields(entity_context(&metadata))[0].value, "strip");
        assert!(resolved.dump_kdl().contains("set \"child-layout\" \"cards\""));
    }

    #[test]
    fn node_variable_setters_reject_locally_disallowed_values() {
        let error = parse_template_config_kdl(
            r#"
            variable "child-layout" default="cards" {
              value "cards"
              value "strip"
            }
            set "child-layout" "grid"
            "#,
        )
        .expect_err("disallowed setter must fail validation");

        assert!(error.to_string().contains("config sets variable child-layout to disallowed value grid"));
    }

    #[test]
    fn layered_node_variable_scope_warns_about_invalid_cross_layer_setters() {
        let bundled = parse_template_config_kdl(
            r#"
            variable "child-layout" default="cards" {
              value "cards"
              value "strip"
            }
            "#,
        )
        .expect("bundled declaration");
        let project = parse_template_config_kdl(
            r#"
            set "child-layout" "compact-strip"
            set "typo-variable" "anything"
            "#,
        )
        .expect("cross-layer setters parse before catalog resolution");
        let catalog = TemplateConfigCatalog::from_layers(vec![
            TemplateConfigLayer::project("flotilla-org/andamento", "project.kdl", project),
            TemplateConfigLayer::bundled("bundled.kdl", bundled),
        ]);
        let metadata = BTreeMap::from([("flotilla.project".into(), MetadataValue::Text("flotilla-org/andamento".into()))]);

        let scope = catalog.variable_scope(&metadata);

        assert!(scope.setters.is_empty());
        assert!(scope
            .warnings
            .iter()
            .any(|warning| { warning.contains("child-layout") && warning.contains("disallowed value compact-strip") }));
        assert!(scope.warnings.iter().any(|warning| warning.contains("undeclared node variable typo-variable")));
    }

    #[test]
    fn region_form_promotions_are_declared_in_order() {
        let config = parse_template_config_kdl(
            r#"
            region "tree" root-template="tree" form="compact" {
              promote when="zellij.tab.active" form="full"
              promote when="rail.tab.pinned" form="full"
            }
            "#,
        )
        .expect("promotions parse");

        assert_eq!(config.regions[0].promotions.len(), 2);
        assert_eq!(config.regions[0].promotions[0].when, "zellij.tab.active");
        assert_eq!(config.regions[0].promotions[1].when, "rail.tab.pinned");
    }

    #[test]
    fn configured_region_stack_replaces_bundled_stack_as_one_ordered_surface() {
        let config = parse_template_config_kdl(
            r#"
            region "tree-first" root-template="flotilla/region/tree" form="compact"
            region "attention-second" root-template="flotilla/region/attention" form="full"
            "#,
        )
        .expect("regions parse");
        let catalog = TemplateConfigCatalog::with_bundled_defaults(config);

        assert_eq!(catalog.regions().iter().map(|region| region.name.as_str()).collect::<Vec<_>>(), vec!["tree-first", "attention-second"]);
    }

    #[test]
    fn control_only_template_is_legal_and_controls_survive_resolution() {
        let config = parse_template_config_kdl(
            r#"
            display-variable "show-issues" type="bool" default=true label="Issues" icon="I"
            template "region/controls" slot="compact" node-kind="entity" {
              control "open-config" glyph="⚙"
              control "display-variable" variable="show-issues"
              control "scroll-down"
              control "scroll-up"
              control "inspect-root"
            }
            "#,
        )
        .expect("a section template does not require a loop or field");
        let catalog = TemplateConfigCatalog::from_config(config);
        let metadata = BTreeMap::from([("presentation.template".into(), MetadataValue::Text("region/controls".into()))]);
        let resolved = catalog
            .resolve(TemplateConfigMatchContext {
                slot: TemplateConfigSlot::Compact,
                node_kind: TemplateConfigNodeKind::Entity,
                metadata: &metadata,
                collapsed: false,
                collapsible: false,
                active_tab_name: None,
            })
            .expect("control template resolves")
            .expect("declared template exists");

        assert!(resolved.fields.is_empty());
        assert_eq!(resolved.controls.len(), 5);
        assert_eq!(resolved.render_ready().controls, resolved.controls);
        assert!(resolved.dump_kdl().contains("control \"display-variable\" variable=\"show-issues\""));
    }
}

#[cfg(test)]
mod compatibility_tests {
    use crate::detail::resolve_field;
    use crate::{template_config::*, MetadataValue};
    use std::collections::BTreeMap;
    // Structured-only fields are additive declarations: every frontend's old
    // flat output remains identical, including labels and punctuation.
    #[test]
    fn structured_only_does_not_change_flat_fields() {
        let catalog = TemplateConfigCatalog::from_config(
            parse_template_config_kdl(
                r#"
            template "item/detail" slot="detail" node-kind="entity" {
                field "legacy" role="fact" label="Label" literal="value" prefix="Prefix: " suffix="!"
                field "identity" structured-only=true role="identity" key="entity.id"
            }
        "#,
            )
            .unwrap(),
        );
        let facts = BTreeMap::from([
            ("entity.kind".into(), MetadataValue::Text("item".into())),
            ("entity.id".into(), MetadataValue::Text("id".into())),
        ]);
        let context = TemplateConfigMatchContext {
            slot: TemplateConfigSlot::Detail,
            node_kind: TemplateConfigNodeKind::Entity,
            metadata: &facts,
            collapsed: false,
            collapsible: false,
            active_tab_name: None,
        };
        let resolved = catalog.resolve(context).unwrap().unwrap();
        let flat = resolved.render_fields(context);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].value, "Prefix: value!");
        let decoded = parse_template_config_kdl(&resolved.dump_kdl()).unwrap();
        let TemplateConfigFieldOperation::Set { field } = &decoded.templates[0].operations[1] else { panic!("field expected") };
        assert!(field.structured_only);
        assert_eq!(resolve_field(field, context, &BTreeMap::new()).unwrap().text.as_deref(), Some("id"));
        assert!(parse_template_config_kdl(r#"template "item/detail" { field "x" structured-only="true" literal="x"; }"#).is_err());
    }
}
