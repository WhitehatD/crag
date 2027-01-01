#!/usr/bin/env python3
"""Makes one of the two keys crag's owner signs releases with. Once in a long while.

    python3 tools/release/keys.py owner <where to keep it>
    python3 tools/release/keys.py spare <where to keep it>
    python3 tools/release/keys.py owner <where> --device     in Windows Hello or a security key

It asks for a passphrase, in a terminal. With --no-passphrase there is none, and then the key is
worth as much as the computer it is on. The public half goes into crates/crag-release/trust, and
every crag built from then on believes it.

  - owner: signs every release (tools/release/let_out.py). It can stay on the computer you work on.
  - spare: for the day the first one or GitHub's signature is gone. It is worth the more the
    further it is from the first. Whoever has both can put a program on every computer that has crag.

With --device the key never leaves the chip: each signature wants your finger, face or PIN, and the
file that is left is no use to anybody else.

A crag that is out there believes the keys it was built with. To change one, make it, let out a
release signed by two of the old three, and wait until people have that one.
"""

import argparse
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TRUST = os.path.join(ROOT, "crates", "crag-release", "trust")


def ssh_keygen(device=False):
    """Windows has one of its own that talks to Windows Hello. Git brings another, which does not."""
    own = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32", "OpenSSH", "ssh-keygen.exe")
    return own if device and os.path.exists(own) else "ssh-keygen"


def make(which, where, device, trust=TRUST, more=(), bare=False):
    where = os.path.abspath(os.path.expanduser(where))
    if os.path.exists(where):
        sys.exit(f"{where} is there already, and is left alone")
    if os.path.realpath(where).startswith(os.path.realpath(ROOT) + os.sep):
        sys.exit("not in the repository: a key that is committed once is everybody's")
    public = os.path.join(trust, f"{which}.pub")
    with open(public, encoding="utf-8") as f:
        if not f.read().startswith("#"):
            print(f"{public} holds a key already. The new one takes its place, and crags that are out\n"
                  f"there go on believing the old one until they have a release that is signed by it.")
    kind = ["-t", "ecdsa-sk", "-O", "verify-required"] if device else ["-t", "ed25519", "-a", "200"]
    if bare:
        more = (*more, "-N", "")
    os.makedirs(os.path.dirname(where), exist_ok=True)
    subprocess.run([ssh_keygen(device), *kind, "-C", f"crag releases, {which}", "-f", where, *more], check=True)
    if not device and not bare and opens_without(where):
        for file in (where, where + ".pub"):
            os.remove(file)
        sys.exit("a key without a passphrase is anybody's who gets the file. It was removed: run this again")
    with open(where + ".pub", encoding="utf-8") as f:
        line = f.read().strip()
    with open(public, "w", encoding="utf-8", newline="\n") as f:
        f.write(line + "\n")
    print(f"\nThe key is {where}\nIts public half is in {os.path.relpath(public, ROOT)}: commit that one")


def opens_without(where):
    """Whether the key opens with no passphrase."""
    r = subprocess.run([ssh_keygen(), "-y", "-P", "", "-f", where], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return r.returncode == 0


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("which", choices=("owner", "spare"))
    p.add_argument("where", help="the file to keep the key in, outside the repository")
    p.add_argument("--device", action="store_true", help="in Windows Hello or a security key")
    p.add_argument("--no-passphrase", action="store_true", help="whoever has the file can sign")
    a = p.parse_args()
    make(a.which, a.where, a.device, bare=a.no_passphrase)


if __name__ == "__main__":
    main()
