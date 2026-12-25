//! Syncing shared cores with the server they are shared through.
//!
//! One sync of a core takes the keys and the sealed entries the server has and
//! this copy lacks, follows the core's team, then signs what waits, and sends what
//! the server lacks. Two copies that hold the same entries say the same
//! ([`crag_core::record`]), so machines that sync at the same time lose and
//! overwrite nothing. The network is used only outside a database transaction: a
//! slow server never holds up a save.
//!
//! The server is not trusted with more than passing entries on. It cannot read
//! them or make one, and when it asks for an older key than this copy has seen
//! the core use, it gets nothing.
//!
//! Every token is made here and stored before its hash is sent. A command that
//! was cut short, or whose reply was lost, goes on when it is run again.
//!
//! A session's bridge keeps the shared cores of its machine in step ([`InStep`]):
//! when it starts, every few minutes, and shortly after a save to one. `crag tidy`
//! does it when no session has for a while ([`if_behind`]). Nothing is sent anywhere
//! from a machine that shares no core.
//!
//! What reaches past passing entries on is in a module of its own, called from here at
//! fixed places: who this machine is to the server ([`identity`]), the keys of a core
//! from its team ([`team`]), and the public list ([`public_log`]).

pub mod devices;
pub mod identity;
pub mod public_log;
pub mod team;

#[cfg(test)]
mod put_back;

use crate::warm::Warm;
use crate::wire::new_token;
use crate::wire::public_log::About;
use crate::wire::{self, address, as_hex, token_hash, Mark, Page, Wrapped};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::cores;
use crag_core::record::{self, server, Install, Scope, Sealer, Taken};
use crag_core::store::{open, stamp};
use crag_core::words::printable;
use crag_crypto::aead::Key as Cipher;
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{base64url, hex, unbase64url, unhex};
use crag_crypto::Domain;
use crag_record::seal::{open_epoch, wrap_epoch, Form};
use crag_record::{Entry, Id, Kind};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// The most entries sent in one push.
const PUSH_BATCH: usize = 500;

// --- What the ledger keeps of a shared core

/// Where one shared core syncs.
pub struct Remote {
    pub core: i64,
    pub id: Id,
    /// What this machine calls the core.
    pub name: String,
    pub url: String,
    token: String,
    /// What this machine is called in the core.
    pub label: String,
    /// The secret the core's keys are wrapped with for this machine.
    member: [u8; 32],
    pub is_owner: bool,
    pushed: i64,
    /// How often its server was put back to an earlier day.
    round: i64,
    /// What `round` was when the key was registered.
    key_round: i64,
    /// The writer key last registered with the server. While there is none, the
    /// core was not shared or joined to the end.
    key: Option<[u8; 32]>,
    pub synced_at: Option<String>,
}

impl Remote {
    fn of(conn: &Connection, core: i64) -> Result<Option<Remote>> {
        let mut found = Remote::read(conn, "WHERE r.core = ?1", [core])?;
        Ok(found.pop())
    }

    fn read(conn: &Connection, which: &str, given: impl rusqlite::Params) -> Result<Vec<Remote>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT r.core, c.id, c.name, r.url, r.token, r.label, r.member, r.owner, r.pushed,
                    r.round, r.key_round, r.key, r.synced_at
               FROM core_remotes r JOIN cores c ON c.n = r.core {which} ORDER BY c.name"
        ))?;
        let mut rows = stmt.query(given)?;
        let mut found = Vec::new();
        while let Some(r) = rows.next()? {
            found.push(Remote {
                core: r.get(0)?,
                id: Id(r.get(1)?),
                name: r.get(2)?,
                url: r.get(3)?,
                token: r.get(4)?,
                label: r.get(5)?,
                member: secret(&r.get::<_, String>(6)?)?,
                is_owner: r.get(7)?,
                pushed: r.get(8)?,
                round: r.get(9)?,
                key_round: r.get(10)?,
                key: r.get(11)?,
                synced_at: r.get(12)?,
            });
        }
        Ok(found)
    }

    /// Whether the core was shared or joined to the end.
    pub fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Stores it in place of whatever was there. What another server has of the
    /// core, or this one had before, says nothing about what it has now, and the
    /// core can have other keys there.
    fn keep(&self, conn: &Connection) -> Result<()> {
        unshare(conn, self.core)?;
        conn.execute(
            "INSERT INTO core_remotes (core, url, token, label, member, owner)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.core,
                self.url,
                self.token,
                self.label,
                hex(&self.member),
                self.is_owner,
            ],
        )?;
        Ok(())
    }
}

/// Every core this machine shares or has joined, by name.
pub fn remotes(conn: &Connection) -> Result<Vec<Remote>> {
    Remote::read(conn, "", [])
}

fn shared(conn: &Connection, core: i64) -> Result<Remote> {
    let name = cores::name_of(conn, core)?;
    let r = Remote::of(conn, core)?.with_context(|| {
        format!("{name} is not shared from this machine: `crag core share {name}` does that")
    })?;
    ensure!(
        r.is_ready(),
        "{name} was not {} to the end: run that command again",
        if r.is_owner { "shared" } else { "joined" }
    );
    Ok(r)
}

fn owned(conn: &Connection, core: i64) -> Result<Remote> {
    let r = shared(conn, core)?;
    ensure!(r.is_owner, "only an owner of {} may do that", r.name);
    Ok(r)
}

fn secret(text: &str) -> Result<[u8; 32]> {
    let bytes = unhex(text).ok().and_then(|bytes| bytes.try_into().ok());
    // Not repeated here: it may be most of a secret.
    bytes.context("a secret in this ledger is damaged")
}

fn random() -> Result<[u8; 32]> {
    Ok(*crag_crypto::random::<32>()?.expose())
}

type Keys = BTreeMap<u32, [u8; 32]>;

/// Every key of a core this machine has, by number.
fn keys_of(conn: &Connection, core: i64) -> Result<Keys> {
    let mut stmt = conn.prepare("SELECT epoch, secret FROM core_keys WHERE core = ?1")?;
    let mut rows = stmt.query([core])?;
    let mut keys = Keys::new();
    while let Some(r) = rows.next()? {
        keys.insert(r.get(0)?, secret(&r.get::<_, String>(1)?)?);
    }
    Ok(keys)
}

fn keep_key(conn: &Connection, core: i64, epoch: u32, key: &[u8; 32]) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO core_keys (core, epoch, secret) VALUES (?1, ?2, ?3)",
        params![core, epoch, hex(key)],
    )?;
    Ok(())
}

/// Every key of a core this machine has, also those whose number is another one's now.
fn all_keys(conn: &Connection, core: i64) -> Result<Vec<(u32, [u8; 32])>> {
    let sql = "SELECT epoch, secret FROM core_other_keys WHERE core = ?1";
    let mut all: Vec<_> = keys_of(conn, core)?.into_iter().collect();
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([core])?;
    while let Some(r) = rows.next()? {
        all.push((r.get(0)?, secret(&r.get::<_, String>(1)?)?));
    }
    Ok(all)
}

/// Keeps a key that has the number of another one. Each opens entries: two computers of an
/// owner each made one after the server was put back to an earlier day. An entry that was
/// passed over because its key was not here is met again, so the server is read from the
/// start. A new one of `is_number` is what the others know by that number from now on.
fn keep_other(
    conn: &Connection,
    core: i64,
    (epoch, key): (u32, &[u8; 32]),
    is_number: bool,
) -> Result<()> {
    if is_number {
        let sql = "INSERT OR IGNORE INTO core_other_keys (core, epoch, secret)
                   SELECT core, epoch, secret FROM core_keys WHERE core = ?1 AND epoch = ?2";
        conn.execute(sql, params![core, epoch])?;
        let sql = "UPDATE core_keys SET secret = ?3 WHERE core = ?1 AND epoch = ?2";
        conn.execute(sql, params![core, epoch, hex(key)])?;
    } else {
        let sql = "INSERT OR IGNORE INTO core_other_keys (core, epoch, secret) VALUES (?1, ?2, ?3)";
        conn.execute(sql, params![core, epoch, hex(key)])?;
    }
    conn.execute("UPDATE core_remotes SET pulled = 0 WHERE core = ?1", [core])?;
    Ok(())
}

/// What the keys are sealed for that have the number of another one, under the newest of a
/// core.
const OTHERS: Domain = Domain::new("crag/other-keys/v1");

fn seal_others(r: &Remote, keys: &Keys, others: &[(u32, [u8; 32])]) -> Result<Option<Wrapped>> {
    let Some((epoch, under)) = keys.last_key_value().filter(|_| !others.is_empty()) else {
        return Ok(None);
    };
    let about = [&r.id.0[..], &epoch.to_be_bytes()];
    let sealed = Cipher::new(under).seal(OTHERS, &about, &team::numbered(others))?;
    Ok(Some(Wrapped {
        epoch: *epoch,
        key: sealed,
    }))
}

fn open_others(
    r: &Remote,
    epoch: u32,
    under: &[u8; 32],
    sealed: &[u8],
) -> Result<Vec<(u32, [u8; 32])>> {
    let about = [&r.id.0[..], &epoch.to_be_bytes()];
    let opened = Cipher::new(under).open(OTHERS, &about, sealed)?;
    team::from_numbered(opened.expose())
}

/// The oldest key number this ledger still seals with in a core.
fn floor_of(conn: &Connection, core: i64) -> Result<u32> {
    let sql = "SELECT epoch_floor FROM cores WHERE n = ?1";
    Ok(conn.query_row(sql, [core], |r| r.get(0))?)
}

fn raise_floor(conn: &Connection, core: i64, epoch: u32) -> Result<()> {
    let sql = "UPDATE cores SET epoch_floor = ?2 WHERE n = ?1 AND epoch_floor < ?2";
    conn.execute(sql, params![core, epoch])?;
    Ok(())
}

// --- Talking to the server

/// What a server answered instead of doing what it was asked.
#[derive(Debug)]
struct Refused {
    status: u16,
    why: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the server refused ({}): {}", self.status, self.why)
    }
}

impl std::error::Error for Refused {}

fn status(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<Refused>().map(|refused| refused.status)
}

/// Whether the server refused a call because somebody has that name or that token
/// already.
pub fn is_taken(e: &anyhow::Error) -> bool {
    status(e) == Some(409)
}

/// Whether a call certainly did nothing, and would do nothing when made again.
/// Otherwise its reply may have been lost.
fn is_final(e: &anyhow::Error) -> bool {
    status(e).is_some_and(|status| (400..500).contains(&status) && ![408, 429].contains(&status))
}

enum Sent<'a> {
    Nothing,
    Json(&'a Value),
    Entries(&'a [u8]),
}

/// A server's address as people are shown it.
pub(crate) fn host(url: &str) -> &str {
    let host = url.split_once("://").map_or(url, |(_, host)| host);
    host.split(['/', '?']).next().unwrap_or(host)
}

/// Why nobody answered, in a few plain words. The library names the whole address and the
/// number the system has for the error.
fn no_answer(url: &str, why: &ureq::Transport) -> anyhow::Error {
    use ureq::ErrorKind::{ConnectionFailed, Dns, InsecureRequestHttpsOnly, Io};
    let host = host(url);
    let text = why.to_string();
    let why = match why.kind() {
        Dns => "its name is not known. Is this computer online?".into(),
        ConnectionFailed if text.contains("ertificate") => {
            format!("its certificate is not taken: {text}")
        }
        ConnectionFailed | InsecureRequestHttpsOnly => "nothing answers there".into(),
        Io => "the connection broke off, or it took too long".into(),
        _ => text,
    };
    anyhow!(NoAnswer {
        host: host.into(),
        why
    })
}

/// A server that could not be asked, and why.
#[derive(Debug)]
struct NoAnswer {
    host: String,
    why: String,
}

impl std::fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the server {} did not answer: {}", self.host, self.why)
    }
}

impl std::error::Error for NoAnswer {}

/// The address of a server somebody typed or sent, as [`address`] writes it, when it is
/// one. What asks the server has to read the same host in it as whoever checks it, so
/// one that is written in another way than it is read is none
/// (`https://evil.example\@cores.crag.sh`).
fn typed(url: &str) -> Result<String> {
    let url = address(url);
    let read = ureq::get(&url).request_url().ok();
    let is_one = read.is_some_and(|read| {
        let read = read.as_url();
        ["https", "http"].contains(&read.scheme())
            && read.as_str().trim_end_matches('/') == url
            && read.username().is_empty()
            && read.password().is_none()
            && read.query().is_none()
            && read.fragment().is_none()
    });
    ensure!(
        is_one,
        "{url:?} is not the address of a server: one looks like https://cores.example.com"
    );
    Ok(url)
}

fn agent() -> ureq::Agent {
    static AGENT: Warm = Warm::new(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            // Between two pieces and not for the whole: a page takes a while on
            // a slow line.
            .timeout_read(Duration::from_secs(60))
            .timeout_write(Duration::from_secs(60))
            // A token is for the server it was made for.
            .redirects(0)
            .build()
    });
    AGENT.agent()
}

/// Makes one call and gives the body of the reply, which has at most `most`
/// bytes.
fn call(req: ureq::Request, authorization: &str, sent: Sent, most: usize) -> Result<Vec<u8>> {
    Ok(call_marked(req, authorization, sent, most)?.0)
}

/// The same with the mark the server gives with it.
fn call_marked(
    req: ureq::Request,
    authorization: &str,
    sent: Sent,
    most: usize,
) -> Result<(Vec<u8>, Option<Mark>)> {
    let url = req.url().to_string();
    let req = match authorization {
        "" => req,
        given => req.set("authorization", given),
    };
    let reply = match sent {
        Sent::Nothing => req.call(),
        Sent::Json(body) => req
            .set("content-type", "application/json")
            .send_bytes(&serde_json::to_vec(body)?),
        Sent::Entries(body) => req.set("content-type", wire::ENTRIES_TYPE).send_bytes(body),
    };
    let body_of = |reply: ureq::Response, most: usize| -> Result<Vec<u8>> {
        let mut body = Vec::new();
        let mut reader = reply.into_reader().take(most as u64 + 1);
        reader.read_to_end(&mut body)?;
        ensure!(body.len() <= most, "it is longer than any there can be");
        Ok(body)
    };
    match reply {
        Ok(reply) if reply.status() == 200 => {
            let mark = reply.header(wire::MARK).and_then(|mark| unhex(mark).ok());
            let mark = mark.and_then(|mark| mark.try_into().ok());
            let body = body_of(reply, most).context("the server's reply cannot be read")?;
            Ok((body, mark))
        }
        Ok(reply) | Err(ureq::Error::Status(_, reply)) => {
            let status = reply.status();
            let said = body_of(reply, 64 << 10).unwrap_or_default();
            let said: Value = serde_json::from_slice(&said).unwrap_or(Value::Null);
            let why = said["error"].as_str().unwrap_or("it gave no reason");
            let why = printable(why);
            Err(anyhow!(Refused { status, why }))
        }
        Err(ureq::Error::Transport(why)) => Err(no_answer(&url, &why)),
    }
}

/// The most bytes in a reply that is JSON.
const REPLY_MAX: usize = 4 << 20;

fn post<R: DeserializeOwned>(
    url: &str,
    path: &str,
    authorization: &str,
    body: &impl Serialize,
) -> Result<R> {
    let req = agent().post(&format!("{url}{path}"));
    let body = serde_json::to_value(body)?;
    let reply = call(req, authorization, Sent::Json(&body), REPLY_MAX)?;
    serde_json::from_slice(&reply).context("the server's reply is not one this crag reads")
}

impl Remote {
    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// Says what it means for this machine when the server does not know its
    /// token.
    fn known<T>(&self, done: Result<T>) -> Result<T> {
        done.map_err(|e| match status(&e) {
            Some(401) => e.context(format!(
                "this machine is not a member of {} any more: it was removed, or the core was \
                 deleted on its server",
                self.name
            )),
            _ => e,
        })
    }

    fn post<R: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<R> {
        self.known(post(&self.url, path, &self.bearer(), body))
    }

    fn get(&self, path: &str, given: &[(&str, &str)], most: usize) -> Result<Vec<u8>> {
        let mut req = agent()
            .get(&format!("{}{path}", self.url))
            .query("core", &self.id.to_string());
        for (name, value) in given {
            req = req.query(name, value);
        }
        self.known(call(req, &self.bearer(), Sent::Nothing, most))
    }

    fn get_json<R: DeserializeOwned>(&self, path: &str, given: &[(&str, &str)]) -> Result<R> {
        let reply = self.get(path, given, REPLY_MAX)?;
        serde_json::from_slice(&reply).context("the server's reply is not one this crag reads")
    }

