//! Who a crew's commits are by: the bot of the GitHub App whose credential the crew holds, and
//! without one a name that is no account's, so never another fleet's bot.

use serde::Deserialize;

use crate::vessel_config::{agent_environment_fragment, priority, Fragment, GitConfigKey, Provenance, TargetId, TargetKey};

const PROVENANCE: &str = "vessel/crew-identity";
const AUTHOR_NAME: &str = "GIT_AUTHOR_NAME";

/// Asks GitHub whose an installation token is: the App's bot, by the login and user id its noreply
/// address needs.
pub(crate) const BOT_QUERY: &str = "{viewer{login databaseId}}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CrewIdentity {
    name: String,
    email: String,
}

impl CrewIdentity {
    /// A crew that holds no GitHub App credential. `.invalid` is reserved: no forge links the
    /// address to an account.
    fn unattributed() -> Self {
        Self { name: "flotilla-crew".into(), email: "flotilla-crew@flotilla.invalid".into() }
    }

    /// The bot GitHub's answer to [`BOT_QUERY`] names.
    pub(crate) fn from_answer(body: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Answer {
            data: Option<Data>,
        }
        #[derive(Deserialize)]
        struct Data {
            viewer: Viewer,
        }
        #[derive(Deserialize)]
        struct Viewer {
            login: String,
            #[serde(rename = "databaseId")]
            id: u64,
        }
        let answer: Answer =
            serde_json::from_slice(body).map_err(|error| format!("GitHub's answer does not name the App's bot account: {error}"))?;
        let Viewer { login, id } = answer.data.ok_or("GitHub's answer does not name the App's bot account")?.viewer;
        Ok(Self { email: format!("{id}+{login}@users.noreply.github.com"), name: login })
    }

    pub(crate) fn environment(&self) -> [(String, String); 4] {
        [
            ("GIT_AUTHOR_EMAIL", &self.email),
            (AUTHOR_NAME, &self.name),
            ("GIT_COMMITTER_EMAIL", &self.email),
            ("GIT_COMMITTER_NAME", &self.name),
        ]
        .map(|(name, value)| (name.to_owned(), value.clone()))
    }

    pub(crate) fn gitconfig_fragments(&self) -> Vec<Fragment> {
        [("name", &self.name), ("email", &self.email)]
            .into_iter()
            .map(|(key, value)| {
                Fragment::builder()
                    .target(TargetId::GitConfig)
                    .key(TargetKey::GitConfig(GitConfigKey::new("user", key)))
                    .value(value.as_str())
                    .provenance(Provenance::new(PROVENANCE))
                    .build()
            })
            .collect()
    }
}

/// The identity a shared Git configuration has unless a credential's own takes its place.
pub(crate) fn default_gitconfig_fragments() -> impl Iterator<Item = Fragment> {
    CrewIdentity::unattributed().gitconfig_fragments().into_iter().map(yielding)
}

pub(crate) fn default_environment_fragments() -> impl Iterator<Item = Fragment> {
    environment_fragments(CrewIdentity::unattributed().environment()).into_iter().map(yielding)
}

fn yielding(fragment: Fragment) -> Fragment {
    Fragment { priority: priority::DEFAULT, ..fragment }
}

fn environment_fragments(environment: impl IntoIterator<Item = (String, String)>) -> Vec<Fragment> {
    environment.into_iter().map(|(name, value)| agent_environment_fragment(name, value, PROVENANCE)).collect()
}

/// The Git identity of a crew launch, given the environment its credentials were delivered as.
pub fn crew_git_identity_environment(delivered: &[(String, String)]) -> Vec<(String, String)> {
    let names = CrewIdentity::unattributed().environment();
    let identity = delivered.iter().filter(|(key, _)| names.iter().any(|(name, _)| name == key)).cloned().collect::<Vec<_>>();
    // A credential delivers all four or none.
    if identity.iter().any(|(key, _)| key == AUTHOR_NAME) {
        identity
    } else {
        names.into()
    }
}

