"""One memory, as its own Claude Code integration installs it.

  python -I cc/memories.py install crag     put it in its private home folder, once
  python -I cc/memories.py prove crag       in a throwaway copy: does it start, take events, keep a note and find it again, know the
                                            day, and leave the machine alone? run.py scores no memory without this
  python -I cc/memories.py show crag        the hooks, servers and instruction text it was found to have

Nothing here is written per product: what a memory hooks, serves and tells the agent is read from what its install
wrote (settings.json, its plugin's hooks.json and .mcp.json), and the same player runs those hooks for every
memory, with the payloads Claude Code sends and a transcript file that ends at that moment. What differs is in
bench.toml. Every memory has its own home folder; none can see the owner's.

The installed home is never used itself. The intake, the proof and every session work on a copy of it (copy_of) with one store put
in, so whatever a memory writes anywhere else while the history goes in cannot reach a session: it would be the future."""
import fnmatch, hashlib, json, os, re, shlex, shutil, sqlite3, subprocess, sys, threading, time
from datetime import datetime, timezone

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import AB, WINDOWS, base_env, claude, digest, end, epoch, fill, free_port, http, lines, only_one, read_json, say, settings, slash, strays, tree, user_path, write
from records import answers_json, days

SHIM = slash(os.path.join(AB, "adapters", "fake_now.mjs"))
TROUBLE = re.compile(r"not (found|active|captured|installed|running|connected)|could ?n.t|cannot|failed|unavailable|error", re.I)
OURS = ("tmp", "now.txt", "server.log", "installed.json", ".claude/plugins/installed_plugins.json", ".claude/plugins/known_marketplaces.json")


class MemoryFailed(Exception):
    """The memory's own program, hook or tool failed. Its user would have met that, so it counts against it."""


