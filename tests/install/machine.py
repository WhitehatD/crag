"""A person's computer for one test: a clean home folder, the installer run in
it, hooks fired and MCP servers started from it, and every process it left.

Linux only: processes are found through /proc, by the home they were started
with, and stopped by number.
"""

import json
import os
import pty
import queue
import re
import select
import shutil
import signal
import socket
import subprocess
import tarfile
import tempfile
import threading
import time
from pathlib import Path

PORT = 8786
HERE = Path(__file__).resolve().parent
RC_FILES = {
    ".profile": '# ~/.profile\nif [ -n "$BASH_VERSION" ]; then\n    . "$HOME/.bashrc"\nfi\n',
    ".bashrc": "# ~/.bashrc\nalias ll='ls -l'\nexport EDITOR=vim",
    ".zshrc": "autoload -U compinit\ncompinit\n",
}


# What `systemctl` does on a machine systemd did not start: the real one fails;
# the one in Microsoft's dev container images (GitHub Codespaces, and the
# sandboxes these tests run in) prints advice and ends with 0.
NO_SYSTEMD = """#!/bin/sh
echo "System has not been booted with systemd as init system (PID 1). Can't operate." >&2
exit 1
"""
STAND_IN = """#!/bin/sh
echo '"systemd" is not running in this container due to its overhead.'
echo 'Use the "service" command to start services instead.'
"""


# Programs that say an agent is installed. The computer this runs on may have
# some (a sandbox image does); the one under test has none of them.
AGENTS = {
    "claude", "codex", "cursor", "cursor-agent", "agent", "agent-host", "grok", "gork", "grok-build", "copilot", "gemini", "kiro", "kiro-cli",
    "devin", "qwen", "droid", "opencode",
}  # fmt: skip


def without_agents(path, instead):
    """`path` with every folder that holds an agent's program left out, and
    what else is in those folders reached through links in `instead`."""
    instead.mkdir(parents=True, exist_ok=True)
    kept = [str(instead)]
    for folder in path.split(":"):
        names = set(os.listdir(folder)) if os.path.isdir(folder) else set()
        if not names & AGENTS:
            kept.append(folder)
            continue
        for name in names - AGENTS:
            link = instead / name
            if not link.exists():
                link.symlink_to(Path(folder, name).resolve())
    return ":".join(kept)


def port_answers():
    with socket.socket() as s:
        s.settimeout(0.5)
        return s.connect_ex(("127.0.0.1", PORT)) == 0


class Ran:
    """How one command ended."""

    def __init__(self, exit, out, err, seconds, asked=()):
        self.exit = exit
        self.out = out
        self.err = err
        self.seconds = seconds
        self.asked = list(asked)

    @property
    def timed_out(self):
        return self.exit is None

    def tail(self, n=300):
        return " ".join((self.out + " " + self.err).split())[-n:]


