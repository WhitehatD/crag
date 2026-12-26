#!/usr/bin/env python3
"""Every kind of place crag has to run in, tried one after another.

    sudo python3 tests/devices/run.py made/x86_64-unknown-linux-musl made/aarch64-unknown-linux-musl
    python3 tests/devices/run.py --here made/aarch64-apple-darwin
    sudo python3 tests/devices/run.py --freebsd made/x86_64-unknown-freebsd

Each folder holds a `crag` and, but for an emulated one, the `probe` built for the same target
(`tools/build/build.sh <target>`, `tools/build/build.sh <target> probe`). The probe uses crag the
way an agent does and says what became of it; this starts it in each place, reads the ledger it
leaves behind, compares the answers, and prints one line a place. It exits with 1 when any place
failed.

A place is a container here: no network, a user with no name, nothing writable but what is said.
A crag for another processor is emulated, and used by this machine's own probe: QEMU can lock up when
a program with as many threads as the probe starts others. That probe comes from the folder for this
processor beside it, or from `--probe`. A wrong clock takes a machine of its own. `setup.sh` puts
what this needs on a Debian or Ubuntu machine. With `--here` crag is used on this machine as it is,
whatever it is, and with `--freebsd` on a virtual machine with FreeBSD on it.

Python's own library only.
"""

import argparse
import json
import os
import platform
import shutil
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time

# A copy of Docker Hub's official images that does not count how often it is asked.
HUB = "mirror.gcr.io/library/"
LAMBDA = "Lambda's base image"
SYSTEMS = {
    "Alpine 3.20": HUB + "alpine:3.20",
    "Debian 10": HUB + "debian:10-slim",
    "CentOS 7": HUB + "centos:7",
    "distroless": "gcr.io/distroless/static-debian12:nonroot",
    "Amazon Linux 2": "public.ecr.aws/amazonlinux/amazonlinux:2",
    "Amazon Linux 2023": "public.ecr.aws/amazonlinux/amazonlinux:2023-minimal",
    LAMBDA: "public.ecr.aws/lambda/provided:al2023",
}
# ELF machine number: Docker's name for the processor, QEMU's, and what `uname -m` says.
PROCESSORS = {
    62: ("linux/amd64", "x86_64", ("x86_64", "AMD64")),
    183: ("linux/arm64", "aarch64", ("aarch64", "arm64")),
    40: ("linux/arm/v7", "arm", ("armv7l",)),
    243: ("linux/riscv64", "riscv64", ("riscv64",)),
}
NOBODY = ["--user", "12345:12345", "--cap-drop=ALL", "--security-opt=no-new-privileges"]
# Only /tmp and what is mounted can be written.
READ_ONLY = ["--read-only", "--tmpfs", "/tmp:size=64m,mode=1777"]
TENTH = ["--cpus=0.1"]


def memory(mb):
    """That much and no swap."""
    return [f"--memory={mb}m", f"--memory-swap={mb}m"]


def sh(*argv, **more):
    return subprocess.run(argv, capture_output=True, text=True, encoding="utf-8", errors="replace", **more)


class Failed(Exception):
    pass


# ---------------------------------------------------------------------------
# What the probe says, and what is made of it
# ---------------------------------------------------------------------------

def read(output):
    """The probe's lines, by kind."""
    got = {"checks": [], "answers": [], "saved": [], "numbers": {}, "replies": [], "ended": False}
    for line in output.splitlines():
        if not line.startswith("{"):
            continue
        try:
            o = json.loads(line)
        except ValueError:
            continue
        if "check" in o:
            got["checks"].append(o)
        elif "answer" in o:
            got["answers"].append(f"{o['how']}: {o['ask']}\n{o['text']}\n")
        elif "saved" in o:
            got["saved"] += [tuple(s) for s in o["saved"]]
        elif "number" in o:
            got["numbers"][o["number"]] = o["value"]
        elif "reply" in o:
            got["replies"].append(o["reply"])
        elif "end" in o:
            got["ended"] = True
    return got


