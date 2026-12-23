//! The one exception to "crag judges nothing": a security
//! boundary, not an epistemic one.
//!
//! One check, for everything crag keeps and everything it hands to an agent. A
//! session that reads a config file pulls a live credential into its record, and
//! an agent can write one into a note. [`secrets`] finds where they stand. The
//! secret is blacked out and its line stays, in what crag records and hands out
//! ([`black_out`]) and in a note before it is signed ([`hide`]), whose agent is told.
//! One that an agent writes from old sessions is refused instead ([`refusal`]): it was
//! asked to leave secrets out, and is there to write it again.
//!
//! What is looked for is the value, never the word: a sentence about passwords,
//! tokens or keys has to be kept. So a value counts by its form (the prefixes of
//! the big providers, a private key block, an address with a password in it), or
//! by what stands beside it: a name or a word that says `password`, `secret`,
//! `token` or `key`. Beside a word it counts only when it looks like one, and not
//! like a placeholder, a variable, a version, a hash of a commit or a file.
//!
//! It cannot find everything. A password that is an ordinary word in an ordinary
//! sentence looks like any other.
//!
//! Every hook asks this, and most of what is said holds nothing of it. So a pattern
//! is only made and run where a piece of it stands in the text ([`Form::may_be_in`]).

use regex::Regex;
use std::ops::Range;
use std::sync::OnceLock;

/// Characters persisted per reply after scrubbing.
pub const REPLY_CAP: usize = 2000;

/// A secret in a text: what it looks like, and where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub kind: &'static str,
    pub at: Range<usize>,
}

/// A pattern, and what has to stand in a text for it to be there at all.
struct Form {
    kind: &'static str,
    has: Has,
    form: &'static str,
}

/// What a form cannot be without, in small letters.
enum Has {
    One(&'static [&'static str]),
    /// A word of three parts with dots between them, longer than any other.
    Dots,
}

impl Has {
    /// Whether it can be in a text that is `small` in small letters.
    fn is_in(&self, small: &str) -> bool {
        match self {
            Has::One(pieces) => pieces.iter().any(|piece| small.contains(piece)),
            Has::Dots => small
                .split(char::is_whitespace)
                .any(|word| word.len() >= 58 && word.matches('.').count() >= 2),
        }
    }
}

