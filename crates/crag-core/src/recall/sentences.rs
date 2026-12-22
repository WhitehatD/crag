//! A note's sentences, each with a vector, so recall shows the sentence of a
//! long note that answers the query instead of how the note opens.
//!
//! Search picks which span of a note to show; it never decides whether a note
//! is delivered, how it relates to another, or whether it is current. The
//! saving agent's `headline` is prefixed to every sentence before it is
//! embedded, so a sentence is read in the light of what the note is about.

use super::embed::{decode, encode, Semantic};
use super::HAS_WORDS;
use crate::words::one_line;
use anyhow::Result;
use rusqlite::{params, Connection};

/// Shorter than this, a sentence is joined to the next: a vector of a few
/// words says little.
const MIN_SENTENCE: usize = 40;

/// The most sentences one note is indexed by.
const MAX_SENTENCES: usize = 64;

/// A note's story on one line, without its refs lines (those are the old
/// spelling of what `refs` now carries).
pub fn flat_body(content: &str) -> String {
    let body: Vec<&str> = content
        .lines()
        .filter(|l| crate::refs::body_of(l).is_none())
        .collect();
    one_line(&body.join(" "))
}

/// The sentences of `flat` as `(start, end)` byte ranges. A sentence ends at
/// `.`, `!` or `?` followed by a space; a short one is joined to the next.
pub fn split(flat: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let bytes = flat.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let end_of_sentence =
            matches!(bytes[i], b'.' | b'!' | b'?') && bytes.get(i + 1).is_none_or(|b| *b == b' ');
        if end_of_sentence {
            let end = i + 1;
            if flat[start..end].chars().count() >= MIN_SENTENCE {
                out.push((start, end));
                start = (end + 1).min(flat.len());
            }
        }
        i += 1;
    }
    if start < flat.len() {
        match out.last_mut() {
            Some(last) if flat[start..].chars().count() < MIN_SENTENCE => last.1 = flat.len(),
            _ => out.push((start, flat.len())),
        }
    }
    out.truncate(MAX_SENTENCES);
    out
}

/// What each sentence is embedded from: the note's headline, then the
/// sentence.
pub fn texts(flat: &str, headline: Option<&str>, spans: &[(usize, usize)]) -> Vec<String> {
    spans
        .iter()
        .map(
            |&(s, e)| match headline.map(str::trim).filter(|h| !h.is_empty()) {
                Some(h) => format!("{h}\n{}", &flat[s..e]),
                None => flat[s..e].to_string(),
            },
        )
        .collect()
}

/// Record `spans` of note `id` with their `vectors`, replacing any recorded. Of a
/// note that was deleted while they were embedded nothing is recorded
/// ([`HAS_WORDS`]).
pub fn store(
    conn: &Connection,
    id: i64,
    spans: &[(usize, usize)],
    vectors: &[Vec<f32>],
) -> Result<()> {
    conn.execute("DELETE FROM note_sentences WHERE note_id = ?1", [id])?;
    if spans.is_empty() {
        // A note with no sentence is marked done, so it is never pending
        // again; an empty vector never matches a query.
        conn.execute(
            &format!(
                "INSERT INTO note_sentences (note_id, idx, start, end, vector)
                 SELECT ?1, 0, 0, 0, x'' FROM insights WHERE {HAS_WORDS}"
            ),
            [id],
        )?;
        return Ok(());
    }
    let mut put = conn.prepare(&format!(
        "INSERT INTO note_sentences (note_id, idx, start, end, vector)
         SELECT ?1, ?2, ?3, ?4, ?5 FROM insights WHERE {HAS_WORDS}"
    ))?;
    for (i, ((s, e), v)) in spans.iter().zip(vectors).enumerate() {
        put.execute(params![id, i as i64, *s as i64, *e as i64, encode(v)])?;
    }
    Ok(())
}

/// Embed and record the sentences of note `id`.
pub fn index(
    conn: &Connection,
    sem: &Semantic,
    id: i64,
    content: &str,
    headline: Option<&str>,
) -> Result<()> {
    let flat = flat_body(content);
    let spans = split(&flat);
    if spans.is_empty() {
        return Ok(());
    }
    let vectors = sem.embed(&texts(&flat, headline, &spans))?;
    store(conn, id, &spans, &vectors)
}

