//! What the public list proves, for somebody else: one note as a page to hand on
//! ([`of_note`]), and a core as it was at a time ([`export_at`]).
//!
//! The page is for a person. Its words say what the proof under them shows and what it
//! does not, and `crag core verify` makes the same words again from the proof alone: so
//! a page on which they were changed is found out. What is only said and not proven, the
//! names of the computer and of the memory, is said to be that.

use super::{holds, host, known_list, Rule, State, Trusted};
use crate::core_cmd::wrapped;
use crate::sync::{sync, Remote};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::cores;
use crag_core::record::public_log::{self as kept, Kept};
use crag_core::record::{self, Install, Words};
use crag_core::store::stamp;
use crag_core::words::{grouped, many, one_line, printable, untagged, visible};
use crag_crypto::encoding::{base64url, hex, unbase64url, unhex};
use crag_record::{id_of, json, leaf, line, Header, Id, Kind, Note, Payload};
use crag_tlog::Bundle;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{BufRead, Write};

const BEGIN: &str = "-----BEGIN CRAG PROOF-----";
const END: &str = "-----END CRAG PROOF-----";
/// The version of what is between them, and of the file beside an export.
const VERSION: u32 = 1;

// --- When

/// A moment somebody asks about: a day, which is meant to its end, or a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moment {
    /// The last second of it, since the epoch.
    until: u64,
    /// As it was given.
    given: String,
}

impl Moment {
    pub fn read(given: &str) -> Result<Moment> {
        let given = given.trim();
        let micros = stamp::parse_iso_micros(given).or_else(|| {
            // Hours and minutes alone, as people write a time.
            let (day, time) = given.split_once(['T', ' '])?;
            let zone = time.find(['Z', '+', '-']).unwrap_or(time.len());
            let (clock, zone) = time.split_at(zone);
            stamp::parse_iso_micros(&format!("{day}T{clock}:00{zone}"))
        });
        let micros = micros.with_context(|| {
            format!(
                "{given:?} is no date: write it as 2027-03-06, or 2027-03-06T14:30Z with a time"
            )
        })?;
        let seconds = micros / 1_000_000;
        let is_day = given.len() == "2027-03-06".len();
        Ok(Moment {
            until: if is_day { seconds + 86_399 } else { seconds },
            given: given.to_string(),
        })
    }

    /// The last moment of it, in microseconds since the epoch.
    pub fn end_micros(&self) -> u64 {
        (self.until + 1).saturating_mul(1_000_000) - 1
    }

    pub fn words(&self) -> String {
        let is_day = self.until % 86_400 == 86_399 && self.given.len() == 10;
        if is_day {
            day(self.until)
        } else {
            moment(self.until)
        }
    }
}

/// `March 6, 2027`, in UTC: whoever reads it can be anywhere.
fn day(seconds: u64) -> String {
    let at = i64::try_from(seconds).ok();
    let at = at.and_then(|at| time::OffsetDateTime::from_unix_timestamp(at).ok());
    match at {
        Some(at) => format!("{} {}, {}", at.month(), at.day(), at.year()),
        None => format!("second {seconds}"),
    }
}

/// `March 6, 2027, 14:05 UTC`.
fn moment(seconds: u64) -> String {
    let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
    format!("{}, {hour:02}:{minute:02} UTC", day(seconds))
}

// --- One note, as a page

/// A list as a proof names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Named {
    /// The server it is on.
    url: String,
    key: String,
    quorum: usize,
    witnesses: Vec<String>,
}

impl Named {
    fn of(proof: &Kept) -> Result<Named> {
        // A proof from before the list had witnesses is under none of them.
        let Rule { quorum, witnesses } = match proof.witnesses {
            0 => Rule::default(),
            _ => Rule::of(&proof.list)?,
        };
        Ok(Named {
            url: proof.list.url.clone(),
            key: proof.list.key.clone(),
            quorum,
            witnesses,
        })
    }

    fn trusted(&self) -> Result<Trusted> {
        let rule = Rule {
            quorum: self.quorum,
            witnesses: self.witnesses.clone(),
        };
        Trusted::new(&self.key, &rule)
    }

    fn host(&self) -> String {
        printable(host(&self.url))
    }
}