    /// Makes a call that relies on what the server has, and gives the mark of its last change
    /// with the reply, unless this copy has seen that. When the server was put back to an earlier day, this copy forgets what
    /// it knew of it and has to begin again.
    fn relying(
        &self,
        conn: &Connection,
        req: ureq::Request,
        sent: Sent,
        most: usize,
        done: &mut Synced,
    ) -> Result<(Vec<u8>, Option<Mark>)> {
        let sql = "SELECT mark FROM core_remotes WHERE core = ?1";
        let seen: Option<Mark> = conn.query_row(sql, [self.core], |r| r.get(0))?;
        let req = match seen {
            Some(seen) => req.set(wire::MARK, &hex(&seen)),
            None => req,
        };
        match self.known(call_marked(req, &self.bearer(), sent, most)) {
            Err(e) if status(&e) == Some(410) => {
                begin_again(conn, self)?;
                done.went_back = true;
                Err(WentBack(self.name.clone()).into())
            }
            reply => reply.map(|(body, mark)| (body, mark.filter(|_| mark != seen))),
        }
    }

    /// Sends sealed entries, as the member whose key sealed them.
    fn send<R: DeserializeOwned>(
        &self,
        conn: &Connection,
        path: &str,
        (sealer, body): (&Sealer, &[u8]),
        done: &mut Synced,
    ) -> Result<(R, Option<Mark>)> {
        let req = agent()
            .post(&format!("{}{path}", self.url))
            .query("core", &self.id.to_string())
            .query("sealer", &hex(&sealer.key()));
        let (reply, mark) = self.relying(conn, req, Sent::Entries(body), REPLY_MAX, done)?;
        let reply = serde_json::from_slice(&reply);
        let reply = reply.context("the server's reply is not one this crag reads")?;
        Ok((reply, mark))
    }
}

// --- One sync

/// What one sync did.
#[derive(Debug, Default)]
pub struct Synced {
    /// Entries read from the server.
    pub pulled: usize,
    /// How many of them are notes and deletions that were not here.
    pub notes: usize,
    pub deletions: usize,
    /// How many entries of the core wait for one that is not here.
    pub waiting: usize,
    /// The server had been put back to an earlier day, and was read from the start.
    pub went_back: bool,
    /// Whose key signs as another computer than before: the label, and both names.
    pub renamed: BTreeSet<(String, String, String)>,
    /// Entries nobody can do anything with, counted by who sealed them and why.
    pub unread: BTreeMap<(String, String), usize>,
    pub pushed: usize,
    /// Why entries of this ledger were not sent.
    pub unsent: BTreeSet<String>,
    /// Entries whose words the server dropped, because they are deleted.
    pub forgotten: usize,
    /// Those it does not drop: whoever runs it has put a legal hold on the core.
    pub held: usize,
    /// Notes of the core whose words are not here although nobody deleted them. Any member
    /// can have the server drop words, and it cannot tell whether they were deleted. So
    /// whoever joins after that is told, and an owner can send them again ([`restore`]).
    pub wordless: usize,
    /// Keys received. The core gets one whenever its team changes.
    pub new_keys: usize,
    pub team: team::Followed,
    pub list: public_log::Checked,
}

/// Pulls, merges and pushes core `core` once. When the core gets another key while this
/// runs, from another program of this machine or from another owner's, it starts over.
/// What a person should know of it is kept, for `crag status` to say.
pub fn sync(conn: &Connection, install: &Install, core: i64) -> Result<Synced> {
    let mut done = Synced::default();
    let ran = sync_into(conn, install, core, &mut done).map(|()| done);
    let why = match &ran {
        Ok(done) => crate::core_cmd::trouble(done),
        Err(why) => format!("{why:#}"),
    };
    server::keep_trouble(conn, core, crag_core::words::one_line(&why).trim())?;
    ran
}

/// [`sync`], which adds what it does to `done`.
fn sync_into(conn: &Connection, install: &Install, core: i64, done: &mut Synced) -> Result<()> {
    for _ in 0..OVERTAKEN {
        let r = shared(conn, core)?;
        match run(conn, install, &r, done) {
            Err(e) if e.is::<Overtaken>() || e.is::<WentBack>() || status(&e) == Some(409) => {}
            ran => return ran.map(drop),
        }
    }
    run(conn, install, &shared(conn, core)?, done).map(drop)
}

/// How often a sync starts over because the core has another key by now.
const OVERTAKEN: usize = 3;

/// The core got another key while something was sealed with the last one. It holds the
/// core's name.
#[derive(Debug)]
struct Overtaken(String);

impl std::fmt::Display for Overtaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the key of {} changed just now: sync again", self.0)
    }
}

impl std::error::Error for Overtaken {}

/// The server does not have the last change this copy saw there: its file was put back to an
/// earlier day. This copy has forgotten what it knew of the server, so the next look begins
/// at the start and sends whatever is missing there. It holds the core's name.
#[derive(Debug)]
struct WentBack(String);

impl std::fmt::Display for WentBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the server of {} was put back to an earlier day: sync again, and it gets what it lost",
            self.0
        )
    }
}

impl std::error::Error for WentBack {}

/// Forgets how far this copy has read the server and what is there, unless another sync of
/// it did so already.
fn begin_again(conn: &Connection, r: &Remote) -> Result<()> {
    let change = record::begin(conn)?;
    let sql = "UPDATE core_remotes SET round = round + 1, pulled = 0, mark = NULL, pushed = 0
                WHERE core = ?1 AND round = ?2";
    if change.execute(sql, [r.core, r.round])? > 0 {
        server::no_server(&change, r.core)?;
    }
    change.commit()
}

/// Keeps the last change of the server this copy saw, together with what it learned from it.
/// That is worth nothing when another sync has found meanwhile that the server was put back.
fn keep_mark(conn: &Connection, r: &Remote, mark: Option<Mark>) -> Result<()> {
    let sql = "UPDATE core_remotes SET mark = MAX(IFNULL(mark, x''), IFNULL(?3, mark))
                WHERE core = ?1 AND round = ?2";
    let kept = conn.execute(sql, params![r.core, r.round, mark])?;
    ensure!(kept > 0, WentBack(r.name.clone()));
    Ok(())
}

/// Syncs every shared core of this ledger. One that fails does not stop the
/// others.
pub fn sync_all(conn: &Connection, install: &Install) -> Result<Vec<(String, Result<Synced>)>> {
    let ready = remotes(conn)?.into_iter().filter(Remote::is_ready);
    Ok(ready
        .map(|r| {
            let done = sync(conn, install, r.core);
            (r.name, done)
        })
        .collect())
}

/// Whether a shared core of this ledger has something the server does not have
/// yet, or something it should drop.
pub fn has_news(conn: &Connection) -> Result<bool> {
    for r in remotes(conn)?.iter().filter(|r| r.is_ready()) {
        if server::has_news(conn, r.core, r.pushed)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether note `id` is in a core this machine shares.
pub(crate) fn is_shared(conn: &Connection, id: i64) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM note_origin o JOIN core_remotes r ON r.core = o.core
                         WHERE o.note_id = ?1)",
        [id],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// How long after their last sync the shared cores are behind: they sync this often
/// when nothing is written to them here.
const BEHIND: Duration = Duration::from_secs(300);

/// Whether some core was last synced [`BEHIND`] ago or longer, or by a clock that was
/// ahead.
fn is_behind(conn: &Connection) -> Result<bool> {
    let now = stamp::now();
    let (before, now) = (stamp::iso(now.saturating_sub(BEHIND)), stamp::iso(now));
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM core_remotes WHERE COALESCE(synced_at, '') < ?1 OR synced_at > ?2",
        )?
        .exists([before, now])?)
}

/// The right to sync the cores of the ledger at a path, which one process has at a
/// time: several sessions run at once. Let go of when it is dropped, or when the
/// process ends in any way. `None` while another has it.
fn turn_to_sync(db: &Path) -> Option<std::fs::File> {
    let mut name = db.as_os_str().to_owned();
    name.push("-sync");
    let mut how = std::fs::File::options();
    let file = how.write(true).create(true).truncate(false);
    let file = file.open(PathBuf::from(name)).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// Sync every shared core of a ledger, unless another process is at it, and say in
/// the log what a person should know of it. How many notes came; `None` when it was
/// not done.
fn sync_once(conn: &Connection, db: &Path, install: &Install) -> Result<Option<usize>> {
    let Some(_turn) = turn_to_sync(db) else {
        return Ok(None);
    };
    let mut came = 0;
    for (core, done) in sync_all(conn, install)? {
        let trouble = match &done {
            Ok(done) => crate::core_cmd::trouble(done) + &done.team.trouble(),
            Err(e) => format!("  {e:#}\n"),
        };
        if !trouble.is_empty() {
            eprint!("crag: syncing {core}:\n{trouble}");
        }
        came += done.map_or(0, |done| done.notes);
    }
    Ok(Some(came))
}

/// Sync the shared cores when no session has for a while. `crag tidy` calls it.
pub(crate) fn if_behind(
    conn: &Connection,
    db: &Path,
    install: &Install,
    crag_home: &Path,
) -> Result<()> {
    if remotes(conn)?.is_empty() || !may_send(conn, crag_home)? {
        return Ok(());
    }
    if is_behind(conn)? || has_news(conn)? {
        sync_once(conn, db, install)?;
    }
    Ok(())
}

/// Whether crag syncs by itself now: in a pause it does nothing, on the network
/// either. What was saved in a folder before crag was kept out of it stays here.
fn may_send(conn: &Connection, crag_home: &Path) -> Result<bool> {
    let rules = crag_core::keep::load(crag_home);
    if rules.runs().is_err() {
        return Ok(false);
    }
    crag_core::forget::hold_back(conn, &rules)?;
    Ok(true)
}

/// The shared cores of this machine, kept in step beside a session's calls: on a
/// thread and a connection of their own, so that a slow or absent server never
/// holds up an answer.
pub(crate) struct InStep {
    db: PathBuf,
    install: Arc<Install>,
    /// When this session last asked for a sync. One that failed is not tried
    /// again at every search.
    asked: Option<Instant>,
    /// The thread, while there is one, and how it is told to sync.
    at_work: Option<(mpsc::Sender<Duration>, std::thread::JoinHandle<()>)>,
}

impl InStep {
    pub(crate) fn new(db: &Path, install: Arc<Install>) -> Self {
        InStep {
            db: db.to_path_buf(),
            install,
            asked: None,
            at_work: None,
        }
    }

    /// Whether some core was last synced [`BEHIND`] ago or longer.
    pub(crate) fn is_behind(&self, conn: &Connection) -> bool {
        self.asked.is_none_or(|at| at.elapsed() >= BEHIND) && is_behind(conn).unwrap_or(false)
    }

    /// Sync every shared core, `wait` from now, and return at once. Asked again
    /// before then, it is done once.
    pub(crate) fn catch_up(&mut self, wait: Duration) {
        self.asked = Some(Instant::now());
        if let Some((to, _)) = &self.at_work {
            if to.send(wait).is_ok() {
                return;
            }
        }
        let (to, asked) = mpsc::channel();
        let (db, install) = (self.db.clone(), self.install.clone());
        let named = std::thread::Builder::new().name("crag-cores".into());
        let thread = named.spawn(move || keep_in_step(&db, &install, &asked));
        if let Ok(thread) = thread {
            let _ = to.send(wait);
            self.at_work = Some((to, thread));
        }
    }

    /// The session is over: what was saved to a shared core still goes out, if it
    /// can within `most`. What does not is sent by the next session.
    pub(crate) fn finish(self, most: Duration) {
        let Some((to, thread)) = self.at_work else {
            return;
        };
        drop(to);
        let until = Instant::now() + most;
        while !thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Sync whenever `asked` says so, and when the cores are [`BEHIND`], until it is
/// closed, or until this machine turns out to share nothing.
fn keep_in_step(db: &Path, install: &Install, asked: &mpsc::Receiver<Duration>) {
    let mut over = false;
    while !over {
        let wait = match asked.recv_timeout(BEHIND) {
            Ok(wait) => Some(wait),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let due = Instant::now() + wait.unwrap_or_default();
        // Another call only means the same sync carries more. A session that
        // ends does not wait for the burst to be over.
        while wait.is_some() {
            match asked.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    over = true;
                    break;
                }
            }
        }
        match sync_here(db, install, wait.is_none()) {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => eprintln!("crag: syncing cores: {e:#}"),
        }
    }
}

/// Sync every shared core of the ledger at `db` once, or `only_behind`: when no
/// other session has done it lately. `false` when it shares none, or is not there
/// yet: then nothing was sent anywhere.
fn sync_here(db: &Path, install: &Install, only_behind: bool) -> Result<bool> {
    if !db.exists() {
        return Ok(false);
    }
    // An older ledger is not brought up to date for this: its first call is.
    let ledger = open::open(db, open::Who::Hook)?;
    if !ledger.ready || !ledger.keeps || remotes(&ledger.conn)?.is_empty() {
        return Ok(false);
    }
    let conn = &ledger.conn;
    if !may_send(conn, &crate::crag_home())? {
        return Ok(true);
    }
    if only_behind && !is_behind(conn)? {
        return Ok(true);
    }
    let came = sync_once(conn, db, install)?;
    open::empty_log(conn, db, open::Who::Hook);
    if came.is_some_and(|came| came > 0) {
        // Notes from other machines are read by the encoder next.
        let _ = crate::tidy::start(db);
    }
    Ok(true)
}

fn run<'a>(
    conn: &'a Connection,
    install: &Install,
    r: &'a Remote,
    done: &mut Synced,
) -> Result<Sending<'a>> {
    let (mut keys, said) = take_keys(conn, r, done)?;
    let mut reading = Reading::of(conn, r)?;
    pull(conn, r, &mut reading, &keys, done)?;
    // Before anything is signed, so that what the server says of whose this machine is goes
    // into the first identity its key signs.
    identity::sign_in(conn, install, r)?;
    // The server and the team know this machine by the key it seals with.
    let sealer = sits(conn, install, r.core)?;
    let known = sealer.key();
    if r.key != Some(known) || r.key_round != r.round {
        register(conn, r, &sealer)?;
    }
    let followed = team::follow(conn, install, r, said, &mut keys, &mut reading, done);
    let epoch = match followed {
        // A change of the team takes room as well, and that is made by dropping the
        // words of notes that are deleted.
        Err(e) if status(&e) == Some(413) => {
            forget(conn, r, done)?;
            let (_, said) = take_keys(conn, r, done)?;
            team::follow(conn, install, r, said, &mut keys, &mut reading, done)?
        }
        followed => followed?,
    };
    if let Some(epoch) = reading.stopped {
        return Err(no_key(r, epoch).into());
    }

    let sealer = ready(conn, install, r.core)?;
    if known != sealer.key() {
        register(conn, r, &sealer)?;
    }
    // The server may not ask for a key below the floor: a member who was removed still
    // has that one.
    ensure!(
        epoch >= floor_of(conn, r.core)?,
        "the server asks for an older key than {} uses",
        r.name
    );
    let epoch_key = *keys.get(&epoch).ok_or_else(|| no_key(r, epoch))?;
    let sending = Sending {
        conn,
        r,
        sealer,
        epoch,
        epoch_key,
        until: None,
    };
    match sending.push(done) {
        // Room for the deletion of a note is made by dropping its words first.
        Err(e) if status(&e) == Some(413) => {
            forget(conn, r, done)?;
            sending.push(done)?;
        }
        pushed => pushed?,
    }
    forget(conn, r, done)?;
    // Everything has gone and come by now. What is wrong with the list is said, and is no
    // reason to stop whoever has somebody to take out.
    done.list = public_log::checked(conn, r)?;
    done.waiting = server::waiting(conn, r.core)?;
    done.wordless = server::wordless(conn, r.core)?;
    conn.execute(
        "UPDATE core_remotes SET synced_at = ?2 WHERE core = ?1",
        params![r.core, stamp::utcnow_iso()],
    )?;
    Ok(sending)
}

/// The core has a key that this machine has not got yet. It holds the core's name and the
/// number of the key.
#[derive(Debug)]
struct NoKey(String, u32);

impl std::fmt::Display for NoKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} uses key {} now, which has not reached this machine yet: it comes when a \
             computer of its owner syncs",
            self.0, self.1
        )
    }
}

impl std::error::Error for NoKey {}

fn no_key(r: &Remote, epoch: u32) -> NoKey {
    NoKey(r.name.clone(), epoch)
}

