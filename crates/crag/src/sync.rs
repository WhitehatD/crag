//! Syncing shared cores with the server they are shared through.
//!
//! One sync of a core: pull every sealed entry the server has after the last
//! one this copy saw, open each with the core's key and merge them; then seal
//! and push every entry of the core the server does not have from this copy.
//! Merging is order-free ([`crag_core::entries`]), so two machines syncing at
//! the same time cannot lose or overwrite anything. The network is used only
//! outside a database transaction, so a slow server never holds up a save.

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use crag_core::entries::{self, Entry};
use crag_core::seal::CoreKey;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The most entries sent in one push.
const PUSH_BATCH: usize = 500;

/// Where one shared core syncs.
#[derive(Debug, Clone)]
pub struct Remote {
    pub core: String,
    pub url: String,
    pub token: String,
    pub secret: [u8; 32],
    pub owner: bool,
    pub pulled: i64,
}

/// What an invite carries: everything another machine needs to join, the
/// core's key included. Whoever holds it can read the core.
#[derive(Serialize, Deserialize)]
struct Invite {
    url: String,
    core: String,
    token: String,
    secret: String,
}

const INVITE_PREFIX: &str = "crag-core-invite:";

/// What one sync did.
#[derive(Debug, Default)]
pub struct Synced {
    pub pulled: usize,
    pub merged: entries::Merged,
    pub pushed: usize,
    pub forgotten: usize,
}

pub fn remotes(conn: &Connection) -> Result<Vec<Remote>> {
    let mut stmt = conn.prepare(
        "SELECT core, url, token, secret, owner, pulled FROM core_remotes ORDER BY core",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (core, url, token, secret, owner, pulled) = row?;
        out.push(Remote {
            core,
            url,
            token,
            secret: secret_of(&secret)?,
            owner: owner != 0,
            pulled,
        });
    }
    Ok(out)
}

pub fn remote(conn: &Connection, core: &str) -> Result<Option<Remote>> {
    Ok(remotes(conn)?.into_iter().find(|r| r.core == core))
}

fn secret_of(hex: &str) -> Result<[u8; 32]> {
    if hex.len() != 64 {
        bail!("a core key is 64 hex characters");
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).context("a core key is hex")?;
    }
    Ok(out)
}

fn store(conn: &Connection, r: &Remote) -> Result<()> {
    conn.execute(
        "INSERT INTO core_remotes (core, url, token, secret, owner, pulled)
         VALUES (?1, ?2, ?3, ?4, ?5, 0)
         ON CONFLICT(core) DO UPDATE SET url = ?2, token = ?3, secret = ?4, owner = ?5",
        params![
            r.core,
            r.url,
            r.token,
            crag_core::identity::author::hex(&r.secret),
            r.owner as i64
        ],
    )?;
    Ok(())
}