class Memory:
    """A memory in one home folder, at one replayed time. `open()` starts what it keeps running, `close()` ends it by process number."""

    def __init__(self, cfg, name, home=None):
        self.cfg, self.name, self.m = cfg, name, cfg["memory"][name]
        self.home = slash(os.path.abspath(home or f"{cfg['out']}/memories/{name}"))
        self.config, self.port, self.up = self.home + "/.claude", free_port(), False
        self.now_file, self.procs, self.clients, self.ids = self.home + "/now.txt", [], {}, {}
        self.tally, self.complaints = {"hook runs": 0, "failed hooks": 0}, []
        self.words = {"home": self.home, "store": self.home + "/store", "port": self.port, "port2": free_port(), "port3": free_port(), "cfg": self.config, "now": self.now_file,
                      "here": slash(os.path.dirname(os.path.abspath(__file__))), "exe": fill(self.m.get("exe", "")), "claude": claude(cfg), "claude_dir": os.path.dirname(claude(cfg))}

    # ---- install

    def install(self, first):
        """`first`: the time of the first event of the history. Nothing later may be in the ledger this memory starts from."""
        path = user_path()
        os.makedirs(self.config, exist_ok=True)
        ledger = None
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
                ledger = self._ledger(first)
        for command in self.m.get("install", []):
            self.words["plugin"] = next(iter(self._plugins()), "")
            command = fill(command, **self.words).replace("claude plugin", f'"{self.words["claude"]}" plugin')
            say(self.name, "install:", command)
            subprocess.run(command, shell=True, check=True, env={**self.env(), "CLAUDE_PLUGIN_ROOT": self.words["plugin"]}, cwd=self.home, timeout=1200)
        if self.m.get("settings"):  # what its documented setup step writes, given in bench.toml
            write(self.config + "/settings.json", json.dumps({**(read_json(self.config + "/settings.json") or {}), **fill(self.m["settings"], **self.words)}, indent=1))
        end(strays(self.home))
        write(self.home + "/installed.json", json.dumps({"at": time.strftime("%Y-%m-%d"), "versions": {**self.versions(), **({"ledger": ledger} if ledger else {})}}))
        if user_path() != path:
            sys.exit(f"{self.name}: its installer changed your own user PATH in the registry. Undo that before anything else, and stop it in bench.toml")

    def _ledger(self, first):
        src = fill(self.m["ledger"])
        held = latest_in(src, self.m.get("ledger_ignore", []))
        if not held:
            sys.exit(f"{self.name}: no time could be read from {src}, so it cannot be shown to end before the history does. Use an empty one")
        if held[0] > epoch(first):
            sys.exit(f"{self.name}: {src} holds something from {datetime.fromtimestamp(held[0], timezone.utc):%Y-%m-%d} ({held[1]}), later than the first event of the history ({first[:10]}). "
                     "It would be handed the future, and no other memory would")
        a, b = sqlite3.connect(f"file:{src}?mode=ro", uri=True), sqlite3.connect(self.home + "/store/engine.db")
        a.backup(b)
        b.close(), a.close()
        return {"sha256": digest(self.home + "/store/engine.db"), "ends": held[0]}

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
        exe = self.words["exe"]
        out = {"exe_sha256": digest(exe)} if exe and os.path.isfile(exe) else {}
        for root in self._plugins():
            p = read_json(root + "/.claude-plugin/plugin.json") or {}
            out[p.get("name") or os.path.basename(root)] = p.get("version")
        return out

    def installed(self):
        return os.path.exists(self.home + "/installed.json")

    # ---- what was installed

    def _plugins(self):
        found = (read_json(self.config + "/plugins/installed_plugins.json") or {}).get("plugins", {})
        return [slash(i["installPath"]) for v in found.values() for i in (v if isinstance(v, list) else [v]) if i.get("installPath")]

    def plugin_names(self):
        """How its skills are named in a session: <plugin>:<skill>."""
        return [(read_json(p + "/.claude-plugin/plugin.json") or {}).get("name") or os.path.basename(p) for p in self._plugins()]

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
            option = {k: v.get("default", "") for k, v in ((read_json(p + "/.claude-plugin/plugin.json") or {}).get("userConfig") or {}).items()}
            for name, s in ((read_json(p + "/.mcp.json") or {}).get("mcpServers") or {}).items():
                s = json.loads(re.sub(r"\$\{user_config\.(\w+)\}", lambda m: str(option.get(m.group(1), "")), json.dumps(s).replace("${CLAUDE_PLUGIN_ROOT}", p)))
                own[f"plugin:{name}"] = {**s, "env": {**(s.get("env") or {}), "CLAUDE_PLUGIN_ROOT": p}}
        return own

    def path(self):
        """The folders its hooks and server need on PATH, its own launcher among them: a real install puts them there."""
        return [*fill(self.m.get("path", []), **self.words), *self.cfg["claude"]["path"]]

    def env(self, at=None):
        env = base_env(self.home, self.path())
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

    def foreign(self):
        """Ports of this machine that its hooks, servers and settings name and that are not this copy's own."""
        said = json.dumps([self.settings_doc(), self.hooks(), self.server(), fill(self.m.get("env", {}), **self.words)])
        return sorted(set(re.findall(r"(?:127\.0\.0\.1|localhost|\[::1\]):(\d+)", said)) - {str(self.words[k]) for k in ("port", "port2", "port3")})

    def headers(self):
        """The password its own server made for itself in this private home, when it wants one. It never leaves this process."""
        secret = fill(self.m.get("secret", ""), **self.words)
        return {"authorization": "Bearer " + open(secret, encoding="utf-8").read().strip()} if secret and os.path.exists(secret) else {}

    def open(self, at):
        """Start what this memory keeps running between sessions, and wait until it answers. The same for every memory, and always
        before Claude Code starts: `serve` is a program we hold, `start` its own command that leaves one in the background."""
        if self.foreign():
            raise RuntimeError(f"{self.name}: its hooks or servers name port {self.foreign()} of this machine, which is not this copy's own. The owner's own memory may be listening there")
        self.at, self.up = at, True
        write(self.now_file, at)
        command = self.flags("serve") or self.flags("start")
        if command:
            if not self.m.get("ready"):
                raise ValueError(f"bench.toml: {self.name} keeps a program running and has no `ready` address")
            run = [_found(command[0], self.env()["PATH"]), *command[1:]]
            log = open(self.home + "/server.log", "ab")
            try:
                p = subprocess.Popen(run, env=self.env(at), cwd=self.home, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            except OSError as e:
                raise MemoryFailed(f"{self.name}: its program did not start: {e}")
            self.procs.append(p.pid)
            stop, why = time.time() + 120, "no answer"
            while True:
                try:
                    http(fill(self.m["ready"], **self.words), headers=self.headers(), timeout=2)
                    break
                except Exception as e:
                    why = str(e)[:160]
                if self.m.get("serve") and p.poll() is not None:
                    raise MemoryFailed(f"{self.name}: its server ended at once; see {self.home}/server.log")
                if time.time() > stop:
                    raise MemoryFailed(f"{self.name}: its server did not answer in two minutes ({why})")
                time.sleep(0.2)
        self.clock(at)
        return self

    def clock(self, at):
        self.at = at
        write(self.now_file, at)
        if self.m.get("clock") == "crag" and self.m.get("serve"):
            token = open(f"{self.home}/.crag/daemon-{self.port}.token").read().strip()
            http(f"http://127.0.0.1:{self.port}/clock", {"at": at}, {"authorization": "Bearer " + token})

    def settle(self, limit=1800):
        """Wait until nothing it queued is left to do, as between two real sessions."""
        stop = time.time() + limit
        while time.time() < stop:
            left = 0
            for address, key in fill(self.m.get("idle", []), **self.words):
                left += int(http(address, headers=self.headers(), timeout=30).get(key) or 0)
            if self.m.get("idle_sql"):
                db = f"{self.home}/{self.m['idle_sql'][0]}"
                if os.path.exists(db):
                    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=30)
                    left += c.execute(self.m["idle_sql"][1]).fetchone()[0]
                    c.close()
            if not left:
                return
            time.sleep(1)
        raise MemoryFailed(f"{self.name}: still working after {limit} s")

    def close(self):
        """End what we hold and what its own hooks left in the background, so nothing writes to a store while it is copied."""
        for c in self.clients.values():
            c.close()
        self.clients = {}
        if self.up and self.m.get("stop"):
            command = self.flags("stop")
            try:
                subprocess.run([_found(command[0], self.env()["PATH"]), *command[1:]], env=self.env(), cwd=self.home, capture_output=True, stdin=subprocess.DEVNULL, timeout=60)
            except (OSError, subprocess.TimeoutExpired):
                pass  # what it did not end is ended below
        left = [n for pid in self.procs for n in end(tree(pid))] + end(strays(self.home))
        self.procs, self.up = [], False
        if left:
            raise RuntimeError(f"{self.name}: could not end processes {left}")

    # ---- the player: one event of the history, through the hooks it installed

    def commands(self, event, match=""):
        """[(program and arguments, plugin folder)] of every hook Claude Code would run for this event."""
        path = self.env()["PATH"]
        for ev, matcher, command, args, root in self.installed_hooks():
            if ev != event or (matcher not in ("", "*") and not re.fullmatch(matcher, match)):
                continue
            command = command.replace("${CLAUDE_PLUGIN_ROOT}", root)
            if args is not None:
                run = [command, *(a.replace("${CLAUDE_PLUGIN_ROOT}", root) for a in args)]
            elif re.search(r"[$`;&|<>*?(){}\\~#=]", command):
                run = ["bash", "-c", command]
            else:  # nothing for a shell to do: one process an event instead of two
                run = shlex.split(command)
            yield [_found(run[0], path), *run[1:]], root

    def fire(self, event, payload, match=""):
        """Run every hook of this event as Claude Code does. Returns the text they add for the agent; runs and failures go to `tally`."""
        said = []
        for run, root in self.commands(event, match):
            env = {**self.env(self.at), "CLAUDE_PROJECT_DIR": payload["cwd"], "CLAUDE_PLUGIN_ROOT": root}
            self.tally["hook runs"] += 1
            try:
                r = subprocess.run(run, input=json.dumps({**payload, "hook_event_name": event}), capture_output=True, text=True, encoding="utf-8", errors="replace",
                                   env=env, cwd=payload["cwd"] if os.path.isdir(payload["cwd"]) else self.home, timeout=120)
            except (OSError, subprocess.TimeoutExpired) as e:
                self.tally["failed hooks"] += 1
                self.complaints.append(f"{event}: {type(e).__name__}: {str(e)[:160]}")
                continue
            if r.returncode not in (0, 2):
                self.tally["failed hooks"] += 1
                self.complaints.append(f"{event}: exit {r.returncode}: {r.stderr.strip()[:160]}")
            out = r.stdout.strip()
            told = answers_json(out)
            if told is None:
                told = out if event in ("SessionStart", "UserPromptSubmit") else ""
            else:  # a hook that cannot find its own program often says so here, and ends as if all were well
                word = str(json.loads(out).get("systemMessage") or "")
                self.complaints += [f"{event}: {word[:200]}"] if TROUBLE.search(word) else []
            if told:
                said.append(told)
        return "\n\n".join(said)

    def installed_hooks(self):
        if not hasattr(self, "_hooks"):
            self._hooks = self.hooks()
        return self._hooks

    def client(self, cwd):
        if cwd not in self.clients:
            server = next(iter(self.server().values()), None)
            if not server:
                raise MemoryFailed(f"{self.name}: it installed no MCP server")
            self.clients[cwd] = Client(server, self.env(self.at), cwd if os.path.isdir(cwd) else self.home)
        return self.clients[cwd]

    def save(self, note, cwd):
        """A note an agent chose to keep, through this memory's own way of writing one. Raises when it was not kept."""
        files = note.get("files") or []
        words = {**note, "project": os.path.basename(cwd.rstrip("/")) or "root", "cwd": cwd, "slug": re.sub(r"[^\w.-]+", "-", note.get("subject", "")).strip("-") or "note",
                 "full": note.get("text", "") + ("\n\nFiles: " + ", ".join(map(str, files)) if files else "")}  # for a memory with no field for files
        if self.m.get("save_http"):
            address, body = self.m["save_http"]
            r = http(fill(address, **self.words), {k: _put(v, words) for k, v in body.items()}, self.headers())
            if isinstance(r, dict) and r.get("success") is False:
                raise MemoryFailed(f"it answered {json.dumps(r)[:200]}")
            return
        how = self.m.get("save")
        if not how:
            raise ValueError(f"bench.toml: {self.name} has no `save` or `save_http`, so it would get none of the saved notes")
        said = self.client(cwd).tool(how["tool"], {k: v for k, t in how["args"].items() if (v := _put(t, words)) not in ("", [], None)})
        m = re.search(how.get("id") or "$^", said)
        if m and note.get("old_id"):
            self.ids[note["old_id"]] = int(m.group(1))

    def link(self, note, refs, cwd):
        """A relation an agent declared between two notes that were already there. False when this memory has no way to take one."""
        how = self.m.get("link")
        if how:
            self.client(cwd).tool(how["tool"], {k: _put(t, {"note": note, "refs": refs}) for k, t in how["args"].items()})
        return bool(how)

    def find(self, text, cwd):
        how = self.m["find"]
        return self.client(cwd).tool(how["tool"], {k: _put(t, {"text": text}) for k, t in how["args"].items()})


