"""Shared by every part of the Claude Code test: the settings, the environment a program gets, small helpers."""
import json, os, socket, subprocess, sys, time, tomllib, urllib.request
from datetime import datetime

HERE = os.path.dirname(os.path.abspath(__file__))
AB = os.path.dirname(HERE)
WINDOWS = os.name == "nt"
# The only values of the caller's environment a test program sees. Everything else (tokens, proxies,
# the CLAUDE_CODE_* values of a session that started the harness) stays out.
KEEP = ("SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATHEXT", "COMSPEC", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)",
        "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS", "LANG")


def merge(a, b):
    for k, v in b.items():
        a[k] = merge(a.get(k, {}), v) if isinstance(v, dict) and isinstance(a.get(k), dict) else v
    return a


def settings():
    """bench.toml, with <out>/local.toml (AB_CC_LOCAL) over it. Both folders become absolute."""
    cfg = tomllib.load(open(os.path.join(HERE, "bench.toml"), "rb"))
    local = os.environ.get("AB_CC_LOCAL") or os.path.join(HERE, cfg["out"], "local.toml")
    if os.path.exists(local):
        merge(cfg, tomllib.load(open(local, "rb")))
    for k in ("out", "data"):
        cfg[k] = slash(os.path.abspath(os.path.join(HERE, os.path.expanduser(cfg[k]))))
    os.makedirs(cfg["out"], exist_ok=True)
    ignore = os.path.join(cfg["out"], ".gitignore")
    if not os.path.exists(ignore):
        write(ignore, "*\n")  # everything in there is private
    return cfg


def slash(p):
    return p.replace("\\", "/")


def fill(x, **kw):
    """{name} in every string of x, and ~ at a string's start."""
    if isinstance(x, dict):
        return {k: fill(v, **kw) for k, v in x.items()}
    if isinstance(x, list):
        return [fill(v, **kw) for v in x]
    if not isinstance(x, str):
        return x
    for k, v in kw.items():
        x = x.replace("{" + k + "}", str(v))
    return slash(os.path.expanduser(x)) if x.startswith("~") else x


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def read_json(path, default=None):
    try:
        return json.load(open(path, encoding="utf-8"))
    except (OSError, ValueError):
        return default


def lines(path):
    """Every whole JSON line of a file; the last one may be half written."""
    if not os.path.exists(path):
        return
    for l in open(path, encoding="utf-8", errors="replace"):
        try:
            yield json.loads(l)
        except ValueError:
            pass


def epoch(ts):
    return datetime.fromisoformat(ts.replace("Z", "+00:00")).timestamp()


def git_dirs():
    """Where git and its shell are, for a PATH that holds nothing of the owner's own tools."""
    exec_path = subprocess.run(["git", "--exec-path"], capture_output=True, text=True).stdout.strip()
    top = exec_path.split("/mingw64/")[0].split("/libexec/")[0]
    return [f"{top}/cmd", f"{top}/bin", f"{top}/usr/bin"] if WINDOWS else [os.path.dirname(exec_path), "/usr/local/bin", "/usr/bin", "/bin"]


def base_env(home, path=()):
    """A small environment whose home, app data and temp folders are all inside `home`."""
    env = {k: v for k, v in os.environ.items() if k.upper() in KEEP}
    roots = [os.path.join(os.environ["SYSTEMROOT"], d) for d in ("System32", "", "System32/Wbem", "System32/WindowsPowerShell/v1.0")] if WINDOWS else []
    env["PATH"] = os.pathsep.join([*map(os.path.expanduser, path), *git_dirs(), *roots])
    own = {"HOME": "", "USERPROFILE": "", "APPDATA": "AppData/Roaming", "LOCALAPPDATA": "AppData/Local", "TEMP": "tmp", "TMP": "tmp", "TMPDIR": "tmp",
           "XDG_CONFIG_HOME": ".config", "XDG_DATA_HOME": ".local/share", "XDG_CACHE_HOME": ".cache"}
    for k, sub in own.items():
        env[k] = os.path.join(home, sub).rstrip("/\\")
        os.makedirs(env[k], exist_ok=True)
    env.update(USERNAME="dev", GIT_TERMINAL_PROMPT="0", GIT_OPTIONAL_LOCKS="0", NO_COLOR="1")
    return env


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http(url, body=None, headers=None, timeout=60):
    req = urllib.request.Request(url, data=None if body is None else json.dumps(body).encode(), headers={"content-type": "application/json", **(headers or {})})
    raw = urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=timeout).read()
    try:
        return json.loads(raw)
    except ValueError:
        return {}


def tree(pid):
    """A process and everything it started, each with its start time, so a reused number is never hit."""
    import psutil
    try:
        top = psutil.Process(pid)
        return [top, *top.children(recursive=True)]
    except psutil.Error:
        return []


def end(procs, wait=5):
    """End exactly these processes, by number and start time. Returns the numbers still running."""
    import psutil
    for p in procs:
        try:
            p.kill()  # psutil checks the start time first
        except psutil.Error:
            pass
    return [p.pid for p in psutil.wait_procs(procs, timeout=wait)[1]]


def yield_to_owner():
    """The harness, and all it starts, gives way to whatever the person at the machine is doing."""
    import psutil
    psutil.Process().nice(psutil.BELOW_NORMAL_PRIORITY_CLASS if WINDOWS else 10)


def say(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


sys.stdout.reconfigure(encoding="utf-8")
sys.path.append(os.path.join(AB, "out-cc", "lib"))  # pip install --target, for a machine whose Python should stay as it is
