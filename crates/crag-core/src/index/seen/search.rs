//! What was seen, by its words.
//!
//! A row is judged by how rare the words of the question are that it has, by how
//! close together they stand in it, and a little by where and when it was seen.

use super::parts::stored;
use super::rows::{self, Rows};
use super::{again, asked_for, at_one_moment, Ask, Found, Row};
use crate::observe::folder_key;
use anyhow::Result;
use crag_find::maths::ln_1p;
use crag_find::words;
use rusqlite::{params, Connection, ToSql};
use std::collections::HashMap;

/// The most words of a question that are looked up.
const WORDS: usize = 64;

/// How many of the best are read, to see how close the words stand.
const READ: usize = 40;

/// How much of a question, by what its words are worth, stands close together in a
/// turn that the question quotes.
const QUOTATION: f32 = 0.9;

/// What it is worth to be of the time the question names, beside what a row can
/// have of its words, which is about one, and of them close together, one and a half.
const THEN: f32 = 0.5;

/// About how much of a row is shown, in bytes.
const SHOWN: usize = 180;

pub(super) fn search(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Found>> {
    let mut asked = words::query(&asked_for(ask.query, ask.during));
    asked.truncate(WORDS);
    if asked.is_empty() || most == 0 {
        return Ok(Vec::new());
    }
    at_one_moment(conn, |conn| find(conn, ask, &asked, most))
}

struct Part {
    id: i64,
    words: i64,
    facts: Vec<u8>,
}

/// A row that has a word of the question.
struct Hit {
    score: f32,
    id: i64,
    /// Where it is among those that wait, when it does.
    waiting: Option<usize>,
}

fn find(conn: &Connection, ask: &Ask, asked: &[u32], most: usize) -> Result<Vec<Found>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, words, facts FROM seen_part WHERE said = 0 AND rows > 0 ORDER BY first",
    )?;
    let parts = stmt.query_map([], |r| {
        Ok(Part {
            id: r.get(0)?,
            words: r.get(1)?,
            facts: r.get(2)?,
        })
    })?;
    let parts: Vec<Part> = parts.collect::<rusqlite::Result<_>>()?;
    let waiting = Waiting::read(conn, ask.query, asked)?;

    // What each row has of the question, each word for what it is worth: the
    // fewer rows have it, the more.
    let mut found: Vec<Vec<f32>> = parts
        .iter()
        .map(|p| vec![0.0; p.facts.len() / rows::FACTS])
        .collect();
    let packed: usize = found.iter().map(Vec::len).sum();
    let n = (packed + waiting.count) as f32;
    let mut lists =
        conn.prepare_cached("SELECT rows FROM seen_list WHERE part = ?1 AND term = ?2")?;
    let (mut worth, mut places) = (Vec::with_capacity(asked.len()), Vec::new());
    for (i, word) in asked.iter().enumerate() {
        places.clear();
        for (p, part) in parts.iter().enumerate() {
            let mut list = lists.query(params![part.id, stored(*word)])?;
            let Some(list) = list.next()? else { continue };
            let (list, mut at, mut place) = (list.get_ref(0)?.as_blob()?, 0, 0);
            while let Some(step) = rows::get(list, &mut at) {
                place += step as usize;
                places.push((p, place));
            }
        }
        let have = (places.len() + waiting.having[i]) as f32;
        let rare = ln_1p((n - have + 0.5).max(0.0) / (have + 0.5));
        worth.push(rare);
        for &(p, place) in &places {
            if let Some(f) = found[p].get_mut(place) {
                *f += rare;
            }
        }
    }
    let all = worth.iter().fold(0.0, |a, w| a + w).max(1e-9);

    let words = parts.iter().map(|p| p.words as f32).fold(0.0, |a, w| a + w);
    let words = waiting.words.iter().fold(words, |a, w| a + *w as f32);
    let mean = (words / (packed + waiting.rows.len()).max(1) as f32).max(1.0);
    let last = parts.last().and_then(|p| rows::facts(&p.facts).next_back());
    let newest = waiting.rows.last().map(|r| r.id);
    let newest = newest.or(last.map(|r| r.id.into())).unwrap_or(1).max(1) as f32;
    // A long row has a word by chance sooner, a near one is likelier meant, and
    // so is the newer of two.
    // What an import brought in has high numbers and happened before the rest.
    let imported = super::Imported::of(conn)?;
    let score = |has: f32, words: f32, near: f32, id: i64, at: u32| {
        let short = 1.0 / (1.0 + 0.25 * words / mean);
        let new = if imported.has(id) { 0.0 } else { id as f32 };
        let then = ask.during.iter().any(|(a, b)| (*a..=*b).contains(&at));
        has / all * (0.75 + 0.25 * short) * near * (1.0 + 0.1 * new / newest)
            + if then { THEN } else { 0.0 }
    };
    let near = Near {
        folder: ask.folder.map(folder_key),
        here: ask.here,
    };
    let places = rows::places(conn)?;
    let of_place = places
        .iter()
        .map(|p| (p.id, near.to(&p.folder, &p.project)));
    let of_place: HashMap<u32, f32> = of_place.collect();
    let may_take = ask.may_take();
    let mut best: Vec<Hit> = Vec::new();
    for (part, found) in parts.iter().zip(&found) {
        for (r, has) in rows::facts(&part.facts).zip(found) {
            if *has > 0.0 && may_take(r.session) {
                let near = of_place.get(&r.place).copied().unwrap_or(1.0);
                best.push(Hit {
                    score: score(*has, f32::from(r.words), near, r.id.into(), r.at),
                    id: r.id.into(),
                    waiting: None,
                });
            }
        }
    }
    for (i, r) in waiting.rows.iter().enumerate() {
        let has = waiting.has[i].iter().zip(&worth).filter(|h| *h.0);
        let has = has.fold(0.0, |a, h| a + h.1);
        if has > 0.0 && ask.takes(r.session_id.as_deref()) {
            let near = near.to(&r.folder, r.project.as_deref().unwrap_or_default());
            let at = crate::clock::unix_seconds(&r.seen_at).unwrap_or(0);
            let at = at.clamp(0, i64::from(u32::MAX)) as u32;
            best.push(Hit {
                score: score(has, waiting.words[i] as f32, near, r.id, at),
                id: r.id,
                waiting: Some(i),
            });
        }
    }
    let read = READ.max(most);
    if best.len() > read {
        best.select_nth_unstable_by(read, |a, b| {
            b.score.total_cmp(&a.score).then(b.id.cmp(&a.id))
        });
        best.truncate(read);
    }

    // In order of number, so that a block is opened once.
    best.sort_unstable_by_key(|h| h.id);
    let mut rows = Rows::new(conn);
    let mut out = Vec::with_capacity(best.len());
    for hit in best {
        let row = match hit.waiting {
            Some(i) => Some(waiting.rows[i].clone()),
            None => rows.packed(hit.id)?,
        };
        let row = row.filter(|r| ask.takes(r.session_id.as_deref()));
        if let Some(row) = row {
            let (close, from, to) = closest(&row.text, asked, &worth);
            // What was said is found as passages, which know more of it than its
            // words. A turn is given beside them only when it was asked for in its
            // own words, and not where the passages are given whole.
            if row.tool.is_none() && (ask.whole || close < QUOTATION * all) {
                continue;
            }
            out.push(Found {
                part: around(&row.text, from, to, SHOWN),
                score: hit.score + 1.5 * close / all,
                also: Vec::new(),
                until: row.seen_at.clone(),
                row,
            });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.row.id.cmp(&a.row.id)));
    // The same thing seen again is given once, with when else it was seen.
    let mut once: Vec<Found> = Vec::new();
    for f in out {
        match once.iter_mut().find(|o| o.part == f.part) {
            Some(o) => again(o, f.row.seen_at),
            None => once.push(f),
        }
    }
    once.truncate(most);
    Ok(once)
}

