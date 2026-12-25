//! The public list: a code for every entry this server takes in, in an order that
//! nobody can change later, this server included. Others sign each state of it, so
//! that a code on it shows when the entry was there.
//!
//! crag-tlog keeps it, in files beside the database. A server has one list for all
//! its cores. Whoever reads it sees that a code was added and when, and not whose it
//! is; and its witnesses, who have to be told of each list they sign, are told once.
//!
//! What an entry's code is made of is [`crag_record::leaf`]. A push stores the codes
//! with its entries and waits for nothing here. What is new goes on the list a moment
//! later, all of it together, whatever core it is from ([`round`]). A list that fails
//! never keeps a note from anybody.
//!
//! Until somebody outside signs the list, the time on it is what this server says. It
//! signs that too, on a line of its own that no device counts as a witness's.

use super::{bad, failed, log, refuse, Answer, Caller, Did, Server, Setup, Told, Who};
use crate::wire::public_log::{About, Code, Listed, Prove, Proven, ABOUT, LIST, PROOFS};
use crate::wire::public_log::{STATES_MAX, WITNESSES_MAX};
use anyhow::{ensure, Context, Result};
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use crag_aws::Transport;
use crag_core::store::stamp;
use crag_crypto::encoding::hex;
use crag_record::Id;
use crag_tlog::log::{Error as LogError, FsStore, Head, Log};
use crag_tlog::note::{Signer, VerifierKey};
use crag_tlog::witness::{self, read_answer};
use crag_tlog::{Error, Policy, WitnessKey};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
#[cfg(test)]
use std::path::Path as File;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

/// The most codes that go on the list in one step.
const TOGETHER: usize = 10_000;
/// The least time between two states of the list. Each is kept for good, because it
/// says when the codes in it were there.
const PACE: Duration = Duration::from_secs(10);
/// How long until a witness that did not sign is asked again.
const AGAIN: Duration = Duration::from_secs(60);
/// How long a witness may take to answer.
const ANSWER: Duration = Duration::from_secs(10);
/// How long a device that asks for a proof is kept waiting for a state of the list
/// that has what it just sent.
const WAIT: Duration = Duration::from_secs(2);
/// The most bytes in what a witness answers.
const ANSWER_MAX: usize = 16 << 10;

/// The list, while the server runs.
#[derive(Default)]
pub(super) enum PublicLog {
    /// It has none: then nothing here does anything, and a core works as it does
    /// without.
    #[default]
    None,
    /// Its files are gone or damaged.
    Stopped,
    Kept(Arc<List>),
}

pub(super) struct List {
    log: Log<FsStore>,
    key: VerifierKey,
    about: About,
    policy: Policy,
    witnesses: Vec<Named>,
    http: Arc<dyn Transport>,
    pace: Duration,
    /// How many codes were on it after the last round.
    size: AtomicU64,
    /// Until when no new state of it comes, while that is known.
    rests: Mutex<Option<tokio::time::Instant>>,
    /// Counts the states that came to count, for whoever waits for one.
    signed: watch::Sender<u64>,
    /// Set when the files are older than the database: they were put back, and going
    /// on from there would be another history.
    stopped: OnceLock<()>,
}

/// A witness this server was told to count.
struct Named {
    key: WitnessKey,
    /// Where it is asked. One without comes by itself.
    url: Option<String>,
    /// The size of the list it signed last, as far as is known.
    last: AtomicU64,
}

/// Which witnesses a server names, and how many of them it takes.
#[derive(Default)]
struct Witnesses {
    named: Vec<Named>,
    quorum: usize,
}

impl Witnesses {
    /// From the text of `CRAG_SERVE_WITNESSES`: a line for each, with its key and then
    /// where it is asked, when it is. `#` starts a line for people.
    fn read(text: &str, quorum: Option<&str>) -> Result<Witnesses> {
        let mut named = Vec::new();
        for (at, line) in text.lines().enumerate() {
            let mut words = line.split_whitespace();
            let Some(key) = words.next().filter(|word| !word.starts_with('#')) else {
                continue;
            };
            let what = || {
                format!(
                    "line {} is not a witness's key and its https:// URL",
                    at + 1
                )
            };
            let key: WitnessKey = key.parse().with_context(what)?;
            let url = words
                .next()
                .map(|url| url.trim_end_matches('/').to_string());
            ensure!(words.next().is_none(), what());
            let is_https = |url: &String| url.starts_with("https://");
            ensure!(url.as_ref().is_none_or(is_https), what());
            let last = AtomicU64::new(0);
            named.push(Named { key, url, last });
        }
        ensure!(
            named.len() <= WITNESSES_MAX,
            "a list has at most {WITNESSES_MAX} witnesses"
        );
        let more_than_half = named.len() / 2 + 1;
        let quorum = match quorum {
            Some(given) => given
                .parse()
                .with_context(|| format!("CRAG_SERVE_QUORUM is {given:?}, which is no number"))?,
            None if named.is_empty() => 0,
            None => more_than_half,
        };
        let is_enough = match named.len() {
            0 => quorum == 0,
            all => (more_than_half..=all).contains(&quorum),
        };
        ensure!(
            is_enough,
            "CRAG_SERVE_QUORUM is {quorum} of {} witnesses: it has to be more than half of them, \
             or two histories of the list could each have enough",
            named.len()
        );
        Ok(Witnesses { named, quorum })
    }
}

impl PublicLog {
    /// A list whose files cannot be read does not keep the server from passing notes
    /// on. A setting that is wrong does: whoever wrote it is there to see it.
    pub(super) fn open(setup: &Setup) -> Result<PublicLog> {
        let Some(url) = setup.url else {
            return Ok(PublicLog::None);
        };
        let witnesses = match setup.setting("CRAG_SERVE_WITNESSES") {
            Some(path) => std::fs::read_to_string(&path)
                .with_context(|| format!("reading {path}, which CRAG_SERVE_WITNESSES names"))?,
            None => String::new(),
        };
        let quorum = setup.setting("CRAG_SERVE_QUORUM");
        let witnesses = Witnesses::read(&witnesses, quorum.as_deref())
            .context("the witnesses of the public list")?;
        let http = Arc::new(crag_aws::Http::new());
        PublicLog::with(setup, url, witnesses, http, PACE)
    }

    fn with(
        setup: &Setup,
        url: &str,
        witnesses: Witnesses,
        http: Arc<dyn Transport>,
        pace: Duration,
    ) -> Result<PublicLog> {
        let (log, key) = match open_log(setup, url) {
            Ok(opened) => opened,
            Err(why) => {
                stops(&format!("{why:#}"));
                return Ok(PublicLog::Stopped);
            }
        };
        let Witnesses { named, quorum } = witnesses;
        let keys: Vec<WitnessKey> = named.iter().map(|w| w.key.clone()).collect();
        let about = About {
            key: key.to_string(),
            witnesses: keys.iter().map(WitnessKey::to_string).collect(),
            quorum,
        };
        let policy = Policy::new(quorum, keys).context("the witnesses of the public list")?;
        Ok(PublicLog::Kept(Arc::new(List {
            log,
            key,
            about,
            policy,
            witnesses: named,
            http,
            pace,
            size: AtomicU64::new(0),
            rests: Mutex::new(None),
            signed: watch::Sender::default(),
            stopped: OnceLock::new(),
        })))
    }

