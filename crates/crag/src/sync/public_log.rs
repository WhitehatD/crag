//! Whether what this machine sent is on the public list of its server, and that the
//! list was only ever added to. A device takes nothing from the server that enough
//! witnesses did not sign (crag-tlog), and keeps what it was shown, so that the
//! server cannot show it another past later.
//!
//! A server without a witness signs its own times. A device takes those too, and says
//! whose word they are wherever it shows one. What it holds the server to then is one
//! list that only grows, with times that never go back.
//!
//! What no device can see alone is a server that shows two people two lists, each of which
//! only grows. Witnesses are there to stop that, as long as the server does not run them
//! itself. Two people in a core can look themselves ([`compare`]).
//!
//! [`proof`] makes something of it for people who have neither the core nor crag.

pub mod proof;
#[cfg(test)]
mod tests;

use super::{status, Remote};
use crate::core_cmd::wrapped;
use crate::wire::public_log::{About, Code, Listed, Prove, Proven};
use crate::wire::public_log::{PROOFS, STATES_MAX, WITNESSES_MAX};
use crate::wire::IDS_MAX;
use anyhow::{anyhow, bail, ensure, Context, Error, Result};
use crag_core::clock::local_minute;
use crag_core::record::public_log::{self as kept, Kept, List, Proof, Seen};
use crag_core::record::{self, Install};
use crag_core::store::stamp;
use crag_core::words::{grouped, many, printable};
use crag_crypto::encoding::{base64url, unbase64url};
use crag_tlog::note::VerifierKey;
use crag_tlog::{verify_consistency, Bundle, Checkpoint, Cosigned, Hash, Policy, Tree, WitnessKey};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// How far the times of a list may be ahead of this machine's clock, in seconds.
const AHEAD: u64 = 3600;

/// What one sync found out about the list.
#[derive(Debug, Default)]
pub struct Checked {
    /// Entries that are on it with a proof, as of this sync.
    pub proven: usize,
    /// Entries the server has and nothing proves yet.
    pub waiting: usize,
    /// Where the list is, and how many witnesses have to sign it.
    host: String,
    quorum: usize,
    /// Why it was not asked or not taken this time.
    late: Option<String>,
    /// Whether that is because the server shows less than it did before, or nothing.
    is_less: bool,
    /// What is false or was changed in it. A person has to look into that, and no sync
    /// stops for it: a server could keep somebody in by showing another list.
    pub wrong: Option<String>,
}

impl Checked {
    /// What `crag core sync` says of it, in whole lines. Empty when there is nothing to
    /// say.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut say = |line: String| out.push_str(&wrapped(2, &line));
        let host = &self.host;
        if self.proven > 0 {
            say(format!(
                "{} {} on the public list of {host} now, with a proof kept here. {}",
                many(self.proven, "entry"),
                are(self.proven),
                match self.quorum {
                    0 => "No witness has countersigned it.",
                    _ => "Witnesses countersigned it.",
                }
            ));
        }
        if self.waiting > 0 {
            say(format!(
                "{} {} not on the public list of {host} yet.",
                many(self.waiting, "entry"),
                are(self.waiting)
            ));
        }
        if let Some(why) = self.late.as_ref().filter(|_| !self.is_less) {
            say(format!("The public list of {host}: {why}."));
        }
        out
    }

    /// What is wrong with it, for whoever asked for no sync as well: entries that were on
    /// the list and are not shown any more are what it is there to tell.
    pub fn trouble(&self) -> Option<String> {
        let less = self.late.as_ref().filter(|_| self.is_less);
        let less = less.map(|why| format!("the public list of {}: {why}", self.host));
        self.wrong.clone().or(less)
    }
}

fn are(n: usize) -> &'static str {
    if n == 1 {
        "is"
    } else {
        "are"
    }
}

use super::host;

/// A time of a list, by this machine's clock.
fn minute(seconds: u64) -> String {
    local_minute(&stamp::iso_of_micros(seconds.saturating_mul(1_000_000)))
}

// --- Whose signatures count

/// Whose signatures make a state of a list count. It is what a ledger keeps as
/// `public_logs.policy`, as JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Rule {
    quorum: usize,
    witnesses: Vec<String>,
}

