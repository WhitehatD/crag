//! What a `.gitignore` leaves out, for a folder git cannot be asked about: it is no
//! repository, or there is no git on this computer.

/// The lines of the `.gitignore` files from the top of a folder down to where one
/// stands. Of all that fit a path the last one decides, as in git.
#[derive(Debug, Clone, Default)]
pub(super) struct Ignored {
    lines: Vec<Line>,
}

#[derive(Debug, Clone)]
struct Line {
    /// The folder the file with this line is in, under the top and with a slash at its
    /// end; empty for the top.
    base: String,
    pattern: String,
    /// `!`: what fits is not left out after all.
    but: bool,
    folders_only: bool,
    /// Whether it is compared with the whole path from `base` on, and not with a name
    /// in any folder below.
    whole: bool,
}

impl Ignored {
    /// The same with the lines of the `.gitignore` in the folder `base`.
    pub(super) fn with(&self, base: &str, text: &str) -> Ignored {
        let mut out = self.clone();
        for line in text.lines() {
            let line = line.trim_end();
            // One with very many stars takes for ever to compare.
            let stars = line.bytes().filter(|b| *b == b'*').count();
            if line.is_empty() || line.starts_with('#') || stars > 8 {
                continue;
            }
            let (but, line) = match line.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            let (folders_only, line) = match line.strip_suffix('/') {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            out.lines.push(Line {
                base: base.to_string(),
                pattern: line.trim_start_matches('/').to_string(),
                but,
                folders_only,
                whole: line.contains('/'),
            });
        }
        out
    }

    /// Whether what is at `path`, under the top, is left out. What is above it was
    /// asked about before.
    pub(super) fn has(&self, path: &str, is_folder: bool) -> bool {
        let fits = |line: &&Line| {
            let Some(below) = path.strip_prefix(&line.base) else {
                return false;
            };
            let name = below.rsplit('/').next().unwrap_or(below);
            let of = if line.whole { below } else { name };
            (is_folder || !line.folders_only) && fits(line.pattern.as_bytes(), of.as_bytes())
        };
        self.lines.iter().rev().find(fits).is_some_and(|l| !l.but)
    }
}

/// Whether `text` is what `pattern` says: `*` and `?` stop at a slash, `**` does not,
/// and `[a-z]` is one letter of several.
fn fits(pattern: &[u8], text: &[u8]) -> bool {
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*', b'/', rest @ ..] => {
            let below = |i: &usize| *i == 0 || text[i - 1] == b'/';
            (0..=text.len())
                .filter(below)
                .any(|i| fits(rest, &text[i..]))
        }
        [b'*', b'*', rest @ ..] => (0..=text.len()).any(|i| fits(rest, &text[i..])),
        [b'*', rest @ ..] => {
            let end = text.iter().position(|b| *b == b'/').unwrap_or(text.len());
            (0..=end).any(|i| fits(rest, &text[i..]))
        }
        [b'?', rest @ ..] => {
            matches!(text, [one, after @ ..] if *one != b'/' && fits(rest, after))
        }
        [b'[', rest @ ..] => {
            let (Some(end), [one, after @ ..]) =
                (rest.iter().skip(1).position(|b| *b == b']'), text)
            else {
                return false;
            };
            let (class, rest) = (&rest[..=end], &rest[end + 2..]);
            let (not, class) = match class {
                [b'!' | b'^', class @ ..] => (true, class),
                class => (false, class),
            };
            let mut is_in = false;
            let mut i = 0;
            while i < class.len() {
                if let Some([from, b'-', to]) = class.get(i..i + 3) {
                    is_in |= from <= one && one <= to;
                    i += 3;
                } else {
                    is_in |= class[i] == *one;
                    i += 1;
                }
            }
            is_in != not && *one != b'/' && fits(rest, after)
        }
        [b'\\', one, rest @ ..] | [one, rest @ ..] => {
            matches!(text, [first, after @ ..] if first == one && fits(rest, after))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_that_fits_decides() {
        let top = Ignored::default().with(
            "",
            "# notes\n*.tmp.md\n/drafts/\nbuild/\ndocs/**/old\n!keep.tmp.md\nsecret-?.md\n[ab]*.md\n",
        );
        for (path, is_folder, is_out) in [
            ("a.tmp.md", false, true),
            ("deep/down/x.tmp.md", false, true),
            ("keep.tmp.md", false, false),
            ("drafts", true, true),
            ("drafts", false, false),
            ("docs/drafts", true, false),
            ("docs/build", true, true),
            ("docs/a/b/old", true, true),
            ("docs/old", true, true),
            ("secret-1.md", false, true),
            ("secret-12.md", false, false),
            ("deep/b.md", false, true),
            ("c.md", false, false),
        ] {
            assert_eq!(top.has(path, is_folder), is_out, "{path}");
        }
        let below = top.with("docs/", "!b.md\n/only.md\n");
        assert!(!below.has("docs/b.md", false) && below.has("b.md", false));
        assert!(below.has("docs/only.md", false) && !below.has("docs/x/only.md", false));
        for odd in ["[", "[]", "\\", "**", "[a-", "!", "/", "[!]"] {
            Ignored::default().with("", odd).has("a/b.md", false);
        }
    }
}
