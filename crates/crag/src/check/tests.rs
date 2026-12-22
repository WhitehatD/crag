//! Whole checks: a git repository, the ledger of a team, and what the command
//! says about a change.
//!
//! Every commit and every note has a date of its own in December 2026. Main has
//! its one commit from the 14th, and a change begins on the 20th unless a test
//! says otherwise. Notes are signed by the keys of three people in one ledger.

mod answers;
mod hub;
mod looks;
mod names;
mod page_file;
mod set_up;

use super::*;
use crag_core::record::Next;
use crag_crypto::ed25519::SigningKey;
use crag_record::{FileSeen, Late, Note, Payload, Rel};

const EMILY: u8 = 1;
const JOSH: u8 = 2;
const SARAH: u8 = 3;

const WAITS_FOR_EMILY: &str = "Waiting for Emily Carter to review 1 decision";
const TOTAL: &str = "src/checkout/total.ts";
const TAX: &str = "Prices include tax. Don't add it at checkout.";

const PEOPLE: &str = r#"
[people.emilycarter]
name = "Emily Carter"
writers = ["emily", "emily-desktop"]

[people.joshmiller]
name = "Josh Miller"
writers = ["josh"]

[people.ashleybrown]
name = "Ashley Brown"
"#;

/// Noon on a day of December 2026, as git and as the record write it.
fn noon(day: u32) -> String {
    format!("2026-12-{day:02}T12:00:00Z")
}

fn micros(day: u32) -> u64 {
    stamp::parse_iso_micros(&noon(day)).unwrap()
}

fn installed(key: u8) -> Install {
    let name = ["emily", "josh", "sarah-laptop"][usize::from(key) - 1];
    Install {
        key_file: None,
        given: Some(format!("{key:02x}").repeat(32)),
        person: None,
        machine: Some(name.into()),
    }
}

fn public(key: u8) -> [u8; 32] {
    let key = SigningKey::from_seed(&[key; 32]).unwrap();
    *key.verifying_key().as_bytes()
}

/// A repository and a ledger in a folder of their own, removed with it.
struct Bed {
    dir: PathBuf,
    conn: Connection,
    core: i64,
    id: Id,
}

impl Bed {
    /// The files are on main, with who is who and the core they save to.
    fn new(name: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-check-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("backend")).unwrap();
        let conn = Connection::open(dir.join("engine.db")).unwrap();
        schema::ensure(&conn).unwrap();
        // So that no note has the number it has in a file.
        let own = record::NewNote {
            story: "Nobody else sees this one",
            note_type: "decision",
            ..Default::default()
        };
        record::save(&conn, &installed(EMILY), &own).unwrap();
        let (core, id) = cores::make(&conn, &installed(EMILY), "acme/backend").unwrap();
        for (key, label) in [(JOSH, "josh"), (SARAH, "sarah-laptop")] {
            record::let_in(&conn, &installed(EMILY), core, &public(key), label).unwrap();
        }
        let bed = Bed {
            dir,
            conn,
            core,
            id,
        };
        bed.git(1, &["init", "-q", "-b", "main"]);
        bed.write(
            CORE_FILE,
            &format!("acme/backend\nid {id}\nproject backend\n"),
        );
        bed.write(SETTINGS, PEOPLE);
        for (path, lines) in [(TOTAL, 0..40), ("src/other.ts", 100..140)] {
            bed.write(
                path,
                &lines.map(|n| format!("line {n}\n")).collect::<String>(),
            );
        }
        bed.commit(14);
        bed
    }

    /// One with Emily's decision about the total, and Josh's branch.
    fn decided(name: &str) -> Bed {
        let bed = Bed::new(name);
        bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
        bed.branch("rework");
        bed
    }

    fn repo(&self) -> PathBuf {
        self.dir.join("backend")
    }

    fn git(&self, day: u32, args: &[&str]) -> String {
        self.git_in(&self.repo(), day, args)
    }

    fn git_in(&self, folder: &Path, day: u32, args: &[&str]) -> String {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let plain = ["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"];
        let out = std::process::Command::new("git")
            .args(who.iter().chain(&plain).chain(args))
            .current_dir(folder)
            .env("GIT_AUTHOR_DATE", noon(day))
            .env("GIT_COMMITTER_DATE", noon(day))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.repo().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn add_to(&self, path: &str, line: &str) {
        let text = std::fs::read_to_string(self.repo().join(path)).unwrap();
        self.write(path, &format!("{text}{line}\n"));
    }

    fn commit(&self, day: u32) -> String {
        self.git(day, &["add", "-A"]);
        self.git(day, &["commit", "-q", "-m", "work"]);
        self.git(day, &["rev-parse", "HEAD"])
    }

    fn branch(&self, name: &str) {
        self.git(20, &["checkout", "-q", "-b", name]);
    }

    /// A commit that changes the total, on the branch that is checked out.
    fn change(&self, day: u32) -> String {
        self.add_to(TOTAL, &format!("changed on the {day}th"));
        self.commit(day)
    }

    /// A decision about these files, on a subject of its own words.
    fn note(&self, words: &str, files: &[&str]) -> Note {
        let commit = self.git(1, &["rev-parse", "main"]);
        let seen = |path: &&str| FileSeen {
            path: path.to_string(),
            sha256: None,
            commit: Some(commit.clone()),
        };
        Note {
            story: format!("{words}\nEmily said so when the total was wrong."),
            note_type: "decision".into(),
            headline: Some(words.into()),
            subject: Some("checkout.tax".into()),
            project: Some("backend".into()),
            files: files.iter().map(seen).collect(),
            ..Note::default()
        }
    }

    /// Signs a note over the ones its subject has, and says its number.
    fn decide(&self, key: u8, day: u32, note: Note) -> i64 {
        let project = note.project.clone();
        let heads = note.subject.iter().flat_map(|subject| {
            crag_core::subject::heads(&self.conn, self.core, project.as_deref(), subject).unwrap()
        });
        let over: Vec<i64> = heads.collect();
        self.put(key, micros(day), note, &over)
    }

    fn put(&self, key: u8, at: u64, note: Note, over: &[i64]) -> i64 {
        let mut parents: Vec<Id> = over.iter().map(|id| self.entry(*id)).collect();
        parents.sort();
        let payload = Payload::Note(note);
        let next = Next {
            parents,
            created_at: at,
            ..Next::now(&payload)
        };
        let change = record::begin(&self.conn).unwrap();
        let mut writer = record::writer(&change, &installed(key), self.core).unwrap();
        writer.write(&change, next).unwrap();
        change.commit().unwrap();
        let newest = "SELECT MAX(id) FROM insights";
        self.conn.query_row(newest, [], |r| r.get(0)).unwrap()
    }

    fn entry(&self, id: i64) -> Id {
        let about = record::about(&self.conn, id).unwrap();
        about.signed.unwrap().entry
    }

    fn export(&self) -> String {
        let file = self.dir.join("core.jsonl");
        let mut out = std::fs::File::create(&file).unwrap();
        record::export(&self.conn, self.core, &mut out).unwrap();
        crag_core::paths::slash(file)
    }

    /// What `crag check` prints with these words, and what it exits with.
    fn run(&self, words: &[&str]) -> (String, i32) {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let asked = Asked::read(&words).unwrap();
        let (text, code) = asked.answer(&self.repo(), || self.dir.join("engine.db"));
        assert_judges_nothing(&text);
        (text, code)
    }

    /// What it says to a program about the branch that is checked out.
    fn json(&self, more: &[&str]) -> Value {
        let (text, code) = self.run(&[&["--head", "HEAD", "--json"], more].concat());
        let value: Value = serde_json::from_str(&text).unwrap();
        let codes = [("passed", 0), ("waiting", 1), ("unreadable", 2)];
        let expected = codes.iter().find(|(state, _)| value["state"] == *state);
        if !more.contains(&"--warn") {
            assert_eq!(code, expected.unwrap().1, "{text}");
        }
        value
    }

    /// The line beside the check.
    fn says(&self, more: &[&str]) -> String {
        self.json(more)["says"].as_str().unwrap().into()
    }

    /// The files of the first decision that applies: what each is called, what the
    /// note calls it when that is another name, and what the change does to it.
    fn files(&self) -> Vec<(String, String, String)> {
        let value = self.json(&[]);
        let files = value["decisions"][0]["files"].as_array().cloned();
        let word = |file: &Value, key: &str| file[key].as_str().unwrap_or_default().to_string();
        let files = files.unwrap_or_default();
        let read = |file| {
            (
                word(file, "path"),
                word(file, "named"),
                word(file, "change"),
            )
        };
        files.iter().map(read).collect()
    }
}