def judge(got, output=""):
    """Everything wrong with what the probe said. Nothing said is wrong too."""
    wrong = [f"{c['check']}: {c['why']}" for c in got["checks"] if not c["ok"]]
    if not got["ended"]:
        wrong.append("it was cut short: " + " ".join(output.split())[-300:])
    elif not got["checks"]:
        wrong.append("nothing was checked")
    if got["numbers"].get("ended_for_memory"):
        wrong.append(f"{got['numbers']['ended_for_memory']:.0f} processes were ended for want of memory")
    return wrong


def judge_answers(answers, reference):
    """How `answers` differ from the first place's."""
    if reference is None:
        return ["there is nothing to compare the answers with: the first place gave none"]
    if len(answers) != len(reference):
        return [f"{len(answers)} answers where there were {len(reference)}"]
    differ = [i for i, (a, b) in enumerate(zip(answers, reference)) if a != b]
    if not differ:
        return []
    a, b = answers[differ[0]].splitlines(), reference[differ[0]].splitlines()
    line = next((f"{x!r} for {y!r}" for x, y in zip(a, b) if x != y), "one is longer")
    return [f"{len(differ)} of {len(reference)} answers differ, the first in: {a[0]}: {line}"]


def judge_ledger(path, saved):
    """Whether the ledger file is whole, and holds every note crag said it had kept, word for word.
    Read from a copy, as the file was left: its write-ahead log with it."""
    if not os.path.exists(path):
        return [f"no ledger at {path}"]
    wrong = []
    with tempfile.TemporaryDirectory() as d:
        copy = os.path.join(d, "ledger.db")
        for end in ("", "-wal"):
            if os.path.exists(path + end):
                shutil.copyfile(path + end, copy + end)
        db = sqlite3.connect(copy)
        try:
            whole = [r[0] for r in db.execute("PRAGMA integrity_check(5)")]
            if whole != ["ok"]:
                wrong.append("the ledger is damaged: " + "; ".join(whole))
            notes = {i: f"{h or ''}\n{c or ''}" for i, h, c in db.execute("SELECT id, headline, content FROM insights")}
        except sqlite3.DatabaseError as e:
            return wrong + [f"the ledger cannot be read: {e}"]
        finally:
            db.close()
    lost = [f"#{i} {text[:60]}" for i, text in saved if text not in notes.get(i, "")]
    if lost:
        wrong.append(f"{len(lost)} of {len(saved)} acknowledged notes are not in the ledger: {', '.join(lost[:3])}")
    return wrong


def of_kill(out, ledger):
    """What is wrong after killing it again and again, and how much of that was done."""
    got = read(out)
    n = got["numbers"]
    return judge(got, out) + judge_ledger(ledger, got["saved"]), (
        f"{n.get('rounds', 0):.0f} rounds, {n.get('started', 0):.0f} processes started, {n.get('killed', 0):.0f} killed; "
        f"none of {n.get('notes_acknowledged', 0):.0f} acknowledged notes and {n.get('prompts_acknowledged', 0):.0f} prompts lost")


def of_crowd(out, ledger):
    got = read(out)
    n = got["numbers"]
    return judge(got, out) + judge_ledger(ledger, got["saved"]), (
        f"{n.get('notes_acknowledged', 0):.0f} notes and {n.get('prompts_acknowledged', 0):.0f} prompts kept in "
        f"{n.get('crowd_seconds', 0):.0f} s; a hook {n.get('hook_p50_ms', 0):.0f} ms, p95 {n.get('hook_p95_ms', 0):.0f}, "
        f"{n.get('late', 0):.0f} gave up")


# ---------------------------------------------------------------------------
# Containers
# ---------------------------------------------------------------------------

class Program:
    """A crag and its probe, built for one processor."""

    def __init__(self, folder):
        self.folder = os.path.abspath(folder)
        crag = os.path.join(self.folder, "crag")
        with open(crag, "rb") as f:
            head = f.read(64)
        if head[:4] != b"\x7fELF":
            sys.exit(f"{crag} is not a Linux program")
        self.platform, self.qemu, names = PROCESSORS[struct.unpack_from("<H", head, 18)[0]]
        self.emulated = platform.machine() not in names
        self.name = self.platform.replace("linux/", "").replace("/", "")
        self.probe = os.path.join(self.folder, "probe")
        # Under emulation a call takes some twenty times as long.
        self.patience = 300 if self.emulated else 60


