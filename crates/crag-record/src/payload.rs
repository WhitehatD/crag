//! The payload: an entry's words, for each kind.
//!
//! These types hold the keys this version knows. A payload is never rebuilt
//! from them: the bytes that were signed are what is kept and passed on, so a
//! key from a later version survives.

use crate::json::{Object, Value};
use crate::{hex32, Error, Id, Kind};
use crag_crypto::encoding::{hex, unhex};
use std::collections::BTreeSet;

/// One of the actors behind an entry. A chain of them says who acted,
/// outermost first, in the sense of an RFC 8693 actor chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// `person`, `machine`, `agent`, `session`, `repository`, `workflow`,
    /// `job` or `service`. Any other word is kept and shown as it is.
    pub kind: String,
    pub name: String,
    /// `None` when it is the writer's own claim.
    pub vouched: Option<Vouched>,
}

/// Who says that a link is true, and how they show it. Nothing here checks
/// the proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vouched {
    pub issuer: String,
    pub proof_kind: String,
    pub proof: String,
}

/// An enum whose values a payload writes as words. Each word is said once.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $value:ident = $word:literal,)+ }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($(#[$about])* $value,)+ }

        impl $name {
            /// The word a payload has for it.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$value => $word,)+ }
            }

            pub fn parse(word: &str) -> Option<$name> {
                match word { $($word => Some($name::$value),)+ _ => None }
            }
        }
    };
}

words! {
    /// What a seat allows.
    Role {
        /// May let keys in and remove them, as well as write.
        Owner = "owner",
        Writer = "writer",
    }
}

words! {
    /// How one note relates to another.
    Rel {
        Replaces = "replaces",
        BuildsOn = "builds_on",
        See = "see",
        Unrelated = "unrelated",
    }
}

words! {
    /// Why a note was signed some time after it was saved.
    Late {
        /// Saved before the record knew of it. Its place on its subject was
        /// worked out from dates.
        Migration = "migration",
        /// Its place was recorded when it was saved; only the signature came
        /// later.
        Late = "late",
        /// Put here from another core.
        Moved = "moved",
    }
}

/// Makes the core and its creator's seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Genesis {
    /// The core's name when it was made.
    pub name: String,
    /// What the creator is called in this core.
    pub label: String,
}

/// How a key is let in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LetIn {
    /// It gets a new seat.
    Added {
        key: [u8; 32],
        role: Role,
        /// What the owner calls the new writer.
        label: String,
    },
    /// It takes over the signer's seat, and the signer's key ends here.
    Continues { key: [u8; 32] },
}

/// Ends a seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    /// The id of the entry that made the seat.
    pub seat: Id,
    /// Entries sealed after this use at least this epoch. 0 for a core on no
    /// server.
    pub epoch: u32,
}

/// A file a note names, as it was when the note was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSeen {
    /// From the top of its repository.
    pub path: String,
    /// The SHA-256 of the file, in hex.
    pub sha256: Option<String>,
    /// The commit the repository was at, in hex.
    pub commit: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Note {
    pub story: String,
    pub note_type: String,
    pub headline: Option<String>,
    pub subject: Option<String>,
    pub project: Option<String>,
    pub tags: Option<String>,
    /// What follows the writer's identity: the agent and the session.
    pub chain: Vec<Link>,
    pub files: Vec<FileSeen>,
    /// How this note relates to its parents, each named by its position from
    /// 0. Reading leaves out a relation this version does not know.
    pub refs: Vec<(Rel, u8)>,
    /// Present when the note was signed late.
    pub entered: Option<Late>,
    /// When a note signed late was first saved, in microseconds since the Unix
    /// epoch.
    pub saved_at: Option<u64>,
    /// Who wrote the words of a note that was moved, as a kind and a name
    /// each. It is the mover's word for it.
    pub written_by: Vec<(String, String)>,
}

words! {
    /// What an ask says.
    Asks {
        /// Its writer wants to be asked before something is changed about the note.
        First = "first",
        /// Its writer no longer does.
        Nobody = "none",
    }
}

