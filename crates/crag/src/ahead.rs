//! What the network reads before anybody needs it: the reply an agent just gave, which the
//! next prompt is held against, and the notes that were just saved. Either takes a tenth
//! of a second, and nobody waits for it: a process of its own does it at the lowest
//! priority, and ends.
//!
//! Where it is not done in time, or no process can be started, the prompt stands in for the
//! reply, and `crag tidy` reads the notes.
//!
//! What a reply means is made of what was said in private. So it is asked again here
//! whether crag may keep anything of the session, and it is put only into the row that
//! still has that reply ([`crag_core::session::Meant`]): of a session that was
//! forgotten or went on meanwhile nothing is kept.

use crate::tidy::Turn;
use anyhow::Result;
use crag_core::index::meant;
use crag_core::keep::{self, Moment};
use crag_core::session::{self, Meant};
use crag_core::store::open::{self, Who};
use rusqlite::Connection;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How many notes are read beside: the one just saved, and a few that came from elsewhere.
const NOTES: usize = 4;

/// How long a reply waits for its turn. Most prompts come later than that.
const WAITS: Duration = Duration::from_secs(5);

/// Has it begin on the ledger at `db`, with the last reply of `session` where one is
/// named. Returns at once. That it cannot be started is no trouble.
pub(crate) fn begin(db: &Path, session: Option<&str>) {
    // Of notes that are saved in a burst, those that come while the first are read are left
    // for `crag tidy`.
    let is_read = session.is_none() && crate::tidy::is_at_work("--ahead");
    if !cfg!(feature = "vectors") || is_read {
        return;
    }
    let args = ["tidy".as_ref(), "--ahead".as_ref(), "--db".as_ref()];
    let args = [&args[..], &[db.as_os_str()]].concat();
    // An id is nothing for a list of processes to show.
    let said = session.unwrap_or_default().as_bytes();
    let _ = crate::tidy::detached(&args, db, Some((None, said)));
}

/// `crag tidy --ahead`, with the session on its input.
pub(crate) fn command(db: &Path, crag_home: &Path) -> Result<()> {
    crate::tidy::idle_priority();
    let mut session = String::new();
    std::io::stdin().read_to_string(&mut session)?;
    // Each has the network in its memory, and ten sessions on a small computer have no room
    // for ten. A note is read by whoever is at it, or by `crag tidy`.
    let waits = Instant::now();
    let _turn = loop {
        match Turn::ahead(db)? {
            Some(turn) => break turn,
            None if session.is_empty() || waits.elapsed() > WAITS => return Ok(()),
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let ledger = open::open(db, Who::Hook)?;
    if ledger.ready && ledger.keeps {
        if !session.is_empty() {
            reply(&ledger.conn, crag_home, &session)?;
        }
        meant::read_some(&ledger.conn, NOTES, 1)?;
        open::empty_long_log(&ledger.conn, db, Who::Hook);
    }
    Ok(())
}

/// Reads the last reply of `session`, and keeps what it means. Whether it did.
pub(crate) fn reply(conn: &Connection, crag_home: &Path, session: &str) -> Result<bool> {
    let Some(now) = session::read(conn, session)? else {
        return Ok(false);
    };
    let places = [PathBuf::from(&now.folder)];
    let moment = Moment {
        session: Some(session),
        places: &places,
        ..Moment::default()
    };
    let may = || keep::may(crag_home, &moment).is_ok();
    let text = &now.state.reply;
    if text.is_empty() || now.meant.is_some() || !may() {
        return Ok(false);
    }
    let vector = meant::vector_of(text);
    // Somebody can have said meanwhile that crag is to leave this alone.
    if vector.is_empty() || !may() {
        return Ok(false);
    }
    session::keep_meant(conn, session, Meant::new(text, vector))
}

#[cfg(all(test, feature = "vectors"))]
mod tests {
    use super::*;
    use crag_core::session::{Did, Now};

    fn ledger(tag: &str) -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("crag-ahead-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = open::open(&dir.join("engine.db"), Who::Bridge)
            .unwrap()
            .conn;
        (dir, conn)
    }

    fn row(conn: &Connection, id: &str) -> Now {
        session::read(conn, id).unwrap().unwrap()
    }

    #[test]
    fn the_last_reply_of_a_session_is_read_once_and_only_where_crag_may() {
        let (home, conn) = ledger("reply");
        let (work, private) = (home.join("work"), home.join("private"));
        for dir in [&work, &private] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let says = |id: &str, folder: &Path, reply: &str| {
            let did = Did {
                replied: Some(reply.into()),
                ..Default::default()
            };
            session::did(&conn, id, &folder.to_string_lossy(), 1, &did).unwrap();
        };
        says("s", &work, "Shall I paint the teapot?");
        assert!(reply(&conn, &home, "s").unwrap());
        let of_the_teapot = row(&conn, "s").meant.unwrap();
        assert_eq!(
            of_the_teapot.vector,
            meant::vector_of("Shall I paint the teapot?")
        );
        assert!(!reply(&conn, &home, "s").unwrap(), "it is there");
        says("s", &work, "Done.");
        assert_eq!(row(&conn, "s").meant, None, "only that of the last reply");
        assert!(!reply(&conn, &home, "nobody").unwrap());
        says("silent", &work, " ");
        assert!(!reply(&conn, &home, "silent").unwrap());

        // A folder that is kept out by now, and a pause.
        says("p", &private, "The secret is out.");
        let kept_out = keep::Folder::at(&private).unwrap();
        keep::change(&home, |kept| kept.add_folder(kept_out.clone())).unwrap();
        assert!(!reply(&conn, &home, "p").unwrap());
        assert!(reply(&conn, &home, "s").unwrap());
        says("s", &work, "Done again.");
        let now = crag_core::store::stamp::now_micros();
        keep::change(&home, |kept| kept.begin_pause(now, None)).unwrap();
        assert!(!reply(&conn, &home, "s").unwrap());
        let any = "SELECT COUNT(*) FROM session_now WHERE meant IS NOT NULL";
        let any: i64 = conn.query_row(any, [], |r| r.get(0)).unwrap();
        assert_eq!(any, 0);
    }
}
