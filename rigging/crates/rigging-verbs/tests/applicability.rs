//! `when` against the cases of flotilla's `verbs/when.rs`, at flotilla
//! 2d820d5990f2cc1ba6e1f653dfb1d012390ec729.
mod common;

use common::{fields, verb, verb_row};
use rigging_verbs::{Applicability, Fields, applies, for_person};
use serde_json::{Value, json};

fn holds(condition: &str, row: &Fields) -> bool {
    applies(&verb(&[condition]), row) == Applicability::Applies
}

fn cell(value: Value) -> Fields {
    fields(json!({ "n": value }))
}

fn phase(value: &str) -> Fields {
    fields(json!({ "status.phase": value }))
}

#[test]
fn text_compares_as_text_and_a_missing_cell_satisfies_only_not_equal() {
    assert!(holds(".status.phase != Landed", &phase("Running")));
    assert!(!holds(".status.phase != Landed", &phase("Landed")));
    assert!(holds(".status.phase != Landed", &Fields::new()));
    assert!(!holds(".status.phase == Landed", &Fields::new()));
    assert!(!holds(".n < 10", &cell(json!("9"))), "text compares as text");
}

#[test]
fn a_condition_for_a_person_judges_only_a_row_that_has_its_column() {
    let persons = |condition: &str, row: Fields| {
        let mut verb = verb_row("letter.take", "letter", false, &[]);
        verb.insert("person_when".into(), json!([condition]));
        for_person(&serde_json::from_value(Value::Object(verb)).unwrap(), &row)
    };
    assert!(persons(".n == true", cell(json!(true))));
    assert!(!persons(".n == true", cell(json!(false))) && !persons(".n == true", cell(Value::Null)));
    assert!(persons(".n == true", phase("Running")), "a table without the column says nothing");
    assert!(!persons("n is true", cell(json!(true))), "one that does not parse never holds");
}

#[test]
fn numbers_compare_by_value_against_a_number_literal_and_as_text_otherwise() {
    assert!(holds(".n < 10", &cell(json!(9))));
    assert!(holds(".n == 1.50", &cell(json!(1.5))), "numbers compare by value, not text");
    assert!(!holds(".n == nine", &cell(json!(9))));
    assert!(holds(".n != nine", &cell(json!(9))));
    assert!(holds(".n < 9x", &cell(json!(10))), "`10` sorts before `9x` as text");
}

#[test]
fn booleans_compare_by_equality_only() {
    assert!(holds(".n == true", &cell(json!(true))));
    assert!(!holds(".n > false", &cell(json!(true))), "booleans have no order, though `true` sorts after `false` as text");
}

#[test]
fn a_null_cell_or_one_with_no_order_satisfies_only_not_equal() {
    for value in [Value::Null, json!(["a"]), json!({"a": 1})] {
        assert!(holds(".n != a", &cell(value.clone())), "{value}");
        assert!(!holds(".n == a", &cell(value.clone())), "{value}");
    }
}

#[test]
fn a_condition_that_does_not_parse_never_holds() {
    for text in ["status.phase != Landed", ". == x", ".n ~ x", ".n == two words", r#".n == "bare""#] {
        let verb = verb(&[text]);
        assert!(verb.conditions[0].error().is_some(), "{text}");
        assert_eq!(applies(&verb, &Fields::new()), Applicability::NotApplicable { condition: text.into() });
    }
    assert!(holds(r#".n == "two words""#, &cell(json!("two words"))), "a literal that cannot be bare is quoted");
    assert!(holds(r#"."kind:bug" == x"#, &fields(json!({"kind:bug": "x"}))), "so is a column name");
}

#[test]
fn the_first_condition_that_fails_is_named() {
    let verb = verb(&[".status.phase != Landed", ".n > 1", ".n > 2"]);
    let row = fields(json!({"status.phase": "Running", "n": 0}));
    assert_eq!(applies(&verb, &row), Applicability::NotApplicable { condition: ".n > 1".into() });
    let row = fields(json!({"status.phase": "Running", "n": 3}));
    assert_eq!(applies(&verb, &row), Applicability::Applies);
}

#[test]
fn every_operator_compares_numbers_and_text() {
    let ops = [
        ("==", [false, true, false]),
        ("!=", [true, false, true]),
        ("<", [true, false, false]),
        ("<=", [true, true, false]),
        (">", [false, false, true]),
        (">=", [false, true, true]),
    ];
    // Each list is below, equal to and above its literal; `10` is above `2` by
    // value and below it as text.
    let cells = [([json!(1), json!(2), json!(10)], "2"), ([json!("a"), json!("b"), json!("c")], "b")];
    for (op, expected) in ops {
        for (values, literal) in &cells {
            for (value, expected) in values.iter().zip(expected) {
                assert_eq!(holds(&format!(".n {op} {literal}"), &cell(value.clone())), expected, "{value} {op} {literal}");
            }
        }
    }
}
