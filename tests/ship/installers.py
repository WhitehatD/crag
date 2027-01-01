#!/usr/bin/env python3
"""The installers and the npm package, on clean machines, against a release served from here.

    sudo python3 tests/ship/installers.py made

`made` holds a folder a target with the program in it, as `tools/build/build.sh` makes them. They are
packed the way a release packs them (`tools/build/pack.py`) and served the way GitHub serves one, and
each installer is run in a container that has nothing of crag on it: where it has to work, and where it
has to refuse. It exits with 1 when any case went wrong.

Another processor needs QEMU registered with the kernel (`tests/devices/setup.sh`). A case whose
program was not built is passed over and said. Python's own library only.
"""

import argparse
import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path[:0] = [os.path.join(ROOT, "tools", "build"), os.path.join(ROOT, "tests", "devices")]
import pack  # noqa: E402
import run as devices  # noqa: E402

HUB = devices.HUB
X64, ARM64, ARM, RISCV = pack.TARGETS[:4]
WINDOWS = "x86_64-pc-windows-msvc"

with open(os.path.join(ROOT, "npm", "package.json"), encoding="utf-8") as f:
    VERSION = json.load(f)["version"]
TAG = f"v{VERSION}"
SAYS = f"crag {VERSION}"

PIPED = "curl -fsSL $SITE/install.sh | sh"
RUN = " && ~/.crag/bin/crag --version"
# As somebody asks later, in a shell that was told nothing.
STATUS = " && unset CRAG_VERSION CRAG_RELEASES DO_NOT_TRACK && ~/.crag/bin/crag status"
KEPT = " && cat /root/.crag/update.toml"


class Site(http.server.SimpleHTTPRequestHandler):
    """GitHub's layout: `<name>/download/<tag>/<file>`, and `<name>/latest/download/<file>`,
    which it answers by pointing at the tag."""

    def do_GET(self):
        if "/latest/download/" in self.path:
            self.send_response(302)
            self.send_header("Location", self.path.replace("/latest/download/", f"/download/{TAG}/"))
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        super().do_GET()

    def log_message(self, *_):
        pass


def serve(folder):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), lambda *a: Site(*a, directory=folder))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"http://127.0.0.1:{server.server_port}"


def releases(made, site):
    """A release as it should be, and three that are not: one whose program was changed after it was
    signed for, one with no line for it, and one from before Linux had a static program."""
    good = os.path.join(site, "releases", "download", TAG)
    os.makedirs(good)
    subprocess.run([sys.executable, os.path.join(ROOT, "tools", "build", "pack.py"), "--some", TAG, made, good], check=True, stdout=subprocess.DEVNULL)
    for name in ("changed", "unlisted", "older"):
        shutil.copytree(os.path.join(site, "releases"), os.path.join(site, name))
    for f in os.listdir(good):
        if f.endswith((".tar.gz", ".zip")):
            with open(os.path.join(site, "changed", "download", TAG, f), "r+b") as a:
                a.seek(2000)
                was = a.read(1)
                a.seek(2000)
                a.write(bytes([was[0] ^ 1]))
    open(os.path.join(site, "unlisted", "download", TAG, "checksums.txt"), "w").close()
    old = os.path.join(site, "older", "download", TAG)
    with open(os.path.join(old, "checksums.txt")) as f:
        lines = [x for x in f if "musl" not in x and "freebsd" not in x]
    with open(os.path.join(old, "checksums.txt"), "w") as f:
        f.writelines(lines)
    for f in os.listdir(old):
        if "musl" in f or "freebsd" in f:
            os.remove(os.path.join(old, f))
    for f in ("install.sh", "install.ps1"):
        shutil.copy(os.path.join(ROOT, f), site)


class Case:
    """One installation on one clean machine."""

    def __init__(self, name, target, image, command, says=SAYS, fails=False, env=None, setup=None, init=False):
        self.name, self.target, self.image, self.command = name, target, image, command
        self.says, self.fails, self.env, self.setup, self.init = says, fails, env or {}, setup, init


