use flotilla_protocol::CommandAction;

use crate::{HostResolution, RepoContext, Resolved};

pub fn assert_needs_context(resolved: Resolved, expected_action: CommandAction, expected_repo: RepoContext, expected_host: HostResolution) {
    let Resolved::NeedsContext { command, repo, host } = resolved else {
        panic!("expected a command that needs context");
    };
    assert_eq!(command.action, expected_action);
    assert_eq!(repo, expected_repo);
    assert_eq!(host, expected_host);
}

pub fn assert_ready(resolved: Resolved, expected_action: CommandAction) {
    let Resolved::Ready(command) = resolved else {
        panic!("expected a ready command");
    };
    assert_eq!(command.action, expected_action);
}
