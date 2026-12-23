use super::*;

fn path(source: Option<Source>) -> Option<Vec<u8>> {
    match source {
        Some(Source::File(path) | Source::Folder(path)) => Some(path.path().collect()),
        _ => None,
    }
}

#[test]
fn a_files_expression_names_it_again_whatever_its_path_is() {
    let every_byte: Vec<u8> = (0..=u8::MAX).collect();
    for wanted in [b"/a b/c.txt".as_slice(), br"C:\new\table.md", b"\"", b"\\", b"", &every_byte] {
        let written: Vec<u8> = file(wanted).collect();
        assert!(matches!(read(&written), Some(Source::File(_))));
        assert_eq!(path(read(&written)).as_deref(), Some(wanted));
    }
    // Files already saved hold this text.
    let saved: Vec<u8> = file(b"/a \"b\"\t\x1b.c").collect();
    assert_eq!(saved, b"file:\"/a \\\"b\\\"\\t\x1b.c\".data");
}

#[test]
fn an_expression_names_a_source_or_nothing() {
    assert_eq!(read(b"query:output"), Some(Source::Query(b"output")));
    assert_eq!(read(b" query:commands "), Some(Source::Query(b"commands")));
    assert_eq!(path(read(b"file:\"/a\"")), Some(b"/a".to_vec()));
    assert!(matches!(read(b"folder:\"/a\""), Some(Source::Folder(_))));
    for nothing in [
        "",
        "output",
        "1 + 1",
        "query:",
        "query:commands, query:themes",
        "query:config.$1f",
        "file:",
        "file:/a",
        "file:\"/a",
        "file:\"/a\\\"",
        "file:\"/a\".data[0]",
        "make test",
    ] {
        assert_eq!(read(nothing.as_bytes()), None, "{nothing}");
    }
}
