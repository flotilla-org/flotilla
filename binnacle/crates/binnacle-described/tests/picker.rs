//! A Subject Picker's source: the rows of the pick's `view`, else of its
//! kind's root table, in the invoking source's namespace (not its
//! clauses), narrowed by the pick's `where_` as a scope clause with
//! `row.subject` bound to the pick's subject; none without a table, or
//! when the clause needs a subject the pick doesn't have.

use binnacle_core::{PickSubject, ROW_SUBJECT};
use binnacle_described::{DescribedSource, ListedKind, Listing, Scope};
use hegel::TestCase;
use hegel::generators as gs;

const KINDS: [&str; 2] = ["vessel", "host"];

/// Clauses, and whether each names `row.subject`.
const CLAUSES: [(&str, bool); 4] = [
    ("convoy == row.subject", true),
    ("state == \"open\"", false),
    ("row.subjects == \"x\"", false),
    ("convoy == row.subject || convoy == \"\"", true),
];

/// How a kind is listed, capitalised as a server lists it: not at all,
/// without a root, or with root `{kind}s`.
#[hegel::composite]
fn listing(tc: &TestCase) -> Listing {
    let kinds = KINDS
        .iter()
        .filter_map(|&kind| match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => None,
            listed => Some(ListedKind {
                kind: kind[..1].to_uppercase() + &kind[1..],
                root: (listed == 2).then(|| format!("{kind}s")),
                tables: vec![format!("{kind}s")],
                ..ListedKind::default()
            }),
        })
        .collect();
    Listing {
        kinds,
        ..Listing::default()
    }
}

#[hegel::test(test_cases = 300)]
fn a_picker_reads_the_view_else_the_root_within_the_namespace_and_the_bound_clause(tc: TestCase) {
    let listing = tc.draw(listing());
    let clause = tc.draw(gs::optional(gs::sampled_from(CLAUSES.to_vec())));
    let pick = PickSubject {
        action: "convoy.assign".into(),
        param: "vessel".into(),
        kind: tc.draw(gs::sampled_from(KINDS.to_vec())).into(),
        view: tc.draw(gs::optional(gs::sampled_from(vec!["quays".to_string()]))),
        where_: clause.map(|(c, _)| c.into()),
        subject: tc.draw(gs::optional(gs::sampled_from(vec![
            "convoy:c1".to_string(),
        ]))),
    };
    let invoking = DescribedSource::new("convoys", Scope::new("ns").with_where("x == 1"));

    let root = (listing
        .kinds
        .iter()
        .find(|k| k.kind.eq_ignore_ascii_case(&pick.kind)))
    .and_then(|k| k.root.clone());
    let needs = clause.is_some_and(|(_, needs)| needs);
    let expected = match (pick.view.clone().or(root), needs, &pick.subject) {
        (None, _, _) | (_, true, None) => None,
        (Some(table), _, subject) => {
            let mut scope = Scope::new("ns");
            if let Some((c, _)) = clause {
                scope = scope.with_where(c);
            }
            if let (true, Some(subject)) = (needs, subject) {
                scope = scope.with_binding(ROW_SUBJECT, subject);
            }
            Some((table, scope))
        }
    };
    let picker = invoking.picker(&pick, &listing);
    let got = picker.map(|p| (p.table().to_owned(), p.scope().clone()));
    assert_eq!(got, expected, "{pick:?} over {listing:?}");
}
