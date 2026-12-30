//! A URL's login is served to nobody: a Git remote may be stored as `https://user:token@host/path`.
use super::row::Field;
use serde_json::Value;
use std::borrow::Cow;

/// `text` with the login of each URL in it taken out: `https://user:token@host/path` reads
/// `https://host/path`. A token may stand alone as the user, so a lone user goes too, except in an
/// `ssh` URL, whose user is no secret.
pub(super) fn without_logins(text: &str) -> Cow<'_, str> {
    let ends = |c: char| matches!(c, '/' | '?' | '#' | '\\' | '"' | '<' | '>' | '`') || c.is_whitespace() || c.is_control();
    let (mut shown, mut copied, mut from) = (String::new(), 0, 0);
    while let Some(at) = text[from..].find("://") {
        let (scheme, start) = (&text[from..from + at], from + at + 3);
        let authority = text[start..].split(ends).next().unwrap_or_default();
        if let Some((login, _)) = authority.rsplit_once('@') {
            if login.contains(':') || !scheme.ends_with("ssh") {
                shown.push_str(&text[copied..start]);
                copied = start + login.len() + 1;
            }
        }
        from = start + authority.len();
    }
    if copied == 0 {
        return Cow::Borrowed(text);
    }
    shown.push_str(&text[copied..]);
    Cow::Owned(shown)
}

fn holds_login(value: &Value) -> bool {
    let text = |text: &str| matches!(without_logins(text), Cow::Owned(_));
    match value {
        Value::String(value) => text(value),
        Value::Array(items) => items.iter().any(holds_login),
        Value::Object(entries) => entries.iter().any(|(name, value)| text(name) || holds_login(value)),
        _ => false,
    }
}

/// `value` with the login of each URL in its texts taken out ([`without_logins`]).
pub(crate) fn cleared(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(without_logins(text).into_owned()),
        Value::Array(items) => items.iter().map(cleared).collect(),
        Value::Object(entries) => {
            Value::Object(entries.iter().map(|(name, value)| (without_logins(name).into_owned(), cleared(value))).collect())
        }
        other => other.clone(),
    }
}

impl<'a> Field<'a> {
    /// The cell as every caller is served it. A document's text is cleared as it is written.
    pub(super) fn served(self) -> Field<'a> {
        match self {
            Field::Text(Cow::Borrowed(text)) => Field::Text(without_logins(text)),
            Field::Text(Cow::Owned(text)) => Field::Text(Cow::Owned(match without_logins(&text) {
                Cow::Owned(cleared) => cleared,
                Cow::Borrowed(_) => text,
            })),
            Field::Json(value) if holds_login(&value) => Field::Json(Cow::Owned(cleared(&value))),
            field => field,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_keeps_its_host_and_path_and_loses_its_login() {
        for (held, served) in [
            ("https://crew:made-up@forge.example/team/app.git", "https://forge.example/team/app.git"),
            ("https://made-up@forge.example:8443/team/app", "https://forge.example:8443/team/app"),
            ("https://crew:made@up@forge.example/a", "https://forge.example/a"),
            ("ssh://crew:made-up@forge.example/a", "ssh://forge.example/a"),
            (
                "fatal: unable to access 'https://crew:made-up@one.example/a/': gave up on https://made-up@two.example",
                "fatal: unable to access 'https://one.example/a/': gave up on https://two.example",
            ),
            (r#"{"url":"https://crew:made-up@forge.example"}"#, r#"{"url":"https://forge.example"}"#),
        ] {
            assert_eq!(without_logins(held), served);
        }
        for kept in [
            "ssh://git@forge.example/team/app",
            "git@forge.example:team/app",
            "https://forge.example/@team/app",
            "https://forge.example?to=a@b",
            "see https://forge.example or mail a@forge.example",
            "a://",
        ] {
            assert!(matches!(without_logins(kept), Cow::Borrowed(text) if text == kept), "{kept}");
        }
    }
}
