//! Who has answered, and what does not count as an answer: what whoever opened a pull
//! request can do by themselves, by chance or on purpose, and what other people did
//! without meaning it as one.

use super::*;

const APPROVED: &str = "1 decision reviewed by Emily Carter";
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
fn one_new_commit_does_not_make_an_answer_of_what_whoever_opened_it_saved() {
    let bed = Bed::decided("squash");
    let asked = OPENED_BY_JOSH;
    bed.change(21);
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.decide(JOSH, 23, bed.note("Add the tax at checkout", &[TOTAL]));
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.squash(26);
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
}

#[test]
fn one_new_commit_does_not_take_back_what_the_decider_answered() {
    let bed = Bed::decided("squash-answered");
    let asked = OPENED_BY_JOSH;
    bed.change(21);
    bed.decide(EMILY, 23, bed.note("Show prices before tax", &[TOTAL]));
    let replaced = "1 decision replaced by Emily Carter";
    assert_eq!(bed.says(&asked), replaced);
    bed.squash(26);
    assert_eq!(bed.says(&asked), replaced);
}

/// A commit was taken from a branch of long ago, and keeps the date it was written.
#[test]
fn a_commit_from_long_ago_does_not_bring_history_back() {
    let bed = Bed::new("old-commit");
    bed.decide(EMILY, 2, bed.note(TAX, &[TOTAL]));
    bed.decide(JOSH, 5, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.branch("rework");
    bed.change(21);
    let asked = OPENED_BY_JOSH;
    let own = "1 decision applies, made by Josh Miller";
    assert_eq!(bed.says(&asked), own);
    let written = |day: &str| {
        let date = format!("{day}T12:00:00Z");
        let amend = ["commit", "-q", "--amend", "--no-edit", "--date"];
        bed.git(21, &[&amend[..], &[&date]].concat());
        bed.says(&asked)
    };
    assert_eq!(written("2026-11-03"), own);
    // Work that takes some weeks is still one piece of work.
    assert_eq!(written("2026-12-03"), WAITS_FOR_EMILY);
}

/// Every date is the word of whoever signs. What a note is written over was there
/// before it.
#[test]
fn a_note_is_not_older_than_what_it_stands_over() {
    for entered in [None, Some(Late::Migration)] {
        let bed = Bed::decided("dated");
        bed.change(21);
        let asked = OPENED_BY_JOSH;
        let mut note = bed.note("Add the tax at checkout", &[TOTAL]);
        let day = match entered {
            None => 13,
            Some(_) => {
                note.entered = entered;
                note.saved_at = Some(micros(1));
                20
            }
        };
        bed.decide(JOSH, day, note);
        assert_eq!(bed.says(&asked), WAITS_FOR_EMILY, "{entered:?}");
    }
}

/// It passes, and whoever reads the pull request sees whose decision was there.
#[test]
fn a_change_with_a_decision_of_its_own_says_whose_it_took_the_place_of() {
    let bed = Bed::new("own-over");
    bed.decide(EMILY, 10, bed.note(TAX, &[TOTAL]));
    bed.decide(JOSH, 12, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.branch("rework");
    bed.change(21);
    let comment = bed.comment(&BY_JOSH);
    let says = "\n\nJosh Miller opened this change, so nobody else is asked. It took the place of \
                what Emily Carter decided on December 10, 2026.\n";
    assert!(comment.contains(says), "{comment}");
    let over = &bed.json(&BY_JOSH)["decisions"][0]["over"];
    assert_eq!(over["name"], "Emily Carter");
    assert_eq!(over["date"], "2026-12-10");
}

// --- Who said it

/// Sarah's agent notes what it did, on the subject of Emily's decision.
#[test]
fn a_note_of_somebody_else_does_not_answer_for_the_decider() {
    let bed = Bed::decided("by-the-way");
    bed.change(21);
    let sarah = "\n[people.sarahjones]\nname = 'Sarah Jones'\nwriters = ['sarah-laptop']\n";
    bed.settle(21, &format!("{PEOPLE}{sarah}"));
    let asked = OPENED_BY_JOSH;
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    let progress = "Looked at the tax total, tests pass";
    bed.decide(SARAH, 23, bed.note(progress, &[TOTAL]));
    let both = "Waiting for Sarah Jones and Emily Carter to review 2 decisions";
    assert_eq!(bed.says(&asked), both);
    let says = "Waiting for Emily Carter. Sarah Jones saved that something newer holds. Emily \
                Carter is still asked.\n";
    assert!(bed.comment(&asked).contains(says));
    // Where she may answer for Emily, that is what she did.
    let stands_in = format!("stand_in = ['sarahjones']\n{PEOPLE}{sarah}");
    bed.settle(23, &stands_in);
    let said = "1 decision replaced by Sarah Jones for Emily Carter";
    assert_eq!(bed.says(&asked), said);
}

/// The agent has a name of its own on GitHub, and signs on Josh's computer.
#[test]
fn a_change_an_agent_opened_does_not_answer_for_itself() {
    let bed = Bed::decided("agent");
    bed.change(21);
    let asked = ["--author", "acme-agent[bot]", "--opened", &noon(22)];
    assert_eq!(bed.says(&asked), WAITS_FOR_EMILY);
    bed.decide(
        JOSH,
        23,
        bed.note("Add the tax at checkout", &["docs/tax.md"]),
    );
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
    let waits = "Waiting for Sarah Jones to review 1 decision";
    let approved = ["--author", "mallory", "--approved-by", "sarahjones"];
    assert_eq!(bed.says(&approved), waits);
    assert_eq!(bed.says(&["--author", "sarahjones"]), waits);
    let comment = bed.comment(&approved);
    let says = "\n\nSarah Jones has left the team. Nobody is named to answer instead. Name \
                somebody under stand\\_in in .crag/check.toml.\n\nNobody can answer yet.\n";
    assert!(comment.contains(says), "{comment}");
    assert!(!comment.contains("This check passes when"), "{comment}");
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
    let value = bed.json(&[]);
    assert_eq!(value["says"], WAITS_FOR_EMILY);
    let file = bed.export();
    assert_eq!(bed.says(&["--record", &file]), WAITS_FOR_EMILY);
    // The same goes for whoever made the decision and opened the change.
    let own = "1 decision applies, made by Emily Carter";
    let by_emily = ["--author", "emilycarter"];
    assert_eq!(
        bed.says(&[&["--record", &file], &by_emily[..]].concat()),
        own
    );
    let shown = bed.json(&by_emily)["decisions"].as_array().unwrap().clone();
    let signed: Vec<_> = shown.iter().filter(|one| one["signed"] == "yes").collect();
    assert_eq!(
        (&signed[0]["words"], &signed[0]["state"]),
        (&TAX.into(), &"own".into())
    );
}

/// Any writer can delete any note, and with the words goes what it was about.
#[test]
fn a_decision_that_was_deleted_by_whoever_it_holds_back_still_does() {
    let bed = Bed::new("deleted");
    let id = bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
    bed.branch("rework");
    let sha = bed.change(21);
    assert_eq!(bed.says(&BY_JOSH), WAITS_FOR_EMILY);
    record::delete(&bed.conn, &installed(JOSH), id).unwrap();
    assert_eq!(bed.says(&BY_JOSH), WAITS_FOR_EMILY);
    let comment = bed.comment(&BY_JOSH);
    let start = "<!-- crag check -->\nA note of your team was deleted since this pull request \
                 began.\n\n> **Emily Carter**, December 18, 2026. Deleted\n\nJosh Miller deleted it \
                 on ";
    assert!(comment.starts_with(start), "{comment}");
    let end = ", after this change began. crag cannot tell any more what it was about.\n\nThis \
               check passes when Emily Carter approves the change.\n";
    assert!(comment.ends_with(end), "{comment}");
    let (text, _) = bed.run(&BY_JOSH);
    assert!(text.contains("  A note that was deleted\n  Emily Carter, December 18, 2026. Deleted"));
    let approved = format!("emilycarter@{sha}");
    let approved = [&BY_JOSH[..], &["--approved-by", &approved]].concat();
    assert_eq!(bed.says(&approved), APPROVED);
    let file = bed.export();
    let there = [&BY_JOSH[..], &["--record", &file]].concat();
    assert_eq!(bed.says(&there), WAITS_FOR_EMILY);
    // Nobody else has a reason to be asked about it.
    let other = ["--author", "ashleybrown"];
    assert_eq!(bed.says(&other), "No decision applies");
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
    let says = "crag could not read your team's decisions.
The record is not complete. 1 entry \
                waits for others that are missing, and a decision can be among them. Have everybody \
                who writes in the core run crag core sync.
";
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
    let last = "\nEmily Carter and Josh Miller approved the change, so this check passes.\n";
    assert!(comment.ends_with(last), "{comment}");

    // Where nothing is held back, one approval is not why it passes.
    let comment = bed.comment(&["--approved-by", "emilycarter", "--warn"]);
    assert!(
        comment.ends_with("\nEmily Carter approved the change.\n"),
        "{comment}"
    );
    assert!(
        comment.contains("\n\nJosh Miller has not answered.\n"),
        "{comment}"
    );
    let says = bed.says(&["--approved-by", "emilycarter", "--warn"]);
    assert_eq!(says, "3 decisions apply, 2 reviewed by Emily Carter");
}

/// GitHub takes no comment that is longer than 65,536 characters.
#[test]
fn a_comment_about_hundreds_of_decided_files_is_one_github_takes() {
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
        bed.put(EMILY, micros(18), note, &[]);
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
