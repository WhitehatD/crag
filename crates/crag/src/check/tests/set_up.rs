//! `crag check setup` in a repository that has nothing yet, and what the check makes
//! of the files it writes.

use super::hub::Hub;
use super::*;

const CRAG: &str = ".github/workflows/crag.yml";
const ASKS: &str = ".github/workflows/crag-asks.yml";
const EMILY_THERE: &str = "1234567+emilycarter@users.noreply.github.com";

impl Bed {
    /// One where Emily wants to be asked, who has committed with an address of GitHub, and
    /// without who is who.
    pub fn new_here(name: &str) -> Bed {
        let bed = Bed::new(name);
        bed.git(14, &["rm", "-q", SETTINGS]);
        let emily = ["-c", "user.name=Emily Carter", "-c"];
        let address = format!("user.email={EMILY_THERE}");
        bed.git(
            14,
            &[&emily[..], &[&address, "commit", "-q", "-m", "hers"]].concat(),
        );
        bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
        bed
    }

    fn try_set_up(&self, core: Option<&str>) -> Result<String> {
        let db = self.dir.join("engine.db");
        setup::run(core, &self.repo(), &db, &installed(EMILY))
    }

    fn set_up(&self) -> String {
        self.try_set_up(None).unwrap()
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.repo().join(path)).unwrap()
    }

    /// Takes the line that says that a name is a guess out of the settings.
    pub fn confirm(&self) {
        let text = self.read(SETTINGS);
        assert_eq!(text.matches("\nguess = true\n").count(), 1, "{text}");
        self.write(SETTINGS, &text.replace("\nguess = true\n", "\n"));
    }
}

