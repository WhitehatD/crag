//! What leaves this computer, seen from the other end: each test's computer
//! sends to a listener of its own, which keeps every connection it gets.

use super::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::io::{BufReader, Read};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

const HOUR: u64 = 3_600_000_000;
const DAY: u64 = 24 * HOUR;
const TOKEN: &str = "crag_m_0123456789";
const MACHINE: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

fn at(iso: &str) -> u64 {
    stamp::parse_iso_micros(iso).unwrap()
}

/// One request, as it came in.
#[derive(Debug, Clone)]
struct Got {
    path: String,
    token: Option<String>,
    body: Value,
}

struct Listener {
    url: String,
    got: Arc<Mutex<Vec<Got>>>,
}

impl Listener {
    /// Answers every request with `code`.
    fn new(code: u16) -> Listener {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let got = Arc::new(Mutex::new(Vec::new()));
        let kept = got.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                // Kept before the reply goes out, so a sender that has its
                // answer finds its request here.
                let request = read_request(&stream);
                kept.lock().unwrap().push(request);
                let _ = (&stream).write_all(
                    format!(
                        "HTTP/1.1 {code} x\r\ncontent-type: application/json\r\n\
                         content-length: 2\r\nconnection: close\r\n\r\n{{}}"
                    )
                    .as_bytes(),
                );
            }
        });
        Listener { url, got }
    }

    fn take(&self) -> Vec<Got> {
        std::mem::take(&mut *self.got.lock().unwrap())
    }

    fn paths(&self) -> Vec<String> {
        self.take().into_iter().map(|got| got.path).collect()
    }
}

