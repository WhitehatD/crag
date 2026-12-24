//! What a text means as one vector, in English, German and Dutch alike: a
//! page is found by a prompt in another language, or in words that neither it
//! nor its reader would think of. A network of six layers, read from
//! `model/vectors.bin` (`tools/encoder/vectors.py`), its weights in sixteen
//! steps. They stay as they are in the program, so opening it costs nothing.
//!
//! A page's passages are read once, when it changes ([`Vectors::of`]); a
//! prompt is read when it comes, and held against them ([`near`]). What that
//! is worth is said in [`pages`](crate::pages).

use crate::encoder::{add, attend, Norm, Reader};
use crate::maths::{gelu, round};
use std::cell::Cell;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use unicode_normalization::UnicodeNormalization;

static MODEL: &[u8] = include_bytes!("../model/vectors.bin");

/// Numbers in a vector.
pub const SIZE: usize = 384;
/// Weights that share a step.
const GROUP: usize = 32;
/// How much of a prompt is read, in entries of the vocabulary. With 64 no page
/// more was found, with 24 three fewer, and each costs a third of a
/// millisecond.
pub const PROMPT: usize = 32;

/// How much of a note is read, and of a reply that is read alone: about a thousand
/// characters. More than half of the notes on a used ledger are longer; whether the
/// rest of them would help was not tried.
pub const NOTE: usize = 256;

/// How much of a prompt with the reply before it is read. With 256 the right note
/// was among the first three as often, with 32 a prompt leaves the reply no room.
pub const TOGETHER: usize = 64;

/// A vector of length one, each number in 127 steps.
pub type Vector = [i8; SIZE];

/// The sum of the products of two vectors.
pub fn product(a: &Vector, b: &Vector) -> i32 {
    let both = a.iter().zip(b);
    both.map(|(a, b)| i32::from(*a) * i32::from(*b)).sum()
}

/// How near two are: 1 for the same.
pub fn near(a: &Vector, b: &Vector) -> f32 {
    share(product(a, b), product(a, a), product(b, b))
}

/// `both` as a share of what it is at most, from the squares of the two lengths.
fn share(both: i32, one: i32, other: i32) -> f32 {
    both as f32 / (one as f32 * other as f32).sqrt().max(1e-9)
}

/// A question to notes as the network read it: the prompt, and what came before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Question {
    prompt: Vector,
    before: Vector,
    /// The squares of their lengths. Every note is held against both.
    long: [i32; 2],
}

impl Question {
    /// Of what was read of each. Without anything before it the prompt stands in for that.
    pub fn of(prompt: Vector, before: Option<Vector>) -> Question {
        let before = before.unwrap_or(prompt);
        Question {
            prompt,
            before,
            long: [product(&prompt, &prompt), product(&before, &before)],
        }
    }

    /// Both read when the prompt comes, for the weights [`TOGETHER`](crate::TOGETHER).
    /// `with_reply` is the prompt with the reply under it, as in [`Ask`](crate::Ask).
    pub fn together(net: &Vectors, prompt: &str, with_reply: Option<&str>) -> Question {
        let before = with_reply.map(|t| net.of(t, TOGETHER));
        Question::of(net.of(prompt, TOGETHER), before)
    }

    /// The reply alone, read ahead, for the weights [`AHEAD`](crate::AHEAD). A
    /// question without a reply has the prompt in its place, as elsewhere.
    pub fn ahead(net: &Vectors, prompt: &str, reply: Option<&str>) -> Question {
        Question::of(net.of(prompt, PROMPT), reply.map(|t| net.of(t, NOTE)))
    }

    /// [`Question::near`] of a note as it is kept, each number a byte. None of one of
    /// another length.
    pub fn near_kept(&self, note: &[u8]) -> Option<crate::Near> {
        let note: &[u8; SIZE] = note.try_into().ok()?;
        Some(self.near(&note.map(|x| x as i8)))
    }

    /// How near `note` is, for [`rank_near`](crate::rank_near).
    pub fn near(&self, note: &Vector) -> crate::Near {
        let long = product(note, note);
        [
            share(product(&self.prompt, note), self.long[0], long),
            share(product(&self.before, note), self.long[1], long),
        ]
    }
}