impl Drop for Bed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

use serde_json::Value;

/// The check says that a decision applies, and never what to think of the change.
fn assert_judges_nothing(text: &str) {
    let text = text.to_lowercase();
    for word in ["conflict", "violat", "wrong"] {
        // One note says that the total was wrong.
        let own = text.replace("when the total was wrong", "");
        assert!(!own.contains(word), "{text}");
    }
}

fn file(path: &str, named: &str, change: &str) -> (String, String, String) {
    (path.into(), named.into(), change.into())
}

// --- Which files a change touches

#[test]
fn a_decision_applies_to_a_change_of_its_own_file_only() {
    let bed = Bed::decided("own-file");
    bed.add_to("src/other.ts", "changed");
    bed.commit(21);
    assert_eq!(bed.says(&[]), "No decision applies");
    assert_eq!(bed.files(), []);
    bed.change(22);
    assert_eq!(bed.says(&[]), WAITS_FOR_EMILY);
    assert_eq!(bed.files(), [file(TOTAL, "", "modified")]);
}

#[test]
fn a_file_that_is_renamed_or_deleted_or_new_has_changed() {
    let bed = Bed::new("renames");
    let new = "web/app/[id]/Sm\u{f8}rrebr\u{f8}d page.tsx";
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL, "src/other.ts", new]));
    bed.branch("rework");
    bed.git(21, &["mv", TOTAL, "src/total.ts"]);
    bed.git(21, &["rm", "-q", "src/other.ts"]);
    bed.write(new, "new\n");
    bed.commit(21);
    let expected = [
        file("src/total.ts", TOTAL, "renamed"),
        file("src/other.ts", "", "deleted"),
        file(new, "", "added"),
    ];
    assert_eq!(bed.files(), expected);

    // By its new name it is the same file.
    bed.decide(EMILY, 19, bed.note("By its new name", &["src/total.ts"]));
    assert_eq!(bed.files(), [file("src/total.ts", "", "renamed")]);
}

/// Git reads this name as one of another file.
#[test]
#[cfg(unix)]
fn a_name_that_looks_like_a_pattern_is_a_name() {
    let bed = Bed::new("patterns");
    let odd = ":(top)odd.ts";
    bed.write(odd, "odd\nlines\nof\nits\nown\n");
    bed.commit(15);
    bed.decide(EMILY, 15, bed.note(TAX, &[odd]));
    bed.git(16, &["mv", "--", &format!("./{odd}"), "src/even.ts"]);
    bed.commit(16);
    bed.branch("rework");
    bed.add_to("src/even.ts", "changed");
    bed.commit(21);
    assert_eq!(bed.files(), [file("src/even.ts", odd, "modified")]);
}

/// Main renames a file while the change is under way. Notes from before and after
/// that are about the file the change still has under its old name.
#[test]
fn a_file_that_was_renamed_where_the_change_goes_is_the_same_file() {
    let bed = Bed::new("renamed-there");
    bed.branch("rework");
    bed.change(21);
    bed.git(22, &["checkout", "-q", "main"]);
    bed.git(22, &["mv", TOTAL, "src/sum.ts"]);
    bed.commit(22);
    bed.decide(EMILY, 23, bed.note(TAX, &["src/sum.ts"]));
    bed.git(24, &["mv", "src/sum.ts", "src/all.ts"]);
    bed.commit(24);
    bed.git(24, &["checkout", "-q", "rework"]);
    assert_eq!(bed.files(), [file(TOTAL, "src/sum.ts", "modified")]);
    bed.decide(EMILY, 25, bed.note(TAX, &["src/all.ts"]));
    assert_eq!(bed.files(), [file(TOTAL, "src/all.ts", "modified")]);
    let approved = format!("emilycarter@{}", bed.git(1, &["rev-parse", "HEAD"]));
    let passes = "1 decision reviewed by Emily Carter";
    assert_eq!(bed.says(&["--approved-by", &approved]), passes);
}

