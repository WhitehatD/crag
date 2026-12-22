"""Say "ask me first" on one machine, and follow it to a pull request of somebody else.

crag, `crag serve`, git and the scripts of the action are the real ones, each in a
process of its own: Emily's machine, Josh's, and a runner. The coding agents are this
script, which starts the hooks and the bridge as they do. So is GitHub: it answers the
calls crag makes, and hands the repository out over HTTP to whoever has the token of
the workflow. So is the server of the crag app. The tests of the crate go through every
case. This is about what only the whole shows: that what one person says reaches the
next one and the pull request, the arguments of every process, the files left on the
machine, and the commits coming over the network.

    python pull_request.py <crag>

Linux, with git and bash. Standard library only.
"""

import base64
import json
import os
import re
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ACTION = ROOT / "check"
REPO = "acme/shop"
CORE = "acme/backend"
TOKEN = "ghs_theTokenOfThisWorkflow"
# What the run may ask GitHub for a signed line about itself with, that line, and the
# token of the crag app it is good for.
MAY_ASK, LINE, APP_TOKEN = "theRunMayAskForALine", "a.signed.line", "ghs_theTokenOfTheApp"
WORKFLOW, APP = "github-actions[bot]", "crag-check[bot]"
ADMIN = "an admin token for a server of this test"
TOTAL = "src/checkout/total.ts"
TAX = "Prices include tax. Don't add it at checkout."
NEWER = "Tax is added at checkout for business customers"
CART = "The cart rounds once, at the end"
ASKS = "asked to be asked before this changes"
OTHER = "The acquisition is announced in March"
WAITS = "Ask Emily Carter first"
OLD = 12


def fail(why):
    print(f"\nFAIL: {why}", flush=True)
    sys.exit(1)


def expect(what, is_so, seen=""):
    if not is_so:
        fail(f"{what}\n{seen}")
    print(f"ok: {what}", flush=True)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def run(args, env, cwd, **kw):
    done = subprocess.run(args, env=env, cwd=cwd, capture_output=True, text=True, timeout=120, **kw)
    if done.returncode != 0:
        fail(f"{args}: exit {done.returncode}\n{done.stdout}\n{done.stderr}")
    return done.stdout


# --- What stands for GitHub

