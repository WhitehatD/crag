//! The block crag writes into the file, and the only thing it ever writes
//! without being asked.
//!
//! Two jobs kept apart on purpose: deciding what the block SAYS
//! is a pure function of states already derived, and putting it INTO a file
//! is a splice that must never touch a byte outside its own markers. The
//! second is the dangerous one — it edits a file a person wrote — so it is
//! written to be boring: find the markers, replace between them, leave
//! everything else exactly as it was, byte for byte.

use crate::fact::{Fact, Unknown};
use crate::instruction::site::Coverage;
use crate::reply::Verdict;

pub const START: &str = "<!-- crag:status -->";
pub const END: &str = "<!-- crag:end -->";

/// trust: whether crag has established that a check reads
/// the line it claims to. Distinct from the verdict — a check can be
/// perfectly true about the world and still unproven as a reading of its
/// line — and read before the verdict ([`crate::verdict::word`]), because
/// An unproven check goes in the unproven group whatever it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Trusted,
    Unproven,
}

impl Trust {
    /// `checks.trust` as stored: `trusted`, or `unproven` for anything else —
    /// including a value an older engine wrote (`local`), which never meant
    /// crag had seen the check read its line.
    pub fn parse(stored: &str) -> Self {
        if stored == crate::store::record::TRUSTED {
            Trust::Trusted
        } else {
            Trust::Unproven
        }
    }
}

/// One check at one line it is stated on, as the block reports it.
#[derive(Debug, Clone)]
pub struct Entry {
    pub check_id: i64,
    pub line: usize,
    pub claim: String,
    /// The latest reading's verdict ([`crate::verdict::verdict`]); the word
    /// the block shows is [`Entry::word`].
    pub verdict: Verdict,
    pub trust: Trust,
    /// Whether this check is answered by the agent rather than read by crag.
    /// Its verdict is the agent's answer, and its line says so.
    pub judged: bool,
    /// Whether the check's claim names what it reads ([`crate::anchor`]).
    pub anchored: bool,
    /// What the read actually returned, for the groups that report it.
    pub found: Option<String>,
    /// The line printed beside the claim: a stale check's likely cause, an
    /// unproven check's corroboration finding, a judged check's answer and
    /// its date (`does not hold, answered by the agent 2026-10-01`).
    pub note: Option<String>,
    /// The conclusion the agent stated with its latest answer on this device:
    /// `Some` only for a judged check answered with `holds`.
    pub holds: Option<bool>,
    /// What the check does not read of its statement, when its verdict said
    /// `covers: "partial"`.
    pub gap: Option<String>,
    /// When the statement the check was extracted from is no longer found:
    /// the heading of the section to propose again. `line` is then that
    /// section's first line, or 0 when none can be named.
    pub changed: Option<String>,
    /// For a judged check whose answer holds: why it is due again now
    /// ([`crate::read::reads_fp::due`]), or `None`.
    pub due: Option<String>,
}

impl Entry {
    /// What follows the claim on its line in the block: the partial gap and
    /// the changed statement, each only when it applies.
    fn marks(&self) -> String {
        let mut out = String::new();
        if let Some(gap) = &self.gap {
            out.push_str(&format!(" · partly covered: {gap}"));
        }
        if let Some(heading) = &self.changed {
            out.push_str(&format!(" · statement changed, propose {heading} again"));
        }
        out
    }

    /// `line N` for the block, or `line -` when no line can be named.
    fn at(&self) -> String {
        if self.line == 0 {
            format!("line {:<4}", "-")
        } else {
            format!("line {:<4}", self.line)
        }
    }
}

impl Entry {
    /// The fact the block files this entry under ([`Fact::of`]): its group,
    /// or `holds`, not shown, for one that holds.
    pub fn fact(&self) -> Fact {
        Fact::of(
            self.judged,
            self.anchored,
            self.trust == Trust::Trusted,
            self.verdict,
            self.due.is_some(),
        )
    }

    /// Why the entry is `not read`, when it is.
    pub fn unknown(&self) -> Option<Unknown> {
        Unknown::of(
            self.judged,
            self.anchored,
            self.trust == Trust::Trusted,
            self.verdict,
        )
    }
}

/// Stale entries sharing one cause, grouped in the order their cause was
/// first seen and with each group's lines sorted ascending. A missing cause
/// is its own group rather than dropped, so a line never disappears from the
/// block for lack of an attributed commit.
fn group_by_cause<'a>(stale: &[&'a Entry]) -> Vec<(&'a str, Vec<usize>)> {
    let mut order: Vec<&'a str> = Vec::new();
    let mut by_cause: std::collections::HashMap<&'a str, Vec<usize>> =
        std::collections::HashMap::new();
    for e in stale {
        let cause = e.note.as_deref().unwrap_or("gone, cause not attributed");
        if !by_cause.contains_key(cause) {
            order.push(cause);
        }
        by_cause.entry(cause).or_default().push(e.line);
    }
    order
        .into_iter()
        .map(|cause| {
            let mut lines = by_cause.remove(cause).unwrap();
            lines.sort_unstable();
            lines.dedup();
            (cause, lines)
        })
        .collect()
}

/// `[33,34,41,48,50,51,...,57,61,65,68,70,71,72]` -> `"33,34,41,48,50-57,61,65,68,70-72"`.
/// A run collapses to a range only at length 3 or more — two consecutive
/// numbers read better as `33,34` than as a range that saves nothing.
fn compact_ranges(lines: &[usize]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut j = i;
        while j + 1 < lines.len() && lines[j + 1] == lines[j] + 1 {
            j += 1;
        }
        if j - i + 1 >= 3 {
            parts.push(format!("{}-{}", lines[i], lines[j]));
        } else {
            for &n in &lines[i..=j] {
                parts.push(n.to_string());
            }
        }
        i = j + 1;
    }
    parts.join(",")
}

/// The block for `entries` alone, with nothing to say about the file's lines
/// beyond its checks. See [`render_block`].
pub fn render(entries: &[Entry], checked: &str, head: &str) -> String {
    render_block(entries, &Coverage::default(), checked, head)
}

