"""The background service of an older crag is gone after this crag's first run.

Installs an older crag the way its users did, service and all, puts this one in
its place the way the installers do, and runs it once. Then no registration, no
daemon and no open port may be left, and the note saved before is still there.

    python old_service.py <older crag> <this crag> [login|hook|tidy|daemon]

What runs first: the service itself, as at the next login (the default), or that
command. For a machine that is thrown away afterwards: it refuses any other,
since the service it ends would be somebody's memory. Standard library only.
"""

import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

WINDOWS, MAC = os.name == "nt", sys.platform == "darwin"
HOME = Path.home()
BIN = HOME / ".crag" / "bin" / ("crag.exe" if WINDOWS else "crag")
DB = HOME / ".crag" / "engine.db"
LABEL = "sh.crag.daemon"
PLIST = HOME / "Library" / "LaunchAgents" / f"{LABEL}.plist"
UNITS = HOME / ".config" / "systemd" / "user"
UNIT = UNITS / "crag.service"
WANTED = UNITS / "default.target.wants" / "crag.service"
NOTE = "the kettle in the lab listens on port 5433"


def run(*args, **kw):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=180, **kw)
    print(f"$ {' '.join(map(str, args))}  -> exit {r.returncode}", flush=True)
    for said in (r.stdout, r.stderr):
        if said.strip():
            print(said.rstrip()[-1500:], flush=True)
    return r


def quiet(*args):
    r = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return r.returncode == 0, r.stdout


def left():
    """What there still is of the older crag's service, in words."""
    out = []
    if WINDOWS:
        if quiet("schtasks", "/Query", "/TN", "crag")[0]:
            out.append("the task")
        ask = "Get-CimInstance Win32_Process -Filter \"Name like 'crag%'\" | ForEach-Object CommandLine"
        lines = quiet("powershell", "-NoProfile", "-Command", ask)[1].splitlines()
    else:
        lines = quiet("ps", "-axww", "-o", "command=")[1].splitlines()
    if MAC:
        if PLIST.exists():
            out.append("the agent's file")
        if quiet("launchctl", "list", LABEL)[0]:
            out.append("the agent")
    elif not WINDOWS:
        out += [str(f) for f in (UNIT, WANTED) if f.exists() or f.is_symlink()]
        if quiet("systemctl", "--user", "is-active", "crag")[0]:
            out.append("the unit")
    out += [f"running: {line}" for line in lines if "crag" in line and " daemon" in line and "old_service" not in line]
    try:
        socket.create_connection(("127.0.0.1", 8786), timeout=3).close()
        out.append("port 8786")
    except OSError:
        pass
    return out


def wait(what, is_so, seconds=90):
    until = time.time() + seconds
    while not is_so():
        if time.time() > until:
            print(f"FAIL: {what}. Left: {left()}", flush=True)
            sys.exit(1)
        time.sleep(0.5)
    print(f"ok: {what}", flush=True)


def put(program):
    """Beside the old one, then over it: that may be running."""
    BIN.parent.mkdir(parents=True, exist_ok=True)
    if BIN.exists():
        BIN.rename(BIN.with_name(f"{BIN.name}.old-{int(time.time() * 1000)}"))
    shutil.copy2(program, BIN)


def save():
    """A note through the older crag's MCP server."""
    calls = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                                                    "clientInfo": {"name": "check", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/call", "params": {"name": "save", "arguments": {
            "story": NOTE, "headline": "where the kettle listens", "subject": "lab.kettle"}}},
    ]
    lines = "".join(json.dumps({"jsonrpc": "2.0", **c}) + "\n" for c in calls)
    if "Saved" not in run(BIN, "mcp", input=lines).stdout:
        sys.exit("FAIL: the older crag did not save")


def first_run(how):
    if how == "hook":
        said = {"session_id": "s", "cwd": str(HOME), "hook_event_name": "UserPromptSubmit", "prompt": "where is the kettle"}
        run(BIN, "hook", "prompt", "--harness", "claude-code", input=json.dumps(said))
    elif how != "login":
        run(BIN, how)
    elif WINDOWS:
        run("schtasks", "/End", "/TN", "crag")
        run("schtasks", "/Run", "/TN", "crag")
    elif MAC:
        run("launchctl", "kickstart", "-k", f"gui/{os.getuid()}/{LABEL}")
    else:
        run("systemctl", "--user", "restart", "crag")


def main():
    older, this = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
    how = sys.argv[3] if len(sys.argv) > 3 else "login"
    if os.environ.get("CI") != "true" or left() or DB.exists():
        sys.exit("only on a CI machine that has no crag")
    if not WINDOWS and not MAC and "XDG_RUNTIME_DIR" not in os.environ:
        os.environ["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
        run("sudo", "loginctl", "enable-linger", str(os.getuid()))
    put(older)
    run(BIN, "init", "--telemetry", "off")
    had = left()
    print(f"the older crag keeps: {had}", flush=True)
    if not any(k in ("the task", "the agent", "the unit") for k in had):
        sys.exit("FAIL: the older crag registered no service here, so there is nothing to check")
    save()
    put(this)
    first_run(how)
    wait(f"after {how} nothing is left of the service", lambda: not left())
    time.sleep(5)
    wait("and nothing comes back", lambda: not left(), 1)
    with sqlite3.connect(DB) as ledger:
        kept = ledger.execute("SELECT COUNT(*) FROM insights WHERE content LIKE ?", (f"%{NOTE}%",)).fetchone()[0]
    if kept != 1:
        sys.exit(f"FAIL: the note is there {kept} times")
    print("ok: the note is still there", flush=True)


main()
