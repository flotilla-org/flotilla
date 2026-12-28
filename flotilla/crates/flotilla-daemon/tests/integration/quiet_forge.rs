//! What a fleet asks of GitHub while nothing is open on it. GitHub is a stand-in at the `gh`
//! process boundary; the provider and everything above it are the daemon's own.
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_protocol::{QueryId, QueryScope, Rows};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{IssueSourceBindingSpec, Project, ProjectSpec};
use serde_json::json;

const REPOSITORIES: [&str; 3] = ["acme/app", "acme/site", "acme/tools"];
const MINUTES: u32 = 10;

/// GitHub as one host's `gh` reaches it, with every API call that host made.
#[derive(Default)]
struct GitHub {
    calls: Mutex<Vec<String>>,
}

impl GitHub {
    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().expect("calls"))
    }
}

#[async_trait]
impl CommandRunner for GitHub {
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
            return ProcessCommandRunner.run_output(cmd, args, cwd, label).await;
        }
        let answer = |stdout: String| Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) });
        if args[0] != "api" {
            return answer("gh version 2.49.0".into());
        }
        let line = args.join(" ");
        self.calls.lock().expect("calls").push(line.clone());
        if args.contains(&"If-None-Match: held") {
            return answer("HTTP/2.0 304 Not Modified\r\nETag: held\r\n\r\n".into());
        }
        let body = if line.contains("graphql") {
            json!({"data": {"rateLimit": {"cost": 1}, "repository": {"issue1": {
                "number": 1, "title": "An issue", "state": "OPEN", "url": "https://github.com/acme/app/issues/1",
                "updatedAt": "2026-12-01T00:00:00Z", "closedAt": null, "parent": null, "issueType": null,
                "labels": {"nodes": [{"name": "ready"}], "pageInfo": {"hasNextPage": false}},
                "blockedBy": {"totalCount": 0, "nodes": []},
                "closedByPullRequestsReferences": {"nodes": [], "pageInfo": {"hasNextPage": false}},
            }}}})
        } else if line.contains("/issues?") {
            json!([{"number": 1, "title": "An issue", "state": "open", "updated_at": "2026-12-01T00:00:00Z", "labels": [{"name": "ready"}]}])
        } else {
            json!([])
        };
        answer(format!("HTTP/2.0 200 OK\r\nETag: held\r\n\r\n{body}"))
    }

    async fn exists(&self, cmd: &str, _: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// GitHub is reached through `gh` alone.
struct NoHttp;

#[async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        panic!("an unexpected request: {}", request.url())
    }
}

async fn host(name: &str) -> (TestDaemon, Arc<GitHub>) {
    let github = Arc::new(GitHub::default());
    let forges = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::clone(&github) as Arc<dyn CommandRunner> };
    (TestDaemon::builder().settings(&format!("host_name = \"{name}\"\n")).forges(forges).start().await, github)
}

// #5701: three hosts that follow one project with three GitHub issue sources ask GitHub nothing
// while no client reads its issues; a client that opens the issue list has them read.
#[tokio::test(start_paused = true)]
async fn a_fleet_nothing_is_open_on_asks_github_nothing() {
    let (feta, udder, kiwi) = (host("feta").await, host("udder").await, host("kiwi").await);
    let _links =
        (TestDaemon::link(&feta.0, &udder.0).await, TestDaemon::link(&feta.0, &kiwi.0).await, TestDaemon::link(&udder.0, &kiwi.0).await);
    let sources = REPOSITORIES.map(|scope| {
        let source = flotilla_protocol::IssueSource { service: "https://github.com".into(), scope: scope.into() };
        IssueSourceBindingSpec::builder().source(source).alias(scope.replace('/', "-")).build()
    });
    let spec = ProjectSpec::builder().display_name("Acme".into()).issue_source_bindings(sources.to_vec()).build();
    feta.0.apply::<Project>("acme", spec).await;
    for (daemon, _) in [&udder, &kiwi] {
        daemon.wait("feta's project", |project: &flotilla_resources::ResourceObject<Project>| project.metadata.name == "acme").await;
    }
    tokio::time::sleep(Duration::from_secs(300)).await;
    let mut asked = Vec::new();
    for (daemon, github) in [&feta, &udder, &kiwi] {
        github.take_calls();
        asked.push((daemon.host_name().to_string(), github));
    }
    tokio::time::sleep(Duration::from_secs(60) * MINUTES).await;
    let asked = asked.into_iter().map(|(host, github)| (host, github.take_calls())).collect::<Vec<_>>();
    for (host, calls) in &asked {
        println!("{host}: {} calls in {MINUTES} minutes", calls.len());
    }
    assert!(asked.iter().all(|(_, calls)| calls.is_empty()), "{asked:#?}");

    let issues = QueryId::Issues { scope: QueryScope::new("flotilla", "acme"), search: None, label: None };
    let listed = feta.0.wait_query(issues, |set| matches!(&set.rows, Rows::Issues { rows, .. } if rows.len() == REPOSITORIES.len())).await;
    assert_eq!(listed.rows.len(), REPOSITORIES.len());
    assert!(!feta.1.take_calls().is_empty(), "the list is read from GitHub");
}
