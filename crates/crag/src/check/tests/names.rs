//! Which files a change touches, whatever they were called and however the change came
//! to be. When one is missed the check passes without a word, so every way there is to
//! lose a file has a test here.

#[cfg(unix)]
use super::hub::{green, red, Hub, REPO};
use super::*;

impl Bed {
    fn head(&self) -> String {
        self.git(1, &["rev-parse", "HEAD"])
    }

    /// A note about a file as it is in the commit that is checked out.
    fn note_here(&self, path: &str) -> Note {
        let mut note = self.note(TAX, &[path]);
        note.files[0].commit = Some(self.head());
        note.files[0].sha256 = Some("cd".repeat(32));
        note
    }

    fn write_lines(&self, path: &str, lines: std::ops::Range<usize>) {
        let text: String = lines.map(|n| format!("line {n}\n")).collect();
        self.write(path, &text);
    }

    /// Adds a file on a branch, about which Emily wants to be asked.
    fn decided_on_a_branch(&self, path: &str) {
        self.git(15, &["checkout", "-q", "-b", "feature"]);
        self.write_lines(path, 200..240);
        self.commit(15);
        self.decide(EMILY, 15, self.note_here(path));
    }

    fn remarks(&self, more: &[&str]) -> Vec<String> {
        let remarks = self.json(more)["remarks"].clone();
        serde_json::from_value(remarks).unwrap()
    }
}

// --- Files that were renamed

/// The folder and every file in it are changed at once, and git has a limit for how
/// many it compares.
#[test]
fn a_file_is_followed_through_a_commit_that_moves_a_big_folder() {
    let bed = Bed::new("big-move");
    for n in 0..1100 {
        let text: String = (0..30).map(|l| format!("part {n} line {l}\n")).collect();
        bed.write(&format!("src/part{n}/index.ts"), &text);
    }
    bed.commit(15);
    bed.decide(EMILY, 16, bed.note(TAX, &["src/part7/index.ts"]));
    bed.git(17, &["mv", "src", "app"]);
    for n in 0..1100 {
        bed.add_to(&format!("app/part{n}/index.ts"), "import moved");
    }
    bed.commit(17);
    bed.branch("rework");
    bed.add_to("app/part7/index.ts", "changed");
    bed.commit(21);
    assert_eq!(bed.says(&[]), WAITS_FOR_EMILY);
}

/// Beyond the limit of this program too, it says that it cannot tell.
#[test]
fn a_commit_that_moves_more_than_git_compares_is_not_passed_over_in_silence() {
    let bed = Bed::new("huge-move");
    for n in 0..5001 {
        bed.write(&format!("src/{}/{n}.ts", n % 50), &format!("{n}\n"));
    }
    bed.commit(15);
    bed.decide(EMILY, 16, bed.note(TAX, &["src/7/7.ts"]));
    bed.git(17, &["mv", "src", "app"]);
    for n in 0..5001 {
        bed.add_to(&format!("app/{}/{n}.ts", n % 50), &format!("moved {n}"));
    }
    bed.commit(17);
    bed.branch("rework");
    bed.add_to("app/7/7.ts", "changed");
    bed.commit(21);
    let says = "crag cannot tell what became of src/7/7.ts, which a note names. If it has \
                another name by now, save the note again with that name.";
    assert_eq!(bed.remarks(&[]), [says]);
}

/// Whoever moves a file away and back leaves it as it was, and the change says nothing of
/// it. What anybody does to the file later is still asked about.
#[test]
fn a_file_that_was_moved_away_and_back_is_still_asked_about() {
    for (tag, was_renamed) in [("away", false), ("away-renamed", true)] {
        let bed = Bed::new(tag);
        bed.decide(EMILY, 15, bed.note_here(TOTAL));
        let mut name = TOTAL;
        if was_renamed {
            name = "src/total.ts";
            bed.git(16, &["mv", TOTAL, name]);
            bed.commit(16);
        }
        // With a copy that stays there for a while, or one that is never taken away.
        for (away, stays) in [("src/x.ts", false), ("src/y.ts", true)] {
            bed.git(17, &["mv", name, away]);
            bed.commit(17);
            if stays {
                std::fs::copy(bed.repo().join(away), bed.repo().join(name)).unwrap();
            } else {
                bed.git(18, &["mv", away, name]);
            }
            bed.commit(18);
            bed.branch(&format!("rework-{stays}"));
            bed.add_to(name, "changed");
            bed.commit(21);
            assert_eq!(bed.says(&[]), WAITS_FOR_EMILY, "{tag} {stays}");
            bed.git(21, &["checkout", "-q", "main"]);
        }
    }
}