/// Render the block's inner text — everything between the markers, markers
/// excluded. `checked` and `head` are supplied rather than read, so this
/// stays a pure function of what it is given.
///
/// `coverage` adds what the checks cannot say: the lines the agent called
/// uncheckable, and the sections edited since their checks were written —
/// whose checks are absent from the groups below until the section is
/// proposed again.
pub fn render_block(entries: &[Entry], coverage: &Coverage, checked: &str, head: &str) -> String {
    let mut found = Vec::new();
    let mut gone = Vec::new();
    let mut ask = Vec::new();
    let mut never_held = Vec::new();
    let mut hidden = Vec::new();
    let mut away = Vec::new();
    let mut not_yet = Vec::new();
    let mut unanchored = Vec::new();

    let mut edited_holds = Vec::new();
    for e in entries {
        let fact = e.fact();
        if e.changed.is_some() && (fact == Fact::Holds || e.unknown() == Some(Unknown::CannotLook))
        {
            edited_holds.push(e);
        }
        match (fact, e.unknown()) {
            (Fact::Holds, _) => hidden.push(e),
            (Fact::Violated, _) => found.push(e),
            (Fact::Changed, _) => gone.push(e),
            (Fact::Answer, _) => ask.push(e),
            (Fact::Unknown, Some(Unknown::CannotLook)) => away.push(e),
            (Fact::Unknown, Some(Unknown::NeverHeld)) => never_held.push(e),
            (Fact::Unknown, Some(Unknown::Unanchored)) => unanchored.push(e),
            (Fact::Unknown, _) => not_yet.push(e),
        }
    }

    // Counts are of STATEMENTS, by their first line: a rule is a statement of
    // the file, so a statement stating two checks is one rule and a check
    // stated in three statements is three.
    let lines_in = |es: &[&Entry]| {
        let mut l: Vec<(usize, i64)> = es
            .iter()
            .map(|e| (e.line, if e.line == 0 { e.check_id } else { 0 }))
            .collect();
        l.sort_unstable();
        l.dedup();
        l.len()
    };
    let rules = lines_in(&entries.iter().collect::<Vec<_>>());
    let hidden_found: Vec<&Entry> = hidden
        .iter()
        .copied()
        .filter(|e| e.changed.is_none())
        .collect();
    let holds = lines_in(&hidden_found);
    let by_agent = lines_in(
        &hidden_found
            .iter()
            .copied()
            .filter(|e| e.judged)
            .collect::<Vec<_>>(),
    );
    let elsewhere = lines_in(&away);
    let unknown = lines_in(&never_held) + lines_in(&not_yet) + lines_in(&unanchored) + elsewhere;
    let uncheckable = coverage.uncheckable.len();
    let partial = {
        let mut ids: Vec<i64> = entries
            .iter()
            .filter(|e| e.gap.is_some())
            .map(|e| e.check_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids.len()
    };
    let by_agent = if by_agent > 0 {
        format!(" ({by_agent} answered by the agent)")
    } else {
        String::new()
    };
    let mut out = format!(
        "crag · {} · {holds} hold{by_agent} · {} {} · {} {} · {} {} · {unknown} {}",
        crate::verdict::plural(rules, "rule"),
        lines_in(&gone),
        Fact::Changed.counted(),
        lines_in(&found),
        Fact::Violated.counted(),
        lines_in(&ask),
        Fact::Answer.counted(),
        Fact::Unknown.counted(),
    );
    if uncheckable > 0 {
        out.push_str(&format!(" · {uncheckable} uncheckable"));
    }
    if partial > 0 {
        out.push_str(&format!(" · {partial} partly covered"));
    }
    out.push_str(&format!(" · checked {checked} · HEAD {head}\n"));
    if let Some(line) = edited_line(coverage) {
        out.push_str(&line);
        out.push('\n');
    }

    // "When everything holds, the block is one line": two, when a
    // section has been edited since its checks were written.
    if found.is_empty()
        && gone.is_empty()
        && ask.is_empty()
        && never_held.is_empty()
        && unanchored.is_empty()
        && uncheckable == 0
        && edited_holds.is_empty()
    {
        if elsewhere > 0 {
            out.push_str(&not_here_line(elsewhere));
        }
        return out;
    }

    if !gone.is_empty() {
        out.push_str(&format!(
            "\n{}: what these lines name is no longer as they say. Check each line.\n",
            Fact::Changed.heading()
        ));
        let (listed, by_cause): (Vec<&Entry>, Vec<&Entry>) =
            gone.iter().partition(|e| e.changed.is_some() || e.judged);
        for (cause, lines) in group_by_cause(&by_cause) {
            out.push_str(&format!("  {} {cause}\n", lines.len()));
            out.push_str(&format!("     lines {}\n", compact_ranges(&lines)));
        }
        for e in listed {
            match (&e.note, e.judged) {
                (Some(note), true) => {
                    out.push_str(&format!("  {} {}{}: {note}\n", e.at(), e.claim, e.marks()))
                }
                _ => out.push_str(&format!("  {} {}{}\n", e.at(), e.claim, e.marks())),
            }
        }
    }
    if !found.is_empty() {
        out.push_str(&format!(
            "\n{}: the repository or this session does not meet these lines.\n",
            Fact::Violated.heading()
        ));
        for e in &found {
            // A judged line says the agent's answer and its date; any other
            // says what the read found.
            let said = if e.judged { &e.note } else { &e.found };
            let said = said.as_deref().unwrap_or("it is there");
            out.push_str(&format!("  {} {}{}: {said}\n", e.at(), e.claim, e.marks()));
        }
    }
    if !ask.is_empty() {
        out.push_str(&format!(
            "\n{}: only the agent can answer these, with report.\n",
            Fact::Answer.heading()
        ));
        for e in &ask {
            let why = match (&e.due, &e.note) {
                (Some(due), _) => due.as_str(),
                (None, Some(note)) if e.verdict == Verdict::Stale => note.as_str(),
                _ => "never answered",
            };
            out.push_str(&format!("  {} {}{}: {why}\n", e.at(), e.claim, e.marks()));
        }
    }
    if !never_held.is_empty() {
        out.push_str(&format!(
            "\n{}: crag has never seen these checks hold, so it says nothing from them. Fix the check or retire it.\n",
            Fact::Unknown.heading()
        ));
        for e in &never_held {
            out.push_str(&format!("  {} {}{}\n", e.at(), e.claim, e.marks()));
            if let Some(note) = &e.note {
                out.push_str(&format!("            {note}\n"));
            }
        }
    }
    if !unanchored.is_empty() {
        out.push_str(&format!(
            "\n{}: these lines do not name what their checks read, so nothing is said from them. Propose the section again.\n",
            Fact::Unknown.heading()
        ));
        for e in &unanchored {
            out.push_str(&format!("  {} {}{}\n", e.at(), e.claim, e.marks()));
        }
    }
    if uncheckable > 0 {
        out.push_str("\nUNCHECKABLE: stated, but nothing crag can read answers it.\n");
        for u in &coverage.uncheckable {
            out.push_str(&format!("  line {:<4} {}: {}\n", u.line, u.text, u.why));
        }
    }
    if !edited_holds.is_empty() {
        out.push_str("\nEDITED: the statement these checks were written for is no longer found.\n");
        for e in &edited_holds {
            out.push_str(&format!("  {} {}{}\n", e.at(), e.claim, e.marks()));
        }
    }
    if elsewhere > 0 {
        out.push_str(&not_here_line(elsewhere));
    }
    out
}

/// `2 rules this machine cannot read.`, after a blank line.
fn not_here_line(elsewhere: usize) -> String {
    format!(
        "\n{} this machine cannot read.\n",
        crate::verdict::plural(elsewhere, "rule")
    )
}

/// The line under the status line naming the sections edited since their
/// checks were written, or `None` when there are none. Sections never
/// proposed at all are counted after them.
fn edited_line(coverage: &Coverage) -> Option<String> {
    if coverage.edited.is_empty() {
        return None;
    }
    let headings: Vec<String> = coverage.edited.iter().map(|h| format!("\"{h}\"")).collect();
    let mut line = format!(
        "{} edited since their checks were written: propose {}",
        crate::verdict::plural(coverage.edited.len(), "section"),
        headings.join(", ")
    );
    if coverage.never_proposed > 0 {
        line.push_str(&format!(" and {} never proposed", coverage.never_proposed));
    }
    Some(line)
}

/// The instruction file a block is written into, as it stands on disk.
pub struct FileView<'a> {
    /// The project root the file's path is relative to.
    pub root: &'a std::path::Path,
    pub text: &'a str,
}

