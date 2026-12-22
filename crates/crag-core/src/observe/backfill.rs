//! Who said the messages recorded before crag recorded an author, read back
//! from the harnesses' own transcripts.
//!
//! A message is matched to a transcript turn by identity, not likeness: the
//! same harness, the same session, and the same text as crag stored it (the
//! turn's text scrubbed and capped exactly as [`super::record`] does). When
//! the turns of that text agree on who wrote it, that is the author. When
//! they do not, and the session holds as many messages of that text as the
//! transcript holds turns of it, the n-th message is the n-th turn: a prompt
//! pulled back and sent again unchanged is two of each, in order.
//!
//! A message whose text the transcript never recorded as a turn, while the
//! transcript recorded a later turn of the operator in the same session,
//! never reached the agent: the harness ran its prompt hook as it was sent,
//! and it was pulled back (sent again longer or edited, moved to another
//! window, or dropped) before the harness kept it ([`super::author::DRAFT`]).
//! The later turn is what proves the transcript was written past it. Anything
//! else (no transcript, no later turn, turns that cannot be paired, a turn
//! that records none) is left without an author and counted.

use super::author::Turn;
use super::author::DRAFT;
use super::{scrub_lines, OPERATOR, TEXT_CAP};
use crate::store::stamp::parse_iso_micros;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, HashMap, HashSet};

/// What a backfill found, message by message.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Backfilled {
    /// Messages of the harness that had no author.
    pub messages: usize,
    /// Of those, in a session no transcript given holds.
    pub no_transcript: usize,
    /// In a session a transcript holds, with no turn of the same text.
    pub no_turn: usize,
    /// Matching turns that record different authors.
    pub ambiguous: usize,
    /// Matching turns that record no author.
    pub unrecorded: usize,
    /// Given an author, by author.
    pub given: BTreeMap<String, usize>,
    /// Of those given one, how far the message's recorded time was from the
    /// nearest matching turn's: within 10 s, within 10 min, further, unknown.
    pub gap: [usize; 4],
    /// Sessions in which a message was given an author other than the
    /// operator: their passages are rebuilt to mark those turns.
    pub sessions_changed: Vec<String>,
}

/// Give the unattributed messages of `harness` the author their transcript
/// turns record. With `write` false, nothing is changed and the same counts
/// come back.
pub fn authors(
    conn: &Connection,
    harness: &str,
    turns: &[Turn],
    write: bool,
) -> Result<Backfilled> {
    of_sessions(conn, harness, None, turns, write)
}

/// [`authors`], for the messages of one session only: what a turn's end
/// settles once its harness has written the turn.
pub fn of_session(
    conn: &Connection,
    harness: &str,
    session: &str,
    turns: &[Turn],
) -> Result<Backfilled> {
    of_sessions(conn, harness, Some(session), turns, true)
}