/// What a page is made from, and what is in it between [`BEGIN`] and [`END`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inside {
    crag_proof: u32,
    core: String,
    /// What the memory and the computer are called, by whoever made the page.
    memory: String,
    computer: String,
    /// The entry of the note, as a line of an export.
    entry: String,
    list: Named,
    /// A [`Bundle`] of its code alone.
    bundle: String,
    /// The date it was asked about.
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<String>,
    /// When another note took the place of this one, in seconds since the epoch, as far as
    /// the ledger the page was made from knows. That is its word and no part of the proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<u64>,
}

/// A page whose proof holds.
struct Page {
    inside: Inside,
    on: Option<Moment>,
    core: Id,
    writer: [u8; 32],
    note: Note,
    /// The number of its code on the list, from 1.
    number: u64,
    state: State,
}

/// A page about note `id`, and what else is in it, for whoever is about to hand it on.
pub fn of_note(
    conn: &Connection,
    install: &Install,
    id: i64,
    on: Option<Moment>,
) -> Result<(String, String)> {
    let name = &record::about(conn, id)?.core;
    let core = cores::find(conn, name)?.context("its core is gone")?;
    let remote = Remote::of(conn, core)?;
    let mut kept = proofs_of(conn, id)?;
    let mut why = None;
    if kept.is_empty() {
        ensure!(
            remote.is_some(),
            "#{id} is in {name}, which is not shared. A note goes on the public list when it is \
             shared or synced, so nothing outside this machine says when it was there"
        );
        // It was written after the last sync, or came right before it.
        why = sync(conn, install, core).err();
        kept = proofs_of(conn, id)?;
    }
    let about = record::about(conn, id)?;
    let Some(signed) = about.signed else {
        bail!("#{id} is not signed yet: `crag core note {id}` says why");
    };
    ensure!(
        signed.words == Words::Here,
        "the words of #{id} were erased: there is nothing to show with a proof"
    );
    if let Some(why) = record::uncounted(signed.state, name) {
        bail!("#{id} does not count in {name}: {why}");
    }
    if let (true, Some(why)) = (kept.is_empty(), why) {
        return Err(why.context(format!("#{id} has no proof here yet, and a sync failed")));
    }
    // One that does not hold any more is what `crag core verify` tells about.
    if let Some(Err(why)) = kept.first().map(holds) {
        kept.retain(|proof| holds(proof).is_ok());
        let context = || format!("what is kept here does not prove #{id} any more");
        ensure!(!kept.is_empty(), why.context(context()));
    }
    let Some(first) = kept.first().map(|proof| proof.time) else {
        let r = remote.context("its core is not shared any more")?;
        let list = known_list(conn, &r)?;
        bail!(
            "the code of #{id} is not on the public list of {} yet: try again in a minute",
            host(&list.url)
        );
    };
    let is_in_time = |proof: &&Kept| on.as_ref().is_none_or(|on| proof.time <= on.until);
    let in_time: Vec<&Kept> = kept.iter().filter(is_in_time).collect();
    // What witnesses signed says more, also when it says a later time.
    let witnessed = in_time.iter().find(|proof| proof.witnesses > 0);
    let Some(proof) = witnessed.or(in_time.first()) else {
        bail!(
            "nothing shows that #{id} was there on {}: its code came on the public list by {}",
            on.expect("everything is in time without one").words(),
            moment(first)
        );
    };

    let entry = kept::entry_of_note(conn, id)?.context("it has no entry")?;
    let at = proof.entries.iter().find(|(n, ..)| *n == entry);
    let (_, leaf, _) = at.context("the proof is not about it")?;
    let codes: Vec<&[u8]> = proof.entries.iter().map(|(.., code)| &code[..]).collect();
    let bundle: Bundle = proof.bundle.parse()?;
    let core = cores::id_of(conn, name)?.context("its core has no id")?;
    let inside = Inside {
        crag_proof: VERSION,
        core: core.to_string(),
        memory: name.clone(),
        computer: signed.label.unwrap_or_default(),
        entry: String::from_utf8(line::write(&record::entry_of(conn, entry)?))?,
        list: Named::of(proof)?,
        bundle: bundle.only(*leaf, &codes)?.to_string(),
        on: on.map(|on| on.given),
        replaced: replaced(conn, id)?,
    };
    let page = Page::check(inside)?;
    Ok((page.text()?, page.also()))
}

