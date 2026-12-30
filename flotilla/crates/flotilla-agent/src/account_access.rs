//! Account access for agent items (#3907): what an item declares it needs, and the registered
//! implementations that supply that access to a requester.
//!
//! - An item declares its account requirements in its own registration ([`Harness::account_access`]),
//!   naming the access in its provider family's vocabulary. Core never switches on item ids: it
//!   reads what the harnesses the daemon registered declare ([`AccountDeclarations`]).
//! - A provider family registers an [`AccountProvisioner`]: which declared credentials supply its
//!   access, the plan (or refusal) it returns per candidate environment kind (#3881), and the
//!   delivery that carries out the plan at a place.
//!
//! Selection, bindings and their records are core's; the access description, mechanism and
//! delivery are the family's.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_protocol::arg::{flatten, Arg};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_resources::{
    account_access::{AccessName, ProvisionPlan, UpdateMode},
    CredentialConsumer, EnvironmentSpec, FulfilmentRealisation,
};

use crate::adapter::Harness;

/// The Claude subscription access (#3884).
pub const CLAUDE_SUBSCRIPTION: &str = "claude:subscription";
/// The OpenCode Go plan's access, by its key (#5758).
pub const OPENCODE_GO: &str = "opencode:go";
/// The service an OpenCode Go key's declaration names.
pub const OPENCODE_GO_SERVICE: &str = "opencode-go";

/// The account access each harness the daemon registered declares (#3879 "Requirement, not a
/// switch"), by item id: the agent adapter that runs it. A harness absent here (Codex in this
/// slice) declares none, and keeps the declared-credential pipeline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountDeclarations(BTreeMap<&'static str, AccessName>);

impl AccountDeclarations {
    /// What `harnesses` declare.
    pub fn of(harnesses: impl IntoIterator<Item = Harness>) -> Self {
        let declared = |harness: Harness| Some((harness.adapter, AccessName(harness.account_access?.into())));
        Self(harnesses.into_iter().filter_map(declared).collect())
    }

    /// The account access the item `item` declares, if it declares any. A session for it starts
    /// only in the explicit home its binding delivers; it never falls through to ambient or
    /// interactive login.
    pub fn access(&self, item: &str) -> Option<&AccessName> {
        self.0.get(item)
    }

    /// The items that declare account access, each with the access it declares.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &AccessName)> {
        self.0.iter().map(|(item, access)| (*item, access))
    }
}

/// What a declared credential supplies for a family's access: the account it belongs to, as the
/// declaration states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppliedAccess {
    pub account: Option<String>,
}

/// The candidate environment kind a plan is resolved against: one vocabulary for admission's
/// placement candidates and a launch's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentKind {
    /// A container vessel; its vessel agent writes into it (#3756).
    Docker,
    /// A bare host reached over SSH through its vessel agent (#3792).
    SshHost,
    /// The daemon's own host, written by the daemon.
    HostDirect,
    /// A provider-hosted sandbox.
    CloudSandbox,
}

impl EnvironmentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::SshHost => "ssh-host",
            Self::HostDirect => "host-direct",
            Self::CloudSandbox => "cloud-sandbox",
        }
    }

    /// A fulfilment kind's realisation, on a host that is or is not an SSH host.
    pub fn of_realisation(realisation: &FulfilmentRealisation, ssh_host: bool) -> Self {
        match realisation {
            FulfilmentRealisation::Drydock { .. } | FulfilmentRealisation::RetiredCloudSandbox => Self::CloudSandbox,
            FulfilmentRealisation::DockerPerVessel { .. } => Self::Docker,
            FulfilmentRealisation::HostDirect if ssh_host => Self::SshHost,
            FulfilmentRealisation::HostDirect => Self::HostDirect,
        }
    }

    /// A launch's place: its Environment record, if readable here. An unknown shape gets no
    /// kind, so no plan; an unreadable record is a provisioned container vessel.
    pub fn of_environment(environment: Option<&EnvironmentSpec>) -> Result<Self, String> {
        match environment {
            Some(spec) if spec.cloud_sandbox.is_some() => Ok(Self::CloudSandbox),
            Some(spec) if spec.host_direct.is_some() => Ok(Self::HostDirect),
            Some(spec) if spec.docker.is_some() => Ok(Self::Docker),
            Some(_) => Err("the environment has a shape no account plan knows".to_string()),
            None => Ok(Self::Docker),
        }
    }
}