/// A passage of a page, as it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Its first and its last line in the text, counted from 0.
    pub first: usize,
    pub last: usize,
    pub text: String,
}

/// The passages a page is read in, each under the page's title and what it
/// says of itself: paragraphs, list points and headings put together up to
/// about 700 bytes.
pub fn passages(headline: &str, body: &str) -> Vec<Passage> {
    const LONG: usize = 700;
    let mut out: Vec<Passage> = Vec::new();
    // Each with the lines it is made of.
    let (mut now, mut block) = (Vec::<(usize, &str)>::new(), Vec::new());
    let size = |lines: &[(usize, &str)]| {
        let all: usize = lines.iter().map(|l| l.1.len() + 1).sum();
        all.saturating_sub(1)
    };
    let whole = |lines: &[(usize, &str)]| {
        let mut text = format!("{headline}\n");
        for (i, (_, l)) in lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(l);
        }
        let at = |l: Option<&(usize, &str)>| l.map_or(0, |l| l.0);
        Passage {
            first: at(lines.first()),
            last: at(lines.last()),
            text,
        }
    };
    for (n, line) in body.lines().enumerate().chain([(0, "")]) {
        let empty = line.trim().is_empty();
        if empty || line.starts_with(['-', '*', '#', '|']) {
            if !now.is_empty() && size(&now) + size(&block) > LONG {
                out.push(whole(&now));
                now.clear();
            }
            now.append(&mut block);
        }
        if !empty {
            block.push((n, line));
        }
    }
    if !now.is_empty() || out.is_empty() {
        out.push(whole(&now));
    }
    out
}

/// The same text in pieces of a few sentences, up to about 300 bytes and under
/// nothing: what a page says in passing is near in these and not in a passage
/// that says other things too. Of a line shorter than a sentence nothing is
/// made, and where that leaves nothing, `headline` stands for the page.
pub fn sentences(headline: &str, body: &str) -> Vec<Passage> {
    const LONG: usize = 300;
    const SHORT: usize = 20;
    let mut out: Vec<Passage> = Vec::new();
    for (n, line) in body.lines().enumerate() {
        let mut rest = line;
        while !rest.is_empty() {
            let mut ends = rest.match_indices(['.', '!', '?']).map(|(i, _)| i + 1);
            let end = ends.find(|i| rest[*i..].starts_with(' '));
            let (one, after) = rest.split_at(end.unwrap_or(rest.len()));
            rest = after.strip_prefix(' ').unwrap_or(after);
            let rule = one.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
            if one.len() <= SHORT || rule {
                continue;
            }
            match out.last_mut() {
                Some(p) if p.text.len() + one.len() <= LONG => {
                    p.text.push(' ');
                    p.text.push_str(one);
                    p.last = n;
                }
                _ => out.push(Passage {
                    first: n,
                    last: n,
                    text: one.to_string(),
                }),
            }
        }
    }
    if out.is_empty() {
        out.push(Passage {
            first: 0,
            last: 0,
            text: headline.to_string(),
        });
    }
    out
}

/// Weights in rows, as they are stored.
struct Table {
    columns: usize,
    /// Numbers that share a step.
    group: usize,
    steps: &'static [u8],
    rows: &'static [u8],
}

/// The number whose upper half `b` is.
#[inline(always)]
fn step(b: &[u8]) -> f32 {
    f32::from_bits(u32::from(b[0]) << 16 | u32::from(b[1]) << 24)
}

impl Table {
    fn read(r: &mut Reader, rows: usize, columns: usize, group: usize) -> Table {
        Table {
            columns,
            group,
            steps: r.take(rows * columns / group * 2),
            rows: r.take(rows * columns / 2),
        }
    }

    /// Row `i` in whole steps.
    #[inline(always)]
    fn row(&self, i: usize, into: &mut [i16]) {
        let half = self.columns / 2;
        let row = self.rows[i * half..][..half].as_chunks::<{ GROUP / 2 }>().0;
        for (into, b) in into.as_chunks_mut::<GROUP>().0.iter_mut().zip(row) {
            for k in 0..GROUP / 2 {
                into[k] = i16::from(b[k] & 15) - 8;
                into[k + GROUP / 2] = i16::from(b[k] >> 4) - 8;
            }
        }
    }

