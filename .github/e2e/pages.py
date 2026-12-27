"""The page a prompt is about, with the real program.

On computers of their own, each with a home, a ledger and a repository with pages:

  - killed: `crag tidy` is killed again and again while it reads the pages, with hooks and
    a save in between. Afterwards every prompt gets what it gets where nobody was killed,
    and no page was read twice
  - every_agent: each agent gets the page with its prompt, or with a search where it takes
    no text with a prompt
  - older: a ledger that an older crag made moves on by itself, and the older one still
    opens it. For this the older programs are given as well

    python pages.py <crag> [<older crag>]... [name of a part]...

Standard library only. Takes about a minute.
"""

import json
import random
import sqlite3
import subprocess
import sys
import time
from contextlib import closing, contextmanager
from pathlib import Path

from privacy import AGENTS, Folders, check, failed, git

AREAS = ("harbour", "ferry", "ticket", "kiosk", "winter", "crane", "buoy", "signal", "ramp", "tide")
THINGS = ("gate", "lamp", "ledger", "engine", "door", "radio")


def pages():
    """A page for each thing of each area, with one number that only it has."""
    out = {}
    for a, area in enumerate(AREAS):
        for t, thing in enumerate(THINGS):
            number = 1000 + 37 * (a * len(THINGS) + t)
            out[f"docs/{area}/{thing}.md"] = (
                f"# The {thing} of the {area}\n\nWhoever comes in the morning looks after the {thing} of the "
                f"{area}. Its number is {number}, and it is written on the back.\n\n## When it fails\n\n"
                f"The {area} has one spare {thing}, in the shed behind the office. Ask Emily for the key.\n")
    return out


PAGES = pages()


def asks(path):
    area, thing = Path(path).parts[1], Path(path).stem
    return f"what is the number of the {thing} of the {area}?"


def a_repository(c, name="app"):
    for path, text in PAGES.items():
        file = c.root / name / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8", newline="\n")
    git("init", "-q", at=c.root / name)
    git("add", ".", at=c.root / name)
    git("commit", "-q", "-m", "first", at=c.root / name)


def number(path):
    return PAGES[path].split("Its number is ")[1].split(",")[0]


def page_in(said):
    return said.split("<crag-pages>")[1] if "<crag-pages>" in said else ""


def one(c, sql):
    with closing(sqlite3.connect(c.db, timeout=30)) as db:
        return db.execute(sql).fetchall()


def answers(c, crag=None):
    """What a few prompts get, each in a session of its own."""
    out = {}
    for n, path in enumerate(sorted(PAGES)[::7]):
        out[path] = page_in(c.typed(f"ask-{n}-{time.time_ns()}", "app", asks(path)))
    return out


def killed(crag, _):
    calm, c = (Folders(crag, name, "app") for name in ("calm", "killed"))
    for each in (calm, c):
        a_repository(each)
        check("before its pages are read a prompt gets none", "<crag-pages>" not in each.typed("first", "app"))
    calm.run("tidy", "--db", str(calm.db))
    # Which hooks started runs by themselves meanwhile does not matter: one is at it at a time.
    calm.run("index", "--db", str(calm.db))
    rng, read, slowest, went = random.Random(7), {}, 0.0, []
    # How long a run may last. A slow computer has read nothing by then, so each gets a little longer
    # until the first page is read.
    most = 1.0
    for n in range(40):
        p = subprocess.Popen([crag, "tidy", "--db", str(c.db)], env=c.env, cwd=c.home,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rng.uniform(0.0, most))
        began = time.monotonic()
        c.typed(f"k{n}", "app", asks(rng.choice(sorted(PAGES))))
        slowest = max(slowest, time.monotonic() - began)
        p.kill()
        p.wait()
        for text, entry in one(c, "SELECT id, entry FROM page_text WHERE version != 0"):
            if read.setdefault(text, entry) != entry:
                check("what was read once stays", False, text)
        went.append(len(read))
        most *= 1.0 if read else 1.15
    check("it goes on where it was killed", any(0 < n < len(PAGES) for n in went), went)
    code, said = c.run("index", "--db", str(c.db))
    check("and the rest after it", code == 0, said)
    check("each page is there once", one(c, "SELECT COUNT(*), COUNT(entry) FROM page_text") == [(len(PAGES),) * 2])
    check("nothing is left to do", one(c, "SELECT COUNT(*) FROM page_place WHERE stale OR looked_at <= 0") == [(0,)])
    check("the ledger is whole", one(c, "PRAGMA integrity_check") == [("ok",)])
    ours, theirs = answers(c), answers(calm)
    same = {p: ours[p].replace(c.at("app"), "") == theirs[p].replace(calm.at("app"), "") for p in ours}
    check("every prompt gets what it gets where nobody was killed", all(same.values()), same)
    right = [p for p in ours if number(p) in ours[p]]
    check(f"with the right number in it: {len(right)} of {len(ours)}", len(right) == len(ours), ours)
    failures = one(c, "SELECT COALESCE(SUM(errored), 0) FROM harness_sightings")
    check("and no hook failed", failures == [(0,)], failures)
    print(f"     the slowest prompt meanwhile took {slowest * 1000:.0f} ms")