/// When a note was signed that took the place of this one, in seconds since the epoch.
fn replaced(conn: &Connection, id: i64) -> Result<Option<u64>> {
    let by = "SELECT superseded_by FROM insights WHERE id = ?1";
    let by: Option<i64> = conn.query_row(by, [id], |r| r.get(0))?;
    let signed = by.map(|by| record::about(conn, by)).transpose()?;
    let signed = signed.and_then(|by| by.signed);
    Ok(signed.map(|signed| signed.saved_at.unwrap_or(signed.at) / 1_000_000))
}

fn proofs_of(conn: &Connection, id: i64) -> Result<Vec<Kept>> {
    match kept::entry_of_note(conn, id)? {
        Some(entry) => kept::proofs_of(conn, entry),
        None => Ok(Vec::new()),
    }
}

impl Page {
    /// Everything that is shown is checked here, from what is inside alone.
    fn check(inside: Inside) -> Result<Page> {
        ensure!(
            inside.crag_proof == VERSION,
            "this proof is of version {}, and this crag reads version {VERSION}",
            inside.crag_proof
        );
        let core: Id = inside.core.parse()?;
        let entry = line::read(inside.entry.as_bytes())?;
        let (id, header) = entry.check(&core)?;
        let body = entry.body.as_ref().context("the note has no words")?;
        let words = json::decode(&body.payload)?;
        let kind = header.known().filter(|kind| *kind == Kind::Note);
        let kind = kind.context("it is not about a note")?;
        let Payload::Note(note) = Payload::read(kind, &words, header.parents.len())? else {
            bail!("it is not about a note");
        };
        let trusted = inside.list.trusted()?;
        let bundle: Bundle = inside.bundle.parse()?;
        let code = leaf(&id, &entry.signature);
        let state = bundle.verify(&[&code[..]], &trusted.key, &trusted.policy)?;
        let state = trusted.dated(state)?;
        let on = inside.on.as_deref().map(Moment::read).transpose()?;
        ensure!(
            on.as_ref().is_none_or(|on| state.time <= on.until),
            "it was not on the list by the date the page names"
        );
        Ok(Page {
            on,
            core,
            writer: header.writer,
            note,
            number: bundle.leaves()[0] + 1,
            state,
            inside,
        })
    }

    /// What it says to a person, always the same words for the same proof.
    fn words(&self) -> String {
        let title = match &self.on {
            Some(on) => format!("A note, and proof that it was there on {}", on.words()),
            None => "A note, and proof of when it was there".to_string(),
        };
        let mut out = format!("{title}\n\n");
        let story = untagged(&visible(&self.note.story));
        let headline = self.note.headline.as_deref().map(printable);
        // Often it is how the words begin.
        let is_news = |line: &String| !one_line(&story).starts_with(line.as_str());
        if let Some(headline) = headline.filter(is_news) {
            out += &(wrapped(4, &headline) + "\n");
        }
        for part in story.lines() {
            match part.trim() {
                "" => out.push('\n'),
                part => out += &wrapped(4, part),
            }
        }
        out.push('\n');
        let mut row = |name: &str, what: &str| {
            let text = wrapped(20, what);
            out += &format!("{name:<20}{}", text.trim_start());
        };
        let host = self.inside.list.host();
        let (computer, memory) = (
            printable(&self.inside.computer),
            printable(&self.inside.memory),
        );
        row("Signed by", &format!("{computer}, in {memory}"));
        row("Unchanged since", &moment(self.state.time));
        row(
            "Its code",
            &format!(
                "is number {} on the public list of {host}",
                grouped(usize::try_from(self.number).unwrap_or(usize::MAX))
            ),
        );
        let signers = self.state.cosigned.cosignatures.iter();
        let signers = signers.map(|s| format!("{}, {}", printable(&s.witness), moment(s.time)));
        let signers: Vec<String> = signers.collect();
        match signers.is_empty() {
            false => row("Countersigned by", &signers.join("; ")),
            true => row(
                "Countersigned by",
                &format!(
                    "nobody. No witness has countersigned that list, so the time is the word of \
                     {host} alone."
                ),
            ),
        }
        if let Some(at) = self.inside.replaced {
            row(
                "Replaced",
                &format!(
                    "on {}, by another note, as {computer}'s side said when it made this page",
                    day(at)
                ),
            );
        }
        out.push('\n');
        out += &wrapped(
            0,
            "What this shows: these are the words that were signed, and they were there by that \
             time. Change one letter of them and the proof fails.",
        );
        out.push('\n');
        out += &wrapped(
            0,
            &format!(
                "What it does not show: that the note is right, that an agent was given it, or \
                 that no other note had taken its place. The names are what its people call the computer and the memory. The \
                 proof knows them as key {} and core {}.",
                hex(&self.writer),
                self.core
            ),
        );
        out
    }

