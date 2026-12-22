//! Completing `convoy start` values from the daemon the CLI reaches: what a preview of the line so
//! far offers, a clashing value with its reason; with no daemon, the flags alone.
#![cfg(unix)]

use clap::Parser;
use flotilla_cli::{cli::args::Cli, frontend::complete::complete_line};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::FLEET_PROJECT;

fn described(items: &[flotilla_commands::complete::CompletionItem], value: &str) -> Option<String> {
    items.iter().find(|item| item.value == value).unwrap_or_else(|| panic!("{value} is offered: {items:?}")).description.clone()
}

// Behaviour: after `--agent claude-code --workflow `, completion lists the project's workflows
// with their help, and still offers one with no coding agent, described by why it clashes;
// `--project` completes from the projects.
#[tokio::test(start_paused = true)]
async fn workflows_complete_with_their_help_and_clashes() {
    let daemon = TestDaemon::builder().start().await;
    let sockets = tempfile::Builder::new().prefix("fc-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("d.sock");
    let _served = daemon.serve_socket(&socket);
    let cli = Cli::try_parse_from(["flotilla", "--socket", &socket.display().to_string()]).expect("the CLI's arguments");

    let line = format!("flotilla convoy start --project {FLEET_PROJECT} --agent claude-code --workflow ");
    let items = complete_line(&cli, &line, line.len()).await;
    assert_eq!(described(&items, "task").as_deref(), Some("Do a job, report back: One agent, no pull request"));
    assert_eq!(described(&items, "scratch").as_deref(), Some("this workflow has no agent of capability `code`"));

    let line = "flotilla convoy preview --project ";
    let items = complete_line(&cli, line, line.len()).await;
    assert_eq!(described(&items, FLEET_PROJECT).as_deref(), Some("Fleet"));
}

// Behaviour: with no daemon to ask, completing a value falls back to the flags, quietly.
#[tokio::test]
async fn with_no_daemon_a_value_completes_to_the_flags() {
    let sockets = tempfile::Builder::new().prefix("fc-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("none.sock");
    let cli = Cli::try_parse_from(["flotilla", "--socket", &socket.display().to_string()]).expect("the CLI's arguments");

    let line = "flotilla convoy start --project fleet --workflow ";
    let items = complete_line(&cli, line, line.len()).await;
    assert!(items.iter().any(|item| item.value == "--agent"), "{items:?}");
}
