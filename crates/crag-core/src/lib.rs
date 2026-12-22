//! crag-core — the ledger of questions asked about the world, the readers that
//! ask them again, and the replies that came back.
//!
//! A check reads the world and records the reply verbatim. Two things are
//! derived from what it recorded, and nothing else: whether the world looks as
//! it did last time ([`reply::State`]), and whether the claim holds
//! ([`verdict::Verdict`]) — a pure function of the latest reading, the check's
//! kind and its declared polarity ([`spec::Expect`]), the same for every check.
//! crag reads, or the agent answers and crag keeps the answer.
//!
//! Three capabilities this crate deliberately does not have:
//!
//! * it never runs a command a note supplied — that is the agent's
//! * it never decides a judgment — that is the agent's; crag owns no model
//! * it never weighs anything: every verdict is one table, in `verdict.rs`

// What a check asks, the text it belongs to, what one read produced, and
// whether the claim holds of it.
pub mod source;
pub mod text;
pub mod words;

// How crag looks at the world: files, config, git, the past, ports, http,
// and the tool log a session left behind.
pub mod read;

// The ledger: its shape, its queries, and the one way an answer is written.
pub mod store;

// Everything a session saw, appended as it happens and never edited.
pub mod observe;

// What agents kept of their sessions before crag was attached: one reader
// per agent, and the ledger's side of bringing it in.
pub mod import;

// What later notes declared about a note.
pub mod later;

// The references line every saved note carries, recorded as exact edges.
pub mod refs;

/// Where a note was saved: the tool and the session.
pub mod origin;

/// Memory cores: the named memory each note belongs to, and `.crag/core`.
pub mod cores;

// The signed record: the ledger's key, the entries, and the notes tables as a
// view of them.
pub mod record;

// The key a note's saving agent names what it is about by.
pub mod subject;

// The files a note declares, and what git says of each since its save.
pub mod files;

// Notes, recall by words and by meaning, and the leaked tool-call markup a
// story is refused for.
pub mod recall;

// The instruction-file loop: find, split, propose, corroborate, explain,
// the status block, and the manifest CI reads.

// Who answers, what a check is about, and what moved since crag last looked.
pub mod identity;

// Whether the harness attachment is still being called.
pub mod harness;

// The one spelling of a path.
pub mod paths;

// Files only this account can read: keys, tokens, new ledgers.
pub mod private_file;

// The local clock, for the minute a hook says it checked.
pub mod clock;

// Counts per day, what an opt-in usage report is made of.
pub mod usage;

pub use recall::{recall, save_note, Hit, Scope};
pub use source::{Origin, Source};

/// Why something was not done that a part of crag will do and does not yet. It goes
/// with the last body that says it.
pub fn not_built(part: &str, what: &str) -> anyhow::Error {
    anyhow::anyhow!("not built yet: {what} ({part})")
}
