//! Syncing shared cores with the server they are shared through.
//!
//! One sync of a core: pull every sealed entry the server has after the last
//! one this copy saw, open each with the core's key and merge them; then seal
//! and push every entry of the core the server does not have from this copy.
//! Merging is order-free ([`crag_core::entries`]), so two machines syncing at
//! the same time cannot lose or overwrite anything. The network is used only
//! outside a database transaction, so a slow server never holds up a save.
//!
//! A session's bridge keeps the shared cores of its machine in step
//! ([`InStep`]): when it starts, shortly after a save to one, and when a search
//! finds they were last synced a while ago. Nothing is sent anywhere from a
//! machine that shares no core.

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use crag_core::entries::{self, Entry};
use crag_core::seal::{self, CoreKey, Keyring};
use crag_core::store::{open, together};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The most entries sent in one push.
const PUSH_BATCH: usize = 500;

/// Where one shared core syncs.
#[derive(Debug, Clone)]
pub struct Remote {
    pub core: String,
    pub url: String,
    pub token: String,
    /// The name this machine is a member by.
    pub label: String,
    /// This machine's own secret: keys made after it joined reach it sealed
    /// with this.
    pub member: [u8; 32],
    pub owner: bool,
    pub pulled: i64,
}

/// What an invite carries: everything another machine needs to join. It
/// holds every key the core has had, so whoever holds it can read the core.
#[derive(Serialize, Deserialize)]
struct Invite {
    url: String,
    core: String,
    token: String,
    label: String,
    /// The new member's own secret.
    member: String,
    /// Every key so far, by number.
    keys: BTreeMap<u32, String>,
}

const INVITE_PREFIX: &str = "crag-core-invite:";

/// What one sync did.
#[derive(Debug, Default)]
pub struct Synced {
    pub pulled: usize,
    pub merged: entries::Merged,
    pub pushed: usize,
    pub forgotten: usize,
    /// Keys received from the server, after a member was removed.
    pub new_keys: usize,
}

pub fn remotes(conn: &Connection) -> Result<Vec<Remote>> {
    let mut stmt = conn.prepare(
        "SELECT core, url, token, label, member, owner, pulled FROM core_remotes ORDER BY core",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (core, url, token, label, member, owner, pulled) = row?;
        out.push(Remote {
            core,
            url,
            token,
            label,
            member: seal::secret_from_hex(&member)?,
            owner: owner != 0,
            pulled,
        });
    }
    Ok(out)
}

pub fn remote(conn: &Connection, core: &str) -> Result<Option<Remote>> {
    Ok(remotes(conn)?.into_iter().find(|r| r.core == core))
}

fn hex(b: &[u8; 32]) -> String {
    crag_core::identity::author::hex(b)
}

fn store(conn: &Connection, r: &Remote) -> Result<()> {
    conn.execute(
        "INSERT INTO core_remotes (core, url, token, label, member, owner, pulled)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
         ON CONFLICT(core) DO UPDATE SET url = ?2, token = ?3, label = ?4, member = ?5, owner = ?6",
        params![
            r.core,
            r.url,
            r.token,
            r.label,
            hex(&r.member),
            r.owner as i64
        ],
    )?;
    Ok(())
}

/// Every key of `core` this machine holds, by number.
fn secrets(conn: &Connection, core: &str) -> Result<BTreeMap<u32, [u8; 32]>> {
    let mut stmt = conn.prepare("SELECT epoch, secret FROM core_keys WHERE core = ?1")?;
    let rows = stmt.query_map([core], |r| {
        Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (e, s) = row?;
        out.insert(e, seal::secret_from_hex(&s)?);
    }
    Ok(out)
}

fn keep_key(conn: &Connection, core: &str, epoch: u32, secret: &[u8; 32]) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO core_keys (core, epoch, secret) VALUES (?1, ?2, ?3)",
        params![core, epoch, hex(secret)],
    )?;
    Ok(())
}

fn keyring(conn: &Connection, core: &str) -> Result<Keyring> {
    Keyring::new(core, &secrets(conn, core)?)
}

