//! What was said, as passages.
//!
//! A passage is a few turns in a row of one session, or a piece of a long one: a
//! short turn alone says too little of what it is about. Its number is that of
//! its first turn's row times [`PIECES`], plus which piece of that turn it is;
//! the turns joined to it are kept beside it, and its text is read from their
//! rows. It is a document of [`crag_find`] as a note is, with the folder it was
//! said in for its project, and is read twice as a note is: when it is said, by
//! its own words, and by the encoder after.

use super::parts::{gather, stored, Of, Part};
use super::rows::{self, get, put, Rows};
use super::{again, at_one_moment, Ask, Found, Row};
use crate::observe::{folder_key, Seen, OPERATOR};
use crate::store::together;
use anyhow::Result;
use crag_find::maths::ln_1p;
use crag_find::{lists, rank, words, Doc, Encoder, Index, Note};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// A passage grows by whole turns until it would pass this many characters, and a
/// longer turn is cut into pieces of about this many. Which piece it is is part
/// of a passage's number, so to change this is to cut every ledger anew.
const PASSAGE: usize = 600;

/// The most pieces of one turn. What a longer one has over is in the last.
const PIECES: i64 = 64;

/// How many passages the encoder has read wait before they are folded.
const FOLDED: usize = 64;

/// The most characters of what was said that are quoted.
const QUOTED: usize = 200;

/// Where a row of `seen_new` stands. A trigger marked a turn: it is to be cut.
const MARKED: i64 = -2;
/// A passage of which only its turns are known. Those of an older ledger wait like
/// this for the encoder, so that no prompt looks through thousands.
const CUT: i64 = -1;
/// It is found by its own words, ...
const OWN: i64 = 0;
/// ... and by those the encoder gave it.
const READ: i64 = 1;

struct Passage {
    number: i64,
    session: u32,
    /// The rows of the turns joined to its first.
    turns: Vec<i64>,
}

/// What a passage says: its first turn, with the text of all of it, and when its
/// last was said.
struct Said {
    row: Row,
    until: String,
}

/// Turns as they are kept: each as how much larger its row's number is than the
/// one before.
fn pack_turns(first: i64, turns: &[i64]) -> Vec<u8> {
    let (mut out, mut last) = (Vec::new(), first);
    for t in turns {
        put(&mut out, (t - last) as u64);
        last = *t;
    }
    out
}

/// `text` cut at spaces into pieces of about [`PASSAGE`] characters.
fn pieces(text: &str) -> Vec<&str> {
    let (mut out, mut from, mut at, mut size) = (Vec::new(), 0, 0, 0);
    for word in text.split_inclusive(char::is_whitespace) {
        let n = word.chars().count();
        if size > 0 && size + n > PASSAGE && out.len() + 1 < PIECES as usize {
            out.push(text[from..at].trim());
            (from, size) = (at, 0);
        }
        (at, size) = (at + word.len(), size + n);
    }
    out.push(text[from..].trim());
    out.retain(|p| !p.is_empty());
    out
}

impl Passage {
    fn of(number: i64, session: u32, turns: &[u8]) -> Passage {
        let (mut all, mut at, mut last) = (Vec::new(), 0, number / PIECES);
        while let Some(step) = get(turns, &mut at) {
            last += step as i64;
            all.push(last);
        }
        Passage {
            number,
            session,
            turns: all,
        }
    }

    fn packed_turns(&self) -> Vec<u8> {
        pack_turns(self.number / PIECES, &self.turns)
    }

    /// It, read from its rows; none when they are gone. When `named`, a turn that
    /// is not the operator's says whose it is.
    fn said(&self, rows: &mut Rows, named: bool) -> Result<Option<Said>> {
        let by = |r: &Row| match (r.seen.as_str(), r.said_by.as_deref()) {
            _ if !named => String::new(),
            (seen, _) if seen == Seen::Reply.as_str() => "reply: ".to_string(),
            (_, Some(by)) if by != OPERATOR => format!("{by}: "),
            _ => String::new(),
        };
        let Some(mut row) = rows.get(self.number / PIECES)? else {
            return Ok(None);
        };
        let piece = (self.number % PIECES) as usize;
        let Some(own) = pieces(&row.text).get(piece).map(|p| p.to_string()) else {
            return Ok(None);
        };
        let mut text = if piece == 0 { by(&row) } else { String::new() };
        text.push_str(&own);
        let mut until = row.seen_at.clone();
        for turn in &self.turns {
            if let Some(r) = rows.get(*turn)? {
                let first = pieces(&r.text).first().copied().unwrap_or_default();
                text.push_str(&format!("\n{}{first}", by(&r)));
                until = r.seen_at;
            }
        }
        row.text = text;
        Ok(Some(Said { row, until }))
    }

