//! Authoring a check.
//!
//! A rejected check is a rejected check, nothing more. It never costs the note
//! it was attached to — capture is sacred, and a memory that refuses to save
//! because one of its questions was malformed is a memory that teaches you not
//! to save.
//!
//! Two identities are stamped here and neither is ever recomputed:
//!
//! * `proposition_fp` names the QUESTION. Normalisation is deliberately shallow
//!   — casefold and whitespace only — because two claims that differ by a word
//!   are different propositions, and noticing that one was substituted for
//!   another is the entire point.
//! * `substrate_fp` names WHAT THE ANSWER RESTS ON, which is what the read
//!   surface gate compares against later.

use crate::identity;
use crate::spec::{Kind, Spec};
use std::path::{Path, PathBuf};

/// The verdict on one authored spec.
pub struct Authored {
    pub normalized: serde_json::Value,
    pub substrate_fp: String,
    pub reads: Vec<String>,
    pub host_scope: HostScope,
    pub advisories: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostScope {
    Portable,
    /// A check naming a device-absolute path is exactly right HERE and
    /// meaningless elsewhere. Scoping it is not a rejection — it makes the
    /// check answer `not on this machine` on other hosts instead of making a
    /// false claim there.
    Device(String),
}

impl HostScope {
    pub fn as_str(&self) -> String {
        match self {
            HostScope::Portable => "portable".into(),
            HostScope::Device(id) => format!("device:{id}"),
        }
    }
}

/// Stable identity for a proposition — CASE-FOLD, collapse whitespace, sha256,
/// first 32 hex characters.
///
/// Case folding, not lowercasing. The two differ on 297 code points — `ß`
/// folds to `ss`, `µ` (MICRO SIGN, as in `200µs`) to `μ`, Greek final sigma to
/// `σ`, the `ﬁ`/`ﬂ` ligatures apart — and lowercasing instead would give this
/// engine a different fingerprint from the one already stored for any claim
/// carrying German, Greek or typographic text. Every check written about such a
/// claim would silently detach from its own history: the fingerprint would
/// still be internally consistent, and still wrong.
pub fn proposition_fp(claim: &str) -> String {
    let mut norm = String::with_capacity(claim.len());
    let mut in_space = false;
    for c in claim.trim().chars() {
        if c.is_whitespace() {
            in_space = true;
        } else {
            if in_space && !norm.is_empty() {
                norm.push(' ');
            }
            in_space = false;
            norm.push_str(&caseless::default_case_fold_str(
                c.encode_utf8(&mut [0u8; 4]),
            ));
        }
    }
    hex(&sha256(norm.as_bytes()))[..32].to_string()
}

/// True when a path only means something on THIS machine.
pub fn is_device_path(p: &str) -> bool {
    if p.is_empty() {
        return false;
    }
    let b = p.as_bytes();
    let drive = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/');
    let user_home = ["/home", "/Users", "/root"]
        .iter()
        .any(|pre| p == *pre || p.starts_with(&format!("{pre}/")));
    drive || user_home || p.starts_with("\\\\")
}

pub fn is_device_host(h: &str) -> bool {
    let h = h.trim().to_ascii_lowercase();
    let h = h.trim_start_matches('[').trim_end_matches(']');
    if h == "localhost" || h == "::1" {
        return true;
    }
    let octets: Vec<&str> = h.split('.').collect();
    if octets.len() != 4 || !octets.iter().all(|o| o.parse::<u8>().is_ok()) {
        return false;
    }
    let (a, b) = (
        octets[0].parse::<u8>().unwrap(),
        octets[1].parse::<u8>().unwrap(),
    );
    a == 127 || a == 10 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b))
}

