"""crag after use: the same as crag_auto, plus the notes the developer's agents saved. Each `save`
tool call in the transcript is replayed into crag's real /save at the moment it was made, as the MCP
bridge forwards it. These notes exist because those agents were using crag; this arm shows what crag
gives once agents use it, crag_auto what it gives on day one.

Three things are adjusted so a save lands as it did then:
- Saves made before crag required `headline` and `subject` carry only a story. Those notes were
  given a headline and subject later by crag's own backfill (bench/backfill); here they get the ones
  the ledger holds for the same story (AB_LEDGER, read only), as they had them in use.
- A save names other notes by the ids they had then (`refs`, `note`). The original id of each saved
  note is read from the save's own reply in the transcript, and every id is translated to the id the
  replayed note got; a reference to a note that was not replayed is dropped.
- `files` are left out: crag records a file's commit at save time, and the replay machine does not
  have the repositories' history. It changes only the `git since saved` lines.
A save that still cannot be made is skipped and counted in cost()."""
import json, os, re, sqlite3
from crag_auto import Adapter as Auto

LEDGER = os.environ.get("AB_LEDGER") or os.path.join(os.path.expanduser("~"), ".crag", "engine.db")
FIELDS = ("story", "headline", "subject", "refs", "project", "note")


def original_id(output):
    m = re.search(r"Saved #(\d+)", output) or re.search(r'"insight_id":\s*(\d+)', output)
    return int(m.group(1)) if m else None


class Adapter(Auto):
    replays_saves = True

    def __init__(self, work):
        super().__init__(work)
        labels_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "labels.json")
        if os.path.exists(labels_path):  # a copy of the ledger's labels, for a machine without the ledger
            self.labels = {k: tuple(v) for k, v in json.load(open(labels_path, encoding="utf-8")).items()}
        else:
            db = sqlite3.connect(f"file:{LEDGER}?mode=ro", uri=True)
            self.labels = {c.strip()[:400]: (h, s) for c, h, s in db.execute(
                "SELECT content, headline, subject FROM insights WHERE origin='ledger' AND headline IS NOT NULL AND subject IS NOT NULL")}
        map_path = os.path.join(work, "ids.json")
        self.map_path = map_path
        self.ids = {int(k): v for k, v in json.load(open(map_path)).items()} if os.path.exists(map_path) else {}
        self.saves = {"replayed": 0, "labelled_from_backfill": 0, "skipped": 0, "refs_dropped": 0}

    def save(self, inp, e):
        body = {k: v for k, v in inp.items() if k in FIELDS}
        if "note" in body:
            if body["note"] not in self.ids:
                self.saves["skipped"] += 1
                return
            body["note"] = self.ids[body["note"]]
        if isinstance(body.get("refs"), list):
            kept = []
            for r in body["refs"]:
                if isinstance(r, dict) and r.get("note") in self.ids:
                    kept.append({**r, "note": self.ids[r["note"]]})
                else:
                    self.saves["refs_dropped"] += 1
            body["refs"] = kept
        if "note" not in body and not (body.get("headline") and body.get("subject")):
            label = self.labels.get(str(body.get("story", "")).strip()[:400])
            if not label:
                self.saves["skipped"] += 1
                return
            body["headline"], body["subject"] = body.get("headline") or label[0], body.get("subject") or label[1]
            self.saves["labelled_from_backfill"] += 1
        try:
            r = self._post("/save", body, {"x-crag-cwd": e["cwd"], "x-crag-harness": "claude-code"})
        except Exception:
            self.saves["skipped"] += 1
            return
        if not r.get("ok"):
            self.saves["skipped"] += 1
            return
        self.saves["replayed"] += 1
        new, old = r.get("source_id") or r.get("insight_id") or r.get("id"), original_id(e.get("output", ""))
        if isinstance(new, int) and old is not None and "note" not in body:
            self.ids[old] = new
            json.dump(self.ids, open(self.map_path, "w"))

    def cost(self):
        return {"model_calls": 0, "saves": getattr(self, "saves", {})}
