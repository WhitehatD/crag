"""Load one crag daemon the way a machine full of agents does, and measure
whether it keeps answering.

  python daemon.py --crag <binary> --ledger <copy.db> [--port 8799] [--agents 20]

It copies the ledger into a work folder, starts its own daemon on it with a
home of its own (never the real one), and runs four phases:

  calm    agents fire hook calls and recalls, each on a new connection with
          the hook's own timeout, gone when it passes
  backup  the same, while the ledger is copied in one step with SQLite's
          backup API and the copy is then checked whole
  held    the same, while another process holds SQLite's write lock
  after   the same, once the lock is released

A probe asks /health four times a second throughout. Never point it at a
daemon someone uses: it refuses port 8786.
"""
import argparse
import collections
import http.client
import json
import os
import random
import shutil
import socket
import sqlite3
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * p))] if xs else float("nan")


class Load:
    def __init__(self, a):
        self.a = a
        self.phase = "calm"
        self.stop = False
        self.lock = threading.Lock()
        self.calls = collections.defaultdict(list)  # (phase, path) -> [(outcome, ms)]
        self.token = ""
        self.transcripts = Path(a.work) / "transcripts"

    def call(self, path, body, timeout, note=True):
        """One request on one new connection, closed at `timeout` as a hook does."""
        phase, t = self.phase, time.perf_counter()
        c = http.client.HTTPConnection("127.0.0.1", self.a.port, timeout=timeout)
        try:
            h = {"content-type": "application/json", "authorization": "Bearer " + self.token,
                 "x-crag-cwd": "D:/load/project", "x-crag-harness": "claude-code"}
            c.request("GET" if body is None else "POST", path, None if body is None else json.dumps(body), h)
            left = timeout - (time.perf_counter() - t)
            c.sock.settimeout(max(left, 0.001))
            r = c.getresponse()
            data = r.read()
            out = "ok" if r.status == 200 else f"http {r.status}"
        except (TimeoutError, socket.timeout):
            data, out = b"", "timeout"
        except OSError:
            data, out = b"", "refused"
        except http.client.HTTPException:
            data, out = b"", "broken"
        finally:
            c.close()
        if note:
            with self.lock:
                self.calls[(phase, path)].append((out, (time.perf_counter() - t) * 1000))
        return out, data

    def agent(self, i):
        rnd = random.Random(i)
        sid = f"load-{i}"
        transcript = self.transcripts / f"{sid}.jsonl"
        n = 0
        words = QUERIES
        while not self.stop:
            n += 1
            f = f"src/file{rnd.randrange(40)}.rs"
            # A tool call: before, observe, touch, after, sighting.
            self.call("/before", {"paths": [f"D:/load/project/{f}"]}, 5)
            text = " ".join(rnd.choice(words) for _ in range(40)) + "\n" + "line of output\n" * 200
            self.call("/observe", {"folder": "D:/load/project", "project": "load", "harness": "claude-code",
                                   "session_id": sid, "seen": "tool", "tool": "Bash",
                                   "subject": f"cat {f}", "text": text}, 0.3)
            self.call("/touch", {"session_id": sid, "call": {"project": "load", "tool": "Edit", "subject": f},
                                 "touched": [{"project": "load", "path": f, "tool": "Edit"}]}, 5)
            self.call("/after", {"session_id": sid, "touched": [{"project": "load", "path": f, "tool": "Edit"}]}, 0.3)
            self.call("/sighting", {"harness": "claude-code", "event": "post-tool", "reading": "understood",
                                    "cwd": "D:/load/project", "session": sid, "elapsed_ms": 40}, 0.5)
            if n % 3 == 0:
                q = " ".join(rnd.choice(words) for _ in range(rnd.choice([6, 12, 60])))
                hook = rnd.random() < 0.6
                body = {"query": q, "limit": 8}
                if hook:
                    body.update(wait_ms=4200, reports_shown=True, notes_only=True, full=3, said=6)
                self.call("/observe", {"folder": "D:/load/project", "project": "load", "harness": "claude-code",
                                       "session_id": sid, "seen": "message", "text": q}, 0.3)
                self.call("/recall", body, 5 if hook else 30)
                # The turn ends: the transcript holds the prompt by now, and
                # the daemon is asked to read from it who wrote it.
                with open(transcript, "a", encoding="utf-8") as t:
                    t.write(json.dumps({"type": "user", "sessionId": sid, "promptId": f"{sid}-{n}",
                                        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                                        "origin": {"kind": "human"}, "message": {"content": q}}) + "\n")
                self.call("/authors", {"harness": "claude-code", "session_id": sid,
                                       "transcript_path": str(transcript)}, 0.3)
            if n % 12 == 0:
                _, said = self.call("/save", {
                    "story": f"Load note {i}-{n}: " + " ".join(rnd.choice(words) for _ in range(60)),
                    "headline": f"load note {i}-{n}", "subject": f"load.{i}", "project": "load"}, 30)
                # The hook after it says which session that was, and the note is signed.
                saved = json.loads(said or b"{}").get("source_id")
                if saved:
                    self.call("/edited", {"session_id": sid, "note": saved}, 0.5)
            time.sleep(rnd.uniform(0.05, self.a.think))

    def probe(self):
        while not self.stop:
            self.call("/health", None, 2)
            time.sleep(0.25)