def emulate(program):
    """Have the kernel run the other processor's programs through QEMU, in every container."""
    rules = "/proc/sys/fs/binfmt_misc"
    if not os.path.exists(f"{rules}/register"):
        sh("mount", "-t", "binfmt_misc", "none", rules)
    if not os.path.exists(f"{rules}/qemu-{program.qemu}"):
        try:
            with open(f"/usr/lib/binfmt.d/qemu-{program.qemu}.conf", encoding="latin-1") as f:
                rule = f.read().strip()
            with open(f"{rules}/register", "w", encoding="latin-1") as f:
                f.write(rule)
        except OSError as e:
            sys.exit(f"{program.platform} cannot be emulated here ({e}): run tests/devices/setup.sh")


def empty_image(program):
    """An image with nothing in it at all."""
    tag = f"crag-devices-empty:{program.name}"
    r = subprocess.run(["docker", "import", "--platform", program.platform, "-", tag], input=b"\0" * 1024, capture_output=True)
    if r.returncode:
        sys.exit(f"no empty image: {r.stderr.decode(errors='replace')}")
    return tag


class Places:
    """The places one program is tried in. Every method that is one returns what is wrong,
    and a word on what was seen."""

    def __init__(self, program, args):
        self.p, self.args = program, args
        self.empty = empty_image(program)
        self.work = tempfile.mkdtemp(prefix="crag-devices-")
        self.title = program.platform + (", emulated" if program.emulated else "")
        os.chmod(self.work, 0o755)

    def close(self):
        shutil.rmtree(self.work, ignore_errors=True)
        sh("docker", "rmi", self.empty)

    def folder(self):
        """A folder anybody may write to, for a ledger that outlives its container."""
        d = tempfile.mkdtemp(dir=self.work)
        os.chmod(d, 0o777)
        return d

    def programs(self):
        return ["-v", f"{self.p.folder}/crag:/opt/crag:ro", "-v", f"{self.p.probe}:/opt/probe:ro"]

    def run(self, image, flags, scenario, data=None, more=(), wait=3600):
        """The probe in a container of its own. What it said."""
        argv = ["docker", "run", "--rm", "--init", "--platform", self.p.platform, "--network=none", *NOBODY, *flags,
                *self.programs(), *(["-v", f"{data}:/data"] if data else []), *more,
                "--entrypoint", "/opt/probe", image, *scenario]
        try:
            r = sh(*argv, timeout=wait)
        except subprocess.TimeoutExpired:
            raise Failed(f"not done after {wait} s") from None
        return r.stdout + "\n" + r.stderr

    def words(self, what, *more, crag="/opt/crag", home=None, db="/data/ledger.db", give_up=None):
        """The probe's words for one scenario."""
        return [what, "--crag", crag, "--dir", "/tmp/work", "--home", home or ("/tmp/home" if self.args.with_home else "none"),
                *(["--db", db] if db else []), "--give-up", str(give_up or self.p.patience),
                "--quiet", "600" if self.p.emulated else "60", *more]

    def answers(self, image, flags, home=None, db="/data/ledger.db", give_up=None):
        """Notes saved and asked for: each in a container of its own where there is a folder to
        keep the ledger in, so the answers come from a cold start."""
        data = self.folder() if db else None
        save, ask = (self.words(w, home=home, db=db, give_up=give_up) for w in ("save", "ask"))
        wrong, answers, saved, n = [], [], [], {}
        for part in [save, ask] if data else [[*save, ",,", *ask]]:
            out = self.run(image, flags, part, data)
            got = read(out)
            wrong += judge(got, out)
            answers += got["answers"]
            saved += got["saved"]
            n = got["numbers"]
        if not wrong and self.args.reference is None:
            self.args.reference = answers
        wrong = wrong or judge_answers(answers, self.args.reference)
        if data:
            wrong += judge_ledger(os.path.join(data, "ledger.db"), saved)
        held = "" if self.p.emulated else f"; a call {n.get('peak_mb_of_a_call', 0):.0f} MB at most"
        return wrong, f"{len(answers)} answers the same; a prompt {n.get('hook_p50_ms', 0):.0f} ms, p95 {n.get('hook_p95_ms', 0):.0f}{held}"

    def cold(self):
        data, wrong, saved = self.folder(), [], []
        for start in range(4):
            limits = [] if self.p.emulated else memory(64)
            out = self.run(self.empty, READ_ONLY + limits, self.words("cold", "--start", str(start)), data)
            got = read(out)
            wrong += judge(got, out)
            saved += got["saved"]
        return wrong + judge_ledger(os.path.join(data, "ledger.db"), saved), "4 starts, each finds the last one's note"

    def crowd(self, flags, hands, each):
        data = self.folder()
        out = self.run(self.empty, READ_ONLY + flags, self.words("crowd", "--hands", str(hands), "--each", str(each), give_up=300), data)
        return of_crowd(out, os.path.join(data, "ledger.db"))

    def kill(self):
        data, seconds = self.folder(), self.args.seconds
        # Under emulation some seconds pass before the first note is kept.
        within = "20000" if self.p.emulated else "900"
        # With ten at once a hook there is not done in its time, and leaves what it was told to
        # a process that is killed too.
        hands = ["--hands", "2"] if self.p.emulated else []
        seconds = max(seconds, 120) if self.p.emulated else seconds
        words = self.words("kill", "--seconds", str(seconds), "--within", within, *hands)
        out = self.run(self.empty, READ_ONLY, words, data, wait=seconds + 1800)
        return of_kill(out, os.path.join(data, "ledger.db"))

    def full(self):
        out = self.run(self.empty, [*READ_ONLY, "--tmpfs", "/small:size=16m,mode=1777"],
                       self.words("full", "--fill", "/small/filler", db="/small/ledger.db"))
        return judge(read(out), out), "a save is refused with its reason, prompts are answered, and it goes on once there is room"

    def function(self):
        """AWS's own base image with its stand-in for the service, frozen between two calls."""
        name = f"crag-devices-{os.getpid()}"
        r = sh("docker", "run", "-d", "--init", "--name", name, "--platform", self.p.platform, "--network=none", *NOBODY,
               *READ_ONLY, *memory(128), *self.programs(), "-v", f"{self.p.probe}:/var/runtime/bootstrap:ro", SYSTEMS[LAMBDA], "handler")
        try:
            if r.returncode:
                raise Failed(r.stderr.strip())
            time.sleep(1)
            replies, wrong = [], []
            for n in range(3):
                event = {"session": f"call-{n}", "prompt": "what did the last call of the function leave?",
                         "note": f"The last call of the function left lambdacall{n}x", "home": "/tmp/home" if self.args.with_home else ""}
                out = sh("docker", "exec", name, "/opt/probe", "invoke", "--event", json.dumps(event)).stdout
                got = read(out)
                wrong += judge(got, out)
                replies += got["replies"]
                sh("docker", "pause", name)
                time.sleep(1)
                sh("docker", "unpause", name)
            for n in range(1, len(replies)):
                if f"lambdacall{n - 1}x" not in replies[n]:
                    wrong.append(f"call {n} does not know what the call before it left: {replies[n][:200]}")
            if wrong:
                wrong.append("the container: " + " ".join(sh("docker", "logs", "--tail", "5", name).stderr.split())[-300:])
            return wrong, "3 calls, each finds the last one's note"
        finally:
            sh("docker", "rm", "-f", name)

    def old_processor(self):
        """An x86-64 from before 2008, by emulation: no AVX, no SSE4."""
        save, ask = (self.words(w, crag="/qemu -cpu qemu64 /opt/crag", give_up=300) for w in ("save", "ask"))
        out = self.run(self.empty, READ_ONLY, [*save, ",,", *ask], self.folder(), ["-v", f"{emulator('x86_64')}:/qemu:ro"])
        got = read(out)
        return judge(got, out) or judge_answers(got["answers"], self.args.reference), "the same answers"

    def clock(self):
        """A machine with nothing on it but crag, whose clock jumps between 1970 and 2099. A
        32-bit processor counts its seconds only to 2038 unless it is made to do better."""
        files = {"crag": os.path.join(self.p.folder, "crag"), "probe": self.p.probe}
        crag = "/opt/crag"
        if self.p.emulated:
            files["qemu"], crag = emulator(self.p.qemu), "/opt/qemu /opt/crag"
        words = ["machine", *self.words("clock", crag=f'"{crag}"', db="/tmp/ledger.db", give_up=300)]
        out = machine(files, words, self.args.kernel, self.work)
        return judge(read(out), out), "six jumps, the newest value first after each"