    #[inline(always)]
    fn steps_of(&self, i: usize, into: &mut [f32]) {
        let n = self.columns / self.group * 2;
        let steps = self.steps[i * n..][..n].as_chunks::<2>().0;
        into.iter_mut().zip(steps).for_each(|(o, s)| *o = step(s));
    }
}

struct Dense {
    table: Table,
    bias: Vec<f32>,
}

/// One row of a table against each vector of `x`: the sum of `row[i] · x[i] ·
/// step`, one step for each 32. That is eight sums side by side, then added up
/// in the order of [`together`].
#[cfg(any(not(target_arch = "x86_64"), test))]
#[inline(always)]
fn against(row: &[i16], x: &[i16], steps: &[f32], out: &mut Vec<f32>) {
    let (row, _) = row.as_chunks::<GROUP>();
    for x in x.chunks_exact(row.len() * GROUP) {
        let mut s = [0f32; 8];
        for ((a, b), step) in row.iter().zip(x.as_chunks::<GROUP>().0).zip(steps) {
            for (k, s) in s.iter_mut().enumerate() {
                let two = |i: usize| {
                    i32::from(a[i]) * i32::from(b[i]) + i32::from(a[i + 1]) * i32::from(b[i + 1])
                };
                *s += (two(2 * k) + two(2 * k + 16)) as f32 * step;
            }
        }
        out.push(together(s));
    }
}

