//! One file as a tar, for the vendors that take an upload as one.
use crate::module::{Content, Result};
use drydock_protocol::ProtocolError;
use std::{ffi::OsStr, io};
use tar::{Builder, EntryType, Header};

const BLOCK: u64 = 512;

/// A tar that holds `content` alone, as `name`. `header` is an empty one of the format to write.
pub fn of_file(mut header: Header, name: &OsStr, mode: u32, content: Content) -> Result<Content> {
    header.set_size(content.length());
    header.set_mode(mode);
    header.set_entry_type(EntryType::Regular);
    let mut before = Builder::new(Vec::new());
    // The builder writes the header, with an entry of its own for a long name. The file follows here.
    before
        .append_data(&mut header, name, io::empty())
        .map_err(|error| ProtocolError::Internal { reason: "the upload's tar did not build".into(), provider_error: error.to_string() })?;
    let padding = content.length().next_multiple_of(BLOCK) - content.length();
    // Two empty blocks end a tar.
    let after = vec![0; (padding + 2 * BLOCK) as usize];
    Ok(Content::from(before.get_ref().clone()).then(content).then(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_is_what_the_builder_writes() {
        for (header, name) in
            [(Header::new_gnu(), "tool".to_owned()), (Header::new_ustar(), "tool".into()), (Header::new_gnu(), "n".repeat(150))]
        {
            for length in [0, 1, 511, 512, 513, 100_000] {
                let (content, mut whole) = (vec![7; length], Builder::new(Vec::new()));
                let mut same = header.clone();
                same.set_size(length as u64);
                same.set_mode(0o750);
                same.set_entry_type(EntryType::Regular);
                whole.append_data(&mut same, &name, &content[..]).unwrap();
                let made = of_file(header.clone(), OsStr::new(&name), 0o750, content.into()).unwrap();
                assert!(made.whole().await.unwrap() == whole.into_inner().unwrap(), "{name}: {length}");
            }
        }
    }
}
