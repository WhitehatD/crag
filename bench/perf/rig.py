"""What every part of the scoreboard stands on: the measuring program, a place of its own for each
binary, the payloads a harness would send, and copies of the ledger as it stood at a given time.

crag is only ever reached the way a harness reaches it: `crag hook <moment>` with a payload on
stdin, `crag mcp` over stdio, and `crag daemon` where the binary still has one. Nothing here reads
crag's own storage while it runs, so a crag built another way is measured by the same rules.
"""
import contextlib, datetime, hashlib, json, os, re, shutil, socket, sqlite3, struct, subprocess, sys, tempfile, threading, time

HERE = os.path.dirname(os.path.abspath(__file__))
NT = os.name == "nt"
LIVE_PORT = 8786  # the port of the daemon in use on a machine: never bound here


BEGAN = time.time()


def log(*a):
    s = int(time.time() - BEGAN)
    print(f"{s // 60:3d}:{s % 60:02d}", *a, file=sys.stderr, flush=True)


def slash(p):
    return os.path.abspath(p).replace("\\", "/")


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    return slash(path)


# ---------------------------------------------------------------------------
# Tokens
# ---------------------------------------------------------------------------

TOKENIZER = "o200k_base (tiktoken)"


def tokens(text):
    global _enc
    if not text:
        return 0
    try:
        _enc
    except NameError:
        try:
            import tiktoken
        except ImportError:
            sys.exit("the scoreboard counts with a real tokenizer: pip install tiktoken")
        _enc = tiktoken.get_encoding("o200k_base")
    return len(_enc.encode(text, disallowed_special=()))


# ---------------------------------------------------------------------------
# The measuring program
# ---------------------------------------------------------------------------

TARGETS = {"x64": "x86_64-unknown-linux-musl", "arm64": "aarch64-unknown-linux-musl",
           "arm": "armv7-unknown-linux-musleabihf"}


def driver(work, linux=None):
    """drive.rs, built once per source: for this machine, or as one static file for a container."""
    src = os.path.join(HERE, "drive.rs")
    name = f"drive-{linux or 'here'}-{sha(src)[:10]}" + (".exe" if NT and not linux else "")
    out = os.path.join(work, "bin", name)
    if not os.path.exists(out):
        os.makedirs(os.path.dirname(out), exist_ok=True)
        cmd = ["rustc", "--edition", "2021", "-O", "-C", "panic=abort", "-C", "strip=symbols", "-o", out, src]
        if linux:
            cmd[1:1] = ["--target", TARGETS[linux], "-C", "linker=rust-lld", "-C", "linker-flavor=ld.lld"]
        r = subprocess.run(cmd, capture_output=True, text=True, cwd=work)
        if r.returncode:
            hint = f"\n(rustup target add {TARGETS[linux]})" if linux else ""
            sys.exit(f"building drive.rs failed:\n{r.stderr[-2000:]}{hint}")
    return out


class Driver:
    """A running drive.rs, on this machine or in a container."""

    def __init__(self, argv, env=None):
        self.p = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env,
                                  text=True, encoding="utf-8", errors="replace", bufsize=1)

    def do(self, *fields):
        """One command and its answers. An answer that is an error is raised."""
        try:
            self.p.stdin.write("\t".join("" if f is None else str(f) for f in fields) + "\n")
            self.p.stdin.flush()
        except OSError:
            raise Gone(self.p.poll())
        out = []
        for line in self.p.stdout:
            o = json.loads(line)
            if "done" in o:
                return out
            if set(o) == {"error"}:
                raise RuntimeError(o["error"])
            out.append(o)
        raise Gone(self.p.wait())

    def close(self):
        with contextlib.suppress(Exception):
            self.p.stdin.write("quit\n")
            self.p.stdin.flush()
            self.p.stdin.close()
        try:
            self.p.wait(20)
        except subprocess.TimeoutExpired:
            self.p.kill()


class Gone(Exception):
    """The measuring program itself ended: in a container, usually killed for memory."""


# ---------------------------------------------------------------------------
# A place for one binary
# ---------------------------------------------------------------------------

class Listener:
    """A port that answers nothing and counts who called: where every address crag is configured
    with points, so an attempt to reach the network is seen and goes nowhere."""

    def __init__(self):
        self.s = socket.socket()
        self.s.bind(("127.0.0.1", 0))
        self.s.listen(64)
        self.port, self.calls = self.s.getsockname()[1], 0
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self):
        while True:
            try:
                c, _ = self.s.accept()
            except OSError:
                return
            self.calls += 1
            c.close()


def free_port():
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            p = s.getsockname()[1]
        if p != LIVE_PORT:
            return p


