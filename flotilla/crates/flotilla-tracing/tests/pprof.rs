//! A recording as the file it is sent in.

use flotilla_tracing::pprof::{Call, Image, Profile};
use rigging_alloc::sampling::{Estimate, Recorded, Stack};

fn stack(calls: &[usize], allocated: (u64, u64), held: (u64, u64)) -> Stack {
    let estimate = |(blocks, bytes)| Estimate { blocks, bytes };
    Stack { calls: calls.to_vec(), allocated: estimate(allocated), held: estimate(held) }
}

fn image(start: u64, end: u64, file: &str, build_id: &str) -> Image {
    Image { start, end, file_offset: 0x100, file: file.into(), build_id: build_id.into() }
}

/// Each sample's functions, innermost first, `function:line`, and its values.
fn read(profile: &Profile) -> Vec<(Vec<String>, Vec<i64>)> {
    let line = |line: &flotilla_tracing::pprof::Line| {
        let function = profile.function.iter().find(|function| function.id == line.function_id).expect("function");
        format!("{}:{}", profile.string(function.name), line.line)
    };
    let location = |id: &u64| profile.location.iter().find(|location| location.id == *id).expect("location").line.iter().map(line);
    profile.sample.iter().map(|sample| (sample.location_id.iter().flat_map(location).collect(), sample.value.clone())).collect()
}

/// The file keeps each stack's allocated and held bytes, and names given to its addresses: inlined
/// calls before the one they are in, the allocator's own left out, an unknown address kept.
#[test]
fn a_recording_is_read_back_with_its_calls_named() {
    let recorded = Recorded {
        every: 1024,
        stacks: vec![
            stack(&[0x1010, 0x1020, 0x1030], (4, 4000), (1, 1000)),
            stack(&[0x1010, 0x2020, 0x1030], (2, 200), (0, 0)),
            stack(&[], (1, 50), (0, 0)),
        ],
        not_followed: 3,
    };
    let images = [image(0x1000, 0x2000, "/bin/flotillad", "abc123"), image(0x2000, 0x3000, "/lib/libc.so", "")];
    let mut profile = Profile::of(&recorded, &images, 7, 9);
    assert_eq!(profile.string(profile.mapping[0].build_id), "abc123");
    assert_eq!(profile.totals(), (4250, 1000));

    let mut asked = Vec::new();
    profile.name_calls(|mapping, address| {
        asked.push((mapping.id, address));
        let call = |function: &str, line| Call { function: function.into(), file: "src/lib.rs".into(), line };
        match address {
            0x1010 => vec![call("rigging_alloc::allocated", 1), call("<rigging_alloc::CountingAllocator as GlobalAlloc>::alloc", 2)],
            0x1020 => vec![call("Vec::reserve", 10), call("views::load", 20)],
            0x1030 => vec![call("main", 30)],
            _ => Vec::new(),
        }
    });
    asked.sort_unstable();
    assert_eq!(asked, [(1, 0x1010), (1, 0x1020), (1, 0x1030), (2, 0x2020)], "each address once");

    let profile = Profile::from_file(&profile.to_file().expect("written")).expect("read back");
    let strings = |calls: &[&str]| calls.iter().map(|call| call.to_string()).collect::<Vec<_>>();
    assert_eq!(
        read(&profile),
        [
            (strings(&["Vec::reserve:10", "views::load:20", "main:30"]), vec![4, 4000, 1, 1000]),
            (strings(&["main:30"]), vec![2, 200, 0, 0]),
            (strings(&["(stack not kept):0"]), vec![1, 50, 0, 0]),
        ]
    );
    assert_eq!(profile.sample[1].location_id.len(), 2, "an address nothing names is still in the stack");
    let types = profile.sample_type.iter().map(|sample| profile.string(sample.r#type)).collect::<Vec<_>>();
    assert_eq!(types, ["alloc_objects", "alloc_space", "inuse_objects", "inuse_space"]);
    assert_eq!((profile.time_nanos, profile.duration_nanos, profile.period), (7, 9, 1024));
    assert!(profile.string(profile.comment[0]).starts_with("3 samples"));
}
