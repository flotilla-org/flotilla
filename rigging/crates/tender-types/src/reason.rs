//! Why a publication can't be opened. One type for every client, so a program
//! decides on the reason and shows the words.

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
};

use serde::{Deserialize, Serialize};

use crate::{Fingerprint, PublicationId, UnavailableReason, Unnamed};

/// Why no connection to a publication was opened: nothing was sent to it.
/// Its text says what to do about it.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct CannotOpen {
    pub publication: PublicationId,
    pub reason: Reason,
    /// The instance whose own scope the publication is in, if it is in one; or
    /// the one machine that was asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<Box<Publisher>>,
    /// This instance, once its Tender said who it is, or this program's own key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<Fingerprint>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Publisher {
    pub fingerprint: Fingerprint,
    /// What this instance's Trusted Group calls it; empty when it is no
    /// member, or has no name.
    #[serde(default)]
    pub name: String,
}

impl Display for Publisher {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.name.as_str() {
            "" => f.write_str(&self.fingerprint.0),
            name => write!(f, "{name} ({})", self.fingerprint.0),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[non_exhaustive]
pub enum Reason {
    /// No Tender runs for this account here.
    NoTender {
        detail: String,
    },
    /// No instance that this one reaches offers it the publication. One that
    /// has it and does not admit this instance says no more than that.
    NotPublished,
    /// No route leads to where it is published.
    NoRoute {
        cause: NoRoute,
    },
    Refused {
        by: Refusal,
    },
    /// It takes only callers its publisher's Tender can name, and that Tender
    /// can name none.
    Unnamed {
        cause: Unnamed,
    },
    /// It is reached, and is not being served.
    Unavailable {
        cause: UnavailableReason,
    },
    /// It should open soon with nothing else done.
    TryAgain {
        cause: Passing,
    },
    /// The program's own way to the machine gave no stream.
    NoStream {
        cause: NoStream,
    },
    /// What answered is not the machine asked for. Nothing was asked of it, and
    /// trying again is no remedy.
    WrongMachine {
        /// The key it gave as its own; `None` when that was the right one, and
        /// it did not prove that it holds it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answered: Option<Fingerprint>,
    },
    /// The machine was reached, and gave no answer.
    NoAnswer {
        cause: NoAnswer,
    },
    /// Tender did not say, or said something this version does not read.
    Unknown {
        detail: String,
    },
}

/// Why there is no stream to a machine, as whatever carries them says.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[non_exhaustive]
pub enum NoStream {
    /// What carries them was not reached itself.
    Unreachable { detail: String },
    /// It was, and the machine is not connected to it. So nothing is known of
    /// whether the machine would accept this program's key.
    NotConnected,
    /// It was, and the machine is connected and does not accept this program's
    /// key, or no longer does. Trying again is no remedy until someone there
    /// approves the key.
    NotApproved,
    /// It was, and this key or its fleet has as many connections as it may.
    TooMany,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[non_exhaustive]
pub enum NoAnswer {
    /// The stream ended first.
    Ended { detail: String },
    /// None came in time.
    TooLate,
}

impl Display for NoStream {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable { detail } => write!(f, "the way to it can't be reached ({detail})"),
            Self::NotConnected => f.write_str("it isn't connected"),
            Self::NotApproved => f.write_str("it hasn't approved this device's key"),
            Self::TooMany => f.write_str("there are too many connections through the hub on the way to it"),
        }
    }
}

impl Error for NoStream {}

impl Display for NoAnswer {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended { detail } => write!(f, "the connection ended before it answered ({detail})"),
            Self::TooLate => f.write_str("it did not answer in time"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum NoRoute {
    /// The publisher is not in this instance's Trusted Group.
    NotPaired,
    /// It is, and no live link leads to it.
    NoLink,
    /// Its link fails, as Tender says.
    Failing { detail: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The publisher's Tender does not trust this instance.
    Publisher,
    /// The publication admitted this instance, and no longer does.
    Audience,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Passing {
    /// Tender is still connecting to the publisher.
    Connecting,
    /// Tender lists it as available and nothing answered there: what serves it
    /// is restarting, or has just gone.
    NothingAnswered { detail: String },
}

impl Display for CannotOpen {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let Self { publication, reason, publisher, instance } = self;
        let publisher = publisher.as_ref().map_or_else(|| "its publisher".to_owned(), |publisher| publisher.to_string());
        match reason {
            Reason::NoTender { detail } => write!(
                f,
                "no Tender runs on this machine, and {publication} is reached only through this account's own ({detail}). Start it with \
                 `tender serve`, or its service"
            ),
            Reason::NotPublished => {
                write!(f, "nobody reached from here offers {publication}: it is not published, or does not admit this machine")?;
                instance.as_ref().map_or(Ok(()), |own| write!(f, ", whose fingerprint is {}", own.0))
            }
            Reason::NoRoute { cause: NoRoute::NotPaired } => write!(
                f,
                "no route to {publication}: this machine's Tender is not paired with its publisher's, {publisher}. Pair them with \
                 `tender trust pair`"
            ),
            Reason::NoRoute { cause } => {
                write!(f, "no route to {publication}: this machine's Tender cannot reach {publisher}")?;
                if let NoRoute::Failing { detail } = cause {
                    write!(f, ": {detail}")?;
                }
                f.write_str(". `tender diagnostics` shows its peers")
            }
            Reason::Refused { by: Refusal::Publisher } => {
                write!(f, "refused: {publisher} does not trust this machine")?;
                instance.as_ref().map_or(Ok(()), |own| write!(f, ", whose fingerprint is {}", own.0))
            }
            Reason::Refused { by: Refusal::Audience } => write!(f, "refused: {publication} no longer admits this machine"),
            Reason::Unnamed { cause } => {
                write!(
                    f,
                    "refused: {publication} needs its callers named, and the Tender that publishes it, {publisher}, can't name them: {cause}"
                )
            }
            Reason::Unavailable { cause: UnavailableReason::Withdrawn } => write!(f, "{publication} is withdrawn"),
            Reason::Unavailable { .. } => write!(f, "{publication} is reached, but what it publishes is not running"),
            Reason::TryAgain { cause: Passing::Connecting } => {
                write!(f, "this machine's Tender is still connecting to {publisher}, which publishes {publication}. Try again shortly")
            }
            Reason::TryAgain { cause: Passing::NothingAnswered { detail } } => {
                write!(f, "nothing answered at {publication} just now, though it is published ({detail}). Try again shortly")
            }
            Reason::NoStream { cause } => write!(f, "can't reach {publisher} for {publication}: {cause}"),
            Reason::WrongMachine { answered } => {
                write!(f, "refused: what answered did not prove that it is {publisher}")?;
                answered.as_ref().map_or(Ok(()), |answered| write!(f, ": its key is {}", answered.0))?;
                write!(f, ". It was not asked for {publication}")
            }
            Reason::NoAnswer { cause } => write!(f, "{publisher} was reached for {publication}, and {cause}. Try again shortly"),
            Reason::Unknown { detail } => write!(f, "Tender did not say how {publication} stands: {detail}"),
        }
    }
}

impl Error for CannotOpen {}