def cases(site):
    curl = HUB + "buildpack-deps:bookworm-curl"
    alpine, node = HUB + "alpine:3.20", HUB + "node:22-alpine"
    # Busybox's wget and tar, no curl, no bash.
    wget = "wget -qO- $SITE/install.sh | sh"
    npm = "cp -r /src/npm /tmp/npm && cd /tmp/npm && npm pack --silent && npm install -g --silent ./whitehatd-crag-*.tgz && cd / && crag --version"
    uname = "mkdir /fake && printf '#!/bin/sh\\n[ \"$1\" = -m ] && echo {} || echo {}\\n' > /fake/uname && chmod +x /fake/uname && PATH=/fake:$PATH; "
    ps = ("pwsh -NoProfile -Command \"\\$env:PROCESSOR_ARCHITECTURE='{}'; \\$env:USERPROFILE='/root'; "
          "Invoke-RestMethod $SITE/install.ps1 | Invoke-Expression\" && /root/.crag/bin/crag.exe --version")
    shell = "mcr.microsoft.com/powershell:7.4-debian-12"
    used = "apt-get update -qq && apt-get install -y -qq python3 git procps >/dev/null"
    lived = ("mkdir -p ~/.claude ~/.codex ~/.cursor ~/.gemini ~/.config/opencode && echo '{}' > ~/.gemini/settings.json && " + PIPED +
             f" && python3 /src/.github/e2e/check.py {VERSION}")
    before = (f"cd /tmp && N=crag-{TAG}-{pack.ALSO[X64]} && curl -fsSLO $SITE/releases/download/{TAG}/$N.tar.gz && "
              f"curl -fsSL $SITE/releases/download/{TAG}/checksums.txt | grep $N | sha256sum -c && tar -xzf $N.tar.gz && $N/crag --version")
    return [
        Case("install.sh, Debian 12", X64, curl, PIPED + RUN),
        Case("install.sh, Debian 10", X64, HUB + "buildpack-deps:buster-curl", PIPED + RUN),
        Case("install.sh, CentOS 7", X64, HUB + "centos:7", PIPED + RUN),
        Case("install.sh, Fedora 41", X64, HUB + "fedora:41", PIPED + RUN),
        Case("install.sh, Alpine", X64, alpine, wget + RUN),
        Case("install.sh, Alpine on arm64", ARM64, alpine, wget + RUN),
        Case("install.sh, Alpine on armv7", ARM, alpine, wget + RUN),
        Case("install.sh, Alpine on riscv64", RISCV, alpine, wget + RUN),
        Case("install.sh, Termux", X64, "termux/termux-docker:x86_64", PIPED + RUN),
        Case("install.sh, a version by name", X64, curl, f"export CRAG_VERSION={TAG}; " + PIPED + RUN),
        # What it was told outlives the script: a version is stayed on, a mirror is asked again.
        Case("install.sh, and it stays on that version", X64, curl, f"export CRAG_VERSION={TAG}; " + PIPED + STATUS, says="this version was asked for"),
        Case("install.sh, and it asks the mirror", X64, curl, PIPED + STATUS, says=f"crag asks {site}/releases once a day"),
        Case("install.sh, over an older one", X64, curl, "mkdir -p ~/.crag/bin && echo old > ~/.crag/bin/crag && " + PIPED + RUN),
        Case("install.sh, no home but a folder named", X64, curl, "export CRAG_HOME=/opt/crag; unset HOME; " + PIPED + " && /opt/crag/bin/crag --version"),
        Case("install.sh, no home and no folder", X64, curl, "unset HOME; " + PIPED, says="set CRAG_HOME", fails=True),
        Case("install.sh, a release with the old name only", X64, curl, PIPED + RUN, env={"CRAG_RELEASES": site + "/older"}),
        Case("what an installer from before asks for", X64, curl, before),
        Case("install.sh, a release with no build for it", ARM64, alpine, wget, says=f"was not built for {ARM64}", fails=True,
             env={"CRAG_RELEASES": site + "/older"}),
        Case("install.sh, a changed program", X64, curl, PIPED, says="checksum mismatch", fails=True, env={"CRAG_RELEASES": site + "/changed"}),
        Case("install.sh, no checksum for it", X64, curl, PIPED, says="was not built for", fails=True, env={"CRAG_RELEASES": site + "/unlisted"}),
        Case("install.sh, no such release", X64, curl, "export CRAG_VERSION=v0.0.0; " + PIPED, says="could not download", fails=True),
        Case("install.sh, a processor it has nothing for", X64, curl, uname.format("s390x", "Linux") + PIPED, says="unsupported platform: Linux s390x", fails=True),
        Case("install.sh, a 32-bit system on a 64-bit ARM", ARM, alpine, uname.format("armv8l", "Linux") + wget + RUN),
        Case("install.sh, under Git Bash", X64, curl, uname.format("x86_64", "MINGW64_NT-10.0") + PIPED, says="in PowerShell run", fails=True),
        Case("npm, Alpine", X64, node, npm),
        Case("npm, Debian 12", X64, HUB + "node:22-bookworm-slim", npm),
        Case("npm, Alpine on arm64", ARM64, node, npm),
        Case("npm, and it asks the mirror", X64, node, npm + STATUS, says=f"crag asks {site}/releases once a day"),
        Case("npm, a changed program", X64, node, npm, says="checksum mismatch", fails=True, env={"CRAG_RELEASES": site + "/changed"}),
        # PowerShell's own logic, on Linux: the program in the archive is a stand-in that runs here.
        Case("install.ps1, x64", WINDOWS, shell, ps.format("AMD64")),
        Case("install.ps1, ARM64", WINDOWS, shell, ps.format("ARM64")),
        Case("install.ps1, and it stays on that version", WINDOWS, shell, f"export CRAG_VERSION={TAG}; " + ps.format("AMD64") + KEPT, says="this-version"),
        Case("install.ps1, x86", WINDOWS, shell, ps.format("x86"), says="unsupported architecture: x86", fails=True),
        Case("install.ps1, a changed program", WINDOWS, shell, ps.format("AMD64"), says="checksum mismatch", fails=True, env={"CRAG_RELEASES": site + "/changed"}),
        # And all of it: the agents set up, crag used by what was written for them, and taken out again.
        Case("installed and used, Debian 12", X64, curl, lived, says="PASS", setup=used, init=True),
        Case("installed and used, Alpine", X64, alpine, lived, says="PASS", setup="apk add -q curl python3 git", init=True),
    ]


