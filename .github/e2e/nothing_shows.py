"""Nothing crag starts shows on the screen of whoever is at the computer.

The real program, used the way an agent uses it: hooks, the MCP bridge, the npm package, and
`crag tidy`, which a hook starts by itself and which has git list the pages of a repository.

  - Windows: no window opens, whether the agent has a console without a window or none at
    all, as an app has none.
  - Linux and macOS: crag is started from a terminal, and nothing is written to it.

First something is shown on purpose. A computer where that is not seen proves nothing, and one
where somebody opens a terminal meanwhile proves the wrong thing.

    python nothing_shows.py <crag>

Standard library only. Takes some seconds.
"""

import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

from privacy import Folders, check, failed, git

NPM = Path(__file__).resolve().parents[2] / "npm" / "bin" / "crag.js"
PAGES = {
    "docs/lamp.md": "# The lamp of the ferry\n\nThe lamp of the ferry has the number 4711, and is lit at dusk.\n",
    "docs/rope.md": "# The rope of the anchor\n\nThe rope of the anchor has the number 2290, and is wet.\n",
    "docs/bell.md": "# The bell of the harbour\n\nThe bell of the harbour has the number 8034, and is old.\n",
}
WAITS = 120


def start(argv, c, said, flags):
    """Runs it to its end, as an agent does. What it printed."""
    p = subprocess.Popen(argv, env=c.env, cwd=c.at("app"), text=True, encoding="utf-8", creationflags=flags,
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    out, err = p.communicate(said, timeout=60)
    check(f"{' '.join(map(str, argv[1:3]))} ends well", p.returncode == 0, err)
    return out


def page_in(said):
    return said.partition("<crag-pages>")[2]


def used(crag, who, flags=0):
    """A session or two of an agent, in a repository crag has not seen."""
    c = Folders(crag, "shows", "app")
    for name, text in PAGES.items():
        file = c.root / "app" / name
        file.parent.mkdir(exist_ok=True)
        file.write_text(text, encoding="utf-8")
    git("init", "-q", at=c.root / "app")
    git("add", ".", at=c.root / "app")
    git("commit", "-q", "-m", "first", at=c.root / "app")
    # The last run in the background was long ago, so the first prompt starts one.
    os.utime(f"{c.db}-tidy", (0, 0))

    def hook(moment, session, before=(c.crag,), **more):
        body = {"session_id": session, "cwd": c.at("app"), **more}
        return start([*before, "hook", moment, "--harness", "claude-code", "--db", str(c.db)], c, json.dumps(body), flags)

    asks = "Which number does the lamp of the ferry have?"
    read = {"tool_name": "Read", "tool_input": {"file_path": c.at("app/docs/lamp.md")}}
    hook("prompt", "one", prompt=asks)
    hook("pre-tool", "one", **read)
    hook("post-tool", "one", **read, tool_response={"content": PAGES["docs/lamp.md"]})
    hook("reply", "one", last_assistant_message="It has the number 4711.")
    calls = [
        ("initialize", {"clientInfo": {"name": "claude-code"}, "capabilities": {}}),
        ("tools/call", {"name": "save", "arguments": {
            "story": "The oar is 12 feet long.", "headline": "the oar", "subject": "oar.length",
            "files": [c.at("app/docs/lamp.md")]}}),
        ("tools/call", {"name": "recall", "arguments": {"query": "how long is the oar"}}),
    ]
    said = "".join(json.dumps({"jsonrpc": "2.0", "id": n, "method": m, "params": p}) + "\n"
                   for n, (m, p) in enumerate(calls))
    check(f"{who}: a note is saved and found", "12 feet" in start([c.crag, "mcp"], c, said, flags).splitlines()[-1])

    # Only a run in the background reads pages, and it has git list them.
    until, n = time.monotonic() + WAITS, 0
    while not (paged := "4711" in page_in(hook("prompt", f"later-{n}", prompt=asks))) and time.monotonic() < until:
        n += 1
        time.sleep(1)
    check(f"{who}: the run in the background had git list the pages", paged)

    node = shutil.which("node")
    if node:
        # Where the package looks for the program, so that it downloads none.
        there = c.own / "bin" / ("crag.exe" if os.name == "nt" else "crag")
        there.parent.mkdir(exist_ok=True)
        shutil.copy2(c.crag, there)
        said = hook("prompt", "npm", before=(node, NPM), prompt=asks)
        check(f"{who}: the npm package runs it", "4711" in page_in(said), said)
    # What was started last has its time too.
    time.sleep(3)


class Windows:
    """The windows of terminals that open, whoever they are of: nobody else is to open one."""

    # The old one, and Windows Terminal's.
    OF_A_TERMINAL = ("ConsoleWindowClass", "CASCADIA_HOSTING_WINDOW_CLASS")

    def __init__(self):
        import ctypes
        from ctypes import wintypes as w

        self.user, self.text = ctypes.WinDLL("user32"), ctypes.create_unicode_buffer
        for call in (self.user.GetClassNameW, self.user.GetWindowTextW):
            call.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
        self.each = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)(self.window)
        self.there, self.now, self.seen, self.ends = None, set(), [], False
        self.thread = threading.Thread(target=self.look, daemon=True)
        self.thread.start()

    def look(self):
        while not self.ends:
            self.now = set()
            self.user.EnumWindows(self.each, 0)
            for handle in self.now - (self.now if self.there is None else self.there):
                title = self.text(200)
                self.user.GetWindowTextW(handle, title, 200)
                self.seen.append(title.value)
            self.there = self.now
            time.sleep(0.002)

    def window(self, handle, _):
        name = self.text(64)
        self.user.GetClassNameW(handle, name, 64)
        if name.value in self.OF_A_TERMINAL and self.user.IsWindowVisible(handle):
            self.now.add(handle)
        return True

    def takes(self):
        """Those that opened since the last time."""
        time.sleep(1)
        seen, self.seen = self.seen, []
        return seen


