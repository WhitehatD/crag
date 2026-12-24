use super::*;
use crate::forget::{self, What};
use crate::keep::{self, Folder};
use crate::record::Install;
use crate::store::open::{open, Who};
use std::cell::Cell;
use std::fs;
use std::time::{Duration, SystemTime};

/// A computer with a home folder, crag's own in it, and a ledger.
struct Bed {
    dir: PathBuf,
    db: PathBuf,
    conn: Connection,
    /// How often a folder was asked for what agents keep outside it.
    looks: Cell<usize>,
}

const PORTS: &str = "# The kettle\n\n> How the kettle is run\n\nIt boils water for the team.\n\n\
                     ## Ports\n\nThe kettle listens on port 5433, and on no other.\n";
const HOLD: &str =
    "# Seat hold\n\nA seat on the ferry is held for ten minutes while the passenger \
                    pays with a card.\n";
const BACKUPS: &str =
    "# Backups\n\nThe database is copied to the second disk at 03:00 each night, \
                       and each copy is kept for 90 days.\n";
const ASKS_PORT: &str = "on which port does the kettle listen?";
const ASKS_HOLD: &str = "how long is a seat on the ferry held while the passenger pays?";
const ASKS_BACKUP: &str = "how many days is each copy of the database kept?";

fn git(dir: &Path, args: &[&str]) {
    git_at(dir, "2026-10-01T10:00:00Z", args);
}

fn git_at(dir: &Path, day: &str, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
        // A worktree has the bytes of the first checkout, whatever this computer is set to.
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .env("GIT_COMMITTER_DATE", day)
        .env("GIT_AUTHOR_DATE", day)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "git {args:?}: {said}");
}

fn write(file: PathBuf, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// Has a file written `days` after the first of October 2026, by its own time.
fn on_day(file: &Path, days: u64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_812_800 + days * 86_400);
    let file = fs::File::options().append(true).open(file).unwrap();
    file.set_modified(at).unwrap();
}

impl Bed {
    fn new(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-pages-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".crag")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let dir = PathBuf::from(crate::identity::strip_verbatim(&dir.to_string_lossy()));
        let db = dir.join("engine.db");
        let conn = open(&db, Who::Bridge).unwrap().conn;
        Bed {
            dir,
            db,
            conn,
            looks: Cell::new(0),
        }
    }

    /// A folder with these pages.
    fn folder(&self, name: &str, pages: &[(&str, &str)]) -> PathBuf {
        let top = self.dir.join(name);
        fs::create_dir_all(&top).unwrap();
        for (path, text) in pages {
            write(top.join(path), text);
        }
        top
    }

    /// The same as a repository, with all of it committed.
    fn repository(&self, name: &str, pages: &[(&str, &str)]) -> PathBuf {
        let top = self.folder(name, pages);
        git(&top, &["init", "-q", "-b", "main"]);
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-q", "--allow-empty", "-m", "first"]);
        top
    }

    fn crag_home(&self) -> PathBuf {
        self.dir.join(".crag")
    }

    fn step(&self) -> bool {
        let work = Work {
            rules: &|| keep::load(&self.crag_home()),
            outside: &|_| {
                self.looks.set(self.looks.get() + 1);
                let memory = self.dir.join("agent").join("memory");
                memory.is_dir().then_some(memory).into_iter().collect()
            },
            in_project: &[".cursor/rules"],
            hands: 2,
            reader: &crate::index::page_reader,
        };
        step(&self.conn, &work).unwrap()
    }

    /// As `crag tidy` does it, to the end.
    fn tidy(&self) {
        for _ in 0..200 {
            if !self.step() {
                assert!(!waits(&self.conn).unwrap(), "there is an end to it");
                return;
            }
        }
        panic!("it never ends");
    }

    fn stand(&self, top: &Path) {
        stood(&self.conn, &Place::at(top), true).unwrap();
    }

    fn ask_having(&self, top: &Path, prompt: &str, had: &[i64]) -> Found {
        let rules = keep::load(&self.crag_home());
        let asks = Asks {
            place: &Place::at(top),
            rules: &rules,
            prompt,
            had: &|key| had.contains(&key),
            read: &|_| None,
        };
        find(&self.conn, &asks).unwrap()
    }

    fn ask(&self, top: &Path, prompt: &str) -> Found {
        self.ask_having(top, prompt, &[])
    }

    fn count(&self, what: &str) -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {what}");
        self.conn.query_row(&sql, [], |r| r.get(0)).unwrap()
    }

    /// Whether `word` is in any file of the ledger.
    fn has_in_files(&self, word: &str) -> bool {
        crate::store::empty_log(&self.conn, Duration::from_secs(2)).unwrap();
        ["", "-wal"].iter().any(|end| {
            let mut file = self.db.as_os_str().to_owned();
            file.push(end);
            let bytes = fs::read(file).unwrap_or_default();
            bytes.windows(word.len()).any(|w| w == word.as_bytes())
        })
    }
}

