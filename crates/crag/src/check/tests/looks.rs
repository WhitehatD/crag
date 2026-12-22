//! When a pull request is looked at again, who is asked to look, and what a person who
//! opened it can do about either.

use super::hub::{green, red, Hub, Ran, APP, REPO};
use super::*;
use serde_json::json;

const FORK: &str = "mallory/shop";

impl Hub {
    /// Who was asked for a review by this run, by how often.
    fn asked(ran: &Ran) -> usize {
        let is_ask = |write: &&String| write.ends_with("/requested_reviewers");
        ran.writes.iter().filter(is_ask).count()
    }
}

// --- What passed once

/// A status belongs to a commit, and not to where the commit goes.
#[test]
fn a_pull_request_that_goes_elsewhere_now_is_looked_at_again() {
    let hub = Hub::decided("hub-retarget");
    hub.bed.change(21);
    hub.push("HEAD", "refs/heads/josh-tax");
    hub.bed.add_to("src/other.ts", "harmless");
    let sha = hub.bed.commit(21);
    hub.pull(3, "mallory", FORK);
    let into = |branch: &str| {
        hub.change_pull(3, |pull| pull["base"]["ref"] = branch.into());
    };
    // A branch that wants this check itself, as one every release starts from does.
    hub.github.lock().unwrap().ruled = vec!["josh-tax"];
    into("josh-tax");
    hub.opened(3);
    assert_eq!(hub.says(&sha), green(NONE));
    into("main");
    hub.told(3, "edited");
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    // Also when nobody was told.
    into("josh-tax");
    hub.told(3, "edited");
    assert_eq!(hub.says(&sha), green(NONE));
    into("main");
    hub.scheduled();
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
}

/// Josh puts the change on a branch of his own first. A pull request into that shows one
/// harmless file, and a green answer to it would be there for main as well before crag has
/// looked at that.
#[test]
fn a_commit_is_not_green_for_main_because_it_passed_somewhere_else() {
    let mut hub = Hub::decided("hub-detour");
    hub.has_app = true;
    hub.bed.change(21);
    hub.push("HEAD", "refs/heads/josh/base");
    hub.bed.add_to("src/other.ts", "harmless");
    let sha = hub.bed.commit(21);
    hub.pull(3, "joshmiller", REPO);
    hub.change_pull(3, |pull| pull["base"]["ref"] = "josh/base".into());
    hub.review(3, "emilycarter", "APPROVED", &sha);
    let ran = hub.opened(3);
    let says = "Ask Emily Carter before this goes into main";
    assert_eq!(
        hub.says(&sha),
        ("pending".into(), says.into()),
        "{}",
        ran.log
    );
    assert!(ran.outputs.starts_with("state=passed\n"), "{}", ran.outputs);
    assert_eq!(
        Hub::asked(&ran),
        0,
        "nobody is asked to look at what is not there"
    );
    let [(_, comment)] = &hub.comments_of(APP, 3)[..] else {
        panic!("{:?}", hub.comments_of(APP, 3))
    };
    let tells = format!(
        "\nThis passes where it goes now. Together with what is in `josh/base` already, it also \
         changes `{TOTAL}` in `main`, and Emily Carter asked to be asked before that changes. A \
         commit has one answer on GitHub, wherever it goes. So this one stays open, and is asked \
         about in a pull request into `main`.\n"
    );
    assert!(comment.ends_with(&tells), "{comment}");
    // Looking again changes nothing, and she is asked once it goes to main.
    assert_eq!(hub.scheduled().writes, [] as [&str; 0]);
    hub.pull(4, "joshmiller", REPO);
    assert_eq!(hub.says(&sha).0, "pending", "before crag has looked");
    hub.change_pull(3, |pull| pull["state"] = "closed".into());
    let ran = hub.opened(4);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert_eq!(Hub::asked(&ran), 1);

    // Once main has it, there is nothing left to ask about.
    hub.change_pull(3, |pull| pull["state"] = "open".into());
    hub.change_pull(4, |pull| pull["state"] = "closed".into());
    hub.push("HEAD~1", "refs/heads/main");
    hub.told(4, "closed");
    assert_eq!(hub.says(&sha), green(NONE));
}

