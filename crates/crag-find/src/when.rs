//! What a question says of time and of place: the days it names or counts back
//! to, and which one of a list it wants.
//!
//! Only the question is read, never a note. The words are English, or a date
//! in figures. A question that names no day gives none, and is then answered as
//! if this did not exist.

/// The first and the last day of a stretch, in days since 1970.
pub type Days = (i64, i64);

const UNITS: [(&str, f32, i64); 4] = [
    // A unit, how many days it has, and by how many days who counts in it errs.
    ("day", 1.0, 1),
    ("week", 7.0, 3),
    ("month", 30.44, 7),
    ("year", 365.25, 30),
];

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

const WEEKDAYS: [&str; 7] = [
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];

const NUMBERS: [&str; 13] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve",
];

const ORDINALS: [&str; 12] = [
    "", "", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "eleventh",
    "twelfth",
];

/// The number of the day `y`-`m`-`d`, or none when there is no such day.
/// (Howard Hinnant's algorithm.)
pub fn day_of(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || d < 1 || d > month_long(y, m) || !(1970..=2200).contains(&y) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The year, the month and the day of day `n`.
pub fn date_of(n: i64) -> (i64, i64, i64) {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, doy - (153 * mp + 2) / 5 + 1)
}

fn month_long(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Which day of the week day `n` is, Monday being 0.
pub fn weekday(n: i64) -> i64 {
    (n + 3).rem_euclid(7)
}

/// A word of the question, in lower case, whether it began with a capital, and
/// where it stands.
struct Word {
    text: String,
    capital: bool,
    from: usize,
    to: usize,
}

fn words(question: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut from = None;
    let ends = std::iter::once((question.len(), ' '));
    for (i, c) in question.char_indices().chain(ends) {
        // `two-week` is two words, `2023-05-20` one.
        let date = from.is_some_and(|f: usize| question.as_bytes()[f].is_ascii_digit());
        if c.is_alphanumeric() || date && (c == '-' || c == '/') {
            from.get_or_insert(i);
        } else if let Some(from) = from.take() {
            let word = &question[from..i];
            out.push(Word {
                text: word.to_lowercase(),
                capital: word.starts_with(char::is_uppercase),
                from,
                to: i,
            });
        }
    }
    out
}

/// How many `w` says, and whether it only says about how many.
fn count(w: &str) -> Option<(i64, bool)> {
    match w {
        "a" | "an" => Some((1, false)),
        "couple" => Some((2, true)),
        "few" | "several" => Some((3, true)),
        _ => NUMBERS
            .iter()
            .position(|n| *n == w)
            .map(|n| n as i64)
            .or_else(|| w.parse().ok().filter(|n| (1..=400).contains(n)))
            .map(|n| (n, false)),
    }
}

/// The unit `w` is, one or many of it.
fn unit(w: &str) -> Option<(f32, i64)> {
    let one = w.strip_suffix('s').unwrap_or(w);
    let found = UNITS.iter().find(|u| u.0 == one)?;
    Some((found.1, found.2))
}

/// `20`, `20th`: a day of the month.
fn of_month(w: &str) -> Option<i64> {
    let n: String = w.chars().take_while(char::is_ascii_digit).collect();
    let rest = &w[n.len()..];
    let day = n.parse().ok().filter(|d| (1..=31).contains(d))?;
    ["", "st", "nd", "rd", "th"].contains(&rest).then_some(day)
}

fn year(w: &str) -> Option<i64> {
    let y = w.parse().ok().filter(|y| (1970..=2200).contains(y))?;
    (w.len() == 4).then_some(y)
}

fn month(w: &str) -> Option<i64> {
    let at = MONTHS.iter().position(|m| {
        *m == w
            || (w.len() == 3 && m.starts_with(w) && *m != "may")
            || (w == "sept" && *m == "september")
    })?;
    Some(at as i64 + 1)
}

/// `2023-05-20` or `2023/5/20`.
fn in_figures(w: &str) -> Option<i64> {
    let by = if w.contains('/') { '/' } else { '-' };
    let mut p = w.split(by).map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    if p.next().is_some() {
        return None;
    }
    day_of(y, m, d)
}

/// What of time begins at word `at` of `all`: its days, and how many words it is.
fn at(all: &[Word], at: usize, today: i64) -> Option<(Days, usize)> {
    let w = |i: usize| all.get(at + i).map_or("", |w| w.text.as_str());
    let before = |back: usize| {
        let i = at.checked_sub(back)?;
        Some(all[i].text.as_str())
    };
    let first = w(0);
    if let Some(day) = in_figures(first) {
        return Some(((day, day), 1));
    }
    match first {
        "yesterday" => {
            let back = i64::from(before(1) == Some("before") && before(2) == Some("day"));
            return Some(((today - 1 - back, today - 1 - back), 1));
        }
        // Not `tonight`: that is still to come.
        "today" => return Some(((today, today), 1)),
        "this" if w(1) == "morning" => return Some(((today, today), 2)),
        _ => {}
    }
    named(all, at, today)
        .or_else(|| ago(&w, today))
        .or_else(|| stretch(&w, today))
        .or_else(|| of_week(&w, today))
}

/// `May 20th, 2023`, `20 May`, `in May`: the last such day or month there was,
/// when no year is said.
fn named(all: &[Word], at: usize, today: i64) -> Option<(Days, usize)> {
    let w = |i: usize| all.get(at + i).map_or("", |w| w.text.as_str());
    let (this_year, ..) = date_of(today);
    let (day, m, mut long, word) = match (of_month(w(0)), w(1)) {
        (Some(d), "of") => (Some(d), month(w(2))?, 3, 2),
        (Some(d), next) => (Some(d), month(next)?, 2, 1),
        _ => {
            let m = month(w(0))?;
            match of_month(w(1)) {
                Some(d) => (Some(d), m, 2, 0),
                None => (None, m, 1, 0),
            }
        }
    };
    let said = year(w(long));
    long += usize::from(said.is_some());
    if let Some(d) = day {
        let of = |y| day_of(y, m, d);
        let found = match said {
            Some(y) => of(y),
            None => of(this_year)
                .filter(|n| *n <= today)
                .or_else(|| of(this_year - 1)),
        };
        return found.map(|n| ((n, n), long));
    }
    // `may` and `march` are words of their own, and so is `mar` or `sun`.
    let word = &all[at + word];
    let led = at.checked_sub(1).map_or("", |i| all[i].text.as_str());
    let leads = [
        "in", "since", "last", "during", "of", "until", "early", "late", "mid",
    ];
    if !word.capital || (said.is_none() && !leads.contains(&led)) {
        return None;
    }
    let y = said.unwrap_or_else(|| match day_of(this_year, m, 1) {
        Some(n) if n <= today => this_year,
        _ => this_year - 1,
    });
    let from = day_of(y, m, 1)?;
    Some(((from, from + month_long(y, m) - 1), long))
}

/// `four weeks ago`, `a couple of days ago`.
fn ago<'a>(w: &impl Fn(usize) -> &'a str, today: i64) -> Option<(Days, usize)> {
    let article = usize::from(w(0) == "a" && count(w(1)).is_some_and(|c| c.1));
    let (n, about) = count(w(article))?;
    let at = article + 1 + usize::from(w(article + 1) == "of");
    let (days, errs) = unit(w(at))?;
    if !matches!(w(at + 1), "ago" | "back" | "earlier") {
        return None;
    }
    let middle = today - (n as f32 * days + 0.5) as i64;
    let errs = errs * if about { 2 } else { 1 };
    Some(((middle - errs, (middle + errs).min(today)), at + 2))
}