# What of this shell's environment would change what crag does.
OURS = re.compile(r"^(CRAG|CLAUDE|CODEX|XDG_|HF_|ANTHROPIC|OPENAI|DO_NOT_TRACK$|CI$|GITHUB_)", re.I)


class Place:
    """One binary with a home, ledger and port of its own under the work folder."""

    def __init__(self, work, exe, name, models):
        self.work = work
        self.dir = os.path.join(work, "runs", name)
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir)
        # A copy at a path nothing else runs from: whatever is running from it is this run's.
        self.exe = os.path.join(self.dir, os.path.basename(exe))
        shutil.copy2(exe, self.exe)
        self.home = os.path.join(self.dir, "home")
        os.makedirs(os.path.join(self.home, ".crag"))
        os.makedirs(os.path.join(self.dir, "tmp"))
        self.models = models
        self.net = Listener()
        self.port = free_port()
        self.db = None
        self.lists = 0
        self.errlog = os.path.join(self.dir, "service.log")
        self.d = None

    def env(self):
        dead = f"http://127.0.0.1:{self.net.port}"
        e = {k: v for k, v in os.environ.items() if not OURS.match(k)}
        e.update(HOME=self.home, USERPROFILE=self.home, CRAG_MODELS=self.models or "", CRAG_CAPTURES=os.path.join(self.dir, "captures"),
                 TMP=os.path.join(self.dir, "tmp"), TEMP=os.path.join(self.dir, "tmp"), TMPDIR=os.path.join(self.dir, "tmp"),
                 DO_NOT_TRACK="1", CRAG_TELEMETRY_URL=dead, CRAG_API_URL=dead, HF_ENDPOINT=dead,
                 HTTP_PROXY=dead, HTTPS_PROXY=dead, ALL_PROXY=dead, NO_PROXY="127.0.0.1,localhost")
        if self.db:
            e["CRAG_DB"] = self.db
        return e

    def use(self, ledger, name="engine", take=False):
        """Stand on a fresh copy of `ledger` (or on nothing yet, when None); on the file itself,
        moved here, when `take`."""
        self.close()
        d = os.path.join(self.dir, "ledger-" + name)
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        self.db = slash(os.path.join(d, "engine.db"))
        if ledger:
            (os.replace if take else shutil.copy)(ledger, self.db)
        self.d = Driver([driver(self.work)], self.env())
        self.d.do("prog", self.exe)
        self.d.do("log", self.errlog)
        return self

    def start(self, wait=180):
        """Start its service, if it has one. The seconds it took to answer, or None."""
        r = self.d.do("start", self.port, wait * 1000, "daemon", "--db", self.db, "--roots", self.roots,
                      "--port", self.port)[0]
        return r.get("ready_ms")

    def stop(self):
        if self.d:
            self.d.do("stop")

    def close(self):
        if self.d:
            self.d.close()
            self.d = None

    def forget(self):
        """Close, and delete the copies this place made."""
        self.close()
        shutil.rmtree(self.dir, ignore_errors=True)

    @property
    def roots(self):
        return slash(os.path.join(self.work, "roots.toml"))

    # -- what a harness runs ------------------------------------------------

    def hook_line(self, moment, payload, env=""):
        """One run of `crag hook <moment>` with `payload`, as a line of a list."""
        self.lists += 1
        p = write(os.path.join(self.dir, "in", f"{self.lists}.json"), json.dumps(payload))
        return "\t".join([p, env, "hook", moment, "--harness", "claude-code", "--db", self.db, "--roots", self.roots,
                          "--url", f"http://127.0.0.1:{self.port}"])

    def nothing_line(self):
        self.lists += 1
        return "\t".join([write(os.path.join(self.dir, "in", f"{self.lists}.json"), "{}"), "", "@nothing"])

    def talk_line(self, asks, env=""):
        """One `crag mcp` conversation: the handshake every client makes, then `asks`."""
        self.lists += 1
        lines = [HELLO, INITIALIZED] + asks
        p = write(os.path.join(self.dir, "in", f"{self.lists}.jsonl"), "\n".join(map(json.dumps, lines)) + "\n")
        return "\t".join([p, env, "mcp", "--url", f"http://127.0.0.1:{self.port}"])

    def go(self, how, lines, at_once=1, gap=0, give_up=60):
        if not lines:
            return []
        self.lists += 1
        lst = write(os.path.join(self.dir, "in", f"{self.lists}.list"), "\n".join(lines) + "\n")
        return self.d.do(how, at_once, gap, give_up * 1000, lst)

    def procs(self):
        """What is running from this binary now, as one sum; None for nothing."""
        ps = self.d.do("procs")
        if not ps:
            return None
        return {k: sum(p[k] for p in ps) for k in ps[0] if k != "pid"} | {"processes": len(ps)}

    def degraded(self):
        """How many recalls the service itself said it answered without its model."""
        try:
            return open(self.errlog, encoding="utf-8", errors="replace").read().count("recall degraded")
        except OSError:
            return 0