/// What is in such a branch passed this check to get there. So it is not asked about once
/// more in every pull request into it.
#[test]
fn a_branch_that_wants_the_check_itself_has_its_own_answer() {
    let hub = Hub::decided("hub-develop");
    hub.bed.change(21);
    hub.push("HEAD", "refs/heads/develop");
    hub.bed.add_to("src/other.ts", "harmless");
    let sha = hub.bed.commit(21);
    hub.pull(3, "joshmiller", REPO);
    hub.change_pull(3, |pull| pull["base"]["ref"] = "develop".into());
    hub.opened(3);
    assert_eq!(hub.says(&sha).0, "pending");
    for is_old in [false, true] {
        let mut github = hub.github.lock().unwrap();
        (github.ruled, github.protected) = match is_old {
            false => (vec!["develop"], vec![]),
            true => (vec![], vec!["develop"]),
        };
        github.statuses.clear();
        drop(github);
        hub.opened(3);
        assert_eq!(hub.says(&sha), green(NONE), "{is_old}");
    }
    // GitHub does not say. Then nothing is taken for granted.
    let mut github = hub.github.lock().unwrap();
    github.refuses = vec![
        ("GET /repos/acme/shop/rules", 403, 1),
        ("/branches/", 404, 1),
    ];
    drop(github);
    hub.opened(3);
    assert_eq!(hub.says(&sha).0, "pending");
}

/// Whoever may push to her branch can put a change there, and nobody can approve what they
/// opened themselves.
#[test]
fn commits_of_somebody_else_in_her_pull_request_are_named() {
    let hub = Hub::decided("hub-hers");
    let sha = hub.bed.change(21);
    hub.pull(3, "emilycarter", REPO);
    let wrote = |who: Vec<&'static str>| hub.github.lock().unwrap().wrote.insert(3, who);
    wrote(vec!["emilycarter"]);
    hub.opened(3);
    assert_eq!(hub.says(&sha), green("Emily Carter opened this"));
    wrote(vec!["emilycarter", "joshmiller"]);
    hub.opened(3);
    let says = "Emily Carter opened this, with commits by Josh Miller";
    assert_eq!(hub.says(&sha), green(says));
    let comment = hub.comment(3);
    let says = "\n\nEmily Carter opened this pull request, so nobody else is asked. It also has \
                commits by Josh Miller.\n";
    assert!(comment.contains(says), "{comment}");
}

/// After it is merged another account answers for her. That is worth a word where people
/// look, also when no note is about it.
#[test]
fn a_change_of_who_answers_for_whom_is_said_in_a_comment() {
    let hub = Hub::decided("hub-names-change");
    let other = PEOPLE.replace("[people.emilycarter]", "[people.joshs-friend]");
    hub.bed.write(SETTINGS, &other);
    let sha = hub.bed.commit(21);
    for is_private in [true, false] {
        hub.pull(3, "joshmiller", REPO);
        hub.change_pull(3, |pull| {
            pull["base"]["repo"]["private"] = is_private.into()
        });
        hub.opened(3);
        assert_eq!(hub.says(&sha), green(NONE));
        let comment = format!(
            "<!-- crag check -->\n{NONE}.\n\nThis change also edits .crag/check.toml. What it says \
             there counts once it is merged. That file says who answers for whom.\n"
        );
        assert_eq!(hub.comment(3), comment);
        hub.github.lock().unwrap().comments.clear();
    }
}

/// The pull request changes the workflow that says that somebody reviewed it.
#[test]
fn an_approval_that_was_taken_back_is_found_out() {
    let hub = Hub::decided("hub-withdrawn");
    let sha = hub.bed.change(21);
    hub.pull(3, "mallory", FORK);
    hub.review(3, "emilycarter", "APPROVED", &sha);
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), green(APPROVED));
    hub.review(3, "emilycarter", "CHANGES_REQUESTED", &sha);
    hub.scheduled();
    assert_eq!(hub.says(&sha), red("Emily Carter asked for changes"));
    let comment = hub.comment(3);
    assert!(
        comment.contains("\n**Emily Carter asked for changes**\n"),
        "{comment}"
    );
    let says = "\n\nIt waits until Emily Carter approves this pull request or no longer asks.\n";
    assert!(comment.contains(says), "{comment}");
}

/// A run for a review can name nothing but the branch, and two have one of that name.
#[test]
fn every_pull_request_a_run_can_be_about_is_looked_at() {
    let hub = Hub::decided("hub-same-name");
    let sha = hub.bed.change(21);
    hub.pull(3, "mallory", FORK);
    hub.review(3, "emilycarter", "APPROVED", &sha);
    hub.reviewed(3);
    hub.bed.git(21, &["checkout", "-q", "-b", "other", "main"]);
    hub.bed.add_to("src/other.ts", "x");
    hub.bed.commit(21);
    hub.pull(4, "sarahjones", REPO);
    hub.review(3, "emilycarter", "CHANGES_REQUESTED", &sha);
    let run = json!({
        "event": "pull_request_review", "head_sha": "ab".repeat(20), "head_branch": "rework",
        "head_repository": { "full_name": REPO }, "pull_requests": [],
    });
    hub.run("workflow_run", json!({ "workflow_run": run }));
    assert_eq!(hub.says(&sha).0, "failure");
}

