//! Many questions asked of many notes in one process, to judge an encoder or
//! a ranking (`tools/encoder/judge.py`, `fit.py`) without a ledger a question.
//!
//! ```text
//! judge <notes.jsonl> <docs> <threads> [--near <vectors> together|ahead|unasked] [--signs] < questions.jsonl
//! ```
//!
//! A note is `{id, at, project, subject, headline, tags, body}`. The notes as
//! the encoder reads them are kept in the file `docs`, and used again when it
//! is there. A question is `{q, prompt, with_reply, record, here, now, most}`,
//! with `before`, to ask only the notes saved by then, `gone`, the numbers of
//! notes that no longer stood, `later`, pairs of an older note and the newest
//! on its subject, `gold`, the right ones, and `also`, others to be told of.
//! Out comes a line for each: the `most` best notes, or with `--signs` what each
//! sign says of the `most` that rank first, older ones among them, of those
//! that lead to a right one, and of those in `also`, found or not.
//!
//! With `--near` the notes are ranked by what they mean as well (`rank_near`), in
//! one of the two ways there are: `together`, with the reply under the prompt, or
//! `ahead`, with the reply alone, which is what `with_reply` has below the prompt.
//! Their vectors are kept in the file `vectors` like the notes in `docs`. With
//! `--signs` a third number of each row is then how near the note is.
//!
//! `unasked` gives what a prompt is given though it asks for no note
//! (`crag_find::unasked`), read as with `ahead`: at most five notes over the floor, three of them of a
//! project not in `here`. The questions of one `session` come in their order, and none
//! is given a note that is in `held` or that an earlier one was given, unless `folded`
//! says that the session has lost those since.

