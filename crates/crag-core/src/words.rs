//! The few ways crag spells things in a sentence: a count, a quoted story,
//! a clipped line.

/// `n` and a noun, the noun plural unless `n` is one: `1 file`, `4 files`,
/// `2 repositories`. The one way crag counts anything in a sentence.
pub fn plural(n: usize, singular: &str) -> String {
    if n == 1 {
        return format!("1 {singular}");
    }
    let consonant_y = singular.ends_with('y')
        && !singular.ends_with("ay")
        && !singular.ends_with("ey")
        && !singular.ends_with("oy");
    let word = if consonant_y {
        format!("{}ies", &singular[..singular.len() - 1])
    } else if ["s", "x", "ch", "sh"].iter().any(|e| singular.ends_with(e)) {
        format!("{singular}es")
    } else {
        format!("{singular}s")
    };
    format!("{n} {word}")
}

/// `"text"`, with any quote inside it escaped, on one line.
pub fn quote(text: &str) -> String {
    format!("\"{}\"", one_line(text).replace('"', "\\\""))
}

/// `text` on one line: every run of whitespace one space.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a note says, for a line that quotes it: its headline, then `story`. A
/// story may open with when it is needed, and one cut there would not say what
/// it held; a headline may say too little by itself.
pub fn headed(headline: Option<&str>, story: &str) -> String {
    match headline.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => format!("{}. {story}", h.trim_end_matches('.')),
        None => story.to_string(),
    }
}

/// At most `n` characters of `text`, on one line, with `...` when cut.
pub fn clip(text: &str, n: usize) -> String {
    let flat = one_line(text);
    if flat.chars().count() <= n {
        return flat;
    }
    let cut: String = flat.chars().take(n.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}