def close_wait(port):
    try:
        out = subprocess.run(["netstat", "-ano", "-p", "TCP"], capture_output=True, text=True).stdout
    except FileNotFoundError:
        return "not counted: there is no netstat here"
    n = collections.Counter()
    for line in out.splitlines():
        p = line.split()
        if len(p) >= 5 and p[1].endswith(f":{port}"):
            n[p[3]] += 1
    return dict(n)


def wal(db):
    f = Path(f"{db}-wal")
    return round(f.stat().st_size / 1e6) if f.exists() else 0


def back_up(db, to):
    """Copy the ledger and check the copy, as a backup job does. In one step,
    the default: copied in several, a write by the daemon between two of them
    starts the copy over, and under this load it never ends."""
    t = time.time()
    src, dst = sqlite3.connect(f"file:{db}?mode=ro", uri=True), sqlite3.connect(to)
    src.backup(dst)
    src.close()
    copied, grown = time.time() - t, wal(db)
    ok = dst.execute("PRAGMA integrity_check").fetchone()[0]
    dst.close()
    print(f"backup copied in {copied:.1f} s (wal {grown} MB then), checked in {time.time() - t - copied:.1f} s: {ok}",
          flush=True)


def signed(db):
    """How many of the agents' notes are in the signed record."""
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    try:
        n, done = c.execute("SELECT COUNT(*), COUNT(entry) FROM note_origin o JOIN insights i ON i.id = o.note_id"
                            " WHERE i.headline LIKE 'load note %'").fetchone()
        return f"{done} of {n}"
    except sqlite3.OperationalError:
        return "none: this crag keeps no record"
    finally:
        c.close()


def settled(db):
    """How many of the agents' prompts have been given their author."""
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    n, given = c.execute("SELECT COUNT(*), COUNT(said_by) FROM observations"
                         " WHERE seen = 'message' AND session_id LIKE 'load-%'").fetchone()
    c.close()
    return f"{given} of {n}"


