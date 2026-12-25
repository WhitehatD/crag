//! Uses crag the way an agent does and says what became of it, one JSON object a
//! line: `check` for what has to hold, `answer` for what must be the same on every
//! machine, `saved` for what crag said it kept, `number` for what was counted.
//! `run.py` starts it in every place there is and reads those lines.

mod crag;
mod json;
mod lambda;
mod sys;

use crag::{Crag, Home, Hooked};
use json::js;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Folder, subject, headline, story: notes somebody made up.
const NOTES: &str = include_str!("../../notes.txt");
/// How it is asked, folder, question, what the answer has to hold.
const ASKS: &str = include_str!("../../asks.txt");
/// Every answer is given as if it were this moment.
const NOW: &str = "2026-12-01T09:00:00Z";

type Res = Result<(), String>;

fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    // Started by a function's runtime under the name it looks for.
    if args[0].ends_with("bootstrap") {
        lambda::serve();
    }
    // Started as the only program on a machine: what to do is on the kernel's line.
    #[cfg(target_os = "linux")]
    if std::process::id() == 1 && args.get(1).map(String::as_str) == Some("machine") {
        sys::begin_machine();
        args.remove(1);
        every(&args);
        sys::end_machine();
    }
    every(&args);
}

/// One scenario after another: `probe save --db x ,, ask --db x`.
fn every(args: &[String]) {
    let mut well = true;
    for one in args[1..].split(|a| a == ",,") {
        well &= scenario(one);
    }
    say("{\"end\":true}");
    if std::process::id() != 1 {
        std::process::exit(i32::from(!well));
    }
}

fn scenario(args: &[String]) -> bool {
    let what = args.first().map_or("", String::as_str);
    let o = Options::read(&args[1.min(args.len())..]);
    let mut crag = o.crag();
    let before = ended_for_memory();
    let r = match what {
        "save" => save_notes(&mut crag),
        "ask" => ask_them(&mut crag),
        "cold" => cold(&mut crag, &o),
        "crowd" => crowd(&mut crag, &o),
        "kill" => kill(&mut crag, &o),
        "full" => full(&mut crag, &o),
        "clock" => clock(&mut crag),
        "invoke" => lambda::invoke(&o.get("--event", "")),
        other => Err(format!("no such scenario: {other:?}")),
    };
    // Where nothing has to stay, nothing may: what crag started for itself ends too.
    if cfg!(target_os = "linux") && r.is_ok() && !crag.has_service && what != "invoke" {
        let within = o.quiet();
        let left = crag.left_running(within);
        check(
            "nothing is left running",
            left == 0,
            &format!("{left} processes after {} s", within.as_secs()),
        );
    }
    crag.kill_all();
    let mut ms = crag.hook_ms.lock().unwrap().clone();
    if !ms.is_empty() {
        ms.sort_by(f64::total_cmp);
        let at = |p: usize| ms[(ms.len() - 1) * p / 100];
        say_number("hook_p50_ms", at(50));
        say_number("hook_p95_ms", at(95));
    }
    let peak = *crag.peak_kb.lock().unwrap();
    if peak > 0 {
        say_number("peak_mb_of_a_call", peak as f64 / 1024.0);
    }
    say_number("ended_for_memory", ended_for_memory() - before);
    if let Err(e) = &r {
        let mut why = e.clone();
        let said = crag.last_words();
        if !why.contains(&said) {
            why += &format!("; its service said last: {said}");
        }
        check(what, false, &why);
    }
    r.is_ok()
}

/// How many processes the system has ended for want of memory where this runs.
fn ended_for_memory() -> f64 {
    let held = std::fs::read_to_string("/sys/fs/cgroup/memory.events").unwrap_or_default();
    held.lines()
        .find_map(|l| l.strip_prefix("oom_kill ")?.parse().ok())
        .unwrap_or(0.0)
}

struct Options(HashMap<String, String>);

impl Options {
    fn read(args: &[String]) -> Self {
        let mut o = HashMap::new();
        let mut it = args.iter().peekable();
        while let Some(a) = it.next() {
            let v = match it.peek() {
                Some(v) if !v.starts_with("--") => it.next().cloned().unwrap_or_default(),
                _ => String::new(),
            };
            o.insert(a.clone(), v);
        }
        Options(o)
    }