    fn list(&self) -> Answer<Arc<List>> {
        let stopped = "the public list of this server has stopped: its operator has to look at it";
        match self {
            PublicLog::Kept(list) if list.stopped.get().is_none() => Ok(list.clone()),
            PublicLog::None => refuse(
                StatusCode::NOT_FOUND,
                "this server keeps no public list: it was started without CRAG_SERVE_URL",
            ),
            _ => refuse(StatusCode::SERVICE_UNAVAILABLE, stopped),
        }
    }
}

/// Says in this server's log that the list has stopped, and what an operator can do.
fn stops(why: &str) {
    log(json!({
        "event": "failed",
        "why": format!(
            "the public list has stopped: {why}. Notes still sync. If its files are lost, move \
             list/, list.key and list.pub away and start again: that starts another list, which \
             each device asks about before it takes it"
        ),
    }));
}

/// The list in the server's folder, made the first time. Its name has the start of its
/// key in it, so that a list that has to be started again is another one.
///
/// `list.pub` is written last, and is what its witnesses are given. Where it is there
/// and the list is not, the list was lost, and is not quietly started again.
fn open_log(setup: &Setup, url: &str) -> Result<(Log<FsStore>, VerifierKey)> {
    let public = setup.data.join("list.pub");
    let store = || FsStore::new(setup.data.join("list"));
    let signer = |name: Option<&str>| -> Result<Signer> {
        let key = setup.key("list")?;
        let start = hex(&key.verifying_key().as_bytes()[..4]);
        let host = url.split_once("://").map_or(url, |(_, host)| host);
        let name = name.map_or(format!("{host}/log/{start}"), String::from);
        Ok(Signer::new(&name, key)?)
    };
    let kept = match std::fs::read_to_string(&public) {
        Ok(kept) => Some(kept),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", public.display())),
    };
    if let Some(kept) = kept {
        let kept = kept.trim();
        let key: VerifierKey = kept.parse().context("list.pub is damaged")?;
        // It would be made again.
        ensure!(setup.data.join("list.key").exists(), "list.key is gone");
        let signer = signer(Some(key.name()))?;
        ensure!(
            *signer.verifier_key() == key,
            "list.pub is not of the key in list.key"
        );
        return Ok((Log::open(store(), signer)?, key));
    }
    let new = signer(None)?;
    let key = new.verifier_key().clone();
    let made = match Log::create(store(), new) {
        // The last start ended before it was written down.
        Err(LogError::Exists) => Log::open(store(), signer(None)?),
        made => made,
    }?;
    std::fs::write(&public, format!("{key}\n"))
        .with_context(|| format!("writing {}", public.display()))?;
    Ok((made, key))
}

/// Run at every start, on a file from before as well: what is in it is put on the list
/// like anything new.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    let known = "SELECT 1 FROM sqlite_master WHERE name = 'log_leaves'";
    let is_new = !tx.prepare(known)?.exists([])?;
    tx.execute_batch(
        "-- What has to be on the list, by its code, and its number there: NULL until it
         -- is. A code is of an id and a signature. A member can send another signature
         -- under the id of an entry, and that must not keep the real one off.
         CREATE TABLE IF NOT EXISTS log_leaves (
             core INTEGER NOT NULL,
             code BLOB    NOT NULL,
             leaf INTEGER,
             PRIMARY KEY (core, code)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_log_leaves_new ON log_leaves (code) WHERE leaf IS NULL;
         -- The states of the list, by how many codes each has, with everybody's
         -- signatures. `time` is when it came to count, in seconds since the epoch:
         -- when enough witnesses had signed, or where none is named, when this server
         -- says it was. NULL until then.
         CREATE TABLE IF NOT EXISTS log_checkpoints (
             size INTEGER PRIMARY KEY,
             time INTEGER,
             note TEXT NOT NULL
         );
         -- One row: which list that is, whose signatures it takes, and how many codes
         -- of it are in `log_leaves`. The list is ahead of that when this server
         -- stopped between the two.
         CREATE TABLE IF NOT EXISTS log_list (
             key    TEXT    NOT NULL,
             policy TEXT    NOT NULL,
             leaves INTEGER NOT NULL
         );",
    )?;
    if is_new {
        let mut stored = tx.prepare("SELECT DISTINCT core, id, signature FROM entries")?;
        let mut rows = stored.query([])?;
        while let Some(r) = rows.next()? {
            has_to_be_on(tx, r.get(0)?, &Id(r.get(1)?), &r.get(2)?)?;
        }
    }
    Ok(())
}

fn has_to_be_on(tx: &Connection, core: i64, id: &Id, sig: &[u8; 64]) -> rusqlite::Result<()> {
    tx.prepare_cached("INSERT OR IGNORE INTO log_leaves (core, code) VALUES (?1, ?2)")?
        .execute(params![core, crag_record::leaf(id, sig)])?;
    Ok(())
}

/// In the transaction in which something happened to a core. The codes of a core that
/// is deleted stay on the list, where nothing says that they were its own.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    match &told.did {
        Did::Stored { entries, .. } => {
            for entry in *entries {
                has_to_be_on(tx, told.core.n, &entry.id, &entry.signature)?;
            }
        }
        Did::Deleted => {
            tx.execute("DELETE FROM log_leaves WHERE core = ?1", [told.core.n])?;
        }
        _ => {}
    }
    Ok(())
}

// --- Keeping it

/// Puts on the list what is not there yet and has its witnesses sign, each time
/// something changed ([`super::Parts::changed`]) and for as long as the server runs.
/// A push never waits for this.
pub(super) async fn keep_up(s: Server) {
    let PublicLog::Kept(list) = &s.parts.public_log else {
        return;
    };
    let mut changed = s.parts.changed.subscribe();
    let mut is_settled = false;
    loop {
        changed.borrow_and_update();
        if !is_settled {
            is_settled = settle(&s, list).await.is_ok();
        }
        let size = list.size.load(Ordering::Relaxed);
        let done = match is_settled {
            true => round(&s, list).await.is_ok_and(|done| done),
            false => false,
        };
        if list.stopped.get().is_some() {
            return;
        }
        let again = AGAIN.min(list.pace * 6);
        if !done || size != list.size.load(Ordering::Relaxed) {
            let rest = list.pace + if done { Duration::ZERO } else { again };
            list.rests(Some(tokio::time::Instant::now() + rest));
            tokio::time::sleep(list.pace).await;
        }
        let again = async {
            match done {
                true => std::future::pending().await,
                false => tokio::time::sleep(again).await,
            }
        };
        tokio::select! {
            changed = changed.changed() => if changed.is_err() { return },
            () = again => {}
        }
        list.rests(None);
    }
}

impl List {
    /// Notes until when no new state of it comes.
    fn rests(&self, until: Option<tokio::time::Instant>) {
        *self.rests.lock().unwrap_or_else(|e| e.into_inner()) = until;
    }

    /// Whether a new state can come by then.
    fn can_change_by(&self, then: tokio::time::Instant) -> bool {
        let rests = self.rests.lock().unwrap_or_else(|e| e.into_inner());
        rests.is_none_or(|until| until < then)
    }
}

/// Runs `f` with the list where it may wait for the disk.
async fn on_list<T: Send + 'static>(
    list: &Arc<List>,
    f: impl FnOnce(&List) -> std::result::Result<T, LogError> + Send + 'static,
) -> Answer<T> {
    let list = list.clone();
    let done = tokio::task::spawn_blocking(move || f(&list)).await;
    done.map_err(failed)?.map_err(|why| match why {
        LogError::OutOfRange => bad("the list has no such state"),
        why => failed(format!("the public list: {why}")),
    })
}

