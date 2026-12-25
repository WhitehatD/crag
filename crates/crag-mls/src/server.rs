//! The server's side: MLS's delivery service (RFC 9750, section 5), in the
//! SQLite database crag serve has already.
//!
//! For each core it keeps the commits in order, one for each epoch, the
//! welcomes not picked up yet, and the members' key packages. It opens none of
//! it, and it has no cryptography.
//!
//! Every request goes through a [`Session`], which exists only for a caller
//! whose key the [`AuthenticationService`] says is theirs. What changes
//! something takes a transaction and leaves it to the caller to commit, so that
//! the audit log's line, or the end of a removed member's rights, is written
//! with it or not at all. An error means nothing was written.
//!
//! ```
//! use crag_mls::server::{Error, Session};
//! use crag_mls::{AuthenticationService, Commit, Member, Posted};
//! use rusqlite::{Connection, TransactionBehavior::Immediate};
//!
//! /// `caller` is whom the request's token is for, `member` the name and key
//! /// the request gives.
//! fn post<A: AuthenticationService>(
//!     db: &mut Connection,
//!     team: &A,
//!     core: &str,
//!     caller: &A::Principal,
//!     member: &Member,
//!     commit: &Commit,
//! ) -> Result<Posted, Error> {
//!     let session = Session::open(team, core, caller, member)?;
//!     let tx = db.transaction_with_behavior(Immediate)?;
//!     let posted = session.post(&tx, commit)?;
//!     // The audit log's line goes here.
//!     tx.commit()?;
//!     Ok(posted)
//! }
//! ```

use crate::{without_team, AuthenticationService, Commit, KeyPackages, Member, News, Op, Posted};
use crag_crypto::PublicKey;
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

/// The most commits in one answer, and the bytes with which it ends before that: a
/// commit carries the keys of every epoch before it. A device asks again until it has
/// all.
const PAGE: u64 = 100;
const PAGE_BYTES: usize = 1 << 20;

/// The largest message kept, in bytes: enough for a core of 3,000. For each
/// member a removal takes up to 125 and a welcome up to 270.
const MESSAGE_MAX: usize = 1 << 20;

/// The largest set of key packages kept, and the largest key package. One is
/// 300 to 400 bytes and the member's name.
const SET_MAX: usize = 8;
const PACKAGE_MAX: usize = 4 << 10;

/// Why a request was refused. [`Session::post`] refuses in its answer instead,
/// because the device has to know that the commit is not there.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An HTTP 403.
    #[error("{0}")]
    Refused(String),
    /// Nothing a device of crag sends: an HTTP 400.
    #[error("not valid: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
}

fn refused<T>(why: impl Into<String>) -> Result<T, Error> {
    Err(Error::Refused(why.into()))
}

/// Makes this module's tables, if they are not there. Their names begin with
/// `mls_`.
pub fn create_tables(db: &Connection) -> rusqlite::Result<()> {
    // A core's members are what its commits say, read backwards: whoever the
    // last commit about them added, or who renewed the key with it. Epoch 0 has no
    // commit, only whoever made the core. `adds` is what a commit does (`REMOVES`,
    // `ADDS`, `RENEWS`).
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mls_commits (
             core        TEXT NOT NULL,
             epoch       INTEGER NOT NULL,
             adds        INTEGER NOT NULL,
             name        TEXT NOT NULL,
             key         BLOB NOT NULL,
             message     BLOB NOT NULL,
             history     BLOB NOT NULL,
             fingerprint BLOB NOT NULL,
             welcome     BLOB,
             PRIMARY KEY (core, epoch)
         );
         CREATE INDEX IF NOT EXISTS mls_commits_key ON mls_commits (core, key, epoch);
         CREATE TABLE IF NOT EXISTS mls_key_packages (
             id      INTEGER PRIMARY KEY,
             core    TEXT NOT NULL,
             name    TEXT NOT NULL,
             key     BLOB NOT NULL,
             package BLOB NOT NULL,
             -- The set's name, on its last resort alone.
             last_of BLOB
         );
         CREATE INDEX IF NOT EXISTS mls_key_packages_key ON mls_key_packages (core, key);",
    )
}

