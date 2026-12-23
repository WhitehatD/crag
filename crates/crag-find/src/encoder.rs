//! The small encoder: what a text is found by, worked out once, when it is
//! saved. A BERT of a few layers whose output is a weight on each entry of the
//! vocabulary: the text's own pieces, and those a question about it would use.
//! `tools/encoder` trains it and writes `model/encoder.bin`.
//!
//! It gives the same bits on every processor. The code below is compiled
//! twice on x86-64, once for processors with AVX2, and nothing in it leaves a
//! compiler or a processor a choice of order or of rounding.

use crate::maths::{exp, gelu, ln_1p, round};
use crate::wordpiece::{self, PIECES};

static MODEL: &[u8] = include_bytes!("../model/encoder.bin");

/// The longest text the encoder reads, in pieces. The rest is not read.
pub const LONGEST: usize = 192;

/// The weight that 255 stands for. A weight above it is kept as 255.
pub const HEAVIEST: f32 = 1.6;

/// The file, read from the front.
pub(crate) struct Reader(pub(crate) &'static [u8]);

impl Reader {
    pub(crate) fn take(&mut self, n: usize) -> &'static [u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }

    pub(crate) fn number(&mut self) -> usize {
        u32::from_le_bytes(self.take(4).try_into().unwrap()) as usize
    }

    pub(crate) fn floats(&mut self, n: usize) -> Vec<f32> {
        let (all, _) = self.take(n * 4).as_chunks();
        all.iter().map(|b| f32::from_le_bytes(*b)).collect()
    }

    /// Numbers of 16 bits: a step size or a bias needs no more.
    fn halves(&mut self, n: usize) -> Vec<f32> {
        let (all, _) = self.take(n * 2).as_chunks();
        let whole = |b: &[u8; 2]| {
            let h = u32::from(u16::from_le_bytes(*b));
            let (exponent, rest) = (h >> 10 & 31, h & 1023);
            let v = match exponent {
                0 => rest as f32 / 16_777_216.0,
                e => f32::from_bits((e + 112) << 23 | rest << 13),
            };
            if h >> 15 == 1 {
                -v
            } else {
                v
            }
        };
        all.iter().map(whole).collect()
    }

    /// A table, each row in whole steps of a size of its own.
    fn table(&mut self, rows: usize, columns: usize) -> Vec<f32> {
        let steps = self.floats(rows);
        let all = self.take(rows * columns).chunks_exact(columns);
        all.zip(steps)
            .flat_map(|(row, step)| row.iter().map(move |b| f32::from(*b as i8) * step))
            .collect()
    }
}

/// `out = table · x + bias`.
struct Dense {
    table: Vec<f32>,
    bias: Vec<f32>,
}

impl Dense {
    fn read(r: &mut Reader, rows: usize, columns: usize) -> Dense {
        Dense {
            table: r.table(rows, columns),
            bias: r.floats(rows),
        }
    }

    /// For each vector of `x`, one of `out`.
    #[inline(always)]
    fn apply(&self, x: &[f32], out: &mut [f32]) {
        let rows = self.bias.len();
        let columns = self.table.len() / rows;
        for (x, out) in x.chunks_exact(columns).zip(out.chunks_exact_mut(rows)) {
            let table = self.table.chunks_exact(columns);
            for ((o, row), b) in out.iter_mut().zip(table).zip(&self.bias) {
                *o = product(row, x) + b;
            }
        }
    }
}

pub(crate) struct Norm {
    scale: Vec<f32>,
    bias: Vec<f32>,
}

impl Norm {
    pub(crate) fn read(r: &mut Reader, n: usize) -> Norm {
        Norm {
            scale: r.floats(n),
            bias: r.floats(n),
        }
    }

    /// Each vector of `x` around its mean, at one spread.
    #[inline(always)]
    pub(crate) fn apply(&self, x: &mut [f32]) {
        let n = self.scale.len();
        for x in x.chunks_exact_mut(n) {
            let mean = x.iter().fold(0.0, |a, b| a + b) / n as f32;
            let spread = x.iter().fold(0.0, |a, b| a + (b - mean) * (b - mean)) / n as f32;
            let by = 1.0 / (spread + 1e-12).sqrt();
            for ((x, scale), bias) in x.iter_mut().zip(&self.scale).zip(&self.bias) {
                *x = (*x - mean) * by * scale + bias;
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

/// The encoder, open for use: about two megabytes beside the program's own.
pub struct Encoder {
    /// Numbers in a vector.
    size: usize,
    heads: usize,
    /// The vocabulary's vectors as they are stored: a step size each, then two
    /// numbers a byte, eight more than they are.
    steps: Vec<f32>,
    rows: &'static [u8],
    bias: Vec<f32>,
    /// A vector for each place in a text.
    places: Vec<f32>,
    norm: Norm,
    layers: Vec<Layer>,
    last: Dense,
    last_norm: Norm,
    #[cfg(target_arch = "x86_64")]
    avx2: bool,
}

/// The sum of `a[i] · b[i]`, both a multiple of eight long: eight sums side by
/// side, then added up in this order.
#[inline(always)]
fn product(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0f32; 8];
    let ((a, _), (b, _)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        for i in 0..8 {
            s[i] += a[i] * b[i];
        }
    }
    ((s[0] + s[4]) + (s[2] + s[6])) + ((s[1] + s[5]) + (s[3] + s[7]))
}

/// The same of whole numbers, whose sum is the same in any order.
#[cfg(any(not(target_arch = "x86_64"), test))]
#[inline(always)]
fn whole_product(a: &[i16], b: &[i16]) -> i32 {
    let each = a.iter().zip(b);
    each.map(|(a, b)| i32::from(*a) * i32::from(*b)).sum()
}

/// `whole_product` by the instruction x86 has for it. Compilers do not find it
/// by themselves, and without it the encoder takes half as long again.
#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    /// Both a multiple of sixteen long.
    #[target_feature(enable = "avx2")]
    #[inline]
    pub fn whole_product_avx2(a: &[i16], b: &[i16]) -> i32 {
        let mut s = _mm256_setzero_si256();
        for (a, b) in a.as_chunks::<16>().0.iter().zip(b.as_chunks::<16>().0) {
            // SAFETY: each is sixteen numbers of two bytes, as is what is read.
            let (a, b) = unsafe {
                (
                    _mm256_loadu_si256(a.as_ptr().cast()),
                    _mm256_loadu_si256(b.as_ptr().cast()),
                )
            };
            s = _mm256_add_epi32(s, _mm256_madd_epi16(a, b));
        }
        let s = _mm_add_epi32(_mm256_castsi256_si128(s), _mm256_extracti128_si256::<1>(s));
        let s = _mm_add_epi32(s, _mm_shuffle_epi32::<0b01_00_11_10>(s));
        _mm_cvtsi128_si32(_mm_add_epi32(s, _mm_shuffle_epi32::<0b00_00_00_01>(s)))
    }

    /// Both a multiple of eight long. Every x86-64 has SSE2.
    #[inline]
    pub fn whole_product_sse2(a: &[i16], b: &[i16]) -> i32 {
        // SAFETY: each chunk is eight numbers of two bytes, as is what is read.
        unsafe {
            let mut s = _mm_setzero_si128();
            for (a, b) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
                let (a, b) = (
                    _mm_loadu_si128(a.as_ptr().cast()),
                    _mm_loadu_si128(b.as_ptr().cast()),
                );
                s = _mm_add_epi32(s, _mm_madd_epi16(a, b));
            }
            let s = _mm_add_epi32(s, _mm_shuffle_epi32::<0b01_00_11_10>(s));
            _mm_cvtsi128_si32(_mm_add_epi32(s, _mm_shuffle_epi32::<0b00_00_00_01>(s)))
        }
    }
}

impl Encoder {
    pub fn open() -> Encoder {
        Encoder::of(MODEL)
    }

    /// The encoder out of `model`, the bytes of `model/encoder.bin`: for a program
    /// that keeps them smaller than they are here.
    pub fn of(model: &'static [u8]) -> Encoder {
        let mut r = Reader(&model[4..]);
        let [layers, size, heads, wide] = std::array::from_fn(|_| r.number());
        let r = &mut r;
        Encoder {
            size,
            heads,
            steps: r.halves(PIECES),
            rows: r.take(PIECES * size / 2),
            bias: r.halves(PIECES),
            places: r.table(LONGEST, size),
            norm: Norm::read(r, size),
            layers: (0..layers)
                .map(|_| Layer {
                    query: Dense::read(r, size, size),
                    key: Dense::read(r, size, size),
                    value: Dense::read(r, size, size),
                    out: Dense::read(r, size, size),
                    norm: Norm::read(r, size),
                    wide: Dense::read(r, wide, size),
                    narrow: Dense::read(r, size, wide),
                    last_norm: Norm::read(r, size),
                })
                .collect(),
            last: Dense::read(r, size, size),
            last_norm: Norm::read(r, size),
            #[cfg(target_arch = "x86_64")]
            avx2: std::arch::is_x86_feature_detected!("avx2"),
        }
    }

    /// The same encoder as a processor without AVX2 runs it, for a test that
    /// both say the same.
    #[doc(hidden)]
    pub fn without_avx2(self) -> Encoder {
        Encoder {
            #[cfg(target_arch = "x86_64")]
            avx2: false,
            ..self
        }
    }

    /// The `most` heaviest pieces `text` is found by, heaviest first, each
    /// with a weight of 1 to 255.
    pub fn pieces(&self, text: &str, most: usize) -> Vec<(u16, u8)> {
        let mut ids = vec![wordpiece::BEGINS];
        ids.extend(wordpiece::pieces(text, LONGEST - 2));
        ids.push(wordpiece::ENDS);
        #[cfg(target_arch = "x86_64")]
        if self.avx2 {
            // SAFETY: `avx2` is only set when the processor has it.
            return unsafe { self.weigh_avx2(&ids, most) };
        }
        #[cfg(target_arch = "x86_64")]
        return self.weigh(&ids, most, x86::whole_product_sse2);
        #[cfg(not(target_arch = "x86_64"))]
        self.weigh(&ids, most, whole_product)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn weigh_avx2(&self, ids: &[u16], most: usize) -> Vec<(u16, u8)> {
        self.weigh(ids, most, |a, b| x86::whole_product_avx2(a, b))
    }

    #[inline(always)]
    fn weigh(
        &self,
        ids: &[u16],
        most: usize,
        whole_product: impl Fn(&[i16], &[i16]) -> i32,
    ) -> Vec<(u16, u8)> {
        const TOGETHER: usize = 32;
        let (x, n) = (self.read(ids), self.size);
        // The text in whole steps, fine enough that nothing is lost and small
        // enough that no sum of products overflows.
        let top = x.iter().fold(1e-9, |a: f32, b| a.max(b.abs()));
        let fine = 16_000.0 / top;
        let x: Vec<i16> = x.iter().map(|v| round(v * fine) as i16).collect();
        let mut rows = vec![0i16; TOGETHER * n];
        let mut out: Vec<(u16, u8)> = Vec::new();
        for from in (0..PIECES).step_by(TOGETHER) {
            let entries = from..(from + TOGETHER).min(PIECES);
            let rows = &mut rows[..entries.len() * n];
            for (id, row) in entries.clone().zip(rows.chunks_exact_mut(n)) {
                self.row(id, row);
            }
            let mut tops = [i32::MIN; TOGETHER];
            for x in x.chunks_exact(n) {
                for (top, row) in tops.iter_mut().zip(rows.chunks_exact(n)) {
                    *top = whole_product(row, x).max(*top);
                }
            }
            for (id, top) in entries.zip(tops) {
                let raw = top as f32 / fine * self.steps[id] + self.bias[id];
                let id = id as u16;
                if raw > 0.0 && wordpiece::weight(id) > 0 {
                    let w = round(ln_1p(ln_1p(raw)) * (255.0 / HEAVIEST)).min(255.0) as u8;
                    if w > 0 {
                        out.push((id, w));
                    }
                }
            }
        }
        out.sort_unstable_by_key(|&(id, w)| (std::cmp::Reverse(w), id));
        out.truncate(most);
        out
    }

    /// Entry `id` of the vocabulary in whole steps.
    #[inline(always)]
    fn row(&self, id: usize, into: &mut [i16]) {
        let half = self.size / 2;
        let row = &self.rows[id * half..][..half];
        for (o, b) in into.as_chunks_mut::<2>().0.iter_mut().zip(row) {
            *o = [i16::from(b & 15) - 8, i16::from(b >> 4) - 8];
        }
    }

    /// The last layer's vector for each of `ids`.
    #[inline(always)]
    fn read(&self, ids: &[u16]) -> Vec<f32> {
        let n = self.size;
        let mut x = vec![0f32; ids.len() * n];
        let mut row = vec![0i16; n];
        let places = self.places.chunks_exact(n);
        for ((id, place), x) in ids.iter().zip(places).zip(x.chunks_exact_mut(n)) {
            let id = usize::from(*id);
            self.row(id, &mut row);
            for ((x, v), p) in x.iter_mut().zip(&row).zip(place) {
                *x = f32::from(*v) * self.steps[id] + p;
            }
        }
        self.norm.apply(&mut x);
        let (mut query, mut key, mut value) = (x.clone(), x.clone(), x.clone());
        let mut y = x.clone();
        let mut wide = Vec::new();
        for l in &self.layers {
            l.query.apply(&x, &mut query);
            l.key.apply(&x, &mut key);
            l.value.apply(&x, &mut value);
            let seen = attend(&query, &key, &value, self.size, self.heads);
            l.out.apply(&seen, &mut y);
            add(&mut x, &y);
            l.norm.apply(&mut x);
            wide.resize(ids.len() * l.wide.bias.len(), 0.0);
            l.wide.apply(&x, &mut wide);
            wide.iter_mut().for_each(|v| *v = gelu(*v));
            l.narrow.apply(&wide, &mut y);
            add(&mut x, &y);
            l.last_norm.apply(&mut x);
        }
        self.last.apply(&x, &mut y);
        y.iter_mut().for_each(|v| *v = gelu(*v));
        self.last_norm.apply(&mut y);
        y
    }
}

/// For each piece, what it takes of every other's `value`: by how well its
/// `query` fits their `key`, a part of the vector at a time.
#[inline(always)]
pub(crate) fn attend(
    query: &[f32],
    key: &[f32],
    value: &[f32],
    n: usize,
    heads: usize,
) -> Vec<f32> {
    let part = n / heads;
    let by = 1.0 / (part as f32).sqrt();
    let mut out = vec![0f32; query.len()];
    let mut share = vec![0f32; key.len() / n];
    for at in (0..n).step_by(part) {
        for (q, out) in query.chunks_exact(n).zip(out.chunks_exact_mut(n)) {
            let mut top = f32::MIN;
            for (s, k) in share.iter_mut().zip(key.chunks_exact(n)) {
                *s = product(&q[at..at + part], &k[at..at + part]) * by;
                top = top.max(*s);
            }
            share.iter_mut().for_each(|s| *s = exp(*s - top));
            let all = share.iter().fold(0.0, |a, b| a + b);
            for (s, v) in share.iter().zip(value.chunks_exact(n)) {
                let s = s / all;
                for (o, v) in out[at..at + part].iter_mut().zip(&v[at..at + part]) {
                    *o += s * v;
                }
            }
        }
    }
    out
}

#[inline(always)]
pub(crate) fn add(x: &mut [f32], y: &[f32]) {
    x.iter_mut().zip(y).for_each(|(x, y)| *x += y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn the_file_is_read_to_its_end() {
        assert_eq!(&MODEL[..4], b"CENC");
        let e = Encoder::open();
        let dense = |rows: usize, columns: usize| rows * (4 + columns + 4);
        let (n, wide) = (e.size, e.layers[0].wide.bias.len());
        let layer = 4 * dense(n, n) + dense(wide, n) + dense(n, wide) + 16 * n;
        let entries = PIECES * (2 + n / 2 + 2) + LONGEST * (4 + n);
        assert_eq!(
            MODEL.len(),
            20 + entries + 8 * n + e.layers.len() * layer + dense(n, n) + 8 * n
        );
        assert_eq!((n % 16, n / e.heads % 8), (0, 0), "what the sums rely on");
    }

    /// What the network says where it was trained, from the same rounded
    /// weights (`tools/encoder/parity.py`): the same pieces go in, and the
    /// weights that come out are within a step or two of 255.
    #[test]
    fn it_says_what_the_trained_network_says() {
        let all: Value = serde_json::from_str(include_str!("../tests/parity.json")).unwrap();
        let e = Encoder::open();
        for x in all.as_array().unwrap() {
            let text = x["text"].as_str().unwrap();
            let ids: Vec<u16> = serde_json::from_value(x["ids"].clone()).unwrap();
            let mut mine = wordpiece::pieces(text, LONGEST - 2);
            mine.insert(0, wordpiece::BEGINS);
            mine.push(wordpiece::ENDS);
            assert_eq!(mine, ids, "{text}");
            let got = e.pieces(text, PIECES);
            for w in x["top"].as_array().unwrap() {
                let (id, w) = (w[0].as_u64().unwrap(), w[1].as_f64().unwrap() as f32);
                let mine = got.iter().find(|g| u64::from(g.0) == id).map_or(0, |g| g.1);
                let theirs = (w * 255.0 / HEAVIEST).min(255.0);
                assert!(
                    (f32::from(mine) - theirs).abs() < 2.0,
                    "{text}: {id} {mine} {theirs}"
                );
            }
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_x86_products_are_the_plain_one() {
        let a: Vec<i16> = (0..128)
            .map(|i| (i * 251 % 32_001 - 16_000) as i16)
            .collect();
        let b: Vec<i16> = (0..128).map(|i| (i % 15 - 7) as i16).collect();
        let want = whole_product(&a, &b);
        assert_eq!(x86::whole_product_sse2(&a, &b), want);
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor was just asked.
            assert_eq!(unsafe { x86::whole_product_avx2(&a, &b) }, want);
        }
    }

    #[test]
    fn a_long_text_is_read_to_where_it_reads() {
        let e = Encoder::open();
        let long = "kettle ".repeat(LONGEST - 2);
        assert_eq!(
            e.pieces(&long, 64),
            e.pieces(&format!("{long} and a teapot"), 64)
        );
        assert!(e.pieces("", 64).len() <= 64);
    }
}
