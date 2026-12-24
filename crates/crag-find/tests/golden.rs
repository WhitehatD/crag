//! The same bytes on every processor. `golden.txt` was written on one; this
//! compares every other with it: what each text becomes, encoder included, the
//! lists of all of them together, and the bits of every score.
//!
//! After a change that is meant to change them (a new encoder, another
//! weight), write it again:
//!
//! ```text
//! cargo test -p crag-find --test golden -- --ignored
//! ```

use crag_find::lists::part;
use crag_find::{rank, unasked, Ask, Doc, Encoder, Index, Note, Ranked};
use std::fmt::Write;

/// Public domain texts and invented ones, a paragraph each: a headline, then
/// what it says.
const TEXTS: &str = include_str!("texts.txt");
const GOLDEN: &str = include_str!("golden.txt");

const ASKED: [&str; 8] = [
    "what does the white rabbit take out of its pocket?",
    "who may make laws in the United States",
    "which port is the kettle database on now?",
    "where does the detective live and who is his friend",
    "Welche Rechte haben alle Menschen?",
    "why did the build fail on ARM",
    "how is the sum of a list written in rust",
    "the of and",
];

/// FNV-1a of 64 bits: short enough to read, long enough to tell.
fn sum(bytes: &[u8]) -> u64 {
    let step = |h: u64, b: &u8| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, step)
}

fn said(encoder: &Encoder) -> String {
    let mut out = String::new();
    let docs: Vec<Doc> = TEXTS
        .split("\n\n")
        .zip(1..)
        .map(|(t, i)| {
            let (headline, body) = t.trim().split_once('\n').unwrap();
            let note = Note {
                number: i,
                saved_at: 1_790_000_000 + i * 86_400,
                project: (i % 4) as u16,
                subject: "golden.text",
                headline,
                tags: "",
                body: &body.replace('\n', " "),
            };
            let d = Doc::of(&note, Some(encoder));
            let (n, h) = (d.terms.len(), sum(&d.to_bytes()));
            writeln!(out, "note {i}: {n} terms, {h:016x}").unwrap();
            d
        })
        .collect();
    let p = part(&docs);
    let mut lists = Vec::new();
    for (term, list) in &p.lists {
        lists.extend_from_slice(&term.to_le_bytes());
        lists.extend_from_slice(list);
    }
    let (n, f, l) = (p.lists.len(), sum(&p.facts), sum(&lists));
    writeln!(out, "part: {n} lists, facts {f:016x}, lists {l:016x}").unwrap();
    for (i, prompt) in ASKED.iter().enumerate() {
        let before = format!("{prompt}\n{}", ASKED[(i + 1) % ASKED.len()]);
        let ask = Ask {
            prompt,
            with_reply: (i % 2 == 1).then_some(&before),
            record: (i % 3 == 1).then_some("src kettle.rs port"),
            here: &[1, 3],
            nowhere: &[],
            now: 1_795_000_000,
            during: &[],
        };
        let index = Index {
            parts: &[&p.facts],
            new: &[],
        };
        let lists = |_: usize, term: u32, read: &mut dyn FnMut(&[u8])| {
            if let Ok(at) = p.lists.binary_search_by_key(&term, |l| l.0) {
                read(&p.lists[at].1);
            }
            Ok::<_, ()>(())
        };
        let mut say = |how: &str, found: Ranked| {
            let found: Vec<(u32, f32)> = found.collect();
            write!(out, "{how} {i}: {} found:", found.len()).unwrap();
            for (n, s) in found.iter().take(5) {
                write!(out, " {n} {:08x}", s.to_bits()).unwrap();
            }
            let bits: Vec<u8> = found.iter().flat_map(|x| x.1.to_le_bytes()).collect();
            writeln!(out, " all {:016x}", sum(&bits)).unwrap();
        };
        say("asked", rank(&ask, &index, lists).unwrap());
        // How near a note is, is the caller's to say; of every seventh it is not known.
        let near =
            |n: u32| (!n.is_multiple_of(7)).then_some([n as f32 / 60.0, 0.5 + n as f32 / 90.0]);
        let likely = unasked::likely(&ask, &index, lists, near);
        say("unasked", likely.unwrap());
    }
    out
}

#[test]
fn every_processor_gives_the_same_bytes() {
    // By line, so that a difference says where it is.
    let same = |got: &str| {
        for (got, want) in got.lines().zip(GOLDEN.lines()) {
            assert_eq!(got, want);
        }
        assert_eq!(got.lines().count(), GOLDEN.lines().count());
    };
    same(&said(&Encoder::open()));
    same(&said(&Encoder::open().without_avx2()));
}

#[test]
#[ignore = "writes golden.txt"]
#[allow(clippy::disallowed_methods)]
fn write_it_again() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt");
    std::fs::write(path, said(&Encoder::open())).unwrap();
}
