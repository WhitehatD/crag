//! Whether a check means what its statement means.
//!
//! Grounding ([`crate::ground`]) proves a check reads a name its statement
//! writes. That is necessary and not enough: a check can read the right name
//! and still answer a different question. Each rule here is a pure function
//! of the statement, the check and its reading, so the same ledger always
//! gives the same findings, and none is a guess:
//!
//! * [`Finding::SiteDrift`]: the statement a check is placed on is not a
//!   statement of its source as it stands. Its fact would be about words
//!   the source no longer says.
//! * [`Finding::Unnamed`]: the statement it is placed on does not name what
//!   it reads.
//! * [`Finding::CommentOnly`]: a `file_contains` check of a source file
//!   whose every matching line is a comment, on a statement that is not
//!   about a comment. It reads what the code says about itself, never what
//!   the code does: `// X was removed` holds `X` in the file.
//! * [`Finding::AbsentUnsaid`]: a prohibition (`expect: absent`) on a
//!   statement that negates nothing, and [`Finding::NegatedPresent`]: a
//!   presence check on a name the statement negates. Polarity read from the
//!   statement's words: a warning, never a refusal, because a sentence can
//!   negate one thing and name another.
//!
//! The first three are faults: a check with one is not counted as covering
//! its statement. The last two are said beside the check.

use crate::spec::{Kind, Spec};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    SiteDrift,
    Unnamed,
    /// The first comment line it matched.
    CommentOnly(String),
    AbsentUnsaid,
    NegatedPresent,
}

impl Finding {
    /// A fault means the check does not answer its statement; the others
    /// are said and left standing.
    pub fn is_fault(&self) -> bool {
        matches!(
            self,
            Finding::SiteDrift | Finding::Unnamed | Finding::CommentOnly(_)
        )
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Finding::SiteDrift => "site_drift",
            Finding::Unnamed => "unnamed",
            Finding::CommentOnly(_) => "comment_only",
            Finding::AbsentUnsaid => "absent_unsaid",
            Finding::NegatedPresent => "negated_present",
        }
    }

    /// What is wrong, in one sentence an agent can act on.
    pub fn says(&self) -> String {
        match self {
            Finding::SiteDrift => "its statement is no longer in the note as written".into(),
            Finding::Unnamed => "its statement does not name what it reads".into(),
            Finding::CommentOnly(line) => format!(
                "it matches only a comment ({}), which says what the code is meant to do, not what it does",
                crate::verdict::one_line(line)
            ),
            Finding::AbsentUnsaid => {
                "it forbids what its statement names, and the statement negates nothing".into()
            }
            Finding::NegatedPresent => {
                "it requires what its statement says is not there or no longer is".into()
            }
        }
    }
}

/// Words that negate what follows them closely.
const NEGATORS: &[&str] = &[
    "no",
    "not",
    "never",
    "without",
    "removed",
    "dropped",
    "deleted",
    "gone",
    "none",
    "nothing",
    "absent",
    "retired",
    "isn't",
    "aren't",
    "doesn't",
    "don't",
    "didn't",
    "wasn't",
    "won't",
    "cannot",
    "can't",
    "longer",
    "nor",
    "stopped",
    "forbidden",
    "banned",
    "avoid",
];

/// Words with which a statement says something was taken out, fixed or
/// replaced: a prohibition is what it means.
const REMOVALS: &[&str] = &[
    "fixed",
    "fix",
    "replaced",
    "replace",
    "instead",
    "drops",
    "drop",
    "deletes",
    "delete",
    "supersedes",
    "resolved",
    "unregistered",
    "renamed",
    "rename",
    "moved",
    "migrated",
    "cause",
    "causa",
    "defect",
    "bug",
    "overclaim",
    "claimed",
    "was",
    "had",
    "used",
];

/// How many words before a name a negator still governs it.
const NEGATION_REACH: usize = 3;

fn words(s: &str) -> impl DoubleEndedIterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
}

fn negates_anything(statement: &str) -> bool {
    words(&statement.to_lowercase()).any(|w| NEGATORS.contains(&w))
}

/// Whether `name` appears in `statement` right after a negator.
fn negated(statement: &str, name: &str) -> bool {
    let low = statement.to_lowercase();
    let name = name.to_lowercase();
    let name = name.trim_matches(['"', '\'', '`']);
    if name.is_empty() {
        return false;
    }
    low.match_indices(name).any(|(at, _)| {
        words(&low[..at])
            .rev()
            .take(NEGATION_REACH)
            .any(|w| NEGATORS.contains(&w))
    })
}

