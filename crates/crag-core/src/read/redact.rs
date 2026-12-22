//! The one exception to "crag judges nothing": a security
//! boundary, not an epistemic one.
//!
//! A check that reads a config file can trivially pull a live credential into
//! its reply, and a reply lands in the ledger verbatim. When the scanner
//! recognises a credential shape the WHOLE fragment is replaced — redacting in
//! place would leave the surrounding shape, and the shape is often enough.

/// Characters persisted per reply after scrubbing.
pub const REPLY_CAP: usize = 2000;

/// Whether a text holds a thing.
type Holds = fn(&str) -> bool;

/// Live CREDENTIAL VALUES, not command shapes: each by its name, and whether a text
/// holds one. The failure mode being guarded is a live credential landing in the
/// corpus, not a mention of the word "password". Written out, since a library that
/// reads patterns would be a tenth of the program; the tests hold each to its pattern.
const SHAPES: [(&str, Holds); 11] = [
    ("aws_access_key", |text| {
        let upper = |c: &char| c.is_ascii_uppercase() || c.is_ascii_digit();
        after(text, &["AKIA"], |rest| {
            let n = rest.chars().take_while(upper).count();
            n == 16 && !is_word(rest.chars().nth(16))
        })
    }),
    ("stripe_live_key", |text| {
        after(text, &["sk_live_"], |rest| token(rest, 16, "", ""))
    }),
    ("stripe_live_key_alt", |text| {
        after(text, &["pk_live_"], |rest| token(rest, 16, "", ""))
    }),
    ("github_pat", |text| {
        let opens = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"];
        after(text, &opens, |rest| token(rest, 20, "", ""))
    }),
    ("github_fine_grained_pat", |text| {
        after(text, &["github_pat_"], |rest| token(rest, 20, "_", ""))
    }),
    ("private_key_block", is_private_key),
    ("generic_password_assign", is_password),
    ("slack_token", |text| {
        let opens = ["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"];
        after(text, &opens, |rest| token(rest, 10, "-", ""))
    }),
    ("bearer_token_inline", |text| {
        after(text, &["Bearer"], |rest| {
            let value = rest.trim_start();
            value.len() < rest.len() && token(value, 20, "._~+/-", "=")
        })
    }),
    ("openai_key", |text| {
        after(text, &["sk-"], |rest| token(rest, 20, "", ""))
    }),
    ("anthropic_key", |text| {
        after(text, &["sk-ant-"], |rest| token(rest, 20, "_-", ""))
    }),
];

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Whether what follows one of `opens`, where a word begins with it, is as asked.
fn after(text: &str, opens: &[&str], follows: impl Fn(&str) -> bool) -> bool {
    opens.iter().any(|open| {
        text.match_indices(open).any(|(at, _)| {
            let begins = !is_word(text[..at].chars().next_back());
            begins && follows(&text[at + open.len()..])
        })
    })
}

/// Whether `text` opens with `least` or more ASCII letters, digits and characters
/// of `also`, and then any of `padding`, up to where a word begins or ends.
fn token(text: &str, least: usize, also: &str, padding: &str) -> bool {
    let (mut n, mut last, mut padded) = (0, None, false);
    for c in text.chars().map(Some).chain([None]) {
        if n >= least && is_word(last) != is_word(c) {
            return true;
        }
        match c {
            Some(c) if !padded && (c.is_ascii_alphanumeric() || also.contains(c)) => n += 1,
            Some(c) if n >= least && padding.contains(c) => padded = true,
            _ => return false,
        }
        last = c;
    }
    false
}

/// `-----BEGIN RSA PRIVATE KEY-----`, of any kind.
fn is_private_key(text: &str) -> bool {
    text.match_indices("-----BEGIN ").any(|(at, open)| {
        let kind = &text[at + open.len()..];
        let end = kind.find(|c: char| !c.is_ascii_uppercase() && c != ' ');
        let (kind, rest) = kind.split_at(end.unwrap_or(kind.len()));
        kind.ends_with("PRIVATE KEY") && rest.starts_with("-----")
    })
}

