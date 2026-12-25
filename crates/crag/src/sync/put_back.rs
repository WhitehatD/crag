//! A server whose file is put back to an earlier day, as after a disk that broke. Nobody
//! runs a command for it: each computer finds out by itself, and what the file lost comes
//! back from them.

use super::tests::{Bed, Between, Machine};
use super::*;
use crate::serve::for_test;

/// A server that computers reach through something that can lead them to another one, and
/// two computers in one core.
fn shared_by_two(name: &str) -> (Bed, Between, Machine, Machine) {
    let bed = Bed::new(name);
    let between = Between::new(&bed.url);
    let laptop = bed.machine("laptop", "backend");
    laptop.make();
    laptop.save("first", "said before the copy");
    laptop.share(&between.url).unwrap();
    let desktop = bed.member(&laptop, "desktop");
    laptop.synced();
    desktop.synced();
    (bed, between, laptop, desktop)
}

/// The server's file as it is now.
fn copied(bed: &Bed, name: &str) -> PathBuf {
    let to = bed.dir.join(format!("{name}.db"));
    let sql = "VACUUM INTO ?1";
    bed.db().execute(sql, [to.to_str().unwrap()]).unwrap();
    to
}

/// A server that runs on that copy takes the place of the first. Gives a look into its file.
fn put_back(between: &Between, copy: &Path) -> Connection {
    between.leads_to(&for_test(copy));
    Connection::open(copy).unwrap()
}

