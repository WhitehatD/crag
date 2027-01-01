//! What is kept about updates in crag's own folder: `update.toml`, what its owner
//! wants, and `update/state.json`, what became of it so far. They are two files so
//! that a run in the background never writes an older wish over a newer one.

use anyhow::Result;
use crag_core::private_file;
use crag_core::store::stamp;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Why updates are off or on, when somebody had a say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// `crag update on` or `off`.
    Asked,
    /// It was installed by the number of its version (`CRAG_VERSION`).
    ThisVersion,
    /// `crag update back`.
    PutBack,
}

/// What the owner of this computer wants.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Wish {
    /// Nobody said anything: crag keeps itself up to date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_itself: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
    /// Where releases come from, when it was installed from a mirror.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub releases: Option<String>,
}

fn wish_file(crag_home: &Path) -> PathBuf {
    crag_home.join("update.toml")
}

impl Wish {
    /// What is on file. `None` when it cannot be read: somebody wrote something there,
    /// and it may have been no.
    pub fn load(crag_home: &Path) -> Option<Wish> {
        match std::fs::read_to_string(wish_file(crag_home)) {
            Ok(text) => toml::from_str(&text).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Wish::default()),
            Err(_) => None,
        }
    }

    pub fn save(&self, crag_home: &Path) -> Result<()> {
        private_file::write(&wish_file(crag_home), &toml::to_string(self)?)?;
        Ok(())
    }

    pub fn set(&mut self, by_itself: bool, why: Why) {
        self.by_itself = Some(by_itself);
        self.why = Some(why);
    }
}

/// An update that was done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Updated {
    pub from: String,
    pub to: String,
    pub at: String,
}

/// A release that did not get in. It can be the network that broke off, or a disk without
/// room, so it is tried again a day later, and [`TRIES`] times in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub version: String,
    pub why: String,
    #[serde(default)]
    pub times: u32,
}

/// How often a release is tried by itself. After that it waits for a person, or is passed over
/// for the next one.
pub const TRIES: u32 = 3;

impl Failed {
    pub fn is_given_up(&self) -> bool {
        self.times >= TRIES
    }
}

/// What became of it so far. The program before this one and the one after it read it
/// too: what is not known is passed over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// When it was last known what the newest release is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub looked_at: Option<String>,
    /// When somebody last set out to find out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tried_at: Option<String>,
    /// A newer release that had everything it needs at the last look. It goes in at the
    /// next one, a day later, if it is still out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits: Option<String>,
    /// What a person is told of the last look, when there is something to tell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<Updated>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<Failed>,
}

/// The folder with everything that is not the owner's wish.
pub fn folder(crag_home: &Path) -> PathBuf {
    crag_home.join("update")
}

fn state_file(crag_home: &Path) -> PathBuf {
    folder(crag_home).join("state.json")
}

/// How often crag looks. What was there at one look goes in at the next.
pub const DAY: Duration = Duration::from_secs(24 * 3600);
/// And how soon again when nobody could be reached.
const HOUR: Duration = Duration::from_secs(3600);

impl State {
    pub fn load(crag_home: &Path) -> State {
        let text = std::fs::read_to_string(state_file(crag_home)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, crag_home: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)? + "\n";
        private_file::write(&state_file(crag_home), &text)?;
        Ok(())
    }

    /// Whether it is time to look. A time that lies ahead is one of a clock that was wrong.
    pub fn is_due(&self) -> bool {
        let passed = |at: &Option<String>, least: Duration| {
            let at = at.as_deref().and_then(stamp::parse_iso_micros);
            let now = stamp::now_micros();
            at.is_none_or(|at| at > now || now - at >= least.as_micros() as u64)
        };
        passed(&self.looked_at, DAY) && passed(&self.tried_at, HOUR)
    }
}

/// The right to look and to install, for one process at a time, whatever ledger it
/// works on. Let go of when it is dropped, or when the process ends in any way. `None`
/// when another one has it.
pub fn turn(crag_home: &Path, name: &str) -> Result<Option<std::fs::File>> {
    let folder = folder(crag_home);
    std::fs::create_dir_all(&folder)?;
    let mut how = std::fs::File::options();
    let file = how.write(true).create(true).truncate(false);
    let file = file.open(folder.join(name))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}
