//! A retained representation independent of transport.
use std::{path::Path, sync::Arc};

#[cfg(feature = "local-images")]
use crate::{local_image::LocalImage, packet::ImageFile};

#[derive(Debug)]
pub enum ImageBacking {
    Bytes(Vec<u8>),
    #[cfg(feature = "local-images")]
    Local(LocalImage),
}
impl ImageBacking {
    pub fn capture(bytes: &[u8]) -> Self {
        #[cfg(feature = "local-images")]
        if let Ok(file) = LocalImage::create(bytes) {
            return Self::Local(file);
        }
        Self::Bytes(bytes.to_vec())
    }
    /// Keep the local file a daemon on this machine offered.
    #[cfg(feature = "local-images")]
    pub fn acquire(file: &ImageFile) -> Option<Self> {
        LocalImage::acquire(Path::new(&file.path), usize::try_from(file.len).ok()?).ok().map(Self::Local)
    }
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            #[cfg(feature = "local-images")]
            Self::Local(file) => file.bytes(),
        }
    }
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Bytes(_) => None,
            #[cfg(feature = "local-images")]
            Self::Local(file) => Some(file.path()),
        }
    }
}

#[derive(Debug)]
pub struct RetainedImage {
    pub image_id: u32,
    pub generation: u64,
    pub backing: ImageBacking,
}
impl RetainedImage {
    pub fn from_owned(image: crate::provider::TerminalImageBytes) -> Arc<Self> {
        Arc::new(Self { image_id: image.image_id, generation: image.generation, backing: ImageBacking::capture(&image.bytes) })
    }
    pub fn bytes(&self) -> &[u8] {
        self.backing.bytes()
    }
}
