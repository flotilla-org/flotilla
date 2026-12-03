//! Who may write a record. Each kind declares its owner rule ([`Ownership`]); one resolver
//! ([`Owners`]) applies the rule to the replicated records, and call sites ask only it. The
//! refusal a writer anywhere else meets is generated from the same declaration.

use flotilla_address::{Address, Kind};

/// Which home writes a kind's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerRule {
    /// The home that holds it; a record placed under a host is held there.
    Home,
    /// The elected observer of its forge source.
    SourceObserver,
}

/// Who writes a kind's records at their owner, when the resource commands do not, and what a
/// person does instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Writer {
    pub by: &'static str,
    pub instead: &'static str,
}

/// One kind's owner declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ownership {
    pub kind: &'static str,
    pub rule: OwnerRule,
    /// `None` when the resource commands write the records at their owner.
    pub writer: Option<Writer>,
}

impl Ownership {
    /// A kind the resource commands write at each record's home.
    pub const fn home(kind: &'static str) -> Self {
        Self { kind, rule: OwnerRule::Home, writer: None }
    }

    /// A kind observed from forge sources: the resource commands write it at its source's observer.
    pub const fn observed(kind: &'static str) -> Self {
        Self { kind, rule: OwnerRule::SourceObserver, writer: None }
    }

    /// A kind written only by `by` at the owner `rule` names; a person does `instead`.
    pub const fn written_by(kind: &'static str, rule: OwnerRule, by: &'static str, instead: &'static str) -> Self {
        Self { kind, rule, writer: Some(Writer { by, instead }) }
    }

    /// Whether the resource commands write the kind's records at their owner.
    pub fn commands_write(&self) -> bool {
        self.writer.is_none()
    }

    /// Why a write of record `name` is refused anywhere but at `owners`; owners not known when
    /// empty.
    pub fn refusal(&self, name: &str, owners: &[&str]) -> String {
        let kind = self.kind;
        let named = owners.iter().map(|owner| format!(" `{owner}`")).collect::<Vec<_>>().join(",");
        let at = if named.is_empty() { named.clone() } else { format!(" at{named}") };
        match (self.writer, self.rule) {
            (Some(Writer { by, instead }), _) => format!("{kind} {name} is written only by {by}{at}; {instead}"),
            (None, OwnerRule::Home) => format!("{kind} {name} is written only at its home{named}"),
            (None, OwnerRule::SourceObserver) => format!("{kind} {name} is written only by its forge source's observer{at}"),
        }
    }
}

/// What a record's owner is resolved from.
#[derive(Debug, Clone, Copy)]
pub enum Subject<'a> {
    /// The record's address, or the address of the forge repository it belongs to.
    Address(&'a Address),
    /// A forge source as records store it.
    Source { service: &'a str, scope: &'a str },
}

/// The one resolver of owners: which home writes a kind's record about a subject, as the
/// replicated records say.
#[async_trait::async_trait]
pub trait Owners: Send + Sync + std::fmt::Debug {
    /// The home that writes `ownership`'s record about `subject`; `None` when no home is known to.
    async fn owner(&self, ownership: &Ownership, subject: Subject<'_>) -> Result<Option<String>, String>;
}

/// The home a subject placed under a host is held at: that host.
pub fn placed_home(subject: &Address) -> Option<&str> {
    subject.get(Kind::Host)
}

/// [`Owners`] installed once the daemon that resolves them is composed, after the records that
/// consult them are opened. Before then no owner can be resolved.
#[derive(Debug, Default)]
pub struct LateOwners(std::sync::OnceLock<std::sync::Arc<dyn Owners>>);

impl LateOwners {
    pub fn install(&self, owners: std::sync::Arc<dyn Owners>) -> Result<(), String> {
        self.0.set(owners).map_err(|_| "the owners are already installed".to_owned())
    }
}

#[async_trait::async_trait]
impl Owners for LateOwners {
    async fn owner(&self, ownership: &Ownership, subject: Subject<'_>) -> Result<Option<String>, String> {
        match self.0.get() {
            Some(owners) => owners.owner(ownership, subject).await,
            None => Err(format!("the owners of {} records are not known yet", ownership.kind)),
        }
    }
}