    fn text(&self) -> Result<String> {
        let inside = base64url(&serde_json::to_vec(&self.inside)?);
        let mut out = self.words();
        out += "\nTo check it, keep this page as a file. On a computer with crag \
                (https://crag.sh):\n\n    crag core verify <the file>\n\n";
        out += &format!("{BEGIN}\n");
        for part in inside.as_bytes().chunks(64) {
            out += &format!("{}\n", std::str::from_utf8(part)?);
        }
        out += &format!("{END}\n");
        Ok(out)
    }

    /// What was signed with the words and is in the proof as well, though the page does
    /// not show it.
    fn also(&self) -> String {
        let note = &self.note;
        let mut also: Vec<String> = Vec::new();
        for (what, value) in [
            ("subject", &note.subject),
            ("project", &note.project),
            ("tags", &note.tags),
        ] {
            also.extend(
                value
                    .iter()
                    .map(|value| format!("{what} {}", printable(value))),
            );
        }
        let links = note.chain.iter();
        also.extend(links.map(|l| format!("{} {}", printable(&l.kind), printable(&l.name))));
        let files = note.files.iter();
        also.extend(files.map(|file| format!("file {}", printable(&file.path))));
        if also.is_empty() {
            return String::new();
        }
        wrapped(
            0,
            &format!(
                "Also in the proof, because it was signed with these words: {}.",
                also.join(", ")
            ),
        )
    }
}

/// Whether a file has such a page in it.
pub fn is_page(text: &str) -> bool {
    text.contains(BEGIN)
}

/// Checks a page. What it proves, and 1 as the exit code when something on it is not so.
/// `ours` is this machine's ledger, when there is one: it knows which lists are real.
pub fn check_page(text: &str, ours: Option<&Connection>) -> Result<(String, i32)> {
    // The last one: a note can have such a line in its words.
    let (above, rest) = text.rsplit_once(BEGIN).context("there is no proof in it")?;
    let (inside, below) = rest.split_once(END).context("the proof is cut short")?;
    // Mail breaks lines where it likes.
    let inside: String = inside.split_whitespace().collect();
    let inside = unbase64url(&inside).map_err(|_| anyhow!("the proof is damaged"))?;
    let inside: Inside = serde_json::from_slice(&inside)
        .map_err(|_| anyhow!("the proof is damaged, or of a later version"))?;
    let page = Page::check(inside).context("the proof does not hold")?;
    let words = page.words();
    let said = one_line(&format!("{above} {below}"));
    let is_same = said.is_empty() || said.contains(&one_line(&words));
    let mut code = 0;
    let mut out = if is_same {
        format!("This proof holds.\n\n{words}\n")
    } else {
        code = 1;
        format!(
            "The words on this page are not the ones it was made with. What the proof in it \
             shows is this:\n\n{words}\n"
        )
    };
    let (about, is_real) = which_list_text(&page.inside.list, ours, 0)?;
    out += &about;
    Ok((out, if is_real { code } else { 1 }))
}