/// What the ledger says about one source's live checks on one device, read
/// in one go so everything after it — reading the file, attributing a stale
/// check to a commit, placing the block — runs with no connection at all.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub source_id: i64,
    /// Every site of every live check of the source.
    pub sites: Vec<crate::instruction::site::Site>,
    /// Each live check with what its entry is computed from, in id order.
    pub checks: Vec<Recorded>,
    /// Why each check-less line of an extracted section yields no check.
    pub reasons: Vec<crate::instruction::site::Reason>,
    /// Each extracted section's hash with the heading it had then.
    pub extractions: Vec<(String, Option<String>)>,
}

/// One live check and the ledger rows its entry is computed from.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub check: crate::store::Check,
    /// The latest reading on this device, with its drift state.
    pub latest: Option<(crate::reply::PreviousResult, crate::reply::State)>,
    pub corroboration: Option<crate::instruction::corroborate::Corroboration>,
    /// For a judged check: when it was last answered, on any device.
    pub answered_at: Option<String>,
    /// For a judged check: what its declared reads looked like when it was
    /// last answered, when the answer was stamped.
    pub answered_fp: Option<String>,
    /// For a trusted stale check that reads a path: when this device last
    /// read it holding.
    pub held_after: Option<String>,
}

impl Recorded {
    /// Read one check's rows. Only the rows its entry can use are read: the
    /// last answer of a judged check, the last holding reading of a trusted
    /// stale one.
    pub fn read(
        store: &crate::store::Store,
        check: &crate::store::Check,
        device: &str,
    ) -> anyhow::Result<Self> {
        // The lane on this device that answered most recently. A check can
        // hold more than one lane here (one per checkout it was asked from);
        // the current answer is whichever of them spoke last, never whichever
        // was minted first.
        let latest = store.latest_on_device(check.id, device)?;
        let judged = !check.kind.is_readable();
        let (answered_at, answered_fp) = if judged {
            match store.latest_answer(check.id)? {
                Some((at, fp)) => (Some(at), fp),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let verdict = crate::reply::verdict(
            check.kind,
            &check.spec,
            latest.as_ref().map(|(r, _)| r),
            latest.as_ref().map(|(_, s)| *s),
        );
        let held_after = if !judged
            && Trust::parse(&check.trust) == Trust::Trusted
            && verdict == Verdict::Stale
            && check.kind.reads_a_path()
        {
            store.last_held_on_device(check, device)?
        } else {
            None
        };
        Ok(Self {
            check: check.clone(),
            latest,
            corroboration: crate::instruction::corroborate::stored(store.conn(), check.id),
            answered_at,
            answered_fp,
            held_after,
        })
    }
}

/// Read everything a [`Snapshot`] holds for `source_id` on `device`.
pub fn snapshot(
    store: &crate::store::Store,
    source_id: i64,
    device: &str,
) -> anyhow::Result<Snapshot> {
    let sites = crate::instruction::site::sites_for_source(store.conn(), source_id)?;
    let checks = store
        .live_checks_for(source_id)?
        .iter()
        .map(|c| Recorded::read(store, c, device))
        .collect::<anyhow::Result<_>>()?;
    Ok(Snapshot {
        source_id,
        sites,
        checks,
        reasons: crate::instruction::site::reasons_for_source(store.conn(), source_id)?,
        extractions: crate::instruction::site::extraction_headings(store.conn(), source_id)?,
    })
}

impl Snapshot {
    /// Every line each live check is stated on in `text`.
    pub fn current_lines(&self, text: &str) -> std::collections::HashMap<i64, Vec<usize>> {
        let sections = crate::instruction::section::split(text);
        crate::instruction::site::current_lines(&self.sites, &sections)
    }

    /// Every statement each live check is stated in, in `text`.
    pub fn current_statements(
        &self,
        text: &str,
    ) -> std::collections::HashMap<i64, Vec<crate::instruction::site::Placed>> {
        let sections = crate::instruction::section::split(text);
        crate::instruction::site::current_statements(&self.sites, &sections)
    }

    /// What the block says about `text`'s statements beyond its checks.
    pub fn coverage(&self, text: &str) -> Coverage {
        crate::instruction::site::coverage(
            &self.sites,
            &self.reasons,
            &self.extractions,
            &crate::instruction::section::split(text),
        )
    }

    /// One entry per statement each check is stated in `text`, cited at the
    /// statement's first line, from `template` entries (one per check).
    ///
    /// A check with sites none of which resolves is not dropped: it gets one
    /// entry saying its statement changed and which section to propose
    /// again, cited at that section's first line (0 when none can be
    /// named). A check with no site at all was never placed on a statement
    /// and has no entry.
    fn entries_in(&self, text: &str, templates: &[Entry]) -> Vec<Entry> {
        let sections = crate::instruction::section::split(text);
        let found = crate::instruction::site::current_statements(&self.sites, &sections);
        let changed =
            crate::instruction::site::changed(&self.sites, &sections, &self.extractions, &found);
        let mut out = Vec::new();
        for t in templates {
            if let Some(placed) = found.get(&t.check_id) {
                let mut seen = Vec::new();
                for p in placed {
                    if !seen.contains(&p.first_line()) {
                        seen.push(p.first_line());
                        out.push(Entry {
                            line: p.first_line(),
                            changed: None,
                            ..t.clone()
                        });
                    }
                }
            } else if let Some(c) = changed.get(&t.check_id) {
                out.push(Entry {
                    line: c.line,
                    changed: Some(c.heading.clone()),
                    ..t.clone()
                });
            }
        }
        out.sort_by(|a, b| (a.line, &a.claim, a.check_id).cmp(&(b.line, &b.claim, b.check_id)));
        out
    }

    /// The entries the block reports for `file`.
    ///
    /// Each check's statements are re-resolved from its sites
    /// ([`crate::instruction::site::current_statements`]). A check whose
    /// statement is no longer found is listed with the section to propose
    /// again, never dropped; it retires at the next complete extraction that
    /// does not state it.
    pub fn entries(&self, file: &FileView) -> Vec<Entry> {
        let templates: Vec<Entry> = self
            .checks
            .iter()
            .map(|r| entry_of(r, 0, Some(file.root)))
            .collect();
        self.entries_in(file.text, &templates)
    }

    /// `file` with the block for `entries` in it, every line number in the
    /// block counted in the text returned.
    ///
    /// Entries are computed against the file as it was read. Writing the
    /// block can change the file's length above the lines it names — a block
    /// that sits mid-file and grows or shrinks moves everything beneath it —
    /// so each check's lines are resolved again against the text the block
    /// is placed in, until the text no longer changes. Rendering depends on
    /// lines only through their numbers, so this settles on the second pass.
    pub fn place(&self, file: &str, entries: &[Entry], checked: &str, head: &str) -> String {
        let mut placed = upsert(
            file,
            &render_block(entries, &self.coverage(file), checked, head),
        );
        for _ in 0..3 {
            let mut templates: Vec<Entry> = Vec::new();
            for e in entries {
                if !templates.iter().any(|t| t.check_id == e.check_id) {
                    templates.push(e.clone());
                }
            }
            let relined = self.entries_in(&placed, &templates);
            let next = upsert(
                file,
                &render_block(&relined, &self.coverage(&placed), checked, head),
            );
            if next == placed {
                break;
            }
            placed = next;
        }
        placed
    }
}

/// [`Snapshot::entries`] read straight from the ledger.
pub fn entries_for(
    store: &crate::store::Store,
    source_id: i64,
    device: &str,
    file: &FileView,
) -> anyhow::Result<Vec<Entry>> {
    Ok(snapshot(store, source_id, device)?.entries(file))
}

/// Every line each live check is stated on in `text`, the file `source_id` stands for.
pub fn current_lines(
    store: &crate::store::Store,
    source_id: i64,
    text: &str,
) -> anyhow::Result<std::collections::HashMap<i64, Vec<usize>>> {
    let sites = crate::instruction::site::sites_for_source(store.conn(), source_id)?;
    let sections = crate::instruction::section::split(text);
    Ok(crate::instruction::site::current_lines(&sites, &sections))
}

/// One check's entry — the unit [`Snapshot::entries`] repeats and `explain`
/// looks up on its own, so a single check's report and its place in the
/// whole file's block are never computed two different ways.
///
/// Trust is the stored `trust` column ([`Trust::parse`]): `trusted` once a
/// reading crag took held ([`crate::store::record::raise_trust_if_held`]).
/// `root`, when given, is the repository a stale check's cause is attributed
/// in; without it a stale check is reported without a cause.
pub fn entry_for(
    store: &crate::store::Store,
    check: &crate::store::Check,
    device: &str,
    line: usize,
    root: Option<&std::path::Path>,
) -> anyhow::Result<Entry> {
    Ok(entry_of(&Recorded::read(store, check, device)?, line, root))
}

/// [`entry_for`] from rows already read.
fn entry_of(r: &Recorded, line: usize, root: Option<&std::path::Path>) -> Entry {
    let check = &r.check;
    let (latest, drift) = match &r.latest {
        Some((result, state)) => (Some(result), Some(*state)),
        // Never asked anywhere on this device: an absence of asking, not of
        // truth.
        None => (None, None),
    };
    let verdict = crate::reply::verdict(check.kind, &check.spec, latest, drift);
    let found = latest.and_then(|r| r.reply.clone());
    let holds = latest
        .and_then(|r| r.holds)
        .filter(|_| !check.kind.is_readable());
    let trust = Trust::parse(&check.trust);
    let judged = !check.kind.is_readable();
    let corroboration = &r.corroboration;

    let note = if judged {
        r.answered_at
            .as_deref()
            .map(|at| crate::verdict::agent_answer(verdict, Some(at)))
    } else if trust == Trust::Unproven {
        // an unproven line says what Corroborate found when the rule was
        // written, when it found the rule did not hold then.
        match corroboration {
            Some(crate::instruction::corroborate::Corroboration::DidNotHoldThen {
                found: then,
                ..
            }) => Some(format!("did not hold when the line was written: {then}")),
            _ => None,
        }
    } else if verdict == Verdict::Stale {
        let what = latest.map_or("changed", |r| crate::verdict::stale_detail(r.outcome));
        let cause = match root {
            Some(root) if check.kind.reads_a_path() => crate::instruction::cause::attribute(
                root,
                check.kind,
                &check.spec,
                corroboration.as_ref().and_then(|c| c.commit()),
                r.held_after.as_deref(),
            ),
            _ => crate::instruction::cause::Cause::Unknown,
        };
        Some(cause.label(what))
    } else {
        None
    };

    let due = r
        .answered_at
        .as_deref()
        .filter(|_| judged && verdict == Verdict::Holds)
        .and_then(|at| {
            crate::read::reads_fp::due(
                check,
                at,
                r.answered_fp.as_deref(),
                root,
                crate::read::reads_fp::now_unix(),
            )
        });
    Entry {
        check_id: check.id,
        line,
        claim: check.asks.clone(),
        verdict,
        trust,
        judged,
        anchored: check.anchored(),
        found,
        note,
        holds,
        gap: (check.covers.as_deref() == Some("partial"))
            .then(|| check.gap.clone())
            .flatten(),
        changed: None,
        due,
    }
}

/// Write `contents` to `path` whole or not at all: into a temporary file in
/// the same directory, then renamed over `path`, so a reader never sees half
/// a file and a failed write leaves the old one in place. Where the rename
/// cannot replace the target — on Windows, a file another process holds open
/// without delete sharing — the contents are written to `path` directly.
/// The temporary file never outlives the call.
pub fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(
        ".{name}.crag-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = std::fs::write(&temp, contents) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    if std::fs::rename(&temp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&temp);
    std::fs::write(path, contents)
}

/// Put `block` into `file` between the markers, appending the markers once if
/// they are not there.
///
/// Everything outside the markers is returned byte for byte, including the
/// file's original line endings, because this edits a file a person wrote and
/// the only defensible diff is the one inside crag's own fence. An
/// unterminated start marker is left completely alone and the block is
/// appended instead — rewriting from a marker to EOF on the guess that the
/// end marker "should" be there would eat whatever a person put after it.
pub fn upsert(file: &str, block: &str) -> String {
    let newline = if file.contains("\r\n") { "\r\n" } else { "\n" };
    let fenced = {
        let body = block.trim_end_matches(['\n', '\r']).replace('\n', newline);
        format!("{START}{newline}{body}{newline}{END}")
    };

    if let (Some(s), Some(e)) = (file.find(START), file.find(END)) {
        if s < e {
            let after = e + END.len();
            return format!("{}{fenced}{}", &file[..s], &file[after..]);
        }
    }

    if file.is_empty() {
        return fenced;
    }
    let sep = if file.ends_with('\n') { "" } else { newline };
    format!("{file}{sep}{newline}{fenced}{newline}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(line: usize, verdict: Verdict, trust: Trust) -> Entry {
        Entry {
            check_id: line as i64,
            line,
            claim: format!("claim about line {line}"),
            verdict,
            trust,
            judged: false,
            anchored: true,
            found: None,
            note: None,
            holds: None,
            gap: None,
            changed: None,
            due: None,
        }
    }

    #[test]
    fn a_due_judged_answer_is_its_own_group_and_not_counted_as_holding() {
        let mut due = judged(
            12,
            Verdict::Holds,
            Trust::Trusted,
            Some("holds, answered by the agent 2026-10-01"),
        );
        due.due = Some("src/errors/ changed since the agent answered on 2026-10-01".into());
        let out = render(
            &[due, entry(3, Verdict::Holds, Trust::Trusted)],
            "2026-10-18T00:00",
            "abc1234",
        );
        assert!(
            out.starts_with(
                "crag · 2 rules · 1 hold · 0 changed · 0 violated · 1 to answer · 0 unknown"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "\nANSWER: only the agent can answer these, with report.\n  \
                 line 12   judged claim on line 12: src/errors/ changed since the agent answered on 2026-10-01\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_file_where_everything_holds_gets_one_line() {
        let entries = vec![
            entry(1, Verdict::Holds, Trust::Trusted),
            entry(2, Verdict::Holds, Trust::Trusted),
        ];
        let out = render(&entries, "20:52", "abc1234");
        assert_eq!(out.lines().count(), 1);
        assert!(out.contains("2 rules · 2 hold"));
    }

    #[test]
    fn uncheckable_lines_are_counted_on_the_status_line_and_listed_in_their_group() {
        use crate::instruction::site::Uncheckable;
        let coverage = Coverage {
            uncheckable: vec![
                Uncheckable {
                    line: 4,
                    text: "- keep functions small".into(),
                    why: "a matter of taste".into(),
                },
                Uncheckable {
                    line: 12,
                    text: "prefer clarity".into(),
                    why: "no reader sees intent".into(),
                },
            ],
            ..Coverage::default()
        };
        let entries = vec![entry(1, Verdict::Holds, Trust::Trusted)];
        assert_eq!(
            render_block(&entries, &coverage, "20:52", "abc1234"),
            "crag · 1 rule · 1 hold · 0 changed · 0 violated \
             · 0 to answer · 0 unknown · 2 uncheckable · checked 20:52 · HEAD abc1234\n\
             \n\
             UNCHECKABLE: stated, but nothing crag can read answers it.\n  \
             line 4    - keep functions small: a matter of taste\n  \
             line 12   prefer clarity: no reader sees intent\n"
        );
        assert!(
            !render(&entries, "20:52", "abc1234").contains("uncheckable"),
            "no count when there are none"
        );
    }

    #[test]
    fn edited_sections_are_named_right_under_the_status_line() {
        let mut coverage = Coverage {
            edited: vec!["## Build".into(), "## Layout".into()],
            ..Coverage::default()
        };
        let entries = vec![entry(1, Verdict::Holds, Trust::Trusted)];
        assert_eq!(
            render_block(&entries, &coverage, "20:52", "abc1234"),
            "crag · 1 rule · 1 hold · 0 changed · 0 violated \
             · 0 to answer · 0 unknown · checked 20:52 · HEAD abc1234\n\
             2 sections edited since their checks were written: propose \"## Build\", \
             \"## Layout\"\n"
        );
        coverage.never_proposed = 3;
        let out = render_block(&entries, &coverage, "20:52", "abc1234");
        assert_eq!(
            out.lines().nth(1),
            Some(
                "2 sections edited since their checks were written: propose \"## Build\", \
                 \"## Layout\" and 3 never proposed"
            )
        );
        coverage.edited.clear();
        assert_eq!(
            render_block(&entries, &coverage, "20:52", "abc1234")
                .lines()
                .count(),
            1,
            "sections never proposed alone are not edited"
        );
    }

    #[test]
    fn trust_is_read_before_the_verdict() {
        // An unproven check appears in the unproven group even though its
        // verdict alone would file it as stale.
        let entries = vec![entry(9, Verdict::Stale, Trust::Unproven)];
        let out = render(&entries, "20:52", "abc1234");
        assert!(out.contains("UNKNOWN"));
        assert!(!out.contains("CHANGED"), "trust outranks the verdict");
    }

    fn judged(line: usize, verdict: Verdict, trust: Trust, note: Option<&str>) -> Entry {
        Entry {
            judged: true,
            note: note.map(str::to_string),
            claim: format!("judged claim on line {line}"),
            ..entry(line, verdict, trust)
        }
    }

    #[test]
    fn a_judged_check_gets_the_groups_every_check_gets() {
        let out = render(
            &[
                judged(
                    41,
                    Verdict::Violated,
                    Trust::Trusted,
                    Some("does not hold, answered by the agent 2026-10-01"),
                ),
                judged(
                    43,
                    Verdict::Holds,
                    Trust::Trusted,
                    Some("holds, answered by the agent 2026-10-01"),
                ),
                judged(37, Verdict::Unanswered, Trust::Trusted, None),
                entry(50, Verdict::Holds, Trust::Trusted),
            ],
            "20:52",
            "abc1234",
        );
        assert_eq!(
            out,
            "crag · 4 rules · 2 hold (1 answered by the agent) · 0 changed · 1 violated \
             · 1 to answer · 0 unknown · checked 20:52 · HEAD abc1234\n\
             \n\
             VIOLATED: the repository or this session does not meet these lines.\n  \
             line 41   judged claim on line 41: does not hold, answered by the agent 2026-10-01\n\
             \n\
             ANSWER: only the agent can answer these, with report.\n  \
             line 37   judged claim on line 37: never answered\n"
        );
        assert!(!out.contains("JUDGED"), "{out}");
    }

    #[test]
    fn a_judged_check_is_never_unproven_whatever_its_trust_column_says() {
        // A judged check is born trusted, but a ledger an older engine wrote
        // holds judged rows stored unproven. The word reads judged before
        // trust, so those are filed by their answer, or as unanswered.
        assert_eq!(
            judged(46, Verdict::Unanswered, Trust::Unproven, None).fact(),
            Fact::Answer
        );
        assert_eq!(
            judged(46, Verdict::Violated, Trust::Unproven, None).fact(),
            Fact::Violated
        );
        let out = render(
            &[
                judged(46, Verdict::Unanswered, Trust::Unproven, None),
                entry(47, Verdict::Stale, Trust::Unproven),
            ],
            "20:52",
            "abc1234",
        );
        assert!(out.contains(" · 1 to answer · 1 unknown"), "{out}");
        let unproven = &out[out.find("UNKNOWN:").unwrap()..];
        assert!(!unproven.contains("line 46"), "{out}");
    }

    #[test]
    fn a_judged_answer_that_changed_without_saying_is_asked_again_with_its_date() {
        let out = render(
            &[judged(
                12,
                Verdict::Stale,
                Trust::Trusted,
                Some("its answer changed, answered by the agent 2026-10-01"),
            )],
            "20:52",
            "abc1234",
        );
        assert!(
            out.contains(
                "ANSWER: only the agent can answer these, with report.
  line 12   judged claim on line 12: its answer changed, answered by the agent 2026-10-01
"
            ),
            "{out}"
        );
    }

    #[test]
    fn the_groups_are_never_merged() {
        let mut violated = entry(70, Verdict::Violated, Trust::Trusted);
        violated.found = Some("it exists".into());
        let entries = vec![entry(33, Verdict::Stale, Trust::Trusted), violated];
        let out = render(&entries, "20:52", "abc1234");
        assert!(out.contains("CHANGED"));
        assert!(out.contains("VIOLATED"));
        // A violated prohibition must never be described with the stale
        // group's instruction, which would tell an agent to ignore the rule
        // it is currently breaking.
        let stale_at = out.find("CHANGED").unwrap();
        let violated_at = out.find("VIOLATED").unwrap();
        assert!(stale_at < violated_at);
    }

    #[test]
    fn stale_entries_group_by_cause_with_a_compact_line_list() {
        let cause = "gone, likely 3778ae6 \"retire the Python anchor and JS CLI planes\"";
        let lines = [
            33, 34, 41, 48, 50, 51, 52, 53, 54, 55, 56, 57, 61, 65, 68, 70, 71, 72,
        ];
        let entries: Vec<Entry> = lines
            .iter()
            .map(|&l| {
                let mut e = entry(l, Verdict::Stale, Trust::Trusted);
                e.note = Some(cause.to_string());
                e
            })
            .collect();
        let out = render(&entries, "20:52", "abc1234");
        assert!(out.contains(&format!("{} {cause}", lines.len())));
        assert!(out.contains("lines 33,34,41,48,50-57,61,65,68,70-72"));
    }

    #[test]
    fn two_causes_produce_two_stale_groups() {
        let mut a = entry(10, Verdict::Stale, Trust::Trusted);
        a.note = Some("cause A".into());
        let mut b = entry(20, Verdict::Stale, Trust::Trusted);
        b.note = Some("cause B".into());
        let out = render(&[a, b], "20:52", "abc1234");
        assert!(out.contains("1 cause A"));
        assert!(out.contains("1 cause B"));
        assert!(out.contains("lines 10"));
        assert!(out.contains("lines 20"));
    }

    #[test]
    fn compact_ranges_only_collapses_runs_of_three_or_more() {
        assert_eq!(compact_ranges(&[1, 2]), "1,2");
        assert_eq!(compact_ranges(&[1, 2, 3]), "1-3");
        assert_eq!(compact_ranges(&[1, 2, 3, 4, 5]), "1-5");
        assert_eq!(compact_ranges(&[1, 3, 5]), "1,3,5");
        assert_eq!(compact_ranges(&[]), "");
    }

    #[test]
    fn not_here_is_counted_but_never_reported_as_a_fault() {
        let entries = vec![entry(5, Verdict::NotHere, Trust::Trusted)];
        let out = render(&entries, "20:52", "abc1234");
        assert!(out.contains("this machine cannot read"));
        assert!(!out.contains("CHANGED"));
        assert!(!out.contains("VIOLATED"));
    }

    #[test]
    fn the_block_is_appended_when_no_markers_exist() {
        let out = upsert("# Title\nbody\n", "crag · 0 rules");
        assert!(out.starts_with("# Title\nbody\n"));
        assert!(out.contains(START));
        assert!(out.contains(END));
        assert!(out.contains("crag · 0 rules"));
    }

    #[test]
    fn writing_twice_does_not_stack_two_blocks() {
        let once = upsert("# Title\n", "first");
        let twice = upsert(&once, "second");
        assert_eq!(twice.matches(START).count(), 1);
        assert_eq!(twice.matches(END).count(), 1);
        assert!(twice.contains("second"));
        assert!(!twice.contains("first"));
    }

    #[test]
    fn nothing_outside_the_markers_is_touched() {
        let before =
            "# Title\nkeep me\n<!-- crag:status -->\nold\n<!-- crag:end -->\nkeep me too\n";
        let after = upsert(before, "new");
        assert!(after.contains("keep me\n"));
        assert!(after.contains("keep me too\n"));
        assert!(after.contains("new"));
        assert!(!after.contains("old"));
    }

    #[test]
    fn an_unterminated_marker_is_left_alone_rather_than_eating_the_file() {
        // Rewriting from a lone start marker to EOF would delete whatever a
        // person wrote after it.
        let before = "# Title\n<!-- crag:status -->\nhalf a block\nimportant human text\n";
        let after = upsert(before, "new");
        assert!(after.contains("important human text"));
        assert!(after.contains("half a block"));
    }

    #[test]
    fn a_crlf_file_stays_crlf() {
        let before = "# Title\r\nbody\r\n";
        let after = upsert(before, "line one\nline two");
        assert!(
            !after.contains("\n\n"),
            "no bare LF sneaks into a CRLF file"
        );
        assert!(after.contains("\r\n"));
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-atomic-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut n: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn an_atomic_write_over_an_existing_file_equals_a_direct_write_and_leaves_no_temp_file() {
        let dir = scratch("over");
        let target = dir.join("AGENTS.md");
        let direct = dir.join("direct.md");
        std::fs::write(
            &target,
            "# old
longer than what replaces it
",
        )
        .unwrap();
        let next = "# One

<!-- crag:status -->
block
<!-- crag:end -->
";

        write_atomic(&target, next).unwrap();
        std::fs::write(&direct, next).unwrap();

        assert_eq!(
            std::fs::read(&target).unwrap(),
            std::fs::read(&direct).unwrap()
        );
        assert_eq!(names(&dir), vec!["AGENTS.md", "direct.md"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_atomic_write_creates_a_missing_file_and_fails_cleanly_into_a_missing_directory() {
        let dir = scratch("create");
        let target = dir.join("new.md");
        write_atomic(
            &target, "x
",
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "x
"
        );
        assert!(write_atomic(&dir.join("absent").join("f.md"), "y").is_err());
        assert_eq!(names(&dir), vec!["new.md"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_file_gets_just_the_block() {
        let out = upsert("", "only this");
        assert!(out.starts_with(START));
        assert!(out.ends_with(END));
    }

    const FILE: &str = "# One\nthe daemon binds loopback only\n";

    /// A ledger holding one instruction-file note with one answered check,
    /// stated on line 2, reading a file that really exists.
    fn answered_ledger(tag: &str) -> (std::path::PathBuf, i64) {
        answered_ledger_with(tag, "loopback")
    }

    /// [`answered_ledger`], its check reading `pattern` in the file.
    fn answered_ledger_with(tag: &str, pattern: &str) -> (std::path::PathBuf, i64) {
        use rusqlite::Connection;
        let dir = std::env::temp_dir().join(format!("crag-status-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let subject = dir.join("AGENTS.md");
        std::fs::write(&subject, FILE).unwrap();

        let conn = Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note = crate::source::find_or_create_repo(&conn, "widget", "AGENTS.md").unwrap();
        let draft = crate::recall::CheckDraft {
            claim: format!("AGENTS.md still says {pattern}"),
            kind: crate::Kind::FileContains,
            spec: crate::spec::Spec(serde_json::json!({
                "path": subject.to_string_lossy().replace('\\', "/"),
                "pattern": pattern,
            })),
            label: None,
            reads: Vec::new(),
        };
        let check = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let section = &crate::instruction::section::split(FILE)[0];
        crate::instruction::site::restate(&conn, note, section, &[(check, 0)]).unwrap();

        let store = crate::store::Store::open_readonly(&db).unwrap();
        let resolver = crate::CachedRoots::new(&store, crate::store::DeviceRoots::load(None));
        let live = store.live_checks_for(note).unwrap();
        crate::ask_and_record(
            &conn,
            &resolver,
            "dev",
            &live[0],
            &crate::Session::default(),
        )
        .unwrap();
        (db, note)
    }

    fn view(db: &std::path::Path) -> FileView<'_> {
        FileView {
            root: db.parent().unwrap(),
            text: FILE,
        }
    }

    #[test]
    fn entries_read_each_checks_latest_reading_and_its_current_line() {
        let (db, note) = answered_ledger("entries");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let entries = entries_for(&store, note, "dev", &view(&db)).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].line, 2, "the line the claim is stated on");
        assert_eq!(entries[0].claim, "AGENTS.md still says loopback");
        assert_eq!(entries[0].verdict, Verdict::Holds);
    }

    #[test]
    fn a_check_whose_reading_held_is_trusted_and_silent() {
        let (db, note) = answered_ledger("held");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let entries = entries_for(&store, note, "dev", &view(&db)).unwrap();
        assert_eq!(entries[0].trust, Trust::Trusted);
        assert_eq!(entries[0].fact(), Fact::Holds);
        assert!(render(&entries, "20:52", "abc1234").starts_with("crag · 1 rule · 1 hold · "));
    }

    #[test]
    fn placing_the_block_keeps_an_edit_made_after_the_entries_were_computed() {
        let (db, note) = answered_ledger("place-edit");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let mut entries = entries_for(&store, note, "dev", &view(&db)).unwrap();
        // A held, trusted check is silent; one shown as violated names its
        // line, which is what this test reads.
        entries[0].verdict = Verdict::Violated;
        // A person edits the file while the entries were being computed.
        let edited = "# Intro
a person's new line

# One
the daemon binds loopback only
";
        let placed = snapshot(&store, note, "dev")
            .unwrap()
            .place(edited, &entries, "t", "h");
        assert!(placed.starts_with(edited), "{placed}");
        assert!(
            placed.contains("line 5    AGENTS.md still says loopback"),
            "{placed}"
        );
    }

    #[test]
    fn a_line_moved_by_an_edit_above_it_is_reported_where_it_now_is() {
        let (db, note) = answered_ledger("moved");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let edited = "# Intro\nnew\n\n# One\nthe daemon binds loopback only\n";
        let v = FileView {
            root: db.parent().unwrap(),
            text: edited,
        };
        let entries = entries_for(&store, note, "dev", &v).unwrap();
        assert_eq!(entries[0].line, 5);
    }

    #[test]
    fn a_check_whose_statement_left_the_file_is_listed_as_changed_never_dropped() {
        let (db, note) = answered_ledger("removed");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let text = "# One\nsomething else\n";
        let v = FileView {
            root: db.parent().unwrap(),
            text,
        };
        let entries = entries_for(&store, note, "dev", &v).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].changed.as_deref(), Some("# One"));
        assert_eq!(entries[0].line, 1, "cited at the section to propose");
        let block = snapshot(&store, note, "dev")
            .unwrap()
            .place(text, &entries, "t", "h");
        assert!(
            block.contains(
                "  line 1    AGENTS.md still says loopback \u{b7} statement changed, \
                 propose # One again\n"
            ),
            "{block}"
        );
        assert!(
            block.contains("crag \u{b7} 1 rule \u{b7} 0 hold"),
            "a holding check whose statement changed is not counted as holding: {block}"
        );
    }

    #[test]
    fn a_partial_check_names_its_gap_on_its_line_and_is_counted() {
        let mut e = entry(3, Verdict::Violated, Trust::Trusted);
        e.gap = Some("that the app loads settings.toml".into());
        let held = entry(4, Verdict::Holds, Trust::Trusted);
        let out = render(&[e, held], "20:52", "abc1234");
        assert!(
            out.starts_with(
                "crag \u{b7} 2 rules \u{b7} 1 hold \u{b7} 0 changed \u{b7} 1 violated \u{b7} \
                 0 to answer \u{b7} 0 unknown \u{b7} 1 partly covered \u{b7} checked"
            ),
            "{out}"
        );
        assert!(
            out.contains(
                "  line 3    claim about line 3 \u{b7} partly covered: that the app loads \
                 settings.toml"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_target_deleted_after_the_last_reading_reads_stale_not_unproven() {
        use rusqlite::Connection;
        let (db, note) = answered_ledger("gone");
        let subject = db.parent().unwrap().join("AGENTS.md");
        std::fs::remove_file(&subject).unwrap();
        let conn = Connection::open(&db).unwrap();
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let resolver = crate::CachedRoots::new(&store, crate::store::DeviceRoots::load(None));
        let live = store.live_checks_for(note).unwrap();
        crate::ask_and_record(
            &conn,
            &resolver,
            "dev",
            &live[0],
            &crate::Session::default(),
        )
        .unwrap();

        let entries = entries_for(&store, note, "dev", &view(&db)).unwrap();
        assert_eq!(entries[0].verdict, Verdict::Stale);
    }

    #[test]
    fn a_check_that_never_held_is_unproven_and_never_stale() {
        let (db, note) = answered_ledger_with("trust", "loopback only 0.0.0.0");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let entries = entries_for(&store, note, "dev", &view(&db)).unwrap();
        assert_eq!(entries[0].verdict, Verdict::Stale);
        assert!(entries.iter().all(|e| e.trust == Trust::Unproven));

        let block = render(&entries, "20:52", "abc1234");
        assert!(block.contains("UNKNOWN"), "{block}");
        assert!(!block.contains("CHANGED"));
    }

    const JUDGED_FILE: &str = "# One\nerror messages are user-friendly\n";

    /// A ledger holding one instruction-file note with one judged check on
    /// line 2, answered once by the agent with `holds` as given.
    fn judged_ledger(tag: &str, holds: Option<bool>) -> (std::path::PathBuf, i64) {
        use rusqlite::Connection;
        let dir = std::env::temp_dir().join(format!("crag-status-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note = crate::source::find_or_create_repo(&conn, "widget", "AGENTS.md").unwrap();
        let draft = crate::recall::CheckDraft {
            claim: "error messages are user-friendly".into(),
            kind: crate::Kind::Judged,
            spec: crate::spec::Spec(serde_json::json!({})),
            label: None,
            reads: vec!["src/errors/".into()],
        };
        let check = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let section = &crate::instruction::section::split(JUDGED_FILE)[0];
        crate::instruction::site::restate(&conn, note, section, &[(check, 0)]).unwrap();
        let lane = crate::lane_for(&conn, check, "dev").unwrap();
        let answer =
            crate::CheckResult::found("checked".into(), "report".into(), None).with_holds(holds);
        crate::record_result(
            &conn,
            check,
            lane,
            &answer,
            crate::Grade::Reported,
            &crate::World::default(),
            &crate::Session::default(),
        )
        .unwrap();
        (db, note)
    }

    fn judged_block(tag: &str, holds: Option<bool>) -> (String, Vec<Entry>) {
        let (db, note) = judged_ledger(tag, holds);
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let v = FileView {
            root: db.parent().unwrap(),
            text: JUDGED_FILE,
        };
        let entries = entries_for(&store, note, "dev", &v).unwrap();
        (render(&entries, "20:52", "abc1234"), entries)
    }

    fn today() -> String {
        crate::store::record::utcnow_iso()[..10].to_string()
    }

    #[test]
    fn a_judged_answer_that_holds_is_counted_as_answered_by_the_agent() {
        let (block, entries) = judged_block("judged-holds", Some(true));
        assert_eq!(entries[0].holds, Some(true));
        assert_eq!(entries[0].fact(), Fact::Holds);
        assert_eq!(
            entries[0].note.as_deref(),
            Some(format!("holds, answered by the agent {}", today()).as_str())
        );
        assert!(
            block.starts_with("crag · 1 rule · 1 hold (1 answered by the agent) · 0 changed"),
            "{block}"
        );
        assert_eq!(
            block.lines().count(),
            1,
            "a holding answer is not listed: {block}"
        );
    }

    #[test]
    fn a_judged_answer_that_does_not_hold_is_violated_with_its_date() {
        let (block, entries) = judged_block("judged-not", Some(false));
        assert_eq!(entries[0].fact(), Fact::Violated);
        let line = format!(
            "\nVIOLATED: the repository or this session does not meet these lines.\n  \
             line 2    error messages are user-friendly: does not hold, answered by the agent {}\n",
            today()
        );
        assert!(block.contains(&line), "{block}");
        assert!(!block.contains("holds,"), "the word is said once: {block}");
    }

    #[test]
    fn a_judged_answer_without_holds_holds_until_it_changes() {
        let (block, entries) = judged_block("judged-none", None);
        assert_eq!(entries[0].holds, None);
        assert_eq!(entries[0].fact(), Fact::Holds);
        assert!(
            block.contains("1 hold (1 answered by the agent)"),
            "{block}"
        );
    }

    #[test]
    fn a_check_never_asked_on_this_device_is_unproven_not_gone() {
        // Absence of asking is not evidence of absence.
        let (db, note) = answered_ledger("other-device");
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let entries = entries_for(&store, note, "a-different-device", &view(&db)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].verdict, Verdict::Unproven);
    }

    /// Migration 17 on a COPY of a real ledger, then the block the new code
    /// would write for one instruction file, written to a temp file and never
    /// into the file itself. `CRAG_DRY_RUN_DB` names the copy (never the live
    /// ledger), `CRAG_DRY_RUN_ROOT` the project root the file sits in,
    /// `CRAG_DRY_RUN_PROJECT` its project (default `crag`),
    /// `CRAG_DRY_RUN_DEVICE` the device whose lanes are shown, and
    /// `CRAG_DRY_RUN_OUT` where the file with its new block is written.
    ///
    /// `CRAG_DRY_RUN_DB=<copy> CRAG_DRY_RUN_ROOT=<repo> CRAG_DRY_RUN_OUT=<tmp>
    /// cargo test -p crag-core dry_run_resites -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a copy of a real ledger in CRAG_DRY_RUN_DB"]
    fn dry_run_resites_a_ledger_copy_onto_statements_and_renders_the_block() {
        let (Ok(db), Ok(root), Ok(out)) = (
            std::env::var("CRAG_DRY_RUN_DB"),
            std::env::var("CRAG_DRY_RUN_ROOT"),
            std::env::var("CRAG_DRY_RUN_OUT"),
        ) else {
            eprintln!("CRAG_DRY_RUN_DB, CRAG_DRY_RUN_ROOT and CRAG_DRY_RUN_OUT are needed");
            return;
        };
        let project = std::env::var("CRAG_DRY_RUN_PROJECT").unwrap_or_else(|_| "crag".into());
        let device = std::env::var("CRAG_DRY_RUN_DEVICE").unwrap_or_else(|_| "dry-run".into());
        let count = |conn: &rusqlite::Connection, q: &str| -> i64 {
            conn.query_row(q, [], |r| r.get(0)).unwrap()
        };
        let conn = rusqlite::Connection::open(&db).unwrap();
        println!(
            "user_version before: {}",
            crate::store::schema::user_version(&conn).unwrap()
        );
        println!(
            "check_sites rows before: {}",
            count(&conn, "SELECT COUNT(*) FROM check_sites")
        );
        crate::store::schema::ensure(&conn).unwrap();
        println!(
            "user_version after: {}",
            crate::store::schema::user_version(&conn).unwrap()
        );
        println!(
            "check_sites rows after: {}, statement_index set: {}, NULL: {}",
            count(&conn, "SELECT COUNT(*) FROM check_sites"),
            count(
                &conn,
                "SELECT COUNT(*) FROM check_sites WHERE statement_index IS NOT NULL"
            ),
            count(
                &conn,
                "SELECT COUNT(*) FROM check_sites WHERE statement_index IS NULL"
            ),
        );
        println!(
            "statement_reasons rows: {}",
            count(&conn, "SELECT COUNT(*) FROM statement_reasons")
        );
        let source = crate::source::find_repo(&conn, &project, "AGENTS.md")
            .expect("the project's AGENTS.md has a source");
        drop(conn);

        let root = std::path::PathBuf::from(root);
        let text = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
        let sections = crate::instruction::section::split(&text);
        println!(
            "AGENTS.md: {} section(s), {} statement(s)",
            sections.len(),
            sections.iter().map(|s| s.statements.len()).sum::<usize>()
        );
        let store = crate::store::Store::open_readonly(&db).unwrap();
        let snap = snapshot(&store, source, &device).unwrap();
        let entries = snap.entries(&FileView {
            root: &root,
            text: &text,
        });
        let placed = snap.place(&text, &entries, "dry-run", "dry-run");
        std::fs::write(&out, &placed).unwrap();
        let block = &placed[placed.find("<!-- crag:status -->").unwrap()..];
        println!("{block}");
    }
}