fn base(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

fn call(req: ureq::Request, token: &str, body: Option<Value>) -> Result<Value> {
    call_as(req, &format!("Bearer {token}"), body)
}

/// A call with `authorization` as given: a bearer token or a grant.
fn call_as(req: ureq::Request, authorization: &str, body: Option<Value>) -> Result<Value> {
    let req = req
        .set("authorization", authorization)
        .timeout(std::time::Duration::from_secs(60));
    let resp = match body {
        Some(b) => req.send_json(b),
        None => req.call(),
    };
    let v: Value = match resp {
        Ok(r) => r.into_json()?,
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = r.into_json().unwrap_or(Value::Null);
            bail!(
                "the server refused ({code}): {}",
                v["error"].as_str().unwrap_or("no reason given")
            )
        }
        Err(e) => bail!("the server did not answer: {e}"),
    };
    if v["ok"] != json!(true) {
        bail!(
            "the server refused: {}",
            v["error"].as_str().unwrap_or("no reason given")
        );
    }
    Ok(v)
}

/// A grant from the account this machine is linked to (`crag login`) to make
/// `core`, and the server it is for.
fn grant_from_account(core: &str) -> Result<(String, String)> {
    let linked = crate::account::load().ok_or_else(|| {
        anyhow!("sharing through crag.sh needs this machine linked to an account: run `crag login`, or give --server and --admin-token for your own server")
    })?;
    let v = call(
        ureq::post(&format!(
            "{}/v1/machine/core-grant",
            linked.api.trim_end_matches('/')
        )),
        &linked.token,
        Some(json!({ "core": core })),
    )?;
    let grant = v["grant"]
        .as_str()
        .ok_or_else(|| anyhow!("the account service gave no grant"))?;
    let server = v["server"]
        .as_str()
        .ok_or_else(|| anyhow!("the account service named no server"))?;
    Ok((grant.to_string(), server.to_string()))
}

/// Share core `core`: make it on a server, keep its first key here, and send
/// everything it holds. With `url` and `admin`, on that server with its admin
/// token; otherwise on the server the linked account's grant names.
pub fn share(
    conn: &Connection,
    core: &str,
    url: Option<&str>,
    admin: Option<&str>,
) -> Result<Synced> {
    let core = crag_core::cores::normalise(core)?;
    if !core.contains('/') {
        bail!("a shared core is named owner/name (for example alex/{core}): `crag core move` its notes into one first");
    }
    if remote(conn, &core)?.is_some() {
        bail!("{core} is already shared from this machine; `crag core sync` sends what is new");
    }
    crag_core::cores::ensure(conn, &core)?;
    let label = crag_core::origin::this_machine().unwrap_or_else(|| "owner".into());
    // With an admin token: that server, as its admin. With a server and no
    // linked account: no credential (a local `crag serve --open`; any other
    // server refuses). Otherwise a grant from the linked account, on the
    // given server or the one the grant names.
    let (url, authorization) = match (url, admin) {
        (Some(u), Some(a)) => (base(u), format!("Bearer {a}")),
        (Some(u), None) if crate::account::load().is_none() => (base(u), String::new()),
        _ => {
            let (grant, server) = grant_from_account(&core)?;
            (base(url.unwrap_or(&server)), format!("Grant {grant}"))
        }
    };
    let made = call_as(
        ureq::post(&format!("{url}/v1/cores")),
        &authorization,
        Some(json!({ "core": core, "label": label })),
    )?;
    let token = made["token"]
        .as_str()
        .ok_or_else(|| anyhow!("the server gave no token"))?
        .to_string();
    keep_key(conn, &core, 0, &CoreKey::generate()?)?;
    store(
        conn,
        &Remote {
            core: core.clone(),
            url,
            token,
            label,
            member: CoreKey::generate()?,
            owner: true,
            pulled: 0,
        },
    )?;
    sync(conn, &core)
}