/// What this machine knows of the list a proof names. False when it knows another one
/// for that server. The text has this indent.
fn which_list_text(
    list: &Named,
    ours: Option<&Connection>,
    indent: usize,
) -> Result<(String, bool)> {
    let host = list.host();
    let known = match ours {
        Some(conn) => kept::lists(conn)?,
        None => Vec::new(),
    };
    let same = known.iter().find(|known| known.key == list.key);
    if same.is_none() && known.iter().any(|known| known.url == list.url) {
        return Ok((
            wrapped(
                indent,
                &format!(
                    "This machine knows the public list of {host}, and it is another one than in \
                     this proof. Do not trust the time in it."
                ),
            ),
            false,
        ));
    }
    let named = match same {
        Some(known) => Rule::of(known)?.witnesses,
        None => Vec::new(),
    };
    let strange = list.witnesses.iter().filter(|key| !named.contains(key));
    let strange: Vec<&String> = strange.collect();
    if same.is_some() && strange.is_empty() {
        let mut text = format!("This machine knows the public list of {host}, and it is this one.");
        let mut all = known.iter().filter(|known| known.key == list.key);
        if all.any(|known| known.broken.is_some()) {
            text += " But its server signed two states of it that do not fit together, so do not \
                     rely on the time without asking why.";
        }
        return Ok((wrapped(indent, &text), true));
    }
    let mut out = wrapped(
        indent,
        &format!(
            "Anybody can make a list and call it {host}. So compare what follows with \
             {}{}, or with what somebody you trust says it is:",
            printable(&list.url),
            crate::wire::public_log::ABOUT
        ),
    );
    if same.is_none() {
        out += &format!("    {}\n", printable(&list.key));
    }
    for key in strange {
        out += &format!("    {}\n", printable(key));
    }
    Ok((out, true))
}

// --- A core as it was at a time

/// The first line of the file beside an export.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    crag_proofs: u32,
    core: String,
    /// By when everything in the export was on a list, in seconds since the epoch.
    at: u64,
}

/// Every other line: a list, for the proofs that follow it, or one of those.
#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Line {
    List { list: Named },
    Proof { codes: Vec<String>, bundle: String },
}

/// What was written of a core as it was at a time.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AsOf {
    pub entries: usize,
    /// How many of the core are here and were not on the list by then, as far as this
    /// machine can show.
    pub later: usize,
}

/// Writes the entries of a core that were on a public list by a moment to `out`, as an
/// export, and what proves that to `proofs`.
pub fn export_at(
    conn: &Connection,
    core: i64,
    at: &Moment,
    out: &mut impl Write,
    proofs: &mut impl Write,
) -> Result<AsOf> {
    let name = cores::name_of(conn, core)?;
    let id = cores::id_of(conn, &name)?.context("nothing in it is signed yet")?;
    let head = Head {
        crag_proofs: VERSION,
        core: id.to_string(),
        at: at.until,
    };
    writeln!(proofs, "{}", serde_json::to_string(&head)?)?;
    let mut by_then: HashSet<i64> = HashSet::new();
    let mut under: Option<Named> = None;
    kept::proofs(conn, core, |proof| {
        if proof.time > at.until {
            return Ok(());
        }
        let list = Named::of(&proof)?;
        if under.as_ref() != Some(&list) {
            let line = Line::List { list: list.clone() };
            writeln!(proofs, "{}", serde_json::to_string(&line)?)?;
            under = Some(list);
        }
        by_then.extend(proof.entries.iter().map(|(n, ..)| *n));
        let line = Line::Proof {
            codes: proof.entries.iter().map(|(.., code)| hex(code)).collect(),
            bundle: proof.bundle,
        };
        writeln!(proofs, "{}", serde_json::to_string(&line)?)?;
        Ok(())
    })?;
    ensure!(
        !by_then.is_empty(),
        "nothing shows what was in {name} on {}: an entry counts from when its code was on the \
         public list, and that is when it was shared or synced",
        at.words()
    );
    let entries = record::export_some(conn, core, out, |n| by_then.contains(&n))?;
    let all = "SELECT COUNT(*) FROM record_entries WHERE core = ?1";
    let all: usize = conn.query_row(all, [core], |r| r.get(0))?;
    Ok(AsOf {
        entries,
        later: all.saturating_sub(entries),
    })
}

/// The file with the proofs of an export.
pub fn beside(export: &std::path::Path) -> std::path::PathBuf {
    let mut name = export.as_os_str().to_os_string();
    name.push(".proof");
    name.into()
}