    /// It as it is found. None when its number is too large for the index.
    fn doc(&self, said: &Said, encoder: Option<&Encoder>) -> Option<Doc> {
        let at = crate::clock::unix_seconds(&said.until).unwrap_or(0);
        let note = Note {
            number: u32::try_from(self.number).ok()?,
            saved_at: at.clamp(0, i64::from(u32::MAX)) as u32,
            body: &crate::words::one_line(&said.row.text),
            ..Default::default()
        };
        Some(Doc::of(&note, encoder))
    }

    /// Put it with those that wait, unread. `now` it is found by its own words.
    fn put(&self, conn: &Connection, now: bool) -> Result<()> {
        let mut doc = None;
        if now {
            let said = self.said(&mut Rows::new(conn), false)?;
            doc = said.as_ref().and_then(|s| self.doc(s, None)).zip(said);
        }
        let doc = match doc {
            Some((doc, said)) => at_place(conn, doc, &said.row)?,
            None => Vec::new(),
        };
        conn.prepare_cached(
            "INSERT OR REPLACE INTO seen_new (row, read, session, turns, doc)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![
            self.number,
            if doc.is_empty() { CUT } else { OWN },
            self.session,
            self.packed_turns(),
            doc,
        ])?;
        Ok(())
    }
}

/// The bytes of `doc`, said where `row` was.
fn at_place(conn: &Connection, mut doc: Doc, row: &Row) -> Result<Vec<u8>> {
    doc.project = short(rows::place(conn, row)?);
    Ok(doc.to_bytes())
}

/// The number of a place in the two bytes a document has for it. Those past the
/// last share one, and rank as any other place does.
fn short(place: u32) -> u16 {
    u16::try_from(place).unwrap_or(u16::MAX)
}

/// Have a trigger mark every turn as it is recorded, by whomever, an older crag
/// included. The turns a ledger has from before are cut now, and the encoder reads
/// them, the newest first, before they are found.
pub(super) fn watch(conn: &Connection) -> Result<()> {
    let watched = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'trigger' AND name = 'said_added'")?
        .exists([])?;
    if watched {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO seen_new (row, read) SELECT id * ?1, ?2 FROM observations
          WHERE seen IN ('message', 'reply')",
        [PIECES, MARKED],
    )?;
    cut(conn, false)?;
    conn.execute_batch(&format!(
        "CREATE TRIGGER said_added AFTER INSERT ON observations
             WHEN new.seen IN ('message', 'reply') BEGIN
             INSERT INTO seen_new (row, read) SELECT new.id * {PIECES}, {MARKED}
              WHERE NOT EXISTS (SELECT 1 FROM seen_new WHERE row = new.id * {PIECES});
         END;"
    ))?;
    Ok(())
}

/// Cut the turns marked since into passages, in the caller's transaction. `now`
/// they are found by their own words.
pub(super) fn cut(conn: &Connection, now: bool) -> Result<()> {
    let mut stmt = conn.prepare_cached("SELECT row FROM seen_new WHERE read = ?1 ORDER BY row")?;
    let marked = stmt.query_map([MARKED], |r| r.get(0))?;
    let marked: Vec<i64> = marked.collect::<rusqlite::Result<_>>()?;
    let mut rows = Rows::new(conn);
    for number in marked {
        conn.prepare_cached("DELETE FROM seen_new WHERE row = ?1")?
            .execute([number])?;
        if let Some(row) = rows.get(number / PIECES)? {
            cut_one(conn, &row, now)?;
        }
    }
    Ok(())
}

