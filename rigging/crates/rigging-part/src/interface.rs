//! What a file was built for, written in it as text. It is found by reading the file's bytes, so a
//! file built for something else is refused before any of it runs.

#[doc(hidden)]
pub const START: &str = "<rigging-part interface: ";
#[doc(hidden)]
pub const END: &str = " :interface rigging-part>";
/// Longer than any interface's name.
const LONGEST: usize = 1024;

/// Writes into the file what it was built for. Used once in a file, by the macros that make one.
#[macro_export]
macro_rules! interface {
    ($interface:expr) => {
        const _: () = {
            const TEXT: &[&str] = &["<rigging-part interface: ", $interface, " :interface rigging-part>"];
            const LENGTH: usize = TEXT[0].len() + TEXT[1].len() + TEXT[2].len();
            // A library exports it: Microsoft's linker drops what nothing refers to, `#[used]` or not.
            #[used]
            #[cfg_attr(not(target_family = "wasm"), unsafe(no_mangle))]
            pub static RIGGING_PART_INTERFACE: [u8; LENGTH] = {
                let mut written = [0; LENGTH];
                let (mut part, mut at) = (0, 0);
                while part < TEXT.len() {
                    let mut i = 0;
                    while i < TEXT[part].len() {
                        written[at] = TEXT[part].as_bytes()[i];
                        at += 1;
                        i += 1;
                    }
                    part += 1;
                }
                written
            };
        };
    };
}

/// What `file`'s bytes say it was built for.
pub fn built_for(file: &[u8]) -> Option<&str> {
    let mut rest = file;
    // This crate's own copy of START may be in the file too, with no END near it.
    while let Some(at) = find(rest, START.as_bytes()) {
        rest = &rest[at + START.len()..];
        let near = &rest[..rest.len().min(LONGEST)];
        if let Some(end) = find(near, END.as_bytes())
            && let Ok(text) = std::str::from_utf8(&near[..end])
            && !text.contains(START)
        {
            return Some(text);
        }
    }
    None
}
fn find(bytes: &[u8], text: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = bytes[from..].iter().position(|b| *b == text[0]) {
        from += at;
        if bytes[from..].starts_with(text) {
            return Some(from);
        }
        from += 1;
    }
    None
}

/// Refuses a file built for another interface, naming both.
pub fn check(file: &[u8], ours: &str) -> Result<(), String> {
    match built_for(file) {
        Some(theirs) if theirs == ours => Ok(()),
        Some(theirs) => Err(format!("the file is built for \"{theirs}\", and this program takes \"{ours}\"")),
        None => Err(format!("the file does not say what it is built for, and this program takes \"{ours}\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mismatch_names_both_sides() {
        let file =
            |text: &str| [b"\x7fELF".as_slice(), START.as_bytes(), b"\0\xff", START.as_bytes(), text.as_bytes(), END.as_bytes()].concat();
        assert_eq!(built_for(&file("a 1")), Some("a 1"));
        check(&file("a 1"), "a 1").unwrap();
        let error = check(&file("a 1"), "a 2").unwrap_err();
        assert!(error.contains("\"a 1\"") && error.contains("\"a 2\""), "{error}");
        assert!(check(b"\x7fELF", "a 2").unwrap_err().contains("does not say"));
    }
}
