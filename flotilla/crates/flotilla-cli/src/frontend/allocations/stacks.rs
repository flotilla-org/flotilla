//! `flotilla allocations show`: a recorded file's stacks, each cut down to our own functions.

use std::{cmp::Reverse, collections::HashMap, fmt::Write as _};

use flotilla_tracing::pprof::Profile;
use serde::Serialize;

use super::{bytes, count};

/// The starts of this tree's crates' names.
const OURS: [&str; 6] = ["flotilla", "rigging", "tender", "cleat", "drydock", "fearnought"];

/// Which of what a recording found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Held,
    Allocated,
}

/// The stacks that are the same once cut down.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Stack {
    pub bytes: u64,
    pub blocks: u64,
    /// Our functions, innermost first; none where the stack has none.
    pub functions: Vec<String>,
}

/// The stacks of `profile` with bytes of `which`, most first.
pub fn stacks(profile: &Profile, which: Which) -> Vec<Stack> {
    let (blocks, bytes) = match which {
        Which::Allocated => (0, 1),
        Which::Held => (2, 3),
    };
    let names: HashMap<u64, &str> = profile.function.iter().map(|function| (function.id, profile.string(function.name))).collect();
    let ours: HashMap<u64, Vec<String>> = profile
        .location
        .iter()
        .map(|location| {
            let named = location.line.iter().filter_map(|line| names.get(&line.function_id));
            (location.id, named.filter(|name| is_ours(name)).map(|name| short(name)).collect())
        })
        .collect();
    let mut sums: HashMap<Vec<String>, (u64, u64)> = HashMap::new();
    for sample in &profile.sample {
        let value = |at: usize| sample.value.get(at).map_or(0, |value| value.max(&0).unsigned_abs());
        if value(bytes) == 0 {
            continue;
        }
        let mut functions: Vec<String> = sample.location_id.iter().filter_map(|id| ours.get(id)).flatten().cloned().collect();
        // A function and its closures are one.
        functions.dedup();
        let sum = sums.entry(functions).or_default();
        *sum = (sum.0 + value(bytes), sum.1 + value(blocks));
    }
    let mut stacks: Vec<Stack> = sums.into_iter().map(|(functions, (bytes, blocks))| Stack { bytes, blocks, functions }).collect();
    stacks.sort_by(|a, b| (Reverse(a.bytes), &a.functions).cmp(&(Reverse(b.bytes), &b.functions)));
    stacks
}

/// The first `top` of `stacks`, and the rest summed: they add up to the last line.
pub fn listing(stacks: &[Stack], which: Which, top: usize) -> String {
    let sum = |stacks: &[Stack]| stacks.iter().fold((0, 0), |sum, stack| (sum.0 + stack.bytes, sum.1 + stack.blocks));
    let total = sum(stacks);
    let line = |(held, blocks): (u64, u64)| {
        format!("{:>8} {:>5.1}%  {} blocks", bytes(held), 100.0 * held as f64 / total.0.max(1) as f64, count(blocks))
    };
    let (shown, rest) = stacks.split_at(top.min(stacks.len()));
    let mut out = String::new();
    for stack in shown {
        let _ = writeln!(out, "{}", line((stack.bytes, stack.blocks)));
        if stack.functions.is_empty() {
            out.push_str("    (none of our functions)\n");
        }
        stack.functions.iter().for_each(|function| {
            let _ = writeln!(out, "    {function}");
        });
        out.push('\n');
    }
    if !rest.is_empty() {
        let _ = writeln!(out, "{}, in {} more stacks", line(sum(rest)), count(rest.len() as u64));
    }
    let what = match which {
        Which::Held => "still held when the recording ended",
        Which::Allocated => "allocated during the recording",
    };
    let _ = writeln!(out, "{}, {what}", line(total));
    out
}

/// Whether `function` is of a crate of this tree, or a method of a type or trait of one.
fn is_ours(function: &str) -> bool {
    let of = |path: &str| {
        let path = path.trim_start_matches(['<', '&']).trim_start_matches("mut ").trim_start_matches("dyn ");
        let name = path.split([':', '<', '>', ' ']).next().unwrap_or_default();
        OURS.iter().any(|ours| name.strip_prefix(ours).is_some_and(|rest| rest.is_empty() || rest == "d" || rest.starts_with('_')))
    };
    of(function) || implemented(function).is_some_and(of)
}