class GitHub:
    def __init__(self, git_root):
        self.git_root = git_root
        self.pulls, self.reviews, self.comments, self.statuses = {}, {}, [], {}
        self.made, self.is_installed, self.ended = 0, True, 0
        # The branches whose rules want the check.
        self.ruled = []
        self.writes, self.fetches = [], 0
        hub = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                hub.answer(self)

            do_POST = do_PATCH = do_DELETE = do_GET

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def answer(self, request):
        path, _, query = request.path.partition("?")
        body = request.rfile.read(int(request.headers.get("content-length") or 0))
        given = request.headers.get("authorization", "")
        if path.startswith(f"/{REPO}.git/"):
            login = base64.b64encode(f"x-access-token:{TOKEN}".encode()).decode()
            if given.lower() != f"basic {login}".lower():
                return self.reply(request, 401, b"")
            return self.git(request, path, query, body)
        match request.command, path, given.removeprefix("Bearer "):
            case "GET", "/oidc", bearer if bearer == MAY_ASK:
                status, reply = 200, {"value": LINE}
            case "POST", "/exchange", bearer if bearer == LINE:
                status, reply = 404, {"error": "not_installed"}
                if self.is_installed:
                    status, reply = 200, {"token": APP_TOKEN, "expires_at": "2099-01-01T00:00:00Z"}
            case "DELETE", "/installation/token", bearer if bearer == APP_TOKEN:
                self.ended += 1
                status, reply = 204, None
            case method, _, bearer if bearer in (TOKEN, APP_TOKEN):
                by = {"login": WORKFLOW if bearer == TOKEN else APP, "type": "Bot"}
                status, reply = self.api(by, method, path, query, json.loads(body or b"null"))
            case _:
                status, reply = 401, {"message": "Bad credentials"}
        if status == 204:
            return self.reply(request, status, b"")
        self.reply(request, status, json.dumps(reply).encode())

    @staticmethod
    def reply(request, status, body, headers=(("content-type", "application/json"),)):
        request.send_response(status)
        for name, value in headers:
            request.send_header(name, value)
        request.send_header("content-length", str(len(body)))
        request.end_headers()
        request.wfile.write(body)

    def git(self, request, path, query, body):
        self.fetches += request.command == "POST" and b"filter blob:none" in body
        env = {
            "PATH": os.environ["PATH"], "GIT_PROJECT_ROOT": str(self.git_root),
            "GIT_HTTP_EXPORT_ALL": "1", "PATH_INFO": path, "QUERY_STRING": query,
            "REQUEST_METHOD": request.command, "CONTENT_LENGTH": str(len(body)),
            "CONTENT_TYPE": request.headers.get("content-type", ""),
            "HTTP_CONTENT_ENCODING": request.headers.get("content-encoding", ""),
            "GIT_PROTOCOL": request.headers.get("git-protocol", ""),
        }
        done = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True)
        head, _, rest = done.stdout.partition(b"\r\n\r\n")
        headers = [line.split(": ", 1) for line in head.decode().splitlines()]
        status = next((int(v.split()[0]) for k, v in headers if k.lower() == "status"), 200)
        self.reply(request, status, rest, [h for h in headers if h[0].lower() != "status"])

    def api(self, by, method, path, query, body):
        if path == "/graphql":
            if "viewer" in body["query"]:
                return 200, {"data": {"viewer": {"login": by["login"]}}}
            one = {"commit": {"authors": {"nodes": [{"user": {"login": "joshmiller"}}]},
                              "committer": {"user": None}}}
            return 200, {"data": {"repository": {"pullRequest": {
                "timelineItems": {"nodes": []},
                "commits": {"pageInfo": {"hasNextPage": False, "endCursor": "MQ"}, "nodes": [one]},
            }}}}
        parts = path.removeprefix(f"/repos/{REPO}/").split("/")
        first = urllib.parse.parse_qs(query).get("page", ["1"]) == ["1"]
        if method != "GET":
            self.writes.append(f"{method} {'/'.join(parts)}")
        match method, *parts:
            case "GET", "pulls":
                return 200, list(self.pulls.values()) if first else []
            case "GET", "pulls", number:
                return 200, self.pulls[int(number)]
            case "GET", "pulls", number, "reviews":
                return 200, self.reviews.get(int(number), [])
            case "GET", "collaborators", _, "permission":
                return 200, {"permission": "write", "role_name": "write"}
            case "POST", "pulls", number, "requested_reviewers":
                asked = [{"login": login, "type": "User"} for login in body["reviewers"]]
                self.pulls[int(number)]["requested_reviewers"] += asked
                return 201, self.pulls[int(number)]
            case "GET", "issues", _, "comments":
                return 200, self.comments
            case "POST", "issues", number, "comments":
                self.made += 1
                self.comments.append({
                    "id": self.made, "body": body["body"], "user": by,
                    "html_url": f"{self.url}/pull/{number}#{self.made}"})
                return 201, self.comments[-1]
            case "PATCH", "issues", "comments", number:
                comment = next(c for c in self.comments if c["id"] == int(number))
                comment["body"] = body["body"]
                return 200, comment
            case "DELETE", "issues", "comments", number:
                self.comments = [c for c in self.comments if c["id"] != int(number)]
                return 204, None
            case "GET", "rules", "branches", branch:
                checks = [{"context": "crag / decisions"}] if branch in self.ruled else []
                return 200, [{"type": "required_status_checks",
                              "parameters": {"required_status_checks": checks}}]
            case "GET", "branches", _:
                return 200, {"protected": False}
            case "GET", "commits", sha, "statuses":
                return 200, self.statuses.get(sha, []) if first else []
            case "POST", "statuses", sha:
                now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
                self.statuses.setdefault(sha, []).insert(
                    0, {**body, "created_at": now, "creator": by})
                return 201, body
        fail(f"nobody expected {method} {path}")


# --- Two people, each with a machine of their own

