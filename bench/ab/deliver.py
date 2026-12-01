"""crag arm: for each case, newest first, wind a copy of the live ledger back to
just before the prompt and run the real `crag hook prompt` on it, through a
daemon serving that copy. Writes deliveries.json {case index: block}.
Usage: python -I deliver.py cases.json <path to crag binary>   (CRAG_DB: your ledger, default ~/.crag/engine.db; copied, never written)"""
import json, os, sqlite3, subprocess, sys, time, urllib.request, shutil
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
cases = json.load(open(sys.argv[1], encoding="utf-8"))
EXE = sys.argv[2]
LIVE = os.environ.get("CRAG_DB") or os.path.join(os.path.expanduser("~"), ".crag", "engine.db")
LIVE_DIR = os.path.dirname(LIVE)
WORK = os.path.join(HERE, "work"); os.makedirs(WORK, exist_ok=True)
DB = os.path.join(WORK, "engine.db")
if not os.path.exists(DB):
    src = sqlite3.connect(f"file:{LIVE}?mode=ro", uri=True); dst = sqlite3.connect(DB)
    src.backup(dst); dst.close(); src.close()
    for f in (".project-roots.toml", "device_id"):
        if os.path.exists(os.path.join(LIVE_DIR, f)): shutil.copy(os.path.join(LIVE_DIR, f), WORK)
    # The rivals search a frozen copy of the same notes.
    if not os.path.exists(os.path.join(HERE, "notes.db")):
        shutil.copy(DB, os.path.join(HERE, "notes.db"))
PORT = 8891; URL = f"http://127.0.0.1:{PORT}"

def rewind(ts):
    db = sqlite3.connect(DB)
    gone = [r[0] for r in db.execute("SELECT id FROM insights WHERE coalesce(created_at,'9999') >= ?", (ts,))]
    if gone:
        m = ",".join(map(str, gone))
        db.execute(f"UPDATE insights SET status='active', superseded_by=NULL, superseded_at=NULL WHERE superseded_by IN ({m}) AND status='superseded'")
        for t, c in [("note_refs", "note_id"), ("note_refs", "ref_id"), ("note_sentences", "note_id"), ("note_files", "note_id"),
                     ("source_embeddings", "source_id"), ("note_edits", "note_id"), ("notes_shown", "note_id"), ("notes_shown_in", "note_id")]:
            db.execute(f"DELETE FROM {t} WHERE {c} IN ({m})")
        db.execute(f"DELETE FROM insights WHERE id IN ({m})")
    for t, c in [("observations", "seen_at"), ("passages", "last_at"), ("tool_calls", "at"), ("working_set", "touched_at"),
                 ("session_meta", "started_at"), ("notes_shown", "shown_at"), ("notes_shown_in", "shown_at"),
                 ("save_attempts", "at"), ("sessions_answered", "answered_at"), ("note_refs", "declared_at")]:
        db.execute(f"DELETE FROM {t} WHERE {c} >= ?", (ts,))
    db.execute("UPDATE session_meta SET last_seen_at=? WHERE last_seen_at >= ?", (ts, ts))
    for f in ("observations_fts", "passages_fts"):
        db.execute(f"INSERT INTO {f}({f}) VALUES('rebuild')")
    db.commit(); db.close()

def daemon():
    p = subprocess.Popen([EXE, "daemon", "--db", DB, "--port", str(PORT)], stdout=subprocess.DEVNULL,
                         stderr=open(os.path.join(WORK, "daemon.err"), "a"))
    for _ in range(900):
        try:
            h = json.loads(urllib.request.urlopen(URL + "/health", timeout=2).read())
            if h.get("embedding") and not h.get("passages_pending"): return p
        except Exception:
            if p.poll() is not None: raise RuntimeError("daemon exited")
        time.sleep(0.3)
    raise RuntimeError("daemon not ready")

out_path = os.path.join(HERE, "deliveries.json")
out = json.load(open(out_path, encoding="utf-8")) if os.path.exists(out_path) else {}
order = sorted(range(len(cases)), key=lambda i: cases[i]["ts"], reverse=True)
for i in order:
    if str(i) in out: continue
    c = cases[i]
    rewind(c["ts"])
    p = daemon()
    try:
        payload = {"session_id": c["session"], "transcript_path": os.path.join(WORK, "none.jsonl"), "cwd": c["cwd"],
                   "hook_event_name": "UserPromptSubmit", "prompt": c["prompt"]}
        r = subprocess.run([EXE, "hook", "prompt", "--harness", "claude-code", "--db", DB, "--url", URL],
                           input=json.dumps(payload), capture_output=True, text=True, encoding="utf-8", timeout=180)
        block = r.stdout.strip()
        try:  # Claude Code dialect: JSON with additionalContext
            j = json.loads(block); block = (j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or block
        except Exception: pass
        out[str(i)] = block
        print(i, c["ts"][:16], len(block), "chars", ("ERR " + r.stderr[:200]) if r.returncode else "", flush=True)
    finally:
        p.kill(); p.wait()
    json.dump(out, open(out_path, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