/// The rename was committed on a branch before the note was saved on main, and
/// merged after it. By the dates alone it would have come first.
#[test]
fn a_rename_that_is_merged_after_the_note_is_followed() {
    let bed = Bed::new("merged-late");
    bed.git(15, &["checkout", "-q", "-b", "tidy"]);
    bed.git(15, &["mv", TOTAL, "src/sum.ts"]);
    bed.commit(15);
    bed.git(17, &["checkout", "-q", "main"]);
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
    let mut lost = bed.note("Saved at a commit nobody has", &[TOTAL]);
    lost.subject = Some("lost".into());
    lost.files[0].commit = Some("ab".repeat(20));
    lost.files[0].sha256 = Some("cd".repeat(32));
    bed.decide(JOSH, 17, lost);
    bed.git(19, &["merge", "-q", "--no-ff", "-m", "tidy", "tidy"]);
    bed.branch("rework");
    bed.add_to("src/sum.ts", "changed");
    bed.commit(21);
    let both = "Waiting for Emily Carter and Josh Miller to review 2 decisions";
    assert_eq!(bed.says(&[]), both);
}

/// The check must not pass because it cannot see far enough back.
#[test]
fn a_copy_without_the_older_commits_is_not_enough() {
    let bed = Bed::decided("shallow");
    bed.change(21);
    let url = crag_core::paths::slash(bed.repo());
    let url = format!("file:///{}", url.trim_start_matches('/'));
    let with_depth = |depth: &str| {
        let to = crag_core::paths::slash(bed.dir.join(format!("copy-{depth}")));
        let clone = ["clone", "-q", "--no-single-branch", "--depth", depth];
        bed.git(21, &[&clone[..], &[&url, &to]].concat());
        let refs = ["--base", "origin/main", "--head", "origin/rework"];
        bed.run(&[&["--repo", &to], &refs[..]].concat())
    };
    let says = "crag could not check this change.\n";
    let (text, code) = with_depth("1");
    assert_eq!(code, 2, "{text}");
    let why = "git finds no commit where this branch began. This copy of the repository has only";
    assert!(text.starts_with(&format!("{says}{why}")), "{text}");

    // It has where the branch began, and not the rename before that.
    bed.git(22, &["checkout", "-q", "main"]);
    bed.git(22, &["mv", TOTAL, "src/sum.ts"]);
    bed.commit(22);
    bed.add_to("src/other.ts", "more");
    bed.commit(23);
    bed.git(23, &["checkout", "-q", "-B", "rework"]);
    bed.add_to("src/sum.ts", "changed");
    bed.commit(24);
    let (text, code) = with_depth("2");
    assert_eq!(code, 2, "{text}");
    let why = "crag cannot tell what some files were called before. This copy of the repository";
    assert!(text.starts_with(&format!("{says}{why}")), "{text}");
    let (text, code) = with_depth("9");
    assert_eq!(code, 1, "{text}");
}

#[test]
fn a_file_that_was_renamed_since_the_note_is_followed() {
    let bed = Bed::new("follow");
    bed.decide(EMILY, 13, bed.note(TAX, &[TOTAL, "src/other.ts"]));
    // Somebody whose commit this copy never got.
    let mut lost = bed.note("From a commit nobody has", &[TOTAL]);
    lost.subject = Some("lost".into());
    lost.files[0].commit = Some("ab".repeat(20));
    bed.decide(JOSH, 14, lost.clone());
    bed.git(15, &["mv", TOTAL, "src/sum.ts"]);
    bed.commit(15);
    bed.git(16, &["rm", "-q", "src/other.ts"]);
    bed.git(16, &["mv", "src/sum.ts", "src/checkout [new].ts"]);
    bed.commit(16);
    // Saved when the file had its new name for days, about the old one.
    let mut about_old = bed.note("The old file is gone for good", &[TOTAL]);
    about_old.subject = Some("old".into());
    bed.decide(SARAH, 18, about_old);
    lost.subject = Some("late".into());
    bed.decide(SARAH, 18, lost);

    bed.branch("rework");
    bed.add_to("src/checkout [new].ts", "changed");
    bed.commit(21);
    let value = bed.json(&[]);
    let both = "Waiting for Josh Miller and Emily Carter to review 2 decisions";
    assert_eq!(value["says"], both);
    let now = [file("src/checkout [new].ts", TOTAL, "modified")];
    assert_eq!(bed.files(), now);
    // The change renames it once more.
    bed.git(22, &["mv", "src/checkout [new].ts", "src/c.ts"]);
    bed.commit(22);
    assert_eq!(bed.files(), [file("src/c.ts", TOTAL, "renamed")]);
}

#[test]
fn ignored_paths_and_notes_of_another_project_bring_nothing_up() {
    let bed = Bed::new("ignored");
    bed.decide(
        EMILY,
        15,
        bed.note("Pin every version", &["Cargo.lock", "sub/x.lock"]),
    );
    let mut elsewhere = bed.note("In the website", &[TOTAL]);
    elsewhere.project = Some("website".into());
    bed.put(JOSH, micros(15), elsewhere, &[]);
    let ignored = format!("{PEOPLE}\n[files]\nignore = ['**/*.lock', 'docs']\n");
    bed.write(SETTINGS, &ignored);
    bed.commit(16);
    bed.branch("rework");
    for path in ["Cargo.lock", "sub/x.lock", "docs/a.md"] {
        bed.write(path, "new\n");
    }
    bed.change(21);
    assert_eq!(bed.says(&[]), "No decision applies");
    // Only what main says is ignored.
    bed.write(SETTINGS, PEOPLE);
    bed.git(22, &["checkout", "-q", "main"]);
    bed.write(SETTINGS, PEOPLE);
    bed.commit(22);
    assert_eq!(bed.says(&["--head", "rework"]), WAITS_FOR_EMILY);
}

// --- Who has answered

#[test]
fn an_approval_counts_from_the_version_that_touched_the_file() {
    let bed = Bed::decided("approval");
    bed.add_to("src/other.ts", "changed");
    let early = bed.commit(21);
    let late = bed.change(22);
    let by = |who: &str, commit: &str| {
        let approved = format!("{who}@{commit}");
        bed.says(&["--approved-by", &approved])
    };
    let passes = "1 decision reviewed by Emily Carter";
    assert_eq!(by("emilycarter", &late), passes);
    assert_eq!(bed.says(&["--approved-by", "EmilyCarter"]), passes);
    assert_eq!(by("joshmiller", &late), WAITS_FOR_EMILY);
    assert_eq!(by("emilycarter", &early), WAITS_FOR_EMILY);
    let gone = format!("emilycarter@{}", "ab".repeat(20));
    let value = bed.json(&["--approved-by", &gone]);
    assert_eq!(value["says"], WAITS_FOR_EMILY);
    let remark = value["remarks"][0].as_str().unwrap();
    assert!(remark.ends_with("Ask them to approve again."), "{remark}");
}

