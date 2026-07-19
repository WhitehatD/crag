#!/usr/bin/env bash
# render-poster.sh — regenerate assets/poster-demo.gif from scripts/demo/poster.tape.
#
# The GIF is a COMPILED ARTIFACT of the tape (same rule as every other generated
# file in this repo: no hand-maintained compiled shapes). The tape drives REAL
# `crag analyze` + `crag compile` over the committed fixture
# scripts/demo/fixtures/acme-api — only typing speed and framing are scripted.
#
# Renders via charmbracelet/vhs in Docker (vhs needs a headless browser; the
# container ships one). Node is apt-installed into the container at runtime so
# the tape can invoke this repo's own `bin/crag.js`.
#
# Usage (from the repo root):
#   bash scripts/demo/render-poster.sh
#
# On Git Bash / MSYS (Windows), export MSYS_NO_PATHCONV=1 first so the -v mount
# path is not mangled — this script sets it for you.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
export MSYS_NO_PATHCONV=1   # keep Docker -v paths intact under Git Bash

echo "Rendering assets/poster-demo.gif from scripts/demo/poster.tape ..."
docker run --rm --entrypoint sh \
  -v "${REPO_ROOT}:/vhs" \
  ghcr.io/charmbracelet/vhs:latest \
  -c "apt-get update -qq && apt-get install -y -qq nodejs > /dev/null 2>&1 && cd /vhs && vhs scripts/demo/poster.tape"

# Optional size optimization if gifsicle is on PATH (skipped gracefully otherwise).
if command -v gifsicle >/dev/null 2>&1; then
  echo "Optimizing with gifsicle -O3 ..."
  gifsicle -O3 "${REPO_ROOT}/assets/poster-demo.gif" -o "${REPO_ROOT}/assets/poster-demo.gif"
fi

# Leave the fixture pristine (compile writes generated files into it).
FIX="${REPO_ROOT}/scripts/demo/fixtures/acme-api"
rm -rf "${FIX}/.crag" "${FIX}/AGENTS.md" "${FIX}/CLAUDE.md" \
       "${FIX}/.cursor/rules" "${FIX}/.github/workflows/gates.yml" \
       "${FIX}/.github/workflows/governance-guard.yml" "${FIX}/.claude/governance.md" 2>/dev/null || true

echo "Done → assets/poster-demo.gif"
