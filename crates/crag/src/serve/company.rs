//! A company's own key: a second lock around the words of entries that are sealed
//! already (crag-keys). The key is in the company's own cloud account. Once they take
//! it away this server can pass on nothing of theirs, to anyone.
//!
//! Every entry has a data key of its own, which the company's key wraps. No data key
//! is kept: each time an entry is handed out the company's cloud is asked for it. So
//! what they take away is gone with the next request that their cloud refuses, and
//! turning it on again opens everything.
//!
//! Asking for the key is a request to another company's service. So it is done before
//! the database is asked for, or after, and never while somebody has it.
//!
//! A company's key is named in one of two ways:
//!
//! - By the account service, for the cores of an organization:
//!   `PUT /v1/admin/company-key { "org": ..., "key": { "aws": "arn:aws:kms:..." } }`.
//!   `"key": null` takes it off again. `GET /v1/admin/company-key?org=` says what is
//!   named and how many entries are still `waiting` to come under it: until that is 0
//!   the key before it has to work too.
//! - By whoever runs the server, in the file `CRAG_SERVE_COMPANY_KEYS`:
//!
//! ```toml
//! # For every core here that has none of its own below. Also google, azure and vault.
//! [all]
//! aws = "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab"
//!
//! # For one core, by its id. For all of an organization it is [org.ID].
//! [core.77c1e0...]
//! vault = { address = "https://vault.acme.example:8200", name = "crag-notes", token_file = "/run/vault/token" }
//! ```
//!
//! What the company allows this server in its cloud is in the README of crag-keys. It
//! can hold it to one core by its id, which is in every request.
//!
//! `GET /v1/destroyed?core=` gives a core's owner the signed record of each data key
//! that was destroyed when the words of an entry were deleted.

use super::{
    account, audit, bad, begin, failed, id_of, log, refuse, Answer, Caller, CoreRef, Did, Member,
    Refusal, Server, Setup, Told, Who, LOG_WAIT,
};
use crate::wire::Page;
use anyhow::{bail, Context, Result};
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Extension, Json, Router};
use crag_audit::{Action, Actor};
use crag_core::private_file;
use crag_core::store::{self, stamp};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::hex;
use crag_crypto::PublicKey;
use crag_keys::{
    AwsKms, AzureKeyVault, Chain, DekStore, EntryKeys, Error, Found, GoogleKms, Http, LocalKek,
    Place, Sanitised, Sealed, StoreError, TransitKey, Transport, VaultTransit,
};
use crag_record::seal::Envelope;
use crag_record::Id;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;

/// The signed records of the keys that were destroyed.
pub(super) const DESTROYED: &str = "/v1/destroyed";
/// How many requests one company's cloud has at once from here. A cloud that takes
/// connections and never answers holds up that many threads and no more.
const AT_ONCE: usize = 8;
/// How long a cloud that did not answer is left alone. Whoever asks meanwhile is told
/// at once.
const REST: Duration = Duration::from_secs(5);
/// How many bytes of entries one round of locking anew holds.
const ROUND: usize = 1 << 20;
/// How long after a round that could not be finished the next one is.
const AGAIN: Duration = Duration::from_secs(10 * 60);
/// The most records in one answer.
const RECORDS_MAX: usize = 1000;

type Env = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The keys companies have named, while the server runs.
#[derive(Default)]
pub(super) struct Company(Option<Keys>);

struct Keys {
    /// The folder the database is in.
    data: PathBuf,
    /// Signs the records of what was destroyed.
    signer: SigningKey,
    /// To hosts of the four providers, and to what whoever runs this server named.
    cloud: Arc<dyn Transport>,
    /// To an address that a company chose: never one inside this server's network.
    outside: Arc<dyn Transport>,
    aws: Arc<Chain>,
    env: Env,
    /// Whether any company ever named a key here. A server where none did asks the
    /// database nothing more than before.
    any: AtomicBool,
    /// By the number of each key.
    opened: Mutex<HashMap<u32, Arc<Customer>>>,
    /// Something is to be locked anew.
    named: Notify,
}

/// One key of a company, as this server uses it.
struct Customer {
    keys: EntryKeys,
    turns: Arc<Semaphore>,
    /// Since when its cloud does not answer.
    silent: Mutex<Option<Instant>>,
}

/// A key as it is kept in the database. None of it is secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum KeyName {
    Aws(String),
    Google(String),
    Azure(String),
    Vault(Vault),
    /// A file on this server. It protects nothing, and is for trying things out.
    Local(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vault {
    address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    namespace: Option<String>,
    #[serde(default = "transit")]
    mount: String,
    name: String,
    /// The file with the token, read before each request. Only whoever runs the
    /// server names one: a company's own is beside the database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_file: Option<PathBuf>,
    /// The certificates its server is checked with, in place of the public ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authority: Option<PathBuf>,
}

fn transit() -> String {
    "transit".into()
}

/// A key as the account service names it, for a company. It can name no file here.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Named {
    Aws(String),
    Google(String),
    Azure(String),
    Vault(NamedVault),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NamedVault {
    address: String,
    namespace: Option<String>,
    #[serde(default = "transit")]
    mount: String,
    name: String,
    token: String,
}

impl Named {
    /// The key, and what is secret of it.
    fn split(self) -> (KeyName, Option<String>) {
        match self {
            Named::Aws(key) => (KeyName::Aws(key), None),
            Named::Google(key) => (KeyName::Google(key), None),
            Named::Azure(key) => (KeyName::Azure(key), None),
            Named::Vault(NamedVault {
                address,
                namespace,
                mount,
                name,
                token,
            }) => {
                let vault = Vault {
                    address,
                    namespace,
                    mount,
                    name,
                    token_file: None,
                    authority: None,
                };
                (KeyName::Vault(vault), Some(token))
            }
        }
    }
}

/// What `CRAG_SERVE_COMPANY_KEYS` says.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    all: Option<KeyName>,
    #[serde(default)]
    org: BTreeMap<String, KeyName>,
    #[serde(default)]
    core: BTreeMap<String, KeyName>,
}

/// Whose cores a key is for, as `company_keys.whose` has it.
const ALL: &str = "all";

fn of_org(org: &str) -> String {
    format!("org {org}")
}

fn of_core(id: &str) -> String {
    format!("core {id}")
}

impl File {
    fn read(path: &Path) -> Result<File> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let file: File = toml::from_str(&text)
            .with_context(|| format!("{} is not a file of companies' keys", path.display()))?;
        for id in file.core.keys() {
            id.parse::<Id>().map_err(|_| {
                anyhow::anyhow!("{}: {id:?} is not the id of a core", path.display())
            })?;
        }
        Ok(file)
    }

    fn keys(self) -> BTreeMap<String, KeyName> {
        let orgs = self.org.into_iter().map(|(org, key)| (of_org(&org), key));
        let cores = self.core.into_iter().map(|(id, key)| (of_core(&id), key));
        let all = self.all.map(|key| (ALL.to_string(), key));
        orgs.chain(cores).chain(all).collect()
    }
}

impl Company {
    /// Makes the database say what the file says. A key that does not look like one
    /// stops the server here, and one that its cloud refuses does not: that is what a
    /// company who took it away wants.
    pub(super) fn open(setup: &Setup) -> Result<Company> {
        let http: Arc<dyn Transport> = Arc::new(Http::new());
        let outside = Arc::new(Http::new().public_only());
        let env = Arc::new(|name: &str| std::env::var(name).ok());
        let file = setup.setting("CRAG_SERVE_COMPANY_KEYS").map(PathBuf::from);
        Company::with(setup, file.as_deref(), http, outside, env)
    }

    fn with(
        setup: &Setup,
        file: Option<&Path>,
        cloud: Arc<dyn Transport>,
        outside: Arc<dyn Transport>,
        env: Env,
    ) -> Result<Company> {
        let chain_env = env.clone();
        let keys = Keys {
            data: setup.data.into(),
            signer: setup.key("destroyed")?,
            aws: Arc::new(Chain::with_env(cloud.clone(), move |name| chain_env(name))),
            cloud,
            outside,
            env,
            any: AtomicBool::new(false),
            opened: Mutex::default(),
            named: Notify::new(),
        };
        let path = setup.data.join("cores.db");
        let mut db =
            Connection::open(&path).with_context(|| format!("opening {}", path.display()))?;
        db.busy_timeout(Duration::from_secs(10))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        keys.follow(&tx, file)?;
        let any = tx.prepare("SELECT 1 FROM company_keys")?.exists([])?;
        tx.commit()?;
        keys.any.store(any, Ordering::Relaxed);
        Ok(Company(Some(keys)))
    }
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- The key of one entry, wrapped by the company's key number `version`. An
         -- entry with a row here has the locked text in `entries.payload`. It is apart
         -- for the same reason as `entry_keys`, and is left out of the same backups.
         CREATE TABLE IF NOT EXISTS entry_locks (
             seq         INTEGER PRIMARY KEY,
             version     INTEGER NOT NULL,
             wrapped_key BLOB    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_entry_locks ON entry_locks (version);
         -- Every key a company ever named here, by its number, which no other gets
         -- later. `whose` is `all`, `org ` and its id, or `core ` and its id. The one
         -- without `until` is the one they have now.
         CREATE TABLE IF NOT EXISTS company_keys (
             version   INTEGER PRIMARY KEY AUTOINCREMENT,
             whose     TEXT    NOT NULL,
             key       TEXT    NOT NULL,
             from_file INTEGER NOT NULL,
             since     TEXT    NOT NULL,
             until     TEXT
         );
         CREATE UNIQUE INDEX IF NOT EXISTS idx_company_keys
             ON company_keys (whose) WHERE until IS NULL;
         -- Entries whose words are gone and whose wrapped key goes next, and who asked.
         CREATE TABLE IF NOT EXISTS destroying (
             seq INTEGER PRIMARY KEY,
             by  TEXT    NOT NULL
         );
         -- The signed record of each wrapped key that was destroyed. It outlives the
         -- core.
         CREATE TABLE IF NOT EXISTS destroyed (
             id      INTEGER PRIMARY KEY AUTOINCREMENT,
             core_id TEXT    NOT NULL,
             entry   TEXT    NOT NULL,
             sealer  TEXT    NOT NULL,
             version INTEGER NOT NULL,
             record  TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_destroyed ON destroyed (core_id, id);",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route("/v1/admin/company-key", put(name_key).get(named_key))
        .route(DESTROYED, get(destroyed))
}

/// The words of an entry under the company's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Lock {
    pub(super) version: u32,
    pub(super) wrapped_key: Vec<u8>,
    /// What stands for the payload part after its start.
    pub(super) text: Vec<u8>,
}

/// An envelope as it is stored.
pub(super) struct ToStore {
    /// With a lock, only the start of its payload part is here.
    pub(super) envelope: Envelope,
    /// Of the whole payload part, when that is not in `envelope` any more.
    pub(super) payload_hash: Option<Vec<u8>>,
    /// `None` for a core whose company has no key, and an entry without words.
    pub(super) lock: Option<Lock>,
}

/// Where an entry belongs: what its lock is bound to.
struct Spot {
    core: String,
    entry: String,
    sealer: String,
    version: u32,
}

impl Spot {
    fn of(core: &[u8; 32], id: &Id, sealer: &[u8; 32], version: u32) -> Answer<Spot> {
        Ok(Spot {
            core: hex(core),
            entry: id.to_string(),
            sealer: PublicKey::from_bytes(sealer).map_err(failed)?.to_string(),
            version,
        })
    }