/// Brings the database to the list this server has, before the first round.
async fn settle(s: &Server, list: &Arc<List>) -> Answer<()> {
    let kept = list.clone();
    s.on_db(move |db| {
        let tx = super::begin(db)?;
        let policy = json!([kept.about.quorum, kept.about.witnesses]).to_string();
        let was: Option<(String, String)> = tx
            .query_row("SELECT key, policy FROM log_list", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        match was {
            Some((key, was)) if key == kept.about.key => {
                if was != policy {
                    // A state counts by the witnesses that are named now. One that
                    // does not is under a later one that does.
                    recount(&tx, &kept)?;
                    tx.execute("UPDATE log_list SET policy = ?1", [policy])?;
                }
            }
            // Another list than the one that was here, or the first.
            _ => {
                tx.execute_batch(
                    "DELETE FROM log_list; DELETE FROM log_checkpoints;
                     UPDATE log_leaves SET leaf = NULL WHERE leaf IS NOT NULL;",
                )?;
                tx.execute(
                    "INSERT INTO log_list (key, policy, leaves) VALUES (?1, ?2, 0)",
                    [&kept.about.key, &policy],
                )?;
            }
        }
        Ok(tx.commit()?)
    })
    .await
}

/// Says anew of every state when it came to count.
fn recount(tx: &Connection, list: &List) -> Answer<()> {
    let mut notes = tx.prepare("SELECT size, note FROM log_checkpoints")?;
    let mut set = tx.prepare("UPDATE log_checkpoints SET time = ?2 WHERE size = ?1")?;
    let mut rows = notes.query([])?;
    let mut times: Vec<(i64, Option<u64>)> = Vec::new();
    while let Some(r) = rows.next()? {
        times.push((r.get(0)?, list.counts(&r.get::<_, String>(1)?)?));
    }
    for (size, time) in times {
        set.execute(params![size, time])?;
    }
    Ok(())
}

impl List {
    /// When a state came to count, and `None` for one that does not yet.
    fn counts(&self, note: &str) -> Answer<Option<u64>> {
        match self.policy.check(note.as_bytes(), &self.key) {
            Ok(state) => Ok(state.time().or(state.said)),
            Err(Error::Quorum { .. }) => Ok(None),
            Err(why) => Err(failed(format!("a state of the public list: {why}"))),
        }
    }
}

/// Puts what is new on the list and has the state it is in then signed. True when
/// nothing is left to do until something changes.
async fn round(s: &Server, list: &Arc<List>) -> Answer<bool> {
    level(s, list).await?;
    if list.stopped.get().is_some() {
        return Ok(true);
    }
    loop {
        // In the order of the codes, which is no order at all: what one core sent does
        // not stand together.
        let new: Vec<[u8; 32]> = s
            .on_db(|db| {
                let mut new = db.prepare_cached(
                    "SELECT DISTINCT code FROM log_leaves WHERE leaf IS NULL ORDER BY code LIMIT ?1",
                )?;
                let new = new.query_map([TOGETHER as i64], |r| r.get(0))?;
                Ok(new.collect::<rusqlite::Result<_>>()?)
            })
            .await?;
        if new.is_empty() {
            break;
        }
        let is_last = new.len() < TOGETHER;
        let (first, new) = on_list(list, move |list| {
            let codes: Vec<&[u8]> = new.iter().map(|code| &code[..]).collect();
            Ok((list.log.append(&codes)?.0, new))
        })
        .await?;
        number(s, first, new).await?;
        if is_last {
            break;
        }
    }
    sign(s, list).await
}

/// Notes the numbers of codes that are on the list, from number `first` on.
async fn number(s: &Server, first: u64, codes: Vec<[u8; 32]>) -> Answer<()> {
    s.on_db(move |db| {
        let tx = super::begin(db)?;
        let mut leaf = first;
        for code in &codes {
            let sql = "UPDATE log_leaves SET leaf = ?2 WHERE code = ?1 AND leaf IS NULL";
            tx.prepare_cached(sql)?.execute(params![code, leaf])?;
            leaf += 1;
        }
        let sql = "UPDATE log_list SET leaves = ?2 WHERE leaves = ?1";
        tx.execute(sql, [first, leaf])?;
        Ok(tx.commit()?)
    })
    .await
}

/// Reads from the list what this server put on it right before it stopped. A list that
/// is shorter than the database says was put back from a backup.
async fn level(s: &Server, list: &Arc<List>) -> Answer<()> {
    loop {
        let known: u64 = s
            .on_db(|db| Ok(db.query_row("SELECT leaves FROM log_list", [], |r| r.get(0))?))
            .await?;
        let head = on_list(list, |list| list.log.head()).await?;
        if known == head.tree.size {
            return Ok(());
        }
        if known > head.tree.size {
            stops(&format!(
                "it has {} codes and had {known}: its files were put back to an earlier day",
                head.tree.size
            ));
            let _ = list.stopped.set(());
            return Ok(());
        }
        let codes = on_list(list, move |list| list.log.leaves(known)).await?;
        let codes = codes.into_iter().map(|code| {
            <[u8; 32]>::try_from(code).map_err(|_| failed("the public list has something else"))
        });
        number(s, known, codes.collect::<Answer<_>>()?).await?;
    }
}

/// A state of the list: how many codes it has, and the text that is signed for that
/// with the signatures it has.
type Signed = (u64, String);

/// The newest state, or any other.
fn state_at(db: &Connection, size: Option<u64>) -> Answer<Option<Signed>> {
    let sql = "SELECT size, note FROM log_checkpoints WHERE ?1 IS NULL OR size = ?1
                ORDER BY size DESC LIMIT 1";
    let read = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
    Ok(db.prepare_cached(sql)?.query_row([size], read).optional()?)
}

/// The last state that counts.
fn last(db: &Connection) -> Answer<Option<Signed>> {
    let sql = "SELECT size, note FROM log_checkpoints WHERE time IS NOT NULL
                ORDER BY size DESC LIMIT 1";
    let read = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
    Ok(db.prepare_cached(sql)?.query_row([], read).optional()?)
}

/// Has the state the list is in signed, unless it counts already. True once it does.
async fn sign(s: &Server, list: &Arc<List>) -> Answer<bool> {
    let Head { tree, note } = on_list(list, |list| list.log.head()).await?;
    let size = tree.size;
    list.size.store(size, Ordering::Relaxed);
    let known = s.on_db(move |db| Ok((last(db)?, state_at(db, Some(size))?)));
    let (last, known) = known.await?;
    if size == 0 || last.is_some_and(|(last, _)| last == size) {
        return Ok(true);
    }
    let note = match known {
        Some((_, note)) => note,
        None => {
            let kept = list.clone();
            let now = stamp::now().as_secs();
            s.on_db(move |db| {
                // This server's own times never go back, whatever its clock does.
                let latest = "SELECT MAX(time) FROM log_checkpoints";
                let latest: Option<u64> = db.query_row(latest, [], |r| r.get(0))?;
                let now = now.max(latest.unwrap_or(0));
                let note = kept.log.dated(&note, now).map_err(failed)?;
                db.execute(
                    "INSERT INTO log_checkpoints (size, note) VALUES (?1, ?2)",
                    params![size, note],
                )?;
                Ok(note)
            })
            .await?
        }
    };
    let asked = list.clone();
    let answers = tokio::task::spawn_blocking(move || asked.ask_all(size, &note));
    let answers = answers.await.map_err(failed)?;
    let kept = list.clone();
    let counts = s.on_db(move |db| add(db, &kept, size, &answers)).await?;
    if counts {
        list.signed.send_modify(|n| *n += 1);
    }
    Ok(counts)
}

/// Adds what witnesses answered to a state, each with its number in
/// [`List::witnesses`]. True when it counts then.
fn add(db: &mut Connection, list: &List, size: u64, answers: &[(usize, Vec<u8>)]) -> Answer<bool> {
    let tx = super::begin(db)?;
    let sql = "SELECT time, note FROM log_checkpoints WHERE size = ?1";
    let read = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
    let was: Option<(Option<u64>, String)> = tx.query_row(sql, [size], read).optional()?;
    // A later state counts by now, and this one went.
    let Some((was, had)) = was else {
        return Ok(true);
    };
    let mut note = had.clone();
    for (at, answer) in answers {
        let added = read_answer(&note, &list.witnesses[*at].key, 200, answer);
        note = added.map_err(bad)?;
    }
    let time = list.counts(&note)?;
    // One that signs again does so later, and what others were told stays true.
    if was.is_some() && was <= time || (was, &had) == (time, &note) {
        return Ok(time.is_some());
    }
    tx.execute(
        "UPDATE log_checkpoints SET time = ?2, note = ?3 WHERE size = ?1",
        params![size, time, note],
    )?;
    if time.is_some() {
        let sql = "DELETE FROM log_checkpoints WHERE size < ?1 AND time IS NULL";
        tx.execute(sql, [size])?;
    }
    tx.commit()?;
    Ok(time.is_some())
}

impl List {
    /// Asks every witness that can be asked for its signature of a state, all at the
    /// same time. What one did not give is said in this server's log.
    fn ask_all(&self, size: u64, note: &str) -> Vec<(usize, Vec<u8>)> {
        std::thread::scope(|threads| {
            let asked: Vec<_> = (self.witnesses.iter().enumerate())
                .filter_map(|(at, witness)| Some((at, witness, witness.url.as_ref()?)))
                .map(|(at, witness, url)| {
                    let answer = move || (at, witness, self.ask(witness, url, size, note));
                    threads.spawn(answer)
                })
                .collect();
            let answers = asked.into_iter().filter_map(|asked| asked.join().ok());
            answers
                .filter_map(|(at, witness, answer)| match answer {
                    Ok(answer) => Some((at, answer)),
                    Err(why) => {
                        let who = witness.key.name();
                        log(json!({
                            "event": "failed",
                            "why": format!("{who} did not sign the public list: {why}"),
                        }));
                        None
                    }
                })
                .collect()
        })
    }

    /// Asks one, and once more when it signed another state last than was known here.
    fn ask(
        &self,
        witness: &Named,
        url: &str,
        size: u64,
        note: &str,
    ) -> std::result::Result<Vec<u8>, String> {
        let mut old = witness.last.load(Ordering::Relaxed).min(size);
        for is_last in [false, true] {
            let request = self.log.witness_request(old, note);
            let request = request.map_err(|why| why.to_string())?;
            let request = crag_aws::Request::new("POST", &format!("{url}/add-checkpoint"))
                .body(request.as_bytes())
                .within(ANSWER, ANSWER_MAX);
            let answer = self.http.send(&request).map_err(|why| why.to_string())?;
            match read_answer(note, &witness.key, answer.status, &answer.body) {
                Ok(_) => {
                    witness.last.store(size, Ordering::Relaxed);
                    return Ok(answer.body.to_vec());
                }
                Err(witness::Error::Conflict(signed)) if signed <= size && !is_last => old = signed,
                Err(witness::Error::Inconsistent) => {
                    return Err(
                        "it saw another history of this list. The files of the list were put \
                         back, or its key is in use elsewhere"
                            .into(),
                    )
                }
                Err(why) => return Err(why.to_string()),
            }
        }
        Err("it says something else each time".into())
    }
}

// --- What it is asked

/// The calls of this part ([`crate::wire::public_log`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route(&format!("{LIST}checkpoint"), get(checkpoint))
        .route(&format!("{LIST}tile/*path"), get(tile))
        .route(&format!("{LIST}request"), get(request))
        .route(&format!("{LIST}cosignature"), post(cosignature))
        .route(ABOUT, get(about))
        .route(PROOFS, post(proofs))
}