const REMOVES: i64 = 0;
const ADDS: i64 = 1;
const RENEWS: i64 = 2;

/// The core's current epoch, or nothing if it has no keys here. An entry
/// sealed under an earlier one is sent back: whoever was removed since can read
/// it.
pub fn epoch(db: &Connection, core: &str) -> rusqlite::Result<Option<u64>> {
    let sql = "SELECT MAX(epoch) FROM mls_commits WHERE core = ?1";
    db.query_row(sql, [core], |row| row.get(0))
}

/// Everyone who holds the current key.
pub fn members(db: &Connection, core: &str) -> rusqlite::Result<Vec<Member>> {
    let sql = "SELECT name, key FROM mls_commits a
               WHERE core = ?1 AND adds AND NOT EXISTS (
                   SELECT 1 FROM mls_commits b
                   WHERE b.core = a.core AND b.key = a.key AND b.epoch > a.epoch)
               ORDER BY epoch";
    db.prepare_cached(sql)?.query_map([core], member)?.collect()
}

/// Everyone who left key packages for the core and is not a member of it: they wait to
/// be added.
pub fn waiting(db: &Connection, core: &str) -> rusqlite::Result<Vec<Member>> {
    let sql = "SELECT name, key FROM mls_key_packages
               WHERE core = ?1 GROUP BY name, key ORDER BY MIN(id)";
    let inside = members(db, core)?;
    let mut stmt = db.prepare_cached(sql)?;
    let left = stmt.query_map([without_team(core)], member)?;
    let mut left = left.collect::<rusqlite::Result<Vec<_>>>()?;
    left.retain(|member| !inside.contains(member));
    Ok(left)
}

/// Deletes the key packages somebody left who has no business with the core any more.
pub fn forget(tx: &Transaction<'_>, core: &str, key: &PublicKey) -> rusqlite::Result<()> {
    let sql = "DELETE FROM mls_key_packages WHERE core = ?1 AND key = ?2";
    tx.execute(sql, params![without_team(core), key.as_bytes()])
        .map(|_| ())
}

/// The same for everybody. After a database was put back to an earlier day it can have key
/// packages that were used since, and nobody can be let in with one of those a second time.
/// Each device leaves what it still has when it syncs.
pub fn forget_all(tx: &Transaction<'_>, core: &str) -> rusqlite::Result<()> {
    let sql = "DELETE FROM mls_key_packages WHERE core = ?1";
    tx.execute(sql, [without_team(core)]).map(|_| ())
}

/// Takes back every commit after `epoch`. For the owner of a core whose last
/// commit no member can apply: its author's device is broken or hostile, and
/// the server cannot tell by itself (RFC 9420, section 16.12; RFC 9750,
/// section 5.3). End the author's rights in the same transaction.
///
/// A device that did apply one of them gets [`crate::Error::OutOfStep`]. It
/// [sets the core aside](crate::GroupKeys::set_aside), and then it is removed
/// and added again. An entry sealed under an epoch taken back is readable to
/// such devices alone, with the keys they set aside.
///
/// The devices are told too if the owner's record says that the core was past
/// `epoch` ([`reached`](crate::AuthenticationService::reached)): they cannot
/// know that the owner wanted this until the record says so.
pub fn rewind(tx: &Transaction<'_>, core: &str, epoch: u64) -> rusqlite::Result<()> {
    let sql = "DELETE FROM mls_commits WHERE core = ?1 AND epoch > ?2";
    tx.execute(sql, params![core, epoch]).map(|_| ())
}

/// Deletes everything here of a core, with every group it had under its name and a `#`
/// (see [`delete_group`]). One made again with its name has other keys.
pub fn delete_core(tx: &Transaction<'_>, core: &str) -> rusqlite::Result<()> {
    let sql = "DELETE FROM mls_key_packages WHERE core = ?1";
    tx.execute(sql, [without_team(core)])?;
    delete_group(tx, core)?;
    // `$` is the character after `#`.
    let sql = "DELETE FROM mls_commits WHERE core > ?1 || '#' AND core < ?1 || '$'";
    tx.execute(sql, [core]).map(|_| ())
}