def attempt(case, site):
    """The end of what the machine said when the case went wrong, else None."""
    platform = next((p for p in devices.PROCESSORS.values() if p[1] == {ARM64: "aarch64", ARM: "arm", RISCV: "riscv64"}.get(case.target)),
                    devices.PROCESSORS[62])[0]
    env = {"SITE": site, "CRAG_RELEASES": site + "/releases", **({} if case.init else {"CRAG_NO_INIT": "1"}),
           "DO_NOT_TRACK": "1", "CRAG_TELEMETRY_URL": "http://127.0.0.1:9", "CRAG_API_URL": "http://127.0.0.1:9", **case.env}
    # Said in the script, since Termux's image starts it with an environment of its own.
    script = ("".join(f"export {k}={v}; " for k, v in env.items()) + (f"{{ {case.setup}; }} >/dev/null 2>&1; " if case.setup else "") + case.command)
    argv = ["docker", "run", "--rm", "--network=host", "--platform", platform, "-v", f"{ROOT}:/src:ro", case.image, "sh", "-c", script]
    try:
        r = subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=900)
    except subprocess.TimeoutExpired:
        return "not done after 900 s"
    out = r.stdout + r.stderr
    if (r.returncode != 0) == case.fails and case.says in out:
        return None
    return f"exit {r.returncode}, wanted {'a refusal' if case.fails else 'success'} and {case.says!r}\n" + out.strip()[-1500:]


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("made")
    p.add_argument("--only", default="", help="cases whose name has this in it")
    a = p.parse_args()
    with tempfile.TemporaryDirectory(prefix="crag-installers-") as d:
        # The Windows program does not run here. What stands in for it is the Linux one.
        made, site = os.path.join(d, "made"), os.path.join(d, "site")
        for t in pack.TARGETS:
            for end in ("crag", "crag.exe"):
                if os.path.exists(os.path.join(a.made, t, end)):
                    os.makedirs(os.path.join(made, t))
                    shutil.copy(os.path.join(a.made, X64, "crag") if "windows" in t else os.path.join(a.made, t, end), os.path.join(made, t, end))
        os.mkdir(site)
        releases(made, site)
        address = serve(site)
        tried = wrong = 0
        for case in cases(address):
            if a.only.lower() not in case.name.lower():
                continue
            if not os.path.isdir(os.path.join(made, case.target)):
                print(f"  --   {case.name}: {case.target} was not built", flush=True)
                continue
            for machine, folder in ((183, ARM64), (40, ARM), (243, RISCV)):
                if case.target == folder and not os.uname().machine.startswith(devices.PROCESSORS[machine][2]):
                    devices.emulate(devices.Program(os.path.join(made, folder)))
            since = time.time()
            bad = attempt(case, address)
            tried, wrong = tried + 1, wrong + bool(bad)
            print(f"  {'FAIL' if bad else 'ok  '} {case.name:<46} {time.time() - since:4.0f} s", flush=True)
            if bad:
                print("         " + bad.replace("\n", "\n         "), flush=True)
    print(f"\n{tried - wrong} of {tried} cases passed", flush=True)
    sys.exit(1 if wrong or not tried else 0)


if __name__ == "__main__":
    main()
