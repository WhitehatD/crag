//! A small `recall` and `save` for the tests of the hooks and the bridge, built
//! of the same parts as the real ones, until those are joined to this branch.
//! This file and the two `cfg(test)` imports of it go then; the tests stay.

use crate::calls::recall::{detail_hit, hit_json, Answer, Recall};
use crate::calls::save::{headline_refusal, Save};
use crate::calls::{past, Caller, Ledger, Refused};
use anyhow::Result;
use crag_core::Deadline;
use serde_json::{json, Value};

pub(crate) fn recall(on: Ledger, by: &Caller, ask: &Recall, _: Deadline) -> Result<Answer> {
    let conn = on.conn;
    if let Some(id) = ask.source_id {
        let Some(note) = crag_core::source::head(conn, id)? else {
            return Err(Refused(format!("no note or file with id {id}")).into());
        };
        let reply = json!({
            "ok": true, "id": id, "origin": "ledger", "project": note.project,
            "type": note.note_type, "story": note.text,
        });
        let shown = vec![id];
        return Ok(Answer { reply, shown });
    }
    let Some(query) = ask.query.as_deref() else {
        return Err(Refused("a search needs a query".into()).into());
    };
    let here = match ask.projects.is_empty() {
        true => on.project(ask.project.as_deref(), by).into_iter().collect(),
        false => ask.projects.clone(),
    };
    let found = crag_core::recall(
        conn,
        &crag_core::Ask {
            prompt: query,
            with_reply: ask.with_reply.as_deref(),
            record: ask.record.as_deref(),
            here: &here,
            as_ranked: false,
        },
        ask.limit(),
    )?;
    let mut hits = Vec::new();
    for h in &found {
        let mut hit = hit_json(h, conn);
        let shown = by.session.as_deref().is_some_and(|s| {
            conn.prepare("SELECT 1 FROM notes_shown WHERE session_id = ?1 AND note_id = ?2")
                .and_then(|mut q| q.exists(rusqlite::params![s, h.id]))
                .unwrap()
        });
        if shown {
            hit["shown"] = json!(true);
        } else {
            detail_hit(&mut hit, conn, query);
        }
        hits.push(hit);
    }
    let asks = past::Ask {
        asked: query,
        folder: by.folder.as_deref(),
        here: &here,
        hits: &found,
        seen: if ask.notes_only { 0 } else { ask.limit() },
        said: ask.said.unwrap_or(0),
    };
    let past = past::find(conn, &asks, None);
    let shown = match ask.reports_shown {
        true => Vec::new(),
        false => found.iter().map(|h| h.id).collect(),
    };
    let reply = json!({
        "ok": true, "query": query, "project": here.first(), "projects": here,
        "checked": crag_core::clock::now_minute(),
        "hits": hits, "said": past.said, "seen": past.seen,
    });
    Ok(Answer { reply, shown })
}

pub(crate) fn save(on: Ledger, by: &Caller, note: &Save, _: Deadline) -> Result<Value> {
    if let Some(why) = headline_refusal(note.headline.as_deref()) {
        return Err(Refused(why).into());
    }
    let project = on.project(note.project.as_deref(), by);
    let new = crag_core::recall::New {
        story: note.story.as_deref().unwrap_or_default(),
        project: project.as_deref(),
        note_type: note.note_type(),
        headline: note.headline.as_deref(),
        subject: note.subject.as_deref(),
        ..Default::default()
    };
    let id = crag_core::store::together(on.conn, |conn| {
        let id = crag_core::recall::save(conn, &new)?;
        if let Some(harness) = by.harness.as_deref() {
            crag_core::origin::record_harness(conn, id, harness)?;
        }
        crag_core::index::settle(conn)?;
        Ok(id)
    })?;
    Ok(json!({
        "ok": true, "source_id": id, "project": project, "created": true,
        "refs": [], "unreferenced": [], "unshown": [], "subjects": [], "files": [],
    }))
}
