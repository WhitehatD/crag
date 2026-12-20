"""Give every note saved before headlines and subjects existed the headline and subject its saving
agent would have written. A model reads each note, as an agent reading memory would, and declares
them through crag's own `save(note: N, headline, subject)`; crag reads nothing itself.

Notes go project by project, oldest first, 20 to a call, each call shown the subjects the project
already has so the same thing gets the same key. A note done is never asked again.
Usage: python subjects.py [daemon url]   (ANTHROPIC_API_KEY in env; CRAG_DB, read only)"""
import concurrent.futures as cf, json, os, re, sqlite3, sys, threading, urllib.request
from collections import defaultdict
import anthropic


def crag_auth(url):
    """The token the crag daemon at `url` wrote for this account."""
    import os as _os
    port = url.rstrip("/").rsplit(":", 1)[-1].split("/")[0]
    path = _os.path.join(_os.path.expanduser("~"), ".crag", f"daemon-{port}.token")
    try:
        return {"authorization": "Bearer " + open(path).read().strip()}
    except OSError:
        return {}

sys.stdout.reconfigure(encoding="utf-8")
URL = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8786"
DB = os.environ.get("CRAG_DB", os.path.expanduser("~/.crag/engine.db"))
MODEL = os.environ.get("BACKFILL_MODEL", "claude-haiku-5-5")
BATCH = 20
NOTE_CHARS = 2500
client = anthropic.Anthropic(timeout=120, max_retries=4)

PROMPT = """You keep the memory of a developer's coding agents. Below are notes agents saved, oldest first, before notes had a headline and a subject. Write, for each, what the agent that saved it would have written:

- "headline": one line, at most 160 characters, saying what the note decides, finds or records: the result, the choice, the operator's verdict. Concrete: names, numbers, files. Not "Note about X".
- "subject": a short stable key for what the note is about, lowercase, dot-separated, letters, digits and - _ . / only, at most 60 characters: `deploy.restart-procedure`, `crm.mail-import`, `crag.recall-ranking`. The same thing gets the same key: reuse a key from "Subjects in use" whenever a note is about that thing, so a later note on it supersedes an earlier one. A note on a new thing gets a new key at the same grain (a component or a decision, not one key per note and not one key for a whole project).

Project: {project}
Subjects in use: {subjects}

{notes}

Answer with JSON only: {{"notes": [{{"id": N, "headline": "...", "subject": "..."}}, ...]}}, one entry per note."""

SUBJECT = re.compile(r"^[a-z0-9][a-z0-9._/\-]{0,79}$")


def post(body):
    req = urllib.request.Request(URL + "/save", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json", **crag_auth(URL)})
    return json.load(urllib.request.urlopen(req, timeout=30))


def ask(project, subjects, batch):
    notes = "\n\n".join(f"#{i} ({created[:10]}):\n{content[:NOTE_CHARS]}" for i, created, content in batch)
    text = PROMPT.format(project=project, subjects=", ".join(sorted(subjects)[-300:]) or "(none yet)", notes=notes)
    msg = client.messages.create(model=MODEL, max_tokens=8000, thinking={"type": "disabled"},
                                 messages=[{"role": "user", "content": text}])
    raw = "".join(b.text for b in msg.content if b.type == "text")
    raw = raw[raw.index("{"): raw.rindex("}") + 1]
    return json.loads(raw)["notes"], msg.usage


db = sqlite3.connect(f"file:{DB}?mode=ro", uri=True)
todo = defaultdict(list)
for i, project, created, content in db.execute(
        """SELECT id, coalesce(project, ''), coalesce(created_at, ''), content FROM insights
            WHERE origin = 'ledger' AND status = 'active' AND superseded_by IS NULL
              AND (subject IS NULL OR headline IS NULL)
            ORDER BY created_at, id"""):
    todo[project].append((i, created, content))
known = defaultdict(set)
for project, subject in db.execute("SELECT coalesce(project,''), subject FROM insights WHERE subject IS NOT NULL"):
    known[project].add(subject)
total = sum(len(v) for v in todo.values())
print(f"{total} notes in {len(todo)} projects", flush=True)

lock = threading.Lock()
done = [0, 0, 0]  # notes, input tokens, output tokens


def project_run(project):
    notes = todo[project]
    for k in range(0, len(notes), BATCH):
        batch = notes[k:k + BATCH]
        try:
            out, usage = ask(project or "(none)", known[project], batch)
        except Exception as e:
            print(f"{project}: batch at #{batch[0][0]} failed: {e!r}"[:300], flush=True)
            continue
        ids = {i for i, _, _ in batch}
        for o in out:
            i, head, subj = o.get("id"), str(o.get("headline", "")).strip(), str(o.get("subject", "")).strip().lower()
            if i not in ids or not head or not SUBJECT.match(subj):
                continue
            try:
                r = post({"note": i, "headline": head[:200], "subject": subj})
            except Exception as e:
                print(f"#{i}: {e!r}"[:200], flush=True)
                continue
            if r.get("ok"):
                known[project].add(subj)
                with lock:
                    done[0] += 1
        with lock:
            done[1] += usage.input_tokens
            done[2] += usage.output_tokens
            cost = done[1] / 1e6 * 0.10 + done[2] / 1e6 * 0.50
            print(f"{done[0]}/{total} notes, ${cost:.2f}", flush=True)


# Projects run side by side; within a project, in order, so its subjects build up.
with cf.ThreadPoolExecutor(int(os.getenv("BACKFILL_PARALLEL", "12"))) as pool:
    list(pool.map(project_run, sorted(todo, key=lambda p: -len(todo[p]))))
print(f"done: {done[0]}/{total} notes, ${done[1] / 1e6 * 0.10 + done[2] / 1e6 * 0.50:.2f}")