/// `the past two months`, `last week`, `this year`.
fn stretch<'a>(w: &impl Fn(usize) -> &'a str, today: i64) -> Option<(Days, usize)> {
    let which = w(0);
    if !matches!(which, "last" | "past" | "previous" | "this") {
        return None;
    }
    if w(1) == "night" && which == "last" {
        return Some(((today - 1, today), 2));
    }
    let monday = today - weekday(today);
    if w(1) == "weekend" {
        // Of one that is going on, or was the last.
        let saturday = monday
            + if weekday(today) >= 5 && which == "this" {
                5
            } else {
                -2
            };
        return Some(((saturday, saturday + 1), 2));
    }
    if let Some((n, _)) = count(w(1)).filter(|_| which != "this") {
        let at = 2 + usize::from(w(2) == "of");
        let (days, errs) = unit(w(at))?;
        let from = today - (n as f32 * days + 0.5) as i64;
        return Some(((from - errs, today), at + 1));
    }
    let (y, m, _) = date_of(today);
    let of = match (which, w(1)) {
        ("past", one) => (
            today - unit(one).filter(|_| !one.ends_with('s'))?.0 as i64,
            today,
        ),
        ("this", "week") => (monday, today),
        ("this", "month") => (day_of(y, m, 1)?, today),
        ("this", "year") => (day_of(y, 1, 1)?, today),
        ("this", _) => return None,
        // Who says it may count from today or by the calendar.
        (_, "week") => (monday - 7, monday - 1),
        (_, "month") => {
            let end = day_of(y, m, 1)? - 1;
            let (y, m, _) = date_of(end);
            (day_of(y, m, 1)?, end)
        }
        (_, "year") => (day_of(y - 1, 1, 1)?, day_of(y - 1, 12, 31)?),
        _ => return None,
    };
    Some((of, 2))
}

