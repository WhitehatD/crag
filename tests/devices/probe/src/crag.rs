//! crag as a harness reaches it: `crag hook <moment>` with the harness's payload
//! on stdin, and `crag mcp` over stdio. Where the program still has a service it
//! is started and ended too; a program that has none is told apart by its
//! `crag daemon`, which ends at once and well.

use crate::json::{js, Json};
use crate::sys;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The home folder a program is given.
#[derive(Clone, Debug)]
pub enum Home {
    AsItIs,
    None,
    At(PathBuf),
}

impl Home {
    /// A home with crag's own folder in it, as `crag init` leaves one. One that
    /// cannot be written has none.
    pub fn at(path: &str) -> Self {
        let _ = std::fs::create_dir_all(Path::new(path).join(".crag"));
        Home::At(PathBuf::from(path))
    }
}

pub struct Crag {
    /// The program, and before it whatever runs it (an emulator).
    pub argv: Vec<String>,
    /// The ledger, or nothing said about where it is.
    pub db: Option<PathBuf>,
    /// The folders the agents work in are made here.
    pub dir: PathBuf,
    pub port: u16,
    pub home: Home,
    /// The moment every call believes it is, where answers are compared.
    pub at: Option<String>,
    /// How long one call may take before it counts as hung.
    pub give_up: Duration,
    pub has_service: bool,
    service: Mutex<Option<Child>>,
    /// The last of what the service wrote on its error output.
    said: Arc<Mutex<String>>,
    live: Mutex<Vec<u32>>,
    pub hook_ms: Mutex<Vec<f64>>,
    pub peak_kb: Mutex<u64>,
    /// Processes started, whatever became of them.
    pub started: Mutex<u64>,
    /// Those of them that were ended by [`Crag::kill_all`] before they were done.
    pub killed: Mutex<u64>,
}

/// What a tool answered: its text, and whether it was refused.
pub struct Reply {
    pub text: String,
    pub refused: bool,
}

/// How one hook ended.
pub struct Hooked {
    pub code: i64,
    pub text: String,
}

impl Hooked {
    /// Whether it did its work: it ended well and did not say it could not.
    pub fn well(&self) -> bool {
        self.code == 0 && !self.text.lines().any(|l| l.starts_with("crag: "))
    }
}

impl Crag {
    pub fn new(argv: Vec<String>, db: Option<PathBuf>, dir: PathBuf, port: u16) -> Self {
        Crag {
            argv,
            db,
            dir,
            port,
            home: Home::AsItIs,
            at: None,
            give_up: Duration::from_secs(60),
            has_service: false,
            service: Mutex::new(None),
            said: Arc::default(),
            live: Mutex::new(Vec::new()),
            hook_ms: Mutex::new(Vec::new()),
            peak_kb: Mutex::new(0),
            started: Mutex::new(0),
            killed: Mutex::new(0),
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    #[expect(clippy::disallowed_methods, reason = "it is no part of crag")]
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.argv[0]);
        c.args(&self.argv[1..]).args(args);
        // Nothing here may leave the machine, and every machine shows the same time.
        c.env("DO_NOT_TRACK", "1").env("TZ", "UTC");
        for name in ["CRAG_TELEMETRY_URL", "CRAG_API_URL"] {
            c.env(name, "http://127.0.0.1:9");
        }
        for name in ["CRAG_DB", "CRAG_REPLAY_AT"] {
            c.env_remove(name);
        }
        if let Some(db) = &self.db {
            c.env("CRAG_DB", db);
        }
        if let Some(at) = &self.at {
            c.env("CRAG_REPLAY_AT", at);
        }
        match &self.home {
            Home::AsItIs => {}
            Home::None => {
                c.env_remove("HOME").env_remove("USERPROFILE");
            }
            Home::At(p) => {
                c.env("HOME", p).env("USERPROFILE", p);
            }
        }
        c
    }

