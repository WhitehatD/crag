use super::*;
use crag_crypto::encoding::base64;
use crag_crypto::{ed25519::SigningKey, Message};
use crag_release::{hex_sha256, Lock};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};

const TARGET: &str = "a-computer";

/// A key of a release, as `ssh-keygen` would have it.
struct Key(SigningKey);

fn strings(parts: &[&[u8]]) -> Vec<u8> {
    let one = |p: &&[u8]| [&(p.len() as u32).to_be_bytes()[..], p].concat();
    parts.iter().flat_map(one).collect()
}

impl Key {
    fn blob(&self) -> Vec<u8> {
        let key = self.0.verifying_key();
        strings(&[b"ssh-ed25519", key.as_bytes()])
    }

    fn public(&self) -> String {
        format!("ssh-ed25519 {} a test", base64(&self.blob()))
    }

    fn sign(&self, text: &[u8]) -> String {
        let hash = crag_crypto::sha256(Message::external(text));
        let named: [&[u8]; 3] = [b"update@crag.sh", b"", b"sha256"];
        let signed = [&b"SSHSIG"[..], &strings(&named), &strings(&[&hash])].concat();
        let signature = self.0.sign(Message::external(&signed));
        let signature = strings(&[b"ssh-ed25519", &signature]);
        let all = [
            &b"SSHSIG\0\0\0\x01"[..],
            &strings(&[&self.blob()]),
            &strings(&named),
            &strings(&[&signature]),
        ];
        format!(
            "-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n",
            base64(&all.concat())
        )
    }
}

/// What a server gives, by path, and what it was asked for.
type Files = Arc<Mutex<(BTreeMap<String, Vec<u8>>, Vec<String>)>>;

/// Releases as GitHub has them, and a computer that asks for them.
struct Bed {
    files: Files,
    url: String,
    owner: Key,
    spare: Key,
    home: PathBuf,
}