def _found(program, path):
    """The program Windows would run for this name on this PATH, .cmd and .exe included."""
    return next((program + x for x in (".exe", ".cmd") if WINDOWS and not os.path.splitext(program)[1] and os.path.exists(program + x)), None) or shutil.which(program, path=path) or program


def _put(template, words):
    if not isinstance(template, str):
        return template
    m = re.fullmatch(r"\{(\w+)\}", template)
    return words.get(m.group(1), "") if m else re.sub(r"\{(\w+)\}", lambda x: str(words.get(x.group(1), "")), template)


def latest_in(ledger, ignore=()):
    """(time, table.column) of the latest moment written anywhere in a SQLite ledger, or None when nothing in it is dated."""
    db, best = sqlite3.connect(f"file:{ledger}?mode=ro", uri=True), None
    for (table,) in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'").fetchall():
        if table in ignore:
            continue
        for _, column, *_ in db.execute(f'PRAGMA table_info("{table}")').fetchall():
            if re.search(r"(^|_)(at|ts|time|date|day|since)$", column):
                for (v,) in db.execute(f'SELECT max("{column}") FROM "{table}" WHERE typeof("{column}")=\'text\' UNION ALL SELECT max("{column}") FROM "{table}" WHERE typeof("{column}")<>\'text\'').fetchall():
                    t = _moment(v)
                    best = max(best, (t, f"{table}.{column}")) if t and best else (t, f"{table}.{column}") if t else best
    db.close()
    return best