/// The trait of `<type as trait>::function`.
fn implemented(function: &str) -> Option<&str> {
    let mut depth = 0;
    for (at, letter) in function.starts_with('<').then(|| function.char_indices()).into_iter().flatten() {
        match letter {
            '<' => depth += 1,
            // Not the arrow of a function's type.
            '>' if !function[..at].ends_with('-') => depth -= 1,
            ' ' if depth == 1 => {
                if let Some(of) = function[at..].strip_prefix(" as ") {
                    return Some(of);
                }
            }
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    None
}

/// `function` without what its generics are and which closure of it is meant.
fn short(function: &str) -> String {
    let mut out = String::new();
    let mut rest = function;
    while let Some(at) = rest.find("::<") {
        out.push_str(&rest[..at]);
        let given = &rest[at + 2..];
        let mut depth = 0;
        let end = given.char_indices().find_map(|(at, letter)| {
            match letter {
                '<' => depth += 1,
                '>' if !given[..at].ends_with('-') => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(at + 1)
        });
        rest = end.map_or("", |end| &given[end..]);
    }
    out.push_str(rest);
    // `{impl#0}::method` names a method, not a closure.
    let closure = out.match_indices("::{").find(|(at, _)| !out[*at..].starts_with("::{impl")).map(|(at, _)| at);
    if let Some(at) = closure {
        out.truncate(at);
    }
    out
}

#[cfg(test)]
mod tests {
    use flotilla_tracing::pprof::{Call, Mapping, Sample};

    use super::*;

    fn profile(samples: &[(&[&str], [i64; 4])]) -> Profile {
        let mut names: Vec<&str> = samples.iter().flat_map(|(calls, _)| calls.iter().copied()).collect();
        names.sort();
        names.dedup();
        let at = |name: &str| names.iter().position(|named| *named == name).expect("named") as u64 + 1;
        let mut profile = Profile {
            sample: samples
                .iter()
                .map(|(calls, value)| Sample { location_id: calls.iter().map(|call| at(call)).collect(), value: value.to_vec() })
                .collect(),
            mapping: vec![Mapping { id: 1, ..Mapping::default() }],
            location: names
                .iter()
                .map(|name| flotilla_tracing::pprof::Location { id: at(name), mapping_id: 1, address: at(name), line: Vec::new() })
                .collect(),
            ..Profile::default()
        };
        profile.name_calls(|_, address| vec![Call { function: names[address as usize - 1].to_owned(), ..Call::default() }]);
        profile
    }

    // Two stacks that differ only outside our functions, in a type's generics or in a closure are
    // one, and what the list leaves out is in its last lines.
    #[test]
    fn stacks_are_cut_down_and_added_up() {
        let profile = profile(&[
            (&["alloc::vec::Vec<flotilla_a::B>::push", "flotilla_a::load::<u8>", "tokio::run", "flotillad::main"], [9, 900, 1, 100]),
            (&["core::clone", "flotilla_a::load::<fn() -> u16>::{closure#0}", "flotilla_a::load", "flotillad::main"], [1, 50, 2, 50]),
            (&["std::thread::spawn"], [4, 4000, 1, 30]),
            (&["flotilla_a::gone"], [7, 70, 0, 0]),
        ]);
        let stack =
            |bytes, blocks, functions: &[&str]| Stack { bytes, blocks, functions: functions.iter().map(|f| f.to_string()).collect() };
        let ours = ["flotilla_a::load", "flotillad::main"];
        let held = stacks(&profile, Which::Held);
        assert_eq!(held, [stack(150, 3, &ours), stack(30, 1, &[])]);
        let allocated = stacks(&profile, Which::Allocated);
        assert_eq!(allocated, [stack(4000, 4, &[]), stack(950, 10, &ours), stack(70, 7, &["flotilla_a::gone"])]);
        assert_eq!(
            listing(&held, Which::Held, 1),
            "   150 B  83.3%  3 blocks\n    flotilla_a::load\n    flotillad::main\n\n    30 B  16.7%  1 blocks, in 1 more stacks\n   180 B 100.0%  4 blocks, still held when the recording ended\n"
        );
    }

    #[test]
    fn our_functions_are_told_from_what_works_on_our_types() {
        for (function, ours) in [
            ("flotilla_daemon::server::run", true),
            ("flotillad::unix::run", true),
            ("<rigging_alloc::held::Figure>::new", true),
            ("<alloc::vec::Vec<u8> as flotilla_schema::read::Rows>::rows", true),
            ("<&mut flotilla_a::B as core::iter::Iterator>::next", true),
            ("<alloc::vec::Vec<flotilla_a::B> as core::clone::Clone>::clone", false),
            ("core::ptr::drop_in_place::<flotilla_a::B>", false),
            ("<fn(u8) -> flotilla_a::B as core::ops::FnOnce<(u8,)>>::call_once", false),
            ("tenderly::cook", false),
            ("sqlite3Malloc", false),
        ] {
            assert_eq!(is_ours(function), ours, "{function}");
        }
        assert_eq!(short("<flotilla_a::B<u8>>::map::<u8, fn(u8) -> u8>::{closure#1}::{closure#0}"), "<flotilla_a::B<u8>>::map");
        assert_eq!(short("flotilla_a::{impl#3}::get"), "flotilla_a::{impl#3}::get");
        assert_eq!(short("flotilla_a::{impl#3}::get::{closure#0}"), "flotilla_a::{impl#3}::get");
    }
}
