use super::*;

fn query<'a>(name: &'a str, want: Want) -> Query<'a> {
    Query { name, want, kind: "text", look: "", levels: [Some(""); LEVELS.len()], own: false, declared: None }
}

fn at<'a>(mut query: Query<'a>, level: Level, text: &'a str) -> Query<'a> {
    query.levels[level as usize] = Some(text);
    query
}

fn read(query: Query) -> Value<'static> {
    match Settings::default().read(&query).unwrap().value {
        Value::Switch(on) => Value::Switch(on),
        Value::Count(n) => Value::Count(n),
        Value::Amount(x) => Value::Amount(x),
        Value::Text(text) => Value::Text(text.to_owned().leak()),
    }
}

#[test]
fn the_most_specific_level_with_a_value_wins() {
    let mut q = query("font_size", Want::Count);
    assert_eq!(read(q), Value::Count(11));
    for (n, level) in LEVELS.into_iter().enumerate().rev() {
        let text = ["20", "21", "22", "23", "24", "25"][n];
        q = at(q, level, text);
        assert_eq!(read(q), Value::Count(20 + n as u64), "{level:?}");
    }
}

#[test]
fn a_default_is_the_first_taking_part_levels_that_has_one() {
    let mut q = query("theme", Want::Text);
    assert_eq!(read(q), Value::Text("Default (Dark)"));
    q.levels[Level::User as usize] = None;
    assert_eq!(read(q), Value::Text("None"));
}

#[test]
fn the_look_is_the_default_of_what_it_shapes() {
    let mut q = query("panel_gap", Want::Amount);
    assert_eq!(read(q), Value::Amount(0.75));
    q.look = "Cards";
    assert_eq!(read(q), Value::Amount(0.75));
    q.look = "classic";
    assert_eq!(read(q), Value::Amount(0.0));
    q.look = "cards";
    assert_eq!(read(at(q, Level::User, "0.2")), Value::Amount(0.2));
    assert_eq!(read(query("tab_gap", Want::Amount)), Value::Amount(0.4));
}

#[test]
fn an_unreadable_value_gives_the_default_and_is_reported_once() {
    let mut settings = Settings::default();
    let bad = at(query("panel_gap", Want::Amount), Level::User, "0.1+0.1");
    let first = settings.read(&bad).unwrap();
    assert_eq!(first.value, Value::Amount(0.75));
    assert_eq!(first.message, Some("The user setting Panel Gap is \"0.1+0.1\", but it needs a number. Using its default, 0.75."));
    assert_eq!(settings.read(&bad).unwrap(), Reading { value: Value::Amount(0.75), level: None, message: None });
    let other = at(query("panel_gap", Want::Amount), Level::User, "wide");
    assert!(settings.read(&other).unwrap().message.is_some());
}

#[test]
fn an_editor_shows_a_levels_own_value_but_what_a_view_inherits() {
    let mut line_wrapping = at(query("line_wrapping", Want::Switch), Level::User, "0");
    line_wrapping.own = true;
    assert_eq!(read(line_wrapping), Value::Switch(true));
    let mut font_size = at(query("font_size", Want::Count), Level::Window, "14");
    font_size.own = true;
    assert_eq!(read(font_size), Value::Count(14));
}

#[test]
fn a_views_own_state_reads_without_a_report() {
    let mut settings = Settings::default();
    let reading = settings.read(&at(query("cursor_line", Want::Count), Level::View, "?")).unwrap();
    assert_eq!((reading.value, reading.message), (Value::Count(0), None));
}

#[test]
fn an_amount_declared_in_code_takes_its_default_from_there() {
    let mut q = query("coverflow_fov", Want::Amount);
    q.declared = Some(0.25);
    assert_eq!(read(q), Value::Amount(0.25));
    assert_eq!(read(at(q, Level::User, "0.5")), Value::Amount(0.5));
    assert_eq!(read(at(q, Level::User, "?")), Value::Amount(0.25));
}

