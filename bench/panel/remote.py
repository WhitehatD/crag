"""Stream a job running on a rented box into the local panel.

Every few seconds the remote log is copied over SSH into out/NAME.log, and
out/NAME.json is kept current, so `panel.py serve` shows the job beside the
local ones. Stops when the remote log prints its summary line or the remote
process is gone.

  python remote.py NAME --ssh "-p 24020 root@HOST" --log /root/evals/runs/x.log \
      --pid-file /root/evals/runs/x.pid --note "..."
"""
import argparse
import json
import os
import subprocess
import time

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("name")
    ap.add_argument("--ssh", required=True)
    ap.add_argument("--log", required=True)
    ap.add_argument("--pid-file", required=True)
    ap.add_argument("--note", default="")
    ap.add_argument("--every", type=float, default=10)
    a = ap.parse_args()
    os.makedirs(OUT, exist_ok=True)
    meta_path = os.path.join(OUT, f"{a.name}.json")
    meta = {"name": a.name, "note": a.note, "cmd": f"remote: {a.log}", "cwd": "rented box",
            "started": time.time(), "finished": None, "exit": None, "pid": None}
    json.dump(meta, open(meta_path, "w"))
    ssh = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=20", *a.ssh.split()]
    while True:
        r = subprocess.run(ssh + [f"cat {a.log} 2>/dev/null; echo; echo __ALIVE__ $(kill -0 $(cat {a.pid_file} 2>/dev/null) "
                                  f"2>/dev/null && echo yes || echo no)"], capture_output=True, text=True,
                           encoding="utf-8", errors="replace")
        lines = [l for l in r.stdout.splitlines() if not l.startswith(("Welcome to vast.ai", "Have fun"))]
        alive = next((l.split()[1] for l in lines if l.startswith("__ALIVE__")), "yes")
        body = "\n".join(l for l in lines if not l.startswith("__ALIVE__"))
        open(os.path.join(OUT, f"{a.name}.log"), "w", encoding="utf-8").write(body)
        if alive == "no":
            meta["finished"], meta["exit"] = time.time(), 0
            json.dump(meta, open(meta_path, "w"))
            return
        time.sleep(a.every)


if __name__ == "__main__":
    main()
