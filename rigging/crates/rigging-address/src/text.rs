//! Reading address text as it comes, for a client that shows what a publisher sent and has no
//! use for refusing it. An [`Address`](crate::Address) checks the format.

use crate::Qualifier;

/// The `kind:value` parts of `text` in order, each value still encoded, a qualifier's included.
/// A part without a `:` is left out.
pub fn parts(text: &str) -> impl DoubleEndedIterator<Item = (&str, &str)> {
    text.split('/').filter_map(|part| part.split_once(':'))
}

/// The kind of the address `text`: that of its last segment, a trailing qualifier left out
/// (`role:r/artifact:k/about:x` is an `artifact`). `None` when that segment names no kind.
pub fn kind_of(text: &str) -> Option<&str> {
    let mut parts = text.rsplit('/').map(|part| part.split_once(':').map(|(kind, _)| kind));
    let last = parts.next()??;
    let kind = if Qualifier::read(last).is_some() { parts.next()?? } else { last };
    (!kind.is_empty()).then_some(kind)
}

/// What `text` adds to `prefix`, on segment boundaries: `role:r` for `convoy:c/role:r` below
/// `convoy:c`, and nothing for `convoy:c` itself. `None` when `text` is not `prefix` or under it,
/// as `convoy:c2` is not under `convoy:c`.
pub fn below<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(prefix)?;
    if rest.is_empty() { Some(rest) } else { rest.strip_prefix('/') }
}