class Machine:
    """One person's computer: crag, a repository, and the coding agents they use."""

    def __init__(self, crag, folder, name, login):
        self.crag, self.folder = crag, folder
        self.home, self.shop = folder / "home", folder / "work" / "shop"
        for made in (self.home, self.shop.parent):
            made.mkdir(parents=True)
        self.env = {
            "PATH": os.environ["PATH"], "HOME": str(self.home), "CRAG_TELEMETRY": "off",
            "CRAG_DB": str(folder / "crag.db"), "CRAG_SERVE_ADMIN_TOKEN": ADMIN,
            "HOSTNAME": f"{name.split()[0]}s-MacBook", "GIT_AUTHOR_NAME": name,
            "GIT_AUTHOR_EMAIL": f"1234567+{login}@users.noreply.github.com",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
        }
        self.turns = 0

    def run(self, *args):
        return run([self.crag, *args], self.env, self.shop)

    def git(self, *args, cwd=None):
        return run(["git", *args], self.env, cwd or self.shop).strip()

    def write(self, path, text):
        file = self.shop / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "work")
        return self.git("rev-parse", "HEAD")

    @contextmanager
    def daemon(self):
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        daemon = subprocess.Popen([self.crag, "daemon", "--port", str(port)], env=self.env,
                                  cwd=self.home, stderr=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL)
        try:
            wait_for(self.crag, f"{url}/health", daemon)
            yield url
        finally:
            daemon.terminate()
            daemon.wait(30)

    def save(self, url, notes, tool="e2e"):
        """Saves notes through the bridge an agent starts, and gives what it was told."""
        calls = [{"jsonrpc": "2.0", "id": 0, "method": "initialize",
                  "params": {"clientInfo": {"name": tool}}}]
        calls += [{"jsonrpc": "2.0", "id": n, "method": "tools/call",
                   "params": {"name": "save", "arguments": note}}
                  for n, note in enumerate(notes, 1)]
        said = run([self.crag, "mcp", "--url", url], self.env, self.shop,
                   input="".join(json.dumps(call) + "\n" for call in calls))
        replies = {}
        for reply in map(json.loads, said.splitlines()):
            if "error" in reply or reply["result"].get("isError"):
                fail(f"a note was not saved: {reply}")
            replies[reply["id"]] = reply["result"]
        return [replies[n]["content"][0]["text"] for n in range(1, len(notes) + 1)]

    def hook(self, url, moment, tool, session, **payload):
        """What a tool starts at one of its moments, and what comes back for the agent."""
        payload = {"session_id": session, "cwd": str(self.shop), **payload}
        args = [self.crag, "hook", moment, "--harness", tool, "--url", url]
        return run(args, self.env, self.shop, input=json.dumps(payload))

    def types(self, url, session, text):
        """A message typed in Claude Code, which writes down that a person typed it."""
        self.turns += 1
        transcript = self.home / ".claude/projects/shop" / f"{session}.jsonl"
        transcript.parent.mkdir(parents=True, exist_ok=True)
        turn = f"turn-{self.turns}"
        with open(transcript, "a") as file:
            file.write(json.dumps({
                "type": "user", "sessionId": session, "promptId": turn,
                "timestamp": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z"),
                "origin": {"kind": "human"}, "cwd": str(self.shop),
                "message": {"role": "user", "content": [{"type": "text", "text": text}]},
            }) + "\n")
        return self.hook(url, "prompt", "claude-code", session, prompt=text, prompt_id=turn,
                         hook_event_name="UserPromptSubmit", transcript_path=str(transcript))

    def agent_saves(self, url, session, note):
        """A save by the agent in Claude Code: the call, and the hook after it."""
        reply = self.save(url, [note], "claude-code")[0]
        after = self.hook(url, "post-tool", "claude-code", session, tool_input=note,
                          hook_event_name="PostToolUse", tool_name="mcp__crag__save",
                          tool_response=[{"type": "text", "text": reply}])
        return reply, after


class Team(Machine):
    """Emily's machine, where the core and the repository are made."""

    def __init__(self, crag, folder):
        super().__init__(crag, folder, "Emily Carter", "emilycarter")
        self.shop.mkdir()
        self.git("init", "-q", "-b", "main")
        for path, start in ((TOTAL, 0), ("src/other.ts", 100)):
            self.write(path, "".join(f"line {start + n}\n" for n in range(40)))
        self.run("core", "new", CORE)
        self.run("core", "use", CORE)
        self.commit()
        # Files that were renamed and written in at once, each in a commit of its own.
        for n in range(OLD):
            self.write(f"old/{n}.ts", "".join(f"old {n} {line}\n" for line in range(40)))
        self.commit()
        for n in range(OLD):
            self.git("mv", f"old/{n}.ts", f"old/{n}-new.ts")
            with open(self.shop / f"old/{n}-new.ts", "a") as file:
                file.write("changed\n")
            self.commit()

    def beside(self, folder, path, text):
        """A repository of its own with one file in it."""
        file = folder / path
        file.parent.mkdir(parents=True)
        self.git("init", "-q", "-b", "main", cwd=folder)
        file.write_text(text)
        self.git("add", "-A", cwd=folder)
        self.git("commit", "-q", "-m", "its own", cwd=folder)
        return folder


def wait_for(crag, url, process):
    deadline = time.time() + 60
    while subprocess.run([crag, "serve-health", url], capture_output=True).returncode != 0:
        if time.time() > deadline or process.poll() is not None:
            fail(f"nothing answers at {url}")
        time.sleep(0.2)


def show(what, text):
    print(f"--- {what}")
    print("".join(f"    {line}\n" for line in text.splitlines()), end="", flush=True)


def told(reply):
    """What the agent reads of a hook's reply, in whichever shape its tool wants."""
    if not reply.startswith("{"):
        return reply
    return json.loads(reply)["hookSpecificOutput"]["additionalContext"]


