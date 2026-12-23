"""What the transcripts themselves hold of the files: every version of a file a past session read, wrote or edited, with its time.

  python -I cc/recorded.py       read every transcript up to the last return, once, into <out>/recorded.db

Claude Code keeps more in its transcript than the events of ../events.py: the whole file a Read gave, the file before each edit and the
edit, what a Write wrote, and the backups it made before editing (~/.claude/file-history). From these, and from files that still lie on
the disk unchanged since before the moment, world.py puts back work that was not committed, files git never knew, and the other folders
the sessions had open. The owner's files are only read."""
import glob, json, os, re, sqlite3, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import epoch, say, settings, slash

# Never put back, never copied: what these hold is not needed to pick up work, and it stays where it is.
SECRET = re.compile(r"(^|/)(\.env($|\.(?!example|sample|template))|[^/]*(token|credential|secret|password|passwd|\.pem$|\.key$|\.pfx$|\.p12$|\.keystore$|id_rsa|id_ed25519)[^/]*$|\.netrc|\.npmrc|\.git-credentials|\.ssh/|\.aws/|\.kube/)", re.I)
SOURCE = re.compile(r"\.(java|kt|ts|tsx|js|jsx|mjs|py|rs|go|sql|html|css|md|vue|svelte|sh|ps1)$", re.I)


def is_secret(path):
    """By its name. A source file about tokens is source, not a token."""
    m = SECRET.search(slash(path))
    return bool(m) and not (SOURCE.search(path) and not re.search(r"(^|/)\.(ssh|aws|kube)/", slash(path)))


def versions(record):
    """[(path, content, is it the whole file, did this call write it)] of one line of a transcript: what was there before an edit, then
    what it left."""
    t = record.get("toolUseResult")
    if not isinstance(t, dict):
        return []
    f = t.get("file")
    if isinstance(f, dict) and isinstance(f.get("content"), str) and f.get("filePath"):
        return [(f["filePath"], f["content"], (f.get("startLine") or 1) == 1 and f.get("numLines") == f.get("totalLines"), False)]
    p, was = t.get("filePath"), t.get("originalFile")
    before = [(p, was, True, False)] if p and isinstance(was, str) and was else []
    if p and "oldString" in t:
        old, new = t["oldString"], t.get("newString") or ""
        if isinstance(was, str) and (old in was if old else True):
            return before + [(p, was.replace(old, new) if t.get("replaceAll") else was.replace(old, new, 1) if old else new, True, True)]
        return before + [(p, "", False, True)]
    return before + [(p, t["content"], True, True)] if p and isinstance(t.get("content"), str) else []


def commands(record):
    """The shell commands an assistant message sent."""
    c = (record.get("message") or {}).get("content")
    return [str((b.get("input") or {}).get("command") or "") for b in c if isinstance(b, dict) and b.get("type") == "tool_use" and b.get("name") in ("Bash", "PowerShell")] if isinstance(c, list) else []


def read_all(files, until, db, backups=""):
    db.executescript("CREATE TABLE IF NOT EXISTS v (path TEXT, low TEXT, at REAL, whole INTEGER, content TEXT, wrote INTEGER); CREATE TABLE IF NOT EXISTS c (at REAL, session TEXT, cwd TEXT, command TEXT, output TEXT);"
                     "CREATE INDEX IF NOT EXISTS vi ON v(low, at)")
    done = set()
    for path in files:
        session = os.path.basename(path)[:-6]
        waiting = {}
        for l in open(path, encoding="utf-8", errors="replace"):
            try:
                r = json.loads(l)
            except ValueError:
                continue
            if r.get("type") == "file-history-snapshot":
                for p, b in ((r.get("snapshot") or {}).get("trackedFileBackups") or {}).items():
                    f = os.path.join(backups, session, b.get("backupFileName") or "?")
                    at = b.get("backupTime")
                    if at and epoch(at) < until and f not in done and os.path.isfile(f):
                        done.add(f)
                        p = p if os.path.isabs(p) else os.path.join(r.get("cwd") or "", p)
                        if os.path.isabs(p):
                            put(db, p, epoch(at), True, open(f, encoding="utf-8", errors="replace").read())
                continue
            if not r.get("timestamp") or epoch(r["timestamp"]) >= until:
                continue
            at = epoch(r["timestamp"])
            for p, content, whole, wrote in versions(r):
                if os.path.isabs(p):
                    put(db, p, at - (0 if wrote else 0.001), whole, content, wrote)
            m = r.get("message") or {}
            for b in m.get("content") if isinstance(m.get("content"), list) else []:
                if isinstance(b, dict) and b.get("type") == "tool_use" and b.get("name") in ("Bash", "PowerShell"):
                    waiting[b["id"]] = (at, session, slash(r.get("cwd") or ""), str((b.get("input") or {}).get("command") or ""))
                if isinstance(b, dict) and b.get("type") == "tool_result" and b.get("tool_use_id") in waiting:
                    c = b.get("content")
                    said = c if isinstance(c, str) else "\n".join(x.get("text", "") for x in c or [] if isinstance(x, dict))
                    db.execute("INSERT INTO c VALUES (?,?,?,?,?)", (*waiting.pop(b["tool_use_id"]), said[:6000]))
    db.commit()


