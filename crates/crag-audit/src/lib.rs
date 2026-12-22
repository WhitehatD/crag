//! What a crag server may destroy, and the record of what happened on it.
//!
//! - [`Policy::evaluate`] says whether an entry may be destroyed: how long the
//!   core keeps its entries, and the legal holds on them, which always win.
//! - [`Event`] is one line of the audit log. [`Event::to_ocsf`] gives it in
//!   the Open Cybersecurity Schema Framework, which log collectors know, and
//!   [`page`] makes the feed they pull, with a [`Cursor`] to read on from.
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
//!     received_at: now - 91 * 86_400_000,
//!     subject: Some("payroll"),
//!     writer: &["emily"],
//! };
//! assert!(matches!(policy.evaluate(&entry, now), Verdict::MayShred { .. }));
//!
//! let on = Scope::Subject("payroll".into());
//! policy.holds.push(Hold::new(on, "Acme v. Initech", "sarah", now)?);
//! assert!(matches!(policy.evaluate(&entry, now), Verdict::Keep(_)));
//! # Ok(()) }
//! ```

#![forbid(unsafe_code)]

mod event;
mod feed;
mod ocsf;
mod retention;

pub use event::{Action, Actor, Event};
pub use feed::{page, Cursor, Page};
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
    #[error("that is not a cursor this server gave")]
    Cursor,
}