#[test]
fn whoever_decided_is_not_asked_about_their_own_change() {
    let bed = Bed::decided("author");
    bed.change(21);
    let own = bed.json(&["--author", "emilycarter"]);
    assert_eq!(own["says"], "1 decision applies, made by Emily Carter");
    assert_eq!(own["decisions"][0]["state"], "own");
    assert_eq!(bed.says(&["--author", "joshmiller"]), WAITS_FOR_EMILY);
}

#[test]
fn a_newer_decision_answers_after_the_change_was_opened() {
    let bed = Bed::decided("newer");
    bed.change(21);
    let opened = noon(22);
    let asked = ["--author", "sarahjones", "--opened", &opened];
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.decide(
        EMILY,
        23,
        bed.note("Show prices before tax", &["docs/tax.md"]),
    );
    let value = bed.json(&asked);
    assert_eq!(value["says"], "1 decision replaced by Emily Carter");
    let [judged] = &value["decisions"].as_array().unwrap()[..] else {
        panic!("{value:#}")
    };
    assert_eq!(
        (&judged["state"], &judged["words"]),
        (&"replaced".into(), &TAX.into())
    );
    assert_eq!(judged["newer"]["words"], "Show prices before tax");
    // While nothing is open nobody can have answered: what stands now applies.
    assert_eq!(bed.says(&[]), "No decision applies");
}

