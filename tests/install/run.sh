#!/bin/sh
# Install crag for one agent on a clean machine and use it as the agent does.
#
#     run.sh <crag program> <agent> [options]
#
# The machine needs Python 3.11, git, and Node.js for OpenCode's plugin.
# README.md says what is checked; `run.sh -h` lists the options.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
for need in python3 git tar sha256sum; do
    command -v "$need" >/dev/null 2>&1 || { echo "$need is needed" >&2; exit 2; }
done
exec python3 -B "$here/harness.py" "$@"
