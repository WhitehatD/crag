"""Second pass over the subjects the backfill gave old notes. Notes share a subject only when the
newer one makes the older one out of date, since the newest note on a subject is delivered in place of
the others. A model reads each subject's notes, oldest first, and keeps or splits the key; the
result is declared through `save(note: N, subject)`, as any agent reading memory would.
Usage: python split.py [daemon url]   (ANTHROPIC_API_KEY in env; CRAG_DB, read only)"""
import concurrent.futures as cf, json, os, re, sqlite3, sys, threading, urllib.request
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
NOTE_CHARS = 700
client = anthropic.Anthropic(timeout=120, max_retries=4)
SUBJECT = re.compile(r"^[a-z0-9][a-z0-9._/\-]{0,79}$")

PROMPT = """These notes from a developer's agent memory all carry the subject key `{subject}` (project {project}), oldest first. The memory delivers only the NEWEST note of a subject, with the older ones quoted under it as its earlier values. So notes may share a key only when a newer one is a newer version of the same fact, decision or state, making the older one out of date (a port that changed, a plan that was revised, a handoff of the same ongoing work replaced by the next one).

Give every note the key it belongs under. Keep `{subject}` for the notes that are versions of one thing. Give a note that records something else (another component, another decision, another finding that stays true beside the others) its own key at the same grain, lowercase, dot-separated, letters, digits and - _ . / only, at most 60 characters. Reuse one new key for notes that are versions of each other.

{notes}

Answer with JSON only: {{"notes": [{{"id": N, "subject": "..."}}, ...]}}, one entry per note."""


def post(body):
    req = urllib.request.Request(URL + "/save", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json", **crag_auth(URL)})
    return json.load(urllib.request.urlopen(req, timeout=30))


db = sqlite3.connect(f"file:{DB}?mode=ro", uri=True)
groups = {}
for i, project, subject, created, headline, content in db.execute(
        """SELECT id, coalesce(project,''), subject, coalesce(created_at,''), coalesce(headline,''), content
             FROM insights WHERE origin = 'ledger' AND status = 'active' AND superseded_by IS NULL
              AND subject IS NOT NULL ORDER BY created_at, id"""):
    groups.setdefault((project, subject), []).append((i, created, headline, content))
groups = {k: v for k, v in groups.items() if len(v) > 1}
total = sum(len(v) for v in groups.values())
print(f"{len(groups)} subjects with more than one note, {total} notes", flush=True)

lock = threading.Lock()
stat = {"kept": 0, "moved": 0, "in": 0, "out": 0, "done": 0}


def run(key):
    project, subject = key
    notes = groups[key]
    for k in range(0, len(notes), 40):
        part = notes[k:k + 40]
        text = "\n\n".join(f"#{i} ({c[:10]}): {h}\n{body[:NOTE_CHARS]}" for i, c, h, body in part)
        try:
            msg = client.messages.create(model=MODEL, max_tokens=4000, thinking={"type": "disabled"},
                                         messages=[{"role": "user", "content": PROMPT.format(
                                             subject=subject, project=project or "(none)", notes=text)}])
            raw = "".join(b.text for b in msg.content if b.type == "text")
            out = json.loads(raw[raw.index("{"): raw.rindex("}") + 1])["notes"]
        except Exception as e:
            print(f"{subject}: {e!r}"[:200], flush=True)
            continue
        ids = {i for i, *_ in part}
        for o in out:
            i, s = o.get("id"), str(o.get("subject", "")).strip().lower()
            if i not in ids or not SUBJECT.match(s):
                continue
            if s == subject:
                with lock: stat["kept"] += 1
                continue
            try:
                if post({"note": i, "subject": s}).get("ok"):
                    with lock: stat["moved"] += 1
            except Exception as e:
                print(f"#{i}: {e!r}"[:200], flush=True)
        with lock:
            stat["in"] += msg.usage.input_tokens; stat["out"] += msg.usage.output_tokens; stat["done"] += len(part)
            cost = stat["in"] / 1e6 * 0.10 + stat["out"] / 1e6 * 0.50
            print(f"{stat['done']}/{total} notes, kept {stat['kept']}, moved {stat['moved']}, ${cost:.2f}", flush=True)


with cf.ThreadPoolExecutor(int(os.getenv("BACKFILL_PARALLEL", "16"))) as pool:
    list(pool.map(run, sorted(groups, key=lambda k: -len(groups[k]))))
print("done", stat)