fn read_request(stream: &TcpStream) -> Got {
    let mut lines = BufReader::new(stream);
    let mut line = String::new();
    lines.read_line(&mut line).unwrap();
    let path = line.split(' ').nth(1).unwrap_or_default().to_string();
    let (mut token, mut length) = (None, 0);
    loop {
        line.clear();
        lines.read_line(&mut line).unwrap();
        let Some((name, value)) = line.trim().split_once(": ") else {
            break;
        };
        match name.to_lowercase().as_str() {
            "authorization" => token = Some(value.to_string()),
            "content-length" => length = value.parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    lines.read_exact(&mut body).unwrap();
    Got {
        path,
        token,
        body: serde_json::from_slice(&body).unwrap(),
    }
}

/// A computer with a home folder of its own, which goes when the test is over.
struct Computer(Here);

impl std::ops::Deref for Computer {
    type Target = Here;
    fn deref(&self) -> &Here {
        &self.0
    }
}

impl std::ops::DerefMut for Computer {
    fn deref_mut(&mut self) -> &mut Here {
        &mut self.0
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0.home);
    }
}

/// One whose ledger has a prompt counted on each of `days`.
fn computer(name: &str, listener: &Listener, days: &[&str]) -> Computer {
    let home = std::env::temp_dir().join(format!("crag-counts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".crag")).unwrap();
    let db = home.join(".crag/engine.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    crag_core::store::schema::ensure(&conn).unwrap();
    for day in days {
        count(&conn, day);
    }
    Computer(Here {
        home,
        db,
        url: format!("{}/v1/usage", listener.url),
        never: None,
    })
}

fn count(conn: &rusqlite::Connection, day: &str) {
    usage::add(conn, day, "hook\tclaude-code\tprompt\truns", 7).unwrap();
}

fn link(here: &Here, listener: &Listener, login: &str) {
    std::fs::write(
        here.crag_home().join("account.toml"),
        format!(
            "api = \"{}\"\nmachine_token = \"{TOKEN}\"\nmachine_id = \"{MACHINE}\"\n\
             login = \"{login}\"\nlinked_at = \"2026-12-01T09:00:00Z\"\n",
            listener.url
        ),
    )
    .unwrap();
}

/// A yes to whatever this computer's reports are kept under now.
fn yes(here: &Here, now: u64) {
    let under = under(here.linked().as_ref());
    choice::say_yes(
        &here.crag_home(),
        "x",
        &under,
        &choice::day_of(now - 6 * DAY),
        now,
    )
    .unwrap();
}

fn no(here: &Here) {
    choice::say_no(&here.crag_home(), "x", 0).unwrap();
}

#[test]
fn nothing_leaves_this_computer_without_a_yes() {
    let now = at("2026-12-20T10:00:00Z");
    let days = ["2026-12-19", "2026-12-20"];
    let old = |enabled: bool| {
        format!("enabled = {enabled}\ninstall = \"0123456789abcdef0123456789abcdef\"\n")
    };
    type Setting = (&'static str, Box<dyn Fn(&mut Here)>);
    let settings: Vec<Setting> = vec![
        ("nobody-answered", Box::new(|_| {})),
        ("no", Box::new(|here| no(here))),
        (
            "yes-then-no",
            Box::new(move |here| {
                yes(here, now);
                no(here)
            }),
        ),
        (
            "left-open",
            Box::new(|here| {
                choice::leave_open(&here.crag_home(), &under(here.linked().as_ref())).unwrap()
            }),
        ),
        (
            "on-by-an-earlier-version",
            Box::new(move |here| {
                std::fs::write(here.crag_home().join("telemetry.toml"), old(true)).unwrap()
            }),
        ),
        (
            "off-in-an-earlier-version",
            Box::new(move |here| {
                std::fs::write(here.crag_home().join("telemetry.toml"), old(false)).unwrap()
            }),
        ),
        (
            "do-not-track",
            Box::new(move |here| {
                yes(here, now);
                here.never = Some(Never::DoNotTrack)
            }),
        ),
        (
            "build-machine",
            Box::new(move |here| {
                yes(here, now);
                here.never = Some(Never::Build("CI"))
            }),
        ),
        (
            "yes-to-something-else",
            Box::new(move |here| {
                let other = "account josh";
                choice::say_yes(&here.crag_home(), "x", other, "2026-12-01", now).unwrap();
            }),
        ),
    ];
    for linked in [false, true] {
        for (name, set) in &settings {
            let listener = Listener::new(200);
            let mut here = computer(&format!("{name}-{linked}"), &listener, &days);
            if linked {
                link(&here, &listener, "emily");
            }
            set(&mut here);
            for hour in 0..72 {
                assert_eq!(send_due(&here, now + hour * HOUR), None, "{name}, {linked}");
            }
            assert_eq!(listener.paths(), [""; 0], "{name}, linked: {linked}");
            assert!(
                !choice::folder(&here.crag_home()).exists(),
                "{name}: nothing was even prepared"
            );
            // The same computer after a yes: the listener does hear it.
            here.never = None;
            yes(&here, now);
            assert!(send_due(&here, now).is_some(), "{name}, {linked}");
            assert!(!listener.take().is_empty());
        }
    }
}

#[test]
fn a_yes_sends_one_report_a_day_and_never_a_second() {
    let days = [
        "2026-12-19",
        "2026-12-20",
        "2026-12-21",
        "2026-12-22",
        "2026-12-23",
    ];
    let start = at("2026-12-20T09:20:00Z");
    for linked in [false, true] {
        let listener = Listener::new(200);
        let here = computer(&format!("daily-{linked}"), &listener, &days);
        let calls: &[&str] = if linked {
            link(&here, &listener, "emily");
            &["/v1/machine/heartbeat", "/v1/machine/usage"]
        } else {
            &["/v1/usage"]
        };
        yes(&here, start);
        assert_eq!(send_due(&here, start).as_deref(), Some("2026-12-19"));
        assert_eq!(listener.paths(), calls);
        // The daemon looks every hour, and again each time it is started.
        for minutes in (0..24 * 60).step_by(20) {
            let now = start + minutes * 60_000_000;
            assert_eq!(send_due(&here, now), None, "after {minutes} minutes");
        }
        assert_eq!(listener.paths(), [""; 0], "a second one within the day");
        let mut sent = Vec::new();
        for hour in 24..24 * 4 {
            sent.extend(send_due(&here, start + hour * HOUR));
        }
        assert_eq!(sent, ["2026-12-20", "2026-12-21", "2026-12-22"]);
        assert_eq!(listener.take().len(), 3 * calls.len());
    }
}

#[test]
fn a_report_that_did_not_arrive_is_not_tried_again_the_same_day() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(500);
    let mut here = computer("refused", &listener, &["2026-12-18", "2026-12-19"]);
    yes(&here, now);
    for hour in 0..24 {
        assert_eq!(send_due(&here, now + hour * HOUR), None);
    }
    assert_eq!(listener.paths(), ["/v1/usage"]);
    // The next day it goes, and the older day that was missed does not.
    let working = Listener::new(200);
    here.url = working.url.clone();
    let day = send_due(&here, now + DAY);
    assert_eq!(day.as_deref(), Some("2026-12-19"));
    assert_eq!(send_due(&here, now + 2 * DAY), None);
    assert_eq!(working.take().len(), 1);
}

#[test]
fn a_linked_computer_reports_to_its_account_and_to_nobody_else() {
    let now = at("2026-12-20T09:00:00Z");
    let anonymous = Listener::new(200);
    let account = Listener::new(200);
    let here = computer("linked", &anonymous, &["2026-12-19"]);
    link(&here, &account, "emily");
    yes(&here, now);
    assert_eq!(send_due(&here, now).as_deref(), Some("2026-12-19"));
    assert_eq!(anonymous.paths(), [""; 0]);
    let [card, report] = &account.take()[..] else {
        panic!("a card and a report")
    };
    for got in [card, report] {
        assert_eq!(got.token.as_deref(), Some(&*format!("Bearer {TOKEN}")));
    }
    let fields: Vec<&String> = card.body.as_object().unwrap().keys().collect();
    assert_eq!(fields, ["name", "os", "arch", "crag_version", "agents"]);
    assert_eq!(report.body["install"], MACHINE.replace('-', ""));
    assert_eq!(report.body["day"], "2026-12-19");
}

#[test]
fn a_computer_disconnected_on_the_account_page_sends_nothing_more() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(401);
    let here = computer("disconnected", &listener, &["2026-12-19", "2026-12-20"]);
    link(&here, &listener, "emily");
    yes(&here, now);
    assert_eq!(send_due(&here, now), None);
    assert_eq!(listener.paths(), ["/v1/machine/heartbeat"]);
    assert_eq!(here.linked(), None, "the link is forgotten");
    assert_eq!(send_due(&here, now + DAY), None);
    assert_eq!(listener.paths(), [""; 0], "the yes was to the account");
    assert_eq!(line(&here), "not answered, so nothing is sent");
}

#[test]
fn status_and_show_print_the_very_report_that_goes() {
    let now = at("2026-12-20T09:00:00Z");
    for linked in [false, true] {
        let listener = Listener::new(200);
        let here = computer(&format!("printed-{linked}"), &listener, &["2026-12-19"]);
        if linked {
            link(&here, &listener, "emily");
        }
        yes(&here, now);
        let status = status(&here, now);
        let (shown, _) = show(&here, None, now).unwrap();
        send_due(&here, now).unwrap();
        let got = listener.take();
        let report = &got.last().unwrap().body;
        assert_eq!(&shown, report);
        let mut printed = json_in(&status).into_iter();
        assert_eq!(&printed.next().unwrap(), report, "{status}");
        assert_eq!(printed.next(), linked.then(|| got[0].body.clone()));
        let kept = choice::folder(&here.crag_home()).join("2026-12-19.json");
        let kept = std::fs::read_to_string(kept).unwrap();
        assert_eq!(&serde_json::from_str::<Value>(&kept).unwrap(), report);
    }
}

/// Every JSON object that starts a line of `text`.
fn json_in(text: &str) -> Vec<Value> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("\n{").map(|n| n + 1).or(rest.find("\n    {")) {
        rest = &rest[start..];
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        found.push(values.next().unwrap().unwrap());
        rest = &rest[values.byte_offset()..];
    }
    found
}

#[test]
fn status_says_what_was_answered_and_when_the_next_report_goes() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(200);
    let mut here = computer("status", &listener, &["2026-12-19", "2026-12-20"]);
    let has = |here: &Here, now, parts: &[&str]| {
        let status = status(here, now);
        for part in parts {
            assert!(status.contains(part), "{part:?} is not in\n{status}");
        }
    };
    let none = "next report    none";
    has(&here, now, &["not answered, so nothing is sent", none]);
    no(&here);
    has(
        &here,
        now,
        &["off, nothing is sent\n", "answered       no on ", none],
    );

    let how = "with crag telemetry on";
    choice::say_yes(&here.crag_home(), how, "anonymous", "2026-12-20", now).unwrap();
    let midnight = minute(at("2026-12-21T00:00:00Z"));
    let next = format!("next report    about 2026-12-20, not before {midnight}, to http://");
    let on = "on, one report a day at most, under a random number\n";
    has(
        &here,
        now,
        &[on, "answered       yes on ", how, &next, "\"runs\": 7"],
    );
    has(
        &here,
        now + DAY,
        &["about 2026-12-20, within the hour, to "],
    );

    here.never = Some(Never::DoNotTrack);
    let off = "off, nothing is sent: DO_NOT_TRACK is set";
    has(&here, now, &[off, "answered       yes on ", none]);
    here.never = None;
    link(&here, &listener, "josh");
    let lapsed = "but to reports under a random number. They would go under the account josh now";
    has(
        &here,
        now,
        &["not answered, so nothing is sent", lapsed, none],
    );
}

#[test]
fn nothing_counted_before_the_yes_is_sent() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(200);
    // Crag counted while the answer was no, today and before.
    let here = computer("before", &listener, &["2026-12-19", "2026-12-20"]);
    no(&here);
    assert_eq!(first_day(&here, now), "2026-12-21");
    let told = Some((Answer::Yes, "with --telemetry"));
    at_init(&here, told, None, now).unwrap();
    let conn = rusqlite::Connection::open(&here.db).unwrap();
    count(&conn, "2026-12-21");
    let mut sent = Vec::new();
    for hour in 0..72 {
        sent.extend(send_due(&here, now + hour * HOUR));
    }
    assert_eq!(sent, ["2026-12-21"]);
    // A computer crag was just set up on has nothing from before.
    let new = computer("new", &listener, &[]);
    assert_eq!(first_day(&new, now), "2026-12-20");
    std::fs::remove_file(&new.db).unwrap();
    assert_eq!(first_day(&new, now), "2026-12-20");
}

