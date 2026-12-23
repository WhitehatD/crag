//! The measuring half of the scoreboard: a program small enough to disappear
//! beside what it measures, the same on Windows, Linux and in an empty
//! container.
//!
//! It reads commands on stdin, one a line, fields separated by tabs, and
//! answers each with JSON lines, the last of them `{"done":"<command>"}`.
//! It knows nothing about crag: it starts the program it is told to, hands it
//! a file on stdin, and reports how long that took and what it used.
//!
//! Standard library only, so `rustc -O drive.rs` is the whole build.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

/// What one finished process used.
#[derive(Default, Clone, Copy)]
struct Used {
    code: i64,
    cpu_us: u64,
    /// The most memory it held: private bytes on Windows, resident elsewhere.
    peak_kb: u64,
    /// Bytes it asked the system to read, cached or not.
    read: u64,
    faults: u64,
}

/// What one running process holds now.
#[derive(Default)]
struct Running {
    pid: u32,
    /// Memory only it holds, in RAM or paged out.
    private_kb: u64,
    /// Memory of it that is in RAM.
    resident_kb: u64,
    peak_kb: u64,
    cpu_us: u64,
    read: u64,
    written: u64,
    faults: u64,
    threads: u64,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // The empty program every time is compared with.
    if args.get(1).map(String::as_str) == Some("--nothing") {
        return;
    }
    let mut d = Driver {
        prog: PathBuf::new(),
        me: std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0])),
        env: Vec::new(),
        cwd: None,
        service: None,
        log: None,
    };
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let f: Vec<&str> = line.split('\t').collect();
        if f[0].is_empty() {
            continue;
        }
        if f[0] == "quit" {
            break;
        }
        if let Err(e) = d.command(&f) {
            say(&format!("{{\"error\":{}}}", js(&format!("{}: {e}", f[0]))));
        }
        say(&format!("{{\"done\":{}}}", js(f[0])));
    }
    d.stop();
}

struct Driver {
    prog: PathBuf,
    me: PathBuf,
    env: Vec<(String, Option<String>)>,
    cwd: Option<PathBuf>,
    service: Option<Child>,
    log: Option<PathBuf>,
}

type Res = Result<(), String>;

