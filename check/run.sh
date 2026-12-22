#!/usr/bin/env bash
# Starts the crag that get.sh fetched, with what the workflow says.
set -euo pipefail

is_on() {
  case "$2" in
    true) return 0 ;;
    false | '') return 1 ;;
    *)
      echo "::error::$1 can be true or false"
      exit 2
      ;;
  esac
}

args=(check --github)
if is_on warn "${WARN:-}"; then args+=(--warn); fi
if is_on show-words "${SHOW_WORDS:-}"; then args+=(--show-words); fi
if [ -n "${RECORD:-}" ]; then args+=(--record "$RECORD"); fi
exec "$CRAG" "${args[@]}"