/// `last Saturday`, `on Monday`: the last one before today.
fn of_week<'a>(w: &impl Fn(usize) -> &'a str, today: i64) -> Option<(Days, usize)> {
    if !matches!(w(0), "last" | "past" | "on" | "this") {
        return None;
    }
    let day = WEEKDAYS.iter().position(|d| *d == w(1))? as i64;
    let back = (weekday(today) - day - 1).rem_euclid(7) + 1;
    Some(((today - back, today - back), 2))
}

/// What of a question says when: from which word on, how many words, their days,
/// and whether they name them rather than count back.
type Said = (usize, usize, Days, bool);

/// The words of `question`, and what of them says when.
fn all(question: &str, today: i64) -> (Vec<Word>, Vec<Said>) {
    let words = words(question);
    let (mut out, mut i) = (Vec::new(), 0);
    while i < words.len() {
        let Some((days, long)) = at(&words, i, today) else {
            i += 1;
            continue;
        };
        let named = in_figures(&words[i].text).is_some() || named(&words, i, today).is_some();
        out.push((i, long, days, named));
        i += long;
    }
    (words, out)
}

/// The days `question` names or counts back to, when it is asked on day `today`.
///
/// `since` a day is from it on, and `between` two is all that lies between them.
pub fn days(question: &str, today: i64) -> Vec<Days> {
    let (words, found) = all(question, today);
    let mut out: Vec<Days> = Vec::new();
    let mut between = false;
    for (i, _, mut found, _) in found {
        let led = i.checked_sub(1).map_or("", |b| words[b].text.as_str());
        if led == "since" {
            found.1 = today.max(found.0);
        }
        let joins = between && matches!(led, "and" | "to" | "until");
        match out.last_mut().filter(|_| joins) {
            Some(first) => {
                *first = (first.0.min(found.0), first.1.max(found.1));
                between = false;
            }
            None => {
                between = matches!(led, "between" | "from");
                if !out.contains(&found) {
                    out.push(found);
                }
            }
        }
    }
    out
}

/// `question` without the words that count back from the day it is asked on. What
/// was said before counted back from another day, so its `three weeks ago` is not
/// what a question with `four weeks ago` is about. A day that is named stays: it
/// may be written so. When nothing else is asked, the question as it is.
pub fn without(question: &str) -> String {
    // Which words count back does not depend on the day.
    let (words, found) = all(question, 0);
    let (mut out, mut from) = (String::new(), 0);
    for (i, long, _, named) in found {
        if !named {
            out.push_str(&question[from..words[i].from]);
            from = words[i + long - 1].to;
        }
    }
    out.push_str(&question[from..]);
    match crate::words::terms(&out).is_empty() {
        true => question.to_string(),
        false => out,
    }
}