/// Somebody came or left after the copy was made, so the team in it is an old one. The owner
/// makes it anew, the other computer asks to be let in, and the owner's next sync does that.
fn in_again(owner: &Machine, other: &Machine) {
    owner.synced();
    let _ = other.sync();
    owner.synced();
    other.synced();
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn stories(m: &Machine) -> Vec<String> {
    let sql = "SELECT i.content FROM insights i JOIN note_origin o ON o.note_id = i.id
                WHERE o.core = ?1 AND i.status IS NOT 'deleted' ORDER BY i.content";
    let mut stmt = m.conn.prepare(sql).unwrap();
    let all = stmt.query_map([m.core()], |r| r.get(0)).unwrap();
    all.collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn what_the_server_lost_comes_back_and_everybody_gets_what_is_new() {
    for desktop_first in [false, true] {
        let name = format!("back-{desktop_first}");
        let (bed, between, laptop, desktop) = shared_by_two(&name);
        let copy = copied(&bed, "earlier");
        laptop.save("second", "lost by the laptop");
        laptop.synced();
        desktop.save("third", "lost by the desktop");
        desktop.synced();
        laptop.synced();
        desktop.synced();

        let db = put_back(&between, &copy);
        let before = count(&db, "SELECT COUNT(*) FROM entries");
        // It saves something before anybody else notices. The server gives it a place that
        // the other computer had read already.
        let (one, other) = match desktop_first {
            true => (&desktop, &laptop),
            false => (&laptop, &desktop),
        };
        one.save("fourth", "said after it was put back");
        let done = one.synced();
        assert!(done.went_back);
        assert_eq!(done.pulled, 0, "it had all of that");
        assert!(done.pushed >= 3, "{done:?}");
        assert!(count(&db, "SELECT COUNT(*) FROM entries") >= before + 3);
        let done = other.synced();
        assert!(done.went_back);
        assert_eq!(done.notes, 1, "the new one");
        // The first gave everything back, so there is nothing left to send.
        assert_eq!(done.pushed, 0, "{done:?}");

        let all = [
            "lost by the desktop",
            "lost by the laptop",
            "said after it was put back",
            "said before the copy",
        ];
        assert_eq!(stories(&laptop), all);
        assert_eq!(stories(&desktop), all);
        // From then on it is a sync like any other, both ways.
        for (from, to) in [(&laptop, &desktop), (&desktop, &laptop)] {
            from.save("s", "goes on");
            assert!(!from.synced().went_back);
            let done = to.synced();
            assert_eq!((done.notes, done.went_back), (1, false));
        }
        // Somebody new gets all of it from that server.
        let tower = bed.member(&laptop, "tower");
        tower.synced();
        assert_eq!(stories(&tower), stories(&laptop));
        for m in [&laptop, &desktop, &tower] {
            m.assert_verifies();
        }
    }
}

/// Words that somebody erased were in the copy. They go again, whoever syncs first.
#[test]
fn words_that_were_erased_do_not_stay_on_a_server_that_was_put_back() {
    let (bed, between, laptop, desktop) = shared_by_two("back-words");
    let secret = laptop.save("secret", "the password is hunter2");
    laptop.synced();
    desktop.synced();
    let copy = copied(&bed, "earlier");
    laptop.delete(secret);
    laptop.synced();
    desktop.synced();

    let db = put_back(&between, &copy);
    let whole = "SELECT COUNT(*) FROM entries WHERE payload IS NOT NULL";
    let before = count(&db, whole);
    let done = desktop.synced();
    assert!(done.went_back);
    assert_eq!(done.forgotten, 1, "{done:?}");
    assert_eq!(count(&db, whole), before - 1);
    assert_eq!(desktop.words("hunter2"), 0);
    laptop.synced();
    assert_eq!(laptop.words("hunter2"), 0);
}

/// Whoever was taken out after the copy was made has a token there that works again. It
/// is taken out again as soon as an owner syncs, and nobody sends it anything before.
#[test]
fn whoever_was_taken_out_since_gets_nothing_from_a_server_that_was_put_back() {
    let (bed, between, laptop, desktop) = shared_by_two("back-out");
    let tower = bed.member(&laptop, "tower");
    for m in [&laptop, &desktop, &tower] {
        m.synced();
    }
    let copy = copied(&bed, "earlier");
    laptop.remove("tower").unwrap();
    desktop.synced();

    put_back(&between, &copy);
    desktop.save("s", "not for the tower");
    let why = format!("{:#}", desktop.sync().unwrap_err());
    assert!(why.contains("let in again"), "{why}");
    let _ = tower.sync();
    assert!(!stories(&tower).contains(&"not for the tower".into()));

    in_again(&laptop, &desktop);
    assert!(tower.sync().is_err());
    laptop.save("s", "nor is this");
    laptop.synced();
    desktop.synced();
    laptop.synced();
    let _ = tower.sync();
    assert_eq!(stories(&desktop), stories(&laptop));
    assert!(stories(&laptop).contains(&"not for the tower".into()));
    for story in ["not for the tower", "nor is this"] {
        assert!(!stories(&tower).contains(&story.to_string()), "{story}");
    }
}

/// Whoever came after the copy was made is not known there. Nothing they wrote is lost, and
/// one more invite is all it takes.
#[test]
fn whoever_came_since_is_let_in_again_with_everything_they_wrote() {
    let (bed, between, laptop, desktop) = shared_by_two("back-in");
    let copy = copied(&bed, "earlier");
    let den = bed.member(&laptop, "den");
    den.save("s", "from the den");
    den.synced();
    laptop.synced();
    desktop.synced();

    put_back(&between, &copy);
    let why = format!("{:#}", den.sync().unwrap_err());
    assert!(why.contains("not a member"), "{why}");
    in_again(&laptop, &desktop);
    assert!(stories(&desktop).contains(&"from the den".into()));
    den.save("s", "saved while it was out");
    let line = laptop.invite("den").unwrap().line;
    den.join(&line).unwrap();
    laptop.synced();
    den.synced();
    laptop.synced();
    desktop.synced();
    assert!(stories(&desktop).contains(&"saved while it was out".into()));
    assert_eq!(stories(&den), stories(&laptop));
    assert_eq!(stories(&desktop), stories(&laptop));
}

/// A file from before there were marks gets one for each core, and a ledger from before that
/// reads the server from the start once, without a word about it.
#[test]
fn what_was_there_before_marks_goes_on() {
    let (bed, between, laptop, desktop) = shared_by_two("back-old");
    let copy = copied(&bed, "before");
    let db = Connection::open(&copy).unwrap();
    db.execute_batch(
        "DROP TRIGGER entries_come; DROP TRIGGER entries_lose_words; DROP TABLE marks",
    )
    .unwrap();
    drop(db);
    let db = put_back(&between, &copy);
    let marks = "SELECT COUNT(*) FROM marks WHERE length(mark) = 16";
    assert_eq!(count(&db, marks), 1);
    for m in [&laptop, &desktop] {
        m.conn
            .execute("UPDATE core_remotes SET mark = NULL", [])
            .unwrap();
        let done = m.synced();
        assert_eq!((done.went_back, done.pushed, done.notes), (false, 0, 0));
    }
    laptop.save("s", "goes on");
    laptop.synced();
    assert_eq!(desktop.synced().notes, 1);
}

/// Numbers below the one it is asked with, always the same for one seed.
fn dice(seed: u64) -> impl FnMut(usize) -> usize {
    let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    move |of| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        usize::try_from(random % of as u64).unwrap()
    }
}

/// Copies a file that a server may be writing to.
fn copy_of(from: &Path, to: PathBuf) -> PathBuf {
    let from = Connection::open(from).unwrap();
    from.busy_timeout(Duration::from_secs(10)).unwrap();
    from.execute("VACUUM INTO ?1", [to.to_str().unwrap()])
        .unwrap();
    to
}

/// Three computers work as they like, and the server is put back to one of its earlier
/// copies again and again, also to one from before the last time, and also in the middle of a
/// sync. Replies are lost on the way as well. In the end everybody has everything, the server
/// too, and nothing that was erased.
#[test]
fn whatever_happens_in_between_everybody_ends_with_the_same() {
    for seed in 1..=12_u64 {
        let (bed, between, laptop, desktop) = shared_by_two(&format!("back-any-{seed}"));
        let tower = bed.member(&laptop, "tower");
        for m in [&laptop, &desktop, &tower, &laptop] {
            m.synced();
        }
        let all = [&laptop, &desktop, &tower];
        let mut any = dice(seed);
        let mut now = bed.dir.join("cores.db");
        let copy = |from: &Path, name: String| copy_of(from, bed.dir.join(name));
        let mut copies = vec![copy(&now, "copy-first.db".into())];
        let mut erased = Vec::new();
        for step in 0..70 {
            let m = all[any(3)];
            const CALLS: [&str; 5] = [
                "/v2/keys",
                "/v2/pull",
                "/v2/writers",
                "/v2/push",
                "/v2/forget",
            ];
            match any(14) {
                0..=4 => {
                    m.save(
                        &format!("subject {step}"),
                        &format!("note {step} of {seed}"),
                    );
                }
                5 => {
                    let story = format!("erased {step} of {seed}");
                    let note = m.save(&format!("subject {step}"), &story);
                    m.synced();
                    m.delete(note);
                    erased.push(story);
                }
                6 => copies.push(copy(&now, format!("copy-{step}.db"))),
                7 => {
                    let earlier = &copies[any(copies.len())];
                    now = copy(earlier, format!("now-{step}.db"));
                    between.leads_to(&for_test(&now));
                }
                8 => {
                    between.lose(CALLS[any(CALLS.len())]);
                    let _ = m.sync();
                    between.allow();
                }
                9 => {
                    let earlier = &copies[any(copies.len())];
                    now = copy(earlier, format!("now-{step}.db"));
                    between.turn(CALLS[any(CALLS.len())], &for_test(&now));
                    let _ = m.sync();
                    between.allow();
                }
                _ => {
                    m.synced();
                }
            }
        }
        for _ in 0..3 {
            all.iter().for_each(|m| drop(m.synced()));
        }
        let notes = stories(&laptop);
        for m in all {
            assert_eq!(stories(m), notes, "seed {seed}");
            m.assert_verifies();
            let done = m.synced();
            let quiet = (done.pulled, done.pushed, done.forgotten, done.went_back);
            assert_eq!(quiet, (0, 0, 0, false), "seed {seed}");
        }
        assert!(notes.len() > 5, "seed {seed} did something: {notes:?}");
        // The server has each entry anybody has, and no words of one that was erased.
        let db = Connection::open(&now).unwrap();
        let there = count(&db, "SELECT COUNT(DISTINCT id) FROM entries");
        let here: i64 = laptop.one(
            "SELECT COUNT(*) FROM record_entries WHERE core = ?1",
            laptop.core(),
        );
        assert_eq!(there, here, "seed {seed}");
        for story in erased {
            assert!(!notes.contains(&story), "{story}");
        }
        let ids = "SELECT e.id FROM record_entries e JOIN record_entries d ON d.about = e.n
                    WHERE d.kind = 5 AND d.state = 0 AND e.core = ?1";
        let mut stmt = laptop.conn.prepare(ids).unwrap();
        let ids = stmt.query_map([laptop.core()], |r| r.get::<_, Vec<u8>>(0));
        for id in ids.unwrap() {
            let sql = "SELECT COUNT(*) FROM entries WHERE id = ?1 AND payload IS NOT NULL";
            let whole: i64 = db.query_row(sql, [id.unwrap()], |r| r.get(0)).unwrap();
            assert_eq!(whole, 0, "seed {seed}: erased words are on the server");
        }
    }
}

/// The server is put back once, while people are taken out and let in again, each time with
/// another key of the core, by an owner who has two computers. Those go on without anybody's
/// help, although each may have made keys the other never saw. Whoever the server does not
/// know any more is let in once more in the end, and then everybody has everything, also what
/// was written outside.
#[test]
fn whoever_comes_and_goes_in_between_everybody_ends_with_the_same() {
    for seed in 1..=8_u64 {
        let (bed, between, laptop, desktop) = shared_by_two(&format!("back-people-{seed}"));
        let tower = bed.member(&laptop, "tower");
        let second = bed.machine("second", "work");
        second.clone_of(&laptop);
        let line = devices::add(&laptop.conn, &laptop.install, "second").unwrap();
        let joined = devices::join(&second.conn, &second.install, &line.line).unwrap();
        assert!(joined.iter().all(|(_, joined)| joined.is_ok()));
        for m in [&laptop, &second, &laptop] {
            m.synced();
        }
        let owners = [&laptop, &second];
        let others = [("desktop", &desktop), ("tower", &tower)];
        let let_in = |owner: &Machine, label: &str, m: &Machine| {
            let _ = owner.remove(label);
            let invited = owner.invite(label)?;
            m.join(&invited.line)
        };
        let mut any = dice(seed);
        let mut now = bed.dir.join("cores.db");
        let copy = |from: &Path, name: String| copy_of(from, bed.dir.join(name));
        let mut copies = vec![copy(&now, "copy-first.db".into())];
        let mut written = 0;
        let breaks = 20 + any(30);
        for step in 0..60 {
            if step == breaks {
                let earlier = &copies[any(copies.len())];
                now = copy(earlier, format!("now-{step}.db"));
                between.leads_to(&for_test(&now));
            }
            let ((label, m), owner) = (others[any(2)], owners[any(2)]);
            match any(11) {
                0..=2 => {
                    let m = [owner, m][any(2)];
                    m.save(&format!("s{step}"), &format!("note {step} of {seed}"));
                    written += 1;
                }
                3 => copies.push(copy(&now, format!("copy-{step}.db"))),
                4 => drop(owner.remove(label)),
                5 => drop(let_in(owner, label, m)),
                6..=7 => drop(m.sync()),
                _ => drop(owner.sync()),
            }
        }
        // The one may have to let the other in again.
        for m in [&laptop, &second].repeat(4) {
            let _ = m.sync();
        }
        for (label, m) in [("laptop", &laptop), ("second", &second)] {
            if let Err(why) = m.sync() {
                panic!("seed {seed}, {label}: {why:#}");
            }
        }
        for (label, m) in others {
            if let Err(why) = m.sync() {
                let_in(&laptop, label, m)
                    .unwrap_or_else(|e| panic!("seed {seed}: {why:#}, then {e:#}"));
            }
        }
        for _ in 0..3 {
            for m in [&laptop, &second, &desktop, &tower] {
                m.synced();
            }
        }
        let notes = stories(&laptop);
        // One that `shared_by_two` made is there as well.
        assert_eq!(notes.len(), written + 1, "seed {seed}");
        for m in [&laptop, &second, &desktop, &tower] {
            assert_eq!(stories(m), notes, "seed {seed}");
            m.assert_verifies();
            let done = m.synced();
            let quiet = (done.pulled, done.pushed, done.went_back);
            assert_eq!(quiet, (0, 0, false), "seed {seed}");
        }
    }
}
