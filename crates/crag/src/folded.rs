//! When the context of a session was last folded: replaced by a summary, because it was
//! full or somebody asked for that. What crag had put in front of the agent before is then not in front
//! of it any more, and may be said again.
//!
//! No hook is told of it. An agent that writes its sessions down writes that down too
//! ([`crag_core::observe::author::Record::folded_by`]), so what was added to that file since the last look is
//! looked through for the mark.

use crag_core::store::stamp;
use memchr::memmem;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// What stands before the time of a line.
const WHEN: &[u8] = b"\"timestamp\":\"";

/// What one look found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Look {
    /// When the context was last folded, in microseconds since 1970; 0 when it was not in
    /// what was looked at.
    pub(crate) folded: u64,
    /// How far the file has been looked through without a gap.
    pub(crate) looked: u64,
}

/// Looks through the transcript at `path` from `from` on, at most the last `most` bytes of
/// it, for a line with one of `marks`. None where it cannot be read or nothing was added.
///
/// The marks are whole keys with their values as JSON has them. What an agent or a person
/// says of them stands in a string there, with a backslash before each quote, and is not
/// taken for one.
pub(crate) fn look(path: &Path, marks: &[&str], from: u64, most: u64) -> Option<Look> {
    if marks.is_empty() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let end = file.metadata().ok()?.len();
    // One that is shorter than it was is another file.
    let from = if from > end { 0 } else { from };
    let begins = from.max(end.saturating_sub(most));
    if begins == end {
        return None;
    }
    file.seek(SeekFrom::Start(begins)).ok()?;
    let mut read = Vec::with_capacity((end - begins) as usize);
    file.take(end - begins).read_to_end(&mut read).ok()?;
    // A line that is being written is looked at another time.
    let whole = memchr::memrchr(b'\n', &read).map_or(0, |at| at + 1);
    let read = &read[..whole];
    let last = marks
        .iter()
        .filter_map(|m| memmem::rfind(read, m.as_bytes()));
    let folded = last.max().and_then(|at| time_of(read, at));
    Some(Look {
        folded: folded.unwrap_or(0),
        looked: if begins > from {
            from
        } else {
            begins + whole as u64
        },
    })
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
        let look = |from, most| look(&path, marks, from, most);
        assert_eq!(look(0, 1 << 20), None, "there is no such file");
        add(&path, &line(1));
        let first = look(0, 1 << 20).unwrap();
        assert_eq!((first.folded, first.looked), (0, line(1).len() as u64));
        assert_eq!(look(first.looked, 1 << 20), None, "nothing was added");
        // What somebody says of it is no fold.
        let said = serde_json::json!({ "type": "user", "content": FOLDED }).to_string();
        add(&path, &format!("{said}\n"));
        let second = look(first.looked, 1 << 20).unwrap();
        assert_eq!(second.folded, 0);
        // A line is looked at once all of it is there.
        add(&path, FOLDED);
        let half = look(second.looked, 1 << 20).unwrap();
        assert_eq!(
            half,
            Look {
                folded: 0,
                looked: second.looked
            }
        );
        add(&path, &format!("\n{}", line(2)));
        let third = look(second.looked, 1 << 20).unwrap();
        let when = stamp::parse_iso_micros("2026-12-02T10:00:00.250Z").unwrap();
        assert_eq!(third.folded, when);
        assert_eq!(look(third.looked, 1 << 20), None);
        // Another file under the same name.
        std::fs::write(&path, line(3)).unwrap();
        assert_eq!(look(third.looked, 1 << 20).unwrap().folded, 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn what_was_too_much_for_a_short_look_is_left_to_a_longer_one() {
        let path = file("long");
        let codex = r#"{"timestamp":"2026-12-02T10:00:00Z","type":"compacted","payload":{}}"#;
        let many: String = (0..100).map(line).collect();
        add(&path, &format!("{codex}\n{many}"));
        let look = |most| look(&path, CODEX_RECORD.folded_by, 0, most).unwrap();
        assert_eq!(
            look(1_000),
            Look {
                folded: 0,
                looked: 0
            }
        );
        let whole = look(1 << 20);
        assert!(whole.folded > 0 && whole.looked > 1_000);
        assert_eq!(super::look(&path, &[], 0, 1 << 20), None);
        let _ = std::fs::remove_file(path);
    }
}