fn say(line: &str) {
    let out = std::io::stdout();
    let mut out = out.lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn text<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

impl Driver {
    fn command(&mut self, f: &[&str]) -> Res {
        let at = |i: usize| {
            f.get(i)
                .copied()
                .ok_or_else(|| format!("field {i} is missing"))
        };
        let num = |i: usize| at(i)?.parse::<u64>().map_err(text);
        match f[0] {
            "prog" => self.prog = PathBuf::from(at(1)?),
            "cwd" => self.cwd = Some(PathBuf::from(at(1)?)),
            // A name with no value is taken out of what programs inherit.
            "env" => self
                .env
                .push((at(1)?.to_string(), f.get(2).map(|v| v.to_string()))),
            "log" => self.log = Some(PathBuf::from(at(1)?)),
            // start <port> <wait ms> <args...>
            "start" => self.start(num(1)?, num(2)?, &f[3..])?,
            "stop" => self.stop(),
            // run <at once> <gap ms> <give up ms> <list>
            "run" => self.run(num(1)?, num(2)?, num(3)?, at(4)?)?,
            // talk <at once> <gap ms> <give up ms> <list>
            "talk" => self.talk(num(1)?, num(2)?, num(3)?, at(4)?)?,
            "procs" => {
                for p in sys::running(&self.prog) {
                    say(&format!(
                        "{{\"pid\":{},\"private_kb\":{},\"resident_kb\":{},\"peak_kb\":{},\"cpu_us\":{},\"read\":{},\"written\":{},\"faults\":{},\"threads\":{}}}",
                        p.pid, p.private_kb, p.resident_kb, p.peak_kb, p.cpu_us, p.read, p.written, p.faults, p.threads
                    ));
                }
            }
            // squeeze <MB>: that much RAM and no more, for each running one.
            "squeeze" => {
                let mb = num(1)?;
                for p in sys::running(&self.prog) {
                    let ok = sys::squeeze(p.pid, mb);
                    say(&format!("{{\"pid\":{},\"squeezed\":{ok}}}", p.pid));
                }
            }
            "sleep" => std::thread::sleep(Duration::from_millis(num(1)?)),
            "copy" => {
                if let Some(dir) = Path::new(at(2)?).parent() {
                    std::fs::create_dir_all(dir).map_err(text)?;
                }
                let n = std::fs::copy(at(1)?, at(2)?).map_err(text)?;
                say(&format!("{{\"copied\":{n}}}"));
            }
            "clear" => {
                let _ = std::fs::remove_dir_all(at(1)?);
                std::fs::create_dir_all(at(1)?).map_err(text)?;
            }
            "files" => files(Path::new(at(1)?)),
            "cat" => {
                let t = std::fs::read(at(1)?).map_err(text)?;
                say(&format!("{{\"text\":{}}}", js(&String::from_utf8_lossy(&t))));
            }
            other => return Err(format!("unknown command {other}")),
        }
        Ok(())
    }

    /// The program with what every run of it inherits.
    fn cmd(&self, args: &[&str], env: &str) -> Command {
        let mut c = match args.first() {
            Some(&"@nothing") => {
                let mut c = Command::new(&self.me);
                c.arg("--nothing");
                c
            }
            _ => {
                let mut c = Command::new(&self.prog);
                c.args(args);
                c
            }
        };
        for (k, v) in &self.env {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        for pair in env.split(";;").filter(|p| !p.is_empty()) {
            if let Some((k, v)) = pair.split_once('=') {
                c.env(k, v);
            }
        }
        if let Some(d) = &self.cwd {
            c.current_dir(d);
        }
        c
    }

    /// Start the program's service and wait until it answers `/health`.
    fn start(&mut self, port: u64, wait: u64, args: &[&str]) -> Res {
        self.stop();
        let t = Instant::now();
        let err = match &self.log {
            Some(p) => File::options()
                .create(true)
                .append(true)
                .open(p)
                .map_or_else(|_| Stdio::null(), Stdio::from),
            None => Stdio::null(),
        };
        let mut child = self
            .cmd(args, "")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(err)
            .spawn()
            .map_err(text)?;
        loop {
            if healthy(port as u16) {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                say(&format!("{{\"ready_ms\":{ms:.3},\"pid\":{}}}", child.id()));
                self.service = Some(child);
                return Ok(());
            }
            if let Ok(Some(s)) = child.try_wait() {
                say(&format!(
                    "{{\"exited\":{},\"after_ms\":{}}}",
                    s.code().unwrap_or(-1),
                    t.elapsed().as_millis()
                ));
                return Ok(());
            }
            if t.elapsed() > Duration::from_millis(wait) {
                let _ = child.kill();
                let _ = child.wait();
                say("{\"exited\":null,\"after_ms\":null}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// End everything running from the program's file, whoever started it.
    fn stop(&mut self) {
        if let Some(mut c) = self.service.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if !self.prog.as_os_str().is_empty() {
            for p in sys::running(&self.prog) {
                sys::end(p.pid);
            }
        }
    }

    /// Each line of `list`, `stdin file <tab> K=V;;K=V <tab> args...`, as one
    /// run of the program, `at_once` of them at a time.
    fn run(&self, at_once: u64, gap: u64, give_up: u64, list: &str) -> Res {
        self.many(at_once, gap, give_up, list, |i, f, watch| {
            let args: Vec<&str> = f[2..].to_vec();
            let mut c = self.cmd(&args, f[1]);
            let input = File::open(f[0]).map_err(text)?;
            c.stdin(Stdio::from(input))
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let t = Instant::now();
            let mut child = c.spawn().map_err(text)?;
            watch.on(child.id());
            let mut out = Vec::new();
            if let Some(mut s) = child.stdout.take() {
                let _ = s.read_to_end(&mut out);
            }
            let used = sys::finish(&mut child);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let late = watch.off();
            say(&format!(
                "{{\"i\":{i},\"ms\":{ms:.3},{},\"gave_up\":{late},\"out\":{}}}",
                used_json(&used),
                js(&String::from_utf8_lossy(&out))
            ));
            Ok(())
        })
    }

    /// Each line of `list`, the same shape, as one conversation: the program
    /// stays open and each line of the file is sent when the last was
    /// answered. A line with no `"id"` expects no answer.
    fn talk(&self, at_once: u64, gap: u64, give_up: u64, list: &str) -> Res {
        self.many(at_once, gap, give_up, list, |i, f, watch| {
            let args: Vec<&str> = f[2..].to_vec();
            let asks = std::fs::read_to_string(f[0]).map_err(text)?;
            let mut c = self.cmd(&args, f[1]);
            c.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let t0 = Instant::now();
            let mut child = c.spawn().map_err(text)?;
            let mut to: ChildStdin = child.stdin.take().ok_or("no stdin")?;
            let mut from = BufReader::new(child.stdout.take().ok_or("no stdout")?);
            for (n, ask) in asks.lines().filter(|l| !l.trim().is_empty()).enumerate() {
                watch.on(child.id());
                let t = if n == 0 { t0 } else { Instant::now() };
                if writeln!(to, "{ask}").and_then(|()| to.flush()).is_err() {
                    break;
                }
                if !ask.contains("\"id\"") {
                    continue;
                }
                let mut reply = String::new();
                let got = from.read_line(&mut reply).unwrap_or(0);
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let late = watch.off();
                say(&format!(
                    "{{\"i\":{i},\"n\":{n},\"ms\":{ms:.3},\"gave_up\":{late},\"out\":{}}}",
                    js(reply.trim_end())
                ));
                if got == 0 {
                    break;
                }
                if gap > 0 {
                    std::thread::sleep(Duration::from_millis(gap));
                }
            }
            drop(to);
            watch.on(child.id());
            let used = sys::finish(&mut child);
            watch.off();
            say(&format!("{{\"i\":{i},{}}}", used_json(&used)));
            Ok(())
        })
    }

    fn many(
        &self,
        at_once: u64,
        gap: u64,
        give_up: u64,
        list: &str,
        one: impl Fn(usize, &[&str], &Watch) -> Res + Sync,
    ) -> Res {
        let list = std::fs::read_to_string(list).map_err(text)?;
        let jobs: Vec<Vec<&str>> = list
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.split('\t').collect())
            .collect();
        let next = AtomicUsize::new(0);
        let workers = (at_once.max(1) as usize).min(jobs.len().max(1));
        let gate = Barrier::new(workers);
        let watches: Vec<Arc<Watch>> = (0..workers)
            .map(|_| Arc::new(Watch::new(self.prog.clone())))
            .collect();
        let over = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            {
                let (watches, over) = (watches.clone(), over.clone());
                s.spawn(move || {
                    while over.load(Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(200));
                        for w in &watches {
                            w.check(Duration::from_millis(give_up));
                        }
                    }
                });
            }
            let hands: Vec<_> = watches
                .iter()
                .map(|w| {
                    let (next, jobs, one, gate) = (&next, &jobs, &one, &gate);
                    s.spawn(move || {
                        gate.wait();
                        loop {
                            let i = next.fetch_add(1, Ordering::SeqCst);
                            let Some(job) = jobs.get(i) else { break };
                            if job.len() < 3 {
                                continue;
                            }
                            if let Err(e) = one(i, job, w) {
                                say(&format!("{{\"i\":{i},\"error\":{}}}", js(&e)));
                            }
                            if gap > 0 {
                                std::thread::sleep(Duration::from_millis(gap));
                            }
                        }
                    })
                })
                .collect();
            for h in hands {
                let _ = h.join();
            }
            over.store(1, Ordering::SeqCst);
        });
        Ok(())
    }
}

/// Ends a run that takes too long, so one hung program never hangs the rest.
struct Watch {
    prog: PathBuf,
    now: Mutex<(Option<(u32, Instant)>, bool)>,
}

impl Watch {
    fn new(prog: PathBuf) -> Self {
        Watch {
            prog,
            now: Mutex::new((None, false)),
        }
    }
    fn on(&self, pid: u32) {
        *self.now.lock().unwrap() = (Some((pid, Instant::now())), false);
    }
    /// Whether the run was ended for taking too long.
    fn off(&self) -> bool {
        let mut n = self.now.lock().unwrap();
        n.0 = None;
        std::mem::take(&mut n.1)
    }
    fn check(&self, limit: Duration) {
        let mut n = self.now.lock().unwrap();
        let Some((pid, since)) = n.0 else { return };
        if since.elapsed() > limit {
            n.1 = true;
            sys::end(pid);
        }
        // Still waiting: a process it left behind holds its output open.
        if since.elapsed() > limit + Duration::from_secs(5) {
            for p in sys::running(&self.prog) {
                sys::end(p.pid);
            }
        }
    }
}

fn used_json(u: &Used) -> String {
    format!(
        "\"code\":{},\"cpu_us\":{},\"peak_kb\":{},\"read\":{},\"faults\":{}",
        u.code, u.cpu_us, u.peak_kb, u.read, u.faults
    )
}

/// Whether something on this port answers `GET /health` with a 200.
fn healthy(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let ask = format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if s.write_all(ask.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 12];
    s.read_exact(&mut head).is_ok() && head.ends_with(b"200")
}

fn files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        match std::fs::metadata(&p) {
            Ok(m) if m.is_dir() => files(&p),
            Ok(m) => say(&format!(
                "{{\"file\":{},\"bytes\":{}}}",
                js(&p.to_string_lossy()),
                m.len()
            )),
            Err(_) => {}
        }
    }
}

