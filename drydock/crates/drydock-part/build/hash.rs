// What a file and drydock-host must agree on, as a hash. The build script and a test include this.
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use sha2::{Digest, Sha256};

/// A hash of Rust sources that comments and layout do not change.
pub fn rust<'a>(sources: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = Sha256::new();
    for source in sources {
        tokens(source.parse().expect("Rust source"), &mut hash);
        hash.update([0]);
    }
    short(hash)
}
fn tokens(stream: TokenStream, hash: &mut Sha256) {
    let mut trees = stream.into_iter().peekable();
    while let Some(tree) = trees.next() {
        if matches!(&tree, TokenTree::Punct(mark) if mark.as_char() == '#') && trees.next_if(doc).is_some() {
            continue;
        }
        match tree {
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                hash.update(open);
                tokens(group.stream(), hash);
                hash.update(close);
            }
            other => hash.update(other.to_string()),
        }
        hash.update(" ");
    }
}
/// The attribute a doc comment is, after its `#`.
fn doc(tree: &TokenTree) -> bool {
    matches!(tree, TokenTree::Group(group) if group.stream().into_iter().next().is_some_and(|name| name.to_string() == "doc"))
}
/// A hash of a WIT file that comments and layout do not change.
pub fn wit(source: &str) -> String {
    let lines = source.lines().map(|line| line.split("//").next().expect("a first part"));
    let mut hash = Sha256::new();
    lines.flat_map(str::split_whitespace).for_each(|word| hash.update([word, " "].concat()));
    short(hash)
}
fn short(hash: Sha256) -> String {
    format!("{:x}", hash.finalize())[..16].to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_field_changes_the_hash_and_a_comment_does_not() {
        let hash = super::rust(["struct A { a: u8 }"]);
        assert_eq!(hash, super::rust(["/// Documented.\nstruct A {\n    // One.\n    a: u8\n}"]));
        assert_ne!(hash, super::rust(["struct A { a: u8, b: u8 }"]));
        assert_ne!(hash, super::rust(["#[serde(rename = \"b\")] struct A { a: u8 }"]));
        let hash = super::wit("call: func(a: u8);");
        assert_eq!(hash, super::wit("/// Documented.\ncall: func(a: u8);"));
        assert_ne!(hash, super::wit("call: func(a: u8, b: u8);"));
    }
}
