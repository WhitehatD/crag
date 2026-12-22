//! The readers. crag opens the thing and looks; asking is not executing.
//!
//! Every reader returns one of three outcomes and never a verdict:
//!
//! * `found` — the read happened. An EMPTY reply is still a reply: the thing was
//!   opened and said nothing matching. That is an answer, not a failure.
//! * `missing` — the binding was reachable and the target is not there. Positive
//!   evidence of absence.
//! * `unreachable` — no vantage. A repo you do not have can never make a claim
//!   false here.
//!
//! Reachability is settled BEFORE existence, everywhere. "I could not look" and
//! "I looked and it is gone" are different facts and collapsing them is how a
//! memory system starts lying.

pub mod checkout;
pub mod git;
pub mod gitdir;
pub mod redact;
pub mod tool_log;