/// Every look works out what is true now.
#[test]
fn whoever_asks_after_a_pull_request_passed_is_waited_for() {
    let hub = Hub::decided("hub-later");
    hub.bed.add_to("src/other.ts", "changed");
    let sha = hub.bed.commit(21);
    hub.pull(3, "joshmiller", REPO);
    hub.opened(3);
    assert_eq!(hub.says(&sha), green(NONE));
    let mut later = hub.bed.note("Round at the end", &["src/other.ts"]);
    later.subject = Some("rounding".into());
    hub.decide(EMILY, 23, later);
    hub.scheduled();
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert!(hub.comment(3).contains("Round at the end"));
}

/// While the server is away nothing is known, and that is no reason to hold back what
/// passed.
#[test]
fn a_scheduled_look_without_the_record_leaves_what_passed() {
    let mut hub = Hub::decided("hub-away");
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.review(3, "emilycarter", "APPROVED", &sha);
    hub.reviewed(3);
    let key = std::mem::take(&mut hub.key);
    let ran = hub.scheduled();
    assert_eq!((ran.code, ran.writes.len()), (2, 0), "{}", ran.log);
    assert_eq!(hub.says(&sha), green(APPROVED));
    hub.key = key;
    assert_eq!(hub.scheduled().writes, [] as [&str; 0]);
}

/// A stranger opens another pull request from the same commit, and both have one
/// status.
#[test]
fn a_pull_request_is_free_again_once_the_other_one_of_its_commit_is_closed() {
    let hub = Hub::decided("hub-closed");
    let sha = hub.bed.change(21);
    hub.pull(5, "joshmiller", REPO);
    hub.review(5, "emilycarter", "APPROVED", &sha);
    hub.reviewed(5);
    hub.pull(6, "mallory", FORK);
    hub.opened(6);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    hub.change_pull(6, |pull| pull["state"] = "closed".into());
    hub.told(6, "closed");
    assert_eq!(hub.says(&sha), green(APPROVED));

    // Or once it has another commit.
    hub.change_pull(6, |pull| pull["state"] = "open".into());
    hub.told(6, "reopened");
    assert_eq!(hub.says(&sha).0, "failure");
    let pushed = {
        hub.bed.git(21, &["checkout", "-q", "-b", "theirs"]);
        hub.bed.change(22);
        hub.pull(6, "mallory", FORK)
    };
    let pull = hub.github.lock().unwrap().pulls[&6].clone();
    let event = json!({ "action": "synchronize", "before": sha, "pull_request": pull });
    hub.run("pull_request_target", event);
    assert_eq!(hub.says(&sha), green(APPROVED));
    assert_eq!(hub.says(&pushed).0, "failure");
}

// --- Who is asked to look

/// She hears of it, once.
#[test]
fn whoever_wants_to_be_asked_is_asked_for_a_review() {
    let hub = Hub::decided("hub-asked");
    let first = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let ran = hub.opened(3);
    assert_eq!(Hub::asked(&ran), 1, "{:?}", ran.writes);
    assert!(ran.log.contains("emilycarter was asked for a review."));
    let asked = hub.github.lock().unwrap().pulls[&3]["requested_reviewers"].clone();
    assert_eq!(asked[0]["login"], "emilycarter");
    // Somebody takes the request back. It is theirs to do.
    hub.change_pull(3, |pull| pull["requested_reviewers"] = json!([]));
    hub.bed.write("docs/a.md", "a\n");
    hub.bed.commit(21);
    hub.pull(3, "joshmiller", REPO);
    assert_eq!(Hub::asked(&hub.opened(3)), 0);

    // She looks, and then the file is changed again.
    hub.review(3, "emilycarter", "APPROVED", &first);
    assert_eq!(Hub::asked(&hub.reviewed(3)), 0);
    let sha = hub.bed.change(22);
    hub.pull(3, "joshmiller", REPO);
    assert_eq!(Hub::asked(&hub.opened(3)), 1);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    let says = "Emily Carter approved an earlier version of src/checkout/total.ts. Ask them to \
                approve again.";
    assert!(hub.comment(3).contains(says), "{}", hub.comment(3));
    assert_eq!(Hub::asked(&hub.opened(3)), 0);
    // Once she asked for changes, it is somebody else's turn.
    hub.review(3, "emilycarter", "CHANGES_REQUESTED", &sha);
    assert_eq!(Hub::asked(&hub.reviewed(3)), 0);
}