/// Josh's agent saves what it does as a decision while it works, and so it stands
/// over Emily's. She is asked all the same, also once the branch is brought up to
/// date, by either of GitHub's two buttons.
#[test]
fn the_note_of_whoever_opened_the_change_does_not_clear_it() {
    let bed = Bed::decided("by-author");
    let asked = ["--author", "joshmiller", "--opened", &noon(22)];
    bed.decide(JOSH, 21, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.change(21);
    let assert_waits = || {
        let value = bed.json(&asked);
        assert_eq!(value["says"], WAITS_FOR_EMILY);
        let standing = value["decisions"].as_array().unwrap().iter();
        let standing: Vec<_> = standing.map(|judged| judged["state"].clone()).collect();
        assert_eq!(standing, ["waiting", "own"]);
        let words = ["--head", "HEAD", "--markdown"];
        let (comment, _) = bed.run(&[&words[..], &asked].concat());
        let says = "Waiting for Emily Carter. Josh Miller worked on this change and saved that \
                    something newer holds. Emily Carter is still asked.\n";
        assert!(comment.contains(says), "{comment}");
    };
    assert_waits();
    bed.git(24, &["checkout", "-q", "main"]);
    bed.add_to("src/other.ts", "meanwhile");
    bed.commit(24);
    bed.git(24, &["checkout", "-q", "-b", "merged", "rework"]);
    bed.git(24, &["merge", "-q", "-m", "up to date", "main"]);
    assert_waits();
    bed.git(24, &["checkout", "-q", "rework"]);
    bed.git(24, &["rebase", "-q", "main"]);
    assert_waits();

    // By somebody else it is what stands now, and hers is history.
    let other = ["--author", "ashleybrown", "--opened", &noon(22)];
    let josh = "Waiting for Josh Miller to review 1 decision";
    assert_eq!(bed.says(&other), josh);
    // Unless nobody knows who opened it: that can be the agent whose note it is.
    let agent = ["--author", "acme-agent[bot]", "--opened", &noon(22)];
    let both = "Waiting for Josh Miller and Emily Carter to review 2 decisions";
    assert_eq!(bed.says(&agent), both);
}

/// The branch was made days before its first commit, and the note in between.
#[test]
fn bringing_a_branch_up_to_date_does_not_move_its_beginning() {
    let bed = Bed::new("beginning");
    bed.decide(EMILY, 15, bed.note(TAX, &[TOTAL]));
    bed.branch("rework");
    bed.decide(JOSH, 17, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.change(21);
    let asked = ["--author", "joshmiller", "--opened", &noon(22)];
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.git(24, &["checkout", "-q", "main"]);
    bed.add_to("src/other.ts", "meanwhile");
    bed.commit(24);
    bed.git(24, &["checkout", "-q", "rework"]);
    bed.git(24, &["merge", "-q", "-m", "up to date", "main"]);
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
}

/// What Josh decided long before he began is no answer to anything.
#[test]
fn a_decision_that_was_replaced_before_the_change_began_is_history() {
    let bed = Bed::new("history");
    bed.decide(EMILY, 10, bed.note(TAX, &[TOTAL]));
    bed.decide(JOSH, 12, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.branch("rework");
    bed.change(21);
    let said = bed.says(&["--author", "joshmiller", "--opened", &noon(22)]);
    assert_eq!(said, "1 decision applies, made by Josh Miller");
}

// --- Kinds of notes

#[test]
fn every_answer_of_an_open_subject_waits_for_its_writer() {
    let bed = Bed::new("open");
    bed.decide(EMILY, 17, bed.note(TAX, &[TOTAL]));
    bed.put(JOSH, micros(18), bed.note("Add the tax", &[TOTAL]), &[]);
    bed.branch("rework");
    bed.change(21);
    let value = bed.json(&[]);
    let two = "Waiting for Josh Miller and Emily Carter to review 2 decisions";
    assert_eq!(value["says"], two);
    let [josh, emily] = &value["decisions"].as_array().unwrap()[..] else {
        panic!("{value:#}")
    };
    assert_eq!(josh["open_with"][0], emily["entry"]);
    assert_eq!(emily["open_with"][0], josh["entry"]);
    let (text, _) = bed.run(&[]);
    let says = "Two answers stand, and nobody has said which holds";
    assert_eq!(text.matches(says).count(), 2, "{text}");
}

#[test]
fn notes_without_a_subject_a_signature_or_a_place_of_their_own() {
    let bed = Bed::new("kinds");
    let mut plain = bed.note("No subject", &[TOTAL]);
    plain.subject = None;
    let first = bed.decide(EMILY, 15, plain.clone());
    let mut moved = bed.note("From another ledger", &[TOTAL]);
    moved.subject = Some("moved".into());
    moved.entered = Some(Late::Moved);
    moved.saved_at = Some(micros(2));
    moved.written_by = vec![
        ("person".into(), "ashley".into()),
        ("agent".into(), "codex".into()),
    ];
    bed.decide(JOSH, 16, moved);
    let unsigned = record::NewNote {
        story: "Nobody signed this",
        subject: Some("unsigned"),
        project: Some("backend"),
        note_type: "decision",
        named: Some(&cores::for_folder(&bed.repo()).unwrap()),
        session_follows: true,
        ..Default::default()
    };
    let unsigned = record::save(&bed.conn, &installed(EMILY), &unsigned).unwrap();
    let file = crag_core::files::Declared {
        path: TOTAL.into(),
        repo: None,
        rel: Some(TOTAL.into()),
        sha256: None,
        commit_at: None,
    };
    crag_core::files::record(&bed.conn, unsigned.id, &[file]).unwrap();
    bed.branch("rework");
    bed.change(21);

    let value = bed.json(&[]);
    let two = "Waiting for Emily Carter and Josh Miller to review 2 decisions";
    assert_eq!(value["says"], two);
    let kinds: Vec<_> = value["decisions"].as_array().unwrap().iter().collect();
    let of = |key: &str| {
        kinds
            .iter()
            .map(|judged| judged[key].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of("words"),
        ["No subject", "From another ledger", "Nobody signed this"]
    );
    assert_eq!(of("signed"), ["yes", "later", "no"]);
    assert_eq!(of("state"), ["waiting", "waiting", "shown"]);
    assert_eq!(of("date")[..2], ["2026-12-15", "2026-12-02"]);
    assert_eq!(kinds[0]["subject"], Value::Null);
    assert_eq!(
        (&kinds[2]["entry"], &kinds[2]["by"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(kinds[2]["note"], unsigned.id);
    let (text, _) = bed.run(&[]);
    assert!(
        text.contains("Josh Miller put this note here and says ashley wrote it"),
        "{text}"
    );

    // The one without a subject goes when another one says so.
    let mut newer = bed.note("Instead", &["docs/a.md"]);
    newer.subject = None;
    newer.refs = vec![(Rel::Replaces, 0)];
    bed.put(JOSH, micros(19), newer, &[first]);
    assert_eq!(
        bed.says(&[]),
        "Waiting for Josh Miller to review 1 decision"
    );
}

#[test]
fn somebody_who_left_or_is_not_known_is_waited_for_and_that_is_said() {
    let bed = Bed::new("left");
    bed.decide(SARAH, 17, bed.note("One field for the full name", &[TOTAL]));
    bed.branch("rework");
    bed.change(21);
    let value = bed.json(&[]);
    assert_eq!(
        value["says"],
        "Waiting for sarah-laptop to review 1 decision"
    );
    assert_eq!(value["waiting_for"], serde_json::json!([]));
    assert_eq!(
        value["remarks"][0],
        "crag does not know who sarah-laptop is on GitHub. Add them to .crag/check.toml."
    );

    let known = format!(
        "{PEOPLE}\n[people.sarahjones]\nname = 'Sarah Jones'\nwriters = ['sarah-laptop']\n\
         stand_in = ['joshmiller']\n"
    );
    bed.git(22, &["checkout", "-q", "main"]);
    bed.write(SETTINGS, &known);
    bed.commit(22);
    bed.git(22, &["checkout", "-q", "rework"]);
    record::remove(
        &bed.conn,
        &installed(EMILY),
        bed.core,
        "sarah-laptop",
        1,
        &[],
    )
    .unwrap();
    let value = bed.json(&[]);
    assert_eq!(
        value["says"],
        "Waiting for Sarah Jones to review 1 decision"
    );
    assert_eq!(value["decisions"][0]["by"]["has_left"], true);
    let (text, _) = bed.run(&[]);
    let says = "\n  Waiting for Sarah Jones\n  Sarah Jones has left the team\n  Josh Miller may \
                answer in the place of Sarah Jones\n";
    assert!(text.contains(says), "{text}");
    let (comment, _) = bed.run(&["--markdown"]);
    let says = "\n\nSarah Jones has left the team. Josh Miller may answer in the place of Sarah \
                Jones.\n\nThis check passes when Josh Miller approves the change or replaces the \
                decision.\n";
    assert!(comment.contains(says), "{comment}");
    assert_eq!(
        bed.says(&["--approved-by", "joshmiller"]),
        "1 decision reviewed by Josh Miller for Sarah Jones"
    );
}

// --- Where it looks

#[test]
fn a_ledger_and_the_file_it_exports_say_the_same_byte_for_byte() {
    let bed = Bed::decided("same");
    bed.put(JOSH, micros(19), bed.note("Add the tax", &[TOTAL]), &[]);
    let mut other = bed.note("Round at the end", &[TOTAL]);
    other.subject = Some("checkout.rounding".into());
    bed.decide(EMILY, 12, other.clone());
    bed.change(21);
    other.files.clear();
    bed.decide(JOSH, 23, other);
    let file = bed.export();
    let who = ["--author", "sarahjones", "--opened", &noon(22), "--json"];
    let db = bed.run(&who);
    assert_eq!(bed.run(&[&["--record", &file], &who[..]].concat()), db);
    let value: Value = serde_json::from_str(&db.0).unwrap();
    // Josh's newer note about rounding names no file, and is about the same one.
    assert_eq!(value["decisions"].as_array().unwrap().len(), 4);
    assert_eq!((&value["core"], db.1), (&"acme/backend".into(), 1));
    let id = bed.id.to_string();
    assert_eq!(value["core_id"], id);

    // A number of a note means something to whoever has the ledger, and nothing to
    // anybody else.
    let (text, _) = bed.run(&[]);
    assert!(text.contains("Signed. Note #"), "{text}");
    let (text, _) = bed.run(&["--record", &file]);
    assert!(!text.contains('#'), "{text}");
}

#[test]
fn a_repository_no_note_is_about_is_told_so() {
    let bed = Bed::decided("misnamed");
    bed.git(20, &["checkout", "-q", "main"]);
    let id = bed.id;
    bed.write(
        CORE_FILE,
        &format!("acme/backend\nid {id}\nproject back-end\n"),
    );
    bed.commit(20);
    bed.branch("other");
    bed.change(21);
    let value = bed.json(&[]);
    assert_eq!(value["says"], "No decision applies");
    let says = "No note in acme/backend is about a file of back-end. That is what this repository \
                is called there.";
    assert_eq!(value["remarks"], serde_json::json!([says]));
}

#[test]
fn a_file_of_another_core_is_not_looked_into() {
    let bed = Bed::decided("other-core");
    bed.change(21);
    let other = Bed::decided("other-core-too");
    let file = other.export();
    let (text, code) = bed.run(&["--record", &file]);
    assert_eq!(code, 2, "{text}");
    let says = format!(
        "crag could not read your team's decisions.\nThis file is of core {}, not of {}.\n",
        other.id, bed.id
    );
    assert_eq!(text, says);
    let value: Value = serde_json::from_str(&bed.run(&["--record", &file, "--json"]).0).unwrap();
    assert_eq!(value["state"], "unreadable");
    // Whoever asks for it by its id gets it.
    let id = other.id.to_string();
    let (_, code) = bed.run(&["--record", &file, "--core", &id]);
    assert_eq!(code, 1);
}

#[test]
fn it_says_why_it_could_not_look_and_then_exits_with_2() {
    let bed = Bed::decided("unseen");
    bed.change(21);
    let nowhere = crag_core::paths::slash(bed.dir.join("none.db"));
    let file = bed.export();
    let cut = std::fs::read(&file).unwrap();
    let broken = crag_core::paths::slash(bed.dir.join("cut.jsonl"));
    std::fs::write(&broken, &cut[..cut.len() - 20]).unwrap();
    let old = crag_core::paths::slash(bed.dir.join("old.db"));
    let conn = Connection::open(&old).unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    drop(conn);
    let decisions = "crag could not read your team's decisions";
    let change = "crag could not check this change";
    for (words, says, why) in [
        (
            &["--db", &nowhere][..],
            decisions,
            "/none.db. Name one with --db, or a file with --record. To have the pull requests of a \
             repository wait, run crag check setup.\n",
        ),
        (&["--record", &nowhere], decisions, "There is no file "),
        (
            &["--record", &broken],
            decisions,
            "the file ends in the middle of it.\n",
        ),
        (
            &["--db", &old],
            decisions,
            "/old.db is from an older crag. Run crag core list once to bring it up to date.\n",
        ),
        (
            &["--head", "--no-such-thing"],
            change,
            "git does not know the commit \"--no-such-thing\".\n",
        ),
        (
            &["--base", "nothing"],
            change,
            "git does not know the commit \"nothing\".\n",
        ),
        (
            &["--repo", ".."],
            change,
            " is in no git repository that git can read. git says ",
        ),
        (&["--repo", "not here"], change, "There is no folder "),
    ] {
        for form in ["--text", "--json", "--markdown"] {
            let form = Some(form).filter(|form| *form != "--text");
            let words = [words, form.as_slice()].concat();
            let (text, code) = bed.run(&words);
            assert_eq!(code, 2, "{words:?}: {text}");
            let (warned, code) = bed.run(&[&words[..], &["--warn"]].concat());
            assert_eq!(code, 0, "{words:?}: {warned}");
            let text = match form {
                Some("--json") => {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(value["state"], "unreadable");
                    let word = |value: &Value| value.as_str().unwrap().to_string();
                    let (says, why) = (word(&value["says"]), word(&value["remarks"][0]));
                    format!("{says}.\n{why}\n")
                }
                _ => {
                    assert_eq!(text, warned);
                    text
                }
            };
            assert!(text.starts_with(&format!("{says}.\n")), "{text}");
            assert!(text.contains(why), "{text}");
        }
    }

    // What is merged and cannot be read stops it as well.
    bed.git(22, &["checkout", "-q", "main"]);
    bed.write(SETTINGS, &PEOPLE.replace("\"josh\"", "\"emily\""));
    bed.commit(22);
    let (text, code) = bed.run(&["--head", "rework"]);
    assert_eq!(code, 2);
    let says = ".crag/check.toml says that emily is emilycarter and also joshmiller. Keep one.";
    assert_eq!(text, format!("crag could not check this change.\n{says}\n"));
}

#[test]
fn words_it_does_not_know_stop_it() {
    let read = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        Asked::read(&words)
            .map(|_| ())
            .map_err(|why| why.to_string())
    };
    for bad in [
        &["--wran"][..],
        &["rework"],
        &["--base"],
        &["--base", ""],
        &["--core", "7040a48b"],
        &["--opened", "yesterday"],
        &["--approved-by", "@abc"],
        &["--approved-by", "emily@"],
        &["--json", "--markdown"],
        &["--db", "a", "--record", "b"],
    ] {
        assert!(read(bad).is_err(), "{bad:?}");
        assert_eq!(
            command(&bad.iter().map(|w| w.to_string()).collect::<Vec<_>>()),
            2
        );
    }
    assert_eq!(
        read(&["--warn", "--json", "--approved-by", "emily@abc"]),
        Ok(())
    );
}

#[test]
fn warn_only_mode_shows_the_same_and_holds_nothing_back() {
    let bed = Bed::decided("warn");
    bed.change(21);
    let (text, code) = bed.run(&["--warn"]);
    assert_eq!(code, 0);
    assert!(text.contains(TAX) && !text.contains("Waiting"), "{text}");
    assert!(
        text.ends_with("1 decision applies, made by Emily Carter\n"),
        "{text}"
    );
    let value = bed.json(&["--warn"]);
    assert_eq!(
        (&value["state"], &value["warn"]),
        (&"passed".into(), &true.into())
    );
    assert_eq!(value["decisions"][0]["state"], "shown");
    let (comment, _) = bed.run(&["--warn", "--markdown"]);
    assert!(
        comment.contains(TAX) && !comment.contains("This check passes"),
        "{comment}"
    );
}

/// People copy it.
#[test]
fn the_settings_in_the_help_are_ones_it_reads() {
    let (_, example) = USAGE.split_once("on the default branch:\n").unwrap();
    let settings = Settings::read(example).unwrap();
    assert_eq!(settings.ignore, ["**/*.lock"]);
    assert_ne!(settings, Settings::default());
}

/// Somebody who can only open a pull request sends settings that name themselves,
/// and a core of their own. Neither is looked at, and nothing of theirs is checked
/// out or run.
#[test]
fn a_change_from_a_fork_cannot_say_who_answers_for_it() {
    let bed = Bed::decided("fork");
    bed.git(20, &["checkout", "-q", "main"]);
    let fork = bed.dir.join("fork");
    let here = crag_core::paths::slash(bed.repo());
    let there = crag_core::paths::slash(&fork);
    bed.git(21, &["clone", "-q", &here, &there]);
    let settings = "stand_in = ['mallory']\n[decisions]\nwait_for = []\n[files]\nignore = ['**']\n";
    std::fs::write(fork.join(SETTINGS), settings).unwrap();
    std::fs::write(fork.join(CORE_FILE), "mallory/core\n").unwrap();
    std::fs::write(fork.join(TOTAL), "all new\n").unwrap();
    bed.git_in(&fork, 21, &["commit", "-q", "-a", "-m", "--base"]);
    let head = bed.git_in(&fork, 21, &["rev-parse", "HEAD"]);

    // As a server has it: no files, and the commits of both.
    let bare = bed.dir.join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    bed.git_in(&bare, 21, &["init", "-q", "--bare"]);
    let main = "refs/heads/main:refs/remotes/origin/main";
    bed.git_in(&bare, 21, &["fetch", "-q", &here, main]);
    bed.git_in(
        &bare,
        21,
        &["fetch", "-q", &there, "refs/heads/main:refs/pull/1/head"],
    );
    let bare = crag_core::paths::slash(&bare);
    let file = bed.export();
    let asked = [
        "--repo", &bare, "--record", &file, "--head", &head, "--json",
    ];
    let approved = ["--author", "mallory", "--approved-by", "mallory"];
    let (text, code) = bed.run(&[&asked[..], &approved].concat());
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (&value["says"], code),
        (&WAITS_FOR_EMILY.into(), 1),
        "{text}"
    );
    let edits = |path: &str| {
        let says = format!("This change also edits {path}. What it says there counts once it is");
        text.contains(&says)
    };
    assert!(edits(SETTINGS) && edits(CORE_FILE), "{text}");

    // Going into another branch, one where they said it already, changes nothing.
    std::fs::write(fork.join(TOTAL), "all new again\n").unwrap();
    bed.git_in(&fork, 22, &["commit", "-q", "-a", "-m", "more"]);
    let more = "refs/heads/main:refs/pull/2/head";
    bed.git_in(Path::new(&bare), 22, &["fetch", "-q", &there, more]);
    let asked = ["--repo", &bare, "--record", &file, "--json"];
    let into = ["--base", &head, "--head", "refs/pull/2/head"];
    let (text, code) = bed.run(&[&asked[..], &into, &approved].concat());
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (&value["says"], code),
        (&WAITS_FOR_EMILY.into(), 1),
        "{text}"
    );
    assert_eq!(value["remarks"], serde_json::json!([]));
}

/// Before anything is merged, whoever sets the check up sees what it will do.
#[test]
fn the_files_here_are_looked_at_as_they_are() {
    let bed = Bed::decided("here");
    bed.git(20, &["checkout", "-q", "main"]);
    bed.git(20, &["rm", "-q", SETTINGS]);
    bed.commit(20);
    bed.git(20, &["checkout", "-q", "-b", "setup"]);
    let (text, code) = bed.run(&[]);
    assert_eq!((text.as_str(), code), ("No decision applies\n", 0));
    bed.add_to(TOTAL, "not committed");
    let (text, _) = bed.run(&[]);
    assert!(
        text.contains("\nWaiting for emily to review 1 decision\n"),
        "{text}"
    );
    bed.write(SETTINGS, PEOPLE);
    let (text, code) = bed.run(&[]);
    assert!(text.contains(WAITS_FOR_EMILY), "{text}");
    assert_eq!(code, 1);
    assert!(
        text.contains("This change also edits .crag/check.toml."),
        "{text}"
    );
    // A new file counts before git was told of it, and from any folder.
    bed.git(20, &["checkout", "-q", "--", TOTAL]);
    let new = "docs/new one.md";
    bed.decide(EMILY, 19, bed.note("Write it down", &[new]));
    bed.write(new, "new\n");
    let asked = Asked::read(&[]).unwrap();
    let (text, _) = asked.answer(&bed.repo().join("src"), || bed.dir.join("engine.db"));
    assert!(text.contains(&format!("About {new}\n")), "{text}");
    // What is only here is not part of a commit.
    let value = bed.json(&[]);
    assert_eq!(value["says"], "No decision applies");
}

#[test]
#[cfg(unix)]
fn a_ledger_nobody_may_write_beside_is_read_all_the_same() {
    use std::os::unix::fs::PermissionsExt;
    let bed = Bed::decided("read-only");
    bed.change(21);
    bed.conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let shelf = bed.dir.join("shelf #1 100%");
    std::fs::create_dir(&shelf).unwrap();
    let db = shelf.join("engine.db");
    bed.conn
        .execute("VACUUM INTO ?1", [db.to_string_lossy()])
        .unwrap();
    let conn = Connection::open(&db).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(conn);
    let allow = |mode: u32| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&shelf, mode).unwrap();
    };
    allow(0o555);
    let (text, code) = bed.run(&["--db", &db.to_string_lossy()]);
    let left: Vec<_> = std::fs::read_dir(&shelf).unwrap().collect();
    allow(0o755);
    assert_eq!(code, 1, "{text}");
    assert_eq!(left.len(), 1);
}

// --- What people read

#[test]
fn a_person_reads_this_at_a_terminal() {
    let bed = Bed::decided("text");
    bed.change(21);
    let (text, code) = bed.run(&[]);
    assert_eq!(code, 1);
    assert_eq!(
        text,
        "\
1 decision applies to this change.

  Prices include tax. Don't add it at checkout.
  Emily Carter, December 18, 2026. Signed. Note #2
  About src/checkout/total.ts
  Waiting for Emily Carter

Waiting for Emily Carter to review 1 decision
"
    );
}

#[test]
fn a_program_reads_this() {
    let bed = Bed::decided("json");
    let head = bed.change(21);
    let base = bed.git(1, &["rev-parse", "main"]);
    let (text, _) = bed.run(&["--head", "rework", "--json"]);
    let expected = format!(
        r#"{{
  "crag_check": 1,
  "state": "waiting",
  "says": "Waiting for Emily Carter to review 1 decision",
  "core": "acme/backend",
  "core_id": "{core}",
  "base": "{base}",
  "head": "{head}",
  "warn": false,
  "decisions": [
    {{
      "entry": "{entry}",
      "subject": "checkout.tax",
      "words": "Prices include tax. Don't add it at checkout.",
      "by": {{
        "name": "Emily Carter",
        "github": "emilycarter",
        "writer": "emily",
        "has_left": false
      }},
      "date": "2026-12-18",
      "signed": "yes",
      "files": [
        {{
          "path": "src/checkout/total.ts",
          "named": null,
          "change": "modified"
        }}
      ],
      "files_from_earlier_note": false,
      "state": "waiting",
      "asked_for_changes": false,
      "answered_by": null,
      "stand_in": [],
      "open_with": [],
      "newer": null,
      "over": null,
      "deleted": null
    }}
  ],
  "waiting_for": [
    "emilycarter"
  ],
  "remarks": []
}}
"#,
        core = bed.id,
        entry = bed.entry(2),
    );
    assert_eq!(text, expected);
}