def _moment(v):
    """Seconds since 1970 for a time in any of the ways a ledger writes one, or None."""
    if isinstance(v, (int, float)):
        return next((v / k for k in (1, 1e3, 1e6, 1e9) if 1e9 < v / k < 4e9), None)
    try:
        t = datetime.fromisoformat(str(v).strip().replace("Z", "+00:00"))
        return (t if t.tzinfo else t.replace(tzinfo=timezone.utc)).timestamp()
    except ValueError:
        return None


# ---- copies -----------------------------------------------------------------------------------------

def parts(mem):
    """What is copied for each return: `store` must be there, `also` is taken when it is."""
    return [*mem.m["store"], *mem.m.get("also", []), ".claude/projects"]


def keep(mem, to):
    missing = [p for p in mem.m["store"] if not os.path.isdir(f"{mem.home}/{p}")]
    if missing:
        raise RuntimeError(f"{mem.name}: {missing} is named as its store in bench.toml and is not there: every session would get an empty memory, or the wrong one")
    if shutil.disk_usage(mem.home).free < 8e9:
        raise RuntimeError("less than 8 GB of disk left: stopping before the next copy")
    shutil.rmtree(to, ignore_errors=True)
    for p in parts(mem):
        if os.path.isdir(f"{mem.home}/{p}"):
            shutil.copytree(f"{mem.home}/{p}", os.path.join(to, p))


