"""claude-mem (thedotmack/claude-mem 17.1.2) through its own Claude Code hooks, unchanged:
`claude-mem hook claude-code session-init` at each prompt, `observation` after each tool call,
`summarize` at each turn's end; its worker runs its observer (provider claude, model alias haiku,
routed to Claude Haiku 5.5 by cm_proxy, which counts the tokens) and stores observations and
summaries in its own SQLite. After-use run: each agent save also goes to its save_memory endpoint.
Context at a test prompt: what its SessionStart hook (`hook claude-code context`) injects for a new
session in that folder. Hooks of one session run in order, sessions side by side; before a test
prompt every queued hook has run and the worker's observer queue is empty.
Needs HOME with claude-mem installed (CLAUDEMEM_HOME) and its worker running."""
import concurrent.futures as cf, json, os, sqlite3, subprocess, threading, time, urllib.request

HOME = os.environ.get("CLAUDEMEM_HOME", "/root/cmhome")
USAGE = os.environ.get("CLAUDEMEM_USAGE", "/root/ab/work/claudemem-usage.json")
EVENT = {"session-init": "UserPromptSubmit", "observation": "PostToolUse", "summarize": "Stop", "context": "SessionStart"}


class Adapter:
    def __init__(self, work):
        os.makedirs(work, exist_ok=True)
        self.pos_path = os.path.join(work, "position")
        self._pos = int(open(self.pos_path).read()) if os.path.exists(self.pos_path) else -1
        self.after_use = os.environ.get("AB_AFTER_USE") == "1"
        self.env = {**os.environ, "HOME": HOME, "PATH": f"{HOME}/.local/bin:/root/.bun/bin:" + os.environ["PATH"],
                    "ANTHROPIC_BASE_URL": "http://127.0.0.1:6801", "ANTHROPIC_API_KEY": "relay-adds-the-key"}
        self.port = json.load(open(f"{HOME}/.claude-mem/settings.json")).get("CLAUDE_MEM_WORKER_PORT", "37700")
        self.lock = threading.Lock()
        self.counts = {"hook_runs": 0, "hook_failures": 0, "saves": 0}
        self.lanes, self.pending = {}, []
        self.slots = threading.Semaphore(int(os.environ.get("AB_WORKERS", "32")))

    def position(self):
        return self._pos

    def _count(self, k):
        with self.lock:
            self.counts[k] = self.counts.get(k, 0) + 1

    def _hook(self, kind, payload):
        payload = {**payload, "hook_event_name": EVENT[kind], "transcript_path": ""}
        try:
            r = subprocess.run(["claude-mem", "hook", "claude-code", kind], input=json.dumps(payload), capture_output=True,
                               text=True, encoding="utf-8", env=self.env, timeout=120, cwd=payload.get("cwd") or None)
            self._count("hook_runs")
            return r.stdout
        except Exception:
            self._count("hook_failures")
            return ""

    def ingest(self, e):
        lane = self.lanes.setdefault(e["session"], cf.ThreadPoolExecutor(1))
        self.pending.append(lane.submit(self._ingest, e))
        self._pos = e["i"]
        if e["i"] % 50 == 0:
            open(self.pos_path, "w").write(str(self._pos))

    def _ingest(self, e):
        with self.slots:
            base = {"session_id": e["session"], "cwd": e["cwd"]}
            if e["kind"] == "prompt":
                self._hook("session-init", {**base, "prompt": e["text"]})
            elif e["kind"] == "reply":
                self._hook("summarize", {**base, "last_assistant_message": e["text"]})
            elif e["kind"] == "tool":
                try:
                    inp = json.loads(e["input"]) if e["input"].startswith("{") else e["input"]
                except Exception:
                    inp = e["input"]
                self._hook("observation", {**base, "tool_name": e["tool"], "tool_input": inp, "tool_response": e["output"]})
                if self.after_use and e["tool"] == "mcp__crag__save" and isinstance(inp, dict) and inp.get("story"):
                    head = inp.get("headline") or ""
                    self._save((head + "\n" if head else "") + inp["story"], e)

    def _save(self, text, e):
        req = urllib.request.Request(f"http://127.0.0.1:{self.port}/api/memory/save", method="POST",
                                     data=json.dumps({"text": text, "project": os.path.basename(e["cwd"].rstrip("/"))}).encode(),
                                     headers={"content-type": "application/json"})
        try:
            urllib.request.urlopen(req, timeout=60).read()
            self._count("saves")
        except Exception:
            self._count("save_failures")

    def _drain(self):
        for f in self.pending:
            f.result()
        self.pending = []
        # the observer works behind the hooks: wait until its queue is empty
        db = f"{HOME}/.claude-mem/claude-mem.db"
        for _ in range(720):
            try:
                c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=10)
                left = c.execute("SELECT count(*) FROM pending_messages WHERE status IN ('pending','processing')").fetchone()[0]
                c.close()
            except Exception:
                left = 0
            if not left:
                return
            time.sleep(5)

    def context(self, prompt, folder, ts, session):
        self._drain()
        out = self._hook("context", {"session_id": session + "-asked", "cwd": folder, "source": "startup"})
        try:
            j = json.loads(out)
            out = (j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or out
        except Exception:
            pass
        return out

    def cost(self):
        try:
            usage = json.load(open(USAGE))
        except Exception:
            usage = {}
        with self.lock:
            return {**usage, **self.counts}

    def close(self):
        self._drain()
        open(self.pos_path, "w").write(str(self._pos))
