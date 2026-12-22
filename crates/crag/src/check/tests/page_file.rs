//! `crag check --page`: what is on the page, what it can do, and who can read it.

use super::*;

impl Bed {
    /// What the command says about the page, and the page.
    fn page(&self, more: &[&str]) -> (String, String) {
        let file = crag_core::paths::slash(self.dir.join("page.html"));
        let (said, code) = self.try_page(&[&["--page", &file], more].concat());
        assert_eq!(code, 0, "{said}");
        (said, std::fs::read_to_string(file).unwrap())
    }

    fn try_page(&self, words: &[&str]) -> (String, i32) {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let asked = Asked::read(&words).unwrap();
        let file = asked.page.clone().unwrap();
        let home = self.dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let db = || self.dir.join("engine.db");
        asked.write_page(file.as_deref(), &self.repo(), &home, db)
    }
}

/// What a browser shows of it, a line for each piece.
fn shown(page: &str) -> String {
    let (_, body) = page.split_once("<body>").unwrap();
    let pieces = body.split(['<', '>']).skip(2).step_by(2);
    let pieces = pieces.map(|piece| {
        let piece = piece.replace("&#39;", "'").replace("&quot;", "\"");
        let piece = piece.replace("&lt;", "<").replace("&gt;", ">");
        piece.replace("&amp;", "&").trim().to_string()
    });
    let pieces: Vec<String> = pieces.filter(|piece| !piece.is_empty()).collect();
    pieces.join("\n") + "\n"
}

/// The first of the notes whose words these are, up to where the next one starts.
fn note_of<'p>(page: &'p str, words: &str) -> &'p str {
    let notes = page.split("<div class=\"note").skip(1);
    let mut notes = notes.filter(|note| shown(&format!("<body><{note}")).contains(words));
    notes.next().unwrap()
}

#[test]
fn it_has_every_decision_with_who_when_what_about_and_what_stood_before() {
    let bed = Bed::new("page");
    bed.save(EMILY, 2, bed.note("Add the tax at checkout", &[TOTAL]));
    bed.save(JOSH, 9, bed.note("Leave the tax out", &[TOTAL]));
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
    let mut other = bed.note("Keep the old sign-in page until March", &["src/other.ts"]);
    other.subject = Some("signin.page".into());
    bed.save(JOSH, 17, other);
    let mut plain = bed.note("We meet on Mondays", &[]);
    plain.subject = Some("meetings".into());
    bed.decide(JOSH, 17, plain);
    let (said, page) = bed.page(&[]);
    let file = crag_core::paths::slash(bed.dir.join("page.html"));
    let expected = format!(
        "2 decisions about files of backend are in {file}\n\
         Open it with a double click. It needs no internet.\n\
         Only this account can read the file. Whoever you give it to can read everything in it.\n"
    );
    assert_eq!(said, expected);

    let text = shown(&page);
    assert_no_colons(&text);
    let start = "crag\nWhat was decided\nabout backend\n2 decisions stand.\n1 more note names no \
                 file, so no pull request shows it. It is not here.\n";
    assert!(text.starts_with(start), "{text}");
    assert!(text.contains("Whoever has this file can read everything in it.\n"));
    let first = "\
Decided
Ask Emily Carter first
Emily Carter
December 18, 2026
Signed
Prices include tax. Don't add it at checkout.
Read the whole note
Prices include tax. Don't add it at checkout.
Emily said so when the total was wrong.
src/checkout/total.ts
";
    assert!(text.contains(first), "{text}");
    let before = "\
What stood before
Josh Miller
December 9, 2026
Signed
Leave the tax out
";
    assert!(text.contains(before), "{text}");
    let more = "1 more note before that\nEmily Carter\nDecember 2, 2026\n";
    assert!(text.contains(more), "{text}");
    assert!(text.contains("\nKeep the old sign-in page until March\n"));
    assert!(!text.contains("We meet on Mondays") && !text.contains("Still open"));
    assert_eq!(
        text.matches("Ask ").count(),
        2,
        "one more says how to renew the page"
    );
}

#[test]
fn what_nobody_has_settled_comes_first() {
    let bed = Bed::decided("page-open");
    let mut answer = bed.note("Add the tax", &[]);
    answer.story = "Add the tax".into();
    bed.put(JOSH, micros(17), answer, &[]);
    let mut other = bed.note("Round at the end", &["src/other.ts"]);
    other.subject = Some("rounding".into());
    bed.decide(EMILY, 19, other);
    let (said, page) = bed.page(&[]);
    let both = "1 decision and 1 open question about files of backend are in ";
    assert!(said.starts_with(both), "{said}");
    let text = shown(&page);
    assert!(text.contains("\n2 answers to one question\n"), "{text}");
    assert!(
        text.contains("\n1 decision stands. 1 question is still open.\n"),
        "{text}"
    );
    let (open, decided) = text.split_once("\nDecided\n").unwrap();
    let (_, open) = open.split_once("\nStill open\n").unwrap();
    let says = "Nobody has said which of these answers holds. The next note about it settles that.";
    assert!(open.starts_with(says), "{open}");
    assert!(
        open.contains(TAX) && open.contains("\nAdd the tax\nIt names no file.\n"),
        "{open}"
    );
    assert!(
        decided.contains("Round at the end") && !decided.contains(TAX),
        "{decided}"
    );
}

