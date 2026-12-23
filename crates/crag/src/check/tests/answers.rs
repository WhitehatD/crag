//! Who has answered, and what does not count as an answer: what whoever opened a pull
//! request can do by themselves, by chance or on purpose, and what other people did
//! without meaning it as one.

use super::*;

const BY_JOSH: [&str; 2] = ["--author", "joshmiller"];
const OPENED_BY_JOSH: [&str; 4] = ["--author", "joshmiller", "--opened", "2026-12-22T12:00:00Z"];

impl Bed {
    /// The change becomes one new commit on the newest main, as it looks after
    /// somebody tidied it up.
    fn squash(&self, day: u32) {
        let branch = self.git(1, &["rev-parse", "--abbrev-ref", "HEAD"]);
        self.git(day, &["checkout", "-q", "main"]);
        self.add_to("src/other.ts", &format!("meanwhile on the {day}th"));
        self.commit(day);
        self.git(day, &["checkout", "-q", &branch]);
        self.git(day, &["rebase", "-q", "main"]);
        self.git(day, &["reset", "-q", "--soft", "main"]);
        self.git(day, &["commit", "-q", "-m", "one commit"]);
    }

    fn comment(&self, more: &[&str]) -> String {
        let (text, _) = self.run(&[&["--head", "HEAD", "--markdown"], more].concat());
        assert_no_colons(&text);
        text
    }

    /// Merges other settings into main.
    fn settle(&self, day: u32, settings: &str) {
        let branch = self.git(1, &["rev-parse", "--abbrev-ref", "HEAD"]);
        self.git(day, &["checkout", "-q", "main"]);
        self.write(SETTINGS, settings);
        self.commit(day);
        self.git(day, &["checkout", "-q", &branch]);
    }
}

// --- When it was said

/// Agents save notes while they work, and people tidy up their commits.
#[test]
fn neither_a_note_nor_one_new_commit_is_an_answer() {
    let bed = Bed::decided("squash");
    let asked = OPENED_BY_JOSH;
    bed.change(21);
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.save(JOSH, 23, bed.note("Add the tax at checkout", &[TOTAL]));
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.squash(26);
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
}

/// Every date is the word of whoever signs. What somebody asked for is over the note it
/// is about, whatever date either has.
#[test]
fn a_note_with_an_odd_date_changes_nothing() {
    for entered in [None, Some(Late::Migration)] {
        let bed = Bed::decided("dated");
        bed.change(21);
        let mut note = bed.note("Add the tax at checkout", &[TOTAL]);
        note.entered = entered;
        note.saved_at = entered.map(|_| micros(1));
        bed.save(JOSH, 2, note);
        assert_eq!(bed.says(&OPENED_BY_JOSH), WAITS_FOR_EMILY, "{entered:?}");
    }
}

// --- Who said it

/// The agent has a name of its own on GitHub, and signs on Josh's computer.
#[test]
fn a_change_an_agent_opened_does_not_answer_for_itself() {
    let bed = Bed::decided("agent");
    bed.change(21);
    let asked = ["--author", "acme-agent[bot]", "--opened", &noon(22)];
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    let newer = bed.note("Add the tax at checkout", &["docs/tax.md"]);
    bed.decide(JOSH, 23, newer);
    // What he asked for himself is about another file.
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
}

