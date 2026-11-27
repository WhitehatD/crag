//! The crag app, phase 0: a translucent window over the real ledger,
//! read-only, iterated in place until the look is right, then built into
//! `crag ui`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crag_core::fact::{Fact, Summary};
use crag_core::store::Store;
use gpui_kit::{rgba, Hsla};

mod view;

pub(crate) const FONTS: &[&[u8]] = &[
    include_bytes!("../fonts/Inter-Regular.ttf"),
    include_bytes!("../fonts/Inter-Medium.ttf"),
    include_bytes!("../fonts/Inter-SemiBold.ttf"),
    include_bytes!("../fonts/InterDisplay-SemiBold.ttf"),
    include_bytes!("../fonts/JetBrainsMono-Regular.ttf"),
];

/// crag's type: Inter for everything a person reads, a mono only for ids
/// and paths.
const BODY: &str = "Inter";
const MONO: &str = "JetBrains Mono";

// ---------------------------------------------------------------- palette

#[derive(Clone, Copy)]
struct Palette {
    tint: Hsla,
    pane: Hsla,
    reader: Hsla,
    select: Hsla,
    field: Hsla,
    hairline: Hsla,
    hover: Hsla,
    text: Hsla,
    muted: Hsla,
    faint: Hsla,
    accent: Hsla,
    /// amber, violet, red, cyan, green, blue, pink
    hues: [Hsla; 7],
    facts: [Hsla; 5],
}

fn c(hex: u32) -> Hsla {
    rgba(hex).into()
}

impl Palette {
    fn dark() -> Self {
        Self {
            tint: c(0x08080a8c),
            pane: c(0x0e0e10e6),
            reader: c(0x111114f2),
            select: c(0xffffff12),
            field: c(0xffffff0a),
            hairline: c(0xffffff14),
            hover: c(0xffffff0a),
            text: c(0xededefff),
            muted: c(0x9a9aa3ff),
            faint: c(0x67676fff),
            accent: c(0x22d3eeff),
            hues: [
                c(0xfbbf24ff),
                c(0xa78bfaff),
                c(0xf87171ff),
                c(0x22d3eeff),
                c(0x4ade80ff),
                c(0x60a5faff),
                c(0xf472b6ff),
            ],
            facts: [
                c(0xf87171ff),
                c(0xfbbf24ff),
                c(0x22d3eeff),
                c(0x4ade80ff),
                c(0x71717aff),
            ],
        }
    }

    fn light() -> Self {
        Self {
            tint: c(0xf4f4f680),
            pane: c(0xfbfbfcee),
            reader: c(0xfffffff8),
            select: c(0x0000000d),
            field: c(0x00000008),
            hairline: c(0x00000014),
            hover: c(0x00000008),
            text: c(0x1b1b1fff),
            muted: c(0x5d5d66ff),
            faint: c(0x8e8e96ff),
            accent: c(0x0891b2ff),
            hues: [
                c(0xd97706ff),
                c(0x7c3aedff),
                c(0xdc2626ff),
                c(0x0891b2ff),
                c(0x16a34aff),
                c(0x2563ebff),
                c(0xdb2777ff),
            ],
            facts: [
                c(0xdc2626ff),
                c(0xd97706ff),
                c(0x0891b2ff),
                c(0x16a34aff),
                c(0x8e8e96ff),
            ],
        }
    }

    fn fact(&self, f: Fact) -> Hsla {
        self.facts[f as usize]
    }

    /// A project's colour, the same every time it is drawn.
    fn project(&self, name: &str) -> Hsla {
        let h = name
            .bytes()
            .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
        self.hues[h as usize % self.hues.len()]
    }
}

/// How a memory's type is drawn: a colour for its dot, and its name.
fn kind_look(kind: &str, p: &Palette) -> (Hsla, String) {
    let (hue, label) = match kind {
        "gotcha" => (Some(0), "Gotcha"),
        "architecture" => (Some(1), "Architecture"),
        "bug-fix" => (Some(2), "Bug fix"),
        "decision" => (Some(3), "Decision"),
        "pattern" => (Some(4), "Pattern"),
        "reference" => (Some(5), "Reference"),
        "feedback" => (Some(6), "Feedback"),
        "instruction file" => (None, "Instruction file"),
        _ => (None, ""),
    };
    let label = if label.is_empty() {
        capitalised(&kind.replace('-', " "))
    } else {
        label.to_string()
    };
    (hue.map(|i| p.hues[i]).unwrap_or(p.faint), label)
}