/// Takes the keys the server has for this machine and it does not have yet. Gives
/// every key of the core that is here, and what the server says of the current one.
///
/// A member that is on the core's team, or ever was, has its keys from there and takes none
/// of these: the secret they are wrapped with came in its invite, which others can have
/// read. An owner leaves them for itself, with a secret that was in no invite.
fn take_keys(conn: &Connection, r: &Remote, done: &mut Synced) -> Result<(Keys, team::Said)> {
    let given: wire::Keys = r.get_json("/v2/keys", &[])?;
    let mut keys = keys_of(conn, r.core)?;
    let from_team = !r.is_owner && team::was_on(conn, r.core)?;
    // Asked again: it changes once this machine is on the team.
    let member = "SELECT member FROM core_remotes WHERE core = ?1";
    let member = secret(&conn.query_row(member, [r.core], |r| r.get::<_, String>(0))?)?;
    for Wrapped { epoch, key } in &given.envelopes {
        if from_team || keys.contains_key(epoch) && r.round == 0 {
            continue;
        }
        // After the server was put back another key can have the number, or it was left with
        // a secret this machine had then.
        let key = match open_epoch(&member, &r.id, &r.label, *epoch, key) {
            Err(_) if r.round > 0 => continue,
            opened => opened.with_context(|| format!("key {epoch} of {} did not open", r.name))?,
        };
        let key: [u8; 32] = key.expose().as_slice().try_into()?;
        match keys.get(epoch) {
            Some(known) if *known == key => continue,
            Some(_) => {
                let change = record::begin(conn)?;
                keep_other(&change, r.core, (*epoch, &key), true)?;
                change.commit()?;
            }
            None => keep_key(conn, r.core, *epoch, &key)?,
        }
        // Whoever made this key made it because somebody may not have the ones
        // before it.
        raise_floor(conn, r.core, *epoch)?;
        keys.insert(*epoch, key);
        done.new_keys += 1;
    }
    let on_none = !team::was_on(conn, r.core)?;
    if let Some(Wrapped { epoch, key }) = given.others.filter(|_| on_none) {
        let under = keys
            .get(&epoch)
            .map(|under| open_others(r, epoch, under, &key));
        // Whoever has none of the keys it is sealed under has the ones from the team.
        if let Some(Ok(others)) = under {
            let known = all_keys(conn, r.core)?;
            let change = record::begin(conn)?;
            for (epoch, key) in others.iter().filter(|other| !known.contains(other)) {
                keep_other(&change, r.core, (*epoch, key), false)?;
            }
            change.commit()?;
        }
    }
    let (epoch, team) = (given.epoch, given.team);
    let is_wrapped = !from_team && given.envelopes.iter().any(|one| one.epoch == epoch);
    let said = team::Said {
        epoch,
        team,
        is_wrapped,
    };
    Ok((keys, said))
}

/// How far this copy has read what the server has.
struct Reading {
    /// The server's position after the last page that was taken in whole.
    after: i64,
    /// The entries of the next page that were taken in already. One after them is sealed
    /// with a key that is not here.
    begun: BTreeSet<([u8; 32], Id)>,
    /// The number of that key.
    stopped: Option<u32>,
}

impl Reading {
    /// Where a copy goes on. One that kept no mark cannot show that its position is good, and
    /// begins at the start.
    fn of(conn: &Connection, r: &Remote) -> Result<Reading> {
        let sql = "SELECT pulled FROM core_remotes WHERE core = ?1 AND mark IS NOT NULL";
        let position = conn.query_row(sql, [r.core], |r| r.get(0)).optional()?;
        Ok(Reading::after(position.unwrap_or(0)))
    }

    fn after(position: i64) -> Reading {
        Reading {
            after: position,
            begun: BTreeSet::new(),
            stopped: None,
        }
    }
}

/// Takes in every entry after what this copy has read, page by page, up to one that is
/// sealed with a key that is not here yet. A page and the position after it are stored
/// together, so nothing is read twice or missed, and no more than one page is held.
///
/// Of a page with such an entry what comes before that is taken in and the position
/// stays. The core's next keys are judged by those entries, and once they are here the
/// page is read again.
fn pull(
    conn: &Connection,
    r: &Remote,
    reading: &mut Reading,
    keys: &Keys,
    done: &mut Synced,
) -> Result<()> {
    loop {
        let after = reading.after;
        let req = agent()
            .get(&format!("{}/v2/pull", r.url))
            .query("core", &r.id.to_string())
            .query("after", &after.to_string());
        let (reply, mark) = r.relying(conn, req, Sent::Nothing, wire::PAGE_MAX, done)?;
        let page = Page::read(&reply)?;
        let is_empty = page.entries.is_empty() && !page.more;
        ensure!(
            page.last > after || (page.last == after && is_empty),
            "the server's reply goes back to what this copy has read"
        );
        if page.last > after {
            take_page(conn, r, reading, keys, (&page, mark), done)?;
        } else if mark.is_some() {
            keep_mark(conn, r, mark)?;
        }
        if reading.stopped.is_some() || !page.more {
            return Ok(());
        }
    }
}

fn take_page(
    conn: &Connection,
    r: &Remote,
    reading: &mut Reading,
    keys: &Keys,
    (page, mark): (&Page, Option<Mark>),
    done: &mut Synced,
) -> Result<()> {
    let mut unread = |sealer: &[u8; 32], why: String| {
        *done.unread.entry((hex(&sealer[..4]), why)).or_insert(0) += 1;
    };
    let change = record::begin(conn)?;
    let others = all_keys(&change, r.core)?;
    reading.stopped = None;
    for (sealer, sealed) in &page.entries {
        if reading.begun.contains(&(*sealer, sealed.id)) {
            continue;
        }
        // What this ledger sent comes back once. There is nothing in it to see.
        let is_own = r.key.as_ref() == Some(sealer) && sealed.form == Form::Whole;
        if is_own && server::has_whole(&change, &sealed.id)? {
            continue;
        }
        let key = match (sealed.check(&r.id, sealer), keys.get(&sealed.epoch)) {
            (Ok(()), Some(key)) => {
                let same = others.iter().filter(|(n, _)| *n == sealed.epoch);
                let same = same.map(|(_, other)| *other).filter(|other| other != key);
                Ok(std::iter::once(*key).chain(same).collect::<Vec<_>>())
            }
            (Err(why), _) => Err(why.to_string()),
            (Ok(()), None) => {
                reading.stopped = Some(sealed.epoch);
                break;
            }
        };
        done.pulled += 1;
        reading.begun.insert((*sealer, sealed.id));
        let key = match key {
            Ok(key) => key,
            Err(why) => {
                unread(sealer, why);
                continue;
            }
        };
        let taken = server::accept_sealed(&change, r.core, sealed, &key)?;
        if done.went_back && matches!(taken.0, Taken::Known) {
            // It did not come now.
            done.pulled -= 1;
        }
        match taken {
            (Taken::Refused(why), _) => unread(sealer, why),
            (Taken::Known, _) => {}
            (Taken::New | Taken::Waits, Some(Kind::Note)) => done.notes += 1,
            (Taken::New | Taken::Waits, Some(Kind::Deletion)) => done.deletions += 1,
            (Taken::New, Some(Kind::Identity)) => {
                let renamed = record::identity::renamed(&change, r.core, &sealed.id)?;
                done.renamed.extend(renamed);
            }
            (Taken::New | Taken::Waits, _) => {}
        }
    }
    keep_mark(&change, r, mark)?;
    if reading.stopped.is_some() {
        return change.commit();
    }
    // Asked after the page: what lets a new member in can come in an envelope
    // that member sealed.
    let sealers: BTreeSet<&[u8; 32]> = page.entries.iter().map(|(sealer, _)| sealer).collect();
    for sealer in sealers {
        if !server::is_let_in(&change, r.core, sealer)? {
            unread(sealer, "sealed by a key this core does not know".into());
        }
    }
    change.execute(
        "UPDATE core_remotes SET pulled = MAX(pulled, ?2) WHERE core = ?1",
        params![r.core, page.last],
    )?;
    change.commit()?;
    *reading = Reading::after(page.last);
    Ok(())
}

/// The key this ledger writes in a core with. What has to come before anything else is
/// signed for that: the handing over from a key that was used somewhere else, say.
fn sits(conn: &Connection, install: &Install, core: i64) -> Result<Sealer> {
    let change = record::begin(conn)?;
    let sealer = record::writer(&change, install, core)?.sealer();
    change.commit()?;
    Ok(sealer)
}

/// Signs what waits in a core, except notes whose session may still come, and
/// gives the key this ledger writes there with.
fn ready(conn: &Connection, install: &Install, core: i64) -> Result<Sealer> {
    let mut left = usize::MAX;
    loop {
        let entered = record::enter(conn, install, Scope::Ready(core), crate::core_cmd::BATCH)?;
        if entered.left == 0 || entered.left >= left {
            break;
        }
        left = entered.left;
    }
    sits(conn, install, core)
}

/// Tells the server which key this machine seals with from now on.
fn register(conn: &Connection, r: &Remote, sealer: &Sealer) -> Result<()> {
    let body = wire::Register {
        core: r.id.0,
        key: sealer.key(),
        address: r.url.clone(),
        proof: sealer.prove(&r.url, &token_hash(&r.token)),
    };
    r.post::<Value>("/v2/writers", &body)?;
    conn.execute(
        "UPDATE core_remotes SET key = ?2, key_round = ?3 WHERE core = ?1",
        params![r.core, sealer.key(), r.round],
    )?;
    Ok(())
}

/// What entries are sent with: a key of this ledger that the server knows, and
/// the core's current key.
struct Sending<'a> {
    conn: &'a Connection,
    r: &'a Remote,
    sealer: Sealer,
    epoch: u32,
    epoch_key: [u8; 32],
    /// The last entry that is sent, when it is not all of them. The team is about to
    /// change because of it, and what comes later goes out under the next key.
    until: Option<i64>,
}

/// Sealed entries that fit in one request.
#[derive(Default)]
struct Batch {
    body: Vec<u8>,
    /// The number and id of each, and whether it is without words it could have.
    sealed: Vec<(i64, Id, bool)>,
    /// How many were looked at.
    seen: usize,
    /// The first that could not be read, which is left out.
    damaged: Option<i64>,
}

impl Sending<'_> {
    /// Seals the first of these entries, as many as one request holds.
    ///
    /// The floor is asked for after the entries were found. A removal that
    /// another process signs while this runs raises it, and nothing written after
    /// that may go out under the old key. The removal itself does, and what was
    /// written before it.
    fn seal(&self, entries: &[i64], done: &mut Synced) -> Result<Batch> {
        let mut batch = Batch::default();
        if entries.is_empty() {
            return Ok(batch);
        }
        if self.until.is_none() {
            raise_floor(self.conn, self.r.core, self.epoch)?;
            let is_newest = floor_of(self.conn, self.r.core)? == self.epoch;
            ensure!(is_newest, Overtaken(self.r.name.clone()));
        }
        for &n in entries {
            batch.seen += 1;
            let is_held_back = server::is_held_back(self.conn, n)?;
            let entry = match record::entry_of(self.conn, n) {
                Ok(entry) if is_held_back => Entry {
                    body: None,
                    ..entry
                },
                Ok(entry) => entry,
                // Words that are not the ones signed. One such note must not keep
                // the rest from the other members.
                Err(why) => {
                    done.unsent.insert(format!("{why:#}"));
                    batch.damaged.get_or_insert(n);
                    continue;
                }
            };
            let sealed = self.sealer.seal(&entry, self.epoch, &self.epoch_key)?;
            batch.sealed.push((n, sealed.id, entry.body.is_none()));
            batch.body.extend(sealed.to_bytes());
            if batch.body.len() > wire::ENTRIES_BYTES {
                break;
            }
        }
        Ok(batch)
    }

    /// Sends every entry the server is not known to have, and the words of those
    /// it has without.
    fn push(&self, done: &mut Synced) -> Result<()> {
        let (conn, core) = (self.conn, self.r.core);
        let mut after = self.r.pushed;
        let mut damaged = None;
        loop {
            let mut next = server::unsent(conn, core, after, PUSH_BATCH)?;
            next.retain(|n| self.until.is_none_or(|until| *n <= until));
            let batch = self.seal(&next, done)?;
            let Some(&last) = batch.seen.checked_sub(1).and_then(|at| next.get(at)) else {
                break;
            };
            damaged = damaged.or(batch.damaged);
            // One that could not be read is tried again every time.
            let position = damaged.map_or(last, |n| n - 1);
            self.send(&batch, position, done)?;
            after = last;
        }
        if self.until.is_some() {
            return Ok(());
        }
        let words = server::unsent_words(conn, core)?;
        let mut rest = &words[..];
        while !rest.is_empty() {
            let batch = self.seal(rest, done)?;
            self.send(&batch, 0, done)?;
            rest = &rest[batch.seen..];
        }
        Ok(())
    }

    fn send(&self, batch: &Batch, position: i64, done: &mut Synced) -> Result<()> {
        let (mut forgotten, mut mark) = (BTreeSet::new(), None);
        if !batch.sealed.is_empty() {
            let sealed = (&self.sealer, &batch.body[..]);
            let (reply, now): (wire::Pushed, _) =
                self.r.send(self.conn, "/v2/push", sealed, done)?;
            forgotten.extend(reply.forgotten);
            mark = now;
        }
        let change = record::begin(self.conn)?;
        keep_mark(&change, self.r, mark)?;
        for (n, id, is_wordless) in &batch.sealed {
            let has = if forgotten.contains(&id.to_string()) {
                server::DROPPED
            } else if *is_wordless {
                server::WORDLESS
            } else {
                server::WHOLE
            };
            server::on_server(&change, *n, has)?;
        }
        change.execute(
            "UPDATE core_remotes SET pushed = MAX(pushed, ?2) WHERE core = ?1",
            params![self.r.core, position],
        )?;
        change.commit()?;
        done.pushed += batch.sealed.len();
        Ok(())
    }
}

/// Has the server drop the words of every entry whose deletion counts here. What a legal
/// hold keeps there is asked for again at the next sync, and is no reason to stop.
fn forget(conn: &Connection, r: &Remote, done: &mut Synced) -> Result<()> {
    let all = server::to_forget(conn, r.core)?;
    done.held = 0;
    for some in all.chunks(wire::IDS_MAX) {
        let body = wire::Forget {
            core: r.id.0,
            ids: some.iter().map(|(_, id)| wire::EntryId(id.0)).collect(),
        };
        let body = serde_json::to_value(&body)?;
        let req = agent().post(&format!("{}/v2/forget", r.url));
        let (reply, mark) = match r.relying(conn, req, Sent::Json(&body), REPLY_MAX, done) {
            Err(e) if status(&e) == Some(423) => {
                done.held += some.len();
                continue;
            }
            reply => reply?,
        };
        let reply: wire::Dropped = serde_json::from_slice(&reply)
            .context("the server's reply is not one this crag reads")?;
        let change = record::begin(conn)?;
        keep_mark(&change, r, mark)?;
        for (n, _) in some {
            server::on_server(&change, *n, server::DROPPED)?;
        }
        change.commit()?;
        done.forgotten += reply.dropped;
    }
    Ok(())
}

// --- Sharing

/// What lets this machine put a core on a server.
pub enum Grant {
    /// The server's admin token.
    Admin(String),
    /// What the account this machine is linked to gives for one core.
    Account(String),
    /// Nothing, for a server on this machine that asks for nothing.
    Nothing,
}

/// Asks the account this machine is linked to (`crag login`) for a grant to put
/// core `name` on a server, and which server that is.
pub fn grant_from_account(name: &str) -> Result<(Grant, String)> {
    let linked = crate::account::linked().context(
        "sharing through crag.sh needs this machine linked to an account: run `crag login`, or \
         give --server and --admin-token for your own server",
    )?;
    let given: Value = post(
        linked.api.trim_end_matches('/'),
        "/v1/machine/core-grant",
        &format!("Bearer {}", linked.token),
        &json!({ "core": name }),
    )?;
    let text = |key: &str| given[key].as_str().map(String::from);
    let grant = text("grant").context("the account service gave no grant")?;
    let server = text("server").context("the account service named no server")?;
    Ok((Grant::Account(grant), server))
}

/// Whether a core of this name can be shared. A server can have cores of many
/// owners.
pub fn has_owner(name: &str) -> Result<()> {
    ensure!(
        name.contains('/'),
        "a shared core is named owner/name, for example acme/{name}: `crag core new` makes one, \
         and `crag core move` puts notes in it"
    );
    Ok(())
}