#[test]
fn somebody_who_left_answers_for_nothing() {
    let bed = Bed::new("left-answers");
    let known = format!(
        "{PEOPLE}\n[people.sarahjones]\nname = 'Sarah Jones'\nwriters = ['sarah-laptop']\n"
    );
    bed.write(SETTINGS, &known);
    bed.commit(15);
    bed.decide(SARAH, 17, bed.note("One field for the full name", &[TOTAL]));
    bed.branch("rework");
    bed.change(21);
    let owner = installed(EMILY);
    record::remove(&bed.conn, &owner, bed.core, "sarah-laptop", 1, &[]).unwrap();
    let left = "The seat of Sarah Jones has ended, and nobody is asked now";
    let approved = ["--author", "mallory", "--approved-by", "sarahjones"];
    assert_eq!(bed.says(&approved), left);
    assert_eq!(bed.says(&["--author", "sarahjones"]), left);
    let comment = bed.comment(&approved);
    let says =
        "\n\nThe seat Sarah Jones asked from has ended. Nobody is named to answer instead, so \
                nobody is asked. If Sarah Jones writes from another computer now, add its name to \
                their writers in .crag/check.toml. Otherwise name somebody under stand\\_in there.\n";
    assert!(comment.ends_with(says), "{comment}");
    // Once somebody is named, that one is asked.
    bed.settle(22, &format!("stand_in = ['joshmiller']\n{known}"));
    assert_eq!(bed.says(&approved), "Ask Josh Miller first");
    // Or she has another computer, and then it is her again.
    record::let_in(&bed.conn, &owner, bed.core, &public(9), "sarah-desktop").unwrap();
    bed.settle(
        23,
        &known.replace("'sarah-laptop'", "'sarah-laptop', 'sarah-desktop'"),
    );
    assert_eq!(bed.says(&["--author", "mallory"]), "Ask Sarah Jones first");
}

// --- What they saw

#[test]
fn an_approval_is_of_what_was_in_the_files_then() {
    let bed = Bed::new("seen");
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL, "src/other.ts"]));
    bed.branch("rework");
    bed.add_to("src/other.ts", "a typo");
    let half = bed.commit(21);
    let by_emily = |commit: &str| {
        let approved = format!("emilycarter@{commit}");
        let value = bed.json(&["--approved-by", &approved]);
        (value["says"].clone(), value["remarks"].clone())
    };
    let counts = (APPROVED.into(), serde_json::json!([]));
    assert_eq!(by_emily(&half), counts);
    // A file she was not shown, and then a file that has something else in it.
    let whole = bed.change(22);
    let says =
        format!("Emily Carter approved an earlier version of {TOTAL}. Ask them to approve again.");
    let again = (WAITS_FOR_EMILY.into(), serde_json::json!([says]));
    assert_eq!(by_emily(&half), again);
    assert_eq!(by_emily(&whole), counts);
    bed.write(TOTAL, "everything is different now\n");
    bed.commit(23);
    assert_eq!(by_emily(&whole), again);
    // What else is in the pull request does not matter.
    bed.git(24, &["checkout", "-q", &whole, "--", TOTAL]);
    bed.write("docs/a.md", "a page\n");
    bed.commit(24);
    assert_eq!(by_emily(&whole), counts);
    // Nor does bringing it up to date, however that is done.
    bed.settle(24, &format!("{PEOPLE}\n# later\n"));
    bed.git(24, &["checkout", "-q", "-b", "merged"]);
    bed.git(24, &["merge", "-q", "-m", "up to date", "main"]);
    assert_eq!(by_emily(&whole), counts);
    bed.git(24, &["checkout", "-q", "rework"]);
    bed.git(24, &["rebase", "-q", "main"]);
    assert_eq!(by_emily(&whole), counts);
}

/// Main was written anew since somebody approved.
#[test]
fn an_old_approval_does_not_stop_the_check() {
    let bed = Bed::decided("no-common");
    bed.git(21, &["checkout", "-q", "--orphan", "old"]);
    let old = bed.commit(21);
    bed.git(21, &["checkout", "-q", "rework"]);
    let new = bed.change(22);
    let now = format!("emilycarter@{new}");
    for who in ["sarahjones", "joshmiller", "emilycarter"] {
        let gone = format!("{who}@{old}");
        let approved = ["--approved-by", &gone, "--approved-by", &now];
        assert_eq!(bed.says(&approved), APPROVED, "{who}");
    }
    let gone = format!("emilycarter@{old}");
    let value = bed.json(&["--approved-by", &gone]);
    assert_eq!(value["says"], WAITS_FOR_EMILY);
    let says = value["remarks"][0].as_str().unwrap();
    assert!(says.contains("approved a version that is gone"), "{says}");
}

