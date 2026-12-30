//! The heading of a column whose table gives it no title.

/// `name` as a heading: its words, at dots, underscores, hyphens and changes
/// of case, in sentence case. A run of capitals is kept as it is.
///
/// ```
/// # use binnacle_described::heading;
/// assert_eq!(heading("status.finished_at"), "Status finished at");
/// assert_eq!(heading("metadata.resourceVersion"), "Metadata resource version");
/// assert_eq!(heading("hostID"), "Host ID");
/// assert_eq!(heading("status.podIPs"), "Status pod IPs");
/// ```
pub fn heading(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for part in name.split(|c: char| !c.is_alphanumeric()) {
        let chars: Vec<char> = part.chars().collect();
        let upper = |i: usize| chars.get(i).is_some_and(|c| c.is_uppercase());
        for (i, &c) in chars.iter().enumerate() {
            let lower = |i: usize| chars.get(i).is_some_and(|c| c.is_lowercase());
            // A lone `s` after a run of capitals is its plural, not a word.
            let plural = i > 0 && upper(i - 1) && chars.get(i + 1) == Some(&'s') && !lower(i + 2);
            let next_lower = lower(i + 1) && !plural;
            // A word starts after a lower-case letter or a digit, and at the
            // last of a run of capitals: `HTTPServer` is `HTTP server`.
            let starts = i == 0 || (upper(i) && (!upper(i - 1) || next_lower));
            if starts && !out.is_empty() {
                out.push(' ');
            }
            let first = out.is_empty();
            let acronym = upper(i) && (upper(i + 1) || (i > 0 && upper(i - 1) && !next_lower));
            if first {
                out.extend(c.to_uppercase());
            } else if acronym {
                out.push(c);
            } else {
                out.extend(c.to_lowercase());
            }
        }
    }
    // A name of nothing but punctuation has no words to show.
    if out.is_empty() { name.to_owned() } else { out }
}
