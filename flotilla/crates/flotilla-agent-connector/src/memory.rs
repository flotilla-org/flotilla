//! The memory aspect: which files under a harness home are the harness's memory, notes it writes
//! for its own later sessions, and where their versions live in object storage.
//!
//! Memory belongs to the conversation, a convoy's crew role, not to one thread of it, so it is
//! keyed by those and outlives a thread. It is not shared between harnesses.

use crate::session_log::{is_segment, padded, PADDED};

/// One tree of a harness's memory files under its home: every file beneath `root`, whose
/// `/`-separated segments may each be `*` for any one directory, but those beneath a directory
/// or file named in `except`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryTree {
    pub root: &'static str,
    /// Names the harness keeps in the tree for its own bookkeeping, at any depth.
    pub except: &'static [&'static str],
}

impl MemoryTree {
    /// The file at `path` is one of the tree's.
    pub fn holds(&self, path: &str) -> bool {
        self.depth_in(path).is_some_and(|beneath| beneath > 0)
    }

    /// The directory at `path` is in the tree or on the way to it: what a search descends into.
    pub fn leads_to(&self, path: &str) -> bool {
        self.depth_in(path).is_some()
            || (self.root.split('/').count() > path.split('/').count() && matches(self.root.split('/'), path.split('/')))
    }

    /// How many segments `path` has beneath the root, where it is at or under it.
    fn depth_in(&self, path: &str) -> Option<usize> {
        let depth = self.root.split('/').count();
        let beneath: Vec<&str> = path.split('/').skip(depth).collect();
        let under = path.split('/').count() >= depth && matches(self.root.split('/'), path.split('/'));
        (under && !beneath.iter().any(|segment| self.except.contains(segment))).then_some(beneath.len())
    }
}

/// The segments two paths both have match.
fn matches<'a>(pattern: impl Iterator<Item = &'a str>, path: impl Iterator<Item = &'a str>) -> bool {
    pattern.zip(path).all(|(pattern, segment)| pattern == "*" || pattern == segment)
}

/// Where the versions of one conversation's memory files live in object storage:
/// `memory/<harness>/<convoy id>/<role>/<file path>/<version>`, the file path relative to the
/// harness home. Versions are numbered from 0 and zero-padded to the width of a `u64`, so a
/// listing returns a file's versions in order. Only this type knows the layout.
///
/// A character outside `[A-Za-z0-9._-]` is written `%XX` for each of its UTF-8 bytes, so a convoy
/// id's `/` and `#` and a file name's space are safe in any store's keys and URLs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemoryKey {
    harness: String,
    convoy: String,
    role: String,
}

impl MemoryKey {
    /// `convoy` is the convoy's permanent id, which its relaunches keep.
    pub fn new(harness: &str, convoy: &str, role: &str) -> Result<Self, String> {
        if !is_segment(harness) {
            return Err(format!("`{harness}` is not a harness name for a memory key"));
        }
        for part in [convoy, role] {
            if matches!(part, "" | "." | "..") {
                return Err(format!("`{part}` is not a convoy id or role for a memory key"));
            }
        }
        Ok(Self { harness: harness.to_owned(), convoy: convoy.to_owned(), role: role.to_owned() })
    }

    /// The conversation's name for a person to read, the same whatever its harness.
    pub fn conversation(&self) -> String {
        format!("{}/{}", self.convoy, self.role)
    }

    /// Every key of this conversation's memory starts with this.
    pub fn prefix(&self) -> String {
        format!("memory/{}/{}/{}/", self.harness, escape(&self.convoy), escape(&self.role))
    }

    /// The key of version `version` of the file at `path` under the harness home; refused where
    /// `path` is not the relative path of a file in it.
    pub fn version(&self, path: &str, version: u64) -> Result<String, String> {
        if !path.split('/').all(is_name) {
            return Err(format!("`{path}` is not a file's path under a harness home"));
        }
        let path: Vec<String> = path.split('/').map(escape).collect();
        Ok(format!("{}{}/{version:0PADDED$}", self.prefix(), path.join("/")))
    }

    /// The file path and version of one of this conversation's keys: only a key
    /// [`Self::version`] writes, so a path it returns stays inside the home.
    pub fn parse_version(&self, key: &str) -> Option<(String, u64)> {
        let (path, version) = key.strip_prefix(&self.prefix())?.rsplit_once('/')?;
        let path = path.split('/').map(unescape).collect::<Option<Vec<_>>>()?.join("/");
        let version = padded(version)?;
        (self.version(&path, version).as_deref() == Ok(key)).then_some((path, version))
    }
}

/// `name` can be a directory's or file's name, and is neither `.` nor `..`.
fn is_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

fn escape(segment: &str) -> String {
    let mut escaped = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => escaped.push(byte as char),
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

fn unescape(segment: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(segment.len());
    let mut rest = segment.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        rest = &rest[2..];
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    // The percent-encoding crate writes what `escape` writes, over all of ASCII and longer
    // characters. Unlike an address's encoding, `~` is escaped.
    #[hegel::test]
    fn percent_encoding_crate_matches_escape(tc: hegel::TestCase) {
        const ESCAPED: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');
        let ascii: String = (0..=127_u8).map(char::from).collect();
        for text in [ascii, tc.draw(gs::text().max_size(32))] {
            assert_eq!(percent_encoding::utf8_percent_encode(&text, ESCAPED).to_string(), super::escape(&text));
        }
    }
}
