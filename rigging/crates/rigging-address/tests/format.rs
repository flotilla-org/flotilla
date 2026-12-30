//! The shared format, tested with kinds this crate has never heard of: it depends on no project.

use std::collections::{BTreeSet, HashSet};

use hegel::{TestCase, generators as gs};
use rigging_address::{Address, Error, Grammar, Kind, Qualifier, below, kind_of, parts};

const SURFACE: Kind = Kind::new("surface");
const PERSON: Kind = Kind::new("person");
const SESSION: Kind = Kind::new("session");

/// Characters a value may hold: unreserved, every byte the format itself uses, quotes, controls
/// and multi-byte UTF-8.
const VALUE_ALPHABET: &str = "aZ09-._~/:@%?#\" '\\\t\n,()$éß中🚀";

fn value(tc: &TestCase) -> String {
    tc.draw(gs::text().alphabet(VALUE_ALPHABET).min_size(1).max_size(8))
}

fn token(tc: &TestCase) -> String {
    let token = tc.draw(gs::from_regex("[a-z][a-z0-9-]{0,8}").fullmatch(true));
    tc.assume(Qualifier::read(&token).is_none());
    token
}

/// An address of drawn kinds, with what it was built from.
fn address(tc: &TestCase) -> (Address, Vec<(String, String)>, Option<String>) {
    let segments: Vec<_> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(4))).map(|_| (token(tc), value(tc))).collect();
    let mut segment = segments.iter().map(|(kind, value)| (Kind::read(kind).expect("a drawn kind"), value.as_str()));
    let (kind, first) = segment.next().expect("one at least");
    let mut address = Address::root(kind, first).expect("root");
    for (kind, value) in segment {
        address = address.child(kind, value).expect("child");
    }
    let about = tc.draw(gs::booleans()).then(|| value(tc));
    if let Some(subject) = &about {
        address = address.qualified(subject).expect("qualified");
    }
    (address, segments, about)
}

// An address of kinds the reader does not know parses back exactly, from its text and from
// serde, and says what it was built from.
#[hegel::test(test_cases = 500)]
fn unknown_kinds_print_then_parse(tc: TestCase) {
    let (address, segments, about) = address(&tc);
    let text = address.to_string();
    let parsed: Address = text.parse().unwrap_or_else(|error| panic!("{text} must parse: {error}"));
    assert_eq!(parsed, address);
    let read: Vec<_> = parsed.segments().iter().map(|segment| (segment.kind().to_string(), segment.value().to_owned())).collect();
    assert_eq!(read, segments);
    let (last_kind, last_value) = segments.last().expect("one at least");
    assert_eq!((parsed.kind().as_str(), parsed.name()), (last_kind.as_str(), last_value.as_str()));
    assert_eq!(parsed.about(), about.as_deref());
    for (kind, _) in &segments {
        let first = segments.iter().find(|(other, _)| other == kind).map(|(_, value)| value.as_str());
        assert_eq!(parsed.get(Kind::read(kind).expect("a drawn kind")), first);
    }
    assert_eq!(kind_of(&text), Some(last_kind.as_str()));
    assert_eq!(parts(&text).count(), segments.len() + usize::from(about.is_some()));
    let json = serde_json::to_string(&address).expect("serialize");
    assert_eq!(json, serde_json::to_string(&text).expect("a string"));
    assert_eq!(serde_json::from_str::<Address>(&json).expect("deserialize"), address);
}

// Equality, order and hash are the text's.
#[hegel::test(test_cases = 300)]
fn addresses_compare_as_their_text(tc: TestCase) {
    let (a, b) = (address(&tc).0, address(&tc).0);
    assert_eq!(a.cmp(&b), a.as_str().cmp(b.as_str()));
    assert_eq!(a == b, a.as_str() == b.as_str());
    let copy: Address = a.as_str().parse().expect("canonical");
    assert_eq!(HashSet::from([a.clone(), copy.clone()]).len(), 1);
    assert_eq!(BTreeSet::from([a, copy]).len(), 1);
}

