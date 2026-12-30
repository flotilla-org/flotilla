//! How the Durable Object driver words a statement so that no value changes on the way through
//! JavaScript, whose only number is a 64-bit float, and how it stands a long value in for its parts.

use std::fmt::Write as _;

/// `sql` with each parameter that is an integer cast back to one, as `integers` says of `?1`, `?2`
/// and so on. JavaScript's numbers are bound as `REAL`, and an integer past 2^53 is bound as text.
pub(crate) fn cast_integers(sql: &str, integers: &[bool]) -> Result<String, String> {
    let bytes = sql.as_bytes();
    let mut cast = String::with_capacity(sql.len() + 32);
    let (mut at, mut copied, mut last) = (0, 0, 0_usize);
    while let Some(&byte) = bytes.get(at) {
        // Every byte looked at is ASCII, so `at` is never inside a character where text is cut.
        at = match byte {
            b'\'' | b'"' | b'`' => past(bytes, at + 1, &[byte]),
            b'[' => past(bytes, at + 1, b"]"),
            b'-' if bytes.get(at + 1) == Some(&b'-') => past(bytes, at + 2, b"\n"),
            b'/' if bytes.get(at + 1) == Some(&b'*') => past(bytes, at + 2, b"*/"),
            b'?' => {
                let digits = bytes[at + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
                let end = at + 1 + digits;
                let number = match digits {
                    0 => last + 1,
                    _ => sql[at + 1..end].parse().map_err(|_| format!("{} is no parameter", &sql[at..end]))?,
                };
                last = last.max(number);
                if number.checked_sub(1).and_then(|index| integers.get(index)) == Some(&true) {
                    let _ = write!(cast, "{}CAST(?{number} AS INTEGER)", &sql[copied..at]);
                    copied = end;
                }
                end
            }
            b':' | b'@' | b'$' => return Err("a Durable Object takes numbered parameters only, such as ?1".into()),
            _ if is_word(byte) => at + bytes[at..].iter().take_while(|byte| is_word(**byte) || **byte == b'$').count(),
            _ => at + 1,
        };
    }
    cast.push_str(&sql[copied..]);
    Ok(cast)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// Where `end` next stops, or the end. A doubled quote ends one string and starts another, which
/// comes to the same.
fn past(bytes: &[u8], from: usize, end: &[u8]) -> usize {
    let rest = bytes.get(from..).unwrap_or_default();
    rest.windows(end.len()).position(|window| window == end).map_or(bytes.len(), |found| from + found + end.len())
}

/// `query` with two columns for each of its `columns`: the value's type, and the value, an integer
/// as text.
pub(crate) fn exactly(query: &str, columns: usize) -> String {
    let query = query.trim_end().trim_end_matches(';');
    let names: Vec<String> = (0..columns).map(|column| format!("c{column}")).collect();
    let values: Vec<String> = names
        .iter()
        .map(|name| format!("typeof({name}), CASE typeof({name}) WHEN 'integer' THEN CAST({name} AS TEXT) ELSE {name} END"))
        .collect();
    // The query's last line may be a comment.
    format!("WITH rigging_rows({}) AS ({query}\n) SELECT {} FROM rigging_rows", names.join(", "), values.join(", "))
}

/// A value longer than this is kept in parts, and a stand-in for it in its column. Seven columns can
/// each be this long and the row still fit.
pub(crate) const LONGEST: usize = 256 * 1024;

/// How a stand-in begins. A value that happens to begin so is given one too.
pub(crate) const STANDS_IN: &str = "\u{1}rigging-sqlite:";

/// Where the digest begins in a stand-in, and its length, as `substr` counts them.
pub(crate) const DIGEST_AT: usize = STANDS_IN.len() + 1;
pub(crate) const DIGEST_LENGTH: usize = 64;

pub(crate) fn needs_stand_in(value: &[u8]) -> bool {
    value.len() > LONGEST || value.starts_with(STANDS_IN.as_bytes())
}

/// What stands in for the value of this digest, in hex, and length. The same value always has the
/// same one, so comparing columns still works.
pub(crate) fn stand_in(digest: &str, length: usize) -> String {
    format!("{STANDS_IN}{digest}:{length}")
}

/// The digest and length a stand-in names, if `value` is one.
pub(crate) fn stands_in_for(value: &[u8]) -> Option<(&str, usize)> {
    let named = std::str::from_utf8(value.strip_prefix(STANDS_IN.as_bytes())?).ok()?;
    let (digest, length) = named.split_once(':')?;
    Some((digest, length.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_cast_and_nothing_else_is_touched() {
        let cast = |sql, integers: &[bool]| cast_integers(sql, integers).expect("cast");
        assert_eq!(cast("SELECT ?1, ?2, ?1", &[true, false]), "SELECT CAST(?1 AS INTEGER), ?2, CAST(?1 AS INTEGER)");
        assert_eq!(cast("VALUES (?, ?, ?12)", &[false, true]), "VALUES (?, CAST(?2 AS INTEGER), ?12)");
        for sql in ["'?1 it''s ?1'", "\"?1\"", "[?1]", "`?1`", "-- ?1\n", "/* ?1 */", "'é?1", "a$1", "x'01'"] {
            assert_eq!(cast(sql, &[true]), sql);
        }
        assert_eq!(cast("'é' /* ' */ = ?1 -- '", &[true]), "'é' /* ' */ = CAST(?1 AS INTEGER) -- '");
        assert!(cast_integers("SELECT :name", &[true]).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rows_asked_for_exactly_come_in_the_same_order() {
        let conn = rusqlite::Connection::open_in_memory().expect("database");
        let query =
            "WITH n(a) AS (VALUES (3), (9223372036854775807), (1.0), ('t')) SELECT a, 7 FROM n ORDER BY a DESC -- largest first;\n;";
        let mut statement = conn.prepare(&exactly(query, 2)).expect("statement");
        let types = statement
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, rusqlite::types::Value>(1)?, row.get::<_, String>(3)?)));
        let types: Vec<_> = types.expect("query").collect::<Result<_, _>>().expect("rows");
        let row = |kind: &str, value: rusqlite::types::Value| (kind.to_owned(), value, "7".to_owned());
        let text = |text: &str| text.to_owned().into();
        assert_eq!(
            types,
            [row("text", text("t")), row("integer", text("9223372036854775807")), row("integer", text("3")), row("real", 1.0.into())]
        );
    }

    #[test]
    fn a_stand_in_names_its_value() {
        let digest = "ab".repeat(32);
        let stand_in = stand_in(&digest, 9_000_000);
        assert_eq!(stands_in_for(stand_in.as_bytes()), Some((digest.as_str(), 9_000_000)));
        assert_eq!(&stand_in[DIGEST_AT - 1..DIGEST_AT - 1 + DIGEST_LENGTH], digest);
        assert!(needs_stand_in(stand_in.as_bytes()));
        assert!(!needs_stand_in(&[0; LONGEST]));
        assert_eq!(stands_in_for(b"anything"), None);
    }
}
