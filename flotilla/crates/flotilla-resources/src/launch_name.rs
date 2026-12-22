//! A launch's name, `<of>#<n>`: each launch of a lifecycle kind is a resource of its own, named
//! for what it is a launch of and numbered by its home.

use std::fmt;

/// A launch's name read whole: what it is a launch of and its number. A name is a launch's only
/// when it ends in `#` and one or more decimal digits; it splits at that last `#`, so an `of`
/// holding a `#` of its own is kept whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LaunchName<'a> {
    /// What it is a launch of.
    pub of: &'a str,
    /// Its number at its home.
    pub number: u64,
}

impl<'a> LaunchName<'a> {
    /// `name` as a launch's; `None` for a name that is no launch.
    pub fn parse(name: &'a str) -> Option<Self> {
        let (of, number) = name.rsplit_once('#')?;
        if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(Self { of, number: number.parse().ok()? })
    }

    /// What `name` is a launch of: the name less its `#<n>`, or the name itself when it is no
    /// launch.
    pub fn launch_of(name: &'a str) -> &'a str {
        Self::parse(name).map_or(name, |launch| launch.of)
    }

    /// The number of launch `name`; none, so it sorts first, for a name that is no launch.
    pub fn number_of(name: &str) -> u64 {
        LaunchName::parse(name).map_or(0, |launch| launch.number)
    }
}

impl fmt::Display for LaunchName<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}#{}", self.of, self.number)
    }
}

#[cfg(test)]
mod tests {
    use super::LaunchName;

    // Behaviour: a name is a launch's only when its last `#` is followed by decimal digits, and a
    // launch's name reads back as written.
    #[test]
    fn a_launch_name_is_its_of_and_a_decimal_number() {
        for (name, parsed) in [
            ("clone-a#3", Some(("clone-a", 3))),
            ("convoy:x#y#12", Some(("convoy:x#y", 12))),
            ("plain", None),
            ("ends#", None),
            ("named#v2", None),
            ("signed#+4", None),
            ("huge#99999999999999999999999", None),
        ] {
            let launch = LaunchName::parse(name);
            assert_eq!(launch.map(|launch| (launch.of, launch.number)), parsed, "{name}");
            assert_eq!(launch.map(|launch| launch.to_string()), parsed.map(|_| name.to_owned()), "{name}");
            assert_eq!(LaunchName::launch_of(name), parsed.map_or(name, |(of, _)| of), "{name}");
            assert_eq!(LaunchName::number_of(name), parsed.map_or(0, |(_, number)| number), "{name}");
        }
    }
}