// X is under P exactly when X = P or X starts with `P/`, the stored range `[P/, P0)` selects the
// same addresses, and a qualifier goes with the segment it qualifies.
#[hegel::test(test_cases = 300)]
fn parents_and_prefixes_are_on_segment_boundaries(tc: TestCase) {
    let (address, segments, _) = address(&tc);
    let longer = Address::root(Kind::read(&segments[0].0).expect("kind"), &format!("{}{}", segments[0].1, value(&tc))).expect("root");
    let mut prefix = Some(address.clone());
    let mut depth = segments.len();
    while let Some(current) = prefix {
        assert_eq!(current.segments().len(), depth);
        for other in [&address, &longer] {
            let (low, high) = current.descendant_bounds();
            let in_range = other.as_str() >= low.as_str() && other.as_str() < high.as_str();
            assert_eq!(other.is_under(&current), other == &current || in_range, "{other} against {current}");
        }
        assert!(address.is_under(&current));
        prefix = current.parent();
        assert!(prefix.as_ref().is_none_or(|parent| parent.about().is_none()));
        depth -= 1;
    }
    assert_eq!(depth, 0, "a root has no parent");
}

#[test]
fn any_publisher_declares_its_kinds() {
    let session = Address::root(PERSON, "ada").and_then(|person| person.child(SESSION, "9f2c")).expect("session");
    assert_eq!(session.as_str(), "person:ada/session:9f2c");
    assert_eq!((session.kind(), session.get(PERSON), session.get(SURFACE)), (SESSION, Some("ada"), None));
    assert_eq!(session.parent(), Address::root(PERSON, "ada").ok());
}

#[test]
fn a_kind_is_a_lowercase_token_and_no_qualifier() {
    for token in ["a", "cr", "session", "a-1", "a-"] {
        assert_eq!(Kind::read(token).map(Kind::as_str), Ok(token));
    }
    for token in ["", "A", "aB", "1a", "-a", "a_b", "a b", "é", "about", "of"] {
        assert_eq!(Kind::read(token), Err(Error::InvalidKind(token.to_owned())));
    }
}

// The kind of a qualified address is the segment's before the qualifier, in either spelling, and
// each spelling prints back as it was written.
#[test]
fn a_qualifier_is_never_a_kind() {
    for text in ["role:r/artifact:k/about:demo", "role:r/artifact:k/of:demo"] {
        let address: Address = text.parse().expect("qualified");
        assert_eq!((address.kind().as_str(), address.name(), address.about()), ("artifact", "k", Some("demo")));
        assert_eq!(address.segments().len(), 2);
        assert_eq!(address.as_str(), text);
        assert_eq!(address.parent().map(|parent| parent.to_string()).as_deref(), Some("role:r"));
        assert_eq!(address.child(SURFACE, "s"), Err(Error::QualifierNotLast));
        assert_eq!(address.qualified("again"), Err(Error::QualifierNotLast));
        assert_eq!(kind_of(text), Some("artifact"));
    }
    // A subject that is an address nests as one value.
    let subject = "person:ada/session:x";
    let nested = Address::root(SURFACE, "s").and_then(|surface| surface.qualified(subject)).expect("qualified");
    assert_eq!(nested.as_str(), "surface:s/about:person%3Aada%2Fsession%3Ax");
    assert_eq!(nested.about(), Some(subject));
}

#[test]
fn malformed_text_is_refused() {
    let invalid = |kind: &str| Error::InvalidValue { kind: kind.into(), value: String::new(), reason: "a segment value is non-empty" };
    for (text, error) in [
        ("", Error::MalformedSegment(String::new())),
        ("a:b/", Error::MalformedSegment(String::new())),
        ("a", Error::MalformedSegment("a".into())),
        (":b", Error::InvalidKind(String::new())),
        ("A:b", Error::InvalidKind("A".into())),
        ("a:", invalid("a")),
        ("a:b:c", Error::NonCanonicalEncoding("b:c".into())),
        ("a:%2f", Error::NonCanonicalEncoding("%2f".into())),
        ("a:%41", Error::NonCanonicalEncoding("%41".into())),
        ("a:%2", Error::InvalidEscape("%2".into())),
        ("about:x", Error::QualifiesNothing),
        ("of:x", Error::QualifiesNothing),
        ("a:b/about:", invalid("a")),
        ("a:b/about:x/c:d", Error::QualifierNotLast),
        ("a:b/about:x/about:y", Error::QualifierNotLast),
    ] {
        assert_eq!(text.parse::<Address>(), Err(error), "{text}");
    }
    assert!(serde_json::from_str::<Address>("\"a\"").is_err());
}

