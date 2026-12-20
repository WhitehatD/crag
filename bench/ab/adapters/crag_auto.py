"""crag from day one: a fresh ledger fed only through crag's own hooks, as a new user gets it.

Each event goes to the real `crag hook` command with the payload Claude Code sends it:
  prompt  -> `crag hook prompt` (UserPromptSubmit), which records the prompt
  tool    -> `crag hook post-tool` (PostToolUse), which records the call
  reply   -> `crag hook reply` (Stop), which records the agent's reply
The daemon's clock is set to each event's own time first, so everything is stored when it happened.
The agent's own `save` calls are NOT replayed here: this is crag with no notes, only what it records.
context() is the block the real prompt hook prints for that prompt. No model calls anywhere."""
import json, os, subprocess, sys, time, urllib.request


def crag_auth(url):
    """The token the crag daemon at `url` wrote for this account."""
    import os as _os
    port = url.rstrip("/").rsplit(":", 1)[-1].split("/")[0]
    path = _os.path.join(_os.path.expanduser("~"), ".crag", f"daemon-{port}.token")
    try:
        return {"authorization": "Bearer " + open(path).read().strip()}
    except OSError:
        return {}

EXE = os.environ.get("CRAG_EXE") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "work-crag.exe")
PORT = int(os.environ.get("CRAG_AB_PORT", "8893"))
HOOK = {"prompt": ("prompt", "UserPromptSubmit"), "tool": ("post-tool", "PostToolUse"), "reply": ("reply", "Stop")}


class Adapter:
    replays_saves = False

    def __init__(self, work):
        os.makedirs(work, exist_ok=True)
        self.work, self.db, self.url = work, os.path.join(work, "engine.db"), f"http://127.0.0.1:{PORT}"
        self.pos_path = os.path.join(work, "position")
        env = {**os.environ, "CRAG_REPLAY": "1"}
        self.proc = subprocess.Popen([EXE, "daemon", "--db", self.db, "--port", str(PORT)], env=env,
                                     stdout=subprocess.DEVNULL, stderr=open(os.path.join(work, "daemon.err"), "a"))
        for _ in range(900):
            try:
                h = json.loads(urllib.request.urlopen(self.url + "/health", timeout=2).read())
                if h.get("embedding"):
                    break
            except Exception:
                if self.proc.poll() is not None:
                    raise RuntimeError("crag daemon exited; see " + work)
            time.sleep(0.3)
        self._pos = int(open(self.pos_path).read()) if os.path.exists(self.pos_path) else -1

    def position(self):
        return self._pos

    def _post(self, path, body, headers=None):
        req = urllib.request.Request(self.url + path, data=json.dumps(body).encode(),
                                     headers={"content-type": "application/json", **crag_auth(self.url), **(headers or {})})
        return json.loads(urllib.request.urlopen(req, timeout=120).read())

    def _clock(self, ts):
        self._post("/clock", {"at": ts})

    def _settle(self):
        """Wait until what was recorded is embedded, as a live daemon would have between turns."""
        for _ in range(600):
            h = json.loads(urllib.request.urlopen(self.url + "/health", timeout=5).read())
            if not h.get("passages_pending") and not h.get("notes_pending"):
                return
            time.sleep(0.5)

    def _hook(self, event, payload, ts):
        moment, name = HOOK[event]
        payload = {**payload, "hook_event_name": name, "transcript_path": "", "permission_mode": "default"}
        r = subprocess.run([EXE, "hook", moment, "--harness", "claude-code", "--db", self.db, "--url", self.url],
                           input=json.dumps(payload), capture_output=True, text=True, encoding="utf-8",
                           env={**os.environ, "CRAG_REPLAY_AT": ts}, timeout=180)
        return r.stdout.strip()

    def ingest(self, e):
        self._clock(e["ts"])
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
        self._clock(ts)
        self._settle()
        out = self._hook("prompt", {"session_id": session + "-asked", "cwd": folder, "prompt": prompt}, ts)
        try:
            j = json.loads(out)
            out = (j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or out
        except Exception:
            pass
        return out

    def cost(self):
        return {"model_calls": 0}

    def close(self):
        open(self.pos_path, "w").write(str(self._pos))
        self.proc.kill()