/// Checks the proofs of an export against the entries in it, each of which was checked
/// already. What they show, and what does not hold.
pub fn check_export(
    export: impl BufRead,
    proofs: impl BufRead,
    ours: Option<&Connection>,
) -> Result<(String, Vec<String>)> {
    let mut lines = export.lines();
    let core = line::read_head(&lines.next().context("the file is empty")??)?;
    let mut open: HashSet<[u8; 32]> = HashSet::new();
    for line in lines {
        let entry = line::read(line?.as_bytes())?;
        Header::from_bytes(&entry.header)?;
        open.insert(leaf(&id_of(&entry.header), &entry.signature));
    }
    let here = open.clone();
    let all = open.len();
    // What the proofs are about and the file does not have: it was longer.
    let mut gone: HashSet<Vec<u8>> = HashSet::new();

    let mut lines = proofs.lines();
    let bad = "the file beside it with the proofs is damaged";
    let head = lines.next().context(bad)??;
    let head: Head = serde_json::from_str(&head).context(bad)?;
    ensure!(
        head.crag_proofs == VERSION,
        "its proofs are of a later version"
    );
    ensure!(
        head.core == core.to_string(),
        "its proofs are of another core"
    );
    let mut lists: Vec<Named> = Vec::new();
    let mut trusted: Option<Trusted> = None;
    let mut witnessed: HashSet<[u8; 32]> = HashSet::new();
    let mut wrong = Vec::new();
    let mut last = 0;
    for line in lines {
        match serde_json::from_str(&line?).context(bad)? {
            Line::List { list } => {
                trusted = Some(list.trusted()?);
                lists.push(list);
            }
            Line::Proof { codes, bundle } => {
                let trusted = trusted.as_ref().context(bad)?;
                let codes: Vec<Vec<u8>> = codes
                    .iter()
                    .map(|code| unhex(code))
                    .collect::<Result<_, _>>()?;
                let leaves: Vec<&[u8]> = codes.iter().map(Vec::as_slice).collect();
                let bundle: Bundle = bundle.parse()?;
                let state = bundle.verify(&leaves, &trusted.key, &trusted.policy);
                let state = state.and_then(|state| trusted.dated(state));
                match state {
                    Ok(state) if state.time <= head.at => {
                        last = last.max(state.time);
                        for code in &leaves {
                            open.remove(*code);
                            if !here.contains(*code) {
                                gone.insert(code.to_vec());
                            }
                            if !state.cosigned.cosignatures.is_empty() {
                                witnessed.extend(<[u8; 32]>::try_from(*code));
                            }
                        }
                    }
                    Ok(state) => wrong.push(format!(
                        "a proof is from {}, later than it says",
                        moment(state.time)
                    )),
                    Err(why) => wrong.push(format!(
                        "a proof of {} does not hold: {why}",
                        many(codes.len(), "entry")
                    )),
                }
            }
        }
    }
    if !open.is_empty() {
        wrong.push(format!(
            "{} in the file {} no proof",
            many(open.len(), "entry"),
            if open.len() == 1 { "has" } else { "have" }
        ));
    }
    if !gone.is_empty() {
        wrong.push(format!(
            "{} that the proof beside it is about {} not in the file: it was cut",
            many(gone.len(), "entry"),
            if gone.len() == 1 { "is" } else { "are" }
        ));
    }
    let mut out = String::new();
    if wrong.is_empty() {
        let mut say = |line: String| out += &wrapped(2, &line);
        say(format!(
            "This is the core as of {}. The proof beside it holds: each of its {} was on a public \
             list by {}. It does not show that nothing else was.",
            moment(head.at),
            many(all, "entry"),
            moment(last)
        ));
        let without = all.saturating_sub(witnessed.len());
        if without > 0 {
            say(format!(
                "No witness has countersigned that list for {}: the time is the word of its \
                 server alone.",
                if without == all {
                    "any of them".to_string()
                } else {
                    format!("{} of them", grouped(without))
                }
            ));
        }
    }
    let mut told: Vec<Named> = Vec::new();
    for list in lists {
        if told.contains(&list) {
            continue;
        }
        let (text, is_real) = which_list_text(&list, ours, 2)?;
        out += &text;
        if !is_real {
            wrong.push(format!(
                "the public list of {} is another one here",
                list.host()
            ));
        }
        told.push(list);
    }
    Ok((out, wrong))
}