#[test]
fn nobody_is_asked_about_a_draft() {
    let hub = Hub::decided("hub-draft");
    hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.change_pull(3, |pull| pull["draft"] = true.into());
    assert_eq!(Hub::asked(&hub.opened(3)), 0);
    hub.change_pull(3, |pull| pull["draft"] = false.into());
    assert_eq!(Hub::asked(&hub.told(3, "ready_for_review")), 1);
}

/// GitHub asks nobody who does not work on the repository. Then the comment calls her.
#[test]
fn whoever_github_does_not_ask_is_called_in_the_comment() {
    let hub = Hub::decided("hub-called");
    hub.github.lock().unwrap().readers = vec!["emilycarter"];
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.opened(3);
    let comment = hub.comment(3);
    let says = "\n@emilycarter, this pull request waits for you.\n";
    assert_eq!(comment.matches(says).count(), 1, "{comment}");
    assert_eq!(hub.opened(3).writes, [] as [&str; 0]);
    // She can see it, and that is enough where not everybody can.
    hub.review(3, "emilycarter", "APPROVED", &sha);
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), green(APPROVED));
    assert!(!hub.comment(3).contains('@'), "{}", hub.comment(3));
}

/// A name in a note, a branch or a file calls nobody.
#[test]
fn nobody_is_called_but_those_the_settings_name() {
    let hub = Hub::new(Bed::new("hub-names"));
    let note = hub.bed.note("@mallory said so", &[TOTAL]);
    hub.decide(SARAH, 18, note);
    hub.bed.branch("rework");
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let ran = hub.opened(3);
    assert_eq!(Hub::asked(&ran), 0);
    let says = "Ask sarah-laptop first. crag does not know who that is on GitHub";
    assert_eq!(hub.says(&sha), red(says));
    let log = format!(
        "Pull request #3. {says}. crag does not know who sarah-laptop is on GitHub. Add them to \
         .crag/check.toml.\n"
    );
    assert_eq!(ran.log, log);
    let comment = hub.comment(3);
    assert!(!comment.replace("@&#8203;", "").contains('@'), "{comment}");
}

// --- Whose word counts

/// In a public repository anybody can approve, also somebody who left, and whoever
/// takes over a name that was given up.
#[test]
fn an_approval_of_somebody_without_access_does_not_count() {
    let hub = Hub::decided("hub-stranger");
    let sha = hub.bed.change(21);
    hub.pull(3, "mallory", FORK);
    hub.github.lock().unwrap().strangers = vec!["emilycarter"];
    hub.review(3, "emilycarter", "APPROVED", &sha);
    for is_private in [true, false] {
        hub.change_pull(3, |pull| {
            pull["base"]["repo"]["private"] = is_private.into()
        });
        hub.reviewed(3);
        assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY), "{is_private}");
        let says = "Emily Carter approved, but may not write in this repository. So that does not \
                    count.";
        assert!(hub.comment(3).contains(says), "{}", hub.comment(3));
    }
    // Who can only look counts where only the team can.
    let mut github = hub.github.lock().unwrap();
    (github.strangers, github.readers) = (Vec::new(), vec!["emilycarter"]);
    drop(github);
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    hub.change_pull(3, |pull| pull["base"]["repo"]["private"] = true.into());
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), green(APPROVED));
}

/// She was shown what it changes there, and that is something else here.
#[test]
fn an_approval_from_when_it_went_elsewhere_does_not_count() {
    let hub = Hub::decided("hub-elsewhere");
    let sha = hub.bed.change(21);
    hub.pull(3, "mallory", FORK);
    hub.review(3, "emilycarter", "APPROVED", &sha);
    let moved = noon(23);
    hub.github.lock().unwrap().retargeted.insert(3, moved);
    hub.told(3, "edited");
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    let says = "Emily Carter approved when this change went into another branch. Ask them to \
                approve again.";
    assert!(hub.comment(3).contains(says), "{}", hub.comment(3));
    hub.today(24);
    hub.review(3, "emilycarter", "APPROVED", &sha);
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), green(APPROVED));
}