impl Bed {
    fn new(tag: &str) -> Bed {
        let home = std::env::temp_dir().join(format!("crag-update-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let bin = home.join(".crag").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let name = format!("crag{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(bin.join(name), "the crag that runs").unwrap();
        let files = Files::default();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases", listener.local_addr().unwrap());
        let served = files.clone();
        std::thread::spawn(move || {
            for mut to in listener.incoming().flatten() {
                let mut lines = BufReader::new(to.try_clone().unwrap()).lines();
                let first = lines.next().and_then(Result::ok).unwrap_or_default();
                let head: Vec<String> = lines
                    .map_while(Result::ok)
                    .take_while(|l| !l.is_empty())
                    .collect();
                let path = first.split(' ').nth(1).unwrap_or_default().to_string();
                let mut files = served.lock().unwrap();
                let path = path.strip_prefix("/releases/").unwrap_or(&path).to_string();
                let found = files.0.get(&path).cloned();
                files.1.push(format!("{path} {}", head.join("|")));
                drop(files);
                let (code, body) = match found {
                    Some(body) if body == b"500" => ("500 Broken", body),
                    Some(body) => ("200 OK", body),
                    None => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = to.write_all(head.as_bytes());
                let _ = to.write_all(&body);
            }
        });
        Bed {
            files,
            url,
            owner: Key(SigningKey::generate().unwrap()),
            spare: Key(SigningKey::generate().unwrap()),
            home,
        }
    }

    fn here(&self, version: &str) -> Here {
        let crag_home = self.home.join(".crag");
        let mut here = Here {
            db: crag_home.join("engine.db"),
            home: self.home.clone(),
            crag_home,
            exe: PathBuf::new(),
            target: Some(TARGET),
            version: Version::parse(version).unwrap(),
            trust: Trust::with_keys(&self.owner.public(), &self.spare.public()),
            set: Vec::new(),
            mirror: Some(self.url.clone()),
        };
        here.exe = here.place();
        here
    }

    fn put(&self, path: &str, body: &[u8]) {
        let mut files = self.files.lock().unwrap();
        files.0.insert(path.into(), body.to_vec());
    }

    fn take(&self, path: &str) {
        self.files.lock().unwrap().0.remove(path).unwrap();
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.files.lock().unwrap().1)
    }

    /// Puts a release out as the newest, signed with these keys.
    fn release(&self, version: &str, keys: &[&Key], change: impl FnOnce(&mut Value)) {
        let program = format!("crag {version}").repeat(1000).into_bytes();
        let packed = zstd::encode_all(&program[..], 3).unwrap();
        let file = format!("crag-v{version}-{TARGET}.zst");
        let mut text = json!({
            "format": 1, "version": version, "from": "1.2.0",
            "programs": {TARGET: {
                "file": file, "size": packed.len(), "sha256": hex_sha256(&packed),
                "program_size": program.len(), "program_sha256": hex_sha256(&program),
            }},
        });
        change(&mut text);
        let text = text.to_string().into_bytes();
        let signed: String = keys.iter().map(|k| k.sign(&text)).collect();
        let at = |file: &str| format!("download/v{version}/{file}");
        self.put("latest/download/update.json", &text);
        self.put(&at("update.json"), &text);
        self.put(&at("update.json.sig"), signed.as_bytes());
        self.put(&at(&file), &packed);
    }

    fn both(&self) -> [&Key; 2] {
        [&self.owner, &self.spare]
    }
}

fn waits(version: &str) -> State {
    State {
        waits: Some(version.into()),
        ..State::default()
    }
}

/// The versions that go in and wait, and what is said.
fn found(here: &Here, state: &State) -> (Option<String>, Option<String>, Option<String>) {
    let f = look(here, state).unwrap();
    (
        f.goes_in.map(|o| o.release.version.to_string()),
        f.waits.map(|v| v.to_string()),
        f.said,
    )
}

fn some(version: &str) -> Option<String> {
    Some(version.into())
}

#[test]
fn a_release_goes_in_at_the_second_look() {
    let bed = Bed::new("second");
    let here = bed.here("1.2.0");
    assert_eq!(
        found(&here, &State::default()),
        (None, None, None),
        "nothing is out"
    );
    bed.release("1.2.0", &bed.both(), |_| {});
    assert_eq!(
        found(&here, &State::default()),
        (None, None, None),
        "this very one"
    );
    bed.release("1.2.1", &bed.both(), |_| {});
    assert_eq!(found(&here, &State::default()), (None, some("1.2.1"), None));
    assert_eq!(found(&here, &waits("1.2.1")), (some("1.2.1"), None, None));
    // One that is older than this crag never does, signed or not.
    let newer = bed.here("1.3.0");
    assert_eq!(found(&newer, &waits("1.2.1")), (None, None, None));
}

#[test]
fn a_release_a_day_does_not_keep_all_of_them_out() {
    let bed = Bed::new("daily");
    bed.release("1.2.1", &bed.both(), |_| {});
    bed.release("1.2.2", &bed.both(), |_| {});
    let here = bed.here("1.2.0");
    assert_eq!(
        found(&here, &waits("1.2.1")),
        (some("1.2.1"), some("1.2.2"), None)
    );
}

#[test]
fn one_that_was_taken_back_meanwhile_does_not_go_in() {
    let bed = Bed::new("back");
    let here = bed.here("1.2.0");
    bed.release("1.2.1", &bed.both(), |_| {});
    // Its signature is taken away: how the owner stops one that is out.
    bed.take("download/v1.2.1/update.json.sig");
    let (goes_in, next, said) = found(&here, &waits("1.2.1"));
    assert_eq!((goes_in, next), (None, None));
    assert_eq!(
        said.unwrap(),
        "crag 1.2.1 is out, and does not go in: signed by nobody, and 2 of 3 are needed \
         (GitHub's release workflow: not signed; the owner's key: not signed; the owner's spare \
         key: not signed)"
    );
    // The whole release is, and the one before is the newest again.
    bed.take("download/v1.2.1/update.json");
    bed.release("1.2.0", &bed.both(), |_| {});
    assert_eq!(found(&here, &waits("1.2.1")), (None, None, None));
    // Something else is out under its number.
    bed.release("1.2.3", &bed.both(), |_| {});
    let other = bed.files.lock().unwrap().0["download/v1.2.3/update.json"].clone();
    let signed = bed.files.lock().unwrap().0["download/v1.2.3/update.json.sig"].clone();
    bed.put("download/v1.2.1/update.json", &other);
    bed.put("download/v1.2.1/update.json.sig", &signed);
    assert_eq!(found(&here, &waits("1.2.1")), (None, some("1.2.3"), None));
}

#[test]
fn one_signature_is_not_enough_and_neither_are_two_of_one_key() {
    let bed = Bed::new("one");
    let here = bed.here("1.2.0");
    let stranger = Key(SigningKey::generate().unwrap());
    let sets: [&[&Key]; 5] = [
        &[],
        &[&bed.owner],
        &[&bed.spare],
        &[&bed.owner, &bed.owner],
        &[&bed.owner, &stranger],
    ];
    for (n, keys) in sets.into_iter().enumerate() {
        bed.release("1.2.1", keys, |_| {});
        let (goes_in, next, said) = found(&here, &waits("1.2.1"));
        assert!(goes_in.is_none() && next.is_none() && said.is_some(), "{n}");
    }
    // A file that is not the one that was signed.
    bed.release("1.2.1", &bed.both(), |_| {});
    let path = "download/v1.2.1/update.json";
    let mut text = bed.files.lock().unwrap().0[path].clone();
    text.push(b' ');
    bed.put(path, &text);
    bed.put("latest/download/update.json", &text);
    assert_eq!(found(&here, &waits("1.2.1")).0, None);
}

#[test]
fn a_release_that_asks_something_or_is_for_others_waits_for_a_person() {
    let bed = Bed::new("person");
    let here = bed.here("1.2.0");
    bed.release("2.0.0", &bed.both(), |r| r["from"] = json!("1.9.0"));
    let (goes_in, next, said) = found(&here, &waits("2.0.0"));
    assert_eq!((goes_in, next), (None, None));
    assert!(said.unwrap().contains("yours to decide"));
    let newer = bed.here("1.9.0");
    assert_eq!(found(&newer, &waits("2.0.0")).0, some("2.0.0"));
    bed.release("2.0.1", &bed.both(), |r| {
        let programs = r["programs"].as_object_mut().unwrap();
        let program = programs.remove(TARGET).unwrap();
        programs.insert("another-computer".into(), program);
    });
    let said = found(&newer, &waits("2.0.1")).2;
    assert!(said
        .unwrap()
        .ends_with("it was not built for this computer"));
}

#[test]
fn one_that_did_not_get_in_three_times_is_left_and_the_next_one_is_not() {
    let bed = Bed::new("failed");
    let here = bed.here("1.2.0");
    bed.release("1.2.1", &bed.both(), |_| {});
    let failed = |times| State {
        failed: Some(Failed {
            version: "1.2.1".into(),
            why: "it does not start".into(),
            times,
        }),
        ..waits("1.2.1")
    };
    for times in [1, 2] {
        assert_eq!(found(&here, &failed(times)), (some("1.2.1"), None, None));
    }
    let state = failed(3);
    assert_eq!(found(&here, &state), (None, None, None));
    bed.release("1.2.2", &bed.both(), |_| {});
    assert_eq!(found(&here, &state), (None, some("1.2.2"), None));
}

#[test]
fn a_server_that_does_not_answer_is_trouble_and_one_without_the_file_is_not() {
    let bed = Bed::new("none");
    let here = bed.here("1.2.0");
    assert!(look(&here, &State::default()).is_ok());
    bed.put("latest/download/update.json", b"500");
    assert!(look(&here, &State::default()).is_err());
    bed.put(
        "latest/download/update.json",
        b"<html>sign in to the network</html>",
    );
    assert!(look(&here, &State::default()).is_err());
    let gone = Here {
        mirror: Some("http://127.0.0.1:1".into()),
        ..bed.here("1.2.0")
    };
    let why = look(&gone, &State::default()).err().unwrap().to_string();
    assert!(why.contains("cannot be reached"), "{why}");
}

/// What a server learns: that somebody asks for the newest crag. Nothing of this computer.
#[test]
fn a_request_says_nothing_of_who_asks() {
    let bed = Bed::new("asks");
    let here = bed.here("1.2.0");
    bed.release("1.2.1", &bed.both(), |_| {});
    bed.asked();
    look(&here, &State::default()).unwrap();
    let asked = bed.asked();
    assert_eq!(asked.len(), 3, "{asked:?}");
    for request in &asked {
        let heads = request.split_once(' ').unwrap().1.split('|');
        for head in heads {
            let (name, value) = head.split_once(": ").unwrap();
            let name = name.to_lowercase();
            assert!(["host", "user-agent", "accept"].contains(&&*name), "{head}");
            assert!(name != "user-agent" || value == "crag", "{head}");
        }
    }
    // While nothing newer is out, one small file is asked for and no other.
    look(&bed.here("1.2.1"), &State::default()).unwrap();
    assert_eq!(bed.asked().len(), 1);
}

#[test]
fn a_program_is_what_was_signed_or_it_is_not_kept() {
    let bed = Bed::new("program");
    bed.release("1.2.1", &bed.both(), |_| {});
    let here = bed.here("1.2.0");
    let opened = here.opened(Version::parse("1.2.1").unwrap(), None).unwrap();
    let opened = opened.unwrap();
    assert_eq!(opened.locks, [Lock::Owner, Lock::Spare]);
    let program = &opened.release.programs[TARGET];
    let path = format!("download/v1.2.1/{}", program.file);
    let url = format!("{}/{path}", bed.url);
    let to = bed.home.join("fetched");
    fetch::program(&url, program, &to).unwrap();
    assert_eq!(
        std::fs::read(&to).unwrap(),
        "crag 1.2.1".repeat(1000).as_bytes()
    );
    let right = bed.files.lock().unwrap().0[&path].clone();
    let mut changed = right.clone();
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    let others = [
        ("one bit", changed),
        ("one byte more", [&right[..], b"x"].concat()),
        ("one byte less", right[..right.len() - 1].to_vec()),
        (
            "another program",
            zstd::encode_all(&b"another"[..], 3).unwrap(),
        ),
        // Small, and much larger once it is unpacked.
        (
            "a bomb",
            zstd::encode_all(std::io::repeat(0).take_of(1 << 28), 3).unwrap(),
        ),
        ("nothing", Vec::new()),
    ];
    for (what, body) in others {
        bed.put(&path, &body);
        assert!(fetch::program(&url, program, &to).is_err(), "{what}");
        assert!(!to.exists(), "{what} is left");
    }
    // The right file, with another program in it than was said.
    bed.put(&path, &right);
    let mut other = program.clone();
    other.program_sha256 = hex_sha256(b"another");
    assert!(fetch::program(&url, &other, &to).is_err() && !to.exists());
    bed.take(&path);
    let why = fetch::program(&url, program, &to).unwrap_err().to_string();
    assert!(why.ends_with("is not there"), "{why}");
}

trait TakeOf: std::io::Read + Sized {
    fn take_of(self, bytes: u64) -> std::io::Take<Self> {
        self.take(bytes)
    }
}
impl<T: std::io::Read> TakeOf for T {}

#[test]
fn only_a_crag_the_installer_put_there_replaces_itself() {
    let bed = Bed::new("ours");
    let here = bed.here("1.2.0");
    assert_eq!(here.off(), None);
    let with = |change: &dyn Fn(&mut Here)| {
        let mut here = bed.here("1.2.0");
        change(&mut here);
        here.off().unwrap_or_default()
    };
    assert!(with(&|h| h.target = None).contains("built from source"));
    let elsewhere = bed.home.join("crag");
    std::fs::write(&elsewhere, "").unwrap();
    let said = with(&|h| h.exe = elsewhere.clone());
    assert!(said.contains("not where its installer puts it"), "{said}");
    let keyless = with(&|h| h.trust = Trust::with_keys("# none", "# none"));
    assert!(keyless.contains("knows no key"), "{keyless}");
    #[cfg(unix)]
    {
        let at = here.place();
        std::fs::rename(&at, bed.home.join("managed")).unwrap();
        std::os::unix::fs::symlink(bed.home.join("managed"), &at).unwrap();
        assert!(here.off().unwrap().contains("another program manages"));
    }
}

#[test]
fn it_is_off_where_somebody_said_so() {
    let bed = Bed::new("off");
    let with = |set: &[&'static str]| {
        let here = Here {
            set: set.to_vec(),
            ..bed.here("1.2.0")
        };
        here.off()
    };
    assert_eq!(with(&["CI"]).unwrap(), "CI is set");
    assert_eq!(with(&["DO_NOT_TRACK"]).unwrap(), "DO_NOT_TRACK is set");
    let here = bed.here("1.2.0");
    command(&["off".into()], &here).unwrap();
    let said = here.off().unwrap();
    assert_eq!(said, "you turned them off. `crag update on` turns them on");
    command(&["on".into()], &here).unwrap();
    assert_eq!(here.off(), None);
    // Who asked for it has it, though nothing else may be sent. A build machine has not.
    assert_eq!(with(&["DO_NOT_TRACK"]), None);
    assert_eq!(with(&["CI", "DO_NOT_TRACK"]).unwrap(), "CI is set");
    assert_eq!(with(&["CRAG_NO_UPDATE"]).unwrap(), "CRAG_NO_UPDATE is set");
    crag_core::keep::change(&here.crag_home, |kept| {
        kept.begin_pause(stamp::now_micros(), None);
    })
    .unwrap();
    assert!(here.off().unwrap().contains("paused"));
    // What cannot be read may have been a no.
    let file = here.crag_home.join("update.toml");
    std::fs::write(&file, "by-itself = perhaps").unwrap();
    assert!(here.off().unwrap().ends_with("cannot be read"));
}

#[test]
fn what_the_installer_was_told_is_kept() {
    let bed = Bed::new("installed");
    let here = |mirror: Option<&str>| Here {
        mirror: mirror.map(str::to_string),
        ..bed.here("1.2.0")
    };
    let (plain, company) = (here(None), here(Some("https://mirror.example/crag/")));
    assert_eq!(plain.releases(), RELEASES);
    installed(&company, None).unwrap();
    assert_eq!(plain.releases(), "https://mirror.example/crag");
    assert_eq!(plain.off(), None);
    assert!(
        line(&plain).contains("https://mirror.example/crag"),
        "{}",
        line(&plain)
    );
    // Without one again, it is GitHub again.
    installed(&plain, None).unwrap();
    assert_eq!(plain.releases(), RELEASES);
    // By its version it stays at it, until it is installed without.
    installed(&plain, Some("v1.2.0")).unwrap();
    assert!(plain
        .off()
        .unwrap()
        .starts_with("this version was asked for"));
    installed(&plain, None).unwrap();
    assert_eq!(plain.off(), None);
    // What a person said outlasts every installer.
    command(&["off".into()], &plain).unwrap();
    installed(&plain, None).unwrap();
    assert!(plain.off().unwrap().starts_with("you turned them off"));
    command(&["on".into()], &plain).unwrap();
    installed(&plain, Some("v1.2.0")).unwrap();
    assert_eq!(plain.off(), None);
}

#[test]
fn the_first_look_is_a_day_after_the_first_use_and_then_one_a_day() {
    let bed = Bed::new("due");
    let here = bed.here("1.2.0");
    start_if_due(&here).unwrap();
    let state = State::load(&here.crag_home);
    assert!(state.looked_at.is_some() && !state.is_due());
    let ago = |hours: u64| Some(stamp::utc_iso_seconds_ago(hours * 3600));
    let at = |looked: Option<String>, tried: Option<String>| State {
        looked_at: looked,
        tried_at: tried,
        ..State::default()
    };
    assert!(!at(ago(23), None).is_due());
    assert!(at(ago(24), ago(24)).is_due());
    // Nobody could be reached: once more in an hour, not in a minute.
    assert!(!at(ago(30), ago(0)).is_due());
    assert!(at(ago(30), ago(1)).is_due());
    // A clock that was ahead does not put it off for years.
    let ahead = stamp::iso(stamp::now() + Duration::from_secs(1 << 30));
    assert!(at(Some(ahead), None).is_due());
    // Off: nothing is written, and nothing started. A copy of the ledger goes in its time.
    let other = Bed::new("due-off").here("1.2.0");
    command(&["off".into()], &other).unwrap();
    let copy = other
        .crag_home
        .join("update")
        .join("ledger-before-1.2.0.db");
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::write(&copy, "every note").unwrap();
    start_if_due(&other).unwrap();
    assert!(copy.exists());
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(15 * 24 * 3600);
    let file = std::fs::File::options().append(true).open(&copy).unwrap();
    file.set_modified(long_ago).unwrap();
    drop(file);
    start_if_due(&other).unwrap();
    assert!(!copy.exists());
    assert_eq!(State::load(&other.crag_home), State::default());
}

#[test]
fn the_daily_look_waits_a_day_and_says_only_to_status_what_went_wrong() {
    let bed = Bed::new("daily-look");
    let here = bed.here("1.2.0");
    let due = State {
        looked_at: Some(stamp::utc_iso_seconds_ago(90_000)),
        ..State::default()
    };
    due.save(&here.crag_home).unwrap();
    bed.release("1.2.1", &bed.both(), |_| {});
    bed.asked();
    by_itself(&here).unwrap();
    let state = State::load(&here.crag_home);
    assert_eq!(state.waits.as_deref(), Some("1.2.1"));
    assert!(lines(&here)[1].starts_with("crag 1.2.1 is out. It goes in tomorrow"));
    // The same day nobody asks again, whoever starts it.
    bed.asked();
    by_itself(&here).unwrap();
    assert!(bed.asked().is_empty());
    // A day later it is fetched. This one is no program, and the one that runs stays.
    let later = State {
        looked_at: due.looked_at.clone(),
        tried_at: due.looked_at.clone(),
        ..state
    };
    later.save(&here.crag_home).unwrap();
    by_itself(&here).unwrap();
    let state = State::load(&here.crag_home);
    assert_eq!(state.failed.as_ref().unwrap().version, "1.2.1");
    assert_eq!(state.waits.as_deref(), Some("1.2.1"));
    let said = lines(&here);
    assert!(
        said[1].starts_with("!! crag 1.2.1 did not go in: "),
        "{said:?}"
    );
    assert!(
        said[1].ends_with(". crag tries again tomorrow") && said.len() == 2,
        "{said:?}"
    );
    assert_eq!(std::fs::read(here.place()).unwrap(), b"the crag that runs");
    let bin = here.place();
    let left = std::fs::read_dir(bin.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1, "nothing is left beside it");
    // Three days in all, and then it is left to a person.
    let program = |asked: Vec<String>| asked.iter().filter(|a| a.contains(".zst ")).count();
    bed.asked();
    for day in 2..=4 {
        let state = State {
            looked_at: due.looked_at.clone(),
            tried_at: due.looked_at.clone(),
            ..State::load(&here.crag_home)
        };
        state.save(&here.crag_home).unwrap();
        by_itself(&here).unwrap();
        assert_eq!(program(bed.asked()), usize::from(day <= 3), "day {day}");
    }
    let said = lines(&here);
    assert!(said[1].ends_with(". `crag update` tries again"), "{said:?}");
}

#[test]
fn offline_it_says_nothing_and_tries_again_within_the_day() {
    let bed = Bed::new("offline");
    let here = Here {
        mirror: Some("http://127.0.0.1:1".into()),
        ..bed.here("1.2.0")
    };
    let long_ago = Some(stamp::utc_iso_seconds_ago(90_000));
    let due = State {
        looked_at: long_ago.clone(),
        waits: Some("1.2.1".into()),
        ..State::default()
    };
    due.save(&here.crag_home).unwrap();
    by_itself(&here).unwrap();
    let state = State::load(&here.crag_home);
    assert_eq!(state.looked_at, long_ago, "the day is not over");
    assert_eq!(state.waits.as_deref(), Some("1.2.1"));
    assert!(!state.is_due() && state.said.is_some());
}

#[test]
fn two_sessions_do_not_look_at_once() {
    let bed = Bed::new("twice");
    let here = bed.here("1.2.0");
    bed.release("1.2.1", &bed.both(), |_| {});
    let due = State {
        looked_at: Some(stamp::utc_iso_seconds_ago(90_000)),
        ..State::default()
    };
    due.save(&here.crag_home).unwrap();
    bed.asked();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| by_itself(&bed.here("1.2.0")).unwrap());
        }
    });
    let asked = bed.asked();
    let looks = asked.iter().filter(|a| a.starts_with("latest/")).count();
    assert_eq!(looks, 1, "{asked:?}");
    // Somebody who asks by hand meanwhile is told.
    let turn = kept::turn(&here.crag_home, "looking").unwrap();
    assert!(turn.is_some());
    let said = command(&[], &here).unwrap_err().to_string();
    assert!(said.contains("updating itself at the moment"), "{said}");
}

#[test]
fn a_file_with_what_became_of_it_is_read_by_every_version() {
    let bed = Bed::new("state");
    let here = bed.here("1.2.0");
    let file = here.crag_home.join("update").join("state.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"waits":"1.3.0","something newer":{"a":[1]}}"#).unwrap();
    assert_eq!(State::load(&here.crag_home), waits("1.3.0"));
    std::fs::write(&file, "half a fi").unwrap();
    assert_eq!(State::load(&here.crag_home), State::default());
}

#[test]
fn what_a_program_says_when_it_fails_is_one_line() {
    let said = "Error: it cannot go on with the ledger here\n\nCaused by:\n    0: a\n    1: b\n";
    let said = one_line(said.strip_prefix("Error: ").unwrap());
    assert_eq!(said, "it cannot go on with the ledger here: 0: a: 1: b");
}

#[test]
fn nothing_else_is_taken_for_a_command() {
    let bed = Bed::new("words");
    let here = bed.here("1.2.0");
    for words in [&["of"][..], &["--yes"], &["off", "now"], &["1.2.0"]] {
        let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        let why = command(&args, &here).unwrap_err().to_string();
        assert!(why.contains("does not know"), "{why}");
    }
}
