//! The keys of a core from its team (crag-mls): every change of the team gives the
//! core a new key, which each device works out for itself. A device judges a change by
//! the record ([`crag_core::record::team`]) and by nothing a server says.
//!
//! Every device follows: it applies the changes in their order, takes each new key into
//! the ledger, and reads what that key seals before it judges the next change. An
//! owner's device then does what the record says and the team does not yet. It takes off
//! whoever was removed, lets in whoever has a seat, and passes the new keys on to those
//! who are not on the team. So a command that was cut short is finished by the next sync,
//! whichever half of it was done.
//!
//! What a change rests on is at the server before the change is: an owner signs and
//! sends that somebody has a seat, or has none any more, and changes the team after that.
//! Between the two nobody else sends anything. A device that knows somebody was removed
//! seals nothing for a team they are still on.

use super::{floor_of, keep_key, no_key, raise_floor, random, secret, status};
use super::{Keys, Reading, Remote, Sending, Synced};
use crate::wire::team::{self as wire, Fetch, Fetched, Out, Package, Without};
use crate::wire::{ForMember, Rotate, Rotated};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::record::team::{self, Seat};
use crag_core::record::{self, Install};
use crag_core::words::printable;
use crag_crypto::aead::Key as Cipher;
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::hex;
use crag_crypto::{Domain, KeyStore, PublicKey};
use crag_mls::{
    AuthenticationService, Client, Commit, DeliveryService, Error, GroupKeys, KeyPackages, Member,
    News, Op, OpenMls, Posted, ServerError,
};
use crag_record::seal::wrap_epoch;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

/// What the keys from before a team are sealed for, under its first one.
const BEFORE: Domain = Domain::new("crag/team-before/v1");
/// One of them: its number, and the key.
const NUMBERED: usize = 4 + 32;
/// The most wrapped keys passed on in one request.
const ENVELOPES: usize = 2000;

/// What one sync did for the team.
#[derive(Debug, Default)]
pub struct Followed {
    /// The labels of who came to the team since this machine last looked, and of who
    /// left it or was removed before that.
    pub came: Vec<String>,
    pub left: Vec<String>,
    /// Whose invite more than one machine used. None of them is let in.
    pub twice: Vec<String>,
    /// Who needs the core's new key, and this ledger has no secret of theirs to pass it
    /// on with, nor has any other computer of an owner.
    pub without: Vec<String>,
    /// The same, when another computer of an owner may have it, and which those are.
    pub later: Vec<String>,
    pub others: Vec<String>,
    /// Who could not be let in, and why. They go on with the keys their invite came with.
    pub outside: Vec<(String, String)>,
    /// Who cannot follow the team and was let in again a short time ago, and when it is
    /// done once more.
    pub again: Vec<(String, String)>,
    /// The numbers of keys that came with an invite and were not the team's.
    pub false_keys: Vec<u32>,
}

impl Followed {
    /// What `crag core sync` says of it, in whole lines. Empty when there is nothing to
    /// say.
    pub fn text(&self) -> String {
        let news = [
            (
                &self.came,
                "{} is on the team now, and can open every note.",
            ),
            (
                &self.left,
                "{} is off the team, and cannot open what is saved from now on.",
            ),
        ];
        about_each(&news) + &self.trouble()
    }

    /// The part of it that somebody has to do something about.
    pub fn trouble(&self) -> String {
        let says = [
            (
                &self.twice,
                "More than one machine used the invite of {}, so none of them is let into the \
                 team: remove {} and invite again.",
            ),
            (
                &self.without,
                "This ledger cannot pass the new key on to {}: remove {} and invite again.",
            ),
        ];
        let mut out = about_each(&says);
        let mut say = |line: String| out.push_str(&crate::core_cmd::wrapped(2, &line));
        let others: Vec<String> = self.others.iter().map(|one| printable(one)).collect();
        for label in &self.later {
            say(format!(
                "{} gets the new key when {} syncs: the invite was made there.",
                printable(label),
                others.join(" or ")
            ));
        }
        for (label, why) in &self.outside {
            let label = printable(label);
            say(format!(
                "{label} could not be let into the team: {why}. {label} can open what is there, \
                 with the keys the invite came with."
            ));
        }
        for (label, at) in &self.again {
            let label = printable(label);
            say(format!(
                "{label} cannot follow the team again, a short time after it was let back in. \
                 That is done once a day, next after {at}. Is the clock of {label} right?"
            ));
        }
        for number in &self.false_keys {
            say(format!(
                "Key {number} was not the team's: the server or somebody who saw the invite had \
                 put another one in its place. This computer has the right one now. Whoever made \
                 the other can read what this computer sent with it, and the others cannot: save \
                 it again."
            ));
        }
        out
    }
}

/// A line for each of these labels, which goes where its text has `{}`.
fn about_each(says: &[(&Vec<String>, &str)]) -> String {
    let mut out = String::new();
    for (labels, what) in says {
        for label in *labels {
            let line = what.replace("{}", &printable(label));
            out.push_str(&crate::core_cmd::wrapped(2, &line));
        }
    }
    out
}

/// What the server said of a core's keys at the start of a sync.
#[derive(Debug, Clone, Copy)]
pub(super) struct Said {
    /// The number of the key entries are sealed with now.
    pub(super) epoch: u32,
    pub(super) team: Option<wire::Stand>,
    /// Whether an owner left that key for this machine.
    pub(super) is_wrapped: bool,
}

/// Follows the team to where the server has it, and gives the number of the key to seal
/// with. Every new key goes into `keys` and into the ledger, and what it seals is read
/// before the next change is looked at.
///
/// An owner then lets in whoever has a seat and is not on the team, and takes out
/// whoever's seat has ended. It makes the team of a core that has none.
pub(super) fn follow(
    conn: &Connection,
    install: &Install,
    r: &Remote,
    said: Said,
    keys: &mut Keys,
    reading: &mut Reading,
    done: &mut Synced,
) -> Result<u32> {
    let (first, taken) = (said.team.map_or(0, |team| team.first), taken(conn, r.core)?);
    // A server that was put back to an earlier day can have none again, or one from before
    // the team this ledger is on. Nobody goes back to that: whoever was taken out since is on
    // it. An owner makes a new one, whose keys come after all there were.
    let is_gone = said.team.is_none() || taken > Some(first);
    if is_gone && !r.is_owner {
        ensure!(
            taken.is_none(),
            "the server goes back to a team of {} from before the one it had. A computer of its              owner makes a new one when it syncs, and what you save here is sent after that",
            r.name
        );
        return Ok(said.epoch);
    }
    let mut work = Work {
        conn,
        install,
        r,
        first,
        name: wire::name(&r.id.0, first),
        is_whole: taken == Some(first),
        is_unsure: taken == Some(first) && !is_in_step(conn, r)?,
        lacks: lacks(conn, r.core)?,
        own: Own::all(conn, install, r)?,
        seats: team::seats(conn, r.core)?,
        out: BTreeSet::new(),
        keys,
        reading,
        done,
    };
    if is_gone {
        work.begin(said.epoch, taken.is_some())?;
    } else {
        let is_held = said.team.is_some_and(|team| team.is_held);
        if work.is_settled(said)? && !is_held {
            if r.is_owner {
                work.done.team.twice = work.used_twice(&work.members(0)?);
            }
            return Ok(said.epoch);
        }
    }
    let before = work.labels()?;
    let mut place = work.catch_up()?;
    if let (Place::Late(at, why), true) = (&place, r.is_owner) {
        // Another computer of an owner can take this one out and let it in again. This one
        // must not make the team anew: everybody else follows it as it is.
        work.line(*at).says_it_is_lost()?;
        bail!("{why}");
    }
    if r.is_owner {
        // This ledger never had a key of this team, and one of its keys is on it. So
        // another computer has a copy of the ledger, and made the team. Both have a
        // place once they are two.
        if !work.is_whole && matches!(place, Place::Stuck(0, _)) {
            record::new_key(conn, install, r.core)?;
            super::register(conn, r, &super::sits(conn, install, r.core)?)?;
            work.own = Own::all(conn, install, r)?;
            place = work.catch_up()?;
        }
        place = work.keep(said, place)?;
    } else if let Place::Stuck(0, why) | Place::Late(0, why) = &place {
        // An owner takes this device out and lets it in again. Until then it goes on
        // with the keys it has.
        let heard_at = work.line(0).says_it_is_lost()?;
        let heard_at = heard_at.map(|at| {
            let at = local_time(at);
            format!(". That was done a short time ago, so it is done again after {at}")
        });
        ensure!(
            work.keys.contains_key(&said.epoch),
            "{why}{}",
            heard_at.unwrap_or_default()
        );
    }
    if let (Some(before), Some(after)) = (before, work.labels()?) {
        // Added to what an earlier look of the same sync found.
        let came = after.difference(&before).cloned();
        work.done.team.came.extend(came);
        let gone = before.union(&work.out).cloned();
        let left = gone.filter(|label| !after.contains(label));
        work.done.team.left.extend(left);
    }
    let number = work.number_to_seal_with(&place, said)?;
    // An owner has just done what there was to do about it.
    if let Some(team) = said.team.filter(|team| team.is_held && !r.is_owner) {
        let name = &r.name;
        match team.has_no_owner {
            false => bail!(
                "somebody was taken out of {name}, and it has no new key yet. What you save here \
                 stays on this computer until a computer of its owner has synced"
            ),
            true => bail!(
                "whoever owned {name} was taken out of it, and nobody else can give it a new key. \
                 What you save here stays on this computer. Somebody has to share a new core and \
                 move the notes there"
            ),
        }
    }
    Ok(number)
}

/// A time in seconds since the epoch, by this machine's clock.
fn local_time(at: i64) -> String {
    let micros = u64::try_from(at)
        .unwrap_or_default()
        .saturating_mul(1_000_000);
    crag_core::clock::local_minute(&crag_core::store::stamp::iso_of_micros(micros))
}

/// Forgets the places this ledger has on the team of a core. What it could read with them
/// it still can: the keys are in the ledger.
pub(super) fn forget(conn: &Connection, core: i64) {
    // One that stays, because another program has hold of a file in it, is of no use to
    // anybody: its places are on a team this ledger has left.
    if let Ok(folder) = team::folder(conn, core) {
        let _ = std::fs::remove_dir_all(folder);
    }
}

/// Whether this ledger is on a team of the core, or ever was.
pub(super) fn was_on(conn: &Connection, core: i64) -> Result<bool> {
    Ok(taken(conn, core)?.is_some())
}

/// The team whose keys are all in this ledger, by the number of its first one.
fn taken(conn: &Connection, core: i64) -> Result<Option<u32>> {
    let sql = "SELECT first FROM core_teams WHERE core = ?1";
    Ok(conn.query_row(sql, [core], |r| r.get(0)).optional()?)
}

/// Whether the server was not put back to an earlier day since this ledger last saw that it
/// has the team as it is here.
fn is_in_step(conn: &Connection, r: &Remote) -> Result<bool> {
    let sql = "SELECT 1 FROM core_teams WHERE core = ?1 AND round = ?2";
    Ok(conn.prepare_cached(sql)?.exists([r.core, r.round])?)
}

/// Whether the team this ledger is on was made without a key it has.
fn lacks(conn: &Connection, core: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM core_teams WHERE core = ?1 AND lacks";
    Ok(conn.prepare_cached(sql)?.exists([core])?)
}