/// The sentences are the ones the site shows.
#[test]
fn people_read_this_on_a_pull_request() {
    let bed = Bed::decided("comment");
    bed.change(21);
    let comment = |more: &[&str]| {
        let words = [
            "--author",
            "sarahjones",
            "--opened",
            &noon(22),
            "--markdown",
        ];
        let (text, _) = bed.run(&[&words[..], more].concat());
        assert_no_colons(&text);
        text
    };
    let note = "\
> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.
>
> <details><summary>Read the whole note</summary>
>
> Prices include tax. Don't add it at checkout.
> Emily said so when the total was wrong.
>
> </details>
";
    let first = "\
<!-- crag check -->
This pull request changes `src/checkout/total.ts`. Your team made a decision about that file.
";
    let fold = "\
<details><summary>Is this not a decision?</summary>

Agents save other notes too. To show one and hold nothing back for it, add its subject to \
`only_show` in `.crag/check.toml`. The subject here is `checkout.tax`.

</details>
";
    assert_eq!(
        comment(&[]),
        format!(
            "{first}\n{note}\nThis check passes when Emily Carter approves the change or replaces \
             the decision.\n\n{fold}"
        )
    );
    assert_eq!(
        comment(&["--approved-by", "emilycarter"]),
        format!("{first}\n{note}\nEmily Carter approved the change, so this check passes.\n")
    );
    assert_eq!(comment(&["--warn"]), format!("{first}\n{note}"));
    let mut newer = bed.note("Show prices before tax. Add it at checkout.", &[TOTAL]);
    newer.story = "Show prices before tax. Add it at checkout.".into();
    bed.decide(EMILY, 23, newer);
    assert_eq!(
        comment(&[]),
        format!(
            "{first}\n\
             > **Emily Carter**, December 18, 2026. Replaced\n\
             >\n\
             > <del>Prices include tax. Don't add it at checkout.</del>\n\
             \n\
             > **Emily Carter**, December 23, 2026. Signed\n\
             >\n\
             > Show prices before tax. Add it at checkout.\n\
             \n\
             Emily Carter replaced it on December 23, 2026.\n"
        )
    );
    bed.git(24, &["checkout", "-q", "main"]);
    let none = comment(&["--head", "main"]);
    assert_eq!(none, "<!-- crag check -->\nNo decision applies.\n");
}

