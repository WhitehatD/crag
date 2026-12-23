//! What an older crag kept running on this machine: found, and ended. This one
//! registers nothing, and leaves no process behind.
//!
//! An older `crag init` registered `crag daemon` for this user, to start at
//! every login: a Task Scheduler task on Windows, run through `conhost
//! --headless` so that no window opened; a launchd agent on macOS; a systemd
//! user unit on Linux. Nothing here needs administrator rights, as nothing of
//! it did then. A daemon that somebody started another way is not touched.

use std::path::Path;
use std::process::{Command, Stdio};

/// The name of the task and of the unit.
const NAME: &str = "crag";
const LAUNCHD_LABEL: &str = "sh.crag.daemon";

/// Runs a program to its end, and says whether it did well.
type Run<'a> = &'a dyn Fn(&str, &[&str]) -> bool;

/// A daemon of crag that runs on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Daemon {
    pub pid: u32,
    /// The program, and what it was started with.
    pub args: Vec<String>,
    /// Whether the Task Scheduler's console host started it.
    by_task: bool,
}

/// A daemon as a test tells of it.
#[cfg(test)]
pub fn started_with(args: Vec<String>) -> Daemon {
    Daemon {
        pid: 0,
        args,
        by_task: false,
    }
}

/// Stop the service and remove its registration. Whether there was one. Called
/// by the service itself (`crag daemon` is what it runs), it has removed the
/// registration before the system may stop this very process for it.
pub fn end(home: &Path) -> bool {
    if cfg!(windows) {
        end_task(&run, &daemons)
    } else if cfg!(target_os = "macos") {
        end_agent(home, user(), &run)
    } else {
        let mine = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        end_unit(home, mine.contains(&format!("{NAME}.service")), &run)
    }
}

fn end_task(run: Run, daemons: &dyn Fn() -> Vec<Daemon>) -> bool {
    if !run("schtasks", &["/Query", "/TN", NAME]) {
        return false;
    }
    let of_task: Vec<Daemon> = daemons().into_iter().filter(|d| d.by_task).collect();
    let me = std::process::id();
    if of_task.iter().all(|d| d.pid != me) {
        run("schtasks", &["/End", "/TN", NAME]);
    }
    let gone = run("schtasks", &["/Delete", "/F", "/TN", NAME]);
    // It can outlive the console host it was started through.
    let still = daemons();
    for d in of_task.iter().filter(|d| d.pid != me) {
        if still.iter().any(|s| s.pid == d.pid) {
            run("taskkill", &["/F", "/PID", &d.pid.to_string()]);
        }
    }
    gone
}

/// The registration goes first: launchd starts again whatever exits.
fn end_agent(home: &Path, user: u32, run: Run) -> bool {
    let plist = home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"));
    if std::fs::remove_file(plist).is_err() {
        return false;
    }
    let _ = run(
        "launchctl",
        &["bootout", &format!("gui/{user}/{LAUNCHD_LABEL}")],
    ) || run("launchctl", &["remove", LAUNCHD_LABEL]);
    true
}

/// `within` is whether this process is the unit's own: it ends by itself, and
/// would wait for its own end.
fn end_unit(home: &Path, within: bool, run: Run) -> bool {
    let units = home.join(".config/systemd/user");
    let unit = units.join(format!("{NAME}.service"));
    if !unit.exists() {
        return false;
    }
    if !within {
        run("systemctl", &["--user", "stop", NAME]);
    }
    let wanted = units.join(format!("default.target.wants/{NAME}.service"));
    let _ = std::fs::remove_file(wanted);
    let gone = std::fs::remove_file(unit).is_ok();
    run("systemctl", &["--user", "daemon-reload"]);
    gone
}

fn run(program: &str, args: &[&str]) -> bool {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // Where a hook is started without it, systemd's own place for this user.
    if program == "systemctl" && std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        command.env("XDG_RUNTIME_DIR", format!("/run/user/{}", user()));
    }
    command.status().is_ok_and(|s| s.success())
}

