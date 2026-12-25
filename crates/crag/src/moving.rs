//! What an older crag left on this machine beside its ledger: a service, its
//! daemon, and a model. The ledger itself is moved by [`crag_core::moving`],
//! which waits here until nobody of old has it open.

use crate::service::{self, Daemon};
use crate::standing::{is_ancestor_of, same_dir};
use anyhow::Result;
use crag_core::moving::{self, stage, Stage};
use crag_core::Deadline;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the daemon of an older crag answers, unless it was told otherwise.
const DAEMON_URL: &str = "http://127.0.0.1:8786";

/// The folder an older crag kept its model in, below `models` in its home.
const MODEL: &str = "models--Xenova--bge-small-en-v1.5";

/// Stop the service an older `crag init` registered and remove it. Whether there
/// was one. `crag daemon`, which that registration starts, is a call of this. A
/// daemon somebody started another way is left alone.
pub(crate) fn end_service(home: &Path) -> Result<bool> {
    Ok(service::end(home))
}

/// How long it is taken for granted who has the ledger open: moving a ledger
/// asks a hundred times a second.
const FOR_GRANTED: Duration = Duration::from_secs(10);

/// Whether a daemon of an older crag still has the ledger at `db` open. Until it
/// is gone the ledger is not packed, and `crag status` says so.
pub(crate) fn daemon_left(db: &Path) -> Result<bool> {
    static SAID: Mutex<BTreeMap<PathBuf, (Instant, bool)>> = Mutex::new(BTreeMap::new());
    let said = || SAID.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, is)) = said().get(db) {
        if at.elapsed() < FOR_GRANTED {
            return Ok(*is);
        }
    }
    // Windows takes a second to say that nobody is there: whoever asks about another ledger
    // does not wait for it.
    let left = has_open(&service::daemons(), db, &crate::default_db()) || answers(DAEMON_URL, db);
    said().insert(db.to_path_buf(), (Instant::now(), left));
    Ok(left)
}

/// Whether one of `daemons` was started on the ledger at `db`, where one that
/// was told nothing is on the ledger at `usual`.
fn has_open(daemons: &[Daemon], db: &Path, usual: &Path) -> bool {
    daemons.iter().any(|d| {
        let told = |flag: &str| crate::flag(&d.args, flag).map(PathBuf::from);
        if told("--ledgers").is_some_and(|dir| is_ancestor_of(&dir, db)) {
            return true;
        }
        match told("--db") {
            // From a folder that is not known here: its name has to do.
            Some(on) if on.is_relative() => on.file_name() == db.file_name(),
            Some(on) => same_dir(&on, db),
            None => same_dir(usual, db),
        }
    })
}

/// Whether a daemon at `url` says it has the ledger at `db`: one in a container,
/// say, is not among the processes that are seen from here.
fn answers(url: &str, db: &Path) -> bool {
    let said = ureq::get(&format!("{url}/health"))
        .timeout(Duration::from_secs(1))
        .call();
    let said = said.ok().and_then(|r| r.into_json().ok());
    said.is_some_and(|said: serde_json::Value| {
        let on = said["db_path"].as_str();
        on.is_some_and(|on| same_dir(Path::new(on), db))
    })
}

/// Whether what was seen may be packed: an older daemon could no longer read it.
pub(crate) fn may_pack(conn: &Connection, db: &Path) -> Result<bool> {
    Ok(stage(conn)? >= Stage::Packed || !daemon_left(db)?)
}

/// Do one `piece` of the work and then rest for as long as it took: it has held
/// the writer's place for some of that time, and who waits for it asks again
/// only every so often. Without this a hook may wait through many pieces.
pub(crate) fn giving_way(piece: impl FnOnce() -> Result<bool>) -> Result<bool> {
    let began = Instant::now();
    let more = piece()?;
    if more {
        std::thread::sleep(began.elapsed().clamp(LEAST_REST, MOST_REST));
    }
    Ok(more)
}

/// Longer than a hook lets pass before it asks again.
const LEAST_REST: Duration = Duration::from_millis(2);
const MOST_REST: Duration = Duration::from_millis(100);

/// One piece of moving the ledger over, once nobody of old has it open, and at
/// the end the model an older crag kept. Whether there is more.
pub(crate) fn step(conn: &Connection, db: &Path, until: Deadline) -> Result<bool> {
    if !may_pack(conn, db)? {
        return Ok(false);
    }
    if moving::step(conn, until)? {
        return Ok(true);
    }
    if stage(conn)? >= Stage::Packed {
        remove_model(&crate::crag_home())?;
    }
    Ok(false)
}