fn cut_one(conn: &Connection, row: &Row, now: bool) -> Result<()> {
    let all = pieces(&row.text);
    let Some(first) = all.first() else {
        return Ok(());
    };
    // One the harness gave no session goes with the others of its folder.
    let session = rows::number(row.session_id.as_deref().unwrap_or(&row.folder));
    let last = conn
        .prepare_cached(
            "SELECT row, turns FROM seen_new WHERE session = ?1 ORDER BY row DESC LIMIT 1",
        )?
        .query_row([session], |r| {
            Ok(Passage::of(r.get(0)?, session, &r.get::<_, Vec<u8>>(1)?))
        })
        .optional()?;
    let mut joined = 0;
    // What an import brought in is never joined to what was said live: it is taken
    // back whole.
    let import = |id: i64| super::imported::import_of(conn, id);
    let last = match last {
        Some(p) if import(p.number / PIECES)? == import(row.id)? => Some(p),
        _ => None,
    };
    if let Some(mut p) = last {
        let long = p.said(&mut Rows::new(conn), false)?;
        let long = long.map_or(PASSAGE, |s| s.row.text.chars().count());
        if long + 1 + first.chars().count() <= PASSAGE {
            p.turns.push(row.id);
            p.put(conn, now)?;
            joined = 1;
        }
    }
    for piece in joined..all.len() {
        let number = row.id * PIECES + piece as i64;
        Passage::of(number, session, &[]).put(conn, now)?;
    }
    Ok(())
}

pub(super) fn unread_count(conn: &Connection) -> Result<i64> {
    let unread = "SELECT COUNT(*) FROM seen_new WHERE read < ?1";
    Ok(conn.query_row(unread, [READ], |r| r.get(0))?)
}

pub(super) fn held(conn: &Connection, question: &str) -> Result<(u64, Vec<u64>)> {
    let asked = words::query(question);
    let mut has = vec![0; asked.len()];
    let mut all = 0;
    let mut parts =
        conn.prepare_cached("SELECT facts FROM seen_part WHERE said = 1 AND rows > 0")?;
    let mut parts = parts.query([])?;
    while let Some(p) = parts.next()? {
        all += lists::numbers(p.get_ref(0)?.as_blob()?).count() as u64;
    }
    let mut list = conn.prepare_cached(
        "SELECT rows FROM seen_list WHERE term = ?1
            AND part IN (SELECT id FROM seen_part WHERE said = 1 AND rows > 0)",
    )?;
    for (word, has) in asked.iter().zip(&mut has) {
        let mut lists_of = list.query([stored(*word)])?;
        while let Some(l) = lists_of.next()? {
            lists::each(l.get_ref(0)?.as_blob()?, |_, _| *has += 1);
        }
    }
    let mut new = conn.prepare_cached("SELECT doc FROM seen_new WHERE read >= ?1")?;
    let mut new = new.query([OWN])?;
    while let Some(p) = new.next()? {
        let doc = p.get_ref(0)?.as_blob()?;
        all += 1;
        for (word, has) in asked.iter().zip(&mut has) {
            *has += u64::from(lists::weight_in(doc, *word).is_some());
        }
    }
    Ok((all, has))
}

pub(super) fn read_some(conn: &Connection, encoder: &Encoder, most: usize) -> Result<usize> {
    let marked = conn
        .prepare_cached("SELECT 1 FROM seen_new WHERE read = ?1")?
        .exists([MARKED])?;
    if marked {
        together(conn, |conn| cut(conn, true))?;
    }
    let unread = at_one_moment(conn, |conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT row, session, turns FROM seen_new WHERE read IN (?1, ?2)
              ORDER BY row DESC LIMIT ?3",
        )?;
        let of = stmt.query_map([CUT, OWN, most as i64], |r| {
            Ok(Passage::of(r.get(0)?, r.get(1)?, &r.get::<_, Vec<u8>>(2)?))
        })?;
        let mut rows = Rows::new(conn);
        let mut out = Vec::new();
        for p in of {
            let p = p?;
            let said = p.said(&mut rows, false)?;
            out.push((p, said));
        }
        Ok(out)
    })?;
    let count = unread.len();
    // The slow part, which touches no ledger.
    let read = unread.into_iter().map(|(p, said)| {
        let doc = said.as_ref().and_then(|s| p.doc(s, Some(encoder)));
        (p, doc.zip(said))
    });
    let read: Vec<_> = read.collect();
    if count > 0 {
        together(conn, |conn| {
            for (p, read) in &read {
                keep(conn, p, read.as_ref())?;
            }
            Ok(())
        })?;
    }
    fold(conn)?;
    Ok(count)
}

