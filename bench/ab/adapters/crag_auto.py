"""crag from day one: a fresh ledger fed only through crag's own hooks, as a new user gets it.

Each event goes to the real `crag hook` command with the payload Claude Code sends it:
  prompt  -> `crag hook prompt` (UserPromptSubmit), which records the prompt
  tool    -> `crag hook post-tool` (PostToolUse), which records the call
  reply   -> `crag hook reply` (Stop), which records the agent's reply
Each run is told the event's own time, so everything is stored when it happened.
The agent's own `save` calls are NOT replayed here: this is crag with no notes, only what it records.
context() is the block the real prompt hook prints for that prompt. No model calls anywhere."""
import json, os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
from crag import Ledger  # noqa: E402

HOOK = {"prompt": ("prompt", "UserPromptSubmit"), "tool": ("post-tool", "PostToolUse"), "reply": ("reply", "Stop")}


class Adapter:
    replays_saves = False

    def __init__(self, work):
        os.makedirs(work, exist_ok=True)
        self.work, self.ledger = work, Ledger(os.path.join(work, "engine.db"))
        self.pos_path = os.path.join(work, "position")
        self._pos = int(open(self.pos_path).read()) if os.path.exists(self.pos_path) else -1

    def position(self):
        return self._pos

    def _hook(self, event, payload, ts):
        moment, name = HOOK[event]
        payload = {**payload, "hook_event_name": name, "transcript_path": "", "permission_mode": "default"}
        return self.ledger.hook(moment, payload, ts)

    def ingest(self, e):
        base = {"session_id": e["session"], "cwd": e["cwd"]}
        if e["kind"] == "prompt":
            self._hook("prompt", {**base, "prompt": e["text"]}, e["ts"])
        elif e["kind"] == "reply":
            self._hook("reply", {**base, "last_assistant_message": e["text"]}, e["ts"])
        elif e["kind"] == "tool":
            try:
                inp = json.loads(e["input"]) if e["input"].startswith("{") else e["input"]
            except Exception:
                inp = e["input"]
            if e["tool"] == "mcp__crag__save" and self.replays_saves and isinstance(inp, dict):
                self.save(inp, e)
            self._hook("tool", {**base, "tool_name": e["tool"], "tool_input": inp, "tool_response": e["output"]}, e["ts"])
        self._pos = e["i"]
        if e["i"] % 50 == 0:
            open(self.pos_path, "w").write(str(self._pos))

    def context(self, prompt, folder, ts, session):
        """The block crag's prompt hook prints for this prompt, from a session that has not started yet."""
        self.ledger.index()  # the encoder has read what was said by then, as `crag tidy` sees to between turns
        return self._hook("prompt", {"session_id": session + "-asked", "cwd": folder, "prompt": prompt}, ts)

    def cost(self):
        return {"model_calls": 0}

    def close(self):
        open(self.pos_path, "w").write(str(self._pos))
        self.ledger.close()