/// Somebody asks to be asked first about a note, or takes that back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub ask: Asks,
    /// The project of the note and the files it was about, as they were when somebody
    /// asked. Whoever deletes the note does not erase them here.
    pub project: Option<String>,
    pub files: Vec<FileSeen>,
    /// The agent and the session it was said to, when it was.
    pub chain: Vec<Link>,
    /// How the person did it: `said` to an agent, or `typed` as a command. Any
    /// other word is kept and shown as it is.
    pub how: String,
}

/// The words of an entry, by kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Genesis(Genesis),
    Writer(LetIn),
    WriterRemoved(Removed),
    Note(Note),
    Relation(Rel),
    Deletion,
    /// Who the key that signs it says it is.
    Identity(Vec<Link>),
    Ask(Ask),
}

impl Payload {
    pub fn kind(&self) -> Kind {
        match self {
            Payload::Genesis(_) => Kind::Genesis,
            Payload::Writer(_) => Kind::Writer,
            Payload::WriterRemoved(_) => Kind::WriterRemoved,
            Payload::Note(_) => Kind::Note,
            Payload::Relation(_) => Kind::Relation,
            Payload::Deletion => Kind::Deletion,
            Payload::Identity(_) => Kind::Identity,
            Payload::Ask(_) => Kind::Ask,
        }
    }

    /// The object to encode. What is absent or empty is left out with its key.
    pub fn to_object(&self) -> Object {
        let mut o = Object::new();
        let mut put = |key: &str, value: Value| {
            o.insert(key.into(), value);
        };
        match self {
            Payload::Genesis(g) => {
                put("name", text(&g.name));
                put("label", text(&g.label));
            }
            Payload::Writer(LetIn::Added { key, role, label }) => {
                put("how", text("added"));
                put("key", text(&hex(key)));
                put("role", text(role.as_str()));
                put("label", text(label));
            }
            Payload::Writer(LetIn::Continues { key }) => {
                put("how", text("continues"));
                put("key", text(&hex(key)));
            }
            Payload::WriterRemoved(r) => {
                put("seat", text(&r.seat.to_string()));
                put("epoch", Value::Int(r.epoch.into()));
            }
            Payload::Note(n) => {
                put("story", text(&n.story));
                put("type", text(&n.note_type));
                let optional = [
                    ("headline", n.headline.as_deref().map(text)),
                    ("subject", n.subject.as_deref().map(text)),
                    ("project", n.project.as_deref().map(text)),
                    ("tags", n.tags.as_deref().map(text)),
                    ("chain", list_of(&n.chain, link_value)),
                    ("files", list_of(&n.files, file_value)),
                    ("refs", list_of(&n.refs, ref_value)),
                    ("entered", n.entered.map(|late| text(late.as_str()))),
                    ("saved_at", n.saved_at.map(Value::Int)),
                    ("written_by", list_of(&n.written_by, author_value)),
                ];
                for (key, value) in optional {
                    if let Some(value) = value {
                        put(key, value);
                    }
                }
            }
            Payload::Relation(rel) => put("rel", text(rel.as_str())),
            Payload::Deletion => {}
            Payload::Identity(chain) => {
                if let Some(chain) = list_of(chain, link_value) {
                    put("chain", chain);
                }
            }
            Payload::Ask(ask) => {
                put("ask", text(ask.ask.as_str()));
                put("how", text(&ask.how));
                let optional = [
                    ("project", ask.project.as_deref().map(text)),
                    ("files", list_of(&ask.files, file_value)),
                    ("chain", list_of(&ask.chain, link_value)),
                ];
                for (key, value) in optional {
                    if let Some(value) = value {
                        put(key, value);
                    }
                }
            }
        }
        o
    }

    /// Reads the payload of an entry with this many parents. It is not
    /// understood when a required key is missing, a known key has the wrong
    /// form, a relation names a parent the entry does not have, or an entry
    /// that says who may write has a key this version does not know. In any
    /// other kind such a key is ignored.
    pub fn read(kind: Kind, o: &Object, parents: usize) -> Result<Payload, Error> {
        match kind {
            Kind::Genesis => genesis(o).map(Payload::Genesis),
            Kind::Writer => let_in(o).map(Payload::Writer),
            Kind::WriterRemoved => removed(o).map(Payload::WriterRemoved),
            Kind::Note => note(o, parents).map(Payload::Note),
            Kind::Relation => required(o, "rel", |v| Rel::parse(word(v)?)).map(Payload::Relation),
            Kind::Deletion => Some(Payload::Deletion),
            Kind::Identity => required(o, "chain", chain).map(Payload::Identity),
            Kind::Ask => ask(o).map(Payload::Ask),
        }
        .ok_or(Error::Form("its words are not in the known form"))
    }
}