/// Somebody added a detail to a decision and named no file.
#[test]
fn a_decision_whose_newest_note_names_no_file_is_still_on_it() {
    let bed = Bed::decided("page-detail");
    let more = "Prices include tax, and shipping too";
    bed.save(EMILY, 19, bed.note(more, &[]));
    let text = shown(&bed.page(&[]).1);
    let says = format!("\n{more}\nRead the whole note\n");
    assert!(text.contains(&says), "{text}");
    let says = format!("{TOTAL}\nIt names no file. The note before it does.\n");
    assert!(text.contains(&says), "{text}");
    assert!(
        !text.contains("names no file, so no pull request"),
        "{text}"
    );
}

#[test]
fn it_says_who_signed_and_who_did_not() {
    let bed = Bed::new("page-signed");
    let mut late = bed.note("Signed later on", &[TOTAL]);
    late.subject = Some("late".into());
    late.entered = Some(Late::Moved);
    late.saved_at = Some(micros(3));
    late.written_by = vec![("person".into(), "Ashley Brown".into())];
    bed.decide(SARAH, 16, late);
    bed.decide(EMILY, 18, bed.note(TAX, &[TOTAL]));
    let unsigned = "INSERT INTO insights (project, type, content, headline, created_at, status, \
                    origin) VALUES ('backend', 'decision', 'By hand', 'By hand', \
                    '2026-12-19T12:00:00+00:00', 'active', 'ledger')";
    bed.conn.execute(unsigned, []).unwrap();
    let id = bed.conn.last_insert_rowid();
    let core = "INSERT INTO note_origin (note_id, core) VALUES (?1, ?2)
                ON CONFLICT (note_id) DO UPDATE SET core = excluded.core";
    bed.conn.execute(core, [id, bed.core]).unwrap();
    let file = "INSERT INTO note_files (note_id, path, rel) VALUES (?1, ?2, ?2)";
    bed.conn.execute(file, (id, TOTAL)).unwrap();
    record::remove(
        &bed.conn,
        &installed(EMILY),
        bed.core,
        "sarah-laptop",
        1,
        &[],
    )
    .unwrap();

    let text = shown(&bed.page(&[]).1);
    let by_hand = format!("December 19, 2026\nNot signed\nBy hand\n{TOTAL}\nNote #{id}\n");
    assert!(text.contains(&by_hand), "{text}");
    let late = "sarah-laptop\nDecember 3, 2026\nSigned later\nSigned later on\n";
    assert!(text.contains(late), "{text}");
    let left = "sarah-laptop put this note here and says Ashley Brown wrote it. The seat of \
                sarah-laptop has ended.\n";
    assert!(text.contains(left), "{text}");
    for meaning in [
        "Signed\nA computer",
        "Signed later\nIt was",
        "Not signed\ncrag cannot",
    ] {
        assert!(text.contains(meaning), "{text}");
    }
    let (_, page) = Bed::decided("page-all-signed").page(&[]);
    assert!(!shown(&page).contains("Not signed"));
}

/// Somebody on the team writes a note to get something into the page of everybody
/// else.
#[test]
fn a_note_with_markup_in_it_is_shown_as_text() {
    let bed = Bed::new("page-markup");
    let evil = "</style></h3><script>alert(\"1\")</script><img src=x onerror='alert(2)'>";
    let file = "src/<b onclick=x>.ts";
    let mut note = bed.note(evil, &[file]);
    note.story = format!("{evil}\n<!-- --><meta http-equiv=refresh content='0;url=//x.example'>");
    note.entered = Some(Late::Moved);
    note.written_by = vec![("person".into(), "<u>Ashley</u>".into())];
    bed.decide(EMILY, 18, note);
    bed.write(
        SETTINGS,
        "[people.emilycarter]\nname = '<s>Emily</s> \" x'\nwriters = ['emily']\n",
    );
    bed.commit(19);
    let (_, page) = bed.page(&[]);
    let text = shown(&page);
    for words in [evil, file, "<s>Emily</s> \" x", "<u>Ashley</u>"] {
        assert!(text.contains(words), "{words}\n{text}");
    }
    // Every tag in it is one of its own.
    let tags = page.split('<').skip(1).map(|tag| {
        let end = tag.find([' ', '>', '\n']).unwrap();
        tag[..end].trim_start_matches('/').to_string()
    });
    let tags: std::collections::BTreeSet<String> = tags.collect();
    for tag in [
        "script",
        "img",
        "b onclick",
        "i",
        "s",
        "u",
        "iframe",
        "link",
        "a",
    ] {
        assert!(!tags.contains(tag), "{tag}");
    }
    assert_eq!(page.matches("<meta ").count(), 6);
}