/// The first page named in what an agent is handed.
fn first(found: &Found) -> &str {
    let line = found.text.lines().find(|l| l.starts_with("- "));
    line.map_or("", |l| l[2..].split(": ").next().unwrap())
}

fn at(top: &Path, path: &str) -> String {
    crate::paths::slash(top.join(path))
}

const THREE: [(&str, &str); 3] = [
    ("docs/kettle.md", PORTS),
    ("docs/hold.md", HOLD),
    ("docs/backups.md", BACKUPS),
];

#[test]
fn a_prompt_gets_its_page_once_the_pages_were_read() {
    let bed = Bed::new("once");
    let top = bed.repository("shop", &THREE);
    assert_eq!(bed.ask(&top, ASKS_PORT), Found::default());
    bed.stand(&top);
    assert_eq!(bed.ask(&top, ASKS_PORT), Found::default());
    bed.tidy();
    let found = bed.ask(&top, ASKS_PORT);
    assert_eq!(first(&found), at(&top, "docs/kettle.md"), "{}", found.text);
    assert!(found.text.contains("lines 1-9") || found.text.contains("listens on port 5433"));
    let folder = format!("Of the 3 pages in {}", at(&top, "docs"));
    assert!(found.text.starts_with(&folder), "{}", found.text);
    assert!(found.quoted.is_some() && !found.look);
    for none in ["", "  ", "try again but shorter", "thanks, that is all"] {
        assert_eq!(bed.ask(&top, none), Found::default(), "{none:?}");
    }
    let counts = counts(&bed.conn).unwrap();
    assert_eq!((counts.pages, counts.projects, counts.waiting), (3, 1, 0));
}

#[test]
fn a_page_that_was_quoted_is_named_the_second_time_and_quoted_when_it_changed() {
    let bed = Bed::new("again");
    let top = bed.repository("shop", &THREE);
    bed.stand(&top);
    bed.tidy();
    let one = bed.ask(&top, ASKS_PORT);
    let had = [one.quoted.unwrap()];
    let two = bed.ask_having(&top, ASKS_PORT, &had);
    assert_eq!(first(&two), at(&top, "docs/kettle.md"));
    assert!(two.text.contains("quoted to you before"), "{}", two.text);
    assert!(!two.text.contains("5433") && two.quoted.is_none());
    assert!(two.text.len() < one.text.len());
    // Another page is quoted as ever.
    assert!(bed
        .ask_having(&top, ASKS_HOLD, &had)
        .text
        .contains("ten minutes"));
    write(top.join("docs/kettle.md"), &PORTS.replace("5433", "6544"));
    let three = bed.ask_having(&top, ASKS_PORT, &had);
    assert!(three.text.contains("port 6544"), "{}", three.text);
    assert!(three.look && three.quoted.is_some_and(|key| key != had[0]));
}

#[test]
fn what_is_said_is_the_file_as_it_is_and_never_one_that_is_gone() {
    let bed = Bed::new("changed");
    let top = bed.repository("shop", &THREE);
    bed.stand(&top);
    bed.tidy();
    let new = "# The boiler\n\nSince it was moved, the kettle listens on port 7001.\n";
    write(top.join("docs/kettle.md"), new);
    let found = bed.ask(&top, ASKS_PORT);
    assert!(found.text.contains("port 7001") && found.text.contains("The boiler"));
    assert!(!found.text.contains("5433") && found.look, "{}", found.text);
    // What is said of the others is as new.
    let hold = HOLD.replace("# Seat hold", "# How long a kettle seat is held");
    write(top.join("docs/hold.md"), &hold);
    let found = bed.ask(
        &top,
        "on which port does the kettle listen, and which seat is held?",
    );
    assert!(
        found.text.contains("hold.md: How long a kettle"),
        "{}",
        found.text
    );
    // The files were looked at, and the shelf is still the old one.
    bed.stand(&top);
    assert!(bed.step());
    let found = bed.ask(&top, ASKS_PORT);
    assert!(found.text.contains("port 7001"), "{}", found.text);
    bed.tidy();
    assert!(!bed.ask(&top, ASKS_PORT).look);

    fs::remove_file(top.join("docs/kettle.md")).unwrap();
    let found = bed.ask(&top, ASKS_PORT);
    assert!(!found.text.contains("kettle.md") && found.look);
    bed.stand(&top);
    bed.tidy();
    assert!(!bed.ask(&top, ASKS_PORT).look);
    assert_eq!(counts(&bed.conn).unwrap().pages, 2);
}

