//! The pages of a project handed over with each prompt, as an arm of
//! `bench/pages/run.py`: `pages [--addresses] [--signs] <home> <repository>`,
//! with `{"id", "prompt"}` a line on stdin.
//!
//! The pages are read and put on a shelf when it starts. `ms` is what a prompt
//! costs after that: the shelf read from a file and opened, the pages found, the
//! best one read and quoted. `--addresses` leaves out the quote and the sentence
//! above, and `--signs` gives every page's signs instead of a text, for `fit.py`.

// A program around the crate, not a part of it: it has files, threads and a clock.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use crag_find::pages::{shelf, Page, Reader, Shelf, Text};
use crag_find::passages::{hand_over, Handed};
use crag_find::Encoder;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, UNIX_EPOCH};

struct File {
    path: String,
    name: String,
    text: String,
    changed: u64,
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "md" || x == "mdc")
            && !p.ends_with("MEMORY.md")
        {
            out.push(p);
        }
    }
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let has = |w: &str| argv.iter().any(|a| a == w);
    let [home, repo] = argv.last_chunk::<2>().unwrap();
    let mut roots: Vec<PathBuf> = [".cursor/rules", ".kiro/steering", "docs"]
        .map(|d| Path::new(repo).join(d))
        .into();
    for e in std::fs::read_dir(Path::new(home).join(".claude/projects"))
        .into_iter()
        .flatten()
        .flatten()
    {
        roots.push(e.path().join("memory"));
    }
    let (mut pages, mut folder) = (Vec::new(), String::new());
    for root in &roots {
        let mut all = vec![];
        files(root, &mut all);
        all.sort();
        if !all.is_empty() {
            folder = slashes(root);
        }
        pages.extend(all.iter().map(|f| {
            let changed = std::fs::metadata(f).unwrap().modified().unwrap();
            File {
                path: slashes(f),
                name: slashes(f.strip_prefix(root).unwrap()),
                text: std::fs::read_to_string(f).unwrap(),
                changed: changed.duration_since(UNIX_EPOCH).unwrap().as_secs(),
            }
        }));
    }
    let texts: Vec<Text> = pages.iter().map(|p| Text::of(&p.text)).collect();
    let (start, next) = (Instant::now(), AtomicUsize::new(0));
    let hand = || {
        let reader = Reader::new(Encoder::open());
        let one = |i: usize| {
            let p = pages.get(i)?;
            let page = Page {
                number: i as u32 + 1,
                path: &p.name,
                text: &texts[i],
                changed: p.changed,
            };
            Some((i, reader.entry(&page)))
        };
        std::iter::from_fn(|| one(next.fetch_add(1, Ordering::Relaxed))).collect::<Vec<_>>()
    };
    let mut entries: Vec<(usize, Vec<u8>)> = std::thread::scope(|s| {
        let hands: Vec<_> = (0..4).map(|_| s.spawn(hand)).collect();
        hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    entries.sort_unstable_by_key(|x| x.0);
    let read = start.elapsed().as_secs_f64() * 4000.0;
    let start = Instant::now();
    let bytes = shelf(entries.iter().map(|x| x.1.as_slice()));
    let size: usize = entries.iter().map(|x| x.1.len()).sum();
    eprintln!(
        "{} pages, {:.0} ms of a processor each; entries {} KB, shelf {} KB in {:.1} ms",
        pages.len(),
        read / pages.len().max(1) as f64,
        size / 1024,
        bytes.len() / 1024,
        start.elapsed().as_secs_f64() * 1000.0
    );
    let kept = std::env::temp_dir().join(format!("shelf-{}", std::process::id()));
    std::fs::write(&kept, &bytes).unwrap();

    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let q: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let prompt = q["prompt"].as_str().unwrap();
        let start = Instant::now();
        let bytes = std::fs::read(&kept).unwrap();
        let shelf = Shelf::open(&bytes).unwrap();
        if has("--signs") {
            let row = |(i, (s, passage)): (usize, &([f32; 4], usize))| {
                json!([pages[i].path, s, pages[shelf.now(i)].path, passage])
            };
            let signs = shelf.signs(prompt);
            let all: Vec<Value> = signs.iter().enumerate().map(row).collect();
            writeln!(out, "{}", json!({"id": q["id"], "signs": all})).unwrap();
            continue;
        }
        let found = shelf.find(prompt, 3);
        let mut now = String::new();
        if let Some(best) = found.first() {
            now = std::fs::read_to_string(&pages[best.number as usize - 1].path).unwrap();
        }
        let handed: Vec<Handed> = found
            .iter()
            .enumerate()
            .map(|(n, f)| {
                let i = f.number as usize - 1;
                Handed {
                    path: &pages[i].path,
                    title: &texts[i].title,
                    description: &texts[i].description,
                    status: &texts[i].status,
                    now: if n == 0 { &now } else { "" },
                    near: f.lines,
                }
            })
            .collect();
        let text = if has("--addresses") {
            let all = handed.iter().map(|h| format!("- {}", h.line()));
            all.collect::<Vec<_>>().join("\n")
        } else {
            hand_over(&handed, prompt, shelf.pages(), &[&folder])
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let sure: Vec<f32> = found.iter().map(|f| f.sure).collect();
        writeln!(
            out,
            "{}",
            json!({"id": q["id"], "text": text, "ms": ms, "sure": sure})
        )
        .unwrap();
    }
    std::fs::remove_file(kept).unwrap();
}