/// The answer to what `typed` replies, and what was asked.
fn asked(here: &Here, typed: &str) -> (Option<Answer>, String) {
    let mut out = Vec::new();
    let answer = ask(&mut typed.as_bytes(), &mut out, here).unwrap();
    (answer, String::from_utf8(out).unwrap())
}

#[test]
fn only_a_typed_yes_is_a_yes() {
    let listener = Listener::new(200);
    let here = computer("typed", &listener, &[]);
    for (typed, answer) in [
        ("yes\n", Some(Answer::Yes)),
        ("  Y \r\n", Some(Answer::Yes)),
        ("NO\n", Some(Answer::No)),
        ("n\n", Some(Answer::No)),
        ("\nyes\n", Some(Answer::Yes)),
        ("sure\nno\n", Some(Answer::No)),
        ("\n\n", None),
        ("\n\nyes\n", None),
        ("ok\n1\n", None),
        ("", None),
    ] {
        assert_eq!(asked(&here, typed).0, answer, "{typed:?}");
    }
}

/// The path of every field of `v`, whatever agent it is about.
fn fields(v: &Value, path: &str, out: &mut BTreeSet<String>) {
    let Some(map) = v.as_object() else {
        return;
    };
    for (key, value) in map {
        let any_agent = matches!(path, "/hooks" | "/agents");
        let path = format!("{path}/{}", if any_agent { "*" } else { key });
        fields(value, &path, out);
        out.insert(path);
    }
}