/// A bot opens it with Josh's commits, and he may answer for Emily.
#[test]
fn nobody_stands_in_for_a_change_with_their_own_commits() {
    let hub = Hub::decided("hub-own-commits");
    let settings = format!("stand_in = ['joshmiller']\n{PEOPLE}");
    hub.on_main(20, |bed| bed.write(SETTINGS, &settings));
    let sha = hub.bed.change(21);
    hub.pull(3, "release-bot[bot]", REPO);
    // More than one page of commits, and his are on the last.
    let all = vec!["emilycarter", "sarahjones", "claude", "JoshMiller"];
    hub.github.lock().unwrap().wrote.insert(3, all);
    hub.review(3, "joshmiller", "APPROVED", &sha);
    hub.reviewed(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    hub.github
        .lock()
        .unwrap()
        .wrote
        .insert(3, vec!["sarahjones"]);
    hub.reviewed(3);
    let passes = "Josh Miller approved for Emily Carter";
    assert_eq!(hub.says(&sha), green(passes));
}

#[test]
fn an_approval_of_somebody_else_never_stops_the_check() {
    let hub = Hub::decided("hub-old-approval");
    hub.bed.git(21, &["checkout", "-q", "--orphan", "old"]);
    let old = hub.bed.commit(21);
    hub.push("old", "refs/heads/old");
    hub.bed.git(21, &["checkout", "-q", "rework"]);
    let sha = hub.bed.change(22);
    hub.pull(9, "sarahjones", REPO);
    hub.review(9, "ashleybrown", "APPROVED", &old);
    hub.review(9, "emilycarter", "APPROVED", &sha);
    hub.reviewed(9);
    assert_eq!(hub.says(&sha), green(APPROVED));
}

/// The branch is squashed after Josh's agent saved a note of its own.
#[test]
fn a_pull_request_that_waits_does_not_pass_by_a_new_commit() {
    let hub = Hub::decided("hub-squash");
    let first = hub.bed.change(21);
    hub.pull(214, "joshmiller", REPO);
    hub.opened(214);
    assert_eq!(hub.says(&first), red(WAITS_FOR_EMILY));
    let own = hub.bed.note("Add the tax at checkout", &[TOTAL]);
    hub.save(JOSH, 23, own);
    hub.on_main(26, |bed| bed.add_to("src/other.ts", "meanwhile"));
    hub.bed.git(26, &["rebase", "-q", "main"]);
    hub.bed.git(26, &["reset", "-q", "--soft", "main"]);
    hub.bed.git(26, &["commit", "-q", "-m", "one commit"]);
    let sha = hub.pull(214, "joshmiller", REPO);
    hub.opened(214);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
}

// --- What crag does not know

/// The server lost an entry, and what comes after it cannot be read.
#[test]
fn a_record_the_server_has_only_part_of_is_no_green_check() {
    let hub = Hub::decided("hub-part");
    let newer = hub.bed.note("Prices include tax everywhere", &[TOTAL]);
    hub.decide(EMILY, 19, newer);
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.opened(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    let server = Connection::open(hub.bed.dir.join("cores.db")).unwrap();
    let first = hub.bed.entry(2).0;
    let gone = server.execute("DELETE FROM entries WHERE id = ?1", [first]);
    assert_eq!(gone.unwrap(), 1);
    let ran = hub.opened(3);
    let says = "crag could not read your team's notes";
    assert_eq!(hub.says(&sha), ("error".into(), says.into()));
    assert!(
        ran.log.contains("The record is not complete."),
        "{}",
        ran.log
    );
}

/// `.crag/core` calls the repository otherwise than its notes do.
#[test]
fn a_repository_without_a_note_says_so_beside_the_check() {
    let hub = Hub::decided("hub-misnamed");
    let core = std::fs::read_to_string(hub.bed.repo().join(CORE_FILE)).unwrap();
    let core = core.replace("project backend", "project back-end");
    hub.on_main(20, |bed| bed.write(CORE_FILE, &core));
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let ran = hub.opened(3);
    let says = "crag found no notes for this repository";
    assert_eq!(hub.says(&sha), green(says));
    let why = "No note in acme/backend is about a file of back-end.";
    assert!(ran.log.contains(why) && ran.summary.contains("back-end"));
}

/// Nobody said what it is called, and a folder called `Shop` is `shop` in a note.
#[test]
fn a_repository_has_the_name_its_notes_are_saved_under() {
    let bed = Bed::new("hub-slug");
    bed.write(CORE_FILE, &format!("acme/backend\nid {}\n", bed.id));
    bed.commit(15);
    let mut note = bed.note(TAX, &[TOTAL]);
    note.project = Some("my-shop".into());
    bed.decide(EMILY, 18, note);
    bed.branch("rework");
    let hub = Hub::called(bed, "acme/My_Shop");
    let sha = hub.bed.change(21);
    hub.pull(1, "joshmiller", REPO);
    hub.opened(1);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
}