/// The text of a step, without its breaks.
fn step(text: &str, number: usize) -> String {
    let start = text.find(&format!("\n{number}. ")).unwrap() + 1;
    let end = text.find(&format!("\n{}. ", number + 1));
    let step = &text[start..end.unwrap_or(text.len())];
    step.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_repository_that_has_nothing_gets_everything_the_check_needs() {
    let bed = Bed::new_here("setup");
    bed.git(
        15,
        &["remote", "add", "origin", "git@github.com:acme/shop.git"],
    );
    let said = bed.set_up();
    assert_judges_nothing(&said);
    let expected = "\
.github/workflows/crag.yml is written. It answers each pull request.
.github/workflows/crag-asks.yml is written. It wakes the other one when somebody reviews.
.crag/check.toml is written. It says who is who on GitHub.

What is left to do

1. Keep the key on GitHub
   The key is one line. It reads your team's notes and can do nothing else.
   acme/backend is only on this machine. Share it first, on a server of your own.
   deploy/serve/README.md in crag's repository says how to set one up.
       crag core share acme/backend --server <address> --admin-token <token>
   These make a place for the key that only main can use. They need gh, the command line of
   GitHub.
       gh api -X PUT repos/acme/shop/environments/crag -F \"deployment_branch_policy[protected_branches]=false\" -F \"deployment_branch_policy[custom_branch_policies]=true\"
       gh api repos/acme/shop/environments/crag/deployment-branch-policies -f name=main
   This makes the key and keeps it there. Nobody gets to see it.
       crag check key acme/backend | gh secret set CRAG_CHECK_KEY --env crag --repo acme/shop
";
    assert!(said.starts_with(expected), "{said}");
    let who = step(&said, 2);
    let expected = "2. See who is who, and merge Open .crag/check.toml and go through it. crag \
                    guesses that on GitHub emily is emilycarter. A guess counts for nothing until \
                    somebody takes its line guess = true out. crag cannot tell who josh and \
                    sarah-laptop are on GitHub. Write it there. Commit .crag/core, \
                    .crag/check.toml and the two workflows, and merge them into main.";
    assert!(who.starts_with(expected), "{who}");
    assert!(who.contains("allow pull_request_target for .github/workflows/crag.yml"));
    let last = step(&said, 3);
    for says in [
        "3. Have the merge button wait The check is red while somebody has to be asked.",
        "\"required_status_checks\":[{\"context\":\"crag / decisions\"}]",
        " | gh api repos/acme/shop/rulesets --input -",
        "An administrator can still merge by changing the rule.",
    ] {
        assert!(last.contains(says), "{last}");
    }
    assert!(
        !said.contains("\n4. ") && !said.contains("crag app"),
        "{said}"
    );
    for (number, page) in [(1, "settings/environments"), (3, "settings/rules")] {
        let page = format!("Open https://github.com/acme/shop/{page}");
        assert!(step(&said, number).contains(&page), "{said}");
    }

    // The workflows are the ones of the guide, byte for byte.
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../check/workflows");
    for (path, name) in [(CRAG, "crag.yml"), (ASKS, "crag-asks.yml")] {
        let there = std::fs::read_to_string(guide.join(name)).unwrap();
        assert_eq!(bed.read(path), there.replace("\r\n", "\n"));
    }
    let expected = "\
# Who is who on GitHub, for the crag check of acme/backend.
# It counts once it is on the default branch.
#
# A part with guess = true counts for nothing. See that the name on GitHub is the
# right one, and take that line out.

# Who may answer for anybody, by their names on GitHub. Nobody else is ever asked.
stand_in = []

# Emily Carter commits here as emilycarter.
[people.emilycarter]
name = \"Emily Carter\"
writers = [\"emily\"]
stand_in = []
guess = true

# crag cannot tell who josh is on GitHub. Put the name in the quotes, and take the # in front
# of these lines away.
# [people.\"NAME ON GITHUB\"]
# name = \"josh\"
# writers = [\"josh\"]
# stand_in = []
";
    let text = bed.read(SETTINGS);
    assert!(text.starts_with(expected), "{text}");

    // It is as good as none until somebody has looked at it.
    bed.commit(19);
    bed.branch("rework");
    bed.change(21);
    let asked = ["--approved-by", "emilycarter"];
    let value = bed.json(&asked);
    assert_eq!(value["says"], "Ask emily first");
    assert_eq!(
        value["remarks"][0],
        "crag only guesses that emily is Emily Carter, who is emilycarter on GitHub. If that is \
         right, take the line guess = true out of .crag/check.toml."
    );
    assert_eq!(value["asks"][0]["by"]["github"], Value::Null);
    bed.git(22, &["checkout", "-q", "main"]);
    bed.confirm();
    bed.commit(22);
    bed.git(22, &["checkout", "-q", "rework"]);
    assert_eq!(bed.says(&asked), APPROVED);

    // Whoever crag cannot tell is there once a person does what it says.
    let (before, josh) = text.split_once("# [people.").unwrap();
    let (josh, _) = josh
        .split_once(
            "

",
        )
        .unwrap();
    let josh = josh
        .replace(
            "
# ", "
",
        )
        .replace("NAME ON GITHUB", "joshm");
    let settings = Settings::read(&format!("{before}[people.{josh}")).unwrap();
    assert_eq!(settings.who("josh").github.as_deref(), Some("joshm"));
}

/// Whatever a person wrote stays, also where it is not what crag would write.
#[test]
fn a_second_time_nothing_changes() {
    let bed = Bed::new_here("setup-again");
    bed.set_up();
    let files = [CRAG, ASKS, SETTINGS, CORE_FILE];
    let own = "# ours\nstand_in = [\"joshmiller\"]\n\n[people.emilycarter]\nwriters = \
               [\"emily\"]\n\n[people.josh-m]\nwriters = [\"josh\"]\nguess = true\n";
    bed.write(SETTINGS, own);
    bed.write(
        CRAG,
        &bed.read(CRAG).replace("'17 */2 * * *'", "'17 * * * *'"),
    );
    // As git hands it out on Windows.
    bed.write(ASKS, &bed.read(ASKS).replace('\n', "\r\n"));
    let before = files.map(|path| bed.read(path));
    let said = bed.set_up();
    assert_eq!(files.map(|path| bed.read(path)), before);

    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let changed = "crag.yml was there already and stays as it is. It is not the one this crag \
                   writes: somebody changed it, or it came with another version.";
    assert!(line.contains(changed), "{said}");
    assert!(line.contains("crag-asks.yml was there already. "), "{said}");
    assert!(
        line.contains("check.toml was there already and stays"),
        "{said}"
    );
    let who = step(&said, 2);
    assert!(
        who.contains("crag guesses that on GitHub josh is josh-m."),
        "{said}"
    );
    let missing = "sarah-laptop is not in .crag/check.toml yet. Add this, or put the name beside";
    assert!(who.contains(missing), "{said}");
    let part = "       # [people.\"NAME ON GITHUB\"]\n       # name = \"sarah-laptop\"\n";
    assert!(said.contains(part), "{said}");

    bed.write(
        SETTINGS,
        &format!("{own}[people.sarahjones]\nwriters = ['sarah-laptop']\n")
            .replace("guess = true", ""),
    );
    let who = step(&bed.set_up(), 2);
    let all = "2. See who is who, and merge Everybody who writes in the core is in \
               .crag/check.toml.";
    assert!(who.starts_with(all), "{who}");
    // One that cannot be read is not written over either.
    bed.write(SETTINGS, "[people.'@emily']\n");
    let who = step(&bed.set_up(), 2);
    assert!(who.contains("where a name on GitHub belongs"), "{who}");
    assert_eq!(bed.read(SETTINGS), "[people.'@emily']\n");
}

#[test]
fn a_repository_that_names_no_core_is_asked_for_one() {
    let bed = Bed::new_here("setup-core");
    let core = bed.read(CORE_FILE);
    std::fs::remove_file(bed.repo().join(CORE_FILE)).unwrap();
    let why = bed.try_set_up(None).unwrap_err().to_string();
    assert!(
        why.contains("crag check setup --core <owner/name>"),
        "{why}"
    );
    assert!(!bed.repo().join(CRAG).exists());

    let said = bed.try_set_up(Some("acme/backend")).unwrap();
    assert!(said.contains(".crag/core names acme/backend"), "{said}");
    let written = bed.read(CORE_FILE);
    assert!(written.starts_with("acme/backend\nid "), "{written}");
    bed.write(CORE_FILE, &core);
    let why = bed.try_set_up(Some("acme/other")).unwrap_err().to_string();
    let says = "This repository saves to acme/backend already. crag core use acme/other changes";
    assert!(why.starts_with(says), "{why}");
    assert_eq!(bed.read(CORE_FILE), core);

    bed.write(CORE_FILE, "acme/elsewhere\n");
    let why = bed.try_set_up(None).unwrap_err().to_string();
    assert_eq!(why, "This machine does not have the core acme/elsewhere");
    let outside = setup::run(
        None,
        &bed.dir,
        &bed.dir.join("engine.db"),
        &installed(EMILY),
    );
    assert!(outside.is_err());
}

/// The owner's machine makes the key, and only of a core that is on a server.
#[test]
fn the_step_about_the_key_is_for_whoever_reads_it() {
    let bed = Bed::new_here("setup-key");
    let alone = step(&bed.set_up(), 1);
    let share = "acme/backend is only on this machine. Share it first, on a server of your own. \
                 deploy/serve/README.md in crag's repository says how to set one up. \
                 crag core share acme/backend --server <address> --admin-token <token> ";
    assert!(alone.contains(share), "{alone}");
    // Where nobody says that it is on GitHub, the way there is told in words.
    let there = "Open your repository on GitHub, and there Settings, Environments";
    assert!(alone.contains(there), "{alone}");
    assert!(alone.contains(" --repo OWNER/NAME "), "{alone}");

    let hub = Hub::new(bed);
    let owner = step(&hub.bed.set_up(), 1);
    assert!(!owner.contains("crag core share"), "{owner}");
    let makes = "crag check key acme/backend | gh secret set CRAG_CHECK_KEY --env crag ";
    assert!(owner.contains(makes), "{owner}");
    let not_hers = "UPDATE core_remotes SET owner = 0";
    hub.bed.conn.execute(not_hers, []).unwrap();
    let other = step(&hub.bed.set_up(), 1);
    let asks = "Only emily can make it, whose core this is. Ask for the line that crag check key";
    assert!(other.contains(asks), "{other}");
    assert!(!other.contains(makes), "{other}");
    assert!(other.contains("This asks for the line, and keeps it there. gh secret set "));
}

/// Otherwise every pull request would pass for ever, and nobody would know why.
#[test]
fn a_name_the_notes_do_not_have_is_said_before_anything_is_merged() {
    let bed = Bed::new_here("setup-name");
    let line = |said: String| said.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!line(bed.set_up()).contains("No note in"));
    let core = bed.read(CORE_FILE);
    bed.write(
        CORE_FILE,
        &core.replace("project backend", "project back-end"),
    );
    let said = line(bed.set_up());
    let says =
        "No note in acme/backend is about a file of back-end, which is what .crag/core calls \
                this repository. The notes there are about backend. If that is this one, put its \
                name after the word project in .crag/core. Without that the check finds no note.";
    assert!(said.contains(says), "{said}");
    bed.write(CORE_FILE, &core.replace("project backend\n", ""));
    let said = line(bed.set_up());
    let says = ".crag/core does not say what this repository is called in acme/backend, so its \
                notes may not be found. Run crag core use acme/backend, which writes it there.";
    assert!(said.contains(says), "{said}");
}

/// She marked it before there was a core to share, as whoever tries it out does.
#[test]
fn a_mark_that_is_only_on_this_computer_is_said_with_the_way_out() {
    let bed = Bed::new_here("setup-only-here");
    let line = |said: String| said.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!line(bed.set_up()).contains("only on this computer"));
    let own = |project: &str| {
        let new = record::NewNote {
            story: "Round at the end",
            project: Some(project),
            note_type: "decision",
            ..Default::default()
        };
        let id = record::save(&bed.conn, &installed(EMILY), &new).unwrap().id;
        let ask = record::NewAsk {
            note: id,
            first: true,
            how: Some("typed"),
            harness: None,
            session: None,
            message: None,
        };
        record::ask(&bed.conn, &installed(EMILY), &ask).unwrap();
        id
    };
    let (here, _elsewhere) = (own("backend"), own("website"));
    let said = line(bed.set_up());
    let says = format!(
        "You asked to be asked first about #{here}, which is only on this computer. No pull request \
         waits for that before it is in acme/backend. Run crag core move acme/backend {here}"
    );
    assert!(said.contains(&says), "{said}");
}

