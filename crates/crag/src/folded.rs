//! When the context of a session was last folded: replaced by a summary, because it was
//! full or somebody asked for that. What crag had put in front of the agent before is then not in front
//! of it any more, and may be said again.
//!
//! No hook is told of it. An agent that writes its sessions down writes that down too
//! ([`crag_core::observe::author::Record::folded_by`]), so what was added to that file since the last look is
//! looked through for the mark.

use crag_core::session::Folds;
use crag_core::store::stamp;
use memchr::memmem;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What stands before the time of a line.
const WHEN: &[u8] = b"\"timestamp\":\"";

/// Looks through what was added to the transcript at `path` since the last look, at most the
/// last `most` bytes of it, for a line with one of `marks`. What that passes over is left to
/// looks that also go back (`and_back`), as much of it each time, the last of it first. None
/// where nothing is known now that `was` does not say.
///
/// The marks are whole keys with their values as JSON has them. What an agent or a person
/// says of them stands in a string there, with a backslash before each quote, and is not
/// taken for one.
pub(crate) fn look(
    path: &Path,
    marks: &[&str],
    was: Folds,
    most: u64,
    and_back: bool,
) -> Option<Folds> {
    if marks.is_empty() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    let mut now = was;
    if end < was.looked {
        // One that is shorter than it was is another file.
        (now.looked, now.passed) = (0, (0, 0));
    }
    let begins = now.looked.max(end.saturating_sub(most));
    if begins < end {
        let part = Part::read(&mut file, marks, begins, end)?;
        if begins > now.looked {
            let is_passed = now.passed.0 < now.passed.1;
            let from = if is_passed { now.passed.0 } else { now.looked };
            now.passed = (from, part.first_line);
        }
        now.looked = part.last_line;
        now.found(part.fold);
    }
    let (from, to) = now.passed;
    if and_back && from < to {
        let begins = from.max(to.saturating_sub(most));
        let part = Part::read(&mut file, marks, begins, to)?;
        // The line it begins in is looked at with what is before it, unless that one line is
        // all there is in this part.
        let is_one_line = part.first_line == to;
        let next = if is_one_line { begins } else { part.first_line };
        now.passed = if begins == from { (0, 0) } else { (from, next) };
        now.found(part.fold);
    }
    (now != was).then_some(now)
}

/// A part of a transcript that was looked through.
struct Part {
    /// When the last fold in it was.
    fold: Option<u64>,
    /// Where the first line that begins in it does, and where its last whole one ends: what
    /// is after that is being written, and is looked at another time.
    first_line: u64,
    last_line: u64,
}

impl Part {
    fn read(file: &mut std::fs::File, marks: &[&str], from: u64, to: u64) -> Option<Part> {
        file.seek(SeekFrom::Start(from)).ok()?;
        let mut read = Vec::with_capacity((to - from) as usize);
        file.take(to - from).read_to_end(&mut read).ok()?;
        let after = |at: Option<usize>| from + at.map_or(0, |at| at as u64 + 1);
        let (first_line, last_line) = (
            after(memchr::memchr(b'\n', &read)),
            after(memchr::memrchr(b'\n', &read)),
        );
        let read = &read[..(last_line - from) as usize];
        let last = marks
            .iter()
            .filter_map(|m| memmem::rfind(read, m.as_bytes()));
        Some(Part {
            fold: last.max().and_then(|at| time_of(read, at)),
            first_line,
            last_line,
        })
    }
}

