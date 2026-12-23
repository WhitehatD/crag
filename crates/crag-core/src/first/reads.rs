//! What a session sees and says while it does the reading, and why none of it is
//! recorded.
//!
//! A part shows pieces of old sessions, the file with the notes repeats them, and
//! the answer at the end lists them. crag records what a session sees, so the chat
//! that did the reading would hold all of it a second time, and taking the notes
//! and the import back would leave it there. So these calls and the answer of such
//! a turn are not recorded, live or from the chat's own file. That there was one is
//! kept in `first_chats`, by session and time alone.

use crate::observe::{Observation, Seen};
use anyhow::Result;
use regex::Regex;
use rusqlite::{params, Connection};
use std::sync::OnceLock;

/// Whether `text` has a piece of one of [`calls`]. Every hook after a tool asks, and
/// making a pattern takes longer than this.
fn may_be_one(text: &str) -> bool {
    ["first-notes", "crag-first-", "First notes, part "]
        .iter()
        .any(|piece| text.contains(piece))
}

fn calls() -> Option<&'static [Regex; 3]> {
    static RX: OnceLock<Option<[Regex; 3]>> = OnceLock::new();
    RX.get_or_init(|| {
        Some([
            // The command, however crag is called and whatever stands before it.
            Regex::new(r#"(?:^|[\s;&|"'`(/\\])crag(?:\.exe)?\\?["']?\s+first-notes\b"#).ok()?,
            // The file the notes are handed over in.
            Regex::new(r"crag-first-[0-9a-f]{8}").ok()?,
            // What the command prints, when a tool hands it over by itself.
            Regex::new(r"(?m)^\W*First notes, part \d+ of \d+\. Agreed on ").ok()?,
        ])
    })
    .as_ref()
}

/// Whether a call belongs to the reading: crag's own command, or the file its
/// notes are in.
pub fn is_call(about: &str) -> bool {
    may_be_one(about)
        && calls().is_some_and(|[command, file, _]| command.is_match(about) || file.is_match(about))
}

/// The notes as they are handed over, in whatever file.
fn is_notes(text: &str) -> bool {
    let has_all = text.contains("from") && text.contains("headline");
    has_all
        && ["\"from\"", "\"headline\"", "\"subject\"", "\"story\""]
            .iter()
            .all(|key| text.replace("\\\"", "\"").contains(key))
}

/// Whether `o` is part of a reading, and is not recorded. Notes down that its
/// session does one.
pub fn is_part_of_one(conn: &Connection, o: &Observation, at: &str) -> Result<bool> {
    let session = o.session_id.as_deref().unwrap_or_default();
    let harness = o.harness.as_deref().unwrap_or_default();
    let last = || -> Result<Option<String>> {
        let mut stmt = conn.prepare_cached(
            "SELECT MAX(at) FROM first_chats WHERE harness = ?1 AND session_id = ?2 AND at <= ?3",
        )?;
        Ok(stmt.query_row(params![harness, session, at], |r| r.get(0))?)
    };
    match o.seen {
        Seen::Message => Ok(false),
        Seen::Tool => {
            let about = o.subject.as_deref().unwrap_or_default();
            let printed =
                super::outside::is_shell(o.tool.as_deref().unwrap_or_default()) || about.is_empty();
            let shows = printed
                && may_be_one(&o.text)
                && calls().is_some_and(|[_, _, part]| part.is_match(&o.text));
            if is_call(about) || shows {
                if !session.is_empty() {
                    conn.prepare_cached(
                        "INSERT OR IGNORE INTO first_chats (harness, session_id, at)
                         VALUES (?1, ?2, ?3)",
                    )?
                    .execute(params![harness, session, at])?;
                }
                return Ok(true);
            }
            Ok((is_notes(about) || is_notes(&o.text)) && last()?.is_some())
        }
        Seen::Reply => {
            let Some(read) = last()? else {
                return Ok(false);
            };
            // What the person typed last, before this answer. After it, the turn
            // that did the reading is over.
            let typed = crate::observe::rows::typed_before(conn, harness, session, at)?;
            Ok(typed.is_none_or(|typed| typed <= read))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record_at, OPERATOR};

    fn seen(seen: Seen, about: Option<&str>, text: &str) -> Observation {
        Observation {
            folder: "/home/emily/shop".into(),
            project: None,
            harness: Some("claude-code".into()),
            session_id: Some("today".into()),
            tool: about.map(|_| "Bash".into()),
            subject: about.map(str::to_string),
            said_by: (seen == Seen::Message).then(|| OPERATOR.into()),
            seen,
            text: text.into(),
        }
    }

    #[test]
    fn the_chat_that_reads_keeps_nothing_of_what_it_was_shown() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let part =
            "First notes, part 1 of 2. Agreed on 22 December 2026.\n1.1 the person > zanzibar";
        let notes = r#"[{"from": "1.1", "headline": "zanzibar", "subject": "a.b", "story": "x"}]"#;
        let cat = format!("cat > /tmp/crag-first-0a1b2c3d/part-1.json <<'N'\n{notes}\nN\n~/.crag/bin/crag first-notes save");
        let own_file = format!("cat > /tmp/mine.json <<'N'\n{notes}\nN");
        let mut n = 0;
        let mut put = |o: Observation| {
            n += 1;
            let at = format!("2026-12-22T10:00:{n:02}.000000+00:00");
            record_at(&conn, &o, &at).unwrap().is_some()
        };
        assert!(
            put(seen(Seen::Tool, Some(&own_file), "ok")),
            "no reading here yet"
        );
        assert!(put(seen(Seen::Message, None, "write crag's first notes")));
        assert!(!put(seen(
            Seen::Tool,
            Some("~/.crag/bin/crag first-notes --agent claude-code"),
            part
        )));
        assert!(put(seen(
            Seen::Tool,
            Some("cat src/cart.rs"),
            "fn cart() {}"
        )));
        assert!(!put(seen(Seen::Tool, Some(&cat), "Part 1 is saved")));
        assert!(!put(seen(Seen::Tool, Some(&own_file), "ok")));
        assert!(
            !put(seen(Seen::Tool, Some("sleep 1"), part)),
            "handed over later"
        );
        assert!(!put(seen(Seen::Reply, None, "I wrote: zanzibar is secret")));
        // The chat goes on with something else.
        assert!(put(seen(Seen::Message, None, "now fix the cart")));
        assert!(put(seen(Seen::Reply, None, "Fixed.")));
        let mut o = seen(Seen::Reply, None, "In another chat.");
        o.session_id = Some("another".into());
        assert!(put(o));
    }

    #[test]
    fn a_command_that_only_names_it_is_none() {
        for yes in [
            "crag first-notes",
            "cd /w && crag first-notes undo",
            "\"C:/Program Files/crag/crag.exe\" first-notes save",
        ] {
            assert!(is_call(yes), "{yes}");
        }
        for no in [
            "cargo test first_notes",
            "crag status",
            "~/.crag/bin/crag answer yes --agent codex",
            "python3 first_notes.py crag",
        ] {
            assert!(!is_call(no), "{no}");
        }
    }
}
