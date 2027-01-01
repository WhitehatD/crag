#!/usr/bin/env python3
"""Lets a release out to every crag that keeps itself up to date, or takes it back.

    python3 tools/release/let_out.py v1.2.1 --key <your key>
    python3 tools/release/let_out.py v1.2.1 --key <your key> --key <the spare one>
    python3 tools/release/let_out.py v1.2.1 --take-back

A release can be installed by hand as soon as release.yml is done. Crags that are out there take it
only once it is signed here, and a day after they first saw it signed. Until that day is over taking
it back stops it: a crag looks again before it puts anything in.

Before anything is signed this looks at what would be signed:

  1. the release is out, and is the newest
  2. GitHub vouches that release.yml built its update.json at this very tag, and every program is
     the one that file names
  3. the crag of the release before, which is what people have, takes this one, goes to it in a
     home made for that, and finds a note it had saved

Then it asks. Run it in a terminal of your own: ssh-keygen asks for the passphrase there, or the
computer for your finger. Use the release yourself for a while before you let it out.

It needs gh, signed in, and ssh-keygen. With two keys and --without-github the release goes out on
your word alone: for the day Sigstore or GitHub's own signature is not to be had.
"""

import argparse
import hashlib
import http.server
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import zipfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import keys  # noqa: E402

REPO = "WhitehatD/crag"
WORKFLOW = f"{REPO}/.github/workflows/release.yml"
SIGNATURE = "update.json.sig"
# The program that runs here, by what Python calls the system and the processor.
HERE = {
    ("Windows", "AMD64"): "x86_64-pc-windows-msvc",
    ("Windows", "ARM64"): "aarch64-pc-windows-msvc",
    ("Linux", "x86_64"): "x86_64-unknown-linux-musl",
    ("Linux", "aarch64"): "aarch64-unknown-linux-musl",
    ("Darwin", "x86_64"): "x86_64-apple-darwin",
    ("Darwin", "arm64"): "aarch64-apple-darwin",
}


def stop(why):
    sys.exit(f"stopped: {why}")


