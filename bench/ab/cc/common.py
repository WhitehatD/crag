"""Shared by every part of the Claude Code test: the settings, the environment a program gets, small helpers."""
import atexit, functools, glob, hashlib, json, os, re, shutil, socket, subprocess, sys, time, tomllib, urllib.request
from datetime import datetime

HERE = os.path.dirname(os.path.abspath(__file__))
AB = os.path.dirname(HERE)
WINDOWS = os.name == "nt"
# The only values of the caller's environment a test program sees. Everything else (tokens, proxies,
# the CLAUDE_CODE_* values of a session that started the harness) stays out.
KEEP = ("SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATHEXT", "COMSPEC", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)",
        "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS", "LANG", "GIT_CEILING_DIRECTORIES")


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
    # git looks behind a drive letter made with subst and walks up the real folder: it stops above the stand-in root, for every program of
    # the test. Without this, a folder of the history that was in no repository is taken for a part of the one the root happens to lie in.
    os.environ["GIT_CEILING_DIRECTORIES"] = slash(os.path.dirname(os.path.realpath(cfg["world"]["root"]).rstrip("\\/")))
    return cfg


def slash(p):
    return p.replace("\\", "/")


def homes(cfg):
    """Where the private folders of the sessions are: beside the stand-in root, not in it, or one session could look into another's memory."""
    return cfg["world"].get("homes", "").rstrip("/") or cfg["world"]["root"].rstrip("/") + "/s"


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


def clear(folder):
    """Delete a folder of ours. Git marks its packs read-only, and a plugin's marketplace is a git clone: on Windows those would stay."""
    def again(f, p, e):
        try:
            os.chmod(p, 0o700)
            f(p)
        except OSError:
            pass
    shutil.rmtree(folder, onerror=again)
    if os.path.isdir(folder):
        raise RuntimeError(f"{folder} could not be deleted: something still has a file of it open")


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


def day_of(ts):
    """The day it was where the work was done, by this machine's own zone: just after midnight, the day in UTC is still the one before."""
    return datetime.fromtimestamp(epoch(ts)).date().isoformat()


@functools.cache  # asked for at every hook run: without this, each one would start a git as well
def git_dirs():
    """Where git and its shell are, for a PATH that holds nothing of the owner's own tools."""
    exec_path = subprocess.run(["git", "--exec-path"], capture_output=True, text=True).stdout.strip()
    top = exec_path.split("/mingw64/")[0].split("/libexec/")[0]
    return [f"{top}/cmd", f"{top}/bin", f"{top}/usr/bin"] if WINDOWS else [os.path.dirname(exec_path), "/usr/local/bin", "/usr/bin", "/bin"]


def base_env(home, path=()):
    """A small environment whose home, app data and temp folders are all inside `home`."""
    env = {k: v for k, v in os.environ.items() if k.upper() in KEEP}
    roots = [os.path.join(os.environ["SYSTEMROOT"], d) for d in ("System32", "", "System32/Wbem", "System32/WindowsPowerShell/v1.0")] if WINDOWS else []
    env["PATH"] = os.pathsep.join(os.path.normpath(os.path.expanduser(p)) for p in [*path, *git_dirs(), *roots])  # spelled as the system spells it: a program that looks for its own folder in there compares the text, and "adds" it when it finds it missing
    own = {"HOME": "", "USERPROFILE": "", "APPDATA": "AppData/Roaming", "LOCALAPPDATA": "AppData/Local", "TEMP": "tmp", "TMP": "tmp", "TMPDIR": "tmp",
           "XDG_CONFIG_HOME": ".config", "XDG_DATA_HOME": ".local/share", "XDG_CACHE_HOME": ".cache"}
    for k, sub in own.items():
        env[k] = os.path.join(home, sub).rstrip("/\\")
        os.makedirs(env[k], exist_ok=True)
    env.update(USERNAME="dev", GIT_TERMINAL_PROMPT="0", GIT_OPTIONAL_LOCKS="0", NO_COLOR="1", DO_NOT_TRACK="1")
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


def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def claude(cfg):
    """The Claude Code this run uses: a copy in <out>/bin, so an update of the owner's own program cannot change it halfway."""
    own = fill(cfg["claude"]["exe"])
    copy = f"{cfg['out']}/bin/claude{os.path.splitext(own)[1]}"
    if not os.path.exists(copy) and os.path.exists(own):
        os.makedirs(os.path.dirname(copy), exist_ok=True)
        part = f"{copy}.{os.getpid()}"  # two parts of the test may start at the same moment
        shutil.copy2(own, part)
        try:
            os.replace(part, copy)
        except OSError:  # the other one was first, and may be running it already
            os.remove(part)
    return copy


def user_path():
    """A fingerprint of the user's own PATH (Windows keeps it in the registry, which a private home folder does not redirect). Read only."""
    if not WINDOWS:
        return None
    import winreg
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment") as k:
            return hashlib.sha256(str(winreg.QueryValueEx(k, "Path")).encode()).hexdigest()[:16]
    except OSError:
        return "none"


def only_one(cfg, what, memory=""):
    """One heavy part of the test at a time: two of them share the stand-in root, and the machine belongs to somebody. Parts that each work
    on one memory of their own (install, proof, intake) may run side by side. Returns what else is running now."""
    import psutil
    others = []
    for path in glob.glob(cfg["out"] + "/busy*.json"):
        held = read_json(path) or {}
        try:
            p = psutil.Process(held["pid"])
            alive = abs(p.create_time() - held["started"]) < 1
        except (psutil.Error, KeyError):
            alive = False
        if alive and (not memory or held.get("memory", "") in ("", memory)):
            sys.exit(f"{held['what']} is running (process {held['pid']}): wait for it")
        others += [held["what"]] if alive else []
    path = f"{cfg['out']}/busy{'-' + memory if memory else ''}.json"
    write(path, json.dumps({"what": what, "memory": memory, "pid": os.getpid(), "started": psutil.Process().create_time()}))
    atexit.register(lambda: os.path.exists(path) and os.remove(path))
    return others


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


def holds(home, words):
    """Is `home` itself, not a folder whose name only starts like it, in this command line?"""
    one = lambda x: re.sub(r"[\\/]+", "/", x).lower()
    return re.search(re.escape(one(home)) + r"(?![\w.-])", one(words)) is not None


def strays(home):
    """Processes that hold this private folder in their command line: a memory's own background workers."""
    import psutil
    mine = {os.getpid(), *(p.pid for p in psutil.Process().parents())}
    return [p for p in psutil.process_iter(["cmdline"]) if p.pid not in mine and holds(home, " ".join(p.info["cmdline"] or []))]


def yield_to_owner(cfg=None):
    """The harness, and all it starts, gives way to whatever the person at the machine is doing, and keeps to [run] cores processors: a
    memory that runs a model of its own takes every one it can see."""
    import psutil
    me, cores = psutil.Process(), (cfg or {}).get("run", {}).get("cores", 0)
    me.nice(psutil.BELOW_NORMAL_PRIORITY_CLASS if WINDOWS else 10)
    if cores and hasattr(me, "cpu_affinity"):
        me.cpu_affinity(me.cpu_affinity()[-cores:])


def say(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


sys.stdout.reconfigure(encoding="utf-8")
sys.path.append(os.path.join(AB, "out-cc", "lib"))  # pip install --target, for a machine whose Python should stay as it is
