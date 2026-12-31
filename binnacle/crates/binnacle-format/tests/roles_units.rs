//! The roles a schema names, the unit an aggregate keeps, and which units
//! convert to which.

use binnacle_format::Role;
use binnacle_format::units::{aggregate_unit, compatible, unit_factor};

#[test]
fn every_role_reads_back_from_its_name_and_an_unknown_one_is_none() {
    for role in Role::ALL {
        assert_eq!(Role::from_name(role.name()), role, "{}", role.name());
    }
    let names: Vec<&str> = Role::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(
        names,
        [
            "none",
            "time",
            "state",
            "since",
            "end",
            "sequence",
            "transition-from",
            "transition-to",
            "color",
            "path"
        ]
    );
    assert_eq!(Role::from_name("weather"), Role::None);
    assert_eq!(Role::from_name("Since"), Role::None);
}

#[test]
fn an_aggregate_keeps_its_fields_unit_by_the_table_and_a_count_has_none() {
    for kept in [
        "sum",
        "average",
        "minimum",
        "maximum",
        "first",
        "last",
        "percentile",
        "median",
    ] {
        assert_eq!(
            aggregate_unit(kept, Some("ms"), false).as_deref(),
            Some("ms"),
            "{kept}"
        );
    }
    assert_eq!(aggregate_unit("count", Some("ms"), false), None);
    assert_eq!(aggregate_unit("distinct", Some("ms"), false), None);
    // A counter's rate is its unit per second; a rate of what is not a
    // counter has none.
    assert_eq!(
        aggregate_unit("rate", Some("By"), true).as_deref(),
        Some("By/s")
    );
    assert_eq!(aggregate_unit("rate", Some("By"), false), None);
    assert_eq!(aggregate_unit("sum", None, false), None);
    assert_eq!(aggregate_unit("sum", Some(""), false), None);
}

#[test]
fn units_of_one_dimension_convert_by_their_sizes_and_others_do_not() {
    assert_eq!(unit_factor("s", "ms"), Some(1000.0));
    assert_eq!(unit_factor("ms", "s"), Some(0.001));
    assert_eq!(unit_factor("h", "min"), Some(60.0));
    assert_eq!(unit_factor("KiBy", "By"), Some(1024.0));
    assert_eq!(unit_factor("GBy", "MBy"), Some(1000.0));
    assert_eq!(unit_factor("%", "1"), Some(0.01));
    assert_eq!(unit_factor("Mbit", "kbit"), Some(1000.0));
    // Rates: the numerator's dimension per time.
    assert_eq!(unit_factor("kBy/s", "By/s"), Some(1000.0));
    assert_eq!(unit_factor("By/min", "By/s"), Some(1.0 / 60.0));
    assert_eq!(
        unit_factor("{requests}/min", "{requests}/s"),
        Some(1.0 / 60.0)
    );
    // Across dimensions, or a rate and its numerator, they do not.
    assert_eq!(unit_factor("ms", "By"), None);
    assert_eq!(unit_factor("By", "bit"), None);
    assert_eq!(unit_factor("By/s", "By"), None);
    assert_eq!(unit_factor("{requests}/s", "{errors}/s"), None);
    // A code unknown to the table matches only itself.
    assert_eq!(unit_factor("{widgets}", "{widgets}"), Some(1.0));
    assert_eq!(unit_factor("{widgets}", "{gadgets}"), None);
}

#[test]
fn no_unit_shares_an_axis_only_with_no_unit() {
    assert!(compatible(None, None));
    assert!(compatible(Some("s"), Some("ms")));
    assert!(!compatible(Some("s"), None));
    assert!(!compatible(None, Some("By")));
    assert!(!compatible(Some("s"), Some("By")));
}

#[test]
fn of_two_thresholds_at_one_value_the_last_declared_holds() {
    use binnacle_format::facts::{FieldFacts, Threshold};
    use binnacle_format::palette::Level;
    let mut facts = FieldFacts::default();
    facts.thresholds = vec![
        Threshold {
            value: 10.0,
            level: Level::Warn,
        },
        Threshold {
            value: 10.0,
            level: Level::Critical,
        },
        Threshold {
            value: 5.0,
            level: Level::Ok,
        },
    ];
    assert_eq!(facts.level_at(4.0), None);
    assert_eq!(facts.level_at(7.0), Some(Level::Ok));
    assert_eq!(facts.level_at(10.0), Some(Level::Critical));
}