/// Keep what the encoder read of a passage, unless it has grown since.
fn keep(conn: &Connection, p: &Passage, read: Option<&(Doc, Said)>) -> Result<()> {
    let turns = p.packed_turns();
    match read {
        Some((doc, said)) => conn
            .prepare_cached(
                "UPDATE seen_new SET read = ?3, doc = ?4 WHERE row = ?1 AND turns = ?2",
            )?
            .execute(params![
                p.number,
                turns,
                READ,
                at_place(conn, doc.clone(), &said.row)?
            ])?,
        // Its rows are gone: there is nothing to read, now or ever.
        None => conn
            .prepare_cached("DELETE FROM seen_new WHERE row = ?1 AND turns = ?2")?
            .execute(params![p.number, turns])?,
    };
    Ok(())
}

/// A passage as `seen_new` has it: its number, session, turns and document.
type New = (i64, u32, Vec<u8>, Vec<u8>);

/// The passages that wait and have been read this far, in order of number.
fn new(conn: &Connection, read: i64) -> Result<Vec<New>> {
    let mut stmt = conn.prepare_cached(
        "SELECT row, session, turns, doc FROM seen_new WHERE read >= ?1 ORDER BY row",
    )?;
    let all = stmt.query_map([read], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
}

/// Fold the passages the encoder has read into a part, once enough of them wait.
/// Those grow no more: the next turn of their session begins a new one.
fn fold(conn: &Connection) -> Result<()> {
    let read = new(conn, READ)?;
    if read.len() >= FOLDED {
        let docs: Vec<Doc> = read.iter().filter_map(|p| Doc::from_bytes(&p.3)).collect();
        let made = lists::part(&docs);
        let mut part = Part {
            first: read[0].0,
            rows: docs.len(),
            facts: made.facts,
            lists: made.lists,
            ..Default::default()
        };
        for (_, session, turns, _) in &read {
            put_who(&mut part.who, *session, turns);
        }
        together(conn, |conn| {
            for (number, _, turns, doc) in &read {
                let same = conn
                    .prepare_cached(
                        "SELECT 1 FROM seen_new WHERE row = ?1 AND turns = ?2 AND doc = ?3",
                    )?
                    .exists(params![number, turns, doc])?;
                // One has grown since: they are folded another time.
                if !same {
                    return Ok(());
                }
            }
            for (number, ..) in &read {
                conn.prepare_cached("DELETE FROM seen_new WHERE row = ?1")?
                    .execute([number])?;
            }
            part.put(conn, Of::Said)
        })?;
    }
    gather(conn, Of::Said)
}

/// Whose a passage of a part is: its session, how many bytes its turns take, and
/// its turns.
fn put_who(out: &mut Vec<u8>, session: u32, turns: &[u8]) {
    out.extend_from_slice(&session.to_le_bytes());
    put(out, turns.len() as u64);
    out.extend_from_slice(turns);
}

/// The session and the turns of a passage, as a part has them.
type Who<'a> = (u32, &'a [u8]);

/// Whose each passage of a part is, in order.
fn who(b: &[u8]) -> Vec<Who<'_>> {
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(session) = b.get(at..).and_then(|b| b.first_chunk()) {
        at += session.len();
        let long = get(b, &mut at).unwrap_or(0) as usize;
        let turns = b.get(at..).and_then(|b| b.get(..long)).unwrap_or_default();
        out.push((u32::from_le_bytes(*session), turns));
        at += turns.len();
    }
    out
}