def copy_of(cfg, name, to, kept=None):
    """This memory's home as it was right after its install, at `to`, with the store in `kept` put in (or the one it was installed with).
    Anything else it wrote while the history went in stays behind."""
    source, normal = Memory(cfg, name), lambda p: os.path.normcase(os.path.abspath(p))
    skip = {normal(f"{source.home}/{p}") for p in ([*parts(source), "tmp"] if kept else ["tmp"])}
    shutil.copytree(source.home, to, dirs_exist_ok=True, ignore=lambda d, names: [n for n in names if normal(os.path.join(d, n)) in skip])
    mem = Memory(cfg, name, to)
    for p in parts(mem) if kept else []:
        if os.path.isdir(os.path.join(kept, p)):
            shutil.copytree(os.path.join(kept, p), f"{mem.home}/{p}", dirs_exist_ok=True)
    for f in ("installed_plugins.json", "known_marketplaces.json"):  # a plugin's install record names its folder in full
        p = f"{mem.config}/plugins/{f}"
        if os.path.exists(p):
            s = open(p, encoding="utf-8").read()
            for a, b in ((source.home, mem.home), (source.home.replace("/", "\\\\"), mem.home.replace("/", "\\\\"))):
                s = s.replace(a, b)
            write(p, s)
    return mem