fn of_sessions(
    conn: &Connection,
    harness: &str,
    only: Option<&str>,
    turns: &[Turn],
    write: bool,
) -> Result<Backfilled> {
    let mut by_key: HashMap<(&str, String), Vec<&Turn>> = HashMap::new();
    let mut sessions: HashSet<&str> = HashSet::new();
    for t in turns {
        sessions.insert(t.session.as_str());
        by_key
            .entry((t.session.as_str(), scrub_lines(&t.text, TEXT_CAP)))
            .or_default()
            .push(t);
    }
    let rows: Vec<(i64, Option<String>, String, String)> = conn
        .prepare(
            "SELECT id, session_id, text, seen_at FROM observations
              WHERE seen = 'message' AND harness = ?1 AND said_by IS NULL
                AND (?2 IS NULL OR session_id = ?2) ORDER BY id",
        )?
        .query_map(params![harness, only], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // Every message of each session and text, attributed or not, oldest
    // first: the position of one among them pairs it with a turn.
    let mut same_text: HashMap<(String, String), Vec<i64>> = HashMap::new();
    for (id, session, text) in conn
        .prepare(
            "SELECT id, session_id, text FROM observations
              WHERE seen = 'message' AND harness = ?1 AND session_id IS NOT NULL ORDER BY id",
        )?
        .query_map([harness], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    {
        same_text.entry((session, text)).or_default().push(id);
    }
    // The operator's recorded prompts of each session, oldest first.
    let mut spoken: HashMap<&str, Vec<(u64, String)>> = HashMap::new();
    for t in turns
        .iter()
        .filter(|t| t.said_by.as_deref() == Some(OPERATOR))
    {
        if let Some(at) = t.at.as_deref().and_then(parse_iso_micros) {
            spoken
                .entry(t.session.as_str())
                .or_default()
                .push((at, scrub_lines(&t.text, TEXT_CAP)));
        }
    }
    for list in spoken.values_mut() {
        list.sort();
    }
    let mut out = Backfilled::default();
    let mut changed: HashSet<String> = HashSet::new();
    // In the caller's transaction when it has one open.
    let own = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction()?),
        false => None,
    };
    for (id, session, text, seen_at) in rows {
        out.messages += 1;
        let Some(session) = session.filter(|s| sessions.contains(s.as_str())) else {
            out.no_transcript += 1;
            continue;
        };
        let seen = parse_iso_micros(&seen_at);
        let Some(found) = by_key.get(&(session.as_str(), text.clone())) else {
            // The transcript recorded the operator's next turn and never this
            // text: it never reached the agent.
            let next = seen.and_then(|seen| {
                spoken
                    .get(session.as_str())?
                    .iter()
                    .find(|(at, _)| *at > seen)
            });
            match next {
                Some(_) => {
                    *out.given.entry(DRAFT.to_string()).or_default() += 1;
                    changed.insert(session.clone());
                    if write {
                        conn.execute(
                            "UPDATE observations SET said_by = ?1 WHERE id = ?2",
                            params![DRAFT, id],
                        )?;
                    }
                }
                _ => out.no_turn += 1,
            }
            continue;
        };
        let authors: HashSet<&Option<String>> = found.iter().map(|t| &t.said_by).collect();
        let by: Option<String> = if authors.len() == 1 {
            authors.into_iter().next().cloned().flatten()
        } else {
            // Turns of one text that disagree: paired in order with the
            // session's messages of that text, when there are as many.
            let mut ordered: Vec<&&Turn> = found.iter().collect();
            ordered.sort_by_key(|t| t.at.as_deref().and_then(parse_iso_micros));
            let ids = &same_text[&(session.clone(), text.clone())];
            match ids.iter().position(|i| *i == id) {
                Some(n) if ids.len() == ordered.len() => ordered[n].said_by.clone(),
                _ => {
                    out.ambiguous += 1;
                    continue;
                }
            }
        };
        let Some(by) = by else {
            out.unrecorded += 1;
            continue;
        };
        *out.given.entry(by.clone()).or_default() += 1;
        let gap = found
            .iter()
            .filter_map(|t| Some(seen?.abs_diff(parse_iso_micros(t.at.as_deref()?)?)))
            .min();
        out.gap[match gap {
            Some(g) if g <= 10_000_000 => 0,
            Some(g) if g <= 600_000_000 => 1,
            Some(_) => 2,
            None => 3,
        }] += 1;
        if by != OPERATOR {
            changed.insert(session.clone());
        }
        if write {
            conn.execute(
                "UPDATE observations SET said_by = ?1 WHERE id = ?2",
                params![by, id],
            )?;
        }
    }
    out.sessions_changed = changed.into_iter().collect();
    out.sessions_changed.sort();
    if write {
        super::passages::rebuild_sessions(conn, &out.sessions_changed)?;
    }
    if let Some(tx) = own {
        tx.commit()?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{record, Observation, Seen};

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn message(session: &str, text: &str) -> Observation {
        Observation {
            folder: "D:/w".into(),
            project: None,
            harness: Some("claude-code".into()),
            session_id: Some(session.into()),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: None,
        }
    }

    fn turn(session: &str, text: &str, by: Option<&str>) -> Turn {
        Turn {
            session: session.into(),
            turn: None,
            text: text.into(),
            at: None,
            said_by: by.map(str::to_string),
        }
    }

    #[test]
    fn a_message_takes_the_author_of_the_turn_with_its_session_and_text_and_nothing_else() {
        let conn = ledger();
        for (s, t) in [
            ("s1", "keep going"),
            ("s1", "<task-notification>done</task-notification>"),
            ("s1", "said twice"),
            ("s1", "no author recorded"),
            ("s1", "never in the transcript"),
            ("s2", "a session with no transcript"),
        ] {
            record(&conn, &message(s, t)).unwrap();
        }
        let turns = [
            turn("s1", "keep going", Some(OPERATOR)),
            turn(
                "s1",
                "<task-notification>done</task-notification>",
                Some("task-notification"),
            ),
            turn("s1", "said twice", Some(OPERATOR)),
            turn("s1", "said twice", Some("peer")),
            turn("s1", "no author recorded", None),
            // The same words in another session decide nothing here.
            turn("s9", "never in the transcript", Some(OPERATOR)),
        ];
        let dry = authors(&conn, "claude-code", &turns, false).unwrap();
        let got = authors(&conn, "claude-code", &turns, true).unwrap();
        assert_eq!(dry, got, "a dry run counts what a run does");
        assert_eq!(got.messages, 6);
        assert_eq!(got.given.get(OPERATOR), Some(&1));
        assert_eq!(got.given.get("task-notification"), Some(&1));
        assert_eq!(
            (
                got.ambiguous,
                got.unrecorded,
                got.no_turn,
                got.no_transcript
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(got.sessions_changed, vec!["s1"]);
        let by: Vec<Option<String>> = conn
            .prepare("SELECT said_by FROM observations ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(by[0].as_deref(), Some(OPERATOR));
        assert_eq!(by[1].as_deref(), Some("task-notification"));
        assert!(by[2..].iter().all(Option::is_none));
        let passage: String = conn
            .query_row("SELECT group_concat(text, '|') FROM passages", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(
            passage.contains("task-notification: <task-notification>"),
            "{passage}"
        );
        // A second run finds nothing left to give.
        assert_eq!(
            authors(&conn, "claude-code", &turns, true)
                .unwrap()
                .given
                .len(),
            0
        );
    }

    #[test]
    fn a_rebuilt_sessions_passages_keep_their_vectors_unless_their_words_changed() {
        let conn = ledger();
        let long = "word ".repeat(115);
        record(&conn, &message("s", &long)).unwrap();
        record(
            &conn,
            &message("s", "<task-notification>done</task-notification>"),
        )
        .unwrap();
        conn.execute("UPDATE passages SET vector = x'01'", [])
            .unwrap();
        let turns = [
            turn("s", long.trim(), Some(OPERATOR)),
            turn(
                "s",
                "<task-notification>done</task-notification>",
                Some("task-notification"),
            ),
        ];
        authors(&conn, "claude-code", &turns, true).unwrap();
        let got: Vec<(String, bool)> = conn
            .prepare("SELECT text, vector IS NOT NULL FROM passages ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].1, "the long turn's passage did not change: {got:?}");
        assert!(got[1].0.starts_with("task-notification: "), "{got:?}");
        assert!(
            !got[1].1,
            "the marked turn's passage is embedded again: {got:?}"
        );
    }

    fn at(session: &str, text: &str, by: Option<&str>, at: &str) -> Turn {
        Turn {
            at: Some(at.into()),
            ..turn(session, text, by)
        }
    }

    #[test]
    fn a_text_pulled_back_then_sent_is_paired_turn_by_turn_in_order() {
        let conn = ledger();
        record(&conn, &message("s", "fix it")).unwrap();
        record(&conn, &message("s", "fix it")).unwrap();
        let turns = [
            at("s", "fix it", Some(DRAFT), "2026-12-01T10:00:00Z"),
            at("s", "fix it", Some(OPERATOR), "2026-12-01T10:00:05Z"),
        ];
        let got = authors(&conn, "claude-code", &turns, true).unwrap();
        assert_eq!(got.ambiguous, 0);
        let by: Vec<String> = conn
            .prepare("SELECT said_by FROM observations ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(by, vec![DRAFT, OPERATOR]);
    }

    #[test]
    fn repeats_that_cannot_be_paired_are_left_without_an_author() {
        let conn = ledger();
        record(&conn, &message("s", "fix it")).unwrap();
        let turns = [
            at("s", "fix it", Some(DRAFT), "2026-12-01T10:00:00Z"),
            at("s", "fix it", Some(OPERATOR), "2026-12-01T10:00:05Z"),
        ];
        let got = authors(&conn, "claude-code", &turns, true).unwrap();
        assert_eq!(got.ambiguous, 1);
    }

    #[test]
    fn a_prompt_the_transcript_never_kept_before_a_later_operator_turn_never_reached_the_agent() {
        let conn = ledger();
        let mut first = message("s", "we have 14$ in modal");
        first.text = "we have 14$ in modal".into();
        crate::observe::record_at(&conn, &first, "2026-12-02T02:07:54Z").unwrap();
        let mut other = message("s", "unrelated words");
        other.text = "unrelated words".into();
        crate::observe::record_at(&conn, &other, "2026-12-02T02:07:55Z").unwrap();
        let turns = [at(
            "s",
            "we have 14$ in modal i hope its enough",
            Some(OPERATOR),
            "2026-12-02T02:08:01Z",
        )];
        let mut after = message("s", "said after the last recorded turn");
        after.text = "said after the last recorded turn".into();
        crate::observe::record_at(&conn, &after, "2026-12-02T02:09:00Z").unwrap();
        let got = authors(&conn, "claude-code", &turns, true).unwrap();
        // Sent longer, or edited into other words: neither became a turn.
        assert_eq!(got.given.get(DRAFT), Some(&2));
        assert_eq!(
            got.no_turn, 1,
            "with no later turn recorded, the transcript may not be written yet"
        );
    }
}