    fn get(&self, name: &str, or: &str) -> String {
        self.0.get(name).cloned().unwrap_or_else(|| or.to_string())
    }

    fn number(&self, name: &str, or: u64) -> u64 {
        self.0.get(name).and_then(|v| v.parse().ok()).unwrap_or(or)
    }

    /// How long what crag started for itself has to end: an emulated one is slow.
    fn quiet(&self) -> Duration {
        Duration::from_secs(self.number("--quiet", 60))
    }

    fn crag(&self) -> Crag {
        let argv = self
            .get("--crag", "/crag")
            .split(' ')
            .map(String::from)
            .collect();
        let db = self.0.get("--db").map(PathBuf::from);
        let dir = PathBuf::from(self.get(
            "--dir",
            &std::env::temp_dir().join("work").to_string_lossy(),
        ));
        let mut c = Crag::new(argv, db, dir, self.number("--port", 8871) as u16);
        c.home = match self.0.get("--home").map(String::as_str) {
            None => Home::AsItIs,
            Some("none") => Home::None,
            Some(p) => Home::at(p),
        };
        c.give_up = Duration::from_secs(self.number("--give-up", 60));
        c
    }
}

pub fn say(line: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub fn check(what: &str, ok: bool, why: &str) {
    say(&format!(
        "{{\"check\":{},\"ok\":{ok},\"why\":{}}}",
        js(what),
        js(why)
    ));
}

fn say_number(what: &str, v: f64) {
    say(&format!("{{\"number\":{},\"value\":{v:.2}}}", js(what)));
}

fn say_saved(saved: &[(i64, String)]) {
    for some in saved.chunks(200) {
        let list: Vec<String> = some
            .iter()
            .map(|(id, t)| format!("[{id},{}]", js(t)))
            .collect();
        say(&format!("{{\"saved\":[{}]}}", list.join(",")));
    }
}

fn lines(of: &str) -> impl Iterator<Item = Vec<&str>> {
    of.lines()
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .map(|l| l.split('|').collect())
}

// ---------------------------------------------------------------------------
// The same answers everywhere
// ---------------------------------------------------------------------------

/// A few sessions at work in three folders: what they saved, asked, did and said.
fn save_notes(c: &mut Crag) -> Res {
    c.at = Some(NOW.into());
    c.start()?;
    let mut folders: Vec<&str> = lines(NOTES).map(|n| n[0]).collect();
    folders.dedup();
    let mut saved = Vec::new();
    for f in folders {
        let dir = c.folder(f);
        let mut t = c.talk(&dir)?;
        let tools = t.ask("tools/list", "{}")?;
        let names: Vec<&str> = tools
            .get("tools")
            .list()
            .iter()
            .map(|t| t.get("name").text())
            .collect();
        if !["save", "recall"].iter().all(|n| names.contains(n)) {
            return Err(format!("tools/list names {names:?}"));
        }
        for n in lines(NOTES).filter(|n| n[0] == f) {
            saved.push((t.save(n[1], n[2], n[3])?, n[3].to_string()));
        }
        drop(t);
        let session = format!("work-{f}");
        let said = format!("the {f} passphrase of the day is {f}-heron");
        let all = [
            c.prompt(&session, &dir, &said)?,
            c.hook(
                "post-tool",
                &session,
                &dir,
                &format!("\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"cat {f}.log\"}},\"tool_response\":{{\"stdout\":\"{f} gauge reads {f}-kestrel\"}}"),
            )?,
            c.hook("pre-tool", &session, &dir, "\"tool_name\":\"Read\",\"tool_input\":{\"file_path\":\"a.txt\"}")?,
            c.hook(
                "reply",
                &session,
                &dir,
                &format!("\"stop_hook_active\":false,\"last_assistant_message\":\"I wrote the {f} figures into {f}-osprey.\""),
            )?,
        ];
        if let Some(bad) = all.iter().find(|h| !h.well()) {
            return Err(format!("a hook failed (exit {}): {}", bad.code, bad.text));
        }
    }
    // Answers are compared once every note has been read, not half way.
    let mut args = vec!["index".to_string()];
    if let Some(db) = &c.db {
        args.extend(["--db".to_string(), db.to_string_lossy().into_owned()]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let slow = std::mem::replace(&mut c.give_up, Duration::from_secs(1800));
    let r = c.run(&args, &c.folder("harbour"), "")?;
    c.give_up = slow;
    check(
        "crag index reads every note",
        r.code == 0,
        &format!("exit {}: {}", r.code, r.text),
    );
    say_saved(&saved);
    check(
        "every note is saved",
        true,
        &format!("{} notes", saved.len()),
    );
    Ok(())
}

/// Every question, each in a session of its own.
fn ask_them(c: &mut Crag) -> Res {
    c.at = Some(NOW.into());
    c.start()?;
    let here = [
        c.dir.to_string_lossy().into_owned(),
        c.dir.to_string_lossy().replace('\\', "/"),
    ];
    let (mut asked, mut missed) = (0, Vec::new());
    for (i, a) in lines(ASKS).enumerate() {
        let (how, dir, question, holds) = (a[0], c.folder(a[1]), a[2], a[3]);
        let text = match how {
            "prompt" => {
                let r = c.prompt(&format!("ask-{i}"), &dir, question)?;
                if !r.well() {
                    return Err(format!(
                        "the prompt hook failed (exit {}): {}",
                        r.code, r.text
                    ));
                }
                r.text
            }
            "whole" => c.talk(&dir)?.whole(question.parse().unwrap_or(0))?,
            _ => c.talk(&dir)?.recall(question)?,
        };
        let text = here
            .iter()
            .fold(text, |t, h| t.replace(h.as_str(), "<work>"));
        say(&format!(
            "{{\"answer\":{i},\"how\":\"{how}\",\"ask\":{},\"text\":{}}}",
            js(question),
            js(&text)
        ));
        asked += 1;
        if !bare(&text).contains(holds) {
            missed.push(question.to_string());
        }
    }
    check(
        "the right note is in every answer",
        missed.is_empty(),
        &format!(
            "{} of {asked} do; not: {}",
            asked - missed.len(),
            missed.join("; ")
        ),
    );
    Ok(())
}

/// A quote of what was seen marks the words of the question; without the marks.
fn bare(text: &str) -> String {
    text.replace(['[', ']'], "")
}

// ---------------------------------------------------------------------------
// Cold, crowded, killed, full
// ---------------------------------------------------------------------------

/// One start of a machine that keeps nothing but the ledger: the last one's note
/// is there, and one is left for the next.
fn cold(c: &mut Crag, o: &Options) -> Res {
    let n = o.number("--start", 0);
    c.start()?;
    let dir = c.folder("harbour");
    if n > 0 {
        let r = c.prompt(
            &format!("cold-{n}"),
            &dir,
            "what did the last cold start leave for the next one?",
        )?;
        let want = format!("coldstart{}x", n - 1);
        check(
            "the last start's note is there",
            r.well() && r.text.contains(&want),
            &r.text,
        );
    }
    let token = format!("coldstart{n}x");
    let id = c.talk(&dir)?.save(
        "cold.start",
        &format!("What a cold start left for the next one: {token}"),
        &format!("Cold start number {n} left {token} for the next one."),
    )?;
    say_saved(&[(id, token)]);
    check("it answers from cold", true, "");
    Ok(())
}

/// What crag said it kept.
#[derive(Default)]
struct Kept {
    notes: Mutex<Vec<(i64, String)>>,
    prompts: Mutex<Vec<String>>,
    refused: Mutex<Vec<String>>,
    failed: Mutex<Vec<String>>,
    /// Hooks that gave up when their time was over, as they have to on a machine whose
    /// disk is slow: the agent goes on, and what was said is written after that.
    late: AtomicU64,
}

/// One session at work: it asks, saves, uses a tool and answers, until it has done
/// `each` rounds or crag is gone.
fn session(c: &Crag, kept: &Kept, tag: &str, each: u64, over: &AtomicBool) {
    let dir = c.folder("orchard");
    let gone = |e: String| {
        if !over.load(Ordering::SeqCst) {
            kept.failed.lock().unwrap().push(e);
        }
    };
    let unwell = |moment: &str, h: Hooked| match h.text.contains("did not answer within") {
        true => {
            kept.late.fetch_add(1, Ordering::SeqCst);
        }
        false => gone(format!("{moment} hook, exit {}: {}", h.code, h.text)),
    };
    let mut talk = match c.talk(&dir) {
        Ok(t) => t,
        Err(e) => return gone(e),
    };
    for n in 0..each {
        if over.load(Ordering::SeqCst) {
            return;
        }
        let said = format!("{tag}n{n}said");
        match c.prompt(tag, &dir, &format!("please look at tree {said} next")) {
            Ok(h) if h.well() => kept.prompts.lock().unwrap().push(said),
            Ok(h) => unwell("prompt", h),
            Err(e) => gone(e),
        }
        let token = format!("{tag}n{n}note");
        match talk.save(
            &format!("tree.{token}"),
            &format!("Tree {token} was pruned"),
            &format!("Tree {token} was pruned on day {n}."),
        ) {
            Ok(id) => kept.notes.lock().unwrap().push((id, token)),
            Err(e) if e.starts_with("refused") => {
                if !over.load(Ordering::SeqCst) {
                    kept.refused.lock().unwrap().push(e);
                }
            }
            Err(e) => return gone(e),
        }
        for (moment, more) in [
            ("post-tool", format!("\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"prune {tag}{n}\"}},\"tool_response\":{{\"stdout\":\"done\"}}")),
            ("reply", format!("\"stop_hook_active\":false,\"last_assistant_message\":\"Pruned {tag}{n}.\"")),
        ] {
            match c.hook(moment, tag, &dir, &more) {
                Ok(h) if h.well() => {}
                Ok(h) => unwell(moment, h),
                Err(e) => gone(e),
            }
        }
    }
}

/// Many sessions writing at once.
fn crowd(c: &mut Crag, o: &Options) -> Res {
    let (hands, each) = (o.number("--hands", 10), o.number("--each", 10));
    c.start()?;
    let kept = Kept::default();
    let over = AtomicBool::new(false);
    let since = Instant::now();
    std::thread::scope(|s| {
        for h in 0..hands {
            let (c, kept, over) = (&*c, &kept, &over);
            s.spawn(move || session(c, kept, &format!("crowd{h}"), each, over));
        }
    });
    say_number("crowd_seconds", since.elapsed().as_secs_f64());
    let failed = [
        kept.failed.lock().unwrap().clone(),
        kept.refused.lock().unwrap().clone(),
    ]
    .concat();
    let first = failed.first().cloned().unwrap_or_default();
    check(
        "nobody was turned away",
        failed.is_empty(),
        &format!("{} calls were: {first}", failed.len()),
    );
    let (late, hooks) = (kept.late.load(Ordering::SeqCst), 3 * hands * each);
    say_number("late", late as f64);
    check(
        "hardly a hook gave up",
        late * 50 <= hooks,
        &format!("{late} of {hooks} did"),
    );
    // A hook that has answered and cannot write in its time leaves that to a process.
    c.left_running(o.quiet());
    all_there(c, &kept)
}

/// Sessions at work, all of crag killed in the middle of it, over and over.
fn kill(c: &mut Crag, o: &Options) -> Res {
    let (seconds, hands) = (o.number("--seconds", 30), o.number("--hands", 10));
    // How long a round lasts at most, in ms: long enough for some notes to be kept.
    let within = o.number("--within", 900);
    let seed = o.number("--seed", u64::from(std::process::id()) ^ 0x9e37_79b9);
    let next = random(seed);
    let kept = Kept::default();
    let (since, mut rounds) = (Instant::now(), 0u64);
    while since.elapsed() < Duration::from_secs(seconds) {
        c.start()?;
        let over = AtomicBool::new(false);
        let at_work = AtomicU64::new(hands);
        std::thread::scope(|s| {
            for h in 0..hands {
                let (c, kept, over, at_work) = (&*c, &kept, &over, &at_work);
                s.spawn(move || {
                    session(c, kept, &format!("kill{rounds}h{h}"), 1000, over);
                    at_work.fetch_sub(1, Ordering::SeqCst);
                });
            }
            std::thread::sleep(Duration::from_millis(20 + next() % within));
            over.store(true, Ordering::SeqCst);
            // One that was just being started is caught the next time round.
            while at_work.load(Ordering::SeqCst) > 0 {
                c.kill_all();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        c.kill_all();
        rounds += 1;
    }
    say_number("rounds", rounds as f64);
    say_number("started", *c.started.lock().unwrap() as f64);
    say_number("killed", *c.killed.lock().unwrap() as f64);
    say(&format!("{{\"number\":\"seed\",\"value\":{seed}}}"));
    c.start()
        .map_err(|e| format!("it does not start after being killed: {e}"))?;
    all_there(c, &kept)
}

/// Whether what crag said it kept is found again, by asking crag.
fn all_there(c: &Crag, kept: &Kept) -> Res {
    /// As many as are asked for by hand; the file itself is read whole by `run.py`.
    const MOST: usize = 300;
    let notes = kept.notes.lock().unwrap().clone();
    let prompts = kept.prompts.lock().unwrap().clone();
    say_saved(&notes);
    say_number("notes_acknowledged", notes.len() as f64);
    say_number("prompts_acknowledged", prompts.len() as f64);
    let some = |n: usize| (0..n).step_by(n.div_ceil(MOST).max(1));
    let mut t = c.talk(&c.folder("orchard"))?;
    let mut lost = Vec::new();
    for i in some(notes.len()) {
        let (id, token) = &notes[i];
        if !t.whole(*id)?.contains(token.as_str()) {
            lost.push(format!("#{id} {token}"));
        }
    }
    check(
        "every acknowledged note is found again",
        lost.is_empty() && !notes.is_empty(),
        &format!(
            "{} notes, {} asked for, lost: {}",
            notes.len(),
            some(notes.len()).count(),
            lost.join(", ")
        ),
    );
    let mut lost = Vec::new();
    for i in some(prompts.len()) {
        // The question is in the reply too; what was seen quotes the words before it.
        let found = bare(&t.recall(&prompts[i])?);
        if !found.contains(&format!("look at tree {}", prompts[i])) {
            lost.push(prompts[i].clone());
        }
    }
    check(
        "every acknowledged prompt is found again",
        lost.is_empty(),
        &format!(
            "{} prompts, {} asked for, lost: {}",
            prompts.len(),
            some(prompts.len()).count(),
            lost.join(", ")
        ),
    );
    Ok(())
}

/// A disk with no room left, and then some again.
fn full(c: &mut Crag, o: &Options) -> Res {
    let filler = PathBuf::from(o.get("--fill", "/small/filler"));
    c.start()?;
    let dir = c.folder("harbour");
    let mut saved = Vec::new();
    let note = |n: usize| {
        (
            format!("bell.b{n}"),
            format!("Bell fullbell{n} rings at {n} minutes past"),
            "x".repeat(400),
        )
    };
    let mut t = c.talk(&dir)?;
    for n in 0..10 {
        let (subject, headline, story) = note(n);
        saved.push((
            t.save(&subject, &headline, &format!("fullbell{n} {story}"))?,
            format!("fullbell{n}"),
        ));
    }
    let filled = fill(&filler)?;
    check(
        "the disk was filled",
        filled > 0,
        &format!("{filled} bytes"),
    );
    // Pages the ledger holds already take a few more notes; then it has to say no.
    let mut no = None;
    for n in 10..2000 {
        let (subject, headline, story) = note(n);
        match t.save(&subject, &headline, &format!("fullbell{n} {story}")) {
            Ok(id) => saved.push((id, format!("fullbell{n}"))),
            Err(e) => {
                no = Some(e);
                break;
            }
        }
        // Whatever room the last save gave back is taken again.
        let _ = fill(&filler);
    }
    let no = no.unwrap_or_else(|| "it never refused one".into());
    check(
        "a save on a full disk is refused with its reason",
        no.starts_with("refused: ") && no.len() > 12,
        &no,
    );
    let asks = |c: &Crag, session: &str| match c.prompt(session, &dir, "when does fullbell3 ring?")
    {
        Ok(h) => (
            h.code == 0 && h.text.contains("Bell fullbell3 rings"),
            h.text,
        ),
        Err(e) => (false, e),
    };
    let (ok, text) = asks(c, "full-1");
    check("a prompt is answered on a full disk", ok, &text);
    drop(t);
    c.kill_all();
    match c.start() {
        Ok(()) => {
            let (ok, text) = asks(c, "full-2");
            check("a prompt is answered from cold on a full disk", ok, &text);
        }
        Err(e) => check("a prompt is answered from cold on a full disk", false, &e),
    }
    c.kill_all();
    std::fs::remove_file(&filler).map_err(|e| e.to_string())?;
    c.start()?;
    let mut t = c.talk(&dir)?;
    let (subject, headline, _) = note(5000);
    let id = t.save(&subject, &headline, "fullbell5000 there is room again");
    check(
        "a save works once there is room again",
        id.is_ok(),
        &format!("{id:?}"),
    );
    saved.extend(id.ok().map(|id| (id, "fullbell5000".to_string())));
    let mut lost = Vec::new();
    for (id, token) in &saved {
        if !t.whole(*id)?.contains(token.as_str()) {
            lost.push(token.clone());
        }
    }
    say_saved(&saved);
    check(
        "every acknowledged note is found again",
        lost.is_empty(),
        &format!("{} notes, lost: {}", saved.len(), lost.join(", ")),
    );
    Ok(())
}

/// Write to `path` until not one more byte fits. How much that was.
fn fill(path: &Path) -> Result<u64, String> {
    use std::io::Write;
    let mut f = std::fs::File::options()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let mut done = 0;
    for size in [1 << 16, 1 << 12, 1 << 9, 1] {
        let some = vec![b'.'; size];
        while f.write_all(&some).is_ok() {
            done += size as u64;
        }
    }
    Ok(done)
}

// ---------------------------------------------------------------------------
// A wrong clock
// ---------------------------------------------------------------------------

/// The clock jumps years between the calls. On a machine of our own only.
fn clock(c: &mut Crag) -> Res {
    /// 2026, the second day there was, 2001, a second past what 32 bits hold, 2099, 2026 again.
    const TIMES: [i64; 6] = [
        1_796_115_600,
        // Linux sets no clock to less than it has been running for.
        90_000,
        1_000_000_000,
        2_147_483_648,
        4_080_000_000,
        1_796_119_200,
    ];
    sys::set_clock(TIMES[0])?;
    c.start()?;
    let dir = c.folder("harbour");
    let mut saved = Vec::new();
    // One bridge lives through all of it, as a session does; the others are new.
    let mut old = c.talk(&dir)?;
    for (n, t) in TIMES.iter().enumerate() {
        sys::set_clock(*t)?;
        let token = format!("clockvalue{n}x");
        let (headline, story) = (
            format!("The lock code of the boat shed is {token}"),
            format!("Since today the code is {token}."),
        );
        let id = if n % 2 == 0 {
            old.save("shed.lock-code", &headline, &story)
        } else {
            c.talk(&dir)?.save("shed.lock-code", &headline, &story)
        }
        .map_err(|e| format!("with the clock at {t}: {e}"))?;
        saved.push((id, token.clone()));
        let newest = |text: &str| {
            let at = |k: usize| text.find(&format!("clockvalue{k}x")).unwrap_or(usize::MAX);
            at(n) != usize::MAX && (0..n).all(|k| at(n) < at(k))
        };
        let r = c.prompt(
            &format!("clock-{n}"),
            &dir,
            "what is the lock code of the boat shed?",
        )?;
        check(
            &format!("the newest value first in a prompt, clock at {t}"),
            r.well() && newest(&r.text),
            &r.text,
        );
        let text = c.talk(&dir)?.recall("lock code of the boat shed")?;
        check(
            &format!("the newest value first in a recall, clock at {t}"),
            newest(&text),
            &text,
        );
    }
    say_saved(&saved);
    for (id, token) in &saved {
        if !old.whole(*id)?.contains(token.as_str()) {
            return Err(format!("#{id} is lost"));
        }
    }
    check("every value is still there", true, "");
    Ok(())
}

/// Numbers that look random, the same for the same seed.
fn random(seed: u64) -> impl Fn() -> u64 {
    let state = std::cell::Cell::new(seed.max(1));
    move || {
        let mut x = state.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        state.set(x);
        x
    }
}
