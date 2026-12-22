//! A dropped row lands where the insertion line showed, and nothing else
//! in its run moves.
use hegel::generators as gs;
use hegel::TestCase;

use super::*;

fn e(id: usize) -> EntityRef {
    EntityRef::new("p", "item", id.to_string())
}

// Examples from the drop table: beside an anchor, at an index counting the
// row itself (so moving down past yourself lands where the line was), and
// a row new to the run.
#[test]
fn a_row_lands_where_the_line_shows() {
    let run: Vec<_> = (0..4).map(e).collect();
    assert_eq!(place(&run, &e(0), &RowPlace::Beside { anchor: e(2), after: true }), [e(1), e(2), e(0), e(3)]);
    assert_eq!(place(&run, &e(3), &RowPlace::Beside { anchor: e(1), after: false }), [e(0), e(3), e(1), e(2)]);
    assert_eq!(place(&run, &e(0), &RowPlace::At { index: 3 }), [e(1), e(2), e(0), e(3)]);
    assert_eq!(place(&run, &e(9), &RowPlace::At { index: 1 }), [e(0), e(9), e(1), e(2), e(3)]);
    assert_eq!(place(&run, &e(1), &RowPlace::At { index: 99 }), [e(0), e(2), e(3), e(1)]);
    assert_eq!(place(&run, &e(1), &RowPlace::Beside { anchor: e(7), after: false }), [e(0), e(2), e(3), e(1)]);
    assert_eq!(place(&[], &e(1), &RowPlace::At { index: 0 }), [e(1)]);
}

// Over runs of 0–8 distinct rows, a row from the run or new to it, and any
// place (anchors in and out of the run, indices past the end): the result
// holds every sibling and the row exactly once, the others in their old
// order, and the row beside its anchor or at its index.
#[hegel::test(test_cases = 300)]
fn placing_keeps_the_others_in_order(tc: TestCase) {
    let len = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
    let run: Vec<_> = (0..len).map(e).collect();
    let row = e(tc.draw(gs::integers::<usize>().min_value(0).max_value(9)));
    let at = if tc.draw(gs::booleans()) {
        RowPlace::At { index: tc.draw(gs::integers::<usize>().min_value(0).max_value(10)) }
    } else {
        RowPlace::Beside { anchor: e(tc.draw(gs::integers::<usize>().min_value(0).max_value(9))), after: tc.draw(gs::booleans()) }
    };
    let order = place(&run, &row, &at);
    let others: Vec<_> = run.iter().filter(|s| **s != row).cloned().collect();
    assert_eq!(order.iter().filter(|s| **s != row).cloned().collect::<Vec<_>>(), others);
    assert_eq!(order.iter().filter(|s| **s == row).count(), 1);
    let found = order.iter().position(|s| *s == row).unwrap();
    match at {
        RowPlace::At { index } => {
            let own = run.iter().position(|s| *s == row);
            let expected = match own {
                Some(own) if own < index => index - 1,
                _ => index,
            };
            assert_eq!(found, expected.min(others.len()));
        }
        RowPlace::Beside { anchor, after } => match others.iter().position(|s| *s == anchor) {
            Some(a) => assert_eq!(found, a + usize::from(after)),
            None => assert_eq!(found, others.len()),
        },
    }
}
