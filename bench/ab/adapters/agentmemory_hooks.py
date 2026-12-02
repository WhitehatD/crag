"""agentmemory (rohitg00/agentmemory 0.9.34) through its own Claude Code hooks, unchanged:
session-start.mjs at a session's first event, prompt-submit.mjs, post-tool-use.mjs, stop.mjs, each
run with node and the payload Claude Code sends, its clock set to the event's time (fake_now.mjs).
Server: `agentmemory` started with its own data dir, local embeddings (all-MiniLM-L6-v2), no LLM
compression (its default; opt-in with a provider). After-use run: each agent save also goes to its
own save endpoint (the memory_save tool's REST call). Context at a test prompt: what its
session-start hook injects for a new session in that folder, with AGENTMEMORY_INJECT_CONTEXT=true
(its injection is opt-in; this measures it switched on). The server runs with the same clock
shim reading AB_NOW_FILE, so what it stores is dated when it happened.

Hooks of one session run in order; sessions run side by side (AB_WORKERS at once), as concurrent
agent sessions would. Everything queued finishes before a test prompt is asked."""
import concurrent.futures as cf, json, os, subprocess, threading, urllib.request

_HOME = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "work", "am-server")
PKG = os.environ.get("AGENTMEMORY_PKG", os.path.join(_HOME, "node_modules", "@agentmemory", "agentmemory"))
URL = os.environ.get("AGENTMEMORY_URL", "http://127.0.0.1:3111")
SECRET = os.environ.get("AGENTMEMORY_SECRET", "bench-local-secret")
SHIM = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fake_now.mjs")
NOW_FILE = os.environ.get("AB_NOW_FILE", os.path.join(_HOME, "now.txt"))
SCRIPT = {"start": "session-start.mjs", "prompt": "prompt-submit.mjs", "tool": "post-tool-use.mjs", "reply": "stop.mjs"}
EVENT = {"start": "SessionStart", "prompt": "UserPromptSubmit", "tool": "PostToolUse", "reply": "Stop"}


class Adapter:
    def __init__(self, work):
        os.makedirs(work, exist_ok=True)
        self.work, self.pos_path = work, os.path.join(work, "position")
        self._pos = int(open(self.pos_path).read()) if os.path.exists(self.pos_path) else -1
        self.after_use = os.environ.get("AB_AFTER_USE") == "1"
        self.seen = set()
        self.env = {**os.environ, "AGENTMEMORY_URL": URL, "AGENTMEMORY_SECRET": SECRET, "AGENTMEMORY_INJECT_CONTEXT": "true",
                    "NODE_OPTIONS": f"--import=file:///{SHIM.replace(os.sep, '/').lstrip('/')}", "AB_NOW_FILE": ""}
        self.counts = {"hook_runs": 0, "hook_failures": 0, "saves": 0}
        self.lock = threading.Lock()
        self.lanes, self.pending = {}, []
        self.slots = threading.Semaphore(int(os.environ.get("AB_WORKERS", "48")))

    def position(self):
        return self._pos

    def _count(self, k):
        with self.lock:
            self.counts[k] = self.counts.get(k, 0) + 1

    def _hook(self, kind, payload, ts):
        payload = {**payload, "hook_event_name": EVENT[kind], "transcript_path": ""}
        try:
            r = subprocess.run(["node", os.path.join(PKG, "plugin", "scripts", SCRIPT[kind])], input=json.dumps(payload),
                               capture_output=True, text=True, encoding="utf-8", env={**self.env, "AB_NOW": ts}, timeout=60)
            self._count("hook_runs")
            return r.stdout
        except Exception:
            self._count("hook_failures")
            return ""

    def ingest(self, e):
        open(NOW_FILE, "w").write(e["ts"])  # the server's clock follows the replay
        lane = self.lanes.setdefault(e["session"], cf.ThreadPoolExecutor(1))
        self.pending.append(lane.submit(self._ingest, e))
        self._pos = e["i"]
        if e["i"] % 50 == 0:
            open(self.pos_path, "w").write(str(self._pos))

    def _ingest(self, e):
        with self.slots:
            base = {"session_id": e["session"], "cwd": e["cwd"]}
            if e["session"] not in self.seen:
                self.seen.add(e["session"])
                self._hook("start", {**base, "source": "startup"}, e["ts"])
            if e["kind"] == "prompt":
                self._hook("prompt", {**base, "prompt": e["text"]}, e["ts"])
            elif e["kind"] == "reply":
                self._hook("reply", {**base, "last_assistant_message": e["text"]}, e["ts"])
            elif e["kind"] == "tool":
                try:
                    inp = json.loads(e["input"]) if e["input"].startswith("{") else e["input"]
                except Exception:
                    inp = e["input"]
                self._hook("tool", {**base, "tool_name": e["tool"], "tool_input": inp, "tool_response": e["output"]}, e["ts"])
                if self.after_use and e["tool"] == "mcp__crag__save" and isinstance(inp, dict) and inp.get("story"):
                    head = inp.get("headline") or ""
                    self._save((head + "\n" if head else "") + inp["story"], e)

    def _drain(self):
        for f in self.pending:
            f.result()
        self.pending = []

    def _save(self, text, e):
        req = urllib.request.Request(f"{URL}/agentmemory/remember", method="POST",
                                     data=json.dumps({"content": text, "project": os.path.basename(e["cwd"].rstrip("/\\"))}).encode(),
                                     headers={"content-type": "application/json", "authorization": f"Bearer {SECRET}"})
        try:
            urllib.request.urlopen(req, timeout=30).read()
            self._count("saves")
        except Exception:
            self._count("save_failures")

    def context(self, prompt, folder, ts, session):
        self._drain()
        open(NOW_FILE, "w").write(ts)
        out = self._hook("start", {"session_id": session + "-asked", "cwd": folder, "source": "startup"}, ts)
        try:
            j = json.loads(out)
            out = (j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or out
        except Exception:
            pass
        return out

    def cost(self):
        with self.lock:
            return {"model_calls": 0, **self.counts}

    def close(self):
        self._drain()
        open(self.pos_path, "w").write(str(self._pos))