class Machine:
    def __init__(self, crag, base=None, models=None, home_name="ana", stand_in=False):
        self.root = Path(tempfile.mkdtemp(prefix="inst-", dir=base))
        self.home = self.root / "home" / home_name
        self.home.mkdir(parents=True)
        self.crag = Path(crag)
        self.exe = self.home / ".crag/bin/crag"
        path = without_agents(os.environ.get("PATH", "/usr/bin:/bin"), self.root / "tools")
        self.env = {
            "HOME": str(self.home),
            "USER": "ana",
            "LOGNAME": "ana",
            "SHELL": "/bin/bash",
            "LANG": "C.UTF-8",
            "TERM": "xterm-256color",
            "PATH": path,
            # A test is not a person: its counts must not reach crag's.
            "DO_NOT_TRACK": "1",
        }
        if models:
            # The embedding model, fetched once for every home this makes.
            self.env["CRAG_MODELS"] = str(models)
        if stand_in or not Path("/run/systemd/system").exists():
            systemctl = self.root / "bin/systemctl"
            systemctl.parent.mkdir()
            systemctl.write_text(STAND_IN if stand_in else NO_SYSTEMD)
            systemctl.chmod(0o755)
            self.env["PATH"] = f"{systemctl.parent}:{path}"
        for name, text in RC_FILES.items():
            self.write(name, text)
        self.project = self.home / "code/shop"
        self.make_project()

    # ── files ──────────────────────────────────────────────────────────────

    def write(self, rel, text):
        path = self.home / rel
        if text is None:
            path.mkdir(parents=True, exist_ok=True)
            return
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.replace("@HOME@", str(self.home)).encode())

    def stand_in(self, programs):
        """Programs that do nothing, where an installer puts the real ones."""
        for rel, leads in programs.items():
            path = self.home / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.unlink(missing_ok=True)
            if leads is None:
                path.write_text("#!/bin/sh\n")
                path.chmod(0o755)
            else:
                path.symlink_to(leads.replace("@HOME@", str(self.home)))

    def read(self, rel):
        path = self.home / rel
        return path.read_bytes() if path.is_file() else None

    def files(self):
        """Every file under the home but crag's own folder and the project."""
        kept = {}
        for folder, dirs, names in os.walk(self.home):
            rel = Path(folder).relative_to(self.home)
            if rel == Path("."):
                dirs[:] = [d for d in dirs if d not in (".crag", "code")]
            for name in names:
                path = Path(folder) / name
                if path.is_file():
                    kept[str(rel / name)] = path.read_bytes()
        return kept

    def modes(self, rels):
        """Who may read each file, and whether its name is a link."""
        paths = {rel: self.home / rel for rel in rels}
        return {rel: (oct(p.stat().st_mode & 0o777), p.is_symlink()) for rel, p in paths.items() if p.exists()}

    def link(self, rel):
        """Puts a file in a dotfiles folder, private, and a link in its place."""
        path, kept = self.home / rel, self.home / "dotfiles" / rel.replace("/", "-").lstrip(".")
        kept.parent.mkdir(exist_ok=True)
        path.replace(kept)
        kept.chmod(0o600)
        path.symlink_to(kept)

    def make_project(self):
        # Another repository of theirs, beside it.
        self.other = self.home / "code/blog"
        self.other.mkdir(parents=True)
        (self.project / "src").mkdir(parents=True)
        (self.project / "README.md").write_text("# shop\n\nA small shop.\n")
        (self.project / "src/refunds.py").write_text(
            "from decimal import ROUND_HALF_EVEN, Decimal\n\n\n"
            "def refund(amount):\n"
            "    return Decimal(amount).quantize(Decimal('0.01'), ROUND_HALF_EVEN)\n"
        )
        git = ["git", "-c", "user.name=Ana", "-c", "user.email=ana@example.com"]
        for args in (["init", "-q", "-b", "main"], ["add", "."], ["commit", "-q", "-m", "A shop"]):
            subprocess.run([*git, *args], cwd=self.project, env=self.env, check=True)
        subprocess.run(["git", "init", "-q", "-b", "main"], cwd=self.other, env=self.env, check=True)

    # ── running things ─────────────────────────────────────────────────────

    def run(self, argv, stdin="", timeout=60, cwd=None, env=None):
        """A program with nobody at a terminal. Its output goes to files: a
        process it leaves behind would hold a pipe open."""
        started = time.monotonic()
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            p = subprocess.Popen(
                [str(a) for a in argv],
                stdin=subprocess.PIPE,
                stdout=out,
                stderr=err,
                cwd=cwd or self.home,
                env={**self.env, **(env or {})},
                start_new_session=True,
            )
            try:
                p.communicate(stdin.encode(), timeout=timeout)
                code = p.returncode
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL)
                p.wait()
                code = None
            took = time.monotonic() - started
            said = []
            for f in (out, err):
                f.seek(0)
                said.append(f.read().decode(errors="replace"))
        return Ran(code, *said, took)

    def terminal(self, line, answers, timeout=240, env=None):
        """`line` typed at a shell in a terminal, by somebody who answers what
        is asked; the terminal is closed afterwards.

        A question is an unfinished line that ends the way questions do and has
        waited two seconds. `answers` is [(pattern, text)]; a question none of
        them matches is given a yes where it offers one, else Enter.
        """
        ready, done = "@@READY@@", re.compile(r"@@EXIT:(\d+)@@")
        shell_env = {**self.env, **(env or {}), "PS1": ready, "HISTFILE": "/dev/null"}
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(self.home)
            os.execvpe("/bin/bash", ["bash", "--noprofile", "--norc", "-i"], shell_env)
        said, asked, typed, last, answered = "", [], False, time.monotonic(), 0
        started, code = time.monotonic(), None
        while time.monotonic() - started < timeout:
            if select.select([fd], [], [], 0.2)[0]:
                try:
                    chunk = os.read(fd, 65536)
                except OSError:
                    break
                if not chunk:
                    break
                said += chunk.decode(errors="replace")
                last = time.monotonic()
            if not typed:
                if ready in said:
                    os.write(fd, f"{line}; echo @@EXIT:$?@@\n".encode())
                    typed, answered = True, len(said)
                continue
            found = done.search(said)
            if found:
                code = int(found.group(1))
                break
            waiting = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", said[answered:]).rsplit("\n", 1)[-1]
            if time.monotonic() - last > 2 and re.search(r"[?:\])>]\s*$", waiting):
                answer = next((a for p, a in answers if re.search(p, waiting, re.I)), None)
                if answer is None:
                    answer = "y" if re.search(r"\by(es)?\s*/\s*n|\[y", waiting, re.I) else ""
                asked.append((" ".join(waiting.split()), answer))
                os.write(fd, (answer + "\n").encode())
                answered, last = len(said), time.monotonic()
        took = time.monotonic() - started
        try:
            os.write(fd, b"exit\n")
            time.sleep(0.3)
        except OSError:
            pass
        os.close(fd)
        try:
            os.kill(pid, signal.SIGHUP)
        except ProcessLookupError:
            pass
        os.waitpid(pid, 0)
        return Ran(code, said, "", took, asked)

    # ── the installer ──────────────────────────────────────────────────────

    def installer(self, script):
        """The command a person pastes, and its environment. install.sh runs as
        it is, with a `curl` in front of it that serves this program as the
        latest release; without a script the program is put where install.sh
        puts it and `crag init` is run the way install.sh runs it."""
        if script is None:
            self.exe.parent.mkdir(parents=True, exist_ok=True)
            # By name, as install.sh does: the old one may be running.
            new = self.exe.with_name("crag.new")
            shutil.copy(self.crag, new)
            new.chmod(0o755)
            new.replace(self.exe)
            return [str(self.exe), "init"], {}
        served = self.root / "release"
        if not served.exists():
            self.serve(served)
        path = f"{served / 'bin'}:{self.env['PATH']}"
        return ["sh", str(script)], {"PATH": path}

    def serve(self, served):
        """A release of the program under test, and the `curl` that serves it."""
        (served / "bin").mkdir(parents=True)
        said = subprocess.run([self.crag, "--version"], capture_output=True, text=True, env=self.env)
        tag = "v" + said.stdout.split()[-1]
        name = f"crag-{tag}-x86_64-unknown-linux-gnu"
        with tarfile.open(served / f"{name}.tar.gz", "w:gz", compresslevel=1) as tar:
            tar.add(self.crag, f"{name}/crag")
        digest = subprocess.run(
            ["sha256sum", f"{name}.tar.gz"], cwd=served, capture_output=True, text=True, check=True
        )
        (served / "checksums.txt").write_text(digest.stdout)
        (served / "latest").write_text(json.dumps({"tag_name": tag}, indent=2) + "\n")
        curl = served / "bin/curl"
        curl.write_text(
            "#!/bin/sh\n"
            "# Serves the crag under test in place of its GitHub release.\n"
            "url= out=\n"
            'while [ $# -gt 0 ]; do case "$1" in -o) out=$2; shift;; -*) ;; *) url=$1;; esac; shift; done\n'
            f'file="{served}/${{url##*/}}"\n'
            '[ -f "$file" ] || { echo "curl: (22) 404 $url" >&2; exit 22; }\n'
            'if [ -n "$out" ]; then cp "$file" "$out"; else cat "$file"; fi\n'
        )
        curl.chmod(0o755)

    # ── what it left running ───────────────────────────────────────────────

    def processes(self):
        """The processes started with this home, by number: [(pid, command)]."""
        mine = f"HOME={self.home}".encode()
        found = []
        for d in Path("/proc").iterdir():
            if not d.name.isdigit() or int(d.name) == os.getpid():
                continue
            try:
                if mine not in (d / "environ").read_bytes().split(b"\0"):
                    continue
                line = (d / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace").strip()
            except OSError:
                continue
            if line:
                found.append((int(d.name), line))
        return found

    def close(self, keep=False):
        for how in (signal.SIGTERM, signal.SIGKILL):
            for pid, _ in self.processes():
                try:
                    os.kill(pid, how)
                except ProcessLookupError:
                    pass
            until = time.monotonic() + 5
            while self.processes() and time.monotonic() < until:
                time.sleep(0.1)
        until = time.monotonic() + 10
        while port_answers() and time.monotonic() < until:
            time.sleep(0.2)
        if not keep:
            shutil.rmtree(self.root, ignore_errors=True)


class Mcp:
    """An MCP server, started from an agent's own configuration and spoken to
    the way the agent does: one JSON-RPC message a line."""

    def __init__(self, machine, argv, env, client, cwd=None):
        self.p = subprocess.Popen(
            argv,
            cwd=cwd or machine.project,
            env={**machine.env, **env},
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        self.lines = queue.Queue()
        threading.Thread(target=self.pump, daemon=True).start()
        self.n = 0
        self.server = self.ask(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": client, "version": "1.0.0"},
            },
        )
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def pump(self):
        for line in self.p.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def send(self, message):
        self.p.stdin.write(json.dumps(message).encode() + b"\n")
        self.p.stdin.flush()

    def ask(self, method, params, timeout=40):
        self.n += 1
        self.send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        until = time.monotonic() + timeout
        while True:
            try:
                line = self.lines.get(timeout=max(0.1, until - time.monotonic()))
            except queue.Empty:
                raise RuntimeError(f"no answer to {method} in {timeout} s") from None
            if line is None:
                raise RuntimeError(f"the server closed during {method}")
            answer = json.loads(line)
            if answer.get("id") != self.n:
                continue
            if "error" in answer:
                raise RuntimeError(f"{method}: {answer['error']}")
            return answer["result"]

    def tools(self):
        return [t["name"] for t in self.ask("tools/list", {})["tools"]]

    def call(self, tool, args):
        result = self.ask("tools/call", {"name": tool, "arguments": args})
        text = "\n".join(c.get("text", "") for c in result.get("content", []))
        if result.get("isError"):
            raise RuntimeError(f"{tool}: {text}")
        return text

    def close(self):
        """Closes its input, which is how an agent ends it; whether it ended."""
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
            return True
        except subprocess.TimeoutExpired:
            self.p.kill()
            return False