fn after(number: u32) -> Result<u32> {
    let next = number.checked_add(1);
    next.context("the core has had every key it can have")
}

// --- What this ledger has of a team

/// A key of this ledger, and the place it has on the team.
struct Own {
    member: Member,
    key: Arc<SigningKey>,
    folder: PathBuf,
    /// `None` for an older key without a folder: whatever it had is gone.
    keys: Option<OpenMls>,
}

impl Own {
    /// Every key of this ledger that has a seat in the core, the newest first. That is
    /// the one it signs with, and it gets a folder.
    fn all(conn: &Connection, install: &Install, r: &Remote) -> Result<Vec<Own>> {
        let folder = team::folder(conn, r.core)?;
        let mut all = Vec::new();
        for key in team::own_keys(conn, install, r.core)? {
            let member = Member {
                name: r.label.clone(),
                key: key.public_key(),
            };
            let mut own = Own {
                folder: folder.join(hex(&member.key.as_bytes()[..16])),
                member,
                key,
                keys: None,
            };
            if all.is_empty() || own.folder.exists() {
                own.open()?;
            }
            all.push(own);
        }
        ensure!(
            !all.is_empty(),
            "this ledger may not write to {}: its key is not in it",
            r.name
        );
        Ok(all)
    }

    fn open(&mut self) -> Result<()> {
        if self.keys.is_none() {
            let place = OpenMls::open(&self.folder, &self.member.name, self.key.clone())?;
            self.keys = Some(place);
        }
        Ok(())
    }

    /// The epoch of the team this key is at. `None` when it is not on it.
    fn at(&self, team: &str) -> Result<Option<u64>> {
        let Some(keys) = &self.keys else {
            return Ok(None);
        };
        match keys.epoch(team) {
            Ok(epoch) => Ok(Some(epoch)),
            Err(Error::NotAMember | Error::Removed) => Ok(None),
            Err(why) => Err(why.into()),
        }
    }

    fn keys(&self) -> Result<&OpenMls> {
        let keys = self.keys.as_ref();
        keys.context("a key of this ledger has no place on the team")
    }
}

/// Where this ledger stands on the team.
enum Place {
    /// On it, with the key of this number in [`Work::own`], at this epoch, and everything
    /// is read that was sealed until then.
    On(usize, u64),
    /// Not on it, or not yet.
    Off,
    /// The key of this number is on it, and what this ledger has for it does not go on.
    Stuck(usize, String),
    /// The same because of the date. It goes on when the clocks agree.
    Late(usize, String),
}

/// A change an owner's device is about to make.
struct Step {
    op: Op,
    /// The entry it rests on, which the others have to have by then.
    rests_on: Option<i64>,
    /// Whose seats end with it, by each of their keys.
    ends: Vec<Member>,
}

/// One device at work on the team of one core.
struct Work<'a> {
    conn: &'a Connection,
    install: &'a Install,
    r: &'a Remote,
    /// The number the team's first key has in the core, and what crag_mls calls the team.
    first: u32,
    name: String,
    /// Whether the team's keys and those from before it are all in the ledger.
    is_whole: bool,
    /// Whether the server was put back to an earlier day since, and may have another team by
    /// that name.
    is_unsure: bool,
    /// Whether this ledger has a key that whoever made the team had not: after the server was
    /// put back, two computers of an owner each went on without the other. An owner makes the
    /// team again then, with all of them.
    lacks: bool,
    own: Vec<Own>,
    seats: Vec<Seat>,
    /// The labels of those who are out since this began, on the team or not.
    out: BTreeSet<String>,
    keys: &'a mut Keys,
    reading: &'a mut Reading,
    done: &'a mut Synced,
}