/// One commit adds a copy and the next takes the first away. Neither renames a file.
#[test]
fn a_file_that_was_moved_in_two_steps_is_followed() {
    let bed = Bed::new("two-steps");
    bed.decide(EMILY, 15, bed.note_here(TOTAL));
    bed.git(16, &["branch", "-q", "old"]);
    let new = "src/new.ts";
    std::fs::copy(bed.repo().join(TOTAL), bed.repo().join(new)).unwrap();
    bed.commit(16);
    bed.git(17, &["rm", "-q", TOTAL]);
    bed.commit(17);
    bed.branch("rework");
    bed.add_to(new, "changed");
    bed.commit(21);
    assert_eq!(bed.files(), [file(new, TOTAL, "modified")]);
    assert_eq!(bed.says(&[]), WAITS_FOR_EMILY);

    // A mark on the new name, and a branch from before that changes the old one. Merging
    // it changes the new file.
    let bed = Bed::new("two-steps-old");
    let before = bed.head();
    std::fs::copy(bed.repo().join(TOTAL), bed.repo().join(new)).unwrap();
    bed.commit(16);
    bed.git(17, &["rm", "-q", TOTAL]);
    bed.commit(17);
    bed.decide(EMILY, 18, bed.note_here(new));
    bed.git(20, &["checkout", "-q", "-b", "rework", &before]);
    bed.change(21);
    assert_eq!(bed.says(&[]), WAITS_FOR_EMILY);
}

/// Something is left under the old name, so that old imports still work.
#[test]
fn a_file_that_left_a_stub_behind_is_still_the_same_file() {
    let bed = Bed::new("stub");
    bed.decide(EMILY, 15, bed.note(TAX, &[TOTAL]));
    bed.git(16, &["mv", TOTAL, "src/total.ts"]);
    bed.commit(16);
    bed.write(TOTAL, "export * from '../total';\n");
    bed.commit(17);
    let changed = |branch: &str| {
        bed.git(20, &["checkout", "-q", "-b", branch, "main"]);
        bed.add_to("src/total.ts", "changed");
        bed.commit(21);
        assert_eq!(bed.files(), [file("src/total.ts", TOTAL, "modified")]);
        bed.git(21, &["checkout", "-q", "main"]);
    };
    changed("while-it-is-there");
    bed.git(18, &["rm", "-q", TOTAL]);
    bed.commit(18);
    changed("once-it-is-gone");
}

/// Main renames a folder while a branch adds a file to it, and git suggests where the
/// file should go. No commit but the one that merges ever moved it.
#[test]
fn a_file_that_was_moved_by_a_merge_is_followed() {
    let bed = Bed::new("moved-by-merge");
    bed.decided_on_a_branch("src/checkout/tax.ts");
    bed.git(16, &["checkout", "-q", "main"]);
    bed.git(16, &["mv", "src/checkout", "lib"]);
    bed.commit(16);
    bed.git(17, &["checkout", "-q", "feature"]);
    bed.git(
        17,
        &[
            "merge",
            "-q",
            "--no-ff",
            "--no-commit",
            "-s",
            "ours",
            "main",
        ],
    );
    bed.git(17, &["mv", "src/checkout", "lib"]);
    bed.git(17, &["commit", "-q", "-m", "merge"]);
    bed.git(18, &["checkout", "-q", "main"]);
    bed.git(18, &["merge", "-q", "--no-ff", "-m", "feature", "feature"]);
    bed.branch("rework");
    bed.add_to("lib/tax.ts", "changed");
    bed.commit(21);
    let now = [file("lib/tax.ts", "src/checkout/tax.ts", "modified")];
    assert_eq!(bed.files(), now);
}

/// The branch was merged as one commit, so main never had the old name.
#[test]
fn a_file_that_was_renamed_before_a_squash_is_followed_or_named_as_lost() {
    let bed = Bed::new("squashed");
    bed.decided_on_a_branch("src/checkout/tax.ts");
    bed.git(16, &["mv", "src/checkout/tax.ts", "src/checkout/vat.ts"]);
    bed.commit(16);
    bed.git(17, &["checkout", "-q", "main"]);
    bed.git(17, &["merge", "-q", "--squash", "feature"]);
    bed.git(17, &["commit", "-q", "-m", "feature (#1)"]);
    bed.branch("rework");
    bed.add_to("src/checkout/vat.ts", "changed");
    bed.commit(21);
    let now = [file(
        "src/checkout/vat.ts",
        "src/checkout/tax.ts",
        "modified",
    )];
    assert_eq!(bed.files(), now);

    // A copy that never had the branch.
    bed.git(21, &["branch", "-q", "-D", "feature"]);
    let url = format!("file://{}", crag_core::paths::slash(bed.repo()));
    let copy = crag_core::paths::slash(bed.dir.join("copy"));
    bed.git(21, &["clone", "-q", "--no-local", &url, &copy]);
    let value = bed.json(&["--repo", &copy, "--base", "origin/main"]);
    assert_eq!(value["says"], NONE);
    let says = "crag cannot tell what became of src/checkout/tax.ts, which a note names. If it \
                has another name by now, save the note again with that name.";
    assert_eq!(value["remarks"], serde_json::json!([says]));
}

