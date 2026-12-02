"""Shared shape of a library memory whose integration hands it each conversation turn: the
developer's prompt and the agent's reply. Tool calls are not part of its intake. In the after-use
run (AB_AFTER_USE=1) each agent `save` is also written to it, as the note's text, through its own
write call. Subclasses implement add_turn, add_note and search; this class does the pairing."""
import json, os


class Conversation:
    def __init__(self, work):
        os.makedirs(work, exist_ok=True)
        self.work = work
        self.after_use = os.environ.get("AB_AFTER_USE") == "1"
        self.state_path = os.path.join(work, "position")
        self._pos = int(open(self.state_path).read()) if os.path.exists(self.state_path) else -1
        self.open_prompt = {}
        self.spent = {"model_calls": 0, "input_tokens": 0, "output_tokens": 0}

    def position(self):
        return self._pos

    def ingest(self, e):
        if e["kind"] == "prompt":
            self.open_prompt[e["session"]] = e
        elif e["kind"] == "reply":
            p = self.open_prompt.pop(e["session"], None)
            if p:
                self.add_turn(p["text"], e["text"], e)
        elif e["kind"] == "tool" and self.after_use and e["tool"] == "mcp__crag__save":
            try:
                inp = json.loads(e["input"])
            except Exception:
                inp = None
            if isinstance(inp, dict) and inp.get("story"):
                head = inp.get("headline") or ""
                self.add_note((head + "\n" if head else "") + inp["story"], e)
        self._pos = e["i"]
        if e["i"] % 50 == 0:
            open(self.state_path, "w").write(str(self._pos))

    def context(self, prompt, folder, ts, session):
        texts = self.search(prompt[:2000], folder, ts)
        return "\n".join(f"- {t}" for t in texts) if texts else ""

    def cost(self):
        return self.spent

    def close(self):
        open(self.state_path, "w").write(str(self._pos))