impl Rule {
    fn of(list: &List) -> Result<Rule> {
        serde_json::from_str(&list.policy).context("what is kept of a public list is damaged")
    }

    fn text(&self) -> String {
        serde_json::to_string(self).expect("a number and some texts")
    }

    /// Whether this rule can take the place of `other` on the word of the server alone:
    /// it asks for witnesses where nobody was asked for.
    fn only_adds_to(&self, other: &Rule) -> bool {
        other.quorum == 0 && self.quorum > 0
    }
}

impl From<&About> for Rule {
    fn from(about: &About) -> Rule {
        Rule {
            quorum: about.quorum,
            witnesses: about.witnesses.clone(),
        }
    }
}

/// A list, ready to check its states with.
struct Trusted {
    key: VerifierKey,
    policy: Policy,
}

/// A state of a list that counts.
struct State {
    tree: Tree,
    time: u64,
    cosigned: Cosigned,
}

impl Trusted {
    fn new(key: &str, rule: &Rule) -> Result<Trusted> {
        let (all, quorum) = (rule.witnesses.len(), rule.quorum);
        let is_enough = match all {
            0 => quorum == 0,
            _ => quorum > all / 2 && quorum <= all,
        };
        ensure!(
            is_enough && all <= WITNESSES_MAX,
            "{quorum} of {all} witnesses would be enough for it, and that is not more than half"
        );
        let key: VerifierKey = key.parse()?;
        let witnesses = rule.witnesses.iter().map(|key| key.parse::<WitnessKey>());
        let witnesses = witnesses.collect::<Result<Vec<_>, _>>()?;
        ensure!(
            !witnesses.iter().any(|witness| witness.is_the_key_of(&key)),
            "it names itself as a witness"
        );
        Ok(Trusted {
            key,
            policy: Policy::new(quorum, witnesses)?,
        })
    }

    fn state(&self, note: &str) -> Result<State, crag_tlog::Error> {
        self.dated(self.policy.check(note.as_bytes(), &self.key)?)
    }

    /// When a state came to count: by enough witnesses, or where none is asked for, as
    /// the keeper of the list says.
    fn dated(&self, cosigned: Cosigned) -> Result<State, crag_tlog::Error> {
        let time = cosigned.time().or(cosigned.said);
        Ok(State {
            tree: cosigned.checkpoint.tree,
            time: time.ok_or(crag_tlog::Error::Malformed("time of the list"))?,
            cosigned,
        })
    }
}

fn hashes(proof: &[Code]) -> Vec<Hash> {
    proof.iter().map(|hash| hash.0).collect()
}

// --- Which list it is

/// The list of a core's server, for an invite to carry. `None` when it has none.
pub fn about(conn: &Connection, r: &Remote) -> Result<Option<About>> {
    let list = kept::of_server(conn, &r.url)?.filter(|list| list.broken.is_none());
    let about = list.map(|list| -> Result<About> {
        let Rule { quorum, witnesses } = Rule::of(&list)?;
        let key = list.key;
        Ok(About {
            key,
            witnesses,
            quorum,
        })
    });
    about.transpose()
}

/// Keeps the list an invite names as that of the server at `url`, before anything of
/// the server is believed. A list this machine knows already has to be the same one.
pub fn pin(conn: &Connection, url: &str, about: Option<&About>) -> Result<()> {
    let Some(about) = about else {
        return Ok(());
    };
    let rule = Rule::from(about);
    Trusted::new(&about.key, &rule)
        .with_context(|| format!("the public list this invite names for {}", host(url)))?;
    match kept::of_server(conn, url)? {
        None => {
            kept::keep(conn, url, &about.key, &rule.text(), &stamp::utcnow_iso())?;
        }
        Some(list) => {
            ensure!(
                list.key == about.key,
                "this invite names another public list of {} than the one this machine knows. \
                 Ask whoever runs that server which one is right",
                host(url)
            );
            if rule.only_adds_to(&Rule::of(&list)?) {
                kept::set_policy(conn, list.l, &rule.text())?;
            }
        }
    }
    Ok(())
}