/// The comment's own sentences have no colon. What a note says, what a file is
/// called and what nobody sees may.
fn assert_no_colons(comment: &str) {
    for line in comment.lines().filter(|line| !line.starts_with('>')) {
        let words = line.split('`').step_by(2).collect::<String>();
        assert!(!words.contains(':'), "{line}");
    }
}

/// Everything GitHub makes something of, in a note and in a name.
#[test]
fn a_note_stays_words_in_a_comment() {
    let bed = Bed::new("plain");
    let headline = "@emily see #12, acme/web#3, GH-7 & https://evil.example <img src=x> \
                    ![p](http://a/b.png) [l](//c) `c` *b* _i_ ~~s~~ $x$ | :tada: www.a.io a@b.io";
    let story = "# Title\n- [ ] done\n1. one\n2) two\n---\n===\n> quote\n> [!NOTE]\n</details>\n\
                 <!-- crag check -->\n    code\n```\n@acme/all\n```\r* * *\u{2028}# more\n+ plus\n\
                 \u{202e}turned";
    let mut note = bed.note(headline, &[TOTAL]);
    note.story = story.into();
    bed.decide(SARAH, 17, note);
    bed.branch("rework");
    bed.change(21);
    let (text, _) = bed.run(&["--markdown"]);
    assert_no_colons(&text);
    let expected = "\
> **sarah-laptop**, December 17, 2026. Signed
>
> @&#8203;emily see #&#8203;12, acme/web#&#8203;3, GH-&#8203;7 &amp; https:&#8203;//evil.example \
        &lt;img src=x&gt; !\\[p\\](http:&#8203;//a/b.png) \\[l\\](//c) \\`c\\` \\*b\\* \\_i\\_ \
        \\~\\~s\\~\\~ <span>$</span>x<span>$</span> \\| :&#8203;tada: www&#8203;.a.io \
        a@&#8203;b.io
>
> <details><summary>Read the whole note</summary>
>
> \\# Title
> \\- \\[ \\] done
> 1\\. one
> 2\\) two
> \\---
> \\===
> &gt; quote
> &gt; \\[!NOTE\\]
> &lt;/details&gt;
> &lt;!-- crag check --&gt;
> code
> \\`\\`\\`
> @&#8203;acme/all
> \\`\\`\\` \\* \\* \\* \\# more
> \\+ plus
> turned
>
> </details>
";
    assert!(text.contains(expected), "{text}");
    assert_eq!(text.matches("<!-- crag check -->").count(), 1);
    // A terminal gets one line it cannot act on.
    let (text, _) = bed.run(&[]);
    assert!(!text.contains('\u{202e}') && !text.contains('\r'));
}