impl Work<'_> {
    /// The number in the core of the key of an epoch.
    fn number(&self, epoch: u64) -> Result<u32> {
        let number = u32::try_from(epoch).ok();
        let number = number.and_then(|epoch| self.first.checked_add(epoch));
        number.context("the core has had every key it can have")
    }

    fn line(&self, at: usize) -> Line<'_> {
        Line {
            r: self.r,
            first: self.first,
            member: self.own[at].member.clone(),
            needs_before: !self.is_whole || self.is_unsure,
            before: RefCell::default(),
            welcome: RefCell::default(),
            ends: Vec::new(),
        }
    }

    /// What this device judges changes by. `looked` is the epoch up to which it has read
    /// everything, when it is about to make one.
    fn signed(&self, looked: Option<u64>) -> Signed<'_> {
        let newest = self.keys.keys().last().copied().unwrap_or(0);
        Signed {
            conn: self.conn,
            core: self.r.core,
            first: self.first,
            reached: u64::from(newest.saturating_sub(self.first)),
            seats: &self.seats,
            looked,
        }
    }

    /// The key of this ledger that has a place on the team, and its epoch.
    fn on(&self) -> Result<Option<(usize, u64)>> {
        for (at, own) in self.own.iter().enumerate() {
            if let Some(epoch) = own.at(&self.name)? {
                return Ok(Some((at, epoch)));
            }
        }
        Ok(None)
    }

    fn members(&self, at: usize) -> Result<Vec<Member>> {
        Ok(self.own[at].keys()?.members(&self.name)?)
    }

    /// The labels of everybody on the team, when this ledger is on it.
    fn labels(&self) -> Result<Option<BTreeSet<String>>> {
        let Some((at, _)) = self.on()? else {
            return Ok(None);
        };
        let members = self.members(at)?.into_iter();
        Ok(Some(members.map(|member| member.name).collect()))
    }

    fn seat(&self, member: &Member) -> Option<&Seat> {
        let key = member.key.as_bytes();
        self.seats.iter().find(|seat| seat.key == key)
    }

    fn is_removed(&self, member: &Member) -> bool {
        self.seat(member).is_some_and(|seat| seat.until.is_some())
    }

    /// Whether there is nothing to ask the server for, and nothing for an owner to do.
    fn is_settled(&self, said: Said) -> Result<bool> {
        let Some((0, epoch)) = self.on()? else {
            return Ok(false);
        };
        if !self.is_whole
            || self.is_unsure
            || self.lacks
            || self.number(epoch)? != said.epoch
            || said.team.is_some_and(|team| team.waits)
            || self.own[1..].iter().any(|own| own.keys.is_some())
            || !self.own[0].keys()?.wanted(&self.name)?.is_empty()
        {
            return Ok(false);
        }
        let inside = self.members(0)?;
        Ok(match self.r.is_owner {
            true => {
                let next = self.next((0, epoch), &inside, &Out::default(), &[])?;
                next.is_none()
            }
            false => !inside.iter().any(|member| self.is_removed(member)),
        })
    }

    // --- Following

    /// Brings this ledger's place on the team to where the server has it, with whichever
    /// of its keys is on it. A ledger that handed over to a new key goes on with the old
    /// one until an owner has let in the new.
    fn catch_up(&mut self) -> Result<Place> {
        let mut place = self.catch_up_as(0)?;
        for at in 1..self.own.len() {
            if matches!(place, Place::On(..)) {
                break;
            }
            let older = match self.own[at].at(&self.name)? {
                Some(_) => self.catch_up_as(at)?,
                // The team has a place for a key of this ledger, and the folder is gone:
                // the ledger was put back from a backup.
                None if self.r.is_owner && self.line(at).is_inside()? => {
                    Place::Stuck(at, self.gone(&Error::LeftBehind))
                }
                None => Place::Off,
            };
            if !matches!(older, Place::Off) {
                place = older;
            }
        }
        if matches!(place, Place::On(..)) && self.is_unsure {
            let sql = "UPDATE core_teams SET round = ?2 WHERE core = ?1";
            self.conn.execute(sql, [self.r.core, self.r.round])?;
            self.is_unsure = false;
        }
        if matches!(place, Place::On(0, _)) {
            self.drop_older()?;
        }
        Ok(place)
    }

    /// Deletes the folders of older keys that are off the team, now that the one this
    /// ledger signs with is on it.
    fn drop_older(&mut self) -> Result<()> {
        if self.own.len() == 1 {
            return Ok(());
        }
        let inside = self.members(0)?;
        for own in &mut self.own[1..] {
            if own.keys.is_some() && !inside.contains(&own.member) {
                own.keys = None;
                // One that stays is looked at again next time.
                let _ = std::fs::remove_dir_all(&own.folder);
            }
        }
        Ok(())
    }

    /// Applies what the server has for one key of this ledger, or joins the team with it.
    ///
    /// A change is judged by the record, and what it rests on is sealed with an earlier
    /// key: the entries that let somebody in are there before they are on the team. So
    /// after each new key the entries it seals are read, and a change that was refused is
    /// looked at once more. One that is refused then is one no owner may have made.
    fn catch_up_as(&mut self, at: usize) -> Result<Place> {
        let mut is_fresh = false;
        loop {
            self.look()?;
            let line = self.line(at);
            let synced = Client {
                keys: self.own[at].keys()?,
                server: &line,
                team: &self.signed(None),
            }
            .sync(&self.name);
            let (before, welcome) = (line.before.take(), line.welcome.take());
            let is_new = match synced {
                // It may have a key of its own there, which nobody else has.
                Err(Error::OutOfStep) => false,
                _ => self.take(at, before)?,
            };
            if is_new {
                self.read()?;
            }
            match synced {
                // Another key can have come while this was read.
                Ok(_) if self.reading.stopped.is_some() && (is_new || !is_fresh) => {
                    is_fresh = !is_new;
                }
                Ok(_) => {
                    self.look()?;
                    return Ok(match self.own[at].at(&self.name)? {
                        Some(epoch) => Place::On(at, epoch),
                        None => Place::Off,
                    });
                }
                // A change of this device's own had waited, and is not to be made any
                // more, or the server does not take it. It is given up with that, and
                // what there is to do is worked out anew.
                Err(Error::Overtaken) => {}
                Err(Error::Server(why)) if !why.is::<Went>() => {}
                Err(Error::Refused | Error::Credential { .. }) if is_new => {}
                Err(Error::Refused | Error::Credential { .. }) if !is_fresh => {
                    self.read_with(at, welcome)?;
                    is_fresh = true;
                }
                Err(Error::Clock) => return Ok(Place::Late(at, self.is_off())),
                // What this device has of the team is in the way of being let in again. An
                // owner's makes a new team instead.
                Err(why @ Error::OutOfStep) if !self.r.is_owner => {
                    self.own[at].keys()?.set_aside(&self.name)?;
                    return Ok(Place::Stuck(at, self.gone(&why)));
                }
                Err(
                    why @ (Error::Refused
                    | Error::Credential { .. }
                    | Error::LeftBehind
                    | Error::OutOfStep
                    | Error::Invalid(_)
                    | Error::History),
                ) => return Ok(Place::Stuck(at, self.gone(&why))),
                Err(why) => return Err(plain(why)),
            }
        }
    }

    /// Reads from the record who has a seat now.
    fn look(&mut self) -> Result<()> {
        self.seats = team::seats(self.conn, self.r.core)?;
        Ok(())
    }

    /// Reads what the server has that the keys here open.
    fn read(&mut self) -> Result<()> {
        super::pull(self.conn, self.r, self.reading, self.keys, self.done)
    }

    /// The same with the keys that whoever lets this device in offers. The entry that lets
    /// somebody else in can be sealed with one of those, when they came before this device
    /// came back to a team that was made again. A key from anybody else opens nothing that a
    /// writer of this core sealed, and what it did not open is read again.
    fn read_with(&mut self, at: usize, welcome: Option<Commit>) -> Result<()> {
        let offered = match welcome {
            Some(welcome) => self.own[at].keys()?.offered(&self.name, &welcome),
            None => Ok(Vec::new()),
        };
        let mut lent = Vec::new();
        for (epoch, key) in (0..).zip(offered.unwrap_or_default()) {
            let number = self.number(epoch)?;
            if let Entry::Vacant(place) = self.keys.entry(number) {
                place.insert(*key.expose());
                lent.push(number);
            }
        }
        let read = self.read();
        for number in &lent {
            self.keys.remove(number);
        }
        if !lent.is_empty() {
            self.reread()?;
        }
        read
    }

    /// Has everything the server has read from the start the next time.
    fn reread(&mut self) -> Result<()> {
        let sql = "UPDATE core_remotes SET pulled = 0 WHERE core = ?1";
        self.conn.execute(sql, [self.r.core])?;
        *self.reading = Reading::after(0);
        self.done.unread.clear();
        Ok(())
    }

    /// Why a device cannot go on with the team, and what helps.
    fn gone(&self, why: &Error) -> String {
        let name = &self.r.name;
        match why {
            Error::OutOfStep => format!(
                "the server of {name} has lost keys its team had: a computer of its owner makes \
                 the team again when it syncs"
            ),
            why => format!(
                "this machine cannot follow the team of {name} any more ({why}): it is let in \
                 again when a computer of its owner syncs"
            ),
        }
    }

    /// Why a device cannot follow whose clock is not right, or that of somebody who came.
    fn is_off(&self) -> String {
        let now = i64::try_from(crag_core::store::stamp::now().as_secs()).unwrap_or(i64::MAX);
        format!(
            "this computer cannot follow the team of {} because of the date. Its clock says {}. \
             Set it right if that is wrong, and sync again. If it is right, the clock of a \
             computer that was just let in is wrong",
            self.r.name,
            local_time(now)
        )
    }

    /// Takes the team's keys into the ledger, and with them those from before the team.
    /// Says whether there were any new ones.
    ///
    /// Until this ledger is on a team it has keys that were wrapped with the secret of an
    /// invite. Others can have read that, and with the server's help put another key in
    /// the place of one. So each is compared with the team's own, which nobody else can
    /// make, and gives way to it. The secret is of no more use then, and goes.
    ///
    /// A key that came from a team is nobody else's. When the server was put back to an
    /// earlier day another one can have its number all the same, and then both are kept.
    ///
    /// `before` has what the server said of the keys from before the team, once it was asked.
    fn take(&mut self, at: usize, before: Option<Option<Vec<u8>>>) -> Result<bool> {
        let Some(last) = self.own[at].at(&self.name)? else {
            return Ok(false);
        };
        let (core, place) = (self.r.core, self.own[at].keys()?);
        let looks_at_all = !self.is_whole || self.is_unsure;
        if looks_at_all && before.is_none() {
            return Ok(false);
        }
        let mut given = Vec::new();
        for epoch in 0..=last {
            let number = self.number(epoch)?;
            if looks_at_all || !self.keys.contains_key(&number) {
                given.push((number, *place.core_key(&self.name, epoch)?.expose()));
            }
        }
        if let Some(sealed) = before.flatten() {
            let first = place.core_key(&self.name, 0)?;
            let before = open_before(&self.name, first.expose(), &sealed)?;
            // Whoever had the team's first key can seal this anew, also after they were
            // removed. So nothing in it is taken for a key that came with the team or later.
            given.extend(
                before
                    .into_iter()
                    .filter(|(number, _)| *number < self.first),
            );
        }

        let had = super::all_keys(self.conn, core)?;
        let (mut new, mut others, mut is_false) = (Keys::new(), Vec::new(), Vec::new());
        let was_on_one = was_on(self.conn, core)?;
        for (number, key) in &given {
            let known = new.get(number).or_else(|| self.keys.get(number));
            match known {
                _ if had.contains(&(*number, *key)) && *number < self.first => {}
                None => drop(new.insert(*number, *key)),
                Some(known) if known == key => {}
                // The team's own.
                Some(_) if *number >= self.first => {
                    match was_on_one {
                        true => others.push((*number, *key, true)),
                        false => is_false.push(*number),
                    }
                    new.insert(*number, *key);
                }
                Some(_) => others.push((*number, *key, false)),
            }
        }
        let lacks = match looks_at_all {
            true => self.r.is_owner && was_on_one && had.iter().any(|one| !given.contains(one)),
            false => self.lacks,
        };
        if self.is_whole && new.is_empty() && others.is_empty() && lacks == self.lacks {
            return Ok(false);
        }

        let change = record::begin(self.conn)?;
        for (number, key, is_number) in &others {
            super::keep_other(&change, core, (*number, key), *is_number)?;
        }
        for number in &is_false {
            let sql = "DELETE FROM core_keys WHERE core = ?1 AND epoch = ?2";
            change.execute(sql, params![core, number])?;
        }
        for (number, key) in &new {
            keep_key(&change, core, *number, key)?;
        }
        if !was_on_one {
            let sql = "UPDATE core_remotes SET member = ?2 WHERE core = ?1";
            change.execute(sql, params![core, hex(&random()?)])?;
        }
        raise_floor(&change, core, self.number(last)?)?;
        change.execute(
            "INSERT INTO core_teams (core, first, round, lacks) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (core) DO UPDATE
                SET round = CASE first WHEN excluded.first THEN round ELSE excluded.round END,
                    first = excluded.first, lacks = excluded.lacks",
            params![core, self.first, self.r.round, lacks],
        )?;
        change.commit()?;
        if !others.is_empty() {
            self.reread()?;
        }
        (self.is_whole, self.lacks) = (true, lacks);
        self.done.team.false_keys.extend(is_false);
        self.done.new_keys += new.len();
        let is_new = !new.is_empty() || !others.is_empty();
        self.keys.append(&mut new);
        Ok(is_new)
    }

    // --- What an owner does

    /// Makes the core's team with this ledger alone on it, or makes it again. Its keys
    /// come after every one there was. `current` is the number the server is at.
    ///
    /// The oldest key of this ledger makes it, and then lets in the one the ledger signs
    /// with like everybody else. The others have to know who made a team before they have
    /// a key of it, and that a newer key is this owner's can be sealed with a key they
    /// have not got.
    ///
    /// `is_gone` says that the server has none any more that this ledger could go on with.
    fn begin(&mut self, current: u32, is_gone: bool) -> Result<()> {
        let newest = self.keys.keys().last().copied();
        let reached = floor_of(self.conn, self.r.core)?.max(current);
        let first = match newest {
            None if reached == 0 => 0,
            newest => after(reached.max(newest.unwrap_or(0)))?,
        };
        // Another device of the owner must not let in again whoever was removed.
        if let Some(last) = self.seats.iter().filter_map(|seat| seat.removed).max() {
            if self.keys.contains_key(&current) {
                self.announce(last, current)?;
            }
        }

        self.first = first;
        self.name = wire::name(&self.r.id.0, first);
        (self.is_whole, self.is_unsure) = (false, false);
        let oldest = self.own.len() - 1;
        self.own[oldest].open()?;
        let place = self.own[oldest].keys()?;
        match place.create(&self.name) {
            // The answer to the first try was lost.
            Ok(()) | Err(Error::AlreadyAMember(_)) => {}
            Err(why) => return Err(why.into()),
        }
        let had = super::all_keys(self.conn, self.r.core)?;
        let before = match had.is_empty() {
            true => None,
            false => {
                let key = place.core_key(&self.name, 0)?;
                Some(seal_before(&self.name, key.expose(), &had)?)
            }
        };
        let start = wire::Start {
            core: self.r.id.0,
            first,
            member: self.own[oldest].member.clone(),
            fingerprint: place.fingerprint(&self.name)?.as_slice().try_into()?,
            before: before.clone(),
            put_back: self.r.round > 0 || is_gone,
        };
        if let Err(why) = self.r.post::<Value>(wire::START, &start) {
            // Another computer of this owner was faster, and the keys made here are
            // nobody's.
            if super::is_final(&why) {
                self.own[oldest].keys()?.forget(&self.name)?;
            }
            return Err(why);
        }
        self.take(oldest, Some(before))?;
        Ok(())
    }

    /// Does what the record says and the team does not yet, one change after another, and
    /// passes the keys that makes on to whoever is not on the team.
    fn keep(&mut self, said: Said, mut place: Place) -> Result<Place> {
        let mut out = self.out()?;
        let mut passed: Vec<Member> = Vec::new();
        let (mut has_begun, mut has_changed) = (false, false);
        // Each round is a change that is made, by this device or another, or somebody who
        // cannot be let in. What is left after so many rounds waits for the next sync.
        for _ in 0..20 + 4 * self.seats.len() {
            let (at, epoch) = match place {
                Place::On(at, epoch) if !self.lacks => (at, epoch),
                Place::Late(_, why) => bail!(why),
                // Another device of this owner is on the team, and lets this one in.
                Place::Off if !self.is_urgent(said, &out)? => break,
                // Nobody else could take this one out and let it in again, or give the team
                // the keys that only this one has.
                Place::Off | Place::Stuck(..) | Place::On(..) => {
                    ensure!(!has_begun, "the team of {} cannot be made", self.r.name);
                    self.begin(said.epoch, false)?;
                    (has_begun, has_changed) = (true, true);
                    (place, out) = (self.catch_up()?, self.out()?);
                    continue;
                }
            };
            self.end_ended(&out, self.number(epoch)?)?;
            let inside = self.members(at)?;
            let Some(step) = self.next((at, epoch), &inside, &out, &passed)? else {
                self.done.team.twice = self.used_twice(&inside);
                break;
            };
            if self.make((at, epoch), &step, &mut passed)? {
                has_changed = true;
                out.members.retain(|member| !step.ends.contains(member));
                self.out.extend(step.ends.into_iter().map(|m| m.name));
                match step.op {
                    Op::Add(member) => out.ready.retain(|ready| *ready != member),
                    // It comes back with what it left there.
                    Op::Remove(member) if out.lost.contains(&member) => {
                        out.lost.retain(|lost| *lost != member);
                        out.ready.push(member);
                    }
                    _ => {}
                }
            }
            place = self.catch_up()?;
        }
        if has_changed {
            out = self.out()?;
        }
        self.pass_on(&out)?;
        Ok(place)
    }

    /// Whether the core needs a new key now, because somebody was removed who has the one
    /// it is at.
    fn is_urgent(&self, said: Said, out: &Out) -> Result<bool> {
        Ok(floor_of(self.conn, self.r.core)? > said.epoch || !out.members.is_empty())
    }

    fn out(&self) -> Result<Out> {
        self.r.get_json(wire::OUT, &[])
    }

    /// Ends the seats of those whose token the server ended, as `crag core remove-member`
    /// does for a label. Never that of an owner: it is another computer of this person, and
    /// a server that lies would have one of them take out the other for good. The core gets
    /// a new key all the same.
    fn end_ended(&mut self, out: &Out, number: u32) -> Result<()> {
        let mut has_ended = false;
        for member in &out.members {
            let next = after(number.max(floor_of(self.conn, self.r.core)?))?;
            let key = match self.seat(member) {
                Some(seat) if seat.is_owner => continue,
                Some(seat) => seat.key,
                // It never said here that it has the seat. The invite it came with has
                // it, unless there is another for somebody new.
                None => match self.unused(&member.name) {
                    Some(invite) if self.secret_of(&member.name)?.is_none() => invite,
                    _ => continue,
                },
            };
            has_ended |= team::remove_key(self.conn, self.install, self.r.core, &key, next)?;
        }
        match has_ended {
            true => self.look(),
            false => Ok(()),
        }
    }

    /// The key of an invite with this label that nobody has signed with.
    fn unused(&self, label: &str) -> Option<[u8; 32]> {
        let is_open = |seat: &&Seat| {
            seat.is_invite && seat.until.is_none() && heirs(&self.seats, &seat.key).is_empty()
        };
        let mut open = self.seats.iter().filter(is_open);
        open.find(|seat| seat.label == label).map(|seat| seat.key)
    }

    /// What an owner's device has to do next, as key `at` of this ledger. Whoever was
    /// removed goes first, in the order they were: what was saved after that must not go
    /// out while they are on the team.
    fn next(
        &self,
        (at, epoch): (usize, u64),
        inside: &[Member],
        out: &Out,
        passed: &[Member],
    ) -> Result<Option<Step>> {
        let (me, number) = (&self.own[at].member, self.number(epoch)?);
        let removal = |member: &Member| self.seat(member).and_then(|seat| seat.removed);
        let removed = inside.iter().filter(|member| self.is_removed(member));
        if let Some(member) = removed.min_by_key(|member| removal(member)) {
            return Ok(Some(Step {
                op: Op::Remove(member.clone()),
                rests_on: removal(member),
                ends: self.ending(Some(member), number, out),
            }));
        }
        // Somebody was removed who was not on the team, and has the core's key all the
        // same: it had been wrapped for them.
        if floor_of(self.conn, self.r.core)? > number || !out.members.is_empty() {
            return Ok(Some(Step {
                op: Op::Renew(me.clone()),
                rests_on: self.seats.iter().filter_map(|seat| seat.removed).max(),
                ends: self.ending(None, number, out),
            }));
        }

        for seat in Seated::of(&self.seats).now {
            let member = member_of(seat)?;
            let can_come = out.ready.contains(&member) && !passed.contains(&member);
            if can_come && !inside.contains(&member) {
                return Ok(Some(Step {
                    op: Op::Add(member),
                    rests_on: Some(seat.let_in),
                    ends: Vec::new(),
                }));
            }
        }
        // Whose new key is on the team leaves it with the old one, and whose device
        // cannot go on leaves it to be let in again.
        let is_in = |key: &[u8; 32]| inside.iter().any(|member| member.key.as_bytes() == key);
        let is_done = |member: &&Member| {
            let heirs = self.seat(member).map(|seat| heirs(&self.seats, &seat.key));
            let has_heir = heirs.is_some_and(|heirs| heirs.iter().any(|heir| is_in(&heir.key)));
            *member != me && (has_heir || out.lost.contains(member))
        };
        Ok(inside.iter().find(is_done).map(|member| Step {
            op: Op::Remove(member.clone()),
            rests_on: None,
            ends: Vec::new(),
        }))
    }

    /// Whose seats end with a change, by each of their keys: that of the member it takes
    /// off the team, those that were removed since key `number` was made, and those the
    /// server ended.
    fn ending(&self, member: Option<&Member>, number: u32, out: &Out) -> Vec<Member> {
        let seat_of = |key: &[u8]| root(&self.seats, key).map(|root| root.key);
        let leaves = member.and_then(|member| seat_of(member.key.as_bytes()));
        let ends = |seat: &&Seat| match seat.until {
            Some(until) => until > number || leaves.is_some() && seat_of(&seat.key) == leaves,
            None => false,
        };
        let ends = self.seats.iter().filter(ends);
        let ends = ends.filter_map(|seat| member_of(seat).ok());
        let ends: BTreeSet<Member> = ends.chain(out.members.iter().cloned()).collect();
        ends.into_iter().collect()
    }

    /// Makes one change. `false` when it was not made and there is to be looked again:
    /// somebody else's came first, or whom it is about cannot be let in now.
    fn make(
        &mut self,
        (at, epoch): (usize, u64),
        step: &Step,
        passed: &mut Vec<Member>,
    ) -> Result<bool> {
        if let Some(entry) = step.rests_on {
            if !self.announce(entry, self.number(epoch)?)? {
                return Ok(false);
            }
        }
        let line = Line {
            ends: step.ends.clone(),
            ..self.line(at)
        };
        let made = Client {
            keys: self.own[at].keys()?,
            server: &line,
            team: &self.signed(Some(epoch)),
        }
        .change(&self.name, &step.op);
        if self.take(at, None)? {
            self.read()?;
        }
        match (made, &step.op) {
            (Ok(_), op) => {
                if let Op::Add(member) = op {
                    // From now on its keys come from the team. The secret they were
                    // wrapped with was in the invite, which others can have read since.
                    self.conn.execute(
                        "DELETE FROM core_members WHERE core = ?1 AND label = ?2",
                        params![self.r.core, member.name],
                    )?;
                }
                Ok(true)
            }
            (Err(Error::Overtaken), _) => Ok(false),
            // Its device has to sync first, or the server knows that it is out.
            (Err(Error::NoKeyPackage | Error::Refused), Op::Add(member)) => {
                passed.push(member.clone());
                Ok(false)
            }
            (Err(why @ (Error::Invalid(_) | Error::Clock)), Op::Add(member)) => {
                let why = match why {
                    Error::Clock => "its clock or that of this computer is wrong by days".into(),
                    why => format!("what its computer left for that is {why}"),
                };
                self.done.team.outside.push((member.name.clone(), why));
                passed.push(member.clone());
                Ok(false)
            }
            (Err(Error::Server(why)), Op::Add(member)) if !why.is::<Went>() => {
                passed.push(member.clone());
                Ok(false)
            }
            (Err(why), _) => Err(plain(why)),
        }
    }

    /// Sends what this ledger signed up to entry `last`, under key `number`, so that
    /// whoever judges the next change has it. `false` when the server is past that key.
    fn announce(&mut self, last: i64, number: u32) -> Result<bool> {
        if !team::is_unsent(self.conn, last)? {
            return Ok(true);
        }
        let key = self.keys.get(&number);
        let sending = Sending {
            conn: self.conn,
            r: self.r,
            sealer: super::sits(self.conn, self.install, self.r.core)?,
            epoch: number,
            epoch_key: *key.ok_or_else(|| no_key(self.r, number))?,
            until: Some(last),
        };
        match sending.push(self.done) {
            Err(why) if status(&why) == Some(409) => Ok(false),
            // The core is full, and an owner can always remove somebody. The entry goes
            // out once there is room.
            Err(why) if status(&why) == Some(413) => Ok(true),
            sent => sent.map(|()| true),
        }
    }

    /// Whose invite more than one machine used, and who is not on the team for that.
    fn used_twice(&self, inside: &[Member]) -> Vec<String> {
        let is_in = |seat: &&Seat| inside.iter().any(|m| m.key.as_bytes() == seat.key);
        let twice = Seated::of(&self.seats).twice.into_iter();
        let twice = twice.filter(|seat| !is_in(seat));
        let labels: BTreeSet<String> = twice.map(|seat| seat.label.clone()).collect();
        labels.into_iter().collect()
    }

    /// Leaves the keys somebody is missing who is not on the team, each wrapped for them.
    fn pass_on(&mut self, out: &Out) -> Result<()> {
        let (mut envelopes, mut end, mut without) = (Vec::new(), Vec::new(), Vec::new());
        // Another computer of an owner that may have made the invite.
        let others = self.seats.iter().filter(|seat| {
            let is_live = seat.until.is_none() && !seat.is_invite;
            seat.is_owner && is_live && seat.label != self.r.label
        });
        let others: BTreeSet<String> = others.map(|seat| seat.label.clone()).collect();
        for Without { label, has } in &out.without {
            let own = *label == self.r.label;
            let secret = match own {
                true => Some(self.own_secret(has.is_none())?),
                false => self.secret_of(label)?,
            };
            let Some(secret) = secret else {
                let has_seat = |seat: &Seat| seat.label == *label && seat.until.is_none();
                if !self.seats.iter().any(has_seat) {
                    end.push(label.clone());
                } else if self.unused(label).is_some() {
                    without.push(label.clone());
                }
                // Anybody else has a device, which is let into the team when it has left
                // what that takes.
                continue;
            };
            for (epoch, key) in self.keys.iter().filter(|(epoch, _)| Some(**epoch) > *has) {
                envelopes.push(ForMember {
                    label: label.clone(),
                    epoch: *epoch,
                    key: wrap_epoch(&secret, &self.r.id, label, *epoch, key)?,
                });
            }
        }
        let again = out.again.iter();
        let again = again.map(|again| (again.label.clone(), local_time(again.at)));
        self.done.team.again = again.collect();
        self.done.team.others = others.into_iter().collect();
        (self.done.team.without, self.done.team.later) = match self.done.team.others.is_empty() {
            true => (without, Vec::new()),
            false => (Vec::new(), without),
        };
        while !envelopes.is_empty() || !end.is_empty() {
            let rest = envelopes.split_off(envelopes.len().min(ENVELOPES));
            let body = Rotate {
                core: self.r.id.0,
                envelopes: std::mem::replace(&mut envelopes, rest),
                end: std::mem::take(&mut end),
            };
            let passed: Rotated = self.r.post("/v2/rotate", &body)?;
            self.out.extend(passed.removed);
        }
        Ok(())
    }

    /// The secret an owner wraps keys with for itself. It is never sent, and is in every
    /// backup of this ledger from then on. `is_first` when nothing is wrapped with it yet:
    /// an owner that came by an invite has only the one that was in there, which others
    /// can have read since.
    fn own_secret(&self, is_first: bool) -> Result<[u8; 32]> {
        let core = self.r.core;
        if is_first {
            let new = hex(&random()?);
            let sql = "UPDATE core_remotes SET member = ?2 WHERE core = ?1";
            self.conn.execute(sql, params![core, new])?;
        }
        let sql = "SELECT member FROM core_remotes WHERE core = ?1";
        secret(
            &self
                .conn
                .query_row(sql, [core], |r| r.get::<_, String>(0))?,
        )
    }

    /// The secret an owner wraps keys with for somebody who is not on the team.
    fn secret_of(&self, label: &str) -> Result<Option<[u8; 32]>> {
        let sql = "SELECT secret FROM core_members WHERE core = ?1 AND label = ?2";
        let kept: Option<String> = self
            .conn
            .query_row(sql, params![self.r.core, label], |r| r.get(0))
            .optional()?;
        kept.map(|kept| secret(&kept)).transpose()
    }

    /// The number of the key to seal with. Whoever is not on the team seals with the one
    /// the server is at, once an owner has passed it on.
    fn number_to_seal_with(&self, place: &Place, said: Said) -> Result<u32> {
        let Place::On(at, epoch) = place else {
            // This machine's key of that number can be another one than the server's.
            let is_theirs = match self.is_whole {
                true => !self.is_unsure,
                false => self.r.round == 0 || said.is_wrapped,
            };
            ensure!(
                is_theirs || !self.keys.contains_key(&said.epoch),
                "the server of {} was put back to an earlier day, and this computer has to be let \
                 in again: that is done when a computer of its owner syncs, and what you save \
                 here is sent after that",
                self.r.name
            );
            return Ok(said.epoch);
        };
        let inside = self.members(*at)?;
        if let Some(member) = inside.iter().find(|member| self.is_removed(member)) {
            bail!(
                "{} was removed from {}, and the core has no new key yet: nothing is sent until a \
                 computer of its owner has synced",
                printable(&member.name),
                self.r.name
            );
        }
        // The server has said that there is a later key, and has not shown the change
        // that made it.
        let number = self.number(*epoch)?;
        ensure!(number >= said.epoch, no_key(self.r, said.epoch));
        Ok(number)
    }
}

