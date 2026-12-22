//! What a crag server may destroy, and the record of what happened on it.
//!
//! - [`Policy::evaluate`] says whether an entry may be destroyed: how long the
//!   core keeps its entries, and the legal holds on them, which always win.
//! - [`Event`] is one line of the audit log. [`page`](page()) makes the feed of
//!   it that log collectors pull, in the Open Cybersecurity Schema Framework,
//!   with a [`Cursor`] to read on from.
//!
//! Every time is in milliseconds since 1970, as in OCSF. Nothing here opens a
//! file or a connection or reads a clock.
//!
//! This is for servers. A program on a device does not link it. The README says
//! how to wire it into `crag serve`.
//!
//! ```
//! use crag_audit::{Entry, Hold, Policy, Scope, Verdict};
//! use std::num::NonZeroU32;
//!
//! # fn main() -> Result<(), crag_audit::Error> {
//! let now = 1_797_926_400_000;
//! let mut policy = Policy {
//!     keep_days: NonZeroU32::new(90),
//!     holds: vec![],
//! };
//! let entry = Entry {
//!     received_at: Some(now - 91 * 86_400_000),
//!     subject: Some("payroll"),
//!     // Who wrote it is not known here.
//!     ..Entry::default()
//! };
//! assert!(matches!(policy.evaluate(&entry, now), Verdict::MayShred { .. }));
//!
//! let on = Scope::Subject("payroll".into());
//! policy.holds.push(Hold::new(on, "Acme v. Initech", "Sarah Lopez", now)?);
//! assert!(matches!(policy.evaluate(&entry, now), Verdict::Keep(_)));
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]

mod event;
mod feed;
mod ocsf;
mod retention;

pub use event::{Action, Actor, Event, Refused};
pub use feed::{page, Cursor, Page, Reader};
pub use retention::{Entry, Hold, Policy, Reason, Scope, Verdict};

/// Compiles and runs the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A hold that does not say what it is on, why, or who placed it.
    #[error("a legal hold needs {0}")]
    Hold(&'static str),
    /// The cursor is not one, or the log does not have the event it stands at:
    /// it is from another server, or from before a backup was restored, or
    /// somebody deleted that event. What the collector missed cannot be told.
    #[error("this log has no event where that cursor stands")]
    Cursor,
    /// This row of the log is not an event of any version.
    #[error("event {0} of the log cannot be read")]
    Row(i64),
}