/// An invite for core `core` for member `label`: a new member token from the
/// server, a secret of the member's own, and every key so far, as one line to
/// pass on by hand. The owner keeps the member's secret to hand them the next
/// key if someone else is removed.
pub fn invite(conn: &Connection, core: &str, label: &str) -> Result<String> {
    let core = crag_core::cores::normalise(core)?;
    let r = remote(conn, &core)?.ok_or_else(|| {
        anyhow!("{core} is not shared from this machine: `crag core share` it first")
    })?;
    if !r.owner {
        bail!("only the machine that shared {core} invites; ask its owner");
    }
    let label = label.trim();
    if label == r.label {
        bail!("{label} is this machine's own label: give the new member another");
    }
    let made = call(
        ureq::post(&format!("{}/v1/members", r.url)),
        &r.token,
        Some(json!({ "core": core, "label": label })),
    )?;
    let member = CoreKey::generate()?;
    conn.execute(
        "INSERT OR REPLACE INTO core_members (core, label, secret) VALUES (?1, ?2, ?3)",
        params![core, label, hex(&member)],
    )?;
    let inv = Invite {
        url: r.url,
        core: core.clone(),
        token: made["token"].as_str().unwrap_or_default().to_string(),
        label: label.to_string(),
        member: hex(&member),
        keys: secrets(conn, &core)?
            .iter()
            .map(|(e, k)| (*e, hex(k)))
            .collect(),
    };
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    Ok(format!(
        "{INVITE_PREFIX}{}",
        b64.encode(serde_json::to_vec(&inv)?)
    ))
}

/// Join the core an invite names, and pull everything it holds.
pub fn join(conn: &Connection, invite: &str) -> Result<Synced> {
    let raw = invite
        .trim()
        .strip_prefix(INVITE_PREFIX)
        .ok_or_else(|| anyhow!("that is not a crag core invite"))?;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let inv: Invite = serde_json::from_slice(&b64.decode(raw).context("the invite is damaged")?)
        .context("the invite is damaged")?;
    let core = crag_core::cores::normalise(&inv.core)?;
    if !inv.keys.contains_key(&0) {
        bail!("the invite carries no first key for {core}");
    }
    crag_core::cores::ensure(conn, &core)?;
    let remote = Remote {
        core: core.clone(),
        url: base(&inv.url),
        token: inv.token,
        label: inv.label,
        member: seal::secret_from_hex(&inv.member)?,
        owner: false,
        pulled: 0,
    };
    together(conn, |conn| {
        for (e, k) in &inv.keys {
            keep_key(conn, &core, *e, &seal::secret_from_hex(k)?)?;
        }
        store(conn, &remote)
    })?;
    sync(conn, &core)
}