/// Deletes the log of a core whose keys are made again under another name: its own, a
/// `#` and something new. Key packages are for the core and stay, so its members can be
/// added to the new group at once.
pub fn delete_group(tx: &Transaction<'_>, core: &str) -> rusqlite::Result<()> {
    let sql = "DELETE FROM mls_commits WHERE core = ?1";
    tx.execute(sql, [core]).map(|_| ())
}

/// What a core's log takes, in bytes, without the welcomes: those go once they are read.
pub fn size(db: &Connection, core: &str) -> rusqlite::Result<i64> {
    let sql = "SELECT COALESCE(SUM(length(message) + length(history)), 0)
                 FROM mls_commits WHERE core = ?1";
    db.query_row(sql, [core], |row| row.get(0))
}

/// A member's device at work in one core, known to be the caller's.
pub struct Session<'a, A: AuthenticationService + ?Sized> {
    team: &'a A,
    core: &'a str,
    principal: A::Principal,
    member: &'a Member,
}

impl<'a, A: AuthenticationService + ?Sized> Session<'a, A> {
    /// `caller` is whom the server found the request to come from, and `member`
    /// the name and key the request gives. Refused unless the key is the
    /// caller's in this core.
    pub fn open(
        team: &'a A,
        core: &'a str,
        caller: &A::Principal,
        member: &'a Member,
    ) -> Result<Self, Error> {
        let principal = team.validate(core, member).map_err(Error::Refused)?;
        if principal != *caller {
            return refused("the key is another's");
        }
        Ok(Session {
            team,
            core,
            principal,
            member,
        })
    }

    /// Starts the log of a new core, with the caller alone in it. The device
    /// has called [`create`](crate::GroupKeys::create) before; if the answer
    /// is lost, it asks again.
    pub fn start(&self, tx: &Transaction<'_>) -> Result<(), Error> {
        self.start_with(tx, b"")
    }

    /// [`start`](Session::start) with the
    /// [`fingerprint`](crate::GroupKeys::fingerprint) of the core's first key. Two
    /// copies of one device can make the same core at the same time, each with a key of
    /// its own. With this the second is refused, and otherwise it goes on with a key
    /// that nobody else has.
    pub fn start_with(&self, tx: &Transaction<'_>, fingerprint: &[u8]) -> Result<(), Error> {
        let Member { name, key } = self.member;
        let row = params![self.core, name, key.as_bytes(), fingerprint];
        let sql = "INSERT INTO mls_commits
                   (core, epoch, adds, name, key, message, history, fingerprint)
                   VALUES (?1, 0, 1, ?2, ?3, x'', x'', ?4)
                   ON CONFLICT DO NOTHING";
        tx.execute(sql, row)?;
        let first = "SELECT 1 FROM mls_commits
                     WHERE core = ?1 AND epoch = 0 AND name = ?2 AND key = ?3
                       AND fingerprint = ?4";
        let first = tx.query_row(first, row, |_| Ok(()));
        match first.optional()? {
            Some(()) => Ok(()),
            None => refused("another member made this core"),
        }
    }