// --- What the record is worth

/// A note that was never signed takes the place of a signed one on this machine alone.
#[test]
fn a_note_nobody_signed_does_not_hide_a_signed_one() {
    let bed = Bed::decided("unsigned-over");
    let unsigned = record::NewNote {
        story: "Nobody signed this",
        subject: Some("checkout.tax"),
        project: Some("backend"),
        note_type: "decision",
        named: Some(&cores::for_folder(&bed.repo()).unwrap()),
        session_follows: true,
        ..Default::default()
    };
    let unsigned = record::save(&bed.conn, &installed(EMILY), &unsigned).unwrap();
    // It was saved before the branch began.
    let date = "UPDATE insights SET created_at = '2026-12-19T12:00:00+00:00' WHERE id = ?1";
    bed.conn.execute(date, [unsigned.id]).unwrap();
    bed.git(20, &["checkout", "-q", "main"]);
    bed.add_to("src/other.ts", "x");
    bed.commit(20);
    bed.git(20, &["checkout", "-q", "-B", "rework"]);
    bed.change(23);
    assert_eq!(bed.says(&[]), WAITS_FOR_EMILY);
    let file = bed.export();
    assert_eq!(bed.says(&["--record", &file]), WAITS_FOR_EMILY);
}

/// Any writer can delete any note. What somebody asked for stays, about the files it was
/// about and no others, and for everybody.
#[test]
fn deleting_a_marked_note_is_no_way_around_whoever_marked_it() {
    let bed = Bed::new("deleted");
    // Nobody said who this one is on GitHub, as with everybody who came later.
    bed.git(16, &["checkout", "-q", "main"]);
    bed.write(SETTINGS, &PEOPLE.replace("[\"josh\"]", "[]"));
    bed.commit(16);
    let id = bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
    bed.branch("rework");
    let sha = bed.change(21);
    assert_eq!(bed.says(&BY_JOSH), WAITS_FOR_EMILY);
    record::delete(&bed.conn, &installed(JOSH), id).unwrap();
    for author in ["joshmiller", "ashleybrown", "some-agent[bot]"] {
        assert_eq!(bed.says(&["--author", author]), WAITS_FOR_EMILY, "{author}");
    }
    let comment = bed.comment(&BY_JOSH);
    let start =
        "<!-- crag check -->\n**Ask Emily Carter first**\n\nEmily Carter asked to be asked \
                 before this changes. josh deleted the note about it on ";
    assert!(comment.starts_with(start), "{comment}");
    let end = format!(
        ", so what it said is gone. This pull request changes `{TOTAL}`.\n\nIt waits until Emily \
         Carter approves this pull request or no longer asks.\n"
    );
    assert!(comment.ends_with(&end), "{comment}");
    let approved = format!("emilycarter@{sha}");
    let approved = [&BY_JOSH[..], &["--approved-by", &approved]].concat();
    assert_eq!(bed.says(&approved), APPROVED);
    let file = bed.export();
    let there = [&BY_JOSH[..], &["--record", &file]].concat();
    assert_eq!(bed.says(&there), WAITS_FOR_EMILY);
    // The file has another name by now, which nothing but the mark could tell.
    bed.git(22, &["checkout", "-q", "main"]);
    bed.git(22, &["mv", TOTAL, "src/sum.ts"]);
    bed.commit(22);
    bed.git(22, &["checkout", "-q", "-b", "later"]);
    bed.add_to("src/sum.ts", "x");
    bed.commit(23);
    assert_eq!(bed.says(&BY_JOSH), WAITS_FOR_EMILY);
    // What else he works on is nobody's to hold up.
    bed.git(23, &["checkout", "-q", "-B", "docs", "main"]);
    bed.write("docs/new.md", "hello\n");
    bed.commit(23);
    let value = bed.json(&BY_JOSH);
    assert_eq!(
        (&value["says"], &value["remarks"]),
        (&NONE.into(), &serde_json::json!([]))
    );
    // She ends it herself.
    bed.git(23, &["checkout", "-q", "later"]);
    bed.mark(EMILY, 24, id, false);
    assert_eq!(bed.says(&BY_JOSH), NONE);
}

