//! A pinned file read back, as it was and after it has changed.
use std::{fs, io, path::Path};

use futures::{StreamExt, TryStreamExt};
use rigging_pinned_file::{Changed, END, PIECE, PinnedFile};
use sha2::{Digest, Sha256};

fn bytes(length: usize) -> Vec<u8> {
    (0..length as u64).map(|at| (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as u8).collect()
}

fn written(directory: &Path, contents: &[u8]) -> PinnedFile {
    let path = directory.join("file");
    fs::write(&path, contents).unwrap();
    PinnedFile::new(path)
}

/// What a read from `start` gives before it ends, and the error that ended it.
async fn read(file: &PinnedFile, start: u64) -> (Vec<u8>, Option<io::Error>) {
    let mut pieces = file.read_from(start).await.unwrap();
    let mut given = Vec::new();
    while let Some(piece) = pieces.next().await {
        match piece {
            Ok(piece) => given.extend_from_slice(&piece),
            Err(error) => {
                assert!(pieces.next().await.is_none(), "nothing follows an error");
                return (given, Some(error));
            }
        }
    }
    (given, None)
}

// Any file, read from any place in it: the rest of its bytes, in pieces no larger than PIECE, with
// what remains counted down; and from past its end, an error.
#[hegel::test]
fn a_file_is_read_from_any_place(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let edge = tc.draw(gs::integers::<usize>().min_value(0).max_value(3)) * PIECE;
    let length = (edge + tc.draw(gs::integers::<usize>().min_value(0).max_value(3))).saturating_sub(1);
    let start = tc.draw(gs::integers::<usize>().min_value(0).max_value(length));
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let contents = bytes(length);
        let file = written(directory.path(), &contents);
        assert_eq!(file.contents().await.unwrap().length(), length as u64);
        assert_eq!(file.contents().await.unwrap().sha256(), format!("{:x}", Sha256::digest(&contents)));
        assert!(file.contents().await.unwrap().end() == &contents[length.saturating_sub(END)..]);
        let mut pieces = file.read_from(start as u64).await.unwrap();
        let mut at = start;
        loop {
            assert_eq!(pieces.remaining(), (length - at) as u64);
            let Some(piece) = pieces.try_next().await.unwrap() else { break };
            assert!(!piece.is_empty() && piece.len() <= PIECE);
            assert!(piece == contents[at..at + piece.len()]);
            at += piece.len();
        }
        assert_eq!(at, length);
        assert_eq!(file.read_from(length as u64 + 1).await.err().unwrap().kind(), io::ErrorKind::InvalidInput);
    });
}

// A file changed after it was first read gives only bytes it had then, and says that it changed:
// replaced, rewritten in place, cut short, made longer or removed. Its contents stay known.
#[tokio::test]
async fn a_changed_file_gives_no_other_bytes() {
    let contents = bytes(3 * PIECE + 5);
    let mut rewritten = contents.clone();
    rewritten[PIECE + 7] ^= 1;
    let longer = [contents.as_slice(), b"more"].concat();
    let changes: [(&str, Option<&[u8]>, usize); 5] = [
        ("replaced", Some(&[7; 3 * PIECE + 5]), 0),
        ("rewritten", Some(&rewritten), PIECE),
        ("shorter", Some(&contents[..PIECE]), 0),
        ("longer", Some(&longer), 0),
        ("removed", None, 0),
    ];
    for (name, now, still_read) in changes {
        let directory = tempfile::tempdir().unwrap();
        let file = written(directory.path(), &contents);
        let sha256 = file.contents().await.unwrap().sha256().to_owned();
        match now {
            Some(now) => {
                let other = directory.path().join("other");
                fs::write(&other, now).unwrap();
                fs::rename(other, file.path()).unwrap();
            }
            None => fs::remove_file(file.path()).unwrap(),
        }
        let (given, error) = read(&file, 0).await;
        let error = error.unwrap_or_else(|| panic!("{name}: the read ended well"));
        assert!(given == contents[..still_read], "{name}: {} bytes given", given.len());
        assert!(Changed::is(&error) && error.kind() == io::ErrorKind::InvalidData, "{name}: {error:?}");
        assert!(error.to_string().contains(&sha256), "{name}: {error}");
        assert_eq!(file.contents().await.unwrap().sha256(), sha256, "{name}");
    }
}

// A file cut short or rewritten while it is being read ends that read there.
#[tokio::test]
async fn a_file_that_changes_during_a_read_ends_it() {
    let contents = bytes(3 * PIECE);
    for now in [&contents[..PIECE + 1], &[7; 3 * PIECE]] {
        let directory = tempfile::tempdir().unwrap();
        let file = written(directory.path(), &contents);
        let mut pieces = file.read_from(0).await.unwrap();
        assert!(pieces.try_next().await.unwrap().unwrap() == contents[..PIECE]);
        fs::write(file.path(), now).unwrap();
        assert!(Changed::is(&pieces.try_next().await.unwrap_err()));
    }
}

// A file that could not be read is read again when it is next asked for, and not known until then.
#[tokio::test]
async fn a_missing_file_is_pinned_once_it_is_there() {
    let directory = tempfile::tempdir().unwrap();
    let file = PinnedFile::new(directory.path().join("file"));
    let error = file.contents().await.err().unwrap();
    assert!(error.kind() == io::ErrorKind::NotFound && !Changed::is(&error), "{error}");
    fs::write(file.path(), b"here").unwrap();
    assert_eq!(read(&file.clone(), 1).await.0, b"ere");
}