/// Shares a core through the server at `url`: puts it there, makes its team and with
/// that its first key, and sends everything it holds.
pub fn share(
    conn: &Connection,
    install: &Install,
    core: i64,
    url: &str,
    grant: &Grant,
) -> Result<Synced> {
    let name = cores::name_of(conn, core)?;
    has_owner(&name)?;
    let made = record::maker(conn, install, core)?;
    record::may_write(conn, install, core)?;
    let url = typed(url)?;
    let r = match Remote::of(conn, core)? {
        Some(r) if r.is_ready() => bail!(
            "{name} is shared already, through {}: `crag core sync {name}` sends what is new",
            r.url
        ),
        // It was cut short, or its reply was lost.
        Some(r) if r.is_owner && r.url == url => r,
        _ => {
            let r = Remote {
                core,
                id: crag_record::id_of(&made.header),
                name: name.clone(),
                url,
                token: new_token()?,
                label: record::team::called(&made.label),
                member: random()?,
                is_owner: true,
                pushed: 0,
                round: 0,
                key_round: 0,
                key: None,
                synced_at: None,
            };
            let change = record::begin(conn)?;
            r.keep(&change)?;
            change.commit()?;
            r
        }
    };
    let hash = token_hash(&r.token);
    let body = wire::Share {
        proof: made.sealer.prove_share(&name, &r.url, &hash),
        name,
        address: r.url.clone(),
        header: made.header,
        label: r.label.clone(),
        token_hash: hash,
    };
    let authorization = match grant {
        Grant::Admin(token) => format!("Bearer {token}"),
        Grant::Account(grant) => format!("Grant {grant}"),
        Grant::Nothing => String::new(),
    };
    if let Err(e) = post::<Value>(&r.url, "/v2/cores", &authorization, &body) {
        if is_final(&e) {
            let change = record::begin(conn)?;
            unshare(&change, core)?;
            change.commit()?;
        }
        return Err(e);
    }
    // Nothing of it has been sent yet. From here on others may have it.
    conn.execute("UPDATE cores SET shared = 1 WHERE n = ?1", [core])?;
    let mut done = Synced::default();
    run(conn, install, &r, &mut done)?;
    Ok(done)
}

/// Forgets where a core was shared, and the keys, the members and the team it had there.
fn unshare(conn: &Connection, core: i64) -> Result<()> {
    team::forget(conn, core);
    for table in [
        "core_remotes",
        "core_keys",
        "core_other_keys",
        "core_members",
        "core_teams",
    ] {
        conn.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
    }
    server::no_server(conn, core)
}

/// Deletes a core on its server. The notes stay on this machine, in the core.
pub fn delete_remote(conn: &Connection, core: i64) -> Result<()> {
    let r = owned(conn, core)?;
    match r.post::<Value>("/v2/cores/delete", &wire::Delete { core: r.id.0 }) {
        // It is gone from there already.
        Err(e) if status(&e) == Some(401) => {}
        done => {
            done?;
        }
    }
    let change = record::begin(conn)?;
    unshare(&change, core)?;
    change.commit()
}

/// A core's audit log on its server, the oldest line first.
pub fn log(conn: &Connection, core: i64) -> Result<Vec<wire::Event>> {
    let r = owned(conn, core)?;
    let mut all: Vec<wire::Event> = Vec::new();
    loop {
        let after = all.last().map_or(0, |event| event.id);
        let page: wire::Events = r.get_json("/v2/events", &[("after", &after.to_string())])?;
        if page.events.iter().all(|event| event.id <= after) {
            return Ok(all);
        }
        all.extend(page.events.into_iter().map(|event| wire::Event {
            at: printable(&event.at),
            actor: printable(&event.actor),
            action: printable(&event.action),
            detail: event.detail.as_deref().map(printable),
            ..event
        }));
    }
}

// --- Inviting and joining

/// What gets a member into a core. None of the core's keys is in it: they are on
/// the server, wrapped with the member's secret, and only a member's own token
/// gets them.
#[derive(Serialize, Deserialize)]
struct Pass {
    url: String,
    core: String,
    #[serde(with = "as_hex")]
    id: [u8; 32],
    token: String,
    label: String,
    #[serde(with = "as_hex")]
    member: [u8; 32],
    /// The core's key number when this was made.
    epoch: u32,
}

/// What an invite carries. Its token is exchanged for the member's own at the
/// first join.
#[derive(Serialize, Deserialize)]
struct Invite {
    #[serde(flatten)]
    pass: Pass,
    /// Of the key that was let in for whoever joins.
    #[serde(with = "as_hex")]
    seed: [u8; 32],
    /// The public list of the server, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    list: Option<About>,
}

const INVITE_PREFIX: &str = "crag-core-invite:";
const KEY_PREFIX: &str = "crag-check-key:";

fn to_line(prefix: &str, carried: &impl Serialize) -> Result<String> {
    let text = serde_json::to_vec(carried)?;
    Ok(format!("{prefix}{}", base64url(&text)))
}

/// What a line carries. What is wrong with it is not said: it is made of secrets.
fn from_line<T: DeserializeOwned>(prefix: &str, line: &str, what: &str) -> Result<T> {
    let text = line.trim().strip_prefix(prefix);
    let text = text.with_context(|| format!("that is not a {what}"))?;
    let carried = unbase64url(text).ok();
    let carried = carried.and_then(|text| serde_json::from_slice(&text).ok());
    carried.with_context(|| format!("the {what} is damaged: copy the whole line"))
}

impl Pass {
    fn new(r: &Remote, label: &str, keys: &Keys) -> Result<Pass> {
        Ok(Pass {
            url: r.url.clone(),
            core: r.name.clone(),
            id: r.id.0,
            token: new_token()?,
            label: label.into(),
            member: random()?,
            epoch: keys.keys().last().copied().unwrap_or(0),
        })
    }

    /// The same, once everything in it is what it has to be.
    fn checked(self) -> Result<Pass> {
        Ok(Pass {
            core: cores::normalise(&self.core)?,
            label: cores::label(&self.label)?,
            url: typed(&self.url)?,
            ..self
        })
    }
}

impl Invite {
    fn read(line: &str) -> Result<Invite> {
        let invite: Invite = from_line(INVITE_PREFIX, line, "crag core invite")?;
        let pass = invite.pass.checked()?;
        Ok(Invite { pass, ..invite })
    }
}

/// An invite to pass on.
pub struct Invited {
    pub line: String,
    pub expires_at: String,
}

/// Opens core `core` to one more member, called `label`, and gives the line that
/// lets one machine in. It is kept until it can be given out: when a reply is
/// lost on the way, the same call gives the same line.
pub fn invite(conn: &Connection, install: &Install, core: i64, label: &str) -> Result<Invited> {
    let r = owned(conn, core)?;
    let label = cores::label(label)?;
    record::may_write(conn, install, core)?;
    let keys = keys_of(conn, core)?;
    let new = match begun(conn, core, &label)?.map(|line| Invite::read(&line)) {
        Some(Ok(new)) => new,
        _ => Invite {
            pass: Pass::new(&r, &label, &keys)?,
            seed: random()?,
            list: public_log::about(conn, &r)?,
        },
    };
    let line = to_line(INVITE_PREFIX, &new)?;
    let opened = match open_to(conn, &r, &keys, &new.pass, &line, false) {
        // It was put back to an earlier day and has not heard of the last keys.
        Err(e) if status(&e) == Some(400) => {
            sync(conn, install, core)?;
            return invite(conn, install, core, &label);
        }
        opened => opened?,
    };
    let expires_at = opened.expires_at.context("the server opened no invite")?;
    let key = SigningKey::from_seed(&new.seed)?;
    let change = record::begin(conn)?;
    record::let_in(
        &change,
        install,
        core,
        key.verifying_key().as_bytes(),
        &label,
    )?;
    change.commit()?;
    sync(conn, install, core).with_context(|| {
        format!("{label} is invited, and the others do not know yet: run this again for the line")
    })?;
    given_out(conn, core, &label)?;
    Ok(Invited { line, expires_at })
}

/// Makes a key that reads core `core` and can do nothing else, called `label`, and
/// gives its line. Nobody is let in to write by it, so nothing is signed. Like an
/// invite it is kept until it can be given out.
pub fn read_key(conn: &Connection, core: i64, label: &str) -> Result<String> {
    let r = owned(conn, core)?;
    let label = cores::label(label)?;
    let keys = keys_of(conn, core)?;
    let pass = match begun(conn, core, &label)?.map(|line| ReadKey::read(&line)) {
        Some(Ok(ReadKey(pass))) => pass,
        _ => Pass::new(&r, &label, &keys)?,
    };
    let line = to_line(KEY_PREFIX, &pass)?;
    open_to(conn, &r, &keys, &pass, &line, true)?;
    given_out(conn, core, &label)?;
    Ok(line)
}

/// The line that was made for a label and not given out yet.
fn begun(conn: &Connection, core: i64, label: &str) -> Result<Option<String>> {
    let sql = "SELECT invite FROM core_members WHERE core = ?1 AND label = ?2";
    let begun: Option<Option<String>> = conn
        .query_row(sql, params![core, label], |r| r.get(0))
        .optional()?;
    Ok(begun.flatten())
}

/// Has the server open a core to whoever has this pass, with every key the core
/// has had. `line` is stored first, and given out once this is done.
fn open_to(
    conn: &Connection,
    r: &Remote,
    keys: &Keys,
    pass: &Pass,
    line: &str,
    only_reads: bool,
) -> Result<wire::Invited> {
    let (core, label) = (r.core, &pass.label);
    conn.execute(
        "INSERT INTO core_members (core, label, secret, invite) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (core, label) DO UPDATE SET invite = excluded.invite",
        params![core, label, hex(&pass.member), line],
    )?;
    let mut others = all_keys(conn, core)?;
    others.retain(|(epoch, key)| keys.get(epoch) != Some(key));
    let wrapped = |(epoch, key): (&u32, &[u8; 32])| {
        Ok(Wrapped {
            epoch: *epoch,
            key: wrap_epoch(&pass.member, &r.id, label, *epoch, key)?,
        })
    };
    let body = wire::Invite {
        core: r.id.0,
        label: label.clone(),
        reads: only_reads,
        token_hash: token_hash(&pass.token),
        envelopes: keys.iter().map(wrapped).collect::<Result<_>>()?,
        others: seal_others(r, keys, &others)?,
    };
    let opened = r.post::<wire::Invited>("/v2/members", &body);
    if opened.as_ref().is_err_and(is_final) {
        // The label may be somebody's who is in the core, with the secret that
        // member's next key is wrapped with.
        conn.execute(
            "DELETE FROM core_members WHERE core = ?1 AND label = ?2 AND secret = ?3",
            params![core, label, hex(&pass.member)],
        )?;
        given_out(conn, core, label)?;
    }
    let opened = opened?;
    conn.execute(
        "UPDATE core_members SET secret = ?3 WHERE core = ?1 AND label = ?2",
        params![core, label, hex(&pass.member)],
    )?;
    Ok(opened)
}

fn given_out(conn: &Connection, core: i64, label: &str) -> Result<()> {
    conn.execute(
        "UPDATE core_members SET invite = NULL WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    Ok(())
}

/// What came of joining a core.
pub struct Joined {
    pub name: String,
    pub label: String,
    pub synced: Synced,
    /// The notes that waited for this core and are in it now, and those that
    /// could not be put in it.
    pub wanted: record::Wanted,
    /// Notes that wait for a core of this name, and nothing says it is this one.
    pub unsure: Vec<i64>,
    /// The core got another key since the invite was made, and it is not here yet: an
    /// owner's computer passes it on when it syncs next. Until then nothing new comes or
    /// goes. The machine is in all the same.
    pub waits: bool,
}

/// Joins the core an invite names, with the seat its owner opened. No owner has
/// to be there: the keys were wrapped for whoever joins. From the next sync of an owner
/// on they come from the team. Run again with the same line it goes on where it was cut
/// short.
pub fn join(conn: &Connection, install: &Install, line: &str) -> Result<Joined> {
    let invite = Invite::read(line)?;
    let pass = &invite.pass;
    let r = begin_join(conn, install, &invite)?;
    let mut synced = Synced::default();
    let mut wanted = record::Wanted::default();
    if !r.is_ready() {
        let key = exchange(conn, install, &r, pass)?;
        if let Some(why) = take_core(conn, &r, pass, "invite", &mut synced)? {
            leave(conn, &r)?;
            bail!(why);
        }
        let change = record::begin(conn)?;
        record::take_seat(
            &change,
            install,
            r.core,
            SigningKey::from_seed(&invite.seed)?,
        )?;
        cores::confirm(&change, r.core)?;
        raise_floor(&change, r.core, pass.epoch)?;
        change.execute("UPDATE cores SET shared = 1 WHERE n = ?1", [r.core])?;
        wanted = record::put_wanted(&change, install, r.core)?;
        change.execute(
            "UPDATE core_remotes SET key = ?2 WHERE core = ?1",
            params![r.core, key],
        )?;
        change.commit()?;
    }
    let r = shared(conn, r.core)?;
    let waits = match sync_into(conn, install, r.core, &mut synced) {
        Err(why) if why.is::<NoKey>() => true,
        done => {
            done?;
            false
        }
    };
    Ok(Joined {
        waits,
        unsure: cores::wanted_by_name(conn, &pass.core)?,
        name: r.name,
        label: r.label,
        synced,
        wanted,
    })
}

/// Takes in everything the server has of the core a pass is for. Gives why that
/// cannot be the whole core, when it cannot.
fn take_core(
    conn: &Connection,
    r: &Remote,
    pass: &Pass,
    what: &str,
    done: &mut Synced,
) -> Result<Option<String>> {
    let (keys, _) = take_keys(conn, r, done)?;
    if keys.keys().last() < Some(&pass.epoch) {
        return Ok(Some(format!(
            "the server has no key as new as this {what}: {} had key {} when it was made. Ask \
             its owner",
            pass.core, pass.epoch
        )));
    }
    pull(conn, r, &mut Reading::of(conn, r)?, &keys, done)?;
    if !server::has_first(conn, r.core)? {
        return Ok(Some(format!(
            "the server does not have the first entry of core {}: what it has is not the core \
             this {what} is for",
            r.id
        )));
    }
    Ok(None)
}

/// Stores what is needed to join, with a token of this machine's own, unless a
/// run with the same line did already.
fn begin_join(conn: &Connection, install: &Install, invite: &Invite) -> Result<Remote> {
    let pass = &invite.pass;
    let id = Id(pass.id);
    if let Some(core) = cores::with_id(conn, &id)? {
        if let Some(r) = Remote::of(conn, core)? {
            let key = SigningKey::from_seed(&invite.seed)?;
            let key = key.verifying_key();
            // An owner that came by an invite has made itself another secret since.
            let is_same = r.member == pass.member
                || record::team::came_by(conn, install, core, key.as_bytes())?;
            if is_same && r.label == pass.label && r.url == pass.url {
                return Ok(r);
            }
            let is_in = match r.is_owner {
                true => format!("this computer owns {} already: it needs no invite", r.name),
                false => format!("this machine is in {} already, as {}", r.name, r.label),
            };
            // A machine that was removed is not told so by the core: its token
            // ends before the removal goes out. So the server is asked.
            if r.is_ready() {
                match r.get_json::<wire::Keys>("/v2/keys", &[]) {
                    Ok(_) => bail!(is_in),
                    Err(e) if status(&e) == Some(401) => {}
                    Err(e) => return Err(e),
                }
            }
            ensure!(r.is_ready() || !r.is_owner, is_in);
        }
    }
    let change = record::begin(conn)?;
    let core = match cores::with_id(&change, &id)? {
        Some(core) => core,
        None => cores::arrive(&change, &id, &pass.core)?,
    };
    let r = Remote {
        core,
        id,
        name: cores::name_of(&change, core)?,
        url: pass.url.clone(),
        token: new_token()?,
        label: pass.label.clone(),
        member: pass.member,
        is_owner: false,
        pushed: 0,
        round: 0,
        key_round: 0,
        key: None,
        synced_at: None,
    };
    r.keep(&change)?;
    public_log::pin(&change, &r.url, invite.list.as_ref())?;
    change.commit()?;
    Ok(r)
}

/// Exchanges the token of an invite for this machine's own, and gives the key
/// that was registered with it.
fn exchange(conn: &Connection, install: &Install, r: &Remote, invite: &Pass) -> Result<[u8; 32]> {
    let sealer = record::newcomer(conn, install, r.core)?;
    let hash = token_hash(&r.token);
    let body = wire::Join {
        core: r.id.0,
        token_hash: hash,
        key: sealer.key(),
        address: r.url.clone(),
        proof: sealer.prove(&r.url, &hash),
        account: identity::account(r, &sealer)?,
    };
    let bearer = format!("Bearer {}", invite.token);
    if let Err(e) = post::<Value>(&r.url, "/v2/join", &bearer, &body) {
        if is_final(&e) {
            leave(conn, r)?;
        }
        return Err(match status(&e) {
            Some(401) => e.context("the owner took this invite back, or the core is gone"),
            _ => e,
        });
    }
    Ok(sealer.key())
}

/// Forgets a core this machine did not get into. One that is here without
/// anything in it goes as well.
fn leave(conn: &Connection, r: &Remote) -> Result<()> {
    let change = record::begin(conn)?;
    unshare(&change, r.core)?;
    change.execute(
        "DELETE FROM cores WHERE n = ?1
            AND NOT EXISTS (SELECT 1 FROM record_entries WHERE core = ?1)
            AND NOT EXISTS (SELECT 1 FROM note_origin WHERE core = ?1)",
        [r.core],
    )?;
    change.commit()
}

// --- Reading a core where nobody writes

/// A key that reads one core and can do nothing else.
pub struct ReadKey(Pass);

/// A core as its server has it, in a ledger that is only in memory.
pub struct ReadCore {
    pub conn: Connection,
    pub core: i64,
    pub synced: Synced,
}

/// How long a server that does not answer is waited for before it is asked again.
/// One key can be in use by several runs at once, and the server answers them one
/// after another.
pub const ASK_AGAIN: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];