def put(db, path, at, whole, content, wrote=False):
    p = slash(os.path.normpath(path))
    if not is_secret(p) and len(content) < 3_000_000 and "\x00" not in content:
        db.execute("INSERT INTO v VALUES (?,?,?,?,?,?)", (p, p.lower(), at, int(whole), content, int(wrote)))


def latest(db, at):
    """{lowered path: (path, time, content or None)}: the last whole version of every file before `at`. None when a later part of it was
    seen that no version explains, or no whole version was."""
    out = {}
    for path, low, t, whole, content in db.execute("SELECT path, low, at, whole, content FROM v WHERE at < ? ORDER BY at", (at,)):
        if whole:
            out[low] = (path, t, content)
        elif low not in out:
            out[low] = (path, t, None)
        elif out[low][2] is not None and content.replace("\r\n", "\n") not in out[low][2].replace("\r\n", "\n"):
            out[low] = (path, t, None)  # it had changed since, in a way that was not recorded
    return out


MOVES = re.compile(r"\bgit\b.*\b(checkout|switch|pull|merge|rebase|reset|restore|worktree add|stash|clean|rm|mv)\b")


def written_since(db, path, at, t):
    """Could this file have come to be, or to be so, between `at` and `t`? True when a session wrote it, a shell command named it, or git was
    told to change what is checked out."""
    if db.execute("SELECT 1 FROM v WHERE low=? AND at>? AND at<? AND wrote=1", (slash(path).lower(), at, t)).fetchone():
        return True
    ran = [c for c, in db.execute("SELECT command FROM c WHERE at>? AND at<=?", (at, t))]
    return any(os.path.basename(path) in c or MOVES.search(c) for c in ran)


def seen_after(db, at, hours=6):
    """{lowered path: (path, time, content)} of files a session saw soon after `at`, with nothing in between that could have changed them:
    so they stood at that moment. What they hold is of then, only the look is later."""
    out, done = {}, set()
    for path, low, t, whole, content, wrote in db.execute("SELECT path, low, at, whole, content, wrote FROM v WHERE at>=? AND at<? ORDER BY at", (at, at + 3600 * hours)):
        if low not in done:
            if whole or wrote:
                done.add(low)
            if whole and not wrote and not written_since(db, path, at, t):
                out[low] = (path, at - 1, content)
    return out


def main():
    cfg = settings()
    path = cfg["out"] + "/recorded.db"
    if os.path.exists(path):
        os.remove(path)
    until = epoch(cfg["run"]["until"] + "T00:00:00Z") if cfg["run"]["until"] else 9e12
    home = os.path.expanduser("~/.claude")
    files = sorted(glob.glob(home + "/projects/*/*.jsonl") + glob.glob(home + "/projects/*/*/subagents/**/*.jsonl", recursive=True))
    db = sqlite3.connect(path)
    read_all(files, until, db, home + "/file-history")
    say(f"{len(files)} transcripts;", *db.execute("SELECT count(*), count(DISTINCT low), sum(whole) FROM v").fetchone(), "versions, files, whole;", db.execute("SELECT count(*) FROM c").fetchone()[0], "commands")


if __name__ == "__main__":
    main()