def emily_says_it(team, url):
    """Her agent tries it alone, then she says it."""
    team.types(url, "emily-1", "How does the cart round?")
    alone = {"headline": CART, "subject": "cart.rounding", "files": [TOTAL], "ask_first": True,
             "story": f"{CART}."}
    reply, after = team.agent_saves(url, "emily-1", alone)
    show("Her agent marks something she never asked for", reply + told(after))
    expect("an agent cannot mark anything by itself", "Not marked. Only a person can" in reply, reply)
    says = "Prices include tax, so don't add it at checkout. Ask me first before anyone changes this."
    team.types(url, "emily-1", says)
    show("Emily types", says)
    reply, after = team.agent_saves(url, "emily-1", {
        "headline": TAX, "subject": "checkout.tax", "files": [TOTAL], "ask_first": True,
        "story": f"{TAX}\nThe total was too high for every customer in Europe."})
    show("Her agent saves it, and is told", reply)
    expect("what she said is marked", re.search(r"Marked #\d+ ask me first\.", reply), reply)
    expect("and nothing is taken back after it", after == "", after)
    marked = int(re.search(r"Marked #(\d+)", reply).group(1))
    reply, _ = team.agent_saves(url, "emily-1", {"note": marked, "ask_first": False})
    show("Her agent tries to take it off again", reply)
    expect("what she said does not end it", reply.startswith("Not taken back.") and
           'nobody wrote "stop asking me first" here' in reply, reply)
    reply, after = team.agent_saves(url, "emily-1", {
        "headline": "Logs are kept a year", "subject": "logs.kept", "files": ["src/other.ts"],
        "ask_first": True, "story": "Logs are kept a year."})
    show("Her agent marks something else with the same words", reply)
    expect("one sentence is for one note", "Not marked. What they wrote was for #" in reply, reply)


def josh_is_told(josh, url):
    """Three tools, three moments, one sentence."""
    total = str(josh.shop / TOTAL)
    prompt = f"Add the tax to the total at checkout, in {TOTAL}"
    heard = {
        "Claude Code, before it edits the file": josh.hook(
            url, "pre-tool", "claude-code", "josh-1", hook_event_name="PreToolUse",
            tool_name="Edit",
            tool_input={"file_path": total, "old_string": "line 1", "new_string": "line 2"}),
        "Codex, with what Josh typed": josh.hook(
            url, "prompt", "codex", "josh-2", hook_event_name="UserPromptSubmit",
            turn_id="turn-1", prompt=prompt),
        "Gemini CLI, after it read the file": josh.hook(
            url, "post-tool", "gemini-cli", "josh-3", hook_event_name="AfterTool",
            tool_name="read_file", tool_input={"file_path": total},
            tool_response={"llmContent": "line 0"}),
    }
    lines = set()
    for tool, reply in heard.items():
        show(tool, told(reply))
        found = [line.strip() for line in told(reply).splitlines() if ASKS in line]
        expect(f"Josh's agent is told in {tool}", len(found) == 1, reply)
        lines.update(found)
    expect("in the same words", all("Emilys-MacBook asked to be asked before this changes ("
                                    in line for line in lines), lines)
    again = josh.hook(url, "pre-tool", "claude-code", "josh-1", hook_event_name="PreToolUse",
                      tool_name="Edit", tool_input={"file_path": total})
    expect("one session is told once", ASKS not in again, again)


# --- A runner