#[cfg(unix)]
fn user() -> u32 {
    // SAFETY: it takes nothing and cannot fail.
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn user() -> u32 {
    0
}

/// Every `crag daemon` on this machine that this user may know of, but not this
/// process.
pub fn daemons() -> Vec<Daemon> {
    let me = std::process::id();
    running()
        .into_iter()
        .filter(|d| d.pid != me && is_daemon(&d.args))
        .collect()
}

fn is_daemon(args: &[String]) -> bool {
    let program = args.first().map_or("", String::as_str);
    let program = program.rsplit(['/', '\\']).next().unwrap_or("");
    program.to_ascii_lowercase().starts_with(NAME) && args.get(1).is_some_and(|a| a == "daemon")
}

/// What runs, where the system lists it as files.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn running() -> Vec<Daemon> {
    let Ok(all) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let one = |entry: std::fs::DirEntry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let line = std::fs::read(entry.path().join("cmdline")).ok()?;
        let line = String::from_utf8_lossy(&line);
        Some(Daemon {
            pid,
            args: line.split('\0').map(str::to_string).collect(),
            by_task: false,
        })
    };
    all.flatten().filter_map(one).collect()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn running() -> Vec<Daemon> {
    let said = Command::new("ps")
        .args(["-axww", "-o", "pid=", "-o", "command="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let said = said.map(|o| o.stdout).unwrap_or_default();
    String::from_utf8_lossy(&said)
        .lines()
        .filter_map(of_ps)
        .collect()
}

/// A daemon in a line of `ps`, which says the arguments with nothing between
/// them but a space. The one argument that may hold spaces itself, the ledger,
/// is the last one a service gives.
#[cfg(any(test, all(unix, not(any(target_os = "linux", target_os = "android")))))]
fn of_ps(line: &str) -> Option<Daemon> {
    let (pid, line) = line.trim_start().split_once(' ')?;
    let (program, rest) = line.trim().split_once(" daemon")?;
    let mut args = vec![program.to_string(), "daemon".to_string()];
    match rest.split_once(" --db ") {
        Some((before, db)) => {
            args.extend(before.split_whitespace().map(str::to_string));
            args.extend(["--db".to_string(), db.trim().to_string()]);
        }
        None => args.extend(rest.split_whitespace().map(str::to_string)),
    }
    Some(Daemon {
        pid: pid.parse().ok()?,
        args,
        by_task: false,
    })
}

#[cfg(windows)]
fn running() -> Vec<Daemon> {
    windows::processes()
        .iter()
        .filter(|p| p.program.to_ascii_lowercase().starts_with(NAME))
        .map(|p| Daemon {
            pid: p.pid,
            args: arguments(&windows::command_line(p.pid).unwrap_or_default()),
            by_task: windows::processes()
                .iter()
                .any(|q| q.pid == p.parent && q.program.eq_ignore_ascii_case("conhost.exe")),
        })
        .collect()
}

/// The arguments in a Windows command line.
#[cfg(any(test, windows))]
fn arguments(line: &str) -> Vec<String> {
    let (mut all, mut one, mut quoted) = (Vec::new(), String::new(), false);
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => {
                if !one.is_empty() {
                    all.push(std::mem::take(&mut one));
                }
            }
            c => one.push(c),
        }
    }
    if !one.is_empty() {
        all.push(one);
    }
    all
}