/// Which one of a list `question` wants: the `27th parameter`, `step 7`,
/// `number 12`, `the seventh`. Not the first or the second, which are said of
/// much that is no list.
pub fn place(question: &str) -> Option<u32> {
    let all = words(question);
    let number = |w: &str| w.parse::<u32>().ok().filter(|n| (1..1000).contains(n));
    all.iter().enumerate().find_map(|(i, w)| {
        let w = w.text.as_str();
        let next = all.get(i + 1).map_or("", |w| w.text.as_str());
        let before = i.checked_sub(1).map_or("", |b| all[b].text.as_str());
        let counted = ["st", "nd", "rd", "th"]
            .iter()
            .find_map(|e| w.strip_suffix(e));
        if let Some(n) = counted.and_then(number) {
            // The 27th of May is a day.
            let day = next == "of" || month(next).is_some() || month(before).is_some();
            return (!day).then_some(n);
        }
        let kinds = [
            "step", "number", "item", "point", "no", "rule", "option", "question", "tip", "task",
        ];
        if kinds.contains(&w) {
            return number(next);
        }
        let named = ORDINALS.iter().position(|o| !o.is_empty() && *o == w)?;
        Some(named as u32 + 1)
    })
}

/// Where in `text` the line begins that is number `n` of a list: `27. Sound`,
/// `**27)** Sound`, `Step 27: sound`. The one before or the one after has to be
/// there too, or it is no list.
pub fn item(text: &str, n: u32) -> Option<usize> {
    let mut lines = Vec::new();
    let mut from = 0;
    for line in text.split_inclusive('\n') {
        if let Some(k) = numbered(line) {
            lines.push((k, from));
        }
        from += line.len();
    }
    let i = lines.iter().position(|l| l.0 == n)?;
    let beside = |j: Option<usize>, k: u32| j.and_then(|j| lines.get(j)).is_some_and(|l| l.0 == k);
    let list = beside(i.checked_sub(1), n - 1) || beside(Some(i + 1), n + 1);
    list.then_some(lines[i].1)
}

