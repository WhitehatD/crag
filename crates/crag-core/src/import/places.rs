//! Where agents keep things, on each system: a home folder, the system, and
//! the variables agents let a person move their folders with. Held as data,
//! so one test on one machine checks the paths of all three systems.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Linux,
}

/// The variables a reader looks at: each agent's own, and the systems'.
const READ: [&str; 17] = [
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "COPILOT_HOME",
    "CURSOR_CONFIG_DIR",
    "CURSOR_DATA_DIR",
    "DEVIN_SESSIONS_DIR",
    "FACTORY_HOME_OVERRIDE",
    "GEMINI_CLI_HOME",
    "GROK_HOME",
    "OPENCODE_DB",
    "QWEN_HOME",
    "QWEN_RUNTIME_DIR",
    "USERPROFILE",
];

#[derive(Debug, Clone)]
pub struct Places {
    pub home: PathBuf,
    pub os: Os,
    vars: HashMap<String, String>,
}

impl Places {
    /// This machine, for the person whose home is `home`.
    pub fn here(home: &Path) -> Self {
        let os = if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        };
        let vars = READ
            .iter()
            .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)));
        let mut at = Self::new(home, os, vars);
        // APPDATA belongs to the account's own profile. Under another home
        // (a sandbox, a test) it would name somebody else's folders.
        let spelled = |p: &str| {
            crate::paths::slash(p)
                .trim_end_matches('/')
                .to_ascii_lowercase()
        };
        let own = at
            .var("USERPROFILE")
            .is_some_and(|p| spelled(p) == spelled(&home.to_string_lossy()));
        if !own {
            at.vars.remove("APPDATA");
            at.vars.remove("LOCALAPPDATA");
        }
        at
    }

    pub fn new(home: &Path, os: Os, vars: impl IntoIterator<Item = (String, String)>) -> Self {
        Places {
            home: home.to_path_buf(),
            os,
            vars: vars
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .collect(),
        }
    }

    pub fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// The folder the variable `name` holds, a leading `~` read as home.
    pub fn var_dir(&self, name: &str) -> Option<PathBuf> {
        let v = self.var(name)?;
        Some(
            match v.strip_prefix("~/").or_else(|| v.strip_prefix("~\\")) {
                Some(rest) => self.home.join(rest),
                None => PathBuf::from(v),
            },
        )
    }

    /// `rel` (forward slashes) under home.
    pub fn home(&self, rel: &str) -> PathBuf {
        join(&self.home, rel)
    }

    /// Where a desktop program keeps a person's settings.
    pub fn config(&self) -> PathBuf {
        match self.os {
            Os::Windows => self
                .var_dir("APPDATA")
                .unwrap_or_else(|| self.home("AppData/Roaming")),
            Os::Mac => self.home("Library/Application Support"),
            Os::Linux => self
                .var_dir("XDG_CONFIG_HOME")
                .unwrap_or_else(|| self.home(".config")),
        }
    }

    /// Where a desktop program keeps data that stays on this machine.
    pub fn local(&self) -> PathBuf {
        match self.os {
            Os::Windows => self
                .var_dir("LOCALAPPDATA")
                .unwrap_or_else(|| self.home("AppData/Local")),
            Os::Mac => self.home("Library/Application Support"),
            Os::Linux => self.xdg_data(),
        }
    }

    /// `$XDG_DATA_HOME`, else `~/.local/share`: what several command-line
    /// agents use on every system.
    pub fn xdg_data(&self) -> PathBuf {
        self.var_dir("XDG_DATA_HOME")
            .unwrap_or_else(|| self.home(".local/share"))
    }
}

/// `rel` (forward slashes) under `base`.
pub fn join(base: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .fold(base.to_path_buf(), |p, s| p.join(s))
}

/// The entries of `dir`, sorted by name so every read is in one order.
/// Nothing for a folder that is not there.
pub fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Every file at or below `dir` that `keep` accepts, at most `depth` folders
/// down, sorted. Links to folders are followed: people move these stores to
/// another drive that way.
pub fn files(dir: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in entries(dir) {
        if p.is_dir() {
            if depth > 0 {
                out.extend(files(&p, depth - 1, keep));
            }
        } else if keep(&p) {
            out.push(p);
        }
    }
    out
}

/// A path's last part, as text.
pub fn name(p: &Path) -> &str {
    p.file_name().and_then(|n| n.to_str()).unwrap_or_default()
}

/// A path's last part without its extension.
pub fn stem(p: &Path) -> &str {
    p.file_stem().and_then(|n| n.to_str()).unwrap_or_default()
}

/// The name of the folder `up` levels above `p`.
pub fn above(p: &Path, up: usize) -> &str {
    p.ancestors().nth(up).map(name).unwrap_or_default()
}

/// What files look like: the size of each and when it last changed.
pub fn stamp(files: &[&Path]) -> String {
    files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| {
            let at = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis());
            format!("{}:{at}", m.len())
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// When a file last changed, in microseconds since the epoch.
pub fn changed(p: &Path) -> Option<u64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    u64::try_from(d.as_micros()).ok()
}