class Runner:
    """Runs the action's script as a step of the workflow, and keeps what every
    process of it was started with."""

    def __init__(self, crag, folder, hub, key, secrets):
        self.folder, self.hub = folder, hub
        self.temp, self.home, self.bin = folder / "temp", folder / "home", folder / "bin"
        for made in (self.temp, self.home, self.bin):
            made.mkdir(parents=True)
        self.started = folder / "started.txt"
        (folder / "secrets.txt").write_text("\n".join(secrets))
        real = shutil.which("git")
        for name, program in (("git", real), ("crag", crag)):
            # While git runs, whatever crag has written so far is there as well.
            file = self.bin / name
            file.write_text(
                "#!/bin/sh\n"
                f'printf "%s\\n" "{name} $*" >> "{self.started}"\n'
                f'if grep -rqF -f "{folder}/secrets.txt" "{self.temp}" "{self.home}"; then\n'
                f'  echo "A SECRET IS IN A FILE" >> "{self.started}"\nfi\n'
                f'if [ {name} = git ] && env | grep -q crag-check-key; then\n'
                f'  echo "GIT HAS THE KEY" >> "{self.started}"\nfi\n'
                f'exec "{program}" "$@"\n')
            file.chmod(0o755)
        self.env = {
            "PATH": f"{self.bin}:{os.environ['PATH']}", "HOME": str(self.home),
            "CRAG": str(self.bin / "crag"), "CRAG_CHECK_KEY": key, "GITHUB_TOKEN": TOKEN,
            "GITHUB_API_URL": hub.url, "GITHUB_GRAPHQL_URL": f"{hub.url}/graphql",
            "GITHUB_SERVER_URL": hub.url, "GITHUB_REPOSITORY": REPO, "GITHUB_RUN_ID": "77",
            "GITHUB_EVENT_PATH": str(folder / "event.json"), "RUNNER_TEMP": str(self.temp),
            "GITHUB_STEP_SUMMARY": str(folder / "summary.md"),
            "GITHUB_OUTPUT": str(folder / "output"), "SHOW_WORDS": "false", "RECORD": "",
            "CRAG_TOKEN": "",
        }
        self.said = []

    def has_the_app(self):
        """From now on the crag app is registered, and the workflow says `id-token: write`."""
        app = self.folder / "app.json"
        app.write_text(json.dumps({"slug": "crag-check", "id": 214, "exchange": f"{self.hub.url}/exchange"}))
        self.env |= {"CRAG_APP_FILE": str(app), "ACTIONS_ID_TOKEN_REQUEST_TOKEN": MAY_ASK,
                     "ACTIONS_ID_TOKEN_REQUEST_URL": f"{self.hub.url}/oidc?api-version=2.0"}

    def can_see(self):
        """A search that finds nothing has to be one that finds what is there."""
        file = self.temp / "control"
        file.write_text(f"x{self.env['CRAG_CHECK_KEY']}x")
        subprocess.run([str(self.bin / "git"), "--version"], env=self.env, capture_output=True)
        started = self.started.read_text()
        expect("a secret in a file and one in git's environment would be seen",
               "A SECRET IS IN A FILE" in started and "GIT HAS THE KEY" in started, started)
        file.unlink()
        self.started.unlink()

    def woken(self, number, by, **more):
        pull = self.hub.pulls[number]
        head = pull["head"]
        self.hub.writes.clear()
        name, event = "pull_request_target", {"action": "synchronize", "pull_request": pull}
        if by == "pull_request_review":
            name, event = "workflow_run", {"workflow_run": {
                "event": by, "head_sha": head["sha"], "head_branch": head["ref"],
                "head_repository": head["repo"], "pull_requests": []}}
        (self.folder / "event.json").write_text(json.dumps(event))
        for file in ("summary.md", "output"):
            (self.folder / file).unlink(missing_ok=True)
        env = {**self.env, "GITHUB_EVENT_NAME": name, **more}
        done = subprocess.run(["bash", str(ACTION / "run.sh")], env=env, cwd=self.home,
                              capture_output=True, text=True, timeout=120)
        log = done.stdout + done.stderr
        # A runner takes these lines for itself, and what they name out of all others.
        lines = [line for line in log.splitlines() if not line.startswith("::add-mask::")]
        self.said += lines
        return done.returncode, "\n".join(lines)


def check_the_download(crag_version, folder):
    """get.sh, with something that stands for GitHub's own command."""
    folder.mkdir()
    (folder / "bin").mkdir()
    name = f"crag-v{crag_version}-x86_64-unknown-linux-gnu"
    gh = folder / "bin" / "gh"
    gh.write_text(f"""#!/bin/sh
echo "$1 $2" >> "{folder}/asked"
if [ "$1" = attestation ]; then ls "$(dirname "$3")" >> "{folder}/asked"; exit "$VOUCHES"; fi
while [ $# -gt 0 ]; do [ "$1" = --dir ] && to=$2; shift; done
mkdir "$to/made" && mkdir "$to/made/{name}"
printf '#!/bin/sh\\necho "crag $SAYS"\\n' > "$to/made/{name}/crag"
chmod +x "$to/made/{name}/crag"
tar -czf "$to/{name}.tar.gz" -C "$to/made" "{name}"
rm -r "$to/made"
""")
    gh.chmod(0o755)

    def get(vouches, says):
        for file in ("asked", "output"):
            (folder / file).unlink(missing_ok=True)
        env = {"PATH": f"{folder}/bin:{os.environ['PATH']}", "RUNNER_TEMP": str(folder),
               "GITHUB_OUTPUT": str(folder / "output"), "VOUCHES": vouches, "SAYS": says}
        done = subprocess.run(["bash", str(ACTION / "get.sh")], env=env, capture_output=True, text=True)
        output = folder / "output"
        return done.returncode, done.stdout, output.read_text() if output.exists() else ""

    code, said, output = get("0", crag_version)
    expect("the action fetches the crag of its own version", code == 0, said)
    crag = Path(output.removeprefix("crag=").strip())
    expect("and says where it is", crag.name == "crag" and os.access(crag, os.X_OK), output)
    asked = (folder / "asked").read_text().split()
    expect("GitHub vouches for the archive before it is unpacked",
           asked == ["release", "download", "attestation", "verify", f"{name}.tar.gz"], asked)
    code, said, output = get("1", crag_version)
    expect("one GitHub does not vouch for is not used", code == 1 and not output, said)
    print(f"    {said.strip()}")
    code, said, output = get("0", "0.0.1")
    expect("nor is another version", code == 1 and not output, said)


