use crate::screen::Screen;

/// The link under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkUnder {
    /// Where it goes, with nothing in it that could mislead a reader.
    pub destination: String,
    /// Whether it may be opened.
    pub allowed: bool,
}

/// Only `http` and `https` links with a host open. Printable ASCII leaves out
/// controls and characters that reorder what someone reads.
pub(crate) fn allowed(uri: &[u8]) -> bool {
    let rest = ["http://", "https://"].iter().find_map(|scheme| {
        uri.get(..scheme.len()).filter(|start| start.eq_ignore_ascii_case(scheme.as_bytes())).map(|_| &uri[scheme.len()..])
    });
    rest.and_then(<[u8]>::first).is_some_and(|first| !b"/?#".contains(first))
        && uri.iter().all(|byte| byte.is_ascii_graphic() && *byte != b'\\')
}

fn readable(uri: &[u8]) -> String {
    let mut text = String::with_capacity(uri.len());
    for byte in uri {
        match byte {
            b' '..=b'~' if *byte != b'\\' => text.push(char::from(*byte)),
            _ => text.push_str(&format!("\\x{byte:02x}")),
        }
    }
    text
}

impl LinkUnder {
    pub(crate) fn new(uri: &[u8]) -> Self {
        Self { destination: readable(uri), allowed: allowed(uri) }
    }
}

/// The destination of the link at a cell.
pub(crate) fn link_at(screen: &Screen, (row, col): (usize, usize)) -> Option<&[u8]> {
    use cleat_protocol::provider::TerminalCellWidth::SpacerTail;
    let cell = screen.cell(row, col)?;
    let col = if cell.style.width == SpacerTail { col.saturating_sub(1) } else { col };
    let own = &screen.cell(row, col)?.style.hyperlink_uri;
    if !own.is_empty() {
        return Some(own);
    }
    // A frame of the history gives its links beside its cells.
    let links = &screen.packet()?.links;
    links.iter().find(|link| (usize::from(link.row), usize::from(link.col)) == (row, col)).map(|link| &link.uri[..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_web_address_opens() {
        for uri in ["http://a", "https://example.com/x?y#z", "HTTPS://EXAMPLE.COM"] {
            assert!(allowed(uri.as_bytes()), "{uri}");
        }
        for uri in [
            "",
            "http://",
            "https:///x",
            "https://?x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://a b",
            "https://a\\b",
            "https://é",
        ] {
            assert!(!allowed(uri.as_bytes()), "{uri}");
        }
    }

    #[test]
    fn a_destination_cannot_hide_anything() {
        assert_eq!(readable(b"a\0\n\\b\xe2\x80\xae"), "a\\x00\\x0a\\x5cb\\xe2\\x80\\xae");
    }
}
