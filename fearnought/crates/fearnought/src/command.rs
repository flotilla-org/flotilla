use std::mem::take;

/// Splits a `--feeder` command line into its words, as a shell would without
/// expanding anything: whitespace separates, and quotes group. Backslash
/// escapes outside single quotes on Unix only, where Windows paths can't
/// reach it.
pub fn split(line: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote, mut started) = (vec![], String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None | Some('"'), '\\') if cfg!(unix) => match chars.next() {
                Some(next) => {
                    word.push(next);
                    started = true;
                }
                None => return Err("the command line ends in a backslash".into()),
            },
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(take(&mut word));
                    started = false;
                }
            }
            (_, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("the command line has an unclosed quote".into());
    }
    if started {
        words.push(word);
    }
    if words.is_empty() {
        return Err("the command line is empty".into());
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn words_split_on_whitespace_and_quotes_group() {
        assert_eq!(split("node  feeder.mjs --cwd 'my dir' \"a b\" ''").unwrap(), ["node", "feeder.mjs", "--cwd", "my dir", "a b", ""]);
        assert_eq!(split("a'b c'd").unwrap(), ["ab cd"]);
        assert!(split("node 'open").is_err());
        assert!(split("   ").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_escapes_on_unix() {
        assert_eq!(split(r#"a\ b "c\"d" 'e\f'"#).unwrap(), ["a b", "c\"d", r"e\f"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_backslash_is_a_path_separator_on_windows() {
        assert_eq!(split(r#""C:\Program Files\node.exe" C:\w\feeder.mjs"#).unwrap(), [r"C:\Program Files\node.exe", r"C:\w\feeder.mjs"]);
    }
}