#[inline(always)]
fn together(s: [f32; 8]) -> f32 {
    ((s[0] + s[4]) + (s[2] + s[6])) + ((s[1] + s[5]) + (s[3] + s[7]))
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{together, GROUP};
    use std::arch::x86_64::*;

    /// `against`, four vectors at a time: a sum waits for the one before it,
    /// and the processor has room for others meanwhile.
    #[target_feature(enable = "avx2")]
    #[inline]
    pub fn against_avx2(row: &[i16], x: &[i16], steps: &[f32], out: &mut Vec<f32>) {
        let n = row.len();
        let mut four = x.chunks_exact(4 * n);
        for x in &mut four {
            some_avx2::<4>(row, x, steps, out);
        }
        for x in four.remainder().chunks_exact(n) {
            some_avx2::<1>(row, x, steps, out);
        }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn some_avx2<const N: usize>(row: &[i16], x: &[i16], steps: &[f32], out: &mut Vec<f32>) {
        let (row, _) = row.as_chunks::<GROUP>();
        let long = row.len();
        let x: [&[[i16; GROUP]]; N] = std::array::from_fn(|k| &x.as_chunks().0[k * long..][..long]);
        let mut s = [_mm256_setzero_ps(); N];
        for (g, (a, step)) in row.iter().zip(steps).enumerate() {
            let a = a.as_ptr().cast::<__m256i>();
            // SAFETY: 32 numbers of two bytes, which is two of these.
            let (a, a_) = unsafe { (_mm256_loadu_si256(a), _mm256_loadu_si256(a.add(1))) };
            let step = _mm256_set1_ps(*step);
            for (s, x) in s.iter_mut().zip(&x) {
                let b = x[g].as_ptr().cast::<__m256i>();
                // SAFETY: as above.
                let (b, b_) = unsafe { (_mm256_loadu_si256(b), _mm256_loadu_si256(b.add(1))) };
                let two = _mm256_add_epi32(_mm256_madd_epi16(a, b), _mm256_madd_epi16(a_, b_));
                *s = _mm256_add_ps(*s, _mm256_mul_ps(_mm256_cvtepi32_ps(two), step));
            }
        }
        for s in s {
            let mut all = [0f32; 8];
            // SAFETY: eight numbers of four bytes.
            unsafe { _mm256_storeu_ps(all.as_mut_ptr(), s) };
            out.push(together(all));
        }
    }

    /// Every x86-64 has SSE2.
    #[inline]
    pub fn against_sse2(row: &[i16], x: &[i16], steps: &[f32], out: &mut Vec<f32>) {
        let (row, _) = row.as_chunks::<GROUP>();
        for x in x.chunks_exact(row.len() * GROUP) {
            // SAFETY: each chunk is 32 numbers of two bytes, which is four of
            // these, and `all` is eight of four bytes.
            unsafe {
                let mut s = [_mm_setzero_ps(); 2];
                for ((a, b), step) in row.iter().zip(x.as_chunks::<GROUP>().0).zip(steps) {
                    let (a, b) = (a.as_ptr().cast::<__m128i>(), b.as_ptr().cast::<__m128i>());
                    let two = |i: usize| {
                        _mm_madd_epi16(_mm_loadu_si128(a.add(i)), _mm_loadu_si128(b.add(i)))
                    };
                    for (k, s) in s.iter_mut().enumerate() {
                        let both = _mm_cvtepi32_ps(_mm_add_epi32(two(k), two(k + 2)));
                        *s = _mm_add_ps(*s, _mm_mul_ps(both, _mm_set1_ps(*step)));
                    }
                }
                let mut all = [0f32; 8];
                _mm_storeu_ps(all.as_mut_ptr(), s[0]);
                _mm_storeu_ps(all.as_mut_ptr().add(4), s[1]);
                out.push(together(all));
            }
        }
    }
}

struct Layer {
    query: Dense,
    key: Dense,
    value: Dense,
    out: Dense,
    norm: Norm,
    wide: Dense,
    narrow: Dense,
    last_norm: Norm,
}

/// The network, open for use.
pub struct Vectors {
    heads: usize,
    entries: Entries,
    words: Table,
    /// A vector for each place in a text: the sizes of the steps, and the steps.
    places: (&'static [u8], &'static [u8]),
    norm: Norm,
    layers: Vec<Layer>,
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
}

/// The vocabulary, in the order of its bytes. After the last come the entries
/// a text begins with, ends with, and what stands for a letter it cannot spell.
struct Entries {
    many: usize,
    starts: &'static [u8],
    lengths: &'static [u8],
    /// How likely each is, as a logarithm.
    likely: &'static [u8],
    text: &'static [u8],
}

impl Entries {
    fn spelled(&self, i: usize) -> &'static [u8] {
        let s = i / 16;
        let start = u32::from_le_bytes(self.starts[s * 4..][..4].try_into().unwrap()) as usize;
        let before: usize = self.lengths[s * 16..i]
            .iter()
            .map(|b| usize::from(*b))
            .sum();
        &self.text[start + before..][..usize::from(self.lengths[i])]
    }

    fn likely(&self, i: usize) -> f32 {
        f32::from_le_bytes(self.likely[i * 4..][..4].try_into().unwrap())
    }

    /// The first entry from `lo` to `hi` that is not before `text`.
    fn first(&self, text: &[u8], mut lo: usize, mut hi: usize) -> usize {
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.spelled(mid) < text {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// `text` cut into the entries that are most likely together, at most
    /// `most` of them.
    fn cut(&self, text: &str, most: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let plain = text
            .nfkc()
            .filter(|c| !c.is_control() || c.is_whitespace())
            .collect::<String>();
        let mut word = String::new();
        for w in plain.split_whitespace() {
            if out.len() >= most {
                break;
            }
            word.clear();
            word.push('\u{2581}');
            word.push_str(w);
            self.cut_word(&word, &mut out);
        }
        // Letters it cannot spell, one after the other, are one.
        out.dedup_by(|a, b| *a == self.many + 2 && a == b);
        out.truncate(most);
        out
    }

    fn cut_word(&self, word: &str, out: &mut Vec<usize>) {
        const NEVER: f32 = -1e9;
        // Less likely than any entry.
        const UNKNOWN: f32 = -30.0;
        let bytes = word.as_bytes();
        // For each place in the word: how likely the best way there is, where
        // its last entry begins, and which one it is.
        let mut best = vec![(NEVER, 0usize, 0usize); bytes.len() + 1];
        best[0].0 = 0.0;
        for (from, c) in word.char_indices() {
            let so_far = best[from].0;
            let letter = from + c.len_utf8();
            let mut put = |to: usize, score: f32, id: usize| {
                if score > best[to].0 {
                    best[to] = (score, from, id);
                }
            };
            put(letter, so_far + UNKNOWN, self.many + 2);
            let (mut lo, mut to) = (0, letter);
            loop {
                let text = &bytes[from..to];
                lo = self.first(text, lo, self.many);
                if lo == self.many || !self.spelled(lo).starts_with(text) {
                    break;
                }
                if self.spelled(lo).len() == text.len() {
                    put(to, so_far + self.likely(lo), lo);
                }
                let Some(c) = word[to..].chars().next() else {
                    break;
                };
                to += c.len_utf8();
            }
        }
        let (at, mut to) = (out.len(), bytes.len());
        while to > 0 {
            out.push(best[to].2);
            to = best[to].1;
        }
        out[at..].reverse();
    }
}

impl Vectors {
    pub fn open() -> Vectors {
        let mut r = Reader(&MODEL[4..]);
        let [many, size, layers, heads, wide, places] = std::array::from_fn(|_| r.number());
        let r = &mut r;
        let (starts, lengths, likely) =
            (r.take((many / 16 + 1) * 4), r.take(many), r.take(many * 4));
        let text = r.number();
        let entries = Entries {
            many,
            starts,
            lengths,
            likely,
            text: r.take(text),
        };
        fn dense(r: &mut Reader, rows: usize, columns: usize) -> Dense {
            Dense {
                table: Table::read(r, rows, columns, GROUP),
                bias: r.floats(rows),
            }
        }
        Vectors {
            heads,
            entries,
            words: Table::read(r, many + 3, size, size),
            places: (r.take(places * 2), r.take(places * size)),
            norm: Norm::read(r, size),
            layers: (0..layers)
                .map(|_| Layer {
                    query: dense(r, size, size),
                    key: dense(r, size, size),
                    value: dense(r, size, size),
                    out: dense(r, size, size),
                    norm: Norm::read(r, size),
                    wide: dense(r, wide, size),
                    narrow: dense(r, size, wide),
                    last_norm: Norm::read(r, size),
                })
                .collect(),
            #[cfg(target_arch = "x86_64")]
            avx2: std::arch::is_x86_feature_detected!("avx2"),
        }
    }

    /// The same as a processor without AVX2 runs it, for a test that both say
    /// the same.
    #[doc(hidden)]
    pub fn without_avx2(self) -> Vectors {
        Vectors {
            #[cfg(target_arch = "x86_64")]
            avx2: false,
            ..self
        }
    }

    /// The vector of `text`, of which at most `most` entries are read.
    pub fn of(&self, text: &str, most: usize) -> Vector {
        let alone = Team::default();
        let read = self.of_part(text, most, &alone.hand(0, &|_| false));
        read.expect("nobody is waited for")
    }

    /// Those who read a text of at most `most` entries together, `hands` of them.
    pub fn team(&self, hands: usize, most: usize) -> Team {
        let rows = self.layers.iter().map(|l| l.wide.bias.len());
        let room = rows.max().unwrap_or(0).max(SIZE) * most;
        let shared = || (0..room).map(|_| AtomicU32::new(0)).collect();
        Team {
            hands: hands.max(1),
            shared: [shared(), shared()],
            ..Team::default()
        }
    }

    /// [`Vectors::of`] by one of a team. Each of them calls this with the same text, and
    /// each gets the same vector: the one that [`Vectors::of`] gives. None when the
    /// others did not come.
    pub fn of_part(&self, text: &str, most: usize, hand: &Hand) -> Option<Vector> {
        let longest = self.places.1.len() / SIZE;
        let mut ids = vec![self.entries.many];
        ids.extend(self.entries.cut(text, most.min(longest) - 2));
        ids.push(self.entries.many + 1);
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: `avx2` is only set when the processor has it.
            return unsafe { self.read_avx2(&ids, hand) };
        }
        #[cfg(target_arch = "x86_64")]
        return self.read(&ids, hand, x86::against_sse2);
        #[cfg(not(target_arch = "x86_64"))]
        self.read(&ids, hand, against)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn read_avx2(&self, ids: &[usize], hand: &Hand) -> Option<Vector> {
        self.read(ids, hand, |r, x, s, o| x86::against_avx2(r, x, s, o))
    }

    #[inline(always)]
    fn read(
        &self,
        ids: &[usize],
        hand: &Hand,
        against: impl Fn(&[i16], &[i16], &[f32], &mut Vec<f32>) + Copy,
    ) -> Option<Vector> {
        let as_it_is = |v: f32| v;
        let mut x = vec![0f32; ids.len() * SIZE];
        let (mut row, mut by) = ([0i16; SIZE], [0f32]);
        for (place, (id, x)) in ids.iter().zip(x.as_chunks_mut::<SIZE>().0).enumerate() {
            self.words.row(*id, &mut row);
            self.words.steps_of(*id, &mut by);
            let (steps, places) = (
                step(&self.places.0[place * 2..]),
                &self.places.1[place * SIZE..],
            );
            for ((x, w), p) in x.iter_mut().zip(&row).zip(places) {
                *x = f32::from(*w) * by[0] + f32::from(*p as i8) * steps;
            }
        }
        self.norm.apply(&mut x);
        let mut whole = Vec::new();
        let (mut query, mut key, mut value) = (x.clone(), x.clone(), x.clone());
        let mut y = x.clone();
        let mut wide = Vec::new();
        for (i, l) in self.layers.iter().enumerate() {
            let fine = in_steps(&x, &mut whole);
            l.key
                .apply(&whole, fine, &mut key, hand, against, as_it_is)?;
            l.value
                .apply(&whole, fine, &mut value, hand, against, as_it_is)?;
            // Of the last layer only what stands at the beginning is used.
            if i + 1 == self.layers.len() {
                for v in [&mut x, &mut y, &mut query] {
                    v.truncate(SIZE);
                }
                whole.truncate(SIZE);
            }
            l.query
                .apply(&whole, fine, &mut query, hand, against, as_it_is)?;
            let seen = attend(&query, &key, &value, SIZE, self.heads);
            let fine = in_steps(&seen, &mut whole);
            l.out.apply(&whole, fine, &mut y, hand, against, as_it_is)?;
            add(&mut x, &y);
            l.norm.apply(&mut x);
            wide.resize(x.len() / SIZE * l.wide.bias.len(), 0.0);
            let fine = in_steps(&x, &mut whole);
            l.wide.apply(&whole, fine, &mut wide, hand, against, gelu)?;
            let fine = in_steps(&wide, &mut whole);
            l.narrow
                .apply(&whole, fine, &mut y, hand, against, as_it_is)?;
            add(&mut x, &y);
            l.last_norm.apply(&mut x);
        }
        // What stands at the beginning is what the text means.
        let top = x[..SIZE].iter().fold(1e-9, |a: f32, b| a.max(b.abs()));
        Some(std::array::from_fn(|i| round(x[i] * (127.0 / top)) as i8))
    }
}

/// Several that read one text at the same time. Each goes through the whole network and
/// works out its share of the rows of every table; those of the others it takes from
/// them. A row is the same whoever works it out, so the vector is too, bit for bit.
/// Their threads are the caller's.
#[derive(Debug, Default)]
pub struct Team {
    /// 0 for one alone.
    hands: usize,
    /// How many are through with the table all are at, and how many tables are done.
    there: AtomicUsize,
    done: AtomicUsize,
    /// What they worked out of that table and of the one before, which some may still
    /// be reading.
    shared: [Vec<AtomicU32>; 2],
}

/// One of a [`Team`].
pub struct Hand<'a> {
    team: &'a Team,
    me: usize,
    /// What it does while the others are not done, told how often it did so for this
    /// table. When that says no it gives up on them.
    idle: &'a dyn Fn(u32) -> bool,
    done: Cell<usize>,
}

impl Team {
    pub fn hand<'a>(&'a self, me: usize, idle: &'a dyn Fn(u32) -> bool) -> Hand<'a> {
        Hand {
            team: self,
            me,
            idle,
            done: Cell::new(0),
        }
    }
}

impl Hand<'_> {
    fn is_alone(&self) -> bool {
        self.team.hands < 2
    }

    /// The rows of a table that are this one's.
    fn share(&self, rows: usize) -> Range<usize> {
        let hands = self.team.hands.max(1);
        rows * self.me / hands..rows * (self.me + 1) / hands
    }

    /// Waits until all are through with this table. None when they are not coming.
    fn wait(&self) -> Option<()> {
        let (team, done) = (self.team, self.done.get());
        if team.there.fetch_add(1, Ordering::AcqRel) + 1 == team.hands {
            team.there.store(0, Ordering::Relaxed);
            team.done.store(done + 1, Ordering::Release);
        } else {
            let mut times = 0u32;
            while team.done.load(Ordering::Acquire) <= done {
                (self.idle)(times).then_some(())?;
                times = times.saturating_add(1);
            }
        }
        self.done.set(done + 1);
        Some(())
    }
}

