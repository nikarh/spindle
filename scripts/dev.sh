#!/usr/bin/env bash
# Development: the agent on fixtures (fake smartctl and btrfs, a made-up sysfs) on dev/agent.sock, the server on
# 127.0.0.1:7390, and the Vite dev server on http://localhost:5173 in front of it.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
"$root/scripts/dev-setup.sh"
cd "$root"
trap 'kill 0' EXIT
cargo build -p spindle-agent -p spindle
dev="$root/dev"
SPINDLE_DEV_DIR="$dev" target/debug/spindle-agent --socket "$dev/agent.sock" \
  --smartctl "$root/scripts/fake/smartctl" --btrfs "$root/scripts/fake/btrfs" \
  --sysfs "$dev/sysfs" --mountinfo "$dev/mountinfo" --btrfs-status "$dev/btrfs-status" --dev "$dev/nodes" &
sleep 0.5
target/debug/spindle --config dev/config.toml --insecure-no-trusted-proxy &
npm --prefix web run dev
