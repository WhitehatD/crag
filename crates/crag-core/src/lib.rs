//! crag-core — the ledger of questions asked about the world, the readers that
//! ask them again, and the replies that came back.
//!
//! A check never proves or refutes anything. It reads the world, records the
//! reply verbatim, and diffs it against the previous reply next time it is
//! asked. crag reads, or the agent answers and crag keeps the answer; there is
//! no third outcome and no verdict anywhere.
//!
//! Three capabilities this crate deliberately does NOT have, and their absence
//! is the design (THE-LOOP §4, §14):
//!
//! * it never RUNS a command a note supplied — that is the agent's
//! * it never DECIDES a judgment — that is the agent's; crag owns no model
//! * it never CONCLUDES BY OPINION — [`reply::Verdict`] exists, and reads as
//!   pass/fail, but it is a pure function of a reply already recorded against
//!   a polarity already declared ([`spec::Expect`]), computed the same way
//!   for every check with no exception crag decided on its own. The
//!   distinction is not the word "verdict" — it is whether anything here ever
//!   WEIGHED something, and nothing does.

pub mod ask;
pub mod author;
pub mod cause;
pub mod config;
pub mod corroborate;
pub mod identity;
pub mod manifest;
pub mod markup;
pub mod notes;
pub mod occasion;
pub mod past;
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
pub use spec::Kind;
pub use trigger::{parse_surface, ChangeSet, Surface};