/// `x` in whole steps, fine enough that nothing is lost and small enough that
/// no sum of products overflows. Gives what one of them is.
#[inline(always)]
fn in_steps(x: &[f32], into: &mut Vec<i16>) -> f32 {
    let top = x.iter().fold(1e-9, |a: f32, b| a.max(b.abs()));
    let fine = 16_000.0 / top;
    into.clear();
    into.extend(x.iter().map(|v| round(v * fine) as i16));
    1.0 / fine
}

impl Dense {
    /// For each vector of `x`, in steps of `fine`, one of `out`, each number of it put
    /// through `then`. None when `hand` waited for others in vain.
    #[inline(always)]
    fn apply(
        &self,
        x: &[i16],
        fine: f32,
        out: &mut [f32],
        hand: &Hand,
        against: impl Fn(&[i16], &[i16], &[f32], &mut Vec<f32>),
        then: impl Fn(f32) -> f32,
    ) -> Option<()> {
        let (rows, columns) = (self.bias.len(), self.table.columns);
        let many = x.len() / columns;
        let mut row = vec![0i16; columns];
        let mut steps = vec![0f32; columns / GROUP];
        let mut got = Vec::with_capacity(many);
        let shared = &hand.team.shared[hand.done.get() % 2];
        let mine = hand.share(rows);
        for i in mine.clone() {
            self.table.row(i, &mut row);
            self.table.steps_of(i, &mut steps);
            got.clear();
            against(&row, x, &steps, &mut got);
            for (k, (got, out)) in got.iter().zip(out.chunks_exact_mut(rows)).enumerate() {
                out[i] = then(got * fine + self.bias[i]);
                if !hand.is_alone() {
                    shared[i * many + k].store(out[i].to_bits(), Ordering::Relaxed);
                }
            }
        }
        if hand.is_alone() {
            return Some(());
        }
        hand.wait()?;
        for i in (0..mine.start).chain(mine.end..rows) {
            for (k, out) in out.chunks_exact_mut(rows).enumerate() {
                out[i] = f32::from_bits(shared[i * many + k].load(Ordering::Relaxed));
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn told() -> Vec<Value> {
        let all = include_str!("../tests/vectors.jsonl").lines();
        all.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// What the network says where it was made smaller, from the same rounded
    /// weights (`tools/encoder/vectors.py`).
    #[test]
    fn a_text_is_cut_and_read_as_where_it_was_made() {
        let v = Vectors::open();
        for x in told() {
            let text = x["text"].as_str().unwrap();
            let ids: Vec<usize> = serde_json::from_value(x["ids"].clone()).unwrap();
            assert_eq!(v.entries.cut(text, 254), ids[1..ids.len() - 1], "{text}");
            let want: Vec<f32> = serde_json::from_value(x["vector"].clone()).unwrap();
            let got = v.of(text, 256);
            let dot: f32 = got.iter().zip(&want).map(|(a, b)| f32::from(*a) * b).sum();
            let long = near(&got, &got);
            let all: f32 = got.iter().map(|a| f32::from(*a) * f32::from(*a)).sum();
            assert!((long - 1.0).abs() < 1e-5);
            assert!(dot / all.sqrt() > 0.999, "{text}: {}", dot / all.sqrt());
        }
    }

    /// Whoever comes late is waited for, and whoever does not come is not.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn many_hands_say_what_one_says() {
        let v = Vectors::open();
        let wait = |_| {
            std::thread::yield_now();
            true
        };
        for (n, x) in told().iter().enumerate() {
            let text = x["text"].as_str().unwrap();
            let one = v.of(text, PROMPT);
            let hands = 2 + n % 4;
            let team = v.team(hands, PROMPT);
            let read = |me| v.of_part(text, PROMPT, &team.hand(me, &wait));
            let read = &read;
            let all: Vec<_> = std::thread::scope(|s| {
                let hands: Vec<_> = (0..hands).map(|me| s.spawn(move || read(me))).collect();
                hands.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert!(all.iter().all(|got| *got == Some(one)), "{hands}: {text}");
        }
        let team = v.team(2, PROMPT);
        let gives_up = team.hand(0, &|times| times < 100);
        assert_eq!(v.of_part("nobody else is here", PROMPT, &gives_up), None);
    }

    #[test]
    fn every_processor_says_the_same() {
        let (a, b) = (Vectors::open(), Vectors::open().without_avx2());
        for x in told() {
            let text = x["text"].as_str().unwrap();
            assert_eq!(a.of(text, 64), b.of(text, 64), "{text}");
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_x86_products_are_the_plain_one() {
        let row: Vec<i16> = (0..384).map(|i| (i % 15 - 7) as i16).collect();
        let x: Vec<i16> = (0..384 * 7)
            .map(|i| (i * 251 % 32_001 - 16_000) as i16)
            .collect();
        let steps: Vec<f32> = (0..12).map(|i| 0.01 + i as f32 * 0.003).collect();
        let bits = |f: &dyn Fn(&mut Vec<f32>)| {
            let mut out = Vec::new();
            f(&mut out);
            out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
        };
        let want = bits(&|o| against(&row, &x, &steps, o));
        assert_eq!(want.len(), 7);
        assert_eq!(bits(&|o| x86::against_sse2(&row, &x, &steps, o)), want);
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor was just asked.
            assert_eq!(
                bits(&|o| unsafe { x86::against_avx2(&row, &x, &steps, o) }),
                want
            );
        }
    }

    #[test]
    fn a_page_is_near_what_it_says_in_another_language() {
        let v = Vectors::open();
        let of = |t: &str| v.of(t, 256);
        let asked = of("wo liegt der Schlüssel zum Tor");
        let right = near(
            &asked,
            &of("Gate\nThe key of the gate hangs behind the door."),
        );
        let wrong = near(
            &asked,
            &of("Release day\nWe release on Tuesday, never on Friday."),
        );
        assert!(right > wrong + 0.1, "{right} {wrong}");
    }

    #[test]
    fn passages_hold_all_of_a_page_and_stand_under_its_title() {
        let body = format!(
            "One.\n\n- two\n- three\ngoes on\n\n{}\n\nlast",
            "word ".repeat(150)
        );
        let p = passages("Title", &body);
        let of: Vec<_> = p.iter().map(|p| (p.first, p.last)).collect();
        assert_eq!(of, [(0, 4), (6, 6), (8, 8)]);
        assert_eq!(p[0].text, "Title\nOne.\n- two\n- three\ngoes on");
        assert_eq!(p[2].text, "Title\nlast");
        let none = passages("Title", "");
        assert_eq!((none.len(), none[0].text.as_str()), (1, "Title\n"));
    }

    #[test]
    fn a_few_sentences_stand_alone_and_know_their_lines() {
        let body = "The pump stands still. It was red once! Why?\n\n|---|---|\n- short\n- the valve is closed by hand\n";
        let p = sentences("Pump", body);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].first, p[0].last), (0, 4));
        assert_eq!(
            p[0].text,
            "The pump stands still. - the valve is closed by hand"
        );
        let long = "One sentence of forty letters or so, it is. ".repeat(10);
        let p = sentences("T", &format!("{long}\n{long}"));
        assert!(
            p.iter().all(|p| p.text.len() <= 300) && p.len() == 4,
            "{p:?}"
        );
        assert_eq!((p[1].first, p[1].last), (0, 1));
        assert_eq!(sentences("Pump", "no\n")[0].text, "Pump");
    }

    #[test]
    fn nothing_and_too_much_are_no_trouble() {
        let v = Vectors::open();
        assert_eq!(v.of("", 64), v.of(" \n\u{0}", 64));
        let long = "kettle ".repeat(5000);
        assert_eq!(v.of(&long, usize::MAX), v.of(&long[..7 * 1000], 256));
        assert_eq!(near(&[0; SIZE], &v.of("x", 64)), 0.0);
    }
}