def elsewhere(mem):
    """Files it wrote outside what bench.toml names as its store. No session gets them, so memories in there would be lost in silence."""
    source = Memory(mem.cfg, mem.name)
    known, found = [*parts(mem), *mem.m.get("other", []), *OURS], []
    for d, dirs, files in os.walk(mem.home):
        at = lambda n: slash(os.path.relpath(os.path.join(d, n), mem.home))
        free = lambda n: any(at(n) == k or at(n).startswith(k + "/") or fnmatch.fnmatch(at(n), k) for k in known)
        dirs[:] = [n for n in dirs if not free(n)]
        for n in files:
            if not free(n):
                a, b = os.path.join(d, n), os.path.join(source.home, at(n))
                if not os.path.exists(b) or os.path.getsize(a) != os.path.getsize(b) or (os.path.getmtime(a) != os.path.getmtime(b) and digest(a) != digest(b)):
                    found.append(at(n))
    return found


# ---- proof ------------------------------------------------------------------------------------------

def table_of(cfg, name):
    """What the proof and the seal are about: every setting of this memory."""
    return hashlib.sha256(json.dumps(cfg["memory"][name], sort_keys=True).encode()).hexdigest()[:16]


def proof_at(cfg, name):
    return f"{cfg['out']}/memories/{name}.proof.json"


def proven(cfg, name):
    """Why this memory may not be scored yet, or None."""
    p, installed = read_json(proof_at(cfg, name)), read_json(Memory(cfg, name).home + "/installed.json") or {}
    if not p or p["settings"] != table_of(cfg, name) or p["versions"] != installed.get("versions"):
        return f"python -I cc/memories.py prove {name}"
    bad = [k for k, v in p["checks"].items() if v is not True]
    return "its proof failed: " + "; ".join(f"{k}: {p['checks'][k]}" for k in bad) if bad else None


