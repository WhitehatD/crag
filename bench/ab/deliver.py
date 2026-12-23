"""crag arm: for each case, newest first, wind a copy of the live ledger back to
just before the prompt and run the real `crag hook prompt` on it. Writes deliveries.json {case index: block}.
Usage: python -I deliver.py cases.json <path to crag binary>   (CRAG_DB: your ledger, default ~/.crag/engine.db; copied, never written)"""
import json, os, sqlite3, sys, shutil
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.dirname(HERE)); sys.path.insert(0, os.path.join(os.path.dirname(HERE), "perf"))
from crag import Ledger
from rig import rewind
cases = json.load(open(sys.argv[1], encoding="utf-8"))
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
lg = Ledger(DB, sys.argv[2])
lg.index()  # once: what an older crag wrote is moved over, and the encoder has read it

out_path = os.path.join(HERE, "deliveries.json")
out = json.load(open(out_path, encoding="utf-8")) if os.path.exists(out_path) else {}
order = sorted(range(len(cases)), key=lambda i: cases[i]["ts"], reverse=True)
for i in order:
    if str(i) in out: continue
    c = cases[i]
    db = sqlite3.connect(DB); rewind(db, c["ts"]); db.close()
    payload = {"session_id": c["session"], "transcript_path": os.path.join(WORK, "none.jsonl"), "cwd": c["cwd"],
               "hook_event_name": "UserPromptSubmit", "prompt": c["prompt"]}
    out[str(i)] = lg.hook("prompt", payload, c["ts"])
    print(i, c["ts"][:16], len(out[str(i)]), "chars", flush=True)
    json.dump(out, open(out_path, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
