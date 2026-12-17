//! A change request's readiness, derived from what its `change_request`
//! row observed: its state, checks, mergeability, review decision and
//! whether a review asks something of its head. The vocabulary is the one
//! its chips were coloured by before the Dashboard read flotillad's tables
//! (Flotilla's `change_request_readiness`, which Wheelhouse now derives).
//!
//! Precedence: closed, merged or draft; a conflict; failed checks; a review
//! asking for a response; pending checks; a required review; then ready,
//! which needs every input observed and positive. An input not yet observed
//! names no blocker: with nothing known against it, the request is unknown.

use binnacle_format::Value;

use crate::subjects::compared;

/// The fact a change request's readiness is given as.
pub const KEY_READINESS: &str = "change_request.readiness";

/// The table whose rows observe change requests.
pub(crate) const CHANGE_REQUESTS: &str = "change_request";

/// The readiness of a change request no row has observed.
pub const UNKNOWN: &str = "unknown";

/// A row's observations, as the table gives them (`Open`,
/// `ChangesRequested`), `None` where the forge hasn't reported one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed<'a> {
    pub state: Option<&'a str>,
    pub checks: Option<&'a str>,
    pub mergeable: Option<&'a str>,
    pub review_decision: Option<&'a str>,
    pub actionable_at_head: Option<bool>,
}

/// The readiness of the row whose fields `cell` reads, by their names in
/// the `change_request` table.
pub(crate) fn of_row<'a>(cell: impl Fn(&str) -> Option<&'a Value>) -> &'static str {
    let text = |name: &str| cell(name).and_then(compared);
    let (state, checks, mergeable, review_decision) = (text("state"), text("checks"), text("mergeable"), text("review_decision"));
    // A boolean column, which compares as `true`/`false`; any case reads.
    let actionable_at_head = text("actionable_at_head").and_then(|text| match text.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    });
    readiness(&Observed {
        state: state.as_deref(),
        checks: checks.as_deref(),
        mergeable: mergeable.as_deref(),
        review_decision: review_decision.as_deref(),
        actionable_at_head,
    })
}

/// `value` is the variant `name`, however it is cased or separated.
fn is(value: Option<&str>, name: &str) -> bool {
    value.is_some_and(|value| {
        let mut letters = value.chars().filter(|c| *c != '_' && *c != '-');
        let mut wanted = name.chars();
        loop {
            match (letters.next(), wanted.next()) {
                (None, None) => return true,
                (Some(a), Some(b)) if a.eq_ignore_ascii_case(&b) => {}
                _ => return false,
            }
        }
    })
}

