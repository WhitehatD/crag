#!/usr/bin/env python3
"""What a release offers for download, made from the programs that were built.

    python3 tools/build/pack.py v1.1.0 made dist     every archive, and checksums.txt
    python3 tools/build/pack.py --size made          only whether every program is small enough
    python3 tools/build/pack.py --size small --most 8    the same of those made without the network

`made` holds a folder a target with the program in it (`made/x86_64-unknown-linux-musl/crag`). All
of TARGETS has to be there: a release never leaves one out by accident. The same programs and the
same tag give the same bytes with the same Python.

Python's own library only.
"""

import argparse
import gzip
import hashlib
import io
import os
import sys
import tarfile
import zipfile

# Every target crag is built for. The installers, the npm package and the workflows name them
# too, each in its own language; tests/ship/names.py holds them to this list.
TARGETS = (
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "armv7-unknown-linux-musleabihf",
    "riscv64gc-unknown-linux-musl",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-unknown-freebsd",
)
# Installers that are out there ask for the Linux program by the name it had when it needed glibc.
# They get the same static program, under that name.
ALSO = {"x86_64-unknown-linux-musl": "x86_64-unknown-linux-gnu"}
# All a device needs, both networks and all. Without the one that reads pages it is 8.
MOST_MB = 22

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
WITH_IT = ("README.md", "LICENSE", "NOTICE")
# The same for every file of every release: 1 January 2026.
WHEN = 1767225600


def program(target):
    return "crag.exe" if "windows" in target else "crag"


def tar_gz(inside, files):
    raw = io.BytesIO()
    # The compressor writes the time into its header unless it is told one.
    with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=WHEN) as z, tarfile.open(fileobj=z, mode="w", format=tarfile.USTAR_FORMAT) as t:
        folder = tarfile.TarInfo(inside)
        folder.type, folder.mode, folder.mtime = tarfile.DIRTYPE, 0o755, WHEN
        t.addfile(folder)
        for name, mode, data in files:
            i = tarfile.TarInfo(f"{inside}/{name}")
            i.size, i.mode, i.mtime = len(data), mode, WHEN
            t.addfile(i, io.BytesIO(data))
    return raw.getvalue()


def zipped(inside, files):
    raw = io.BytesIO()
    with zipfile.ZipFile(raw, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name, mode, data in files:
            i = zipfile.ZipInfo(f"{inside}/{name}", (2026, 1, 1, 0, 0, 0))
            # Made on Unix, whoever runs this: the field that says so differs by system.
            i.create_system, i.external_attr, i.compress_type = 3, (0o100000 | mode) << 16, zipfile.ZIP_DEFLATED
            z.writestr(i, data)
    return raw.getvalue()


def pack(tag, target, made, out):
    """The archives of one target, as (name, SHA-256)."""
    done = []
    with open(os.path.join(made, target, program(target)), "rb") as f:
        files = [(program(target), 0o755, f.read())]
    for name in WITH_IT:
        with open(os.path.join(ROOT, name), "rb") as f:
            files.append((name, 0o644, f.read()))
    for called in (target, *filter(None, [ALSO.get(target)])):
        inside = f"crag-{tag}-{called}"
        name, data = (f"{inside}.zip", zipped(inside, files)) if "windows" in target else (f"{inside}.tar.gz", tar_gz(inside, files))
        digest = hashlib.sha256(data).hexdigest()
        with open(os.path.join(out, name), "wb") as f:
            f.write(data)
        done.append((name, digest))
    return done


def sizes(made, targets, most_mb):
    """One line a program, and whether every one is small enough."""
    well, most = True, int(most_mb * 2**20)
    for t in targets:
        n = os.path.getsize(os.path.join(made, t, program(t)))
        well &= n <= most
        print(f"{t:<32} {n:>10,} bytes {n / 2**20:6.2f} MB{'' if n <= most else f'   over the {most:,} it may have'}")
    return well


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("--size", action="store_true", help="only say how large each program in the folder is, and fail when one is too large")
    p.add_argument("--most", type=float, default=MOST_MB, metavar="MB", help="how large that is (%(default)s)")
    p.add_argument("--some", action="store_true", help="pack the targets that are there, for a test of the installers; never for a release")
    p.add_argument("words", nargs="+", metavar="[tag] made [out]")
    a = p.parse_args()
    made = a.words[0] if a.size else a.words[1] if len(a.words) == 3 else p.error("a tag, the folder of programs and the folder to write to")
    there = [t for t in TARGETS if os.path.exists(os.path.join(made, t, program(t)))]
    if a.size:
        sys.exit(0 if there and sizes(made, there, a.most) else 1)
    missing = [t for t in TARGETS if t not in there]
    if missing and not a.some:
        sys.exit("not built: " + ", ".join(missing))
    tag, out = a.words[0], a.words[2]
    os.makedirs(out, exist_ok=True)
    done = [d for t in there for d in pack(tag, t, made, out)]
    with open(os.path.join(out, "checksums.txt"), "w", encoding="ascii", newline="\n") as f:
        f.writelines(f"{digest}  {name}\n" for name, digest in done)
    print("\n".join(name for name, _ in done))


if __name__ == "__main__":
    main()