    /// What the caller has not seen, being at epoch `at`; nothing for one that
    /// is not in the core.
    ///
    /// Someone who was added gets the commit that did it, with its welcome,
    /// until they say they are past it. Someone who was removed gets the commits
    /// up to the one that did that, and cannot tell whether there are later
    /// ones. Nobody else gets any.
    pub fn fetch(&self, tx: &Transaction<'_>, at: Option<u64>) -> Result<News, Error> {
        let (one_time_left, set) = self.packages(tx)?;
        let mut news = News {
            epoch: None,
            fingerprint: None,
            commits: Vec::new(),
            one_time_left,
            set,
        };
        // SQLite's integers have a sign, and one is added below.
        let at = at.map(|at| at.min(i64::MAX as u64 - 1));
        let Some(Place { since, inside }) = self.place(tx, self.member)? else {
            return Ok(news);
        };
        if inside {
            news.epoch = epoch(tx, self.core)?;
        }
        if let Some(at) = at.filter(|at| inside || *at < since) {
            let sql = "SELECT fingerprint FROM mls_commits WHERE core = ?1 AND epoch = ?2";
            let print = tx.query_row(sql, params![self.core, at], |row| row.get(0));
            news.fingerprint = print
                .optional()?
                .filter(|print: &Vec<u8>| !print.is_empty());
        }
        let last = news.epoch.unwrap_or(since);
        let first = match at {
            // Epoch 0 has no commit and no welcome.
            Some(at) if !inside || at >= since => {
                let sql = "UPDATE mls_commits SET welcome = NULL
                           WHERE core = ?1 AND epoch = ?2 AND welcome IS NOT NULL";
                tx.execute(sql, params![self.core, since])?;
                at + 1
            }
            _ if inside && self.has_welcome(tx, since)? => since,
            Some(at) => at + 1,
            // Nothing helps a member without its state but to be added again.
            None => return Ok(news),
        };
        let sql = "SELECT epoch, adds, name, key, message, history, fingerprint,
                          CASE WHEN epoch = ?4 THEN welcome END
                   FROM mls_commits
                   WHERE core = ?1 AND epoch BETWEEN ?2 AND ?3 ORDER BY epoch LIMIT ?5";
        let mut rows = tx.prepare_cached(sql)?;
        let commits = rows.query_map(params![self.core, first, last, since, PAGE], commit)?;
        let mut size = 0;
        for commit in commits {
            let commit = commit?;
            size += commit.commit.len() + commit.history.len();
            news.commits.push(commit);
            if size > PAGE_BYTES {
                break;
            }
        }
        Ok(news)
    }

    /// Keeps a new set of the caller's key packages instead of the one before.
    /// The same set again changes nothing: some of it may be used by now, and
    /// each package is handed out once.
    pub fn publish(&self, tx: &Transaction<'_>, packages: &KeyPackages) -> Result<(), Error> {
        let KeyPackages {
            one_time,
            last_resort,
            set,
        } = packages;
        let mut all = one_time.iter().chain([last_resort]);
        if one_time.len() > SET_MAX || all.any(|package| !is_key_package(package)) {
            return Err(Error::Invalid("the key packages"));
        }
        if set.is_empty() || set.len() > 64 {
            return Err(Error::Invalid("the name of the key packages"));
        }
        if self.packages(tx)?.1 == *set {
            return Ok(());
        }
        let Member { name, key } = self.member;
        let (core, key) = (without_team(self.core), key.as_bytes());
        let sql = "DELETE FROM mls_key_packages WHERE core = ?1 AND key = ?2";
        tx.execute(sql, params![core, key])?;
        let mut insert = tx.prepare_cached(
            "INSERT INTO mls_key_packages (core, name, key, package, last_of)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for package in one_time {
            insert.execute(params![core, name, key, package, None::<Vec<u8>>])?;
        }
        insert.execute(params![core, name, key, last_resort, set])?;
        Ok(())
    }

