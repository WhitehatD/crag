//! Whether usage counts may leave this computer: what its owner answered, and
//! the rules over that answer. Nothing here uses the network; the binary asks
//! the question and sends the report.
//!
//! Every function takes crag's folder (`~/.crag`), so a daemon, a hook or a
//! command that ends at once all follow the same rules.
//!
//! Two files, because two sides write. `telemetry.toml` holds the answer, and
//! only a command somebody ran writes it, one at a time ([`alone`]).
//! `telemetry-sent.toml` holds when the last report went, and only a sender writes
//! it once there is a yes. With one file, a sender that read a yes could write it
//! back over a no given meanwhile. Both are outside the folder with the copies of the
//! reports, which a person may delete.

use crate::store::stamp;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Under what the reports of a computer without an account are kept.
pub const ANONYMOUS: &str = "anonymous";

/// The least time between two reports, in microseconds.
const A_DAY: u64 = 86_400_000_000;

/// How far back a finished day that was not sent is still sent.
const DAYS_BACK: u64 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
}

/// What this computer's owner said about usage counts. The default is a
/// computer whose owner has not been asked, which sends nothing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Choice {
    pub answer: Option<Answer>,
    /// How the answer was given, as `crag telemetry status` says it.
    pub how: String,
    /// When, as a ledger timestamp.
    pub at: String,
    /// What a yes was said to: [`ANONYMOUS`], or the account that was named in
    /// the question. A yes to one is not a yes to another.
    pub covers: String,
    /// The first day a report may be about. Nothing counted before a yes is sent.
    pub from: String,
    /// The random number reports go under. It is made with each yes and goes
    /// with each no, so what is sent after a no cannot be joined to what was
    /// sent before it.
    pub install: String,
    /// What the question was about when somebody left it without an answer. It
    /// is not asked again after every command.
    pub left_open: String,
}

impl Choice {
    /// Whether a report that is kept under `under` may leave. A yes that does
    /// not say what it was for, or from which day on, is none.
    pub fn allows(&self, under: &str) -> bool {
        self.answer == Some(Answer::Yes)
            && self.covers == under
            && !under.is_empty()
            && is_install(&self.install)
            && stamp::parse_iso_micros(&self.from).is_some()
    }

    /// Whether the owner has still to answer for `under`.
    pub fn is_open(&self, under: &str) -> bool {
        self.answer != Some(Answer::No) && !self.allows(under)
    }
}

fn file(crag_home: &Path) -> PathBuf {
    crag_home.join("telemetry.toml")
}

/// Where the reports that were sent are kept.
pub fn folder(crag_home: &Path) -> PathBuf {
    crag_home.join("telemetry")
}

fn read(path: &Path) -> Option<toml::Value> {
    std::fs::read_to_string(path).ok()?.parse().ok()
}

fn text(v: &toml::Value, key: &str) -> String {
    let found = v.get(key).and_then(toml::Value::as_str);
    found.unwrap_or_default().to_string()
}