#[test]
fn the_question_shows_every_field_a_report_and_a_card_have() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(200);
    let here = computer("shown", &listener, &[]);
    let conn = rusqlite::Connection::open(&here.db).unwrap();
    for event in ["prompt", "pre-tool", "post-tool"] {
        usage::add(
            &conn,
            "2026-12-19",
            &format!("hook\tcodex\t{event}\truns"),
            1,
        )
        .unwrap();
    }
    link(&here, &listener, "emily");
    let (_, question) = asked(&here, "\n\n");
    yes(&here, now);
    send_due(&here, now).unwrap();
    let got = listener.take();
    let shown = json_in(&question);
    let [example, card] = &shown[..] else {
        panic!("two objects in\n{question}")
    };
    assert_eq!(card, &got[0].body, "the card is this computer's own");
    let (mut asked_about, mut sent) = (BTreeSet::new(), BTreeSet::new());
    fields(example, "", &mut asked_about);
    fields(&got[1].body, "", &mut sent);
    let missing: Vec<_> = sent.difference(&asked_about).collect();
    assert!(missing.is_empty(), "sent and not shown: {missing:?}");
    assert!(
        question.contains("kept\n  under the account emily."),
        "{question}"
    );
    for line in question.lines() {
        assert!(line.len() <= 80 || line.contains("agents"), "{line}");
    }
}