#[test]
fn worktrees_share_what_was_read_and_each_is_shown_its_own_files() {
    let bed = Bed::new("worktrees");
    let main = bed.repository("shop", &THREE);
    let tree = bed.dir.join("shop-next");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "next",
            &tree.to_string_lossy(),
        ],
    );
    bed.stand(&main);
    bed.tidy();
    // One that is new has the pages of the other at once, where they are in it.
    let found = bed.ask(&tree, ASKS_PORT);
    assert_eq!(first(&found), at(&tree, "docs/kettle.md"), "{}", found.text);
    assert!(found.text.contains(&at(&tree, "docs")));
    let entries = |bed: &Bed| -> Vec<(i64, Vec<u8>)> {
        let sql = "SELECT id, entry FROM page_text ORDER BY id";
        let mut stmt = bed.conn.prepare(sql).unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let before = entries(&bed);
    bed.stand(&tree);
    // Its files were written later than the others, and git knows better.
    on_day(&tree.join("docs/hold.md"), 60);
    let mut steps = 0;
    while bed.step() {
        steps += 1;
    }
    assert_eq!(
        steps, 2,
        "looked at and put on a shelf, with nothing to read"
    );
    assert_eq!(entries(&bed), before);
    assert_eq!((bed.count("page_shelf"), bed.count("page_file")), (1, 6));

    // One page says something else there.
    write(
        tree.join("docs/hold.md"),
        &HOLD.replace("ten minutes", "a quarter of an hour"),
    );
    bed.stand(&tree);
    bed.tidy();
    assert_eq!((bed.count("page_shelf"), bed.count("page_text")), (2, 4));
    assert!(bed
        .ask(&tree, ASKS_HOLD)
        .text
        .contains("a quarter of an hour"));
    assert!(bed.ask(&main, ASKS_HOLD).text.contains("ten minutes"));
    let all = counts(&bed.conn).unwrap();
    assert_eq!(
        (all.pages, all.projects),
        (3, 1),
        "one project, however many copies"
    );
    // A repository of somebody else that is called the same has its own.
    let other = bed.repository("elsewhere/shop", &[]);
    assert_eq!(bed.ask(&other, ASKS_PORT), Found::default());
}

#[test]
fn a_page_is_as_old_as_git_or_the_page_says_and_as_its_file_only_without_both() {
    let bed = Bed::new("dates");
    let dated = "---\nmodified: 2026-10-20\n---\n# Tea\n\nThe tea is in the second drawer on the \
                 left, under the kettle.\n";
    let top = bed.repository("shop", &THREE);
    write(top.join("docs/hold.md"), &HOLD.replace("ten", "twelve"));
    git(&top, &["add", "-A"]);
    git_at(&top, "2026-10-05T10:00:00Z", &["commit", "-qm", "second"]);
    write(top.join("docs/tea.md"), dated);
    write(top.join("docs/new.md"), &BACKUPS.replace("90", "30"));
    write(top.join("docs/backups.md"), &BACKUPS.replace("90", "120"));
    // As after a fresh checkout.
    for name in ["kettle", "hold", "tea", "new", "backups"] {
        on_day(&top.join(format!("docs/{name}.md")), 40);
    }
    bed.stand(&top);
    bed.tidy();
    let changed = |name: &str| -> u64 {
        let sql = "SELECT changed FROM page_file WHERE path = ?1";
        let path = format!("docs/{name}.md");
        let at: i64 = bed.conn.query_row(sql, [path], |r| r.get(0)).unwrap();
        (at as u64 - 1_790_812_800) / 86_400
    };
    assert_eq!(changed("kettle"), 0, "the first commit");
    assert_eq!(changed("hold"), 4, "the second one");
    assert_eq!(changed("tea"), 19, "the page itself");
    assert_eq!(changed("new"), 40, "git does not know it yet");
    assert_eq!(changed("backups"), 40, "it was written since");
}