#[test]
fn a_setting_is_only_read_as_its_own_type() {
    assert_eq!(Settings::default().read(&query("animations", Want::Amount)), Err(WrongType));
    assert_eq!(read(at(query("font_size", Want::Amount), Level::Window, "12.5")), Value::Amount(12.5));
    assert_eq!(read(at(query("animations", Want::Text), Level::User, "1")), Value::Text("1"));
}

#[test]
fn numbers_read_as_they_are_saved() {
    for (text, switch, count, amount) in [
        ("1", Some(true), Some(1), Some(1.0)),
        ("0", Some(false), Some(0), Some(0.0)),
        ("true", Some(true), None, None),
        ("false", Some(false), None, None),
        (" 12 ", Some(true), Some(12), Some(12.0)),
        ("0x1f1f1fff", Some(true), Some(0x1f1f1fff), Some(0x1f1f1fff as f32)),
        ("0XFF", Some(true), Some(255), Some(255.0)),
        ("0b101", Some(true), Some(5), Some(5.0)),
        ("010", Some(true), Some(8), Some(8.0)),
        ("18446744073709551615", Some(true), Some(u64::MAX), Some(u64::MAX as f32)),
        ("0.750000", Some(true), Some(0), Some(0.75)),
        ("0.0", Some(false), Some(0), Some(0.0)),
        ("3.f", Some(true), Some(3), Some(3.0)),
        (".5f", Some(true), Some(0), Some(0.5)),
        ("+2.5", Some(true), Some(2), Some(2.5)),
        ("-0.5", Some(true), None, Some(-0.5)),
        ("-3", Some(true), None, Some(-3.0)),
        ("1e2", Some(true), Some(100), Some(100.0)),
        ("", None, None, None),
        ("-", None, None, None),
        ("--1", None, None, None),
        ("0x", None, None, None),
        ("1+1", None, None, None),
        ("inf", None, None, None),
        ("nan", None, None, None),
        ("1e999", None, None, None),
        ("$.animations", None, None, None),
        ("é1", None, None, None),
    ] {
        assert_eq!((read_switch(text), read_count(text), read_amount(text)), (switch, count, amount), "{text:?}");
    }
}

/// What the table must hold for the levels to fall back between scopes, and
/// for its text to survive as a schema's.
#[test]
fn the_table_is_consistent() {
    let mut kinds: FastHashMap<&str, Kind> = FastHashMap::default();
    for scope in SCOPES {
        assert!(
            scope.inherits.is_none_or(|name| name == "code_defaults" || SCOPES.iter().any(|scope| scope.name == name)),
            "{}",
            scope.name
        );
        for setting in scope.settings {
            let known = kinds.entry(setting.name).or_insert(setting.kind);
            assert_eq!(std::mem::discriminant(known), std::mem::discriminant(&setting.kind), "{}", setting.name);
            assert!(!setting.label.contains(['"', '\\']) && !setting.description.contains(['"', '\\']), "{}", setting.name);
            if let Some((switch, _)) = setting.shown_when {
                assert!(matches!(find(scope.name, switch).unwrap().kind, Kind::Switch { .. }), "{}", setting.name);
            }
        }
    }
    for (_, name, text) in table::LOOKS {
        let want = match find("user", name).unwrap().kind {
            Kind::Switch { .. } => Want::Switch,
            Kind::Amount { .. } => Want::Amount,
            _ => Want::Text,
        };
        assert!(parse(want, text).is_some(), "{name}");
    }
}

#[test]
fn a_setting_is_a_path_in_the_scopes_that_have_it_as_one() {
    assert!(is_path("terminal", "cwd") && is_path("terminal_fixture", "cwd") && is_path("recent_project", "path"));
    for (scope, name) in [("terminal", "command"), ("text", "cwd"), ("nothing", "path"), ("", "")] {
        assert!(!is_path(scope, name), "{scope} {name}");
    }
}
