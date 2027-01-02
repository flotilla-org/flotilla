//! A request's body, all of it arrived before any is passed on, and readable again: a small one in
//! memory, a larger one in an unnamed file on disk.
use crate::Error;
use axum::body::{Body, HttpBody};
use drydock_protocol::ProtocolError;
use drydock_provider::{Bytes, Content, PIECE, Pieces, Source};
use futures::{StreamExt, stream};
use std::{fs::File, io, sync::Arc};
use tokio::{io::AsyncWriteExt, task::spawn_blocking};

struct Spooled(Arc<File>);

/// All of `body`, or an error if it is cut off or longer than `limit`.
pub(crate) async fn whole(body: Body, limit: u64) -> Result<Content, Error> {
    let refused = || Error::InvalidRequest(format!("file body unreadable or over {limit} bytes"));
    if body.size_hint().lower() > limit {
        return Err(refused());
    }
    let unkept = |error: io::Error| ProtocolError::unavailable(format!("the file could not be kept on disk: {error}"), None);
    let (mut pieces, mut start, mut length) = (body.into_data_stream(), Vec::new(), 0);
    let mut file: Option<tokio::fs::File> = None;
    while let Some(piece) = pieces.next().await {
        let piece = piece.map_err(|_| refused())?;
        length += piece.len() as u64;
        if length > limit {
            return Err(refused());
        }
        if let Some(file) = &mut file {
            file.write_all(&piece).await.map_err(unkept)?;
        } else if start.len() + piece.len() <= PIECE {
            start.extend_from_slice(&piece);
        } else {
            let made = spawn_blocking(unnamed).await.map_err(io::Error::from).flatten().map_err(unkept)?;
            let file = file.insert(tokio::fs::File::from_std(made));
            file.write_all(&std::mem::take(&mut start)).await.map_err(unkept)?;
            file.write_all(&piece).await.map_err(unkept)?;
        }
    }
    let Some(mut file) = file else { return Ok(start.into()) };
    file.flush().await.map_err(unkept)?;
    Ok(Content::read_from(Arc::new(Spooled(Arc::new(file.into_std().await))), length))
}
/// In the folder `TMPDIR` names; else, on Unix, in the one for large files, since /tmp can be memory.
fn unnamed() -> io::Result<File> {
    #[cfg(unix)]
    if std::env::var_os("TMPDIR").is_none()
        && let Ok(file) = tempfile::tempfile_in("/var/tmp")
    {
        return Ok(file);
    }
    tempfile::tempfile()
}
fn read_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, bytes, at);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, bytes, at);
}
#[async_trait::async_trait]
impl Source for Spooled {
    async fn read(&self, start: u64, _: u64) -> io::Result<Pieces> {
        Ok(Box::pin(stream::try_unfold((self.0.clone(), start), |(file, at)| async move {
            let (file, bytes) = spawn_blocking(move || {
                let mut bytes = vec![0; PIECE];
                let read = read_at(&file, &mut bytes, at)?;
                bytes.truncate(read);
                io::Result::Ok((file, Bytes::from(bytes)))
            })
            .await??;
            let next = at + bytes.len() as u64;
            Ok((!bytes.is_empty()).then_some((bytes, (file, next))))
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_body_is_kept_whole_or_refused() {
        let bytes: Vec<u8> = (0..3 * PIECE + 5).map(|at| at as u8).collect();
        let pieces = |cut: bool| {
            let pieces = bytes.chunks(1000).map(|piece| Ok(Bytes::copy_from_slice(piece)));
            Body::from_stream(stream::iter(pieces.chain(cut.then(|| Err(io::Error::other("cut off")))).collect::<Vec<_>>()))
        };
        let length = bytes.len() as u64;
        let content = whole(pieces(false), length).await.unwrap();
        for _ in 0..2 {
            assert!(content.whole().await.unwrap() == bytes);
        }
        assert!(content.slice(PIECE as u64 - 1..length - 1).whole().await.unwrap() == bytes[PIECE - 1..bytes.len() - 1]);
        for (body, limit) in [(pieces(false), length - 1), (pieces(true), length), (Body::from(bytes.clone()), length - 1)] {
            assert!(matches!(whole(body, limit).await, Err(Error::InvalidRequest(_))));
        }
        let small = whole(Body::from_stream(stream::iter([io::Result::Ok("a"), Ok("b")])), 2).await.unwrap();
        assert_eq!(small.bytes().unwrap(), "ab");
    }
}