#[test]
fn what_git_ignores_and_what_is_no_page_stays_out_with_and_without_git() {
    let bed = Bed::new("ignored");
    let index = "# Pages\n\n- [Kettle](kettle.md): ports\n- [Hold](hold.md): seats\n\
                 - [Backups](backups.md): the disk\n";
    let mut pages = THREE.to_vec();
    pages.extend([
        (".gitignore", "private/\n*.draft.md\n"),
        ("private/salary.md", BACKUPS),
        ("docs/new.draft.md", BACKUPS),
        ("docs/index.md", index),
        ("AGENTS.md", BACKUPS),
        ("LICENSE.md", BACKUPS),
        ("node_modules/x/README.md", BACKUPS),
        (".cursor/rules/ops/tea.mdc", HOLD),
    ]);
    let large = format!("# All\n\n{}", "The kettle is blue. ".repeat(6_000));
    for (name, top) in [
        ("with", bed.repository("with", &pages)),
        ("without", bed.folder("without", &pages)),
    ] {
        write(top.join("docs/large.md"), &large);
        // A folder that says it is a repository, and git cannot say anything about it.
        if name == "without" {
            fs::create_dir_all(top.join(".git")).unwrap();
            write(top.join("other/.git/HEAD"), "ref: refs/heads/main\n");
            write(top.join("other/README.md"), BACKUPS);
            write(top.join(".cache/a.md"), BACKUPS);
            write(top.join("target/doc/a.md"), BACKUPS);
        }
        bed.stand(&top);
        bed.tidy();
        let sql = "SELECT f.path FROM page_file f JOIN page_place p ON p.id = f.place
                    WHERE p.folder = ?1 ORDER BY f.path";
        let mut stmt = bed.conn.prepare(sql).unwrap();
        let rows = stmt.query_map([folder(&top)], |r| r.get(0)).unwrap();
        let there: Vec<String> = rows.map(Result::unwrap).collect();
        assert_eq!(
            there,
            [
                ".cursor/rules/ops/tea.mdc",
                "docs/backups.md",
                "docs/hold.md",
                "docs/kettle.md"
            ],
            "{name}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_leads_to_no_page() {
    let bed = Bed::new("links");
    let secret = bed.folder("secret", &[("kettle.md", PORTS)]);
    let top = bed.repository("shop", &THREE[1..]);
    std::os::unix::fs::symlink(secret.join("kettle.md"), top.join("docs/kettle.md")).unwrap();
    std::os::unix::fs::symlink(&secret, top.join("docs/more")).unwrap();
    bed.stand(&top);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 2);
}

#[test]
fn what_an_agent_keeps_outside_belongs_to_the_project() {
    let bed = Bed::new("memory");
    let top = bed.repository("shop", &THREE[1..]);
    let memory = bed.folder(
        "agent/memory",
        &[
            (
                "MEMORY.md",
                "# Index\n\nThe kettle listens on a port, see ops/kettle.md for which.\n",
            ),
            ("ops/kettle.md", PORTS),
            ("archive/kettle.md", PORTS),
        ],
    );
    bed.stand(&top);
    bed.tidy();
    let found = bed.ask(&top, ASKS_PORT);
    assert_eq!(
        first(&found),
        at(&memory, "ops/kettle.md"),
        "{}",
        found.text
    );
    let both = format!("{} and {}", at(&top, "docs"), crate::paths::slash(&memory));
    assert!(found.text.contains(&both), "{}", found.text);
    assert_eq!(counts(&bed.conn).unwrap().pages, 3);
    // An agent that writes there has it looked at.
    assert!(!waits(&bed.conn).unwrap());
    wrote(&bed.conn, &memory.join("ops/tea.md")).unwrap();
    assert!(waits(&bed.conn).unwrap());
    bed.tidy();
    for file in [
        bed.dir.join("other/docs/a.md"),
        top.join("src/main.rs"),
        bed.dir.join("shop-next/docs/a.md"),
    ] {
        wrote(&bed.conn, &file).unwrap();
        assert!(!waits(&bed.conn).unwrap(), "{}", file.display());
    }
    wrote(&bed.conn, &top.join("notes/new.md")).unwrap();
    assert!(waits(&bed.conn).unwrap());
}

#[test]
fn a_heap_of_files_and_another_computer_have_no_pages() {
    let bed = Bed::new("heap");
    let heap = bed.folder("temp", &THREE);
    bed.stand(&heap);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 3);
    for n in 0..301 {
        fs::write(heap.join(format!("{n}.tmp")), "").unwrap();
    }
    bed.stand(&heap);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 0);
    // With git the same is a project: git knows what is in it.
    git(&heap, &["init", "-q"]);
    bed.stand(&heap);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 3);
    for far in ["//server/share/shop", "\\\\server\\share\\shop", "//name"] {
        assert!(is_far(Path::new(far)));
        stood(&bed.conn, &Place::at(Path::new(far)), true).unwrap();
        assert!(!waits(&bed.conn).unwrap(), "{far}");
    }
    assert!(!is_far(Path::new("/srv/shop")) && !is_far(Path::new("D:/shop")));
}