/// The list this machine knows, or the one the server says it has when it knows none
/// yet. True when what the server says asks for more signatures than before: then what
/// it was asked for has to be asked again.
fn which(
    conn: &Connection,
    r: &Remote,
    known: Option<List>,
    about: &About,
) -> Result<(List, bool)> {
    let rule = Rule::from(about);
    let Some(list) = known else {
        Trusted::new(&about.key, &rule).with_context(|| false_list(r))?;
        let now = stamp::utcnow_iso();
        let list = kept::keep(conn, &r.url, &about.key, &rule.text(), &now)?;
        return Ok((list, false));
    };
    ensure!(
        list.key == about.key,
        "{} keeps another public list now, with another key. Ask whoever runs it why. `crag core \
         take-list {}` takes the new one, and what is proven by the one before stays proven",
        host(&r.url),
        r.name
    );
    if rule.only_adds_to(&Rule::of(&list)?) {
        Trusted::new(&about.key, &rule).with_context(|| false_list(r))?;
        kept::set_policy(conn, list.l, &rule.text())?;
        let policy = rule.text();
        return Ok((List { policy, ..list }, true));
    }
    Ok((list, false))
}

/// Takes the list of a core's server as it is now, in place of the one this machine
/// knows. A person asks for that, who was told why it is another one. Returns the key
/// it had here before, and what is taken.
pub fn take(conn: &Connection, core: i64) -> Result<(Option<String>, About)> {
    let r = super::shared(conn, core)?;
    let ask = Prove {
        core: r.id.0,
        codes: Vec::new(),
        seen: 0,
    };
    let Proven {
        about, checkpoint, ..
    } = r.post(PROOFS, &ask)?;
    let rule = Rule::from(&about);
    let trusted = Trusted::new(&about.key, &rule)?;
    if let Some(note) = checkpoint {
        trusted.state(&note)?;
    }
    let change = record::begin(conn)?;
    let before = kept::of_server(&change, &r.url)?;
    let is_new = match &before {
        Some(list) => list.key != about.key || list.broken.is_some() || Rule::of(list)? != rule,
        None => true,
    };
    if is_new {
        let now = stamp::utcnow_iso();
        kept::keep(&change, &r.url, &about.key, &rule.text(), &now)?;
    }
    change.commit()?;
    Ok((before.map(|list| list.key), about))
}

// --- One check

/// What is wrong with what the server said.
enum Wrong {
    /// Nothing is taken from it this time, and nothing is known to be false.
    Late(String),
    /// It shows less than before.
    Less,
    /// It signed a state that does not follow from the last one this machine saw.
    Changed(String),
    /// It says something that does not hold.
    False(Error),
}

impl From<Error> for Wrong {
    fn from(why: Error) -> Wrong {
        Wrong::False(why)
    }
}

impl From<crag_tlog::Error> for Wrong {
    fn from(why: crag_tlog::Error) -> Wrong {
        Wrong::False(why.into())
    }
}

/// What a server said, once all of it was checked.
struct Said {
    /// The last state of the list, and what is signed for it.
    last: State,
    note: String,
    fresh: Vec<Fresh>,
}

/// The proof of some entries, checked.
struct Fresh {
    bundle: String,
    state: State,
    /// Each with its number on the list.
    entries: Vec<(i64, u64)>,
}

/// [`check`], with what is wrong with the list as something to say. An error is one of this
/// ledger.
pub fn checked(conn: &Connection, r: &Remote) -> Result<Checked> {
    match check(conn, r) {
        Err(why) if why.chain().any(|cause| cause.is::<rusqlite::Error>()) => Err(why),
        Err(why) => Ok(Checked {
            wrong: Some(format!("{why:#}")),
            ..Checked::default()
        }),
        done => done,
    }
}