/// Forms that are a secret wherever they stand. The first group is the secret
/// where there is one, else all of the match.
const FORMS: &[Form] = &[
    Form {
        kind: "private key",
        has: Has::One(&["private key"]),
        form: r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?:.*?-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|(?:\\[nr]|[\s>|'\x22,]|[A-Za-z0-9+/=]{8,}|(?:Proc-Type|DEK-Info|Comment|Version):[^\n]*)*)",
    },
    Form {
        kind: "private key",
        has: Has::One(&["age-secret-key-"]),
        form: r"\bAGE-SECRET-KEY-1[0-9A-Z]{50,}",
    },
    Form {
        kind: "AWS key",
        has: Has::One(&["akia", "asia", "abia", "acca"]),
        form: r"\b(?:AKIA|ASIA|ABIA|ACCA)[0-9A-Z]{16}\b",
    },
    Form {
        kind: "Stripe key",
        has: Has::One(&["k_live_", "k_test_", "whsec_"]),
        form: r"\b(?:[srp]k_(?:live|test)_[0-9a-zA-Z]{16,}|whsec_[A-Za-z0-9+/=]{20,})",
    },
    Form {
        kind: "GitHub token",
        has: Has::One(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]),
        form: r"\b(?:gh[pousr]_[0-9A-Za-z]{20,}|github_pat_[0-9A-Za-z_]{20,})",
    },
    Form {
        kind: "GitLab token",
        has: Has::One(&[
            "glpat-", "glptt-", "glcbt-", "gldt-", "glrt-", "glrtr-", "gloas-", "glsoat-", "glft-",
            "glffct-", "glimt-", "glagent-",
        ]),
        form: r"\bgl(?:pat|ptt|cbt|dt|rt|rtr|oas|soat|ft|ffct|imt|agent)-[0-9A-Za-z_.-]{16,}",
    },
    Form {
        kind: "npm token",
        has: Has::One(&["npm_"]),
        form: r"\bnpm_[0-9A-Za-z]{30,}",
    },
    Form {
        kind: "PyPI token",
        has: Has::One(&["pypi-"]),
        form: r"\bpypi-[A-Za-z0-9_-]{50,}",
    },
    Form {
        kind: "crates.io token",
        has: Has::One(&["cio"]),
        form: r"\bcio[A-Za-z0-9]{32}\b",
    },
    Form {
        kind: "Docker token",
        has: Has::One(&["dckr_"]),
        form: r"\bdckr_[a-z]{3}_[A-Za-z0-9_-]{20,}",
    },
    Form {
        kind: "Google key",
        has: Has::One(&["aiza", "gocspx-", "ya29.", "1//0"]),
        form: r"\b(?:AIza[0-9A-Za-z_-]{30,}|GOCSPX-[0-9A-Za-z_-]{20,}|ya29\.[0-9A-Za-z_-]{20,}|1//0[0-9A-Za-z_-]{30,})",
    },
    Form {
        kind: "Slack token",
        has: Has::One(&["xox", "xapp-"]),
        form: r"\b(?:xox[a-z]-[0-9A-Za-z-]{10,}|xapp-[0-9A-Za-z-]{20,})",
    },
    Form {
        kind: "Slack token",
        has: Has::One(&["hooks.slack.com/"]),
        form: r"\bhooks\.slack\.com/services/([0-9A-Za-z/]{20,})",
    },
    Form {
        kind: "Discord token",
        has: Has::One(&["/api/webhooks/"]),
        form: r"\bdiscord(?:app)?\.com/api/webhooks/([0-9]+/[0-9A-Za-z_-]{20,})",
    },
    Form {
        kind: "Discord token",
        has: Has::Dots,
        form: r"\b[MNO][A-Za-z0-9_-]{23,27}\.[A-Za-z0-9_-]{6}\.[A-Za-z0-9_-]{27,}",
    },
    Form {
        kind: "API key",
        has: Has::One(&["sk-"]),
        form: r"\bsk-(?:[A-Za-z0-9]{20,}|(?:proj|ant|svcacct|admin|or|lf|None)-[A-Za-z0-9_-]{16,})",
    },
    Form {
        kind: "API key",
        has: Has::One(&[
            "hf_", "gsk_", "xai-", "pplx-", "r8_", "figd_", "lin_api_", "ntn_", "secret_", "dapi",
            "pmak-", "nrak-", "re_", "dtn_", "tvly-",
        ]),
        form: r"\b(?:hf_[A-Za-z0-9]{30,}|gsk_[A-Za-z0-9]{40,}|xai-[A-Za-z0-9]{40,}|pplx-[A-Za-z0-9]{40,}|r8_[A-Za-z0-9]{30,}|figd_[A-Za-z0-9_-]{20,}|lin_api_[A-Za-z0-9]{30,}|ntn_[A-Za-z0-9]{40,}|secret_[A-Za-z0-9]{40,}|dapi[0-9a-f]{32}|PMAK-[0-9a-f]{20,}-[0-9a-f]{20,}|NRAK-[A-Z0-9]{25,}|re_[A-Za-z0-9]{8}_[A-Za-z0-9]{20,}|dtn_[0-9a-f]{40,}|tvly-[A-Za-z0-9-]{20,})",
    },
    Form {
        kind: "API key",
        has: Has::One(&["sg.", "sk", "key-", "-us"]),
        form: r"\b(?:SG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}|SK[0-9a-f]{32}\b|key-[0-9a-f]{32}\b|[0-9a-f]{32}-us[0-9]{1,2}\b)",
    },
    Form {
        kind: "cloud token",
        has: Has::One(&[
            "_v1_",
            "shpat_",
            "shpca_",
            "shppa_",
            "shpss_",
            "sbp_",
            "sb_secret_",
            "pscale_",
            "tskey-",
            "glsa_",
            "glc_",
            "sntrys_",
            "sntryu_",
            "dp.",
            "hvs.",
            "hvb.",
            "hvr.",
            "ops_eyj",
            "atatt3",
            "sq0",
            "flyv1 ",
            ".atlasv1.",
        ]),
        form: r"\b(?:do[opr]_v1_[a-f0-9]{40,}|shp(?:at|ca|pa|ss)_[a-fA-F0-9]{32}|sbp_[a-f0-9]{40}|sb_secret_[A-Za-z0-9_-]{20,}|pscale_[a-z]+_[A-Za-z0-9_-]{20,}|tskey-[A-Za-z0-9-]{20,}|glsa_[A-Za-z0-9_]{30,}|glc_[A-Za-z0-9+/=]{40,}|sntr[yu]s_[A-Za-z0-9+/=_-]{40,}|dp\.(?:pt|st|sa|ct)\.[A-Za-z0-9._-]{30,}|hv[sbr]\.[A-Za-z0-9_-]{20,}|ops_eyJ[A-Za-z0-9_-]{40,}|ATATT3[A-Za-z0-9_=-]{40,}|sq0[a-z]{3}-[A-Za-z0-9_-]{22,}|FlyV1 [A-Za-z0-9_+/=,-]{30,}|[A-Za-z0-9]{14}\.atlasv1\.[A-Za-z0-9_-]{40,})",
    },
    Form {
        kind: "Azure secret",
        has: Has::One(&["q~"]),
        form: r"\b[A-Za-z0-9_~.-]{3}[0-9]Q~[A-Za-z0-9_~.-]{31,}",
    },
    Form {
        kind: "Telegram token",
        has: Has::One(&[":aa"]),
        form: r"\b[0-9]{8,10}:AA[A-Za-z0-9_-]{33}\b",
    },
    Form {
        kind: "signed token",
        has: Has::One(&["eyj"]),
        form: r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    },
    Form {
        kind: "token",
        has: Has::One(&["bearer"]),
        form: r"\b[Bb]earer\s+([A-Za-z0-9._~+/-]{20,}=*)",
    },
    Form {
        kind: "password",
        has: Has::One(&["authorization"]),
        form: r"(?i)\bauthorization\s*[:=]\s*[\x22']?basic\s+([A-Za-z0-9+/]{8,}={0,2})",
    },
    Form {
        kind: "recovery phrase",
        has: Has::One(&["seed", "recovery", "mnemonic"]),
        form: r"(?i)\b(?:seed|recovery|mnemonic)(?:\s+(?:phrase|words))?\s*(?:[:=]|is)\s*[\x22'`]?((?:[a-z]{3,8}[ \t]+){11,23}[a-z]{3,8})",
    },
];

/// Places a password stands in, unless it is a placeholder: in the group.
const PLACES: &[Form] = &[
    // An address with a password in it. The first of these, for a port.
    Form {
        kind: "password",
        has: Has::One(&["://"]),
        form: r#"[A-Za-z][A-Za-z0-9+.-]*://[^\s/:@'"`<>]*:([^\s'"`<>]+)@[^\s@]"#,
    },
    // The option some programs take it with.
    Form {
        kind: "password",
        has: Has::One(&[" -p"]),
        form: r#"\b(?:mysql|mariadb|mysqldump|mysqladmin|mysqlimport|7z)\b[^|;&\n]*?\s-p['"]?([^\s'"]{3,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["sshpass"]),
        form: r#"\bsshpass\s+-p\s*['"]?([^\s'"]{3,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["docker"]),
        form: r#"\bdocker\s+login\b[^|;&\n]*?\s-p\s+['"]?([^\s'"]{3,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["redis-cli"]),
        form: r#"\bredis-cli\b[^|;&\n]*?\s-a\s+['"]?([^\s'"]{3,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&[" -u", "--user", " -a", "--auth"]),
        form: r#"\b(?:curl|wget|http|https|xh)\b[^|;&\n]*?\s(?:-u|--user|-a|--auth)[\s=]*['"]?[^\s:'"]+:([^\s'"]{3,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["identified"]),
        form: r#"(?i)\bidentified\s+(?:with\s+\S+\s+)?by\s+['"]([^'"\n]{3,})['"]"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["--password-stdin"]),
        form: r#"\becho\s+(?:-n\s+)?['"]?([^\s'"|]{4,})['"]?\s*\|[^|\n]*--password-stdin"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["login "]),
        form: r#"\blogin\s+\S+\s+password\s+(\S{4,})"#,
    },
    Form {
        kind: "password",
        has: Has::One(&["pass:"]),
        form: r#"\bpass:([^\s'"]{4,})"#,
    },
];

/// One pattern for every place a word stands that can name a secret. Not only
/// English: people keep their notes in their own language.
const WORDS: &str = r"(?i)pass(?:word|wd|phrase|code|wort)?|kennwort|pwd|\bpw\b|_pw\b|parol[aăe]|contrase[nñ]a|senha|wachtwoord|has[lł]o|пароль|lösenord|heslo|jelszó|şifre|mot de passe|密码|密碼|パスワード|비밀번호|secret|token|credential|creds|bearer|auth|key";

/// What each of those has in small letters: `akia` in `AKIA…`, and a piece of every one
/// of [`WORDS`].
const IN_WORDS: Has = Has::One(&[
    "pass",
    "kennwort",
    "pwd",
    "pw",
    "parol",
    "contrase",
    "senha",
    "wachtwoord",
    "has\u{142}o",
    "haslo",
    "\u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}",
    "\u{41f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}",
    "\u{41f}\u{410}\u{420}\u{41e}\u{41b}\u{42c}",
    "senord",
    "SENORD",
    "heslo",
    "jelsz",
    "ifre",
    "mot de",
    "\u{5bc6}\u{7801}",
    "\u{5bc6}\u{78bc}",
    "\u{30d1}\u{30b9}\u{30ef}\u{30fc}\u{30c9}",
    "\u{be44}\u{bc00}\u{bc88}\u{d638}",
    "secret",
    "token",
    "credential",
    "creds",
    "bearer",
    "auth",
    "key",
]);

/// The patterns that were made so far. A process that runs for one prompt makes the few
/// it needs: to make all of them takes longer than a hook has.
static MADE: [OnceLock<Option<Regex>>; FORMS.len() + PLACES.len() + 1] =
    [const { OnceLock::new() }; FORMS.len() + PLACES.len() + 1];

/// The pattern with this number: of [`FORMS`], then of [`PLACES`], then [`WORDS`].
///
/// A malformed one drops out rather than panicking: this is a guard, and a guard that
/// cannot load must not take the process with it. The set is static and tested, so this
/// never fires in practice.
fn pattern(n: usize) -> Option<&'static Regex> {
    let all = FORMS.iter().chain(PLACES).map(|form| form.form);
    let source = all.chain([WORDS]).nth(n)?;
    MADE[n].get_or_init(|| Regex::new(source).ok()).as_ref()
}