/// The readiness `observed` gives.
pub fn readiness(observed: &Observed<'_>) -> &'static str {
    let Observed { state, checks, mergeable, review_decision, actionable_at_head } = *observed;
    if is(state, "Closed") {
        return "closed";
    }
    if is(state, "Merged") {
        return "merged_not_landed";
    }
    if is(state, "Draft") {
        return "draft";
    }
    if is(mergeable, "Conflicting") {
        return "conflicting";
    }
    if is(checks, "Fail") {
        return "ci_failing";
    }
    if actionable_at_head == Some(true) || is(review_decision, "ChangesRequested") {
        return "awaiting_review_response";
    }
    if is(checks, "Pending") {
        return "checks_pending";
    }
    if is(review_decision, "Required") {
        return "review_required";
    }
    let observed_ready = is(state, "Open")
        && is(checks, "Pass")
        && is(mergeable, "Mergeable")
        && actionable_at_head == Some(false)
        && (is(review_decision, "Approved") || is(review_decision, "None"));
    match observed_ready {
        true => "ready_to_merge",
        false => UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every value the table can give each input, as flotillad names its
    // variants, and none observed.
    const STATES: [Option<&str>; 5] = [None, Some("Open"), Some("Draft"), Some("Merged"), Some("Closed")];
    const CHECKS: [Option<&str>; 4] = [None, Some("Pass"), Some("Fail"), Some("Pending")];
    const MERGEABLE: [Option<&str>; 3] = [None, Some("Mergeable"), Some("Conflicting")];
    const REVIEWS: [Option<&str>; 5] = [None, Some("Approved"), Some("ChangesRequested"), Some("Required"), Some("None")];
    const ACTIONABLE: [Option<bool>; 3] = [None, Some(false), Some(true)];

    fn every() -> impl Iterator<Item = Observed<'static>> {
        STATES.into_iter().flat_map(|state| {
            CHECKS.into_iter().flat_map(move |checks| {
                MERGEABLE.into_iter().flat_map(move |mergeable| {
                    REVIEWS.into_iter().flat_map(move |review_decision| {
                        ACTIONABLE.into_iter().map(move |actionable_at_head| Observed {
                            state,
                            checks,
                            mergeable,
                            review_decision,
                            actionable_at_head,
                        })
                    })
                })
            })
        })
    }

    /// Each combination of the five inputs gives the readiness the chips had
    /// before #800: the first of closed, merged, draft, a conflict, failed
    /// checks, a review asking for a response, pending checks and a required
    /// review that holds; else ready when every input is observed and
    /// positive, and unknown when one isn't observed.
    #[test]
    fn each_combination_gives_its_readiness() {
        let mut seen = std::collections::BTreeSet::new();
        for o in every() {
            let blockers = [
                (o.state == Some("Closed"), "closed"),
                (o.state == Some("Merged"), "merged_not_landed"),
                (o.state == Some("Draft"), "draft"),
                (o.mergeable == Some("Conflicting"), "conflicting"),
                (o.checks == Some("Fail"), "ci_failing"),
                (o.actionable_at_head == Some(true) || o.review_decision == Some("ChangesRequested"), "awaiting_review_response"),
                (o.checks == Some("Pending"), "checks_pending"),
                (o.review_decision == Some("Required"), "review_required"),
            ];
            let ready = o.state == Some("Open")
                && o.checks == Some("Pass")
                && o.mergeable == Some("Mergeable")
                && o.actionable_at_head == Some(false)
                && matches!(o.review_decision, Some("Approved" | "None"));
            let expected = (blockers.iter().find(|(holds, _)| *holds).map(|(_, readiness)| *readiness)).unwrap_or(if ready {
                "ready_to_merge"
            } else {
                UNKNOWN
            });
            assert_eq!(readiness(&o), expected, "{o:?}");
            seen.insert(expected);
        }
        assert_eq!(seen.len(), 10, "every readiness is reached: {seen:?}");
    }

    /// `actionable_at_head` reads from the boolean the table gives, and from
    /// text in any case.
    #[test]
    fn a_review_actionable_at_head_reads_as_the_table_gives_it() {
        let ready = |actionable: Value| {
            let cells = [
                ("state", Value::Text("Open".into())),
                ("checks", Value::Text("Pass".into())),
                ("mergeable", Value::Text("Mergeable".into())),
                ("review_decision", Value::Text("Approved".into())),
                ("actionable_at_head", actionable),
            ];
            of_row(|name| cells.iter().find(|(n, _)| *n == name).map(|(_, v)| v))
        };
        assert_eq!(ready(Value::Bool(true)), "awaiting_review_response");
        assert_eq!(ready(Value::Bool(false)), "ready_to_merge");
        assert_eq!(ready(Value::Text("True".into())), "awaiting_review_response");
        assert_eq!(ready(Value::Text("yes".into())), UNKNOWN, "not a boolean: not observed");
    }

    /// A variant reads the same however it is spelt: `ChangesRequested`, as
    /// the table names it, or `changes_requested`, as Flotilla's facts did.
    #[test]
    fn a_variant_reads_the_same_in_either_spelling() {
        for spelling in ["ChangesRequested", "changes_requested", "CHANGES-REQUESTED"] {
            let o = Observed { state: Some("open"), review_decision: Some(spelling), ..Observed::default() };
            assert_eq!(readiness(&o), "awaiting_review_response", "{spelling}");
        }
        let o = Observed { state: Some("Open"), review_decision: Some("Changes"), ..Observed::default() };
        assert_eq!(readiness(&o), UNKNOWN, "a prefix is not the variant");
    }
}
