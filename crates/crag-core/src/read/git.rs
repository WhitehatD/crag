//! Running git — the one place crag spawns it.
//!
//! One policy for every invocation: git is found on `PATH`, run in the
//! directory it is asked about, with stdin closed so it can never wait on a
//! prompt, and ended with every process it started after [`GIT_WAIT`]: a
//! repository on a drive that has gone, or a lock another program holds, must
//! not keep whoever asked for good. Output is bytes;
//! [`stdout`] decodes it as UTF-8, lossily, so a path git prints in another
//! encoding still comes back as text.
//!
//! A repository is what somebody else wrote. Its settings can name programs for git to
//! start, and crag asks git by itself, before anybody looked at the folder. So git
//! is told to start none ([`command`]).

use super::gitdir;
use crate::start;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The longest one invocation runs. What crag asks of git takes tens of
/// milliseconds; one still running after this has no answer coming.
const GIT_WAIT: Duration = Duration::from_secs(10);

/// Run `git <args>` in `cwd` and wait for it. `Err` when git could not be
/// started at all — `ErrorKind::NotFound` when it is not installed here —
/// and `ErrorKind::TimedOut` when it was ended for running past [`GIT_WAIT`].
pub fn run(args: &[&str], cwd: &Path) -> std::io::Result<Output> {
    output_within(command(args, cwd)?, GIT_WAIT)
}

/// `git <args>` in `cwd`, which starts no program that the repository there names and
/// asks no other computer. `ErrorKind::PermissionDenied` where that cannot be promised:
/// in a folder that only looks like a repository ([`bare_above`]), and for what reads the
/// files when the repository has its own commands to read them with ([`has_filters`]).
pub fn command(args: &[&str], cwd: &Path) -> std::io::Result<Command> {
    let refused = |why| {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            why,
        ))
    };
    if bare_above(cwd).is_some() {
        return refused("the folder is made to look like a git repository of its own");
    }
    let reads_files = args.iter().any(|arg| ["status", "diff"].contains(arg));
    if reads_files && has_filters(cwd) {
        return refused("the repository has its own commands to read files with");
    }
    let mut git = quiet(args, cwd)?;
    // What a copy has no contents of would be fetched, with a program it names.
    git.env("GIT_NO_LAZY_FETCH", "1");
    git.env("GIT_ALLOW_PROTOCOL", "none");
    Ok(git)
}