/// When the line around `at` was written.
fn time_of(text: &[u8], at: usize) -> Option<u64> {
    let begins = memchr::memrchr(b'\n', &text[..at]).map_or(0, |n| n + 1);
    let ends = memchr::memchr(b'\n', &text[at..]).map_or(text.len(), |n| at + n);
    let line = &text[begins..ends];
    let when = &line[memmem::find(line, WHEN)? + WHEN.len()..];
    let when = &when[..memchr::memchr(b'"', when)?];
    stamp::parse_iso_micros(std::str::from_utf8(when).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::observe::records::{CLAUDE_CODE_RECORD, CODEX_RECORD};
    use std::io::Write;

    const FOLDED: &str = r#"{"type":"system","subtype":"compact_boundary","content":"Conversation compacted","timestamp":"2026-12-02T10:00:00.250Z"}"#;

    fn file(tag: &str) -> std::path::PathBuf {
        let name = format!("crag-folded-{tag}-{}.jsonl", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    fn add(path: &Path, text: &str) {
        let mut options = std::fs::File::options();
        let mut file = options.create(true).append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn line(n: usize) -> String {
        format!("{{\"type\":\"user\",\"timestamp\":\"2026-12-01T10:00:00Z\",\"n\":{n}}}\n")
    }

    #[test]
    fn a_fold_is_found_once_with_the_time_it_was_written_down() {
        let path = file("once");
        let marks = CLAUDE_CODE_RECORD.folded_by;
        let look = |was: Folds| look(&path, marks, was, 1 << 20, false);
        let nothing = Folds::default();
        assert_eq!(look(nothing), None, "there is no such file");
        add(&path, &line(1));
        let first = look(nothing).unwrap();
        assert_eq!((first.last, first.looked), (0, line(1).len() as u64));
        assert_eq!(look(first), None, "nothing was added");
        // What somebody says of it is no fold.
        let said = serde_json::json!({ "type": "user", "content": FOLDED }).to_string();
        add(&path, &format!("{said}\n"));
        let second = look(first).unwrap();
        assert_eq!(second.last, 0);
        // A line is looked at once all of it is there.
        add(&path, FOLDED);
        assert_eq!(look(second), None);
        add(&path, &format!("\n{}", line(2)));
        let third = look(second).unwrap();
        let when = stamp::parse_iso_micros("2026-12-02T10:00:00.250Z").unwrap();
        assert_eq!(third.last, when);
        assert_eq!(look(third), None);
        // Another file under the same name.
        std::fs::write(&path, line(3)).unwrap();
        let other = look(third).unwrap();
        let long = line(3).len() as u64;
        assert_eq!((other.last, other.looked), (when, long));
        let _ = std::fs::remove_file(path);
    }

    /// `many` lines, a fold, and `more` lines after it.
    fn long(tag: &str, many: usize, more: usize) -> std::path::PathBuf {
        let path = file(tag);
        let codex = r#"{"timestamp":"2026-12-02T10:00:00Z","type":"compacted","payload":{}}"#;
        let lines = |n: usize| (0..n).map(line).collect::<String>();
        add(&path, &format!("{}{codex}\n{}", lines(many), lines(more)));
        path
    }

    #[test]
    fn what_was_too_much_for_one_look_is_looked_at_by_the_next_ones_and_once() {
        let path = long("passed", 100, 400);
        let end = std::fs::metadata(&path).unwrap().len();
        let look = |was, and_back| look(&path, CODEX_RECORD.folded_by, was, 5_000, and_back);
        let short = look(Folds::default(), false).unwrap();
        assert_eq!((short.last, short.looked), (0, end));
        assert!(short.passed.0 == 0 && short.passed.1 >= end - 5_000);
        assert_eq!(look(short, false), None, "a prompt does not go back");
        let (mut now, mut looks) = (short, 0);
        while let Some(next) = look(now, true) {
            assert!(next.last > 0 || next.passed.1 < now.passed.1, "{next:?}");
            (now, looks) = (next, looks + 1);
        }
        assert!(now.last > 0, "the fold is found behind it all");
        assert_eq!((now.looked, now.passed), (end, (0, 0)));
        // 400 lines of about 60 bytes, 5,000 at a time, and nothing before the fold.
        assert!((4..=6).contains(&looks), "{looks}");
        assert_eq!(super::look(&path, &[], Folds::default(), 5_000, true), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_line_on_the_border_of_two_looks_is_read_whole_and_one_longer_than_a_look_ends() {
        // Wherever the border is.
        for most in 200..400 {
            let path = long("border", 3, 6);
            let mut now = Folds::default();
            while let Some(next) = look(&path, CODEX_RECORD.folded_by, now, most, true) {
                now = next;
            }
            assert!(now.last > 0 && now.passed == (0, 0), "{most}: {now:?}");
            let _ = std::fs::remove_file(path);
        }
        let path = file("one-line");
        let codex = r#"{"timestamp":"2026-12-02T10:00:00Z","type":"compacted"}"#;
        let long = "x".repeat(5_000);
        add(&path, &format!("{codex}\n{long}\n{}", line(1)));
        let (mut now, mut looks) = (Folds::default(), 0);
        while let Some(next) = look(&path, CODEX_RECORD.folded_by, now, 400, true) {
            (now, looks) = (next, looks + 1);
            assert!(looks < 50, "{now:?}");
        }
        assert!(now.last > 0 && now.passed == (0, 0), "{now:?}");
        let _ = std::fs::remove_file(path);
    }
}
