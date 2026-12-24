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
use super::{again, asked_for, at_one_moment, Ask, Found, Row};
use crate::observe::{folder_key, Seen, OPERATOR};
use crate::session::given;
use crate::store::together;
use anyhow::Result;
use crag_find::maths::ln_1p;
use crag_find::{lists, rank, when, words, Doc, Encoder, Index, Note};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A passage grows by whole turns until it would pass this many characters, and a
/// longer turn is cut into pieces of about this many. Which piece it is is part
/// of a passage's number, so to change this is to cut every ledger anew.
const PASSAGE: usize = 600;

/// The most pieces of one turn. What a longer one has over is in the last.
const PIECES: i64 = 64;

/// How many passages the encoder has read wait before they are folded.
const FOLDED: usize = 64;

/// The most characters of what was said that are quoted beside a prompt, ...
pub(super) const QUOTED: usize = 200;
/// ... and in the answer to a search: a number or a name often stands a sentence
/// away from the words that were asked for.
pub(super) const TOLD: usize = 400;

/// Where the words are wanted whole, a turn of up to this many characters is given
/// whole for any passage of it, ...
const OPEN: usize = 3_000;
/// ... of the first so many passages. The others are given as they are.
const OPENED: usize = 12;

/// The most characters of how a list opens that are said before the item of it
/// that was asked for.
const OPENS: usize = 120;

/// Where the words are wanted whole, for each passage this many more of the
/// operator's own messages follow. What an agent says is long and mostly known to
/// any agent; what the operator said of himself is short, and stands nowhere else.
const MESSAGES: usize = 2;
/// The most characters of one that is given for the reply it was answered with.
const MESSAGE: usize = 1_200;

/// How many rows before a reply the message it answers is looked for in: between
/// them is what was done for it. And the most characters that are given of it.
const ANSWERS: i64 = 40;
const ANSWERED: usize = 600;

/// What stands for what was left out between two stretches of a turn.
const GAP: &str = "\n...\n";

/// Where a row of `seen_new` stands. A trigger marked a turn: it is to be cut.
const MARKED: i64 = -2;
/// A passage of which only its turns are known. Those of an older ledger wait like
/// this for the encoder, so that no prompt looks through thousands.
const CUT: i64 = -1;
/// It is found by its own words, ...
const OWN: i64 = 0;
/// ... and by those the encoder gave it.
const READ: i64 = 1;

/// Passages the encoder read before they are made ([`read_ahead`]), by their numbers: each
/// with the turns joined to its first.
pub(super) type Read = HashMap<i64, (Vec<i64>, Doc)>;