/// Checks the list after the entries went, and keeps the proofs that are new. It is
/// asked outside a transaction. That a list is late is no error, and that it does not
/// hold is one.
fn check(conn: &Connection, r: &Remote) -> Result<Checked> {
    let mut done = Checked {
        host: host(&r.url).to_string(),
        ..Checked::default()
    };
    let mut after = 0;
    loop {
        let known = kept::of_server(conn, &r.url)?;
        if known.as_ref().is_some_and(|list| list.broken.is_some()) {
            return Err(changed(r));
        }
        let is_known = known.is_some();
        let (l, seen) = known.as_ref().map_or((0, 0), |list| (list.l, list.size));
        let witnessed = match &known {
            Some(list) => Rule::of(list)?.quorum > 0,
            None => false,
        };
        let asked = kept::unproven(conn, r.core, l, witnessed, after, IDS_MAX)?;
        let ask = Prove {
            core: r.id.0,
            codes: asked.iter().map(|(_, code)| Code(*code)).collect(),
            seen,
        };
        let said: Proven = match r.post(PROOFS, &ask) {
            Ok(said) => said,
            Err(e) if status(&e) == Some(404) && !is_known => return Ok(Checked::default()),
            Err(e) if status(&e) == Some(404) => {
                done.late = Some("the server says it keeps none any more".into());
                done.is_less = true;
                break;
            }
            Err(e) => {
                done.late = Some(format!("{e:#}"));
                break;
            }
        };
        let (list, asks_more) = which(conn, r, known, &said.about)?;
        if asks_more {
            continue;
        }
        let rule = Rule::of(&list)?;
        done.quorum = rule.quorum;
        let is_full = said.listed.len() >= STATES_MAX;
        match examine(&list, &rule, said, &asked) {
            Ok(None) => {}
            // The list is as it was, and nothing on it is new here.
            Ok(Some(said))
                if said.fresh.is_empty() && list.checkpoint.as_ref() == Some(&said.note) => {}
            Ok(Some(said)) => {
                let proven = store(conn, &list, &rule, &said);
                match proven.with_context(|| false_list(r))? {
                    Some(proven) => done.proven += proven,
                    // Another process of this machine did it at the same time.
                    None => break,
                }
            }
            Err(Wrong::Late(why)) => {
                done.late = Some(why);
                break;
            }
            Err(Wrong::Less) => {
                done.late = Some("it shows less than this machine was shown before".into());
                done.is_less = true;
                break;
            }
            Err(Wrong::Changed(state)) => {
                kept::broke(conn, list.l, &state)?;
                return Err(changed(r));
            }
            Err(Wrong::False(why)) => return Err(why.context(false_list(r))),
        }
        // What is left of these is not on the list yet, unless the answer was full.
        if !is_full {
            match asked.last() {
                Some((last, _)) if asked.len() == IDS_MAX => after = *last,
                _ => break,
            }
        }
    }
    if let Some(list) = kept::of_server(conn, &r.url)? {
        let witnessed = Rule::of(&list)?.quorum > 0;
        done.waiting = kept::count_unproven(conn, r.core, list.l, witnessed)?;
    }
    Ok(done)
}

fn false_list(r: &Remote) -> String {
    format!(
        "what {} says of its public list does not hold",
        host(&r.url)
    )
}

fn changed(r: &Remote) -> Error {
    anyhow!(
        "the public list of {} was changed: what it says now does not follow from what this \
         machine was shown before, and that server signed both. Both are kept here. Notes still \
         sync. Ask whoever runs it. When there is a reason, such as a backup that was put back, \
         `crag core take-list {}` takes the list as it is now",
        host(&r.url),
        r.name
    )
}