HELLO = {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "claude-code", "version": "2"}}}
INITIALIZED = {"jsonrpc": "2.0", "method": "notifications/initialized"}


def call(n, tool, args):
    return {"jsonrpc": "2.0", "id": n, "method": "tools/call", "params": {"name": tool, "arguments": args}}


def reply_text(line):
    """What one MCP reply puts in front of the model."""
    try:
        r = json.loads(line)["result"]
        return "\n".join(c.get("text", "") for c in r.get("content", []))
    except (ValueError, KeyError, TypeError):
        return ""


def prompt_payload(session, cwd, text):
    return {"session_id": session, "transcript_path": "", "cwd": cwd, "permission_mode": "default",
            "hook_event_name": "UserPromptSubmit", "prompt": text}


def tool_payload(session, cwd, tool, inp, output=None):
    p = {"session_id": session, "transcript_path": "", "cwd": cwd, "permission_mode": "default",
         "hook_event_name": "PreToolUse" if output is None else "PostToolUse", "tool_name": tool, "tool_input": inp}
    if output is not None:
        p["tool_response"] = output
    return p


def reply_payload(session, cwd, text):
    return {"session_id": session, "transcript_path": "", "cwd": cwd, "permission_mode": "default",
            "hook_event_name": "Stop", "stop_hook_active": False, "last_assistant_message": text}


# ---------------------------------------------------------------------------
# What crag delivered
# ---------------------------------------------------------------------------

def context(out):
    """The text a hook's output adds to the model's context, out of the envelope a harness reads."""
    out = (out or "").strip()
    if out.startswith("{"):
        try:
            j = json.loads(out)
        except ValueError:
            return out
        return ((j.get("hookSpecificOutput") or {}).get("additionalContext") or j.get("additionalContext")
                or j.get("additional_context") or "")
    return out


def delivered(text):
    """The notes a block puts in front of the agent, best first: `shown`, each with words of its
    own (an entry opens with `#N` at the start of its line), and `named`, by number only (a `#N`
    further along such a line). A number inside an entry, indented, is another note's mention.

    This is the one place that knows how crag writes a note down. A new wording that keeps `#N`
    first on the line needs no change here.
    """
    shown, named = [], []
    for line in text.splitlines():
        if line.startswith((" ", "\t", "<")) or line.startswith("Whole notes"):
            continue
        m = re.match(r"#(\d+)\b", line)
        if m:
            shown.append(int(m.group(1)))
        elif "source_id" not in line:
            named += [int(x) for x in re.findall(r"#(\d+)\b", line)]
    shown = list(dict.fromkeys(shown))
    return shown, [n for n in dict.fromkeys(named) if n not in shown]


def passages(text):
    """How many dated quotes of other sessions a block carries: `[2026-11-20] ...` or `[20 Nov] ...`."""
    return len(re.findall(r"^\[(?:\d{4}-\d\d-\d\d|\d{1,2} [A-Z][a-z]{2}(?: \d{4})?)\] ", text, re.M))


FAILED = re.compile(r"^crag: (.*hook failed|daemon down)")


# ---------------------------------------------------------------------------
# The ledger, copied and wound back. This is the one part that knows the
# tables, and it only ever touches copies in the format every crag can open.
# ---------------------------------------------------------------------------

def copy_ledger(src, dst):
    """A consistent copy through SQLite's backup, the source opened read-only."""
    os.makedirs(os.path.dirname(os.path.abspath(dst)), exist_ok=True)
    s = sqlite3.connect(f"file:{slash(src)}?mode=ro", uri=True)
    d = sqlite3.connect(dst)
    s.backup(d)
    d.close()
    s.close()


def scratch(path):
    """A copy opened to be worked on: one plain file at any moment, and no waiting for the disk."""
    db = sqlite3.connect(path)
    db.execute("PRAGMA journal_mode=DELETE")
    db.execute("PRAGMA synchronous=OFF")
    return db


def tables(db):
    return {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}


def packed(path):
    """Whether a ledger keeps what was seen where only crag reads it."""
    db = sqlite3.connect(f"file:{slash(path)}?mode=ro", uri=True)
    try:
        return "seen_block" in tables(db) and db.execute("SELECT 1 FROM seen_block LIMIT 1").fetchone() is not None
    finally:
        db.close()


