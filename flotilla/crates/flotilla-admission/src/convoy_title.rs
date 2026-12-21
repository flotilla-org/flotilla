//! The title a convoy started without one gets: its brief cut short (#4962).

/// The most characters a title cut from a brief holds, its `…` included.
pub const BRIEF_TITLE_LIMIT: usize = 50;

/// The title for a convoy started with `brief` and no title: the brief's first non-blank line,
/// its whitespace collapsed, cut at a word boundary to at most [`BRIEF_TITLE_LIMIT`] characters
/// with `…` when cut. One word longer than that is cut inside the word. A blank brief has none,
/// and readers show the generated name.
pub fn title_from_brief(brief: &str) -> Option<String> {
    let line = brief.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).find(|line| !line.is_empty())?;
    if line.chars().count() <= BRIEF_TITLE_LIMIT {
        return Some(line);
    }
    let room: String = line.chars().take(BRIEF_TITLE_LIMIT - 1).collect();
    // `room` ends at a word boundary when the line goes on with a space.
    let whole_words = match line[room.len()..].starts_with(' ') {
        true => room.as_str(),
        false => room.rsplit_once(' ').map_or(room.as_str(), |(head, _)| head),
    };
    Some(format!("{}…", whole_words.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_brief_is_its_own_title() {
        assert_eq!(title_from_brief("  Talk over   the picker  ").as_deref(), Some("Talk over the picker"));
        assert_eq!(title_from_brief(" \n\t "), None);
    }

    #[test]
    fn a_long_brief_is_cut_at_a_word_boundary() {
        let brief = "Let's go over the + picker mockup for #4962: what should the first screen show?";
        assert_eq!(title_from_brief(brief).as_deref(), Some("Let's go over the + picker mockup for #4962: what…"));
    }

    #[test]
    fn a_word_longer_than_a_title_is_cut_inside_it() {
        let title = title_from_brief(&"界".repeat(80)).unwrap();
        assert_eq!(title, format!("{}…", "界".repeat(BRIEF_TITLE_LIMIT - 1)));
    }

    #[test]
    fn a_multi_line_brief_is_titled_by_its_first_non_blank_line() {
        assert_eq!(title_from_brief("\n  \nFix the resize\nthen the tests").as_deref(), Some("Fix the resize"));
    }

    // Behaviour: any brief's title is its first non-blank line collapsed, whole when it fits,
    // else a prefix of it ending at a word boundary where the line has one in reach, with `…`,
    // never past the limit.
    #[hegel::test]
    fn a_title_is_a_bounded_prefix_of_the_briefs_first_line(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let words: Vec<String> = tc
            .draw(gs::vecs(gs::sampled_from(vec!["a", "go", "über", "界界", "picker", "x".repeat(60).leak(), "\n", "  "])).max_size(30))
            .into_iter()
            .map(|w: &str| w.to_owned())
            .collect();
        let brief = words.join(" ");
        let line = brief.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).find(|l| !l.is_empty());
        let title = title_from_brief(&brief);
        let (Some(line), Some(title)) = (line.clone(), title.clone()) else {
            assert_eq!((line, title), (None, None));
            return;
        };
        assert!(title.chars().count() <= BRIEF_TITLE_LIMIT, "{title:?} is too long");
        match title.strip_suffix('…') {
            None => assert_eq!(title, line),
            Some(kept) => {
                assert!(line.chars().count() > BRIEF_TITLE_LIMIT);
                assert!(!kept.is_empty() && line.starts_with(kept));
                let reach: String = line.chars().take(BRIEF_TITLE_LIMIT).collect();
                if reach.contains(' ') {
                    assert!(line[kept.len()..].starts_with(' '), "{kept:?} ends inside a word of {line:?}");
                }
            }
        }
    }
}
