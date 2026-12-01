//! A value whose kinds are read through an engine's read surface, held with that engine: the
//! surface's ports are late handles, which serve only while the engine lives.

use flotilla_provisioning_testkit::EngineReads;

pub struct Served<T> {
    value: T,
    _engine: EngineReads,
}

impl<T> Served<T> {
    pub fn holding(value: T, engine: EngineReads) -> Self {
        Self { value, _engine: engine }
    }
}

impl<T> std::ops::Deref for Served<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}