#[test]
fn a_project_without_pages_costs_one_look() {
    let bed = Bed::new("empty");
    for top in [
        bed.repository("empty", &[("src/main.rs", "fn main() {}")]),
        bed.folder("nothing", &[]),
    ] {
        bed.stand(&top);
        bed.tidy();
        assert_eq!(bed.ask(&top, ASKS_PORT), Found::default());
        assert!(!waits(&bed.conn).unwrap());
        stood(&bed.conn, &Place::at(&top), false).unwrap();
        assert!(
            !waits(&bed.conn).unwrap(),
            "it is not looked at again so soon"
        );
    }
    assert_eq!(bed.looks.get(), 2);
    let early = now() - AGAIN - 1;
    let sql = "UPDATE page_place SET looked_at = ?1";
    bed.conn.execute(sql, [early]).unwrap();
    stood(&bed.conn, &Place::at(&bed.dir.join("empty")), false).unwrap();
    assert!(waits(&bed.conn).unwrap(), "and after a while it is");
}

#[test]
fn work_that_was_ended_goes_on_where_it_was() {
    let bed = Bed::new("ended");
    let many: Vec<(String, String)> = (0..12)
        .map(|n| {
            let text = format!(
                "# Gate {n}\n\nGate number {n} of the harbour is opened by the watch at {n} \
                 o'clock. {}\n",
                "The watch writes the time into the book beside the gate. ".repeat(20)
            );
            (format!("docs/gate-{n}.md"), text)
        })
        .collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(p, t)| (&p[..], &t[..])).collect();
    let top = bed.repository("harbour", &many);
    bed.stand(&top);
    let read = |bed: &Bed| bed.count("page_text WHERE version != 0");
    let mut before = 0;
    for _ in 0..2 {
        assert!(bed.step());
        assert!(read(&bed) >= before);
        before = read(&bed);
        assert_eq!(bed.ask(&top, "who opens gate 7?"), Found::default());
    }
    assert!(before > 0 && before < 12, "{before}");
    // Ended while it looked at the files: that is done again.
    bed.conn
        .execute("UPDATE page_place SET looked_at = -1", [])
        .unwrap();
    let kept: Vec<i64> = {
        let mut stmt = bed
            .conn
            .prepare("SELECT id FROM page_text WHERE version != 0")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    assert!(bed.step());
    assert_eq!(read(&bed), before, "nothing is read twice");
    bed.tidy();
    for id in kept {
        assert_eq!(bed.count(&format!("page_text WHERE id = {id}")), 1);
    }
    assert_eq!(read(&bed), 12);
    // By words alone they are too much alike for a prompt to be about one of them.
    if cfg!(feature = "vectors") {
        let found = bed.ask(&top, "who opens gate number 7 of the harbour?");
        assert!(found.text.contains("gate-7.md"), "{}", found.text);
    }
}

#[test]
fn a_shelf_that_is_damaged_or_of_another_version_is_silent_and_made_again() {
    let bed = Bed::new("damaged");
    let top = bed.repository("shop", &THREE);
    bed.stand(&top);
    bed.tidy();
    for damage in [
        "UPDATE page_shelf SET shelf = substr(shelf, 1, 900)",
        "UPDATE page_shelf SET shelf = x'00'",
        "UPDATE page_shelf SET shelf = x'FFFF0000' || substr(shelf, 5)",
        "DELETE FROM page_shelf",
        // And with it what it is made from.
        "UPDATE page_text SET entry = substr(entry, 1, 50);
         UPDATE page_shelf SET shelf = zeroblob(9)",
        "UPDATE page_text SET version = 1; UPDATE page_shelf SET shelf = x'01'",
    ] {
        bed.conn.execute_batch(damage).unwrap();
        let found = bed.ask(&top, ASKS_PORT);
        assert_eq!((found.text.as_str(), found.look), ("", true), "{damage}");
        stood(&bed.conn, &Place::at(&top), found.look).unwrap();
        bed.tidy();
        let found = bed.ask(&top, ASKS_PORT);
        assert_eq!(first(&found), at(&top, "docs/kettle.md"), "{damage}");
        assert!(!found.look, "{damage}");
    }
}

