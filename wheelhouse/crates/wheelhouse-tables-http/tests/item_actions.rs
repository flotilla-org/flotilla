//! A described row's Item Actions: Open first, then its kind's opening
//! actions and its server's verbs for its subject kind, each with a role
//! (wheelhouse#974).
#[path = "support/served.rs"]
mod served;

use served::{convoys, server, Host};
use wheelhouse_core::item_actions::{Opening, Role};
use wheelhouse_tables::ItemAction;

#[test]
fn a_rows_item_actions_are_open_then_its_kinds_verbs() {
    let fake = server(convoys());
    let mut host = Host::open(&fake, "convoys");
    let row = host.focus_first();
    host.menu_with("Look");
    let actions = host.table.item_actions(row).expect("a subject row has Item Actions");
    assert_eq!(actions.primary().action, ItemAction::Open(Opening::Best));
    let secondary: Vec<_> = actions.secondary().map(|a| (a.action.clone(), a.label.to_string())).collect();
    assert_eq!(
        secondary,
        [
            (ItemAction::Open(Opening::OwnWorkspace), "Open as its own workspace".to_owned()),
            (ItemAction::Open(Opening::InSplit), "Open in split".to_owned()),
            (ItemAction::Verb("convoy.look".to_owned()), "Look".to_owned()),
        ]
    );
    // The verb the server marks default is the row's inline button.
    let inline: Vec<_> = actions.inline().map(|a| a.action.clone()).collect();
    assert_eq!(inline, [ItemAction::Verb("convoy.land".to_owned())]);
    assert!(actions.iter().all(|a| a.role != Role::Primary || a.action == ItemAction::Open(Opening::Best)));
}
