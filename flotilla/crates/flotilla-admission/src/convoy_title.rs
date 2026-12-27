//! The title a convoy started without one gets: its issue's, else its brief cut short.
use flotilla_resources::ConvoyIssue;

/// The most characters such a title holds, its `…` included.
pub const TITLE_LIMIT: usize = 50;

/// The most characters a shortened link keeps of its host.
const HOST_LIMIT: usize = 24;

/// The title for a convoy started on `issues` with `brief` and no title. A blank brief has none,
/// and readers show the generated name.
pub fn default_title(issues: &[ConvoyIssue], brief: Option<&str>) -> Option<String> {
    title_from_issues(issues).or_else(|| title_from_brief(brief?))
}

/// The first issue's title and number, and how many more there are. Only the issue's title is
/// cut to fit.
fn title_from_issues(issues: &[ConvoyIssue]) -> Option<String> {
    let (first, more) = issues.split_first()?;
    let id = &first.reference.id;
    // A tracker's own key, such as `ENG-12`, is written as it is.
    let number = if id.bytes().all(|byte| byte.is_ascii_digit()) { format!("#{id}") } else { id.clone() };
    let suffix = if more.is_empty() { format!(" ({number})") } else { format!(" ({number} and {} more)", more.len()) };
    let title = fit(&collapse(&first.snapshot.title), TITLE_LIMIT.saturating_sub(suffix.chars().count()));
    Some(format!("{title}{suffix}"))
}

/// The brief's first non-blank line, its whitespace collapsed and its links shortened, cut to fit.
fn title_from_brief(brief: &str) -> Option<String> {
    let line = brief.lines().map(collapse).find(|line| !line.is_empty())?;
    Some(fit(&line, TITLE_LIMIT))
}

fn collapse(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `line` in at most `limit` characters: issue and pull request links as `#12`, then, if it is
/// still too long, other links as their host, then cut.
fn fit(line: &str, limit: usize) -> String {
    let line = shorten_links(line, |link| forge_number(link).map(|number| format!("#{number}")));
    if line.chars().count() <= limit {
        return line;
    }
    cut(&shorten_links(&line, host_only), limit)
}

/// `line` cut at a word boundary to at most `limit` characters with `…` when cut. One word longer
/// than that is cut inside the word.
fn cut(line: &str, limit: usize) -> String {
    if line.chars().count() <= limit {
        return line.to_owned();
    }
    let room: String = line.chars().take(limit.saturating_sub(1)).collect();
    // `room` ends at a word boundary when the line goes on with a space.
    let whole_words = match line[room.len()..].starts_with(' ') {
        true => room.as_str(),
        false => room.rsplit_once(' ').map_or(room.as_str(), |(head, _)| head),
    };
    format!("{}…", whole_words.trim_end())
}

/// `line` with each web link `shorten` answers for replaced. Brackets, quotes and punctuation
/// around a link are not part of it.
fn shorten_links(line: &str, shorten: impl Fn(&str) -> Option<String>) -> String {
    let mut shortened = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("http") {
        let (before, from) = rest.split_at(at);
        shortened.push_str(before);
        let end = from.find(|c: char| !c.is_ascii_graphic() || "<>()[]\"'`".contains(c)).unwrap_or(from.len());
        let link = from[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '*']);
        match after_scheme(link).and_then(|_| shorten(link)) {
            Some(short) => {
                shortened.push_str(&short);
                rest = &from[link.len()..];
            }
            None => {
                shortened.push_str("http");
                rest = &from["http".len()..];
            }
        }
    }
    shortened + rest
}

fn after_scheme(link: &str) -> Option<&str> {
    link.strip_prefix("https://").or_else(|| link.strip_prefix("http://"))
}

/// The number of the issue or pull request `link` is to, or to a part of: `<host>/<owner>/<repo>/`
/// then `issues`, `pull` (GitHub) or `pulls` (Forgejo), on a forge at its host's root or one
/// directory below.
fn forge_number(link: &str) -> Option<&str> {
    let path = after_scheme(link)?.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.split('/').collect();
    parts.windows(2).skip(3).take(2).find_map(|pair| {
        let numbered = !pair[1].is_empty() && pair[1].bytes().all(|byte| byte.is_ascii_digit());
        (matches!(pair[0], "issues" | "pull" | "pulls") && numbered).then_some(pair[1])
    })
}