fn capitalised(s: &str) -> String {
    let mut ch = s.chars();
    match ch.next() {
        Some(f) => f.to_uppercase().chain(ch).collect(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- time

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (year, month, day) of a unix day number.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

/// Seconds since the epoch of the ledger's `2026-10-25T21:37:46…` stamps.
fn unix_of(ts: &str) -> i64 {
    let n = |r: std::ops::Range<usize>| ts.get(r).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let (y, m, d) = (n(0..4), n(5..7), n(8..10));
    if y == 0 {
        return 0;
    }
    days_from_civil(y, m, d) * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "now", "12m", "5h", "3d", then "Oct 18", or "Oct 18, 2025" in another year.
fn ago(now: i64, t: i64) -> String {
    if t == 0 {
        return String::new();
    }
    let s = (now - t).max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        86400..604800 => format!("{}d", s / 86400),
        _ => {
            let (y, m, d) = civil(t.div_euclid(86400));
            let month = MONTHS[(m - 1) as usize];
            if y == civil(now.div_euclid(86400)).0 {
                format!("{month} {d}")
            } else {
                format!("{month} {d}, {y}")
            }
        }
    }
}

/// "25 Oct 2026 · 21:37", the full moment a memory was saved (UTC).
fn when(t: i64) -> String {
    if t == 0 {
        return String::new();
    }
    let (y, m, d) = civil(t.div_euclid(86400));
    let secs = t.rem_euclid(86400);
    format!(
        "{d} {} {y} · {:02}:{:02} UTC",
        MONTHS[(m - 1) as usize],
        secs / 3600,
        secs % 3600 / 60
    )
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------- ledger

/// One source (a note, or an instruction file) as the feed shows it.
#[derive(Clone)]
struct Note {
    id: i64,
    file: bool,
    project: String,
    kind: String,
    path: Option<String>,
    title: String,
    body: String,
    at: i64,
    summary: Summary,
}

#[derive(Clone)]
struct ProjectRow {
    name: String,
    notes: usize,
    latest: i64,
}

/// Everything the lists show, read once and filtered in memory, so every
/// click answers at once.
#[derive(Clone, Default)]
struct Ledger {
    notes: Vec<Note>,
    by_id: HashMap<i64, usize>,
    projects: Vec<ProjectRow>,
    kinds: Vec<(String, usize)>,
    memories: usize,
    files: usize,
}

/// One note opened: its whole story and what crag reads to check it.
#[derive(Clone)]
struct Detail {
    id: i64,
    story: String,
    reads: Vec<Read>,
}

#[derive(Clone)]
struct Read {
    fact: Fact,
    statement: Option<String>,
    observed: String,
    read_at: Option<String>,
}

fn ledger_path() -> PathBuf {
    if let Some(env) = std::env::var_os("CRAG_DB") {
        return PathBuf::from(env);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let crag = home.join(".crag");
    let configured = std::fs::read_to_string(crag.join("config.toml"))
        .ok()
        .and_then(|raw| raw.parse::<toml::Value>().ok())
        .and_then(|v| {
            v.get("db")
                .and_then(|d| d.as_str())
                .map(|s| PathBuf::from(s.trim()))
        });
    configured.unwrap_or_else(|| crag.join("engine.db"))
}

/// The device's id as the daemon recorded it, read and never minted: the
/// app writes nothing.
fn device(db: &Path) -> String {
    db.parent()
        .and_then(|d| std::fs::read_to_string(d.join("device_id")).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn flat(text: &str) -> String {
    text.replace("**", "")
        .replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn shouting(word: &str) -> bool {
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    letters.len() >= 3 && letters.iter().all(|c| c.is_uppercase())
}

/// "SESSION HANDOFF 2026-10-25" reads as "Session handoff 2026-10-25": a
/// leading run of capitalised words is a label, not a shout.
fn calm(text: &str) -> String {
    let words: Vec<&str> = text.split(' ').collect();
    let run = words
        .iter()
        .take_while(|w| shouting(w) || w.chars().all(|c| !c.is_alphabetic()))
        .count();
    if words.iter().take(run).filter(|w| shouting(w)).count() < 2 {
        return text.to_string();
    }
    let mut out = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        if i < run {
            let lower = w.to_lowercase();
            out.push(if i == 0 { capitalised(&lower) } else { lower });
        } else {
            out.push(w.to_string());
        }
    }
    out.join(" ")
}

/// The story without the date or time it opens with: the list already says
/// when, so "14-10-2026 ~20:00: Alex emailed Anne" heads as "Alex emailed Anne".
fn without_stamp(text: &str) -> &str {
    let mut t = text;
    loop {
        let end = t.find(' ').unwrap_or(t.len());
        let token = &t[..end];
        let core = token.trim_end_matches([':', ',']);
        let stamp = !core.is_empty()
            && core.chars().any(|c| c.is_ascii_digit())
            && core
                .chars()
                .all(|c| c.is_ascii_digit() || "-./:~".contains(c));
        if !stamp {
            return t;
        }
        t = t[end..].trim_start();
        if token.len() != core.len() {
            return t;
        }
    }
}

/// A memory's story as a headline and the text under it: the label before
/// a colon, or the first sentence, when either is short enough to be one.
fn headline(story: &str) -> (String, String) {
    let flattened = flat(story);
    let text = without_stamp(&flattened).to_string();
    let cut = |at: usize, skip: usize| {
        (
            calm(text[..at].trim()),
            text[at + skip..].trim().to_string(),
        )
    };
    if let Some(colon) = text.find(": ").filter(|at| (8..=90).contains(at)) {
        return cut(colon, 1);
    }
    if let Some(stop) = text.find(". ").filter(|at| (12..=120).contains(at)) {
        return cut(stop + 1, 0);
    }
    if text.chars().count() <= 110 {
        return (calm(&text), String::new());
    }
    (String::new(), calm(&text))
}

fn load(db: &Path) -> anyhow::Result<Ledger> {
    let store = Store::open_readonly(db)?;
    let device = device(db);
    let facts = crag_core::store::acted::facts_now(&store, &device, None)?;

    let mut per_source: HashMap<i64, Vec<Fact>> = HashMap::new();
    for (source, _, fact, _) in facts.values() {
        per_source.entry(*source).or_default().push(*fact);
    }

    let mut stmt = store.conn().prepare(
        "SELECT id, origin, project, type, path, content, created_at FROM insights
          WHERE COALESCE(status, 'active') = 'active' AND superseded_by IS NULL
          ORDER BY id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;
    let mut notes = Vec::new();
    for row in rows {
        let (id, origin, project, kind, path, content, created) = row?;
        let file = origin.as_deref() == Some("repo");
        let (title, body) = if file {
            (path.clone().unwrap_or_default(), String::new())
        } else {
            headline(content.as_deref().unwrap_or(""))
        };
        notes.push(Note {
            id,
            file,
            project: project
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| "global".into()),
            kind: if file {
                "instruction file".into()
            } else {
                kind.unwrap_or_default()
            },
            title,
            body: body.chars().take(420).collect(),
            path,
            at: unix_of(created.as_deref().unwrap_or("")),
            summary: Summary::of(per_source.remove(&id).unwrap_or_default()),
        });
    }

    let mut projects: HashMap<&str, ProjectRow> = HashMap::new();
    let mut kinds: HashMap<&str, usize> = HashMap::new();
    for n in notes.iter().filter(|n| !n.file) {
        let e = projects.entry(&n.project).or_insert_with(|| ProjectRow {
            name: n.project.clone(),
            notes: 0,
            latest: 0,
        });
        e.notes += 1;
        e.latest = e.latest.max(n.at);
        *kinds.entry(&n.kind).or_default() += 1;
    }
    let mut projects: Vec<ProjectRow> = projects.into_values().collect();
    projects.sort_by(|a, b| b.notes.cmp(&a.notes).then(a.name.cmp(&b.name)));
    let mut kinds: Vec<(String, usize)> =
        kinds.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
    kinds.sort_by(|a, b| b.1.cmp(&a.1));

    let by_id = notes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    Ok(Ledger {
        memories: notes.iter().filter(|n| !n.file).count(),
        files: notes.iter().filter(|n| n.file).count(),
        notes,
        by_id,
        projects,
        kinds,
    })
}

fn detail(db: &Path, id: i64) -> anyhow::Result<Detail> {
    let store = Store::open_readonly(db)?;
    let device = device(db);
    let story = crag_core::source::head(store.conn(), id)?
        .map(|s| s.text)
        .unwrap_or_default();
    // The reader shows the headline above the story, so the story starts
    // where the headline ends rather than saying it twice.
    let (title, body) = headline(&story);
    let lead: String = body.chars().take(24).collect();
    let story = match story.find(lead.as_str()) {
        Some(at) if !title.is_empty() && !lead.is_empty() => story[at..].to_string(),
        _ => story,
    };
    let mut reads: Vec<Read> = store
        .delivery(id, &device)?
        .into_iter()
        .map(|d| Read {
            fact: d.fact(),
            statement: Some(flat(d.check.statement_text())).filter(|s| !s.is_empty()),
            observed: crag_core::store::observed_of(&d.check, d.latest.as_ref(), None),
            read_at: d
                .latest
                .as_ref()
                .map(|l| l.ran_at.chars().take(10).collect()),
        })
        .collect();
    // A statement several checks sit on is quoted once, above the first.
    let mut seen = std::collections::HashSet::new();
    for r in &mut reads {
        if r.statement
            .as_ref()
            .is_some_and(|s| !seen.insert(s.clone()))
        {
            r.statement = None;
        }
    }
    Ok(Detail { id, story, reads })
}

fn ask(db: &Path, query: &str) -> anyhow::Result<Vec<i64>> {
    let store = Store::open_readonly(db)?;
    let hits = crag_core::recall(store.conn(), query, &crag_core::Scope::project(None), 80)?;
    Ok(hits.into_iter().map(|h| h.id).collect())
}

fn main() {
    // Measurement only: the path a hook takes, which must never touch GPUI.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("crag-app {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    view::run();
}
