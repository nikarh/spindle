#!/usr/bin/env bash
# The Vite dev server on http://localhost:5173 alone, its API from a Spindle running elsewhere: the UI as it is here,
# on that Spindle's disks. Usage: scripts/dev-remote.sh <url> [Vite's options], for example
# scripts/dev-remote.sh https://spindle.example.org --port 5180.
#
# Behind a proxy that signs people in, the proxy has to see a signed-in browser's session cookie: `name=value` in
# SPINDLE_UI_COOKIE, or in dev/remote-cookie. Whatever the UI does (a test started, a scrub paused) is done there.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
if [[ $# -lt 1 ]]; then
  echo "usage: $0 <url of a running Spindle> [Vite's options]" >&2
  exit 2
fi
if [[ -z "${SPINDLE_UI_COOKIE:-}" && -f "$root/dev/remote-cookie" ]]; then
  SPINDLE_UI_COOKIE="$(tr -d '\n' < "$root/dev/remote-cookie")"
fi
export SPINDLE_UI="$1" SPINDLE_UI_COOKIE="${SPINDLE_UI_COOKIE:-}"
shift
exec npm --prefix "$root/web" run dev -- "$@"
