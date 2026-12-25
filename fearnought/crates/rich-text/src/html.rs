//! A selection as HTML made from the Tree, for a document with no Markdown
//! source to make it from: a conversation. No classes or styles, as in
//! `select`'s own.
use super::present::Target;
use super::select::Piece;
use super::tree::{Detail, Kind, NodeId, Tree};
use super::view::View;

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

fn runs(doc: &Tree, id: NodeId, start: u32, end: u32, out: &mut String) {
    for run in doc.runs(id, start as usize, end as usize) {
        let tags = run.tags();
        let href = run.link.and_then(|t| if let Target::Url(url) = t { Some(url) } else { None });
        if let Some(url) = href {
            out.push_str("<a href=\"");
            escape(url, out);
            out.push_str("\">");
        }
        tags.iter().for_each(|tag| *out += &format!("<{tag}>"));
        escape(run.text, out);
        tags.iter().rev().for_each(|tag| *out += &format!("</{tag}>"));
        if href.is_some() {
            out.push_str("</a>");
        }
    }
}

/// The element a Container is, if it is one: turns and sections aren't.
fn tag(doc: &Tree, id: NodeId) -> Option<&'static str> {
    match (doc.kind(id), doc.detail(id)) {
        (_, Detail::List { ordered: true, .. }) => Some("ol"),
        (_, Detail::List { .. }) => Some("ul"),
        (Kind::ListItem, _) => Some("li"),
        (Kind::Quote, _) => Some("blockquote"),
        _ => None,
    }
}

fn block(doc: &Tree, piece: &Piece, out: &mut String) {
    let Piece { id, start, end, .. } = *piece;
    if let Detail::Embed { table: Some(table), .. } = doc.detail(id) {
        out.push_str("<table>");
        for (r, row) in table.rows.iter().enumerate() {
            let cell = if r == 0 { "th" } else { "td" };
            out.push_str("<tr>");
            for c in row {
                *out += &format!("<{cell}>");
                runs(doc, id, c.start, c.start + c.len, out);
                *out += &format!("</{cell}>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</table>");
        return;
    }
    let (open, close) = match (doc.kind(id), doc.level(id)) {
        (Kind::Rule, _) => {
            out.push_str("<hr>");
            return;
        }
        (Kind::Code | Kind::Input | Kind::Log, _) => ("<pre><code>".to_owned(), "</code></pre>".to_owned()),
        (Kind::Heading, level) => (format!("<h{}>", level.clamp(1, 6)), format!("</h{}>", level.clamp(1, 6))),
        _ => ("<p>".to_owned(), "</p>".to_owned()),
    };
    *out += &open;
    runs(doc, id, start, end, out);
    *out += &close;
}

impl View {
    /// The selection as HTML. What a collapsed Container hides is not in it.
    pub fn copy_html(&self, doc: &Tree) -> Option<String> {
        let pieces = self.pieces(doc);
        if pieces.is_empty() {
            return None;
        }
        let mut out = String::new();
        let mut open: Vec<(NodeId, &str)> = vec![];
        for piece in &pieces {
            let mut path = vec![];
            let mut at = doc.parent(piece.id);
            while let Some(id) = at {
                path.extend(tag(doc, id).map(|tag| (id, tag)));
                at = doc.parent(id);
            }
            path.reverse();
            let shared = path.iter().zip(&open).take_while(|(a, b)| a.0 == b.0).count();
            for (_, tag) in open.drain(shared..).rev() {
                out += &format!("</{tag}>");
            }
            for &(id, tag) in &path[shared..] {
                match (tag, doc.item_number(id)) {
                    ("li", Some(number)) => out += &format!("<li value=\"{number}\">"),
                    _ => out += &format!("<{tag}>"),
                }
                open.push((id, tag));
            }
            block(doc, piece, &mut out);
        }
        for (_, tag) in open.into_iter().rev() {
            out += &format!("</{tag}>");
        }
        Some(out)
    }
}