/// Remove member `label` from core `core`: the server stops answering them,
/// and the core gets a new key that only the members who stay receive. What
/// they already pulled stays on their machine; nothing written from now on
/// can be opened with what they hold.
pub fn remove_member(conn: &Connection, core: &str, label: &str) -> Result<usize> {
    let core = crag_core::cores::normalise(core)?;
    let r =
        remote(conn, &core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    if !r.owner {
        bail!("only the machine that shared {core} removes members; ask its owner");
    }
    let v = call(
        ureq::post(&format!("{}/v1/revoke", r.url)),
        &r.token,
        Some(json!({ "core": core, "label": label })),
    )?;
    let removed = v["removed"].as_u64().unwrap_or(0) as usize;
    conn.execute(
        "DELETE FROM core_members WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    rotate(conn, &r)?;
    Ok(removed)
}

/// Make core `r`'s next key, leave it on the server sealed for each member
/// who stays, and keep it here. New entries are sealed with it from now on.
fn rotate(conn: &Connection, r: &Remote) -> Result<u32> {
    // Everything sealed with the old key goes first, so no machine is left
    // holding entries the server would refuse.
    sync(conn, &r.core)?;
    let next = keyring(conn, &r.core)?.current() + 1;
    let key = CoreKey::generate()?;
    let members: Vec<(String, String)> = conn
        .prepare("SELECT label, secret FROM core_members WHERE core = ?1 ORDER BY label")?
        .query_map([&r.core], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut envelopes = Vec::with_capacity(members.len());
    for (label, secret) in &members {
        let sealed = seal::wrap(&seal::secret_from_hex(secret)?, &r.core, label, next, &key)?;
        envelopes.push(json!({ "label": label, "blob": b64.encode(sealed) }));
    }
    call(
        ureq::post(&format!("{}/v1/rotate", r.url)),
        &r.token,
        Some(json!({ "core": r.core, "epoch": next, "envelopes": envelopes })),
    )?;
    keep_key(conn, &r.core, next, &key)?;
    Ok(next)
}

/// Take the keys the server holds for this machine that it does not have
/// yet, opening each with this machine's own secret.
fn fetch_keys(conn: &Connection, r: &Remote) -> Result<usize> {
    let v = call(
        ureq::get(&format!("{}/v1/keys", r.url)).query("core", &r.core),
        &r.token,
        None,
    )?;
    let have = secrets(conn, &r.core)?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut got = 0;
    for e in v["envelopes"].as_array().into_iter().flatten() {
        let epoch = e["epoch"].as_u64().unwrap_or(0) as u32;
        if have.contains_key(&epoch) {
            continue;
        }
        let sealed = b64.decode(e["blob"].as_str().unwrap_or_default())?;
        let key = seal::unwrap(&r.member, &r.core, &r.label, epoch, &sealed)
            .with_context(|| format!("key {epoch} of {} did not open for this machine", r.core))?;
        keep_key(conn, &r.core, epoch, &key)?;
        got += 1;
    }
    let current = v["epoch"].as_u64().unwrap_or(0) as u32;
    if !secrets(conn, &r.core)?.contains_key(&current) {
        bail!(
            "{} now uses key {current}, which was not left for this machine: it may have been removed from the core",
            r.core
        );
    }
    Ok(got)
}

/// Core `core`'s audit log on its server, oldest first. Owner only.
pub fn log(conn: &Connection, core: &str) -> Result<Vec<Value>> {
    let core = crag_core::cores::normalise(core)?;
    let r =
        remote(conn, &core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    let mut out = Vec::new();
    let mut after = 0i64;
    loop {
        let v = call(
            ureq::get(&format!("{}/v1/events", r.url))
                .query("core", &core)
                .query("after", &after.to_string()),
            &r.token,
            None,
        )?;
        let page = v["events"].as_array().cloned().unwrap_or_default();
        if page.is_empty() {
            break;
        }
        after = page.last().and_then(|e| e["id"].as_i64()).unwrap_or(after);
        out.extend(page);
    }
    Ok(out)
}

/// Delete core `core` on its server, and forget here where it was shared.
/// The notes stay on this machine, in the core. Owner only.
pub fn delete_remote(conn: &Connection, core: &str) -> Result<()> {
    let core = crag_core::cores::normalise(core)?;
    let r =
        remote(conn, &core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    if !r.owner {
        bail!("only the machine that shared {core} deletes it; ask its owner");
    }
    call(
        ureq::post(&format!("{}/v1/cores/delete", r.url)),
        &r.token,
        Some(json!({ "core": core })),
    )?;
    together(conn, |conn| {
        for table in ["core_remotes", "core_keys", "core_members", "core_sent"] {
            conn.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [&core])?;
        }
        Ok(())
    })
}

/// Pull, merge and push core `core` once.
pub fn sync(conn: &Connection, core: &str) -> Result<Synced> {
    let r = remote(conn, core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    let mut out = Synced {
        new_keys: fetch_keys(conn, &r)?,
        ..Default::default()
    };
    let key = keyring(conn, &r.core)?;
    let b64 = base64::engine::general_purpose::STANDARD;

    // Pull: everything after what this copy has seen, page by page.
    let mut after = r.pulled;
    let mut got: Vec<(String, Entry)> = Vec::new();
    loop {
        let v = call(
            ureq::get(&format!("{}/v1/pull", r.url))
                .query("core", &r.core)
                .query("after", &after.to_string()),
            &r.token,
            None,
        )?;
        for e in v["entries"].as_array().into_iter().flatten() {
            let sealed = b64.decode(e["blob"].as_str().unwrap_or_default())?;
            let text = key.open(&sealed)?;
            let entry: Entry = serde_json::from_str(&text)
                .context("an entry from the server is not one this crag reads")?;
            got.push((key.entry_id(&text), entry));
        }
        after = v["last"].as_i64().unwrap_or(after);
        if v["more"] != json!(true) {
            break;
        }
    }
    out.pulled = got.len();
    let only: Vec<Entry> = got.iter().map(|(_, e)| e.clone()).collect();
    out.merged = together(conn, |conn| {
        let merged = entries::merge(conn, &r.core, &only)?;
        for (id, e) in &got {
            sent_or_received(conn, &r.core, id, note_key(e).as_deref())?;
        }
        conn.execute(
            "UPDATE core_remotes SET pulled = ?2 WHERE core = ?1",
            params![r.core, after],
        )?;
        // Found from now on; the encoder reads them when it comes to them.
        crag_core::index::settle(conn)?;
        Ok(merged)
    })?;

    // Forget on the server the entries of notes deleted here.
    let forget: Vec<String> = conn
        .prepare(
            "SELECT s.entry_id FROM core_sent s JOIN note_deletions d ON d.key = s.note_key
              WHERE s.core = ?1",
        )?
        .query_map([&r.core], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if !forget.is_empty() {
        let v = call(
            ureq::post(&format!("{}/v1/forget", r.url)),
            &r.token,
            Some(json!({ "core": r.core, "ids": forget })),
        )?;
        out.forgotten = v["dropped"].as_u64().unwrap_or(0) as usize;
        let mut del =
            conn.prepare("UPDATE core_sent SET note_key = NULL WHERE core = ?1 AND entry_id = ?2")?;
        for id in &forget {
            del.execute(params![r.core, id])?;
        }
    }

    // Push: every entry of the core this copy has not sent or received.
    let mine = entries::of_core(conn, &r.core)?;
    let mut fresh: Vec<(String, String, Option<String>)> = Vec::new();
    let mut known = conn.prepare("SELECT 1 FROM core_sent WHERE core = ?1 AND entry_id = ?2")?;
    for e in &mine {
        let text = serde_json::to_string(e)?;
        let id = key.entry_id(&text);
        if known
            .query_row(params![r.core, id], |_| Ok(()))
            .optional()?
            .is_none()
        {
            fresh.push((id, text, note_key(e)));
        }
    }
    for batch in fresh.chunks(PUSH_BATCH) {
        let mut sent = Vec::with_capacity(batch.len());
        for (id, text, _) in batch {
            sent.push(json!({ "id": id, "blob": b64.encode(key.seal(text)?) }));
        }
        call(
            ureq::post(&format!("{}/v1/push", r.url)),
            &r.token,
            Some(json!({ "core": r.core, "entries": sent })),
        )?;
        together(conn, |conn| {
            for (id, _, nk) in batch {
                sent_or_received(conn, &r.core, id, nk.as_deref())?;
            }
            Ok(())
        })?;
        out.pushed += batch.len();
    }
    conn.execute(
        "UPDATE core_remotes SET synced_at = ?2 WHERE core = ?1",
        params![r.core, crag_core::store::stamp::utcnow_iso()],
    )?;
    Ok(out)
}

/// Entry `id` of core `core` is on the server and here.
fn sent_or_received(conn: &Connection, core: &str, id: &str, note: Option<&str>) -> Result<()> {
    conn.prepare_cached(
        "INSERT OR IGNORE INTO core_sent (core, entry_id, note_key) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![core, id, note])?;
    Ok(())
}

fn note_key(e: &Entry) -> Option<String> {
    match e {
        Entry::Note { key, .. } => Some(key.clone()),
        _ => None,
    }
}

/// Sync every shared core on this machine; one failing does not stop the rest.
pub fn sync_all(conn: &Connection) -> Vec<(String, Result<Synced>)> {
    match remotes(conn) {
        Ok(rs) => rs
            .into_iter()
            .map(|r| {
                let res = sync(conn, &r.core);
                (r.core, res)
            })
            .collect(),
        Err(e) => vec![("(all)".into(), Err(e))],
    }
}

/// Whether note `id` is in a core this machine shares.
pub(crate) fn is_shared(conn: &Connection, id: i64) -> bool {
    let core = crag_core::cores::of(conn, id).ok().flatten();
    let shared = |core: String| remote(conn, &core).ok().flatten();
    core.and_then(shared).is_some()
}

/// How long after the last sync a search finds the shared cores behind.
const BEHIND: Duration = Duration::from_secs(300);

/// The shared cores of this machine, kept in step beside a session's calls: on a
/// thread and a connection of their own, so that a slow or absent server never
/// holds up an answer.
pub(crate) struct InStep {
    db: PathBuf,
    /// When this session last asked for a sync. One that failed is not tried
    /// again at every search.
    asked: Option<Instant>,
    /// The thread, while there is one, and how it is told to sync.
    at_work: Option<(mpsc::Sender<Duration>, std::thread::JoinHandle<()>)>,
}

impl InStep {
    pub(crate) fn new(db: &Path) -> Self {
        InStep {
            db: db.to_path_buf(),
            asked: None,
            at_work: None,
        }
    }

    /// Whether some core was last synced [`BEHIND`] ago or longer.
    pub(crate) fn is_behind(&self, conn: &Connection) -> bool {
        let now = crag_core::store::stamp::now();
        let before = crag_core::store::stamp::iso(now.saturating_sub(BEHIND));
        self.asked.is_none_or(|at| at.elapsed() >= BEHIND)
            && conn
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM core_remotes WHERE COALESCE(synced_at, '') < ?1)",
                    [before],
                    |r| r.get(0),
                )
                .unwrap_or(false)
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
        let db = self.db.clone();
        let named = std::thread::Builder::new().name("crag-cores".into());
        let thread = named.spawn(move || keep_in_step(&db, &asked));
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

/// Sync whenever `asked` says so, until it is closed, or until this machine turns
/// out to share nothing.
fn keep_in_step(db: &Path, asked: &mpsc::Receiver<Duration>) {
    let mut over = false;
    while !over {
        let Ok(wait) = asked.recv() else { return };
        let due = Instant::now() + wait;
        // Another call only means the same sync carries more. A session that
        // ends does not wait for the burst to be over.
        loop {
            match asked.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    over = true;
                    break;
                }
            }
        }
        match sync_here(db) {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => eprintln!("crag: syncing cores: {e:#}"),
        }
    }
}

/// Sync every shared core of the ledger at `db` once. `false` when it shares
/// none, or is not there yet: then nothing was sent anywhere.
fn sync_here(db: &Path) -> Result<bool> {
    if !db.exists() {
        return Ok(false);
    }
    // An older ledger is not brought up to date for this: its first call is.
    let ledger = open::open(db, open::Who::Hook)?;
    if !ledger.ready || !ledger.keeps || remotes(&ledger.conn)?.is_empty() {
        return Ok(false);
    }
    let conn = &ledger.conn;
    let mut merged = 0;
    for (core, r) in sync_all(conn) {
        match r {
            Ok(s) => merged += s.merged.notes + s.merged.deletions,
            Err(e) => eprintln!("crag: syncing core {core}: {e:#}"),
        }
    }
    open::empty_log(conn, db, open::Who::Hook);
    if merged > 0 {
        // Notes from other machines are read by the encoder next.
        let _ = crate::tidy::start(db);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, story: &str) -> i64 {
        let id =
            crag_core::recall::save_note(conn, story, Some("p"), "decision", None, None).unwrap();
        crag_core::cores::put(conn, id, "alex/crag").unwrap();
        id
    }

    fn export(conn: &Connection) -> String {
        let mut out = Vec::new();
        entries::export(conn, "alex/crag", &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn words(conn: &Connection, like: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM insights WHERE content LIKE ?1",
            [format!("%{like}%")],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn two_machines_share_a_core_through_a_server_that_cannot_read_it() {
        let url = crate::serve::for_test("admin");
        let laptop = ledger();
        let desktop = ledger();
        note(&laptop, "written on the laptop");
        assert!(
            share(&laptop, "alex/crag", Some(&url), None).is_err(),
            "needs the admin token"
        );
        share(&laptop, "alex/crag", Some(&url), Some("admin")).unwrap();

        let invite_line = invite(&laptop, "alex/crag", "desktop").unwrap();
        join(&desktop, &invite_line).unwrap();
        assert_eq!(words(&desktop, "written on the laptop"), 1);

        note(&desktop, "written on the desktop");
        sync(&desktop, "alex/crag").unwrap();
        sync(&laptop, "alex/crag").unwrap();
        assert_eq!(words(&laptop, "written on the desktop"), 1);
        assert_eq!(export(&laptop), export(&desktop));

        // Both save at once, then both sync: nothing lost, both agree.
        note(&laptop, "laptop, same minute");
        note(&desktop, "desktop, same minute");
        sync(&laptop, "alex/crag").unwrap();
        sync(&desktop, "alex/crag").unwrap();
        sync(&laptop, "alex/crag").unwrap();
        assert_eq!(export(&laptop), export(&desktop));
        assert_eq!(words(&laptop, "same minute"), 2);

        // A deleted note leaves every copy and the server.
        let secret = note(&laptop, "the token is hunter2");
        sync(&laptop, "alex/crag").unwrap();
        sync(&desktop, "alex/crag").unwrap();
        assert_eq!(words(&desktop, "hunter2"), 1);
        entries::delete(&laptop, secret).unwrap();
        let s = sync(&laptop, "alex/crag").unwrap();
        assert_eq!(s.forgotten, 1);
        sync(&desktop, "alex/crag").unwrap();
        assert_eq!(words(&desktop, "hunter2"), 0);
        let late = ledger();
        join(&late, &invite(&laptop, "alex/crag", "late").unwrap()).unwrap();
        assert_eq!(
            words(&late, "hunter2"),
            0,
            "a later member never receives it"
        );
        assert_eq!(words(&late, "written on the desktop"), 1);

        // A removed member is refused, and the core gets a key they never see.
        let late_keys = keyring(&late, "alex/crag").unwrap();
        assert_eq!(remove_member(&laptop, "alex/crag", "late").unwrap(), 1);
        assert!(sync(&late, "alex/crag").is_err());
        assert_eq!(keyring(&laptop, "alex/crag").unwrap().current(), 1);
        let s = sync(&desktop, "alex/crag").unwrap();
        assert_eq!(s.new_keys, 1, "the member who stays receives the new key");

        note(&laptop, "written after late was removed");
        sync(&laptop, "alex/crag").unwrap();
        sync(&desktop, "alex/crag").unwrap();
        assert_eq!(words(&desktop, "after late was removed"), 1);
        assert_eq!(export(&laptop), export(&desktop));

        // Even with every blob the server holds, what late kept opens only
        // what was written before the removal.
        let d = remote(&desktop, "alex/crag").unwrap().unwrap();
        let all = call(
            ureq::get(&format!("{}/v1/pull", d.url))
                .query("core", "alex/crag")
                .query("after", "0"),
            &d.token,
            None,
        )
        .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD;
        let blobs: Vec<Vec<u8>> = all["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| b64.decode(e["blob"].as_str().unwrap()).unwrap())
            .collect();
        let after: Vec<&Vec<u8>> = blobs
            .iter()
            .filter(|b| seal::epoch_of(b) == Some(1))
            .collect();
        assert!(!after.is_empty());
        for b in after {
            assert!(
                late_keys.open(b).is_err(),
                "a removed member cannot open new entries"
            );
            assert!(keyring(&desktop, "alex/crag").unwrap().open(b).is_ok());
        }

        // An entry sealed with the old key is refused once the key changed.
        let stale = late_keys.seal("{}").unwrap();
        let refused = call(
            ureq::post(&format!("{}/v1/push", d.url)),
            &d.token,
            Some(json!({ "core": "alex/crag", "entries": [
                { "id": "0".repeat(32), "blob": b64.encode(stale) }
            ] })),
        );
        assert!(refused.unwrap_err().to_string().contains("key changed"));

        // A member invited after the change is given every key and reads all.
        let later = ledger();
        join(&later, &invite(&laptop, "alex/crag", "later").unwrap()).unwrap();
        assert_eq!(words(&later, "written on the laptop"), 1);
        assert_eq!(words(&later, "after late was removed"), 1);

        // A second removal makes key 2; desktop and later both receive it.
        remove_member(&laptop, "alex/crag", "later").unwrap();
        assert_eq!(sync(&desktop, "alex/crag").unwrap().new_keys, 1);
        assert!(sync(&later, "alex/crag").is_err());

        // The owner reads who did what, and deletes the core on the server.
        let actions: Vec<String> = log(&laptop, "alex/crag")
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap().to_string())
            .collect();
        assert!(actions.starts_with(&["created".to_string(), "invited".to_string()]));
        assert!(actions.contains(&"key changed".to_string()));
        assert!(
            log(&desktop, "alex/crag").is_err(),
            "a member does not read the log"
        );
        delete_remote(&laptop, "alex/crag").unwrap();
        assert!(
            sync(&desktop, "alex/crag").is_err(),
            "nothing left to sync with"
        );
        assert_eq!(
            words(&laptop, "written on the desktop"),
            1,
            "the notes stay here"
        );
    }

    #[test]
    fn a_label_already_in_use_is_refused() {
        let url = crate::serve::for_test("admin");
        let owner = ledger();
        note(&owner, "x");
        share(&owner, "alex/crag", Some(&url), Some("admin")).unwrap();
        invite(&owner, "alex/crag", "desktop").unwrap();
        assert!(invite(&owner, "alex/crag", "desktop").is_err());
    }

    #[test]
    fn an_invite_that_was_changed_or_is_not_one_is_refused() {
        let conn = ledger();
        assert!(join(&conn, "hello").is_err());
        assert!(join(&conn, "crag-core-invite:!!!").is_err());
    }
}
