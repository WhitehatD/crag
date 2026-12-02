#!/usr/bin/env bash
# Run every system's replay on the box, each in its own process, logs in /root/ab/logs.
# Needs: /root/ab (events, cases, adapters), /root/ab/work-crag, /root/venv, and the laptop's API relay
# reachable on 127.0.0.1:9500 through the SSH reverse tunnel (the key stays on the laptop).
set -u
cd /root/ab
mkdir -p logs
export CRAG_EXE=/root/ab/work-crag
export AB_LEDGER=/nonexistent   # crag_used reads adapters/labels.json instead
export ANTHROPIC_BASE_URL=http://127.0.0.1:9500
export ANTHROPIC_API_KEY=relay-adds-the-key
PY=/root/venv/bin/python
run() { name=$1; shift; nohup env "$@" $PY -u replay.py "$name" > "logs/$name.log" 2>&1 & echo "started $name"; }
run crag-auto  CRAG_AB_PORT=8893
run crag-used  CRAG_AB_PORT=8894
run mem0-turns       AB_AFTER_USE=1 AB_WORKERS=16
run langmem-turns    AB_AFTER_USE=1 AB_WORKERS=12