def prove(cfg, name, at):
    """One invented session at the time `at`, in a throwaway copy. Every check must be True; anything else is the reason it is not."""
    word, home = "quillwort", f"{cfg['out']}/memories/{name}-proof"
    path, today = user_path(), {time.strftime("%Y-%m-%d"), datetime.now(timezone.utc).date().isoformat()}
    end(strays(home))
    shutil.rmtree(home, ignore_errors=True)
    mem, checks, cwd = copy_of(cfg, name, home), {}, home + "/tmp/shop"
    os.makedirs(cwd)
    session = {"session_id": "00000000-0000-4000-8000-000000000001", "cwd": cwd, "transcript_path": f"{mem.config}/projects/shop/00000000-0000-4000-8000-000000000001.jsonl", "permission_mode": "default"}
    write(session["transcript_path"], json.dumps({"type": "user", "timestamp": at, "sessionId": session["session_id"], "cwd": cwd, "message": {"role": "user", "content": "where is the till?"}}) + "\n")

    def check(what, do):
        try:
            checks[what] = do()
        except Exception as e:
            checks[what] = f"{type(e).__name__}: {str(e)[:240]}"
        say(name, what + ":", "ok" if checks[what] is True else checks[what])

    def events():
        call = {"tool_name": "Read", "tool_input": {"file_path": cwd + "/till.py"}, "tool_use_id": "toolu_1"}
        mem.fire("SessionStart", {**session, "source": "startup"}, "startup")
        mem.fire("UserPromptSubmit", {**session, "prompt": "where is the till?"})
        mem.fire("PreToolUse", {**session, **call}, "Read")
        mem.fire("PostToolUse", {**session, **call, "tool_response": "x = 1"}, "Read")
        mem.fire("Stop", {**session, "stop_hook_active": False, "last_assistant_message": "In till.py."})
        mem.fire("SessionEnd", {**session, "reason": "other"})
        return True if mem.tally["hook runs"] and not mem.tally["failed hooks"] and not mem.complaints else f"{mem.tally}, {mem.complaints[:4]}"
    given = []
    held = lambda: sorted((f, os.path.getsize(p), os.path.getmtime(p)) for s in mem.m["store"] for d, _, fs in os.walk(f"{home}/{s}") for f in fs if os.path.exists(p := os.path.join(d, f)))
    try:
        check("it starts", lambda: bool(mem.open(at)))
        check("its hooks run and complain of nothing", events)
        before = held()
        check("it keeps a note", lambda: mem.save({"text": f"The {word} till counts in euros, never in cents.", "headline": f"The {word} till counts in euros", "subject": "till.currency", "old_id": 1}, cwd) is None)
        check("nothing is left to do", lambda: mem.settle(600) is None)
        check("the note went into this copy, not somewhere else", lambda: held() != before or "nothing in its store changed: it was written somewhere else")
        check("it finds the note again", lambda: given.append(mem.find(word, cwd)) or word in given[-1].lower() or f"not in what it answered: {given[-1][:160]}")
        given.append(mem.fire("SessionStart", {**session, "session_id": "00000000-0000-4000-8000-000000000002", "source": "startup"}, "startup"))
        check("it knows the day", lambda: not today & set(days("\n".join(given))) or "it stamps today's date, not the day of the work: its clock is wrong")
        if cfg["memory"][name].get("signin"):
            from records import model_use
            check("its own model calls leave a record", lambda: bool(model_use(home)) or "they cannot be counted")
    finally:
        check("it can be stopped", lambda: mem.close() is None and not strays(home))
    check("its store is where bench.toml says", lambda: keep(mem, home + "-kept") is None)
    check("it writes nowhere else", lambda: elsewhere(mem)[:12] or True)
    check("your own PATH is unchanged", lambda: user_path() == path or "CHANGED: undo it before anything else")
    write(proof_at(cfg, name), json.dumps({"at": time.strftime("%Y-%m-%d %H:%M"), "settings": table_of(cfg, name), "versions": (read_json(Memory(cfg, name).home + "/installed.json") or {}).get("versions"), "checks": checks}, indent=1))
    if all(v is True for v in checks.values()):
        shutil.rmtree(home, ignore_errors=True)
    shutil.rmtree(home + "-kept", ignore_errors=True)
    say(name, proven(cfg, name) or "is proven")


class Client:
    """The least an MCP client needs: start a stdio server, call one tool, end it."""

    def __init__(self, server, env, cwd):
        env = {**env, **(server.get("env") or {})}
        self.p = subprocess.Popen([_found(server["command"], env["PATH"]), *server.get("args", [])], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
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
                        raise MemoryFailed(f"{method}: {r['error']}")
                    return r["result"]
            raise MemoryFailed(f"{method}: the server ended or took over {limit} s")
        finally:
            watch.cancel()

    def tool(self, name, args):
        r = self.ask("tools/call", {"name": name, "arguments": args})
        text = "\n".join(c.get("text", "") for c in r.get("content", []))
        if r.get("isError"):
            raise MemoryFailed(f"{name}: {text[:300]}")
        return text

    def close(self):
        end(tree(self.p.pid))


def main():
    cfg, what = settings(), sys.argv[1]
    m = Memory(cfg, sys.argv[2])
    first = next(lines(cfg["data"] + "/events.jsonl"))["ts"]
    if what in ("install", "prove"):
        only_one(cfg, f"memories.py {what} {m.name}")
    if what == "install":
        m.install(first)
    if what == "prove":
        return prove(cfg, m.name, first)
    for h in m.hooks():
        print("hook  ", h[0], h[1] or "*", h[2], h[3] or "")
    for k, v in m.server().items():
        print("server", k, v.get("command") or v.get("url"), v.get("args"))
    text = open(m.config + "/CLAUDE.md", encoding="utf-8").read() if os.path.exists(m.config + "/CLAUDE.md") else ""
    print("instruction text:", len(text), "characters;", read_json(m.home + "/installed.json"), "|", proven(cfg, m.name) or "proven")


if __name__ == "__main__":
    main()