    fn spawn(&self, c: &mut Command) -> Result<Child, String> {
        let child = c
            .spawn()
            .map_err(|e| format!("{} does not start: {e}", self.argv.join(" ")))?;
        *self.started.lock().unwrap() += 1;
        self.live.lock().unwrap().push(child.id());
        Ok(child)
    }

    fn ended(&self, child: &mut Child) -> i64 {
        // Taken off the list first: once it is waited for, its number may be another's.
        let pid = child.id();
        self.live.lock().unwrap().retain(|p| *p != pid);
        let (code, peak) = sys::finish(child);
        if code == sys::ENDED {
            *self.killed.lock().unwrap() += 1;
        }
        let mut most = self.peak_kb.lock().unwrap();
        *most = peak.max(*most);
        code
    }

    /// The folder of a project. A folder outside every repository is a project of its own.
    pub fn folder(&self, name: &str) -> PathBuf {
        let d = self.dir.join(name);
        let _ = std::fs::create_dir_all(&d);
        d
    }

    /// Start the service, where there is one, and wait until it answers.
    pub fn start(&mut self) -> Result<(), String> {
        let port = self.port.to_string();
        let mut args = vec!["daemon", "--port", &port];
        let db = self.db.as_ref().map(|p| p.to_string_lossy().into_owned());
        if let Some(db) = &db {
            args.extend(["--db", db]);
        }
        let mut c = self.command(&args);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = self.spawn(&mut c)?;
        self.said = tail_of(child.stderr.take());
        let since = Instant::now();
        loop {
            if healthy(self.port) {
                self.has_service = true;
                *self.service.lock().unwrap() = Some(child);
                return Ok(());
            }
            if let Ok(Some(s)) = child.try_wait() {
                let pid = child.id();
                self.live.lock().unwrap().retain(|p| *p != pid);
                if s.success() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(50));
                return Err(format!("its service ended ({s}): {}", self.last_words()));
            }
            if since.elapsed() > self.give_up.max(Duration::from_secs(120)) {
                self.kill_all();
                let _ = child.wait();
                return Err("its service never answered".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn program(&self) -> &Path {
        Path::new(self.argv.last().map_or("", String::as_str))
    }

    /// How many processes of crag there still are once `wait` is over, or none is left.
    pub fn left_running(&self, wait: Duration) -> usize {
        let since = Instant::now();
        loop {
            let left = sys::running(self.program()).len();
            if left == 0 || since.elapsed() > wait {
                return left;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What the service said last, or nothing where there is none.
    pub fn last_words(&self) -> String {
        self.said.lock().unwrap().trim().to_string()
    }

    /// End every process of crag at once.
    pub fn kill_all(&self) {
        let mut pids = self.live.lock().unwrap().clone();
        for p in sys::running(self.program()) {
            if !pids.contains(&p) {
                pids.push(p);
            }
        }
        for p in &pids {
            sys::end(*p);
        }
        if let Some(mut c) = self.service.lock().unwrap().take() {
            let pid = c.id();
            let _ = c.wait();
            self.live.lock().unwrap().retain(|p| *p != pid);
            *self.killed.lock().unwrap() += 1;
        }
    }

    /// Run one command to its end. `Err` when it did not end in time.
    pub fn run(&self, args: &[&str], cwd: &Path, input: &str) -> Result<Hooked, String> {
        let mut c = self.command(args);
        c.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = self.spawn(&mut c)?;
        if let Some(mut to) = child.stdin.take() {
            let _ = to.write_all(input.as_bytes());
        }
        let out = child.stdout.take();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut o) = out {
                let _ = o.read_to_end(&mut text);
            }
            let _ = tx.send(String::from_utf8_lossy(&text).into_owned());
        });
        let text = rx.recv_timeout(self.give_up);
        if text.is_err() {
            sys::end(child.id());
        }
        let code = self.ended(&mut child);
        match text {
            Ok(text) => Ok(Hooked { code, text }),
            Err(_) => Err(format!(
                "crag {} did not end in {} s",
                args.join(" "),
                self.give_up.as_secs()
            )),
        }
    }

    /// One hook, given what Claude Code gives it.
    pub fn hook(
        &self,
        moment: &str,
        session: &str,
        cwd: &Path,
        more: &str,
    ) -> Result<Hooked, String> {
        let name = match moment {
            "prompt" => "UserPromptSubmit",
            "pre-tool" => "PreToolUse",
            "post-tool" => "PostToolUse",
            _ => "Stop",
        };
        let payload = format!(
            "{{\"session_id\":{},\"transcript_path\":\"\",\"cwd\":{},\"permission_mode\":\"default\",\"hook_event_name\":\"{name}\",{more}}}",
            js(session),
            js(&cwd.to_string_lossy()),
        );
        let url = self.url();
        let mut args = vec!["hook", moment, "--url", &url];
        let db = self.db.as_ref().map(|p| p.to_string_lossy().into_owned());
        if let Some(db) = &db {
            args.extend(["--db", db]);
        }
        let since = Instant::now();
        let out = self.run(&args, cwd, &payload)?;
        self.hook_ms
            .lock()
            .unwrap()
            .push(since.elapsed().as_secs_f64() * 1000.0);
        Ok(out)
    }

    pub fn prompt(&self, session: &str, cwd: &Path, text: &str) -> Result<Hooked, String> {
        self.hook("prompt", session, cwd, &format!("\"prompt\":{}", js(text)))
    }

    /// Open the bridge an agent speaks to for as long as its session lasts.
    pub fn talk(&self, cwd: &Path) -> Result<Talk<'_>, String> {
        let url = self.url();
        let mut c = self.command(&["mcp", "--url", &url]);
        c.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = self.spawn(&mut c)?;
        let to = child.stdin.take();
        let from = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut from = BufReader::new(from);
            let mut line = String::new();
            // A line with no end was cut off as its writer was killed: no answer.
            while from.read_line(&mut line).is_ok_and(|n| n > 0) && line.ends_with('\n') {
                if tx.send(std::mem::take(&mut line)).is_err() {
                    break;
                }
            }
        });
        let mut t = Talk {
            crag: self,
            child,
            to,
            from: rx,
            n: 0,
        };
        t.ask(
            "initialize",
            "{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{},\"clientInfo\":{\"name\":\"claude-code\",\"version\":\"0\"}}",
        )?;
        t.say("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}")?;
        Ok(t)
    }
}