#[derive(Clone)]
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

    /// The rows of its turns, the first one first.
    fn rows(&self) -> impl Iterator<Item = i64> + '_ {
        std::iter::once(self.number / PIECES).chain(self.turns.iter().copied())
    }

    /// The row of its last turn.
    fn last(&self) -> i64 {
        self.rows().max().unwrap_or(0)
    }

    /// Whatever a prompt can have been given of it, by which it is known that it was
    /// ([`given::key`]): all of it, or a quote that begins at any word. It can have been
    /// given before its last turns were said.
    fn quotes(&self, rows: &mut Rows, out: &mut Vec<String>) -> Result<()> {
        for joined in 0..=self.turns.len() {
            let p = Passage {
                turns: self.turns[..joined].to_vec(),
                ..*self
            };
            let Some(said) = p.said(rows, true, false)? else {
                return Ok(());
            };
            let text = said.row.text;
            out.push(quoted(&text, 0, QUOTED));
            words::each(&text, |_, from, _| out.push(quoted(&text, from, QUOTED)));
            out.push(text);
        }
        Ok(())
    }

    /// It, read from its rows; none when they are gone. When `named`, a turn that
    /// is not the operator's says whose it is, and when `each`, one of the
    /// operator's that comes after another turn does too.
    fn said(&self, rows: &mut Rows, named: bool, each: bool) -> Result<Option<Said>> {
        let by = |r: &Row, after: bool| match named {
            true if after && each => joined(r),
            true => by(r),
            false => String::new(),
        };
        let Some(mut row) = rows.get(self.number / PIECES)? else {
            return Ok(None);
        };
        let piece = (self.number % PIECES) as usize;
        let Some(own) = pieces(&row.text).get(piece).map(|p| p.to_string()) else {
            return Ok(None);
        };
        let mut text = if piece == 0 {
            by(&row, false)
        } else {
            String::new()
        };
        text.push_str(&own);
        let mut until = row.seen_at.clone();
        for turn in &self.turns {
            if let Some(r) = rows.get(*turn)? {
                let first = pieces(&r.text).first().copied().unwrap_or_default();
                text.push_str(&format!("\n{}{first}", by(&r, true)));
                until = r.seen_at;
            }
        }
        row.text = text;
        Ok(Some(Said { row, until }))
    }

    /// What there is to say of it when its words are wanted whole and it is one
    /// piece of a longer turn: all of a turn of up to [`OPEN`] characters, else the
    /// pieces beside it too, and the one with item `item` of the list the turn is.
    /// With it the numbers of the passages it gives, without those `given` before.
    /// None when it is a whole turn.
    fn opened(
        &self,
        rows: &mut Rows,
        item: Option<u32>,
        given: &HashSet<i64>,
    ) -> Result<Option<(String, Vec<i64>)>> {
        let turn = self.number / PIECES;
        let Some(row) = rows.get(turn)? else {
            return Ok(None);
        };
        let all = pieces(&row.text);
        let at = (self.number % PIECES) as usize;
        if all.len() < 2 || at >= all.len() {
            return Ok(None);
        }
        let mut give = vec![row.text.chars().count() <= OPEN; all.len()];
        give[at.saturating_sub(1)..(at + 2).min(all.len())].fill(true);
        let begins = |p: &str| p.as_ptr() as usize - row.text.as_ptr() as usize;
        if let Some(from) = item.and_then(|n| when::item(&row.text, n)) {
            let of = all.iter().rposition(|p| begins(p) <= from);
            give[of.unwrap_or(0)] = true;
        }
        for (i, g) in give.iter_mut().enumerate() {
            *g &= i == at || !given.contains(&(turn * PIECES + i as i64));
        }
        // Whose turn it is is said where it begins.
        let mut text = if give[0] { by(&row) } else { String::new() };
        let mut last: Option<usize> = None;
        for i in (0..all.len()).filter(|i| give[*i]) {
            match last {
                Some(before) if before + 1 == i => {
                    let end = begins(all[before]) + all[before].len();
                    text.push_str(&row.text[end..begins(all[i])]);
                }
                None if i == 0 => {}
                _ => text.push_str(GAP),
            }
            text.push_str(all[i]);
            last = Some(i);
        }
        if last != Some(all.len() - 1) {
            text.push_str(GAP.trim_end());
        }
        for turn in &self.turns {
            if let Some(r) = rows.get(*turn)? {
                text.push_str(&format!("\n{}{}", joined(&r), r.text.trim()));
            }
        }
        let gives = (0..all.len()).filter(|i| give[*i]);
        let gives = gives.map(|i| turn * PIECES + i as i64).collect();
        Ok(Some((text.trim_start().to_string(), gives)))
    }

    /// The message its first turn answers, when that is a reply.
    fn answered(&self, rows: &mut Rows, reply: &Row) -> Result<Option<Row>> {
        if reply.seen != Seen::Reply.as_str() || reply.session_id.is_none() {
            return Ok(None);
        }
        for id in (reply.id - ANSWERS..reply.id).rev() {
            let Some(r) = rows.get(id)? else { continue };
            if r.session_id == reply.session_id && r.seen == Seen::Message.as_str() {
                return Ok(Some(r));
            }
        }
        Ok(None)
    }

    /// Item `n` of the list that its first turn is, after how the turn opens, in at
    /// most `most` characters on one line. None when the turn is no such list.
    fn listed(&self, rows: &mut Rows, n: u32, most: usize) -> Result<Option<String>> {
        let Some(row) = rows.get(self.number / PIECES)? else {
            return Ok(None);
        };
        let Some(at) = when::item(&row.text, n) else {
            return Ok(None);
        };
        let opens = row.text[..at].trim_start().lines().next();
        let mut out = crate::text::cut(opens.unwrap_or_default(), OPENS);
        if !out.is_empty() {
            out.push_str(" ... ");
        }
        let left = most.saturating_sub(out.chars().count());
        out.push_str(&crate::text::cut(&row.text[at..], left));
        Ok(Some(out))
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

    /// Put it with those that wait, unread, unless it is one of those that were `read` ahead.
    /// `now` it is found by its own words.
    fn put(&self, conn: &Connection, now: bool, read: &Read) -> Result<()> {
        let mut doc = None;
        let known = read.get(&self.number).filter(|read| read.0 == self.turns);
        if now {
            let said = self.said(&mut Rows::new(conn), false, false)?;
            let own = |said: &Said| match known {
                Some((_, doc)) => Some(doc.clone()),
                None => self.doc(said, None),
            };
            doc = said.as_ref().and_then(own).zip(said);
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
            match (doc.is_empty(), known) {
                (true, _) => CUT,
                (_, None) => OWN,
                (_, Some(_)) => READ,
            },
            self.session,
            self.packed_turns(),
            doc,
        ])?;
        Ok(())
    }
}

