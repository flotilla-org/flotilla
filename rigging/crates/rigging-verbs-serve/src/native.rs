//! The handler a native verb implements, and the same handler with its parameter type erased so
//! one catalog holds every verb.
use std::any::Any;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::{Row, Service, Verb, VerbDeclaration};

/// One subject a verb runs on: its address and its current row.
#[derive(Debug, Clone)]
pub struct Subject<A> {
    pub address: A,
    pub row: Row,
}

/// One run of a verb, as the route calls it.
pub struct Call<'a, S: Service> {
    /// The resolved caller: the principal acting.
    pub caller: &'a S::Caller,
    /// Every subject of this run: one under `picks: one` and `each`, all of them under `set`.
    pub subjects: &'a [Subject<S::Address>],
    /// The caller's invocation id, for a verb that takes it into its effect.
    pub invocation: &'a str,
}

impl<S: Service> Clone for Call<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Service> Copy for Call<'_, S> {}

/// Why a run did not answer: the operation refused it, with its reason, or it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The operation declined, as policy would: the subject's `refused` outcome.
    Refused(String),
    /// [`Failure::Refused`], with what a program can act on beside the reason: the outcome's `detail`.
    RefusedWith { reason: String, detail: Value },
    /// Something went wrong: the subject's `failed` outcome.
    Failed(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for Failure {
    fn from(error: &str) -> Self {
        Self::Failed(error.to_owned())
    }
}

/// A native verb, called by the route once per subject (`one`, `each`) or once with every
/// subject (`set`). Its parameters arrive deserialized into the type that declares it.
#[async_trait]
pub trait NativeVerb: Send + Sync + 'static {
    /// The parameter struct whose `#[derive(Verb)]` is the verb's declaration.
    type Params: Verb + DeserializeOwned + Send + Sync + 'static;

    /// Runs the verb. `Ok` is the verb's answer to the caller, `Err` why it refused or failed.
    async fn run(&self, call: Call<'_, <Self::Params as Verb>::Service>, params: &Self::Params) -> Result<Option<Value>, Failure>;
}

/// A verb's deserialized parameters, their type erased so one catalog holds every verb.
pub type Params = Box<dyn Any + Send + Sync>;

/// A native verb with its parameter type erased, as a registry and the catalog hold it.
#[async_trait]
pub trait Handler<S: Service>: Send + Sync {
    fn declaration(&self) -> VerbDeclaration<S::Terms>;

    /// The request's parameters as the verb's own type; `Err` is why they do not deserialize.
    fn params(&self, params: Map<String, Value>) -> Result<Params, String>;

    /// Runs the verb on parameters [`Handler::params`] made.
    async fn run(&self, call: Call<'_, S>, params: &Params) -> Result<Option<Value>, Failure>;
}

#[async_trait]
impl<S: Service, V: NativeVerb<Params: Verb<Service = S>>> Handler<S> for V {
    fn declaration(&self) -> VerbDeclaration<S::Terms> {
        V::Params::declaration()
    }

    fn params(&self, params: Map<String, Value>) -> Result<Params, String> {
        serde_json::from_value::<V::Params>(Value::Object(params))
            .map(|params| Box::new(params) as Params)
            .map_err(|error| error.to_string())
    }

    async fn run(&self, call: Call<'_, S>, params: &Params) -> Result<Option<Value>, Failure> {
        let params = params.downcast_ref::<V::Params>().ok_or("the parameters are another verb's")?;
        NativeVerb::run(self, call, params).await
    }
}
