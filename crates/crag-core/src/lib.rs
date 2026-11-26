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
pub mod anchor;
pub mod bench;
pub mod fact;
pub mod fidelity;
pub mod ground;
pub mod onboard;
pub mod reply;
pub mod source;
pub mod spec;
pub mod text;
pub mod verdict;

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

// The files a note declares, and what git says of each since its save.
pub mod files;

// Notes, recall by words and by meaning, and the leaked tool-call markup a
// story is refused for.
pub mod recall;

// The instruction-file loop: find, split, propose, corroborate, explain,
// the status block, and the manifest CI reads.
pub mod instruction;

// Who answers, what a check is about, and what moved since crag last looked.
pub mod identity;

// Whether the harness attachment is still being called.
pub mod harness;

// The one spelling of a path.
pub mod paths;

// The local clock, for the minute a hook says it checked.
pub mod clock;

pub use identity::author::{derive_reads, file_substrate_fp, proposition_fp};
pub use identity::trigger::{parse_surface, ChangeSet, Surface};
pub use identity::{anchor_for, changed_since, decompose, device_id, head_commit, lane_binding};
pub use recall::{attach, recall, save_note, CheckDraft, Hit, Scope};
pub use reply::{canonical, derive_state, CheckResult, Location, Outcome, PreviousResult, State};
pub use source::{Origin, Source};
pub use spec::Kind;
pub use store::ask::{
    ask_and_record, ask_and_record_locked, deliver_checks, deliver_checks_locked, CachedRoots,
};
pub use store::record::{lane_for, record_result, retire_check, Grade, Session, World};