/// Whose turn `r` is, where it is not the operator's.
fn by(r: &Row) -> String {
    match (r.seen.as_str(), r.said_by.as_deref()) {
        (seen, _) if seen == Seen::Reply.as_str() => "reply: ".to_string(),
        (_, Some(by)) if by != OPERATOR => format!("{by}: "),
        _ => String::new(),
    }
}

/// Whose turn `r` is, after another one.
fn joined(r: &Row) -> String {
    let by = by(r);
    match by.is_empty() {
        true => "operator: ".to_string(),
        false => by,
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
            let before = right_before(conn, &row)?;
            for p in made_of(&mut rows, &row, before)? {
                p.put(conn, now, &Read::new())?;
            }
        }
    }
    Ok(())
}

/// The number of the session `row` is of. One the harness gave no session goes with the
/// others of its folder.
fn session_of(row: &Row) -> u32 {
    rows::number(row.session_id.as_deref().unwrap_or(&row.folder))
}

/// The passage that ends with what was said right before `row` in its session, while it
/// waits. One that something was said after is another moment's: a turn that is joined to
/// it would be found under the time and the number of that.
fn right_before(conn: &Connection, row: &Row) -> Result<Option<Passage>> {
    let session = session_of(row);
    let last = conn
        .prepare_cached(
            "SELECT row, turns FROM seen_new WHERE session = ?1 AND row < ?2
              ORDER BY row DESC LIMIT 1",
        )?
        .query_row(params![session, row.id * PIECES], |r| {
            Ok(Passage::of(r.get(0)?, session, &r.get::<_, Vec<u8>>(1)?))
        })
        .optional()?;
    let Some(p) = last else { return Ok(None) };
    // What an import brought in is never joined to what was said live: it is taken
    // back whole.
    let import = |id: i64| super::imported::import_of(conn, id);
    let is_right_before =
        import(p.number / PIECES)? == import(row.id)? && !rows::said_between(conn, p.last(), row)?;
    Ok(is_right_before.then_some(p))
}

/// The passages the turn `row` is cut into, the first of them joined to the one `before` it
/// where both are short. The next turn can be joined to the last of them.
fn made_of(rows: &mut Rows, row: &Row, before: Option<Passage>) -> Result<Vec<Passage>> {
    let all = pieces(&row.text);
    let mut made = Vec::new();
    if let (Some(first), Some(mut p)) = (all.first(), before) {
        let long = p.said(rows, false, false)?;
        let long = long.map_or(PASSAGE, |s| s.row.text.chars().count());
        if long + 1 + first.chars().count() <= PASSAGE {
            p.turns.push(row.id);
            made.push(p);
        }
    }
    for piece in made.len()..all.len() {
        let number = row.id * PIECES + piece as i64;
        made.push(Passage::of(number, session_of(row), &[]));
    }
    Ok(made)
}