/// Checks what the server said, against what this machine asked and was shown before.
/// `None` when it has no list to show yet.
fn examine(
    list: &List,
    rule: &Rule,
    said: Proven,
    asked: &[(i64, [u8; 32])],
) -> Result<Option<Said>, Wrong> {
    let trusted = Trusted::new(&list.key, rule)?;
    let Some(note) = said.checkpoint else {
        return if list.size == 0 {
            Ok(None)
        } else {
            Err(Wrong::Less)
        };
    };
    let last = match trusted.state(&note) {
        Err(crag_tlog::Error::Quorum { needed, found }) => {
            return Err(Wrong::Late(format!(
                "{found} of the witnesses this machine knows signed it, and it takes {needed}. If \
                 whoever runs it names others now, `crag core take-list` takes them"
            )))
        }
        last => last?,
    };
    if last.time > stamp::now().as_secs() + AHEAD {
        return Err(Wrong::Late(format!(
            "it is dated {}, which has not come yet by this machine's clock",
            minute(last.time)
        )));
    }
    if last.tree.size < list.size {
        return Err(Wrong::Less);
    }
    let before = match &list.checkpoint {
        Some(note) => Checkpoint::open(note.as_bytes(), &trusted.key)?.tree,
        None => Tree::empty(),
    };
    // Its own clock is all there is where nobody else signs, and it goes one way.
    let goes_back = |earlier: u64, later: u64| rule.quorum == 0 && later < earlier;
    if verify_consistency(&hashes(&said.grew), &before, &last.tree).is_err()
        || goes_back(list.time, last.time)
    {
        return Err(Wrong::Changed(note));
    }
    let mut wanted: HashMap<[u8; 32], i64> = asked.iter().map(|(n, code)| (*code, *n)).collect();
    let mut fresh = Vec::new();
    for Listed {
        codes,
        bundle,
        grew,
    } in said.listed
    {
        let proof: Bundle = bundle.parse()?;
        let leaves: Vec<&[u8]> = codes.iter().map(|code| &code.0[..]).collect();
        let state = trusted.dated(proof.verify(&leaves, &trusted.key, &trusted.policy)?)?;
        // Or it could prove anything by a list that nobody else is shown.
        verify_consistency(&hashes(&grew), &state.tree, &last.tree)?;
        if goes_back(state.time, last.time) {
            return Err(anyhow!("its times go back").into());
        }
        let mut entries = Vec::new();
        for (code, leaf) in codes.iter().zip(proof.leaves()) {
            let n = wanted
                .remove(&code.0)
                .context("it proves what it was not asked for")?;
            entries.push((n, *leaf));
        }
        ensure_some(&entries)?;
        fresh.push(Fresh {
            bundle,
            state,
            entries,
        });
    }
    Ok(Some(Said { last, note, fresh }))
}

/// A full answer without an entry in it would be asked for again, for ever.
fn ensure_some(entries: &[(i64, u64)]) -> Result<()> {
    ensure!(!entries.is_empty(), "it proves nothing");
    Ok(())
}

/// Keeps what was checked, all of it or nothing. `None` when another process of this
/// machine has kept a later state meanwhile.
fn store(conn: &Connection, list: &List, rule: &Rule, said: &Said) -> Result<Option<usize>> {
    let change = record::begin(conn)?;
    let seen = Seen {
        checkpoint: &said.note,
        size: said.last.tree.size,
        time: said.last.time,
    };
    if !kept::seen(&change, list, seen)? {
        return Ok(None);
    }
    let mut proven = 0;
    for Fresh {
        bundle,
        state,
        entries,
    } in &said.fresh
    {
        let (size, time) = (state.tree.size, state.time);
        if rule.quorum == 0 {
            let (earlier, later) = kept::times_around(&change, list.l, size)?;
            ensure!(
                earlier.is_none_or(|t| t <= time) && later.is_none_or(|t| time <= t),
                "it was given another time before"
            );
        }
        let proof = Proof {
            log: list.l,
            size,
            time,
            witnesses: state.cosigned.cosignatures.len(),
            bundle,
        };
        kept::prove(&change, &proof, entries)?;
        proven += entries.len();
    }
    change.commit()?;
    Ok(Some(proven))
}

// --- Two people, one list

/// The last state of a list this machine was shown, as its server signed it, for somebody
/// else in the core to compare with theirs. There is no secret in it.
#[derive(Serialize, Deserialize)]
struct Shown {
    url: String,
    key: String,
    checkpoint: String,
}

const SHOWN: &str = "crag-list:";

/// The line somebody else in the core compares with what they are shown.
pub fn shown(conn: &Connection, core: i64) -> Result<String> {
    let r = super::shared(conn, core)?;
    check(conn, &r)?;
    let list = known_list(conn, &r)?;
    let checkpoint = list.checkpoint.with_context(|| {
        format!(
            "the public list of {} has nothing on it yet: try again in a minute",
            host(&r.url)
        )
    })?;
    let shown = serde_json::to_vec(&Shown {
        url: r.url,
        key: list.key,
        checkpoint,
    })?;
    Ok(format!("{SHOWN}{}", base64url(&shown)))
}