/// Take every passage out that a turn of `gone` is part of, whoever holds it. The
/// turns of it that stay are marked, and cut again.
pub(super) fn take_out(conn: &Connection, gone: &HashSet<i64>) -> Result<()> {
    // A turn that is cut again is cut whole: every passage with a piece of it goes
    // too, and so on until no passage has only a part of one.
    let mut touched = gone.clone();
    let all = passages(conn)?;
    loop {
        let before = touched.len();
        for turns in &all {
            if turns.iter().any(|t| touched.contains(t)) {
                touched.extend(turns);
            }
        }
        if touched.len() == before {
            break;
        }
    }
    drop(all);
    super::gone::overwriting(conn, |conn| {
        for part in super::gone::parts(conn, Of::Said)? {
            let Some(facts) = super::gone::facts_of(conn, part)? else {
                continue;
            };
            let stays: Vec<bool> = lists::numbers(&facts)
                .map(|n| !touched.contains(&(i64::from(n) / PIECES)))
                .collect();
            if stays.iter().all(|s| *s) {
                continue;
            }
            let theirs: Vec<u8> =
                conn.query_row("SELECT who FROM seen_part WHERE id = ?1", [part], |r| {
                    r.get(0)
                })?;
            let mut left = Vec::new();
            for ((session, turns), _) in who(&theirs).iter().zip(&stays).filter(|w| *w.1) {
                put_who(&mut left, *session, turns);
            }
            let kept = facts.as_chunks::<{ lists::FACTS }>().0.iter().zip(&stays);
            let kept: Vec<u8> = kept.filter(|f| *f.1).flat_map(|f| *f.0).collect();
            super::gone::shrink(conn, part, &stays, true)?;
            conn.execute(
                "UPDATE seen_part SET rows = ?2, facts = ?3, who = ?4 WHERE id = ?1",
                params![
                    part,
                    stays.iter().filter(|s| **s).count() as i64,
                    kept,
                    left
                ],
            )?;
            conn.execute("DELETE FROM seen_part WHERE id = ?1 AND rows = 0", [part])?;
        }
        for turn in &touched {
            conn.prepare_cached("DELETE FROM seen_new WHERE row >= ?1 AND row < ?2")?
                .execute([turn * PIECES, (turn + 1) * PIECES])?;
        }
        let mut again: Vec<i64> = touched.difference(gone).copied().collect();
        again.sort_unstable();
        for turn in again {
            conn.prepare_cached("INSERT OR REPLACE INTO seen_new (row, read) VALUES (?1, ?2)")?
                .execute([turn * PIECES, MARKED])?;
        }
        cut(conn, true)
    })
}

/// The rows of the turns of every passage, its first one first.
fn passages(conn: &Connection) -> Result<Vec<Vec<i64>>> {
    let turns = |number: i64, turns: &[u8]| {
        let p = Passage::of(number, 0, turns);
        let mut all = vec![number / PIECES];
        all.extend(p.turns);
        all
    };
    let mut out = Vec::new();
    let mut stmt = conn.prepare("SELECT facts, who FROM seen_part WHERE said = 1 AND rows > 0")?;
    let mut parts = stmt.query([])?;
    while let Some(p) = parts.next()? {
        let whose = p.get_ref(1)?.as_blob()?;
        for (number, (_, of)) in lists::numbers(p.get_ref(0)?.as_blob()?).zip(who(whose)) {
            out.push(turns(i64::from(number), of));
        }
    }
    let mut stmt = conn.prepare("SELECT row, turns FROM seen_new")?;
    let mut new = stmt.query([])?;
    while let Some(p) = new.next()? {
        out.push(turns(p.get(0)?, p.get_ref(1)?.as_blob()?));
    }
    Ok(out)
}

/// A passage that was found, with the rows of the turns joined to its first.
pub(super) type Talk = (Found, HashSet<i64>);

