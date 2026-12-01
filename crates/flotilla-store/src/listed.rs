//! A listing a periodic reader holds, read again only once its collection has moved.

use std::sync::Arc;

use crate::{
    error::ResourceError,
    kind_ports::KindListed,
    resource::{Resource, ResourceObject},
};

/// The objects of one collection as last listed, and the position they were listed at. A reader
/// on a timer reads the position each tick, which decodes nothing, and lists only when it moved.
pub struct Listed<T: Resource> {
    position: Option<String>,
    items: Arc<[ResourceObject<T>]>,
}

impl<T: Resource> Default for Listed<T> {
    fn default() -> Self {
        Self { position: None, items: Arc::from([]) }
    }
}

impl<T: Resource> Listed<T> {
    /// This home's own objects of `records`, listed again only if their position moved since the
    /// last listing.
    pub async fn read(&mut self, records: &dyn KindListed<T>, namespace: &str) -> Result<Arc<[ResourceObject<T>]>, ResourceError> {
        let position = records.position().await?;
        if self.position.as_deref() != Some(position.as_str()) {
            // Positioned before the list reads, so a change it already holds lists it again once
            // more, never misses one.
            self.items = records.local(namespace).await?.into();
            self.position = Some(position);
        }
        Ok(Arc::clone(&self.items))
    }
}