/// 32 lowercase hexadecimal digits.
pub fn is_install(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A new random number, from the operating system and from nothing else.
fn number() -> io::Result<String> {
    let random = crag_crypto::random::<16>().map_err(io::Error::other)?;
    Ok(crag_crypto::encoding::hex(random.expose()))
}

/// The answer on file. A file that is missing or cannot be read is no answer.
///
/// Versions up to 1.0.8 wrote `enabled`. A no there is a no. A yes is not
/// taken for one: those versions also turned counts on without asking, and
/// their file does not say which it was.
pub fn load(crag_home: &Path) -> Choice {
    let Some(v) = read(&file(crag_home)) else {
        return Choice::default();
    };
    match v.get("enabled") {
        None => {}
        Some(enabled) if enabled.as_bool() == Some(false) => {
            return Choice {
                answer: Some(Answer::No),
                how: "in an earlier version of crag".into(),
                ..Choice::default()
            };
        }
        // Its random number goes with it.
        Some(_) => return Choice::default(),
    }
    Choice {
        answer: match text(&v, "choice").as_str() {
            "yes" => Some(Answer::Yes),
            "no" => Some(Answer::No),
            _ => None,
        },
        how: text(&v, "how"),
        at: text(&v, "at"),
        covers: text(&v, "covers"),
        from: text(&v, "from"),
        install: text(&v, "install"),
        left_open: text(&v, "left_open"),
    }
}

/// Writes the answer. `enabled` is never written: an earlier version that is
/// still running finds none, takes that for a no and sends nothing.
fn save(crag_home: &Path, c: &Choice) -> io::Result<()> {
    let mut out = String::from(
        "# Whether crag may send usage counts, once a day. Change it with\n\
         # `crag telemetry on` or `crag telemetry off`; `crag telemetry status` says more.\n",
    );
    let answer = match c.answer {
        Some(Answer::Yes) => "yes",
        Some(Answer::No) => "no",
        None => "",
    };
    for (key, value) in [
        ("choice", answer),
        ("how", &c.how),
        ("at", &c.at),
        ("covers", &c.covers),
        ("from", &c.from),
        ("install", &c.install),
        ("left_open", &c.left_open),
    ] {
        if !value.is_empty() {
            out += &format!("{key} = {}\n", toml::Value::String(value.into()));
        }
    }
    replace(&file(crag_home), &out)
}

/// Runs `f` while no other command changes the answer. Whoever reads it and writes it
/// back does both in here, or a no given between the two would be lost.
fn alone<T>(crag_home: &Path, f: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    std::fs::create_dir_all(crag_home)?;
    let lock = locked(&crag_home.join("telemetry.lock"))?;
    lock.lock()?;
    f()
}

fn locked(path: &Path) -> io::Result<File> {
    let mut how = OpenOptions::new();
    how.create(true).truncate(false).write(true).open(path)
}

/// Writes a whole file under another name and renames it, so nobody reads half
/// of one.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let part = path.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&part, text)?;
    crate::private_file::put(&part, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

/// The owner said yes to reports kept under `under`, of days from `from` on.
/// A yes that is there for the same stays as it was.
pub fn say_yes(
    crag_home: &Path,
    how: &str,
    under: &str,
    from: &str,
    now: u64,
) -> io::Result<Choice> {
    alone(crag_home, || {
        let before = load(crag_home);
        if before.allows(under) {
            return Ok(before);
        }
        // From now on this file is there, and one that is gone was deleted.
        if !sent_file(crag_home).exists() {
            write_sent(crag_home, &Sent::default())?;
        }
        let choice = Choice {
            answer: Some(Answer::Yes),
            how: how.into(),
            at: stamp::iso_of_micros(now),
            covers: under.into(),
            from: from.into(),
            install: number()?,
            left_open: String::new(),
        };
        save(crag_home, &choice)?;
        Ok(choice)
    })
}

/// The owner said no. It holds for every report from this computer, whatever
/// account it is linked to now or later.
pub fn say_no(crag_home: &Path, how: &str, now: u64) -> io::Result<Choice> {
    let choice = Choice {
        answer: Some(Answer::No),
        how: how.into(),
        at: stamp::iso_of_micros(now),
        ..Choice::default()
    };
    alone(crag_home, || save(crag_home, &choice))?;
    Ok(choice)
}

/// The question about `under` was left without an answer.
pub fn leave_open(crag_home: &Path, under: &str) -> io::Result<()> {
    alone(crag_home, || {
        let choice = Choice {
            left_open: under.into(),
            ..load(crag_home)
        };
        save(crag_home, &choice)
    })
}

/// A new random number for the reports of a computer that sends them.
pub fn renumber(crag_home: &Path) -> io::Result<Option<String>> {
    alone(crag_home, || {
        let mut choice = load(crag_home);
        if choice.answer != Some(Answer::Yes) {
            return Ok(None);
        }
        choice.install = number()?;
        save(crag_home, &choice)?;
        Ok(Some(choice.install))
    })
}

/// Brings the file up to date, before anything else a command does.
///
/// - A file of an earlier version is written anew, which also ends the reports
///   of a daemon of that version ([`save`]).
/// - With `DO_NOT_TRACK` set where this command runs, a yes becomes a no. The
///   daemon is started by the system, so a variable set in a shell never
///   reaches it; the file does.
pub fn settle(crag_home: &Path, do_not_track: bool, now: u64) -> io::Result<()> {
    let is_old = || read(&file(crag_home)).is_some_and(|v| v.get("enabled").is_some());
    if do_not_track && load(crag_home).answer == Some(Answer::Yes) {
        say_no(crag_home, "because DO_NOT_TRACK was set", now)?;
    } else if is_old() {
        alone(crag_home, || match is_old() {
            true => save(crag_home, &load(crag_home)),
            false => Ok(()),
        })?;
    }
    Ok(())
}

/// The day of an instant, as reports name it: a UTC day.
pub fn day_of(micros: u64) -> String {
    stamp::iso_of_micros(micros)[..10].to_string()
}

/// The day after the one `micros` is in.
pub fn next_day(micros: u64) -> String {
    day_of(micros + A_DAY)
}

/// When the day `day` is over. Never, for a text that is no day.
pub fn end_of(day: &str) -> u64 {
    stamp::parse_iso_micros(day).map_or(u64::MAX, |start| start + A_DAY)
}

/// What a sender remembers of its last report.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Sent {
    /// When a report was last tried, whether or not it arrived.
    pub last_try: Option<u64>,
    /// The last day whose report arrived.
    pub through: String,
}

impl Sent {
    /// When the next report may go, the soonest.
    pub fn next_try(&self) -> u64 {
        self.last_try.map_or(0, |at| at.saturating_add(A_DAY))
    }

    /// The finished days at `now` that a report may still be about, the newest
    /// first: from `from` on, after the last that arrived, a week back.
    pub fn days_left(&self, from: &str, now: u64) -> Vec<String> {
        (1..=DAYS_BACK)
            .map(|back| day_of(now.saturating_sub(back * A_DAY)))
            .filter(|day| day.as_str() >= from && *day > self.through)
            .collect()
    }
}

fn sent_file(crag_home: &Path) -> PathBuf {
    crag_home.join("telemetry-sent.toml")
}

/// What was sent last, and whether the file can be relied on. One that cannot be read
/// says that a report was tried at `now`: a report too few, never one too many. So does
/// a time more than a day ahead, which only a changed clock leaves, and a file that is
/// gone although there is a yes, which makes one ([`say_yes`]).
fn look(crag_home: &Path, now: u64) -> (Sent, bool) {
    let path = sent_file(crag_home);
    if !path.exists() && load(crag_home).answer != Some(Answer::Yes) {
        return (Sent::default(), true);
    }
    let v = read(&path);
    let has_none = v.as_ref().is_some_and(|v| text(v, "last_try") == NEVER);
    if has_none {
        return (Sent::default(), true);
    }
    let last_try = v
        .as_ref()
        .and_then(|v| stamp::parse_iso_micros(&text(v, "last_try")))
        .filter(|at| *at <= now.saturating_add(A_DAY));
    let sent = Sent {
        last_try: Some(last_try.unwrap_or(now)),
        through: v.map(|v| text(&v, "through")).unwrap_or_default(),
    };
    (sent, last_try.is_some())
}

/// In place of a time, before the first report.
const NEVER: &str = "never";

/// What this computer remembers of its last report.
pub fn sent(crag_home: &Path, now: u64) -> Sent {
    look(crag_home, now).0
}

fn write_sent(crag_home: &Path, sent: &Sent) -> io::Result<()> {
    let at = sent.last_try.map(stamp::iso_of_micros);
    let mut out = format!(
        "# When crag last sent a usage report. It sends one a day at most.\nlast_try = \"{}\"\n",
        at.as_deref().unwrap_or(NEVER)
    );
    if !sent.through.is_empty() {
        let through = toml::Value::String(sent.through.clone());
        out += &format!("through = {through}\n");
    }
    replace(&sent_file(crag_home), &out)
}

/// The one sender of this computer, for as long as it is held.
pub struct Claim {
    crag_home: PathBuf,
    pub sent: Sent,
    /// The lock ends when the file is closed.
    _lock: File,
}

/// The right to send the one report a day allows. `None` when another process
/// has it, and when the last try was less than a day ago.
pub fn claim(crag_home: &Path, now: u64) -> Option<Claim> {
    // Its copy goes there before a report does.
    std::fs::create_dir_all(folder(crag_home)).ok()?;
    let lock = locked(&crag_home.join("telemetry-sending.lock")).ok()?;
    lock.try_lock().ok()?;
    let (sent, good) = look(crag_home, now);
    if !good {
        // Written down, or every later look would start the day anew.
        write_sent(crag_home, &sent).ok()?;
    }
    (sent.next_try() <= now).then(|| Claim {
        crag_home: crag_home.into(),
        sent,
        _lock: lock,
    })
}

impl Claim {
    /// A report is about to go. To be called before the network is used: a
    /// process that dies while it sends does not send again when it is started
    /// anew. When this cannot be written down nothing may be sent, since the
    /// next look would not know of it.
    pub fn begin(&mut self, now: u64) -> io::Result<()> {
        self.sent.last_try = Some(now);
        write_sent(&self.crag_home, &self.sent)
    }

    /// The report of `day` arrived.
    pub fn arrived(mut self, day: &str) {
        self.sent.through = day.into();
        let _ = write_sent(&self.crag_home, &self.sent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-choice-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn at(iso: &str) -> u64 {
        stamp::parse_iso_micros(iso).unwrap()
    }

    const HOUR: u64 = 3_600_000_000;

    #[test]
    fn nothing_may_leave_before_a_yes_and_nothing_after_a_no() {
        let home = scratch("answers");
        let now = at("2026-12-20T10:00:00Z");
        assert_eq!(load(&home), Choice::default());
        assert!(load(&home).is_open(ANONYMOUS) && !load(&home).allows(ANONYMOUS));

        let yes = say_yes(&home, "when crag asked", ANONYMOUS, "2026-12-20", now).unwrap();
        assert_eq!(load(&home), yes, "the file says the same");
        assert!(yes.allows(ANONYMOUS) && !yes.is_open(ANONYMOUS));
        let again = say_yes(&home, "again", ANONYMOUS, "2026-12-24", now + HOUR).unwrap();
        assert_eq!(again, yes, "a second yes to the same changes nothing");

        let no = say_no(&home, "with crag telemetry off", now + HOUR).unwrap();
        assert_eq!(load(&home), no);
        assert!(!no.allows(ANONYMOUS) && !no.is_open(ANONYMOUS));
        assert_eq!(no.install, "");
        let file = std::fs::read_to_string(file(&home)).unwrap();
        assert!(!file.contains(&yes.install), "{file}");
        let later = say_yes(&home, "x", ANONYMOUS, "2026-12-21", now).unwrap();
        assert_ne!(later.install, yes.install, "and it does not come back");
    }

    #[test]
    fn a_yes_is_for_what_it_was_said_to_and_a_no_is_for_everything() {
        let home = scratch("covers");
        let yes = say_yes(&home, "x", ANONYMOUS, "2026-12-20", 0).unwrap();
        for under in ["account emily", "account josh", ""] {
            assert!(!yes.allows(under) && yes.is_open(under), "{under}");
        }
        let yes = say_yes(&home, "x", "account emily", "2026-12-20", 0).unwrap();
        assert!(yes.allows("account emily") && !yes.allows(ANONYMOUS));
        assert!(!yes.allows("account josh"));
        let no = say_no(&home, "x", 0).unwrap();
        for under in [ANONYMOUS, "account emily"] {
            assert!(!no.allows(under) && !no.is_open(under), "{under}");
        }
    }

    /// What versions up to 1.0.8 made of the file.
    fn old_version_sends(home: &Path) -> bool {
        let v = read(&file(home)).unwrap();
        v.get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false)
            && is_install(&text(&v, "install"))
    }

    #[test]
    fn an_earlier_version_s_file_keeps_its_no_and_not_its_yes() {
        let home = scratch("earlier");
        let install = "0123456789abcdef0123456789abcdef";
        let old = format!(
            "# crag usage reports: counts only.\nenabled = true\ninstall = \"{install}\"\n\
             sent_through = \"2026-12-20\"\n"
        );
        std::fs::write(file(&home), &old).unwrap();
        assert!(old_version_sends(&home), "the test knows the old format");
        assert!(
            load(&home).is_open(ANONYMOUS),
            "that yes was never asked for"
        );
        settle(&home, false, 0).unwrap();
        assert!(!old_version_sends(&home), "an old daemon stops too");
        assert!(load(&home).is_open(ANONYMOUS));
        assert!(!std::fs::read_to_string(file(&home))
            .unwrap()
            .contains(install));

        std::fs::write(file(&home), old.replace("true", "false")).unwrap();
        for settled in [false, true] {
            if settled {
                settle(&home, false, 0).unwrap();
            }
            let c = load(&home);
            assert_eq!(c.answer, Some(Answer::No), "settled: {settled}");
            assert_eq!(c.how, "in an earlier version of crag");
            assert!(!old_version_sends(&home));
        }
    }

    #[test]
    fn an_answer_is_the_same_after_every_later_command() {
        let home = scratch("keeps");
        for yes in [true, false] {
            let given = if yes {
                say_yes(&home, "x", "account emily", "2026-12-20", 7).unwrap()
            } else {
                say_no(&home, "x", 7).unwrap()
            };
            let bytes = std::fs::read(file(&home)).unwrap();
            for _ in 0..3 {
                settle(&home, false, 99).unwrap();
            }
            assert_eq!(load(&home), given);
            assert_eq!(std::fs::read(file(&home)).unwrap(), bytes);
        }
    }

    #[test]
    fn do_not_track_turns_a_yes_into_a_no_and_makes_no_file_of_its_own() {
        let home = scratch("dnt");
        settle(&home, true, 0).unwrap();
        assert!(!file(&home).exists());
        say_yes(&home, "x", ANONYMOUS, "2026-12-20", 0).unwrap();
        settle(&home, true, 0).unwrap();
        let c = load(&home);
        assert_eq!(c.answer, Some(Answer::No));
        assert_eq!(c.how, "because DO_NOT_TRACK was set");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_no_answer() {
        let home = scratch("broken");
        for text in [
            "choice = [",
            "",
            "choice = \"yes\"\n",
            "choice = 1\nenabled = 7\n",
        ] {
            std::fs::write(file(&home), text).unwrap();
            assert!(!load(&home).allows(ANONYMOUS), "{text}");
            assert!(
                !load(&home).allows(""),
                "{text}: a yes to nothing covers nothing"
            );
        }
    }

    #[test]
    fn a_question_left_open_is_noted_and_the_next_answer_takes_its_place() {
        let home = scratch("open");
        leave_open(&home, ANONYMOUS).unwrap();
        assert_eq!(load(&home).left_open, ANONYMOUS);
        assert!(load(&home).is_open(ANONYMOUS));
        assert_eq!(say_no(&home, "x", 0).unwrap().left_open, "");
        assert_eq!(
            renumber(&home).unwrap(),
            None,
            "there is no number after a no"
        );
        let yes = say_yes(&home, "x", ANONYMOUS, "2026-12-20", 0).unwrap();
        let number = renumber(&home).unwrap().unwrap();
        assert_ne!(number, yes.install);
        assert_eq!(
            load(&home),
            Choice {
                install: number,
                ..yes
            }
        );
    }

    #[test]
    fn one_report_is_claimed_a_day_however_often_and_by_however_many() {
        let home = scratch("claim");
        let start = at("2026-12-20T23:30:00Z");
        assert!(claim(&home, start).is_some(), "looking uses nothing up");
        let mut first = claim(&home, start).unwrap();
        first.begin(start).unwrap();
        assert!(claim(&home, start).is_none(), "it is held");
        assert!(
            claim(&home, start + 2 * 24 * HOUR).is_none(),
            "and still held"
        );
        first.arrived("2026-12-19");
        let begins = |hour: &u64| {
            let now = start + hour * HOUR;
            claim(&home, now).is_some_and(|mut c| c.begin(now).is_ok())
        };
        let claimed: Vec<u64> = (1..=72).filter(begins).collect();
        assert_eq!(claimed, [24, 48, 72], "midnight is not a new day by itself");
        assert_eq!(sent(&home, start).through, "2026-12-19");
    }

    #[test]
    fn a_process_that_dies_while_it_sends_does_not_send_again() {
        let home = scratch("dies");
        let now = at("2026-12-20T10:00:00Z");
        claim(&home, now).unwrap().begin(now).unwrap();
        assert!(claim(&home, now + HOUR).is_none());
    }

    #[test]
    fn what_was_sent_cannot_be_read_so_a_day_goes_by_first() {
        let home = scratch("unreadable");
        let now = at("2026-12-20T10:00:00Z");
        say_yes(&home, "x", ANONYMOUS, "2026-12-20", now).unwrap();
        assert!(claim(&home, now).is_some(), "nothing was sent yet");
        for text in [
            "last_try = [",
            "",
            "last_try = \"2093-01-01T00:00:00Z\"\n",
            "no file",
        ] {
            match text {
                "no file" => std::fs::remove_file(sent_file(&home)).unwrap(),
                text => std::fs::write(sent_file(&home), text).unwrap(),
            }
            assert!(claim(&home, now).is_none(), "{text}");
            assert!(claim(&home, now + 23 * HOUR).is_none(), "{text}");
            assert!(claim(&home, now + 24 * HOUR).is_some(), "{text}");
        }
    }

    #[test]
    fn deleting_the_copies_of_the_reports_allows_no_second_one_that_day() {
        let home = scratch("copies");
        let now = at("2026-12-20T10:00:00Z");
        say_yes(&home, "x", ANONYMOUS, "2026-12-19", now).unwrap();
        claim(&home, now).unwrap().begin(now).unwrap();
        std::fs::remove_dir_all(folder(&home)).unwrap();
        assert!(claim(&home, now + HOUR).is_none());
        assert!(claim(&home, now + 24 * HOUR).is_some());
    }

    #[test]
    fn a_no_that_is_given_while_another_command_runs_stays_a_no() {
        let home = scratch("at-once");
        type Command = fn(&Path);
        let others: [Command; 3] = [
            |home| drop(renumber(home).unwrap()),
            |home| leave_open(home, ANONYMOUS).unwrap(),
            |home| settle(home, false, 0).unwrap(),
        ];
        for round in 0..150 {
            say_yes(&home, "x", ANONYMOUS, "2026-12-20", 0).unwrap();
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                s.spawn(|| {
                    start.wait();
                    say_no(&home, "x", 0).unwrap();
                });
                s.spawn(|| {
                    start.wait();
                    others[round % 3](&home);
                });
            });
            assert_eq!(load(&home).answer, Some(Answer::No), "round {round}");
        }
    }

    #[test]
    fn a_report_that_cannot_be_written_down_does_not_go() {
        let home = scratch("nowhere");
        let now = at("2026-12-20T10:00:00Z");
        std::fs::write(folder(&home), "a file where the folder would be").unwrap();
        assert!(claim(&home, now).is_none());
        std::fs::remove_file(folder(&home)).unwrap();
        let mut claimed = claim(&home, now).unwrap();
        std::fs::create_dir(sent_file(&home)).unwrap();
        assert!(claimed.begin(now).is_err());
    }

    #[test]
    fn days_go_newest_first_and_never_from_before_the_yes() {
        let now = at("2026-12-20T10:00:00Z");
        let sent = Sent::default();
        let all = sent.days_left("2026-11-01", now);
        assert_eq!(all.len(), 7);
        assert_eq!([&all[0], &all[6]], ["2026-12-19", "2026-12-13"]);
        assert_eq!(
            sent.days_left("2026-12-18", now),
            ["2026-12-19", "2026-12-18"]
        );
        assert!(
            sent.days_left("2026-12-20", now).is_empty(),
            "today is not over"
        );
        let sent = Sent {
            through: "2026-12-18".into(),
            ..sent
        };
        assert_eq!(sent.days_left("2026-11-01", now), ["2026-12-19"]);
        assert_eq!(end_of("2026-12-20"), at("2026-12-21T00:00:00Z"));
        assert_eq!(next_day(now), "2026-12-21");
        assert_eq!(end_of("soon"), u64::MAX);
    }
}