/// Every secret in `text`, in its order, none over another.
pub fn secrets(text: &str) -> Vec<Secret> {
    if text.is_empty() {
        return Vec::new();
    }
    let small = text.to_ascii_lowercase();
    // Those of these patterns that can be there, with their numbers.
    let there = |forms: &'static [Form], from: usize| {
        let there = forms.iter().enumerate();
        let there = there.filter(|(_, form)| form.has.is_in(&small));
        let there: Vec<_> = there
            .filter_map(|(n, form)| Some((n, form.kind, pattern(from + n)?)))
            .collect();
        there
    };
    let mut all: Vec<Secret> = Vec::new();
    for (_, kind, rx) in there(FORMS, 0) {
        for c in rx.captures_iter(text) {
            let Some(m) = c.get(1).or_else(|| c.get(0)) else {
                continue;
            };
            let at = m.start()..m.start() + m.as_str().trim_end().len();
            all.push(Secret { kind, at });
        }
    }
    for (n, _, rx) in there(PLACES, FORMS.len()) {
        for m in rx.captures_iter(text).filter_map(|c| c.get(1)) {
            let value = m.as_str();
            // `https://host:8080/a@b` has a port and a path.
            let path = value.trim_start_matches(|c: char| c.is_ascii_digit());
            let is_port = n == 0 && path.len() < value.len() && path.starts_with('/');
            // `postgres:postgres@`: what a program is set up with everywhere.
            let before = text[..m.start()].strip_suffix(':');
            let same = before.and_then(|b| b.strip_suffix(value));
            let is_same = same.is_some_and(|b| b.ends_with("//"));
            if !is_port && !is_same && !stands_in(value) {
                all.push(Secret {
                    kind: "password",
                    at: m.range(),
                });
            }
        }
    }
    if IN_WORDS.is_in(&small) {
        if let Some(words) = pattern(FORMS.len() + PLACES.len()) {
            named(text, words, &mut all);
        }
    }
    all.sort_by_key(|s| (s.at.start, std::cmp::Reverse(s.at.end)));
    let mut out: Vec<Secret> = Vec::new();
    for s in all.into_iter().filter(|s| !s.at.is_empty()) {
        match out.last_mut() {
            Some(last) if s.at.start < last.at.end => last.at.end = last.at.end.max(s.at.end),
            _ => out.push(s),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// A value beside a word
// ---------------------------------------------------------------------------

/// What a word says its value is, and so how much the value itself has to look
/// like it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Names {
    /// A person may have chosen it.
    Password,
    /// A token, a secret, a key that opens something: made by a program.
    Token,
    /// A name and a password beside one another.
    Login,
    /// `key` alone, which is mostly a key of a table.
    Key,
}

/// How the value stands to the word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// `NAME=value`.
    Tied,
    /// `name: value`, `name = value`, `"name": "value"`.
    Given,
    /// `the password of the shop is value`, `password value`.
    Said,
}

/// What may follow the word in a name: `DB_PASSWORD_PROD`, `api_key_2`.
const AFTER: [&str; 24] = [
    "old",
    "new",
    "prod",
    "production",
    "staging",
    "stage",
    "dev",
    "live",
    "local",
    "sandbox",
    "value",
    "val",
    "text",
    "plain",
    "base",
    "primary",
    "secondary",
    "main",
    "default",
    "admin",
    "root",
    "ci",
    "eu",
    "us",
];

/// What makes a `key` one that opens something.
const OPENS: [&str; 30] = [
    "api",
    "access",
    "secret",
    "private",
    "auth",
    "signing",
    "encryption",
    "master",
    "account",
    "license",
    "licence",
    "service",
    "shared",
    "client",
    "deploy",
    "admin",
    "root",
    "webhook",
    "app",
    "application",
    "consumer",
    "storage",
    "subscription",
    "hmac",
    "jwt",
    "ssh",
    "project",
    "server",
    "live",
    "recovery",
];