/// The passages that are made of the turns that stay, once `gone` is out of the passages in
/// `groups`, by their numbers.
fn made_again(
    rows: &mut Rows,
    groups: &[BTreeSet<i64>],
    gone: &HashSet<i64>,
) -> Result<BTreeMap<i64, Passage>> {
    let mut all = BTreeMap::new();
    for group in groups {
        let mut before: Option<Passage> = None;
        for turn in group.iter().filter(|turn| !gone.contains(turn)) {
            let Some(row) = rows.get(*turn)? else {
                continue;
            };
            for p in made_of(rows, &row, before.clone())? {
                before = Some(p.clone());
                all.insert(p.number, p);
            }
        }
    }
    Ok(all)
}

/// Has the encoder read what [`take_out`] will make of the turns that stood beside one of
/// `gone`, as far as it comes `until` then.
pub(super) fn read_ahead(
    conn: &Connection,
    gone: &HashSet<i64>,
    until: crate::Deadline,
) -> Result<Read> {
    let said = at_one_moment(conn, |conn| {
        let mut rows = Rows::new(conn);
        let mut said = Vec::new();
        for (_, p) in made_again(&mut rows, &groups(&torn(conn, gone)?.1), gone)? {
            said.extend(p.said(&mut rows, false, false)?.map(|said| (p, said)));
        }
        Ok(said)
    })?;
    if said.is_empty() {
        return Ok(Read::new());
    }
    let encoder = crate::index::encoder();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let read = || -> Vec<(i64, (Vec<i64>, Doc))> {
        let mut read = Vec::new();
        while !until.passed() {
            let next = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some((p, said)) = said.get(next) else {
                break;
            };
            let doc = p.doc(said, Some(&encoder));
            read.extend(doc.map(|doc| (p.number, (p.turns.clone(), doc))));
        }
        read
    };
    Ok(std::thread::scope(|s| {
        let hands = crate::index::hands().min(said.len());
        let hands: Vec<_> = (0..hands).map(|_| s.spawn(read)).collect();
        let all = hands.into_iter().map(|h| h.join().expect("a reader ran"));
        all.flatten().collect()
    }))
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
            let said = p.said(&mut rows, false, false)?;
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

/// Take every passage out that a turn of `gone` is part of, whoever holds it. The turns
/// of it that stay are cut again among themselves: they are neither the last that were
/// said nor next to those of another passage.
pub(super) fn take_out(conn: &Connection, gone: &HashSet<i64>, read: &Read) -> Result<()> {
    let (touched, all) = torn(conn, gone)?;
    super::gone::overwriting(conn, |conn| {
        given::take_back(conn, "said", || {
            let (mut rows, mut words) = (Rows::new(conn), Vec::new());
            for p in all.iter().filter(|p| p.rows().any(|t| gone.contains(&t))) {
                p.quotes(&mut rows, &mut words)?;
            }
            Ok(words)
        })?;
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
        for p in made_again(&mut Rows::new(conn), &groups(&all), gone)?.values() {
            p.put(conn, true, read)?;
        }
        cut(conn, true)
    })
}

/// The passages that `gone` tears apart, and all of their turns. A turn that is cut again is
/// cut whole: every passage with a piece of it is one of them too, and so on until no
/// passage has only a part of one.
fn torn(conn: &Connection, gone: &HashSet<i64>) -> Result<(HashSet<i64>, Vec<Passage>)> {
    let mut touched = gone.clone();
    let mut all = passages(conn)?;
    loop {
        let before = touched.len();
        for p in &all {
            if p.rows().any(|t| touched.contains(&t)) {
                touched.extend(p.rows());
            }
        }
        if touched.len() == before {
            break;
        }
    }
    all.retain(|p| touched.contains(&(p.number / PIECES)));
    Ok((touched, all))
}

/// The turns of `passages`, those that share one together.
fn groups(passages: &[Passage]) -> Vec<BTreeSet<i64>> {
    let mut groups: Vec<BTreeSet<i64>> = Vec::new();
    let mut whose: HashMap<i64, usize> = HashMap::new();
    for p in passages {
        let mut group: BTreeSet<i64> = p.rows().collect();
        let known: BTreeSet<usize> = group.iter().filter_map(|t| whose.get(t)).copied().collect();
        for other in known {
            group.append(&mut groups[other]);
        }
        whose.extend(group.iter().map(|turn| (*turn, groups.len())));
        groups.push(group);
    }
    groups
}

/// Every passage, whoever holds it. It is not said of which session it is.
fn passages(conn: &Connection) -> Result<Vec<Passage>> {
    let mut out = Vec::new();
    let mut stmt = conn.prepare("SELECT facts, who FROM seen_part WHERE said = 1 AND rows > 0")?;
    let mut parts = stmt.query([])?;
    while let Some(p) = parts.next()? {
        let whose = p.get_ref(1)?.as_blob()?;
        for (number, (_, of)) in lists::numbers(p.get_ref(0)?.as_blob()?).zip(who(whose)) {
            out.push(Passage::of(i64::from(number), 0, of));
        }
    }
    let mut stmt = conn.prepare("SELECT row, turns FROM seen_new")?;
    let mut new = stmt.query([])?;
    while let Some(p) = new.next()? {
        out.push(Passage::of(p.get(0)?, 0, p.get_ref(1)?.as_blob()?));
    }
    Ok(out)
}

/// The rows of the turns of every passage, in the order they are joined.
#[cfg(test)]
pub(super) fn joined_rows(conn: &Connection) -> Vec<Vec<i64>> {
    let all = passages(conn).unwrap();
    all.iter().map(|p| p.rows().collect()).collect()
}

/// The turns of every passage that one of `ids` is a turn of.
pub(super) fn told_with(conn: &Connection, ids: &BTreeSet<i64>) -> Result<BTreeSet<i64>> {
    let all = passages(conn)?.into_iter();
    let theirs = all.filter(|p| p.rows().any(|turn| ids.contains(&turn)));
    Ok(theirs.flat_map(|p| p.rows().collect::<Vec<_>>()).collect())
}

/// A passage that was found, with the rows of the turns joined to its first.
pub(super) type Talk = (Found, HashSet<i64>);

/// The best `most` passages, with at most `quoted` characters of each as its part;
/// or whole, and after them the best [`MESSAGES`] times as many of the operator's own
/// messages. A message is found by its own words or by those of its reply.
pub(super) fn said(conn: &Connection, ask: &Ask, most: usize, quoted: usize) -> Result<Vec<Talk>> {
    if most == 0 || ask.query.trim().is_empty() {
        return Ok(Vec::new());
    }
    at_one_moment(conn, |conn| find(conn, ask, most, quoted))
}

struct Folded {
    id: i64,
    facts: Vec<u8>,
    who: Vec<u8>,
}

fn find(conn: &Connection, ask: &Ask, most: usize, quoted: usize) -> Result<Vec<Talk>> {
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
    let prompt = asked_for(ask.query, ask.during);
    let question = crag_find::Ask {
        prompt: &prompt,
        here: &here,
        now: u32::try_from(now).unwrap_or(u32::MAX),
        during: ask.during,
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
    let may_take = ask.may_take();
    let mut rows = Rows::new(conn);
    let mut out: Vec<Talk> = Vec::new();
    // A prompt is not answered with one item of a list: it asks for something else
    // too often.
    let item = when::place(ask.query).filter(|_| quoted != QUOTED);
    // The passages that a turn given whole has given, and the turns that an item
    // was quoted of.
    let (mut given, mut listed) = (HashSet::new(), HashSet::new());
    // The turns that were given, by themselves or before their reply, and those of
    // them that were given before one and are whole there.
    let mut told: HashSet<i64> = HashSet::new();
    let mut whole_before: HashSet<i64> = HashSet::new();
    let operators = |r: &Row| {
        r.seen == Seen::Message.as_str() && r.said_by.as_deref().is_none_or(|b| b == OPERATOR)
    };
    let all = if ask.whole {
        most * (1 + MESSAGES)
    } else {
        most
    };
    for (number, score) in ranked {
        if out.len() == all {
            break;
        }
        if given.contains(&i64::from(number)) {
            continue;
        }
        let Some(p) = passage(i64::from(number)).filter(|p| may_take(p.session)) else {
            continue;
        };
        let Some(Said { row, until }) = p.said(&mut rows, true, ask.whole)? else {
            continue;
        };
        if !ask.takes(row.session_id.as_deref()) {
            continue;
        }
        if whole_before.contains(&row.id) && p.turns.is_empty() {
            continue;
        }
        if out.len() >= most && !operators(&row) {
            let asked = p.answered(&mut rows, &row)?;
            if let Some(asked) = asked.filter(|a| operators(a) && told.insert(a.id)) {
                if asked.text.chars().count() <= MESSAGE {
                    whole_before.insert(asked.id);
                }
                let found = Found {
                    part: crate::text::cut(&asked.text, MESSAGE),
                    score,
                    also: Vec::new(),
                    until: asked.seen_at.clone(),
                    row: asked,
                };
                out.push((found, HashSet::new()));
            }
            continue;
        }
        // The very same said again is given once, with when else.
        if let Some(before) = out.iter_mut().find(|f| f.0.row.text == row.text) {
            again(&mut before.0, row.seen_at);
            continue;
        }
        let mut part = None;
        if ask.whole {
            if out.len() < OPENED {
                part = p.opened(&mut rows, item, &given)?.map(|(text, of)| {
                    given.extend(of);
                    text
                });
            }
            let mut text = part.unwrap_or_else(|| row.text.clone());
            // A reply says little without what it answers.
            if let Some(asked) = p.answered(&mut rows, &row)?.filter(|a| told.insert(a.id)) {
                if asked.text.chars().count() <= ANSWERED {
                    whole_before.insert(asked.id);
                }
                let asked = crate::text::cut(&asked.text, ANSWERED);
                text.insert_str(0, &format!("answering: {asked}\n"));
            }
            told.insert(row.id);
            told.extend(&p.turns);
            part = Some(text);
        } else if let Some(n) = item.filter(|_| listed.insert(row.id)) {
            part = p.listed(&mut rows, n, quoted)?;
        }
        let found = Found {
            part: part.unwrap_or_else(|| quote.from(&row.text, quoted)),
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

    /// At most `n` characters of `text`, on one line.
    fn from(&self, text: &str, n: usize) -> String {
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
            while end < all.len() && all[end].to <= first.from + n {
                end += 1;
            }
            let score = sum(&has(&all[i..end.max(i)])) / most + first.begins;
            if score > best.0 + 1e-6 {
                best = (score, first.byte);
            }
        }
        // What is left is shorter than there is room for: from an earlier sentence on.
        let all_of_it = text.chars().count();
        let to_the_end = |w: &&Word| all_of_it - w.from <= n && w.begins > 0.0;
        let from = all.iter().find(to_the_end).map_or(best.1, |w| w.byte);
        quoted(text, from.min(best.1), n)
    }
}

/// At most `n` characters of `text` from byte `from` on, on one line.
fn quoted(text: &str, from: usize, n: usize) -> String {
    let line = crate::words::one_line(&text[from..]);
    let Some((end, _)) = line.char_indices().nth(n) else {
        return line;
    };
    // Whole words, unless one alone is longer.
    let whole = match line[end..].starts_with(' ') {
        true => Some(end),
        false => line[..end].rfind(' '),
    };
    line[..whole.unwrap_or(end)].trim_end().to_string()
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
        let quote = |q: &str, text: &str| Quote::of(q, 100, |_| 3).from(text, QUOTED);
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
        let got = Quote::of("boiled kettle teapot", 100, having).from(&text, QUOTED);
        assert!(got.contains("teapot"), "{got}");
    }
}