/// A registered implementation that supplies one family's access (#3881).
#[async_trait]
pub trait AccountProvisioner: Send + Sync {
    /// The implementation's name, recorded on every plan it makes.
    fn implementation(&self) -> &'static str;
    /// The access it supplies.
    fn access(&self) -> &'static str;
    /// Whether a declared credential supplies this access, and for which account.
    fn supplies(&self, consumer: &CredentialConsumer) -> Option<SuppliedAccess>;
    /// The directory name of the requester's home and material for it, beneath the requester's own.
    fn home_name(&self) -> &'static str;
    /// The delivered material's file name within the material directory.
    fn material_file(&self) -> &'static str;
    /// The plan for an environment kind, or the reason there is none.
    fn plan(&self, kind: EnvironmentKind) -> Result<ProvisionPlan, String>;
    /// The session variables that point the harness at its durable `home` and at the material
    /// delivered into the material directory `dir` (#4012). Never the material itself.
    fn environment(&self, home: &str, dir: &str) -> Vec<(String, String)>;
    /// Write the material into the requester's material directory at a place.
    async fn deliver(&self, dir: &str, material: &str, runner: &dyn CommandRunner) -> Result<(), String>;
    /// Delete the delivered copy from the requester's material directory at a place.
    async fn remove(&self, dir: &str, runner: &dyn CommandRunner) -> Result<(), String>;
}

/// The registered account provisioners.
#[derive(Clone)]
pub struct AccountProvisioners {
    implementations: Vec<Arc<dyn AccountProvisioner>>,
}

impl AccountProvisioners {
    pub fn seeded() -> Self {
        Self { implementations: vec![Arc::new(ClaudeDirect), Arc::new(OpenCodeKey)] }
    }

    /// The implementation supplying `access`.
    pub fn for_access(&self, access: &AccessName) -> Option<&Arc<dyn AccountProvisioner>> {
        self.implementations.iter().find(|implementation| implementation.access() == access.0)
    }

    /// The implementation that made a recorded plan.
    pub fn for_implementation(&self, implementation: &str) -> Option<&Arc<dyn AccountProvisioner>> {
        self.implementations.iter().find(|candidate| candidate.implementation() == implementation)
    }

    /// Whether any registered family's access is supplied by this credential. Such credentials
    /// reach a requester only through its binding, never as vessel-wide credential references.
    pub fn supplies_any(&self, consumer: &CredentialConsumer) -> bool {
        self.implementations.iter().any(|implementation| implementation.supplies(consumer).is_some())
    }
}

impl Default for AccountProvisioners {
    fn default() -> Self {
        Self::seeded()
    }
}

impl std::fmt::Debug for AccountProvisioners {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.implementations.iter().map(|implementation| implementation.implementation())).finish()
    }
}

/// The variable Claude Code reads for its temp directory (task outputs).
pub const CLAUDE_CODE_TMPDIR_ENV: &str = "CLAUDE_CODE_TMPDIR";
/// The crew's harness temp directory within its material directory.
pub const CLAUDE_TMP_DIR: &str = "tmp";
/// The variable naming the requester's delivered token file. The Claude launch reads the token
/// from it when the harness starts; the token itself never enters the session's environment.
pub const CLAUDE_OAUTH_TOKEN_FILE_ENV: &str = "FLOTILLA_CLAUDE_OAUTH_TOKEN_FILE";

/// The token file's name inside the requester's material directory.
pub const CLAUDE_OAUTH_TOKEN_FILE: &str = ".flotilla-oauth-token";

/// Claude subscription access by direct delivery (#3884): the vessel agent writes the account's
/// OAuth token into the requester's material directory, and the harness runs in its explicit
/// `CLAUDE_CONFIG_DIR` home. Claude reads the token from the file its launch names rather than
/// from its home, so the token stays on the place's runtime base while the home is durable (#4012).
#[derive(Debug, Clone, Copy, Default)]
pub struct ClaudeDirect;

impl ClaudeDirect {
    pub const IMPLEMENTATION: &'static str = "claude-direct";
    pub const MECHANISM: &'static str = "oauth-token-file:CLAUDE_CONFIG_DIR";
}