/// What opens a comment line in the language of `path`, by its extension or
/// name. Empty for a file whose comments crag cannot tell, a document
/// included: a markdown or text file is all prose, and prose is its content.
fn comment_openers(path: &str) -> &'static [&'static str] {
    let low = path.to_lowercase().replace('\\', "/");
    let name = low.rsplit('/').next().unwrap_or(&low);
    if name == "dockerfile" || name.starts_with("dockerfile.") || name == "makefile" {
        return &["#"];
    }
    match name.rsplit_once('.').map(|(_, e)| e).unwrap_or("") {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "java" | "kt" | "kts" | "go" | "c"
        | "h" | "cc" | "cpp" | "hpp" | "cs" | "swift" | "scala" | "gradle" | "css" | "scss"
        | "proto" | "sol" | "dart" => &["//", "/*", "* ", "*/"],
        "py" | "sh" | "bash" | "zsh" | "yml" | "yaml" | "toml" | "rb" | "conf" | "ini" | "ps1"
        | "r" | "tf" | "cfg" | "env" | "properties" | "nginx" => &["#"],
        "sql" | "lua" | "hs" => &["--"],
        "html" | "xml" | "svg" | "vue" => &["<!--"],
        "bat" | "cmd" => &["rem ", "::"],
        _ => &[],
    }
}

fn is_comment(line: &str, openers: &[&str]) -> bool {
    let t = line.trim_start().to_lowercase();
    // `*` alone opens a line of a block comment's body.
    openers
        .iter()
        .any(|o| t.starts_with(o) || (*o == "* " && t == "*"))
}

/// Words with which a statement says it is about a comment or a document's
/// own wording, so a check that reads a comment reads what it is about.
const ABOUT_WORDING: &[&str] = &[
    "comment",
    "comments",
    "docstring",
    "says",
    "say",
    "reads",
    "documents",
    "documented",
    "explains",
    "header",
    "notes",
    "wording",
    "javadoc",
    "doc",
    "todo",
    "fixme",
    "xxx",
];

/// The fidelity findings of one check on the statement it is placed on,
/// from its latest `reply` (`None` when it has not been read). The two
/// polarity rules and the comment rule; whether the statement is still the
/// source's and names the read are [`site`]'s.
pub fn of_check(kind: Kind, spec: &Spec, statement: &str, reply: Option<&str>) -> Vec<Finding> {
    let mut out = Vec::new();
    if matches!(kind, Kind::Judged | Kind::Session) {
        return out;
    }
    let absent = spec.expect() == crate::spec::Expect::Absent;
    if absent
        && !negates_anything(statement)
        && !words(&statement.to_lowercase()).any(|w| REMOVALS.contains(&w))
    {
        out.push(Finding::AbsentUnsaid);
    }
    // Only a check that reads what a file SAYS can contradict a negation:
    // a path, a commit or a URL a sentence negates something about is still
    // the thing it names.
    if !absent && matches!(kind, Kind::FileContains | Kind::ConfigKey) {
        let names = crate::anchor::candidates(kind, spec);
        if names.first().is_some_and(|n| negated(statement, n)) {
            out.push(Finding::NegatedPresent);
        }
    }
    // Either polarity: a presence check held up by a comment is as wrong as
    // a prohibition broken by one (`// X must never come back` holds `X`).
    if kind == Kind::FileContains {
        if let Some(line) = comment_only(spec, statement, reply) {
            out.push(Finding::CommentOnly(line));
        }
    }
    out
}

/// The first matched line, when every line `reply` matched in the file is a
/// comment and `statement` is not about one.
fn comment_only(spec: &Spec, statement: &str, reply: Option<&str>) -> Option<String> {
    let openers = comment_openers(crate::read::file::spec_path(spec)?);
    if openers.is_empty() || spec.glob().is_some() {
        return None;
    }
    let lines: Vec<&str> = reply?
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("(+"))
        .collect();
    if lines.is_empty() || !lines.iter().all(|l| is_comment(l, openers)) {
        return None;
    }
    let low = statement.to_lowercase();
    if words(&low).any(|w| ABOUT_WORDING.contains(&w)) {
        return None;
    }
    Some(lines[0].trim().to_string())
}