/// Nothing waits by itself, so the check starts as it stays.
#[test]
fn what_setup_writes_is_what_a_team_goes_on_with() {
    let bed = Bed::new_here("setup-real");
    let said = bed.set_up();
    let crag = bed.read(CRAG);
    assert!(!crag.contains("warn") && !said.contains("warn"), "{crag}");
    let text = bed.read(SETTINGS);
    assert!(text.ends_with("\n[files]\n# Paths that bring no note up, for example [\"**/*.lock\", \"CHANGELOG.md\"]\nignore = []\n"), "{text}");
}

/// Git leaves out what it is told to, and the check would never see the file.
#[test]
fn a_file_git_leaves_out_is_named() {
    let bed = Bed::new_here("setup-ignored");
    bed.write(".gitignore", ".crag/*\n");
    let said = bed.set_up();
    let line = said.split_whitespace().collect::<Vec<_>>().join(" ");
    let left_out = "Git is told to leave .crag/check.toml out of commits here. Add it with git \
                    add -f .crag/check.toml";
    assert!(line.contains(left_out), "{said}");
    // The other one is committed already.
    assert!(!line.contains("leave .crag/core out"), "{said}");
}

#[test]
fn somebody_who_left_is_in_it_and_somebody_who_never_came_is_not() {
    let bed = Bed::new_here("setup-left");
    bed.decide(SARAH, 15, bed.note("One field for the full name", &[TOTAL]));
    for label in ["sarah-laptop", "josh"] {
        let owner = installed(EMILY);
        record::remove(&bed.conn, &owner, bed.core, label, 1, &[]).unwrap();
    }
    bed.set_up();
    let text = bed.read(SETTINGS);
    let left = "# The seat of sarah-laptop has ended. If they write from another computer now,";
    assert!(text.contains(left), "{text}");
    assert!(!text.contains("josh"), "{text}");
}

/// What it writes goes through a whole run on GitHub, first as it is and then with
/// the guess confirmed.
#[test]
fn a_run_on_github_takes_the_files_as_they_are() {
    let bed = Bed::new_here("setup-hub");
    bed.set_up();
    bed.commit(19);
    let hub = Hub::new(bed);
    hub.bed.branch("rework");
    hub.bed.change(21);
    let sha = hub.pull(214, "joshmiller", "acme/shop");
    hub.review(214, "emilycarter", "APPROVED", &sha);
    let ran = hub.reviewed(214);
    assert_eq!(ran.code, 0, "{}", ran.log);
    let waits = "Ask emily first. crag does not know who that is on GitHub";
    assert_eq!(hub.says(&sha), ("failure".into(), waits.into()));
    let comment = hub.comment(214);
    let guess = "\n\ncrag only guesses that emily is Emily Carter, who is \
                 emilycarter on GitHub. If that is right, take the line guess = true out of \
                 .crag/check.toml.\n";
    assert!(comment.contains(guess), "{comment}");

    hub.on_main(23, Bed::confirm);
    hub.reviewed(214);
    assert_eq!(hub.says(&sha), ("success".into(), APPROVED.into()));
}
