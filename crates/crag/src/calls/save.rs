//! `save`: a new note, or what an agent declares about one that exists.

use super::{Caller, Ledger};
use anyhow::Result;
use crag_core::Deadline;
use serde::Deserialize;
use serde_json::Value;

/// What `save` is given.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Save {
    /// The story of a new note. Required when `source_id` is absent.
    #[serde(default)]
    pub(crate) story: Option<String>,
    /// What the note says, in one line the saving agent writes: what was
    /// decided, approved or found. Delivered first, and every sentence of the
    /// note is read in its light. Required with `refs`.
    #[serde(default)]
    pub(crate) headline: Option<String>,
    /// What the note is about, as a short key the saving agent names
    /// ([`crag_core::subject`]). Required with `refs`.
    #[serde(default)]
    pub(crate) subject: Option<String>,
    /// An existing note to add `checks` to, instead of writing a new one.
    #[serde(default)]
    pub(crate) source_id: Option<i64>,
    #[serde(default)]
    pub(crate) project: Option<String>,
    /// What kind of note it is; a decision when nothing is said.
    #[serde(default)]
    pub(crate) r#type: Option<String>,
    #[serde(default)]
    pub(crate) tags: Option<String>,
    #[serde(default)]
    pub(crate) supersedes: Option<i64>,
    /// The note's relations as a field, `[{note, rel}]` ([`crag_core::refs::structured`]):
    /// given, the story is never read for a refs line, and `files` is required.
    #[serde(default)]
    pub(crate) refs: Option<serde_json::Value>,
    /// The files the note is about, the way git names them ([`crag_core::files::declare`]).
    #[serde(default)]
    pub(crate) files: Option<Vec<String>>,
    /// An existing note to declare `refs` on, instead of writing a new one.
    #[serde(default)]
    pub(crate) note: Option<i64>,
}

impl Save {
    pub(crate) fn note_type(&self) -> &str {
        self.r#type.as_deref().unwrap_or("decision")
    }
}

/// Longest headline a note carries, in characters.
pub(crate) const HEADLINE_CHARS: usize = 200;

/// Why a headline is refused, or `None`: it is there, one line, not longer
/// than [`HEADLINE_CHARS`].
pub(crate) fn headline_refusal(headline: Option<&str>) -> Option<String> {
    let h = headline.map(str::trim).unwrap_or_default();
    if h.is_empty() {
        return Some(
            "headline is missing: say in one line what this note decides, approves or finds".into(),
        );
    }
    if h.contains('\n') {
        return Some("headline is one line: no line breaks".into());
    }
    if h.chars().count() > HEADLINE_CHARS {
        return Some(format!(
            "headline is {} characters; keep it to {HEADLINE_CHARS}: the full account is the story",
            h.chars().count()
        ));
    }
    None
}

/// Write a note, or declare `refs`, a headline or a subject on the one `note`
/// names. Answers what the route `/save` answers, which
/// [`crag_core::text::saved`] puts in words.
///
/// The files it names are asked of git first, by `until`. Then the note, its
/// relations and its own words in the index are written in one transaction,
/// synced to disk before this returns. The encoder is not run here: whoever
/// calls has it read the note after the reply ([`crag_core::index::read_some`]).
#[allow(dead_code, reason = "step 5 calls it")]
pub(crate) fn save(_on: Ledger, _by: &Caller, _note: &Save, _until: Deadline) -> Result<Value> {
    Err(crag_core::not_built(4, "save without a daemon"))
}