/// Somebody hands on a file with a line left out, and the decision was in that line.
#[test]
fn a_record_with_something_missing_is_not_looked_into() {
    let bed = Bed::decided("incomplete");
    bed.decide(
        EMILY,
        19,
        bed.note("Prices include tax everywhere", &[TOTAL]),
    );
    bed.change(21);
    let file = bed.export();
    assert_eq!(bed.says(&["--record", &file]), WAITS_FOR_EMILY);
    let text = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let broken = crag_core::paths::slash(bed.dir.join("cut.jsonl"));
    let mut all = Vec::new();
    // Every line but the one that names the core. The newest entry is over everything,
    // and nobody can miss it.
    for left_out in 1..lines.len() - 1 {
        let left = lines.iter().enumerate().filter(|(n, _)| *n != left_out);
        let left: String = left
            .map(|(_, line)| {
                format!(
                    "{line}
"
                )
            })
            .collect();
        std::fs::write(&broken, left).unwrap();
        let (said, code) = bed.run(&["--record", &broken]);
        assert_ne!(code, 0, "{said}");
        all.push(said);
    }
    let says = "crag could not read your team's notes.\nThe record is not complete. 1 entry waits \
                for others that are missing, and somebody can have asked to be asked first in \
                those. Have everybody who writes in the core run crag core sync.\n";
    assert!(all.iter().any(|said| said == says), "{all:?}");
}

// --- What is said

#[test]
fn everybody_who_approved_is_named_once() {
    let bed = Bed::new("once");
    for (n, (who, day)) in [(EMILY, 15), (JOSH, 16), (EMILY, 17)].iter().enumerate() {
        let mut note = bed.note(&format!("Rule {n}"), &[TOTAL]);
        note.subject = Some(format!("rule.{n}"));
        bed.decide(*who, *day, note);
    }
    bed.branch("rework");
    bed.change(21);
    let both = [
        "--approved-by",
        "emilycarter",
        "--approved-by",
        "joshmiller",
    ];
    let comment = bed.comment(&both);
    let first = "<!-- crag check -->\n**Emily Carter and Josh Miller approved**\n\n";
    assert!(comment.starts_with(first), "{comment}");
    let half = ["--approved-by", "emilycarter"];
    assert_eq!(bed.says(&half), "Ask Josh Miller first");
    let comment = bed.comment(&half);
    assert_eq!(
        comment.matches("\n\nEmily Carter approved.\n").count(),
        2,
        "{comment}"
    );
}

/// GitHub takes no comment that is longer than 65,536 characters.
#[test]
fn a_comment_about_hundreds_of_files_is_one_github_takes() {
    let bed = Bed::new("long");
    let long = "a-folder-with-a-rather-long-name/another-one-that-is-long-too";
    let paths: Vec<String> = (0..700).map(|n| format!("{long}/file-{n}.ts")).collect();
    for (n, path) in paths.iter().enumerate() {
        bed.write(path, &format!("{n}\n"));
    }
    bed.git(16, &["checkout", "-q", "main"]);
    bed.commit(16);
    for (n, path) in paths.iter().enumerate() {
        let mut note = bed.note(&format!("Decision {n}"), &[path]);
        note.subject = Some(format!("s.{n}"));
        let id = bed.put(EMILY, micros(18), note, &[]);
        bed.mark(EMILY, 18, id, true);
    }
    bed.branch("rework");
    bed.write("docs/a.md", "a\n");
    let early = bed.commit(21);
    for path in &paths {
        bed.add_to(path, "x");
    }
    bed.commit(22);
    let approved = format!("emilycarter@{early}");
    let comment = bed.comment(&["--approved-by", &approved]);
    assert!(comment.len() < 60_000, "{}", comment.len());
    let says = "and 699 more files. Ask them to approve again.\n";
    assert_eq!(comment.matches(says).count(), 1, "{comment}");
}
