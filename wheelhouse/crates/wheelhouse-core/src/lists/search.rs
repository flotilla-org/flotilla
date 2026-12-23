//! What a query matches: every one of its words somewhere in the text, in
//! any order, whatever their case, and no two words in the same place.
use std::ops::Range;

use smallvec::SmallVec;

/// Longer than any query a person types, which so allocates nothing.
type Places = SmallVec<[Range<usize>; 8]>;

/// Where each word of `query` is in `text`, in the query's order: the first
/// place no earlier word took. A word that isn't there is left out.
pub fn find(query: &str, text: &str) -> Places {
    let mut places = Places::new();
    for word in words(query) {
        if let Some(place) = place(&places, text, word) {
            places.push(place);
        }
    }
    places
}

pub fn matches(query: &str, text: &str) -> bool {
    let mut places = Places::new();
    words(query).all(|word| place(&places, text, word).map(|place| places.push(place)).is_some())
}

fn words(query: &str) -> impl Iterator<Item = &[u8]> {
    query.split(' ').filter(|word| !word.is_empty()).map(str::as_bytes)
}

fn place(taken: &[Range<usize>], text: &str, word: &[u8]) -> Option<Range<usize>> {
    let mut from = 0;
    loop {
        let rest = text.as_bytes().get(from..)?;
        let at = from + rest.windows(word.len()).position(|window| window.iter().zip(word).all(|(a, b)| fold(*a) == fold(*b)))?;
        match taken.iter().find(|taken| taken.contains(&at)) {
            Some(taken) => from = taken.end,
            None => return Some(at..at + word.len()),
        }
    }
}

fn fold(byte: u8) -> u8 {
    if byte == b'\\' {
        b'/'
    } else {
        byte.to_ascii_lowercase()
    }
}
