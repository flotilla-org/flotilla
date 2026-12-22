//! What an exited harness wrote last, as a reason may carry it: its screen's last lines with
//! anything that could be a credential masked. Masking errs towards hiding: a long identifier
//! goes with the tokens it resembles.

const MASK: &str = "[masked]";
const MAX_LINES: usize = 8;
const MAX_CHARS: usize = 600;
/// The shortest run of letters with digits taken for a token.
const TOKEN_CHARS: usize = 16;
/// A shorter delivered value would mask ordinary words.
const KNOWN_SECRET_CHARS: usize = 8;
const SECRET_NAMES: &[&str] = &["token", "secret", "password", "passwd", "authorization", "bearer", "basic", "key", "credential", "cookie"];

/// The last lines of `screen`, a terminal `columns` wide, with every value of `delivered` and
/// anything shaped like a credential masked. None when it shows nothing.
pub(super) fn last_output<'a>(screen: &str, columns: usize, delivered: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut text = unwrapped(screen, columns);
    let mut delivered: Vec<&str> =
        delivered.into_iter().flat_map(str::lines).map(str::trim).filter(|value| value.chars().count() >= KNOWN_SECRET_CHARS).collect();
    delivered.sort_by_key(|value| std::cmp::Reverse(value.len()));
    for value in delivered {
        text = text.replace(value, MASK);
    }
    let lines: Vec<String> = text.lines().map(str::trim).filter(|line| !line.is_empty()).map(masked).collect();
    let shown = lines[lines.len().saturating_sub(MAX_LINES)..].join("\n");
    let skipped = shown.chars().count().saturating_sub(MAX_CHARS);
    let shown: String = shown.chars().skip(skipped).collect();
    (!shown.is_empty()).then_some(shown)
}

/// `screen` with the rows a full-width line wrapped onto joined again, so a value is read whole.
fn unwrapped(screen: &str, columns: usize) -> String {
    let mut text = String::new();
    for line in screen.lines() {
        text.push_str(line);
        if line.chars().count() < columns {
            text.push('\n');
        }
    }
    text
}

fn masked(line: &str) -> String {
    let mut shown = Vec::new();
    let mut after_name = false;
    for word in line.split_whitespace() {
        let names = names_a_secret(word);
        shown.push(if after_name && !names { MASK.to_owned() } else { masked_word(word) });
        after_name = names && word.ends_with([':', '=']) || matches!(word.to_ascii_lowercase().as_str(), "bearer" | "basic");
    }
    shown.join(" ")
}

fn names_a_secret(word: &str) -> bool {
    let name = word.trim_end_matches([':', '=']).to_ascii_lowercase();
    name.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| SECRET_NAMES.contains(&part))
}

fn masked_word(word: &str) -> String {
    if let Some((scheme, rest)) = word.split_once("://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let authority = authority.rsplit_once('@').map_or_else(|| authority.to_owned(), |(_, host)| format!("{MASK}@{host}"));
        return format!("{scheme}://{authority}{}", masked_runs(path));
    }
    if let Some((name, value)) = word.split_once(['=', ':']) {
        if !value.is_empty() && names_a_secret(name) {
            return format!("{name}={MASK}");
        }
    }
    masked_runs(word)
}

/// `word` with each run of token characters that holds a digit and is long enough masked.
fn masked_runs(word: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+' | '=');
    let mut shown = String::new();
    let mut rest = word;
    while !rest.is_empty() {
        let (run, after) = rest.split_at(rest.find(|c| !token(c)).unwrap_or(rest.len()));
        let secret = run.chars().count() >= TOKEN_CHARS && run.bytes().any(|byte| byte.is_ascii_digit());
        shown.push_str(if secret { MASK } else { run });
        let mut characters = after.chars();
        shown.extend(characters.next());
        rest = characters.as_str();
    }
    shown
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;

    const COLUMNS: usize = 200;

    // A credential on an exited harness's screen never reaches its reason, wherever it stands: as
    // a word, a named value, a URL's login, wrapped over two rows, or a delivered value of no
    // recognisable shape. What the harness said around it does.
    #[hegel::test]
    fn no_credential_on_the_screen_is_shown(tc: hegel::TestCase) {
        let length = tc.draw(gs::integers::<usize>().min_value(20).max_value(120));
        let secret: String = (0..length)
            .map(
                |index| {
                    if index % 7 == 3 {
                        '4'
                    } else {
                        char::from(b"abcXYZ-_"[tc.draw(gs::integers::<usize>().min_value(0).max_value(7))])
                    }
                },
            )
            .collect();
        let (line, delivered) = match tc.draw(gs::integers::<usize>().min_value(0).max_value(6)) {
            0 => (format!("refused {secret} here"), vec![]),
            1 => (format!("ANTHROPIC_API_KEY={secret}"), vec![]),
            2 => ("password: hunter".to_owned(), vec![]),
            3 => ("Authorization: Bearer opensesame".to_owned(), vec![]),
            4 => ("fetch https://crew:hunter@example.test/repo".to_owned(), vec![]),
            5 => ("the word correcthorse is refused".to_owned(), vec!["correcthorse\n"]),
            _ => {
                let line = format!("{}{secret}", "x ".repeat((COLUMNS - 10) / 2));
                let rows: Vec<char> = line.chars().collect();
                (rows.chunks(COLUMNS).map(String::from_iter).collect::<Vec<_>>().join("\n"), vec![])
            }
        };
        let shown = last_output(&format!("launch refused\n{line}\n\n"), COLUMNS, delivered).expect("output");
        assert!(shown.starts_with("launch refused\n") || shown.chars().count() == MAX_CHARS, "{shown}");
        for part in [secret.as_str(), &secret[..10], &secret[secret.len() - 10..], "hunter", "opensesame", "correcthorse"] {
            assert!(!shown.contains(part), "{part} in {shown}");
        }
    }

    // A harness's own words stay readable, and only the end of a long screen is kept.
    #[test]
    fn the_last_words_are_kept_as_written() {
        let refusal = "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons";
        let screen = format!("{}{refusal}\n\n\n", "earlier\n".repeat(40));
        let shown = last_output(&screen, COLUMNS, ["short"]).expect("output");
        assert!(shown.ends_with(refusal), "{shown}");
        assert_eq!(shown.lines().count(), MAX_LINES);
        assert_eq!(last_output("  \n\n", COLUMNS, []), None);
    }
}