def gh(*args, ok=True):
    r = subprocess.run([shutil.which("gh") or "gh", *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    if ok and r.returncode != 0:
        stop(f"gh {' '.join(args[:3])}: {r.stderr.strip()}")
    return r.stdout if r.returncode == 0 else None


def fetch(tag, folder):
    """The release's small files, and the programs it names."""
    said = json.loads(gh("release", "view", tag, "--repo", REPO, "--json", "isDraft,isPrerelease,assets"))
    if said["isDraft"] or said["isPrerelease"]:
        stop(f"{tag} is not out yet: release.yml makes it the newest once every platform has installed it")
    newest = json.loads(gh("release", "view", "--repo", REPO, "--json", "tagName"))["tagName"]
    if newest != tag:
        stop(f"the newest release is {newest}: that is the one crags look at")
    gh("release", "download", tag, "--repo", REPO, "--dir", folder, "--pattern", "update.json*", "--pattern", "*.zst")
    return any(a["name"] == SIGNATURE for a in said["assets"])


def read(tag, folder):
    with open(os.path.join(folder, "update.json"), encoding="utf-8") as f:
        said = json.load(f)
    if f"v{said['version']}" != tag:
        stop(f"update.json is that of {said['version']}")
    for target, p in said["programs"].items():
        with open(os.path.join(folder, p["file"]), "rb") as f:
            packed = f.read()
        if len(packed) != p["size"] or hashlib.sha256(packed).hexdigest() != p["sha256"]:
            stop(f"{p['file']} is not the one update.json names")
    return said


def vouched(tag, folder):
    """By the same tool anybody can check it with, whose trust is fetched anew each time."""
    gh("attestation", "verify", os.path.join(folder, "update.json"), "--repo", REPO, "--signer-workflow", WORKFLOW,
       "--source-ref", f"refs/tags/{tag}", "--deny-self-hosted-runners")


def number(version):
    return tuple(int(n) for n in version.removeprefix("v").split("."))


def before_it(tag, said, folder):
    """The release before this one that can update itself, and its crag for this computer."""
    out = json.loads(gh("release", "list", "--repo", REPO, "--json", "tagName,isPrerelease,isDraft", "--limit", "50"))
    plain = [t["tagName"] for t in out if not t["isPrerelease"] and not t["isDraft"] and re.fullmatch(r"v\d+\.\d+\.\d+", t["tagName"])]
    older = [t for t in plain if number(said["from"]) <= number(t) < number(tag)]
    if not older:
        return None, None
    before = max(older, key=number)
    name = f"crag-{before}-{HERE[platform.system(), platform.machine()]}"
    end, program = (".zip", "crag.exe") if os.name == "nt" else (".tar.gz", "crag")
    gh("release", "download", before, "--repo", REPO, "--dir", folder, "--pattern", name + end)
    archive = os.path.join(folder, name + end)
    gh("attestation", "verify", archive, "--repo", REPO, "--signer-workflow", WORKFLOW)
    to = os.path.join(folder, program)
    with open(to, "wb") as f:
        if end == ".zip":
            with zipfile.ZipFile(archive) as z:
                f.write(z.read(f"{name}/{program}"))
        else:
            with tarfile.open(archive) as t:
                f.write(t.extractfile(f"{name}/{program}").read())
    os.chmod(to, 0o755)
    return before, to


def open_locks(crag, folder):
    """What the crag at this path says of the release in the folder."""
    r = subprocess.run([crag, "update", "--signed", folder], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8")
    return r.returncode == 0, [x[6:] for x in r.stdout.splitlines() if x.startswith("open: ")], r.stdout + r.stderr


def sign(key, folder):
    """Adds the signature of one key to the file with them."""
    with open(os.path.join(folder, "update.json"), "rb") as f:
        text = f.read()
    with open(key, "rb") as f:
        is_device = b"BEGIN OPENSSH PRIVATE KEY" in f.read() and is_sk(key)
    r = subprocess.run([keys.ssh_keygen(is_device), "-Y", "sign", "-n", "update@crag.sh", "-O", "hashalg=sha256", "-f", key],
                       input=text, stdout=subprocess.PIPE)
    if r.returncode != 0:
        stop("nothing was signed")
    with open(os.path.join(folder, SIGNATURE), "ab") as f:
        f.write(r.stdout.rstrip() + b"\n")


def is_sk(key):
    with open(key + ".pub", encoding="utf-8") as f:
        return f.read().startswith("sk-")


def serve(folder, tag):
    """The release as GitHub serves it, from this computer."""
    class Site(http.server.SimpleHTTPRequestHandler):
        def translate_path(self, path):
            return os.path.join(folder, os.path.basename(path))

        def copyfile(self, source, outputfile):
            try:
                super().copyfile(source, outputfile)
            except OSError:
                pass  # It has heard enough.

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"http://127.0.0.1:{server.server_port}"


def tried(crag, version, folder):
    """Has this crag bring itself to the release, in a home made for that."""
    with tempfile.TemporaryDirectory(prefix="crag-let-out-", ignore_cleanup_errors=True) as home:
        at = os.path.join(home, ".crag", "bin", "crag.exe" if os.name == "nt" else "crag")
        os.makedirs(os.path.dirname(at))
        shutil.copy2(crag, at)
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CRAG_", "CI", "GITHUB_"))}
        env |= {"HOME": home, "USERPROFILE": home, "CRAG_RELEASES": serve(folder, version)}

        def run(*args, given=None):
            r = subprocess.run([at, *args], env=env, cwd=home, input=given, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               text=True, encoding="utf-8", timeout=900)
            return r.returncode, r.stdout

        def call(tool, **arguments):
            lines = [("initialize", {"clientInfo": {"name": "let-out"}, "capabilities": {}}), ("tools/call", {"name": tool, "arguments": arguments})]
            given = "".join(json.dumps({"jsonrpc": "2.0", "id": n, "method": m, "params": p}) + "\n" for n, (m, p) in enumerate(lines))
            return run("mcp", given=given)[1]

        call("save", headline="The lamp is 4711", story="When the lamp is asked about: its number is 4711.", subject="lamp.number", project="p")
        code, said = run("update")
        is_there = run("--version")[1].strip()
        if code != 0 or is_there != f"crag {version}":
            stop(f"the crag before it does not come to it:\n{said}")
        if "4711" not in call("recall", query="which number has the lamp", project="p"):
            stop("it came to it, and then did not find the note it had saved")


def let_out(tag, sign_with, without_github, crag, ask=input):
    version = tag.removeprefix("v")
    with tempfile.TemporaryDirectory(prefix="crag-release-") as folder:
        print(f"fetching {tag}")
        if fetch(tag, folder):
            stop(f"{tag} is signed already, and out. --take-back takes it back")
        said = read(tag, folder)
        older = os.path.join(folder, "before")
        os.mkdir(older)
        before, theirs = before_it(tag, said, older)
        # What people have decides. Before anybody has one that updates itself, it is this one.
        crag = theirs or crag
        if without_github:
            if len(sign_with) < 2:
                stop("without GitHub's signature it takes both of your keys")
        else:
            vouched(tag, folder)
            print("GitHub vouches for it: release.yml built it at this tag")
            _, open_, all_ = open_locks(crag, folder)
            if "GitHub's release workflow" not in open_:
                stop(f"gh takes GitHub's signature, and {crag} does not:\n{all_}")
        if before:
            print(f"what is new: https://github.com/{REPO}/compare/{before}...{tag}")
        print(f"{len(said['programs'])} programs. By itself from {said['from']} on")
        if ask(f"Let crag {version} out to everybody? Type its version: ").strip() != version:
            stop("nothing was signed")
        for key in sign_with:
            sign(os.path.expanduser(key), folder)
        is_taken, open_, all_ = open_locks(crag, folder)
        if not is_taken:
            stop(f"{crag} does not take it, so nobody's would. Nothing was sent:\n{all_}")
        print("signed by " + " and ".join(open_))
        if theirs:
            tried(theirs, version, folder)
            print(f"crag {before} went to it and found its note again")
        else:
            print("nobody has a crag yet that updates itself to it, so there is none to try")
        gh("release", "upload", tag, os.path.join(folder, SIGNATURE), "--repo", REPO)
        print(f"\ncrag {version} is let out. Each crag takes it a day after it sees it. To stop it:\n"
              f"  python3 tools/release/let_out.py {tag} --take-back")


def take_back(tag):
    gh("release", "delete-asset", tag, SIGNATURE, "--repo", REPO, "--yes")
    print(f"{tag} is taken back: no crag that has not taken it yet will. Those that have keep it until the\n"
          f"next release, or until somebody runs `crag update back`")


def installed():
    name = "crag.exe" if os.name == "nt" else "crag"
    return os.path.join(os.path.expanduser("~"), ".crag", "bin", name)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("tag")
    p.add_argument("--key", action="append", default=[], help="a key made by tools/release/keys.py")
    p.add_argument("--take-back", action="store_true")
    p.add_argument("--without-github", action="store_true", help="on both of your keys alone")
    p.add_argument("--crag", default=installed(), help="the crag that checks the first release that can update itself (the one on this computer)")
    a = p.parse_args()
    if not re.fullmatch(r"v\d+\.\d+\.\d+", a.tag):
        p.error("a tag is like v1.2.1")
    if a.take_back:
        return take_back(a.tag)
    if not a.key:
        p.error("--key names the key to sign with")
    if (platform.system(), platform.machine()) not in HERE:
        p.error("no crag is built for this computer, so nothing can be tried here")
    let_out(a.tag, a.key, a.without_github, a.crag)


if __name__ == "__main__":
    main()
