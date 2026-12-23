//! `gh` run with a named credential's token instead of this host's login.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_provider_runtime::{ChannelLabel, CommandAttempt, CommandOutput, CommandRunner};

use crate::{
    forge_budget::{gh_method, BudgetAttempt, ForgeBudgets},
    github::{parse_gh_api_response, response_header},
};

/// Where a credential's read tokens come from. An error names the credential and never holds a token.
#[async_trait]
pub trait ReadTokens: Send + Sync {
    /// The token to read with now.
    async fn token(&self) -> Result<String, String>;
    /// GitHub no longer accepts `token`.
    async fn rejected(&self, token: &str);
}

/// How a credential is named where the host login is `host gh login`: in budget rows, rate-limit
/// errors and read failures.
pub fn credential_identity(credential: &str) -> Arc<str> {
    format!("credential `{credential}`").into()
}

/// Runs `gh` reads as one credential, and nothing else: a write, another command or a read with no
/// token to make it is refused, never made with the host's login.
pub struct CredentialRunner {
    inner: Arc<dyn CommandRunner>,
    budgets: ForgeBudgets,
    identity: Arc<str>,
    tokens: Arc<dyn ReadTokens>,
}

impl CredentialRunner {
    /// `inner` runs commands without accounting for them.
    pub fn new(inner: Arc<dyn CommandRunner>, budgets: ForgeBudgets, credential: &str, tokens: Arc<dyn ReadTokens>) -> Self {
        Self { inner, budgets, identity: credential_identity(credential), tokens }
    }

    /// What a failed read adds to gh's own report: whose read it was, and the permission GitHub
    /// says the endpoint needs where that is why it refused.
    fn failure(&self, output: &CommandOutput) -> String {
        let missing = (parse_gh_api_response(&output.stdout).status == 403)
            .then(|| response_header(&output.stdout, "x-accepted-github-permissions"))
            .flatten()
            .filter(|_| output.stdout.contains("Resource not accessible by integration"))
            .map(|permissions| format!("; GitHub requires `{permissions}`"))
            .unwrap_or_default();
        format!("{} (read with {}{missing})", output.stderr.trim_end(), self.identity).trim_start().to_owned()
    }
}

/// Whether a `gh` invocation only reads. GraphQL is read-only when it is a query.
fn reads(args: &[&str]) -> bool {
    match args {
        ["api", rest @ ..] if rest.contains(&"graphql") => rest.iter().any(|arg| arg.starts_with("query=query")),
        ["api", ..] => gh_method(args) == "GET",
        ["pr" | "issue", "view", ..] | ["auth", "status", ..] => true,
        _ => false,
    }
}