/// [`crew_git_identity_environment`] as claims on a shared agent environment.
pub fn crew_git_identity_fragments(delivered: &[(String, String)]) -> Vec<Fragment> {
    environment_fragments(crew_git_identity_environment(delivered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vessel_config::compose;

    // GitHub links a commit to a bot by `<user id>+<login>@users.noreply.github.com`, and answers the
    // query with both. Anything else is an error: a guessed address could be another account's.
    // Recorded from GitHub for the lab's App.
    #[test]
    fn an_apps_bot_is_who_github_says_the_token_is() {
        let lab = CrewIdentity::from_answer(br#"{"data":{"viewer":{"login":"flotilla-crew[bot]","databaseId":309902803}}}"#).expect("bot");
        assert_eq!(lab.name, "flotilla-crew[bot]");
        assert_eq!(lab.email, "309902803+flotilla-crew[bot]@users.noreply.github.com");
        for answer in [r#"{"data":null,"errors":[{"message":"no"}]}"#, r#"{"data":{"viewer":{"login":"x"}}}"#, "<html>"] {
            assert!(CrewIdentity::from_answer(answer.as_bytes()).is_err(), "{answer}");
        }
    }

    // What a crew's credentials delivered decides its commits, over whatever its repository is
    // configured with; a crew delivered no App credential commits as nobody's bot. Drawn: the
    // bot, whether one was delivered, and which of the two places Git reads it from.
    #[hegel::test(test_cases = 20)]
    fn a_crew_commits_as_the_delivered_bot_or_as_no_account(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let id = tc.draw(gs::integers::<u32>());
        let name = tc.draw(gs::sampled_from(vec!["flotilla-crew-rehearsal[bot]", "other[bot]"]));
        let bot =
            tc.draw(gs::booleans()).then(|| CrewIdentity { name: name.into(), email: format!("{id}+{name}@users.noreply.github.com") });
        let configured = tc.draw(gs::booleans());

        let directory = tempfile::tempdir().expect("directory");
        let git = |args: &[&str], environment: &[(String, String)]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(directory.path())
                .args(args)
                .env("GIT_CONFIG_GLOBAL", directory.path().join("gitconfig"))
                .env_remove("GIT_AUTHOR_NAME")
                .env_remove("GIT_AUTHOR_EMAIL")
                .env_remove("GIT_COMMITTER_NAME")
                .env_remove("GIT_COMMITTER_EMAIL")
                .envs(environment.iter().cloned())
                .output()
                .expect("run Git");
            assert!(output.status.success(), "Git failed: {}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).expect("Git output is UTF-8")
        };
        let own = bot.iter().flat_map(CrewIdentity::gitconfig_fragments);
        let gitconfig = compose(TargetId::GitConfig, default_gitconfig_fragments().chain(own)).expect("Git config");
        std::fs::write(directory.path().join("gitconfig"), gitconfig.contents).expect("write Git config");
        git(&["init", "-q"], &[]);
        let mut environment = Vec::new();
        if !configured {
            git(&["config", "user.name", "Wrong Repo Name"], &[]);
            git(&["config", "user.email", "wrong@example.com"], &[]);
            let delivered =
                bot.iter().flat_map(CrewIdentity::environment).chain([("OTHER".to_owned(), "x".to_owned())]).collect::<Vec<_>>();
            environment = crate::compose_agent_environment(crew_git_identity_fragments(&delivered)).expect("environment").environment;
            let mut launched = crew_git_identity_environment(&delivered);
            launched.sort();
            assert_eq!(environment, launched, "a launch and the staged environment agree");
        }
        git(&["commit", "--allow-empty", "-qm", "identity"], &environment);
        let expected = match &bot {
            Some(bot) => format!("{} <{}>", bot.name, bot.email),
            None => "flotilla-crew <flotilla-crew@flotilla.invalid>".to_owned(),
        };
        assert_eq!(git(&["show", "-s", "--format=%an <%ae>|%cn <%ce>", "HEAD"], &[]).trim(), format!("{expected}|{expected}"));
    }
}
