#!/usr/bin/env bash
# Regenerates src/metadata/scrutiny.json from Scrutiny's source (MIT, https://github.com/AnalogJ/scrutiny):
# what each SMART attribute is, which way is good, and Backblaze's observed failure rates by value.
# Usage: scripts/scrutiny-metadata.sh [git ref]
set -euo pipefail
ref="${1:-master}"
root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git clone -q https://github.com/AnalogJ/scrutiny.git "$work/scrutiny"
git -C "$work/scrutiny" checkout -q "$ref"
commit="$(git -C "$work/scrutiny" rev-parse HEAD)"
mkdir -p "$work/scrutiny/cmd/spindle-metadata"
cp "$root/scripts/scrutiny-metadata/main.go" "$work/scrutiny/cmd/spindle-metadata/"
(cd "$work/scrutiny" && go run ./cmd/spindle-metadata) |
  jq --arg commit "$commit" '{source: "https://github.com/AnalogJ/scrutiny", commit: $commit} + .' \
    > "$root/src/metadata/scrutiny.json"
echo "src/metadata/scrutiny.json from Scrutiny $commit"
