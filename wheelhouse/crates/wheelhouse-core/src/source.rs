//! What a View's saved expression names. docs/design/view-sources.md.
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source<'a> {
    /// The app's own log.
    Output,
    /// A list, by the name it has in `query:<name>`.
    Query(&'a [u8]),
    File(Quoted<'a>),
    Folder(Quoted<'a>),
}

/// A path as it is written between quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quoted<'a>(&'a [u8]);

/// The escapes written, then those only read.
const ESCAPES: [(u8, u8); 12] = [
    (b'a', 0x07),
    (b'b', 0x08),
    (b'f', 0x0c),
    (b'n', b'\n'),
    (b'r', b'\r'),
    (b't', b'\t'),
    (b'v', 0x0b),
    (b'\\', b'\\'),
    (b'"', b'"'),
    (b'e', 0x1b),
    (b'\'', b'\''),
    (b'?', b'?'),
];
const WRITTEN: usize = 9;

/// Bytes, not text: a path needn't be UTF-8.
pub fn read(expression: &[u8]) -> Option<Source<'_>> {
    let expression = expression.trim_ascii();
    if let Some(name) = expression.strip_prefix(b"query:") {
        let is_name = !name.is_empty() && name.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_');
        return match name {
            b"output" => Some(Source::Output),
            name => is_name.then_some(Source::Query(name)),
        };
    }
    if let Some(rest) = expression.strip_prefix(b"file:") {
        return quoted(rest).map(Source::File);
    }
    quoted(expression.strip_prefix(b"folder:")?).map(Source::Folder)
}

/// The quoted path that is all of `text`, but for the `.data` a file's is
/// written with.
fn quoted(text: &[u8]) -> Option<Quoted<'_>> {
    let inside = text.strip_prefix(b"\"")?;
    let mut at = 0;
    while *inside.get(at)? != b'"' {
        at += if inside[at] == b'\\' { 2 } else { 1 };
    }
    matches!(&inside[at + 1..], b"" | b".data").then_some(Quoted(&inside[..at]))
}

impl Quoted<'_> {
    pub fn path(&self) -> impl Iterator<Item = u8> + '_ {
        let mut bytes = self.0.iter().copied();
        std::iter::from_fn(move || match bytes.next()? {
            b'\\' => {
                let byte = bytes.next()?;
                Some(ESCAPES.iter().find(|(name, _)| *name == byte).map_or(byte, |(_, value)| *value))
            }
            byte => Some(byte),
        })
    }
}

/// The expression of a View of the file at `path`, as it is saved.
pub fn file(path: &[u8]) -> impl Iterator<Item = u8> + '_ {
    let escaped = path.iter().flat_map(|byte| {
        let escape = ESCAPES[..WRITTEN].iter().find(|(_, value)| value == byte);
        let (first, second) = escape.map_or((*byte, None), |(name, _)| (b'\\', Some(*name)));
        std::iter::once(first).chain(second)
    });
    b"file:\"".iter().copied().chain(escaped).chain(b"\".data".iter().copied())
}
