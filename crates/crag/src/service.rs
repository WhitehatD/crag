//! The daemon as a background service of this user: started now, and again
//! at every login, so nobody has to remember to run `crag daemon`.
//!
//! One per-user registration per platform, none needing administrator
//! rights: a Task Scheduler task on Windows (run through `conhost
//! --headless`, so no console window opens), a launchd agent on macOS, a
//! systemd user unit on Linux. Where none of those can be used, the daemon is
//! started detached for this login only, and init says so.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The name the service is registered under, on every platform.
pub const NAME: &str = "crag";
const LAUNCHD_LABEL: &str = "sh.crag.daemon";

/// How the daemon was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    /// Registered to start at every login, and started now.
    Service(String),
    /// Started for this login only: nothing here could register it.
    Detached(String),
}

/// The command line the service runs.
fn argv(exe: &str, db: &Path) -> Vec<String> {
    vec![
        exe.to_string(),
        "daemon".into(),
        "--db".into(),
        crag_core::paths::slash(db),
    ]
}

/// The launchd agent for macOS.
pub fn launchd_plist(exe: &str, db: &Path, log: &Path) -> String {
    let args: String = argv(exe, db)
        .iter()
        .map(|a| format!("    <string>{}</string>\n", xml(a)))
        .collect();
    let log = xml(&crag_core::paths::slash(log));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \x20 <key>Label</key><string>{LAUNCHD_LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n  <array>\n{args}  </array>\n\
         \x20 <key>RunAtLoad</key><true/>\n\
         \x20 <key>KeepAlive</key><true/>\n\
         \x20 <key>StandardOutPath</key><string>{log}</string>\n\
         \x20 <key>StandardErrorPath</key><string>{log}</string>\n\
         </dict>\n</plist>\n"
    )
}

/// The systemd user unit for Linux.
pub fn systemd_unit(exe: &str, db: &Path) -> String {
    let cmd: Vec<String> = argv(exe, db).iter().map(|a| quote_sh(a)).collect();
    format!(
        "[Unit]\nDescription=crag: memory for AI agents, checked\n\n\
         [Service]\nExecStart={}\nRestart=on-failure\nRestartSec=3\n\n\
         [Install]\nWantedBy=default.target\n",
        cmd.join(" ")
    )
}

/// The Task Scheduler task for Windows, as the XML `schtasks /XML` takes: no
/// limit on the command's length (`/TR` stops at 261 characters), started at
/// this user's logon, with no time limit, run through a headless console
/// host so a login opens no window.
pub fn windows_task_xml(exe: &str, db: &Path, user: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n\
         <Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n\
         \x20 <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>\n\
         \x20 <Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType>\
         <RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n\
         \x20 <Settings>\n\
         \x20   <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n\
         \x20   <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n\
         \x20   <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n\
         \x20   <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n\
         \x20   <Priority>5</Priority>\n\
         \x20   <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>\n\
         \x20 </Settings>\n\
         \x20 <Actions Context=\"Author\"><Exec><Command>conhost.exe</Command>\
         <Arguments>--headless \"{}\" daemon --db \"{}\"</Arguments></Exec></Actions>\n\
         </Task>\n",
        xml(exe),
        xml(&db.display().to_string()),
        user = xml(user),
    )
}