/// Whether anybody may make this call, without a token: the list itself is public.
pub(super) fn is_open(path: &str) -> bool {
    path.starts_with(LIST)
}

fn text(text: String) -> Response {
    let kind = (header::CONTENT_TYPE, "text/plain; charset=utf-8");
    let fresh = (header::CACHE_CONTROL, "no-cache");
    ([kind, fresh], text).into_response()
}

async fn about(State(s): State<Server>) -> Answer<Json<About>> {
    Ok(Json(s.parts.public_log.list()?.about.clone()))
}

async fn checkpoint(State(s): State<Server>) -> Answer<Response> {
    s.parts.public_log.list()?;
    match s.on_db(|db| last(db)).await? {
        Some((_, note)) => Ok(text(note)),
        None => refuse(
            StatusCode::NOT_FOUND,
            "the list has no state that counts yet",
        ),
    }
}

/// A part of the list. What is in one never changes, so it can be kept for good.
async fn tile(State(s): State<Server>, Path(path): Path<String>) -> Answer<Response> {
    let list = s.parts.public_log.list()?;
    let read = on_list(&list, move |list| list.log.read(&format!("tile/{path}")));
    let Some(tile) = read.await? else {
        return refuse(StatusCode::NOT_FOUND, "the list has no such part");
    };
    let about = [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
    ];
    Ok((about, Body::from(tile)).into_response())
}

#[derive(Deserialize)]
struct Since {
    #[serde(default)]
    old: u64,
}

/// What a witness that this server cannot reach takes away to sign: the body of an
/// `add-checkpoint` request, for the newest state.
async fn request(State(s): State<Server>, Query(q): Query<Since>) -> Answer<Response> {
    let list = s.parts.public_log.list()?;
    let Some((_, note)) = s.on_db(|db| state_at(db, None)).await? else {
        return refuse(StatusCode::NOT_FOUND, "nothing is on the list yet");
    };
    let made = on_list(&list, move |list| list.log.witness_request(q.old, &note));
    Ok(text(made.await?))
}

#[derive(Deserialize)]
struct Which {
    size: u64,
}

/// Takes the signature of a witness this server counts, for the state of this size. It
/// is known by what it signed, so whoever brings it needs no token.
async fn cosignature(
    State(s): State<Server>,
    Query(q): Query<Which>,
    req: Request,
) -> Answer<Json<serde_json::Value>> {
    let list = s.parts.public_log.list()?;
    let who = Who {
        token: crate::wire::token_hash("a witness of the public list"),
        account: String::new(),
    };
    let (answer, _held) = s.read(&who, req, ANSWER_MAX).await?;
    let kept = list.clone();
    let counts = s
        .on_db(move |db| {
            let Some((size, note)) = state_at(db, Some(q.size))? else {
                let why = "the list has no state of that size that still needs a signature";
                return refuse(StatusCode::NOT_FOUND, why);
            };
            let is_its = |witness: &Named| read_answer(&note, &witness.key, 200, &answer).is_ok();
            let Some(at) = kept.witnesses.iter().position(is_its) else {
                let why = "that is not the signature of a witness this server counts";
                return refuse(StatusCode::FORBIDDEN, why);
            };
            add(db, &kept, size, &[(at, answer)])
        })
        .await?;
    if counts {
        list.signed.send_modify(|n| *n += 1);
    }
    Ok(Json(json!({ "counts": counts })))
}

