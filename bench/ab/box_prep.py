"""Prepare the event stream for a Linux machine. Transcripts name Windows folders (D:\\playground\\crag);
systems that read the folder (crag's and agentmemory's hooks, claude-mem) find the project from the
git repository it sits in. This maps every folder to /w/<drive>/<path> and lists, for each, the
repository root it had on the recording machine, so the same layout of repositories is recreated
there for every system alike.

Writes box/events.jsonl and box/cases.json (folders mapped) and box/repos.txt (repository roots,
mapped), box/dirs.txt (every folder, mapped). Run on the machine that recorded the transcripts."""
import json, os, subprocess, sys
sys.stdout.reconfigure(encoding="utf-8")
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "box")
os.makedirs(OUT, exist_ok=True)


def linux(p):
    p = (p or "").replace("\\", "/")
    if len(p) >= 2 and p[1] == ":":
        p = f"/w/{p[0].upper()}{p[2:]}"
    return p.rstrip("/") or "/w"


cwds = set()
for line in open(os.path.join(HERE, "events.jsonl"), encoding="utf-8"):
    cwds.add(json.loads(line)["cwd"])
repos, dirs = set(), set()
for c in sorted(cwds):
    if not c:
        continue
    dirs.add(linux(c))
    r = subprocess.run(["git", "-C", c, "rev-parse", "--show-toplevel"], capture_output=True, text=True)
    if r.returncode == 0 and r.stdout.strip():
        repos.add(linux(r.stdout.strip()))
with open(os.path.join(OUT, "events.jsonl"), "w", encoding="utf-8") as f:
    for line in open(os.path.join(HERE, "events.jsonl"), encoding="utf-8"):
        e = json.loads(line)
        e["cwd"] = linux(e["cwd"])
        f.write(json.dumps(e, ensure_ascii=False) + "\n")
cases = json.load(open(os.path.join(HERE, "cases.json"), encoding="utf-8"))
for c in cases:
    c["cwd"] = linux(c["cwd"])
json.dump(cases, open(os.path.join(OUT, "cases.json"), "w", encoding="utf-8"), ensure_ascii=False)
open(os.path.join(OUT, "repos.txt"), "w", encoding="utf-8").write("\n".join(sorted(repos)) + "\n")
open(os.path.join(OUT, "dirs.txt"), "w", encoding="utf-8").write("\n".join(sorted(dirs)) + "\n")
print(f"{len(cwds)} folders, {len(repos)} repositories")