def every_agent(crag, _):
    c = Folders(crag, "agents", "app")
    a_repository(c)
    c.typed("first", "app")
    c.run("index", "--db", str(c.db))
    path = "docs/ferry/lamp.md"
    listed = subprocess.run([crag, "agents", "--json"], env=c.env, capture_output=True, text=True)
    gets = {a["id"]: a["notes_with_prompt"] for a in json.loads(listed.stdout)["agents"]}
    check("every agent is asked", set(gets) == set(AGENTS), (sorted(gets), sorted(AGENTS)))
    for agent, (names, _) in AGENTS.items():
        folder = c.at("app")
        body = {names["session"]: f"s-{agent}", names["prompt"]: asks(path), **names.get("also", {})}
        if agent != "devin":
            body[names["folder"]] = [folder] if names["folder"] == "workspace_roots" else folder
        said = c.hook(agent, "prompt", body, folder)
        found = search(c, agent, asks(path))
        way = "its prompt" if gets[agent] else "a search"
        got = (number(path) in said, number(path) in found)
        check(f"{agent} gets the page with {way}, and once", got == (gets[agent], not gets[agent]), (said, found))


def search(c, client, query):
    """A search of an agent that has just started its bridge."""
    said = [{"jsonrpc": "2.0", "id": 1, "method": "initialize",
             "params": {"clientInfo": {"name": client}, "capabilities": {}}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
             "params": {"name": "recall", "arguments": {"query": query}}}]
    done = subprocess.run([c.crag, "mcp", "--harness", client], env=c.env, cwd=c.at("app"), capture_output=True,
                          input="".join(json.dumps(m) + "\n" for m in said), text=True, timeout=60)
    return json.loads(done.stdout.splitlines()[-1])["result"]["content"][0]["text"]


@contextmanager
def its_daemon(c, version):
    """What a crag before 1.1 has to have running, on the port they all use: its hooks only ask it."""
    if not version.startswith("crag 1.0"):
        yield
        return
    c.env["CRAG_DB"] = str(c.db)
    c.run("init", "--no-service")
    daemon = subprocess.Popen([c.crag, "daemon"], env=c.env, cwd=c.home,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(12)
        yield
    finally:
        daemon.terminate()
        daemon.wait()


def older(crag, programs):
    for before in programs:
        version = subprocess.run([before, "--version"], capture_output=True, text=True).stdout.strip()
        c = Folders(crag, "older", "app")
        a_repository(c)
        for file in c.own.glob("engine.db*"):
            file.unlink()
        c.crag = before
        with its_daemon(c, version):
            c.typed("before", "app", "the kiosk opens at nine")
        schema = one(c, "PRAGMA user_version")[0][0]
        c.crag = crag
        if schema < 82:
            # It takes longer than a hook may, so the first one starts a run and says so.
            c.run("tidy", "--db", str(c.db))
        c.typed("after", "app", "and on Sundays at ten")
        now = one(c, "PRAGMA user_version")[0][0]
        check(f"a ledger of {version} (v{schema}) moves on to v{now} with the first prompt", now >= 84 > schema)
        code, said = c.run("index", "--db", str(c.db))
        check("and its pages are read", code == 0, said)
        path = "docs/tide/radio.md"
        said = c.typed("asks", "app", asks(path))
        check("and its prompts get pages", number(path) in said, said)
        found = search(c, "codex", "when does the kiosk open?")
        check("what was in it is there", "opens at nine" in found, found)
        if schema >= 82:
            c.crag = before
            said = c.typed("back", "app", "when does the kiosk open?")
            code, status = c.run("status", "--db", str(c.db))
            check(f"{version} opens it afterwards", code == 0 and "failed" not in said and f"v{now}" in status, status)


PARTS = (killed, every_agent, older)


def main(*given):
    names = [part.__name__ for part in PARTS]
    crag, *before = [str(Path(g).resolve()) for g in given if g not in names]
    for part in PARTS:
        if not set(given) & set(names) or part.__name__ in given:
            print(f"\n--- {part.__name__}", flush=True)
            part(crag, before)
    if failed:
        sys.exit(f"\n{len(failed)} failed:\n  " + "\n  ".join(failed))
    print("\nOK")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    main(*sys.argv[1:])
