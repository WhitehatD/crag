//! What things are found by, kept in the ledger beside them: the lists
//! `crag_find` ranks, and what waits to join them.
//!
//! All of it is worked out from the notes and can be made from them again,
//! byte for byte. Whoever writes a note need not know of it. Triggers on
//! `insights` mark each note that was added, changed or deleted; [`settle`]
//! indexes what is marked; and a question asked before that reads the marked
//! notes as they are, so an answer never waits for a write.

pub mod notes;
pub mod seen;

pub(crate) use crate::store::together;
use anyhow::Result;
use rusqlite::Connection;

/// The encoder this program has inside. Two megabytes, so whoever opened it lets
/// go of it: ten agents that save at once may have 64 to share.
pub fn encoder() -> notes::Encoder {
    #[cfg(windows)]
    return unpacked();
    #[cfg(not(windows))]
    notes::Encoder::open()
}

/// How many threads the encoder reads on: half the processors, four at most.
pub fn hands() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2).min(4))
}

/// What reads the pages of projects: the encoder of notes, and the network that also
/// reads a prompt.
pub fn page_reader() -> crag_find::pages::Reader {
    crag_find::pages::Reader::new(encoder())
}

/// The same out of a packed model: the program for Windows is the one with no room
/// for it as it is. Unpacked it is memory of this process alone, where otherwise
/// it is a part of a file that all of them share.
#[cfg(any(windows, test))]
fn unpacked() -> notes::Encoder {
    static MODEL: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let packed = include_bytes!(concat!(env!("OUT_DIR"), "/encoder.zst"));
    let unpack = || crate::store::pack::unpack(packed).expect("as the build packed it");
    notes::Encoder::of(MODEL.get_or_init(unpack))
}

/// Index what changed since this was last called, in the transaction the
/// caller has open or in one of its own. A note that is gone leaves every list
/// in that same transaction. Returns how many notes had changed.
pub fn settle(conn: &Connection) -> Result<usize> {
    together(conn, notes::settle)
}

/// Read with `f` from one state of the ledger, whatever is written meanwhile.
fn at_one_moment<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let tx = conn.unchecked_transaction()?;
    f(&tx)
}

/// What `question` is looked up by when it asks for a time ([`crag_find::when`]):
/// itself, without the words that only count back to it.
fn asked_for<'a>(question: &'a str, during: &[(u32, u32)]) -> std::borrow::Cow<'a, str> {
    match during.is_empty() {
        true => question.into(),
        false => crag_find::when::without(question).into(),
    }
}

/// One bounded piece of what the notes wait for: index what is marked, have the
/// encoder read at most `most` notes it has not read, newest first, on `hands`
/// threads, and fold those it has read once there are enough. Returns how many
/// it read; 0 when none is left. The writer's place is taken only to put down
/// what is ready.
pub fn read_some(
    conn: &Connection,
    encoder: &notes::Encoder,
    most: usize,
    hands: usize,
) -> Result<usize> {
    if notes::waits(conn)? {
        settle(conn)?;
    }
    let mut unread = notes::unread(conn, most)?;
    let count = unread.len();
    let each = count.div_ceil(hands.max(1)).max(1);
    let read = std::thread::scope(|s| {
        let mut work = Vec::new();
        while !unread.is_empty() {
            let mine = unread.split_off(unread.len().saturating_sub(each));
            work.push(s.spawn(move || -> Vec<notes::Read> {
                mine.into_iter().map(|n| n.read(encoder)).collect()
            }));
        }
        let read = work.into_iter().map(|w| w.join().expect("a reader ran"));
        read.flatten().collect()
    });
    notes::keep(conn, read)?;
    if let Some(fold) = notes::fold(conn, notes::WAITING)? {
        fold.put(conn)?;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_packed_encoder_is_the_one_in_the_repository() {
        let text = "The kettle in the lab listens on port 5433, not 5432.";
        let ours = super::unpacked().pieces(text, 64);
        assert_eq!(ours, super::encoder().pieces(text, 64));
        assert!(!ours.is_empty());
    }
}