/// A disk that does not tell `Src` from `src` gives a note a name git does not have.
#[test]
fn a_name_in_another_case_is_the_file_git_has() {
    let bed = Bed::new("case");
    let mut note = bed.note_here(TOTAL);
    note.files[0].path = "Src/Checkout/Total.ts".into();
    bed.decide(EMILY, 18, note);
    bed.branch("rework");
    bed.change(21);
    let now = [file(TOTAL, "Src/Checkout/Total.ts", "modified")];
    assert_eq!(bed.files(), now);
}

// --- What a change is

/// There are two commits it could have begun at, and against one of them the file did
/// not change. Merging it changes the file all the same.
#[test]
fn a_change_with_two_beginnings_is_compared_with_both() {
    let bed = Bed::new("criss-cross");
    bed.git(15, &["checkout", "-q", "-b", "fix"]);
    bed.add_to(TOTAL, "Emily's fix");
    let fix = bed.commit(15);
    bed.git(16, &["checkout", "-q", "main"]);
    bed.add_to("src/other.ts", "meanwhile");
    let before = bed.commit(16);
    bed.git(17, &["merge", "-q", "--no-ff", "-m", "Emily's fix", "fix"]);
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));

    // The same two are merged, and the old file is kept.
    let merge = |branch: &str| {
        bed.git(21, &["checkout", "-q", "-b", branch, &before]);
        bed.git(21, &["merge", "-q", "--no-ff", "--no-commit", &fix]);
    };
    merge("rework");
    bed.git(21, &["checkout", &before, "--", TOTAL]);
    bed.git(21, &["commit", "-q", "-m", "merge"]);
    bed.write("docs/a.md", "a harmless page\n");
    bed.commit(21);
    let bases = bed.git(1, &["merge-base", "--all", "main", "HEAD"]);
    assert_eq!(bases.lines().count(), 2);
    assert_eq!(bed.files(), [file(TOTAL, "", "modified")]);
    // An approval of that version is one of both files.
    let approved = format!("emilycarter@{}", bed.head());
    assert_eq!(bed.says(&["--approved-by", &approved]), APPROVED);

    // One that takes both sides as they are changes nothing of either.
    merge("honest");
    bed.git(21, &["commit", "-q", "-m", "merge"]);
    bed.write("docs/a.md", "a harmless page\n");
    bed.commit(21);
    assert_eq!(bed.says(&[]), NONE);
}

/// A path is called like the lines git writes about paths, and like a flag.
#[test]
#[cfg(unix)]
fn a_path_that_looks_like_what_git_says_is_a_path() {
    let hub = Hub::decided("hub-odd-path");
    let ran = hub.bed.dir.join("ran");
    let script = hub.bed.dir.join("run.sh");
    let text = format!("#!/bin/sh\ntouch {}\n", ran.display());
    std::fs::write(&script, text).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&script, mode).unwrap();
    hub.on_main(20, |bed| {
        bed.git(20, &["rm", "-q", "src/other.ts"]);
        bed.write(":1 1 1 nothing A", "x\n");
        let flag = format!(":1 1 1 --upload-pack={} A", script.display());
        bed.write(&flag, "y\n");
        bed.write("\u{1}ab 12", "z\n");
    });
    let mut note = hub.bed.note("About the other", &["src/other.ts"]);
    note.subject = Some("other".into());
    hub.decide(EMILY, 19, note);
    hub.bed.write("docs/a.md", "a\n");
    let sha = hub.bed.commit(21);
    hub.pull(3, "sarahjones", REPO);
    let said = hub.opened(3);
    assert_eq!(hub.says(&sha), green(NONE), "{}", said.log);
    let sha = hub.bed.change(21);
    hub.pull(3, "sarahjones", REPO);
    hub.opened(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert!(!ran.exists(), "a name was run");
}

/// Somebody adds a detail to a note and names no file.
#[test]
fn a_newer_note_without_files_is_about_the_same_files() {
    let bed = Bed::new("no-files");
    bed.decide(EMILY, 10, bed.note(TAX, &[TOTAL]));
    let more = "Prices include tax, and shipping too";
    bed.save(EMILY, 12, bed.note(more, &[]));
    bed.branch("rework");
    bed.change(21);
    let value = bed.json(&[]);
    assert_eq!(value["says"], WAITS_FOR_EMILY);
    let newer = &value["asks"][0]["notes"][1];
    assert_eq!(newer["words"], more);
    assert_eq!(newer["files_from_earlier_note"], true);
    let (comment, _) = bed.run(&["--head", "HEAD", "--markdown"]);
    let says = "\n\nIt names no file. The note before it on the same subject does.\n";
    assert!(comment.contains(says), "{comment}");
    let file = bed.export();
    assert_eq!(bed.says(&["--record", &file]), WAITS_FOR_EMILY);
    // One she asks about that names another file has said what she means.
    bed.decide(
        EMILY,
        13,
        bed.note("Prices are in the shop", &["docs/a.md"]),
    );
    assert_eq!(bed.says(&[]), NONE);
}