// --- Who has a seat

fn member_of(seat: &Seat) -> Result<Member> {
    Ok(Member {
        name: seat.label.clone(),
        key: PublicKey::from_bytes(&seat.key)?,
    })
}

/// The keys this one gave its seat to.
fn heirs<'a>(seats: &'a [Seat], key: &[u8; 32]) -> Vec<&'a Seat> {
    let is_heir = |seat: &&Seat| seat.from.as_ref() == Some(key);
    seats.iter().filter(is_heir).collect()
}

/// The first key of the seat that this one has.
fn root<'a>(seats: &'a [Seat], key: &[u8]) -> Option<&'a Seat> {
    let find = |key: &[u8]| seats.iter().find(|seat| seat.key == key);
    let mut at = find(key)?;
    // Each came after the one it is from. The bound is for a ledger that is damaged.
    for _ in 0..seats.len() {
        match at.from.as_ref().and_then(|from| find(from)) {
            Some(from) => at = from,
            None => break,
        }
    }
    Some(at)
}

/// Who should be on the team.
struct Seated<'a> {
    /// The key each seat is written from now.
    now: Vec<&'a Seat>,
    /// The same of an invite that more than one machine used. Somebody read the line it
    /// was not for, and nobody here can tell which of them that is.
    twice: Vec<&'a Seat>,
}