/// With one of these behind it the word is about something else: `token limit`,
/// `password hash`.
const OTHER: [&str; 56] = [
    "hash",
    "hashes",
    "hashing",
    "digest",
    "fingerprint",
    "checksum",
    "limit",
    "limits",
    "length",
    "size",
    "count",
    "counts",
    "name",
    "names",
    "id",
    "ids",
    "type",
    "types",
    "field",
    "fields",
    "column",
    "format",
    "file",
    "files",
    "path",
    "page",
    "endpoint",
    "route",
    "url",
    "manager",
    "policy",
    "reset",
    "rotation",
    "bucket",
    "budget",
    "usage",
    "version",
    "expiry",
    "ttl",
    "lifetime",
    "prefix",
    "header",
    "variable",
    "test",
    "tests",
    "service",
    "store",
    "vault",
    "parser",
    "release",
    "commit",
    "branch",
    "rules",
    "check",
    "checks",
    "exchange",
];

/// A password in a script that puts no blank between words.
const WHOLE: [&str; 4] = ["密码", "密碼", "パスワード", "비밀번호"];

const PASSWORDS: [&str; 23] = [
    "password",
    "passwords",
    "passwd",
    "passphrase",
    "passcode",
    "passwort",
    "kennwort",
    "pwd",
    "pass",
    "pw",
    "parola",
    "parolă",
    "parole",
    "contraseña",
    "contrasena",
    "senha",
    "wachtwoord",
    "hasło",
    "haslo",
    "пароль",
    "lösenord",
    "heslo",
    "passe",
];

const TOKENS: [&str; 5] = ["secret", "secrets", "token", "tokens", "bearer"];

/// The parts of a name, in small letters: `dbPassword`, `DB_PASSWORD`,
/// `db-password` and `db.password` have the same two.
fn parts(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut last: Option<char> = None;
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            last = None;
            continue;
        }
        let begins = last.is_some_and(|l| {
            let next_small = chars.peek().is_some_and(|n| n.is_lowercase());
            c.is_numeric() != l.is_numeric()
                || c.is_uppercase() && (l.is_lowercase() || l.is_uppercase() && next_small)
        });
        if begins {
            out.push(std::mem::take(&mut word));
        }
        word.extend(c.to_lowercase());
        last = Some(c);
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// What `name` names, by the word it ends in. `before` is the word in front of
/// it, for `api key`.
fn names(name: &str, before: &str) -> Option<Names> {
    let mut parts = parts(name);
    let is_extra = |p: &String| AFTER.contains(&p.as_str()) || p.chars().all(char::is_numeric);
    while parts.len() > 1 && parts.last().is_some_and(is_extra) {
        parts.pop();
    }
    let last = parts.pop()?;
    let last = last.as_str();
    let ends = |all: &[&str]| all.iter().any(|w| last.ends_with(w));
    // `PGPASSWORD`, `dbpassword`: no word that is none ends so.
    let password = ["password", "passwd", "passphrase", "passwort", "passcode"];
    if PASSWORDS.contains(&last) || ends(&password) || WHOLE.iter().any(|w| last.contains(w)) {
        return Some(Names::Password);
    }
    if TOKENS.contains(&last) || ends(&["apikey", "accesskey", "secretkey", "authtoken"]) {
        return Some(Names::Token);
    }
    if ["credential", "credentials", "creds", "auth"].contains(&last) {
        return Some(Names::Login);
    }
    if last != "key" && last != "keys" {
        return None;
    }
    let of = parts.pop().unwrap_or_else(|| before.to_lowercase());
    Some(match OPENS.contains(&of.as_str()) {
        true => Names::Token,
        false => Names::Key,
    })
}

fn in_a_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$')
}

/// The most of a text that is looked at beside a word, in bytes.
const BESIDE: usize = 400;

/// `text` from `from` on, no more than [`BESIDE`] bytes of it.
fn ahead(text: &str, from: usize) -> &str {
    let mut end = (from + BESIDE).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[from..end]
}

/// What stands before `to` on its line.
fn behind(text: &str, to: usize) -> &str {
    let mut from = to.saturating_sub(BESIDE);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let of = &text[from..to];
    of.rsplit('\n').next().unwrap_or(of)
}

fn named(text: &str, words: &Regex, all: &mut Vec<Secret>) {
    let mut done = 0;
    for hit in words.find_iter(text) {
        if hit.start() < done {
            continue;
        }
        let left = behind(text, hit.start()).chars().rev();
        let left = left.take_while(|c| in_a_name(*c)).map(char::len_utf8);
        let start = hit.start() - left.sum::<usize>();
        let right = ahead(text, hit.end()).chars();
        let right = right.take_while(|c| in_a_name(*c)).map(char::len_utf8);
        done = hit.end() + right.sum::<usize>();
        let name = text[start..done].trim_end_matches(['.', '-']);
        let end = start + name.len();
        let before = behind(text, start).trim_end();
        let before = before.rsplit(|c: char| !c.is_alphanumeric()).next();
        let Some(what) = names(name, before.unwrap_or_default()) else {
            continue;
        };
        let found = given(text, start, end, name, what)
            .or_else(|| said(text, end, what))
            .or_else(|| said_before(text, start, what));
        if let Some(at) = found {
            done = done.max(at.end);
            let kind = match what {
                Names::Password | Names::Login => "password",
                Names::Token if name.to_lowercase().contains("key") => "key",
                Names::Token => "token",
                Names::Key => "key",
            };
            all.push(Secret { kind, at });
        }
    }
}

/// A value as it stands in a text.
#[derive(Debug)]
struct Value<'t> {
    text: &'t str,
    at: Range<usize>,
    quoted: bool,
    /// Nothing else stands behind it on its line.
    last: bool,
}