/// `text` as UTF-16LE with a byte-order mark: the encoding `schtasks /XML`
/// reads.
fn utf16(text: &str) -> Vec<u8> {
    let mut out = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn quote_sh(s: &str) -> String {
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-:".contains(c))
    {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// What a command prints, when it ends well.
fn said(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    out.status.success().then_some(text)
}

fn run(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Register the daemon to start at every login, and start it now.
pub fn install(home: &Path, crag_home: &Path, exe: &str, db: &Path) -> Result<Started> {
    let logs = crag_home.join("logs");
    std::fs::create_dir_all(&logs)?;
    if cfg!(windows) {
        let def = logs.join("task.xml");
        let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
            (Ok(d), Ok(u)) => format!(r"{d}\{u}"),
            (_, Ok(u)) => u,
            _ => String::new(),
        };
        std::fs::write(&def, utf16(&windows_task_xml(exe, db, &user)))?;
        let def = def.to_string_lossy().to_string();
        if run("schtasks", &["/Create", "/F", "/TN", NAME, "/XML", &def])
            && run("schtasks", &["/Run", "/TN", NAME])
        {
            return Ok(Started::Service(format!(
                "Task Scheduler task \"{NAME}\", at every login"
            )));
        }
    } else if cfg!(target_os = "macos") {
        let dir = home.join("Library/LaunchAgents");
        std::fs::create_dir_all(&dir)?;
        let plist = dir.join(format!("{LAUNCHD_LABEL}.plist"));
        std::fs::write(&plist, launchd_plist(exe, db, &logs.join("daemon.log")))?;
        let p = plist.to_string_lossy().to_string();
        let _ = run("launchctl", &["unload", &p]);
        if run("launchctl", &["load", "-w", &p]) {
            return Ok(Started::Service(format!(
                "launchd agent {}",
                plist.display()
            )));
        }
    } else {
        let dir = home.join(".config/systemd/user");
        std::fs::create_dir_all(&dir)?;
        let unit = dir.join(format!("{NAME}.service"));
        std::fs::write(&unit, systemd_unit(exe, db))?;
        // The state is asked for, not taken from the exit code: containers
        // (GitHub Codespaces, Microsoft's dev container images) have a
        // `systemctl` that does nothing and ends with 0.
        if run("systemctl", &["--user", "daemon-reload"])
            && run("systemctl", &["--user", "enable", "--now", NAME])
            && said("systemctl", &["--user", "is-active", NAME])
                .is_some_and(|s| matches!(s.as_str(), "active" | "activating"))
        {
            return Ok(Started::Service(format!(
                "systemd user unit {}",
                unit.display()
            )));
        }
    }
    if !cfg!(windows) && !cfg!(target_os = "macos") {
        // A unit nothing runs is not left behind.
        let _ = std::fs::remove_file(home.join(format!(".config/systemd/user/{NAME}.service")));
    }
    let pid = detach(exe, db, &logs.join("daemon.log"))?;
    std::fs::write(logs.join(PID_FILE), pid.to_string())?;
    Ok(Started::Detached(
        "started for this login; run `crag init` again after a restart".into(),
    ))
}

/// Where the number of a daemon started detached is kept, beside its log.
const PID_FILE: &str = "daemon.pid";

/// Start the daemon detached from this process. Returns its number.
fn detach(exe: &str, db: &Path, log: &Path) -> Result<u32> {
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    let mut cmd = Command::new(exe);
    cmd.args(["daemon", "--db"])
        .arg(db)
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    match cmd.spawn() {
        Ok(child) => Ok(child.id()),
        Err(e) => bail!("could not start the daemon: {e}"),
    }
}

/// Stop the daemon [`detach`] started, if that number is still its own: the
/// system gives a number out again once its process has ended.
fn stop_detached(crag_home: &Path) -> bool {
    let file = crag_home.join("logs").join(PID_FILE);
    let pid = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    let Ok(pid) = pid.trim().parse::<u32>() else {
        return false;
    };
    let number = pid.to_string();
    if cfg!(windows) {
        let filter = format!("PID eq {pid}");
        let line = said("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"]);
        return line.is_some_and(|l| l.contains("crag.exe"))
            && run("taskkill", &["/F", "/PID", &number]);
    }
    let line = said("ps", &["-o", "args=", "-p", &number])
        .or_else(|| {
            // A small machine may have no `ps`.
            let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            Some(String::from_utf8_lossy(&raw).replace('\0', " "))
        })
        .unwrap_or_default();
    line.contains("crag daemon ") && run("kill", &[&number])
}

/// Remove the registration, and stop the daemon running now; the memory is
/// never touched.
pub fn uninstall(home: &Path, crag_home: &Path) -> bool {
    let stopped = stop_detached(crag_home);
    unregister(home) || stopped
}

fn unregister(home: &Path) -> bool {
    if cfg!(windows) {
        let had = run("schtasks", &["/Query", "/TN", NAME]);
        let _ = run("schtasks", &["/End", "/TN", NAME]);
        had && run("schtasks", &["/Delete", "/F", "/TN", NAME])
    } else if cfg!(target_os = "macos") {
        let plist = home.join(format!("Library/LaunchAgents/{LAUNCHD_LABEL}.plist"));
        let had = plist.exists();
        let _ = run("launchctl", &["unload", &plist.to_string_lossy()]);
        let _ = std::fs::remove_file(&plist);
        had
    } else {
        let unit: PathBuf = home.join(format!(".config/systemd/user/{NAME}.service"));
        let had = unit.exists();
        let _ = run("systemctl", &["--user", "disable", "--now", NAME]);
        let _ = std::fs::remove_file(&unit);
        // The folders made for it, when nothing else is in them.
        for dir in [".config/systemd/user", ".config/systemd"] {
            let _ = std::fs::remove_dir(home.join(dir));
        }
        had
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
    fn a_number_that_is_no_longer_the_daemons_is_left_alone() {
        let home = std::env::temp_dir().join(format!("crag-pid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("logs")).unwrap();
        // This test's own process: it is not `crag daemon`, and it goes on.
        std::fs::write(
            home.join("logs").join(PID_FILE),
            std::process::id().to_string(),
        )
        .unwrap();
        assert!(!stop_detached(&home));
        assert!(!home.join("logs").join(PID_FILE).exists());
        assert!(!stop_detached(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn each_platform_runs_the_daemon_on_the_recorded_ledger() {
        let db = Path::new("/home/a b/.crag/engine.db");
        let unit = systemd_unit("/home/a b/.crag/bin/crag", db);
        assert!(
            unit.contains(
                "ExecStart=\"/home/a b/.crag/bin/crag\" daemon --db \"/home/a b/.crag/engine.db\""
            ),
            "{unit}"
        );
        let plist = launchd_plist(
            "/u/.crag/bin/crag",
            Path::new("/u/.crag/engine.db"),
            Path::new("/u/.crag/logs/daemon.log"),
        );
        assert!(plist.contains("<string>daemon</string>"), "{plist}");
        assert!(
            plist.contains("<string>/u/.crag/engine.db</string>"),
            "{plist}"
        );
        assert!(plist.contains("<key>KeepAlive</key><true/>"), "{plist}");
        let task = windows_task_xml(
            "C:/Users/a&b/.crag/bin/crag.exe",
            Path::new("C:/Users/a&b/.crag/engine.db"),
            r"PC\a",
        );
        assert!(task.contains(r"<UserId>PC\a</UserId>"), "{task}");
        assert!(
            task.contains(
                "<Arguments>--headless \"C:/Users/a&amp;b/.crag/bin/crag.exe\" daemon --db \"C:/Users/a&amp;b/.crag/engine.db\"</Arguments>"
            ),
            "{task}"
        );
        assert!(task.contains("<LogonTrigger>"), "{task}");
        assert!(task.contains("<Priority>5</Priority>"), "{task}");
        assert_eq!(&utf16("a")[..], &[0xFF, 0xFE, b'a', 0][..]);
    }
}