/// The rows that wait to be packed, with what they have of the question.
struct Waiting {
    rows: Vec<Row>,
    /// Which of the words asked for each has, and how many words in all.
    has: Vec<Vec<bool>>,
    words: Vec<usize>,
    /// How many there are, those not read here with them, and how many of them
    /// have each word asked for.
    count: usize,
    having: Vec<usize>,
}

impl Waiting {
    /// All of them, few as they are. But on a ledger that is being moved over
    /// thousands wait, and the full-text index of an older crag still covers
    /// them: of those, the ones it finds best.
    fn read(conn: &Connection, query: &str, asked: &[u32]) -> Result<Waiting> {
        let covered = crate::store::schema::has_table(conn, "observations_fts")?
            && conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM observations_fts_docsize
                                 WHERE id >= (SELECT MIN(id) FROM observations))",
                [],
                |r| r.get(0),
            )?;
        let mut rows = some(
            conn,
            match covered {
                true => "NOT EXISTS (SELECT 1 FROM observations_fts_docsize d WHERE d.id = o.id)",
                false => "1",
            },
            &[],
        )?;
        let mut count = rows.len();
        let mut having = vec![0; asked.len()];
        if covered {
            let quoted = |w: &&str| format!("\"{}\"", w.replace('"', ""));
            let written = words::terms(query);
            let any: Vec<String> = written.iter().take(WORDS).map(quoted).collect();
            let best = "id IN (SELECT rowid FROM observations_fts
                WHERE observations_fts MATCH ?1 AND rowid >= (SELECT MIN(id) FROM observations)
                ORDER BY bm25(observations_fts) LIMIT ?2)";
            rows.extend(some(conn, best, &[&any.join(" OR "), &(2 * READ as i64)])?);
            rows.sort_unstable_by_key(|r| r.id);
            count = conn.query_row("SELECT COUNT(*) FROM observations", [], |r| {
                r.get::<_, i64>(0)
            })? as usize;
            // It keeps words as they are written, not their stems.
            let mut number = conn.prepare_cached(
                "SELECT COUNT(*) FROM observations_fts WHERE observations_fts MATCH ?1",
            )?;
            for w in written.iter().take(WORDS) {
                let n: i64 = number.query_row([quoted(w)], |r| r.get(0))?;
                words::each(w, |stem, _, _| {
                    if let Some(i) = asked.iter().position(|a| *a == stem) {
                        having[i] = having[i].max((n as usize).min(count));
                    }
                });
            }
        }
        let (mut has, mut words) = (Vec::new(), Vec::new());
        for r in &rows {
            let (h, n) = words_in(r, asked);
            has.push(h);
            words.push(n);
        }
        for (i, n) in having.iter_mut().enumerate() {
            *n = has.iter().filter(|h| h[i]).count().max(*n);
        }
        Ok(Waiting {
            rows,
            has,
            words,
            count,
            having,
        })
    }
}

