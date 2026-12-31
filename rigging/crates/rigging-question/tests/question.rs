//! What whoever draws a question can ask of it.
use rigging_question::{Choice, Kind, Question};

fn question(kind: Kind, value: &str) -> Question {
    Question { value: value.to_owned(), ..Question::new("name", "Name", kind) }
}

fn choices() -> Vec<Choice> {
    ["body", "line", "pill"].map(|value| Choice { value: value.to_owned(), label: value.to_uppercase(), note: String::new() }).into()
}

#[test]
fn a_choice_is_shown_by_its_label_and_what_no_choice_has_as_it_is() {
    let mut one = Question { choices: choices(), ..question(Kind::One, "line") };
    assert_eq!(one.shown(), "LINE");
    one.value = "wavy".to_owned();
    assert_eq!(one.shown(), "wavy");
    let many = Question { choices: choices(), ..question(Kind::Many, "pill body") };
    assert_eq!(many.shown(), "BODY, PILL");
    assert_eq!(question(Kind::Text, "words").shown(), "words");
}

#[test]
fn an_amount_goes_along_its_range_and_back() {
    let gap = question(Kind::Amount { range: Some((0.0, 1.0)), whole: false }, "0.25");
    assert_eq!(gap.along(), Some(0.25));
    assert_eq!(gap.at(0.123_456).as_deref(), Some("0.123"));
    assert_eq!((gap.at(0.0).as_deref(), gap.at(2.0).as_deref()), (Some("0"), Some("1")));
    let size = question(Kind::Amount { range: Some((6.0, 72.0)), whole: true }, "200");
    assert_eq!((size.along(), size.at(0.1).as_deref()), (Some(1.0), Some("13")));
    assert_eq!(question(Kind::Amount { range: None, whole: false }, "3").along(), None);
    assert_eq!(question(Kind::Amount { range: Some((0.0, 1.0)), whole: false }, "wide").along(), None);
    assert_eq!(question(Kind::Text, "3").at(0.5), None);
}