    fn place(&self) -> Place<'_> {
        Place {
            core: &self.core,
            entry: &self.entry,
            sealer: &self.sealer,
            version: self.version,
        }
    }
}

/// The key a core has now: of its own, of its organization, or of the whole server.
fn current(db: &Connection, core: CoreRef) -> Answer<Option<(u32, KeyName)>> {
    let org = account::org_of(db, core.n)?;
    let whose = [
        Some(of_core(&hex(core.id))),
        org.as_deref().map(of_org),
        Some(ALL.into()),
    ];
    let mut stmt = db.prepare_cached(
        "SELECT version, key FROM company_keys WHERE whose = ?1 AND until IS NULL",
    )?;
    for whose in whose.into_iter().flatten() {
        let row = stmt.query_row([whose], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)));
        if let Some((version, key)) = row.optional()? {
            return Ok(Some((version, serde_json::from_str(&key).map_err(failed)?)));
        }
    }
    Ok(None)
}

/// Any key that was ever named, by its number.
fn numbered(db: &Connection, version: u32) -> Answer<KeyName> {
    let sql = "SELECT key FROM company_keys WHERE version = ?1";
    let key: String = db
        .prepare_cached(sql)?
        .query_row([version], |r| r.get(0))
        .map_err(|why| failed(format!("company key {version}: {why}")))?;
    serde_json::from_str(&key).map_err(failed)
}

/// Stops what still runs for a request once nobody waits for it.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Customer {
    fn new(keys: EntryKeys) -> Customer {
        Customer {
            keys,
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            silent: Mutex::default(),
        }
    }

    fn no_answer(&self) -> Error {
        Error::Unavailable {
            key: "the company's key".into(),
            why: "its cloud did not answer in time".into(),
        }
    }

    /// Does `f` with each of these, a few at once, and gives what came of each in
    /// their order. It is all of them or none: the first that fails ends it.
    async fn each<T, R>(
        self: &Arc<Self>,
        work: Vec<T>,
        patience: Duration,
        f: impl Fn(&EntryKeys, T) -> std::result::Result<R, Error> + Send + Sync + 'static,
    ) -> std::result::Result<Vec<R>, Error>
    where
        T: Send + 'static,
        R: Send + 'static,
    {
        let silent = *self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        if silent.is_some_and(|since| since.elapsed() < REST) {
            return Err(self.no_answer());
        }
        let count = work.len();
        let queue = Arc::new(Mutex::new(work.into_iter().enumerate()));
        let stop = Stop(Arc::new(AtomicBool::new(false)));
        let f = Arc::new(f);
        let mut workers = JoinSet::new();
        for _ in 0..AT_ONCE.min(count) {
            let (customer, queue) = (self.clone(), queue.clone());
            let (stop, f) = (stop.0.clone(), f.clone());
            workers.spawn(async move {
                let turn = customer.turns.clone().acquire_owned().await;
                let done = tokio::task::spawn_blocking(move || {
                    let _turn = turn;
                    let mut done = Vec::new();
                    while !stop.load(Ordering::Relaxed) {
                        let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
                        let Some((at, one)) = next else { break };
                        match f(&customer.keys, one) {
                            Ok(one) => done.push((at, one)),
                            Err(why) => {
                                stop.store(true, Ordering::Relaxed);
                                return Err(why);
                            }
                        }
                    }
                    Ok(done)
                });
                done.await.map_err(|why| Error::Setup(why.to_string()))?
            });
        }
        let all = async {
            let mut all = Vec::with_capacity(count);
            while let Some(done) = workers.join_next().await {
                all.extend(done.map_err(|why| Error::Setup(why.to_string()))??);
            }
            Ok(all)
        };
        let done = tokio::time::timeout(patience, all).await;
        let done = done.unwrap_or_else(|_| Err(self.no_answer()));
        if matches!(done, Err(Error::Unavailable { .. })) {
            let mut silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
            *silent = Some(Instant::now());
        }
        let mut done: Vec<(usize, R)> = done?;
        if done.len() != count {
            return Err(self.no_answer());
        }
        done.sort_by_key(|(at, _)| *at);
        Ok(done.into_iter().map(|(_, one)| one).collect())
    }

    /// Asks for the key as for an entry, and keeps nothing: whether it may be used now.
    async fn try_it(
        self: &Arc<Self>,
        core: String,
        version: u32,
        patience: Duration,
    ) -> std::result::Result<(), Error> {
        let spot = Spot {
            core,
            entry: "try".into(),
            sealer: "crag serve".into(),
            version,
        };
        let ask = |keys: &EntryKeys, spot: Spot| {
            let sealed = keys.seal(&spot.place(), b"try", SystemTime::now())?;
            keys.open(&spot.place(), &sealed, SystemTime::now())
                .map(drop)
        };
        self.each(vec![spot], patience, ask).await.map(drop)
    }
}

impl Keys {
    /// The file with the token of a company's Vault.
    fn token_of(&self, version: u32) -> PathBuf {
        self.data.join(format!("company-{version}.token"))
    }

    fn make(&self, version: u32, key: &KeyName) -> std::result::Result<EntryKeys, Error> {
        let env = self.env.clone();
        let env = move |name: &str| env(name);
        // Nothing is kept: what a company takes away is gone with their cloud's next no.
        let keep = Duration::ZERO;
        let unread = |path: &Path, why: std::io::Error| {
            Error::Setup(format!("reading {}: {why}", path.display()))
        };
        Ok(match key {
            KeyName::Aws(arn) => {
                let key = AwsKms::new(arn, self.aws.clone(), self.cloud.clone())?;
                EntryKeys::new(key, keep)
            }
            KeyName::Google(name) => {
                EntryKeys::new(GoogleKms::new(name, self.cloud.clone(), env)?, keep)
            }
            KeyName::Azure(url) => {
                EntryKeys::new(AzureKeyVault::new(url, self.cloud.clone(), env)?, keep)
            }
            KeyName::Vault(vault) => {
                let is_ours = vault.token_file.is_some();
                let http: Arc<dyn Transport> = match &vault.authority {
                    Some(path) => {
                        let pem = std::fs::read(path).map_err(|why| unread(path, why))?;
                        let http = Http::trusting(&pem);
                        Arc::new(
                            http.map_err(|why| Error::Setup(format!("{}: {why}", path.display())))?,
                        )
                    }
                    None if is_ours => self.cloud.clone(),
                    None => self.outside.clone(),
                };
                let own = self.token_of(version);
                let file = vault.token_file.clone().unwrap_or(own);
                let transit = TransitKey {
                    address: &vault.address,
                    namespace: vault.namespace.as_deref(),
                    mount: &vault.mount,
                    name: &vault.name,
                };
                let token = move || {
                    let token = std::fs::read_to_string(&file).ok()?;
                    Some(token.trim().to_string())
                };
                EntryKeys::new(VaultTransit::new(transit, http, token)?, keep)
            }
            KeyName::Local(path) => EntryKeys::new(LocalKek::open_or_create(path)?, keep),
        })
    }

    fn customer(&self, version: u32, key: &KeyName) -> std::result::Result<Arc<Customer>, Error> {
        let mut opened = self.opened.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(customer) = opened.get(&version) {
            return Ok(customer.clone());
        }
        let customer = Arc::new(Customer::new(self.make(version, key)?));
        opened.insert(version, customer.clone());
        Ok(customer)
    }

    /// Makes the database say what the file says.
    fn follow(&self, tx: &Transaction, file: Option<&Path>) -> Result<()> {
        let mut had: BTreeMap<String, (KeyName, bool)> = BTreeMap::new();
        let mut stmt =
            tx.prepare("SELECT whose, key, from_file FROM company_keys WHERE until IS NULL")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let key = serde_json::from_str(&r.get::<_, String>(1)?)?;
            had.insert(r.get(0)?, (key, r.get(2)?));
        }
        let named = match file {
            Some(file) => File::read(file)?.keys(),
            // Without this the entries would lose their second lock because somebody
            // forgot a setting.
            None if had.values().any(|(_, from_file)| *from_file) => bail!(
                "this server has entries under keys that a file named, and \
                 CRAG_SERVE_COMPANY_KEYS is not set. Set it again. To take those keys off, \
                 give it an empty file"
            ),
            None => return Ok(()),
        };
        for (whose, (_, from_file)) in &had {
            if *from_file && !named.contains_key(whose) {
                end(tx, whose)?;
            }
        }
        for (whose, key) in named {
            // Its name has to look like one. Whether it works is for their cloud to say.
            self.make(0, &key)
                .with_context(|| format!("the key for {whose}"))?;
            if matches!(key, KeyName::Local(_)) {
                log(json!({
                    "event": "warning",
                    "why": format!(
                        "the key for {whose} is a file on this server. It protects nothing: \
                         it is only for trying things out"
                    ),
                }));
            }
            if had.get(&whose) == Some(&(key.clone(), true)) {
                continue;
            }
            end(tx, &whose)?;
            begin_key(tx, &whose, &key, true)?;
        }
        Ok(())
    }
}

fn end(tx: &Transaction, whose: &str) -> rusqlite::Result<usize> {
    tx.execute(
        "UPDATE company_keys SET until = ?2 WHERE whose = ?1 AND until IS NULL",
        params![whose, stamp::utcnow_iso()],
    )
}

fn begin_key(tx: &Transaction, whose: &str, key: &KeyName, from_file: bool) -> Result<u32> {
    tx.execute(
        "INSERT INTO company_keys (whose, key, from_file, since) VALUES (?1, ?2, ?3, ?4)",
        params![
            whose,
            serde_json::to_string(key)?,
            from_file,
            stamp::utcnow_iso()
        ],
    )?;
    Ok(u32::try_from(tx.last_insert_rowid())?)
}

/// What a member is told when their company's key cannot be asked, or said no. The rest
/// is for whoever runs this server, and a line of the feed for the company.
fn shut(s: &Server, member: &Member, what: Action, why: &Error) -> Refusal {
    log(json!({
        "event": "company key", "core": hex(&member.id), "why": why.to_string(),
    }));
    let reason = match why {
        Error::Refused { .. } => "the company's key was taken away",
        _ => "the company's key could not be asked",
    };
    audit::refused_for(s, member, what, reason);
    let name = &member.name;
    Refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        format!(
            "the key of {name} cannot be used now: the company that holds it took it away, or \
             its cloud does not answer. Nothing was passed on. What is on your computers stays \
             readable there"
        ),
    )
}

fn as_it_came(envelope: Envelope) -> ToStore {
    ToStore {
        envelope,
        payload_hash: None,
        lock: None,
    }
}

