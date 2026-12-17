mod common;

use common::{fields, verb};
use rigging_verbs::confirm_text;
use serde_json::json;

#[test]
fn confirm_fills_columns_from_the_row() {
    let mut verb = verb(&[]);
    verb.confirm = Some("Abandon {name} ({status.phase}, {vessels} vessels, {missing}{gone})? {unclosed".into());
    let row = fields(json!({"name": "fix-3774", "status.phase": "Running", "vessels": 2, "gone": null}));
    assert_eq!(confirm_text(&verb, &row).unwrap(), "Abandon fix-3774 (Running, 2 vessels, )? {unclosed");
    verb.confirm = None;
    assert_eq!(confirm_text(&verb, &row), None);
}