#[test]
fn a_fault_on_one_page_costs_that_page() {
    let bed = Bed::new("fault");
    let mut pages = THREE.to_vec();
    let bad = |when: &str, text: &str| format!("{text}\nThis page fails when {when}.\n");
    let (look, read) = (bad("looked at", BACKUPS), bad("read", BACKUPS));
    pages.extend([("docs/a.md", &look[..]), ("docs/b.md", &read[..])]);
    let top = bed.repository("shop", &pages);
    bed.stand(&top);
    bed.tidy();
    for (asks, page) in [
        (ASKS_PORT, "docs/kettle.md"),
        (ASKS_HOLD, "docs/hold.md"),
        (ASKS_BACKUP, "docs/backups.md"),
    ] {
        assert_eq!(first(&bed.ask(&top, asks)), at(&top, page));
    }
    assert!(!waits(&bed.conn).unwrap(), "nor is it tried for ever");
    // One that cannot be quoted is still named.
    write(top.join("docs/kettle.md"), &bad("quoted", PORTS));
    let found = bed.ask(&top, ASKS_PORT);
    assert_eq!(first(&found), at(&top, "docs/kettle.md"), "{}", found.text);
    assert!(!found.text.contains("5433") && found.quoted.is_none());
}

#[test]
fn a_page_of_long_signs_is_read_found_and_quoted_whole() {
    let bed = Bed::new("signs");
    // Hard and other spaces, dashes and points of more than one byte, at every place
    // where something is cut.
    let page = "---\ndescription:\u{a0}\u{201e}Wasserkocher\u{201c}\u{2014}\u{fc}ber alles\u{a0}\n---\n\
                #\u{a0}Kein Titel\n# Der\u{a0}Kessel\u{2003}\u{2014} \u{1F375}\n\n\
                Er\u{a0}kocht\u{202f}Wasser\u{2026}\u{a0}f\u{fc}r das Team\u{2014}t\u{e4}glich.\u{a0}Immer!\u{3000}Ja?\u{2009}\n\n\
                ##\u{a0}Ports\n\n-\u{a0}Der Kessel h\u{f6}rt auf Port\u{a0}5433\u{2014}und\u{a0}auf keinem anderen.\n\
                *\u{2003}\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{884c}\u{3002}\u{ff01}\n\
                |\u{a0}a\u{a0}|\u{2014}|\n|--|\u{2014}|\nStatus:\u{a0}gut\u{2026}";
    let long = format!(
        "{page}\n\n{}",
        "Ein\u{a0}Satz\u{2014}ohne\u{202f}Ende\u{2026}\u{a0}und\u{2003}weiter ".repeat(300)
    );
    let top = bed.repository(
        "k\u{fc}che",
        &[
            ("docs/k\u{f6}nig \u{2014} kessel.md", page),
            ("docs/lang.md", &long),
            ("docs/hold.md", HOLD),
        ],
    );
    bed.stand(&top);
    bed.tidy();
    assert_eq!(bed.count("page_text WHERE length(entry) > 0"), 3);
    for prompt in [
        "auf welchem\u{a0}Port\u{2014}h\u{f6}rt der\u{a0}Kessel\u{2026}\u{a0}5433?",
        "der Kessel h\u{f6}rt auf Port",
        "\u{a0}",
        "\u{2014}\u{a0}\u{1F375}\u{a0}\u{2014}",
    ] {
        let found = bed.ask(&top, prompt);
        assert!(found.text.is_empty() || found.text.contains("docs/"));
    }
    let found = bed.ask(&top, "auf welchem Port h\u{f6}rt der Kessel, 5433?");
    assert!(
        found.text.contains("Port\u{a0}5433\u{2014}und"),
        "{}",
        found.text
    );
}

#[test]
fn a_secret_in_a_page_is_neither_kept_nor_quoted_and_moves_no_line() {
    let bed = Bed::new("secret");
    let key = ["-----BEGIN RSA PRIVATE", " KEY-----"].concat();
    let end = ["-----END RSA PRIVATE", " KEY-----"].concat();
    let body = "MIIEowIBAAKCAQEAzanzibarquokkaQ7f3kP9x2Vb8mN4cL6sD1gH5jT0wR";
    let page = format!(
        "# The kettle\n\n{key}\n{body}\n{body}\n{end}\n\n{}\n\n## Ports\n\nThe kettle listens on port \
         5433.\n",
        "The kettle was bought in spring and is cleaned by whoever comes in last. ".repeat(20)
    );
    let top = bed.repository("shop", &[("docs/kettle.md", &page), ("docs/hold.md", HOLD)]);
    bed.stand(&top);
    bed.tidy();
    let found = bed.ask(&top, ASKS_PORT);
    assert!(found.text.contains("5433") && !found.text.contains("quokka"));
    let line = page.lines().position(|l| l.contains("5433")).unwrap() + 1;
    let said = format!("line {line}, under \"Ports\"");
    assert!(found.text.contains(&said), "{line}: {}", found.text);
    let asks_key = bed.ask(&top, "what is the private key of the kettle?");
    assert!(!asks_key.text.contains("quokka"), "{}", asks_key.text);
    assert!(!bed.has_in_files("quokka") && bed.has_in_files("kettle"));
}