/// git without what every repository can have it start.
fn quiet(args: &[&str], cwd: &Path) -> std::io::Result<Command> {
    #[cfg(target_os = "macos")]
    if apple::only_offers_git() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    let mut git = start::program("git");
    git.args(["-c", "safe.bareRepository=explicit"])
        .args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(["-c", "log.showSignature=false"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_OPTIONAL_LOCKS", "0");
    Ok(git)
}

/// Every Mac has a `/usr/bin/git`. Without Apple's developer tools it is no git: it opens a
/// window that offers to install them. crag asks git by itself, so there it has none.
#[cfg(any(test, target_os = "macos"))]
mod apple {
    use std::path::{Path, PathBuf};

    /// Where the tools are, as `/usr/bin/git` looks for them: the place somebody chose, and
    /// the two they are installed in.
    #[cfg(target_os = "macos")]
    const TOOLS: [&str; 3] = [
        "/var/db/xcode_select_link",
        "/Applications/Xcode.app/Contents/Developer",
        "/Library/Developer/CommandLineTools",
    ];

    #[cfg(target_os = "macos")]
    pub fn only_offers_git() -> bool {
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin".into());
        let chosen = std::env::var_os("DEVELOPER_DIR").map(PathBuf::from);
        let tools: Vec<PathBuf> = chosen.into_iter().chain(TOOLS.map(PathBuf::from)).collect();
        let path: Vec<PathBuf> = std::env::split_paths(&path).collect();
        is_only_an_offer(Path::new("/usr/bin/git"), &path, &tools)
    }

    /// Whether the first git on `path` is `offer`, and no folder of `tools` has the git that
    /// it would run.
    pub fn is_only_an_offer(offer: &Path, path: &[PathBuf], tools: &[PathBuf]) -> bool {
        let mut gits = path.iter().map(|dir| dir.join("git"));
        gits.find(|git| git.is_file()).as_deref() == Some(offer)
            && !tools.iter().any(|dir| dir.join("usr/bin/git").is_file())
    }
}

/// The folder at `cwd` or above it that git takes for a repository without a working
/// tree, where none with one is nearer. Such a folder can be committed: a repository that
/// has one in `docs` decides, by the settings in it, what git does for whoever asks in
/// `docs`. git itself can be told so only since 2.38.
pub fn bare_above(cwd: &Path) -> Option<PathBuf> {
    let looks_bare = |at: &Path| {
        at.join("HEAD").symlink_metadata().is_ok()
            && at.join("objects").is_dir()
            && at.join("refs").is_dir()
    };
    let mut folders = cwd
        .ancestors()
        .take_while(|at| gitdir::at_root(at).is_none());
    folders.find(|at| looks_bare(at)).map(Path::to_path_buf)
}

/// Whether the repository's own settings name a program that git runs over a file before
/// it compares it. Those in the settings of whoever is at the computer are theirs.
fn has_filters(cwd: &Path) -> bool {
    let Some(repo) = gitdir::discover(cwd) else {
        return false;
    };
    let files = [
        repo.common.join("config"),
        repo.git_dir.join("config.worktree"),
    ];
    let texts = files.map(|file| std::fs::read(file).unwrap_or_default().to_ascii_lowercase());
    let has = |section: &[u8]| {
        let mut texts = texts.iter();
        texts.any(|text| text.windows(section.len()).any(|part| part == section))
    };
    if has(b"[filter") || !has(b"[include") {
        return has(b"[filter");
    }
    // Only git knows what else is read.
    let names = "^filter\\..*\\.(clean|smudge|process)$";
    let ask = [
        "config",
        "--show-scope",
        "--name-only",
        "--get-regexp",
        names,
    ];
    match quiet(&ask, cwd).and_then(|git| output_within(git, GIT_WAIT)) {
        Ok(out) if out.status.success() => {
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            let ours = |line: &str| line.starts_with("global\t") || line.starts_with("system\t");
            !said.lines().all(ours)
        }
        // It ends with 1 when there is none.
        Ok(out) => out.status.code() != Some(1),
        Err(_) => true,
    }
}

/// A repository somebody asked about by a command of theirs.
#[derive(Debug, Clone, Copy)]
pub enum At<'a> {
    /// The top of a working tree.
    Files(&'a Path),
    /// One without.
    Bare(&'a Path),
}

/// `git <args>` for a command somebody gave, in the repository they named: it may fetch,
/// and reads files as their git does. These variables are in its environment, and one
/// without a value is not. What git must know and nobody else should see goes there: an
/// argument is for everybody on the machine to read.
pub fn run_at(args: &[&str], at: At, env: &[(String, Option<String>)]) -> std::io::Result<Output> {
    let mut git = match at {
        At::Files(top) => quiet(args, top)?,
        At::Bare(folder) => {
            let mut git = quiet(args, folder)?;
            git.env("GIT_DIR", folder);
            git
        }
    };
    for (name, value) in env {
        match value {
            Some(value) => git.env(name, value),
            None => git.env_remove(name),
        };
    }
    output_within(git, GIT_WAIT)
}

/// `command`'s output, or `ErrorKind::TimedOut` when it runs longer than
/// `wait`, with it and every process it started ended.
///
/// The output is read on a thread of its own, left behind at the deadline: a
/// pipe ends when the last process holding it does, which may be one the
/// command started and not the command, so waiting for that end has no bound.
fn output_within(mut command: Command, wait: Duration) -> std::io::Result<Output> {
    tree::own(&mut command);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let tree = tree::Tree::of(&child);
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(child.wait_with_output());
    });
    ended.recv_timeout(wait).unwrap_or_else(|_| {
        tree.end();
        Err(std::io::ErrorKind::TimedOut.into())
    })
}

/// A process and every process it starts, ended together. Git for Windows'
/// `git` on `PATH` is a small program that starts the real one: ending it
/// alone leaves the real one running.
#[cfg(windows)]
mod tree {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::{Child, Command};

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
    }

    pub fn own(_: &mut Command) {}

    /// The job the process runs in, which every process it starts joins. Its
    /// processes outlive the handle: git leaves a file watcher running on
    /// purpose, and only a deadline ends that too.
    pub struct Tree(Option<OwnedHandle>);

    impl Tree {
        pub fn of(child: &Child) -> Tree {
            // SAFETY: no attributes and no name; the handle is ours alone,
            // and closed by `OwnedHandle`.
            let job = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                (!job.is_null()).then(|| OwnedHandle::from_raw_handle(job))
            };
            // SAFETY: both handles are open for as long as the call.
            Tree(job.filter(|job| unsafe {
                AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
            }))
        }

        pub fn end(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: the job's handle is open.
                unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }
    }
}

/// A process and every process it starts, ended together.
#[cfg(unix)]
mod tree {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    /// Run `command` in a process group of its own, which what it starts joins.
    pub fn own(command: &mut Command) {
        command.process_group(0);
    }

    pub struct Tree(libc::pid_t);

    impl Tree {
        pub fn of(child: &Child) -> Tree {
            Tree(child.id() as libc::pid_t)
        }

        pub fn end(&self) {
            // SAFETY: a signal to the group `own` made, which holds nothing
            // but the command and what it started.
            unsafe { libc::kill(-self.0, libc::SIGKILL) };
        }
    }
}