/// The codes a device asked for that are under a state that counts, by the size of the
/// first such state: what is signed there, and each code with its number.
type Found = BTreeMap<u64, (String, Vec<(u64, Code)>)>;

/// Proves to a member that its codes are on the list, and to its device that the list
/// only grew. It is asked about right after a push, so it waits a moment for the state
/// that has what came then.
async fn proofs(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Proven>> {
    let member = caller.someone()?.clone();
    let list = s.parts.public_log.list()?;
    let (asked, _held) = s.said::<Prove>(&member.who, req).await?;
    member.of(&asked.core)?;
    let (core, codes) = (member.core, Arc::new(asked.codes));
    let until = tokio::time::Instant::now() + WAIT;
    let mut signed = list.signed.subscribe();
    let (found, last) = loop {
        signed.borrow_and_update();
        let codes = codes.clone();
        let (found, last, is_late) = s.on_db(move |db| find(db, core, &codes)).await?;
        let more = async {
            is_late
                && list.can_change_by(until)
                && tokio::time::timeout_at(until, signed.changed())
                    .await
                    .is_ok()
        };
        if !more.await {
            break (found, last);
        }
    };
    let about = list.about.clone();
    let Some((size, checkpoint)) = last else {
        return Ok(Json(Proven {
            about,
            checkpoint: None,
            grew: Vec::new(),
            listed: Vec::new(),
        }));
    };
    let proven = on_list(&list, move |list| {
        let grew = |from: u64| -> std::result::Result<Vec<Code>, LogError> {
            let proof = list.log.consistency_proof(from, size)?;
            Ok(proof.into_iter().map(Code).collect())
        };
        let mut listed = Vec::new();
        for (state, (note, mut codes)) in found.into_iter().take(STATES_MAX) {
            codes.sort();
            let leaves = codes.iter().map(|(leaf, _)| *leaf);
            listed.push(Listed {
                bundle: list.log.bundle(&note, leaves)?.to_string(),
                codes: codes.iter().map(|(_, code)| *code).collect(),
                grew: grew(state)?,
            });
        }
        // A device that saw more than there is was shown another list. It finds out by
        // the size of this one.
        let seen = asked.seen.min(size);
        Ok(Proven {
            about,
            checkpoint: Some(checkpoint),
            grew: grew(seen)?,
            listed,
        })
    });
    Ok(Json(proven.await?))
}

/// What is known of these codes of a core, with the last state that counts, and
/// whether one of them has to be on the list and is under no state that counts yet.
fn find(db: &Connection, core: i64, codes: &[Code]) -> Answer<(Found, Option<Signed>, bool)> {
    let mut number =
        db.prepare_cached("SELECT leaf FROM log_leaves WHERE core = ?1 AND code = ?2")?;
    let mut first = db.prepare_cached(
        "SELECT size, note FROM log_checkpoints WHERE size > ?1 AND time IS NOT NULL
          ORDER BY size LIMIT 1",
    )?;
    let (mut found, mut is_late) = (Found::new(), false);
    for code in codes {
        let leaf: Option<Option<u64>> = number
            .query_row(params![core, code.0], |r| r.get(0))
            .optional()?;
        let Some(leaf) = leaf else {
            continue;
        };
        let state: Option<Signed> = match leaf {
            Some(leaf) => first
                .query_row([leaf], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            None => None,
        };
        match (leaf, state) {
            (Some(leaf), Some((size, note))) => {
                let (_, codes) = found.entry(size).or_insert_with(|| (note, Vec::new()));
                codes.push((leaf, *code));
            }
            _ => is_late = true,
        }
    }
    Ok((found, last(db)?, is_late))
}

/// A server for a test like [`super::for_test`], with a public list that these witnesses
/// sign, by name, when they are asked over `http`.
#[cfg(test)]
pub(crate) fn for_test(db: &File, witnesses: &str, http: Arc<dyn Transport>) -> String {
    let (listener, url) = super::bound();
    let setup = Setup {
        data: db.parent().unwrap(),
        url: Some(&url),
        admin: None,
    };
    let parts = super::Parts {
        public_log: PublicLog::for_test(&setup, witnesses, http),
        ..Default::default()
    };
    let server = Server {
        parts: Arc::new(parts),
        ..super::test_server(db)
    };
    super::answers(listener, server, super::CONNECTIONS, true);
    url
}

#[cfg(test)]
impl PublicLog {
    /// A list that gets a new state soon after something came.
    pub(super) fn for_test(setup: &Setup, witnesses: &str, http: Arc<dyn Transport>) -> PublicLog {
        let witnesses = Witnesses::read(witnesses, None).unwrap();
        let (url, pace) = (setup.url.unwrap(), Duration::from_millis(20));
        PublicLog::with(setup, url, witnesses, http, pace).unwrap()
    }
}

/// Witnesses that answer from memory, as their addresses do, once they are there.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Nearby(Mutex<std::collections::HashMap<String, witness::Witness>>);

#[cfg(test)]
impl Nearby {
    /// The key witness `name` signs with.
    pub(crate) fn key(name: &str) -> witness::Signer {
        let seed = crate::wire::token_hash(name);
        let key = crag_crypto::ed25519::SigningKey::from_seed(&seed).unwrap();
        witness::Signer::new(name, key).unwrap()
    }

    /// The line that names it in a server's settings, asked at `https://<name>`.
    pub(crate) fn line(name: &str) -> String {
        format!("{} https://{name}\n", Nearby::key(name).verifier_key())
    }

    /// Has it watch the list of the server whose data is in `dir`.
    pub(crate) fn begins(&self, name: &str, dir: &File) {
        let it = Nearby::alone(name, dir);
        self.0.lock().unwrap().insert(name.to_string(), it);
    }

    pub(crate) fn alone(name: &str, dir: &File) -> witness::Witness {
        let list = std::fs::read_to_string(dir.join("list.pub")).unwrap();
        let list = vec![list.trim().parse().unwrap()];
        witness::Witness::create(dir.join(name), Nearby::key(name), list).unwrap()
    }
}

#[cfg(test)]
impl Transport for Nearby {
    fn send(
        &self,
        request: &crag_aws::Request,
    ) -> std::result::Result<crag_aws::Response, crag_aws::Error> {
        let name = request.url.strip_prefix("https://").unwrap();
        let name = name.strip_suffix("/add-checkpoint").unwrap();
        let here = self.0.lock().unwrap();
        let Some(witness) = here.get(name) else {
            return Err(crag_aws::Error::Http(format!("{name} did not answer")));
        };
        let now = stamp::now().as_secs();
        let (status, body) = match witness.add_checkpoint(&request.body, now) {
            Ok(line) => (200, line),
            Err(witness::Error::Conflict(size)) => (409, format!("{size}\n")),
            Err(why) => (why.status(), why.to_string()),
        };
        Ok(crag_aws::Response {
            status,
            body: body.into_bytes().into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Bed, Ledger, OWNER};
    use super::super::{open_db, ADMIN};
    use super::*;
    use crag_record::leaf;
    use crag_tlog::{verify_consistency, Bundle, Checkpoint, Tree};
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-list-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A server with a list, and the core ana shares there.
    fn bed(name: &str, witnesses: &str, nearby: Arc<Nearby>) -> Bed {
        let dir = folder(name);
        let url = for_test(&dir.join("cores.db"), witnesses, nearby);
        let bed = Bed {
            db: Connection::open(dir.join("cores.db")).unwrap(),
            ana: Ledger::new(1, "acme/backend"),
            url,
            dir,
        };
        let share = bed.ana.share(OWNER, &bed.url);
        assert_eq!(bed.post("/v2/cores", ADMIN, &share).0, 200);
        bed.registers(OWNER, &bed.ana.sealer());
        bed
    }

    fn alone(name: &str) -> Bed {
        bed(name, "", Arc::default())
    }

    /// The same data under another server, as after a restart. It has another address,
    /// and the name of its list stays.
    fn restarted(bed: &mut Bed, witnesses: &str, nearby: Arc<Nearby>) {
        restarted_after("", bed, witnesses, nearby);
    }

    /// The same, after `sql` was done to its database: the server before still has its own
    /// open, and would mend it.
    fn restarted_after(sql: &str, bed: &mut Bed, witnesses: &str, nearby: Arc<Nearby>) {
        // The one before goes on, on a database of its own.
        let dir = folder(&format!("again-{}", bed.url.rsplit(':').next().unwrap()));
        let old = bed.dir.clone();
        let to = dir.join("cores.db");
        let copy = "VACUUM INTO ?1";
        bed.db.execute(copy, [to.to_string_lossy()]).unwrap();
        bed.db = Connection::open(&to).unwrap();
        bed.db.execute_batch(sql).unwrap();
        for file in ["list.key", "list.pub"] {
            if old.join(file).exists() {
                std::fs::copy(old.join(file), dir.join(file)).unwrap();
            }
        }
        if old.join("list").exists() {
            copy_folder(&old.join("list"), &dir.join("list"));
        }
        bed.url = for_test(&to, witnesses, nearby);
        bed.dir = dir;
        std::fs::remove_dir_all(old).ok();
    }

    fn copy_folder(from: &File, to: &File) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let (path, to) = (entry.path(), to.join(entry.file_name()));
            if path.is_dir() {
                copy_folder(&path, &to);
            } else {
                std::fs::copy(path, to).unwrap();
            }
        }
    }

    fn push(bed: &Bed) -> Vec<Code> {
        let sealed = bed.ana.sealed(0, 0);
        let pushed = bed.push(OWNER, &bed.ana.sealer(), &sealed);
        assert_eq!(pushed.0, 200, "{pushed:?}");
        let codes = sealed.iter().map(|e| Code(leaf(&e.id, &e.signature)));
        codes.collect()
    }

    fn ask(bed: &Bed, token: &str, codes: &[Code], seen: u64) -> (u16, serde_json::Value) {
        let ask = Prove {
            core: bed.ana.id.0,
            codes: codes.to_vec(),
            seen,
        };
        bed.post(PROOFS, token, &ask)
    }

    fn proven(bed: &Bed, codes: &[Code], seen: u64) -> Proven {
        let (status, said) = ask(bed, OWNER, codes, seen);
        assert_eq!(status, 200, "{said}");
        serde_json::from_value(said).unwrap()
    }

    /// Asks until every code has a proof, and checks each.
    fn all_proven(bed: &Bed, codes: &[Code]) -> Proven {
        for _ in 0..50 {
            let said = proven(bed, codes, 0);
            let found: usize = said.listed.iter().map(|l| l.codes.len()).sum();
            if found == codes.len() {
                check(&said);
                return said;
            }
        }
        panic!("they are not on the list");
    }

    fn check(said: &Proven) -> Tree {
        let key: VerifierKey = said.about.key.parse().unwrap();
        let witnesses = said.about.witnesses.iter().map(|w| w.parse().unwrap());
        let policy = Policy::new(said.about.quorum, witnesses.collect()).unwrap();
        let last = said.checkpoint.as_ref().unwrap();
        let last = policy.check(last.as_bytes(), &key).unwrap().checkpoint.tree;
        for listed in &said.listed {
            let codes: Vec<&[u8]> = listed.codes.iter().map(|code| &code.0[..]).collect();
            let bundle: Bundle = listed.bundle.parse().unwrap();
            let state = bundle.verify(&codes, &key, &policy).unwrap();
            let grew: Vec<[u8; 32]> = listed.grew.iter().map(|hash| hash.0).collect();
            verify_consistency(&grew, &state.checkpoint.tree, &last).unwrap();
        }
        last
    }

    fn open(bed: &Bed, path: &str) -> (u16, Vec<u8>) {
        let reply = match ureq::get(&format!("{}{path}", bed.url)).call() {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
            Err(e) => panic!("{e}"),
        };
        let status = reply.status();
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reply.into_reader(), &mut body).unwrap();
        (status, body)
    }

    fn hand_in(bed: &Bed, size: u64, answer: &str) -> (u16, String) {
        let url = format!("{}/v2/log/cosignature?size={size}", bed.url);
        match ureq::post(&url).send_string(answer) {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => {
                (reply.status(), reply.into_string().unwrap())
            }
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn every_entry_goes_on_the_list_and_nothing_of_it_but_a_code() {
        let bed = alone("every");
        let first = push(&bed);
        let said = all_proven(&bed, &first);
        assert_eq!((said.about.quorum, said.about.witnesses.len()), (0, 0));
        let tree = check(&said);
        assert_eq!(tree.size, first.len() as u64);
        bed.ana.note("the code word is xylophone");
        // Sent again, those that were there are not put on it twice.
        let all = push(&bed);
        assert!(all.len() > first.len());
        let said = all_proven(&bed, &all);
        assert_eq!(check(&said).size, all.len() as u64);
        // Each is under the first state that had it, which is what says when.
        let first_of = |l: &Listed| l.codes.len();
        assert_eq!(said.listed.iter().map(first_of).sum::<usize>(), all.len());
        assert_eq!(said.listed.len(), 2);
        // The list only grew since the first time.
        let later = proven(&bed, &[], tree.size);
        let grew: Vec<[u8; 32]> = later.grew.iter().map(|hash| hash.0).collect();
        verify_consistency(&grew, &tree, &check(&later)).unwrap();

        // Anybody can read all of it, in the public form, and each leaf is a code.
        let (status, checkpoint) = open(&bed, "/v2/log/checkpoint");
        assert_eq!(status, 200);
        let key: VerifierKey = said.about.key.parse().unwrap();
        let checkpoint = Checkpoint::open(&checkpoint, &key).unwrap();
        assert_eq!(checkpoint.tree.size, all.len() as u64);
        let (status, leaves) = open(&bed, &format!("/v2/log/tile/entries/000.p/{}", all.len()));
        assert_eq!(status, 200);
        assert_eq!(leaves.len(), all.len() * (2 + 32));
        for leaf in leaves.chunks(34) {
            assert_eq!(leaf[..2], [0, 32]);
            assert!(all.iter().any(|code| code.0 == leaf[2..]));
        }
        assert_eq!(open(&bed, "/v2/log/tile/0/001").0, 404);
        assert_eq!(open(&bed, "/v2/log/tile/entries/..%2f..%2fcores.db").0, 404);
        // Neither words nor whose they are is anywhere in what is served.
        let mut served = Vec::new();
        read_all(&bed.dir.join("list"), &mut served);
        served.extend(std::fs::read(bed.dir.join("list.pub")).unwrap());
        for id in [bed.ana.id]
            .into_iter()
            .chain(bed.ana.sealed(0, 0).iter().map(|e| e.id))
        {
            assert!(!holds(&served, &id.0) && !holds(&served, id.to_string().as_bytes()));
        }
        for word in ["xylophone", "acme", "laptop"] {
            assert!(!holds(&served, word.as_bytes()), "{word}");
        }
    }

    fn holds(all: &[u8], bytes: &[u8]) -> bool {
        all.windows(bytes.len()).any(|at| at == bytes)
    }

    fn read_all(dir: &File, into: &mut Vec<u8>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                read_all(&path, into);
            } else {
                into.extend(std::fs::read(path).unwrap());
            }
        }
    }

    #[test]
    fn a_server_without_a_url_has_no_list_and_says_so() {
        let bed = Bed::new("no-list");
        let sealed = bed.ana.sealed(0, 0);
        assert_eq!(bed.push(OWNER, &bed.ana.sealer(), &sealed).0, 200);
        let (status, why) = ask(&bed, OWNER, &[], 0);
        assert_eq!(status, 404);
        assert!(
            why["error"]
                .as_str()
                .unwrap()
                .contains("keeps no public list"),
            "{why}"
        );
        for path in ["checkpoint", "about", "tile/0/000", "request"] {
            assert_eq!(open(&bed, &format!("/v2/log/{path}")).0, 404, "{path}");
        }
    }

    /// What was stored before the server had a list is put on it as well.
    #[test]
    fn a_list_that_starts_later_has_what_was_there() {
        let mut bed = Bed::new("later-list");
        let codes = push(&bed);
        restarted_after("DROP TABLE log_leaves", &mut bed, "", Arc::default());
        assert_eq!(check(&all_proven(&bed, &codes)).size, codes.len() as u64);
    }

    #[test]
    fn a_proof_is_for_members_and_the_list_for_anybody() {
        let bed = alone("members");
        let codes = push(&bed);
        all_proven(&bed, &codes);
        let josh = bed.member("josh", 3);
        assert_eq!(ask(&bed, "josh", &codes, 0).0, 200);
        assert_eq!(bed.invite("ashley", "an invite", 1).0, 200);
        for token in ["an invite", "nobody knows this", ADMIN] {
            assert_eq!(ask(&bed, token, &codes, 0).0, 401, "{token}");
        }
        // A member of another core learns nothing of this one.
        let other = Ledger::new(9, "acme/other");
        let share = other.share("the token of another", &bed.url);
        assert_eq!(bed.post("/v2/cores", ADMIN, &share).0, 200);
        assert_eq!(ask(&bed, "the token of another", &codes, 0).0, 401);

        // Whoever is removed gets no proof any more, puts nothing on the list, and can
        // read it like everybody else.
        assert_eq!(bed.rotate(OWNER, 1, &["laptop"]).0, 200);
        assert_eq!(ask(&bed, "josh", &codes, 0).0, 401);
        let size = check(&proven(&bed, &[], 0)).size;
        let sealed = bed.ana.sealed(0, 1);
        assert_eq!(bed.push("josh", &josh, &sealed).0, 401);
        assert_eq!(check(&proven(&bed, &[], 0)).size, size);
        assert_eq!(open(&bed, "/v2/log/checkpoint").0, 200);
    }

    /// The server cannot check the signature in an entry it cannot read. So a member
    /// can put a false one on the list, and gains nothing by it.
    #[test]
    fn a_false_signature_under_a_real_id_keeps_nothing_off() {
        let bed = alone("false");
        let josh = bed.member("josh", 3);
        let mut entry = bed.ana.entries(0).last().unwrap().1.clone();
        entry.signature = [7; 64];
        let sealed = josh.seal(&entry, 0, &[4; 32]).unwrap();
        let false_one = Code(leaf(&sealed.id, &sealed.signature));
        assert_eq!(bed.push("josh", &josh, &[sealed]).0, 200);
        all_proven(&bed, &[false_one]);
        let real = push(&bed);
        assert!(!real.contains(&false_one));
        all_proven(&bed, &real);
        // Asked for by its id it would not be known which of the two is meant.
        let unknown = proven(&bed, &[Code([9; 32])], 0);
        assert!(unknown.listed.is_empty());
    }

    #[test]
    fn a_server_that_stopped_in_between_goes_on_where_it_was() {
        let mut bed = alone("stopped");
        let codes = push(&bed);
        all_proven(&bed, &codes);
        // As if it had stopped right after the codes went on the list.
        let undo = "UPDATE log_leaves SET leaf = NULL; UPDATE log_list SET leaves = 0;
                    DELETE FROM log_checkpoints;";
        restarted_after(undo, &mut bed, "", Arc::default());
        let said = all_proven(&bed, &codes);
        assert_eq!(check(&said).size, codes.len() as u64, "none is on it twice");
    }

    #[test]
    fn a_list_that_was_put_back_or_lost_stops_and_notes_still_sync() {
        for how in ["put back", "lost", "without its key"] {
            let mut bed = alone(&how.replace(' ', "-"));
            all_proven(&bed, &push(&bed));
            match how {
                "put back" => {
                    let more = "UPDATE log_list SET leaves = leaves + 1";
                    bed.db.execute(more, []).unwrap();
                }
                "lost" => std::fs::remove_dir_all(bed.dir.join("list")).unwrap(),
                _ => std::fs::remove_file(bed.dir.join("list.key")).unwrap(),
            }
            restarted(&mut bed, "", Arc::default());
            bed.ana.note("written while the list has stopped");
            push(&bed);
            let mut status = 0;
            for _ in 0..100 {
                status = open(&bed, "/v2/log/checkpoint").0;
                if status == 503 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(status, 503, "{how}");
            assert_eq!(ask(&bed, OWNER, &[], 0).0, 503, "{how}");
            let waiting = "SELECT COUNT(*) FROM log_leaves WHERE leaf IS NULL";
            assert_ne!(bed.one(waiting), 0, "{how}: it is not forgotten");
            let key = bed.dir.join("list.key");
            assert_eq!(
                key.exists(),
                how != "without its key",
                "none is made in its place"
            );
        }
    }

    #[test]
    fn a_list_that_is_started_again_is_another_one_and_has_everything() {
        let mut bed = alone("again");
        let codes = push(&bed);
        let before = all_proven(&bed, &codes).about.key;
        std::fs::remove_dir_all(bed.dir.join("list")).unwrap();
        for file in ["list.key", "list.pub"] {
            std::fs::remove_file(bed.dir.join(file)).unwrap();
        }
        restarted(&mut bed, "", Arc::default());
        let after = all_proven(&bed, &codes).about.key;
        let name = |key: &str| key.split('+').next().unwrap().to_string();
        assert_ne!(name(&before), name(&after));
    }

    #[test]
    fn a_deleted_core_leaves_the_list_as_it_was() {
        let bed = alone("deleted");
        let size = check(&all_proven(&bed, &push(&bed))).size;
        let delete = crate::wire::Delete { core: bed.ana.id.0 };
        assert_eq!(bed.post("/v2/cores/delete", OWNER, &delete).0, 200);
        assert_eq!(bed.one("SELECT COUNT(*) FROM log_leaves"), 0);
        let (_, checkpoint) = open(&bed, "/v2/log/checkpoint");
        let (_, about) = open(&bed, "/v2/log/about");
        let about: About = serde_json::from_slice(&about).unwrap();
        let checkpoint = Checkpoint::open(&checkpoint, &about.key.parse().unwrap()).unwrap();
        assert_eq!(checkpoint.tree.size, size);
    }

    #[test]
    fn a_state_counts_once_enough_witnesses_signed_it() {
        let nearby = Arc::new(Nearby::default());
        let names = ["w1.example", "w2.example", "w3.example"];
        let lines: String = names.iter().map(|name| Nearby::line(name)).collect();
        let bed = bed("witnesses", &lines, nearby.clone());
        let codes = push(&bed);
        nearby.begins("w1.example", &bed.dir);
        // One of three is not enough: nobody is shown that state, or told a time.
        std::thread::sleep(Duration::from_millis(300));
        let said = proven(&bed, &codes, 0);
        assert_eq!((said.about.quorum, said.about.witnesses.len()), (2, 3));
        assert!(said.checkpoint.is_none() && said.listed.is_empty());
        assert_eq!(open(&bed, "/v2/log/checkpoint").0, 404);

        nearby.begins("w2.example", &bed.dir);
        let said = all_proven(&bed, &codes);
        let policy = |keys: &[&str]| {
            let keys = keys
                .iter()
                .map(|name| Nearby::key(name).verifier_key().clone());
            Policy::new(2, keys.collect()).unwrap()
        };
        let key: VerifierKey = said.about.key.parse().unwrap();
        let state = said.checkpoint.unwrap();
        assert!(policy(&names[..2]).check(state.as_bytes(), &key).is_ok());
        assert!(policy(&names[1..]).check(state.as_bytes(), &key).is_err());

        // The third was away and is asked from where it is, which is nowhere yet.
        nearby.begins("w3.example", &bed.dir);
        bed.ana.note("one more");
        let said = all_proven(&bed, &push(&bed));
        let state = said.checkpoint.unwrap();
        assert!(policy(&names[1..]).check(state.as_bytes(), &key).is_ok());
    }

    /// A witness this server cannot reach takes the request away and brings back what
    /// it signed.
    #[test]
    fn a_witness_can_come_by_itself() {
        let line = |name: &str| format!("{}\n", Nearby::key(name).verifier_key());
        let bed = bed("by-itself", &line("w1.example"), Arc::default());
        let codes = push(&bed);
        let size = codes.len() as u64;
        let mut asked = (404, Vec::new());
        while asked.0 == 404 {
            std::thread::sleep(Duration::from_millis(50));
            asked = open(&bed, "/v2/log/request?old=0");
        }
        assert_eq!(asked.0, 200);
        assert_eq!(open(&bed, "/v2/log/request?old=99").0, 400);

        // Nobody else can: not a stranger, and not this server for itself.
        let now = stamp::now().as_secs();
        let stranger = Nearby::alone("w9.example", &bed.dir);
        let false_one = stranger.add_checkpoint(&asked.1, now).unwrap();
        let (status, why) = hand_in(&bed, size, &false_one);
        assert_eq!(status, 403, "{why}");
        let own = String::from_utf8(asked.1.clone()).unwrap();
        let own = own.rsplit_once("\n\n").unwrap().1.to_string();
        assert_eq!(hand_in(&bed, size, &own).0, 403);
        for bad in ["", "nothing", "\u{2014} w1.example AAAA\n"] {
            assert_eq!(hand_in(&bed, size, bad).0, 403, "{bad}");
        }
        assert_eq!(hand_in(&bed, size + 1, &false_one).0, 404);
        assert_eq!(hand_in(&bed, size, &"x".repeat(ANSWER_MAX + 1)).0, 413);
        assert!(proven(&bed, &codes, 0).checkpoint.is_none());

        let witness = Nearby::alone("w1.example", &bed.dir);
        let signed = witness.add_checkpoint(&asked.1, now).unwrap();
        let (status, said) = hand_in(&bed, size, &signed);
        assert_eq!((status, said.as_str()), (200, "{\"counts\":true}"));
        let said = all_proven(&bed, &codes);
        // It signs the same state again tomorrow. When it was there stays as it was.
        let again = open(&bed, &format!("/v2/log/request?old={size}")).1;
        let again = witness.add_checkpoint(&again, now + 86_400).unwrap();
        assert_eq!(hand_in(&bed, size, &again).0, 200);
        assert_eq!(all_proven(&bed, &codes).checkpoint, said.checkpoint);
    }

    /// From then on what counts is what they signed, for what was there before as well.
    #[test]
    fn witnesses_can_be_named_later() {
        let mut bed = alone("named-later");
        let codes = push(&bed);
        all_proven(&bed, &codes);
        let nearby = Arc::new(Nearby::default());
        restarted(&mut bed, &Nearby::line("w1.example"), nearby.clone());
        nearby.begins("w1.example", &bed.dir);
        let said = all_proven(&bed, &codes);
        assert_eq!(said.about.quorum, 1);
        // And without them again, what this server says counts.
        restarted(&mut bed, "", Arc::default());
        assert_eq!(all_proven(&bed, &codes).about.quorum, 0);
    }

    #[test]
    fn the_times_this_server_gives_do_not_go_back() {
        let bed = alone("times");
        all_proven(&bed, &push(&bed));
        // Its clock was a day ahead when it signed the last state.
        let ahead = stamp::now().as_secs() + 86_400;
        let sql = "UPDATE log_checkpoints SET time = ?1";
        bed.db.busy_timeout(Duration::from_secs(5)).unwrap();
        bed.db.execute(sql, [ahead]).unwrap();
        bed.ana.note("one more");
        all_proven(&bed, &push(&bed));
        let last = bed.one("SELECT time FROM log_checkpoints ORDER BY size DESC LIMIT 1");
        assert_eq!(last as u64, ahead);
    }

    #[test]
    fn witnesses_are_named_by_key_and_more_than_half_have_to_sign() {
        let line = Nearby::line;
        let three = format!(
            "# who signs\n{}\n  {}{}",
            line("w1.example"),
            line("w2.example"),
            line("w3.example")
        );
        let read = Witnesses::read;
        let none = read("", None).unwrap();
        assert_eq!((none.quorum, none.named.len()), (0, 0));
        assert_eq!(read(&line("w1.example"), None).unwrap().quorum, 1);
        let all = read(&three, None).unwrap();
        assert_eq!((all.quorum, all.named.len()), (2, 3));
        assert_eq!(all.named[1].url.as_deref(), Some("https://w2.example"));
        assert_eq!(read(&three, Some("3")).unwrap().quorum, 3);
        let key = Nearby::key("w1.example").verifier_key().to_string();
        assert_eq!(read(&key, None).unwrap().named[0].url, None);
        for (text, quorum, why) in [
            ("", Some("1"), "more than half"),
            (&three, Some("1"), "more than half"),
            (&three, Some("0"), "more than half"),
            (&three, Some("4"), "more than half"),
            (&three, Some("two"), "no number"),
            ("w1.example https://w1.example", None, "line 1"),
            (&format!("\n{key} http://w1.example"), None, "line 2"),
            (&format!("{key} https://w1.example more"), None, "line 1"),
        ] {
            let refused = format!("{:#}", read(text, quorum).err().unwrap());
            assert!(refused.contains(why), "{refused}");
        }
        let twice = read(&format!("{key}\n{key}"), None).unwrap();
        assert!(Policy::new(2, twice.named.iter().map(|w| w.key.clone()).collect()).is_err());
    }

    #[test]
    fn the_tables_are_made_once() {
        let dir = folder("tables");
        let db = open_db(&dir.join("cores.db")).unwrap();
        db.execute("INSERT INTO log_leaves (core, code) VALUES (1, x'00')", [])
            .unwrap();
        drop(db);
        let db = open_db(&dir.join("cores.db")).unwrap();
        let kept = db.query_row("SELECT COUNT(*) FROM log_leaves", [], |r| r.get(0));
        assert_eq!(kept, Ok(1));
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }
}
