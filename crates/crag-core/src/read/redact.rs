//! The one exception to "crag judges nothing": a security
//! boundary, not an epistemic one.
//!
//! A check that reads a config file can trivially pull a live credential into
//! its reply, and a reply lands in the ledger verbatim. When the scanner
//! recognises a credential shape the WHOLE fragment is replaced — redacting in
//! place would leave the surrounding shape, and the shape is often enough.

use regex::Regex;
use std::sync::OnceLock;

/// Characters persisted per reply after scrubbing.
pub const REPLY_CAP: usize = 2000;

/// Live CREDENTIAL VALUES, not command shapes. The failure mode being guarded
/// is a live credential landing in the corpus, not a mention of the word
/// "password".
fn patterns() -> &'static [(&'static str, Regex)] {
    static PATTERNS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            ("aws_access_key", r"\bAKIA[0-9A-Z]{16}\b"),
            ("stripe_live_key", r"\bsk_live_[0-9a-zA-Z]{16,}\b"),
            ("stripe_live_key_alt", r"\bpk_live_[0-9a-zA-Z]{16,}\b"),
            ("github_pat", r"\bgh[pousr]_[0-9A-Za-z]{20,}\b"),
            (
                "github_fine_grained_pat",
                r"\bgithub_pat_[0-9A-Za-z_]{20,}\b",
            ),
            ("private_key_block", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
            (
                "generic_password_assign",
                r"(?i)\bpassword\s*=\s*['\x22]?\S{6,}",
            ),
            ("slack_token", r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b"),
            (
                "bearer_token_inline",
                r"\bBearer\s+[A-Za-z0-9._~+/-]{20,}=*\b",
            ),
            ("openai_key", r"\bsk-[A-Za-z0-9]{20,}\b"),
            ("anthropic_key", r"\bsk-ant-[A-Za-z0-9_-]{20,}\b"),
        ]
        .into_iter()
        // A malformed pattern drops out rather than panicking at startup: this
        // is a guard, and a guard that cannot load must not take the process
        // with it. The set is static and tested, so this never fires in
        // practice.
        .filter_map(|(name, src)| Regex::new(src).ok().map(|rx| (name, rx)))
        .collect()
    })
}

/// What a text has to hold for one of [`patterns`] to match it. Making the
/// patterns costs more than everything else a hook does, and next to no text
/// needs them.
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
    patterns()
        .iter()
        .find(|(_, rx)| rx.is_match(content))
        .map(|(name, _)| *name)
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

    #[test]
    fn each_pattern_is_loadable_and_fires() {
        // A typo'd regex would silently drop out of the set, so assert the
        // whole set loaded and that a representative of each shape matches.
        assert_eq!(patterns().len(), 11);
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
    fn a_text_that_is_passed_over_matches_no_pattern() {
        for text in [
            "plain words, a path src/main.rs and a price of 5",
            "akia AKI ghp gh_ github pat private key bearer xo sk pass word",
            "日本語 é ü ş",
            "",
        ] {
            assert!(!may_hold_a_secret(text), "{text}");
            assert!(!patterns().iter().any(|(_, rx)| rx.is_match(text)));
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