/// The value that begins at `from`: in quotes, or up to the next blank.
fn value_at(text: &str, from: usize) -> Option<Value<'_>> {
    let rest = ahead(text, from);
    for (mark, close) in [
        ("\\\"", "\\\""),
        ("\\'", "\\'"),
        ("\"", "\""),
        ("'", "'"),
        ("`", "`"),
        ("“", "”"),
        ("«", "»"),
        ("**", "**"),
    ] {
        let Some(inner) = rest.strip_prefix(mark) else {
            continue;
        };
        let line = inner.lines().next().unwrap_or_default();
        let Some(n) = line.find(close).filter(|n| *n > 0) else {
            break;
        };
        let start = from + mark.len();
        let after = line[n + close.len()..].trim_matches([' ', '\t', ',', ';', '}', '.']);
        return Some(Value {
            text: &line[..n],
            at: start..start + n,
            quoted: true,
            last: after.is_empty(),
        });
    }
    let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '\\');
    let mut value = &rest[..rest.find(ends).unwrap_or(rest.len())];
    // `a=1;b=2`, `a=1&b=2`: the next one is not part of it.
    for (i, _) in value.match_indices([';', '&', ',']) {
        let name = value[i + 1..].split_once('=').map(|(name, _)| name);
        if name.is_some_and(|n| !n.is_empty() && n.chars().all(in_a_name)) {
            value = &value[..i];
            break;
        }
    }
    let value = value.trim_end_matches(['.', ',', ';', ':', ')', ']', '}']);
    if value.is_empty() {
        return None;
    }
    let after = ahead(text, from + value.len());
    let after = after.lines().next().unwrap_or_default();
    Some(Value {
        text: value,
        at: from..from + value.len(),
        quoted: false,
        last: after
            .trim_matches([' ', '\t', '.', ',', ';', '\r'])
            .is_empty(),
    })
}

/// `name=value`, `name: value`, `"name": "value"`, `--name value`.
fn given(text: &str, start: usize, end: usize, name: &str, what: Names) -> Option<Range<usize>> {
    let rest = ahead(text, end);
    let closed = rest.trim_start_matches(['"', '\'', '`', '*', '\\', ']', ')', '_']);
    if rest.len() - closed.len() > 5 {
        return None;
    }
    let spaced = closed.trim_start_matches([' ', '\t']);
    let blank = spaced.len() < closed.len();
    let sign = ["=>", ":=", "?=", "+=", "==", "=", ":", "："];
    let sign = sign.iter().find(|s| spaced.starts_with(**s));
    let (after, mut stands) = match sign {
        Some(s) => {
            let after = &spaced[s.len()..];
            // `token::parse`, and an address, which is looked at by itself.
            if after.starts_with([':', '=']) || after.starts_with("//") {
                return None;
            }
            let tied = *s == "=" && !blank && !after.starts_with(char::is_whitespace);
            (after, if tied { Stands::Tied } else { Stands::Given })
        }
        None => {
            let env = text[..start].trim_end().ends_with("ENV");
            if !blank || !(env || name.starts_with("--")) || spaced.starts_with('-') {
                return None;
            }
            (spaced, Stands::Tied)
        }
    };
    let mut here = after.trim_start_matches([' ', '\t']);
    // The value on the next line.
    if here.starts_with(['\n', '\r']) {
        let next = here.trim_start();
        if here[..here.len() - next.len()].matches('\n').count() > 2 {
            return None;
        }
        here = next;
        stands = Stands::Said;
    }
    let small = here.to_ascii_lowercase();
    let scheme = ["bearer ", "token ", "basic "];
    let scheme = scheme.iter().find(|s| small.starts_with(**s));
    here = &here[scheme.map_or(0, |s| s.len())..];
    let from = end + (rest.len() - here.len());
    if what == Names::Login {
        return login(text, from);
    }
    let v = value_at(text, from)?;
    let own_line = behind(text, start)
        .trim_matches([' ', '\t', '-', '*', '>', '"', '\'', '`', '{', '#'])
        .is_empty();
    let shouts = name.contains('_') && !name.chars().any(char::is_lowercase);
    let alone = own_line && v.last;
    is_secret(&v, what, stands, alone, shouts).then_some(v.at)
}

/// A name and a password behind a word like `credentials`: `emily / value`,
/// `emily:value`.
fn login(text: &str, from: usize) -> Option<Range<usize>> {
    let line = ahead(text, from).lines().next().unwrap_or_default();
    let mut at = from;
    for word in line.split_inclusive([' ', '\t']).take(6) {
        let begin = at + word.len() - word.trim_start_matches(['(', '/', ',']).len();
        at += word.len();
        let Some(v) = value_at(text, begin) else {
            continue;
        };
        let of = v.text.rfind([':', '/']).map_or(0, |i| i + 1);
        let v = Value {
            text: &v.text[of..],
            at: v.at.start + of..v.at.end,
            ..v
        };
        let long = v.text.chars().count() >= 8;
        if long && is_secret(&v, Names::Password, Stands::Said, false, false) {
            return Some(v.at);
        }
    }
    None
}

/// Words that say a value follows.
const SAYS: [&str; 18] = [
    "is", "was", "are", "to", "ist", "este", "est", "es", "è", "é", "=", "->", "=>", "→", "-", "–",
    "\u{2014}", ":",
];
/// Words between that and the value.
const FILLS: [&str; 8] = [
    "now",
    "still",
    "again",
    "actually",
    "currently",
    "just",
    "simply",
    "set",
];

/// `the password of the shop is value`, `password value`.
fn said(text: &str, end: usize, what: Names) -> Option<Range<usize>> {
    let rest = ahead(text, end);
    if !rest.starts_with([' ', '\t', '\n', '\r', '"', '\'', '`', '*', '(', ',']) {
        return None;
    }
    if what == Names::Login {
        return login(text, end + rest.len() - rest.trim_start().len());
    }
    let mut at = end;
    // Which word it was that said a value follows.
    let mut says: Option<usize> = None;
    let mut nth = 0;
    let mut lines = 0;
    for word in rest.split_inclusive(char::is_whitespace) {
        let begin = at;
        at += word.len();
        let around = |c: char| c.is_whitespace() || "\"'`*,()".contains(c);
        let bare = word.trim_matches(around);
        if !bare.is_empty() {
            let small = bare.to_lowercase();
            if nth == 0 && OTHER.contains(&small.trim_end_matches([':', '.', '='])) {
                return None;
            }
            nth += 1;
            if nth > 12 {
                return None;
            }
            let direct = nth == 1;
            if direct || says.is_some_and(|n| nth - n <= 2) {
                let lead = word.len() - word.trim_start_matches([',', '(', '*']).len();
                if let Some(v) = value_at(text, begin + lead) {
                    // Right behind the word with nothing said: only what can
                    // hardly be anything else.
                    let enough = !direct || v.quoted || v.text.chars().count() >= 8;
                    if enough && is_secret(&v, what, Stands::Said, false, false) {
                        return Some(v.at);
                    }
                }
            }
            if SAYS.contains(&small.as_str()) || small.ends_with([':', '=', '：']) {
                says = Some(nth);
            } else if says == Some(nth - 1) && !FILLS.contains(&small.as_str()) {
                says = None;
            }
            // The sentence is over.
            if bare.ends_with(['.', ';', '!', '?']) {
                return None;
            }
        }
        if word.ends_with('\n') {
            lines += 1;
            // One line on, where that one begins with it.
            if lines > 1 || nth > 0 && says != Some(nth) {
                return None;
            }
        }
    }
    None
}

