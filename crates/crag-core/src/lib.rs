//! crag-core — the ledger of questions asked about the world, the readers that
//! ask them again, and the replies that came back.
//!
//! A check reads the world and records the reply verbatim. Two things are
//! derived from what it recorded, and nothing else: whether the world looks as
//! it did last time ([`reply::State`]), and whether the claim holds
//! ([`reply::Verdict`]) — a pure function of the latest reading, the check's
//! kind and its declared polarity ([`spec::Expect`]), the same for every check.
//! crag reads, or the agent answers and crag keeps the answer.
//!
//! Three capabilities this crate deliberately does not have (THE-LOOP §4):
//!
//! * it never runs a command a note supplied — that is the agent's
//! * it never decides a judgment — that is the agent's; crag owns no model
//! * it never weighs anything: every verdict is the table in THE-LOOP §3

pub mod ask;
pub mod author;
pub mod cause;
pub mod config;
pub mod corroborate;
pub mod embed;
pub mod files;
pub mod git;
pub mod identity;
pub mod manifest;
pub mod markup;
pub mod notes;
pub mod occasion;
pub mod past;
pub mod paths;
pub mod propose;
pub mod prune;
pub mod reader;
pub mod record;
pub mod reply;
pub mod scan;
pub mod schema;
pub mod scrub;
pub mod section;
pub mod session;
pub mod sighting;
pub mod site;
pub mod source;
pub mod spec;
pub mod status;
pub mod store;
pub mod trigger;

pub use ask::{
    ask_and_record, ask_and_record_locked, deliver_checks, deliver_checks_locked, CachedRoots,
};
pub use author::{derive_reads, file_substrate_fp, proposition_fp, HostScope};
pub use identity::{
    anchor_for, changed_since, decompose, device_id, head_commit, lane_binding, standing_binding,
};
pub use notes::{attach, recall, save_note, CheckDraft, Hit};
pub use occasion::{
    never_answered, occasions_for_lane, run_length, Attempt, Occasion, UNSETTLED_RUN,
};
pub use record::{lane_for, record_result, retire_check, Binding, Grade, Session, World};
pub use reply::{canonical, derive_state, CheckResult, Location, Outcome, PreviousResult, State};
pub use source::{Origin, Source};
pub use spec::Kind;
pub use trigger::{parse_surface, ChangeSet, Surface};
