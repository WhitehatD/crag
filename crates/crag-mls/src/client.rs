//! A device keeping up with the server: what it has not seen, in order, and
//! its own changes until they are made.

use crate::{history, Change, Commit, Error, GroupKeys, KeyPackages, Member, News, Op, Posted};
use std::cell::Cell;

/// What went wrong on the way to the server, or there.
pub type ServerError = Box<dyn std::error::Error + Send + Sync>;

/// The server, as a device reaches it: MLS's delivery service (RFC 9750,
/// section 5). Each method is one request, answered by the method of
/// `server::Session` with the same name. The answers are not trusted with
/// anything but their order.
///
/// An error means that the request may or may not have arrived.
pub trait DeliveryService {
    /// What the core has that a device at epoch `at` does not, and how its key
    /// packages stand. `at` is nothing for a device that is not in the core.
    fn fetch(&self, core: &str, at: Option<u64>) -> Result<News, ServerError>;

    /// Replaces the key packages this device has there for the core.
    fn publish(&self, core: &str, packages: &KeyPackages) -> Result<(), ServerError>;

    /// Takes one of another member's key packages, to add it to the core.
    fn key_package(&self, core: &str, member: &Member) -> Result<Option<Vec<u8>>, ServerError>;

    fn post(&self, core: &str, commit: &Commit) -> Result<Posted, ServerError>;
}

/// Whose keys are whose, and who may change a core's members: MLS leaves both
/// to the application, and calls the first the authentication service (RFC
/// 9420, section 5.3.1; RFC 9750, sections 4 and 6.4).
///
/// It is asked on both sides. The server asks it who calls and what they may
/// do. Every device asks it again about each change, because the server is not
/// to be trusted with who gets a core's keys: there it answers from what the
/// core's owner signed, not from what the server says.
///
/// All devices must come to the same answer about a change, or some of them
/// cannot follow the core. One of them may ask a month after the others.
pub trait AuthenticationService {
    /// Whoever holds keys: a person, a workload, a device. Two are equal if
    /// they are the same one, whatever token either came with today.
    type Principal: PartialEq;

    /// Whose this name and key are in this core, or why they are nobody's.
    ///
    /// Those of someone who has left are still theirs. MLS and the server see
    /// to it that they make no new change.
    fn validate(&self, core: &str, credential: &Member) -> Result<Self::Principal, String>;

    /// Whether `by` may make the change that starts `epoch`. A right given or
    /// taken away counts from an epoch on, not from a time.
    fn may(&self, core: &str, epoch: u64, by: &Self::Principal, op: &Op) -> bool;
}

/// One member's device, the server it talks to, and what it believes about
/// the team. Make one whenever it is needed.
///
/// Several processes may do this for one device at once.
pub struct Client<'a, D: ?Sized, A: ?Sized> {
    pub keys: &'a dyn GroupKeys,
    pub server: &'a D,
    pub team: &'a A,
}

