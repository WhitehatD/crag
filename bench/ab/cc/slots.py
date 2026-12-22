"""How many test sessions may be open: [run] sessions of this run's own, one while the machine is short of memory or of processor, and,
when [run] at_once is set, never more than that over every run on the machine, whoever started them.

A test session is a Claude Code started with a harness's own settings file (harness.json). The numbers are read anew each time, so they can
be changed while a run goes on."""
import contextlib, os, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from common import WINDOWS, settings

mine, lock = {}, threading.Lock()


def running(apart=()):
    """The process numbers of the test sessions alive now. A program one of them started is not another session. `apart`: beginnings of the
    private folders of a run that has places of its own, and is not counted."""
    import psutil
    found = {}
    for p in psutil.process_iter(["name", "cmdline", "ppid"]):
        line = p.info["cmdline"] or []
        own = next((a.replace("\\", "/") for a in line if a.endswith("harness.json")), None)
        if own and "claude" in (p.info["name"] or "").lower() and not own.lower().startswith(tuple(a.lower() for a in apart)):
            found[p.pid] = p.info["ppid"]
    return [p for p, up in found.items() if up not in found]


def places(run, free, busy, others=lambda: 0):
    """How many sessions this run may have open now, from its settings, the free memory in bytes and the processor's load in percent."""
    n = run["sessions"] if free >= 2.5e9 and busy <= 90 else 1
    return n if not run.get("at_once") else min(n, run["at_once"] - others())


def opened(cfg, start):
    """Wait for a free place, then `start()` a session: a Terminal."""
    import psutil
    while True:
        run = share(cfg)
        with lock:
            for pid in [p for p, t in mine.items() if not t.p.isalive()]:
                mine.pop(pid)
            if len(mine) < run["sessions"] and len(mine) < places(run, psutil.virtual_memory().available, psutil.cpu_percent(0.5), lambda: len([p for p in running(run.get("apart", [])) if p not in mine])):
                t = start()
                with contextlib.suppress(psutil.Error):
                    psutil.Process(t.pid).nice(psutil.BELOW_NORMAL_PRIORITY_CLASS if WINDOWS else 10)
                mine[t.pid] = t
                return t
        time.sleep(0.5)


def share(cfg):
    with contextlib.suppress(Exception):
        return {**cfg["run"], **{k: v for k, v in settings()["run"].items() if k in ("sessions", "at_once", "apart")}}
    return cfg["run"]
