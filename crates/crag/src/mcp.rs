//! The MCP bridge — stdio in, the memory's two calls out.
//!
//! MCP over stdio is newline-delimited JSON-RPC 2.0: one message per line, both
//! directions, no `Content-Length` framing. The bridge lives as long as its
//! agent's session and holds nothing between two calls but the open ledger. Each
//! call is one of [`crate::calls`]; what the agent need not wait for (the notes it
//! was shown, the encoder reading what it saved, a shared core catching up)
//! comes after the reply.
//!
//! Nothing here waits without a limit. A call has [`CALL`] for all it reads and
//! writes, and a server that shares a core is spoken to on a thread of its own
//! ([`crate::sync::InStep`]).
//!
//! Before a call does anything the bridge asks whether crag was told to leave this
//! folder alone ([`crag_core::keep`]), each time, so that a pause holds for a
//! session that is open. An agent can start the bridge in another folder than the
//! one it works in, so one that has a list of its folders is asked for it.

use crate::calls::recall::{recall, Recall};
use crate::calls::save::{save, Save};
use crate::calls::{moments, pages, Caller, Ledger};
use crate::say::*;
use crate::sync::InStep;
use anyhow::Result;
use crag_core::keep::{self, Moment, Said};
use crag_core::observe::Observation;
use crag_core::read::redact::black_out;
use crag_core::record::{self, Install, Scope};
use crag_core::store::open::{self, Opened, Who};
use crag_core::store::DeviceRoots;
use crag_core::words::is_about_asking;
use crag_core::{index, usage, Deadline};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a call may take before it answers with what it has.
const CALL: Duration = Duration::from_secs(10);

/// The longest a save waits for others to be done writing. Agents give a call a minute, or
/// more.
const SAVE_WAITS: Duration = Duration::from_secs(45);

/// What an agent is told when that was not enough.
const TOO_BUSY: &str = "this was not saved: another program has been writing to the memory all the     while. `crag forget` can take minutes on a large one. Save it again when it is done";

/// Serve the ledger at `db` to the one client on stdin and stdout, until it
/// closes them. `in_json` it is a script that asks ([`Bridge::in_json`]). `named` is
/// the harness whose configuration starts this bridge, where that says so.
pub fn run(
    db: &Path,
    install: Arc<Install>,
    roots: Option<PathBuf>,
    in_json: bool,
    named: Option<String>,
) -> Result<()> {
    let mut bridge = Bridge::new(db, install, roots);
    bridge.in_json = in_json;
    bridge.named = named;
    // A session finds what the others wrote since this machine last looked.
    bridge.cores.catch_up(Duration::ZERO);
    let (send, lines) = channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        loop {
            let mut line = Vec::new();
            if !stdin.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) || send.send(line).is_err()
            {
                break;
            }
        }
    });
    talk(&lines, &mut std::io::stdout().lock(), &mut bridge)?;
    bridge.sign_the_rest();
    bridge.cores.finish(Duration::from_secs(5));
    Ok(())
}

/// Saves a note and finds it again, as an agent does, in the new ledger `db` in a `folder`
/// made for it: what a crag shows before it takes the place of another one. The rules of the
/// person who is here are about their own folders, and do not hold in that one.
pub(crate) fn try_itself(db: &Path, install: Install, folder: &Path) -> Result<()> {
    let mut bridge = Bridge::new(db, Arc::new(install), Some(folder.join("roots")));
    bridge.crag_home = folder.to_path_buf();
    let mut call = |name: &str, args: Value| -> Result<String> {
        let call = json!({ "params": { "name": name, "arguments": args } });
        let said = bridge.guarded_call(&call);
        let text = said["content"][0]["text"].as_str().unwrap_or_default();
        anyhow::ensure!(said["isError"] != true, "{name}: {text}");
        Ok(text.to_string())
    };
    let note = json!({
        "story": "When the kettle is asked about: it is blue, and holds 2 litres.",
        "headline": "The kettle is blue", "subject": "kettle.colour", "project": "kitchen",
    });
    call("save", note)?;
    let found = call(
        "recall",
        json!({ "query": "which colour has the kettle", "project": "kitchen" }),
    )?;
    anyhow::ensure!(found.contains("kettle is blue"), "recall: {found}");
    Ok(())
}