def emulator(processor):
    """The static QEMU that runs one program made for `processor`."""
    found = next((q for q in map(shutil.which, (f"qemu-{processor}-static", f"qemu-{processor}")) if q), None)
    if not found:
        raise Failed(f"qemu-{processor} is not here: run tests/devices/setup.sh")
    return os.path.realpath(found)


def machine(files, words, kernel, work):
    """The probe as the first program of a virtual machine that holds `files` and nothing else.
    What it wrote on the console."""
    if not (os.path.exists(kernel) and shutil.which("qemu-system-x86_64")):
        raise Failed("no kernel or no qemu-system-x86_64 here: run tests/devices/setup.sh")
    disk = os.path.join(work, "disk")
    with open(disk, "wb") as f:
        # The kernel unpacks an archive in cpio's "newc" form as its first disk.
        def put(name, mode, data=b"", device=(0, 0)):
            name = name.encode() + b"\0"
            put.number += 1
            fields = [put.number, mode, 0, 0, 1, 0, len(data), 0, 0, *device, len(name), 0]
            f.write(b"070701" + b"".join(b"%08X" % x for x in fields) + name)
            f.write(b"\0" * (-(110 + len(name)) % 4) + data + b"\0" * (-len(data) % 4))
        put.number = 0
        for d in ("dev", "opt", "proc", "sys", "tmp"):
            put(d, 0o040755)
        # Where the first program's output goes, before anything is mounted.
        put("dev/console", 0o020600, device=(5, 1))
        for name, path in files.items():
            with open(path, "rb") as src:
                put(f"opt/{name}", 0o100755, src.read())
        put("TRAILER!!!", 0)
    # As fast as this machine is, where it lets a machine run in it: an emulator inside an
    # emulator takes longer for a prompt than a hook has.
    argv = ["-m", "512", "-smp", "2", "-nographic", "-no-reboot", "-net", "none", "-kernel", kernel, "-initrd", disk,
            "-append", "console=ttyS0 quiet loglevel=0 panic=-1 rdinit=/opt/probe -- " + " ".join(words)]
    for how in (["-accel", "kvm", "-accel", "tcg"], ["-accel", "tcg"]):
        try:
            r = sh("qemu-system-x86_64", *how, *argv, stdin=subprocess.DEVNULL, timeout=900)
        except subprocess.TimeoutExpired as e:
            raise Failed(f"the machine was not done after 900 s: {(e.stdout or b'')[-300:]}") from None
        out = r.stdout.replace("\r", "") + r.stderr
        # Where this machine is a virtual one itself, the kernel in the inner one sometimes ends
        # while it starts. Then the probe has not said a word, and crag was never run.
        if '{"' in out:
            break
    return out