impl Seated<'_> {
    fn of(seats: &[Seat]) -> Seated<'_> {
        let is_now = |seat: &&Seat| {
            seat.until.is_none() && !seat.is_invite && heirs(seats, &seat.key).is_empty()
        };
        let is_twice = |seat: &&Seat| {
            let root = root(seats, &seat.key).filter(|root| root.is_invite);
            root.is_some_and(|root| heirs(seats, &root.key).len() > 1)
        };
        let (twice, now) = seats.iter().filter(is_now).partition(is_twice);
        Seated { now, twice }
    }
}

/// What this device judges changes of the team by: what owners signed.
struct Signed<'a> {
    conn: &'a Connection,
    core: i64,
    first: u32,
    reached: u64,
    seats: &'a [Seat],
    looked: Option<u64>,
}

impl AuthenticationService for Signed<'_> {
    /// A device is its key, and stays that after it was removed.
    type Principal = [u8; 32];

    fn validate(&self, _team: &str, member: &Member) -> Result<[u8; 32], String> {
        let key = member.key.as_bytes();
        let known = |seat: &&Seat| seat.key == key && seat.label == member.name;
        let known = self.seats.iter().find(known).map(|seat| seat.key);
        known.ok_or_else(|| "no owner let this key in under that name".into())
    }

    /// Owners may, until the first key they do not get any more.
    fn may(&self, _team: &str, epoch: u64, by: &[u8; 32], _op: &Op) -> bool {
        let number = u64::from(self.first).saturating_add(epoch);
        let owns = |seat: &Seat| {
            let still = |until| number < u64::from(until);
            seat.key == *by && seat.is_owner && seat.until.is_none_or(still)
        };
        self.seats.iter().any(owns)
    }

    /// The newest key this ledger was given. A removal that is signed speaks of one that
    /// is not made yet.
    fn reached(&self, _team: &str) -> u64 {
        self.reached
    }

    /// Nobody is let in who has lost the seat since this was worked out. So the record is
    /// asked again, and the change is made only on top of what this device has read.
    fn wants(&self, _team: &str, epoch: u64, op: &Op) -> bool {
        let Op::Add(member) = op else {
            return true;
        };
        let has_looked = self.looked.map(|looked| looked + 1) == Some(epoch);
        let seats = team::seats(self.conn, self.core).unwrap_or_default();
        let seated = Seated::of(&seats).now.into_iter();
        let mut seated = seated.filter_map(|seat| member_of(seat).ok());
        has_looked && seated.any(|seated| seated == *member)
    }
}

// --- The server

/// What went wrong on the way to the server, to come out of crag_mls as it went in.
#[derive(Debug)]
struct Went(anyhow::Error);

impl std::fmt::Display for Went {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for Went {}

fn plain(why: Error) -> anyhow::Error {
    match why {
        Error::Server(why) => match why.downcast::<Went>() {
            Ok(went) => went.0,
            Err(why) => anyhow!("the server refused a change of the team: {why}"),
        },
        why => why.into(),
    }
}

/// The way of one key of this ledger to the server.
struct Line<'a> {
    r: &'a Remote,
    first: u32,
    member: Member,
    /// Whether to ask for the keys from before the team, and what the server said when it
    /// was asked.
    needs_before: bool,
    before: RefCell<Option<Option<Vec<u8>>>>,
    /// The commit that lets this key in, while it has not joined.
    welcome: RefCell<Option<Commit>>,
    /// Whose seats end with the change that is posted.
    ends: Vec<Member>,
}

impl Line<'_> {
    fn ask<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ServerError> {
        self.r.post(path, body).map_err(|why| Went(why).into())
    }

    fn fetches(&self, at: Option<u64>, lost: bool) -> Fetch {
        Fetch {
            core: self.r.id.0,
            first: self.first,
            member: self.member.clone(),
            at,
            before: self.needs_before,
            lost,
        }
    }

    /// Tells an owner that this device is on the team and cannot go on. When it said so a
    /// short time ago it gives the time from which an owner hears it again.
    fn says_it_is_lost(&self) -> Result<Option<i64>> {
        let fetched: Fetched = self.r.post(wire::FETCH, &self.fetches(None, true))?;
        Ok(fetched.heard_at)
    }

    /// Whether the server has this key on the team.
    fn is_inside(&self) -> Result<bool> {
        let fetched: Fetched = self.r.post(wire::FETCH, &self.fetches(None, false))?;
        Ok(fetched.news.epoch.is_some())
    }
}

impl DeliveryService for Line<'_> {
    fn fetch(&self, _team: &str, at: Option<u64>) -> Result<News, ServerError> {
        let fetched: Fetched = self.ask(wire::FETCH, &self.fetches(at, false))?;
        if self.needs_before {
            self.before.replace(Some(fetched.before));
        }
        let mut commits = fetched.news.commits.iter();
        let welcome = commits.find(|commit| commit.welcome.is_some());
        self.welcome.replace(welcome.cloned());
        Ok(fetched.news)
    }

    fn publish(&self, _team: &str, packages: &KeyPackages) -> Result<(), ServerError> {
        let body = wire::Publish {
            core: self.r.id.0,
            first: self.first,
            member: self.member.clone(),
            packages: packages.clone(),
        };
        self.ask::<Value>(wire::PUBLISH, &body).map(|_| ())
    }

    fn key_package(&self, _team: &str, of: &Member) -> Result<Option<Vec<u8>>, ServerError> {
        let body = wire::KeyPackage {
            core: self.r.id.0,
            first: self.first,
            member: self.member.clone(),
            of: of.clone(),
        };
        let given: Package = self.ask(wire::KEY_PACKAGE, &body)?;
        Ok(given.package)
    }

    fn post(&self, _team: &str, commit: &Commit) -> Result<Posted, ServerError> {
        let body = wire::Post {
            core: self.r.id.0,
            first: self.first,
            member: self.member.clone(),
            commit: commit.clone(),
            ends: self.ends.clone(),
        };
        self.ask(wire::POST, &body)
    }
}

// --- The keys from before a team

/// Every key a core had before its team was made, sealed under the first one of the team.
/// Whoever is let in gets that one with the team's others, and can read what is older too.
fn seal_before(team: &str, first: &[u8; 32], keys: &[(u32, [u8; 32])]) -> Result<Vec<u8>> {
    Ok(Cipher::new(first).seal(BEFORE, &[team.as_bytes()], &numbered(keys))?)
}

fn open_before(team: &str, first: &[u8; 32], sealed: &[u8]) -> Result<Vec<(u32, [u8; 32])>> {
    let opened = Cipher::new(first).open(BEFORE, &[team.as_bytes()], sealed);
    let opened = opened.context("the keys from before the team do not open")?;
    from_numbered(opened.expose())
}

/// Keys one after another, each behind its number.
pub(super) fn numbered(keys: &[(u32, [u8; 32])]) -> Vec<u8> {
    let mut all = Vec::with_capacity(keys.len() * NUMBERED);
    for (number, key) in keys {
        all.extend(number.to_be_bytes());
        all.extend(key);
    }
    all
}

