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

// What later notes declared about a note.
pub mod later;

// The references line every saved note carries, recorded as exact edges.
pub mod refs;

/// Each note's permanent key and where it was saved: tool, session, machine.
pub mod origin;

/// Memory cores: the named memory each note belongs to, and `.crag/core`.
pub mod cores;

/// A core as entries (note, relation, deletion); export, import and merge.
pub mod entries;

/// Encrypting a shared core's entries with its key, on the machine.
pub mod seal;

// The key a note's saving agent names what it is about by.
pub mod subject;

// The files a note declares, and what git says of each since its save.
pub mod files;

// Notes, what a question finds among them, and the leaked tool-call markup a
// story is refused for.
pub mod recall;

// What notes, and what was seen and said, are found by, kept beside them.
pub mod index;

// What a session is doing now, in one row.
pub mod session;

// A ledger of an older crag, moved to this one and back.
pub mod moving;

// When an answer is due.
pub mod deadline;

// The instruction-file loop: find, split, propose, corroborate, explain,
// the status block, and the manifest CI reads.

// Who answers, what a check is about, and what moved since crag last looked.
pub mod identity;

// Whether the harness attachment is still being called.
pub mod harness;

// The one spelling of a path.
pub mod paths;

// The local clock, for the minute a hook says it checked.
pub mod clock;

// Counts per day, what an opt-in usage report is made of.
pub mod usage;

/// The error of a part whose step of `docs/design/footprint.md` is not built
/// yet. The last step to land takes this function with it.
pub fn not_built(step: u8, what: &str) -> anyhow::Error {
    anyhow::anyhow!("{what}: not built yet (step {step})")
}

pub use deadline::Deadline;
pub use index::notes::Ask;
pub use recall::{recall, save_note, Hit, Scope};
pub use source::{Origin, Source};