def places(program, args):
    """Name and what to do, for every place `program` is tried in."""
    at = Places(program, args)
    tiny = READ_ONLY + TENTH
    first = [("an empty image", lambda: at.answers(at.empty, READ_ONLY))]
    homeless = [
        ("no home and no word where the ledger goes", lambda: at.answers(at.empty, READ_ONLY, home="none", db=None)),
        ("a home that cannot be written", lambda: at.answers(at.empty, READ_ONLY, home="/", db=None)),
        ("started cold every time", at.cold),
    ]
    killed = [("killed again and again", at.kill)]
    clock = ("a clock that is years off", at.clock)
    if program.emulated:
        # The emulator's own memory and time are not crag's: what is held to a limit
        # is tried on this machine's own processor.
        todo = first + homeless + [("4 sessions at once", lambda: at.crowd([], 4, 4))] + killed
        return at, todo + ([clock] if platform.machine() == "x86_64" else [])
    todo = first + [
        ("64 MB and a tenth of a core", lambda: at.answers(at.empty, tiny + memory(64), give_up=120)),
        ("32 MB and a tenth of a core", lambda: at.answers(at.empty, tiny + memory(32), give_up=120)),
    ]
    todo += [(name, lambda image=image: at.answers(image, [])) for name, image in SYSTEMS.items()]
    todo += homeless + [
        ("10 sessions at once", lambda: at.crowd([], 10, 10)),
    ] + killed + [("a full disk", at.full)]
    if program.qemu == "x86_64":
        todo += [
            ("a function on AWS Lambda", at.function),
            ("a processor from before 2008 (emulated)", at.old_processor),
            clock,
        ]
    return at, todo