def main(crag):
    version = run([crag, "--version"], os.environ, "/").split()[1]
    folder = Path(tempfile.mkdtemp(prefix="crag-pull-request-"))
    serve = None
    try:
        check_the_download(version, folder / "get")
        team = Team(crag, folder / "team")
        # Two more repositories have a file that is called like one here. One is beside
        # it, and one is inside it as a submodule.
        website = team.beside(team.shop.parent / "website", TOTAL, "the website's own\n")
        lib = team.beside(team.shop.parent / "lib", TOTAL, "the library's own\n")
        team.git("-c", "protocol.file.allow=always", "submodule", "add", "-q", str(lib), "vendor/lib")
        team.commit()
        notes = [
            {"headline": "The website adds the tax itself", "subject": "website.tax",
             "files": [str(website / TOTAL)], "story": "The website adds the tax itself."},
            {"headline": "The library rounds once", "subject": "lib.rounding",
             "files": [f"vendor/lib/{TOTAL}"], "story": "The library rounds once."},
            {"headline": OTHER, "subject": "secret.plan", "files": ["src/other.ts"],
             "story": f"{OTHER}, and nobody outside knows."},
            {"headline": "The old names", "subject": "old.names", "story": "They are kept.",
             "files": [f"old/{n}.ts" for n in range(OLD)]},
        ]
        with team.daemon() as url:
            team.save(url, notes)
            emily_says_it(team, url)
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        serve = subprocess.Popen(
            [crag, "serve", "--data", str(folder / "serve"), "--port", str(port)],
            env=team.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_for(crag, f"{url}/health", serve)
        team.run("core", "share", CORE, "--server", url, "--admin-token", ADMIN)
        key = team.run("check", "key", CORE).strip()
        show("crag check setup", "\n".join(team.run("check", "setup").splitlines()[:3]))
        settings = (team.shop / ".crag/check.toml").read_text()
        expect("setup guesses who she is, and says that it is a guess",
               "[people.emilycarter]" in settings and "\nguess = true\n" in settings, settings)
        for name in ("crag.yml", "crag-asks.yml"):
            there = (team.shop / ".github/workflows" / name).read_text()
            expect(f"{name} is the one of the guide", there == (ACTION / "workflows" / name).read_text())
        team.commit()

        there = folder / "github" / f"{REPO}.git"
        run(["git", "clone", "-q", "--bare", str(team.shop), str(there)], team.env, folder)
        for allow in ("allowFilter", "allowAnySHA1InWant"):
            run(["git", "config", f"uploadpack.{allow}", "true"], team.env, there)
        hub = GitHub(folder / "github")

        # Josh gets the repository and the core, and his agents hear of it.
        josh = Machine(crag, folder / "josh", "Josh Miller", "joshmiller")
        josh.git("clone", "-q", str(there), str(josh.shop), cwd=josh.home)
        josh.run("core", "join", team.run("core", "invite", CORE, "--label", "josh").strip())
        with josh.daemon() as url:
            josh_is_told(josh, url)

        # A change that renames the file and writes in it: git has to look into both to
        # see that they are one, and fetches them for it.
        josh.git("checkout", "-q", "-b", "rework")
        josh.git("mv", TOTAL, "src/total.ts")
        file = josh.shop / "src/total.ts"
        file.write_text(file.read_text() + "changed\n")
        sha = josh.commit()
        josh.git("push", "-q", str(there), "HEAD:refs/pull/214/head")
        repo = {"full_name": REPO, "private": True, "default_branch": "main"}
        hub.pulls[214] = {
            "number": 214, "state": "open", "html_url": f"{hub.url}/pull/214",
            "created_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "user": {"login": "joshmiller", "type": "User"},
            "draft": False, "requested_reviewers": [],
            "head": {"ref": "rework", "sha": sha, "repo": {"full_name": "joshmiller/shop"}},
            "base": {"ref": "main", "sha": sha, "repo": repo}}

        carried = json.loads(base64.urlsafe_b64decode(key.split(":", 1)[1] + "=="))
        login = base64.b64encode(f"x-access-token:{TOKEN}".encode()).decode()
        secrets = [key, key[20:70], carried["token"], carried["member"], TOKEN, login, OTHER,
                   "secret.plan", MAY_ASK, LINE, APP_TOKEN]
        runner = Runner(crag, folder / "runner", hub, key, secrets)
        runner.can_see()

        # The files of setup as they are, with an approval from whoever it guessed.
        approved = [{"user": {"login": "emilycarter"}, "state": "APPROVED", "commit_id": sha}]
        hub.reviews[214] = approved
        code, log = runner.woken(214, "pull_request_review")
        show("The check while setup's guess stands", log)
        guess = ("crag only guesses that Emilys-MacBook is Emily Carter, who is emilycarter on "
                 "GitHub.")
        expect("a guess answers for nobody", code == 0 and guess in log and
               hub.statuses[sha][0]["state"] == "failure", log)
        expect("and nobody is asked by a guess", not any("reviewers" in w for w in hub.writes),
               hub.writes)
        hub.reviews.clear()
        team.write(".crag/check.toml", settings.replace("\nguess = true\n", "\n"))
        team.commit()
        team.git("push", "-q", str(there), "main")

        code, log = runner.woken(214, "pull_request")
        show("Josh's pull request", log)
        expect("the check looks and says so", code == 0 and WAITS in log, log)
        expect("a file of another repository is no file of this one",
               "website" not in hub.comments[0]["body"] and
               "library" not in hub.comments[0]["body"], hub.comments)
        expect("she is asked for a review", "POST pulls/214/requested_reviewers" in hub.writes,
               hub.writes)
        status = hub.statuses[sha][0]
        expect("the status is red", (status["state"], status["description"]) == ("failure", WAITS), status)
        expect("there is one comment", len(hub.comments) == 1, hub.comments)
        comment = hub.comments[0]["body"]
        show("The comment under it", comment)
        named = f"`src/total.ts`, which the note calls `{TOTAL}`"
        expect("it has what she said, and the file by both its names",
               "Prices include tax" in comment and named in comment, comment)
        asks, _, fold = comment.partition("It waits until Emily Carter approves")
        expect("the note nobody marked is in the fold and holds nothing up",
               CART not in asks and CART in fold and "It holds nothing up." in fold, comment)
        code, log = runner.woken(214, "pull_request")
        expect("a second run writes nothing", code == 0 and hub.writes == [], hub.writes)
        hub.fetches = 0
        runner.woken(214, "pull_request")
        expect(f"{OLD} renames of long ago are not {OLD} questions", hub.fetches < OLD, hub.fetches)
        print(f"    git asked {hub.fetches} times")

        # Josh's agent writes a newer note about the same thing.
        with josh.daemon() as url:
            josh.types(url, "josh-4", "Business customers pay the tax at checkout. Save that.")
            reply, _ = josh.agent_saves(url, "josh-4", {
                "headline": NEWER, "subject": "checkout.tax", "files": [TOTAL], "story": f"{NEWER}."})
            heard = told(josh.hook(url, "prompt", "codex", "josh-5", turn_id="turn-1",
                                   hook_event_name="UserPromptSubmit",
                                   prompt=f"Who pays the tax at checkout, in {TOTAL}?"))
        show("Josh's agent saves a newer note about it", reply)
        show("What the next agent reads", heard)
        expect("the next agent hears both", NEWER in heard and ASKS in heard, heard)
        josh.run("core", "sync", CORE)
        code, log = runner.woken(214, "pull_request")
        comment = hub.comments[0]["body"]
        show("The comment after that", comment)
        expect("a newer note does not take her mark away",
               hub.statuses[sha][0]["description"] == WAITS and hub.statuses[sha][0]["state"] == "failure"
               and TAX.split(".")[0] in comment and NEWER in comment, comment)

        # Josh deletes her note. What it was about stays with her mark.
        theirs = sqlite3.connect(josh.env["CRAG_DB"])
        note = theirs.execute("SELECT id FROM insights WHERE headline = ?", [TAX]).fetchone()[0]
        theirs.close()
        said = josh.run("core", "delete-note", str(note))
        show("Josh deletes her note", said)
        expect("he is told that she still asks",
               "Emilys-MacBook still asks to be asked first about its files." in said, said)
        josh.run("core", "sync", CORE)
        code, log = runner.woken(214, "pull_request")
        comment = hub.comments[0]["body"]
        show("The comment after that", comment)
        expect("deleting it does not take her mark away",
               (hub.statuses[sha][0]["state"], hub.statuses[sha][0]["description"]) == ("failure", WAITS)
               and "deleted the note about it" in comment and "Prices include" not in comment, comment)
        team.run("core", "sync", CORE)
        listed = team.run("ask-first")
        show("What Emily finds", listed)
        expect("she finds it, with what it is about and how to end it", TOTAL in listed and
               "josh deleted it" in listed and "crag ask-first --stop" in listed, listed)
        # The same change in a pull request into a branch of his own, with one harmless file.
        josh.git("push", "-q", str(there), "HEAD:refs/heads/josh-base")
        josh.git("checkout", "-q", "-b", "detour")
        josh.write("docs/new.md", "hello\n")
        detour = josh.commit()
        josh.git("push", "-q", str(there), "HEAD:refs/pull/215/head")
        hub.pulls[215] = json.loads(json.dumps(hub.pulls[214])) | {"number": 215}
        hub.pulls[215]["head"] |= {"ref": "detour", "sha": detour}
        hub.pulls[215]["base"]["ref"] = "josh-base"
        kept, hub.comments = hub.comments, []
        code, log = runner.woken(215, "pull_request")
        status = hub.statuses[detour][0]
        show("Into a branch of his own", f"{log}\n{hub.comments[0]['body']}")
        expect("a commit is not green for main because it passed somewhere else",
               (status["state"], status["description"]) == ("pending", "Ask Emily Carter before this goes into main"),
               status)
        hub.comments = kept
        del hub.pulls[215]

        # The same in the name of the crag app, once it is there.
        runner.has_the_app()
        code, log = runner.woken(214, "pull_request")
        by = [(c["user"]["login"], ASKS in c["body"]) for c in hub.comments]
        expect("the crag app writes the comment, and the old one goes", by == [(APP, True)], by)
        status = hub.statuses[sha][0]
        expect("and the status", (status["creator"]["login"], status["state"]) == (APP, "failure"), status)
        expect("its token is ended", hub.ended == 1, hub.ended)
        hub.is_installed = False
        code, log = runner.woken(214, "pull_request")
        show("The app is not installed any more", log)
        status = hub.statuses[sha][0]
        expect("without the app github-actions answers the same", code == 0 and
               "The crag app is not installed" in log and
               (status["creator"]["login"], status["description"]) == (WORKFLOW, WAITS), status)
        expect("with one comment still", len(hub.comments) == 1, hub.comments)
        hub.is_installed = True

        hub.reviews[214] = approved
        code, log = runner.woken(214, "pull_request_review")
        show("Emily approves", log)
        status = hub.statuses[sha][0]
        show("The status", f"{status['state']}: {status['description']}")
        show("The comment", hub.comments[0]["body"])
        expect("the approval turns it green", status["state"] == "success", log)
        code, log = runner.woken(214, "pull_request_review", CRAG_CHECK_KEY="")
        print(f"    {log.strip()}")
        expect("without a key it is not green", code == 2 and
               hub.statuses[sha][0]["state"] == "error", log)
        code, said = runner.woken(214, "pull_request", SHOW_WORDS="yes")
        expect("a word for true or false that is neither stops it", code == 2 and
               "show-words can be" in said, said)

        # What every process was started with, and every file that is left.
        started = runner.started.read_text()
        expect("git and crag were seen", "git fetch" in started and "crag check --github" in started)
        for seen in ("A SECRET IS IN A FILE", "GIT HAS THE KEY"):
            expect(f"never said while it ran: {seen}", seen not in started, started)
        left = {runner.started: started, "the log": "\n".join(runner.said)}
        for file in (runner.folder).rglob("*"):
            if file.is_file() and file.name != "secrets.txt" and runner.bin not in file.parents:
                left[file] = file.read_text(errors="replace")
        left["what GitHub was told"] = json.dumps([hub.comments, hub.statuses])
        for secret in secrets:
            for where, text in left.items():
                if secret in text:
                    fail(f"{secret[:12]}... is in {where}")
        expect("no secret is in an argument, a file, the log, a comment or a status", True)
        expect("nothing it fetched is left", list(runner.temp.iterdir()) == [])

        removed = team.run("core", "remove-member", CORE, "github")
        print(f"    {removed.strip()}")
        code, log = runner.woken(214, "pull_request_review")
        expect("a key that was taken back opens nothing", code == 2 and "does not open" in log, log)
        said = team.run("core", "log", CORE)
        expect("the team's log has the key", re.search(r"read key made github\n(.*\n)*.*removed github", said), said)
    finally:
        if serve:
            serve.terminate()
            serve.wait(30)
        shutil.rmtree(folder, ignore_errors=True)
    print("\nPASS", flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(str(Path(sys.argv[1]).resolve()))