/// The site rules: `placed` is the text stored as the statement a check is
/// placed on, `current` the statement at that place in the source as it
/// stands (`None` when the place is gone).
pub fn site(kind: Kind, spec: &Spec, placed: &str, current: Option<&str>) -> Vec<Finding> {
    if matches!(kind, Kind::Judged | Kind::Session) {
        return Vec::new();
    }
    if current != Some(placed) {
        return vec![Finding::SiteDrift];
    }
    if !crate::ground::admits(kind, spec, placed) {
        return vec![Finding::Unnamed];
    }
    Vec::new()
}

/// Why a check born with a fault is not admitted, with the way in.
pub fn refusal(found: &Finding) -> String {
    format!(
        "does not mean what its statement means: {}. Check a line of code the statement          names, or type the statement",
        found.says()
    )
}

/// The fault a check born with `reading` has on `statement`, if any: what
/// [`of_check`] finds that is a fault.
pub fn birth_fault(
    kind: Kind,
    spec: &Spec,
    statement: &str,
    reply: Option<&str>,
) -> Option<Finding> {
    of_check(kind, spec, statement, reply)
        .into_iter()
        .find(Finding::is_fault)
}

/// One check whose findings are not empty, as [`audit`] lists it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Flagged {
    pub check_id: i64,
    pub source_id: i64,
    pub project: Option<String>,
    pub statement: String,
    pub findings: Vec<(String, String)>,
    pub fault: bool,
}

/// What [`audit`] found over the whole ledger.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Audit {
    /// Live checks crag reads that are placed on a statement.
    pub placed: usize,
    /// Of those, the ones with a fault: they do not answer their statement.
    pub faults: usize,
    /// Of those, the ones with only a warning.
    pub warnings: usize,
    pub flagged: Vec<Flagged>,
}