impl ReadKey {
    pub fn read(line: &str) -> Result<ReadKey> {
        let pass: Pass = from_line(KEY_PREFIX, line, "key of a crag check")?;
        Ok(ReadKey(pass.checked()?))
    }

    pub fn id(&self) -> Id {
        Id(self.0.id)
    }

    pub fn core(&self) -> &str {
        &self.0.core
    }

    /// Reads all of the core, and checks every signature in it. Nothing is written
    /// down and nothing is sent. The reason it gives when it cannot is one a person
    /// can act on.
    pub fn open(&self, ask_again: &[Duration]) -> Result<ReadCore> {
        let mut waits = ask_again.iter();
        loop {
            let why = match self.take() {
                Ok(Ok(read)) => return Ok(read),
                Ok(Err(why)) => bail!(why),
                Err(why) => why,
            };
            let core = self.core();
            if status(&why) == Some(401) {
                bail!(
                    "The key of this check does not open {core} any more. Its owner can make \
                     another one with crag check key {core}"
                );
            }
            match waits.next() {
                Some(wait) if !is_final(&why) => std::thread::sleep(*wait),
                _ => {
                    let did_not = match why.downcast_ref() {
                        Some(NoAnswer { .. }) => "did not answer",
                        None => "did not give it out",
                    };
                    let url = &self.0.url;
                    return Err(why.context(format!("The server of {core}, {url}, {did_not}")));
                }
            }
        }
    }

    /// [`ReadKey::open`], once. The inner reason is one that asking again does not
    /// change.
    fn take(&self) -> Result<std::result::Result<ReadCore, String>> {
        let pass = &self.0;
        let conn = Connection::open_in_memory()?;
        crag_core::store::schema::ensure(&conn)?;
        let core = cores::arrive(&conn, &self.id(), &pass.core)?;
        let r = Remote {
            core,
            id: self.id(),
            name: pass.core.clone(),
            url: pass.url.clone(),
            token: pass.token.clone(),
            label: pass.label.clone(),
            member: pass.member,
            is_owner: false,
            pushed: 0,
            round: 0,
            key_round: 0,
            key: None,
            synced_at: None,
        };
        r.keep(&conn)?;
        let mut synced = Synced::default();
        if let Some(why) = take_core(&conn, &r, pass, "key", &mut synced)? {
            return Ok(Err(why));
        }
        synced.waiting = server::waiting(&conn, core)?;
        Ok(Ok(ReadCore { conn, core, synced }))
    }
}

// --- Removing a member, and what one had dropped

/// Removes everyone called `label` from a core. What they signed counts as far as
/// it is here now, or up to `last` and no further. The core gets a new key that
/// only those who stay receive, and the server ends the tokens of the others in
/// the same step.
pub fn remove_member(
    conn: &Connection,
    install: &Install,
    core: i64,
    label: &str,
    last: &[Id],
) -> Result<Removed> {
    let r = owned(conn, core)?;
    // Everything sealed with the old key goes first.
    sync(conn, install, core)?;
    let could_write = end_seat(conn, install, &r, label, last)?;
    let done = sync(conn, install, core).with_context(|| {
        format!(
            "{label} is removed here, and the server does not know yet: it keeps {label}'s token \
             until the next sync that reaches it"
        )
    })?;
    Ok(Removed {
        could_write,
        others: done.team.without,
    })
}

/// What came of removing a member.
pub struct Removed {
    /// `false` for a key that only read the core.
    pub could_write: bool,
    /// Whoever stays and cannot be given the new key, because they are not on the team
    /// yet and this ledger has no secret of theirs: it was restored from before they came.
    pub others: Vec<String>,
}

/// The part of a removal that is done here, all of it or nothing. It leaves the
/// core above the team's key, and an owner's next sync does the rest. Says
/// whether anybody was there who could write.
fn end_seat(
    conn: &Connection,
    install: &Install,
    r: &Remote,
    label: &str,
    last: &[Id],
) -> Result<bool> {
    let core = r.core;
    let change = record::begin(conn)?;
    let newest = keys_of(&change, core)?.keys().last().copied().unwrap_or(0);
    let next = newest.max(floor_of(&change, core)?).checked_add(1);
    let next = next.context("the core has had every key it can have")?;
    let seats = record::remove(&change, install, core, label, next, last)?;
    let known = change.execute(
        "DELETE FROM core_members WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    ensure!(
        seats + known > 0,
        "nobody who may write to {} is called {label}: `crag core writers {0}` shows them",
        r.name
    );
    raise_floor(&change, core, next)?;
    change.commit()?;
    Ok(seats > 0)
}