/// The span of note `id` whose sentence best answers the query, when its
/// sentences are recorded: each sentence is ranked twice, by meaning (cosine
/// to `query_vector`) and by the query's words it carries (each weighted by
/// how rare it is in the note, [`words_score`]), and the two ranks are fused.
/// Meaning alone misses the names a query is made of; words alone miss a
/// sentence that says the same thing differently.
pub fn nearest(
    conn: &Connection,
    id: i64,
    flat: &str,
    query: &str,
    query_vector: &[f32],
) -> Option<(usize, usize)> {
    let mut stmt = conn
        .prepare("SELECT start, end, vector FROM note_sentences WHERE note_id = ?1")
        .ok()?;
    let rows: Vec<(usize, usize, Vec<f32>)> = stmt
        .query_map([id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .ok()?
        .flatten()
        .map(|(s, e, v)| (s as usize, e as usize, decode(&v)))
        .filter(|(s, e, v)| v.len() == query_vector.len() && s < e && *e <= flat.len())
        .collect();
    if rows.is_empty() {
        return None;
    }
    let cosine: Vec<f32> = rows
        .iter()
        .map(|(_, _, v)| v.iter().zip(query_vector).map(|(a, b)| a * b).sum())
        .collect();
    let words: Vec<f64> = rows
        .iter()
        .map(|(s, e, _)| words_score(flat, &flat[*s..*e], query))
        .collect();
    let rank = |scores: &[f64]| -> Vec<usize> {
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
        let mut r = vec![0; scores.len()];
        for (pos, i) in order.into_iter().enumerate() {
            r[i] = pos;
        }
        r
    };
    let by_meaning = rank(&cosine.iter().map(|c| f64::from(*c)).collect::<Vec<_>>());
    let by_words = rank(&words);
    let any_word = words.iter().any(|w| *w > 0.0);
    let fused = |i: usize| -> f64 {
        let m = 1.0 / (FUSE_K + by_meaning[i] as f64 + 1.0);
        if any_word {
            m + 1.0 / (FUSE_K + by_words[i] as f64 + 1.0)
        } else {
            m
        }
    };
    let best = (0..rows.len()).max_by(|a, b| fused(*a).total_cmp(&fused(*b)))?;
    Some((rows[best].0, rows[best].1))
}

/// The cosine of note `id`'s sentence nearest `query_vector`, when its
/// sentences are recorded.
pub fn best_cosine(conn: &Connection, id: i64, query_vector: &[f32]) -> Option<f32> {
    let mut stmt = conn
        .prepare_cached("SELECT vector FROM note_sentences WHERE note_id = ?1")
        .ok()?;
    let rows = stmt.query_map([id], |r| r.get::<_, Vec<u8>>(0)).ok()?;
    rows.flatten()
        .map(|b| decode(&b))
        .filter(|v| v.len() == query_vector.len())
        .map(|v| v.iter().zip(query_vector).map(|(a, b)| a * b).sum::<f32>())
        .max_by(f32::total_cmp)
}

/// Reciprocal-rank fusion's damping: small, since a note has few sentences.
const FUSE_K: f64 = 2.0;

/// The query's words in `sentence`, each counted once and weighted by one
/// over how often it appears in the whole note `flat`, so a word the note
/// repeats everywhere moves nothing.
pub fn words_score(flat: &str, sentence: &str, query: &str) -> f64 {
    let key = |w: &str| -> String {
        w.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let mut terms: Vec<String> = query
        .split_whitespace()
        .map(key)
        .filter(|t| !t.is_empty())
        .collect();
    terms.sort();
    terms.dedup();
    let note: Vec<String> = flat.split_whitespace().map(key).collect();
    let here: Vec<String> = sentence.split_whitespace().map(key).collect();
    terms
        .iter()
        .filter(|t| here.contains(t))
        .map(|t| 1.0 / note.iter().filter(|k| *k == t).count().max(1) as f64)
        .sum()
}

/// Whether note `id` has its sentences recorded.
pub fn has(conn: &Connection, id: i64) -> bool {
    conn.query_row(
        "SELECT 1 FROM note_sentences WHERE note_id = ?1 LIMIT 1",
        [id],
        |_| Ok(()),
    )
    .is_ok()
}

/// At most `n` active notes with no sentences recorded, as `(id, content,
/// headline)`.
pub fn pending(conn: &Connection, n: usize) -> Result<Vec<(i64, String, Option<String>)>> {
    // By the two tables' keys first: usually none is left, and that is known
    // without reading a note.
    let mut stmt = conn.prepare(
        "SELECT i.id, i.content, i.headline FROM insights i
          WHERE i.id IN (SELECT id FROM insights WHERE superseded_by IS NULL
                         EXCEPT SELECT note_id FROM note_sentences)
            AND i.origin = 'ledger' AND i.status = 'active' AND i.superseded_by IS NULL
            AND length(i.content) > ?2
          ORDER BY i.id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![n as i64, MIN_SENTENCE as i64 * 2], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `flat` around the span `[start, end)`: the whole of that sentence, widened
/// to `n` characters on both sides at word boundaries, `...` marking each side
/// cut.
pub fn window_at(flat: &str, start: usize, end: usize, n: usize) -> String {
    if flat.chars().count() <= n {
        return flat.to_string();
    }
    let (start, end) = (start.min(flat.len()), end.min(flat.len()));
    let len = flat[start..end].chars().count();
    let spare = n.saturating_sub(len);
    let before = spare / 2;
    let mut from = start;
    for _ in 0..before {
        match flat[..from].char_indices().next_back() {
            Some((i, _)) => from = i,
            None => break,
        }
    }
    // Snap to a word start.
    if from > 0 {
        from = flat[from..].find(' ').map_or(from, |i| from + i + 1);
        from = from.min(start);
    }
    let mut to = end;
    let after = n.saturating_sub(flat[from..end].chars().count());
    for ch in flat[end..].chars().take(after) {
        to += ch.len_utf8();
    }
    if to < flat.len() {
        to = flat[..to].rfind(' ').map_or(to, |i| i.max(end));
    }
    let mut out = String::new();
    if from > 0 {
        out.push_str("...");
    }
    out.push_str(flat[from..to].trim());
    if to < flat.len() {
        out.push_str("...");
    }
    out
}

/// The sentence at `start..end` of `flat` and the whole sentences around it,
/// the next first, while they fit in `n` characters: a fragment that starts
/// and ends where its sentences do. A sentence longer than `n` alone is
/// windowed ([`window_at`]).
pub fn sentences_around(flat: &str, start: usize, end: usize, n: usize) -> String {
    if flat.chars().count() <= n {
        return flat.to_string();
    }
    let spans = split(flat);
    let Some(at) = spans.iter().position(|&(s, e)| s <= start && end <= e) else {
        return window_at(flat, start, end, n);
    };
    let len = |i: usize, j: usize| flat[spans[i].0..spans[j].1].chars().count();
    if len(at, at) > n {
        return window_at(flat, start, end, n);
    }
    let (mut i, mut j) = (at, at);
    loop {
        if j + 1 < spans.len() && len(i, j + 1) <= n {
            j += 1;
        } else if i > 0 && len(i - 1, j) <= n {
            i -= 1;
        } else {
            break;
        }
    }
    let mut out = String::new();
    if i > 0 {
        out.push_str("...");
    }
    out.push_str(flat[spans[i].0..spans[j].1].trim());
    if spans[j].1 < flat.len() {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fragment_is_whole_sentences_around_the_one_found() {
        let flat = "The deploy script moved to the ops repo last spring. The API listens on port 9240 since the proxy move. Restarts go through the scheduled task, never by hand. Logs rotate weekly on Sundays at midnight.";
        let at = flat.find("The API").unwrap();
        let end = flat.find("move.").unwrap() + 5;
        let got = sentences_around(flat, at, end, 110);
        assert_eq!(got, "...The API listens on port 9240 since the proxy move. Restarts go through the scheduled task, never by hand....");
        assert_eq!(sentences_around("short", 0, 5, 100), "short");
    }

    #[test]
    fn a_note_splits_into_sentences_and_a_short_one_joins_the_next() {
        let flat = "The render batch ran on the rented instance with the usual graph. Ok. Then the operator approved the wide hallway blend and rejected the stock blend.";
        let spans = split(flat);
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert!(flat[spans[1].0..spans[1].1].contains("approved the wide hallway blend"));
    }

    #[test]
    fn the_window_is_the_whole_sentence_with_its_neighbours_cut_at_words() {
        let a =
            "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron. ";
        let verdict = "The operator approved the wide hallway blend and rejected the stock blend. ";
        let flat = format!("{}{}{}", a.repeat(4), verdict, a.repeat(4));
        let start = flat.find("The operator").unwrap();
        let end = start + verdict.trim_end().len();
        let w = window_at(&flat, start, end, 160);
        assert!(w.starts_with("...") && w.ends_with("..."), "{w}");
        assert!(
            w.contains("approved the wide hallway blend and rejected the stock blend."),
            "{w}"
        );
        assert!(w.chars().count() <= 170, "{}", w.chars().count());
    }

    #[test]
    fn a_short_note_is_shown_whole() {
        assert_eq!(window_at("one short note", 0, 3, 100), "one short note");
    }
}
