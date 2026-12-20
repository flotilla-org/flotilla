//! The pump hands a described table's `FacetOpened` and `ActionInvoked` on
//! to the host, and the table posts a verb run it built from its server's
//! `verbs` and `verbs_params` tables (wheelhouse#974).
#[path = "support/served.rs"]
mod served;

use std::sync::{Arc, Mutex};

use binnacle_core::{Action, Effect, FacetOpening};
use served::{convoys, server, terminals, Host};

#[test]
fn activating_a_row_with_a_facet_hands_on_facet_opened() {
    let fake = server(terminals());
    let mut host = Host::open(&fake, "terminals");
    host.focus_first();
    host.grid.action(Action::Activate);
    host.frame();
    let opened = host.passed.iter().find_map(|e| match e {
        Effect::FacetOpened { presentation, opening, .. } => Some((presentation.clone(), opening.clone())),
        _ => None,
    });
    let (presentation, opening) = opened.expect("the pump hands on FacetOpened");
    assert_eq!(presentation.as_deref(), Some("terminal"));
    let FacetOpening::Endpoint { recipe, fields } = opening else { panic!("an endpoint route") };
    assert_eq!(recipe, "cleat-session");
    assert_eq!(fields.get("session").map(String::as_str), Some("c1"));
}

#[test]
fn choosing_a_verb_hands_on_action_invoked_and_posts_the_run() {
    let fake = server(convoys());
    let mut host = Host::open(&fake, "convoys");
    let row = host.focus_first();
    let entries = host.menu_with("Look");
    let index = entries.iter().position(|e| e == "Look").unwrap();
    host.grid.choose_row_action(index);
    host.frame();
    let invoked = host.passed.iter().find_map(|e| match e {
        Effect::ActionInvoked { action, rows, .. } => Some((action.clone(), rows.clone())),
        _ => None,
    });
    assert_eq!(invoked, Some(("convoy.look".to_owned(), vec![row])), "the pump hands on ActionInvoked");
    // The run reaches the server, and its result comes back.
    let posted = Arc::new(Mutex::new(false));
    host.until("the verb's result", |h| {
        *posted.lock().unwrap() |= fake.requests().iter().any(|r| r.method == "POST" && r.path() == "/verbs/convoy.look");
        h.passed.iter().any(|e| matches!(e, Effect::ActionResult { action, .. } if action == "convoy.look"))
    });
    assert!(*posted.lock().unwrap(), "the run was posted");
}
