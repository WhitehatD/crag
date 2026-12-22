"""One memory, as its own Claude Code integration installs it.

  python -I cc/memories.py install crag     put it in its private home folder, once
  python -I cc/memories.py show crag        the hooks, servers and instruction text it was found to have

Nothing here is written per product: what a memory hooks, serves and tells the agent is read from what its install
wrote (settings.json, its plugin's hooks.json and .mcp.json), and the same player runs those hooks for every
memory, with the payloads Claude Code sends and a transcript file that ends at that moment. What differs is in
bench.toml. Every memory has its own home folder; none can see the owner's."""
import json, os, re, shlex, shutil, sqlite3, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import AB, WINDOWS, base_env, end, fill, free_port, http, lines, read_json, say, settings, slash, tree, write

SHIM = slash(os.path.join(AB, "adapters", "fake_now.mjs"))


class Memory:
    """A memory in one home folder, at one replayed time. `open()` starts its server, `close()` ends it by process number."""

    def __init__(self, cfg, name, home=None):
        self.cfg, self.name, self.m = cfg, name, cfg["memory"][name]
        self.home = slash(os.path.abspath(home or os.path.join(cfg["out"], "memories", name)))
        self.config, self.port = self.home + "/.claude", free_port()
        self.now_file, self.procs, self.clients, self.ids = self.home + "/now.txt", [], {}, {}
        self.words = {"home": self.home, "store": self.home + "/store", "port": self.port, "cfg": self.config, "now": self.now_file,
                      "here": slash(os.path.dirname(os.path.abspath(__file__))), "exe": fill(self.m.get("exe", ""))}
        self.url = f"http://127.0.0.1:{self.port}"

    # ---- install

    def install(self):
        os.makedirs(self.config, exist_ok=True)
        if self.m.get("connect"):  # prints the settings its installer would write; one JSON document per file
            os.makedirs(self.home + "/store", exist_ok=True)
            said = subprocess.run(fill(self.m["connect"], **self.words), capture_output=True, text=True, encoding="utf-8", env=self.env()).stdout
            docs = [json.JSONDecoder().raw_decode(said[m.start():])[0] for m in re.finditer(r"^\{", said, re.M)]
            for doc in docs:
                target = "settings.json" if "hooks" in doc else ".claude.json"
                write(f"{self.config}/{target}", json.dumps(doc, indent=1))
            text = self._own_words()
            if text:
                write(self.config + "/CLAUDE.md", text)
            if self.m.get("ledger"):
                src = sqlite3.connect(f"file:{fill(self.m['ledger'])}?mode=ro", uri=True)
                dst = sqlite3.connect(self.home + "/store/engine.db")
                src.backup(dst)
                dst.close(), src.close()
        for command in self.m.get("install", []):
            command = fill(command, **self.words).replace("claude plugin", f'"{fill(self.cfg["claude"]["exe"])}" plugin')
            say(self.name, "install:", command)
            subprocess.run(command, shell=True, check=True, env=self.env(), cwd=self.home, timeout=1200)
        write(self.home + "/installed.json", json.dumps({"at": time.strftime("%Y-%m-%d"), "versions": self.versions()}))

    def _own_words(self):
        """The instruction text this build ships, read out of the program itself, so it is never an old copy."""
        if not self.m.get("instructions"):
            return ""
        first, last = (s.encode() for s in self.m["instructions"])
        raw = open(self.words["exe"], "rb").read()
        a = raw.find(first)
        b = raw.find(last, a)
        if a < 0 or b < 0 or b - a > 20000:
            raise RuntimeError(f"{self.name}: its instruction text was not found in {self.words['exe']}")
        return raw[a:b + len(last)].decode("utf-8") + "\n"

    def versions(self):
        import hashlib
        exe = self.words["exe"]
        out = {"exe_sha256": hashlib.sha256(open(exe, "rb").read()).hexdigest()} if exe and os.path.isfile(exe) else {}
        for root in self._plugins():
            out[os.path.basename(os.path.dirname(root)) or "plugin"] = (read_json(root + "/.claude-plugin/plugin.json") or {}).get("version")
        return out

    def installed(self):
        return os.path.exists(self.home + "/installed.json")

    # ---- what was installed

    def _plugins(self):
        found = (read_json(self.config + "/plugins/installed_plugins.json") or {}).get("plugins", {})
        return [slash(i["installPath"]) for v in found.values() for i in (v if isinstance(v, list) else [v]) if i.get("installPath")]

    def settings_doc(self):
        """Its settings.json, every hook command carrying this copy's own ledger and address, so none can reach another."""
        doc = read_json(self.config + "/settings.json") or {}
        for h in (h for groups in (doc.get("hooks") or {}).values() for g in groups for h in g.get("hooks", [])):
            if h.get("type") == "command":
                h["command"] += "".join(f' "{f}"' if " " in f else f" {f}" for f in self.flags("hook_flags"))
        return doc

    def hooks(self):
        """[(event, matcher, command, args or None, plugin folder)], in the order Claude Code reads them."""
        docs = [(self.settings_doc(), "")] + [(read_json(p + "/hooks/hooks.json") or {}, p) for p in self._plugins()]
        return [(event, g.get("matcher") or "", h["command"], h.get("args"), root) for doc, root in docs for event, groups in (doc.get("hooks") or {}).items()
                for g in groups for h in g.get("hooks", []) if h.get("type") == "command"]

    def flags(self, key):
        return fill(self.m.get(key, []), **self.words)

    def server(self):
        """Its MCP server as {name: {command, args, env}}: from its config, its plugin, or bench.toml."""
        own = dict((read_json(self.config + "/.claude.json") or {}).get("mcpServers") or {})
        for name, s in own.items():
            if self.m.get("mcp_flags"):
                own[name] = {**s, "args": [s["args"][0], *self.flags("mcp_flags")]}
        own.update(fill(self.m.get("mcp", {}), **self.words))
        for p in self._plugins():
            for name, s in ((read_json(p + "/.mcp.json") or {}).get("mcpServers") or {}).items():
                s = json.loads(json.dumps(s).replace("${CLAUDE_PLUGIN_ROOT}", p))
                own[f"plugin:{name}"] = {**s, "env": {**(s.get("env") or {}), "CLAUDE_PLUGIN_ROOT": p}}
        return own

    def env(self, at=None):
        env = base_env(self.home, self.cfg["claude"]["path"])
        env.update(CLAUDE_CONFIG_DIR=self.config, DISABLE_AUTOUPDATER="1", DISABLE_TELEMETRY="1", **fill(self.m.get("env", {}), **self.words))
        if self.m.get("signin"):
            env["CLAUDE_SECURESTORAGE_CONFIG_DIR"] = fill(self.cfg["claude"]["signin"])
        clock = self.m.get("clock", "none")
        if clock == "node":
            env.update(NODE_OPTIONS=f"--import=file:///{SHIM.lstrip('/')}", AB_NOW_FILE=self.now_file)
        elif clock == "bun":
            env.update(NODE_OPTIONS=f"--import=file:///{SHIM.lstrip('/')}", BUN_OPTIONS=f"--preload={SHIM}", AB_NOW_FILE=self.now_file)
        elif clock == "crag" and at:
            env["CRAG_REPLAY_AT"] = at
        return env

    # ---- running

    def open(self, at):
        self.at = at
        write(self.now_file, at)
        if self.m.get("serve"):
            command = fill(self.m["serve"], **self.words)
            if WINDOWS and not os.path.splitext(command[0])[1] and os.path.exists(command[0] + ".cmd"):
                command[0] += ".cmd"
            log = open(self.home + "/server.log", "ab")
            p = subprocess.Popen(command, env=self.env(), cwd=self.home, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            self.procs.append(p.pid)
            for _ in range(600):
                try:
                    if http(fill(self.m["ready"], **self.words), timeout=2) is not None:
                        break
                except Exception:
                    if p.poll() is not None:
                        raise RuntimeError(f"{self.name}: its server ended at once; see {self.home}/server.log")
                time.sleep(0.2)
            else:
                raise RuntimeError(f"{self.name}: its server did not answer in two minutes")
        self.clock(at)
        return self

    def clock(self, at):
        self.at = at
        write(self.now_file, at)
        if self.m.get("clock") == "crag" and self.m.get("serve"):
            token = open(f"{self.home}/.crag/daemon-{self.port}.token").read().strip()
            http(self.url + "/clock", {"at": at}, {"authorization": "Bearer " + token})

    def settle(self, limit=1800):
        """Wait until nothing it queued is left to do, as between two real sessions."""
        stop = time.time() + limit
        while time.time() < stop:
            left = 0
            for address, key in fill(self.m.get("idle", []), **self.words):
                left += int(http(address, timeout=30).get(key) or 0)
            if self.m.get("idle_sql"):
                db = f"{self.home}/{self.m['idle_sql'][0]}"
                if os.path.exists(db):
                    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=30)
                    left += c.execute(self.m["idle_sql"][1]).fetchone()[0]
                    c.close()
            if not left:
                return
            time.sleep(1)
        raise RuntimeError(f"{self.name}: still working after {limit} s")

    def close(self):
        for c in self.clients.values():
            c.close()
        self.clients = {}
        left = [n for pid in self.procs for n in end(tree(pid))]
        self.procs = []
        if left:
            raise RuntimeError(f"{self.name}: could not end processes {left}")

    # ---- the player: one event of the history, through the hooks it installed

    def fire(self, event, payload, match=""):
        """Run every hook of this event as Claude Code does. Returns the text they add for the agent, and how many failed."""
        said, failed = [], 0
        for ev, matcher, command, args, root in self.installed_hooks():
            if ev != event or (matcher not in ("", "*") and not re.fullmatch(matcher, match)):
                continue
            env = {**self.env(self.at), "CLAUDE_PROJECT_DIR": payload["cwd"], "CLAUDE_PLUGIN_ROOT": root}
            command = command.replace("${CLAUDE_PLUGIN_ROOT}", root)
            if args is not None:
                run = [command, *(a.replace("${CLAUDE_PLUGIN_ROOT}", root) for a in args)]
            elif re.search(r"[$`;&|<>*?(){}\\~#=]", command):
                run = ["bash", "-c", command]
            else:  # nothing for a shell to do: one process an event instead of two
                run = shlex.split(command)
            run[0] = shutil.which(run[0], path=env["PATH"]) or run[0]
            try:
                r = subprocess.run(run, input=json.dumps({**payload, "hook_event_name": event}), capture_output=True, text=True, encoding="utf-8", errors="replace",
                                   env=env, cwd=payload["cwd"] if os.path.isdir(payload["cwd"]) else self.home, timeout=120)
            except subprocess.TimeoutExpired:
                failed += 1
                continue
            failed += r.returncode not in (0, 2)
            out = r.stdout.strip()
            try:
                j = json.loads(out)
                out = (j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext") or ""
            except (ValueError, AttributeError):
                out = out if event in ("SessionStart", "UserPromptSubmit") else ""
            if out:
                said.append(out)
        return "\n\n".join(said), failed

    def installed_hooks(self):
        if not hasattr(self, "_hooks"):
            self._hooks = self.hooks()
        return self._hooks

    def save(self, note, cwd):
        """A note an agent chose to keep, through this memory's own way of writing one."""
        words = {**note, "project": os.path.basename(cwd.rstrip("/")) or "root"}
        if self.m.get("save_http"):
            address, body = self.m["save_http"]
            http(fill(address, **self.words), {k: _put(v, words) for k, v in body.items()})
            return
        if cwd not in self.clients:
            name, server = next(iter(self.server().items()))
            self.clients[cwd] = Client(server, self.env(self.at), cwd if os.path.isdir(cwd) else self.home)
        said = self.clients[cwd].tool(self.m["save"]["tool"], {k: _put(v, words) for k, v in self.m["save"]["args"].items() if _put(v, words) not in ("", [], None)})
        m = re.search(self.m["save"].get("id") or "$^", said)
        if m and note.get("old_id"):
            self.ids[note["old_id"]] = int(m.group(1))


def _put(template, words):
    m = re.fullmatch(r"\{(\w+)\}", template)
    return words.get(m.group(1), "") if m else re.sub(r"\{(\w+)\}", lambda x: str(words.get(x.group(1), "")), template)


class Client:
    """The least an MCP client needs: start a stdio server, call one tool, end it."""

    def __init__(self, server, env, cwd):
        env = {**env, **(server.get("env") or {})}
        self.p = subprocess.Popen([shutil.which(server["command"], path=env["PATH"]) or server["command"], *server.get("args", [])], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, env=env, cwd=cwd, text=True, encoding="utf-8")
        self.n = 0
        self.ask("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "2"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, m):
        self.p.stdin.write(json.dumps(m) + "\n")
        self.p.stdin.flush()

    def ask(self, method, params, limit=120):
        self.n += 1
        watch = threading.Timer(limit, self.close)
        watch.start()
        try:
            self._send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
            for l in self.p.stdout:
                r = json.loads(l) if l.startswith("{") else {}
                if r.get("id") == self.n:
                    if "error" in r:
                        raise RuntimeError(f"{method}: {r['error']}")
                    return r["result"]
            raise RuntimeError(f"{method}: the server ended or took over {limit} s")
        finally:
            watch.cancel()

    def tool(self, name, args):
        r = self.ask("tools/call", {"name": name, "arguments": args})
        text = "\n".join(c.get("text", "") for c in r.get("content", []))
        if r.get("isError"):
            raise RuntimeError(f"{name}: {text[:300]}")
        return text

    def close(self):
        end(tree(self.p.pid))


def main():
    cfg = settings()
    m = Memory(cfg, sys.argv[2])
    if sys.argv[1] == "install":
        m.install()
    for h in m.hooks():
        print("hook  ", h[0], h[1] or "*", h[2], h[3] or "")
    for k, v in m.server().items():
        print("server", k, v.get("command") or v.get("url"), v.get("args"))
    text = open(m.config + "/CLAUDE.md", encoding="utf-8").read() if os.path.exists(m.config + "/CLAUDE.md") else ""
    print("instruction text:", len(text), "characters;", read_json(m.home + "/installed.json"))


if __name__ == "__main__":
    main()