/// Sends the words of entries again that the server dropped on a member's word,
/// although no deletion here speaks of them. Returns how many those were.
pub fn restore(conn: &Connection, install: &Install, core: i64) -> Result<usize> {
    let r = owned(conn, core)?;
    let sending = run(conn, install, &r, &mut Synced::default())?;
    let mut done = Synced::default();
    let mut after: Option<String> = None;
    let mut restored = 0;
    loop {
        let given: Vec<(&str, &str)> = after.iter().map(|id| ("after", id.as_str())).collect();
        let page: wire::Forgotten = r.get_json("/v2/forgotten", &given)?;
        let ids = page.ids.iter().map(|id| Ok(id.parse()?));
        let ids = ids.collect::<Result<Vec<Id>>>()?;
        let last = page.ids.into_iter().next_back();
        if last.is_none() || last <= after {
            break;
        }
        after = last;
        let entries = server::with_words(conn, core, &ids)?;
        let mut rest = &entries[..];
        while !rest.is_empty() {
            let batch = sending.seal(rest, &mut done)?;
            rest = &rest[batch.seen..];
            if batch.sealed.is_empty() {
                continue;
            }
            let sealed = (&sending.sealer, &batch.body[..]);
            let (_, mark): (Value, _) = r.send(conn, "/v2/restore", sealed, &mut done)?;
            let change = record::begin(conn)?;
            keep_mark(&change, &r, mark)?;
            for (n, ..) in &batch.sealed {
                server::on_server(&change, *n, server::WHOLE)?;
            }
            change.commit()?;
            restored += batch.sealed.len();
        }
    }
    match done.unsent.pop_first() {
        Some(why) => bail!(why),
        None => Ok(restored),
    }
}

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod whole;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::{for_test, ADMIN};
    use crag_core::record::{NewNote, State};
    use crag_core::store::schema;
    use crag_record::seal::Envelope;
    use std::io::Write as _;
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    /// A server with its data in a file, and the machines that sync through it.
    pub(super) struct Bed {
        pub(super) dir: PathBuf,
        pub(super) url: String,
    }

    impl Bed {
        pub(super) fn new(name: &str) -> Bed {
            let dir = std::env::temp_dir().join(format!("crag-sync-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let url = for_test(&dir.join("cores.db"));
            Bed { dir, url }
        }

        pub(super) fn db(&self) -> Connection {
            let db = Connection::open(self.dir.join("cores.db")).unwrap();
            db.busy_timeout(Duration::from_secs(10)).unwrap();
            db
        }

        /// A machine with a ledger and a key of its own, whose clone of the
        /// repository is in a folder of this name.
        pub(super) fn machine(&self, name: &str, clone: &str) -> Machine {
            let folder = self.dir.join(name).join(clone);
            std::fs::create_dir_all(folder.join(".git")).unwrap();
            std::fs::write(folder.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            Machine::open(&self.dir.join(format!("{name}.db")), name, folder)
        }

        /// A machine that made acme/backend and shares it, whose repository
        /// names it.
        pub(super) fn owner(&self) -> Machine {
            let laptop = self.machine("laptop", "backend");
            laptop.make();
            laptop.share(&self.url).unwrap();
            laptop
        }

        /// One more, which came by an invite.
        pub(super) fn member(&self, owner: &Machine, name: &str) -> Machine {
            let m = self.machine(name, &format!("clone-of-{name}"));
            m.clone_of(owner);
            m.join(&owner.invite(name).unwrap().line).unwrap();
            m
        }
    }

    impl Drop for Bed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The program that asks a server and the one that looks at its name have to read the
    /// same one.
    #[test]
    fn an_address_says_plainly_whose_it_is() {
        for (given, is) in [
            ("https://cores.example.com/", "https://cores.example.com"),
            (" HTTPS://Cores.Example.com ", "https://cores.example.com"),
            ("http://127.0.0.1:8790", "http://127.0.0.1:8790"),
            ("https://a.example/Crag/x/", "https://a.example/Crag/x"),
        ] {
            assert_eq!(typed(given).unwrap(), is);
        }
        for given in [
            r"https://evil.example\@cores.crag.sh",
            "https://cores.crag.sh@evil.example",
            "https://cores.crag.sh:x@evil.example",
            "https://evil.example/?https://cores.crag.sh",
            "https://evil.example#cores.crag.sh",
            "https://cores.crag.sh/../x",
            "https://cores crag.sh",
            "https:/cores.crag.sh",
            "ftp://cores.crag.sh",
            "cores.crag.sh",
            "",
        ] {
            assert!(typed(given).is_err(), "{given}");
        }
        // Nor in a line that somebody sent.
        let pass = |url: &str| Pass {
            url: url.into(),
            core: "acme/backend".into(),
            id: [1; 32],
            token: "t".into(),
            label: "laptop".into(),
            member: [2; 32],
            epoch: 0,
        };
        assert!(pass("https://cores.crag.sh").checked().is_ok());
        assert!(pass(r"https://evil.example\@cores.crag.sh")
            .checked()
            .is_err());
    }

    /// Emily's note says that it replaces an older one, and one comes after it.
    #[test]
    fn a_note_that_replaces_another_arrives_and_so_does_what_comes_after_it() {
        let bed = Bed::new("replaces");
        let emily = bed.owner();
        let josh = bed.member(&emily, "josh");
        let old = emily.save("port", "the port is 4001");
        emily.synced();
        josh.synced();
        let new = emily.save("address", "the port is 4002");
        let refs = [crag_core::refs::Ref {
            relation: crag_core::refs::Relation::Supersedes,
            id: old,
        }];
        record::declare(&emily.conn, &emily.install, new, &refs).unwrap();
        emily.save("tea", "the kettle is blue");
        emily.synced();
        josh.synced();
        let status = |story: &str| -> String {
            let sql = "SELECT status FROM insights WHERE content = ?1";
            josh.conn.query_row(sql, [story], |r| r.get(0)).unwrap()
        };
        assert_eq!(status("the port is 4001"), "superseded");
        assert_eq!(status("the port is 4002"), "active");
        assert_eq!(status("the kettle is blue"), "active");
    }

    pub(super) struct Machine {
        pub(super) conn: Connection,
        pub(super) install: Install,
        pub(super) folder: PathBuf,
    }

    const NAME: &str = "acme/backend";

    impl Machine {
        pub(super) fn open(ledger: &Path, name: &str, folder: PathBuf) -> Machine {
            let conn = Connection::open(ledger).unwrap();
            conn.busy_timeout(Duration::from_secs(10)).unwrap();
            schema::ensure(&conn).unwrap();
            crate::calls::bed::pack(&conn);
            Machine {
                conn,
                install: Install {
                    key_file: Some(record::file_of(ledger)),
                    given: None,
                    person: None,
                    machine: Some(name.into()),
                },
                folder,
            }
        }

        pub(super) fn make(&self) {
            let (_, id) = cores::make(&self.conn, &self.install, NAME).unwrap();
            cores::use_in(&self.folder, NAME, &id, Some("backend")).unwrap();
        }

        pub(super) fn core(&self) -> i64 {
            cores::find(&self.conn, NAME).unwrap().unwrap()
        }

        pub(super) fn share(&self, url: &str) -> Result<Synced> {
            let grant = Grant::Admin(ADMIN.into());
            share(&self.conn, &self.install, self.core(), url, &grant)
        }

        pub(super) fn invite(&self, label: &str) -> Result<Invited> {
            invite(&self.conn, &self.install, self.core(), label)
        }

        pub(super) fn join(&self, line: &str) -> Result<Joined> {
            join(&self.conn, &self.install, line)
        }

        pub(super) fn sync(&self) -> Result<Synced> {
            sync(&self.conn, &self.install, self.core())
        }

        pub(super) fn synced(&self) -> Synced {
            let done = self.sync().unwrap();
            assert!(done.unread.is_empty(), "{:?}", done.unread);
            assert!(done.unsent.is_empty(), "{:?}", done.unsent);
            assert_eq!(done.waiting, 0);
            done
        }

        pub(super) fn remove(&self, label: &str) -> Result<Vec<String>> {
            let done = remove_member(&self.conn, &self.install, self.core(), label, &[]);
            done.map(|removed| removed.others)
        }

        /// The repository's `.crag/core`, as a clone has it.
        pub(super) fn clone_of(&self, other: &Machine) {
            let file = self.folder.join(cores::CORE_FILE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::copy(other.folder.join(cores::CORE_FILE), file).unwrap();
        }

        /// Saves a note the way it is done for an agent in this clone.
        pub(super) fn save(&self, subject: &str, story: &str) -> i64 {
            let folder = Some(self.folder.as_path());
            let standing = self.folder.file_name().unwrap().to_str().map(String::from);
            let project = cores::project_for(&self.conn, folder, standing).unwrap();
            let named = cores::for_folder(&self.folder);
            let new = NewNote {
                story,
                subject: Some(subject),
                project: project.as_deref(),
                note_type: "decision",
                harness: Some("codex"),
                session: Some("s1"),
                named: named.as_ref(),
                ..NewNote::default()
            };
            let saved = record::save(&self.conn, &self.install, &new).unwrap();
            assert_eq!(saved.unsigned, None);
            saved.id
        }

        pub(super) fn delete(&self, note: i64) {
            let deleted = record::delete(&self.conn, &self.install, note).unwrap();
            assert_eq!(deleted.owed, None);
        }

        /// How many notes of the ledger have this in their words.
        pub(super) fn words(&self, like: &str) -> i64 {
            let sql = "SELECT COUNT(*) FROM insights WHERE content LIKE '%' || ?1 || '%'";
            self.one(sql, like)
        }

        /// What the notes that answer a subject say, in the core and under the
        /// name everybody has for the repository.
        pub(super) fn answers(&self, subject: &str) -> Vec<String> {
            let heads =
                crag_core::subject::heads(&self.conn, self.core(), Some("backend"), subject);
            let story = |id: i64| self.one("SELECT content FROM insights WHERE id = ?1", id);
            let mut stories: Vec<String> = heads.unwrap().into_iter().map(story).collect();
            stories.sort();
            stories
        }

        pub(super) fn export(&self) -> String {
            let mut out = Vec::new();
            record::export(&self.conn, self.core(), &mut out).unwrap();
            String::from_utf8(out).unwrap()
        }

        pub(super) fn one<T: rusqlite::types::FromSql>(
            &self,
            sql: &str,
            with: impl rusqlite::ToSql,
        ) -> T {
            self.conn.query_row(sql, [with], |r| r.get(0)).unwrap()
        }

        /// Sends what no sync would.
        pub(super) fn push(&self, sealer: &Sealer, body: &[u8]) {
            let done = &mut Synced::default();
            let sent = self
                .remote()
                .send(&self.conn, "/v2/push", (sealer, body), done);
            let _: (wire::Pushed, _) = sent.unwrap();
        }

        pub(super) fn remote(&self) -> Remote {
            Remote::of(&self.conn, self.core()).unwrap().unwrap()
        }

        pub(super) fn floor(&self) -> u32 {
            floor_of(&self.conn, self.core()).unwrap()
        }

        pub(super) fn keys(&self) -> Keys {
            keys_of(&self.conn, self.core()).unwrap()
        }

        /// The number of the newest key it has.
        pub(super) fn newest(&self) -> u32 {
            *self.keys().last_key_value().unwrap().0
        }

        /// Whether it can open an entry with any key it has.
        pub(super) fn opens(&self, sealed: &Envelope) -> bool {
            let id = self.remote().id;
            let keys = self.keys();
            let mut keys = keys.values();
            keys.any(|key| crag_record::seal::open(&id, sealed, key).is_ok())
        }

        pub(super) fn assert_verifies(&self) {
            for core in [1, self.core()] {
                let found = record::verify(&self.conn, core).unwrap();
                assert_eq!(found.damage, [] as [String; 0]);
            }
        }
    }

    /// Both have the core with the same entries and the same words.
    pub(super) fn same(one: &Machine, other: &Machine) {
        assert!(one.export() == other.export(), "they differ");
    }

    /// A backup of a ledger and its key.
    pub(super) fn copy_to(m: &Machine, there: &Path) {
        let sql = "VACUUM INTO ?1";
        m.conn.execute(sql, [there.to_string_lossy()]).unwrap();
        let key = m.install.key_file.as_ref().unwrap();
        std::fs::copy(key, record::file_of(there)).unwrap();
    }

    #[track_caller]
    pub(super) fn why<T>(done: Result<T>) -> String {
        format!("{:#}", done.err().expect("it worked"))
    }

    /// Every byte the server has written.
    fn everything(bed: &Bed) -> Vec<u8> {
        let mut all = Vec::new();
        for more in ["", "-wal"] {
            let file = bed.dir.join(format!("cores.db{more}"));
            all.extend(std::fs::read(file).unwrap_or_default());
        }
        all
    }

    fn holds(all: &[u8], word: &str) -> bool {
        all.windows(word.len()).any(|at| at == word.as_bytes())
    }

    // --- The whole way

    #[test]
    fn two_machines_share_a_core_through_a_server_that_cannot_read_it() {
        let bed = Bed::new("whole");
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        laptop.save("deploy.key", "it is in the vault");
        let core = laptop.core();
        let nobody = Grant::Admin("another token".into());
        let refused = share(&laptop.conn, &laptop.install, core, &bed.url, &nobody);
        assert!(why(refused).contains("the server refused (401)"));
        let shared = "SELECT shared FROM cores WHERE n = ?1";
        assert!(!laptop.one::<bool>(shared, core), "it is as it was");
        assert!(Remote::of(&laptop.conn, core).unwrap().is_none());
        let sent = laptop.share(&format!("{}/", bed.url)).unwrap();
        assert_eq!((sent.pushed, sent.pulled), (3, 0));
        assert!(laptop.one::<bool>(shared, core));
        assert!(why(laptop.share(&bed.url)).contains("is shared already, through http://127"));

        // The other machine has the repository under another name, and saved a
        // note on the same subject before it could join.
        let desktop = bed.machine("desktop", "work-on-backend");
        desktop.clone_of(&laptop);
        let own = desktop.save("deploy.key", "it is in 1Password");
        assert_eq!(
            cores::of(&desktop.conn, own).unwrap().as_deref(),
            Some("personal")
        );
        let invited = laptop.invite("desktop").unwrap();
        assert!(why(laptop.invite("desktop")).contains("desktop is a member of acme/backend"));
        let joined = desktop.join(&invited.line).unwrap();
        assert_eq!(
            (joined.name.as_str(), joined.label.as_str()),
            (NAME, "desktop")
        );
        assert_eq!((joined.wanted.moved, joined.synced.notes), (vec![own], 1));
        assert_eq!(
            cores::of(&desktop.conn, own).unwrap().as_deref(),
            Some(NAME)
        );

        // Neither saw the other's answer, so both stand until somebody says.
        let both = ["it is in 1Password", "it is in the vault"];
        assert_eq!(desktop.answers("deploy.key"), both);
        assert_eq!(laptop.synced().notes, 1);
        assert_eq!(laptop.answers("deploy.key"), both);
        laptop.save("deploy.key", "1Password has it, the vault is gone");
        laptop.synced();
        desktop.synced();
        let settled = ["1Password has it, the vault is gone"];
        assert_eq!(desktop.answers("deploy.key"), settled);
        same(&laptop, &desktop);

        // Both save at once. Nothing is lost, and both say the same.
        laptop.save("region", "eu-west, says the laptop");
        desktop.save("region", "eu-central, says the desktop");
        for m in [&laptop, &desktop, &laptop] {
            m.synced();
        }
        assert_eq!(laptop.answers("region"), desktop.answers("region"));
        assert_eq!(laptop.answers("region").len(), 2);
        same(&laptop, &desktop);

        // A deleted note leaves every copy and the server.
        let secret = laptop.save("token", "the token is hunter2");
        laptop.synced();
        desktop.synced();
        assert_eq!(desktop.words("hunter2"), 1);
        laptop.delete(secret);
        let done = laptop.synced();
        assert_eq!((done.pushed, done.forgotten), (1, 1));
        assert_eq!(laptop.synced().forgotten, 0);
        assert_eq!(desktop.synced().deletions, 1);
        assert_eq!(desktop.words("hunter2"), 0);
        let tower = bed.member(&laptop, "tower");
        assert_eq!(
            tower.words("hunter2"),
            0,
            "who comes later never receives it"
        );
        assert_eq!(tower.answers("deploy.key"), settled);
        laptop.synced();
        same(&tower, &laptop);

        // Whoever is removed is refused, and gets no key made from then on.
        desktop.save("late", "written before the removal, and never sent");
        let (before, last) = (desktop.floor(), laptop.newest());
        laptop.remove("desktop").unwrap();
        let refused = why(desktop.sync());
        assert!(
            refused.contains("not a member of acme/backend any more"),
            "{refused}"
        );
        assert_eq!(desktop.floor(), before);
        laptop.save("after", "written after the removal");
        laptop.synced();
        let done = tower.synced();
        assert_eq!(done.notes, 1);
        assert_eq!(tower.keys(), laptop.keys());
        assert_eq!((tower.floor(), laptop.floor()), (last + 1, last + 1));
        let page = tower.remote().get("/v2/pull", &[], wire::PAGE_MAX).unwrap();
        let page = Page::read(&page).unwrap();
        let after = page.entries.iter().filter(|(_, e)| e.epoch > last);
        let opened: Vec<bool> = after.map(|(_, e)| desktop.opens(e)).collect();
        assert_eq!(opened, [false], "the note");

        // What the removed machine wrote comes in a file, and does not count.
        let file = desktop.export();
        let meant = record::Meant::default();
        record::import(&laptop.conn, std::io::Cursor::new(file), meant).unwrap();
        assert_eq!(laptop.answers("late"), [] as [&str; 0]);
        let found = record::verify(&laptop.conn, core).unwrap();
        assert_eq!((found.after_removal, found.damaged), (1, 0));
        laptop.synced();
        assert_eq!(tower.synced().notes, 1, "it is passed on like any entry");
        same(&tower, &laptop);

        // It comes back with an invite, and what it writes then counts.
        desktop
            .join(&laptop.invite("desktop").unwrap().line)
            .unwrap();
        desktop.save("back", "written after coming back");
        desktop.synced();
        laptop.synced();
        assert_eq!(laptop.answers("back"), ["written after coming back"]);
        same(&laptop, &desktop);

        let all = everything(&bed);
        assert!(holds(&all, "acme/backend") && holds(&all, "desktop"));
        for word in [
            "hunter2",
            "1Password",
            "deploy.key",
            "codex",
            "decision",
            "removal",
        ] {
            assert!(!holds(&all, word), "{word}");
        }
        for m in [&laptop, &desktop, &tower] {
            m.assert_verifies();
        }

        // The owner reads who did what, and deletes the core on the server.
        let who = |m: &Machine| log(&m.conn, m.core());
        let actions = who(&laptop).unwrap().into_iter().map(|event| event.action);
        let actions: Vec<String> = actions.collect();
        assert_eq!(actions[..3], ["created", "writer key added", "invited"]);
        assert!(actions.iter().any(|action| action == "words dropped"));
        assert!(why(who(&tower)).contains("only an owner of acme/backend may do that"));
        delete_remote(&laptop.conn, core).unwrap();
        assert!(why(tower.sync()).contains("the core was deleted on its server"));
        assert_eq!(laptop.words("1Password has it"), 1, "the notes stay here");
        // It can be shared again, with keys after those it had.
        let again = laptop.share(&bed.url).unwrap();
        let entries = laptop.export().lines().count() - 1;
        assert_eq!((again.pushed, again.pulled), (entries, 0));
        let number = bed
            .db()
            .query_row("SELECT epoch FROM cores", [], |r| r.get(0));
        assert_eq!(number, Ok(laptop.newest()));
        assert!(laptop.newest() > tower.newest(), "no number is used twice");
        tower.join(&laptop.invite("tower").unwrap().line).unwrap();
        laptop.synced();
        same(&tower, &laptop);
    }

    // --- Replies that are lost

    /// Passes requests on to a server, and can keep a request or a reply to itself. It
    /// says what was asked.
    pub(super) struct Between {
        pub(super) url: String,
        /// Which server that is.
        server: Arc<Mutex<String>>,
        asked: Arc<Mutex<Vec<String>>>,
        /// The next reply to a call of this path is lost.
        loses: Arc<Mutex<Option<&'static str>>>,
        /// No call of this path arrives.
        refuses: Arc<Mutex<Option<&'static str>>>,
        /// Another server takes over right before the next call of this path.
        turns: Arc<Mutex<Option<(&'static str, String)>>>,
    }

    impl Between {
        pub(super) fn new(server: &str) -> Between {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let between = Between {
                url: format!("http://{}", listener.local_addr().unwrap()),
                server: Default::default(),
                asked: Default::default(),
                loses: Default::default(),
                refuses: Default::default(),
                turns: Default::default(),
            };
            between.leads_to(server);
            let server = between.server.clone();
            let line = (
                between.asked.clone(),
                between.loses.clone(),
                between.refuses.clone(),
                between.turns.clone(),
            );
            std::thread::spawn(move || {
                for client in listener.incoming() {
                    let server = server.clone();
                    let (asked, loses, refuses, turns) = line.clone();
                    std::thread::spawn(move || {
                        pass_on(client.unwrap(), &server, &asked, &loses, &refuses, &turns)
                    });
                }
            });
            between
        }

        /// Whoever asks from now on is answered by this server.
        pub(super) fn leads_to(&self, server: &str) {
            let server = server.strip_prefix("http://").unwrap();
            *self.server.lock().unwrap() = server.into();
        }

        pub(super) fn lose(&self, path: &'static str) {
            *self.loses.lock().unwrap() = Some(path);
        }

        pub(super) fn refuse(&self, path: &'static str) {
            *self.refuses.lock().unwrap() = Some(path);
        }

        pub(super) fn turn(&self, path: &'static str, server: &str) {
            *self.turns.lock().unwrap() = Some((path, server.into()));
        }

        /// Everything arrives again, both ways.
        pub(super) fn allow(&self) {
            *self.refuses.lock().unwrap() = None;
            *self.loses.lock().unwrap() = None;
            if let Some((_, server)) = self.turns.lock().unwrap().take() {
                self.leads_to(&server);
            }
        }

        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }
    }

    /// Hands on one request, and closes both ends behind it.
    fn pass_on(
        mut client: TcpStream,
        server: &Mutex<String>,
        asked: &Mutex<Vec<String>>,
        loses: &Mutex<Option<&'static str>>,
        refuses: &Mutex<Option<&'static str>>,
        turns: &Mutex<Option<(&'static str, String)>>,
    ) -> Option<()> {
        let mut request = Vec::new();
        let mut piece = [0; 64 << 10];
        let end = loop {
            let n = client.read(&mut piece).ok().filter(|n| *n > 0)?;
            request.extend(&piece[..n]);
            if let Some(at) = request.windows(4).position(|four| four == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "));
        let whole = end + length.map_or(0, |n| n.parse::<usize>().unwrap());
        while request.len() < whole {
            let n = client.read(&mut piece).ok().filter(|n| *n > 0)?;
            request.extend(&piece[..n]);
        }
        let line = head.lines().next()?;
        let path = line.split([' ', '?']).nth(1)?.to_string();
        asked.lock().unwrap().push(path.clone());
        if *refuses.lock().unwrap() == Some(path.as_str()) {
            return None;
        }
        let close = b"\r\nconnection: close";
        let at = request.windows(2).position(|two| two == b"\r\n")?;
        request.splice(at..at, close.iter().copied());
        let turn = turns.lock().unwrap().take_if(|(at, _)| *at == path);
        if let Some((_, to)) = turn {
            *server.lock().unwrap() = to.trim_start_matches("http://").into();
        }
        let server = server.lock().unwrap().clone();
        let mut there = TcpStream::connect(server).ok()?;
        there.write_all(&request).ok()?;
        let mut reply = Vec::new();
        there.read_to_end(&mut reply).ok()?;
        let mut loses = loses.lock().unwrap();
        if *loses == Some(path.as_str()) {
            *loses = None;
            return None;
        }
        client.write_all(&reply).ok()
    }

    /// A deleted note whose words a legal hold keeps on the server is gone here, and
    /// everything else goes on. When the hold ends they go there as well.
    #[test]
    fn a_legal_hold_on_the_server_stops_no_sync() {
        let bed = Bed::new("held");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let note = laptop.save("vendor", "Initech missed the deadline.");
        laptop.synced();
        desktop.synced();
        let admin = |path: &str, body: Value| -> Value {
            let asked = ureq::post(&format!("{}{path}", bed.url));
            let asked = asked.set("authorization", &format!("Bearer {ADMIN}"));
            asked.send_json(body).unwrap().into_json().unwrap()
        };
        let hold = json!({
            "core": laptop.remote().id.to_string(), "on": { "type": "core" },
            "reason": "Acme v. Initech", "by": "Sarah Lopez",
        });
        let hold = admin("/v1/admin/holds", hold);

        laptop.delete(note);
        laptop.save("region", "eu-west");
        for _ in 0..3 {
            let done = laptop.synced();
            assert_eq!((done.held, done.forgotten), (1, 0));
            let text = crag_core::words::one_line(&crate::core_cmd::synced_text(NAME, &done));
            assert!(
                text.contains("1 deleted note stays on the server until a legal hold there ends."),
                "{text}"
            );
        }
        assert_eq!(desktop.synced().deletions, 1);
        assert_eq!((laptop.words("Initech"), desktop.words("Initech")), (0, 0));
        assert_eq!(desktop.answers("region"), ["eu-west"]);
        // It is in the feed once for each computer that asked, and not at every sync.
        let refused = "SELECT COUNT(*) FROM audit
                        WHERE json_extract(event, '$.what.kind') = 'core.entries.delete'";
        let refused: i64 = bed.db().query_row(refused, [], |r| r.get(0)).unwrap();
        assert_eq!(refused, 2);

        let release = json!({ "id": hold["id"], "by": "Sarah Lopez" });
        admin("/v1/admin/holds/release", release);
        let done = laptop.synced();
        assert_eq!((done.held, done.forgotten), (0, 1));
        assert_eq!(desktop.synced().held, 0);
    }

    #[test]
    fn a_command_whose_reply_was_lost_goes_on_when_it_is_run_again() {
        let bed = Bed::new("lost");
        let between = Between::new(&bed.url);
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        laptop.save("s", "by the owner");
        let lost = |done: String| assert!(done.contains("did not answer"), "{done}");

        between.lose("/v2/cores");
        lost(why(laptop.share(&between.url)));
        assert!(!laptop.remote().is_ready());
        assert!(why(laptop.sync()).contains("was not shared to the end: run that command again"));
        assert!(sync_all(&laptop.conn, &laptop.install).unwrap().is_empty());
        // Once it is there, the next sync goes on with what is left.
        between.lose("/v2/push");
        lost(why(laptop.share(&between.url)));
        assert!(laptop.remote().is_ready());
        let done = laptop.synced();
        assert_eq!((done.pulled, done.pushed), (3, 0), "the server has them");

        between.lose("/v2/members");
        lost(why(laptop.invite("desktop")));
        between.lose("/v2/push");
        assert!(why(laptop.invite("desktop")).contains("run this again for the line"));
        let line = laptop.invite("desktop").unwrap().line;
        let seats = record::writers(&laptop.conn, laptop.core()).unwrap().seats;
        assert_eq!(seats.len(), 2, "one invite, however often it was asked for");

        let desktop = bed.machine("desktop", "backend");
        desktop.clone_of(&laptop);
        for path in ["/v2/join", "/v2/keys", "/v2/pull"] {
            between.lose(path);
            lost(why(desktop.join(&line)));
            assert!(!desktop.remote().is_ready(), "{path}");
        }
        let refused = why(desktop.sync());
        assert!(refused.contains("was not joined to the end"), "{refused}");
        between.lose("/v2/push");
        lost(why(desktop.join(&line)));
        let joined = desktop.join(&line).unwrap();
        assert_eq!(joined.label, "desktop");
        assert_eq!(desktop.answers("s"), ["by the owner"]);
        laptop.synced();
        same(&laptop, &desktop);
        let seats = record::writers(&laptop.conn, laptop.core()).unwrap().seats;
        assert_eq!(
            (seats.len(), seats[1].entries),
            (2, 2),
            "its key, and who it is"
        );

        // The server did what was asked, and the owner does not know.
        between.lose("/v2/rotate");
        let refused = why(laptop.remove("desktop"));
        assert!(
            refused.contains("the server does not know yet"),
            "{refused}"
        );
        assert!(why(desktop.sync()).contains("not a member"));
        let newest = laptop.newest();
        laptop.synced();
        assert_eq!(laptop.newest(), newest, "one new key");
        let left = "SELECT MAX(epoch) FROM key_envelopes WHERE label = 'laptop'";
        let left = bed.db().query_row(left, [], |r| r.get(0));
        assert_eq!(
            left,
            Ok(newest),
            "a backup of the owner's gets it from there"
        );
    }

    #[test]
    fn a_sync_with_nothing_new_asks_three_times_and_writes_nothing() {
        let bed = Bed::new("quiet");
        let between = Between::new(&bed.url);
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        laptop.save("s", "a note");
        laptop.share(&between.url).unwrap();
        let first = laptop.synced();
        assert_eq!(
            first.pulled, 0,
            "its own entries come back, and are not opened"
        );
        assert!(!has_news(&laptop.conn).unwrap());
        between.asked();
        let before: i64 = laptop.one("SELECT total_changes() - ?1", 0);
        laptop.synced();
        assert_eq!(between.asked(), ["/v2/keys", "/v2/pull", "/v2/proofs"]);
        let written: i64 = laptop.one("SELECT total_changes() - ?1", before);
        assert_eq!(written, 1, "when it synced");
        laptop.save("s", "another");
        assert!(has_news(&laptop.conn).unwrap());
        laptop.synced();
        let asked = ["/v2/keys", "/v2/pull", "/v2/push", "/v2/proofs"];
        assert_eq!(between.asked(), asked);
    }

    // --- Invites

    #[test]
    fn an_invite_works_once_and_only_as_it_was_made() {
        let bed = Bed::new("once");
        let laptop = bed.owner();
        laptop.save("s", "a note");
        let line = laptop.invite("desktop").unwrap().line;
        // Nothing in it opens the core by itself.
        let text = unbase64url(line.strip_prefix(INVITE_PREFIX).unwrap()).unwrap();
        for (_, key) in keys_of(&laptop.conn, laptop.core()).unwrap() {
            assert!(!holds(&text, &hex(&key)));
        }
        let desktop = bed.machine("desktop", "backend");
        for bad in ["hello", "crag-core-invite:!!!", &line[..line.len() - 9]] {
            assert!(desktop.join(bad).is_err(), "{bad}");
        }
        desktop.join(&line).unwrap();
        let again = desktop.join(&line).unwrap();
        assert_eq!(
            again.synced.notes, 0,
            "the same line again is one more sync"
        );

        let tower = bed.machine("tower", "backend");
        let refused = why(tower.join(&line));
        assert!(
            refused.contains("this invite was used already"),
            "{refused}"
        );
        assert_eq!(
            cores::find(&tower.conn, NAME).unwrap(),
            None,
            "nothing is left of it"
        );
        // The same when only the core shows it: the line was used where this
        // server was not asked.
        let db = bed.db();
        let forgets = "UPDATE invites SET used_by = NULL";
        db.execute(forgets, []).unwrap();
        let refused = why(tower.join(&line));
        assert!(
            refused.contains("somebody else has the seat it opened"),
            "{refused}"
        );
        assert!(why(tower.sync()).contains("was not joined to the end"));
        assert_eq!(
            tower.answers("s"),
            ["a note"],
            "it was let in by the server"
        );
        // Another invite takes the place of that one.
        tower.clone_of(&laptop);
        tower.join(&laptop.invite("tower").unwrap().line).unwrap();
        tower.save("s", "by tower");
        tower.synced();
        laptop.synced();
        assert_eq!(laptop.answers("s"), ["by tower"]);

        let spare = laptop.invite("spare").unwrap().line;
        let refused = why(desktop.join(&spare));
        assert!(refused.contains("this machine is in acme/backend already, as desktop"));
        assert!(why(laptop.join(&spare)).contains("it needs no invite"));
        // One that expired leaves its label to the next.
        let expires = "UPDATE invites SET expires_at = '2026-01-01' WHERE label = 'spare'";
        db.execute(expires, []).unwrap();
        let den = bed.machine("den", "backend");
        assert!(why(den.join(&spare)).contains("has expired"));
        den.join(&laptop.invite("spare").unwrap().line).unwrap();
        laptop.remove("spare").unwrap();
        assert!(den.sync().is_err());
        let refused = why(den.join(&spare));
        assert!(
            refused.contains("the owner took this invite back"),
            "{refused}"
        );
        assert!(why(laptop.remove("spare")).contains("is called spare"));
        laptop.assert_verifies();
    }

    #[test]
    fn a_label_that_is_taken_keeps_its_member() {
        let bed = Bed::new("label");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let secret = "SELECT secret FROM core_members WHERE label = ?1";
        let before: String = laptop.one(secret, "desktop");
        assert!(laptop.invite("desktop").is_err());
        assert_eq!(laptop.one::<String>(secret, "desktop"), before);
        assert!(laptop.invite("laptop").is_err());
        assert!(why(laptop.invite("  ")).contains("1 to 64 characters"));
        let known = "SELECT COUNT(*) FROM core_members WHERE core = ?1";
        assert_eq!(laptop.one::<i64>(known, laptop.core()), 1);
        // It still gets the next key.
        bed.member(&laptop, "tower");
        laptop.remove("tower").unwrap();
        desktop.synced();
        assert_eq!(desktop.keys(), laptop.keys());
        assert!(why(desktop.invite("den")).contains("only an owner of acme/backend may do that"));
        assert!(why(desktop.remove("laptop")).contains("only an owner of acme/backend may do that"));
    }

    #[test]
    fn a_server_that_keeps_something_back_lets_nobody_in() {
        let bed = Bed::new("back");
        let laptop = bed.owner();
        bed.member(&laptop, "tower");
        laptop.remove("tower").unwrap();
        let line = laptop.invite("desktop").unwrap().line;
        let db = bed.db();
        let desktop = bed.machine("desktop", "backend");
        let newest = laptop.newest();
        let forgets = "DELETE FROM key_envelopes WHERE epoch = ?1 AND label = 'desktop'";
        assert_eq!(db.execute(forgets, [newest]).unwrap(), 1);
        let refused = why(desktop.join(&line));
        let had = format!("had key {newest} when it was made");
        assert!(refused.contains(&had), "{refused}");
        assert_eq!(cores::find(&desktop.conn, NAME).unwrap(), None);
        // The token of its own is used up with that, so the owner has to help.
        assert!(why(desktop.join(&line)).contains("used already"));

        laptop.remove("desktop").unwrap();
        let line = laptop.invite("desktop").unwrap().line;
        db.execute("DELETE FROM entries WHERE seq = 1", []).unwrap();
        let refused = why(desktop.join(&line));
        assert!(
            refused.contains("does not have the first entry of core"),
            "{refused}"
        );
        assert!(!cores::is_confirmed(&desktop.conn, desktop.core()).unwrap());
        assert_eq!(desktop.answers("s"), [] as [&str; 0]);
    }

    // --- A key that only reads

    /// What the notes of a core that was read say.
    fn stories(read: &ReadCore) -> Vec<String> {
        let sql = "SELECT i.content FROM insights i JOIN note_origin o ON o.note_id = i.id
                    WHERE o.core = ?1 ORDER BY i.id";
        let mut stmt = read.conn.prepare(sql).unwrap();
        let stories = stmt.query_map([read.core], |r| r.get(0)).unwrap();
        stories.collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn a_read_key_reads_the_core_and_leaves_no_trace() {
        let bed = Bed::new("read-key");
        let between = Between::new(&bed.url);
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        laptop.share(&between.url).unwrap();
        let desktop = bed.member(&laptop, "desktop");
        laptop.save("deploy.day", "on Tuesdays");
        laptop.synced();
        desktop.synced();

        let make = |label: &str| read_key(&laptop.conn, laptop.core(), label);
        // The same key when its reply was lost.
        between.lose("/v2/members");
        assert!(why(make("github")).contains(" did not answer"));
        let line = make("github").unwrap();
        assert!(is_taken(&make("github").unwrap_err()));
        assert!(is_taken(&make("desktop").unwrap_err()));
        assert!(why(read_key(&desktop.conn, desktop.core(), "x")).contains("only an owner of"));
        let text = unbase64url(line.strip_prefix(KEY_PREFIX).unwrap()).unwrap();
        for (_, key) in keys_of(&laptop.conn, laptop.core()).unwrap() {
            assert!(!holds(&text, &hex(&key)), "the core's key is not in it");
        }
        // An invite is no key and a key is no invite.
        let invite = laptop.invite("tower").unwrap().line;
        assert!(ReadKey::read(&invite).is_err());
        assert!(why(desktop.join(&line)).contains("not a crag core invite"));

        between.asked();
        let writes = || -> i64 {
            let sql = "SELECT (SELECT COUNT(*) FROM member_keys) + (SELECT COUNT(*) FROM entries)";
            bed.db().query_row(sql, [], |r| r.get(0)).unwrap()
        };
        let before = writes();
        let key = ReadKey::read(&format!(" {line}\n")).unwrap();
        assert_eq!((key.core(), key.id()), (NAME, laptop.remote().id));
        let read = key.open(&[]).unwrap();
        assert_eq!(stories(&read), ["on Tuesdays"]);
        assert_eq!((read.synced.waiting, read.synced.unread.len()), (0, 0));
        assert_eq!(between.asked(), ["/v2/keys", "/v2/pull"]);
        assert_eq!(writes(), before);
        let found = record::verify(&read.conn, read.core).unwrap();
        assert_eq!((found.damaged, found.waiting), (0, 0));
        // It can sign nothing, so nobody has to be told of a writer.
        let seats = record::writers(&laptop.conn, laptop.core()).unwrap().seats;
        assert!(!seats.iter().any(|seat| seat.label == "github"));

        // A reply that is lost is asked for again.
        between.lose("/v2/pull");
        assert!(key.open(&[Duration::ZERO]).is_ok());
        between.lose("/v2/pull");
        let refused = why(key.open(&[]));
        let says = format!(
            "The server of acme/backend, {}, did not answer: ",
            between.url
        );
        assert!(refused.starts_with(&says), "{refused}");

        // The core gets another key, and it goes on.
        let floor = laptop.floor();
        laptop.remove("desktop").unwrap();
        laptop.save("deploy.day", "on Wednesdays");
        laptop.synced();
        assert_eq!(laptop.floor(), floor + 1);
        assert_eq!(
            stories(&key.open(&[]).unwrap()),
            ["on Tuesdays", "on Wednesdays"]
        );

        // Until somebody takes it back.
        let removed = remove_member(&laptop.conn, &laptop.install, laptop.core(), "github", &[]);
        assert!(!removed.unwrap().could_write);
        assert_eq!(laptop.floor(), floor + 2);
        between.asked();
        assert_eq!(
            why(key.open(&[Duration::from_secs(60)])),
            "The key of this check does not open acme/backend any more. Its owner can make \
             another one with crag check key acme/backend"
        );
        assert_eq!(between.asked(), ["/v2/keys"], "once is enough");
        laptop.assert_verifies();
    }

    #[test]
    fn a_read_key_takes_nothing_for_the_core_that_is_not_all_of_it() {
        let bed = Bed::new("read-less");
        let laptop = bed.owner();
        bed.member(&laptop, "tower");
        laptop.remove("tower").unwrap();
        let line = read_key(&laptop.conn, laptop.core(), "github").unwrap();
        let key = ReadKey::read(&line).unwrap();
        let db = bed.db();
        let sql = "UPDATE key_envelopes SET epoch = epoch + 7 WHERE epoch = 1";
        db.execute(sql, []).unwrap();
        assert!(key.open(&[]).is_err(), "a key under another number");
        db.execute("DELETE FROM key_envelopes WHERE epoch > 0", [])
            .unwrap();
        assert!(why(key.open(&[])).contains("no key as new as this key"));

        let second = read_key(&laptop.conn, laptop.core(), "second").unwrap();
        let key = ReadKey::read(&second).unwrap();
        assert!(key.open(&[]).is_ok());
        db.execute("DELETE FROM entries WHERE seq = 1", []).unwrap();
        let refused = why(key.open(&[]));
        assert!(
            refused.contains("does not have the first entry of core"),
            "{refused}"
        );
        for damaged in ["", "crag-check-key:", &second[..second.len() - 9], "hello"] {
            let refused = why(ReadKey::read(damaged));
            assert!(!refused.contains(&second[20..40]), "{refused}");
        }
    }

    // --- The key number

    #[test]
    fn a_server_that_asks_for_an_older_key_gets_nothing() {
        let bed = Bed::new("older");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        bed.member(&laptop, "tower");
        laptop.remove("tower").unwrap();
        desktop.synced();
        let db = bed.db();
        let entries = || -> i64 {
            db.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
                .unwrap()
        };
        // The server is back at where it was before the removal, as when it was put back
        // from a backup or wants the tower to read on.
        let goes_back = || {
            db.execute_batch(
                "DELETE FROM mls_commits WHERE epoch = (SELECT MAX(epoch) FROM mls_commits);
                 UPDATE cores SET epoch = epoch - 1;",
            )
            .unwrap();
        };
        let before = entries();
        goes_back();
        desktop.save("s", "after the removal");
        let refused = why(desktop.sync());
        assert_eq!(
            refused,
            "the server asks for an older key than acme/backend uses"
        );
        assert_eq!(entries(), before);
        // The owner's machine makes the team again, after every key there was.
        let newest = laptop.newest();
        laptop.synced();
        let number = db.query_row("SELECT epoch FROM cores", [], |r| r.get(0));
        assert_eq!(number, Ok(laptop.newest()));
        assert!(laptop.newest() > newest);
        assert_eq!(desktop.synced().pushed, 1);
        assert_eq!(desktop.keys(), laptop.keys());

        // A server that gave out a key cannot go back before it, also when it
        // keeps the removal to itself. The den is not on the team yet.
        let den = bed.member(&laptop, "den");
        let newest = den.newest();
        let sql = "UPDATE cores SET epoch_floor = 0 WHERE n = ?1";
        den.conn.execute(sql, [den.core()]).unwrap();
        den.conn
            .execute("DELETE FROM core_keys WHERE epoch = ?1", [newest])
            .unwrap();
        goes_back();
        assert!(why(den.sync()).contains("older key"));
        assert_eq!(den.floor(), newest);
    }

    #[test]
    fn an_owner_that_stopped_before_the_server_knew_finishes_at_the_next_sync() {
        let bed = Bed::new("stopped");
        let laptop = bed.owner();
        let [desktop, tower] = ["desktop", "tower"].map(|name| bed.member(&laptop, name));
        laptop.synced();
        let r = laptop.remote();
        let before = laptop.newest();
        end_seat(&laptop.conn, &laptop.install, &r, "desktop", &[]).unwrap();
        let after = (laptop.floor(), laptop.newest(), r.is_ready());
        assert_eq!(after, (before + 1, before, true));
        // Until then the server still lets both in.
        desktop.save("s", "after the owner removed it");
        desktop.synced();
        let done = laptop.synced();
        assert_eq!(
            (done.notes, done.pushed),
            (1, 1),
            "and the removal goes out"
        );
        assert!(desktop.sync().is_err());
        tower.synced();
        assert_eq!((tower.newest(), laptop.newest()), (before + 1, before + 1));
        for m in [&laptop, &tower] {
            assert_eq!(m.answers("s"), [] as [&str; 0]);
            m.assert_verifies();
        }
        same(&laptop, &tower);
    }

    /// A command removes a member while another process is sending.
    #[test]
    fn nothing_goes_out_under_the_old_key_once_a_removal_is_signed() {
        let bed = Bed::new("race");
        let laptop = bed.owner();
        bed.member(&laptop, "desktop");
        let r = laptop.remote();
        let sending = run(&laptop.conn, &laptop.install, &r, &mut Synced::default()).unwrap();
        let old = laptop.newest();
        laptop.save("s", "before");
        sending.push(&mut Synced::default()).unwrap();
        end_seat(&laptop.conn, &laptop.install, &r, "desktop", &[]).unwrap();
        laptop.save("s", "after");
        let refused = sending.push(&mut Synced::default());
        assert!(why(refused).contains("changed just now: sync again"));
        let sealed = |epoch: u32| -> i64 {
            let sql = "SELECT COUNT(*) FROM entries WHERE epoch = ?1";
            bed.db().query_row(sql, [epoch], |r| r.get(0)).unwrap()
        };
        assert_eq!(sealed(old + 1), 0);
        let before = sealed(old);
        assert_eq!(laptop.synced().pushed, 2);
        // The others judge the team's next change by the removal, so that one does.
        assert_eq!((sealed(old), sealed(old + 1)), (before + 1, 1));
    }

    /// The thief of a key signs on beside the machine it belongs to.
    #[test]
    fn a_member_can_be_cut_off_at_its_last_good_entry() {
        let bed = Bed::new("last");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let good = desktop.save("s", "a good note");
        desktop.save("s", "a bad note");
        desktop.synced();
        laptop.synced();
        assert_eq!(laptop.answers("s"), ["a bad note"]);
        let good = record::about(&desktop.conn, good)
            .unwrap()
            .signed
            .unwrap()
            .entry;
        let (conn, core) = (&laptop.conn, laptop.core());
        remove_member(conn, &laptop.install, core, "desktop", &[good]).unwrap();
        assert_eq!(laptop.answers("s"), ["a good note"]);
        let before = laptop.floor();
        assert!(why(laptop.remove("nobody")).contains("nobody who may write to acme/backend"));
        assert_eq!(laptop.floor(), before, "that made no key");
    }

    // --- Words that are dropped, sent again, or damaged

    /// A member asks the server to drop everything it can. Nothing is lost that
    /// says who may write, what relates to what, or what is deleted, and the
    /// owner can send the words again.
    #[test]
    fn a_member_that_has_everything_dropped_breaks_nothing() {
        let bed = Bed::new("spite");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        bed.member(&laptop, "den");
        let [first, second, gone] =
            ["the first", "the second", "deleted"].map(|story| laptop.save("s", story));
        let refs = [crag_core::refs::Ref {
            relation: crag_core::refs::Relation::Supersedes,
            id: first,
        }];
        record::declare(&laptop.conn, &laptop.install, second, &refs).unwrap();
        laptop.delete(gone);
        laptop.remove("den").unwrap();
        tower.synced();

        let all = "SELECT id FROM record_entries WHERE core = ?1";
        let mut stmt = tower.conn.prepare(all).unwrap();
        let ids = stmt.query_map([tower.core()], |r| Ok(wire::EntryId(r.get(0)?)));
        let ids = ids.unwrap();
        let body = wire::Forget {
            core: tower.remote().id.0,
            ids: ids.collect::<rusqlite::Result<_>>().unwrap(),
        };
        let dropped: wire::Dropped = tower.remote().post("/v2/forget", &body).unwrap();
        assert_eq!(dropped.dropped, 5, "the notes, and who three machines are");
        laptop.synced();
        tower.synced();
        assert_eq!(tower.words("the second"), 1, "who had them keeps them");

        let desktop = bed.member(&laptop, "desktop");
        let relations = "SELECT COUNT(*) FROM record_entries WHERE kind = 4 AND state = ?1";
        assert_eq!(desktop.one::<i64>(relations, State::Counts as i64), 1);
        let seats = |m: &Machine| record::writers(&m.conn, m.core()).unwrap().seats;
        let who = |m: &Machine| -> Vec<(String, bool)> {
            let seats = seats(m).into_iter();
            seats.map(|seat| (seat.label, seat.is_removed)).collect()
        };
        assert_eq!(who(&desktop), who(&laptop));
        assert_eq!(desktop.words("the second"), 0);
        let found = record::verify(&desktop.conn, desktop.core()).unwrap();
        assert_eq!((found.wordless, found.damaged, found.waiting), (2, 0, 0));

        assert!(
            why(restore(&tower.conn, &tower.install, tower.core())).contains("only an owner of")
        );
        let restored = restore(&laptop.conn, &laptop.install, laptop.core()).unwrap();
        assert_eq!(restored, 5, "all but the deleted note");
        let again = restore(&laptop.conn, &laptop.install, laptop.core()).unwrap();
        assert_eq!(again, 0);
        assert_eq!(
            desktop.synced().notes,
            0,
            "it had the notes, and has the words now"
        );
        assert_eq!(desktop.answers("s"), ["the second"]);
        laptop.synced();
        same(&desktop, &laptop);
        assert_eq!(desktop.words("deleted"), 0);
        for m in [&laptop, &tower, &desktop] {
            m.assert_verifies();
        }
    }

    #[test]
    fn words_go_to_the_server_when_they_come_after_the_entry() {
        let bed = Bed::new("wordless");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let before = desktop.export();
        laptop.save("s", "the words");
        // The desktop got the note in a file that had lost its words, and is the
        // first to send it.
        let whole = laptop.export();
        let parts: Vec<String> = whole
            .lines()
            .map(|line| match serde_json::from_str::<Value>(line).unwrap() {
                v if v["p"]["story"].is_string() => {
                    format!("{{\"h\":{},\"s\":{}}}\n", v["h"], v["s"])
                }
                _ => format!("{line}\n"),
            })
            .collect();
        let import = |m: &Machine, text: String| {
            record::import(&m.conn, std::io::Cursor::new(text), Default::default()).unwrap()
        };
        assert_eq!(import(&desktop, parts.concat()).notes, 1);
        assert_ne!(desktop.export(), before);
        assert_eq!(desktop.synced().pushed, 1);
        let tower = bed.member(&laptop, "tower");
        assert_eq!(
            tower.answers("s"),
            ["the words"],
            "from the laptop, with its invite"
        );
        assert_eq!(desktop.synced().notes, 0);
        assert_eq!(desktop.answers("s"), ["the words"]);
        let rows = "SELECT COUNT(*) FROM entries e JOIN member_keys k ON k.k = e.sealer
                     WHERE payload_len = 0 AND k.key = ?1";
        let own = desktop.remote().key.unwrap();
        let without = || -> i64 { bed.db().query_row(rows, [own], |r| r.get(0)).unwrap() };
        let count = without();
        import(&desktop, whole);
        desktop
            .conn
            .execute("UPDATE record_entries SET on_server = 2 WHERE kind = 3", [])
            .unwrap();
        assert!(has_news(&desktop.conn).unwrap());
        assert_eq!(desktop.synced().pushed, 1);
        assert_eq!(without(), count - 1, "in place of its own without");
    }

    /// A person who keeps crag out of a folder does not expect that what was saved there
    /// still leaves the computer.
    #[test]
    fn what_was_saved_in_a_folder_that_is_kept_out_now_is_not_sent_until_it_is_let_in() {
        use crag_core::keep::{self, Folder};
        let bed = Bed::new("held-back");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let crag_home = bed.dir.join("rules");
        let acme = Folder::named("/clients/acme");
        let saved_in = |folder: &str, note: i64| {
            let logged = crag_core::refs::Logged {
                folder: Some(folder),
                note_id: Some(note),
                ..Default::default()
            };
            let how = crag_core::refs::Attempt::Refs;
            crag_core::refs::log_attempt(&laptop.conn, how, &logged).unwrap();
        };
        let secret = laptop.save("key", "the key is 12");
        saved_in("/clients/acme/src", secret);
        saved_in("/work", laptop.save("port", "the port is 80"));
        keep::change(&crag_home, |kept| kept.add_folder(acme.clone())).unwrap();
        let hold_back =
            || crag_core::forget::hold_back(&laptop.conn, &keep::load(&crag_home)).unwrap();
        assert_eq!(hold_back(), 1);
        laptop.synced();
        assert!(
            !has_news(&laptop.conn).unwrap(),
            "and it is not tried again and again"
        );
        // Others learn that there is a note, and nothing it says.
        desktop.synced();
        assert_eq!(desktop.answers("port"), ["the port is 80"]);
        assert_eq!(desktop.answers("key"), [""; 0]);
        assert_eq!(desktop.words("12"), 0);

        // A forget that leaves the note does not send it either.
        let install = Install::default();
        let what = crag_core::forget::What::Folder(acme);
        crag_core::forget::forget(&laptop.conn, &install, &crag_home, &what, false).unwrap();
        hold_back();
        laptop.synced();
        desktop.synced();
        assert_eq!(desktop.words("12"), 0);

        keep::change(&crag_home, |kept| kept.remove_folder("/clients/acme")).unwrap();
        hold_back();
        assert!(has_news(&laptop.conn).unwrap());
        laptop.synced();
        desktop.synced();
        assert_eq!(desktop.answers("key"), ["the key is 12"]);
        for m in [&laptop, &desktop] {
            m.assert_verifies();
        }
    }

    #[test]
    fn a_note_that_was_changed_here_is_not_sent_and_holds_up_no_other() {
        let bed = Bed::new("damaged");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let [bad, _] = ["one", "two"].map(|story| laptop.save(story, story));
        let sql = "SELECT sql FROM sqlite_master WHERE name = ?1";
        let trigger: String = laptop.one(sql, "signed_note_unchanged");
        let change = |to: &str| {
            let sql = "UPDATE insights SET content = ?2 WHERE id = ?1";
            laptop.conn.execute(sql, params![bad, to]).unwrap();
        };
        laptop
            .conn
            .execute_batch("DROP TRIGGER signed_note_unchanged")
            .unwrap();
        change("changed");
        for _ in 0..2 {
            let done = laptop.sync().unwrap();
            let unsent: Vec<String> = done.unsent.into_iter().collect();
            let text = format!("the words of #{bad} in this ledger are not the ones signed");
            assert_eq!(unsent, [text]);
        }
        desktop.sync().unwrap();
        assert_eq!((desktop.words("two"), desktop.words("one")), (1, 0));
        change("one");
        laptop.conn.execute_batch(&trigger).unwrap();
        assert_eq!(laptop.synced().pushed, 1);
        desktop.synced();
        same(&laptop, &desktop);
    }

    /// Something else under the id of a real entry, from a member, and an entry
    /// sealed with a key nobody let in, which only a server can have put there.
    #[test]
    fn what_cannot_be_read_is_told_with_who_sealed_it_and_stops_nothing() {
        let bed = Bed::new("unread");
        let laptop = bed.owner();
        let [desktop, tower] = ["desktop", "tower"].map(|name| bed.member(&laptop, name));
        laptop.synced();
        laptop.save("s", "the real one");
        laptop.synced();
        desktop.synced();
        let (keys, sealer) = (
            desktop.keys(),
            ready(&desktop.conn, &desktop.install, desktop.core()).unwrap(),
        );
        let newest = desktop.newest();
        let last = "SELECT MAX(n) FROM record_entries WHERE core = ?1";
        let entry = |m: &Machine| record::entry_of(&m.conn, m.one(last, m.core())).unwrap();
        // The id is in what is sealed, so the envelope is signed for a false one
        // by sealing with a key only the forger has.
        let forged = sealer.seal(&entry(&laptop), newest, &[9; 32]).unwrap();
        desktop.push(&sealer, &forged.to_bytes());
        let done = tower.sync().unwrap();
        assert_eq!(done.notes, 1);
        let short = |key: [u8; 32]| hex(&key[..4]);
        let does_not_open = "does not open: another key, another core, or changed on the way";
        let told = [((short(sealer.key()), does_not_open.to_string()), 1)];
        assert_eq!(done.unread, told.into());
        assert_eq!(tower.answers("s"), ["the real one"]);
        tower.synced();

        let stranger = bed.machine("stranger", "x");
        let core = cores::arrive(&stranger.conn, &desktop.remote().id, NAME).unwrap();
        let key = record::newcomer(&stranger.conn, &stranger.install, core).unwrap();
        let first = "SELECT MIN(n) FROM record_entries WHERE core = ?1";
        let first = desktop.one(first, desktop.core());
        let first = record::entry_of(&desktop.conn, first).unwrap();
        let sealed = key.seal(&first, newest, &keys[&newest]).unwrap();
        let sql = "INSERT INTO member_keys (core, key, token_hash, added_at)
                   VALUES (1, ?1, x'00', 't')";
        let db = bed.db();
        db.execute(sql, [key.key()]).unwrap();
        db.execute(
            "INSERT INTO entries (core, id, sealer, epoch, signature, sealer_signature, header,
                                  payload_len, at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, 0, 't')",
            params![
                sealed.id.0,
                db.last_insert_rowid(),
                sealed.epoch,
                sealed.signature,
                sealed.sealer_signature,
                sealed.header
            ],
        )
        .unwrap();
        let done = tower.sync().unwrap();
        let unknown = "sealed by a key this core does not know".to_string();
        assert_eq!(done.unread, [((short(key.key()), unknown), 1)].into());
        tower.synced();
    }

    #[test]
    fn a_core_that_is_full_makes_room_by_deleting() {
        let bed = Bed::new("full");
        let laptop = bed.owner();
        let note = laptop.save("s", &"x".repeat(4000));
        laptop.synced();
        let sql = "UPDATE cores SET quota_bytes = bytes + 100";
        bed.db().execute(sql, []).unwrap();
        laptop.save("t", "does not fit");
        assert!(why(laptop.sync()).contains("the server refused (413)"));
        laptop.delete(note);
        let done = laptop.synced();
        assert_eq!((done.pushed, done.forgotten), (2, 1));

        // A change of the team may take a megabyte more than there is, and then waits
        // for the same.
        let sets = |sql: &str| {
            let sql = format!("UPDATE cores SET {sql}");
            bed.db().execute(&sql, []).unwrap();
        };
        sets("quota_bytes = 0");
        let note = laptop.save("s", &"y".repeat(4000));
        laptop.synced();
        bed.member(&laptop, "desktop");
        let before = laptop.newest();
        sets("quota_bytes = bytes + (1 << 20) + 200, bytes = bytes + (2 << 20)");
        assert!(why(laptop.sync()).contains("the server refused (413)"));
        assert_eq!(laptop.newest(), before);
        laptop.delete(note);
        assert!(why(laptop.sync()).contains("the server refused (413)"));
        assert_eq!(laptop.newest(), before + 1, "the desktop is on the team");
        sets("quota_bytes = 0");
        let done = laptop.synced();
        assert_eq!(
            (done.pushed, done.forgotten),
            (1, 0),
            "the words went before"
        );
    }

    /// Whoever leaves the core with a machine that was restored from a backup, or
    /// copied, comes back into step by itself.
    #[test]
    fn a_ledger_that_is_older_than_the_server_catches_up_and_makes_no_fork() {
        let bed = Bed::new("restored");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        let there = bed.dir.join("restored.db");
        copy_to(&desktop, &there);
        desktop.save("s", "after the backup");
        desktop.synced();
        let restored = Machine::open(&there, "desktop", desktop.folder.clone());
        let done = restored.synced();
        assert_eq!(
            (done.notes, done.pushed),
            (1, 2),
            "a new key, and who it is"
        );
        restored.save("s", "it goes on");
        restored.synced();
        laptop.synced();
        assert_eq!(laptop.answers("s"), ["it goes on"]);
        let seats = record::writers(&laptop.conn, laptop.core()).unwrap().seats;
        assert_eq!((seats.len(), seats[1].twice.len()), (2, 0));
        same(&laptop, &restored);
    }

    /// The owner makes the keys, so nobody else could give this one back.
    #[test]
    fn an_owner_restored_from_before_a_removal_gets_the_key_it_made_then() {
        let bed = Bed::new("restored-owner");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        bed.member(&laptop, "tower");
        laptop.synced();
        let there = bed.dir.join("restored.db");
        copy_to(&laptop, &there);
        laptop.remove("tower").unwrap();
        let restored = Machine::open(&there, "laptop", laptop.folder.clone());
        let newest = laptop.newest();
        assert_eq!(restored.newest(), newest - 1);
        // Its place on the team is in no backup, so it makes the team again.
        restored.synced();
        assert!(restored.newest() > newest);
        for (number, key) in laptop.keys() {
            assert_eq!(restored.keys()[&number], key);
        }
        restored.save("s", "it goes on");
        // It never heard of the den.
        bed.member(&laptop, "den");
        assert_eq!(restored.remove("desktop").unwrap(), [] as [&str; 0]);
        assert!(desktop.sync().is_err());
        restored.assert_verifies();
    }

    // --- What a server says

    #[test]
    fn a_page_that_goes_back_or_nowhere_is_not_followed() {
        let bed = Bed::new("pages");
        let laptop = bed.owner();
        let real = laptop.remote();
        let serves = |page: Page| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                let mut client = listener.accept().unwrap().0;
                let _ = client.read(&mut [0; 4096]);
                let body = page.to_bytes();
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
                let _ = client.write_all(&[head.as_bytes(), &body].concat());
            });
            let r = Remote {
                url,
                ..Remote::of(&laptop.conn, real.core).unwrap().unwrap()
            };
            pull(
                &laptop.conn,
                &r,
                &mut Reading::after(5),
                &Keys::new(),
                &mut Synced::default(),
            )
        };
        let page = |last: i64, more: bool| Page {
            last,
            more,
            ..Page::default()
        };
        assert!(serves(page(5, false)).is_ok());
        for bad in [page(4, false), page(5, true), page(-1, true)] {
            assert!(why(serves(bad)).contains("goes back"));
        }
    }

    #[test]
    fn what_a_server_says_cannot_reach_the_terminal() {
        let refused = |status| {
            let why = String::new();
            anyhow!(Refused { status, why })
                .context("more")
                .context("and more")
        };
        assert_eq!(status(&refused(409)), Some(409));
        for (code, is) in [
            (400, true),
            (401, true),
            (410, true),
            (408, false),
            (429, false),
            (500, false),
        ] {
            assert_eq!(is_final(&refused(code)), is, "{code}");
        }
        assert!(!is_final(&anyhow!("the server did not answer")));
    }
}