    /// Hands out a key package of `member`, for the caller to add them with. A
    /// one-time package is deleted with that. When there are none left it is
    /// the last resort, which stays (RFC 9420, section 16.8). Nothing if
    /// `member` has left none.
    pub fn key_package(
        &self,
        tx: &Transaction<'_>,
        member: &Member,
    ) -> Result<Option<Vec<u8>>, Error> {
        if !self.is_member(tx, self.member)? {
            return refused("not a member of the core");
        }
        let next = epoch(tx, self.core)?.unwrap_or_default() + 1;
        self.allowed(next, &Op::Add(member.clone()))
            .map_err(Error::Refused)?;
        let core = without_team(self.core);
        let whose = params![core, member.name, member.key.as_bytes()];
        let one_time = "DELETE FROM mls_key_packages WHERE id = (
                            SELECT MIN(id) FROM mls_key_packages
                            WHERE core = ?1 AND name = ?2 AND key = ?3 AND last_of IS NULL)
                        RETURNING package";
        let last_resort = "SELECT package FROM mls_key_packages
                           WHERE core = ?1 AND name = ?2 AND key = ?3";
        for sql in [one_time, last_resort] {
            let package = tx.query_row(sql, whose, |row| row.get(0)).optional()?;
            if package.is_some() {
                return Ok(package);
            }
        }
        Ok(None)
    }

    /// Takes a commit if it was made in the current epoch and the caller may
    /// make it. With that it is the only one for its epoch, and the welcome in
    /// it waits for whoever it adds (RFC 9750, sections 5.2.1 and 5.2.3).
    ///
    /// A commit it has already is accepted again, whatever happened since: the
    /// caller did not get the first answer.
    pub fn post(&self, tx: &Transaction<'_>, commit: &Commit) -> Result<Posted, Error> {
        if self.message(tx, commit.epoch)?.as_ref() == Some(&commit.commit) {
            return Ok(Posted::Accepted);
        }
        let current = epoch(tx, self.core)?.unwrap_or_default();
        if let Some(why) = self.objection(tx, current, commit)? {
            return Ok(Posted::Refused { why });
        }
        // The message says so too: that was looked at.
        if commit.epoch != current + 1 {
            return Ok(Posted::Stale { current });
        }
        let Member { name, key } = commit.op.member();
        let key = key.as_bytes();
        let sql = "INSERT INTO mls_commits
                   (core, epoch, adds, name, key, message, history, fingerprint, welcome)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
        tx.execute(
            sql,
            params![
                self.core,
                commit.epoch,
                match commit.op {
                    Op::Remove(_) => REMOVES,
                    Op::Add(_) => ADDS,
                    Op::Renew(_) => RENEWS,
                },
                name,
                key,
                commit.commit,
                commit.history,
                commit.fingerprint,
                commit.welcome,
            ],
        )?;
        Ok(Posted::Accepted)
    }

    /// Why a commit is not taken, if there is a reason other than its epoch.
    fn objection(
        &self,
        tx: &Transaction<'_>,
        current: u64,
        commit: &Commit,
    ) -> rusqlite::Result<Option<String>> {
        let refused = |why: &str| Ok(Some(why.to_string()));
        if !self.is_member(tx, self.member)? {
            return refused("not a member of the core");
        }
        if let Err(why) = self.allowed(commit.epoch, &commit.op) {
            return refused(&why);
        }
        let Some((group, made_in)) = read_commit(&commit.commit) else {
            return refused("not an encrypted MLS commit");
        };
        if made_in.checked_add(1) != Some(commit.epoch) {
            return refused("the commit was made in another epoch than it says");
        }
        // A core made again under its old name has a new group. A device that
        // has not heard may still send a commit of the old one, and nobody
        // could apply it.
        let before = self.message(tx, current)?.unwrap_or_default();
        if read_commit(&before).is_some_and(|(before, _)| before != group) {
            return refused("a commit of an earlier core with this name");
        }
        // A nonce, a key for each epoch before this one, a tag.
        let keys = commit.history.len().checked_sub(12 + 16);
        if keys.map(|keys| keys as u64) != commit.epoch.checked_mul(32)
            || commit.fingerprint.len() != 32
        {
            return refused("the earlier keys are cut short");
        }
        // The members it speaks of are those of its own epoch.
        if commit.epoch != current + 1 {
            return Ok(None);
        }
        let member = commit.op.member();
        let inside = self.place(tx, member)?.is_some_and(|place| place.inside);
        match (&commit.op, &commit.welcome) {
            (Op::Add(_), _) if inside => refused("they are a member already"),
            (Op::Add(_), Some(welcome)) if is_message(welcome, WELCOME, MESSAGE_MAX) => Ok(None),
            (Op::Remove(_), None) if member == self.member => {
                refused("a member cannot remove itself")
            }
            (Op::Remove(_), None) if self.is_member(tx, member)? => Ok(None),
            (Op::Remove(_), None) => refused("no such member"),
            (Op::Renew(_), None) if member == self.member => Ok(None),
            (Op::Renew(_), None) => refused("another member renews the key"),
            _ => refused("a welcome goes with an addition, and only with one"),
        }
    }

    /// Whether the team lets the caller do this, and knows whom it adds.
    fn allowed(&self, epoch: u64, op: &Op) -> Result<(), String> {
        if let Op::Add(member) = op {
            self.team.validate(self.core, member)?;
        }
        match self.team.may(self.core, epoch, &self.principal, op) {
            true => Ok(()),
            false => Err("the caller may not change the core's members like this".into()),
        }
    }

    /// The last commit about whoever has this member's key.
    fn place(&self, tx: &Transaction<'_>, member: &Member) -> rusqlite::Result<Option<Place>> {
        let sql = "SELECT epoch, adds FROM mls_commits
                   WHERE core = ?1 AND key = ?2 ORDER BY epoch DESC LIMIT 1";
        let place = |row: &Row<'_>| {
            Ok(Place {
                since: row.get(0)?,
                inside: row.get(1)?,
            })
        };
        let whose = params![self.core, member.key.as_bytes()];
        tx.query_row(sql, whose, place).optional()
    }

    /// Whether they are in the core now, by exactly this name.
    fn is_member(&self, tx: &Transaction<'_>, member: &Member) -> rusqlite::Result<bool> {
        Ok(members(tx, self.core)?.contains(member))
    }

    fn message(&self, tx: &Transaction<'_>, epoch: u64) -> rusqlite::Result<Option<Vec<u8>>> {
        let sql = "SELECT message FROM mls_commits WHERE core = ?1 AND epoch = ?2";
        let epoch = epoch.min(i64::MAX as u64);
        let message = tx.query_row(sql, params![self.core, epoch], |row| row.get(0));
        message.optional()
    }

    fn has_welcome(&self, tx: &Transaction<'_>, epoch: u64) -> rusqlite::Result<bool> {
        let sql = "SELECT welcome IS NOT NULL FROM mls_commits WHERE core = ?1 AND epoch = ?2";
        tx.query_row(sql, params![self.core, epoch], |row| row.get(0))
    }

    /// How many one-time packages the caller has left, and their set's name.
    fn packages(&self, tx: &Transaction<'_>) -> rusqlite::Result<(u64, Vec<u8>)> {
        let sql = "SELECT COUNT(*) - COUNT(last_of), COALESCE(MAX(last_of), x'')
                   FROM mls_key_packages WHERE core = ?1 AND name = ?2 AND key = ?3";
        let core = without_team(self.core);
        let whose = params![core, self.member.name, self.member.key.as_bytes()];
        tx.query_row(sql, whose, |row| Ok((row.get(0)?, row.get(1)?)))
    }
}