/// Every live check crag reads that is placed on a statement, against the
/// source it is placed in as that source stands on this device, and its
/// latest reading. Reads the ledger only; nothing is written. A source whose
/// text cannot be read here (an instruction file in a checkout this device
/// does not have) is skipped, never reported as drift.
pub fn audit(conn: &rusqlite::Connection) -> anyhow::Result<Audit> {
    use std::collections::HashMap;
    let roots = crate::store::DeviceRoots::load(crate::store::schema::roots_file(conn).as_deref());
    let mut stmt = conn.prepare(
        "SELECT c.id, c.insight_id, i.project, c.kind, c.spec_json, s.section_hash,
                s.statement_index, s.statement_text,
                (SELECT r.reply FROM check_lanes l JOIN check_results r ON r.check_lane_id = l.id
                  WHERE l.check_id = c.id ORDER BY r.id DESC LIMIT 1)
           FROM check_sites s JOIN checks c ON c.id = s.check_id
           JOIN insights i ON i.id = c.insight_id
          WHERE c.retired_at IS NULL AND i.status = 'active' AND i.superseded_by IS NULL
            AND c.kind NOT IN ('judged', 'session')
          ORDER BY c.id, s.rowid",
    )?;
    type Row = (
        i64,
        i64,
        Option<String>,
        String,
        String,
        String,
        Option<i64>,
        String,
        Option<String>,
    );
    let rows: Vec<Row> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut sections: HashMap<i64, Option<Vec<crate::instruction::section::Section>>> =
        HashMap::new();
    let mut out = Audit::default();
    let mut seen = std::collections::HashSet::new();
    for (id, source, project, kind, spec, hash, index, placed, reply) in rows {
        let (Some(kind), Ok(spec)) = (Kind::parse(&kind), Spec::parse(&spec)) else {
            continue;
        };
        let secs = sections.entry(source).or_insert_with(|| {
            crate::store::schema::current_text(conn, &roots, source)
                .map(|t| crate::instruction::section::split(&t))
        });
        let Some(secs) = secs.as_ref() else { continue };
        let current = secs
            .iter()
            .find(|s| s.hash == hash)
            .and_then(|s| index.and_then(|i| s.statements.get(i as usize)))
            .map(|s| s.text.as_str());
        let mut findings = site(kind, &spec, &placed, current);
        if findings.is_empty() {
            findings = of_check(kind, &spec, &placed, reply.as_deref());
        }
        // A check placed on several statements is counted once, by its worst.
        if !seen.insert(id) {
            if let Some(f) = out.flagged.iter_mut().find(|f| f.check_id == id) {
                if f.fault && !findings.iter().any(Finding::is_fault) {
                    out.faults -= 1;
                    out.flagged.retain(|f| f.check_id != id);
                }
            }
            continue;
        }
        out.placed += 1;
        if findings.is_empty() {
            continue;
        }
        let fault = findings.iter().any(Finding::is_fault);
        if fault {
            out.faults += 1;
        } else {
            out.warnings += 1;
        }
        out.flagged.push(Flagged {
            check_id: id,
            source_id: source,
            project,
            statement: placed,
            findings: findings
                .iter()
                .map(|f| (f.as_str().to_string(), f.says()))
                .collect(),
            fault,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(v: serde_json::Value) -> Spec {
        Spec::parse(&v.to_string()).unwrap()
    }

    #[test]
    fn a_check_matching_only_a_comment_does_not_read_what_the_code_does() {
        let s = spec(serde_json::json!({ "path": "build.gradle.kts", "pattern": "oauth2-client" }));
        let found = of_check(
            Kind::FileContains,
            &s,
            "The backend depends on oauth2-client.",
            Some("// oauth2-client is NOT needed and was removed"),
        );
        assert!(
            matches!(found.as_slice(), [Finding::CommentOnly(_)]),
            "{found:?}"
        );
        assert!(found[0].is_fault());
        // A line of code among the matches: it reads the code.
        assert!(of_check(
            Kind::FileContains,
            &s,
            "The backend depends on oauth2-client.",
            Some("// oauth2-client\nimplementation(\"oauth2-client\")"),
        )
        .is_empty());
        // A statement about the comment: the comment is what it is about.
        assert!(of_check(
            Kind::FileContains,
            &s,
            "The build file's comment says oauth2-client was removed.",
            Some("// oauth2-client is NOT needed and was removed"),
        )
        .is_empty());
        // A prohibition broken only by a comment is not broken.
        let never = spec(
            serde_json::json!({ "path": "a.h", "pattern": "host.example", "expect": "absent" }),
        );
        assert!(matches!(
            of_check(
                Kind::FileContains,
                &never,
                "a.h no longer uses host.example.",
                Some("* host.example would fail to resolve")
            )
            .as_slice(),
            [Finding::CommentOnly(_)]
        ));
        // A document is all prose: nothing in it is a comment.
        let md = spec(serde_json::json!({ "path": "README.md", "pattern": "# Usage" }));
        assert!(of_check(
            Kind::FileContains,
            &md,
            "README has # Usage.",
            Some("# Usage")
        )
        .is_empty());
    }

    #[test]
    fn polarity_is_read_from_the_statement() {
        let absent =
            spec(serde_json::json!({ "path": "a.yml", "pattern": "x", "expect": "absent" }));
        assert_eq!(
            of_check(Kind::FileContains, &absent, "a.yml sets x.", Some("")),
            vec![Finding::AbsentUnsaid]
        );
        assert!(of_check(
            Kind::FileContains,
            &absent,
            "a.yml no longer sets x.",
            Some("")
        )
        .is_empty());
        let present = spec(serde_json::json!({ "path": "a.yml", "pattern": "--remove-orphans" }));
        assert_eq!(
            of_check(
                Kind::FileContains,
                &present,
                "There is no --remove-orphans in a.yml.",
                Some("up --remove-orphans")
            ),
            vec![Finding::NegatedPresent]
        );
        assert!(!Finding::NegatedPresent.is_fault());
    }

    #[test]
    fn a_site_is_the_sources_statement_and_names_the_read() {
        let s = spec(serde_json::json!({ "path": "docs/a.md" }));
        assert!(site(Kind::Path, &s, "See docs/a.md.", Some("See docs/a.md.")).is_empty());
        assert_eq!(
            site(Kind::Path, &s, "See docs/a.md.", Some("See docs/b.md.")),
            vec![Finding::SiteDrift]
        );
        assert_eq!(
            site(Kind::Path, &s, "See docs/a.md.", None),
            vec![Finding::SiteDrift]
        );
        assert_eq!(
            site(Kind::Path, &s, "See the docs.", Some("See the docs.")),
            vec![Finding::Unnamed]
        );
    }
}