impl<D: DeliveryService + ?Sized, A: AuthenticationService + ?Sized> Client<'_, D, A> {
    /// Brings this device up to date with a core, and returns the changes it
    /// applied.
    ///
    /// It leaves key packages if new ones are due, joins the core if someone
    /// added this device, applies the commits that came since, and finishes a
    /// change of its own that a crash or a lost connection left undone. A
    /// device that nobody has added yet gets no error;
    /// [`GroupKeys::epoch`] then says [`Error::NotAMember`].
    ///
    /// It asks the server once if there is nothing new.
    pub fn sync(&self, core: &str) -> Result<Vec<Change>, Error> {
        let left = match self.keys.pending(core) {
            Err(Error::NotAMember | Error::Removed) => None,
            pending => pending?,
        };
        let mut changes = self.catch_up(core)?;
        if let (Some(commit), Some(_)) = (left, self.at(core)?) {
            let settled = self.settle(core, &commit.op, commit.epoch - 1, &mut changes);
            // This process is who hears that another member decided otherwise.
            // Or it had the device join again, and cannot know what was done
            // before.
            let (member, this) = (commit.op.member(), self.keys.member());
            let news = |c: &Change| c.by != this && c.touches(member) || c.touches(&this);
            match settled {
                // This device undid the change itself. Or another process of it
                // is who heard, and was told, unless it finished the change
                // before someone undid it.
                Err(Error::Overtaken) if !changes.iter().any(news) => {}
                settled => settled?,
            }
        }
        Ok(changes)
    }

    /// Adds a member to a core or removes one, and returns all the changes it
    /// applied for that.
    ///
    /// If another commit comes first, this device applies it and makes its own
    /// again on top. Each time that happens someone else's change was made, so
    /// it is not tried a number of times but until the change is made, by
    /// whomever.
    ///
    /// After [`Error::Server`] or [`Error::Storage`] it may be made or not. The
    /// next [`sync`](Client::sync) finds out, and finishes it if its commit was
    /// saved here. If it is still not made after that, ask again.
    pub fn change(&self, core: &str, op: &Op) -> Result<Vec<Change>, Error> {
        let mut changes = self.sync(core)?;
        // What the others would refuse is not even made.
        let added = match op {
            Op::Add(member) => std::slice::from_ref(member),
            Op::Remove(_) => &[],
        };
        let at = self.keys.epoch(core)?;
        self.allowed(core, at + 1, &self.keys.member(), added, op)?;
        self.settle(core, op, at, &mut changes)?;
        Ok(changes)
    }

    /// Makes a change, asked for in epoch `asked`, until it is made. Adds to
    /// `changes` what this process applies for that.
    fn settle(
        &self,
        core: &str,
        op: &Op,
        asked: u64,
        changes: &mut Vec<Change>,
    ) -> Result<(), Error> {
        let member = op.member();
        let mut package = None;
        // Up to here nobody has touched the member since.
        let mut clear = asked;
        loop {
            // First of all: what is read after it is no older.
            let at = self.keys.epoch(core)?;
            if self.keys.members(core)?.contains(member) == matches!(op, Op::Add(_)) {
                return Ok(());
            }
            // Someone removed the member this device is adding again, or the
            // other way round. They may have had a reason.
            let applied = || changes.iter().filter(|c| c.epoch > clear);
            if applied().any(|c| c.touches(member)) {
                return Err(Error::Overtaken);
            }
            // Another process of this device applied the others.
            let all = clear + applied().count() as u64 == at;
            if !all && self.touched(core, member, clear, at)? {
                return Err(Error::Overtaken);
            }
            clear = at;
            let commit = match self.keys.pending(core)? {
                Some(commit) => commit,
                None => match self.make(core, at, op, &mut package) {
                    // Another process was faster. If it is making a change,
                    // that goes first; if it applied one, this device looks
                    // again whether to go on.
                    Err(Error::Pending | Error::OutOfOrder { .. }) => continue,
                    made => made?,
                },
            };
            if let Posted::Refused { why } = self.server.post(core, &commit)? {
                self.keys.discard(core, &commit)?;
                return Err(Error::Server(why.into()));
            }
            // Accepted or stale, the server has a commit for this epoch.
            changes.extend(self.catch_up(core)?);
            if self.keys.epoch(core)? < commit.epoch {
                return Err(Error::OutOfStep);
            }
        }
    }

    /// Whether a commit after epoch `from`, up to `to`, added or removed this
    /// member. This device is past them and cannot open them again, so it asks
    /// the server what they did. The server cannot lie about that, because the
    /// history in a commit opens only next to what the commit does. If it keeps
    /// one back, the answer is yes. It does so when this device was added again
    /// in between and just joined.
    fn touched(&self, core: &str, member: &Member, from: u64, to: u64) -> Result<bool, Error> {
        let mut seen = from;
        while seen != to {
            let before = seen;
            let mut commits = self.server.fetch(core, Some(seen))?.commits;
            commits.sort_by_key(|commit| commit.epoch);
            for commit in commits.iter().filter(|commit| commit.epoch <= to) {
                if commit.epoch != seen + 1 {
                    continue;
                }
                let key = self.keys.core_key(core, commit.epoch)?;
                history::open(core, commit.epoch, &key, &commit.op, &commit.history)?;
                if commit.op.member() == member {
                    return Ok(true);
                }
                seen = commit.epoch;
            }
            if seen == before {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A key package is asked for once: until a commit with it is accepted, it
    /// has not been used.
    fn make(
        &self,
        core: &str,
        at: u64,
        op: &Op,
        package: &mut Option<Vec<u8>>,
    ) -> Result<Commit, Error> {
        match op {
            Op::Remove(member) => self.keys.remove_member(core, at, member),
            Op::Add(member) => {
                if package.is_none() {
                    *package = self.server.key_package(core, member)?;
                }
                let package = package.as_ref().ok_or(Error::NoKeyPackage)?;
                self.keys.add_member(core, at, member, package)
            }
        }
    }

    /// The epoch this device is at, if it is in the core.
    fn at(&self, core: &str) -> Result<Option<u64>, Error> {
        match self.keys.epoch(core) {
            Err(Error::NotAMember | Error::Removed) => Ok(None),
            epoch => epoch.map(Some),
        }
    }

    /// Applies what the server has until this device is where the server is.
    fn catch_up(&self, core: &str) -> Result<Vec<Change>, Error> {
        let mut changes = Vec::new();
        let mut published = false;
        loop {
            let at = self.at(core)?;
            let mut news = self.server.fetch(core, at)?;
            if let (Some(epoch), Some(theirs)) = (at, &news.fingerprint) {
                let key = self.keys.core_key(core, epoch)?;
                if *theirs != history::fingerprint(core, epoch, &key) {
                    return Err(Error::OutOfStep);
                }
            }
            // First, because a device that cannot go on needs them to be added
            // again.
            let due = news.one_time_left == 0 || !self.keys.is_current(&news.set)?;
            if due && !published {
                self.server.publish(core, &self.keys.key_packages()?)?;
                published = true;
            }

            // Whatever order they came in, and whether or not some are missing
            // or came twice.
            news.commits.sort_by_key(|commit| commit.epoch);
            for commit in &news.commits {
                match self.apply(core, commit) {
                    Ok(change) => changes.push(change),
                    // It is not the next one: one before it is missing, it came
                    // twice, another process was faster, or this device was
                    // removed. It says again where it is.
                    Err(Error::AlreadyAMember(_) | Error::OutOfOrder { .. } | Error::Removed) => {
                        break
                    }
                    Err(error) => return Err(error),
                }
            }

            let now = self.at(core)?;
            if now == news.epoch {
                return Ok(changes);
            }
            // There is more, or some was missing. A server that has nothing
            // new to give is not at the same epoch for another reason.
            if now == at {
                return Err(Error::OutOfStep);
            }
        }
    }

    /// Joins with a commit that has a welcome, and applies any other, if the
    /// team allows it.
    fn apply(&self, core: &str, commit: &Commit) -> Result<Change, Error> {
        let refusal = Cell::new(None);
        let approve = |change: &Change| {
            let Change {
                epoch, by, added, ..
            } = change;
            let result = self.allowed(core, *epoch, by, added, &commit.op);
            let allowed = result.is_ok();
            refusal.set(result.err());
            allowed
        };
        let applied = match commit.welcome {
            Some(_) => self.keys.join(core, commit, &approve),
            None => self.keys.process(core, commit, &approve),
        };
        applied.map_err(|error| refusal.take().unwrap_or(error))
    }

    /// Whether `by` may do this, and everyone who gets the key with it is who
    /// they say.
    fn allowed(
        &self,
        core: &str,
        epoch: u64,
        by: &Member,
        added: &[Member],
        op: &Op,
    ) -> Result<(), Error> {
        for member in added {
            self.validate(core, member)?;
        }
        let principal = self.validate(core, by)?;
        match self.team.may(core, epoch, &principal, op) {
            true => Ok(()),
            false => Err(Error::Refused),
        }
    }

    fn validate(&self, core: &str, member: &Member) -> Result<A::Principal, Error> {
        let checked = self.team.validate(core, member);
        checked.map_err(|why| Error::Credential {
            name: member.name.clone(),
            why,
        })
    }
}
