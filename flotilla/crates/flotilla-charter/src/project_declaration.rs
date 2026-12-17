use std::collections::{BTreeMap, BTreeSet};

use flotilla_resources::{canonicalize_repo_url, CapabilityNeed, ProjectRepositoryRole};
use serde::Deserialize;

pub use flotilla_resources::definition_provenance::{
    declaration_directory, declaration_file, BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION, DECLARATION_FILE,
    DECLARATION_FILE_ANNOTATION,
};
// Shim `bootstrap-path-annotation`: the retired key, used only for cleanup.
pub use flotilla_resources::BOOTSTRAP_PATH_ANNOTATION;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectDeclaration {
    // Previous-generation charters omit dispatch policy (ADR 0047).
    #[serde(default)]
    pub dispatch_policy: Option<flotilla_resources::DispatchPolicy>,
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub default_workflow: Option<String>,
    #[serde(default)]
    pub role_definitions: BTreeMap<String, flotilla_resources::RoleDefinition>,
    #[serde(default)]
    pub charter_prose: BTreeMap<String, String>,
    #[serde(default)]
    pub role_needs: BTreeMap<String, BTreeSet<CapabilityNeed>>,
    // Previous-generation declarations omit skills (ADR 0047).
    #[serde(default)]
    pub skills: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub platform_matrix: Vec<String>,
    /// Crew image selection (ADR 0062). Previous-generation declarations omit it.
    #[serde(default)]
    pub image: Option<flotilla_resources::ImageSelection>,
    pub members: Vec<ProjectDeclarationMember>,
    /// The Project's issue source bindings, authored as the Project spec holds them (#4847):
    /// a member's own source excluded or refined, or an added source with its alias. Absent,
    /// registration keeps the Project's current bindings; previous-generation declarations
    /// omit it.
    #[serde(default)]
    pub issue_source_bindings: Option<Vec<flotilla_resources::IssueSourceBindingSpec>>,
    /// The fields the declaration holds that this build does not declare, by path: left out of
    /// what it registers, and logged.
    #[serde(skip)]
    pub unknown_fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProjectDeclarationMember {
    // Previous-generation ops members omit the explicit store binding (ADR 0047).
    #[serde(default)]
    pub charter_store: Option<flotilla_resources::CharterStoreBinding>,
    pub alias: String,
    pub url: String,
    pub roles: BTreeSet<ProjectRepositoryRole>,
    /// The one part of the repository this member is (#4847). Previous-generation
    /// declarations omit it and bind the whole repository.
    #[serde(default)]
    pub subpath: Option<String>,
    /// The parts of the repository this member is, when it is several; a member names a
    /// repository once (#4847). A member declares `subpath` or `subpaths`, not both.
    #[serde(default)]
    pub subpaths: Vec<String>,
}

impl ProjectDeclarationMember {
    /// The member's subpaths as declared; empty binds the whole repository.
    pub fn declared_subpaths(&self) -> Vec<String> {
        self.subpath.iter().chain(&self.subpaths).cloned().collect()
    }
}

pub fn parse_project_declaration(yaml: &str) -> Result<ProjectDeclaration, String> {
    let mut unknown_fields = Vec::new();
    let mut declaration: ProjectDeclaration = serde_ignored::deserialize(serde_yml::Deserializer::from_str(yaml), |path| {
        // An optional section's path holds a `?` segment, which names no field.
        unknown_fields.push(path.to_string().replace(".?", ""))
    })
    .map_err(|error| format!("invalid {DECLARATION_FILE}: {error}"))?;
    declaration.unknown_fields = unknown_fields;
    declaration.name = required(declaration.name, "name")?;
    declaration.default_workflow = declaration.default_workflow.map(|workflow| required(workflow, "default_workflow")).transpose()?;
    if declaration.members.is_empty() {
        return Err("project declaration must contain at least one member".to_string());
    }
    for refs in declaration.skills.values() {
        for reference in refs {
            flotilla_resources::validate_skill_ref(reference)?;
        }
    }
    let mut aliases = BTreeMap::new();
    for member in &mut declaration.members {
        member.alias = required(std::mem::take(&mut member.alias), "members[].alias")?;
        member.url = canonicalize_repo_url(&member.url)?;
        if let Some(binding) = &member.charter_store {
            binding.source.validate()?;
            if binding.host.trim().is_empty() || !member.roles.contains(&ProjectRepositoryRole::Ops) {
                return Err("a charter binding needs a nonempty host and the ops role".into());
            }
        }
        if member.roles.is_empty() {
            return Err(format!("project member `{}` must declare at least one role", member.alias));
        }
        if member.subpath.is_some() && !member.subpaths.is_empty() {
            return Err(format!("project member `{}` declares both subpath and subpaths; name its subpaths in one of them", member.alias));
        }
        if aliases.insert(member.alias.clone(), ()).is_some() {
            return Err(format!("project declaration contains duplicate alias `{}`", member.alias));
        }
    }
    declaration.members.sort_by(|left, right| left.alias.cmp(&right.alias));
    Ok(declaration)
}

fn required(value: String, field: &str) -> Result<String, String> {
    let value = value.trim().to_string();
    if value.is_empty() {
        Err(format!("project declaration {field} cannot be empty"))
    } else {
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use flotilla_resources::CapabilityNeed;

    use super::{parse_project_declaration, ProjectRepositoryRole};

    // Glue: authored policy passes through the charter parser into typed inputs.
    #[test]
    fn parses_dispatch_policy_with_lanes_and_fractional_value() {
        let declaration = parse_project_declaration("name: widgets\ndispatch_policy:\n  project_share: 2\n  missions:\n    - name: routine\n      attributes: {weight: 3.5, priority: high}\n  lanes:\n    - mission: routine\n      labels: [bug]\nmembers:\n  - alias: widgets\n    url: https://github.com/org/widgets\n    roles: [code]\n").expect("charter policy");
        let policy = declaration.dispatch_policy.expect("policy");
        assert_eq!(policy.project_share, 2);
        assert_eq!(f64::from(policy.missions[0].attributes.weight), 3.5);
        assert_eq!(policy.missions[0].attributes.priority, flotilla_protocol::Priority::High);
        assert_eq!(policy.lanes[0].labels, std::collections::BTreeSet::from(["bug".into()]));
        assert_eq!(policy.routine_lane, "routine");
    }

    #[test]
    fn fields_this_build_does_not_declare_are_named_and_left_out() {
        let declaration = parse_project_declaration(
            "name: flotilla\nbudget: 3\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code]\n    mirror: true\n",
        )
        .expect("a declaration with undeclared fields parses");
        assert_eq!(declaration.unknown_fields, ["budget", "members.0.mirror"]);
        assert_eq!(declaration.members[0].alias, "flotilla");
    }

    #[test]
    fn parses_multi_role_members_as_a_set() {
        let declaration = parse_project_declaration(
            "name: flotilla\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla.git\n    roles: [code, ops, knowledge]\n",
        )
        .expect("declaration");
        assert_eq!(declaration.members[0].url, "https://github.com/flotilla-org/flotilla");
        assert!(declaration.members[0].roles.contains(&ProjectRepositoryRole::Ops));
    }

    #[test]
    fn parses_optional_default_workflow() {
        let declaration = parse_project_declaration(
            "name: flotilla\ndefault_workflow: single-agent\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla.git\n    roles: [code]\n",
        )
        .expect("declaration");
        assert_eq!(declaration.default_workflow.as_deref(), Some("single-agent"));
    }

    #[test]
    fn parses_project_role_capability_needs() {
        let declaration = parse_project_declaration(
            "name: flotilla\nrole_needs:\n  coder: [platform:linux, toolchain:rust]\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code]\n",
        )
        .expect("declaration");
        assert_eq!(
            declaration.role_needs["coder"],
            [CapabilityNeed::Platform("linux".to_string()), CapabilityNeed::Toolchain("rust".to_string())].into()
        );
    }

    #[test]
    fn rejects_duplicate_aliases_and_empty_roles() {
        assert!(parse_project_declaration(
            "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/o/a\n    roles: [code]\n  - alias: app\n    url: https://github.com/o/b\n    roles: [ops]\n",
        )
        .unwrap_err()
        .contains("duplicate alias"));
        assert!(parse_project_declaration("name: demo\nmembers:\n  - alias: app\n    url: https://github.com/o/a\n    roles: []\n",)
            .unwrap_err()
            .contains("at least one role"));
    }
    #[test]
    fn project_skill_layer_is_optional_and_explicit() {
        // Intended: old declarations still materialize an empty layer; the new
        // section preserves additions/removals per role and rejects invalid refs.
        let base = "name: example\nmembers:\n  - alias: app\n    url: https://github.com/o/app\n    roles: [code]\n";
        assert!(parse_project_declaration(base).expect("old declaration").skills.is_empty());
        let declaration = parse_project_declaration(&format!("{base}skills:\n  coder: [research, '-testing']\n")).expect("skill layer");
        assert_eq!(declaration.skills["coder"], ["research", "-testing"]);
        assert!(parse_project_declaration(&format!("{base}skills:\n  coder: ['../bad']\n")).is_err());
    }

    // #4847: a member binds parts of its repository by `subpath` or `subpaths`, and the
    // declaration authors issue source bindings as the Project spec holds them. Authoring stays
    // strict (an undeclared field is named), and a declaration with neither still registers.
    #[test]
    fn members_name_subpaths_and_the_declaration_authors_issue_sources() {
        let base = "name: tree\nmembers:\n  - alias: tree\n    url: https://github.com/o/tree\n    roles: [code]\n";
        let whole = parse_project_declaration(base).expect("an older declaration");
        assert!(whole.members[0].declared_subpaths().is_empty());
        assert_eq!(whole.issue_source_bindings, None);

        let one = parse_project_declaration(&format!("{base}    subpath: api\n")).expect("one subpath");
        assert_eq!(one.members[0].declared_subpaths(), ["api"]);
        let several = parse_project_declaration(&format!(
            "{base}    subpaths: [api, web]\nissue_source_bindings:\n  - source: {{service: 'https://github.com', scope: o/old}}\n    alias: old\n    filter:\n      match_fields:\n        labels: [bug]\n  - source: {{service: 'https://github.com', scope: o/tree}}\n    exclude: true\n"
        ))
        .expect("several subpaths and issue sources");
        assert_eq!(several.members[0].declared_subpaths(), ["api", "web"]);
        assert!(several.unknown_fields.is_empty(), "{:?}", several.unknown_fields);
        let bindings = several.issue_source_bindings.expect("bindings");
        assert_eq!(bindings[0].alias.as_deref(), Some("old"));
        assert_ne!(bindings[0].filter, flotilla_resources::IssueFilter::default());
        assert!(bindings[1].exclude);

        assert!(parse_project_declaration(&format!("{base}    subpath: api\n    subpaths: [web]\n"))
            .unwrap_err()
            .contains("both subpath and subpaths"));
        let typo = parse_project_declaration(&format!(
            "{base}issue_source_bindings:\n  - source: {{service: 'https://github.com', scope: o/old}}\n    alais: old\n"
        ))
        .expect("parsed past the typo");
        assert_eq!(typo.unknown_fields, ["issue_source_bindings.0.alais"]);
    }
}
