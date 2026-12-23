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

/// The matched pattern name if `content` looks like it embeds a live
/// credential, else `None`.
pub fn scan_content_secrets(content: &str) -> Option<&'static str> {
    if content.is_empty() {
        return None;
    }
    patterns()
        .iter()
        .find(|(_, rx)| rx.is_match(content))
        .map(|(name, _)| *name)
}

/// Replaces everything in the text of a note that looks like a key or a password with
/// `[redacted: <kind>]`, and names the kinds. A note is often one line that says where a key
/// is used, so only the value goes, and of a private key all of it to its end.
///
/// This runs before a note is signed: nobody can take it out of the words afterwards.
pub fn hide(text: &str) -> (String, Vec<&'static str>) {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    let block = BLOCK.get_or_init(|| {
        Regex::new(
            r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
        )
        .expect("it is tested")
    });
    let mut found = Vec::new();
    let mut out = text.to_string();
    let block = std::iter::once(("private_key_block", block));
    let all = patterns().iter().map(|(name, rx)| (*name, rx));
    for (name, rx) in block.chain(all) {
        if rx.is_match(&out) {
            out = rx
                .replace_all(&out, format!("[redacted: {name}]"))
                .into_owned();
            found.push(name);
        }
    }
    (out, found)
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
    fn a_note_keeps_everything_but_the_value() {
        let (text, found) = hide(
            "Checkout needs the live key sk_live_0123456789abcdefgh on the server.\n\
             password = blue-lobster-42\nIt is in the vault.",
        );
        assert_eq!(
            text,
            "Checkout needs the live key [redacted: stripe_live_key] on the server.\n\
             [redacted: generic_password_assign]\nIt is in the vault."
        );
        assert_eq!(found, ["stripe_live_key", "generic_password_assign"]);
        let [first, last] = ["BEGIN", "END"].map(|at| format!("-----{at} RSA PRIVATE KEY-----"));
        for end in [format!("{last}\nand more"), String::new()] {
            let key = format!("{first}\nMIIEpAIBAAKC\nq83vEjRW\n");
            let (text, found) = hide(&format!("the key:\n{key}{end}"));
            let rest = if end.is_empty() { "" } else { "\nand more" };
            assert_eq!(
                text,
                format!("the key:\n[redacted: private_key_block]{rest}")
            );
            assert_eq!(found, ["private_key_block"]);
        }
        let plain = "the password is rotated quarterly";
        assert_eq!(hide(plain), (plain.to_string(), vec![]));
        // What was replaced once is not taken for another one.
        let again = hide("password = blue-lobster-42").0;
        assert_eq!(hide(&again), (again.clone(), vec![]));
    }

    #[test]
    fn the_scanner_is_not_a_word_filter() {
        // "password" as prose is not a credential. Guarding the value, not the
        // vocabulary — a check whose reply merely discusses auth must survive.
        assert!(scan_content_secrets("the password is rotated quarterly").is_none());
    }
}