/// `password = ` in any case, and a value of six characters or more.
fn is_password(text: &str) -> bool {
    // The long s is an s to whoever ignores case.
    let same = |c: char, of: char| c.eq_ignore_ascii_case(&of) || (of == 's' && c == '\u{17f}');
    let mut before = None;
    text.char_indices().any(|(at, c)| {
        let begins = same(c, 'p') && !is_word(before);
        before = Some(c);
        let mut rest = text[at..].chars();
        let named = begins
            && "password"
                .chars()
                .all(|of| rest.next().is_some_and(|c| same(c, of)));
        let value = named.then(|| rest.as_str().trim_start().strip_prefix('='));
        value.flatten().is_some_and(|value| {
            let value = value.trim_start().chars();
            value.take_while(|c| !c.is_whitespace()).nth(5).is_some()
        })
    })
}

/// What a text has to hold for one of the shapes to be in it. Next to no text
/// does, and this is one look at each of its bytes.
const SIGNS: [&str; 13] = [
    "AKIA",
    "sk_live_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "PRIVATE KEY-----",
    "xox",
    "Bearer",
    "sk-",
];

/// Whether `text` holds one of [`SIGNS`], or the word `password` in any case, in
/// one pass over its bytes.
fn may_hold_a_secret(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(i, b)| match b {
        b'A' | b's' | b'p' | b'P' | b'g' | b'x' | b'B' => {
            let rest = &bytes[i..];
            let word = rest.get(..8);
            SIGNS.iter().any(|s| rest.starts_with(s.as_bytes()))
                || word.is_some_and(|w| w.eq_ignore_ascii_case(b"password"))
        }
        // The long s, which a pattern that ignores case takes for an s.
        0xC5 => bytes.get(i + 1) == Some(&0xBF),
        _ => false,
    })
}

/// The matched pattern name if `content` looks like it embeds a live
/// credential, else `None`.
pub fn scan_content_secrets(content: &str) -> Option<&'static str> {
    if !may_hold_a_secret(content) {
        return None;
    }
    let held = SHAPES.iter().find(|(_, holds)| holds(content));
    held.map(|(name, _)| *name)
}

/// Cap and secret-scan text before it is persisted as a reply.
pub fn scrub(text: &str) -> String {
    scrub_capped(text, REPLY_CAP)
}

