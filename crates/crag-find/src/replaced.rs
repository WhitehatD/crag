//! Which page took the place of which. A page says so itself, or it is seen
//! from two pages of one folder: they say much the same, and the later one's
//! title is the earlier one's with something added, or says that it is new.

use crate::{lists::Doc, maths::ln_1p, words};
use std::collections::{BTreeMap, BTreeSet};

/// A page, as far as it matters here.
pub(crate) struct Page<'a> {
    /// Under the folder its tool keeps pages in.
    pub path: &'a str,
    pub title: &'a str,
    /// What it [says](said) of others.
    pub links: &'a str,
    pub doc: &'a Doc,
    pub changed: u64,
}

/// What stands before the name of the page that came after, and before that of
/// the page that was there first.
const BY: &[&str] = &[
    "replaced by",
    "superseded by",
    "moved to",
    "ersetzt durch",
    "abgelöst durch",
    "vervangen door",
    "remplacé par",
    "reemplazado por",
];
const OF: &[&str] = &[
    "replaces",
    "supersedes",
    "ersetzt",
    "vervangt",
    "remplace",
    "reemplaza",
];

/// Words of a title that say that it is not the first of its kind.
#[rustfmt::skip]
const LATER: &[&str] = &[
    "new", "second", "third", "revised", "update", "updated", "version", "since", "from", "now",
    "instead",
    "neu", "neue", "neuer", "neues", "seit", "ab", "zweite", "zweiter",
    "nieuw", "nieuwe", "versie", "sinds", "vanaf", "tweede",
];

/// Words of a title of something that happened on one day: the next meeting
/// does not take the place of the last.
const ONCE: &[&str] = &[
    "meeting",
    "minutes",
    "trip",
    "overleg",
    "besprechung",
    "protokoll",
];
#[rustfmt::skip]
const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "mär", "maa", "apr", "may", "mai", "mei", "jun", "jul", "aug", "sep", "oct",
    "okt", "nov", "dec", "dez",
];

fn low_words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn of_one_day(title: &[String]) -> bool {
    let digits = |w: &String| w.len() < 3 && w.bytes().all(|b| b.is_ascii_digit());
    let month = |w: &String| MONTHS.iter().any(|m| w.starts_with(m));
    title.iter().any(|w| ONCE.contains(&w.as_str()))
        || title.windows(2).any(|w| digits(&w[0]) && month(&w[1]))
}

fn says_later(title: &[String]) -> bool {
    let version = |w: &String| {
        w.strip_prefix('v')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    title
        .iter()
        .any(|w| LATER.contains(&w.as_str()) || version(w))
}

/// The folder of a path, and the name of its file without the ending, in small
/// letters.
fn place(path: &str) -> (&str, String) {
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", path));
    let name = file.rsplit_once('.').map_or(file, |x| x.0);
    (folder, name.to_lowercase())
}

/// What `text` says of other pages, a line each: `<` and the name of the one
/// that came after it, or `>` and the name of the one it replaces.
pub(crate) fn said(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let low = line.to_lowercase();
        let mut from = 0;
        while let Some(i) = low[from..].find(".md") {
            let end = from + i;
            let name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
            let start = low[..end]
                .char_indices()
                .rev()
                .take_while(|x| name(x.1))
                .last()
                .map_or(end, |x| x.0);
            from = end + 3;
            let sentence = low[..start].rsplit(['.', ';']).next().unwrap_or("");
            let mark = if BY.iter().any(|b| sentence.contains(b)) {
                '<'
            } else if OF.iter().any(|b| sentence.contains(b)) {
                '>'
            } else {
                continue;
            };
            out.extend([mark]);
            out.push_str(&low[start..end]);
            out.push('\n');
        }
    }
    out
}

/// Words with what each counts, in order.
type Vector = Vec<(u32, f32)>;

/// The words, rare ones for more, at length one.
fn at_one(mut v: Vector, rare: &BTreeMap<u32, f32>) -> Vector {
    for (w, n) in &mut v {
        *n = (1.0 + ln_1p(*n - 1.0)) * rare.get(w).copied().unwrap_or(0.0);
    }
    let long = v.iter().fold(0.0, |a, x| a + x.1 * x.1).sqrt().max(1e-9);
    v.iter_mut().for_each(|x| x.1 /= long);
    v
}

fn alike(a: &Vector, b: &Vector) -> f32 {
    let (mut i, mut j, mut all) = (0, 0, 0.0);
    while let (Some(x), Some(y)) = (a.get(i), b.get(j)) {
        if x.0 == y.0 {
            all += x.1 * y.1;
        }
        i += usize::from(x.0 <= y.0);
        j += usize::from(y.0 <= x.0);
    }
    all
}

