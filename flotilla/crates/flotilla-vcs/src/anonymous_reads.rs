//! Whether a repository can be read without signing in, as its server answered a read that carried
//! no credential (#6172): local facts held in memory, never stored or replicated.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use flotilla_provider_runtime::{command_channel_label, CommandRunner};
use flotilla_resources::canonicalize_repo_url;
use tokio::time::Instant;

/// How long an answer stands before a start asks again.
const ANSWER_AGE: Duration = Duration::from_secs(10 * 60);
/// How long a read that got no answer stands before the next is made, so that the starts after one
/// do not each wait for a server that is down.
const UNANSWERED_AGE: Duration = Duration::from_secs(60);
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// What a repository's server answered a read that carried no credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnonymousRead {
    /// It served the repository: a clone of it needs no sign-in.
    Served,
    /// It asked for a sign-in, or said there is no such repository, which is also how a forge
    /// answers for a private one.
    Refused,
}

/// The answers, by repository URL, shared by the Repository controller, which asks for each
/// repository as it observes it, and admission, whose starts ask again and whose previews only read.
#[derive(Debug, Clone, Default)]
pub struct AnonymousReads(Arc<Mutex<BTreeMap<String, Held>>>);

#[derive(Debug, Clone, Copy)]
struct Held {
    /// The last answer; none while every read failed to get one.
    answer: Option<AnonymousRead>,
    /// When another read may be made.
    again: Instant,
}

impl AnonymousReads {
    /// The last answer for `url`; none when none is known.
    pub fn known(&self, url: &str) -> Option<AnonymousRead> {
        if url.starts_with("file://") {
            return Some(AnonymousRead::Served);
        }
        self.held(&key(url)).and_then(|held| held.answer)
    }

    /// The answer for `url`, read through `runner` unless the last is recent. A read that gets no
    /// answer leaves the last one standing.
    pub async fn ask(&self, runner: &dyn CommandRunner, url: &str) -> Option<AnonymousRead> {
        // Only an HTTP server tells an anonymous reader from one that signs in.
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return self.known(url);
        }
        let key = key(url);
        let held = self.held(&key);
        if let Some(held) = held.filter(|held| Instant::now() < held.again) {
            return held.answer;
        }
        let read = read(runner, url).await;
        let again = Instant::now() + if read.is_some() { ANSWER_AGE } else { UNANSWERED_AGE };
        let answer = read.or(held.and_then(|held| held.answer));
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(key, Held { answer, again });
        answer
    }

    fn held(&self, key: &str) -> Option<Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(key).copied()
    }
}

fn key(url: &str) -> String {
    canonicalize_repo_url(url).unwrap_or_else(|_| url.to_owned())
}

/// Reads the HEAD of the repository at `url` with no credential this host holds: Git runs with no
/// configuration, no helper, no prompt and no home, where a `.netrc` would be.
async fn read(runner: &dyn CommandRunner, url: &str) -> Option<AnonymousRead> {
    let git = ["ls-remote", "--", url, "HEAD"];
    let mut command = Vec::new();
    for name in ["GIT_ASKPASS", "SSH_ASKPASS", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
        command.extend(["-u", name]);
    }
    command.extend(["HOME=/dev/null", "XDG_CONFIG_HOME=/dev/null", "GIT_CONFIG_GLOBAL=/dev/null", "GIT_CONFIG_NOSYSTEM=1"]);
    command.extend(["GIT_TERMINAL_PROMPT=0", "LC_ALL=C", "git"]);
    command.extend(git);
    match runner.run_with_timeout("env", &command, Path::new("/"), &command_channel_label("git", &git), READ_TIMEOUT).await {
        Ok(_) => Some(AnonymousRead::Served),
        Err(error) => {
            let refused = asks_for_a_sign_in(&error);
            if !refused {
                tracing::debug!(%url, %error, "whether a repository needs a sign-in could not be read");
            }
            refused.then_some(AnonymousRead::Refused)
        }
    }
}

/// Whether `error`, Git's of a read that carried no credential, says the server wants one. A 403
/// does not: a proxy and a rate limit answer that too.
fn asks_for_a_sign_in(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    let not_found = error.lines().any(|line| line.contains("repository") && line.contains("not found"));
    not_found || ["could not read username", "could not read password", "authentication failed"].iter().any(|said| error.contains(said))
}