// A program around the crate, not a part of it: it has files, threads and a clock.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use crag_find::lists::{part, Part, MOST};
use crag_find::vectors::{Question, Vector, Vectors, NOTE, SIZE};
use crag_find::{
    best, rank, rank_near, signs, unasked, Ask, Doc, Encoder, Index, Note, Shown, AHEAD, SIGNS,
    TOGETHER,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let text = std::fs::read_to_string(&argv[0]).unwrap();
    let notes: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let mut projects: HashMap<&str, u16> = HashMap::from([("", 0)]);
    for n in &notes {
        let next = projects.len() as u16;
        projects
            .entry(n["project"].as_str().unwrap())
            .or_insert(next);
    }
    let docs = match std::fs::read(&argv[1]) {
        Ok(b) => unpack(&b),
        Err(_) => {
            let docs = read(&notes, &projects, argv[2].parse().unwrap());
            std::fs::write(&argv[1], pack(&docs)).unwrap();
            docs
        }
    };
    let with_signs = argv.iter().any(|a| a == "--signs");
    let near = argv.iter().position(|a| a == "--near").map(|i| {
        let how = match argv[i + 2].as_str() {
            "ahead" => How::Ahead,
            "together" => How::Together,
            "unasked" => How::Unasked,
            other => panic!("{other}: together, ahead or unasked"),
        };
        let threads = argv[2].parse().unwrap();
        (Vectors::open(), meant(&notes, &argv[i + 1], threads), how)
    });
    let of = |n: &Value| (n["id"].as_u64().unwrap() as u32, n["project"].clone());
    let project_of: HashMap<u32, Value> = notes.iter().map(of).collect();
    let mut given: HashMap<String, HashSet<u32>> = HashMap::new();
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut last: Option<(u64, Vec<Part>)> = None;
    for line in std::io::stdin().lock().lines() {
        let q: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let numbers = |k: &str| -> Vec<u32> {
            let all = q[k].as_array().into_iter().flatten();
            all.map(|x| x.as_u64().unwrap() as u32).collect()
        };
        let before = q["before"].as_u64().unwrap_or(u64::MAX);
        if last.as_ref().is_none_or(|l| l.0 != before) {
            let then: Vec<Doc> = docs
                .iter()
                .filter(|d| u64::from(d.saved_at) < before)
                .cloned()
                .collect();
            last = Some((before, then.chunks(MOST).map(part).collect()));
        }
        let parts = &last.as_ref().unwrap().1;
        let facts: Vec<&[u8]> = parts.iter().map(|p| p.facts.as_slice()).collect();
        let index = Index {
            parts: &facts,
            new: &[],
        };
        let lists = |i: usize, term: u32, read: &mut dyn FnMut(&[u8])| {
            if let Ok(at) = parts[i].lists.binary_search_by_key(&term, |l| l.0) {
                read(&parts[i].lists[at].1);
            }
            Ok::<_, Infallible>(())
        };
        let here: Vec<u16> = q["here"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| projects.get(p.as_str()?).copied())
            .collect();
        let ask = Ask {
            prompt: q["prompt"].as_str().unwrap(),
            with_reply: q["with_reply"].as_str(),
            record: q["record"].as_str().filter(|r| !r.trim().is_empty()),
            here: &here,
            nowhere: &[],
            now: q["now"].as_u64().unwrap() as u32,
            during: &[],
        };
        let gone: HashSet<u32> = numbers("gone").into_iter().collect();
        let later: HashMap<u32, u32> = q["later"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| {
                let [old, new] = [&x[0], &x[1]].map(|n| n.as_u64().unwrap() as u32);
                (old, new)
            })
            .collect();
        let newest = |n: u32| later.get(&n).copied().unwrap_or(n);
        let how_near = near.as_ref().map(|(net, meant, how)| {
            let asked = if *how != How::Together {
                let below = |t: &'_ str| Some(t.strip_prefix(ask.prompt)?.trim().to_string());
                let reply = ask.with_reply.and_then(below).filter(|r| !r.is_empty());
                Question::ahead(net, ask.prompt, reply.as_deref())
            } else {
                Question::together(net, ask.prompt, ask.with_reply)
            };
            move |n: u32| meant.get(&n).map(|v| asked.near(v))
        });
        let ranked = match (&how_near, &near) {
            (Some(how_near), Some((_, _, How::Unasked))) => {
                let had = given.entry(q["session"].to_string()).or_default();
                if q["folded"] == true {
                    had.clear();
                }
                // What it holds is said with each question: it can lose that.
                let held = numbers("held");
                let likely = unasked::likely(&ask, &index, lists, how_near).unwrap();
                let likely = likely.take_while(|n| n.1 >= 0.0);
                let likely = likely.filter(|n| !gone.contains(&n.0));
                let stands = |n| Ok::<_, Infallible>(Some(newest(n)));
                let found = unasked::best(likely, usize::MAX, stands).unwrap();
                let look = |n: Shown| {
                    let project = &project_of[&n.number];
                    let is_here = project == "" || q["here"].as_array().unwrap().contains(project);
                    let has = held.contains(&n.number) || had.contains(&n.number);
                    let is_new = n.score >= 0.0 && !has;
                    Ok::<_, Infallible>(is_new.then_some((n.number, !is_here)))
                };
                let said = unasked::choose(found, 5, 3, look).unwrap();
                had.extend(&said);
                writeln!(out, "{}", json!({"q": q["q"], "ids": said})).unwrap();
                continue;
            }
            (Some(how_near), Some((_, _, how))) => {
                let weights = if *how == How::Ahead {
                    &AHEAD
                } else {
                    &TOGETHER
                };
                rank_near(&ask, &index, lists, how_near, weights).unwrap()
            }
            _ => rank(&ask, &index, lists).unwrap(),
        };
        let ranked = ranked.filter(|x| !gone.contains(&x.0));
        let most = q["most"].as_u64().unwrap() as usize;
        let mut line = json!({"q": q["q"]});
        if with_signs {
            let gold = numbers("gold");
            let mut kept: Vec<u32> = ranked
                .enumerate()
                .filter(|(i, x)| *i < most || gold.contains(&newest(x.0)))
                .map(|x| x.1 .0)
                .collect();
            kept.extend(numbers("also"));
            let found = signs(&ask, &index, lists).unwrap();
            let rows = found
                .numbers
                .iter()
                .zip(&found.signs)
                .filter(|(n, _)| kept.contains(n));
            let row = |(n, s): (&u32, &[f32; SIGNS])| match &how_near {
                Some(near) => json!([n, s, near(*n)]),
                None => json!([n, s]),
            };
            line["rows"] = rows.map(row).collect();
        } else {
            let stands = |n| Ok::<_, Infallible>(Some(newest(n)));
            let shown = best(ranked, most, stands).unwrap();
            line["ids"] = shown.iter().map(|s| s.number).collect();
        }
        writeln!(out, "{line}").unwrap();
    }
}