/// Locks what a member sent, with no database at hand. `sealer` is the key that
/// sealed all of it.
pub(super) async fn lock(
    s: &Server,
    member: &Member,
    sealer: &[u8; 32],
    envelopes: Vec<Envelope>,
) -> Answer<Vec<ToStore>> {
    let unlocked = |envelopes: Vec<Envelope>| envelopes.into_iter().map(as_it_came).collect();
    let Some(keys) = s.parts.company.0.as_ref().filter(|keys| keys.has_any()) else {
        return Ok(unlocked(envelopes));
    };
    let asks = member.clone();
    let Some((version, key)) = s.on_db(move |db| current(db, asks.core())).await? else {
        return Ok(unlocked(envelopes));
    };
    if envelopes.is_empty() {
        return Ok(vec![]);
    }
    let bytes = envelopes.iter().map(|e| u64::from(e.payload_len)).sum();
    let entries = envelopes.len() as u64;
    let shut = |why: Error| shut(s, member, Action::Push { entries, bytes }, &why);
    let customer = keys.customer(version, &key).map_err(shut)?;
    // One with no words has nothing to lock. When there is no other, the key is asked
    // all the same: what a company locks takes nothing and gives nothing.
    if envelopes.iter().all(|envelope| envelope.payload.is_empty()) {
        let core = hex(&member.id);
        let tried = customer.try_it(core, version, s.patience.work).await;
        tried.map_err(shut)?;
        return Ok(unlocked(envelopes));
    }
    let mut work = Vec::with_capacity(envelopes.len());
    for envelope in envelopes {
        let spot = Spot::of(&member.id, &envelope.id, sealer, version)?;
        work.push((spot, envelope));
    }
    let lock = |keys: &EntryKeys, (spot, mut envelope): (Spot, Envelope)| {
        if envelope.payload.is_empty() {
            return Ok(as_it_came(envelope));
        }
        let payload_hash = Some(envelope.payload_hash());
        let start = envelope.key_len().unwrap_or(0);
        let words = envelope.payload.split_off(start);
        let sealed = keys.seal(&spot.place(), &words, SystemTime::now())?;
        let lock = Lock {
            version: spot.version,
            wrapped_key: sealed.wrapped_key,
            text: sealed.text,
        };
        Ok(ToStore {
            envelope,
            payload_hash,
            lock: Some(lock),
        })
    };
    let done = customer.each(work, s.patience.work, lock).await;
    done.map_err(shut)
}

/// Keeps the lock of the entry that was stored as `seq`, in the same transaction.
pub(super) fn keep(tx: &Transaction, seq: i64, lock: &Lock) -> Answer<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO entry_locks (seq, version, wrapped_key) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![seq, lock.version, lock.wrapped_key])?;
    Ok(())
}

/// Forgets the lock of an entry that is stored anew.
pub(super) fn forget(tx: &Transaction, seq: i64) -> Answer<()> {
    tx.prepare_cached("DELETE FROM entry_locks WHERE seq = ?1")?
        .execute([seq])?;
    Ok(())
}

/// The words of an entry were dropped because somebody asked. If it was under a
/// company's key, its own key is destroyed next, and a signed record of that is kept
/// ([`finish_destroying`]): that cannot be done in here, because SQLite overwrites
/// nothing before the transaction ends.
pub(super) fn destroy(tx: &Transaction, seq: i64, by: &str) -> Answer<()> {
    tx.prepare_cached(
        "INSERT OR IGNORE INTO destroying (seq, by)
         SELECT seq, ?2 FROM entry_locks WHERE seq = ?1",
    )?
    .execute(params![seq, by])?;
    Ok(())
}

/// Unlocks a page before a member gets it, with no database at hand. Each entry that
/// `locked` names by its place in the page has the start of its payload part, and the
/// rest is under the lock. It is all of the page or none.
///
/// A page of a core that has a key is given out only after that key was asked, also
/// when nothing in the page is under it.
pub(super) async fn unlock(
    s: &Server,
    member: &Member,
    mut page: Page,
    locked: Vec<(usize, Lock)>,
) -> Answer<Page> {
    let entries = page.entries.len() as u64;
    let shut = |why: Error| shut(s, member, Action::Pull { entries }, &why);
    let keys = s.parts.company.0.as_ref().filter(|keys| keys.has_any());
    let keys = match keys {
        Some(keys) if entries > 0 => keys,
        _ if locked.is_empty() => return Ok(page),
        _ => return Err(shut(Error::Setup("this server has no keys".into()))),
    };
    let under: BTreeSet<u32> = locked.iter().map(|(_, lock)| lock.version).collect();
    let (asks, versions) = (member.clone(), under.clone());
    let (now, mut names) = s
        .on_db(move |db| {
            let now = current(db, asks.core())?;
            let names = versions.into_iter().map(|v| Ok((v, numbered(db, v)?)));
            Ok((now, names.collect::<Answer<BTreeMap<u32, KeyName>>>()?))
        })
        .await?;
    if let Some((version, key)) = now.filter(|(version, _)| !under.contains(version)) {
        let customer = keys.customer(version, &key).map_err(shut)?;
        let tried = customer.try_it(hex(&member.id), version, s.patience.work);
        tried.await.map_err(shut)?;
    }
    let mut work: BTreeMap<u32, Vec<(usize, Spot, Lock)>> = BTreeMap::new();
    for (at, lock) in locked {
        let (sealer, envelope) = &page.entries[at];
        let spot = Spot::of(&member.id, &envelope.id, sealer, lock.version)?;
        work.entry(lock.version).or_default().push((at, spot, lock));
    }
    for (version, work) in work {
        let key = names.remove(&version).expect("each was read");
        let customer = keys.customer(version, &key).map_err(shut)?;
        let open = |keys: &EntryKeys, (at, spot, lock): (usize, Spot, Lock)| {
            let sealed = Sealed {
                wrapped_key: lock.wrapped_key,
                text: lock.text,
            };
            let text = keys.open(&spot.place(), &sealed, SystemTime::now())?;
            Ok((at, text))
        };
        let opened = customer.each(work, s.patience.work, open).await;
        for (at, text) in opened.map_err(shut)? {
            page.entries[at].1.payload.extend_from_slice(text.expose());
        }
    }
    Ok(page)
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    if let Did::Deleted = told.did {
        for table in ["entry_locks", "destroying"] {
            tx.execute(
                &format!(
                    "DELETE FROM {table} WHERE seq IN (SELECT seq FROM entries WHERE core = ?1)"
                ),
                [told.core.n],
            )?;
        }
    }
    Ok(())
}

impl Keys {
    fn has_any(&self) -> bool {
        self.any.load(Ordering::Relaxed)
    }
}

// --- What is done beside answering

/// Brings what is stored under the key its core has now, and destroys the keys of
/// entries that were deleted, for as long as the server runs. What was left undone
/// when the server stopped comes first.
pub(super) async fn keep_up(s: Server) {
    let Some(keys) = &s.parts.company.0 else {
        return;
    };
    let mut changed = s.parts.changed.subscribe();
    let mut next = tokio::time::Instant::now();
    loop {
        finish_destroying(&s).await;
        if tokio::time::Instant::now() >= next {
            next += AGAIN;
            if let Err(why) = lock_anew(&s).await {
                log(json!({ "event": "failed", "why": why.1 }));
            }
            next = next.max(tokio::time::Instant::now() + Duration::from_secs(1));
        }
        tokio::select! {
            _ = changed.changed() => {}
            () = keys.named.notified() => next = tokio::time::Instant::now(),
            () = tokio::time::sleep_until(next) => {}
        }
    }
}

/// An entry that is not under the key its core has now.
struct Old {
    seq: i64,
    spot: Spot,
    /// What is stored after the start of its payload part.
    text: Vec<u8>,
    lock: Option<(u32, Vec<u8>)>,
}

/// What is to be done for one core in one round.
struct Round {
    now: Option<(u32, KeyName)>,
    /// The keys the entries are under.
    names: BTreeMap<u32, KeyName>,
    old: Vec<Old>,
}

/// The cores for which a key was ever named, by number, id and name.
fn cores_with_keys(db: &Connection) -> Answer<Vec<(i64, [u8; 32], String)>> {
    let mut stmt = db.prepare_cached(
        "SELECT c.n, c.id, c.name FROM cores c LEFT JOIN core_orgs o ON o.core = c.n
          WHERE EXISTS (SELECT 1 FROM company_keys k
                         WHERE k.whose IN ('all', 'org ' || o.org, 'core ' || lower(hex(c.id))))
          ORDER BY c.n",
    )?;
    let cores = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(cores.collect::<rusqlite::Result<_>>()?)
}

/// Entries with words that are not under key number `?2`, or are under one when that
/// is NULL.
const NOT_UNDER: &str = "e.core = ?1 AND e.payload IS NOT NULL AND l.version IS NOT ?2";

fn round(db: &Connection, core: CoreRef, after: i64) -> Answer<Round> {
    let now = current(db, core)?;
    let mut stmt = db.prepare_cached(&format!(
        "SELECT e.seq, e.id, m.key, e.payload, l.version, l.wrapped_key
           FROM entries e JOIN member_keys m ON m.k = e.sealer
           LEFT JOIN entry_locks l ON l.seq = e.seq
          WHERE {NOT_UNDER} AND e.seq > ?3 ORDER BY e.seq"
    ))?;
    let version = now.as_ref().map(|(version, _)| *version);
    let mut rows = stmt.query(params![core.n, version, after])?;
    let (mut old, mut size) = (Vec::new(), 0);
    let mut names = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let text: Vec<u8> = r.get(3)?;
        size += text.len();
        let lock = match r.get::<_, Option<u32>>(4)? {
            Some(version) => {
                if let std::collections::btree_map::Entry::Vacant(name) = names.entry(version) {
                    name.insert(numbered(db, version)?);
                }
                Some((version, r.get(5)?))
            }
            None => None,
        };
        let (id, sealer) = (Id(r.get(1)?), r.get(2)?);
        old.push(Old {
            seq: r.get(0)?,
            spot: Spot::of(core.id, &id, &sealer, 0)?,
            text,
            lock,
        });
        if size > ROUND || old.len() == RECORDS_MAX {
            break;
        }
    }
    Ok(Round { now, names, old })
}

/// Locks everything with the key its core has now that is under another or none, and
/// unlocks what no key is named for any more. A core whose keys cannot be used is
/// passed over: it is tried again later, and what it has stays as it is.
async fn lock_anew(s: &Server) -> Answer<()> {
    let Some(keys) = s.parts.company.0.as_ref().filter(|keys| keys.has_any()) else {
        return Ok(());
    };
    let cores = s.on_db(|db| cores_with_keys(db)).await?;
    for (n, id, name) in cores {
        let mut after = 0;
        loop {
            let asks = name.clone();
            let core = move |db: &mut Connection| {
                round(
                    db,
                    CoreRef {
                        n,
                        id: &id,
                        name: &asks,
                    },
                    after,
                )
            };
            let Round { now, names, old } = s.on_db(core).await?;
            let Some(last) = old.last() else { break };
            after = last.seq;
            match renew(s, keys, now, names, old).await {
                Ok(done) => {
                    let in_log = s.in_log.clone();
                    s.on_db(move |db| {
                        put_back(db, done)?;
                        in_log.store(true, Ordering::Relaxed);
                        Ok(())
                    })
                    .await?;
                }
                Err(why) => {
                    log(json!({
                        "event": "company key", "core": hex(&id), "why": why.to_string(),
                    }));
                    break;
                }
            }
        }
    }
    s.on_db(|db| spent(db)).await.map(|versions| {
        for version in versions {
            let _ = std::fs::remove_file(keys.token_of(version));
        }
    })
}

/// An entry as it was, and its text and its lock from now on.
type Renewed = (i64, Option<(u32, Vec<u8>)>, Vec<u8>, Option<(u32, Vec<u8>)>);