/// Whether the state of the list in a line of [`shown`] is a part of the list this machine
/// is shown. The server is asked for a proof of that, and one that shows two people two
/// lists cannot give it. False when they are two.
pub fn compare(conn: &Connection, core: i64, line: &str) -> Result<(String, bool)> {
    compared(conn, &super::shared(conn, core)?, line)
}

fn compared(conn: &Connection, r: &Remote, line: &str) -> Result<(String, bool)> {
    let text = line.trim().strip_prefix(SHOWN);
    let text = text.context("that is not a line of `crag core compare-list`")?;
    let theirs = unbase64url(text).ok();
    let theirs = theirs.and_then(|text| serde_json::from_slice::<Shown>(&text).ok());
    let theirs = theirs.context("the line is damaged: copy all of it")?;
    let host = host(&r.url);
    ensure!(
        theirs.url == r.url,
        "that line is about the list of {}, and {} is shared through {host}",
        printable(&theirs.url),
        r.name
    );
    let ours = known_list(conn, r)?;
    let two = |why: &str| {
        let text = format!(
            "These are two lists. {why} Somebody who runs {host} shows the two of you different \
             things, or one of you took another list with `crag core take-list`. Keep both \
             lines: the server signed each of them."
        );
        Ok((wrapped(0, &text), false))
    };
    if theirs.key != ours.key {
        return two("They have different keys.");
    }
    let trusted = Trusted::new(&ours.key, &Rule::of(&ours)?)?;
    let theirs = Checkpoint::open(theirs.checkpoint.as_bytes(), &trusted.key);
    let theirs = theirs
        .context("the server did not sign what is in that line")?
        .tree;
    // What this machine was shown goes on to the same state as what they were.
    let ask = |seen: u64| -> Result<(Tree, Vec<Hash>)> {
        let ask = Prove {
            core: r.id.0,
            codes: Vec::new(),
            seen,
        };
        let said: Proven = r.post(PROOFS, &ask)?;
        let note = said.checkpoint.context("the server shows no list now")?;
        Ok((trusted.state(&note)?.tree, hashes(&said.grew)))
    };
    let own = match &ours.checkpoint {
        Some(note) => Checkpoint::open(note.as_bytes(), &trusted.key)?.tree,
        None => Tree::empty(),
    };
    for _ in 0..5 {
        let (last, grew) = ask(own.size)?;
        if verify_consistency(&grew, &own, &last).is_err() {
            return two("What the server says now does not follow from what this computer saw.");
        }
        if last.size < theirs.size {
            return two("Theirs is longer than all the server shows this computer now.");
        }
        let (again, grew) = ask(theirs.size)?;
        if again != last {
            // Something came on the list in between.
            continue;
        }
        if verify_consistency(&grew, &theirs, &last).is_err() {
            return two("What they were shown is not in the list this computer is shown.");
        }
        let text = format!(
            "You are both shown one list. What they saw, {}, is the start of what {host} shows \
             this computer.",
            many(usize::try_from(theirs.size).unwrap_or(usize::MAX), "code")
        );
        return Ok((wrapped(0, &text), true));
    }
    bail!("the list changes too quickly to compare: try again")
}

// --- What is kept, checked again

/// Checks a proof as it is kept against the entries as they are now, without a
/// network.
fn holds(proof: &Kept) -> Result<State> {
    let rule = match proof.witnesses {
        // From before the list had any.
        0 => Rule::default(),
        _ => Rule::of(&proof.list)?,
    };
    let trusted = Trusted::new(&proof.list.key, &rule)?;
    let bundle: Bundle = proof.bundle.parse()?;
    let leaves: Vec<&[u8]> = proof.entries.iter().map(|(_, _, code)| &code[..]).collect();
    let state = trusted.dated(bundle.verify(&leaves, &trusted.key, &trusted.policy)?)?;
    let numbers = proof.entries.iter().map(|(_, leaf, _)| leaf);
    ensure!(
        numbers.eq(bundle.leaves()) && state.time == proof.time,
        "what is kept beside it says something else"
    );
    Ok(state)
}

/// What the proofs of one list come to.
#[derive(Default)]
struct Sum {
    entries: HashSet<i64>,
    witnessed: HashSet<i64>,
    /// The names of the witnesses whose signatures were counted.
    names: BTreeSet<String>,
    first: u64,
    last: u64,
}

