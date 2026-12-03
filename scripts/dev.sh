#!/usr/bin/env bash
# Development: the agent on fixtures (fake smartctl and btrfs, a made-up sysfs) with its UI on 127.0.0.1:7390, and
# the Vite dev server on http://localhost:5173 in front of it.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
"$root/scripts/dev-setup.sh"
cd "$root"
trap 'kill 0' EXIT
SPINDLE_DEV_DIR="$root/dev" cargo run -- --config dev/config.toml &
npm --prefix web run dev