pub struct Talk<'a> {
    crag: &'a Crag,
    child: Child,
    to: Option<ChildStdin>,
    from: Receiver<String>,
    n: u64,
}

impl Talk<'_> {
    fn say(&mut self, line: &str) -> Result<(), String> {
        let to = self.to.as_mut().ok_or("the bridge is closed")?;
        writeln!(to, "{line}")
            .and_then(|()| to.flush())
            .map_err(|e| format!("the bridge is gone: {e}"))
    }

    pub fn ask(&mut self, method: &str, params: &str) -> Result<Json, String> {
        self.n += 1;
        self.say(&format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"{method}\",\"params\":{params}}}",
            self.n
        ))?;
        let line = self
            .from
            .recv_timeout(self.crag.give_up)
            .map_err(|e| match e {
                RecvTimeoutError::Timeout => format!(
                    "{method} was not answered in {} s",
                    self.crag.give_up.as_secs()
                ),
                RecvTimeoutError::Disconnected => format!("the bridge ended during {method}"),
            })?;
        let v = Json::parse(line.trim())
            .ok_or_else(|| format!("{method} was not answered in JSON: {line}"))?;
        match v.get("error") {
            Json::Null => Ok(v.get("result").clone()),
            e => Err(format!("{method}: {}", e.get("message").text())),
        }
    }

    pub fn call(&mut self, tool: &str, args: &str) -> Result<Reply, String> {
        let r = self.ask(
            "tools/call",
            &format!("{{\"name\":\"{tool}\",\"arguments\":{args}}}"),
        )?;
        let parts: Vec<&str> = r
            .get("content")
            .list()
            .iter()
            .map(|c| c.get("text").text())
            .collect();
        Ok(Reply {
            text: parts.join("\n"),
            refused: *r.get("isError") == Json::Bool(true),
        })
    }

    /// Save a note. Its number, once crag has said it is kept; else why not.
    pub fn save(&mut self, subject: &str, headline: &str, story: &str) -> Result<i64, String> {
        let r = self.call(
            "save",
            &format!(
                "{{\"subject\":{},\"headline\":{},\"story\":{}}}",
                js(subject),
                js(headline),
                js(story)
            ),
        )?;
        match number(&r.text) {
            Some(id) if !r.refused => Ok(id),
            _ => Err(format!("refused: {}", r.text)),
        }
    }

    pub fn recall(&mut self, query: &str) -> Result<String, String> {
        let r = self.call("recall", &format!("{{\"query\":{}}}", js(query)))?;
        if r.refused {
            return Err(format!("refused: {}", r.text));
        }
        Ok(r.text)
    }

    pub fn whole(&mut self, id: i64) -> Result<String, String> {
        Ok(self
            .call("recall", &format!("{{\"source_id\":{id}}}"))?
            .text)
    }
}