#[cfg(test)]
mod tests {
    use flotilla_replay_testkit::testing::MockRunner;

    use super::*;

    const URL: &str = "https://forge.example/acme/widgets";

    fn answers(answers: impl IntoIterator<Item = Result<&'static str, &'static str>>) -> MockRunner {
        MockRunner::new(answers.into_iter().map(|answer| answer.map(str::to_owned).map_err(str::to_owned)).collect())
    }

    // Behaviour: a repository served to a reader with no credential needs no sign-in, one whose
    // server asks for one or denies it exists does, and any other failure leaves it not known.
    #[tokio::test(start_paused = true)]
    async fn a_read_without_a_credential_tells_whether_a_repository_needs_one() {
        for (answer, expected) in [
            (Ok("abc\tHEAD\n"), Some(AnonymousRead::Served)),
            (Ok(""), Some(AnonymousRead::Served)),
            (Err("fatal: could not read Username for 'https://forge.example': terminal prompts disabled"), Some(AnonymousRead::Refused)),
            (Err("remote: Repository not found."), Some(AnonymousRead::Refused)),
            (Err("fatal: repository 'https://forge.example/acme/widgets/' not found"), Some(AnonymousRead::Refused)),
            (Err("fatal: unable to access 'x': Could not resolve host: forge.example"), None),
            (Err("fatal: unable to access 'x': The requested URL returned error: 403"), None),
            (Err("env: git: No such file or directory"), None),
        ] {
            let reads = AnonymousReads::default();
            assert_eq!(reads.known(URL), None, "nothing is known before a read");
            assert_eq!(reads.ask(&answers([answer]), URL).await, expected, "{answer:?}");
            assert_eq!(reads.known(URL), expected, "{answer:?}");
        }
        assert_eq!(AnonymousReads::default().known("file:///srv/widgets"), Some(AnonymousRead::Served), "a file takes no sign-in");
        assert_eq!(AnonymousReads::default().ask(&answers([]), "git@forge.example:acme/widgets").await, None, "a key is not asked of");
    }

    // Behaviour: a recent answer is not asked for again, a repository that became private is noticed
    // once the answer is old, and a server that is down for a while changes nothing known.
    #[tokio::test(start_paused = true)]
    async fn an_answer_stands_until_it_is_old_and_a_failed_read_does_not_replace_it() {
        let reads = AnonymousReads::default();
        let runner = answers([Ok("abc\tHEAD\n"), Err("Connection refused"), Err("could not read Username")]);
        assert_eq!(reads.ask(&runner, URL).await, Some(AnonymousRead::Served));
        assert_eq!(reads.ask(&runner, &format!("{URL}.git")).await, Some(AnonymousRead::Served), "the same repository");
        assert_eq!(runner.remaining(), 2, "a recent answer is not read again");
        tokio::time::advance(ANSWER_AGE).await;
        assert_eq!(reads.ask(&runner, URL).await, Some(AnonymousRead::Served), "no answer changes nothing");
        assert_eq!(reads.ask(&runner, URL).await, Some(AnonymousRead::Served));
        assert_eq!(runner.remaining(), 1, "a server that is down is not asked at once again");
        tokio::time::advance(UNANSWERED_AGE).await;
        assert_eq!(reads.ask(&runner, URL).await, Some(AnonymousRead::Refused));
    }

    // Behaviour: the read carries nothing this host signs in with.
    #[tokio::test]
    async fn a_read_carries_no_credential_of_this_host() {
        let runner = answers([Ok("")]);
        AnonymousReads::default().ask(&runner, URL).await;
        let calls = runner.calls();
        let [(command, arguments)] = calls.as_slice() else { panic!("one command: {calls:?}") };
        assert_eq!(command, "env");
        for part in ["HOME=/dev/null", "GIT_CONFIG_GLOBAL=/dev/null", "GIT_CONFIG_NOSYSTEM=1", "GIT_TERMINAL_PROMPT=0", "GIT_ASKPASS"] {
            assert!(arguments.iter().any(|argument| argument == part), "{part}: {arguments:?}");
        }
    }
}
