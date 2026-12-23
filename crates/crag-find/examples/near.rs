//! The vectors `crag_find::vectors` gives notes and questions, for a ranking
//! tried outside the program.
//!
//! ```text
//! near notes <notes.jsonl> <out> <threads>
//! near texts <texts.jsonl> <out> <threads>
//! ```
//!
//! A note is as `judge` takes it. For each vector there are 5 + 384 bytes: the
//! note's number, 0 for the whole note, 1 for a passage of it or 2 for a few of
//! its sentences, and the vector. A text is `{text, most}`, and its number is its line.

// A program around the crate, not a part of it: it has files, threads and a clock.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use crag_find::sentences::split;
use crag_find::vectors::{sentences, Vectors, NOTE};
use crag_find::Note;
use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes of a note's text in one passage.
const LONG: usize = 700;

/// The text of a note, on one line, in passages of whole sentences.
fn passages(headline: &str, body: &str) -> Vec<String> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (a, b) in split(body) {
        match spans.last_mut() {
            Some(last) if b - last.0 <= LONG => last.1 = b,
            _ => spans.push((a, b)),
        }
    }
    let of = |(a, b): (usize, usize)| format!("{headline}\n{}", &body[a..b]);
    spans.into_iter().map(of).collect()
}

/// Which texts a line is read as, each with its kind and how much is read.
fn texts(line: &Value, notes: bool) -> Vec<(u8, String, usize)> {
    let of = |k: &str| line[k].as_str().unwrap_or("");
    if !notes {
        let most = line["most"].as_u64().unwrap() as usize;
        return vec![(0, of("text").to_string(), most)];
    }
    let (headline, body) = (of("headline"), of("body"));
    let note = Note {
        subject: of("subject"),
        headline,
        tags: of("tags"),
        body,
        ..Default::default()
    };
    let mut out = vec![(0, note.whole(), NOTE)];
    out.extend(passages(headline, body).into_iter().map(|t| (1, t, NOTE)));
    let few = sentences(headline, body).into_iter();
    out.extend(few.map(|p| (2, p.text, NOTE)));
    out
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let text = std::fs::read_to_string(&argv[1]).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let notes = argv[0] == "notes";
    let (start, next) = (std::time::Instant::now(), AtomicUsize::new(0));
    let hand = || {
        let net = Vectors::open();
        let one = |i: usize| {
            let line = lines.get(i)?;
            let number = line["id"].as_u64().unwrap_or(i as u64) as u32;
            let mut out = Vec::new();
            for (kind, text, most) in texts(line, notes) {
                out.extend_from_slice(&number.to_le_bytes());
                out.push(kind);
                out.extend(net.of(&text, most).map(|x| x as u8));
            }
            Some((i, out))
        };
        std::iter::from_fn(|| one(next.fetch_add(1, Ordering::Relaxed))).collect::<Vec<_>>()
    };
    let threads: usize = argv[3].parse().unwrap();
    let mut all: Vec<(usize, Vec<u8>)> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..threads).map(|_| s.spawn(hand)).collect();
        hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    all.sort_unstable_by_key(|x| x.0);
    let bytes: Vec<u8> = all.into_iter().flat_map(|x| x.1).collect();
    let ms = start.elapsed().as_secs_f64() * 1000.0 * threads as f64;
    eprintln!(
        "{} lines, {} vectors, {:.1} ms of a thread each line",
        lines.len(),
        bytes.len() / 389,
        ms / lines.len().max(1) as f64
    );
    std::fs::write(&argv[2], bytes).unwrap();
}