fn counted(text: &str) -> Vector {
    let mut v = BTreeMap::<u32, f32>::new();
    words::each(text, |w, _, _| *v.entry(w).or_default() += 1.0);
    v.into_iter().collect()
}

/// How alike the texts of two pages are at least when one took the other's
/// place, and how alike texts and titles together where only a word of the
/// later title speaks for it.
const ALIKE: f32 = 0.25;
const ALIKE_BOTH: f32 = 0.2;

/// The pairs, each by the places of the older and the newer page. What a page
/// says of itself counts. Beyond that two pages of one folder have to be alike
/// and not both of one day only, and one has to have changed after the other.
pub(crate) fn replaced(pages: &[Page]) -> Vec<(usize, usize)> {
    let places: Vec<(&str, String)> = pages.iter().map(|p| place(p.path)).collect();
    let mut named: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, p) in places.iter().enumerate() {
        named.entry(&p.1).or_default().push(i);
    }
    let mut out = BTreeSet::new();
    for (i, p) in pages.iter().enumerate() {
        for l in p.links.lines() {
            let Some((mark, name)) = l.split_at_checked(1) else {
                continue;
            };
            // Of several with that name the one beside it, if any is meant.
            let all = named.get(name).map(Vec::as_slice).unwrap_or_default();
            let beside = all.iter().find(|j| places[**j].0 == places[i].0);
            let only = beside.or(all.first().filter(|_| all.len() == 1));
            match only {
                Some(&j) if j != i && mark == "<" => out.insert((i, j)),
                Some(&j) if j != i => out.insert((j, i)),
                _ => false,
            };
        }
    }
    let mut rare = BTreeMap::new();
    for p in pages {
        for (w, _) in p.doc.terms.iter().filter(|t| t.0 & words::WORD != 0) {
            *rare.entry(*w).or_insert(0.0) += 1.0;
        }
    }
    for n in rare.values_mut() {
        *n = ln_1p(pages.len() as f32 / *n);
    }
    let titles: Vec<Vec<String>> = pages.iter().map(|p| low_words(p.title)).collect();
    let has: Vec<BTreeSet<u32>> = pages
        .iter()
        .map(|p| counted(p.title).iter().map(|w| w.0).collect())
        .collect();
    let later: Vec<bool> = titles.iter().map(|t| says_later(t)).collect();
    let once: Vec<bool> = titles.iter().map(|t| of_one_day(t)).collect();
    // How often a word is in the text is the high half of what is kept of it.
    let text = |p: &Page| -> Vector {
        let words = p.doc.terms.iter().filter(|t| t.0 & words::WORD != 0);
        let often = words.map(|t| (t.0, f32::from(t.1 >> 4)));
        often.filter(|x| x.1 > 0.0).collect()
    };
    let bodies: Vec<Vector> = pages.iter().map(|p| at_one(text(p), &rare)).collect();
    let label = |i: usize| at_one(counted(&[pages[i].title, &places[i].1].join(" ")), &rare);
    let mut folders: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, p) in places.iter().enumerate() {
        folders.entry(p.0).or_default().push(i);
    }
    for together in folders.values() {
        for &old in together {
            // What the older title says and the newer may not.
            let own: Vec<(&String, u32)> = titles[old]
                .iter()
                .filter(|w| !words::is_common(w))
                .map(|w| (w, counted(w).first().map_or(0, |x| x.0)))
                .collect();
            for &new in together {
                if pages[old].changed >= pages[new].changed
                    || once[old] && once[new]
                    || out.contains(&(old, new))
                {
                    continue;
                }
                let mut lost = own.iter().filter(|w| !has[new].contains(&w.1)).peekable();
                let longer = has[old].len() > 1 && has[new].len() > has[old].len();
                let added = lost.peek().is_none() && longer;
                // Two that differ by a number stand side by side.
                let by_number =
                    lost.peek().is_some() && lost.all(|w| w.0.bytes().all(|b| b.is_ascii_digit()));
                if !added && (!later[new] || by_number) {
                    continue;
                }
                let near = alike(&bodies[old], &bodies[new]);
                if near >= ALIKE && (added || near * alike(&label(old), &label(new)) > ALIKE_BOTH) {
                    out.insert((old, new));
                }
            }
        }
    }
    out.into_iter().collect()
}