pub(super) fn said(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Talk>> {
    if most == 0 || ask.query.trim().is_empty() {
        return Ok(Vec::new());
    }
    at_one_moment(conn, |conn| find(conn, ask, most))
}

struct Folded {
    id: i64,
    facts: Vec<u8>,
    who: Vec<u8>,
}

fn find(conn: &Connection, ask: &Ask, most: usize) -> Result<Vec<Talk>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, facts, who FROM seen_part WHERE said = 1 AND rows > 0 ORDER BY id",
    )?;
    let parts = stmt.query_map([], |r| {
        Ok(Folded {
            id: r.get(0)?,
            facts: r.get(1)?,
            who: r.get(2)?,
        })
    })?;
    let parts: Vec<Folded> = parts.collect::<rusqlite::Result<_>>()?;
    let new = new(conn, OWN)?;
    let near = ask.folder.map(folder_key);
    let near = |folder: &str| near.as_deref().is_some_and(|f| rows::under(folder, f));
    let here: Vec<u16> = rows::places(conn)?
        .iter()
        .filter(|p| near(&p.folder) || !p.project.is_empty() && ask.here.contains(&p.project))
        .map(|p| short(p.id))
        .collect();
    let now = crate::store::stamp::now().as_secs();
    let question = crag_find::Ask {
        prompt: ask.query,
        here: &here,
        now: u32::try_from(now).unwrap_or(u32::MAX),
        ..Default::default()
    };
    let facts: Vec<&[u8]> = parts.iter().map(|p| p.facts.as_slice()).collect();
    let docs: Vec<&[u8]> = new.iter().map(|p| p.3.as_slice()).collect();
    let index = Index {
        parts: &facts,
        new: &docs,
    };
    let mut list =
        conn.prepare_cached("SELECT rows FROM seen_list WHERE part = ?1 AND term = ?2")?;
    // How many passages have each term, for the quote.
    let mut having: HashMap<u32, usize> = HashMap::new();
    let ranked = rank(&question, &index, |part, term, read| -> Result<()> {
        let mut rows = list.query(params![parts[part].id, stored(term)])?;
        if let Some(r) = rows.next()? {
            let list = r.get_ref(0)?.as_blob()?;
            if term & words::WORD != 0 {
                let mut n = 0;
                lists::each(list, |_, _| n += 1);
                *having.entry(term).or_default() += n;
            }
            read(list);
        }
        Ok(())
    })?;
    let folded: usize = facts.iter().map(|f| lists::numbers(f).count()).sum();
    let quote = Quote::of(ask.query, folded + docs.len(), |word| {
        let new = docs.iter().filter(|d| lists::weight_in(d, word).is_some());
        having.get(&word).unwrap_or(&0) + new.count()
    });

    // Whose the passages of a part are is read once one of them is wanted.
    let mut whose: Vec<Option<Vec<Who>>> = vec![None; parts.len()];
    let mut passage = |number: i64| {
        if let Ok(i) = new.binary_search_by_key(&number, |p| p.0) {
            return Some(Passage::of(number, new[i].1, &new[i].2));
        }
        let (i, at) = parts.iter().enumerate().find_map(|(i, p)| {
            let at = lists::numbers(&p.facts).position(|n| i64::from(n) == number)?;
            Some((i, at))
        })?;
        let who = whose[i].get_or_insert_with(|| who(&parts[i].who));
        who.get(at)
            .map(|(session, turns)| Passage::of(number, *session, turns))
    };
    let but = ask.but.map(rows::number);
    let mut rows = Rows::new(conn);
    let mut out: Vec<Talk> = Vec::new();
    for (number, score) in ranked {
        if out.len() == most {
            break;
        }
        let Some(p) = passage(i64::from(number)).filter(|p| Some(p.session) != but) else {
            continue;
        };
        let Some(Said { row, until }) = p.said(&mut rows, true)? else {
            continue;
        };
        // The very same said again is given once, with when else.
        if let Some(before) = out.iter_mut().find(|f| f.0.row.text == row.text) {
            again(&mut before.0, row.seen_at);
            continue;
        }
        let found = Found {
            part: quote.from(&row.text),
            score,
            also: Vec::new(),
            until,
            row,
        };
        out.push((found, p.turns.into_iter().collect()));
    }
    Ok(out)
}

/// What is quoted of a passage: the stretch of it with the most of the question.
struct Quote {
    /// Each word asked for, with what it is worth: the fewer passages have it, the
    /// more.
    asked: Vec<(u32, f32)>,
}

/// A word of a passage.
struct Word {
    /// Which of those asked for it is.
    which: Option<usize>,
    /// Where it stands, in characters, and where it begins in bytes.
    from: usize,
    to: usize,
    byte: usize,
    /// What it counts for to begin with it.
    begins: f32,
}

/// Of two stretches that have about as much of the question, the one that begins
/// as a line does is quoted, or else as a sentence does.
const LINE: f32 = 0.1;
const SENTENCE: f32 = 0.05;

impl Quote {
    fn of(query: &str, passages: usize, having: impl Fn(u32) -> usize) -> Quote {
        let worth = |w: u32| {
            let (n, have) = (passages as f32, having(w) as f32);
            ln_1p((n - have + 0.5).max(0.0) / (have + 0.5))
        };
        let asked = words::query(query).into_iter().map(|w| (w, worth(w)));
        Quote {
            asked: asked.collect(),
        }
    }

    fn words(&self, text: &str) -> Vec<Word> {
        let mut out: Vec<Word> = Vec::new();
        let (mut chars, mut at) = (0, 0);
        words::each(text, |w, from, to| {
            let gap = &text[at..from];
            let begins = if out.is_empty() || gap.contains('\n') {
                LINE
            } else if gap.contains(". ") || gap.contains("! ") || gap.contains("? ") {
                SENTENCE
            } else {
                0.0
            };
            let start = chars + gap.chars().count();
            chars = start + text[from..to].chars().count();
            at = to;
            out.push(Word {
                which: self.asked.iter().position(|a| a.0 == w),
                from: start,
                to: chars,
                byte: from,
                begins,
            });
        });
        out
    }

