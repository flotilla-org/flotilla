//! Persistent maps and sets whose nodes are counted as they are allocated and freed, whichever
//! clone holds them.

use std::{
    fmt,
    marker::PhantomData,
    sync::Arc,
};

use imbl::{
    shared_ptr::{ArcK, SharedPointerKind},
    GenericOrdMap, GenericOrdSet,
};
use rigging_alloc::held::Figure;

/// Whose nodes these are, over the whole process: a part's name and its figure.
pub trait Trees: 'static {
    fn figure() -> &'static Arc<Figure>;
}

/// Declares a [`Trees`] type and the part its nodes are.
#[macro_export]
macro_rules! trees {
    ($(#[$doc:meta])* $visible:vis $name:ident, $part:literal) => {
        $(#[$doc])*
        $visible struct $name;

        impl $crate::nodes::Trees for $name {
            fn figure() -> &'static ::std::sync::Arc<::rigging_alloc::held::Figure> {
                static FIGURE: ::std::sync::LazyLock<::std::sync::Arc<::rigging_alloc::held::Figure>> =
                    ::std::sync::LazyLock::new(|| ::rigging_alloc::held::Figure::new($part));
                &FIGURE
            }
        }
    };
}

pub type TreeMap<K, V, T> = GenericOrdMap<K, V, Nodes<T>>;
pub type TreeSet<A, T> = GenericOrdSet<A, Nodes<T>>;

/// A shared pointer to a node of `T`'s trees.
pub struct Nodes<T> {
    node: ArcK,
    trees: PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for Nodes<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.node.fmt(formatter)
    }
}

/// What a pointer points to: there is one for each block allocated.
struct Node<V, T: Trees> {
    value: V,
    _counted: Block<V, T>,
}

impl<V: Clone, T: Trees> Clone for Node<V, T> {
    fn clone(&self) -> Self {
        Self::new(self.value.clone())
    }
}

/// Counts the block it is in, from when it is made to when it is dropped. It takes no room.
struct Block<V, T: Trees>(PhantomData<fn() -> (V, T)>);

impl<V, T: Trees> Block<V, T> {
    /// The two counts of references, and the value.
    const BYTES: i64 = size_of::<(usize, usize, V)>() as i64;

    fn new() -> Self {
        T::figure().add(Self::BYTES, 1);
        Self(PhantomData)
    }
}

impl<V, T: Trees> Drop for Block<V, T> {
    fn drop(&mut self) {
        T::figure().add(-Self::BYTES, -1);
    }
}

impl<V, T: Trees> Node<V, T> {
    fn new(value: V) -> Self {
        Self { value, _counted: Block::new() }
    }
}

impl<T> Nodes<T> {
    fn of(node: ArcK) -> Self {
        Self { node, trees: PhantomData }
    }
}

// SAFETY: every method is `ArcK`'s over `Node<V, T>`, the one type a pointer here is made with for a
// given `V`, so `ArcK`'s obligations are met where the caller meets this trait's. A value is only
// reached through the reference `ArcK` gives to its node, and is moved out only by `try_unwrap`.
unsafe impl<T: Trees> SharedPointerKind for Nodes<T> {
    fn new<V>(value: V) -> Self {
        Self::of(ArcK::new(Node::<V, T>::new(value)))
    }

    fn from_box<V>(value: Box<V>) -> Self {
        Self::new(*value)
    }

    unsafe fn as_ptr<V>(&self) -> *const V {
        // SAFETY: as above; the node is alive while `self` is.
        unsafe { &raw const (*self.node.as_ptr::<Node<V, T>>()).value }
    }

    unsafe fn deref<V>(&self) -> &V {
        // SAFETY: as above.
        unsafe { &self.node.deref::<Node<V, T>>().value }
    }

    unsafe fn try_unwrap<V>(self) -> Result<V, Self> {
        // SAFETY: as above.
        unsafe { self.node.try_unwrap::<Node<V, T>>() }.map(|node| node.value).map_err(Self::of)
    }

    unsafe fn get_mut<V>(&mut self) -> Option<&mut V> {
        // SAFETY: as above.
        unsafe { self.node.get_mut::<Node<V, T>>() }.map(|node| &mut node.value)
    }

    unsafe fn make_mut<V: Clone>(&mut self) -> &mut V {
        // SAFETY: as above.
        unsafe { &mut self.node.make_mut::<Node<V, T>>().value }
    }

    unsafe fn strong_count<V>(&self) -> usize {
        // SAFETY: as above.
        unsafe { self.node.strong_count::<Node<V, T>>() }
    }

    unsafe fn clone<V>(&self) -> Self {
        // SAFETY: as above.
        Self::of(unsafe { self.node.clone::<Node<V, T>>() })
    }

    unsafe fn drop<V>(&mut self) {
        // SAFETY: as above; the caller drops each pointer once.
        unsafe { self.node.drop::<Node<V, T>>() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    trees!(Tested, "tested trees");

    fn bytes() -> i64 {
        let parts = rigging_alloc::held::report().parts;
        parts.iter().find(|part| part.name == "tested trees").map_or(0, |part| part.bytes)
    }

    // Behaviour: the figure is what the allocator holds for the trees, whichever of the clones that
    // share nodes are dropped, in whatever order.
    #[test]
    fn nodes_are_counted_while_any_clone_holds_them() {
        let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
        Tested::figure();
        let (start, counted) = (live(), bytes());
        let mut map: TreeMap<u64, u64, Tested> = TreeMap::new();
        let mut set: TreeSet<u32, Tested> = TreeSet::new();
        let mut kept = Vec::with_capacity(64);
        for at in 0..4000_u64 {
            let key = at.wrapping_mul(0x9e37_79b9_7f4a_7c15) % 3001;
            if at % 3 == 0 {
                map.remove(&key);
            } else {
                map.insert(key, at);
                set.insert(key as u32);
            }
            if at % 100 == 0 {
                kept.push(map.clone());
            }
            if at % 700 == 0 {
                kept.truncate(1);
            }
            if at % 50 == 0 {
                assert_eq!(bytes() - counted, live() - start - (64 * size_of_val(&map)) as i64, "after {at}");
            }
        }
        assert!(bytes() > counted + 50_000);
        drop((map, set, kept));
        assert_eq!((bytes(), live()), (counted, start));
    }
}