/// `value is the password of the shop`, `value (token)`.
fn said_before(text: &str, start: usize, what: Names) -> Option<Range<usize>> {
    if what == Names::Key {
        return None;
    }
    let line = behind(text, start);
    let from = start - line.len();
    let mut end = line.len();
    let mut is_said = false;
    for nth in 0..5 {
        let head = line[..end].trim_end();
        let begin = head
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8());
        let word = &head[begin..];
        if word.is_empty() || nth > 0 && word.ends_with(['.', ';', '!', '?']) {
            return None;
        }
        end = begin;
        let small = word.to_lowercase();
        if small == "as" || small != "to" && small != ":" && SAYS.contains(&small.as_str()) {
            is_said = true;
            continue;
        }
        let Some(v) = value_at(text, from + begin) else {
            continue;
        };
        let digits = v.text.chars().filter(|c| c.is_numeric()).count();
        let chosen = is_said
            && what == Names::Password
            && v.text.chars().count() >= 8
            && digits >= 2
            && !v.text.starts_with(char::is_numeric)
            && is_secret(&v, what, Stands::Said, false, false);
        if chosen || is_random(v.text) && !is_told_apart(v.text) && !stands_in(v.text) {
            return Some(v.at);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// What a value looks like
// ---------------------------------------------------------------------------

/// Whether `v` is one. `alone` when the name and the value are all of a line,
/// `shouts` for a name like `JWT_SECRET`.
fn is_secret(v: &Value<'_>, what: Names, stands: Stands, alone: bool, shouts: bool) -> bool {
    let text = v.text;
    let n = text.chars().count();
    // Beside a word a long one of all kinds needs less to be sure of.
    if what != Names::Key && n >= 20 && mixed_up(text, 4.5) {
        return true;
    }
    if n < 4 || stands_in(text) {
        return false;
    }
    if is_random(text) {
        return what != Names::Key || n >= 20;
    }
    if what == Names::Key {
        return false;
    }
    if is_told_apart(text) {
        // An id or a hash is one only where a name is given it.
        let long = is_hex(text) && n >= 16 || is_uuid(text);
        let said = is_hex(text) && n >= 32 && what == Names::Token;
        let short = is_hex(text) && n >= 8 && what == Names::Password;
        return (long || short) && stands != Stands::Said || said;
    }
    if text.contains(char::is_whitespace) {
        return false;
    }
    let count = |f: &dyn Fn(char) -> bool| text.chars().filter(|c| f(*c)).count();
    let (digits, letters) = (count(&char::is_numeric), count(&char::is_alphabetic));
    let odd = count(&|c| !c.is_alphanumeric() && !"-_./:".contains(c)) > 0;
    // Words put together: `redis-7-alpine`, `eu-west-1`, `userId2`.
    let joined = text.contains(['-', '_', '.', '/', ':']) || parts(text).len() > 2;
    let both = digits > 0 && letters > 0;
    // A word, as a person writes one.
    let word = letters == n && parts(text).len() == 1;
    if what == Names::Password {
        if digits == n {
            return stands != Stands::Said;
        }
        // `password = blue-lobster-42`: given to it, words with a number are one.
        let given = n >= 8 && stands != Stands::Said;
        if n >= 6 && (both && (!joined || digits >= 3 || given) || odd && letters > 0) {
            return true;
        }
        let words = letters > 0 && text.chars().all(|c| c.is_alphabetic() || c == '-');
        return match stands {
            Stands::Tied => both || n >= 6 && words,
            Stands::Given if v.quoted => n >= 5 && words,
            Stands::Given => alone && n >= 6 && word,
            Stands::Said => v.quoted && n >= 6 && word,
        };
    }
    let mixed = both && !joined;
    match stands {
        Stands::Said => n >= 12 && mixed && digits >= 3,
        Stands::Tied if shouts => n >= 6 && (mixed || odd || word),
        _ => n >= 8 && (mixed && digits >= 2 || odd && both),
    }
}

/// What a program or a person writes where a secret would stand: a placeholder,
/// a variable, a type, the name of the place it is kept in, or one that everybody
/// knows.
fn stands_in(value: &str) -> bool {
    let v = value.trim();
    let small = v.to_lowercase();
    let Some(first) = small.chars().next() else {
        return true;
    };
    let rest = &v[v.chars().next().map_or(0, char::len_utf8)..];
    let is_name = |s: &str| s.chars().all(|c| in_a_name(c) || "{}%/:".contains(c));
    let digits = small.chars().filter(|c| c.is_numeric()).count();
    let refers = match first {
        '<' | '{' | '[' | '(' | '|' => true,
        // `$NAME`, `${NAME}`, `$(cat file)`, `%NAME%`, `&str`.
        '$' => is_name(rest) || rest.starts_with(['{', '(']),
        '%' | '&' => is_name(rest),
        // `/run/secrets/db`, `~/.pgpass`, `#123`, `@emily`, `!vault`.
        '/' | '~' => is_name(rest) && !is_random(rest),
        '@' | '!' => is_name(rest) && digits == 0,
        '#' => rest.chars().all(char::is_numeric),
        _ => false,
    };
    let in_code = ["::", "->", "${", "{{"].iter().any(|c| v.contains(c));
    // A call or a place in a list: `get_password()`, `os.environ["X"]`.
    let call = v.find(['(', '[']).is_some_and(|i| {
        let of = &v[..i];
        !of.is_empty() && of.chars().all(in_a_name) && of.chars().any(char::is_alphabetic)
    });
    let same = small.chars().all(|c| c == first) || small.chars().all(|c| "*x.•…-_".contains(c));
    let begins = [
        "./",
        "../",
        "process.env",
        "os.environ",
        "import.meta",
        "config.",
        "settings.",
        "self.",
        "this.",
        "env.",
        "vault:",
        "op://",
        "sm://",
        "arn:",
        "secrets.",
        "secretref",
        "file:",
        "...",
        "…",
        "xxx",
        "***",
        "sha1-",
        "sha256-",
        "sha384-",
        "sha512-",
        "sha256:",
        "sha512:",
    ];
    if refers || in_code || call || same || begins.iter().any(|b| small.starts_with(b)) {
        return true;
    }
    if is_random(v) {
        return false;
    }
    let filler = [
        "your",
        "changeme",
        "change-me",
        "change_me",
        "placeholder",
        "redacted",
        "dummy",
        "example",
        "xxxx",
        "****",
        "....",
        "-here",
        "_here",
        "replace",
        "foobar",
    ];
    if filler.iter().any(|f| small.contains(f)) {
        return true;
    }
    // The name of what holds it: `user.password`, `dbPassword2`, `row.pw`.
    let plain = v.chars().all(in_a_name);
    let holds = [
        "password",
        "passwd",
        "secret",
        "token",
        "credential",
        "apikey",
        "api_key",
        "api-key",
    ];
    let named = digits < 3 && holds.iter().any(|h| small.contains(h));
    let dotted = digits == 0 && small.contains(['.', '_']) && !v.contains('-');
    plain && (named || dotted) || is_usual(v)
}

/// What stands behind `password:` when that says something about it, or is the
/// one a program comes with.
fn is_usual(value: &str) -> bool {
    const USUAL: &[&str] = &[
        "true",
        "false",
        "null",
        "none",
        "undefined",
        "required",
        "optional",
        "string",
        "varchar",
        "text",
        "number",
        "integer",
        "boolean",
        "object",
        "array",
        "bytes",
        "option",
        "unset",
        "empty",
        "missing",
        "unknown",
        "hidden",
        "masked",
        "encrypted",
        "hashed",
        "plaintext",
        "stored",
        "rotated",
        "changed",
        "unchanged",
        "expired",
        "expires",
        "valid",
        "invalid",
        "wrong",
        "correct",
        "incorrect",
        "weak",
        "strong",
        "short",
        "random",
        "generated",
        "reset",
        "revoked",
        "disabled",
        "enabled",
        "supported",
        "removed",
        "added",
        "deleted",
        "created",
        "updated",
        "fixed",
        "broken",
        "working",
        "works",
        "pending",
        "later",
        "never",
        "always",
        "still",
        "again",
        "ready",
        "secret",
        "public",
        "private",
        "default",
        "postgres",
        "admin",
        "administrator",
        "guest",
        "minio",
        "minioadmin",
        "rabbitmq",
        "mysql",
        "redis",
        "testing",
        "tests",
        "sandbox",
        "local",
        "localhost",
        "letmein",
        "forgotten",
        "protected",
        "shared",
        "inherit",
        "inherited",
        "prompt",
        "stdin",
        "interactive",
        "keyring",
        "keychain",
        "vault",
        "failed",
        "failing",
        "passed",
        "refused",
        "denied",
        "allowed",
        "accepted",
        "rejected",
        "checked",
        "cached",
        "needed",
        "unused",
        "renewed",
        "refreshed",
        "nothing",
        "something",
        "anything",
        "everything",
        "somewhere",
        "basic",
        "digest",
        "root",
        "test",
        "pass",
        "nil",
        "same",
        "plain",
    ];
    let small = value.trim_matches(['.', ',', ';', ':']).to_lowercase();
    USUAL.contains(&small.as_str())
}

/// It is something else that is long or holds digits: a hash, an id, a version, a
/// date, an amount, a ticket, an address, a file, the name of a method.
fn is_told_apart(value: &str) -> bool {
    let v = value.trim();
    let small = v.to_lowercase();
    if is_hex(v) || is_uuid(v) {
        return true;
    }
    // `1.2.3`, `3600s`, `2026-12-23`, `v18`, `10:30`, `90%`.
    let bare = small.trim_start_matches(['v', '~', '^', '<', '>', '=']);
    let unit = bare.trim_start_matches(|c: char| c.is_ascii_digit() || ".,-:/+".contains(c));
    let amount = match unit.is_empty() {
        true => bare.contains(['.', '-', ':', ',', '/']),
        false => unit.chars().count() <= 5 && unit.chars().all(|c| c.is_alphabetic() || c == '%'),
    };
    // `SHOP-123`.
    let ticket = v.split_once('-').is_some_and(|(of, n)| {
        !of.is_empty()
            && !n.is_empty()
            && of.chars().all(|c| c.is_ascii_uppercase())
            && n.chars().all(|c| c.is_ascii_digit())
    });
    let mail = v.split_once('@').is_some_and(|(who, host)| {
        let in_host = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
        !who.is_empty()
            && who.chars().all(in_a_name)
            && host.contains('.')
            && host.chars().all(in_host)
    });
    if unit.len() < bare.len() && amount || ticket || mail {
        return true;
    }
    const FILES: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "py", "go", "java", "kt", "rb", "php", "c", "h",
        "cpp", "cs", "swift", "sh", "ps1", "sql", "md", "txt", "json", "toml", "yaml", "yml",
        "env", "ini", "cfg", "conf", "lock", "html", "css", "csv", "log", "pem", "crt", "xml",
        "kdbx",
    ];
    let file = small.split(':').next().unwrap_or_default();
    if let Some((stem, kind)) = file.rsplit_once('.') {
        let is_path = stem.chars().all(|c| in_a_name(c) || c == '/');
        if !stem.is_empty() && is_path && FILES.contains(&kind) {
            return true;
        }
    }
    const METHODS: &[&str] = &[
        "sha1",
        "sha2",
        "sha3",
        "sha224",
        "sha256",
        "sha384",
        "sha512",
        "md5",
        "aes128",
        "aes256",
        "aes",
        "argon2",
        "argon2i",
        "argon2d",
        "argon2id",
        "bcrypt",
        "scrypt",
        "pbkdf2",
        "ed25519",
        "x25519",
        "curve25519",
        "chacha20",
        "p256",
        "p384",
        "p521",
        "secp256k1",
        "secp256r1",
        "rsa2048",
        "rsa4096",
        "hs256",
        "hs384",
        "hs512",
        "rs256",
        "rs384",
        "rs512",
        "es256",
        "es384",
        "ps256",
        "base32",
        "base58",
        "base62",
        "base64",
        "base64url",
        "oauth1",
        "oauth2",
        "http1",
        "http2",
        "http3",
        "x509",
        "webauthn",
        "win32",
        "python3",
        "es2015",
        "es2020",
        "es2022",
        "o200k",
        "cl100k",
        "pkcs1",
        "pkcs8",
        "pkcs12",
        "bip39",
        "mysql8",
        "utf8",
        "ipv4",
        "ipv6",
    ];
    let first = small.split(['-', '_', '.', '/', ':', '(']).next();
    let word = small.trim_end_matches(|c: char| c.is_ascii_digit());
    first.is_some_and(|f| METHODS.contains(&f)) || word.len() < small.len() && word.ends_with("sql")
}

fn is_hex(v: &str) -> bool {
    let has = |f: fn(&u8) -> bool| v.bytes().any(|b| f(&b));
    v.len() >= 7
        && v.bytes().all(|b| b.is_ascii_hexdigit())
        && has(u8::is_ascii_digit)
        && has(u8::is_ascii_alphabetic)
        && !(has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase))
}