#[async_trait]
impl AccountProvisioner for ClaudeDirect {
    fn implementation(&self) -> &'static str {
        Self::IMPLEMENTATION
    }

    fn access(&self) -> &'static str {
        CLAUDE_SUBSCRIPTION
    }

    fn supplies(&self, consumer: &CredentialConsumer) -> Option<SuppliedAccess> {
        // The family's own knowledge: a subscription OAuth declaration supplies the
        // subscription; an API key is a different access (#3878).
        match consumer {
            CredentialConsumer::ClaudeOauth { account_email } => Some(SuppliedAccess { account: Some(account_email.to_string()) }),
            _ => None,
        }
    }

    fn home_name(&self) -> &'static str {
        "claude"
    }

    fn material_file(&self) -> &'static str {
        CLAUDE_OAUTH_TOKEN_FILE
    }

    fn plan(&self, _: EnvironmentKind) -> Result<ProvisionPlan, String> {
        // Every kind's vessel agent writes the requester's home, a cloud sandbox's
        // through drydock's agent (#3980), so one plan serves them all.
        Ok(ProvisionPlan {
            implementation: Self::IMPLEMENTATION.into(),
            effective_access: "account".into(),
            mechanism: Self::MECHANISM.into(),
            update_mode: UpdateMode::Push,
        })
    }

    fn environment(&self, home: &str, dir: &str) -> Vec<(String, String)> {
        vec![
            ("CLAUDE_CONFIG_DIR".to_string(), home.to_string()),
            (CLAUDE_OAUTH_TOKEN_FILE_ENV.to_string(), Path::new(dir).join(CLAUDE_OAUTH_TOKEN_FILE).display().to_string()),
            // The harness's temp files (task outputs) live with the crew's material, so they go with it.
            (CLAUDE_CODE_TMPDIR_ENV.to_string(), Path::new(dir).join(CLAUDE_TMP_DIR).display().to_string()),
        ]
    }

    async fn deliver(&self, dir: &str, material: &str, runner: &dyn CommandRunner) -> Result<(), String> {
        let script = format!("umask 077 && mkdir -p \"$1\" \"$1/{CLAUDE_TMP_DIR}\" && chmod 700 \"$1\" \"$1/{CLAUDE_TMP_DIR}\"");
        deliver_file(&script, dir, CLAUDE_OAUTH_TOKEN_FILE, material, runner).await
    }

    async fn remove(&self, dir: &str, runner: &dyn CommandRunner) -> Result<(), String> {
        remove_file(dir, CLAUDE_OAUTH_TOKEN_FILE, runner).await
    }
}

/// Writes `material` to `file` in the requester's material directory `dir`, which `script` makes.
async fn deliver_file(script: &str, dir: &str, file: &str, material: &str, runner: &dyn CommandRunner) -> Result<(), String> {
    if !Path::new(dir).is_absolute() {
        return Err(format!("requester material directory `{dir}` is not absolute"));
    }
    runner.run("sh", &["-c", script, "flotilla-requester-home", dir], Path::new("/"), &ChannelLabel::Default).await?;
    runner.write_file_with_mode(&Path::new(dir).join(file), material, 0o600).await
}

async fn remove_file(dir: &str, file: &str, runner: &dyn CommandRunner) -> Result<(), String> {
    let file = Path::new(dir).join(file).display().to_string();
    runner.run("rm", &["-f", "--", &file], Path::new("/"), &ChannelLabel::Default).await.map(|_| ())
}

/// OpenCode's settings home, which replaces the user's own.
pub const OPENCODE_CONFIG_DIR_ENV: &str = "OPENCODE_CONFIG_DIR";
/// The variable naming the requester's delivered key file. The feeder reads the key from it and
/// passes it to OpenCode alone; the key itself never enters the session's environment.
pub const OPENCODE_KEY_FILE_ENV: &str = "FLOTILLA_OPENCODE_KEY_FILE";
/// The key file's name inside the requester's material directory.
pub const OPENCODE_KEY_FILE: &str = ".flotilla-opencode-key";

/// OpenCode Go access by direct delivery (#5758): the vessel agent writes the account's key into
/// the requester's material directory, and OpenCode runs in the requester's own home, where its
/// settings, logins and sessions are.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenCodeKey;

impl OpenCodeKey {
    pub const IMPLEMENTATION: &'static str = "opencode-key";
    pub const MECHANISM: &'static str = "key-file:OPENCODE_CONFIG_DIR";
}