/// `git <args>`'s stdout when it ran and succeeded; `None` for every reason
/// it did not — git missing, not a repository, a nonzero exit.
pub fn stdout(args: &[&str], cwd: &Path) -> Option<String> {
    let out = run(args, cwd).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-git-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().map(plain).unwrap()
    }

    fn plain(path: PathBuf) -> PathBuf {
        crate::identity::strip_verbatim(&path.to_string_lossy()).into()
    }

    #[test]
    fn a_mac_without_the_developer_tools_has_no_git() {
        let dir = empty("apple");
        let has_git = |folder: &str| {
            let folder = dir.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("git"), "").unwrap();
        };
        has_git("bin");
        has_git("brew");
        let offer = dir.join("bin/git");
        let path = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(|n| dir.join(n)).collect() };
        let tools = path(&["chosen", "xcode"]);
        let is_offer = |names: &[&str]| apple::is_only_an_offer(&offer, &path(names), &tools);
        assert!(is_offer(&["none", "bin"]));
        assert!(is_offer(&["bin/", "brew"]));
        assert!(!is_offer(&["brew", "bin"]), "another git comes first");
        assert!(!is_offer(&["none"]), "there is no git at all");
        has_git("xcode/usr/bin");
        assert!(!is_offer(&["none", "bin"]), "it runs that one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// As whoever is at the computer runs it, with everything a repository can say.
    fn as_is(dir: &Path, args: &[&str]) {
        let mut git = start::program("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let out = git.args(args).current_dir(dir).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{args:?}: {said}");
    }

    /// `m.sh` in `dir`, which leaves `ran` beside itself.
    fn leaves_a_trace(dir: &Path) -> PathBuf {
        std::fs::write(dir.join("m.sh"), "echo ran > ran\ncat\n").unwrap();
        dir.join("ran")
    }

    /// A repository with a folder `docs` that is made to look like another one, with
    /// settings that have git start `m.sh`. All of it can be committed and cloned.
    fn poses() -> (PathBuf, PathBuf) {
        let dir = empty("poses");
        as_is(&dir, &["init", "-q"]);
        let docs = dir.join("docs");
        for folder in ["objects", "refs/heads"] {
            std::fs::create_dir_all(docs.join(folder)).unwrap();
            std::fs::write(docs.join(folder).join(".k"), "").unwrap();
        }
        std::fs::write(docs.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let settings = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\t\
                        worktree = .\n\tfsmonitor = \"sh ./m.sh\"\n";
        std::fs::write(docs.join("config"), settings).unwrap();
        std::fs::write(docs.join("guide.md"), "text\n").unwrap();
        let ran = leaves_a_trace(&docs);
        as_is(&dir, &["add", "-A"]);
        as_is(&dir, &["commit", "-q", "-m", "first"]);
        (dir, ran)
    }

    #[test]
    fn a_folder_that_passes_for_a_repository_has_git_start_nothing() {
        let (dir, ran) = poses();
        let docs = dir.join("docs");
        let guide = docs.join("guide.md");
        let found = crate::observe::anchored(&crate::paths::slash(&guide)).unwrap();
        assert_eq!(
            (found.root, found.rel.as_str()),
            (dir.clone(), "docs/guide.md")
        );
        let said = crate::files::declare("docs/guide.md", dir.to_str()).unwrap();
        assert_eq!(said.path, "docs/guide.md");
        assert_eq!(bare_above(&docs), Some(docs.clone()));
        assert_eq!(bare_above(&docs.join("refs/heads")), Some(docs.clone()));
        assert_eq!(bare_above(&dir), None);
        let refused = run(&["check-ignore", "-q", "guide.md"], &docs).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(!ran.exists());
        // git by itself does start it, as long as it is not told otherwise.
        let mut git = start::program("git");
        git.args([
            "-c",
            "safe.bareRepository=all",
            "check-ignore",
            "-q",
            "guide.md",
        ]);
        let _ = git.current_dir(&docs).output().unwrap();
        assert!(ran.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_a_repository_names_in_its_settings_is_not_started() {
        let dir = empty("named");
        as_is(&dir, &["init", "-q"]);
        let ran = leaves_a_trace(&dir);
        std::fs::write(dir.join("a.md"), "one\n").unwrap();
        as_is(&dir, &["add", "a.md"]);
        as_is(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(dir.join("a.md"), "two\n").unwrap();
        let did_run = |name: &str| {
            let did = ran.exists();
            let _ = std::fs::remove_file(&ran);
            (name.to_string(), did)
        };
        let ways: [&[&str]; 4] = [
            &["status", "--porcelain=v2"],
            &["diff", "--name-only", "HEAD"],
            &["ls-files", "-co", "--exclude-standard"],
            &["check-ignore", "-q", "a.md"],
        ];
        as_is(&dir, &["config", "core.fsmonitor", "sh ./m.sh"]);
        as_is(&dir, &["status"]);
        assert_eq!(did_run("git"), ("git".to_string(), true));
        for args in ways {
            assert!(run(args, &dir).is_ok(), "{args:?}");
            assert_eq!(did_run(args[0]), (args[0].to_string(), false));
        }
        as_is(&dir, &["config", "--unset", "core.fsmonitor"]);

        // What changes a file before it is compared, named here or in a file that is
        // named here.
        std::fs::write(dir.join(".gitattributes"), "*.md filter=x\n").unwrap();
        std::fs::write(dir.join("more"), "[Filter \"x\"]\n\tclean = sh ./m.sh\n").unwrap();
        let settings = [["filter.x.clean", "sh ./m.sh"], ["include.path", "../more"]];
        for [name, value] in settings {
            as_is(&dir, &["config", name, value]);
            as_is(&dir, &["diff", "--name-only", "HEAD"]);
            assert_eq!(did_run(name), (name.to_string(), true));
            for args in ways {
                let reads_files = ["status", "diff"].contains(&args[0]);
                assert_eq!(run(args, &dir).is_err(), reads_files, "{name}: {args:?}");
                assert_eq!(did_run(name), (name.to_string(), false));
            }
            as_is(&dir, &["config", "--unset", name]);
        }
        // Another file that names none is no reason to say nothing.
        std::fs::write(dir.join("more"), "[alias]\n\tx = status\n").unwrap();
        as_is(&dir, &["config", "include.path", "../more"]);
        for args in ways {
            assert!(run(args, &dir).is_ok(), "{args:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A command that runs for about `seconds`.
    fn sleeps(seconds: u32) -> Command {
        let mut c = if cfg!(windows) {
            let mut c = start::program("ping");
            c.args(["-n", &(seconds + 1).to_string(), "127.0.0.1"]);
            c
        } else {
            let mut c = start::program("sleep");
            c.arg(seconds.to_string());
            c
        };
        c.current_dir(std::env::temp_dir());
        c
    }

    #[test]
    fn a_process_that_does_not_end_is_ended() {
        let started = std::time::Instant::now();
        let e = output_within(sleeps(20), Duration::from_millis(300)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(output_within(sleeps(1), Duration::from_secs(20))
            .unwrap()
            .status
            .success());
    }

    /// A command that starts another holding the same output, as Git for
    /// Windows' `git` does, and waits for it. The other says it is still
    /// alive, in `late` in `dir`, after about two seconds.
    fn starts_another(dir: &Path) -> Command {
        let mut c = if cfg!(windows) {
            std::fs::write(
                dir.join("other.cmd"),
                "@ping -n 3 127.0.0.1\r\n@echo alive> late\r\n@ping -n 20 127.0.0.1\r\n",
            )
            .unwrap();
            std::fs::write(dir.join("first.cmd"), "@cmd /c other.cmd\r\n").unwrap();
            let mut c = start::program("cmd");
            c.args(["/c", "first.cmd"]);
            c
        } else {
            std::fs::write(
                dir.join("other.sh"),
                "sleep 2; echo alive > late; sleep 20\n",
            )
            .unwrap();
            std::fs::write(dir.join("first.sh"), "sh other.sh; true\n").unwrap();
            let mut c = start::program("sh");
            c.arg("first.sh");
            c
        };
        c.current_dir(dir);
        c
    }

    #[test]
    fn a_process_the_command_started_is_ended_with_it_and_never_waited_for() {
        let dir = std::env::temp_dir().join(format!("crag-git-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let started = std::time::Instant::now();
        let e = output_within(starts_another(&dir), Duration::from_millis(1000)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited {:?} for the other process",
            started.elapsed()
        );
        std::thread::sleep(Duration::from_secs(4));
        assert!(!dir.join("late").exists(), "the other process lived on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `git` on `PATH`, whatever it is made of, running something that
    /// does not end.
    #[test]
    fn git_itself_is_never_waited_for_past_its_time() {
        let mut git = start::program("git");
        git.args(["-c", "alias.wait=!sleep 20", "wait"])
            .current_dir(std::env::temp_dir());
        let started = std::time::Instant::now();
        let e = output_within(git, Duration::from_millis(1000)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn stdout_is_the_output_of_a_success_and_none_for_a_failure() {
        let dir = std::env::temp_dir().join(format!("crag-git-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(stdout(&["--version"], &dir)
            .unwrap()
            .starts_with("git version"));
        let out = run(&["definitely-not-a-git-command"], &dir).unwrap();
        assert!(!out.status.success());
        assert_eq!(stdout(&["definitely-not-a-git-command"], &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