/// The page that stands for the one at `place` now, by `pairs` as [`replaced`]
/// gives them: the last of the line, or itself.
pub(crate) fn newest(pairs: &[(usize, usize)], place: usize) -> usize {
    let mut at = place;
    // Pages that point at each other in a circle end after one round.
    for _ in 0..pairs.len() {
        match pairs.iter().filter(|p| p.0 == at).map(|p| p.1).max() {
            Some(next) if next != place => at = next,
            _ => break,
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Note;

    /// Path, title, text; each changed a day after the one before it.
    fn pairs(pages: &[(&str, &str, &str)]) -> Vec<(usize, usize)> {
        on_days(&(1..).zip(pages.iter().copied()).collect::<Vec<_>>())
    }

    fn on_days(pages: &[(u64, (&str, &str, &str))]) -> Vec<(usize, usize)> {
        let read: Vec<(Doc, String)> = pages
            .iter()
            .map(|(_, (_, headline, body))| {
                let note = Note {
                    number: 1,
                    headline,
                    body,
                    ..Default::default()
                };
                (Doc::of(&note, None), said(body))
            })
            .collect();
        let all: Vec<Page> = pages
            .iter()
            .zip(&read)
            .map(|((changed, (path, title, _)), (doc, links))| Page {
                path,
                title,
                links,
                doc,
                changed: *changed,
            })
            .collect();
        replaced(&all)
    }

    const HOLD: &str = "A seat is held for ten minutes while the passenger pays for the ferry.";

    #[test]
    fn a_page_that_names_the_next_one_is_replaced_by_it() {
        let got = pairs(&[
            (
                "docs/hold.md",
                "Seat hold",
                "Replaced by `docs/hold-2.md`. See also `ports.md`.",
            ),
            ("docs/hold-2.mdc", "Holds", "Ten minutes."),
            (
                "docs/ports.md",
                "Ports",
                "This replaces hold-old.md, not hold.md. Really.",
            ),
            ("docs/old.md", "Old", "superseded by ports.md"),
        ]);
        assert_eq!(got, [(0, 1), (3, 2)]);
    }

    #[test]
    fn of_two_with_one_name_the_one_beside_it_is_meant() {
        let old = ("a/old.md", "Old", "Replaced by new.md");
        let (a, b) = (("a/new.md", "A", "x"), ("b/new.md", "B", "y"));
        assert_eq!(pairs(&[old, b, a]), [(0, 2)]);
        let far = ("c/new.md", "C", "z");
        assert_eq!(pairs(&[old, b, far]), [], "nobody knows which");
        assert_eq!(pairs(&[old, b]), [(0, 1)]);
    }

    #[test]
    fn a_later_page_on_the_same_thing_is_seen_and_a_twin_is_not() {
        let of = |a: &str, b: &str| pairs(&[("r/a.md", a, HOLD), ("r/b.md", b, HOLD)]);
        assert_eq!(of("Seat hold", "Seat hold from October"), [(0, 1)]);
        assert_eq!(of("How we hold a seat", "Seat hold, version 2"), [(0, 1)]);
        for (a, b) in [
            ("Board rev 3", "Board rev 4"),
            ("Deploy to staging", "Deploy to production"),
            ("Meeting on seats", "Meeting on seats, second"),
            ("Talks, 3 March", "Talks, 3 March and 12 May"),
            ("Seats", "Seats and berths"),
        ] {
            assert_eq!(of(a, b), [], "{a} / {b}");
        }
        let dogs = "Dogs may come along on every line.";
        let two = [
            ("r/a.md", "Seat hold", HOLD),
            ("r/b.md", "Seat hold, new", dogs),
        ];
        assert_eq!(pairs(&two), [], "about something else");
        let [a, b] = [
            ("r/a.md", "Seat hold", HOLD),
            ("r/b.md", "Seat hold, new", HOLD),
        ];
        assert_eq!(
            on_days(&[(1, a), (1, b)]),
            [],
            "nobody knows which is newer"
        );
        assert_eq!(on_days(&[(2, a), (1, b)]), []);
        assert_eq!(on_days(&[(1, a), (2, b)]), [(0, 1)]);
        assert_eq!(pairs(&[a, ("s/b.md", b.1, b.2)]), [], "in another folder");
    }

    #[test]
    fn the_last_of_a_line_stands_for_all_of_it() {
        let pairs = [(1, 2), (2, 5), (7, 8), (8, 7)];
        let got = [1, 2, 5, 9].map(|n| newest(&pairs, n));
        assert_eq!(got, [5, 5, 5, 9]);
        assert_eq!(newest(&pairs, 7), 8, "a circle ends");
    }
}