/// Opens each entry with the key it is under, and locks it with the one of now.
async fn renew(
    s: &Server,
    keys: &Keys,
    now: Option<(u32, KeyName)>,
    names: BTreeMap<u32, KeyName>,
    old: Vec<Old>,
) -> std::result::Result<Vec<Renewed>, Error> {
    let before = names
        .iter()
        .map(|(version, key)| Ok((*version, keys.customer(*version, key)?)));
    let before = before.collect::<std::result::Result<HashMap<_, _>, Error>>()?;
    let next = match &now {
        Some((version, key)) => Some((*version, keys.customer(*version, key)?)),
        None => None,
    };
    // Whose turns it takes: those of the key it goes to, or it leaves.
    let whose = next.as_ref().map(|(_, customer)| customer.clone());
    let whose = whose.or_else(|| before.values().next().cloned());
    let Some(whose) = whose else {
        return Ok(vec![]);
    };
    let work = move |_: &EntryKeys, old: Old| {
        let Old {
            seq,
            mut spot,
            text,
            lock,
        } = old;
        let time = SystemTime::now();
        let words = match &lock {
            None => text,
            Some((version, wrapped_key)) => {
                spot.version = *version;
                let sealed = Sealed {
                    wrapped_key: wrapped_key.clone(),
                    text,
                };
                let text = before[version].keys.open(&spot.place(), &sealed, time)?;
                text.expose().clone()
            }
        };
        let Some((version, customer)) = &next else {
            return Ok((seq, lock, words, None));
        };
        spot.version = *version;
        let sealed = customer.keys.seal(&spot.place(), &words, time)?;
        Ok((seq, lock, sealed.text, Some((*version, sealed.wrapped_key))))
    };
    whose.each(old, s.patience.work, work).await
}

/// Stores what [`renew`] made, where nothing happened to the entry meanwhile.
fn put_back(db: &mut Connection, renewed: Vec<Renewed>) -> Answer<()> {
    let tx = begin(db)?;
    for (seq, had, text, has) in renewed {
        let is = tx
            .prepare_cached("SELECT version, wrapped_key FROM entry_locks WHERE seq = ?1")?
            .query_row([seq], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if is != had {
            continue;
        }
        let sql = "UPDATE entries SET payload = ?2 WHERE seq = ?1 AND payload IS NOT NULL";
        if tx.prepare_cached(sql)?.execute(params![seq, text])? == 0 {
            continue;
        }
        forget(&tx, seq)?;
        if let Some((version, wrapped_key)) = has {
            let text = Vec::new();
            let lock = Lock {
                version,
                wrapped_key,
                text,
            };
            keep(&tx, seq, &lock)?;
        }
    }
    Ok(tx.commit()?)
}

/// The keys that nothing is under any more and that nobody has now.
fn spent(db: &Connection) -> Answer<Vec<u32>> {
    let mut stmt = db.prepare_cached(
        "SELECT version FROM company_keys k WHERE until IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM entry_locks l WHERE l.version = k.version)",
    )?;
    let versions = stmt.query_map([], |r| r.get(0))?;
    Ok(versions.collect::<rusqlite::Result<_>>()?)
}

/// The wrapped keys of this server, for [`EntryKeys::destroy`]. It holds the row that
/// is being destroyed.
struct Shredder<'a> {
    db: &'a mut Connection,
    seq: i64,
}

impl DekStore for Shredder<'_> {
    fn find(&mut self, _: &Place<'_>) -> std::result::Result<Found, StoreError> {
        let sql = "SELECT wrapped_key FROM entry_locks WHERE seq = ?1";
        let key = self
            .db
            .query_row(sql, [self.seq], |r| r.get(0))
            .optional()?;
        Ok(key.map_or(Found::Nothing, Found::Key))
    }

    fn destroy(
        &mut self,
        place: &Place<'_>,
        record: &Sanitised,
    ) -> std::result::Result<(), StoreError> {
        let tx = self.db.transaction()?;
        for table in ["entry_locks", "destroying"] {
            tx.execute(&format!("DELETE FROM {table} WHERE seq = ?1"), [self.seq])?;
        }
        tx.execute(
            "INSERT INTO destroyed (core_id, entry, sealer, version, record)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                place.core,
                place.entry,
                place.sealer,
                place.version,
                serde_json::to_string(record)?
            ],
        )?;
        tx.commit()?;
        // Until it is empty the write-ahead log can still hold the key.
        match store::empty_log(self.db, LOG_WAIT)? {
            true => Ok(()),
            false => Err("a reader keeps the key in the write-ahead log".into()),
        }
    }
}

/// Destroys the wrapped keys of what was just dropped, before whoever asked is
/// answered. The words are gone already, so what fails here is only written in the log:
/// [`keep_up`] does it again.
pub(super) async fn finish_destroying(s: &Server) {
    if let Err(why) = destroy_all(s).await {
        log(json!({ "event": "failed", "why": why.1 }));
    }
}

/// The core, the entry, who sealed it, and the number of the key it is under.
type Under = ([u8; 32], [u8; 32], [u8; 32], u32);