pub(super) fn from_numbered(all: &[u8]) -> Result<Vec<(u32, [u8; 32])>> {
    let (all, rest) = all.as_chunks::<NUMBERED>();
    ensure!(
        rest.is_empty(),
        "the keys from before the team are cut short"
    );
    let numbered = |one: &[u8; NUMBERED]| -> Result<(u32, [u8; 32])> {
        let (number, key) = one.split_at(4);
        Ok((u32::from_be_bytes(number.try_into()?), key.try_into()?))
    };
    all.iter().map(numbered).collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{copy_to, same, why, Bed, Between, Machine};
    use super::super::{end_seat, join, ready, sync, Invite, Page};
    use super::*;
    use crate::serve::leaves;
    use crate::wire::PAGE_MAX;
    use crag_mls::server as mls;
    use crag_record::seal::{open_epoch, Envelope};
    use crag_record::{sign, Draft, LetIn, Payload};

    /// The number of the first key of the team a machine is on, and what it is called.
    fn team_of(m: &Machine) -> (u32, String) {
        let first = taken(&m.conn, m.core()).unwrap().unwrap();
        (first, wire::name(&m.remote().id.0, first))
    }

    fn own(m: &Machine) -> Vec<Own> {
        Own::all(&m.conn, &m.install, &m.remote()).unwrap()
    }

    /// Everybody on the team, as this machine has it.
    fn on(m: &Machine) -> Vec<String> {
        let members = own(m)[0].keys().unwrap().members(&team_of(m).1).unwrap();
        let mut labels: Vec<String> = members.into_iter().map(|member| member.name).collect();
        labels.sort();
        labels
    }

    /// The same as the server has it.
    fn at_the_server(bed: &Bed, m: &Machine) -> Vec<String> {
        let members = mls::members(&bed.db(), &team_of(m).1).unwrap();
        let mut labels: Vec<String> = members.into_iter().map(|member| member.name).collect();
        labels.sort();
        labels
    }

    fn count(bed: &Bed, sql: &str) -> i64 {
        bed.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }

    /// All the server has of the core, as whoever is on it gets it.
    fn entries(m: &Machine) -> Vec<Envelope> {
        let page = m.remote().get("/v2/pull", &[], PAGE_MAX).unwrap();
        let entries = Page::read(&page).unwrap().entries.into_iter();
        entries.map(|(_, sealed)| sealed).collect()
    }

    /// They are on one team, with the same keys and the same entries.
    fn in_step(bed: &Bed, all: &[&Machine]) {
        for m in all {
            m.synced();
        }
        for m in all {
            m.synced();
        }
        let mut labels: Vec<String> = all.iter().map(|m| m.remote().label).collect();
        labels.sort();
        for m in all {
            assert_eq!(on(m), labels, "{}", m.remote().label);
            assert_eq!(m.keys(), all[0].keys(), "{}", m.remote().label);
            same(m, all[0]);
            m.assert_verifies();
        }
        assert_eq!(at_the_server(bed, all[0]), labels);
    }

    fn folder(m: &Machine) -> PathBuf {
        team::folder(&m.conn, m.core()).unwrap()
    }

    // --- What the site says

    /// The pages for teams and for security, in the order people do it.
    #[test]
    fn a_team_from_its_first_note_to_the_day_somebody_leaves() {
        let bed = Bed::new("team-story");
        let emily = bed.owner();
        emily.save("tax", "Prices include tax.");
        emily.synced();
        let line = emily.invite("Josh").unwrap().line;

        // Josh joins while Emily's laptop is closed, and has the notes. She has his.
        let josh = bed.machine("josh", "clone-of-josh");
        josh.clone_of(&emily);
        josh.join(&line).unwrap();
        assert_eq!(josh.answers("tax"), ["Prices include tax."]);
        josh.save("refunds", "Refunds take 30 days.");
        josh.synced();
        assert_eq!(at_the_server(&bed, &emily), ["laptop"]);
        let done = emily.synced();
        assert_eq!(emily.answers("refunds"), ["Refunds take 30 days."]);
        assert_eq!(
            (&done.team.came, &done.team.left),
            (&vec!["Josh".into()], &vec![])
        );
        assert_eq!(on(&emily), ["Josh", "laptop"]);

        // His keys come from the team now. None is left for him at the server, and what
        // they were wrapped with is forgotten: it was in the invite.
        let left = "SELECT COUNT(*) FROM key_envelopes WHERE label = 'Josh'";
        assert_eq!(count(&bed, left), 0);
        let secrets = "SELECT COUNT(*) FROM core_members WHERE core = ?1";
        assert_eq!(emily.one::<i64>(secrets, emily.core()), 0);
        in_step(&bed, &[&emily, &josh]);

        // Ashley joins later, and gets every note from day one.
        let ashley = bed.member(&emily, "Ashley");
        assert_eq!(ashley.answers("tax"), ["Prices include tax."]);
        assert_eq!(ashley.answers("refunds"), ["Refunds take 30 days."]);
        in_step(&bed, &[&emily, &josh, &ashley]);

        // Josh leaves. His laptop cannot open what is saved after that, whatever the
        // server gives it.
        let (_, name) = team_of(&josh);
        let (his, at) = (own(&josh), own(&josh)[0].at(&name).unwrap());
        let last = josh.newest();
        assert_eq!(emily.remove("Josh").unwrap(), [] as [&str; 0]);
        emily.save("prices", "Prices go up on March 1.");
        emily.synced();
        ashley.save("image", "Keep the old image library.");
        ashley.synced();
        in_step(&bed, &[&emily, &ashley]);
        assert_eq!(emily.newest(), last + 1);
        assert!(why(josh.sync()).contains("is not a member of acme/backend any more"));
        let all = entries(&ashley);
        let after: Vec<&Envelope> = all.iter().filter(|sealed| sealed.epoch > last).collect();
        assert!(after.len() >= 2);
        assert!(!after.iter().any(|sealed| josh.opens(sealed)));
        assert!(all
            .iter()
            .filter(|e| e.epoch <= last)
            .all(|sealed| josh.opens(sealed)));

        let ashleys = own(&ashley);
        let news = Line {
            r: &ashley.remote(),
            first: team_of(&ashley).0,
            member: ashleys[0].member.clone(),
            needs_before: false,
            before: RefCell::default(),
            welcome: RefCell::default(),
            ends: vec![],
        }
        .fetch("", at)
        .unwrap();
        assert_eq!(news.commits.len(), 1);
        let place = his[0].keys().unwrap();
        for commit in &news.commits {
            assert_eq!(place.process(&name, commit, &|_| true).unwrap().added, []);
        }
        assert!(matches!(place.epoch(&name), Err(Error::Removed)));
        assert!(matches!(
            place.core_key(&name, news.commits[0].epoch),
            Err(Error::NoKey(_))
        ));
        assert_eq!(
            josh.answers("tax"),
            ["Prices include tax."],
            "he keeps what he had"
        );

        // The server never had a key of the core.
        let files = ["cores.db", "cores.db-wal"].map(|file| bed.dir.join(file));
        let files = files.map(|file| std::fs::read(file).unwrap_or_default());
        for key in emily.keys().values() {
            assert!(!files.concat().windows(32).any(|at| at == key));
        }
    }

    #[test]
    fn what_became_of_the_team_is_said_in_whole_lines() {
        assert_eq!(Followed::default().text(), "");
        let followed = Followed {
            came: vec!["Ashley".into()],
            left: vec!["Josh".into()],
            twice: vec!["Megan".into()],
            without: vec!["Tyler".into()],
            later: vec!["Sarah".into()],
            others: vec!["laptop".into(), "tower".into()],
            outside: vec![("Ben".into(), "its clock is wrong by days".into())],
            again: vec![("Ann".into(), "2027-01-02 10:00".into())],
            false_keys: vec![3],
        };
        assert_eq!(
            followed.text(),
            "  Ashley is on the team now, and can open every note.\n  \
               Josh is off the team, and cannot open what is saved from now on.\n  \
               More than one machine used the invite of Megan, so none of them is let into the \
             team:\n  remove Megan and invite again.\n  \
               This ledger cannot pass the new key on to Tyler: remove Tyler and invite again.\n  \
               Sarah gets the new key when laptop or tower syncs: the invite was made there.\n  \
               Ben could not be let into the team: its clock is wrong by days. Ben can open what \
             is\n  there, with the keys the invite came with.\n  \
               Ann cannot follow the team again, a short time after it was let back in. That is \
             done once\n  a day, next after 2027-01-02 10:00. Is the clock of Ann right?\n  \
               Key 3 was not the team's: the server or somebody who saw the invite had put another \
             one in\n  its place. This computer has the right one now. Whoever made the other can \
             read what this\n  computer sent with it, and the others cannot: save it again.\n"
        );
    }

    // --- Those who were not there

    /// Each change has to be judged by entries that only the key before it opens.
    #[test]
    fn a_member_that_was_away_for_weeks_reads_everything_at_its_next_sync() {
        let bed = Bed::new("team-weeks");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let read = entries(&tower).len();
        let mut guests = Vec::new();
        for n in 0..6 {
            let label = format!("guest {n}");
            let guest = bed.member(&laptop, &label);
            guest.save(&label, "before it is on the team");
            guest.synced();
            laptop.synced();
            guest.save(&label, "and after");
            guest.synced();
            laptop.save("week", &format!("week {n}"));
            laptop.synced();
            if n % 2 == 0 {
                laptop.remove(&label).unwrap();
            } else {
                guests.push(guest);
            }
        }
        let (before, now) = (tower.newest(), laptop.newest());
        assert_eq!(now - before, 6 + 3);
        let done = tower.synced();
        assert_eq!(done.new_keys, 9);
        assert_eq!(done.team.came, ["guest 1", "guest 3", "guest 5"]);
        assert_eq!(done.team.left, [] as [&str; 0]);
        assert_eq!(done.pulled, entries(&tower).len() - read, "each once");
        assert_eq!(tower.answers("week"), ["week 5"]);
        assert_eq!(tower.answers("guest 0"), ["and after"]);
        same(&tower, &laptop);
        tower.save("week", "back again");
        let mut all = vec![&laptop, &tower];
        all.extend(&guests);
        in_step(&bed, &all);
        assert_eq!(laptop.answers("week"), ["back again"]);
    }

    /// Whoever reads the line of an invite later has the secret the first keys were
    /// wrapped with, and here also a server that kept them.
    #[test]
    fn an_invite_that_somebody_else_read_opens_nothing_that_is_saved_later() {
        let bed = Bed::new("team-line");
        let laptop = bed.owner();
        laptop.save("s", "the first");
        let line = laptop.invite("desktop").unwrap().line;
        let db = bed.db();
        let keeps = "CREATE TABLE kept AS SELECT * FROM key_envelopes WHERE label = 'desktop'";
        db.execute_batch(keeps).unwrap();
        let desktop = bed.machine("desktop", "backend");
        desktop.clone_of(&laptop);
        desktop.join(&line).unwrap();
        in_step(&bed, &[&laptop, &desktop]);
        laptop.save("s", "the second");
        in_step(&bed, &[&laptop, &desktop]);

        let invite = Invite::read(&line).unwrap();
        let mut stmt = db.prepare("SELECT epoch, blob FROM kept").unwrap();
        let kept = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, Vec<u8>>(1)?)));
        let id = laptop.remote().id;
        let opened: Keys = kept
            .unwrap()
            .map(|kept| {
                let (epoch, wrapped) = kept.unwrap();
                let key = open_epoch(&invite.pass.member, &id, "desktop", epoch, &wrapped).unwrap();
                (epoch, key.expose().as_slice().try_into().unwrap())
            })
            .collect();
        assert_eq!(opened.keys().max(), Some(&invite.pass.epoch));
        assert!(laptop.newest() > invite.pass.epoch);

        // With the server's help the thief takes the seat as well, by signing with the
        // key of the invite a second time. The owner sees that two did, and lets in
        // neither the one nor the other from then on. Who is on the team stays.
        db.execute("UPDATE invites SET used_by = NULL", []).unwrap();
        let thief = bed.machine("thief", "backend");
        let refused = why(thief.join(&line));
        assert!(
            refused.contains("no key as new as this invite"),
            "{refused}"
        );
        db.execute_batch("INSERT INTO key_envelopes SELECT * FROM kept")
            .unwrap();
        db.execute("UPDATE invites SET used_by = NULL", []).unwrap();
        assert!(thief.join(&line).is_err());
        let stolen = fork(&laptop, &invite);
        let sealer = ready(&laptop.conn, &laptop.install, laptop.core()).unwrap();
        let newest = laptop.newest();
        let sealed = sealer
            .seal(&stolen, newest, &laptop.keys()[&newest])
            .unwrap();
        laptop.push(&sealer, &sealed.to_bytes());
        let done = laptop.synced();
        assert_eq!(done.team.twice, ["desktop"]);
        assert_eq!(on(&laptop), ["desktop", "laptop"]);
        assert_eq!(laptop.newest(), newest);
    }

    /// What somebody signs who has the key of an invite: it gives its seat to one more
    /// key.
    fn fork(m: &Machine, invite: &Invite) -> crag_record::Entry {
        let key = SigningKey::from_seed(&invite.seed).unwrap();
        let let_in = "SELECT e.id, e.height FROM record_writers w
                        JOIN record_entries e ON e.n = w.let_in WHERE w.key = ?1";
        let public = *key.verifying_key().as_bytes();
        let (id, height): ([u8; 32], u32) = m
            .conn
            .query_row(let_in, [public], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        let payload = Payload::Writer(LetIn::Continues {
            key: *SigningKey::generate().unwrap().verifying_key().as_bytes(),
        });
        let draft = Draft {
            core: Some(m.remote().id),
            seq: 0,
            height: height + 1,
            created_at: 1,
            prev: crag_record::Id(id),
            parents: vec![],
            behind: None,
            payload: &payload,
        };
        sign(&draft, &key, [7; 32]).unwrap().1
    }

    /// Somebody who was invited and did not come has the core's key all the same, when
    /// the server helps. So the core gets another one, although nobody leaves the team.
    #[test]
    fn an_invite_that_is_taken_back_gives_the_core_a_new_key() {
        let bed = Bed::new("team-back");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let line = laptop.invite("den").unwrap().line;
        let before = laptop.newest();
        assert_eq!(laptop.remove("den").unwrap(), [] as [&str; 0]);
        assert_eq!(laptop.newest(), before + 1);
        let den = bed.machine("den", "backend");
        let refused = why(den.join(&line));
        assert!(
            refused.contains("the owner took this invite back"),
            "{refused}"
        );
        in_step(&bed, &[&laptop, &tower]);

        // The same for one who joined and was not on the team yet.
        let line = laptop.invite("den").unwrap().line;
        den.join(&line).unwrap();
        let r = laptop.remote();
        end_seat(&laptop.conn, &laptop.install, &r, "den", &[]).unwrap();
        laptop.synced();
        assert!(why(den.sync()).contains("not a member of acme/backend any more"));
        laptop.save("s", "after the den");
        in_step(&bed, &[&laptop, &tower]);
        let after = entries(&laptop);
        let after = after
            .iter()
            .filter(|sealed| sealed.epoch == laptop.newest());
        assert!(after.count() > 0);
        assert!(!entries(&laptop)
            .iter()
            .any(|e| e.epoch == laptop.newest() && den.opens(e)));
        let invites = "SELECT COUNT(*) FROM invites WHERE label = 'den'";
        assert_eq!(count(&bed, invites), 0);
    }

    // --- At the same time

    /// An agent's crag and a person's commands use one ledger, and one place on the team.
    #[test]
    fn two_programs_of_the_owner_change_the_team_at_once() {
        let bed = Bed::new("team-at-once");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let goes = bed.member(&laptop, "goes");
        in_step(&bed, &[&laptop, &tower, &goes]);
        let comes: Vec<Machine> = ["ann", "bob", "cat"]
            .map(|name| bed.member(&laptop, name))
            .into();
        let ledger = PathBuf::from(laptop.conn.path().unwrap());
        let clone = laptop.folder.clone();
        let program = || Machine::open(&ledger, "laptop", clone.clone());
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let agents = program();
                    for n in 0..8 {
                        agents.save("agents", &format!("note {n}"));
                        // One of them finds that the other was faster, and says so.
                        let _ = agents.sync();
                    }
                });
            }
            scope.spawn(|| {
                // The others are faster now and then, and it is asked again.
                let command = program();
                let is_out = || {
                    let seats = record::writers(&command.conn, command.core()).unwrap();
                    let mut seats = seats.seats.iter();
                    seats.any(|seat| seat.label == "goes" && seat.is_removed)
                };
                while command.remove("goes").is_err() && !is_out() {}
            });
        });
        let mut all = vec![&laptop, &tower];
        all.extend(&comes);
        in_step(&bed, &all);
        assert!(why(goes.sync()).contains("not a member"));
        let last = goes.newest();
        assert!(!entries(&laptop)
            .iter()
            .any(|e| e.epoch > last && goes.opens(e)));
    }

    /// An owner works on two computers with a copy of one ledger.
    #[test]
    fn two_computers_of_the_owner_end_up_on_one_team() {
        let bed = Bed::new("team-copies");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let there = bed.dir.join("copy.db");
        copy_to(&laptop, &there);
        let copy = Machine::open(&there, "laptop", laptop.folder.clone());
        copy.save("s", "from the copy");
        laptop.save("t", "from the laptop");
        // Each finds that its key was used elsewhere and takes a new one, and that the
        // team was made without it. The tower was not there for any of that.
        for m in [&copy, &laptop, &copy, &laptop] {
            m.synced();
        }
        for m in [&copy, &laptop, &tower] {
            m.synced();
        }
        assert_eq!(
            on(&laptop),
            ["laptop", "laptop", "tower"],
            "two keys of one owner"
        );
        // Both can change the team, and neither has to be there for the other.
        let den = bed.member(&copy, "den");
        copy.synced();
        den.synced();
        laptop.synced();
        assert_eq!(on(&laptop), ["den", "laptop", "laptop", "tower"]);
        laptop.remove("den").unwrap();
        assert!(den.sync().is_err());
        for m in [&copy, &tower] {
            m.synced();
            assert_eq!(on(m), ["laptop", "laptop", "tower"]);
            assert_eq!(m.keys(), laptop.keys());
        }
    }

    /// The same when neither of them writes anything that would show the other.
    #[test]
    fn two_copies_of_an_owner_that_write_nothing_do_not_make_the_team_over_and_over() {
        let bed = Bed::new("team-idle-copies");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let there = bed.dir.join("copy.db");
        copy_to(&laptop, &there);
        let copy = Machine::open(&there, "laptop", laptop.folder.clone());
        let all = [&copy, &laptop, &tower];
        for _ in 0..4 {
            for m in all {
                m.synced();
            }
        }
        let newest = laptop.newest();
        assert_eq!(on(&laptop), ["laptop", "laptop", "tower"]);
        for _ in 0..3 {
            for m in all {
                m.synced();
                assert_eq!((m.newest(), m.keys()), (newest, laptop.keys()));
            }
        }
    }

    /// Two copies make the team at the same moment, and one of them is told.
    #[test]
    fn a_team_is_made_by_one_of_two_copies() {
        let bed = Bed::new("team-made-twice");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        let there = bed.dir.join("copy.db");
        copy_to(&laptop, &there);
        let copy = Machine::open(&there, "laptop", laptop.folder.clone());
        std::fs::remove_dir_all(folder(&laptop)).unwrap();
        std::thread::scope(|scope| {
            for (ledger, folder) in [(&copy, &copy.folder), (&laptop, &laptop.folder)]
                .map(|(m, folder)| (PathBuf::from(m.conn.path().unwrap()), folder.clone()))
            {
                scope.spawn(move || {
                    let m = Machine::open(&ledger, "laptop", folder);
                    m.save("s", &ledger.display().to_string());
                    let _ = m.sync();
                });
            }
        });
        let all = [&copy, &laptop, &tower];
        for _ in 0..4 {
            for m in all {
                let _ = m.sync();
            }
        }
        for m in all {
            m.synced();
            assert_eq!(m.keys(), laptop.keys());
            same(m, &laptop);
            assert_eq!(m.answers("s").len(), 2);
        }
        assert_eq!(on(&tower), ["laptop", "laptop", "tower"]);
    }

    // --- Cut short

    /// Until the owner has finished, nobody seals anything for somebody they know is out.
    #[test]
    fn nobody_sends_while_somebody_who_was_removed_is_on_the_team() {
        let bed = Bed::new("team-hold");
        let between = Between::new(&bed.url);
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        laptop.share(&between.url).unwrap();
        let [tower, goes] = ["tower", "goes"].map(|name| bed.member(&laptop, name));
        in_step(&bed, &[&laptop, &tower, &goes]);
        let before = laptop.newest();
        // The removal is there, and the laptop is closed before the team changes. The
        // server never got the change.
        between.refuse(wire::POST);
        let refused = why(laptop.remove("goes"));
        assert!(refused.contains("goes is removed here"), "{refused}");
        tower.save("s", "after the removal");
        let pushed = count(&bed, "SELECT COUNT(*) FROM entries");
        for _ in 0..2 {
            let held = why(tower.sync());
            assert!(
                held.starts_with("goes was removed from acme/backend, and the core has no new key"),
                "{held}"
            );
        }
        assert_eq!(count(&bed, "SELECT COUNT(*) FROM entries"), pushed);
        assert_eq!(tower.newest(), before);

        between.allow();
        laptop.synced();
        assert_eq!(laptop.newest(), before + 1);
        assert_eq!(tower.synced().pushed, 1);
        assert!(!entries(&tower)
            .iter()
            .any(|e| e.epoch > before && goes.opens(e)));
        in_step(&bed, &[&laptop, &tower]);
    }

    /// Whichever answer is lost, the next sync does the rest and nothing twice.
    #[test]
    fn a_change_whose_answer_was_lost_is_finished_by_the_next_sync() {
        let bed = Bed::new("team-lost-answers");
        let between = Between::new(&bed.url);
        let laptop = bed.machine("laptop", "backend");
        laptop.make();
        between.lose(wire::START);
        assert!(why(laptop.share(&between.url)).contains("did not answer"));
        for path in [wire::FETCH, wire::OUT, "/v2/rotate"] {
            between.lose(path);
            assert!(why(laptop.sync()).contains("did not answer"), "{path}");
        }
        assert!(laptop.remote().is_ready());
        laptop.synced();
        assert_eq!((team_of(&laptop).0, laptop.newest()), (0, 0), "one team");

        let tower = bed.machine("tower", "backend");
        tower.clone_of(&laptop);
        let line = laptop.invite("tower").unwrap().line;
        between.lose(wire::PUBLISH);
        assert!(tower.join(&line).is_err());
        tower.synced();
        for path in [wire::KEY_PACKAGE, wire::POST] {
            between.lose(path);
            assert!(why(laptop.sync()).contains("did not answer"), "{path}");
        }
        laptop.synced();
        assert_eq!(laptop.newest(), 1, "one change");
        between.lose(wire::FETCH);
        assert!(tower.sync().is_err());
        in_step(&bed, &[&laptop, &tower]);

        between.lose(wire::POST);
        assert!(laptop.remove("tower").is_err());
        assert!(why(tower.sync()).contains("not a member"));
        laptop.synced();
        assert_eq!((laptop.newest(), on(&laptop)), (2, vec!["laptop".into()]));
    }

    // --- A place that is gone

    #[test]
    fn a_member_whose_place_is_gone_is_let_in_again() {
        let bed = Bed::new("team-place");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        std::fs::remove_dir_all(folder(&tower)).unwrap();
        // It goes on with the keys it has.
        tower.save("s", "without a place");
        assert_eq!(tower.synced().pushed, 1);
        let before = laptop.newest();
        let done = laptop.synced();
        assert_eq!((&done.team.came, &done.team.left), (&vec![], &vec![]));
        assert_eq!(laptop.newest(), before + 2, "out, and in again");
        in_step(&bed, &[&laptop, &tower]);
        assert_eq!(laptop.answers("s"), ["without a place"]);
        let ended = "SELECT COUNT(*) FROM members WHERE revoked_at IS NOT NULL";
        assert_eq!(count(&bed, ended), 0);
    }

    /// A ledger that was put back hands over to a new key when it finds that its old one
    /// was used since. That is another member of the team.
    #[test]
    fn a_member_with_a_new_key_takes_the_place_of_the_old_one() {
        let bed = Bed::new("team-key");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        in_step(&bed, &[&laptop, &desktop]);
        let there = bed.dir.join("restored.db");
        copy_to(&desktop, &there);
        desktop.save("s", "after the backup");
        desktop.synced();
        let restored = Machine::open(&there, "desktop", desktop.folder.clone());
        restored.synced();
        assert_eq!(own(&restored).len(), 2);
        laptop.synced();
        in_step(&bed, &[&laptop, &restored]);
        let mine = own(&restored)[0].member.clone();
        let members = mls::members(&bed.db(), &team_of(&laptop).1).unwrap();
        assert!(members.contains(&mine) && members.len() == 2);
    }

    /// Nobody else could let an owner in again. It has every key, also those from after
    /// its backup, and whoever joins later still gets all of them.
    #[test]
    fn an_owner_whose_place_is_gone_makes_the_team_again() {
        let bed = Bed::new("team-again");
        let laptop = bed.owner();
        laptop.save("s", "from the first day");
        let [tower, goes] = ["tower", "goes"].map(|name| bed.member(&laptop, name));
        in_step(&bed, &[&laptop, &tower, &goes]);
        laptop.remove("goes").unwrap();
        laptop.save("s", "from the second");
        in_step(&bed, &[&laptop, &tower]);
        let before = laptop.keys();
        std::fs::remove_dir_all(folder(&laptop)).unwrap();
        laptop.save("s", "from the third");
        laptop.synced();
        let (first, _) = team_of(&laptop);
        assert_eq!(first, before.keys().max().unwrap() + 1);
        // One sync is enough: what the tower had left to be let in with still serves.
        let done = tower.synced();
        assert_eq!((done.notes, team_of(&tower).0), (1, first));
        assert_eq!(
            on(&laptop),
            ["laptop", "tower"],
            "and nobody who was removed"
        );
        in_step(&bed, &[&laptop, &tower]);

        // Without the keys that were wrapped with the invite, the team has them all.
        let den = bed.member(&laptop, "den");
        in_step(&bed, &[&laptop, &tower, &den]);
        den.conn
            .execute_batch("DELETE FROM core_keys; DELETE FROM core_teams;")
            .unwrap();
        den.synced();
        for (number, key) in before {
            assert_eq!(den.keys()[&number], key);
        }
        in_step(&bed, &[&laptop, &tower, &den]);
    }

    // --- What others say

    /// Somebody was taken out of their company, and nobody told the owner.
    #[test]
    fn whom_the_account_service_ended_is_removed_by_the_owners_next_sync() {
        let bed = Bed::new("team-account");
        let laptop = bed.owner();
        let [tower, josh] = ["tower", "Josh"].map(|name| bed.member(&laptop, name));
        in_step(&bed, &[&laptop, &tower, &josh]);
        josh.save("s", "by Josh");
        in_step(&bed, &[&laptop, &tower, &josh]);
        let last = laptop.newest();
        leaves(&bed.url, &bed.db(), "Josh");
        assert!(why(josh.sync()).contains("not a member"));
        let done = laptop.synced();
        assert_eq!(done.team.left, ["Josh"]);
        assert_eq!(
            (laptop.newest(), on(&laptop)),
            (last + 1, vec!["laptop".into(), "tower".into()])
        );
        let seats = record::writers(&laptop.conn, laptop.core()).unwrap().seats;
        let removed: Vec<&str> = seats
            .iter()
            .filter(|seat| seat.is_removed)
            .map(|seat| seat.label.as_str())
            .collect();
        assert_eq!(removed, ["Josh"]);
        laptop.save("s", "after Josh");
        in_step(&bed, &[&laptop, &tower]);
        assert!(!entries(&laptop)
            .iter()
            .any(|e| e.epoch > last && josh.opens(e)));
        assert_eq!(laptop.synced().team.left, [] as [&str; 0]);

        // One who joined and was not let in yet leaves no less than that.
        let ann = bed.member(&laptop, "Ann");
        leaves(&bed.url, &bed.db(), "Ann");
        let last = laptop.newest();
        laptop.synced();
        assert_eq!((laptop.newest(), on(&laptop).len()), (last + 1, 2));
        assert!(ann.sync().is_err());
        // The label is free for her next computer.
        let ann = bed.member(&laptop, "Ann");
        in_step(&bed, &[&laptop, &tower, &ann]);
    }

    /// The server says that the token of another computer of the owner has ended. That is
    /// for its owner to say, so its seat stays, and it goes on once the server knows it.
    #[test]
    fn a_server_cannot_have_one_computer_of_an_owner_take_out_another() {
        let bed = Bed::new("team-owners");
        let laptop = bed.owner();
        let desktop = bed.machine("desktop", "work");
        desktop.clone_of(&laptop);
        let line = super::super::devices::add(&laptop.conn, &laptop.install, "desktop");
        let joined =
            super::super::devices::join(&desktop.conn, &desktop.install, &line.unwrap().line);
        assert!(joined.unwrap().remove(0).1.is_ok());
        in_step(&bed, &[&laptop, &desktop]);
        let (first, second) = (laptop.newest(), "UPDATE members SET revoked_at = NULL");
        for (ended, other) in [(&laptop, &desktop), (&desktop, &laptop)] {
            leaves(&bed.url, &bed.db(), &ended.remote().label);
            assert!(why(ended.sync()).contains("not a member"));
            other.synced();
            other.synced();
            let seats = team::seats(&other.conn, other.core()).unwrap();
            assert!(seats.iter().all(|seat| seat.until.is_none()), "{seats:?}");
            assert_eq!(on(other), ["desktop", "laptop"]);
            bed.db().execute(second, []).unwrap();
            in_step(&bed, &[&laptop, &desktop]);
        }
        assert_eq!(laptop.newest(), first + 2, "a new key each time, and one");
    }

    /// A server can stop a team, and cannot have it take a key somebody else knows.
    #[test]
    fn a_server_that_lies_about_the_team_gets_nothing() {
        let bed = Bed::new("team-lies");
        let laptop = bed.owner();
        let tower = bed.member(&laptop, "tower");
        in_step(&bed, &[&laptop, &tower]);
        // From here the numbers of the team do not begin at 0.
        std::fs::remove_dir_all(folder(&laptop)).unwrap();
        in_step(&bed, &[&laptop, &tower]);
        let (first, _) = team_of(&tower);
        let (db, newest) = (bed.db(), tower.newest());
        let says = |team: u32, epoch: u32| {
            let sql = "UPDATE team_cores SET first = ?1";
            db.execute(sql, [team]).unwrap();
            let sql = "UPDATE cores SET epoch = ?1";
            db.execute(sql, [epoch]).unwrap();
        };
        let pushed = || count(&bed, "SELECT COUNT(*) FROM entries");
        let before = pushed();
        tower.save("s", "for the team alone");

        says(first - 1, newest);
        let refused = why(tower.sync());
        assert!(refused.contains("goes back to a team"), "{refused}");
        // With a larger number an older key would pass for a newer one.
        says(first + 5, newest + 5);
        let refused = why(tower.sync());
        assert!(
            refused.contains("has not reached this machine yet"),
            "{refused}"
        );
        assert_eq!((pushed(), tower.newest()), (before, newest));
        says(first, newest);
        assert_eq!(tower.synced().pushed, 1);

        // It withholds a change, and says only that there is one.
        let ann = bed.member(&laptop, "ann");
        laptop.synced();
        db.execute_batch(
            "CREATE TABLE kept AS SELECT * FROM mls_commits
                              WHERE epoch = (SELECT MAX(epoch) FROM mls_commits);
             DELETE FROM mls_commits WHERE epoch = (SELECT MAX(epoch) FROM mls_commits);",
        )
        .unwrap();
        tower.save("s", "not yet");
        let (before, refused) = (pushed(), why(tower.sync()));
        assert!(
            refused.contains("has not reached this machine yet"),
            "{refused}"
        );
        assert_eq!((pushed(), tower.newest()), (before, newest));
        db.execute_batch("INSERT INTO mls_commits SELECT * FROM kept;")
            .unwrap();
        in_step(&bed, &[&laptop, &tower, &ann]);
    }

    /// A plain member that does what only an owner may, with a server that takes it.
    #[test]
    fn a_change_no_owner_made_is_followed_by_nobody() {
        let bed = Bed::new("team-rogue");
        let laptop = bed.owner();
        let [tower, rogue] = ["tower", "rogue"].map(|name| bed.member(&laptop, name));
        in_step(&bed, &[&laptop, &tower, &rogue]);
        let (first, name) = team_of(&rogue);
        let place = &own(&rogue)[0];
        let at = place.at(&name).unwrap().unwrap();
        let commit = place.keys().unwrap().renew(&name, at).unwrap();
        // The server would refuse it, so it is one that has been taken over.
        let sql = "INSERT INTO mls_commits
                       (core, epoch, adds, name, key, message, history, fingerprint)
                   VALUES (?1, ?2, 2, ?3, ?4, ?5, ?6, ?7)";
        let db = bed.db();
        let row = params![
            name,
            commit.epoch,
            place.member.name,
            place.member.key.as_bytes(),
            commit.commit,
            commit.history,
            commit.fingerprint
        ];
        db.execute(sql, row).unwrap();
        db.execute("UPDATE cores SET epoch = epoch + 1", [])
            .unwrap();
        let newest = tower.newest();
        tower.save("s", "not for the rogue's key");
        let refused = why(tower.sync());
        assert!(refused.contains("cannot follow the team"), "{refused}");
        assert_eq!(tower.newest(), newest);

        // The owner makes the team again. The rogue has a seat still, and is let in.
        laptop.synced();
        assert!(team_of(&laptop).0 > first);
        assert_eq!(tower.synced().pushed, 1);
        laptop.remove("rogue").unwrap();
        in_step(&bed, &[&laptop, &tower]);
    }

    #[test]
    fn the_keys_from_before_a_team_open_only_for_it() {
        let keys = vec![(0, [1; 32]), (7, [2; 32]), (7, [5; 32])];
        let sealed = seal_before("core#8", &[3; 32], &keys).unwrap();
        assert_eq!(sealed.len(), 12 + 3 * NUMBERED + 16);
        assert_eq!(open_before("core#8", &[3; 32], &sealed).unwrap(), keys);
        for (team, key) in [("core#9", [3; 32]), ("core#8", [4; 32])] {
            assert!(open_before(team, &key, &sealed).is_err());
        }
        assert!(open_before("core#8", &[3; 32], &sealed[1..]).is_err());
        let short = Cipher::new(&[3; 32]).seal(BEFORE, &[b"core#8"], &[0; 35]);
        let refused = why(open_before("core#8", &[3; 32], &short.unwrap()));
        assert!(refused.contains("cut short"), "{refused}");
    }

    /// The commands take a connection, and a join gives one that syncs like the rest.
    #[test]
    fn a_removed_machine_comes_back_as_a_new_member() {
        let bed = Bed::new("team-back-again");
        let laptop = bed.owner();
        let desktop = bed.member(&laptop, "desktop");
        in_step(&bed, &[&laptop, &desktop]);
        let old = own(&desktop)[0].member.clone();
        laptop.remove("desktop").unwrap();
        laptop.save("s", "while it was away");
        laptop.synced();
        let line = laptop.invite("desktop").unwrap().line;
        join(&desktop.conn, &desktop.install, &line).unwrap();
        sync(&desktop.conn, &desktop.install, desktop.core()).unwrap();
        assert_eq!(desktop.answers("s"), ["while it was away"]);
        laptop.synced();
        in_step(&bed, &[&laptop, &desktop]);
        assert_ne!(own(&desktop)[0].member.key, old.key);
    }
}