#[test]
fn many_decisions_fit_in_one_comment() {
    let bed = Bed::new("many");
    for n in 0..30 {
        let mut note = bed.note(&format!("Rule {n}"), &[TOTAL, "src/other.ts"]);
        note.subject = Some(format!("rule.{n}"));
        note.story = "@".repeat(9_000);
        let (by, day) = if n < 28 { (EMILY, 10) } else { (JOSH, 11) };
        bed.decide(by, day, note);
    }
    bed.branch("rework");
    bed.change(21);
    bed.add_to("src/other.ts", "changed");
    bed.commit(21);
    let (text, _) = bed.run(&["--markdown"]);
    assert_no_colons(&text);
    assert!(text.len() < 65_536, "{}", text.len());
    assert!(!text.contains("Read the whole note"));
    assert_eq!(text.matches("\n> **").count(), 20);
    assert!(
        text.contains(
            "This pull request changes `src/checkout/total.ts` and `src/other.ts`. Your team made \
             30 decisions about those files."
        ),
        "{text}"
    );
    let more = "\n10 more decisions apply, 10 by Emily Carter.\n";
    assert!(text.contains(more), "{text}");
    let last = "This check passes when Josh Miller and Emily Carter approve the change or replace \
                the decisions.\n";
    assert!(text.contains(last), "{text}");
    let subjects =
        "The subjects here are `rule.0`, `rule.1`, `rule.10`, `rule.11`, `rule.12` and 25 \
                    more.\n";
    assert!(text.contains(subjects), "{text}");
}
