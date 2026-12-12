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
}

pub fn parse_project_declaration(yaml: &str) -> Result<ProjectDeclaration, String> {
    let mut unknown_fields = Vec::new();
    let mut declaration: ProjectDeclaration =
        serde_ignored::deserialize(serde_yml::Deserializer::from_str(yaml), |path| unknown_fields.push(path.to_string()))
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
}