/// Answers messages until there are no more.
fn talk(lines: &Receiver<Vec<u8>>, out: &mut impl Write, bridge: &mut Bridge) -> Result<()> {
    let mut say = |message: &Value| -> Result<()> {
        writeln!(out, "{}", serde_json::to_string(message)?)?;
        Ok(out.flush()?)
    };
    // A line that is not valid JSON-RPC has no id to reply to; the protocol has no
    // envelope for that, so it is dropped rather than guessed at.
    let message = |line: Vec<u8>| serde_json::from_slice::<Value>(&line).ok();
    // What came while the bridge waited for the client's folders.
    let mut waiting: VecDeque<Value> = VecDeque::new();
    loop {
        let next = waiting.pop_front();
        let Some(req) = next.or_else(|| lines.iter().find_map(message)) else {
            return Ok(());
        };
        if bridge.takes_folders(&req) {
            continue;
        }
        let until = Instant::now() + FOLDERS_WAIT;
        while req["method"] == "tools/call" && bridge.asked_for_folders {
            let left = until.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) => match message(line) {
                    Some(m) if bridge.takes_folders(&m) => {}
                    Some(m) => waiting.push_back(m),
                    None => {}
                },
                // It has a list and does not give it. The folder the bridge runs in
                // has to do.
                Err(_) => bridge.asked_for_folders = false,
            }
        }
        if let Some(resp) = bridge.handle(&req) {
            say(&resp)?;
        }
        if bridge.owes_folders(&req) {
            bridge.asked_for_folders = true;
            say(&json!({ "jsonrpc": "2.0", "id": FOLDERS, "method": "roots/list" }))?;
        }
        bridge.afterwards();
    }
}

/// The id of the bridge's own question for the client's folders.
const FOLDERS: &str = "crag-folders";

/// How long a call waits for the answer to it. An agent answers at once, and calls
/// a tool only after its model has read a prompt.
const FOLDERS_WAIT: Duration = Duration::from_secs(2);