/// What `crag core verify` says of a core and the list, in whole lines, and then what
/// does not hold: each proof kept here that does not fit its entry any more. It asks
/// nobody. An entry without a proof is said to have none, and is no fault.
pub fn verified(conn: &Connection, _install: &Install, core: i64) -> Result<(String, Vec<String>)> {
    let mut lists: BTreeMap<i64, (List, Sum)> = BTreeMap::new();
    let mut broken = Vec::new();
    kept::proofs(conn, core, |proof| {
        let signed = holds(&proof);
        if let Err(why) = &signed {
            broken.push(format!(
                "the proof that {} {} on the public list of {} by {}: {why:#}",
                many(proof.entries.len(), "entry"),
                if proof.entries.len() == 1 {
                    "was"
                } else {
                    "were"
                },
                host(&proof.list.url),
                minute(proof.time)
            ));
            return Ok(());
        }
        let Kept {
            list,
            time,
            witnesses,
            entries,
            ..
        } = proof;
        let numbers = entries.into_iter().map(|(n, ..)| n);
        let (_, sum) = lists.entry(list.l).or_insert_with(|| {
            let first = time;
            (
                list,
                Sum {
                    first,
                    ..Sum::default()
                },
            )
        });
        sum.last = sum.last.max(time);
        let by = signed.iter().flat_map(|state| &state.cosigned.cosignatures);
        sum.names.extend(by.map(|by| printable(&by.witness)));
        match witnesses {
            0 => sum.entries.extend(numbers),
            _ => {
                let numbers: Vec<i64> = numbers.collect();
                sum.witnessed.extend(&numbers);
                sum.entries.extend(numbers);
            }
        }
        Ok(())
    })?;

    let mut out = String::new();
    let mut say = |line: String| out.push_str(&wrapped(2, &line));
    for (list, sum) in lists.values() {
        let host = host(&list.url);
        let (n, by) = (sum.entries.len(), sum.witnessed.len());
        say(format!(
            "{} {} on the public list of {host}{}, and the proofs hold.",
            many(n, "entry"),
            if n == 1 { "was" } else { "were" },
            if minute(sum.first) == minute(sum.last) {
                format!(" by {}", minute(sum.first))
            } else {
                format!(
                    ", the first by {} and the last by {}",
                    minute(sum.first),
                    minute(sum.last)
                )
            }
        ));
        say(match by {
            0 => format!(
                "No witness has countersigned that list: when they were there is the word of \
                 {host} alone."
            ),
            _ if by == n => "Witnesses countersigned the list for each of them.".into(),
            _ => format!(
                "Witnesses countersigned the list for {} of them. For the others, when they were \
                 there is the word of {host} alone.",
                grouped(by)
            ),
        });
        if !sum.names.is_empty() {
            let names: Vec<&str> = sum.names.iter().map(String::as_str).collect();
            say(format!(
                "The witnesses are {}. {host} named them, and nothing here shows who runs them. \
                 They stop it from showing two people two lists only when it does not.",
                names.join(", ")
            ));
        }
        if list.broken.is_some() {
            say(format!(
                "The public list of {host} was changed later: that server signed two states of it \
                 that do not fit together. Both are kept here."
            ));
        }
    }
    let Some(r) = Remote::of(conn, core)? else {
        return Ok((out, broken));
    };
    let list = kept::of_server(conn, &r.url)?;
    let Some(list) = list else {
        say(format!(
            "This machine knows no public list of {}: only the clocks of their writers say when \
             these entries were there.",
            host(&r.url)
        ));
        return Ok((out, broken));
    };
    let unproven = kept::count_unproven(conn, core, list.l, false)?;
    if unproven > 0 {
        say(format!(
            "Nothing proves yet that {} {} on the public list of {}.",
            many(unproven, "entry"),
            are(unproven),
            host(&r.url)
        ));
    }
    Ok((out, broken))
}

/// The list of a core's server, when nothing says which it is but the core.
fn known_list(conn: &Connection, r: &Remote) -> Result<List> {
    match kept::of_server(conn, &r.url)? {
        Some(list) => Ok(list),
        None => bail!(
            "{} keeps no public list, so only the clock of its writer says when a note was there",
            host(&r.url)
        ),
    }
}