/// Destroys the wrapped key of every entry whose words were dropped, and keeps the
/// record of each. Their cloud is not asked.
async fn destroy_all(s: &Server) -> Answer<()> {
    if !s.parts.company.0.as_ref().is_some_and(Keys::has_any) {
        return Ok(());
    }
    loop {
        let (parts, in_log) = (s.parts.clone(), s.in_log.clone());
        let done = s.on_db(move |db| {
            let keys = parts.company.0.as_ref().expect("it was there");
            let next: Option<(i64, String)> = db
                .prepare_cached("SELECT seq, by FROM destroying ORDER BY seq LIMIT 1")?
                .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((seq, by)) = next else {
                return Ok(true);
            };
            let of: Option<Under> = db
                .query_row(
                    "SELECT c.id, e.id, m.key, l.version
                       FROM entries e JOIN cores c ON c.n = e.core
                       JOIN member_keys m ON m.k = e.sealer
                       JOIN entry_locks l ON l.seq = e.seq
                      WHERE e.seq = ?1",
                    [seq],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((core, id, sealer, version)) = of else {
                // It was stored anew meanwhile, and that key went with it.
                db.execute("DELETE FROM destroying WHERE seq = ?1", [seq])?;
                return Ok(false);
            };
            let spot = Spot::of(&core, &Id(id), &sealer, version)?;
            in_log.store(true, Ordering::Relaxed);
            let customer = numbered(db, version).and_then(|key| {
                let customer = keys.customer(version, &key);
                customer.map_err(failed)
            });
            let Ok(customer) = customer else {
                // Nobody can say any more which key it was under, so there is no
                // record of it. It goes all the same.
                for table in ["entry_locks", "destroying"] {
                    db.execute(&format!("DELETE FROM {table} WHERE seq = ?1"), [seq])?;
                }
                return Ok(false);
            };
            let (mut store, now) = (Shredder { db, seq }, SystemTime::now());
            let done = customer
                .keys
                .destroy(&mut store, &spot.place(), &by, &keys.signer, now);
            done.map_err(failed)?;
            Ok(false)
        });
        if done.await? {
            return Ok(());
        }
    }
}

// --- Naming a key, and what was destroyed

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Names {
    org: String,
    /// It has to be there: `null` takes a key off, and nothing is no answer.
    #[serde(deserialize_with = "Option::deserialize")]
    key: Option<Named>,
}

#[derive(Deserialize)]
struct WhichOrg {
    org: String,
}

/// How many entries of the cores that `whose` names are not under the key of now.
fn waiting(db: &Connection, org: &str) -> Answer<i64> {
    let mut stmt = db.prepare_cached(
        "SELECT c.n, c.id, c.name FROM cores c JOIN core_orgs o ON o.core = c.n WHERE o.org = ?1",
    )?;
    let cores = stmt.query_map([org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let cores: Vec<(i64, [u8; 32], String)> = cores.collect::<rusqlite::Result<_>>()?;
    let mut count = 0;
    for (n, id, name) in &cores {
        let now = current(db, CoreRef { n: *n, id, name })?;
        let sql = format!(
            "SELECT COUNT(*) FROM entries e LEFT JOIN entry_locks l ON l.seq = e.seq
              WHERE {NOT_UNDER}"
        );
        count += db
            .prepare_cached(&sql)?
            .query_row(params![n, now.map(|(version, _)| version)], |r| {
                r.get::<_, i64>(0)
            })?;
    }
    Ok(count)
}

/// What the account service is told of a company's key.
fn said_of(db: &Connection, org: &str) -> Answer<Value> {
    let row: Option<(u32, String, String)> = db
        .query_row(
            "SELECT version, key, since FROM company_keys WHERE whose = ?1 AND until IS NULL",
            [of_org(org)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let waiting = waiting(db, org)?;
    Ok(match row {
        Some((version, key, since)) => {
            let key: Value = serde_json::from_str(&key).map_err(failed)?;
            json!({ "key": key, "version": version, "since": since, "waiting": waiting })
        }
        None => json!({ "key": null, "waiting": waiting }),
    })
}

async fn named_key(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<WhichOrg>,
) -> Answer<Json<Value>> {
    account::admin(&caller)?;
    s.on_db(move |db| said_of(db, &q.org)).await.map(Json)
}

/// Names the key of a company, or takes it off. A key that does not work is not taken:
/// it is tried for each core the company has here, because its rules can name cores.
async fn name_key(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    account::admin(&caller)?;
    let (Names { org, key }, _held) = s.said::<Names>(&Who::the_operator(), req).await?;
    if org.trim().is_empty() || org.chars().any(char::is_control) {
        return Err(bad("a company's key is for an organization, by its id"));
    }
    let parts = s.parts.clone();
    let Some(keys) = &parts.company.0 else {
        return refuse(
            StatusCode::NOT_FOUND,
            "this server keeps no companies' keys",
        );
    };
    let whose = of_org(&org);
    let (key, token) = key.map(Named::split).unzip();
    let token = token.flatten();
    let asks = whose.clone();
    let of = org.clone();
    let (had, cores) = s
        .on_db(move |db| {
            let had: Option<(u32, String, bool)> = db
                .query_row(
                    "SELECT version, key, from_file FROM company_keys
                      WHERE whose = ?1 AND until IS NULL",
                    [asks],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let sql = "SELECT c.id FROM cores c JOIN core_orgs o ON o.core = c.n WHERE o.org = ?1";
            let mut stmt = db.prepare(sql)?;
            let cores = stmt.query_map([of], |r| r.get(0))?;
            Ok((had, cores.collect::<rusqlite::Result<Vec<[u8; 32]>>>()?))
        })
        .await?;
    if had.as_ref().is_some_and(|(.., from_file)| *from_file) {
        return refuse(
            StatusCode::CONFLICT,
            "the key of this organization is named in the server's own file",
        );
    }
    if let Some(key) = &key {
        try_key(&s, keys, key, token.as_deref(), &cores).await?;
    }
    s.on_db(move |db| {
        let keys = parts.company.0.as_ref().expect("it was there");
        let tx = begin(db)?;
        let text = key.as_ref().map(serde_json::to_string).transpose();
        let text = text.map_err(failed)?;
        let what = match (&key, had) {
            // The same one again: only its token can be another.
            (Some(_), Some((version, had, _))) if Some(&had) == text.as_ref() => {
                keep_token(keys, version, token.as_deref())?;
                None
            }
            (Some(key), _) => {
                end(&tx, &whose)?;
                let version = begin_key(&tx, &whose, key, false).map_err(failed)?;
                keep_token(keys, version, token.as_deref())?;
                let (provider, key_id) = named_in_the_log(key);
                Some(Action::CompanyKeySet {
                    whose: org.clone(),
                    provider: provider.into(),
                    key_id,
                    version,
                })
            }
            (None, Some(_)) => {
                end(&tx, &whose)?;
                let whose = org.clone();
                Some(Action::CompanyKeyRemove { whose })
            }
            (None, None) => None,
        };
        if let Some(what) = what {
            audit::write(&tx, None, Some(&org), Actor::Admin, what, None)?;
        }
        let said = said_of(&tx, &org)?;
        tx.commit()?;
        keys.any.store(true, Ordering::Relaxed);
        keys.named.notify_one();
        Ok(Json(said))
    })
    .await
}

/// A key's provider and its name there.
fn named_in_the_log(key: &KeyName) -> (&'static str, String) {
    match key {
        KeyName::Aws(key) => ("aws-kms", key.clone()),
        KeyName::Google(key) => ("google-cloud-kms", key.clone()),
        KeyName::Azure(key) => ("azure-key-vault", key.clone()),
        KeyName::Vault(vault) => {
            let Vault {
                address,
                mount,
                name,
                ..
            } = vault;
            ("vault-transit", format!("{address}/v1/{mount}/keys/{name}"))
        }
        KeyName::Local(path) => ("local-file", path.display().to_string()),
    }
}

fn keep_token(keys: &Keys, version: u32, token: Option<&str>) -> Answer<()> {
    let Some(token) = token else {
        return Ok(());
    };
    let path = keys.token_of(version);
    private_file::write(&path, token)
        .map(drop)
        .map_err(|why| failed(format!("writing {}: {why}", path.display())))
}

/// Whether their cloud lets this server use the key, for each of these cores.
async fn try_key(
    s: &Server,
    keys: &Keys,
    key: &KeyName,
    token: Option<&str>,
    cores: &[[u8; 32]],
) -> Answer<()> {
    let no = |why: Error| {
        let why = format!("this server cannot use that key, so nothing changed: {why}");
        refuse(StatusCode::UNPROCESSABLE_ENTITY, why)
    };
    // Its token is read from a file, so the one to try is put in one of its own.
    let number = u32::from_be_bytes(*crag_crypto::random::<4>().map_err(failed)?.expose());
    let version = number | 1 << 31;
    keep_token(keys, version, token)?;
    let made = keys.make(version, key);
    let tried = match made {
        Ok(made) => {
            let customer = Arc::new(Customer::new(made));
            let mut ids: Vec<String> = cores.iter().map(|id| hex(id)).collect();
            if ids.is_empty() {
                ids.push(hex(&[0; 32]));
            }
            let mut tried = Ok(());
            for id in ids {
                tried = customer.try_it(id, version, s.patience.work).await;
                if tried.is_err() {
                    break;
                }
            }
            tried
        }
        Err(why) => Err(why),
    };
    let _ = std::fs::remove_file(keys.token_of(version));
    tried.or_else(no)
}

#[derive(Deserialize)]
struct WhichRecords {
    core: String,
    after: Option<i64>,
}

/// The signed record of each key that was destroyed in a core, oldest first, and the
/// key they are signed with. For the core's owner, and the admin also after the core
/// is gone.
async fn destroyed(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<WhichRecords>,
) -> Answer<Json<Value>> {
    let core = id_of(&q.core)?;
    if !matches!(caller, Caller::Admin) {
        caller.owner(&core)?;
    }
    let Some(keys) = &s.parts.company.0 else {
        return refuse(
            StatusCode::NOT_FOUND,
            "this server keeps no companies' keys",
        );
    };
    let key = PublicKey::from_bytes(keys.signer.verifying_key().as_bytes()).map_err(failed)?;
    let in_log = s.in_log.clone();
    s.on_db(move |db| {
        // A record says that the key is gone, so it is given out once it is.
        if in_log.load(Ordering::Relaxed) && !store::empty_log(db, LOG_WAIT).map_err(failed)? {
            return refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                "what was destroyed is still being overwritten: ask again in a minute",
            );
        }
        let mut stmt = db.prepare_cached(
            "SELECT id, record FROM destroyed WHERE core_id = ?1 AND id > ?2 ORDER BY id LIMIT ?3",
        )?;
        let given = params![hex(&core), q.after.unwrap_or(0), RECORDS_MAX as i64];
        let rows = stmt.query_map(given, |r| Ok((r.get(0)?, r.get(1)?)))?;
        let rows: Vec<(i64, String)> = rows.collect::<rusqlite::Result<_>>()?;
        let last = rows.last().map(|(id, _)| *id);
        let records = rows.iter().map(|(_, record)| serde_json::from_str(record));
        let records: Vec<Value> = records.collect::<serde_json::Result<_>>().map_err(failed)?;
        Ok(Json(
            json!({ "key": key, "records": records, "last": last }),
        ))
    })
    .await
}

/// The clouds and the server the tests of all three parts of a company use, and the
/// tests of this one. No real cloud is asked: `Cloud` answers in the form that each of
/// the four documents.
#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{Bed, Ledger, OWNER};
    use super::super::{open_db, start, Parts, Patience, ADMIN, PATIENCE};
    use super::*;
    use crate::wire;
    use crag_aws::{Error as NoAnswer, Request as Asked, Response as Said};
    use crag_core::cores;
    use crag_core::record::{self, Install, NewNote};
    use crag_core::store::schema;
    use crag_crypto::encoding::{base64, base64url, unbase64, unbase64url};
    use crag_crypto::Message;
    use crag_record::seal::Form;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicUsize;

    pub(crate) const AWS: &str =
        "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";
    const OTHER_AWS: &str =
        "arn:aws:kms:us-east-1:111122223333:key/9999abcd-12ab-34cd-56ef-1234567890ab";
    const GOOGLE: &str = "projects/acme/locations/europe-west1/keyRings/crag/cryptoKeys/notes";
    const AZURE: &str = "https://acme.vault.azure.net/keys/crag-notes";
    /// The version of the key in Azure.
    const AZURE_VERSION: &str = "0123456789abcdef0123456789abcdef";
    const VAULT: &str = "https://vault.acme.example:8200";
    const VAULT_TOKEN: &str = "hvs.the-token-acme-gave";

    /// The four clouds, in memory. What each "wraps" is written down beside the key and
    /// the place it is for, so that only the same key and place open it.
    #[derive(Default)]
    pub(crate) struct Cloud {
        /// How often it was asked by what never connects inside this server's network.
        fenced: AtomicUsize,
        /// The keys that were taken away.
        off: Mutex<HashSet<String>>,
        /// How long it takes to not answer.
        hangs: Mutex<Option<Duration>>,
        asked: AtomicUsize,
        /// The cores it was asked for, as AWS writes them in the log of the key's owner.
        cores: Mutex<HashSet<String>>,
    }

    fn say(status: u16, body: Value) -> std::result::Result<Said, NoAnswer> {
        let body = body.to_string().into_bytes().into();
        Ok(Said { status, body })
    }

    fn header<'a>(asked: &'a Asked, name: &str) -> &'a str {
        let of = asked.headers.iter().find(|(of, _)| of == name);
        of.map_or("", |(_, value)| value.as_str())
    }

    fn wrap(key: &str, place: &str, value: &str) -> String {
        json!({ "key": key, "place": place, "value": value }).to_string()
    }

    /// What was wrapped, when this key wrapped it for this place.
    fn unwrap(key: &str, place: &str, made: Vec<u8>) -> Option<String> {
        let made: Value = serde_json::from_slice(&made).ok()?;
        let same = made["key"] == key && made["place"] == place;
        same.then(|| made["value"].as_str().unwrap().to_string())
    }

    impl Cloud {
        pub(crate) fn off(&self, key: &str) {
            self.off.lock().unwrap().insert(key.into());
        }

        pub(crate) fn on(&self, key: &str) {
            self.off.lock().unwrap().remove(key);
        }

        fn is_off(&self, key: &str) -> bool {
            self.off.lock().unwrap().contains(key)
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }

        fn aws(&self, asked: &Asked, body: &Value) -> std::result::Result<Said, NoAnswer> {
            let signed = header(asked, "Authorization");
            assert!(signed.contains("Credential=AKIDEXAMPLE/"));
            let key = body["KeyId"].as_str().unwrap();
            let place = &body["EncryptionContext"];
            let core = place["crag:core"].as_str().unwrap().to_string();
            self.cores.lock().unwrap().insert(core);
            if self.is_off(key) {
                let why = format!("{key} is disabled.");
                return say(
                    400,
                    json!({ "__type": "DisabledException", "message": why }),
                );
            }
            let place = place.to_string();
            if header(asked, "X-Amz-Target") == "TrentService.Encrypt" {
                let made = wrap(key, &place, body["Plaintext"].as_str().unwrap());
                let made = base64(made.as_bytes());
                return say(200, json!({ "CiphertextBlob": made, "KeyId": key }));
            }
            let made = unbase64(body["CiphertextBlob"].as_str().unwrap()).unwrap();
            match unwrap(key, &place, made) {
                Some(plain) => say(200, json!({ "Plaintext": plain, "KeyId": key })),
                None => say(400, json!({ "__type": "InvalidCiphertextException" })),
            }
        }

        fn google(&self, asked: &Asked, body: &Value) -> std::result::Result<Said, NoAnswer> {
            let own = "Bearer ya29.the-machines-own";
            assert_eq!(header(asked, "Authorization"), own);
            let start = "https://cloudkms.googleapis.com/v1/";
            let rest = asked.url.strip_prefix(start).unwrap();
            let (key, action) = rest.rsplit_once(':').unwrap();
            if self.is_off(key) {
                let why = json!({ "status": "FAILED_PRECONDITION", "message": "DISABLED" });
                return say(400, json!({ "error": why }));
            }
            let place = body["additionalAuthenticatedData"].as_str().unwrap();
            if action == "encrypt" {
                let made = wrap(key, place, body["plaintext"].as_str().unwrap());
                return say(200, json!({ "ciphertext": base64(made.as_bytes()) }));
            }
            let made = unbase64(body["ciphertext"].as_str().unwrap()).unwrap();
            match unwrap(key, place, made) {
                Some(plain) => say(200, json!({ "plaintext": plain })),
                None => say(400, json!({ "error": { "status": "INVALID_ARGUMENT" } })),
            }
        }

        fn azure(&self, asked: &Asked, body: &Value) -> std::result::Result<Said, NoAnswer> {
            assert_eq!(header(asked, "Authorization"), "Bearer the-identitys-own");
            if self.is_off(AZURE) {
                let why = json!({ "code": "Forbidden", "message": "The key is not enabled." });
                return say(403, json!({ "error": why }));
            }
            let value = body["value"].as_str().unwrap();
            let rest = asked.url.strip_prefix(AZURE).unwrap();
            if rest.starts_with("/wrapkey?") {
                let made = base64url(wrap(AZURE, "", value).as_bytes());
                let kid = format!("{AZURE}/{AZURE_VERSION}");
                return say(200, json!({ "kid": kid, "value": made }));
            }
            assert!(rest.starts_with(&format!("/{AZURE_VERSION}/unwrapkey?")));
            let plain = unwrap(AZURE, "", unbase64url(value).unwrap()).unwrap();
            say(200, json!({ "value": plain }))
        }

        fn vault(&self, asked: &Asked, body: &Value) -> std::result::Result<Said, NoAnswer> {
            let start = format!("{VAULT}/v1/transit/");
            let rest = asked.url.strip_prefix(&start).unwrap();
            let (action, key) = rest.split_once('/').unwrap();
            if self.is_off(VAULT) || header(asked, "X-Vault-Token") != VAULT_TOKEN {
                return say(403, json!({ "errors": ["permission denied"] }));
            }
            let place = body["associated_data"].as_str().unwrap();
            if action == "encrypt" {
                let made = wrap(key, place, body["plaintext"].as_str().unwrap());
                let made = format!("vault:v1:{}", base64(made.as_bytes()));
                return say(200, json!({ "data": { "ciphertext": made } }));
            }
            let made = body["ciphertext"].as_str().unwrap();
            let made = made.strip_prefix("vault:v1:").unwrap();
            match unwrap(key, place, unbase64(made).unwrap()) {
                Some(plain) => say(200, json!({ "data": { "plaintext": plain } })),
                None => say(400, json!({ "errors": ["invalid ciphertext"] })),
            }
        }
    }

    impl Transport for Cloud {
        fn send(&self, asked: &Asked) -> std::result::Result<Said, NoAnswer> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let hangs = *self.hangs.lock().unwrap();
            if let Some(hangs) = hangs {
                std::thread::sleep(hangs);
                return Err(NoAnswer::Http("nobody answered".into()));
            }
            let body: Value = serde_json::from_slice(&asked.body).unwrap();
            match &asked.url {
                url if url.starts_with("https://kms.") => self.aws(asked, &body),
                url if url.starts_with("https://cloudkms.") => self.google(asked, &body),
                url if url.starts_with(AZURE) => self.azure(asked, &body),
                _ => self.vault(asked, &body),
            }
        }
    }

    /// What an address that a company chose is asked through.
    struct Fence(Arc<Cloud>);

    impl Transport for Fence {
        fn send(&self, asked: &Asked) -> std::result::Result<Said, NoAnswer> {
            self.0.fenced.fetch_add(1, Ordering::SeqCst);
            self.0.send(asked)
        }
    }

    /// How a server is started.
    #[derive(Clone, Copy)]
    pub(crate) struct How<'a> {
        /// What `CRAG_SERVE_COMPANY_KEYS` has.
        pub(crate) file: Option<&'a str>,
        /// Where its account service is.
        pub(crate) accounts: Option<&'a str>,
        /// Whether it does what it does beside answering.
        pub(crate) keeps_up: bool,
        pub(in crate::serve) patience: Patience,
    }

    pub(crate) const USUAL: How<'static> = How {
        file: None,
        accounts: None,
        keeps_up: true,
        patience: PATIENCE,
    };

    /// A company's core on a server that works with an account service, and their cloud.
    /// Sarah made it, for the organization `acme`.
    pub(in crate::serve) struct Office {
        pub(in crate::serve) bed: Bed,
        pub(in crate::serve) cloud: Arc<Cloud>,
        pub(in crate::serve) server: Server,
        /// The account service signs with it.
        service: SigningKey,
    }

    /// A server over the database in this folder.
    fn serve(
        dir: &Path,
        cloud: &Arc<Cloud>,
        service: &SigningKey,
        how: How,
    ) -> Result<(Server, String)> {
        let setup = Setup {
            data: dir,
            url: None,
            admin: Some(ADMIN),
        };
        let conn = open_db(&dir.join("cores.db"))?;
        let file = how.file.map(|text| {
            let file = dir.join("keys.toml");
            std::fs::write(&file, text).unwrap();
            file
        });
        let env: Env = Arc::new(|name: &str| {
            let value = match name {
                "AWS_ACCESS_KEY_ID" => "AKIDEXAMPLE",
                "AWS_SECRET_ACCESS_KEY" => "s3cret",
                "GOOGLE_OAUTH_ACCESS_TOKEN" => "ya29.the-machines-own",
                "AZURE_KEY_VAULT_TOKEN" => "the-identitys-own",
                _ => return None,
            };
            Some(value.to_string())
        });
        let fence = Arc::new(Fence(cloud.clone()));
        let parts = Parts {
            company: Company::with(&setup, file.as_deref(), cloud.clone(), fence, env)?,
            account: how.accounts.map(account::for_test).unwrap_or_default(),
            ..Parts::default()
        };
        let key = Some(service.verifying_key());
        let server = Server {
            parts: Arc::new(parts),
            patience: how.patience,
            ..Server::new(conn, Some(ADMIN.into()), key, None)
        };
        let url = start(server.clone());
        if how.keeps_up {
            let server = server.clone();
            std::thread::spawn(move || {
                let mut rt = tokio::runtime::Builder::new_current_thread();
                rt.enable_all().build().unwrap().block_on(async move {
                    super::super::keep_up(&server);
                    std::future::pending::<()>().await;
                });
            });
        }
        Ok((server, url))
    }

    fn folder(name: &str) -> PathBuf {
        let name = format!("crag-company-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    impl Office {
        pub(in crate::serve) fn new(name: &str) -> Office {
            Office::with(name, USUAL)
        }

        pub(in crate::serve) fn with(name: &str, how: How) -> Office {
            let dir = folder(name);
            let (cloud, service) = (Arc::default(), SigningKey::generate().unwrap());
            let (server, url) = serve(&dir, &cloud, &service, how).unwrap();
            let bed = Bed {
                db: Connection::open(dir.join("cores.db")).unwrap(),
                ana: Ledger::new(1, "acme/backend"),
                url,
                dir,
            };
            bed.db.busy_timeout(Duration::from_secs(10)).unwrap();
            let office = Office {
                bed,
                cloud,
                server,
                service,
            };
            let made = office.make(&office.bed.ana, OWNER, "sarah", Some("acme"), 0);
            assert_eq!(made, (200, json!({})));
            office.bed.registers(OWNER, &office.bed.ana.sealer());
            office
        }

        /// The same server, started again.
        pub(in crate::serve) fn again(&mut self, how: How) -> Result<()> {
            let (server, url) = serve(&self.bed.dir, &self.cloud, &self.service, how)?;
            (self.server, self.bed.url) = (server, url);
            Ok(())
        }

        /// Puts a core on the server for an account, with a grant that was signed so
        /// many seconds ago.
        pub(in crate::serve) fn make(
            &self,
            of: &Ledger,
            token: &str,
            account: &str,
            org: Option<&str>,
            ago: i64,
        ) -> (u16, Value) {
            let share = of.share(token, &self.bed.url);
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let mut grant = json!({
                "aud": "crag-cores", "core": share.name, "account": account,
                "quota_bytes": 0, "iat": now - ago, "exp": now + 300,
            });
            if let Some(org) = org {
                grant["org"] = org.into();
            }
            let grant = serde_json::to_vec(&grant).unwrap();
            let signature = self.service.sign(Message::external(&grant));
            let grant = format!("Grant {}.{}", base64url(&grant), base64url(&signature));
            let url = format!("{}/v2/cores", self.bed.url);
            let sent = ureq::post(&url).set("authorization", &grant);
            answer(sent.send_json(serde_json::to_value(share).unwrap()))
        }

        pub(in crate::serve) fn name_key(&self, token: &str, key: Value) -> (u16, Value) {
            let url = format!("{}/v1/admin/company-key", self.bed.url);
            let req = ureq::put(&url).set("authorization", &format!("Bearer {token}"));
            answer(req.send_json(json!({ "org": "acme", "key": key })))
        }

        fn waiting(&self) -> i64 {
            let asked = [("org", "acme")];
            let said = self.bed.get("/v1/admin/company-key", ADMIN, &asked);
            assert_eq!(said.0, 200, "{said:?}");
            said.1["waiting"].as_i64().unwrap()
        }

        /// Saves a note and sends it as ana.
        pub(in crate::serve) fn says(&self, story: &str) -> Envelope {
            let ana = &self.bed.ana;
            let before = ana.last();
            ana.note(story);
            let sealed = ana.sealed(before, 0).pop().unwrap();
            let one = std::slice::from_ref(&sealed);
            let sent = self.bed.push(OWNER, &ana.sealer(), one);
            assert_eq!(sent.0, 200, "{sent:?}");
            sealed
        }

        /// Everything ana's core has, as the server gives it to a member.
        pub(in crate::serve) fn all(&self, token: &str) -> Vec<Envelope> {
            let page = self.bed.page(token, 0);
            page.entries.into_iter().map(|(_, sealed)| sealed).collect()
        }

        pub(in crate::serve) fn pulls(&self, token: &str) -> (u16, Value) {
            self.bed.get("/v2/pull", token, &[])
        }

        /// Has the words of an entry dropped.
        pub(in crate::serve) fn forgets(&self, token: &str, sealed: &Envelope) -> (u16, Value) {
            let body = wire::Forget {
                core: self.bed.ana.id.0,
                ids: vec![wire::EntryId(sealed.id.0)],
            };
            self.bed.post("/v2/forget", token, &body)
        }

        /// The number of the key each entry with words is under.
        fn versions(&self) -> Vec<Option<u32>> {
            let sql = "SELECT l.version FROM entries e LEFT JOIN entry_locks l USING (seq)
                        WHERE e.payload IS NOT NULL ORDER BY e.seq";
            let mut stmt = self.bed.db.prepare(sql).unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        }

        fn records(&self, token: &str) -> (u16, Value) {
            self.bed.get("/v1/destroyed", token, &[])
        }
    }

    pub(crate) fn answer(done: std::result::Result<ureq::Response, ureq::Error>) -> (u16, Value) {
        let reply = match done {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
            Err(why) => panic!("{why}"),
        };
        (reply.status(), reply.into_json().unwrap_or_default())
    }

    /// Waits for what the server does beside answering.
    pub(crate) fn until(what: &str, is_so: impl Fn() -> bool) {
        let start = Instant::now();
        while !is_so() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn why(said: &(u16, Value)) -> &str {
        said.1["error"].as_str().unwrap_or_default()
    }

    fn vault() -> Value {
        json!({ "vault": { "address": VAULT, "name": "crag-notes", "token": VAULT_TOKEN } })
    }

    /// The table on the page for companies, cloud by cloud: they take their key away,
    /// and nothing goes out to anyone. They put it back, and everything is there.
    #[test]
    fn a_company_that_takes_its_key_away_locks_every_note_and_opens_them_again() {
        for (name, key, off) in [
            ("aws", json!({ "aws": AWS }), AWS),
            ("google", json!({ "google": GOOGLE }), GOOGLE),
            ("azure", json!({ "azure": AZURE }), AZURE),
            ("vault", vault(), VAULT),
        ] {
            let office = Office::new(name);
            let named = office.name_key(ADMIN, key);
            assert_eq!(
                (named.0, &named.1["version"]),
                (200, &json!(1)),
                "{named:?}"
            );
            let bed = &office.bed;
            bed.member("josh", 2);
            let sealed = office.says("Prices include tax.");

            // It is locked once more: what came is nowhere on this server's disk.
            let words = &sealed.payload[33..];
            assert!(!bed.has_on_disk(words), "{name}");
            assert!(bed.has_on_disk(&sealed.header));
            assert_eq!(office.versions(), [Some(1)]);
            // A member gets exactly what was sent, and never notices.
            for token in [OWNER, "josh"] {
                assert_eq!(office.all(token), std::slice::from_ref(&sealed), "{name}");
            }

            office.cloud.off(off);
            for token in [OWNER, "josh"] {
                let refused = office.pulls(token);
                assert_eq!(refused.0, 503, "{name}: {refused:?}");
                let said = why(&refused);
                assert!(said.starts_with("the key of acme/backend cannot be used now"));
                assert!(said.contains("readable there"), "{said}");
            }
            let before = bed.ana.last();
            bed.ana.note("Refunds go to store credit after 30 days.");
            let next = bed.ana.sealed(before, 0);
            let refused = bed.push(OWNER, &bed.ana.sealer(), &next);
            assert_eq!(refused.0, 503, "nothing goes in that they could not lock");
            assert_eq!(bed.one("SELECT COUNT(*) FROM entries"), 1);

            office.cloud.on(off);
            assert_eq!(office.all("josh"), std::slice::from_ref(&sealed), "{name}");
            assert_eq!(bed.push(OWNER, &bed.ana.sealer(), &next).0, 200);
            assert_eq!(office.all("josh"), [vec![sealed], next].concat());
            bed.assert_counted();
        }
    }

    /// Nothing is kept from one request to the next, so their cloud's no counts at once,
    /// and the log their cloud keeps has every time a note went out.
    #[test]
    fn their_cloud_is_asked_each_time_a_note_goes_out_and_for_no_other_core() {
        let office = Office::new("each-time");
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        office.says("one");
        office.says("two");
        let before = office.cloud.asked();
        office.all(OWNER);
        office.all(OWNER);
        assert_eq!(office.cloud.asked(), before + 4);
        // The core's id is in each request, so the key's own rules can hold this server
        // to that core.
        let cores = office.cloud.cores.lock().unwrap().clone();
        assert_eq!(cores, HashSet::from([office.bed.ana.id.to_string()]));

        // A core of somebody else goes on without it.
        let theirs = Ledger::new(7, "josh/notes");
        let token = "the token josh made";
        assert_eq!(office.make(&theirs, token, "josh", None, 0).0, 200);
        office.cloud.off(AWS);
        let url = format!("{}/v2/pull", office.bed.url);
        let req = ureq::get(&url).query("core", &theirs.id.to_string());
        let req = req.set("authorization", &format!("Bearer {token}"));
        assert_eq!(req.call().unwrap().status(), 200);
        assert_eq!(office.pulls(OWNER).0, 503);
    }

    /// Who may write, what is deleted and what relates to what has no words of a note.
    /// It is not given out either, and nothing is asked when there is nothing to give.
    #[test]
    fn a_page_without_a_note_waits_for_the_key_too() {
        let office = Office::new("no-words");
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        let bed = &office.bed;
        let genesis = &bed.ana.sealed(0, 0)[..1];
        assert_eq!(genesis[0].payload_len, 0);
        assert_eq!(bed.push(OWNER, &bed.ana.sealer(), genesis).0, 200);
        assert_eq!(office.all(OWNER), genesis);
        office.cloud.off(AWS);
        assert_eq!(office.pulls(OWNER).0, 503);
        let other = bed.key(9);
        bed.registers(OWNER, &other);
        let entry = bed.ana.entries(0).remove(0).1;
        let again = other.seal(&entry, 0, &[4; 32]).unwrap();
        assert_eq!(bed.push(OWNER, &other, &[again]).0, 503);

        let asked = office.cloud.asked();
        let last = bed.one("SELECT MAX(seq) FROM entries").to_string();
        assert_eq!(bed.get("/v2/pull", OWNER, &[("after", &last)]).0, 200);
        assert_eq!(
            office.cloud.asked(),
            asked,
            "a device asks every few minutes"
        );
    }

    /// What was here before comes under their key, then under the next one they name,
    /// and out from under it when they want none. The one before has to work until then.
    #[test]
    fn everything_moves_to_the_key_they_name_now() {
        let office = Office::new("moves");
        let sent = ["one", "two", "three"].map(|story| office.says(story));
        let on_disk = |sealed: &Envelope| office.bed.has_on_disk(&sealed.payload[33..]);
        assert!(sent.iter().all(on_disk));
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        until("the first key", || office.waiting() == 0);
        assert_eq!(office.versions(), [Some(1); 3]);
        assert_eq!(office.all(OWNER), sent);
        until("what it was before is overwritten", || {
            office.pulls(OWNER);
            !sent.iter().any(on_disk)
        });

        // They take the first away before the entries have moved: they stay as they are.
        office.cloud.off(AWS);
        assert_eq!(office.name_key(ADMIN, json!({ "aws": OTHER_AWS })).0, 200);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!((office.waiting(), office.pulls(OWNER).0), (3, 503));
        assert_eq!(office.versions(), [Some(1); 3]);
        office.cloud.on(AWS);
        let keys = office.server.parts.company.0.as_ref().unwrap();
        keys.named.notify_one();
        until("the second key", || office.waiting() == 0);
        office.cloud.off(AWS);
        assert_eq!(office.versions(), [Some(2); 3]);
        assert_eq!(office.all(OWNER), sent);
        // The same one again is no new one.
        let again = office.name_key(ADMIN, json!({ "aws": OTHER_AWS }));
        assert_eq!((again.0, &again.1["version"]), (200, &json!(2)));

        let none = office.name_key(ADMIN, Value::Null);
        assert_eq!((none.0, &none.1["key"]), (200, &Value::Null));
        until("no key", || office.waiting() == 0);
        office.cloud.off(OTHER_AWS);
        assert_eq!(office.versions(), [None; 3]);
        assert_eq!(office.all(OWNER), sent);
        office.bed.assert_counted();
    }

    #[test]
    fn a_key_that_does_not_work_changes_nothing() {
        let office = Office::new("no-good");
        office.says("one");
        office.cloud.off(AWS);
        let vault = |address: &str, more: Value| {
            let mut vault = json!({ "address": address, "name": "n", "token": "stale" });
            if let Value::Object(more) = more {
                vault.as_object_mut().unwrap().extend(more);
            }
            json!({ "vault": vault })
        };
        for (key, status, says) in [
            (json!({ "aws": AWS }), 422, "is disabled"),
            (json!({ "aws": "arn:aws:s3:::acme" }), 422, "is not the ARN"),
            (vault(VAULT, json!({})), 422, "permission denied"),
            // None of these is for a company to name: each is about this machine.
            (json!({ "local": "/etc/passwd" }), 400, "unknown variant"),
            (
                vault(VAULT, json!({ "token_file": "/etc/passwd" })),
                400,
                "unknown field",
            ),
            (
                vault("http://10.0.0.1", json!({})),
                422,
                "is not the address",
            ),
        ] {
            let said = office.name_key(ADMIN, key);
            assert_eq!(said.0, status, "{said:?}");
            assert!(why(&said).contains(says), "{said:?}");
        }
        for token in [OWNER, "nobody"] {
            assert_eq!(office.name_key(token, json!({ "google": GOOGLE })).0, 401);
        }
        // Whoever says nothing about a key does not take one off.
        let url = format!("{}/v1/admin/company-key", office.bed.url);
        let req = ureq::put(&url).set("authorization", &format!("Bearer {ADMIN}"));
        let said = answer(req.send_json(json!({ "org": "acme" })));
        assert!(said.0 == 400 && why(&said).contains("missing field"));

        assert_eq!(office.bed.one("SELECT COUNT(*) FROM company_keys"), 0);
        assert_eq!(
            (office.versions(), office.pulls(OWNER).0),
            (vec![None], 200)
        );
        let files = std::fs::read_dir(&office.bed.dir).unwrap();
        let names = files.map(|file| file.unwrap().file_name().to_string_lossy().to_string());
        let left = names.filter(|name| name.ends_with(".token"));
        assert_eq!(left.count(), 0, "no token it tried is left");
    }

    /// Whoever takes a copy of the database has not what opens it, a Vault's token
    /// included.
    #[test]
    fn a_companys_token_is_beside_the_database_and_goes_with_its_key() {
        let office = Office::new("token");
        let named = office.name_key(ADMIN, vault());
        assert_eq!(named.0, 200, "{named:?}");
        assert!(!named.1.to_string().contains(VAULT_TOKEN));
        assert!(!office.bed.has_on_disk(VAULT_TOKEN.as_bytes()));
        let file = office.bed.dir.join("company-1.token");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), VAULT_TOKEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = file.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        office.says("one");
        // They chose the address, so it is asked by what cannot reach this server's own
        // network. No other cloud is: their hosts are fixed.
        let fenced = || office.cloud.fenced.load(Ordering::SeqCst);
        assert_eq!((fenced(), office.cloud.asked()), (3, 3));
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        until("the token is gone", || !file.exists());
        assert_eq!(fenced(), 4, "to open the one that moved");
        assert_eq!((office.versions(), office.waiting()), (vec![Some(2)], 0));
    }

    /// The key of a note whose words are deleted is destroyed before the answer, and a
    /// signed record says so. The owner can still bring the words back when a member
    /// did that out of spite: then they are under a key of their own again.
    #[test]
    fn a_deleted_notes_key_is_destroyed_and_a_signed_record_says_so() {
        let office = Office::new("destroyed");
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        let bed = &office.bed;
        bed.member("josh", 2);
        let sealed = office.says("Prices include tax.");
        let key = "SELECT wrapped_key FROM entry_locks";
        let key: Vec<u8> = bed.db.query_row(key, [], |r| r.get(0)).unwrap();
        assert!(bed.has_on_disk(&key));
        let done = office.forgets("josh", &sealed);
        assert_eq!(done, (200, json!({ "dropped": 1 })));
        assert!(!bed.has_on_disk(&key));
        assert_eq!(office.all(OWNER)[0].form, Form::Dropped);

        let (status, said) = office.records(OWNER);
        assert_eq!(status, 200, "{said}");
        let record: Sanitised = serde_json::from_value(said["records"][0].clone()).unwrap();
        let keys = office.server.parts.company.0.as_ref().unwrap();
        let signer = keys.signer.verifying_key();
        record.verify(&signer).unwrap();
        let named = PublicKey::from_bytes(signer.as_bytes()).unwrap();
        assert_eq!(said["key"], named.to_string());
        let core = bed.ana.id.to_string();
        assert_eq!(
            (&record.core, &record.entry),
            (&core, &sealed.id.to_string())
        );
        assert_eq!(
            [&record.by, &record.provider, &record.key_id],
            ["josh", "aws-kms", AWS]
        );
        let hash = hex(&crag_crypto::sha256(Message::external(&key)));
        assert_eq!(record.wrapped_key_sha256, hash);
        assert_eq!(office.records("josh").0, 403);
        let count = |token: &str| {
            let said = office.records(token).1;
            said["records"].as_array().unwrap().len()
        };
        assert_eq!(count(ADMIN), 1);

        // A member that has the note cannot bring it back, and the owner can.
        let josh = bed.key(2);
        let entry = bed.ana.entries(bed.ana.last() - 1).remove(0).1;
        let again = josh.seal(&entry, 0, &[4; 32]).unwrap();
        let sent = bed.push("josh", &josh, &[again]);
        assert_eq!(sent.1["forgotten"], json!([sealed.id.to_string()]));
        assert_eq!(office.versions(), []);
        let ana = bed.ana.sealer();
        let restored = bed.send("/v2/restore", OWNER, &ana, &sealed.to_bytes());
        assert_eq!(restored, (200, json!({ "restored": 1 })));
        assert_eq!(office.versions(), [Some(1)]);
        assert!(office.all("josh").contains(&sealed));
        assert_eq!(count(OWNER), 1, "what is destroyed stays so");
        bed.assert_counted();
    }

    /// The words are gone in one step. If the server stops right after it, the key goes
    /// when it starts.
    #[test]
    fn a_server_that_stopped_before_a_key_was_destroyed_does_it_at_the_start() {
        let mut office = Office::with(
            "stopped",
            How {
                keeps_up: false,
                ..USUAL
            },
        );
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        let sealed = office.says("Prices include tax.");
        // As it was between the two steps.
        office
            .bed
            .db
            .execute_batch(
                "UPDATE entries SET payload = NULL;
                 INSERT INTO destroying SELECT seq, 'josh' FROM entry_locks;",
            )
            .unwrap();
        office.again(USUAL).unwrap();
        until("its record", || {
            let records = office.records(OWNER).1;
            records["records"][0]["entry"] == sealed.id.to_string()
        });
        for table in ["entry_locks", "destroying"] {
            let left = office.bed.one(&format!("SELECT COUNT(*) FROM {table}"));
            assert_eq!(left, 0, "{table}");
        }
    }

    /// Whoever runs their own server names the key in a file. One of a core's own comes
    /// before its organization's, and that before the one for all.
    #[test]
    fn a_companys_own_server_is_told_its_key_in_a_file() {
        let file = format!("[all]\naws = \"{AWS}\"\n");
        let how = |file| How { file, ..USUAL };
        let mut office = Office::with("file", how(Some(&file)));
        let sent = ["one", "two"].map(|story| office.says(story));
        assert_eq!(office.versions(), [Some(1); 2]);
        assert_eq!(office.name_key(ADMIN, json!({ "google": GOOGLE })).0, 200);
        until("theirs", || office.waiting() == 0);
        assert_eq!(office.versions(), [Some(2); 2]);

        let core = office.bed.ana.id.to_string();
        let token = office.bed.dir.join("vault-token");
        std::fs::write(&token, format!("{VAULT_TOKEN}\n")).unwrap();
        let token = crag_core::paths::slash(&token);
        let vault = format!("address = \"{VAULT}\", name = \"n\", token_file = \"{token}\"");
        let own = format!("{file}[core.{core}]\nvault = {{ {vault} }}\n");
        office.again(how(Some(&own))).unwrap();
        until("its own", || office.versions() == [Some(3); 2]);
        assert_eq!(office.all(OWNER), sent);
        let fenced = office.cloud.fenced.load(Ordering::SeqCst);
        assert_eq!(
            fenced, 0,
            "whoever runs the server may have it in their own network"
        );
        // Started again with the same file it is the same key.
        office.again(how(Some(&own))).unwrap();
        assert_eq!(office.bed.one("SELECT COUNT(*) FROM company_keys"), 3);

        // A setting that somebody forgot must not take the second lock off.
        let forgot = office.again(how(None)).err().unwrap().to_string();
        assert!(forgot.contains("CRAG_SERVE_COMPANY_KEYS is not set"));
        for (bad, says) in [
            (
                "[all]\naws = \"notes\"\n",
                "is not the ARN of an AWS KMS key",
            ),
            (
                "[all]\naws = \"a\"\ngoogle = \"b\"\n",
                "is not a file of companies' keys",
            ),
            (
                "[core.backend]\naws = \"a\"\n",
                "\"backend\" is not the id of a core",
            ),
            (
                "[everyone]\naws = \"a\"\n",
                "is not a file of companies' keys",
            ),
        ] {
            let refused = office.again(how(Some(bad))).err().unwrap();
            let refused = format!("{refused:#}");
            assert!(refused.contains(says), "{refused}");
        }
        assert_eq!(office.versions(), [Some(3); 2]);
        office.again(how(Some(""))).unwrap();
        // Now the one their organization named is the one it has.
        until("theirs again", || office.versions() == [Some(2); 2]);
        assert_eq!(office.all(OWNER), sent);
    }

    /// Any company can name a Vault that takes connections and says nothing.
    #[test]
    fn a_cloud_that_never_answers_holds_up_nobody_else() {
        let patience = Patience {
            work: Duration::from_millis(700),
            ..PATIENCE
        };
        let office = Office::with("silent", How { patience, ..USUAL });
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        for n in 0..20 {
            office.says(&format!("note {n}"));
        }
        *office.cloud.hangs.lock().unwrap() = Some(Duration::from_secs(3));
        let (start, before) = (Instant::now(), office.cloud.asked());
        assert_eq!(office.pulls(OWNER).0, 503);
        assert!(start.elapsed() < Duration::from_secs(2));
        // The next one is told at once, and the cloud is not asked for it.
        let start = Instant::now();
        assert_eq!(office.pulls(OWNER).0, 503);
        assert!(start.elapsed() < Duration::from_millis(500));
        assert_eq!(office.cloud.asked() - before, AT_ONCE, "a few at a time");
        // The database is free meanwhile.
        assert_eq!(office.bed.get("/v2/keys", OWNER, &[]).0, 200);
    }

    // --- Whoever has the server, and not the key

    /// A thief of the server's disk, or whoever runs it, can move what is stored. An
    /// entry then opens for nobody, and never as another one.
    #[test]
    fn a_lock_opens_only_where_it_was_made() {
        let office = Office::new("moved");
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        let sent = ["one", "two"].map(|story| office.says(story));
        assert_eq!(office.all(OWNER), sent);
        // The texts and the keys of the two change places.
        office
            .bed
            .db
            .execute_batch(
                "CREATE TEMP TABLE l AS SELECT seq AS n, wrapped_key AS w FROM entry_locks;
                 CREATE TEMP TABLE t AS SELECT seq AS n, payload AS p FROM entries;
                 UPDATE entry_locks SET wrapped_key = (SELECT w FROM l WHERE n <> seq);
                 UPDATE entries SET payload = (SELECT p FROM t WHERE n <> seq);",
            )
            .unwrap();
        assert_eq!(office.pulls(OWNER).0, 503);
    }

    /// The server's disk alone, once the company has taken its key away.
    #[test]
    fn a_stolen_disk_opens_nothing_without_their_cloud() {
        let office = Office::new("stolen");
        assert_eq!(office.name_key(ADMIN, json!({ "aws": AWS })).0, 200);
        let sealed = office.says("Prices include tax.");
        office.cloud.off(AWS);
        let sql = "SELECT e.payload, l.wrapped_key, m.key
                     FROM entries e JOIN entry_locks l USING (seq)
                     JOIN member_keys m ON m.k = e.sealer";
        let stored = office.bed.db.query_row(sql, [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, [u8; 32]>(2)?))
        });
        let (text, wrapped_key, sealer): (Vec<u8>, Vec<u8>, _) = stored.unwrap();
        let keys = office.server.parts.company.0.as_ref().unwrap();
        let customer = keys.customer(1, &KeyName::Aws(AWS.into())).unwrap();
        let Ok(spot) = Spot::of(&office.bed.ana.id.0, &sealed.id, &sealer, 1) else {
            panic!("it is a key")
        };
        let locked = Sealed { wrapped_key, text };
        let open = || {
            customer
                .keys
                .open(&spot.place(), &locked, SystemTime::now())
        };
        assert!(matches!(open(), Err(Error::Refused { .. })));
        office.cloud.on(AWS);
        assert_eq!(open().unwrap().expose(), &sealed.payload[33..]);
    }

    // --- The whole way

    /// A ledger on a computer of somebody at the company.
    struct Machine {
        conn: Connection,
        install: Install,
    }

    impl Machine {
        fn new(dir: &Path, name: &str) -> Machine {
            let ledger = dir.join(format!("{name}.db"));
            let conn = Connection::open(&ledger).unwrap();
            schema::ensure(&conn).unwrap();
            let install = Install {
                key_file: Some(record::file_of(&ledger)),
                given: None,
                person: None,
                machine: Some(name.into()),
            };
            Machine { conn, install }
        }

        fn core(&self) -> i64 {
            cores::find(&self.conn, "acme/backend").unwrap().unwrap()
        }

        fn save(&self, story: &str) {
            let id = "SELECT id FROM cores WHERE n = ?1";
            let id = self.conn.query_row(id, [self.core()], |r| r.get(0));
            let named = cores::Named {
                name: "acme/backend".into(),
                id: Some(Id(id.unwrap())),
                project: None,
                file: PathBuf::new(),
            };
            let note = NewNote {
                story,
                note_type: "decision",
                named: Some(&named),
                ..NewNote::default()
            };
            record::save(&self.conn, &self.install, &note).unwrap();
        }

        fn sync(&self) -> Result<crate::sync::Synced> {
            crate::sync::sync(&self.conn, &self.install, self.core())
        }

        fn join(&self, line: &str) -> Result<()> {
            crate::sync::join(&self.conn, &self.install, line).map(drop)
        }

        fn has(&self, story: &str) -> bool {
            let sql = "SELECT 1 FROM insights WHERE content = ?1";
            self.conn.prepare(sql).unwrap().exists([story]).unwrap()
        }
    }

    /// What the page for companies says, in the order a person would try it: a company
    /// runs its own server with a key in its cloud. The notes reach everyone. They take
    /// the key away, and nothing reaches anyone, while each computer still has its own.
    /// They put it back, and what was saved meanwhile arrives.
    #[test]
    fn a_company_can_stop_its_server_and_start_it_again() {
        let dir = folder("whole-way");
        let (cloud, service) = (Arc::<Cloud>::default(), SigningKey::generate().unwrap());
        let file = format!("[all]\naws = \"{AWS}\"\n");
        let how = How {
            file: Some(&file),
            ..USUAL
        };
        let (_server, url) = serve(&dir, &cloud, &service, how).unwrap();
        let sarah = Machine::new(&dir, "sarahs-laptop");
        cores::make(&sarah.conn, &sarah.install, "acme/backend").unwrap();
        let tax = "Prices include tax. Don't add it at checkout.";
        let refunds = "Refunds go to store credit after 30 days.";
        sarah.save(tax);
        let grant = crate::sync::Grant::Admin(ADMIN.into());
        crate::sync::share(&sarah.conn, &sarah.install, sarah.core(), &url, &grant).unwrap();
        let invite = |who: &str| {
            let invited = crate::sync::invite(&sarah.conn, &sarah.install, sarah.core(), who);
            invited.unwrap().line
        };
        let josh = Machine::new(&dir, "joshs-laptop");
        josh.join(&invite("josh")).unwrap();
        assert!(josh.has(tax));
        let emily = Machine::new(&dir, "emilys-laptop");
        let line = invite("emily");
        // What a ledger sent comes back to it once.
        for _ in 0..2 {
            sarah.sync().unwrap();
            josh.sync().unwrap();
        }

        cloud.off(AWS);
        sarah.save(refunds);
        let stopped = format!("{:#}", sarah.sync().unwrap_err());
        assert!(
            stopped.contains("the key of acme/backend cannot be used now"),
            "{stopped}"
        );
        // Whoever comes new gets nothing, and what the others have stays with them.
        assert!(emily.join(&line).is_err());
        assert!(!emily.has(tax));
        assert!(josh.has(tax) && sarah.has(tax));
        josh.sync()
            .expect("it has all there is, so nothing is passed on");
        assert!(!josh.has(refunds));

        cloud.on(AWS);
        assert!(sarah.sync().unwrap().unsent.is_empty());
        josh.sync().unwrap();
        assert!(josh.has(refunds));
        emily.join(&line).unwrap();
        assert!(emily.has(tax) && emily.has(refunds));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