/// The ways notes are ranked by what they mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Together,
    Ahead,
    Unasked,
}

fn note(n: &Value, project: u16) -> Note<'_> {
    let of = |k: &str| n[k].as_str().unwrap_or("");
    Note {
        number: n["id"].as_u64().unwrap() as u32,
        saved_at: n["at"].as_u64().unwrap() as u32,
        project,
        subject: of("subject"),
        headline: of("headline"),
        tags: of("tags"),
        body: of("body"),
    }
}

/// The vector of every note, out of the file `kept` or read on `threads` threads
/// and written there: 384 bytes each, in the order of `notes`.
fn meant(notes: &[Value], kept: &str, threads: usize) -> HashMap<u32, Vector> {
    let bytes = std::fs::read(kept).unwrap_or_else(|_| {
        let (net, share) = (Vectors::open(), notes.len().div_ceil(threads).max(1));
        let one = |n: &Value| net.of(&note(n, 0).whole(), NOTE).map(|x| x as u8);
        let hand = |some: &[Value]| some.iter().flat_map(one).collect::<Vec<u8>>();
        let all: Vec<u8> = std::thread::scope(|s| {
            let some = notes.chunks(share);
            let hands: Vec<_> = some.map(|some| s.spawn(move || hand(some))).collect();
            hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
        });
        std::fs::write(kept, &all).unwrap();
        all
    });
    let vectors = bytes.as_chunks::<SIZE>().0;
    assert_eq!(vectors.len(), notes.len(), "{kept} is of other notes");
    let with = notes.iter().zip(vectors);
    with.map(|(n, v)| (note(n, 0).number, v.map(|x| x as i8)))
        .collect()
}

/// Every note read by the encoder, on `threads` threads.
fn read(notes: &[Value], projects: &HashMap<&str, u16>, threads: usize) -> Vec<Doc> {
    let start = std::time::Instant::now();
    let (encoder, next) = (Encoder::open(), AtomicUsize::new(0));
    let one = |n: &Value| {
        let project = projects[n["project"].as_str().unwrap_or("")];
        Doc::of(&note(n, project), Some(&encoder))
    };
    let hand = || {
        let mine = std::iter::from_fn(|| notes.get(next.fetch_add(1, Ordering::Relaxed)));
        mine.map(one).collect::<Vec<Doc>>()
    };
    let mut docs: Vec<Doc> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..threads).map(|_| s.spawn(hand)).collect();
        hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    docs.sort_unstable_by_key(|d| d.number);
    let ms = start.elapsed().as_secs_f64() * 1000.0 * threads as f64 / docs.len().max(1) as f64;
    eprintln!("{} notes read, {ms:.1} ms of a thread each", docs.len());
    docs
}

fn pack(docs: &[Doc]) -> Vec<u8> {
    let mut out = Vec::new();
    for b in docs.iter().map(Doc::to_bytes) {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(&b);
    }
    out
}

fn unpack(mut b: &[u8]) -> Vec<Doc> {
    let mut out = Vec::new();
    while let Some((n, rest)) = b.split_first_chunk::<4>() {
        let (doc, rest) = rest.split_at(u32::from_le_bytes(*n) as usize);
        out.push(Doc::from_bytes(doc).unwrap());
        b = rest;
    }
    out
}
