"""The harness's own hook inside a test session. Two jobs, the same in every arm:

  mark    every event leaves a file, <marks>/<event>, holding what the program sent: this is how the harness knows
          the session is up, the prompt arrived as typed, the turn ended, a question is on screen
  guard   before every tool call: files and git history of this return's folder, and the memory's own tools; nothing
          else. After the call limit, one line asks for the answer. If anything here goes wrong the call is refused.
Each call also leaves two small files in <marks>/calls, one when it starts and one when it ends, with its name and time: so the
harness knows which calls were refused, how long the memory's own took, and what was still running when a session hung. The call limit
is for one message of the operator: it begins again with the next.

Usage in the settings of a session: gate.py mark|guard <marks folder> <folder of the return> <call limit> <memory tool prefixes> [--read=<another folder or file that may be read> ...] [--not=<a folder that may not> ...]"""
import json, os, re, sys, time, uuid

READ_GIT = {"log", "show", "diff", "status", "blame", "shortlog", "ls-files", "ls-tree", "rev-parse", "describe", "cat-file", "grep", "branch", "tag", "stash", "rev-list", "name-rev"}
# Anything that writes, starts a program or leaves the folder; and --batch*, which reads names from a pipe or lists every object there is.
WRITES = re.compile(r"^(--batch|-O|--output|--open-files-in-pager|--ext-diff|--textconv|--no-index|--exec|-c$|--git-dir|--work-tree|--upload-pack|-f$|--contents)")


def inside(path, root, cwd):
    if path.startswith(("~", "\\\\", "//")):
        return False
    if re.match(r"^/[a-zA-Z](/|$)", path) and os.name == "nt":
        path = path[1] + ":" + (path[2:] or "/")
    norm = lambda p: os.path.normcase(os.path.realpath(os.path.join(cwd, p)))
    p, r = norm(path), norm(root)
    return p == r or p.startswith(r.rstrip("\\/") + os.sep)


def git_ok(command, root, cwd):
    """One read-only git command, nothing chained, piped, redirected or expanded."""
    if re.search(r"[;&|<>`$\n\r\\(){}]", command):
        return False
    words = [a or b or c for a, b, c in re.findall(r"\"([^\"]*)\"|'([^']*)'|(\S+)", command)]
    if not words or words[0] != "git":
        return False
    words = words[1:]
    while words[:1] in (["-C"], ["--no-pager"]):
        if words[0] == "-C":
            if len(words) < 2 or not inside(words[1], root, cwd):
                return False
            words = words[2:]
        else:
            words = words[1:]
    if not words or words[0] not in READ_GIT or any(WRITES.match(w) for w in words[1:]):
        return False
    rest = words[1:]
    if words[0] == "stash" and rest[:1] not in (["list"], ["show"]):
        return False  # a bare `git stash` writes
    if words[0] in ("branch", "tag"):  # a name without --list makes one, even after -v
        flags = {w.split("=")[0] for w in rest if w.startswith("-")}
        if not flags <= {"-a", "-r", "-v", "-vv", "-l", "-n", "--list", "--all", "--show-current", "--contains", "--merged", "--no-merged", "--sort"}:
            return False
        if any(not w.startswith("-") for w in rest) and not flags & {"-l", "--list", "--contains", "--merged", "--no-merged"}:
            return False
    return all(inside(w, root, cwd) for w in words[1:] if re.match(r"^(/|~|[A-Za-z]:|\.\.)", w))


def put(tmp, to):
    """Put a finished file in its place. Windows refuses that while the harness reads the old one, or while the hook of a second call that
    ended at the same moment does the same: it voided one of the pilot's 91 sessions."""
    for left in range(40, -1, -1):
        try:
            return os.replace(tmp, to)
        except PermissionError:
            if not left:
                raise
            time.sleep(0.025)


def note(marks, **what):
    """One file a line: two hooks at once cannot spoil each other's."""
    os.makedirs(os.path.join(marks, "calls"), exist_ok=True)
    at = os.path.join(marks, "calls", f"{what['when']}-{uuid.uuid4().hex}")
    with open(at + ".tmp", "w", encoding="utf-8") as f:
        json.dump({"at": time.time(), **what}, f)
    os.replace(at + ".tmp", at + ".json")


def verdict(p, root, limit, prefixes, marks, notes="", closed=()):
    tool, given = p["tool_name"], p.get("tool_input") or {}
    folder = os.path.join(marks, "calls")
    since = os.path.getmtime(asked) if os.path.exists(asked := os.path.join(marks, "UserPromptSubmit")) else 0
    if sum(n.startswith("start-") and os.path.getmtime(os.path.join(folder, n)) >= since for n in os.listdir(folder) if n.endswith(".json")) > limit:
        return "No more tool calls in this session. Answer with what you have."
    if tool in ("Skill", "ToolSearch") or any(tool.startswith(x) for x in prefixes):
        return None
    if tool in ("Read", "Glob", "Grep"):
        where = [given[k] for k in ("file_path", "path") if given.get(k)]
        where += [given["pattern"]] if tool == "Glob" and re.search(r"^(/|~|[A-Za-z]:)|\.\.", given.get("pattern", "")) else []
        real = lambda w: (w if ".." in w else w.split("*")[0]) or "."
        if any(inside(real(w), c, p["cwd"]) or inside(c, real(w), p["cwd"]) for w in where or ["."] for c in closed):
            return "This cannot be opened from here."
        if all(any(inside((w if ".." in w else w.split("*")[0]) or ".", r, p["cwd"]) for r in (root, *([notes] if isinstance(notes, str) else notes)) if r) for w in where):
            return None
        return "This cannot be opened from here."
    if tool == "Bash" and git_ok(given.get("command", ""), root, p["cwd"]):
        return None
    return "This session is read-only: Read, Glob, Grep, and single read-only git commands (git log, show, diff, status, blame)."


def main():
    marks, root, limit = sys.argv[2], sys.argv[3], int(sys.argv[4])
    prefixes, notes = [a for a in sys.argv[5:] if not a.startswith(("--read=", "--not="))], [a[7:] for a in sys.argv[5:] if a.startswith("--read=")]
    raw = sys.stdin.buffer.read().decode("utf-8", "replace")
    p = json.loads(raw)
    event = p.get("hook_event_name") or "Status"  # the status line sends no event name
    tmp = os.path.join(marks, f"{event}.{os.getpid()}.tmp")
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump({"at": time.time(), **p}, f, ensure_ascii=False)
    put(tmp, os.path.join(marks, event))
    if event == "Status":
        print("test")
    if event in ("PostToolUse", "PostToolUseFailure"):
        note(marks, when="end", tool=p.get("tool_name"), id=p.get("tool_use_id"))
    if event == "PreToolUse":
        note(marks, when="start", tool=p["tool_name"], id=p.get("tool_use_id"))
        no = verdict(p, root, limit, prefixes, marks, notes, [a[6:] for a in sys.argv[5:] if a.startswith("--not=")])
        if no:
            note(marks, when="refused", tool=p["tool_name"], id=p.get("tool_use_id"))
            print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": no}}))


if __name__ == "__main__":
    try:
        main()
    except Exception as e:
        sys.stderr.write(f"refused: the guard failed ({type(e).__name__})")
        sys.exit(2 if sys.argv[1:2] != ["mark"] else 1)  # 2 refuses a call; on any other event it would hold up the turn