/// The read surface for the five kinds crag reads itself, derived from the
/// spec — exactly what the reader will open.
///
/// `session` reads the tool log and nothing else: its surface is the fixed
/// name [`crate::read::tool_log::SURFACE`], never a file, so no edit and no commit
/// selects it — it is asked only at session start.
///
/// `None` for `command_output` and `judged`: crag cannot ask either, so there
/// is nothing to derive a surface FROM and it must be declared. The gate that
/// decides when those are asked again has nothing else to compare.
pub fn derive_reads(kind: Kind, spec: &Spec) -> Option<Vec<String>> {
    Some(match kind {
        Kind::Path | Kind::FileContains | Kind::ConfigKey => vec![spec.str("path")?.to_string()],
        Kind::Port => vec![format!(
            "{}:{}",
            spec.str("host")?,
            spec.0.get("port").and_then(serde_json::Value::as_u64)?
        )],
        Kind::Http => vec![spec.str("url")?.to_string()],
        Kind::GitHistory => {
            let mut reads = match spec.non_empty("repo") {
                Some(repo) => vec![repo.to_string()],
                None => vec![format!("project:{}", spec.project()?)],
            };
            if let Some(path) = spec.non_empty("path") {
                reads.push(path.to_string());
            }
            reads
        }
        Kind::Session => vec![crate::read::tool_log::SURFACE.to_string()],
        Kind::CommandOutput | Kind::Judged => return None,
    })
}