def quiet(db):
    """Take out of a copy what would reach a network: the servers its shared memories sync with."""
    for t in ("core_remotes",):
        if t in tables(db):
            db.execute(f"DELETE FROM {t}")


def lighten(db):
    """Drop what no hook reads, so hundreds of copies are quick to make: tool output kept for the
    explicit search, and two tables of an engine crag no longer has."""
    have = tables(db)
    for t in ("check_results", "statement_reasons"):
        if t in have:
            db.execute(f"DELETE FROM {t}")
    db.execute("DELETE FROM observations WHERE seen = 'tool'")
    db.execute("INSERT INTO observations_fts(observations_fts) VALUES('rebuild')")
    db.commit()
    db.execute("VACUUM")


def drop(db, table, where, args):
    """Delete rows and their entries in the full-text index beside them, which is not told."""
    have = tables(db)
    if table not in have:
        return
    if f"{table}_fts" in have and table in ("observations", "passages"):
        cols = "subject, text" if table == "observations" else "text"
        db.execute(f"INSERT INTO {table}_fts({table}_fts, rowid, {cols}) SELECT 'delete', id, {cols} FROM {table} WHERE {where}", args)
    db.execute(f"DELETE FROM {table} WHERE {where}", args)


# What a part of `seen_part` holds of each of its rows (0) or passages (1), and how it begins: a
# number, then when it was seen, in seconds. A passage was said when its last turn was.
FACTS = {0: 19, 1: 14}


def blot(db, gone):
    """Take what was seen out of the index of a crag that packs it, where `gone(at, session)` says so:
    `at` in seconds, `session` as [`numbered`]. A place whose facts are empty holds nothing: it is found
    by nobody, and its text, which stays in its block, is read by nobody. A passage that began
    earlier and went on goes whole."""
    have = tables(db)
    if "seen_part" not in have:
        return
    for row, session, doc in db.execute("SELECT row, session, doc FROM seen_new WHERE length(doc) >= 8").fetchall():
        if gone(struct.unpack_from("<I", doc, 4)[0], session):
            db.execute("DELETE FROM seen_new WHERE row = ?", (row,))
    for part, said, facts, who in db.execute("SELECT id, said, facts, who FROM seen_part WHERE rows > 0").fetchall():
        size, left, whose = FACTS[said], bytearray(facts), iter(sessions_of(who))
        for i in range(0, len(left), size):
            number, at = struct.unpack_from("<II", left, i)
            session = next(whose) if said else struct.unpack_from("<I", left, i + 8)[0]
            if number and gone(at, session):
                left[i:i + size] = bytes(size)
        if left != facts:
            db.execute("UPDATE seen_part SET facts = ? WHERE id = ?", (bytes(left), part))


def sessions_of(who):
    """The session of each passage of a part, in order: four bytes, before its turns and their length."""
    at = 0
    while at < len(who):
        yield struct.unpack_from("<I", who, at)[0]
        at, long, shift = at + 4, 0, 0
        while True:
            b, at = who[at], at + 1
            long |= (b & 0x7f) << shift
            shift += 7
            if b < 0x80:
                break
        at += long


def numbered(session):
    """A session's name as the index has it (FNV-1a)."""
    h = 0x811c9dc5
    for b in session.encode():
        h = (h ^ b) * 0x01000193 & 0xffffffff
    return max(h, 1)


def rewind(db, ts):
    """The ledger as it stood at `ts`: later notes gone, later replacements undone, later record
    gone (the rules of bench/ab/deliver.py)."""
    have = tables(db)
    # Whoever still writes to it, a bridge after its reply or `crag tidy`, comes first.
    if not db.in_transaction:
        db.execute("BEGIN IMMEDIATE")
    gone = "(SELECT id FROM temp.gone)"
    db.execute("CREATE TEMP TABLE IF NOT EXISTS gone (id INTEGER PRIMARY KEY)")
    db.execute("DELETE FROM temp.gone")
    db.execute("INSERT INTO temp.gone SELECT id FROM insights WHERE coalesce(created_at,'9999') >= ?", (ts,))
    db.execute(f"UPDATE insights SET status='active', superseded_by=NULL, superseded_at=NULL "
               f"WHERE superseded_by IN {gone} AND status='superseded'")
    for t, c in [("note_refs", "note_id"), ("note_refs", "ref_id"), ("note_sentences", "note_id"), ("note_files", "note_id"),
                 ("source_embeddings", "source_id"), ("note_edits", "note_id"), ("notes_shown", "note_id"), ("notes_shown_in", "note_id")]:
        if t in have:
            db.execute(f"DELETE FROM {t} WHERE {c} IN {gone}")
    db.execute(f"DELETE FROM insights WHERE id IN {gone}")
    for t, c in [("observations", "seen_at"), ("passages", "last_at"), ("tool_calls", "at"), ("working_set", "touched_at"),
                 ("session_meta", "started_at"), ("notes_shown", "shown_at"), ("notes_shown_in", "shown_at"),
                 ("save_attempts", "at"), ("sessions_answered", "answered_at"), ("note_refs", "declared_at")]:
        drop(db, t, f"{c} >= ?", (ts,))
    db.execute("UPDATE session_meta SET last_seen_at=? WHERE last_seen_at >= ?", (ts, ts))
    then = int(datetime.datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp())
    blot(db, lambda at, _: at >= then)
    db.commit()