/// The folders an editor says it has open, where it starts every bridge in the home
/// folder: Cursor puts them in this variable.
fn folders_of_the_editor(given: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    let given = given.map(|text| text.to_string_lossy().into_owned());
    let given = given.unwrap_or_default();
    // A drive has a colon behind it.
    let between = |c: char| matches!(c, ',' | ';' | '\n') || (c == ':' && !cfg!(windows));
    let folders = given.split(between).map(str::trim);
    folders
        .filter(|f| !f.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// One session's connection to the ledger.
struct Bridge {
    db: PathBuf,
    install: Arc<Install>,
    roots: Option<PathBuf>,
    /// For a script (`crag mcp --json`; the benchmarks): a call takes all that
    /// [`Recall`] and [`Save`] do and answers in their JSON, and [`OBSERVE`] is
    /// served too, for what a hook would have seen.
    in_json: bool,
    /// The folder a script says it asks from (`folder` in a call).
    folder: Option<String>,
    /// The name the client gave at `initialize`, held for the life of the
    /// connection: every note it saves says which client that was.
    harness: Option<String>,
    /// The name crag wrote into the configuration that starts this bridge, for a
    /// client that gives another one.
    named: Option<String>,
    /// Whether the client said that it can tell its folders.
    has_folders: bool,
    /// Whether it was asked and has not answered.
    asked_for_folders: bool,
    /// The folders it works in, beside the one the bridge runs in.
    folders: Vec<PathBuf>,
    /// crag's own folder, with the rules in it.
    crag_home: PathBuf,
    /// Opened by the first call that needs it, so a session that never asks
    /// anything costs the ledger nothing.
    ledger: Option<Opened>,
    cores: InStep,
    after: After,
    /// The pages this session was quoted ([`crag_core::pages::Found::quoted`]): no hook keeps
    /// them, and the bridge lives as long as the session.
    quoted: Vec<i64>,
    /// A note this session saved may still wait for the hook that says which
    /// session that was, and be signed without it once it waited long enough.
    may_wait: bool,
}

/// The call only a script may make: one [`Observation`], recorded as a hook does.
const OBSERVE: &str = "observe";

/// What the call just answered leaves to be done.
#[derive(Default)]
struct After {
    /// The notes it put in front of the agent.
    shown: Vec<i64>,
    /// It searched for something.
    searched: bool,
    /// The note it wrote or said something new of.
    wrote: Option<i64>,
    /// Whose pages it looked for, and whether they have to be looked at again.
    place: Option<(crag_core::pages::Place, bool)>,
}

impl Bridge {
    fn new(db: &Path, install: Arc<Install>, roots: Option<PathBuf>) -> Self {
        Bridge {
            db: db.to_path_buf(),
            install: install.clone(),
            roots,
            in_json: false,
            folder: None,
            harness: None,
            named: None,
            has_folders: false,
            asked_for_folders: false,
            folders: Vec::new(),
            crag_home: crate::crag_home(),
            ledger: None,
            cores: InStep::new(db, install),
            after: After::default(),
            quoted: Vec::new(),
            may_wait: false,
        }
    }

    /// Whether a message is the answer to the bridge's own question. Then the
    /// folders in it are kept.
    fn takes_folders(&mut self, m: &Value) -> bool {
        if m["id"] != FOLDERS || m.get("method").is_some() {
            return false;
        }
        self.asked_for_folders = false;
        let roots = m["result"]["roots"].as_array();
        let uris = roots
            .into_iter()
            .flatten()
            .filter_map(|r| r["uri"].as_str());
        self.folders = uris.filter_map(keep::folder_of_uri).collect();
        true
    }

    /// Whether the client has to be asked for its folders after this message: once
    /// it is ready, and when it says that they changed.
    fn owes_folders(&self, m: &Value) -> bool {
        let is_time = [
            "notifications/initialized",
            "notifications/roots/list_changed",
        ]
        .iter()
        .any(|method| m["method"] == *method);
        self.has_folders && is_time
    }

    /// Why crag does nothing with a call here, when it was told to leave this place
    /// alone.
    fn is_left_alone(&self, args: &Value) -> Option<String> {
        let mut places = self.folders.clone();
        places.extend(self.folder.as_ref().map(PathBuf::from));
        places.extend(std::env::current_dir());
        places.extend(folders_of_the_editor(std::env::var_os(
            "WORKSPACE_FOLDER_PATHS",
        )));
        let name = self.harness.as_deref();
        let known = name.and_then(crate::harness::Harness::of_client);
        let m = Moment {
            agent: known.map(crate::harness::Harness::name).or(name),
            places: &places,
            said: Said {
                values: &crate::harness::strings(args),
                ..Said::default()
            },
            ..Moment::default()
        };
        let why = keep::may(&self.crag_home, &m).err()?;
        Some(format!(
            "{why} Nothing was saved or searched. Go on without crag here."
        ))
    }

    /// Answer one JSON-RPC message.
    fn handle(&mut self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method")?.as_str()?;

        if method == "initialize" {
            // What crag itself wrote outweighs the name a client gives.
            self.harness = self.named.clone().or_else(|| client_harness(req));
            self.has_folders = req.pointer("/params/capabilities/roots").is_some();
        }

        // A NOTIFICATION carries no id and gets no reply, by the JSON-RPC spec —
        // answering one is itself a protocol violation.
        let id = id?;

        let result = match method {
            "initialize" => initialize(),
            "tools/list" => json!({ "tools": tool_defs() }),
            "tools/call" => self.guarded_call(req),
            "ping" => json!({}),
            // Anything else is not served here, and says so: a client probing
            // for a newer protocol (Codex asks `server/discover` first) falls
            // back to `initialize` only on "method not found". An empty success
            // reads to it as a broken handshake, and the tools never load.
            _ => {
                return Some(json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {method}") }
                }))
            }
        };
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// [`Bridge::call_tool`], where a panic is one failed call and not the end of
    /// the session's memory.
    fn guarded_call(&mut self, req: &Value) -> Value {
        let call = std::panic::AssertUnwindSafe(|| self.call_tool(req));
        std::panic::catch_unwind(call).unwrap_or_else(|_| {
            self.ledger = None;
            tool_error("crag failed on this call: it panicked. Nothing was half written.".into())
        })
    }

    fn call_tool(&mut self, req: &Value) -> Value {
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        if !AGENT_TOOLS.contains(&name) && !(self.in_json && name == OBSERVE) {
            return tool_error(format!("unknown tool {name:?}"));
        }
        let refused = || unknown_arguments(name, &args).or_else(|| missing_arguments(name, &args));
        if let Some(refused) = (!self.in_json).then(refused).flatten() {
            return tool_error(refused);
        }
        self.folder = args["folder"]
            .as_str()
            .filter(|_| self.in_json)
            .map(str::to_string);
        if let Some(why) = self.is_left_alone(&args) {
            return tool_error(match self.in_json {
                true => json!({ "ok": false, "error": why }).to_string(),
                false => why,
            });
        }
        let body = match self.call(name, &args) {
            Ok(body) => body,
            // What is refused is the agent's to put right; anything else is
            // crag's own trouble. Either is said in the words it has.
            Err(e) => {
                if e.chain().any(|c| c.is::<rusqlite::Error>()) {
                    // The file may have been put in another place, or made
                    // again: the next call opens what is there then.
                    self.ledger = None;
                }
                json!({ "ok": false, "error": format!("{e:#}") })
            }
        };
        let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(true);
        let said = match self.in_json {
            true => body.to_string(),
            // A note or a session from before crag knew a form of secret can hold one.
            false => black_out(&render(name, &args, &body, ok)),
        };
        json!({
            "content": [{ "type": "text", "text": said }],
            "isError": !ok,
        })
    }

    /// Do one of the calls, and leave what comes after the reply in
    /// [`Bridge::after`].
    fn call(&mut self, name: &str, args: &Value) -> Result<Value> {
        let until = Deadline::within(CALL);
        let by = self.caller();
        // A ledger that could only be read may be writable by now.
        if self.ledger.as_ref().is_some_and(|l| !l.keeps) {
            self.ledger = None;
        }
        let ledger = match self.ledger.take() {
            Some(l) => l,
            None => open::open(&self.db, Who::Bridge)?,
        };
        let ledger = self.ledger.insert(ledger);
        anyhow::ensure!(
            ledger.ready,
            "{} was written by an older crag, and cannot be brought up to date where it can only \
             be read",
            self.db.display()
        );
        let roots = self.roots.clone();
        let roots = roots.or_else(|| crate::standing::roots_file(&self.db));
        let roots = DeviceRoots::load(roots.as_deref());
        let on = Ledger {
            conn: &ledger.conn,
            roots: &roots,
        };
        if name != "recall" {
            anyhow::ensure!(
                ledger.keeps,
                "nothing can be saved: {} cannot be written to (a full disk, or a folder that is \
                 only to be read)",
                self.db.display()
            );
        }
        if name == OBSERVE {
            let seen: Observation = serde_json::from_value(args.clone())?;
            moments::observe(&ledger.conn, &seen)?;
            return Ok(json!({ "ok": true }));
        }
        if name == "save" {
            let note: Save = serde_json::from_value(args.clone())?;
            let saved = open::patiently(on.conn, SAVE_WAITS, || {
                save(on, &self.install, &by, &note, until)
            });
            let saved = saved.map_err(|e| match open::is_busy(&e) {
                true => e.context(TOO_BUSY),
                false => e,
            })?;
            self.after.wrote = saved["source_id"].as_i64();
            return Ok(saved);
        }
        let ask: Recall = serde_json::from_value(args.clone())?;
        // The pages of the project are looked for meanwhile.
        let place = place_of_pages(on, &by, &ask, self.harness.as_deref());
        let page = place.clone().and_then(|place| {
            let ask = pages::Ask {
                crag_home: self.crag_home.clone(),
                place,
                prompt: ask.query.clone().unwrap_or_default(),
                had: pages::Had::These(self.quoted.clone()),
                ahead: None,
            };
            pages::begin(on.conn, ask)
        });
        let mut found = recall(on, &by, &ask, until)?;
        self.after.shown = found.shown;
        self.after.searched = ask.query.is_some();
        if ask.query.as_deref().is_some_and(is_about_asking) {
            if let Some(marks) = crate::calls::asks::listed(on.conn)? {
                found.reply["marks"] = json!(marks);
            }
        }
        let page = page.map(|page| page.end(on.conn)).unwrap_or_default();
        if !page.text.is_empty() {
            found.reply["pages"] = json!(page.text);
        }
        self.after.place = place.map(|place| (place, page.look));
        self.quoted.extend(page.quoted);
        Ok(found.reply)
    }

    /// Who calls: the client, and the folder its harness started this bridge in,
    /// which is where the agent works. A call that names no project is about the
    /// repository there.
    fn caller(&self) -> Caller {
        // An editor starts every server in the home folder, and says what is open.
        let open = folders_of_the_editor(std::env::var_os("WORKSPACE_FOLDER_PATHS"));
        let here = open
            .into_iter()
            .next()
            .or_else(|| std::env::current_dir().ok());
        let here = here.map(|d| d.to_string_lossy().into_owned());
        let folder = self.folder.clone().or(here);
        Caller::new(self.harness.as_deref(), None, folder.as_deref())
    }

    /// The session is over. A note that no hook spoke for is signed all the same, by
    /// a process that can wait for it.
    fn sign_the_rest(&mut self) {
        let Some(ledger) = self.ledger.as_ref().filter(|l| l.keeps && self.may_wait) else {
            return;
        };
        if sign_held(&ledger.conn, &self.install) {
            let _ = crate::tidy::start(&self.db);
        }
    }

    /// What the agent need not wait for, once it has its reply. The next call
    /// waits for this to end, so it is bounded: a few notes are read, and what is
    /// left is for `crag tidy`.
    fn afterwards(&mut self) {
        let after = std::mem::take(&mut self.after);
        let by = self.caller();
        let Some(ledger) = self.ledger.as_ref() else {
            return;
        };
        let conn = &ledger.conn;
        if ledger.keeps && (after.searched || !after.shown.is_empty()) {
            let place = after
                .place
                .filter(|_| !crag_core::pages::are_off(&self.crag_home));
            let kept = crag_core::store::together(conn, |conn| {
                moments::shown(conn, &by, &after.shown)?;
                if let Some((place, look)) = &place {
                    crag_core::pages::stood(conn, place, *look)?;
                }
                if after.searched {
                    usage::add(conn, &usage::today(), "recall\tagent", 1)?;
                }
                Ok(())
            });
            if let Err(e) = kept {
                eprintln!("crag: what was shown was not kept: {e:#}");
            }
        }
        if after.searched && self.cores.is_behind(conn) {
            self.cores.catch_up(Duration::ZERO);
        }
        if ledger.keeps && self.may_wait {
            self.may_wait = sign_held(conn, &self.install);
        }
        if let Some(note) = after.wrote {
            self.may_wait = true;
            // Until the encoder has read it, a note is found by its own words.
            if let Err(e) = index::read_some(conn, &index::encoder(), READ_AFTER_SAVE, 1) {
                eprintln!("crag: reading the note: {e:#}");
            }
            if ledger.keeps {
                // What it means takes longer to read, and the next call would wait for that.
                crate::ahead::begin(&self.db, None);
            }
            if crate::sync::is_shared(conn, note) {
                // Saves come in bursts: one sync after the burst carries them all.
                self.cores.catch_up(Duration::from_secs(2));
            }
        }
        if ledger.keeps && (after.wrote.is_some() || after.searched) {
            open::empty_log(conn, &self.db, Who::Bridge);
            if crate::tidy::due(conn).unwrap_or(false) {
                let _ = crate::tidy::start(&self.db);
            }
        }
    }
}

/// Whose pages a search is given with what it finds: only a client that gets none with a
/// prompt, because its harness drops what a hook says there or because it has no hooks. None
/// for a search in another project.
fn place_of_pages(
    on: Ledger,
    by: &Caller,
    ask: &Recall,
    harness: Option<&str>,
) -> Option<crag_core::pages::Place> {
    let known = harness.and_then(crate::harness::Harness::of_client);
    let gets_them = known.is_some_and(|h| h.dialect().prompt_context);
    if gets_them || ask.query.is_none() || ask.session.is_some() || ask.notes_only {
        return None;
    }
    let cwd = PathBuf::from(by.folder.as_deref()?);
    let incoming = crate::harness::Incoming {
        cwd: Some(cwd.clone()),
        ..Default::default()
    };
    let here = crate::standing::standing(&incoming, on.conn, on.roots)?;
    let named = ask.project.as_deref().map(str::trim);
    let is_here = |project: &str| project.is_empty() || here.projects().contains(&project);
    named
        .is_none_or(is_here)
        .then(|| pages::place(&here, Some(&cwd)))
        .flatten()
}

/// Sign the notes that waited long enough for the hook that knows their session.
/// Whether one still waits.
fn sign_held(conn: &rusqlite::Connection, install: &Install) -> bool {
    match record::enter(conn, install, Scope::Held, SIGNED_AT_ONCE) {
        Ok(_) => crate::core_cmd::say_started_again(conn),
        Err(e) => eprintln!("crag: signing notes: {e:#}"),
    }
    record::waits_for_a_session(conn).unwrap_or(false)
}

/// How many notes are signed after one reply.
const SIGNED_AT_ONCE: usize = 20;

/// How many notes the encoder reads after a save, newest first: the one just
/// saved, and a few that came from elsewhere. A twentieth of a second each.
const READ_AFTER_SAVE: usize = 4;

/// The harness an `initialize` request names, from the protocol's own
/// `params.clientInfo.name`.
///
/// A name in crag's harness table, alone or with more behind it (Cursor's
/// `cursor-vscode`, Copilot's `copilot-cli`), is recorded as that harness's
/// canonical name. Any other name is recorded as the client gave it,
/// sanitised by [`crate::calls::sanitise_provenance`] — an unrecognised
/// client is reported, never mapped onto a harness it might be.
fn client_harness(req: &Value) -> Option<String> {
    let raw = req
        .pointer("/params/clientInfo/name")
        .and_then(Value::as_str)?;
    let name = crate::calls::sanitise_provenance(raw)?;
    let known = crate::harness::Harness::of_client(&name);
    Some(known.map_or(name, |h| h.name().to_string()))
}

fn initialize() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "crag", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// What one tool call's reply reads as to the agent: plain text
/// ([`crag_core::text`]).
fn render(tool: &str, args: &Value, body: &Value, ok: bool) -> String {
    use crag_core::text;
    let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    // Whatever is quoted in it was written by somebody else.
    let safe = |text: String| crag_core::words::untagged(&text);
    safe(match (tool, ok) {
        (_, false) => text::refused(body),
        ("recall", true) if body["moment"].is_object() => text::moment(&body["moment"]),
        ("recall", true) if given("source_id") => text::whole_note(body),
        ("recall", true) if given("session") && body["within"].is_null() => text::session(body),
        ("recall", true) => {
            let marks = body["marks"].as_str().map(|marks| safe(marks.into()));
            let pages = pages(body["pages"].as_str().unwrap_or_default());
            let found = safe(text::recall_hits(body));
            let all = [marks.unwrap_or_default(), found, pages].into_iter();
            let all: Vec<String> = all.filter(|said| !said.is_empty()).collect();
            return all.join("\n");
        }
        ("save", true) => text::saved(body),
        _ => body.to_string(),
    })
}

/// Why a call is refused for an argument its tool does not take, or `None`.
/// The calls take more than an agent may ask (`source_id` on save): the bridge
/// passes on only what the agent's schema names.
fn unknown_arguments(tool: &str, args: &Value) -> Option<String> {
    let defs = tool_defs();
    let def = defs.iter().find(|d| d["name"] == tool)?;
    let known = def["inputSchema"]["properties"].as_object()?;
    let extra: Vec<&str> = args
        .as_object()?
        .iter()
        .filter(|(k, v)| !v.is_null() && !known.contains_key(k.as_str()))
        .map(|(k, _)| k.as_str())
        .collect();
    if extra.is_empty() {
        return None;
    }
    let mut names: Vec<&str> = known.keys().map(String::as_str).collect();
    names.sort_unstable();
    Some(format!(
        "{tool} takes {}; not {}. A note is its story, its refs and its files.",
        names.join(", "),
        extra.join(", ")
    ))
}

/// Whether `args` could be a call to crag's own `tool`: some arguments, and
/// none its schema does not name. For a harness that reports an MCP call
/// without saying whose tool it was.
pub fn takes(tool: &str, args: &Value) -> bool {
    AGENT_TOOLS.contains(&tool)
        && args.as_object().is_some_and(|a| !a.is_empty())
        && unknown_arguments(tool, args).is_none()
}

/// The required arguments a call left out, said back with the form: the
/// schema is enforced by refusal, always.
fn missing_arguments(tool: &str, args: &Value) -> Option<String> {
    let defs = tool_defs();
    let def = defs.iter().find(|d| d["name"] == tool)?;
    let missing: Vec<&str> = def["inputSchema"]["required"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|k| args.get(*k).is_none_or(Value::is_null))
        .collect();
    if missing.is_empty() {
        return None;
    }
    Some(format!("{tool} needs {}.", missing.join(", ")))
}

fn tool_error(message: String) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

#[cfg(test)]
mod tests;
