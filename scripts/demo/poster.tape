# crag poster demo — regenerates assets/poster-demo.gif
#
# Render with vhs (https://github.com/charmbracelet/vhs). The repo must be
# mounted at /vhs and `crag` on PATH inside the recording shell. See
# scripts/demo/render-poster.sh for the Docker one-liner used on Windows.
#
# Design: real `crag analyze` + `crag compile` output on the committed fixture
# scripts/demo/fixtures/acme-api (package.json + GitHub CI + .cursor/ + .claude/).
# Commands and results are REAL; only typing speed and framing are scripted.

Output assets/poster-demo.gif

Set Shell bash
Set Width 1000
Set Height 600
Set FontSize 20
Set Theme "Dracula"
Set Padding 20
Set Margin 0
Set BorderRadius 8
Set TypingSpeed 30ms
Set LoopOffset 40%
Set PlaybackSpeed 1.0

# ── hidden setup: pristine fixture, crag on PATH, clean prompt ──────────────
Hide
Type "cd /vhs/scripts/demo/fixtures/acme-api" Enter
Type "rm -rf .crag AGENTS.md CLAUDE.md .cursor/rules .github/workflows/gates.yml .github/workflows/governance-guard.yml .claude/governance.md" Enter
Type "alias crag='node /vhs/bin/crag.js'" Enter
Type "export CRAG_NO_UPDATE_CHECK=1" Enter
Type "clear" Enter
Type "printf '\\033[2m# acme-api: CI + Cursor + Claude Code, and zero shared agent rules\\033[0m\\n\\n'" Enter
Show

# ── act 1: analyze ──────────────────────────────────────────────────────────
Type "crag analyze" Sleep 400ms Enter
Sleep 3s

# ── act 2: compile — the money shot ─────────────────────────────────────────
Type "crag compile" Sleep 400ms Enter
Sleep 4s

# ── end frame ───────────────────────────────────────────────────────────────
Type "printf '\\n  \\033[1mone source of truth. every agent. nothing drifts.\\033[0m\\n'" Enter
Sleep 3s