/// `link`'s host, with `/…` for what followed it.
fn host_only(link: &str) -> Option<String> {
    let link = after_scheme(link)?;
    let end = link.find(['/', '?', '#']).unwrap_or(link.len());
    let host = cut(&link[..end], HOST_LIMIT);
    let more = !host.ends_with('…') && link[end..].len() > 1;
    Some(if more { format!("{host}/…") } else { host })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brief_title(brief: &str) -> Option<String> {
        default_title(&[], Some(brief))
    }

    #[test]
    fn a_short_brief_is_its_own_title() {
        assert_eq!(brief_title("  Talk over   the picker  ").as_deref(), Some("Talk over the picker"));
        assert_eq!(brief_title(" \n\t "), None);
    }

    #[test]
    fn a_long_brief_is_cut_at_a_word_boundary() {
        let brief = "Let's go over the + picker mockup for #4962: what should the first screen show?";
        assert_eq!(brief_title(brief).as_deref(), Some("Let's go over the + picker mockup for #4962: what…"));
    }

    #[test]
    fn a_word_longer_than_a_title_is_cut_inside_it() {
        let title = brief_title(&"界".repeat(80)).unwrap();
        assert_eq!(title, format!("{}…", "界".repeat(TITLE_LIMIT - 1)));
    }

    #[test]
    fn a_multi_line_brief_is_titled_by_its_first_non_blank_line() {
        assert_eq!(brief_title("\n  \nFix the resize\nthen the tests").as_deref(), Some("Fix the resize"));
    }

    // Behaviour: an issue or pull request link is its number, whatever part of it is linked and
    // whatever surrounds it; a link to anything else on the forge is not.
    #[test]
    fn an_issue_or_pull_request_link_is_shortened_to_its_number() {
        let title = |brief: &str| brief_title(brief).expect("a title");
        let issue = "https://github.com/flotilla-org/flotilla/issues/5462";
        assert_eq!(title(&format!("Fix {issue} so that a crew has its brief")), "Fix #5462 so that a crew has its brief");
        assert_eq!(title(&format!("Read {issue}#issuecomment-8127733552, then fix it")), "Read #5462, then fix it");
        assert_eq!(title("Review (https://github.com/flotilla-org/flotilla/pull/5571/files)."), "Review (#5571).");
        assert_eq!(title("**https://forgejo.lab.example/lab/app/pulls/7?tab=1** and http://git.example/a/b/issues/8"), "**#7** and #8");
        assert_eq!(title("See https://github.com/acme/app/issues/new"), "See https://github.com/acme/app/issues/new");
    }

    // Behaviour: another link is left alone in a line that fits, and in one that doesn't gives
    // way to the words after it, however long its host.
    #[test]
    fn another_long_link_does_not_swallow_the_line() {
        let title = |brief: &str| brief_title(brief).expect("a title");
        assert_eq!(title("Read https://docs.example/a first"), "Read https://docs.example/a first");
        let path = "a/very/long/path/".repeat(5);
        assert_eq!(
            title(&format!("Follow https://docs.example.com/{path} to set up the relay")),
            "Follow docs.example.com/… to set up the relay"
        );
        let host = "preview-of-a-long-branch-name.apps.internal.example.com";
        assert_eq!(title(&format!("Check https://{host}/ loads after signing in")), "Check preview-of-a-long-branc… loads after…");
    }

    // Behaviour: any brief's title with no link is its first non-blank line collapsed, whole when it fits,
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
        let title = brief_title(&brief);
        let (Some(line), Some(title)) = (line.clone(), title.clone()) else {
            assert_eq!((line, title), (None, None));
            return;
        };
        assert!(title.chars().count() <= TITLE_LIMIT, "{title:?} is too long");
        match title.strip_suffix('…') {
            None => assert_eq!(title, line),
            Some(kept) => {
                assert!(line.chars().count() > TITLE_LIMIT);
                assert!(!kept.is_empty() && line.starts_with(kept));
                let reach: String = line.chars().take(TITLE_LIMIT).collect();
                if reach.contains(' ') {
                    assert!(line[kept.len()..].starts_with(' '), "{kept:?} ends inside a word of {line:?}");
                }
            }
        }
    }
}
