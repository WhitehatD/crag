"""Which pull requests an agent gets, and which are left to people.

The script of the job `find` in check/workflows/crag-fix.yml, as it is there, against
answers of GitHub made up here. Bash and jq are the real ones, and `gh` is a few lines
that answer in its place. This is about what nobody can try with one account: a fork, a
stranger, and a comment that only looks like the one of crag.

    python repair.py

Linux, with bash and jq. Standard library only.
"""

import copy
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

WORKFLOW = Path(__file__).resolve().parents[2] / "check/workflows/crag-fix.yml"
text = WORKFLOW.read_text(encoding="utf8")
block = re.search(r"\n      - id: find\n.*?\n        run: \|\n(.*?)\n\n  repair:\n", text, re.S).group(1)
script = "\n".join(line[10:] for line in block.split("\n"))

GH = r'''#!/usr/bin/env python3
import json, os, subprocess, sys
args, world = sys.argv[1:], json.load(open(os.environ["WORLD"]))
jq = args[args.index("--jq") + 1] if "--jq" in args else "."
path = next(a for a in args[1:] if a == "graphql" or a.startswith("repos/"))
if "-X" in args or any(a.startswith("body=") for a in args):
    how = args[args.index("-X") + 1]
    body = next(a for a in args if a.startswith("body="))[5:]
    with open(os.environ["WORLD"] + ".writes", "a") as f:
        f.write(json.dumps([how, path, body]) + "\n")
    print(4711); sys.exit()
if path == "graphql":
    answer = {"data": {"repository": {"pullRequests": {"nodes": world["pulls"]}}}}
elif path.endswith("/permission"):
    answer = world["may"].get(path.split("/")[-2])
elif "/issues/comments/" in path:
    answer = world["comments"].get(path.split("/")[-1])
else:
    answer = world["under"].get(path.split("/")[-2], [])
if answer is None:
    print('{"message":"Not Found"}'); print("gh: Not Found (HTTP 404)", file=sys.stderr); sys.exit(1)
sys.exit(subprocess.run(["jq", "-r", jq], input=json.dumps(answer), text=True).returncode)
'''

HEAD = "a" * 40
SAYS = "<!-- crag check -->\n<!-- crag asked emilycarter -->\n**Ask Emily Carter first**\n\n> Words\n\n- [ ] Look again now\n"


def world(**change):
    pull = {"number": 12, "isDraft": False, "isCrossRepository": False, "headRefName": "fix", "headRefOid": HEAD,
            "baseRefName": "main", "author": {"login": "another-agent"},
            "commits": {"nodes": [{"commit": {"status": {"context": {
                "state": "FAILURE", "targetUrl": "https://github.com/a/b/pull/12#issuecomment-99"}}}}]}}
    comment = {"id": 99, "body": SAYS, "user": {"login": "github-actions[bot]", "type": "Bot"},
               "issue_url": "https://api.github.com/repos/a/b/issues/12"}
    made = {"pulls": [pull], "comments": {"99": comment}, "under": {}, "may": {"josh": {"permission": "write"}}, "woken": "josh josh"}
    pull.update(change.pop("pull", {}))
    comment.update(change.pop("comment", {}))
    if "context" in change:
        pull["commits"]["nodes"][0]["commit"]["status"] = change.pop("context")
    made.update(change)
    return made


def run(made):
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "gh").write_text(GH)
        (folder / "gh").chmod(0o755)
        (folder / "world").write_text(json.dumps(made))
        env = {"PATH": f"{folder}:{os.environ['PATH']}", "WORLD": str(folder / "world"), "GITHUB_OUTPUT": str(folder / "out"),
               "DEFAULT": "main", "WOKEN_BY": made["woken"], "TRIES": "2", "RUN": "https://run", "GH_REPO": "a/b"}
        done = subprocess.run(["bash", "-e", "-c", script], env=env, cwd=folder, capture_output=True, text=True)
        out = (folder / "out").read_text() if (folder / "out").exists() else ""
        writes = (folder / "world.writes").read_text().splitlines() if (folder / "world.writes").exists() else []
        return done, out, [json.loads(w) for w in writes]


failed = 0


def case(name, made, is_started, says="", writes=None):
    global failed
    done, out, wrote = run(made)
    ok = done.returncode == 0 and bool(out) == is_started and says in done.stdout
    ok = ok and (writes is None or len(wrote) == writes)
    failed += not ok
    print(f"{'ok  ' if ok else 'FAIL'} {name}: {'an agent starts' if out else 'none starts'}. {done.stdout.strip()}")
    if not ok:
        print(done.returncode, done.stderr, out, wrote)
    return out, wrote


own = lambda *shas, words="Words": [{"id": 5, "user": {"login": "github-actions[bot]"}, "body":
                                     f"<!-- crag fix -->\n<!-- tried {' '.join(shas)} -->\n{words}"}]