#[test]
fn init_asks_once_and_keeps_every_answer() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(200);
    let here = computer("init", &listener, &[]);
    // Runs init with a person who types this. Gives init's line, and whether
    // the question was put.
    let person = |typed: &str| {
        let mut out = Vec::new();
        let mut input = typed.as_bytes();
        let said = at_init(&here, None, Some((&mut input, &mut out)), now).unwrap();
        (said, !out.is_empty())
    };
    let open = "not answered, so nothing is sent";
    // An agent runs init: nothing is decided for the person.
    let said = at_init(&here, None, None, now).unwrap();
    assert!(said.starts_with(open), "{said}");
    assert!(said.contains("run `crag telemetry on` only if they say yes"));
    assert_eq!(choice::load(&here.crag_home()), Choice::default());

    assert_eq!(person("\n\n"), (open.into(), true));
    assert_eq!(person("no\n"), ("off, nothing is sent".into(), true));
    assert_eq!(person("yes\n"), ("off, nothing is sent".into(), false));
    let told = |a| at_init(&here, Some((a, "with --telemetry")), None, now).unwrap();
    let on = "on, one report a day at most, under a random number";
    assert_eq!(told(Answer::Yes), on);
    assert_eq!(person("no\n"), (on.into(), false), "a yes is kept as well");
    let paused = |on: bool| {
        let change = |kept: &mut crag_core::keep::Kept| match on {
            true => kept.begin_pause(0, None),
            false => drop(kept.end_pause(1)),
        };
        crag_core::keep::change(&here.crag_home(), change).unwrap();
    };
    paused(true);
    assert_eq!(line(&here), "on, but nothing is sent in the pause");
    paused(false);
    assert_eq!(line(&here), on);
    assert_eq!(told(Answer::No), "off, nothing is sent");

    // Linked to an account, a no still holds and a yes is asked for again.
    link(&here, &listener, "emily");
    assert!(!person("yes\n").1);
    std::fs::remove_file(here.crag_home().join("account.toml")).unwrap();
    told(Answer::Yes);
    link(&here, &listener, "emily");
    let (said, put) = person("yes\n");
    assert!(put);
    assert_eq!(
        said,
        "on, one report a day at most, under the account emily"
    );
}

#[test]
fn where_tracking_is_refused_nobody_is_asked_and_no_yes_is_taken() {
    let listener = Listener::new(200);
    let mut here = computer("refuses", &listener, &[]);
    for (never, why) in [
        (Never::DoNotTrack, "DO_NOT_TRACK is set"),
        (Never::Build("CI"), "CI is set, as on a build machine"),
    ] {
        here.never = Some(never);
        let mut out = Vec::new();
        let mut input = "yes\n".as_bytes();
        let said = at_init(&here, None, Some((&mut input, &mut out)), 0).unwrap();
        assert_eq!(said, format!("off, nothing is sent: {why}"));
        assert!(out.is_empty());
        at_init(&here, Some((Answer::Yes, "with --telemetry")), None, 0).unwrap();
        let refused = command(&["on".into()], &here).unwrap_err().to_string();
        assert!(refused.contains(why), "{refused}");
        assert_eq!(choice::load(&here.crag_home()), Choice::default());
    }
}

#[test]
fn the_variables_that_say_never() {
    let found = |names: &[&str]| Never::found(|name| names.contains(&name));
    assert_eq!(found(&[]), None);
    assert_eq!(found(&["HOME", "TERM"]), None);
    assert_eq!(found(&["CI", "DO_NOT_TRACK"]), Some(Never::DoNotTrack));
    for name in ["CI", "GITHUB_ACTIONS", "BUILD_BUILDID", "GITLAB_CI"] {
        assert_eq!(found(&[name]), Some(Never::Build(name)));
    }
}

#[test]
fn after_a_logout_the_counts_have_ended_and_it_is_said() {
    let now = at("2026-12-20T09:00:00Z");
    let listener = Listener::new(200);
    let here = computer("logout", &listener, &["2026-12-19"]);
    link(&here, &listener, "emily");
    yes(&here, now);
    std::fs::remove_file(here.crag_home().join("account.toml")).unwrap();
    let said = after_logout(&here).unwrap();
    assert!(said.starts_with("Usage counts have stopped too."));
    assert_eq!(send_due(&here, now), None);
    assert_eq!(listener.paths(), [""; 0]);
    let left_open = choice::load(&here.crag_home()).left_open;
    assert_eq!(
        left_open,
        choice::ANONYMOUS,
        "the next command does not ask"
    );
    no(&here);
    assert_eq!(after_logout(&here), None);
}

#[test]
fn a_computer_without_crag_is_shown_an_example() {
    let listener = Listener::new(200);
    let here = computer("absent", &listener, &[]);
    std::fs::remove_file(&here.db).unwrap();
    let (report, more) = show(&here, None, 0).unwrap();
    assert_eq!(report["hooks"]["claude-code"]["prompt"]["runs"], 8);
    assert!(more.contains("example numbers"), "{more}");
    for day in ["tomorrow", "2026-02-30", "2026-12-20T10:00:00Z"] {
        assert!(show(&here, Some(day), 0).is_err(), "{day}");
    }
}

#[test]
fn a_report_is_laid_out_to_be_read_and_stays_the_same_json() {
    let report = example().unwrap();
    let text = laid_out(&report);
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), report);
    assert!(text.lines().all(|line| line.len() <= WIDTH), "{text}");
    assert!(text.lines().count() <= 40, "{text}");
    assert_eq!(laid_out(&json!({"a": 1, "b": {}})), r#"{"a": 1, "b": {}}"#);
}