fn some(conn: &Connection, which: &str, args: &[&dyn ToSql]) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {} FROM observations o WHERE {which} ORDER BY id",
        rows::COLUMNS
    ))?;
    let rows = stmt.query_map(args, rows::row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Which of the words `asked` a row has, and how many words it has in all.
fn words_in(r: &Row, asked: &[u32]) -> (Vec<bool>, usize) {
    let (mut has, mut n) = (vec![false; asked.len()], 0);
    for text in [r.subject.as_deref().unwrap_or_default(), &r.text] {
        words::each(text, |w, _, _| {
            n += 1;
            if let Some(i) = asked.iter().position(|a| *a == w) {
                has[i] = true;
            }
        });
    }
    (has, n)
}

/// Where a question is asked from.
struct Near<'a> {
    folder: Option<String>,
    here: &'a [String],
}

impl Near<'_> {
    /// What it counts for that a row was seen in `folder`, in `project`: most in
    /// the folder asked from, something beside it or in another copy of its
    /// project.
    fn to(&self, folder: &str, project: &str) -> f32 {
        let mine = self.folder.as_deref();
        let above = mine.and_then(|f| f.rsplit_once('/')).map(|f| f.0);
        let within = |base: Option<&str>| base.is_some_and(|b| rows::under(folder, b));
        if within(mine) {
            1.25
        } else if within(above) || (!project.is_empty() && self.here.iter().any(|h| h == project)) {
            1.1
        } else {
            1.0
        }
    }
}

/// The stretch of `text` in which the words `asked` that are `worth` the most
/// stand close together: what they are worth, and where it begins and ends.
fn closest(text: &str, asked: &[u32], worth: &[f32]) -> (f32, usize, usize) {
    // Each word asked for: how many words are before it, which it is, and where.
    let (mut at, mut n) = (Vec::new(), 0);
    words::each(text, |w, from, to| {
        if let Some(i) = asked.iter().position(|a| *a == w) {
            at.push((n, i, from, to));
        }
        n += 1;
    });
    let wide = asked.len() * 2 + 6;
    let mut times = vec![0u32; asked.len()];
    let (mut sum, mut lo, mut best) = (0.0, 0, (0.0, 0, 0));
    for &(n, i, _, to) in &at {
        if times[i] == 0 {
            sum += worth[i];
        }
        times[i] += 1;
        while n - at[lo].0 > wide {
            let i = at[lo].1;
            times[i] -= 1;
            if times[i] == 0 {
                sum -= worth[i];
            }
            lo += 1;
        }
        if sum > best.0 + 1e-6 {
            best = (sum, at[lo].2, to);
        }
    }
    best
}

/// About `most` bytes of `text` around `from..to`, on one line.
fn around(text: &str, from: usize, to: usize, most: usize) -> String {
    let spare = most.saturating_sub(to - from) / 2;
    let mut lo = from.saturating_sub(spare);
    while !text.is_char_boundary(lo) {
        lo -= 1;
    }
    let mut hi = (to + spare).min(text.len()).min(lo + most);
    while !text.is_char_boundary(hi) {
        hi += 1;
    }
    let cut = |is: bool| if is { "…" } else { "" };
    let line = crate::words::one_line(&text[lo..hi]);
    format!("{}{line}{}", cut(lo > 0), cut(hi < text.len()))
}