/// Where a key stands in a core.
struct Place {
    /// The epoch that added or removed it last.
    since: u64,
    inside: bool,
}

/// The public key in this column.
fn key(row: &Row<'_>, column: usize) -> rusqlite::Result<PublicKey> {
    PublicKey::from_bytes(row.get_ref(column)?.as_blob()?)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Blob, e.into()))
}

/// A member in the first two columns.
fn member(row: &Row<'_>) -> rusqlite::Result<Member> {
    Ok(Member {
        name: row.get(0)?,
        key: key(row, 1)?,
    })
}

fn commit(row: &Row<'_>) -> rusqlite::Result<Commit> {
    let member = Member {
        name: row.get(2)?,
        key: key(row, 3)?,
    };
    Ok(Commit {
        epoch: row.get(0)?,
        op: match row.get(1)? {
            REMOVES => Op::Remove(member),
            RENEWS => Op::Renew(member),
            _ => Op::Add(member),
        },
        commit: row.get(4)?,
        history: row.get(5)?,
        fingerprint: row.get(6)?,
        welcome: row.get(7)?,
    })
}

/// The wire formats of RFC 9420, section 17.2, that a server sees.
const PRIVATE_MESSAGE: u8 = 2;
const WELCOME: u8 = 3;
const KEY_PACKAGE: u8 = 5;

