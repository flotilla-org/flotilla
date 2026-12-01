//! The records of an engine kind on the engine's home before its port is installed: every call is
//! refused. The engine holds those kinds; its home's old store holds none of them.

use std::{collections::BTreeMap, marker::PhantomData};

use async_trait::async_trait;
use flotilla_resources::engine_records::{KindRecords, LogPosition, Record, Since};
use futures::stream::BoxStream;

use crate::Resource;

/// Refuses every call for `R`: the engine's home has no port installed for it yet.
pub(crate) struct Uncomposed<R>(PhantomData<fn() -> R>);

impl<R> Default for Uncomposed<R> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<R: Resource> std::fmt::Debug for Uncomposed<R> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("Uncomposed").field(&R::API_PATHS.kind).finish()
    }
}

impl<R: Resource> Uncomposed<R> {
    fn refused<T>(&self) -> Result<T, String> {
        Err(format!("the engine's {} records are not composed on this daemon", R::API_PATHS.kind))
    }
}

#[async_trait]
impl<R: Resource> KindRecords<R> for Uncomposed<R> {
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        Vec::new()
    }

    /// Never: it holds no records, and refuses its changes.
    fn ticks(&self) -> flotilla_resources::engine_records::Ticks {
        flotilla_resources::engine_records::Ticks::AtCommit
    }

    fn home(&self) -> String {
        String::new()
    }

    async fn get(&self, _: &str) -> Result<Option<Record<R>>, String> {
        self.refused()
    }

    async fn list(&self) -> Result<Vec<Record<R>>, String> {
        self.refused()
    }

    async fn sources(&self) -> Result<Vec<Record<R>>, String> {
        self.refused()
    }

    async fn copies(&self, _: &str) -> Result<Vec<Record<R>>, String> {
        self.refused()
    }

    async fn positioned(&self) -> Result<(Vec<Record<R>>, LogPosition), String> {
        self.refused()
    }

    async fn position(&self) -> Result<LogPosition, String> {
        self.refused()
    }

    async fn changed_since(&self, _: &LogPosition) -> Result<Since, String> {
        self.refused()
    }

    async fn apply(
        &self,
        _: &str,
        _: Option<u64>,
        _: &BTreeMap<String, String>,
        _: &BTreeMap<String, String>,
        _: &R::Spec,
    ) -> Result<Record<R>, flotilla_resources::engine_records::WriteError> {
        Ok(self.refused()?)
    }

    async fn set_status(&self, _: &str, _: u64, _: &R::Status) -> Result<Record<R>, flotilla_resources::engine_records::WriteError> {
        Ok(self.refused()?)
    }

    async fn delete(&self, _: &str) -> Result<(), String> {
        self.refused()
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.refused()
    }
}