pub fn scrub_capped(text: &str, cap: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    if let Some(hit) = scan_content_secrets(text) {
        return format!("[redacted: reply matched {hit}]");
    }
    let t = text.trim();
    // The cap counts CHARACTERS, not bytes: a reply is text that a human reads
    // in a diff, and slicing mid-codepoint would both panic and lie about the
    // overflow count.
    let char_count = t.chars().count();
    if char_count > cap {
        let head: String = t.chars().take(cap).collect();
        format!("{head}… (+{} chars)", char_count - cap)
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recognised_credential_replaces_the_whole_fragment() {
        let reply = scrub("host=db\nAKIAIOSFODNN7EXAMPLE\nport=5432");
        assert_eq!(reply, "[redacted: reply matched aws_access_key]");
        // The surrounding shape is gone too, deliberately.
        assert!(!reply.contains("5432"));
    }

    #[test]
    fn ordinary_text_survives_verbatim_except_for_trim() {
        assert_eq!(scrub("  a\nb  "), "a\nb");
        assert_eq!(scrub(""), "");
    }

    #[test]
    fn the_cap_counts_characters_not_bytes() {
        // Multi-byte characters must not panic the slice or miscount the
        // overflow. 10 chars of 3 bytes each, capped at 4.
        let text = "日".repeat(10);
        assert_eq!(
            scrub_capped(&text, 4),
            format!("{}… (+6 chars)", "日".repeat(4))
        );
    }

    /// The pattern each shape stands for, in their order.
    const PATTERNS: [&str; 11] = [
        r"\bAKIA[0-9A-Z]{16}\b",
        r"\bsk_live_[0-9a-zA-Z]{16,}\b",
        r"\bpk_live_[0-9a-zA-Z]{16,}\b",
        r"\bgh[pousr]_[0-9A-Za-z]{20,}\b",
        r"\bgithub_pat_[0-9A-Za-z_]{20,}\b",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"(?i)\bpassword\s*=\s*['\x22]?\S{6,}",
        r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b",
        r"\bBearer\s+[A-Za-z0-9._~+/-]{20,}=*\b",
        r"\bsk-[A-Za-z0-9]{20,}\b",
        r"\bsk-ant-[A-Za-z0-9_-]{20,}\b",
    ];

    #[test]
    fn a_shape_is_in_every_text_its_pattern_matches_and_in_no_other() {
        let patterns = PATTERNS.map(|p| regex::Regex::new(p).unwrap());
        // Texts of pieces that make a shape, break it, or stand around it.
        let pieces = [
            "AKIA",
            "sk_live_",
            "pk_live_",
            "ghp_",
            "ghs_",
            "github_pat_",
            "-----BEGIN ",
            "RSA ",
            "PRIVATE KEY",
            "-----",
            "password",
            "PASSWORD",
            "pa\u{17f}sword",
            "=",
            " = ",
            "'",
            "\t",
            "xoxb-",
            "xoxq-",
            "Bearer",
            "bearer",
            " ",
            "\n",
            "sk-",
            "sk-ant-",
            "0123456789",
            "ABCDEFGH",
            "abcdefgh",
            "abcdef",
            "x",
            "Z",
            "_",
            "-",
            ".",
            "é",
            "日",
            "\u{a0}",
        ];
        let mut seed = 7u64;
        let mut next = |most: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % most as u64) as usize
        };
        let mut held = [0; 11];
        for _ in 0..150_000 {
            let text: String = (0..1 + next(8))
                .map(|_| pieces[next(pieces.len())])
                .collect();
            for (i, ((name, holds), pattern)) in SHAPES.iter().zip(&patterns).enumerate() {
                assert_eq!(holds(&text), pattern.is_match(&text), "{name}: {text:?}");
                held[i] += usize::from(holds(&text));
            }
            let first = patterns.iter().position(|p| p.is_match(&text));
            assert_eq!(
                scan_content_secrets(&text),
                first.map(|i| SHAPES[i].0),
                "{text:?}"
            );
        }
        assert!(held.iter().all(|n| *n > 0), "each was met: {held:?}");
    }

    #[test]
    fn each_shape_fires() {
        for probe in [
            "AKIAIOSFODNN7EXAMPLE",
            "sk_live_0123456789abcdefgh",
            "pk_live_0123456789abcdefgh",
            "ghp_0123456789abcdefghijk",
            "github_pat_0123456789abcdefghijk",
            "-----BEGIN RSA PRIVATE KEY-----",
            "password = 'hunter22'",
            "xoxb-0123456789abc",
            "Bearer abcdefghijklmnopqrstuvwxyz",
            "sk-0123456789abcdefghijk",
            "sk-ant-0123456789abcdefghijk",
        ] {
            assert!(scan_content_secrets(probe).is_some(), "missed: {probe}");
        }
    }

    #[test]
    fn a_text_that_is_passed_over_holds_no_shape() {
        for text in [
            "plain words, a path src/main.rs and a price of 5",
            "akia AKI ghp gh_ github pat private key bearer xo sk pass word",
            "日本語 é ü ş",
            "",
        ] {
            assert!(!may_hold_a_secret(text), "{text}");
            assert!(!SHAPES.iter().any(|(_, holds)| holds(text)));
        }
        for text in ["x PaSsWoRd=hunter22", "pa\u{17f}\u{17f}word = hunter22"] {
            let found = scan_content_secrets(text);
            assert_eq!(found, Some("generic_password_assign"), "{text}");
        }
    }

    #[test]
    fn the_scanner_is_not_a_word_filter() {
        // "password" as prose is not a credential. Guarding the value, not the
        // vocabulary — a check whose reply merely discusses auth must survive.
        assert!(scan_content_secrets("the password is rotated quarterly").is_none());
    }
}