/// What Windows says of the processes that run.
#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    pub struct Process {
        pub pid: u32,
        pub parent: u32,
        /// The file it was started from.
        pub program: String,
    }

    /// `PROCESSENTRY32W`.
    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        program: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(what: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(all: *mut c_void, entry: *mut Entry) -> i32;
        fn Process32NextW(all: *mut c_void, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "system" {
        fn NtQueryInformationProcess(
            process: *mut c_void,
            what: i32,
            said: *mut c_void,
            size: u32,
            needed: *mut u32,
        ) -> i32;
    }

    pub fn processes() -> Vec<Process> {
        const PROCESSES: u32 = 2;
        let mut all = Vec::new();
        // SAFETY: the handle is used only when it is one, and closed once; the
        // entry says its own size, as the calls ask.
        unsafe {
            let list = CreateToolhelp32Snapshot(PROCESSES, 0);
            if list.is_null() || list as isize == -1 {
                return all;
            }
            let mut entry: Entry = std::mem::zeroed();
            entry.size = std::mem::size_of::<Entry>() as u32;
            let mut there = Process32FirstW(list, &mut entry);
            while there != 0 {
                let end = entry.program.iter().position(|c| *c == 0);
                all.push(Process {
                    pid: entry.pid,
                    parent: entry.parent,
                    program: String::from_utf16_lossy(&entry.program[..end.unwrap_or(260)]),
                });
                there = Process32NextW(list, &mut entry);
            }
            CloseHandle(list);
        }
        all
    }

    /// `UNICODE_STRING`: its length is in bytes.
    #[repr(C)]
    struct Text {
        length: u16,
        room: u16,
        words: *const u16,
    }

    /// The command line of process `pid`, when this user may ask.
    pub fn command_line(pid: u32) -> Option<String> {
        const QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const COMMAND_LINE: i32 = 60;
        // As long as a command line can be, and where a pointer may stand.
        let mut said = vec![0u64; (66 << 10) / 8];
        let size = (said.len() * 8) as u32;
        // SAFETY: the buffer is as large as is said, and what is read of it lies
        // within it: the system wrote the text behind the head that names it.
        unsafe {
            let process = OpenProcess(QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut needed = 0;
            let told = said.as_mut_ptr().cast::<c_void>();
            let status = NtQueryInformationProcess(process, COMMAND_LINE, told, size, &mut needed);
            CloseHandle(process);
            if status < 0 {
                return None;
            }
            let text = &*said.as_ptr().cast::<Text>();
            if text.words.is_null() {
                return None;
            }
            let words = std::slice::from_raw_parts(text.words, usize::from(text.length) / 2);
            Some(String::from_utf16_lossy(words))
        }
    }
}

/// The files install.sh puts crag's folder on the PATH in.
const PROFILES: [&str; 3] = [".profile", ".bashrc", ".zshrc"];

/// Take the lines install.sh added to a person's shell files back out, the
/// blank before them with them, and nothing else. Returns the files changed.
pub fn off_the_path(home: &Path, crag_home: &Path) -> Vec<&'static str> {
    let bin = crag_home.join("bin");
    let added = format!("\n# crag\nexport PATH=\"{}:$PATH\"\n", bin.display());
    let mut changed = Vec::new();
    for name in PROFILES {
        let path = home.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if text.contains(&added)
            && crate::edit::write(&path, &text.replace(&added, ""), crate::edit::New::Usual).is_ok()
        {
            changed.push(name);
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// What was run, a line for each, all of it done well but what is `refused`.
    fn ran(refused: &str, f: impl FnOnce(Run) -> bool) -> (bool, Vec<String>) {
        let lines = RefCell::new(Vec::new());
        let had = f(&|program, args| {
            let line = format!("{program} {}", args.join(" "));
            let well = refused.is_empty() || !line.contains(refused);
            lines.borrow_mut().push(line);
            well
        });
        (had, lines.into_inner())
    }

    fn home(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-service-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(file: &Path) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "as an older crag wrote it").unwrap();
    }

    fn daemon(pid: u32, by_task: bool) -> Daemon {
        Daemon {
            pid,
            args: vec!["crag.exe".into(), "daemon".into()],
            by_task,
        }
    }

    #[test]
    fn the_path_lines_come_out_and_the_rest_of_the_file_is_as_it_was() {
        let home = std::env::temp_dir().join(format!("crag-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let crag_home = home.join(".crag");
        // What install.sh runs: printf '\n# crag\n%s\n' "$line" >> "$rc".
        let line = format!(
            "\n# crag\nexport PATH=\"{}:$PATH\"\n",
            crag_home.join("bin").display()
        );
        for (name, mine) in [
            (".profile", "# ~/.profile\n"),
            (".bashrc", "export EDITOR=vim"),
        ] {
            std::fs::write(home.join(name), format!("{mine}{line}")).unwrap();
        }
        std::fs::write(home.join(".zshrc"), "compinit\n").unwrap();
        assert_eq!(off_the_path(&home, &crag_home), [".profile", ".bashrc"]);
        let now = |name: &str| std::fs::read_to_string(home.join(name)).unwrap();
        assert_eq!(now(".profile"), "# ~/.profile\n");
        assert_eq!(now(".bashrc"), "export EDITOR=vim");
        assert_eq!(now(".zshrc"), "compinit\n");
        assert!(off_the_path(&home, &crag_home).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_unit_is_stopped_and_both_its_files_go() {
        let home = home("unit");
        let units = home.join(".config/systemd/user");
        let files = [
            units.join("crag.service"),
            units.join("default.target.wants/crag.service"),
        ];
        let other = units.join("other.service");
        files.iter().chain([&other]).for_each(|f| put(f));
        let (had, lines) = ran("", |run| end_unit(&home, false, run));
        assert!(had && files.iter().all(|f| !f.exists()) && other.exists());
        let said = [
            "systemctl --user stop crag",
            "systemctl --user daemon-reload",
        ];
        assert_eq!(lines, said);
        // The unit's own process does not wait for its own end.
        files.iter().for_each(|f| put(f));
        let (had, lines) = ran("", |run| end_unit(&home, true, run));
        assert!(had && files.iter().all(|f| !f.exists()));
        assert_eq!(lines, said[1..]);
        assert_eq!(ran("", |run| end_unit(&home, false, run)), (false, vec![]));
    }

    #[test]
    fn an_agents_registration_goes_before_it_is_stopped() {
        let home = home("agent");
        let plist = home.join("Library/LaunchAgents/sh.crag.daemon.plist");
        put(&plist);
        let (had, lines) = ran("", |run| {
            end_agent(&home, 501, &|program, args| {
                assert!(!plist.exists(), "launchd would start it again");
                run(program, args)
            })
        });
        assert!(had);
        assert_eq!(lines, ["launchctl bootout gui/501/sh.crag.daemon"]);
        assert_eq!(ran("", |run| end_agent(&home, 501, run)), (false, vec![]));
        // A session without a screen has no such domain.
        put(&plist);
        let (_, lines) = ran("bootout", |run| end_agent(&home, 501, run));
        assert_eq!(lines[1], "launchctl remove sh.crag.daemon");
    }

    #[test]
    fn a_task_goes_with_its_daemon_and_no_other() {
        let all = || vec![daemon(7, true), daemon(8, false)];
        let (had, lines) = ran("", |run| end_task(run, &all));
        assert!(had);
        assert_eq!(
            lines,
            [
                "schtasks /Query /TN crag",
                "schtasks /End /TN crag",
                "schtasks /Delete /F /TN crag",
                "taskkill /F /PID 7",
            ]
        );
        let (had, lines) = ran("/Query", |run| end_task(run, &all));
        assert_eq!((had, lines.len()), (false, 1), "no task, nothing done");
        // Run by the task itself, it does not end itself on the way.
        let me = || vec![daemon(std::process::id(), true)];
        let (had, lines) = ran("", |run| end_task(run, &me));
        assert!(
            had && !lines
                .iter()
                .any(|l| l.contains("/End") || l.contains("taskkill"))
        );
    }

    #[test]
    fn a_daemon_is_told_from_everything_else_crag_runs_as() {
        let is = |line: &str| is_daemon(&arguments(line));
        assert!(is(
            r#""C:\Users\a b\.crag\bin\crag.exe" daemon --db "C:\a b\engine.db""#
        ));
        assert!(is("/home/a/.crag/bin/crag daemon"));
        assert!(is("./crag-1.0.8 daemon --port 9000"));
        for other in [
            "crag mcp",
            "crag hook prompt",
            "sh -c crag daemon",
            "vim daemon",
            "",
        ] {
            assert!(!is(other), "{other}");
        }
        let line = r#""C:\a b\crag.exe"  daemon --db "D:\x y\e.db""#;
        let args = [r"C:\a b\crag.exe", "daemon", "--db", r"D:\x y\e.db"];
        assert_eq!(arguments(line), args);
    }

    #[test]
    fn a_line_of_ps_is_read_with_the_spaces_in_its_paths() {
        let d = of_ps("  501 /Users/a b/.crag/bin/crag daemon --port 9 --db /Users/a b/e.db ");
        let d = d.unwrap();
        assert_eq!(d.pid, 501);
        let args = [
            "/Users/a b/.crag/bin/crag",
            "daemon",
            "--port",
            "9",
            "--db",
            "/Users/a b/e.db",
        ];
        assert_eq!(d.args, args);
        assert!(is_daemon(&d.args));
        assert_eq!(of_ps("502 /bin/zsh"), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_daemon_that_runs_is_found_with_what_it_was_started_with() {
        // A shell under crag's name, which runs the file `daemon` and stays as
        // long as nobody says anything to it.
        let dir = home("found");
        let program = dir.join("crag-older");
        std::fs::copy("/bin/sh", &program).unwrap();
        std::fs::write(dir.join("daemon"), "read line").unwrap();
        let mut child = Command::new(&program)
            .args(["daemon", "--db", "/a b/engine.db"])
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        // For an instant after it has started, the system lists no arguments.
        let mut found = None;
        for _ in 0..200 {
            found = daemons().into_iter().find(|d| d.pid == child.id());
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let args = found.expect("it runs").args;
        assert_eq!(args[1..4], ["daemon", "--db", "/a b/engine.db"]);
        assert!(daemons().iter().all(|d| d.pid != child.id()));
    }
}