def without(db, session):
    """The ledger without the record of one session: it is about to be lived again under another
    name, and must not meet itself."""
    for t in ("observations", "passages", "tool_calls", "working_set", "notes_shown"):
        drop(db, t, "session_id = ?", (session,))
    its = numbered(session)
    blot(db, lambda _, whose: whose == its)
    db.execute("DELETE FROM session_meta WHERE session_uuid = ?", (session,))
    db.commit()


class Folders:
    """A folder to stand in for each project of the ledger. Each is an empty git repository made
    here, so what crag resolves does not depend on this machine's checkouts, and a container gets
    the same ones."""

    def __init__(self, work, ledger):
        self.root = os.path.join(work, "at")
        db = sqlite3.connect(f"file:{slash(ledger)}?mode=ro", uri=True)
        known = [r[0] for r in db.execute(
            "SELECT DISTINCT project FROM insights WHERE coalesce(project,'') != '' UNION "
            "SELECT DISTINCT project FROM session_meta WHERE coalesce(project,'') != ''")]
        self.by_folder = {}
        for folder, project, _ in db.execute(
                "SELECT folder, project, count(*) n FROM observations WHERE project IS NOT NULL GROUP BY 1, 2 ORDER BY n"):
            self.by_folder[folder.lower()] = project
        for cwd, project in db.execute("SELECT cwd, project FROM session_meta WHERE project IS NOT NULL AND cwd IS NOT NULL"):
            self.by_folder.setdefault(cwd.replace("\\", "/").rstrip("/").lower(), project)
        self.busiest = db.execute("SELECT project FROM insights WHERE origin='ledger' AND project IS NOT NULL "
                                  "GROUP BY 1 ORDER BY count(*) DESC LIMIT 1").fetchone()
        self.busiest = self.busiest[0] if self.busiest else "somewhere"
        db.close()
        self.dirs = {}
        for p in known:
            self.of(p)
        self.save()

    def of(self, project):
        """The folder for `project`, made on first use."""
        if project not in self.dirs:
            name = re.sub(r"[^a-z0-9]+", "-", project.lower()).strip("-") or "x"
            d = os.path.join(self.root, name)
            write(os.path.join(d, ".git", "HEAD"), "ref: refs/heads/main\n")
            write(os.path.join(d, ".git", "config"), "[core]\n\trepositoryformatversion = 0\n\tbare = false\n")
            for sub in ("objects", "refs/heads"):
                os.makedirs(os.path.join(d, ".git", sub), exist_ok=True)
            self.dirs[project] = slash(d)
        return self.dirs[project]

    def save(self, at=None, path=None):
        """The `[roots]` file that tells crag which folder is which project."""
        rows = ["[roots]"] + [f'"{p}" = "{(at + "/" + os.path.basename(d)) if at else d}"' for p, d in sorted(self.dirs.items())]
        return write(path or os.path.join(os.path.dirname(self.root), "roots.toml"), "\n".join(rows) + "\n")

    def project_at(self, cwd):
        """The project the ledger recorded for a folder of this machine."""
        c = cwd.replace("\\", "/").rstrip("/").lower()
        while c:
            if c in self.by_folder:
                return self.by_folder[c]
            if "/" not in c:
                break
            c = c.rsplit("/", 1)[0]
        return None


def work_dir(given):
    d = given or os.path.join(tempfile.gettempdir(), "crag-perf")
    os.makedirs(d, exist_ok=True)
    top = subprocess.run(["git", "-C", d, "rev-parse", "--show-toplevel"], capture_output=True, text=True).stdout.strip()
    if top:
        sys.exit(f"{d} is inside the repository {top}: the work folder holds private text, give one outside with --work")
    return os.path.abspath(d)