#[test]
fn a_folder_that_is_kept_out_is_silent_at_once_and_its_words_go() {
    let bed = Bed::new("keepout");
    let mut pages = THREE.to_vec();
    pages.push((
        "docs/private/zanzibar.md",
        "# Zanzibarquokka\n\nThe zanzibarquokka is fed at four in the afternoon, by nobody else.\n",
    ));
    let top = bed.repository("shop", &pages);
    bed.stand(&top);
    bed.tidy();
    let asks = "when is the zanzibarquokka fed?";
    assert!(bed.ask(&top, asks).text.contains("at four"));
    assert!(bed.has_in_files("zanzibarquokka"));
    let private = Folder::at(&top.join("docs/private")).unwrap();
    keep::change(&bed.crag_home(), |kept| kept.add_folder(private.clone())).unwrap();
    let found = bed.ask(&top, asks);
    assert!(!found.text.contains("anzibar"), "{}", found.text);
    let rules = keep::load(&bed.crag_home());
    assert!(sweep(&bed.conn, &rules).unwrap());
    assert!(!bed.has_in_files("anzibarquokka"));
    // Until the shelf is made again a prompt gets none, and then the others.
    assert_eq!(bed.ask(&top, ASKS_PORT).text, "");
    bed.stand(&top);
    bed.tidy();
    assert_eq!(first(&bed.ask(&top, ASKS_PORT)), at(&top, "docs/kettle.md"));
    assert!(!bed.has_in_files("anzibarquokka"));

    // The repository says so itself, with pages read before.
    write(top.join(".crag/keep-out"), "");
    assert_eq!(bed.ask(&top, ASKS_PORT).text, "");
    bed.stand(&top);
    bed.tidy();
    assert_eq!((bed.count("page_file"), bed.count("page_text")), (0, 0));
    assert_eq!(bed.count("page_place") + bed.count("page_shelf"), 0);
    assert!(!bed.has_in_files("kettle listens"));
}

#[test]
fn a_folder_that_is_forgotten_leaves_no_word_of_its_pages() {
    let bed = Bed::new("forget");
    let secret = "# Zanzibarquokka\n\nThe zanzibarquokka is fed at four in the afternoon.\n";
    let mut pages = THREE.to_vec();
    pages.push(("docs/private/z.md", secret));
    let top = bed.repository("shop", &pages);
    let install = Install {
        key_file: None,
        given: None,
        person: None,
        machine: None,
    };
    let forget = |folder: &Path| {
        let what = What::Folder(Folder::at(folder).unwrap());
        let found = forget::look(&bed.conn, &bed.crag_home(), &what).unwrap();
        let done = forget::forget(&bed.conn, &install, &bed.crag_home(), &what, false).unwrap();
        assert_eq!(done.left, None);
        found.pages
    };
    bed.stand(&top);
    bed.tidy();
    assert_eq!(forget(&top.join("docs/private")), 1);
    assert!(!bed.has_in_files("anzibarquokka"));
    // The others are there again soon, and it is not.
    bed.stand(&top);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 3);
    assert!(!bed.has_in_files("anzibarquokka"));
    // Written anew it is a new page.
    std::thread::sleep(Duration::from_millis(20));
    write(top.join("docs/private/z.md"), secret);
    bed.stand(&top);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 4);

    assert_eq!(forget(&top), 4);
    assert_eq!(bed.count("page_place") + bed.count("page_text"), 0);
    assert!(!bed.has_in_files("anzibarquokka") && !bed.has_in_files("Seat hold"));
    assert!(!waits(&bed.conn).unwrap(), "nobody works there");
    // Who works there again has them again.
    bed.stand(&top);
    bed.tidy();
    assert_eq!(counts(&bed.conn).unwrap().pages, 4);
}

#[test]
fn a_page_that_is_forgotten_while_it_is_looked_at_is_not_written() {
    let bed = Bed::new("race");
    let top = bed.repository("shop", &THREE);
    bed.stand(&top);
    let asked = Cell::new(0);
    let work = Work {
        rules: &|| {
            // Between the look and the writing somebody keeps crag out.
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                let all = Folder::at(&top).unwrap();
                keep::change(&bed.crag_home(), |kept| kept.add_folder(all)).unwrap();
            }
            keep::load(&bed.crag_home())
        },
        outside: &|_| Vec::new(),
        in_project: &[],
        hands: 1,
        reader: &crate::index::page_reader,
    };
    assert!(step(&bed.conn, &work).unwrap());
    assert_eq!(bed.count("page_file") + bed.count("page_place"), 0);
}