fn is_uuid(v: &str) -> bool {
    let long = v.split('-').map(str::len);
    long.eq([8, 4, 4, 4, 12]) && v.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// A program made it: letters and digits change so often that no word is in it.
fn is_random(v: &str) -> bool {
    v.len() >= 16 && mixed_up(v, 3.3)
}

/// Whether what `v` is made of changes before `most` letters or digits have come,
/// taken over all of it.
fn mixed_up(v: &str, most: f64) -> bool {
    let v = v.trim_end_matches('=');
    let n = v.len();
    if !v.is_ascii() || is_uuid(v) || is_hex(v) {
        return false;
    }
    let count = |f: fn(&u8) -> bool| v.bytes().filter(f).count();
    let digits = count(u8::is_ascii_digit);
    let letters = count(u8::is_ascii_alphabetic);
    let signs = n - digits - letters;
    let known = v
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"+/_-.~".contains(&b));
    if !known || signs > (n / 8).max(2) || letters * 4 < n {
        return false;
    }
    let different = v.bytes().collect::<std::collections::HashSet<_>>().len();
    // How long a word, a number or a stretch of capitals is in it.
    let mean = (n - signs) as f64 / parts(v).len().max(1) as f64;
    let both = count(u8::is_ascii_uppercase) > 0 && count(u8::is_ascii_lowercase) > 0;
    different >= 8
        && match digits {
            0 => both && mean < 2.4,
            1 => both && mean < most,
            _ => mean < most.min(if both { most } else { 3.3 }),
        }
}