impl Drop for Talk<'_> {
    /// Close its input, as a harness does, and give it a moment to end by itself.
    fn drop(&mut self) {
        self.to = None;
        let since = Instant::now();
        while !matches!(
            self.from.recv_timeout(Duration::from_millis(20)),
            Err(RecvTimeoutError::Disconnected)
        ) {
            if since.elapsed() > Duration::from_secs(20) {
                sys::end(self.child.id());
                break;
            }
        }
        self.crag.ended(&mut self.child);
    }
}

/// The number after the first `#` in `text`.
pub fn number(text: &str) -> Option<i64> {
    let at = text.find('#')? + 1;
    let digits: String = text[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// The last of what a program writes, as it writes it.
fn tail_of(from: Option<impl Read + Send + 'static>) -> Arc<Mutex<String>> {
    let said = Arc::new(Mutex::new(String::new()));
    let keep = said.clone();
    std::thread::spawn(move || {
        for line in from
            .into_iter()
            .flat_map(|f| BufReader::new(f).lines())
            .map_while(Result::ok)
        {
            let mut s = keep.lock().unwrap();
            if s.len() > 600 {
                s.clear();
            }
            s.push_str(&line);
            s.push(' ');
        }
    });
    said
}

/// Whether something on this port answers `GET /health` with a 200.
fn healthy(port: u16) -> bool {
    http(port, "GET", "/health", "", Duration::from_secs(5))
        .is_ok_and(|(status, _, _)| status == 200)
}

/// One HTTP call to this machine: its status, headers and body.
pub fn http(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    wait: Duration,
) -> Result<(u16, String, String), String> {
    let text = |e: std::io::Error| e.to_string();
    let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut s =
        std::net::TcpStream::connect_timeout(&at, Duration::from_millis(500)).map_err(text)?;
    s.set_read_timeout(Some(wait)).map_err(text)?;
    let ask = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(ask.as_bytes()).map_err(text)?;
    let mut from = BufReader::new(s);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).map_err(text)? == 0 || line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or("no status")?;
    let header = |name: &str| {
        head.lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    };
    let mut body = Vec::new();
    match header("content-length").and_then(|n| n.parse::<u64>().ok()) {
        Some(n) => {
            from.take(n).read_to_end(&mut body).map_err(text)?;
        }
        None => {
            from.read_to_end(&mut body).map_err(text)?;
        }
    }
    Ok((status, head, String::from_utf8_lossy(&body).into_owned()))
}