#[async_trait]
impl AccountProvisioner for OpenCodeKey {
    fn implementation(&self) -> &'static str {
        Self::IMPLEMENTATION
    }

    fn access(&self) -> &'static str {
        OPENCODE_GO
    }

    fn supplies(&self, consumer: &CredentialConsumer) -> Option<SuppliedAccess> {
        match consumer {
            CredentialConsumer::AgentServiceKey { service, account } if service.as_str() == OPENCODE_GO_SERVICE => {
                Some(SuppliedAccess { account: Some(account.to_string()) })
            }
            _ => None,
        }
    }

    fn home_name(&self) -> &'static str {
        "opencode"
    }

    fn material_file(&self) -> &'static str {
        OPENCODE_KEY_FILE
    }

    fn plan(&self, kind: EnvironmentKind) -> Result<ProvisionPlan, String> {
        // A cloud sandbox's account material is put into its requests to Anthropic, never into the
        // sandbox, and nothing does that for OpenCode's.
        if kind == EnvironmentKind::CloudSandbox {
            return Err("an OpenCode Go key is not delivered to a cloud sandbox".to_string());
        }
        Ok(ProvisionPlan {
            implementation: Self::IMPLEMENTATION.into(),
            effective_access: "account".into(),
            mechanism: Self::MECHANISM.into(),
            update_mode: UpdateMode::Push,
        })
    }

    fn environment(&self, home: &str, dir: &str) -> Vec<(String, String)> {
        vec![
            (OPENCODE_CONFIG_DIR_ENV.to_string(), home.to_string()),
            (OPENCODE_KEY_FILE_ENV.to_string(), Path::new(dir).join(OPENCODE_KEY_FILE).display().to_string()),
        ]
    }

    async fn deliver(&self, dir: &str, material: &str, runner: &dyn CommandRunner) -> Result<(), String> {
        deliver_file("umask 077 && mkdir -p \"$1\" && chmod 700 \"$1\"", dir, OPENCODE_KEY_FILE, material, runner).await
    }

    async fn remove(&self, dir: &str, runner: &dyn CommandRunner) -> Result<(), String> {
        remove_file(dir, OPENCODE_KEY_FILE, runner).await
    }
}

/// What a launch prints, and all it prints, when its login file is missing or empty.
pub const CLAUDE_LOGIN_MISSING: &str = "flotilla: the login file is missing or empty";