#[test]
fn above_the_limit_those_that_changed_last_are_kept() {
    let bed = Bed::new("limit");
    let many: Vec<(String, String)> = (0..MOST + 3)
        .map(|n| {
            let text =
                format!("# Gate {n}\n\nGate number {n} of the harbour is opened by the watch.\n");
            (format!("docs/gate-{n:02}.md"), text)
        })
        .collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(p, t)| (&p[..], &t[..])).collect();
    let top = bed.folder("harbour", &many);
    for (n, (path, _)) in many.iter().enumerate() {
        on_day(&top.join(path), n as u64);
    }
    bed.stand(&top);
    bed.tidy();
    let counts = counts(&bed.conn).unwrap();
    assert_eq!((counts.pages, counts.left_out), (MOST, 3));
    let sql = "SELECT MIN(path) FROM page_file";
    let oldest: String = bed.conn.query_row(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(oldest, "docs/gate-03.md");
}

#[test]
fn what_nobody_uses_any_more_goes() {
    let bed = Bed::new("unused");
    let rules = keep::load(&bed.crag_home());
    let (one, two) = (
        bed.repository("one", &THREE),
        bed.repository("two", &[("docs/kettle.md", PORTS)]),
    );
    bed.stand(&one);
    bed.stand(&two);
    bed.tidy();
    assert!(!sweep(&bed.conn, &rules).unwrap());
    assert_eq!(bed.count("page_place"), 2);
    fs::remove_dir_all(&one).unwrap();
    sweep(&bed.conn, &rules).unwrap();
    assert_eq!((bed.count("page_place"), bed.count("page_text")), (1, 1));
    // A text that is gone for a while is still known when it comes back.
    fs::remove_file(two.join("docs/kettle.md")).unwrap();
    bed.stand(&two);
    bed.tidy();
    assert_eq!((bed.count("page_file"), bed.count("page_text")), (0, 1));
    write(two.join("docs/kettle.md"), PORTS);
    bed.stand(&two);
    assert!(bed.step());
    assert_eq!(counts(&bed.conn).unwrap().waiting, 0);
    bed.tidy();
    let long_ago = now() - 31 * 86_400;
    bed.conn
        .execute("UPDATE page_place SET used_at = ?1", [long_ago])
        .unwrap();
    sweep(&bed.conn, &rules).unwrap();
    assert_eq!(bed.count("page_place") + bed.count("page_text"), 0);
}

#[test]
fn a_person_turns_pages_off_and_on() {
    let bed = Bed::new("switch");
    let home = bed.crag_home();
    let file = home.join("config.toml");
    assert!(!are_off(&home) && !turn(&home, true).unwrap());
    assert!(!file.exists(), "nothing is written for what is so anyway");
    fs::write(&file, "db = \"/a/b.db\"\n[more]\nx = 1\n").unwrap();
    assert!(turn(&home, false).unwrap() && are_off(&home));
    assert!(!turn(&home, false).unwrap());
    let said = fs::read_to_string(&file).unwrap();
    assert_eq!(said, "pages = false\ndb = \"/a/b.db\"\n[more]\nx = 1\n");
    assert!(turn(&home, true).unwrap() && !are_off(&home));
    let said = fs::read_to_string(&file).unwrap();
    assert_eq!(said, "db = \"/a/b.db\"\n[more]\nx = 1\n");
    let top = bed.repository("shop", &THREE);
    bed.stand(&top);
    bed.tidy();
    clear(&bed.conn).unwrap();
    assert_eq!(bed.ask(&top, ASKS_PORT), Found::default());
    assert!(!bed.has_in_files("kettle listens") && !waits(&bed.conn).unwrap());
}

#[test]
fn a_ledger_from_before_pages_moves_on_by_itself() {
    let bed = Bed::new("before");
    let as_before = "DROP TABLE page_place; DROP TABLE page_file; DROP TABLE page_text;
                     DROP TABLE page_shelf;
                     DELETE FROM migrations_run WHERE name = 'pages'; PRAGMA user_version = 82;";
    bed.conn.execute_batch(as_before).unwrap();
    // The first hook after the update does it, and loses nothing.
    let after = open(&bed.db, Who::Hook).unwrap();
    assert!(after.ready);
    assert_eq!(counts(&after.conn).unwrap(), Counts::default());
    // One that is older still waits for `crag tidy`.
    let older = "DELETE FROM migrations_run WHERE name IN ('pages', 'project_folders')";
    after.conn.execute_batch(older).unwrap();
    assert!(!open(&bed.db, Who::Hook).unwrap().ready);
    assert!(open(&bed.db, Who::Bridge).unwrap().ready);
}