// --- Writing

fn text(value: &str) -> Value {
    Value::Str(value.into())
}

fn texts<const N: usize>(values: [&str; N]) -> Value {
    Value::List(values.map(text).into())
}

/// `None` for an empty list, which is left out with its key.
fn list_of<T>(items: &[T], value: impl Fn(&T) -> Value) -> Option<Value> {
    (!items.is_empty()).then(|| Value::List(items.iter().map(value).collect()))
}

fn link_value(link: &Link) -> Value {
    match &link.vouched {
        None => texts([&link.kind, &link.name]),
        Some(v) => texts([&link.kind, &link.name, &v.issuer, &v.proof_kind, &v.proof]),
    }
}

fn file_value(file: &FileSeen) -> Value {
    let or_unknown = |hash: &'_ Option<String>| hash.clone().unwrap_or_default();
    texts([
        &file.path,
        &or_unknown(&file.sha256),
        &or_unknown(&file.commit),
    ])
}

fn ref_value((rel, parent): &(Rel, u8)) -> Value {
    Value::List(vec![text(rel.as_str()), Value::Int((*parent).into())])
}

fn author_value((kind, name): &(String, String)) -> Value {
    texts([kind, name])
}

// --- Reading. `None` is a payload that is not understood.

fn genesis(o: &Object) -> Option<Genesis> {
    only(o, &["name", "label"])?;
    Some(Genesis {
        name: required(o, "name", string)?,
        label: required(o, "label", string)?,
    })
}

fn let_in(o: &Object) -> Option<LetIn> {
    let key = required(o, "key", |v| hex32(word(v)?))?;
    match required(o, "how", word)? {
        "added" => {
            only(o, &["key", "how", "role", "label"])?;
            Some(LetIn::Added {
                key,
                role: required(o, "role", |v| Role::parse(word(v)?))?,
                label: required(o, "label", string)?,
            })
        }
        "continues" => {
            only(o, &["key", "how"])?;
            Some(LetIn::Continues { key })
        }
        _ => None,
    }
}

fn removed(o: &Object) -> Option<Removed> {
    only(o, &["seat", "epoch"])?;
    Some(Removed {
        seat: Id(required(o, "seat", |v| hex32(word(v)?))?),
        epoch: required(o, "epoch", number)?.try_into().ok()?,
    })
}

fn note(o: &Object, parents: usize) -> Option<Note> {
    let note = Note {
        story: required(o, "story", string)?,
        note_type: required(o, "type", string)?,
        headline: optional(o, "headline", string)?,
        subject: optional(o, "subject", string)?,
        project: optional(o, "project", string)?,
        tags: optional(o, "tags", string)?,
        chain: optional(o, "chain", chain)?.unwrap_or_default(),
        files: optional(o, "files", |v| list(v, file))?.unwrap_or_default(),
        refs: optional(o, "refs", |v| refs(v, parents))?.unwrap_or_default(),
        entered: optional(o, "entered", |v| Late::parse(word(v)?))?,
        saved_at: optional(o, "saved_at", number)?,
        written_by: optional(o, "written_by", |v| list(v, author))?.unwrap_or_default(),
    };
    let dated = note.saved_at.is_none() || note.entered.is_some();
    let authored = note.written_by.is_empty() || note.entered == Some(Late::Moved);
    (dated && authored).then_some(note)
}

fn ask(o: &Object) -> Option<Ask> {
    Some(Ask {
        ask: required(o, "ask", |v| Asks::parse(word(v)?))?,
        project: optional(o, "project", string)?,
        files: optional(o, "files", |v| list(v, file))?.unwrap_or_default(),
        chain: optional(o, "chain", chain)?.unwrap_or_default(),
        how: required(o, "how", string)?,
    })
}