/// Whether these bytes begin like an MLS 1.0 message of a kind (RFC 9420,
/// section 6), and are not too many. What is in them is for the members to see.
fn is_message(bytes: &[u8], format: u8, max: usize) -> bool {
    bytes.starts_with(&[0, 1, 0, format]) && bytes.len() <= max
}

fn is_key_package(bytes: &[u8]) -> bool {
    is_message(bytes, KEY_PACKAGE, PACKAGE_MAX)
}

/// The group a commit is for and the epoch it was made in: what a
/// PrivateMessage has in the clear (RFC 9420, section 6.3).
fn read_commit(bytes: &[u8]) -> Option<(&[u8], u64)> {
    const COMMIT: u8 = 3;
    if !is_message(bytes, PRIVATE_MESSAGE, MESSAGE_MAX) {
        return None;
    }
    let (group, rest) = read_vector(&bytes[4..])?;
    let (epoch, rest) = rest.split_first_chunk()?;
    (*rest.first()? == COMMIT).then_some((group, u64::from_be_bytes(*epoch)))
}

/// A vector with its length before it, in 1, 2 or 4 bytes (RFC 9420, section
/// 2.1.2). A length in more bytes than it needs is refused.
fn read_vector(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let first = *bytes.first()?;
    let (size, least) = match first >> 6 {
        0 => (1, 0),
        1 => (2, 1 << 6),
        2 => (4, 1 << 14),
        _ => return None,
    };
    let (length, rest) = bytes.split_at_checked(size)?;
    let start = usize::from(first & 0x3f);
    let length = length[1..]
        .iter()
        .fold(start, |n, b| n << 8 | usize::from(*b));
    match length >= least {
        true => rest.split_at_checked(length),
        false => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::unhex;

    /// The examples of RFC 9420, section 2.1.2, and what it says is malformed.
    #[test]
    fn lengths_are_read_as_the_rfc_has_them() {
        let read = |length: &[u8], actual: usize| {
            let bytes = [length, &vec![7; actual]].concat();
            read_vector(&bytes).map(|(vector, rest)| (vector.len(), rest.len()))
        };
        assert_eq!(read(&[0x25], 40), Some((37, 3)));
        assert_eq!(read(&[0x7b, 0xbd], 15293), Some((15293, 0)));
        assert_eq!(read(&[0x7b, 0xbd], 15292), None);
        // 494,878,333 bytes that are not there.
        assert_eq!(read(&[0x9d, 0x7f, 0x3e, 0x7d], 10), None);
        assert_eq!(read(&[0x80, 0, 0x40, 0], 16384), Some((16384, 0)));
        assert_eq!(read(&[0x00], 0), Some((0, 0)));
        // More bytes than the length needs.
        assert_eq!(read(&[0x40, 0x25], 40), None);
        assert_eq!(read(&[0x80, 0, 0x3f, 0xff], 16383), None);
        for bad in [&[][..], &[0xc0, 0, 0, 0], &[0x40], &[0x80, 0, 0x40]] {
            assert_eq!(read(bad, 0), None);
        }
    }

    /// A commit OpenMLS made, and what is not one.
    #[test]
    fn a_commit_says_its_group_and_epoch() {
        let saved = include_bytes!("../tests/vectors/saved-state-1.json");
        let saved: serde_json::Value = serde_json::from_slice(saved).unwrap();
        let commit = unhex(saved["commit"].as_str().unwrap()).unwrap();
        let (group, epoch) = read_commit(&commit).unwrap();
        assert_eq!((group.len(), &group[16..]), (26, &b"acme/notes"[..]));
        assert_eq!(epoch, 2);

        let mut proposal = commit.clone();
        // Two fields of 2 bytes, the group after its length, the epoch.
        proposal[4 + 1 + 26 + 8] = 2;
        let mut public = commit.clone();
        public[3] = 1;
        for bad in [&proposal[..], &public, &commit[..39], &commit[1..], &[]] {
            assert!(read_commit(bad).is_none());
        }
        assert!(read_commit(&commit[..40]).is_some());
    }
}
