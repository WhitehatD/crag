"""The normal, interactive Claude Code in a pseudo-terminal: started, read and typed into like a person would. Never -p.

Windows: pywinpty (ConPTY). Linux and macOS: ptyprocess. The screen is kept by pyte."""
import os, sys, threading, time

import pyte

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import end, tree

if os.name == "nt":
    from winpty import PtyProcess as Pty
else:
    from ptyprocess import PtyProcessUnicode as Pty

COLUMNS, ROWS = 140, 50
SPAWN = threading.Lock()


def consoles():
    """The console hosts this process has started and that still live."""
    if os.name != "nt":
        return {}
    import psutil
    out = {}
    for p in psutil.Process().children():
        try:
            if p.name().lower() == "conhost.exe":
                out[p.pid] = p
        except psutil.Error:
            pass
    return out


class Ended(Exception):
    """The program is gone, or did not do what was waited for. The text is the reason."""


class Terminal:
    def __init__(self, command, cwd, env):
        self.screen = pyte.Screen(COLUMNS, ROWS)
        self.stream, self.lock = pyte.Stream(self.screen), threading.Lock()
        self.changed = self.started = time.time()
        with SPAWN:  # one at a time, so that the console host that is new belongs to this session
            before = consoles()
            self.p = Pty.spawn(command, cwd=cwd, env={**env, "TERM": "xterm-256color"}, dimensions=(ROWS, COLUMNS))
            self.hosts = [p for pid, p in consoles().items() if pid not in before]
        self.pid, self.seen = self.p.pid, {}
        self.family()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        while True:
            try:
                s = self.p.read(65536)
            except (EOFError, OSError):
                return
            if not s:
                time.sleep(0.02)
                continue
            if "\x1b[c" in s or "\x1b[0c" in s:  # the program asks what terminal this is; a real one answers
                self.p.write("\x1b[?62;22c")
            if "\x1b[6n" in s:
                self.p.write("\x1b[1;1R")
            with self.lock:
                try:
                    self.stream.feed(s)
                except Exception:
                    pass  # a sequence pyte does not know; the marks, not the screen, decide what happened
                self.changed = time.time()

    def text(self):
        with self.lock:
            return "\n".join(l.rstrip() for l in self.screen.display if l.strip())

    def still(self, seconds):
        return time.time() - self.changed >= seconds

    def family(self):
        """Remember every process this session has started so far, so each can be ended by number later."""
        for p in tree(self.pid):
            self.seen[p.pid] = p

    def wait(self, test, limit, what):
        stop = time.time() + limit
        while time.time() < stop:
            r = test()
            if r:
                return r
            if not self.p.isalive():
                raise Ended(f"the program ended while waiting for {what}")
            time.sleep(0.1)
        raise Ended(f"gave up after {limit} s waiting for {what}")

    def type(self, text):
        """Key by key. A paste would reach the model marked as pasted, and that changes how it is read."""
        for c in text.replace("\r\n", "\n"):
            self.p.write(c)  # \n is Ctrl+J, a new line in the box; \r, below, sends
            time.sleep(0.004)
        time.sleep(0.5)
        self.p.write("\r")

    def escape(self):
        self.p.write("\x1b")

    def close(self, polite=True, limit=15):
        """Leave with /exit, then end whatever is left of this session, by process number. Returns how it went."""
        self.family()
        how = "clean"
        if polite and self.p.isalive():
            try:
                self.p.write("/exit")
                time.sleep(0.6)
                self.p.write("\r")
            except (OSError, EOFError):
                pass
            stop = time.time() + limit
            while time.time() < stop and self.p.isalive():
                time.sleep(0.1)
        if self.p.isalive():
            how = "ended by the harness"
        left = end([p for p in self.seen.values() if p.is_running()])
        # pywinpty never closes its pseudo-console: without this every session leaves a console host of 8 MB until the run ends.
        left += end([p for p in self.hosts if p.is_running()])
        if left:
            raise RuntimeError(f"processes {left} of a test session could not be ended")
        return how
