#!/usr/bin/env python3
"""Something that passes for crag, to try the device tests on: the same commands, the same table of
notes, no service, and one fault at a time (`FAKE_CRAG_FAULT`).

    early     says a note is saved, and only then writes it
    careless  does not notice that the ledger was busy and the note was not written
    wrong     answers one question differently
"""

import json
import os
import re
import sqlite3
import sys
import time

FAULT = os.environ.get("FAKE_CRAG_FAULT", "")


def ledger():
    db = sqlite3.connect(os.environ["CRAG_DB"], timeout=0 if FAULT == "careless" else 30, isolation_level=None)
    # Ten may make it at the same moment.
    for _ in range(200):
        try:
            db.execute("PRAGMA journal_mode = WAL")
            db.execute("CREATE TABLE IF NOT EXISTS insights (id INTEGER PRIMARY KEY, subject TEXT, headline TEXT, content TEXT)")
            db.execute("CREATE TABLE IF NOT EXISTS seen (id INTEGER PRIMARY KEY, text TEXT)")
            break
        except sqlite3.OperationalError:
            time.sleep(0.02)
    return db


def notes(db):
    """The newest note of every subject, each on a line."""
    rows = db.execute("SELECT id, headline, content FROM insights WHERE id IN (SELECT MAX(id) FROM insights GROUP BY subject) ORDER BY id")
    return [f"#{i} {h}: {c}" for i, h, c in rows]


def save(db, a, reply):
    try:
        db.execute("BEGIN IMMEDIATE")
        n = db.execute("INSERT INTO insights (subject, headline, content) VALUES (?, ?, ?)", (a["subject"], a["headline"], a["story"])).lastrowid
    except sqlite3.OperationalError as e:
        if FAULT != "careless":
            return reply(f"not saved: {e}", True)
        return reply(f"Saved #{db.execute('SELECT COALESCE(MAX(id), 0) + 1 FROM insights').fetchone()[0]} in here.")
    if FAULT == "early":
        reply(f"Saved #{n} in here.")
        time.sleep(0.03)
        return db.execute("COMMIT")
    db.execute("COMMIT")
    return reply(f"Saved #{n} in here.")


def recall(db, a):
    if "source_id" in a:
        row = db.execute("SELECT headline, content FROM insights WHERE id = ?", (a["source_id"],)).fetchone()
        return "\n".join(row) if row else "there is no such note"
    asked = set(re.findall(r"\w+", a["query"].lower()))
    everything = notes(db) + [t for (t,) in db.execute("SELECT text FROM seen ORDER BY id")]
    found = [x for x in everything if asked & set(re.findall(r"\w+", x.lower()))]
    if FAULT == "wrong" and "ladder" in asked:
        found.append("#99 and one more")
    return "\n".join(found or everything)


def mcp():
    db = ledger()
    for line in sys.stdin:
        ask = json.loads(line)
        if "id" not in ask:
            continue

        def answer(result):
            print(json.dumps({"jsonrpc": "2.0", "id": ask["id"], "result": result}), flush=True)

        def reply(text, refused=False):
            answer({"content": [{"type": "text", "text": text}], "isError": refused})

        if ask["method"] == "tools/call":
            tool, a = ask["params"]["name"], ask["params"]["arguments"]
            save(db, a, reply) if tool == "save" else reply(recall(db, a))
        else:
            answer({"tools": [{"name": "save"}, {"name": "recall"}]} if ask["method"] == "tools/list" else {})


def hook(moment):
    db, p = ledger(), json.load(sys.stdin)
    text = p.get("prompt") or p.get("last_assistant_message") or json.dumps(p.get("tool_response"))
    if moment == "prompt":
        print("\n".join(notes(db)))
    if moment != "pre-tool":
        db.execute("INSERT INTO seen (text) VALUES (?)", (text,))


if __name__ == "__main__":
    if sys.argv[1] == "mcp":
        mcp()
    elif sys.argv[1] == "hook":
        hook(sys.argv[2])