#[async_trait]
impl CommandRunner for CredentialRunner {
    fn scratch_namespace(&self) -> &str {
        self.inner.scratch_namespace()
    }

    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd != "gh" {
            return Err(format!("{} runs only gh, not {cmd}", self.identity));
        }
        if !reads(args) {
            let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
            return Err(format!(
                "`gh {command}` not run: this project's GitHub is reached with {}, whose tokens here only read, and never with this host's gh login",
                self.identity
            ));
        }
        let token = self.tokens.token().await?;
        let attempt = Box::new(BudgetAttempt::new(&self.budgets, &self.identity, cmd, args));
        let result = self.inner.run_output_with_env(cmd, args, cwd, label, &[("GH_TOKEN", &token)]).await;
        match &result {
            Ok(output) => attempt.finish(&output.stdout, output.success()),
            Err(error) => attempt.finish(error, false),
        }
        let mut output = result.map_err(|error| format!("{error} (read with {})", self.identity))?;
        if !output.success() {
            if parse_gh_api_response(&output.stdout).status == 401 || output.stderr.contains("HTTP 401") {
                self.tokens.rejected(&token).await;
            }
            output.stderr = self.failure(&output);
        }
        Ok(output)
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.inner.exists(cmd, args).await
    }

    async fn same_filesystem(&self, source: &Path, destination: &Path) -> Result<bool, String> {
        self.inner.same_filesystem(source, destination).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// The `gh` process: records what it was started with, and answers the same each time.
    struct Gh {
        started: Mutex<Vec<String>>,
        answer: CommandOutput,
    }

    #[async_trait]
    impl CommandRunner for Gh {
        async fn run(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
            panic!("run without the credential's token: {cmd} {args:?}")
        }
        async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            panic!("run without the credential's token: {cmd} {args:?}")
        }
        async fn run_output_with_env(
            &self,
            cmd: &str,
            args: &[&str],
            _: &Path,
            _: &ChannelLabel,
            env: &[(&str, &str)],
        ) -> Result<CommandOutput, String> {
            assert_eq!(env, [("GH_TOKEN", "ghs_secret")]);
            self.started.lock().expect("started").push(format!("{cmd} {}", args.join(" ")));
            let CommandOutput { stdout, stderr, exit_code } = &self.answer;
            Ok(CommandOutput { stdout: stdout.clone(), stderr: stderr.clone(), exit_code: *exit_code })
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            true
        }
    }

    #[derive(Default)]
    struct Tokens(Mutex<Vec<String>>);

    #[async_trait]
    impl ReadTokens for Tokens {
        async fn token(&self) -> Result<String, String> {
            Ok("ghs_secret".into())
        }
        async fn rejected(&self, token: &str) {
            self.0.lock().expect("rejected").push(token.to_owned());
        }
    }

    fn runner(stdout: &str, stderr: &str, exit_code: i32) -> (CredentialRunner, Arc<Gh>, Arc<Tokens>) {
        let answer = CommandOutput { stdout: stdout.into(), stderr: stderr.into(), exit_code: Some(exit_code) };
        let gh = Arc::new(Gh { started: Mutex::default(), answer });
        let tokens = Arc::new(Tokens::default());
        (CredentialRunner::new(gh.clone(), ForgeBudgets::default(), "app", tokens.clone()), gh, tokens)
    }

    // Behaviour: only reads run; anything that could write, or is not gh, is refused in the
    // credential's name before a process starts.
    #[tokio::test]
    async fn a_credential_only_reads() {
        let (runner, gh, _) = runner("", "", 0);
        let run = async |cmd: &str, args: &[&str]| runner.run(cmd, args, Path::new("/"), &ChannelLabel::Default).await;
        let writes: [&[&str]; 8] = [
            &["pr", "close", "7"],
            &["pr", "merge", "7", "--squash"],
            &["pr", "edit", "7", "--body", "x"],
            &["issue", "comment", "7"],
            &["api", "-X", "DELETE", "repos/acme/app"],
            &["api", "-XPATCH", "repos/acme/app"],
            &["api", "repos/acme/app/issues", "-f", "title=x"],
            &["api", "graphql", "-f", "query=mutation { closeIssue }"],
        ];
        for args in writes {
            let error = run("gh", args).await.expect_err("a write");
            assert!(error.contains("credential `app`"), "{error}");
        }
        run("git", &["fetch"]).await.expect_err("not gh");
        assert!(gh.started.lock().expect("started").is_empty());
        let reads: [&[&str]; 3] =
            [&["api", "--include", "repos/acme/app/pulls"], &["api", "graphql", "-f", "query=query { viewer }"], &["pr", "view", "7"]];
        for args in reads {
            run("gh", args).await.expect("a read");
        }
        assert_eq!(gh.started.lock().expect("started").len(), 3);
    }

    // Behaviour: a refused read names the credential and, where GitHub says so, the permission it
    // lacks; only GitHub's rejection of the token itself gives the token up.
    #[tokio::test]
    async fn a_refused_read_names_its_credential_and_the_missing_permission() {
        let denied = "HTTP/2.0 403 Forbidden\r\nX-Accepted-GitHub-Permissions: checks=read\r\n\r\n{\"message\":\"Resource not accessible by integration\"}";
        let expired = "HTTP/2.0 401 Unauthorized\r\n\r\n{\"message\":\"Bad credentials\"}";
        for (answer, says, rejected) in [(denied, "checks=read", 0), (expired, "credential `app`", 1)] {
            let (runner, _, tokens) = runner(answer, "gh: failed", 1);
            let args = ["api", "--include", "repos/acme/app/commits/a/check-runs"];
            let error = runner.run("gh", &args, Path::new("/"), &ChannelLabel::Default).await.expect_err("refused");
            assert!(error.contains("credential `app`") && error.contains(says) && !error.contains("ghs_secret"), "{error}");
            assert_eq!(tokens.0.lock().expect("rejected").len(), rejected);
        }
    }
}