out, wrote = case("a pull request that waits", world(), True, writes=1)
print("    " + out.replace("\n", "\n    ").strip())
print("    " + wrote[0][2].replace("\n", "\n    "))
case("the same from an app, with the crag app writing the comment",
     world(woken="acme-agent[bot] acme-agent[bot]", comment={"user": {"login": "crag-check[bot]", "type": "Bot"}}), True)
case("woken by an agent that is no user, as Copilot", world(woken="Copilot Copilot"), True)
case("a fork", world(pull={"isCrossRepository": True}), False, writes=0)
case("a fork that was deleted", world(pull={"isCrossRepository": True, "author": None}), False, writes=0)
case("a draft", world(pull={"isDraft": True}), False, writes=0)
case("from the default branch into another", world(pull={"headRefName": "main", "baseRefName": "release"}), False, writes=0)
case("a stranger's review woke crag", world(may={"eve": {"permission": "read"}}, woken="eve eve"), False, "may not write here", 0)
case("somebody without any access", world(may={"eve": {"permission": "none"}}, woken="josh eve"), False, "may not write here", 0)
for state in ("SUCCESS", "ERROR", "PENDING"):
    case(f"a status that is {state}", world(context={"context": {"state": state, "targetUrl": "x#issuecomment-99"}}), False, writes=0)
case("no status yet", world(context=None), False, writes=0)
case("no status of crag", world(context={"context": None}), False, writes=0)
case("the status leads to a run, not to a comment", world(context={"context": {"state": "FAILURE", "targetUrl": "https://github.com/a/b/actions/runs/1"}}), False, "not for an agent", 0)
case("the status leads nowhere", world(context={"context": {"state": "FAILURE", "targetUrl": None}}), False, "not for an agent", 0)
case("the comment is gone", world(comments={}), False, "not for an agent", 0)
case("a comment by a person that looks like crag's", world(comment={"user": {"login": "eve", "type": "User"}}), False, "not for an agent", 0)
case("the comment of another pull request", world(comment={"issue_url": "https://api.github.com/repos/a/b/issues/112"}), False, "not for an agent", 0)
case("a comment that is something else", world(comment={"body": "Hello\n<!-- crag check -->"}), False, "not for an agent", 0)
case("whoever asked opened it", world(pull={"author": {"login": "EmilyCarter"}}), False, "not for an agent", 0)
case("one of two who asked opened it", world(pull={"author": {"login": "josh-m"}}, comment={"body": SAYS.replace("emilycarter -->", "emilycarter josh-m! -->")}), False, "not for an agent", 0)
case("two who asked, and neither opened it", world(comment={"body": SAYS.replace("emilycarter -->", "emilycarter josh-m! -->")}), True)
case("they approved an earlier version", world(comment={"body": SAYS.replace("emilycarter -->", "emilycarter@0a1b2c3d4e5f -->")}), False, "not for an agent", 0)
case("crag knows nobody who asked", world(comment={"body": SAYS.replace("<!-- crag asked emilycarter -->\n", "")}), False, "not for an agent", 0)
for unknown in ("crag does not know who emily is on GitHub. Add them to .crag/check.toml.", "crag only guesses that emily is Emily Carter, who is emily on GitHub."):
    case(f"'{unknown[:24]}...'", world(comment={"body": SAYS + "\n" + unknown}), False, "not for an agent", 0)
case("a note that says the same words", world(comment={"body": SAYS.replace("> Words", "> crag does not know who that is")}), True)
case("a comment somebody ticked on the website", world(comment={"body": SAYS.replace("\n", "\r\n")}), True)
case("tried on this commit", world(under={"12": own(HEAD)}), False, "has tried on this commit", 0)
_, wrote = case("tried on an earlier commit", world(under={"12": own("b" * 40)}), True, writes=1)
print("    " + json.dumps(wrote[0]))
_, wrote = case("tried twice", world(under={"12": own("b" * 40, "c" * 40)}), False, "has tried 2 times", 1)
print("    " + json.dumps(wrote[0]))
case("tried twice, and said so already", world(under={"12": own("b" * 40, "c" * 40, words=wrote[0][2].split("\n", 2)[2])}), False, "has tried 2 times", 0)
forged = own(HEAD)
forged[0]["user"]["login"] = "eve"
case("a comment of a person that says it was tried", world(under={"12": forged}), True)
two = world()
second = copy.deepcopy(two["pulls"][0])
second.update(number=13, headRefName="x;$(touch pwned)`id`", headRefOid="d" * 40)
second["commits"]["nodes"][0]["commit"]["status"]["context"]["targetUrl"] = "https://github.com/a/b/pull/13#issuecomment-98"
two["pulls"].append(second)
two["comments"]["98"] = {**two["comments"]["99"], "id": 98, "issue_url": "https://api.github.com/repos/a/b/issues/13"}
two["under"]["12"] = own(HEAD)
out, _ = case("the next one, with a branch that is called like a command", two, True, writes=1)
print("    " + out.replace("\n", "\n    ").strip())
case("none waits", world(pulls=[]), False, writes=0)
print("FAILED" if failed else "all as it should be")
sys.exit(failed > 0)