/// The number a line of a list begins with.
fn numbered(line: &str) -> Option<u32> {
    let marks = |c: char| !c.is_alphanumeric();
    let mut line = line.trim_start_matches(marks);
    // One word may lead it: `Step 7`, `Day 3`.
    if line.starts_with(char::is_alphabetic) {
        let (word, rest) = line.split_once(' ')?;
        if !word.chars().all(char::is_alphabetic) || word.len() > 12 {
            return None;
        }
        line = rest;
    }
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let after = line[digits..].chars().next()?;
    if !matches!(after, '.' | ')' | ':' | '*' | '-') {
        return None;
    }
    // `3.5 litres` is no third line.
    let more = line[digits + 1..].starts_with(|c: char| c.is_ascii_digit());
    line[..digits].parse().ok().filter(|_| !more)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Tuesday.
    const TODAY: (i64, i64, i64) = (2023, 3, 28);

    fn dates(question: &str) -> Vec<String> {
        let say = |n| {
            let (y, m, d) = date_of(n);
            format!("{y}-{m:02}-{d:02}")
        };
        let today = day_of(TODAY.0, TODAY.1, TODAY.2).unwrap();
        days(question, today)
            .into_iter()
            .map(|(a, b)| match a == b {
                true => say(a),
                false => format!("{} {}", say(a), say(b)),
            })
            .collect()
    }

    #[test]
    fn a_day_has_one_number_and_one_date() {
        assert_eq!(day_of(1970, 1, 1), Some(0));
        assert_eq!(day_of(2023, 2, 29), None);
        assert_eq!(day_of(2023, 13, 1), None);
        assert_eq!(weekday(0), 3, "a Thursday");
        for n in (0..60_000).step_by(17) {
            let (y, m, d) = date_of(n);
            assert_eq!(day_of(y, m, d), Some(n));
        }
    }

    #[test]
    fn a_question_that_counts_back_means_the_days_around() {
        for (question, want) in [
            (
                "What did I mention four weeks ago?",
                "2023-02-25 2023-03-03",
            ),
            ("who called 10 days ago", "2023-03-17 2023-03-19"),
            ("a couple of days ago we chose one", "2023-03-24 2023-03-28"),
            ("what broke a week ago", "2023-03-18 2023-03-24"),
            ("a month ago", "2023-02-19 2023-03-05"),
            ("what did we decide yesterday?", "2023-03-27"),
            ("the day before yesterday", "2023-03-26"),
            ("what have you done today", "2023-03-28"),
            ("what did we decide last Tuesday?", "2023-03-21"),
            ("who came on Saturday", "2023-03-25"),
            ("last weekend", "2023-03-25 2023-03-26"),
            ("last week", "2023-03-20 2023-03-26"),
            ("last month", "2023-02-01 2023-02-28"),
            ("the deploys of this week", "2023-03-27 2023-03-28"),
            ("in the past two months", "2023-01-19 2023-03-28"),
            ("the last 3 days", "2023-03-24 2023-03-28"),
            ("in the past month", "2023-02-26 2023-03-28"),
            ("last year", "2022-01-01 2022-12-31"),
        ] {
            assert_eq!(dates(question), [want], "{question}");
        }
    }

    #[test]
    fn a_question_that_names_a_day_or_a_month_means_the_last_there_was() {
        for (question, want) in [
            ("what was said on 2023-02-14?", "2023-02-14"),
            ("on 2023/2/14", "2023-02-14"),
            ("on March 3rd", "2023-03-03"),
            ("on Dec 24", "2022-12-24"),
            ("the 24th of December, 2021", "2021-12-24"),
            ("5 May 2022", "2022-05-05"),
            ("in May", "2022-05-01 2022-05-31"),
            ("in January 2023", "2023-01-01 2023-01-31"),
            ("since February", "2023-02-01 2023-03-28"),
            ("between January 3 and February 5", "2023-01-03 2023-02-05"),
            ("from March 1 to March 9", "2023-03-01 2023-03-09"),
        ] {
            assert_eq!(dates(question), [want], "{question}");
        }
    }

    #[test]
    fn what_only_counts_back_is_not_looked_for() {
        for (question, left) in [
            (
                "What deal did I mention four weeks ago?",
                "What deal did I mention ?",
            ),
            ("Yesterday's port, é", "'s port, é"),
            ("the port on 2023-02-14", "the port on 2023-02-14"),
            ("the port in May", "the port in May"),
            ("yesterday", "yesterday"),
            ("no day", "no day"),
            ("", ""),
        ] {
            assert_eq!(without(question), left);
        }
    }

    #[test]
    fn a_question_that_says_nothing_of_a_day_names_none() {
        for question in [
            "",
            "how many weeks ago did I start?",
            "may I march on",
            "In what order did I visit them",
            "how many days are between the two?",
            "where does she go every Saturday or on Saturdays",
            "next Friday",
            "what shall I watch tonight or this evening",
            "the last time it broke",
            "version 1.2.3-4 of 10/20",
            "a week of rest",
            "the last one",
            "mar the sun",
        ] {
            assert_eq!(dates(question), [""; 0], "{question}");
        }
    }

    #[test]
    fn a_place_in_a_list_is_known_in_the_question_and_in_the_text() {
        assert_eq!(place("what was the 27th parameter on that list?"), Some(27));
        assert_eq!(place("Remind me of step 7 of the plan"), Some(7));
        assert_eq!(place("and the third?"), Some(3));
        for none in [
            "my first client",
            "on May 27th",
            "the 27th of May",
            "27 of them",
            "a step up",
        ] {
            assert_eq!(place(none), None, "{none}");
        }
        let list: String = (1..=30).map(|n| format!("{n}. thing {n}\n")).collect();
        let text = format!("Here are 30:\n{list}");
        let at = item(&text, 27).unwrap();
        assert!(text[at..].starts_with("27. thing 27"));
        assert_eq!(item(&text, 31), None);
        assert_eq!(item("It took 27. No more.", 27), None);
        assert_eq!(item("27. alone", 27), None, "no list");
        let plan = "**Step 1:** cut\n**Step 2:** glue\n- 3.5 litres";
        assert!(plan[item(plan, 2).unwrap()..].starts_with("**Step 2"));
        assert_eq!(item(plan, 3), None);
        assert_eq!(item("", 1), None);
    }
}