/// `s` as a JSON string.
fn js(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(windows)]
mod sys {
    use super::{Running, Used};
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::process::Child;

    type H = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        cb: u32,
        faults: u32,
        peak_ws: usize,
        ws: usize,
        quota: [usize; 4],
        pagefile: usize,
        peak_pagefile: usize,
        private: usize,
    }

    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        base: i32,
        flags: u32,
        exe: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(p: H, m: *mut Memory, cb: u32) -> i32;
        fn GetProcessTimes(p: H, a: *mut u64, b: *mut u64, k: *mut u64, u: *mut u64) -> i32;
        fn GetProcessIoCounters(p: H, c: *mut [u64; 6]) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> H;
        fn Process32FirstW(s: H, e: *mut Entry) -> i32;
        fn Process32NextW(s: H, e: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> H;
        fn QueryFullProcessImageNameW(p: H, flags: u32, name: *mut u16, len: *mut u32) -> i32;
        fn SetProcessWorkingSetSizeEx(p: H, min: usize, max: usize, flags: u32) -> i32;
        fn TerminateProcess(p: H, code: u32) -> i32;
        fn CloseHandle(h: H) -> i32;
    }

    fn numbers(h: H) -> (Memory, u64, [u64; 6]) {
        let mut m = Memory {
            cb: std::mem::size_of::<Memory>() as u32,
            ..Default::default()
        };
        let (mut a, mut b, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
        let mut io = [0u64; 6];
        // SAFETY: `h` is an open process handle and every pointer is to a
        // local of the size the call writes.
        unsafe {
            K32GetProcessMemoryInfo(h, &mut m, std::mem::size_of::<Memory>() as u32);
            GetProcessTimes(h, &mut a, &mut b, &mut k, &mut u);
            GetProcessIoCounters(h, &mut io);
        }
        (m, (k + u) / 10, io)
    }

    pub fn finish(c: &mut Child) -> Used {
        let code = c.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
        // The counters of a finished process stand while its handle is open.
        let (m, cpu_us, io) = numbers(c.as_raw_handle() as H);
        Used {
            code: code as i64,
            cpu_us,
            peak_kb: m.peak_pagefile as u64 / 1024,
            read: io[3],
            faults: m.faults as u64,
        }
    }

    fn open(pid: u32) -> Option<H> {
        // Query, set quota, terminate.
        // SAFETY: returns null for a process that is gone or not ours.
        let h = unsafe { OpenProcess(0x0400 | 0x0100 | 0x0001 | 0x0010, 0, pid) };
        (!h.is_null()).then_some(h)
    }

    pub fn running(prog: &Path) -> Vec<Running> {
        let want = std::fs::canonicalize(prog)
            .unwrap_or_else(|_| prog.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase();
        let name = prog
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let mut out = Vec::new();
        // SAFETY: the snapshot is walked with an entry whose size is set, and
        // every handle opened is closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(2, 0);
            let mut e: Entry = std::mem::zeroed();
            e.size = std::mem::size_of::<Entry>() as u32;
            let mut more = Process32FirstW(snap, &mut e);
            while more != 0 {
                let len = e.exe.iter().position(|c| *c == 0).unwrap_or(260);
                if String::from_utf16_lossy(&e.exe[..len]).to_lowercase() == name {
                    if let Some(h) = open(e.pid) {
                        let mut buf = [0u16; 1024];
                        let mut n = 1024u32;
                        QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n);
                        if String::from_utf16_lossy(&buf[..n as usize]).to_lowercase() == want {
                            let (m, cpu_us, io) = numbers(h);
                            out.push(Running {
                                pid: e.pid,
                                private_kb: m.private as u64 / 1024,
                                resident_kb: m.ws as u64 / 1024,
                                peak_kb: m.peak_pagefile as u64 / 1024,
                                cpu_us,
                                read: io[3],
                                written: io[4],
                                faults: m.faults as u64,
                                threads: e.threads as u64,
                            });
                        }
                        CloseHandle(h);
                    }
                }
                more = Process32NextW(snap, &mut e);
            }
            CloseHandle(snap);
        }
        out
    }

    pub fn squeeze(pid: u32, mb: u64) -> bool {
        let Some(h) = open(pid) else { return false };
        // Empty it, then hold it to `mb` as a hard limit (minimum soft).
        // SAFETY: an open handle and plain numbers.
        unsafe {
            SetProcessWorkingSetSizeEx(h, usize::MAX, usize::MAX, 0);
            let ok = SetProcessWorkingSetSizeEx(h, 1 << 20, (mb << 20) as usize, 0x4 | 0x2);
            CloseHandle(h);
            ok != 0
        }
    }

    pub fn end(pid: u32) {
        if let Some(h) = open(pid) {
            // SAFETY: an open handle.
            unsafe {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }
}

#[cfg(unix)]
mod sys {
    use super::{Running, Used};
    use std::ffi::{c_int, c_long};
    use std::path::Path;
    use std::process::Child;

    extern "C" {
        fn wait4(pid: c_int, status: *mut c_int, options: c_int, usage: *mut c_long) -> c_int;
        fn waitid(kind: c_int, id: u32, info: *mut u64, options: c_int) -> c_int;
        fn kill(pid: c_int, signal: c_int) -> c_int;
    }

    /// The number after `key` on its line of a /proc file.
    fn field(text: &str, key: &str) -> u64 {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub fn finish(c: &mut Child) -> Used {
        let pid = c.id() as c_int;
        // Wait for its end without taking its record, so what it read can
        // still be asked for (P_PID, WEXITED | WNOWAIT).
        #[cfg(target_os = "linux")]
        let read = {
            let mut info = [0u64; 32];
            // SAFETY: `info` is larger than any siginfo_t and aligned for it.
            unsafe { waitid(1, pid as u32, info.as_mut_ptr(), 4 | 0x0100_0000) };
            let io = std::fs::read_to_string(format!("/proc/{pid}/io")).unwrap_or_default();
            field(&io, "rchar:")
        };
        #[cfg(not(target_os = "linux"))]
        let read = {
            let _ = waitid;
            0
        };
        let mut status = 0;
        // Two timevals, then longs: every field is a C long where `wait4` is
        // the plain symbol, and the tail is spare room.
        let mut u = [0 as c_long; 40];
        // SAFETY: `u` is larger than any struct rusage.
        unsafe { wait4(pid, &mut status, 0, u.as_mut_ptr()) };
        let kb = if cfg!(target_os = "macos") {
            u[4] as u64 / 1024
        } else {
            u[4] as u64
        };
        Used {
            code: if status & 0x7f == 0 {
                ((status >> 8) & 0xff) as i64
            } else {
                -((status & 0x7f) as i64)
            },
            cpu_us: (u[0] + u[2]) as u64 * 1_000_000 + (u[1] + u[3]) as u64,
            peak_kb: kb,
            read,
            faults: (u[8] + u[9]) as u64,
        }
    }

    pub fn running(prog: &Path) -> Vec<Running> {
        let want = std::fs::canonicalize(prog).unwrap_or_else(|_| prog.to_path_buf());
        let me = std::process::id();
        let mut out = Vec::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if pid == me {
                continue;
            }
            let dir = e.path();
            // Under emulation the running file is the emulator, and the
            // program is among its first arguments.
            let ours = std::fs::read_link(dir.join("exe")).is_ok_and(|x| x == want)
                || std::fs::read(dir.join("cmdline")).is_ok_and(|c| {
                    c.split(|b| *b == 0)
                        .take(4)
                        .any(|a| Path::new(&*String::from_utf8_lossy(a)) == want)
                });
            let status = std::fs::read_to_string(dir.join("status")).unwrap_or_default();
            if !ours || status.contains("State:\tZ") {
                continue;
            }
            let io = std::fs::read_to_string(dir.join("io")).unwrap_or_default();
            let stat = std::fs::read_to_string(dir.join("stat")).unwrap_or_default();
            let s: Vec<u64> = stat
                .rsplit(')')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .map(|v| v.parse().unwrap_or(0))
                .collect();
            let at = |i: usize| s.get(i).copied().unwrap_or(0);
            out.push(Running {
                pid,
                private_kb: field(&status, "RssAnon:") + field(&status, "VmSwap:"),
                resident_kb: field(&status, "VmRSS:"),
                peak_kb: field(&status, "VmHWM:"),
                // Clock ticks, a hundred a second.
                cpu_us: (at(11) + at(12)) * 10_000,
                read: field(&io, "rchar:"),
                written: field(&io, "wchar:"),
                faults: at(7) + at(9),
                threads: field(&status, "Threads:"),
            });
        }
        out
    }

    /// Only a container's own limit does this here.
    pub fn squeeze(_pid: u32, _mb: u64) -> bool {
        false
    }

    pub fn end(pid: u32) {
        // SAFETY: a signal to a process of ours, or to nothing.
        unsafe { kill(pid as c_int, 9) };
    }
}