/// `command`, handed the delivered token as it starts. A login file that is missing or empty ends
/// the launch with [`CLAUDE_LOGIN_MISSING`]: `$(cat …)` alone would start Claude logged out.
pub(crate) fn claude_with_token(token_file: &str, command: &str) -> String {
    let file = flatten(&[Arg::Quoted(token_file.to_string())], 0);
    format!("[ -s {file} ] || {{ echo '{CLAUDE_LOGIN_MISSING}'; exit 1; }}\nCLAUDE_CODE_OAUTH_TOKEN=\"$(cat -- {file})\" {command}")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#3879): only the subscription declaration supplies the subscription; the item's
    // requirement comes from its registration, and Codex declares none in this slice.
    #[test]
    fn the_claude_item_declares_the_subscription_that_oauth_declarations_supply() {
        let declared = AccountDeclarations::of(crate::adapter::PROBED_HARNESSES);
        assert_eq!(declared.access("claude-code"), Some(&AccessName(CLAUDE_SUBSCRIPTION.into())));
        assert_eq!(declared.access("codex"), None);
        let oauth = CredentialConsumer::ClaudeOauth { account_email: "box@example.com".into() };
        assert_eq!(ClaudeDirect.supplies(&oauth), Some(SuppliedAccess { account: Some("box@example.com".into()) }));
        assert_eq!(ClaudeDirect.supplies(&CredentialConsumer::Claude), None);
        assert!(AccountProvisioners::seeded().supplies_any(&oauth));
        assert!(!AccountProvisioners::seeded().supplies_any(&CredentialConsumer::Codex));
    }

    // #3980: every kind's vessel agent writes the requester's home, so the Claude plan is
    // the same wherever the crew is placed, a cloud sandbox included.
    #[test]
    fn the_claude_plan_is_the_same_for_every_kind() {
        let kinds = [EnvironmentKind::Docker, EnvironmentKind::SshHost, EnvironmentKind::HostDirect, EnvironmentKind::CloudSandbox];
        let plans = kinds.map(|kind| ClaudeDirect.plan(kind).expect("a plan"));
        assert!(plans.iter().all(|plan| *plan == plans[0]), "{plans:?}");
    }

    // Behaviour (#5758): an agent service's key supplies the access of its own service alone.
    #[test]
    fn a_service_key_supplies_only_its_services_access() {
        let key = |service: &str| CredentialConsumer::AgentServiceKey { service: service.into(), account: "ops@example.com".into() };
        assert_eq!(OpenCodeKey.supplies(&key(OPENCODE_GO_SERVICE)), Some(SuppliedAccess { account: Some("ops@example.com".into()) }));
        assert_eq!(ClaudeDirect.supplies(&key(OPENCODE_GO_SERVICE)), None);
        assert!(!AccountProvisioners::seeded().supplies_any(&key("another-service")));
    }

    // Behaviour (#5758): OpenCode declares its own access, whose key lands 0600 in the crew's
    // material, named by a variable, beside a home of its own.
    #[tokio::test]
    async fn an_opencode_key_is_delivered_to_the_crews_own_material() {
        use std::os::unix::fs::PermissionsExt;
        let declared = AccountDeclarations::of(crate::adapter::PROBED_HARNESSES);
        let access = declared.access("opencode").expect("OpenCode's access");
        let provisioner = AccountProvisioners::seeded().for_access(access).cloned().expect("its provisioner");
        let base = tempfile::tempdir().expect("tempdir");
        let dir = base.path().join("opencode").display().to_string();
        let runner = flotilla_provider_runtime::ProcessCommandRunner;
        provisioner.deliver(&dir, "sk-key", &runner).await.expect("delivered");
        let environment = BTreeMap::from_iter(provisioner.environment("/homes/opencode", &dir));
        assert_eq!(environment[OPENCODE_CONFIG_DIR_ENV], "/homes/opencode");
        let file = Path::new(&environment[OPENCODE_KEY_FILE_ENV]);
        assert_eq!(std::fs::read_to_string(file).expect("the key"), "sk-key");
        assert_eq!(std::fs::metadata(file).expect("metadata").permissions().mode() & 0o777, 0o600);
        assert!(!environment.values().any(|value| value.contains("sk-key")));
        provisioner.remove(&dir, &runner).await.expect("removed");
        assert!(!file.exists());
        assert!(provisioner.plan(EnvironmentKind::Docker).is_ok());
        assert!(provisioner.plan(EnvironmentKind::CloudSandbox).is_err());
    }

    // Review #3910: requesters whose names differ only in characters a path cannot carry get
    // different homes; plain names are kept as they are.
    #[test]
    fn requester_homes_never_collide() {
        let base = Path::new("/base");
        let home = |convoy: &str, role: &str| {
            flotilla_resources::account_access::requester_home(base, convoy, role, "claude").display().to_string()
        };
        assert_eq!(home("convoy-1", "coder"), "/base/agent-homes/requesters/convoy-1/coder/claude");
        let homes = [home("a.b", "coder"), home("a-b", "coder"), home("a/b", "coder"), home("a-b", "x.y"), home("a-b", "x-y")];
        assert_eq!(homes.iter().collect::<std::collections::BTreeSet<_>>().len(), homes.len(), "{homes:?}");
        assert!(homes.iter().all(|home| !home.contains("..") && home.matches('/').count() == 6), "{homes:?}");
    }

    // Behaviour (#5169): the launch command hands Claude the login its file holds; with the file
    // missing or empty it never starts Claude, and says why in words the exit is classified by.
    // The shell is the process boundary the command is written for.
    #[test]
    fn a_launch_command_without_its_login_never_starts_claude() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a crew's token");
        let run = || {
            let command = claude_with_token(&file.display().to_string(), "printenv CLAUDE_CODE_OAUTH_TOKEN");
            let ran = std::process::Command::new("sh").args(["-c", &command]).output().expect("sh");
            (ran.status.code(), String::from_utf8(ran.stdout).expect("UTF-8"))
        };
        let refused = (Some(1), format!("{CLAUDE_LOGIN_MISSING}\n"));
        assert_eq!(run(), refused, "missing");
        std::fs::write(&file, "").expect("empty");
        assert_eq!(run(), refused, "empty");
        std::fs::write(&file, "a-login").expect("login");
        assert_eq!(run(), (Some(0), "a-login\n".into()));
    }
}