fn base(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

fn call(req: ureq::Request, token: &str, body: Option<Value>) -> Result<Value> {
    let req = req
        .set("authorization", &format!("Bearer {token}"))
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

/// Share core `core` through the server at `url`: make it there, keep a new
/// key for it here, and send everything it holds.
pub fn share(conn: &Connection, core: &str, url: &str, admin: Option<&str>) -> Result<Synced> {
    let core = crag_core::cores::normalise(core)?;
    if !core.contains('/') {
        bail!("a shared core is named owner/name (for example alex/{core}): `crag core move` its notes into one first");
    }
    if remote(conn, &core)?.is_some() {
        bail!("{core} is already shared from this machine; `crag core sync` sends what is new");
    }
    crag_core::cores::ensure(conn, &core)?;
    let made = call(
        ureq::post(&format!("{}/v1/cores", base(url))),
        admin.unwrap_or(""),
        Some(
            json!({ "core": core, "label": crag_core::origin::this_machine().unwrap_or_else(|| "owner".into()) }),
        ),
    )?;
    let token = made["token"]
        .as_str()
        .ok_or_else(|| anyhow!("the server gave no token"))?
        .to_string();
    let r = Remote {
        core: core.clone(),
        url: base(url),
        token,
        secret: CoreKey::generate()?,
        owner: true,
        pulled: 0,
    };
    store(conn, &r)?;
    sync(conn, &core)
}

/// An invite for core `core` with member label `label`: a new member token
/// from the server, and this core's key, as one line to pass on by hand.
pub fn invite(conn: &Connection, core: &str, label: &str) -> Result<String> {
    let core = crag_core::cores::normalise(core)?;
    let r = remote(conn, &core)?.ok_or_else(|| {
        anyhow!("{core} is not shared from this machine: `crag core share` it first")
    })?;
    if !r.owner {
        bail!("only the machine that shared {core} invites; ask its owner");
    }
    let made = call(
        ureq::post(&format!("{}/v1/members", r.url)),
        &r.token,
        Some(json!({ "core": core, "label": label })),
    )?;
    let inv = Invite {
        url: r.url,
        core,
        token: made["token"].as_str().unwrap_or_default().to_string(),
        secret: crag_core::identity::author::hex(&r.secret),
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
    crag_core::cores::ensure(conn, &core)?;
    store(
        conn,
        &Remote {
            core: core.clone(),
            url: base(&inv.url),
            token: inv.token,
            secret: secret_of(&inv.secret)?,
            owner: false,
            pulled: 0,
        },
    )?;
    sync(conn, &core)
}

/// Stop member `label` from reaching core `core`.
pub fn remove_member(conn: &Connection, core: &str, label: &str) -> Result<usize> {
    let core = crag_core::cores::normalise(core)?;
    let r =
        remote(conn, &core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    let v = call(
        ureq::post(&format!("{}/v1/revoke", r.url)),
        &r.token,
        Some(json!({ "core": core, "label": label })),
    )?;
    Ok(v["removed"].as_u64().unwrap_or(0) as usize)
}

/// Pull, merge and push core `core` once.
pub fn sync(conn: &Connection, core: &str) -> Result<Synced> {
    let r = remote(conn, core)?.ok_or_else(|| anyhow!("{core} is not shared from this machine"))?;
    let key = CoreKey::from_secret(&r.secret);
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut out = Synced::default();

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
            let text = key.open(&r.core, &sealed)?;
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
    {
        let tx = conn.unchecked_transaction()?;
        let only: Vec<Entry> = got.iter().map(|(_, e)| e.clone()).collect();
        out.merged = entries::merge(&tx, &r.core, &only)?;
        for (id, e) in &got {
            tx.execute(
                "INSERT OR IGNORE INTO core_sent (core, entry_id, note_key) VALUES (?1, ?2, ?3)",
                params![r.core, id, note_key(e)],
            )?;
        }
        tx.execute(
            "UPDATE core_remotes SET pulled = ?2 WHERE core = ?1",
            params![r.core, after],
        )?;
        tx.commit()?;
    }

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
            sent.push(json!({ "id": id, "blob": b64.encode(key.seal(&r.core, text)?) }));
        }
        call(
            ureq::post(&format!("{}/v1/push", r.url)),
            &r.token,
            Some(json!({ "core": r.core, "entries": sent })),
        )?;
        let tx = conn.unchecked_transaction()?;
        for (id, _, nk) in batch {
            tx.execute(
                "INSERT OR IGNORE INTO core_sent (core, entry_id, note_key) VALUES (?1, ?2, ?3)",
                params![r.core, id, nk],
            )?;
        }
        tx.commit()?;
        out.pushed += batch.len();
    }
    conn.execute(
        "UPDATE core_remotes SET synced_at = ?2 WHERE core = ?1",
        params![r.core, crag_core::store::stamp::utcnow_iso()],
    )?;
    Ok(out)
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
            share(&laptop, "alex/crag", &url, None).is_err(),
            "needs the admin token"
        );
        share(&laptop, "alex/crag", &url, Some("admin")).unwrap();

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

        // A removed member is refused.
        assert_eq!(remove_member(&laptop, "alex/crag", "late").unwrap(), 1);
        assert!(sync(&late, "alex/crag").is_err());
        assert!(sync(&desktop, "alex/crag").is_ok());
    }

    #[test]
    fn an_invite_that_was_changed_or_is_not_one_is_refused() {
        let conn = ledger();
        assert!(join(&conn, "hello").is_err());
        assert!(join(&conn, "crag-core-invite:!!!").is_err());
    }
}
