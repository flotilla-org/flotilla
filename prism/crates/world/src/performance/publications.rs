//! Small typed records exchanged by components within a simulation tick.
//! The Rust type is the local key. Use a newtype for a distinct channel.
//! This is deliberately not a wire format.
use std::any::Any;

trait Record: Any + Send + Sync {
    fn copy_into(&self, slot: &mut Box<dyn Record>);
    fn duplicate(&self) -> Box<dyn Record>;
}
impl<T: Any + Send + Sync + Clone> Record for T {
    fn copy_into(&self, slot: &mut Box<dyn Record>) {
        if let Some(old) = (slot.as_mut() as &mut dyn Any).downcast_mut::<T>() {
            old.clone_from(self);
        } else {
            *slot = self.duplicate();
        }
    }
    fn duplicate(&self) -> Box<dyn Record> {
        Box::new(self.clone())
    }
}

#[derive(Default)]
pub struct Publications {
    slots: Vec<(bool, Box<dyn Record>)>,
}

impl Publications {
    pub(super) const fn empty() -> Self {
        Self { slots: Vec::new() }
    }

    /// Fill a missed observation from the preceding one, retaining per-slot storage.
    pub(super) fn hold(&mut self, source: &Self) {
        self.slots.truncate(source.slots.len());
        for (i, (live, record)) in source.slots.iter().enumerate() {
            if let Some((active, slot)) = self.slots.get_mut(i) {
                *active = *live;
                record.as_ref().copy_into(slot);
            } else {
                self.slots.push((*live, record.as_ref().duplicate()));
            }
        }
    }

    pub(super) fn reset(&mut self) {
        for (live, _) in &mut self.slots {
            *live = false;
        }
    }

    pub fn get<T: Any>(&self) -> Option<&T> {
        self.slots
            .iter()
            .filter(|(live, _)| *live)
            .find_map(|(_, v)| (v.as_ref() as &dyn Any).downcast_ref())
    }

    /// Reuse a slot across ticks. Missing publications never carry over.
    pub fn publish<T: Clone + Send + Sync + 'static>(&mut self, value: T) {
        self.slot(|| value, true);
    }

    pub fn edit<T: Default + Clone + Send + Sync + 'static>(&mut self) -> &mut T {
        self.slot(T::default, false)
    }

    fn slot<T: Clone + Send + Sync + 'static>(
        &mut self,
        init: impl FnOnce() -> T,
        replace: bool,
    ) -> &mut T {
        let existing = self
            .slots
            .iter()
            .position(|(_, v)| (v.as_ref() as &dyn Any).is::<T>());
        if let Some(i) = existing {
            let (live, v) = &mut self.slots[i];
            let value = (v.as_mut() as &mut dyn Any).downcast_mut::<T>().unwrap();
            if replace || !*live {
                *value = init();
                *live = true;
            }
            return value;
        }
        self.slots.push((true, Box::new(init())));
        (self.slots.last_mut().unwrap().1.as_mut() as &mut dyn Any)
            .downcast_mut()
            .unwrap()
    }
}
