//! A value whose `Send` and `Sync` the compiler proves once, where it is built.

use std::ops::{Deref, DerefMut};

/// Holds a `T` behind a trait object, so asking whether the holder is `Send` or `Sync` does not
/// ask it of `T`'s fields.
///
/// Every future that holds a reference to a type makes the compiler prove the type `Sync`, and in
/// an `#[async_trait]` method it keeps none of the answers for the next. For the types that hold
/// the whole daemon this was most of `flotilla-daemon`'s compile time (#5541). Use it for a type
/// that large, held by many async methods.
pub struct Proven<T>(Box<dyn DerefMut<Target = T> + Send + Sync>);

impl<T: Send + Sync + 'static> Proven<T> {
    pub fn new(value: T) -> Self {
        Self(Box::new(Box::new(value)))
    }
}

impl<T> Deref for Proven<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for Proven<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}