    /// At most [`QUOTED`] characters of `text`, on one line.
    fn from(&self, text: &str) -> String {
        let all = self.words(text);
        let sum = |has: &[bool]| {
            let has = self.asked.iter().zip(has).filter(|h| *h.1);
            has.fold(0.0, |a, h| a + h.0 .1)
        };
        let has = |some: &[Word]| {
            let mut has = vec![false; self.asked.len()];
            some.iter()
                .filter_map(|w| w.which)
                .for_each(|i| has[i] = true);
            has
        };
        let most = sum(&has(&all)).max(1e-9);
        let (mut best, mut end) = ((-1.0, 0), 0);
        for (i, first) in all.iter().enumerate() {
            while end < all.len() && all[end].to <= first.from + QUOTED {
                end += 1;
            }
            let score = sum(&has(&all[i..end.max(i)])) / most + first.begins;
            if score > best.0 + 1e-6 {
                best = (score, first.byte);
            }
        }
        let line = crate::words::one_line(&text[best.1..]);
        let Some((end, _)) = line.char_indices().nth(QUOTED) else {
            return line;
        };
        // Whole words, unless one alone is longer.
        let whole = match line[end..].starts_with(' ') {
            true => Some(end),
            false => line[..end].rfind(' '),
        };
        line[..whole.unwrap_or(end)].trim_end().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_cut_at_spaces_and_no_word_of_it_is_lost() {
        let text = "word ".repeat(400);
        let all = pieces(&text);
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|p| p.chars().count() <= PASSAGE));
        assert_eq!(all.join(" "), text.trim());
        assert_eq!(pieces("  \n "), [""; 0]);
        assert_eq!(pieces(" one\ntwo "), ["one\ntwo"]);
        let long = "é".repeat(700);
        assert_eq!(pieces(&long), [long.as_str()], "a word is not cut");
        let endless = format!("{} ", "x".repeat(400)).repeat(100);
        let all = pieces(&endless);
        assert_eq!(all.len(), PIECES as usize, "the last has what is over");
        assert_eq!(all.join(" "), endless.trim());
    }

    #[test]
    fn turns_and_whose_they_are_come_back_as_they_went_in() {
        let turns = [905, 906, 1_400];
        let packed = pack_turns(900, &turns);
        let p = Passage::of(900 * PIECES + 2, 7, &packed);
        assert_eq!((p.turns.as_slice(), p.packed_turns()), (&turns[..], packed));
        let mut b = Vec::new();
        put_who(&mut b, 7, &p.packed_turns());
        put_who(&mut b, 8, &[]);
        put_who(&mut b, u32::MAX, &[1, 2]);
        let all = [
            (7, &p.packed_turns()[..]),
            (8, &[][..]),
            (u32::MAX, &[1, 2][..]),
        ];
        assert_eq!(who(&b), all);
        assert!(who(&b[..b.len() - 1]).len() <= 3, "and none is made up");
    }

    #[test]
    fn a_quote_is_the_stretch_with_the_most_of_the_question_from_where_it_begins() {
        let quote = |q: &str, text: &str| Quote::of(q, 100, |_| 3).from(text);
        let filler = "Nothing of note was said about anything else that day. ".repeat(6);
        let text =
            format!("{filler}\nThe kettle went to Berlin in May, with the teapot.\n{filler}");
        let got = quote("when did the kettle go to Berlin?", &text);
        assert!(got.starts_with("The kettle went to Berlin"), "{got}");
        assert!(
            got.chars().count() <= QUOTED && got.contains("teapot. Nothing"),
            "{got}"
        );
        assert!(
            text.contains(got.rsplit(' ').next().unwrap()),
            "whole words"
        );
        // With nothing of the question, its beginning.
        assert!(quote("zebra", &text).starts_with("Nothing of note"));
        assert_eq!(quote("zebra", "short"), "short");
        assert_eq!(quote("zebra", ""), "");
        let long = "x".repeat(300);
        assert_eq!(quote("zebra", &long).len(), QUOTED);
    }

    #[test]
    fn a_rare_word_decides_what_is_quoted() {
        let having = |w: u32| match w == words::query("teapot")[0] {
            true => 1,
            false => 90,
        };
        let filler = "Then the kettle was boiled for the guests and boiled again. ".repeat(5);
        let text = format!("{filler}Somebody broke the teapot. {filler}");
        let got = Quote::of("boiled kettle teapot", 100, having).from(&text);
        assert!(got.contains("teapot"), "{got}");
    }
}