/// The best absolute path that can be computed for `raw` at authoring time.
///
/// Mirrors the reader's own absolute-vs-relative rule exactly, so authoring
/// time and read time never disagree about what a path field means.
fn abs_for_substrate(
    raw: &str,
    spec: &Spec,
    resolve_root: &dyn Fn(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    if Path::new(raw).is_absolute() || is_drive_prefixed(raw) {
        return Some(PathBuf::from(raw));
    }
    Some(resolve_root(spec.project()?)?.join(raw))
}

fn is_drive_prefixed(raw: &str) -> bool {
    let b = raw.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// The substrate fingerprint for a file-shaped read.
///
/// The DECOMPOSED form (`file:{anchor}:{relative}`) whenever the path can be
/// placed inside a git repository, and the FUSED form otherwise. The fused form
/// is not a legacy shape to be migrated away — a file outside any repository
/// has no anchor to name, and that is a permanent, correct case.
pub fn file_substrate_fp(
    path: &str,
    spec: &Spec,
    resolve_root: &dyn Fn(&str) -> Option<PathBuf>,
) -> String {
    if let Some(abs) = abs_for_substrate(path, spec, resolve_root) {
        let repo_root = spec
            .project()
            .and_then(resolve_root)
            .or_else(|| abs.parent().map(Path::to_path_buf));
        if let Some((anchor, rel)) = identity::decompose(&abs, repo_root.as_deref()) {
            return format!("file:{anchor}:{rel}");
        }
    }
    format!("file:{}", crate::paths::slash(path))
}

// ---------------------------------------------------------------------------
// sha256 — the fingerprint has to match what is already in the ledger, and one
// hash is not worth a dependency.
// ---------------------------------------------------------------------------

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_known_vectors() {
        // Wrong here means every proposition_fp in the ledger stops matching,
        // so this is checked against the published vectors rather than against
        // itself.
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(b"the quick brown fox jumps over the lazy dog")),
            "05c6e08f1d9fdafa03147fcb8f82f124c76d2f70e3d989dc8aadb5e7d7450bec"
        );
        // Multi-block, to exercise the padding path.
        let long = "a".repeat(1000);
        assert_eq!(hex(&sha256(long.as_bytes())).len(), 64);
    }

    #[test]
    fn a_proposition_normalises_case_and_whitespace_and_nothing_else() {
        let a = proposition_fp("Does the daemon still bind 8786?");
        assert_eq!(a, proposition_fp("  does   the DAEMON still bind 8786?  "));
        assert_eq!(a, proposition_fp("does the daemon still\nbind 8786?"));
        assert_eq!(a.len(), 32);
        // One word different is a DIFFERENT proposition. Noticing a
        // substitution is the whole point of the fingerprint.
        assert_ne!(a, proposition_fp("Does the daemon still bind 9000?"));
        assert_ne!(a, proposition_fp("Does the daemon ever bind 8786?"));
    }

    #[test]
    fn a_proposition_folds_case_rather_than_lowercasing_it() {
        // The 297 code points where the two differ. Lowercasing would give a
        // different fingerprint from the one already stored, and every check
        // on such a claim would detach from its own history while still
        // looking internally consistent.
        //
        // Values below come from Python's
        // sha256(re.sub(r"\s+"," ",c.strip()).casefold())[:32] — the formula
        // that stamped the corpus.
        assert_eq!(
            proposition_fp("STRASSE vs STRAßE"),
            "c13554ab3a2d57656c017bc75f52e005"
        );
        assert_eq!(
            proposition_fp("\u{1e9e}"),
            "a31fe9656fc8d3a459e623dc8204e6d0"
        );
        assert_eq!(
            proposition_fp("\u{3a3}\u{3c2}\u{3c3}"),
            "6739219d2a10c2f3ba9965c8d6c1dad6"
        );

        // ß and ss are the SAME proposition once folded; lowercase says they
        // are not.
        assert_eq!(proposition_fp("STRASSE"), proposition_fp("straße"));
        // MICRO SIGN and GREEK SMALL MU likewise — "200µs" written two ways.
        assert_eq!(proposition_fp("200\u{b5}s"), proposition_fp("200\u{3bc}s"));
        // Greek final sigma folds to the medial form.
        assert_eq!(proposition_fp("\u{3c2}"), proposition_fp("\u{3c3}"));
    }

    #[test]
    fn a_device_path_is_recognised_on_every_os() {
        assert!(is_device_path(r"D:\playground\crag"));
        assert!(is_device_path("C:/Users/alex"));
        assert!(is_device_path("/home/alex/src"));
        assert!(is_device_path("/Users/alex/src"));
        assert!(is_device_path(r"\\server\share"));
        assert!(!is_device_path("src/main.rs"));
        assert!(!is_device_path("/etc/hosts"));
        assert!(!is_device_path(""));
        // A prefix match must not swallow an unrelated directory.
        assert!(!is_device_path("/homework/notes"));
    }

    #[test]
    fn a_private_host_only_means_something_here() {
        for h in [
            "localhost",
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "172.16.0.1",
            "::1",
            "[::1]",
        ] {
            assert!(is_device_host(h), "{h}");
        }
        for h in ["example.com", "8.8.8.8", "172.32.0.1", "193.168.1.1", ""] {
            assert!(!is_device_host(h), "{h}");
        }
    }

    #[test]
    fn reads_are_derived_for_the_five_and_never_for_the_two() {
        let spec = Spec::parse(r#"{"path":"a.rs","pattern":"x"}"#).unwrap();
        assert_eq!(
            derive_reads(Kind::FileContains, &spec),
            Some(vec!["a.rs".into()])
        );

        let port = Spec::parse(r#"{"host":"127.0.0.1","port":8786}"#).unwrap();
        assert_eq!(
            derive_reads(Kind::Port, &port),
            Some(vec!["127.0.0.1:8786".into()])
        );

        let git = Spec::parse(r#"{"project":"crag","matches":"x","path":"docs/a.md"}"#).unwrap();
        assert_eq!(
            derive_reads(Kind::GitHistory, &git),
            Some(vec!["project:crag".into(), "docs/a.md".into()])
        );

        // Nothing to derive FROM: crag cannot ask either of these, so the
        // surface has to be declared or the check is not authorable.
        let cmd = Spec::parse(r#"{"argv":["ls"]}"#).unwrap();
        assert_eq!(derive_reads(Kind::CommandOutput, &cmd), None);
        assert_eq!(derive_reads(Kind::Judged, &cmd), None);
    }

    #[test]
    fn a_file_outside_any_repository_keeps_the_fused_form() {
        // Not a legacy shape awaiting migration: a file with no repository has
        // no anchor to name, permanently and correctly.
        let spec = Spec::parse(r#"{"path":"/nowhere/at/all/x.rs"}"#).unwrap();
        let fp = file_substrate_fp("/nowhere/at/all/x.rs", &spec, &|_| None);
        assert_eq!(fp, "file:/nowhere/at/all/x.rs");
    }

    #[test]
    fn a_file_in_this_repository_gets_the_decomposed_form() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let target = here.join("src").join("identity").join("author.rs");
        let spec = Spec::parse(r#"{"path":"x"}"#).unwrap();
        let fp = file_substrate_fp(&target.to_string_lossy(), &spec, &|_| None);
        let Some(anchor) = identity::anchor_for(here) else {
            return;
        };
        assert_eq!(
            fp,
            format!("file:{anchor}:crates/crag-core/src/identity/author.rs")
        );
    }

    #[test]
    fn a_backslash_path_normalises_in_the_fused_form() {
        let spec = Spec::parse("{}").unwrap();
        assert_eq!(
            file_substrate_fp(r"nowhere\at\all.rs", &spec, &|_| None),
            "file:nowhere/at/all.rs"
        );
    }
}