# ---------------------------------------------------------------------------
# A whole machine: this one as it is, or one with FreeBSD on it
# ---------------------------------------------------------------------------

class Here:
    """This machine, whatever it is: Windows, macOS, FreeBSD or any Linux."""

    # A process takes far longer to start on Windows: killed sooner, on a busy machine
    # none ever gets as far as the first note.
    within = "5000" if os.name == "nt" else "900"

    def __init__(self, folder, args):
        end = ".exe" if os.name == "nt" else ""
        self.crag, self.probe = (os.path.join(os.path.abspath(folder), n + end) for n in ("crag", "probe"))
        self.work, self.title = tempfile.mkdtemp(prefix="crag-devices-"), platform.platform()

    def folder(self):
        return tempfile.mkdtemp(dir=self.work)

    def run(self, words, wait):
        r = sh(self.probe, *words, timeout=wait)
        return r.stdout + "\n" + r.stderr

    def bring(self, ledger):
        return ledger

    def close(self):
        shutil.rmtree(self.work, ignore_errors=True)


class FreeBSD:
    """FreeBSD's own image for tests in a virtual machine. Its root logs in with no password."""

    title = "FreeBSD, a virtual machine"
    # Where the processor cannot run it itself, it is slow.
    within = "3000"

    def __init__(self, folder, args):
        image = os.path.join(os.path.dirname(args.kernel), "freebsd.raw")
        if not (os.path.exists(image) and shutil.which("qemu-system-x86_64")):
            sys.exit("no FreeBSD image or no qemu-system-x86_64 here: run tests/devices/setup.sh freebsd")
        self.work, self.n = tempfile.mkdtemp(prefix="crag-devices-"), 0
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        options = ["-o", "StrictHostKeyChecking=no", "-o", f"UserKnownHostsFile={os.devnull}", "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=10"]
        self.ssh, self.scp = ["ssh", *options, "-p", str(port), "root@127.0.0.1"], ["scp", "-q", *options, "-P", str(port)]
        # What is written goes to a file of its own: the image stays as it was.
        self.machine = subprocess.Popen(
            ["qemu-system-x86_64", "-accel", "kvm", "-accel", "tcg", "-m", "2048", "-smp", "2", "-display", "none", "-serial", "null", "-snapshot",
             "-drive", f"file={image},format=raw,if=virtio", "-nic", f"user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:{port}-:22"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            since = time.time()
            while self.on("uname -sr").returncode:
                if time.time() - since > 1200 or self.machine.poll() is not None:
                    raise Failed("the machine did not come up")
                time.sleep(3)
            r = sh(*self.scp, os.path.join(folder, "crag"), os.path.join(folder, "probe"), "root@127.0.0.1:/tmp/")
            if r.returncode:
                raise Failed(f"crag cannot be copied to it: {r.stderr}")
            self.on("chmod 755 /tmp/crag /tmp/probe")
        except Failed as e:
            self.close()
            sys.exit(str(e))
        self.crag = "/tmp/crag"

    def on(self, command, wait=120):
        try:
            return sh(*self.ssh, command, stdin=subprocess.DEVNULL, timeout=wait)
        except subprocess.TimeoutExpired as e:
            return subprocess.CompletedProcess(e.cmd, 1, "", f"not done after {wait} s")

    def folder(self):
        self.n += 1
        self.on(f"mkdir -p /tmp/place{self.n}")
        return f"/tmp/place{self.n}"

    def run(self, words, wait):
        r = self.on("/tmp/probe " + " ".join(words), wait)
        return r.stdout + "\n" + r.stderr

    def bring(self, ledger):
        to = os.path.join(self.work, f"{self.n}.db")
        for end in ("", "-wal"):
            sh(*self.scp, f"root@127.0.0.1:{ledger}{end}", to + end)
        return to

    def close(self):
        self.machine.kill()
        self.machine.wait()
        shutil.rmtree(self.work, ignore_errors=True)


def whole_machine(at, args):
    """The places a machine is good for with no container on it."""
    def run(scenarios, *more):
        d = at.folder()
        words = []
        for what in scenarios:
            words += [what, "--crag", at.crag, "--dir", f"{d}/work", "--home", f"{d}/home" if args.with_home else "none",
                      "--db", f"{d}/ledger.db", "--give-up", "120", *more, ",,"]
        return at.run(words[:-1], args.seconds + 1800), at.bring(f"{d}/ledger.db")

    def answers():
        out, ledger = run(["save", "ask"])
        got = read(out)
        wrong = judge(got, out) or judge_ledger(ledger, got["saved"])
        if args.reference is None and not wrong:
            args.reference = got["answers"]
        n = got["numbers"]
        return wrong or judge_answers(got["answers"], args.reference), (
            f"{len(got['answers'])} answers the same; a prompt {n.get('hook_p50_ms', 0):.0f} ms, p95 {n.get('hook_p95_ms', 0):.0f}")

    return [
        ("the same answers", answers),
        ("10 sessions at once", lambda: of_crowd(*run(["crowd"], "--hands", "10", "--each", "10"))),
        ("killed again and again", lambda: of_kill(*run(["kill"], "--seconds", str(args.seconds), "--within", at.within))),
    ]


# ---------------------------------------------------------------------------

def attempt(do):
    try:
        return do()
    except Failed as e:
        return [str(e)], ""
    except subprocess.TimeoutExpired as e:
        return [f"not done after {e.timeout:.0f} s"], ""


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("folders", nargs="+", help="each with a crag and its probe, built for one target")
    p.add_argument("--here", action="store_true", help="on this machine as it is, with no container")
    p.add_argument("--freebsd", action="store_true", help="on a virtual machine with FreeBSD on it")
    p.add_argument("--only", default="", help="places whose name has one of these in it, separated by commas")
    p.add_argument("--seconds", type=int, default=60, help="how long processes are killed for (default 60)")
    p.add_argument("--with-home", action="store_true",
                   help="give crag a home folder, but for the places that are about having none: to judge one that cannot do without")
    p.add_argument("--probe", help="a probe for this machine's processor, to use an emulated crag with")
    p.add_argument("--compare", help="answers another run wrote, on another machine of the same time zone perhaps: these have to be the same")
    p.add_argument("--answers", help="write the answers to this file")
    p.add_argument("--json", help="write the results to this file")
    p.add_argument("--kernel", default=os.path.expanduser("~/.cache/crag-devices/vmlinuz"), help="a Linux kernel, for the wrong clock")
    args = p.parse_args()
    args.reference = None
    if args.compare:
        with open(args.compare, encoding="utf-8") as f:
            args.reference = json.load(f)
    only = [o.strip().lower() for o in args.only.split(",") if o.strip()]
    rows = []
    programs = [] if args.here or args.freebsd else [Program(f) for f in args.folders]
    native = args.probe or next((p.probe for p in programs if not p.emulated), None)
    for n, folder in enumerate(args.folders):
        if args.here or args.freebsd:
            at = (Here if args.here else FreeBSD)(folder, args)
            todo = whole_machine(at, args)
        else:
            program = programs[n]
            if program.emulated:
                if not native:
                    sys.exit(f"{folder} is emulated here, and takes a probe for this machine's processor: --probe")
                program.probe = os.path.abspath(native)
                emulate(program)
            at, todo = places(program, args)
        print(f"\n{at.title}: {folder}", flush=True)
        for first, (name, do) in zip([True] + [False] * len(todo), todo):
            # The first place is where the answers come from that the others are compared with.
            if only and not any(o in name.lower() for o in only) and not (first and args.reference is None):
                continue
            since = time.time()
            wrong, saw = attempt(do)
            took = time.time() - since
            rows.append({"on": at.title, "place": name, "ok": not wrong, "saw": saw, "wrong": wrong, "seconds": round(took, 1)})
            print(f"  {'FAIL' if wrong else 'ok  '} {name:<46} {took:5.0f} s  {'' if wrong else saw}", flush=True)
            for w in wrong:
                print("         " + " ".join(w.split())[:600], flush=True)
        at.close()
    failed = [r for r in rows if not r["ok"]]
    for path, what in ((args.answers, args.reference), (args.json, rows)):
        if path and what is not None:
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                json.dump(what, f, ensure_ascii=False, indent=1)
    print(f"\n{len(rows) - len(failed)} of {len(rows)} places passed", flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