/// Nothing when the object has a key that is not one of these.
fn only(o: &Object, known: &[&str]) -> Option<()> {
    o.keys().all(|k| known.contains(&k.as_str())).then_some(())
}

fn required<'a, T>(o: &'a Object, key: &str, read: impl Fn(&'a Value) -> Option<T>) -> Option<T> {
    read(o.get(key)?)
}

/// `Some(None)` when the key is absent, `None` when its value is not in the
/// form it should have.
fn optional<'a, T>(
    o: &'a Object,
    key: &str,
    read: impl Fn(&'a Value) -> Option<T>,
) -> Option<Option<T>> {
    match o.get(key) {
        None => Some(None),
        Some(value) => read(value).map(Some),
    }
}

fn word(v: &Value) -> Option<&str> {
    match v {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn string(v: &Value) -> Option<String> {
    word(v).map(String::from)
}

fn number(v: &Value) -> Option<u64> {
    match v {
        Value::Int(n) => Some(*n),
        _ => None,
    }
}

/// A list with something in it: an empty one is left out with its key.
fn list<'a, T>(v: &'a Value, each: impl Fn(&'a Value) -> Option<T>) -> Option<Vec<T>> {
    match v {
        Value::List(items) if !items.is_empty() => items.iter().map(each).collect(),
        _ => None,
    }
}

fn chain(v: &Value) -> Option<Vec<Link>> {
    list(v, |link| {
        let texts = list(link, word)?;
        let (kind, name, vouched) = match texts[..] {
            [kind, name] => (kind, name, None),
            [kind, name, issuer, proof_kind, proof] => {
                let vouched = Vouched {
                    issuer: issuer.into(),
                    proof_kind: proof_kind.into(),
                    proof: proof.into(),
                };
                (kind, name, Some(vouched))
            }
            _ => return None,
        };
        Some(Link {
            kind: kind.into(),
            name: name.into(),
            vouched,
        })
    })
}

fn author(v: &Value) -> Option<(String, String)> {
    let [kind, name] = list(v, string)?.try_into().ok()?;
    Some((kind, name))
}

fn file(v: &Value) -> Option<FileSeen> {
    let [path, sha256, commit] = list(v, string)?.try_into().ok()?;
    Some(FileSeen {
        path,
        sha256: hash(sha256, &[32])?,
        commit: hash(commit, &[20, 32])?,
    })
}

/// A hash of one of these sizes in hex, or `Some(None)` for "", which says
/// that it is not known.
fn hash(text: String, sizes: &[usize]) -> Option<Option<String>> {
    if text.is_empty() {
        return Some(None);
    }
    let size = unhex(&text).ok()?.len();
    sizes.contains(&size).then_some(Some(text))
}

fn refs(v: &Value, parents: usize) -> Option<Vec<(Rel, u8)>> {
    let all = list(v, |item| match item {
        Value::List(pair) => match pair.as_slice() {
            [Value::Str(rel), Value::Int(parent)] if *parent < parents as u64 => {
                Some((Rel::parse(rel), u8::try_from(*parent).ok()?))
            }
            _ => None,
        },
        _ => None,
    })?;
    let named: BTreeSet<u8> = all.iter().map(|(_, parent)| *parent).collect();
    if named.len() != all.len() {
        return None;
    }
    let known = |(rel, parent): (Option<Rel>, u8)| Some((rel?, parent));
    Some(all.into_iter().filter_map(known).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;

    fn read(kind: Kind, payload: &str, parents: usize) -> Option<Payload> {
        let object = json::decode(payload.as_bytes()).unwrap_or_else(|e| panic!("{payload}: {e}"));
        Payload::read(kind, &object, parents).ok()
    }

    fn written(payload: &Payload) -> String {
        String::from_utf8(json::encode(&payload.to_object()).unwrap()).unwrap()
    }

    fn link(kind: &str, name: &str) -> Link {
        Link {
            kind: kind.into(),
            name: name.into(),
            vouched: None,
        }
    }

    const HEX: &str = "0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d";

    #[test]
    fn a_note_with_everything_is_read_as_it_was_written() {
        let note = Payload::Note(Note {
            story: "Two\nlines".into(),
            note_type: "decision".into(),
            headline: Some("A headline".into()),
            subject: Some("deploy.key".into()),
            project: Some("".into()),
            tags: Some("a,b".into()),
            chain: vec![
                link("agent", "codex"),
                Link {
                    vouched: Some(Vouched {
                        issuer: "https://issuer.example".into(),
                        proof_kind: "jwt".into(),
                        proof: "e30".into(),
                    }),
                    ..link("job", "4812")
                },
            ],
            files: vec![
                FileSeen {
                    path: "a.rs".into(),
                    sha256: Some(HEX.into()),
                    commit: Some(HEX[..40].into()),
                },
                FileSeen {
                    path: "b.rs".into(),
                    sha256: None,
                    commit: None,
                },
            ],
            refs: vec![(Rel::Replaces, 1), (Rel::BuildsOn, 0)],
            entered: Some(Late::Moved),
            saved_at: Some(5),
            written_by: vec![("person".into(), "cleo".into())],
        });
        let commit = &HEX[..40];
        let text = [
            r#"{"chain":[["agent","codex"],["job","4812","https://issuer.example","jwt","e30"]],"#,
            r#""entered":"moved","#,
            &format!(r#""files":[["a.rs","{HEX}","{commit}"],["b.rs","",""]],"#),
            r#""headline":"A headline","project":"","refs":[["replaces",1],["builds_on",0]],"#,
            r#""saved_at":5,"story":"Two\nlines","subject":"deploy.key","tags":"a,b","#,
            r#""type":"decision","written_by":[["person","cleo"]]}"#,
        ]
        .concat();
        assert_eq!(written(&note), text);
        assert_eq!(read(Kind::Note, &text, 2), Some(note));
    }

    #[test]
    fn what_a_note_does_not_have_is_left_out() {
        let note = Payload::Note(Note {
            story: "s".into(),
            note_type: "t".into(),
            ..Note::default()
        });
        assert_eq!(written(&note), r#"{"story":"s","type":"t"}"#);
        assert_eq!(read(Kind::Note, &written(&note), 0), Some(note));
    }

    #[test]
    fn the_other_kinds_are_read_as_they_were_written() {
        let key = hex32(HEX).unwrap();
        let added = |role| {
            Payload::Writer(LetIn::Added {
                key,
                role,
                label: "ben".into(),
            })
        };
        let genesis = Payload::Genesis(Genesis {
            name: "acme/backend".into(),
            label: "ana".into(),
        });
        let removed = Payload::WriterRemoved(Removed {
            seat: Id(key),
            epoch: u32::MAX,
        });
        let identity = Payload::Identity(vec![link("person", "ana"), link("machine", "laptop")]);
        let asks = |ask, chain, how: &str| Ask {
            ask,
            project: None,
            files: Vec::new(),
            chain,
            how: how.into(),
        };
        let about = Ask {
            project: Some("shop".into()),
            files: vec![FileSeen {
                path: "a.rs".into(),
                sha256: Some(HEX.into()),
                commit: None,
            }],
            ..asks(Asks::First, vec![], "said")
        };
        for (payload, text) in [
            (genesis, r#"{"label":"ana","name":"acme/backend"}"#),
            (
                added(Role::Owner),
                r#"{"how":"added","key":"HEX","label":"ben","role":"owner"}"#,
            ),
            (
                added(Role::Writer),
                r#"{"how":"added","key":"HEX","label":"ben","role":"writer"}"#,
            ),
            (
                Payload::Writer(LetIn::Continues { key }),
                r#"{"how":"continues","key":"HEX"}"#,
            ),
            (removed, r#"{"epoch":4294967295,"seat":"HEX"}"#),
            (Payload::Relation(Rel::See), r#"{"rel":"see"}"#),
            (Payload::Relation(Rel::Unrelated), r#"{"rel":"unrelated"}"#),
            (Payload::Deletion, "{}"),
            (
                identity,
                r#"{"chain":[["person","ana"],["machine","laptop"]]}"#,
            ),
            (
                Payload::Ask(asks(Asks::First, vec![link("agent", "codex")], "said")),
                r#"{"ask":"first","chain":[["agent","codex"]],"how":"said"}"#,
            ),
            (
                Payload::Ask(about),
                r#"{"ask":"first","files":[["a.rs","HEX",""]],"how":"said","project":"shop"}"#,
            ),
            (
                Payload::Ask(asks(Asks::Nobody, vec![], "typed")),
                r#"{"ask":"none","how":"typed"}"#,
            ),
        ] {
            let text = text.replace("HEX", HEX);
            assert_eq!(written(&payload), text);
            assert_eq!(read(payload.kind(), &text, 0), Some(payload));
        }
    }

    #[test]
    fn a_later_versions_key_is_ignored_where_no_rule_depends_on_it() {
        // `0` sorts before every key there is.
        let with = |known: &str| {
            known
                .replace('{', r#"{"0":[1],"#)
                .replace("],}", "]}")
                .to_string()
        };
        for (kind, payload) in [
            (Kind::Note, r#"{"story":"s","type":"t"}"#),
            (Kind::Relation, r#"{"rel":"see"}"#),
            (Kind::Deletion, "{}"),
            (Kind::Identity, r#"{"chain":[["person","ana"]]}"#),
            (Kind::Ask, r#"{"ask":"first","how":"by a nod"}"#),
        ] {
            let known = read(kind, payload, 0);
            assert!(known.is_some());
            assert_eq!(read(kind, &with(payload), 0), known, "{payload}");
        }
        for (kind, payload) in [
            (Kind::Genesis, r#"{"label":"a","name":"b"}"#),
            (
                Kind::Writer,
                r#"{"how":"added","key":"HEX","label":"b","role":"writer"}"#,
            ),
            (Kind::Writer, r#"{"how":"continues","key":"HEX"}"#),
            (Kind::WriterRemoved, r#"{"epoch":0,"seat":"HEX"}"#),
        ] {
            let payload = payload.replace("HEX", HEX);
            assert!(read(kind, &payload, 0).is_some());
            assert_eq!(read(kind, &with(&payload), 0), None, "{payload}");
        }
    }

    #[test]
    fn a_relation_a_later_version_adds_is_left_out_of_a_notes() {
        let refs = |refs: &str| {
            let text = format!(r#"{{"refs":{refs},"story":"s","type":"t"}}"#);
            match read(Kind::Note, &text, 2)? {
                Payload::Note(note) => Some(note.refs),
                other => panic!("{other:?}"),
            }
        };
        let known = Some(vec![(Rel::See, 1)]);
        assert_eq!(refs(r#"[["disputes",0],["see",1]]"#), known);
        assert_eq!(refs(r#"[["disputes",0]]"#), Some(vec![]));
        // It still has to name a parent, and one no other relation names.
        assert_eq!(refs(r#"[["disputes",2]]"#), None);
        assert_eq!(refs(r#"[["disputes",0],["see",0]]"#), None);
        assert_eq!(read(Kind::Relation, r#"{"rel":"disputes"}"#, 2), None);
    }

    /// `HEX` stands for 64 characters of hex.
    #[test]
    fn a_note_in_another_form_is_not_understood() {
        // What goes before the story, in a note with two parents.
        let note = |before: &str| {
            let text = format!(r#"{{{before}"story":"s","type":"t"}}"#).replace("HEX", HEX);
            read(Kind::Note, &text, 2)
        };
        for good in [
            "",
            r#""chain":[["a","b"]],"#,
            r#""chain":[["a","b","c","d","e"]],"#,
            r#""files":[["p","HEX","HEX"]],"#,
            r#""refs":[["see",0],["see",1]],"#,
            r#""entered":"late","#,
            r#""entered":"late","saved_at":5,"#,
        ] {
            assert!(note(good).is_some(), "{good}");
        }
        for bad in [
            r#""headline":1,"#,
            r#""project":[],"#,
            r#""chain":[],"#,
            r#""chain":"ana","#,
            r#""chain":["ana"],"#,
            r#""chain":[[]],"#,
            r#""chain":[["a"]],"#,
            r#""chain":[["a","b","c"]],"#,
            r#""chain":[["a","b","c","d"]],"#,
            r#""chain":[["a","b","c","d","e","f"]],"#,
            r#""chain":[["a",1]],"#,
            r#""files":[],"#,
            r#""files":[["p",""]],"#,
            r#""files":[["p","0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d0a0b0c0d",""]],"#,
            r#""files":[["p","","0a0b"]],"#,
            r#""files":[["p","","main"]],"#,
            r#""files":[["p","","0A0B0C0D0A0B0C0D0A0B0C0D0A0B0C0D0A0B0C0D"]],"#,
            r#""refs":[],"#,
            r#""refs":[["see",2]],"#,
            r#""refs":[["see",256]],"#,
            r#""refs":[["see","0"]],"#,
            r#""refs":[["see"]],"#,
            r#""refs":[["see",0,1]],"#,
            r#""refs":["see",0],"#,
            r#""refs":[["see",0],["replaces",0]],"#,
            r#""entered":"yesterday","#,
            r#""saved_at":5,"#,
            r#""entered":"late","saved_at":"5","#,
        ] {
            assert_eq!(note(bad), None, "{bad}");
        }
        for bad in [
            r#"{"type":"t"}"#,
            r#"{"story":"s"}"#,
            r#"{"story":1,"type":"t"}"#,
            r#"{"story":"s","type":["t"]}"#,
            r#"{"story":"s","subject":1,"type":"t"}"#,
            r#"{"story":"s","tags":["a"],"type":"t"}"#,
            r#"{"story":"s","type":"t","written_by":[["person","c"]]}"#,
            r#"{"entered":"late","story":"s","type":"t","written_by":[["person","c"]]}"#,
            r#"{"entered":"moved","story":"s","type":"t","written_by":[]}"#,
            // Who wrote a moved note is a name. It never carries a proof.
            r#"{"entered":"moved","story":"s","type":"t","written_by":[["a","b","c","d","e"]]}"#,
        ] {
            assert_eq!(read(Kind::Note, bad, 2), None, "{bad}");
        }
    }

    #[test]
    fn another_kind_in_another_form_is_not_understood() {
        use Kind::{Ask, Genesis, Identity, Relation, Writer, WriterRemoved};
        for (kind, bad) in [
            (Genesis, r#"{"label":"a"}"#),
            (Genesis, r#"{"name":"a"}"#),
            (Genesis, r#"{"label":1,"name":"a"}"#),
            (Writer, r#"{"how":"continues"}"#),
            (Writer, r#"{"key":"HEX"}"#),
            (Writer, r#"{"how":"continues","key":"0a"}"#),
            (Writer, r#"{"how":"continues","key":"HEXHEX"}"#),
            (Writer, r#"{"how":"borrows","key":"HEX"}"#),
            (Writer, r#"{"how":"added","key":"HEX"}"#),
            (Writer, r#"{"how":"added","key":"HEX","label":"b"}"#),
            (Writer, r#"{"how":"added","key":"HEX","role":"writer"}"#),
            (
                Writer,
                r#"{"how":"added","key":"HEX","label":"b","role":"guest"}"#,
            ),
            // The label stays with the seat, whichever key has it.
            (Writer, r#"{"how":"continues","key":"HEX","label":"b"}"#),
            (Writer, r#"{"how":"continues","key":"HEX","role":"owner"}"#),
            (WriterRemoved, r#"{"epoch":0}"#),
            (WriterRemoved, r#"{"epoch":0,"seat":"x"}"#),
            (WriterRemoved, r#"{"seat":"HEX"}"#),
            (WriterRemoved, r#"{"epoch":4294967296,"seat":"HEX"}"#),
            (Relation, "{}"),
            (Relation, r#"{"rel":1}"#),
            (Identity, "{}"),
            (Identity, r#"{"chain":[]}"#),
            (Ask, "{}"),
            (Ask, r#"{"ask":"first"}"#),
            (Ask, r#"{"how":"said"}"#),
            (Ask, r#"{"ask":"second","how":"said"}"#),
            (Ask, r#"{"ask":"first","chain":[],"how":"said"}"#),
            (Ask, r#"{"ask":"first","files":[],"how":"said"}"#),
            (Ask, r#"{"ask":"first","files":["a.rs"],"how":"said"}"#),
            (Ask, r#"{"ask":"first","how":"said","project":1}"#),
        ] {
            let bad = bad.replace("HEX", HEX);
            assert_eq!(read(kind, &bad, 2), None, "{kind:?} {bad}");
        }
    }
}
