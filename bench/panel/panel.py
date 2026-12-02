"""A live page of benchmark runs: what is running, for how long, its newest
lines, its scores and what it has spent.

  python panel.py serve [--port 8930]          the page, at http://127.0.0.1:8930
  python panel.py run NAME [--note T] -- CMD   run CMD as a recorded job

Each job is two files in out/: NAME.json (command, start, end, exit code) and
NAME.log (everything it printed). The page reads them every two seconds, so a
job started from any shell shows up, and a finished one stays on the page.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "out")
SCORE = re.compile(r"score|%|accuracy|result|top \d+|hook ", re.I)
SPENT = re.compile(r"\$(\d+\.\d+)")


def meta_path(name):
    return os.path.join(OUT, f"{name}.json")


def write(name, meta):
    tmp = meta_path(name) + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(meta, f)
    os.replace(tmp, meta_path(name))


def run(name, note, cmd):
    os.makedirs(OUT, exist_ok=True)
    log = os.path.join(OUT, f"{name}.log")
    meta = {"name": name, "note": note, "cmd": " ".join(cmd), "cwd": os.getcwd(),
            "started": time.time(), "finished": None, "exit": None}
    with open(log, "w", encoding="utf-8", errors="replace") as fh:
        env = dict(os.environ, PYTHONUNBUFFERED="1")
        # Windows finds `bash` or `node` only by full path
        cmd = [shutil.which(cmd[0]) or cmd[0]] + cmd[1:]
        p = subprocess.Popen(cmd, stdout=fh, stderr=subprocess.STDOUT, env=env)
        meta["pid"] = p.pid
        write(name, meta)
        code = p.wait()
    meta.update(finished=time.time(), exit=code)
    write(name, meta)
    return code


def tail(path, n=4000):
    try:
        with open(path, "rb") as f:
            f.seek(0, 2)
            size = f.tell()
            f.seek(max(0, size - 200_000))
            text = f.read().decode("utf-8", "replace")
    except OSError:
        return []
    return text.replace("\r", "\n").splitlines()[-n:]


def alive(pid):
    if os.name == "nt":
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH"], capture_output=True, text=True).stdout
        return str(pid) in out
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def jobs():
    out = []
    if not os.path.isdir(OUT):
        return out
    for fn in os.listdir(OUT):
        if not fn.endswith(".json"):
            continue
        try:
            with open(os.path.join(OUT, fn), encoding="utf-8") as f:
                m = json.load(f)
        except (OSError, ValueError):
            continue
        lines = [l for l in tail(os.path.join(OUT, m["name"] + ".log")) if l.strip()]
        spent = [float(x) for l in lines for x in SPENT.findall(l)]
        m["last"] = lines[-14:]
        m["scores"] = [l.strip() for l in lines if SCORE.search(l)][-12:]
        m["spent"] = spent[-1] if spent else None
        m["lines"] = len(lines)
        # a job killed before it could record its end is shown as stopped, not running
        if m["finished"] is None and m.get("pid") and not alive(m["pid"]):
            m["finished"] = os.path.getmtime(os.path.join(OUT, m["name"] + ".log"))
            m["exit"] = "stopped"
        out.append(m)
    out.sort(key=lambda m: (m["finished"] is not None, -m["started"]))
    return out


PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>crag runs</title>
<meta name="viewport" content="width=device-width,initial-scale=1">
<style>
body{margin:0;background:#0a0a0a;color:#e4e4e7;font:14px/1.5 ui-sans-serif,system-ui,sans-serif}
main{max-width:1100px;margin:0 auto;padding:28px 20px}
h1{font-size:20px;margin:0 0 4px}.sub{color:#71717a;margin:0 0 24px}
.job{border-top:1px solid #27272a;padding:18px 0}
.head{display:flex;gap:12px;align-items:baseline;flex-wrap:wrap}
.name{font-weight:600;font-size:16px}.note{color:#a1a1aa}
.st{font-size:12px;padding:1px 8px;border-radius:99px}
.running{background:#083344;color:#67e8f9}.ok{background:#052e16;color:#86efac}.bad{background:#450a0a;color:#fca5a5}
.el{margin-left:auto;font-variant-numeric:tabular-nums;color:#e4e4e7;font-size:16px}
.meta{color:#71717a;font-size:12px;margin-top:2px;word-break:break-all}
.scores{margin:10px 0 0;color:#67e8f9;font:12.5px/1.6 ui-monospace,monospace;white-space:pre-wrap;word-break:break-word}
pre{margin:8px 0 0;background:#111113;border-radius:8px;padding:10px 12px;color:#a1a1aa;font:12px/1.5 ui-monospace,monospace;
white-space:pre-wrap;word-break:break-word;max-height:220px;overflow:auto}
.dot{display:inline-block;width:7px;height:7px;border-radius:50%;background:#22d3ee;margin-right:6px;animation:p 1.4s infinite}
@keyframes p{50%{opacity:.25}}
</style></head><body><main>
<h1>crag benchmark runs</h1><p class="sub" id="sum">loading</p><div id="jobs"></div></main>
<script>
let data=[];const fmt=s=>{s=Math.max(0,Math.floor(s));const h=Math.floor(s/3600),m=Math.floor(s%3600/60),x=s%60;
return (h?h+'h ':'')+(h||m?m+'m ':'')+x+'s'};
const esc=t=>t.replace(/[&<>]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;'}[c]));
function draw(){const now=Date.now()/1000;let run=0,spent=0;
document.getElementById('jobs').innerHTML=data.map(j=>{const live=j.finished==null;if(live)run++;if(j.spent)spent+=j.spent;
const st=live?'<span class="st running"><span class="dot"></span>running</span>':j.exit===0?'<span class="st ok">done</span>':j.exit==='stopped'?'<span class="st bad">stopped</span>':'<span class="st bad">exit '+j.exit+'</span>';
const el=fmt((j.finished||now)-j.started);
return `<div class="job"><div class="head"><span class="name">${esc(j.name)}</span>${st}<span class="note">${esc(j.note||'')}</span>
<span class="el">${el}${j.spent!=null?' · $'+j.spent.toFixed(2):''}</span></div>
<div class="meta">started ${new Date(j.started*1000).toLocaleTimeString()} · ${j.lines} lines · ${esc(j.cmd)}</div>
${j.scores.length?`<div class="scores">${esc(j.scores.join('\\n'))}</div>`:''}
<pre>${esc(j.last.join('\\n'))}</pre></div>`}).join('');
document.getElementById('sum').textContent=`${run} running · ${data.length-run} finished`+(spent?` · $${spent.toFixed(2)} spent where reported`:'')}
async function load(){try{data=await (await fetch('/api/runs')).json()}catch(e){}draw()}
load();setInterval(load,2000);setInterval(draw,1000);
</script></body></html>"""


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/api/runs"):
            body, kind = json.dumps(jobs()).encode(), "application/json"
        else:
            body, kind = PAGE.encode(), "text/html; charset=utf-8"
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("serve")
    s.add_argument("--port", type=int, default=8930)
    r = sub.add_parser("run")
    r.add_argument("name")
    r.add_argument("--note", default="")
    # everything after `--` is the command, split off before argparse reads the options
    argv = sys.argv[1:]
    cut = argv.index("--") if "--" in argv else len(argv)
    command = argv[cut + 1:]
    a = ap.parse_args(argv[:cut])
    if a.cmd == "serve":
        os.makedirs(OUT, exist_ok=True)
        print(f"http://127.0.0.1:{a.port}", flush=True)
        ThreadingHTTPServer(("127.0.0.1", a.port), Handler).serve_forever()
    else:
        sys.exit(run(a.name, a.note, command))


if __name__ == "__main__":
    main()