// ---------------------------------------------------------------------------
// What is done about it
// ---------------------------------------------------------------------------

/// `text` with every secret in it replaced as [`black_out`] does, and what they were,
/// each kind once. This runs before a note is signed: nobody can take it out of the
/// words afterwards.
pub fn hide(text: &str) -> (String, Vec<&'static str>) {
    let found = secrets(text);
    let mut kinds: Vec<&'static str> = Vec::new();
    for secret in &found {
        if !kinds.contains(&secret.kind) {
            kinds.push(secret.kind);
        }
    }
    (without(text, &found), kinds)
}

/// [`hide`] for the story of a note, which is read under what stands `above` it, its
/// headline and its subject: `Password of the shop` there and the password alone below
/// is one.
pub fn hide_under(above: &[&str], story: &str) -> (String, Vec<&'static str>) {
    let (mut story, mut kinds) = hide(story);
    for above in above {
        if let Some(secret) = under(above, &story) {
            let kind = secret.kind;
            story = without(&story, &[secret]);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    (story, kinds)
}

/// The secret in `story` that is only one under `above`.
fn under(above: &str, story: &str) -> Option<Secret> {
    let above = above.replace(['.', '-'], " ");
    let both = format!("{}: {story}", above.trim());
    let begins = both.len() - story.len();
    let found = secrets(&both).into_iter().find(|s| s.at.start >= begins)?;
    Some(Secret {
        at: found.at.start - begins..found.at.end - begins,
        ..found
    })
}

/// What `content` holds that looks like a live credential, else `None`.
pub fn scan_content_secrets(content: &str) -> Option<&'static str> {
    secrets(content).first().map(|s| s.kind)
}

/// `text` with every secret in it blacked out: `password=[redacted: password]`.
/// Everything around it stays. Done twice it changes nothing.
pub fn black_out(text: &str) -> String {
    without(text, &secrets(text))
}

/// The same with every line where it was, for a file whose lines are named beside what is
/// quoted of it: a key of many lines leaves as many empty ones.
pub fn black_out_in_place(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for s in secrets(text) {
        out.push_str(&text[from..s.at.start]);
        out.push_str(&format!("[redacted: {}]", s.kind));
        let lines = text[s.at.clone()].matches('\n').count();
        out.extend(std::iter::repeat_n('\n', lines));
        from = s.at.end;
    }
    out + &text[from..]
}

fn without(text: &str, secrets: &[Secret]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for s in secrets {
        out.push_str(&text[from..s.at.start]);
        out.push_str(&format!("[redacted: {}]", s.kind));
        from = s.at.end;
    }
    out + &text[from..]
}

/// Why a note is not saved, when one of its parts, each with what it is called,
/// holds a secret. It says which part and never repeats the secret.
///
/// The story is read under the headline and the subject as well: `Password of
/// the shop` above and the password alone below is one.
pub fn refusal(parts: &[(&str, &str)]) -> Option<String> {
    let why = |part: &str, kind: &str| {
        let kind = crate::words::a(kind);
        Some(format!(
            "the {part} holds what looks like {kind}, so the note was not saved. Write it \
             without, and say where it is kept instead"
        ))
    };
    for (part, text) in parts {
        if let Some(kind) = scan_content_secrets(text) {
            return why(part, kind);
        }
    }
    let of = |name: &str| parts.iter().find(|(part, _)| *part == name).map(|p| p.1);
    let story = of("story")?;
    for name in ["headline", "subject"] {
        if let Some(s) = under(of(name).unwrap_or_default(), story) {
            return why("story", s.kind);
        }
    }
    None
}

/// Cap and secret-scan text before it is persisted as a reply.
pub fn scrub(text: &str) -> String {
    scrub_capped(text, REPLY_CAP)
}

pub fn scrub_capped(text: &str, cap: usize) -> String {
    let text = black_out(text);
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
mod tests;
