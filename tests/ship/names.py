#!/usr/bin/env python3
"""Every place that names what crag is built for names the same targets.

    python3 tests/ship/names.py

The list is TARGETS in tools/build/pack.py. The installers, the npm package and the workflow name
them again, each in its own language, and one that is left out is a machine that is told there is no
crag for it. Python's own library only.
"""

import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "tools", "build"))
import pack  # noqa: E402

ANY = r"[a-z0-9_]+-[a-z]+-[a-z]+(?:-[a-z]+)?"


def named(path, pattern):
    with open(os.path.join(ROOT, path), encoding="utf-8") as f:
        return set(re.findall(pattern, f.read()))


def main():
    want, wrong = set(pack.TARGETS), []
    windows = {t for t in want if "windows" in t}

    def same(where, has, should):
        for t in sorted(should - has):
            wrong.append(f"{where} does not name {t}")
        for t in sorted(has - should):
            wrong.append(f"{where} names {t}, which is not built")

    same("install.sh", named("install.sh", rf'target="({ANY})"'), want - windows)
    same("install.sh, by an older name", named("install.sh", rf'also="({ANY})"'), set(pack.ALSO.values()))
    same("install.ps1", named("install.ps1", rf"\{{ '({ANY})' \}}"), windows)
    same("npm/bin/crag.js", named("npm/bin/crag.js", rf"'[a-z0-9]+-[a-z0-9]+': '({ANY})'"), want)
    same(".github/workflows/programs.yml", named(".github/workflows/programs.yml", rf"target: ({ANY})"), want)

    # npm refuses to install a package on a system or processor it does not list.
    with open(os.path.join(ROOT, "npm", "package.json"), encoding="utf-8") as f:
        package = json.load(f)
    for key in named("npm/bin/crag.js", rf"'([a-z0-9]+-[a-z0-9]+)': '{ANY}'"):
        system, processor = key.split("-")
        if system not in package["os"] or processor not in package["cpu"]:
            wrong.append(f"npm/package.json does not allow {key}")

    # One version for the crates and for the package that downloads them.
    with open(os.path.join(ROOT, "Cargo.toml"), encoding="utf-8") as f:
        version = re.search(r'^version = "([^"]+)"', f.read(), re.M).group(1)
    if package["version"] != version:
        wrong.append(f"npm/package.json is {package['version']}, Cargo.toml {version}")

    print("\n".join(wrong) or f"{len(want)} targets, named the same everywhere")
    sys.exit(1 if wrong else 0)


if __name__ == "__main__":
    main()