/// It opens from a disk, and nothing in it asks anybody for anything.
#[test]
fn it_loads_nothing_and_runs_nothing() {
    let (_, page) = Bed::decided("page-alone").page(&[]);
    assert!(page.starts_with("<!doctype html>\n<!-- crag check page -->\n"));
    for word in [
        "<script", "src=", "href=", "url(", "@import", "http://", "https://",
    ] {
        assert!(!page.contains(word), "{word}");
    }
    let (_, policy) = page
        .split_once("Content-Security-Policy\" content=\"")
        .unwrap();
    let (policy, _) = policy.split_once('"').unwrap();
    let start = "default-src 'none'; style-src 'sha256-";
    assert!(policy.starts_with(start), "{policy}");
    let rest = "='; base-uri 'none'; form-action 'none'";
    assert!(policy.ends_with(rest), "{policy}");
}

#[test]
fn it_is_written_for_this_account_and_over_no_other_file() {
    let bed = Bed::decided("page-file");
    let (said, code) = bed.try_page(&["--page"]);
    let home = bed.dir.join("home/crag-decisions-backend.html");
    let shown = crag_core::paths::slash(&home);
    let says = format!("1 decision about files of backend is in {shown}\n");
    assert!(code == 0 && said.starts_with(&says), "{said}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&home).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Again, over the one that is there, and into a folder.
    assert_eq!(bed.try_page(&["--page"]).1, 0);
    let folder = crag_core::paths::slash(bed.dir.join("home"));
    assert!(bed.try_page(&["--page", &folder]).0.contains(&shown));

    let before = std::fs::read(bed.repo().join(TOTAL)).unwrap();
    let (said, code) = bed.try_page(&["--page", TOTAL]);
    let says = "crag could not write the page.\n";
    assert!(code == 2 && said.starts_with(says), "{said}");
    assert!(
        said.contains("is there already and is no page of crag."),
        "{said}"
    );
    assert_eq!(std::fs::read(bed.repo().join(TOTAL)).unwrap(), before);

    // A repository is for everybody who has it.
    let inside = "It is inside a git repository. Leave it out of your commits.\n";
    let (said, _) = bed.try_page(&["--page", "decisions.html"]);
    assert!(said.ends_with(inside), "{said}");
    bed.write(".gitignore", "decisions.html\n");
    let (said, _) = bed.try_page(&["--page", "decisions.html"]);
    assert!(!said.contains(inside), "{said}");
}

/// A file from `crag core export` gives the same page, but for the numbers of the
/// notes.
#[test]
fn an_export_gives_the_same_page() {
    let bed = Bed::decided("page-export");
    let (_, ledger) = bed.page(&[]);
    let (_, file) = bed.page(&["--record", &bed.export()]);
    assert!(note_of(&ledger, TAX).contains("Note #"));
    assert!(!shown(&file).contains('#'));
    let without: Vec<&str> = ledger
        .lines()
        .filter(|line| !line.contains("Note #"))
        .collect();
    let same: Vec<&str> = file
        .lines()
        .filter(|line| !line.contains("\"foot\""))
        .collect();
    assert_eq!(without, same);
}

#[test]
fn a_file_has_the_name_it_has_now_and_a_page_without_decisions_says_so() {
    let bed = Bed::new("page-names");
    let (said, page) = bed.page(&[]);
    assert!(
        said.starts_with("No note about backend names a file yet. The page is in "),
        "{said}"
    );
    let text = shown(&page);
    assert!(
        text.contains("\nNo note names a file yet. A decision is here once it does.\n"),
        "{text}"
    );
    assert!(!text.contains("Decided\n"), "{text}");

    let all: Vec<String> = (0..9).map(|n| format!("src/{n}.ts")).collect();
    let all: Vec<&str> = [TOTAL]
        .into_iter()
        .chain(all.iter().map(String::as_str))
        .collect();
    bed.decide(EMILY, 15, bed.note(TAX, &all));
    bed.git(16, &["mv", TOTAL, "src/total.ts"]);
    bed.commit(16);
    let text = shown(&bed.page(&[]).1);
    let names = format!("src/total.ts\nwas\n{TOTAL}\nsrc/0.ts\n");
    assert!(text.contains(&names), "{text}");
    assert!(
        text.contains("src/4.ts\n4 more files\nsrc/5.ts\n"),
        "{text}"
    );
}

#[test]
fn it_is_about_no_change() {
    for more in [&["--head", "HEAD"][..], &["--json"], &["--github"]] {
        let words: Vec<String> = ["--page"]
            .iter()
            .chain(more)
            .map(|w| w.to_string())
            .collect();
        let why = Asked::read(&words).unwrap_err().to_string();
        assert!(why.contains("It goes with --re"), "{why}");
    }
    let bed = Bed::decided("page-unread");
    let (said, code) = bed.try_page(&["--page", "--db", "/nowhere.db"]);
    let says = "crag could not read your team's notes.\nThere is no ledger at ";
    assert!(code == 2 && said.starts_with(says), "{said}");
}
