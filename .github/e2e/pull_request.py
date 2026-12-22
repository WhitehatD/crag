"""Answer a pull request with the real program, and look for what must not come out.

crag, `crag serve`, git and the scripts of the action are the real ones, each in a
process of its own as on a runner. GitHub is this script: it answers the calls crag
makes, and hands the repository out over HTTP to whoever has the token of the
workflow. The tests of the crate go through every case. This is about what only the
whole shows: the arguments of every process, the files left on the machine, and the
commits coming over the network.

    python pull_request.py <crag>

Linux, with git and bash. Standard library only.
"""

import base64
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ACTION = ROOT / "check"
REPO = "acme/shop"
CORE = "acme/backend"
TOKEN = "ghs_theTokenOfThisWorkflow"
ADMIN = "an admin token for a server of this test"
TOTAL = "src/checkout/total.ts"
TAX = "Prices include tax. Don't add it at checkout."
OTHER = "The acquisition is announced in March"
WAITS = "Waiting for Emily Carter to review 1 decision"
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
        if given != f"Bearer {TOKEN}":
            return self.reply(request, 401, b'{"message": "Bad credentials"}')
        status, reply = self.api(request.command, path, query, json.loads(body or b"null"))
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

    def api(self, method, path, query, body):
        if path == "/graphql":
            if "viewer" in body["query"]:
                return 200, {"data": {"viewer": {"login": "github-actions[bot]"}}}
            by = {"commit": {"authors": {"nodes": [{"user": {"login": "joshmiller"}}]},
                             "committer": {"user": None}}}
            return 200, {"data": {"repository": {"pullRequest": {
                "timelineItems": {"nodes": []},
                "commits": {"pageInfo": {"hasNextPage": False, "endCursor": "MQ"}, "nodes": [by]},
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
                n = len(self.comments) + 1
                self.comments.append({
                    "id": n, "body": body["body"], "html_url": f"{self.url}/pull/{number}#{n}",
                    "user": {"login": "github-actions[bot]", "type": "Bot"}})
                return 201, self.comments[-1]
            case "PATCH", "issues", "comments", number:
                self.comments[int(number) - 1]["body"] = body["body"]
                return 200, self.comments[int(number) - 1]
            case "GET", "commits", sha, "status":
                return 200, {"statuses": self.statuses.get(sha, [])[:1]}
            case "POST", "statuses", sha:
                now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
                self.statuses.setdefault(sha, []).insert(0, {**body, "created_at": now})
                return 201, body
        fail(f"nobody expected {method} {path}")


# --- A team, its record and its repository

class Team:
    def __init__(self, crag, folder):
        self.crag, self.folder = crag, folder
        self.home, self.shop = folder / "home", folder / "work" / "shop"
        for made in (self.home, self.shop):
            made.mkdir(parents=True)
        self.env = {
            "PATH": os.environ["PATH"], "HOME": str(self.home), "CRAG_TELEMETRY": "off",
            "CRAG_DB": str(folder / "team.db"), "CRAG_SERVE_ADMIN_TOKEN": ADMIN,
            "HOSTNAME": "Emilys-MacBook", "GIT_AUTHOR_NAME": "Emily Carter",
            "GIT_AUTHOR_EMAIL": "1234567+emilycarter@users.noreply.github.com",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
        }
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

    def run(self, *args):
        return run([self.crag, *args], self.env, self.shop)

    def git(self, *args, cwd=None):
        return run(["git", *args], self.env, cwd or self.shop).strip()

    def beside(self, folder, path, text):
        """A repository of its own with one file in it."""
        file = folder / path
        file.parent.mkdir(parents=True)
        self.git("init", "-q", "-b", "main", cwd=folder)
        file.write_text(text)
        self.git("add", "-A", cwd=folder)
        self.git("commit", "-q", "-m", "its own", cwd=folder)
        return folder

    def write(self, path, text):
        file = self.shop / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "work")
        return self.git("rev-parse", "HEAD")

    def save(self, notes):
        """Saves notes through the bridge an agent starts, beside the daemon."""
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        daemon = subprocess.Popen([self.crag, "daemon", "--port", str(port)], env=self.env,
                                  cwd=self.home, stderr=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL)
        try:
            wait_for(self.crag, f"{url}/health", daemon)
            calls = [{"jsonrpc": "2.0", "id": 0, "method": "initialize",
                      "params": {"clientInfo": {"name": "e2e"}}}]
            calls += [{"jsonrpc": "2.0", "id": n, "method": "tools/call",
                       "params": {"name": "save", "arguments": note}}
                      for n, note in enumerate(notes, 1)]
            said = run([self.crag, "mcp", "--url", url], self.env, self.shop,
                       input="".join(json.dumps(call) + "\n" for call in calls))
            for reply in map(json.loads, said.splitlines()):
                if "error" in reply or reply["result"].get("isError"):
                    fail(f"a note was not saved: {reply}")
        finally:
            daemon.terminate()
            daemon.wait(30)


def wait_for(crag, url, process):
    deadline = time.time() + 60
    while subprocess.run([crag, "serve-health", url], capture_output=True).returncode != 0:
        if time.time() > deadline or process.poll() is not None:
            fail(f"nothing answers at {url}")
        time.sleep(0.2)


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
            "GITHUB_OUTPUT": str(folder / "output"), "WARN": "false", "SHOW_WORDS": "false",
            "RECORD": "",
        }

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
        return done.returncode, done.stdout + done.stderr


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
        team.save([
            {"headline": "The website adds the tax itself", "subject": "website.tax",
             "files": [str(website / TOTAL)], "story": "The website adds the tax itself."},
            {"headline": "The library rounds once", "subject": "lib.rounding",
             "files": [f"vendor/lib/{TOTAL}"], "story": "The library rounds once."},
            {"headline": TAX, "subject": "checkout.tax", "files": [TOTAL],
             "story": f"{TAX}\nThe total was too high for every customer in Europe."},
            {"headline": OTHER, "subject": "secret.plan", "files": ["src/other.ts"],
             "story": f"{OTHER}, and nobody outside knows."},
            {"headline": "The old names", "subject": "old.names", "story": "They are kept.",
             "files": [f"old/{n}.ts" for n in range(OLD)]},
        ])
        port = free_port()
        url = f"http://127.0.0.1:{port}"
        serve = subprocess.Popen(
            [crag, "serve", "--data", str(folder / "serve"), "--port", str(port)],
            env=team.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait_for(crag, f"{url}/health", serve)
        team.run("core", "share", CORE, "--server", url, "--admin-token", ADMIN)
        key = team.run("check", "key", CORE).strip()
        said = team.run("check", "setup")
        print("".join(f"    {line}\n" for line in said.splitlines()[:8]), end="")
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
        # A change that renames the file and writes in it: git has to look into both to
        # see that they are one, and fetches them for it.
        team.git("checkout", "-q", "-b", "rework")
        team.git("mv", TOTAL, "src/total.ts")
        file = team.shop / "src/total.ts"
        file.write_text(file.read_text() + "changed\n")
        sha = team.commit()
        team.git("push", "-q", str(there), "HEAD:refs/pull/214/head")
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
                   "secret.plan"]
        runner = Runner(crag, folder / "runner", hub, key, secrets)
        runner.can_see()

        # The files of setup as they are, with an approval from whoever it guessed.
        approved = [{"user": {"login": "emilycarter"}, "state": "APPROVED", "commit_id": sha}]
        hub.reviews[214] = approved
        code, log = runner.woken(214, "pull_request_review")
        print("".join(f"    {line}\n" for line in log.splitlines()), end="")
        guess = ("crag only guesses that Emilys-MacBook is Emily Carter, who is emilycarter on "
                 "GitHub.")
        expect("a guess answers for nobody", code == 0 and guess in log and
               hub.statuses[sha][0]["state"] == "failure", log)
        expect("and nobody is asked by a guess", not any("reviewers" in w for w in hub.writes),
               hub.writes)
        hub.reviews.clear()
        team.git("checkout", "-q", "main")
        team.write(".crag/check.toml", settings.replace("\nguess = true\n", "\n"))
        team.commit()
        team.git("push", "-q", str(there), "main")
        team.git("checkout", "-q", "rework")

        code, log = runner.woken(214, "pull_request")
        print("".join(f"    {line}\n" for line in log.splitlines()), end="")
        expect("the check looks and says so", code == 0 and WAITS in log, log)
        expect("a file of another repository is no file of this one", "1 decision" in WAITS and
               "website" not in hub.comments[0]["body"] and
               "library" not in hub.comments[0]["body"], hub.comments)
        expect("she is asked for a review", "POST pulls/214/requested_reviewers" in hub.writes,
               hub.writes)
        status = hub.statuses[sha][0]
        expect("the status is red", (status["state"], status["description"]) == ("failure", WAITS), status)
        expect("there is one comment", len(hub.comments) == 1, hub.comments)
        comment = hub.comments[0]["body"]
        print("".join(f"    {line}\n" for line in comment.splitlines()), end="")
        named = f"`src/total.ts`, which the note calls `{TOTAL}`"
        expect("it has the decision, and the file by both its names",
               "Prices include tax" in comment and named in comment, comment)
        code, log = runner.woken(214, "pull_request")
        expect("a second run writes nothing", code == 0 and hub.writes == [], hub.writes)
        hub.fetches = 0
        runner.woken(214, "pull_request")
        expect(f"{OLD} renames of long ago are not {OLD} questions", hub.fetches < OLD, hub.fetches)
        print(f"    git asked {hub.fetches} times")

        hub.reviews[214] = approved
        code, log = runner.woken(214, "pull_request_review")
        status = hub.statuses[sha][0]
        expect("the approval turns it green", status["state"] == "success", log)
        code, log = runner.woken(214, "pull_request_review", CRAG_CHECK_KEY="")
        print(f"    {log.strip()}")
        expect("without a key it is not green", code == 2 and
               hub.statuses[sha][0]["state"] == "error", log)
        code, said = runner.woken(214, "pull_request", WARN="yes")
        expect("a word for true or false that is neither stops it", code == 2 and "warn can be" in said, said)

        # What every process was started with, and every file that is left.
        started = runner.started.read_text()
        expect("git and crag were seen", "git fetch" in started and "crag check --github" in started)
        for told in ("A SECRET IS IN A FILE", "GIT HAS THE KEY"):
            expect(f"never said while it ran: {told}", told not in started, started)
        left = {runner.started: started}
        for file in (runner.folder).rglob("*"):
            if file.is_file() and file.name != "secrets.txt" and runner.bin not in file.parents:
                left[file] = file.read_text(errors="replace")
        left["what GitHub was told"] = json.dumps([hub.comments, hub.statuses])
        for secret in secrets:
            for where, text in left.items():
                if secret in text:
                    fail(f"{secret[:12]}... is in {where}")
        expect("no secret is in an argument, a file, a comment or a status", True)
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
