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

/// The systemd user unit for Linux. What the daemon says goes to a file of crag's, as on
/// macOS, and not to the log of the system, where nobody could erase it.
pub fn systemd_unit(exe: &str, db: &Path, log: &Path) -> String {
    let cmd: Vec<String> = argv(exe, db).iter().map(|a| quote_sh(a)).collect();
    // A percent sign begins a name systemd puts something in place of.
    let log = crag_core::paths::slash(log).replace('%', "%%");
    format!(
        "[Unit]\nDescription=crag: memory for AI agents, checked\n\n\
         [Service]\nExecStart={}\nStandardOutput=append:{log}\nStandardError=append:{log}\n\
         Restart=on-failure\nRestartSec=3\n\n\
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
        std::fs::write(&unit, systemd_unit(exe, db, &logs.join("daemon.log")))?;
        if run("systemctl", &["--user", "daemon-reload"])
            && run("systemctl", &["--user", "enable", "--now", NAME])
        {
            return Ok(Started::Service(format!(
                "systemd user unit {}",
                unit.display()
            )));
        }
    }
    detach(exe, db, &logs.join("daemon.log"))?;
    Ok(Started::Detached(
        "started for this login; run `crag init` again after a restart".into(),
    ))
}

/// Start the daemon detached from this process.
fn detach(exe: &str, db: &Path, log: &Path) -> Result<()> {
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
        Ok(_) => Ok(()),
        Err(e) => bail!("could not start the daemon: {e}"),
    }
}

/// Remove the registration. The daemon running now is stopped with it where
/// the platform does that; the memory is never touched.
pub fn uninstall(home: &Path) -> bool {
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
        had
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_runs_the_daemon_on_the_recorded_ledger() {
        let db = Path::new("/home/a b/.crag/engine.db");
        let log = Path::new("/home/a b/100%/.crag/logs/daemon.log");
        let unit = systemd_unit("/home/a b/.crag/bin/crag", db, log);
        for stream in ["StandardOutput", "StandardError"] {
            let line = format!("\n{stream}=append:/home/a b/100%%/.crag/logs/daemon.log\n");
            assert!(unit.contains(&line), "{unit}");
        }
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