// Clients read what a publisher sent without checking it.
#[test]
fn text_is_read_as_it_comes() {
    for (text, kind) in [
        ("a:b", Some("a")),
        ("a:b/c:d:e", Some("c")),
        ("a:b/about:x", Some("a")),
        ("a:b/of:x", Some("a")),
        ("about:x", None),
        ("a/about:x", None),
        ("a:b/", None),
        ("a:b/:c", None),
        ("a/b", None),
        ("", None),
    ] {
        assert_eq!(kind_of(text), kind, "{text}");
    }
    assert_eq!(parts("a:b/c/d:e:f").collect::<Vec<_>>(), [("a", "b"), ("d", "e:f")]);
    assert_eq!(below("a:b/c:d", "a:b"), Some("c:d"));
    assert_eq!(below("a:b", "a:b"), Some(""));
    assert_eq!(below("a:b2", "a:b"), None);
    assert_eq!(below("a:b", "a:b/c:d"), None);
}

/// A publisher's rules: a person is a root, a session follows one and is numbered, and only a
/// session is qualified, which it must be.
struct Rules;

impl Grammar for Rules {
    type Error = Error;

    fn may_follow(&self, parent: Option<&Address>, kind: Kind<'_>) -> Result<(), Error> {
        let parent = parent.map(Address::kind);
        match kind {
            PERSON if parent.is_none() => Ok(()),
            SESSION if parent == Some(PERSON) => Ok(()),
            _ => Err(Error::Shape { kind: kind.to_string(), parent: parent.map(|parent| parent.to_string()) }),
        }
    }

    fn check_value(&self, _: Option<&Address>, kind: Kind<'_>, value: &str) -> Result<(), Error> {
        if kind != SESSION || value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Ok(());
        }
        Err(Error::InvalidValue { kind: kind.to_string(), value: value.to_owned(), reason: "a session is numbered" })
    }

    fn may_qualify(&self, address: Option<&Address>, _: Qualifier) -> Result<(), Error> {
        if address.map(Address::kind) == Some(SESSION) { Ok(()) } else { Err(Error::QualifiesNothing) }
    }

    fn check_whole(&self, address: &Address) -> Result<(), Error> {
        if address.kind() == SESSION && address.about().is_none() { Err(Error::QualifiesNothing) } else { Ok(()) }
    }
}

// A grammar's rules hold both when building and when parsing.
#[test]
fn a_grammar_is_checked_building_and_parsing() {
    let person = Address::root_with(PERSON, "ada", &Rules).expect("person");
    let session = person.child_with(SESSION, "7", &Rules).expect("session");
    let whole = session.qualified_with("x", &Rules).expect("qualified");
    assert_eq!(whole.as_str(), "person:ada/session:7/about:x");
    assert_eq!(Address::parse_with(whole.as_str(), &Rules), Ok(whole.clone()));

    let shape = Error::Shape { kind: "session".into(), parent: None };
    assert_eq!(Address::root_with(SESSION, "7", &Rules), Err(shape.clone()));
    assert_eq!(Address::parse_with("session:7/about:x", &Rules), Err(shape));
    assert!(matches!(person.child_with(SESSION, "x", &Rules), Err(Error::InvalidValue { .. })));
    assert!(matches!(Address::parse_with("person:ada/session:x/about:x", &Rules), Err(Error::InvalidValue { .. })));
    assert_eq!(person.qualified_with("x", &Rules), Err(Error::QualifiesNothing));
    assert_eq!(Address::parse_with("person:ada/about:x", &Rules), Err(Error::QualifiesNothing));
    assert_eq!(Address::parse_with("person:ada/session:7", &Rules), Err(Error::QualifiesNothing), "not whole");
}

/// A publisher that holds either qualifier as `about:`, and its subjects in lowercase.
struct HoldsAbout;

impl Grammar for HoldsAbout {
    type Error = Error;

    fn held_as(&self, _read: Qualifier) -> Qualifier {
        Qualifier::About
    }

    fn held_subject(&self, subject: &str) -> Option<String> {
        subject.contains(char::is_uppercase).then(|| subject.to_lowercase())
    }
}

// A grammar that holds one qualifier as the other reads both as one address; by default each is
// held as it is read.
#[test]
fn a_grammar_may_hold_one_qualifier_as_the_other() {
    let read = Address::parse_with("person:ada/of:x%2Fy", &HoldsAbout).expect("of");
    assert_eq!(read.as_str(), "person:ada/about:x%2Fy");
    assert_eq!(Address::parse_with(read.as_str(), &HoldsAbout), Ok(read.clone()));
    assert_eq!(Address::parse_with("person:ada/about:X%2Fy", &HoldsAbout), Ok(read.clone()));
    assert_eq!(Address::root(PERSON, "ada").expect("person").qualified_with("X/y", &HoldsAbout), Ok(read));
    let (of, about): (Address, Address) = ("person:ada/of:x".parse().expect("of"), "person:ada/about:x".parse().expect("about"));
    assert_ne!(of, about);
}