def on_windows(crag):
    watch = Windows()
    time.sleep(0.5)
    # As short as any: a program without a console that starts git as programs start each other.
    subprocess.run([sys.executable, "-c", "import subprocess; subprocess.run(['git', '--version'])"],
                   creationflags=subprocess.DETACHED_PROCESS)
    check("a window that opens is seen", watch.takes())
    for who, flags in (("an agent with a hidden console", subprocess.CREATE_NO_WINDOW),
                       ("an agent with none", subprocess.DETACHED_PROCESS)):
        used(crag, who, flags)
        seen = watch.takes()
        check(f"{who}: no window opens", not seen, seen)
    watch.ends = True
    watch.thread.join()


def in_a_terminal(crag):
    import pty

    report = os.dup(1)
    child, terminal = pty.fork()
    if child == 0:
        # Its terminal is the new one. What this script has to say goes where it always went.
        sys.stdout = open(report, "w", buffering=1, encoding="utf-8")
        code = 1
        try:
            subprocess.run(["sh", "-c", "echo on purpose > /dev/tty"], check=True)
            used(crag, "an agent in a terminal")
            code = bool(failed)
        finally:
            sys.stdout.flush()
            os._exit(code)
    os.close(report)
    shown = b""
    while True:
        try:
            some = os.read(terminal, 4096)
        except OSError:
            some = b""
        if not some:
            break
        shown += some
    _, status = os.waitpid(child, 0)
    check("everything above", status == 0)
    lines = shown.decode(errors="replace").splitlines()
    check("what is written to the terminal is seen", lines[:1] == ["on purpose"], lines)
    check("nothing else is", len(lines) == 1, lines[1:])


if __name__ == "__main__":
    program = str(Path(sys.argv[1]).resolve())
    if os.name == "nt" and not program.endswith(".exe"):
        # Windows starts it without, and copies nothing by half a name.
        program += ".exe"
    on_windows(program) if os.name == "nt" else in_a_terminal(program)
    print(f"\n{len(failed)} failed" if failed else "\nall well")
    sys.exit(bool(failed))