/// What `crag status` says of a ledger that is not yet as it will be.
pub(crate) fn said(conn: &Connection, db: &Path) -> Option<String> {
    let stage = stage(conn).ok()?;
    let line = match stage {
        Stage::Small => return None,
        Stage::Packed => "done; its file is made smaller once nobody is writing to it",
        _ if daemon_left(db).unwrap_or(false) => {
            "waits: an older crag daemon has this ledger open, and could not read it packed"
        }
        Stage::Added => "the notes are being read, then the old tables are packed",
        Stage::Read => "the notes are read; the old tables are being packed",
    };
    Some(line.to_string())
}

/// Delete the model an older crag downloaded into its own home. A folder named
/// by `CRAG_MODELS` is left alone: others may use it. Whether there was one.
pub(crate) fn remove_model(crag_home: &Path) -> Result<bool> {
    let named = std::env::var_os("CRAG_MODELS").map(PathBuf::from);
    model_gone(crag_home, named.as_deref())
}

fn model_gone(crag_home: &Path, named: Option<&Path>) -> Result<bool> {
    let models = crag_home.join("models");
    let model = models.join(MODEL);
    if !model.is_dir() || named.is_some_and(|n| same_dir(n, &models)) {
        return Ok(false);
    }
    std::fs::remove_dir_all(&model)?;
    // Only when nothing else is in it.
    let _ = std::fs::remove_dir(&models);
    Ok(true)
}

/// `crag unpack <new file> [--db <path>]`: a copy of the ledger that an older
/// crag can read.
pub(crate) fn unpack(db: &Path, to: Option<&str>) -> Result<()> {
    let Some(to) = to.filter(|t| !t.starts_with("--")) else {
        anyhow::bail!("crag unpack <new file> [--db <path>]");
    };
    let to = Path::new(to);
    moving::unpack(db, to)?;
    println!(
        "{} is a copy of {} that crag 1.0 can read",
        to.display(),
        db.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-left-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_daemon_is_on_the_ledger_it_was_told_or_else_on_the_usual_one() {
        let dir = place("told");
        let (mine, usual) = (dir.join("mine.db"), dir.join("engine.db"));
        std::fs::write(&mine, "").unwrap();
        std::fs::write(&usual, "").unwrap();
        let on = |args: &[&str], db: &Path| {
            let args = ["crag", "daemon"].iter().chain(args);
            let args = args.map(|a| a.to_string()).collect();
            has_open(&[service::started_with(args)], db, &usual)
        };
        let told = mine.to_str().unwrap();
        assert!(on(&["--port", "9000", "--db", told], &mine));
        assert!(!on(&["--db", told], &usual));
        assert!(on(&[], &usual) && !on(&[], &mine));
        assert!(on(&["--db", "sub/mine.db"], &mine) && !on(&["--db", "a.db"], &mine));
        assert!(on(&["--ledgers", dir.to_str().unwrap()], &mine));
        assert!(!has_open(&[], &mine, &usual));
    }

    #[test]
    fn a_daemon_that_says_it_has_the_ledger_is_believed() {
        use std::io::{Read, Write};
        let db = place("says").join("engine.db");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = serde_json::json!({ "db_path": db.display().to_string() }).to_string();
        let served = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut to, _) = listener.accept().unwrap();
                let _ = to.read(&mut [0; 1024]).unwrap();
                write!(
                    to,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        assert!(answers(&url, &db));
        assert!(!answers(&url, &db.with_file_name("other.db")));
        served.join().unwrap();
        assert!(!answers(&url, &db), "nobody is there any more");
    }

    #[test]
    fn the_model_goes_and_what_else_is_there_stays() {
        let home = place("model");
        let models = home.join("models");
        let snapshot = models.join(MODEL).join("snapshots/1/onnx");
        std::fs::create_dir_all(&snapshot).unwrap();
        std::fs::write(snapshot.join("model.onnx"), "weights").unwrap();
        // Named by its owner, it is theirs, however they spell it.
        let named = home.join("models/../models");
        assert!(!model_gone(&home, Some(&named)).unwrap());
        assert!(snapshot.exists());
        std::fs::create_dir_all(models.join("another")).unwrap();
        assert!(model_gone(&home, Some(&home.join("elsewhere"))).unwrap());
        assert!(models.join("another").exists() && !models.join(MODEL).exists());
        assert!(!model_gone(&home, None).unwrap(), "once");
        std::fs::remove_dir(models.join("another")).unwrap();
        std::fs::create_dir_all(&snapshot).unwrap();
        assert!(model_gone(&home, None).unwrap());
        assert!(!models.exists(), "an empty folder goes too");
    }

    #[test]
    fn unpack_wants_the_name_of_a_file() {
        for no in [None, Some("--db")] {
            let why = unpack(Path::new("engine.db"), no).unwrap_err().to_string();
            assert!(why.contains("crag unpack <new file>"), "{why}");
        }
    }
}