def queries(db):
    """Real words from the ledger, so a recall reads what a real one reads."""
    c = sqlite3.connect(db)
    text = " ".join(r[0] for r in c.execute("SELECT content FROM insights ORDER BY id DESC LIMIT 300"))
    c.close()
    ws = [w.strip(".,;:()\"'`*") for w in text.split()]
    return [w for w in ws if len(w) > 3 and w.isalnum()] or ["ledger", "daemon", "recall", "note"]


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--crag", required=True)
    p.add_argument("--ledger", required=True)
    p.add_argument("--models")
    p.add_argument("--port", type=int, default=8799)
    p.add_argument("--agents", type=int, default=20)
    p.add_argument("--think", type=float, default=0.6)
    p.add_argument("--calm", type=float, default=15)
    p.add_argument("--held", type=float, default=20)
    p.add_argument("--after", type=float, default=15)
    p.add_argument("--work", default=str(HERE / "out"))
    a = p.parse_args()
    if a.port == 8786:
        sys.exit("port 8786 is someone's memory")
    work = Path(a.work)
    shutil.rmtree(work, ignore_errors=True)
    (work / "home" / ".crag").mkdir(parents=True)
    (work / "transcripts").mkdir()
    if a.models:
        shutil.copytree(a.models, work / "home" / ".crag" / "models")
    db = work / "engine.db"
    shutil.copyfile(a.ledger, db)
    global QUERIES
    QUERIES = queries(db)
    env = dict(os.environ, HOME=str(work / "home"), USERPROFILE=str(work / "home"), DO_NOT_TRACK="1",
               CRAG_TELEMETRY="off")
    log = open(work / "daemon.log", "w")
    d = subprocess.Popen([a.crag, "daemon", "--db", str(db), "--port", str(a.port)], env=env, stdout=log, stderr=log)
    load = Load(a)
    try:
        tok = work / "home" / ".crag" / f"daemon-{a.port}.token"
        t = time.time()
        while time.time() - t < 120:
            if load.call("/health", None, 1, note=False)[0] == "ok":
                break
            time.sleep(0.3)
        else:
            sys.exit("the daemon never answered")
        load.token = tok.read_text().strip()
        threads = [threading.Thread(target=load.agent, args=(i,), daemon=True) for i in range(a.agents)]
        threads.append(threading.Thread(target=load.probe, daemon=True))
        for th in threads:
            th.start()
        time.sleep(a.calm)
        print(f"wal after calm {wal(db)} MB", flush=True)

        load.phase = "backup"
        back_up(db, work / "backup.db")

        load.phase = "held"
        holder = sqlite3.connect(db, isolation_level=None, timeout=60)
        holder.execute("BEGIN IMMEDIATE")
        time.sleep(a.held / 2)
        print("sockets while held:", close_wait(a.port), flush=True)
        time.sleep(a.held / 2)
        holder.execute("ROLLBACK")
        holder.close()
        load.phase = "after"
        t = time.time()
        while load.call("/health", None, 2, note=False)[0] != "ok" and time.time() - t < 120:
            time.sleep(0.1)
        print(f"/health answered {time.time() - t:.1f} s after the lock was released", flush=True)
        time.sleep(a.after)
        load.stop = True
        for th in threads:
            th.join(35)
        print(f"wal at the end {wal(db)} MB")
        print("sockets at the end:", close_wait(a.port))
        print("prompts given their author:", settled(db))
        print("notes signed:", signed(db))
        out, data = load.call("/health", None, 5, note=False)
        print("health:", data.decode()[:900] if out == "ok" else out)
    finally:
        d.terminate()
        d.wait()
        log.close()
        slow = [line for line in open(log.name, encoding="utf-8", errors="replace") if "had the writer" in line]
        print("".join(slow), end="")
    print(f"\n{'phase':<8}{'call':<12}{'n':>6}{'ok':>7}{'busy':>6}{'timeout':>8}{'other':>6}{'p50 ms':>9}{'p99 ms':>9}{'max ms':>9}")
    for phase in ("calm", "backup", "held", "after"):
        for (ph, path), rows in sorted(load.calls.items()):
            if ph != phase:
                continue
            n = collections.Counter(o for o, _ in rows)
            ms = [m for _, m in rows]
            other = len(rows) - n["ok"] - n["http 503"] - n["timeout"]
            print(f"{phase:<8}{path:<12}{len(rows):>6}{n['ok']:>7}{n['http 503']:>6}{n['timeout']:>8}{other:>6}"
                  f"{pct(ms, .5):>9.0f}{pct(ms, .99):>9.0f}{max(ms):>9.0f}")


if __name__ == "__main__":
    main()
